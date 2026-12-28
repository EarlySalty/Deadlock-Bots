use std::collections::{BTreeMap, BTreeSet};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use dl_clip_studio::model::{
    Action, Clip, ClipState, ConsentMode, NewClip, SettingsPatch, SourceKind, SubjectKind,
};
use dl_clip_studio::store::{clips, projects, publications, settings as settings_store};
use dl_clip_studio::{consent, export, privacy, voting};
use futures_util::StreamExt;
use maud::Markup;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio_util::io::ReaderStream;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::auth::{self, Bucket, Viewer};
use super::jobs::{self, kind};
use super::pages::queue::{work_queue, Queue};
use super::pages::steps;
use super::pages::{self, fragments, ApiPath};
use super::upload::{self, UploadKind};
use super::{events, media, route_probe, ApiResult, Fail, Shared, Studio, BASE};

type Out = ApiResult<Json<Value>>;

struct Reply(Map<String, Value>);

impl Reply {
    fn new() -> Self {
        let mut map = Map::new();
        map.insert("ok".into(), Value::Bool(true));
        Self(map)
    }

    fn html(mut self, markup: Markup) -> Self {
        self.0
            .insert("html".into(), Value::String(markup.into_string()));
        self
    }

    fn toast(mut self, text: &str) -> Self {
        self.0.insert("toast".into(), Value::String(text.into()));
        self
    }

    fn reload(mut self) -> Self {
        self.0.insert("reload".into(), Value::Bool(true));
        self
    }

    fn refresh(mut self) -> Self {
        self.0.insert("refresh".into(), Value::Bool(true));
        self
    }

    fn redirect(mut self, url: String) -> Self {
        self.0.insert("redirect".into(), Value::String(url));
        self
    }

    fn rev(mut self, revision: i64) -> Self {
        self.0.insert("rev".into(), json!(revision));
        self
    }

    fn reset(mut self) -> Self {
        self.0.insert("reset".into(), Value::Bool(true));
        self
    }

    fn done(self) -> Out {
        Ok(Json(Value::Object(self.0)))
    }
}

async fn write_guard(
    studio: &Studio,
    headers: &HeaderMap,
    action: Action,
    bucket: Bucket,
) -> ApiResult<Viewer> {
    let access = auth::resolve(studio, headers).await;
    auth::guard_write(studio, headers, &access, action, bucket)
}

async fn read_guard(studio: &Studio, headers: &HeaderMap, action: Action) -> ApiResult<Viewer> {
    auth::resolve(studio, headers)
        .await
        .require(action)
        .cloned()
}

async fn session_guard(studio: &Studio, headers: &HeaderMap) -> ApiResult<i64> {
    auth::check_origin(headers, &studio.cfg.public_origin)?;
    let access = auth::resolve(studio, headers).await;
    let session = access.session().ok_or_else(|| {
        Fail::new(
            StatusCode::UNAUTHORIZED,
            "Bitte zuerst mit Discord anmelden.",
        )
    })?;
    studio.limiter.hit(session.user_id, Bucket::Write)?;
    i64::try_from(session.user_id).map_err(|_| Fail::forbidden())
}

fn require_open(studio: &Studio) -> ApiResult<()> {
    if studio.settings().enabled {
        Ok(())
    } else {
        Err(Fail::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Einreichungen sind gerade geschlossen.",
        ))
    }
}

async fn active_consent(
    studio: &Studio,
    discord_id: i64,
    accept: bool,
    version: &str,
) -> ApiResult<i64> {
    let current = studio.settings().license_version.unwrap_or_default();
    if !accept || current.is_empty() || version != current {
        return Err(Fail::bad_request(
            "Bitte stimme den aktuellen Nutzungsbedingungen zu.",
        ));
    }
    let existing =
        consent::for_subject(&studio.pool, SubjectKind::Discord, &discord_id.to_string()).await?;
    let reusable = existing.iter().find(|row| {
        row.revoked_at.is_none()
            && row.mode == ConsentMode::Manual.as_str()
            && row.license_version == current
    });
    match reusable {
        Some(row) => Ok(row.id),
        None => Ok(consent::grant_manual(&studio.pool, discord_id, &current)
            .await?
            .id),
    }
}

#[derive(Debug, Deserialize)]
struct LinkBody {
    url: String,
    #[serde(default)]
    accept: bool,
    #[serde(default)]
    hide_credit: bool,
    license_version: String,
}

async fn submit_link(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<LinkBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Submit, Bucket::Submit).await?;
    require_open(&studio)?;
    let link = media::parse_link(&body.url).ok_or_else(|| {
        Fail::bad_request(
            "Bitte einen Link zu einem Twitch-Clip, Medal-Clip oder YouTube-Video angeben.",
        )
    })?;
    let consent_id = active_consent(
        &studio,
        viewer.discord_id(),
        body.accept,
        &body.license_version,
    )
    .await?;
    let clip_id = clips::insert(
        &studio.pool,
        &NewClip {
            guild_id: studio.guild_id(),
            source_kind: link.kind,
            source_url: Some(link.url),
            external_id: Some(link.external_id),
            creator_discord_id: Some(viewer.discord_id()),
            broadcaster_id: None,
            credit_name: viewer.session.name(),
            credit_hidden: body.hide_credit,
            profile_url: None,
            consent_id,
            source_created_at: None,
        },
    )
    .await?;
    jobs::wake(&studio, kind::MEDIA_PROCESS);
    studio.events.publish("clip", clip_id, 0);
    Reply::new()
        .toast("Danke. Dein Clip wird jetzt geprüft. Den Stand siehst du unter „Meine Clips“.")
        .reset()
        .done()
}

#[derive(Debug, Deserialize)]
struct UploadedClipBody {
    upload_id: String,
    #[serde(default)]
    accept: bool,
    #[serde(default)]
    hide_credit: bool,
    license_version: String,
}

async fn submit_upload(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<UploadedClipBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Submit, Bucket::Write).await?;
    require_open(&studio)?;
    let consent_id = active_consent(
        &studio,
        viewer.discord_id(),
        body.accept,
        &body.license_version,
    )
    .await?;
    let finished = upload::finish(
        &studio,
        &body.upload_id,
        viewer.session.user_id,
        UploadKind::Clip,
    )
    .await?;
    let inserted = clips::insert_with(
        &studio.pool,
        &NewClip {
            guild_id: studio.guild_id(),
            source_kind: SourceKind::File,
            source_url: None,
            external_id: None,
            creator_discord_id: Some(viewer.discord_id()),
            broadcaster_id: None,
            credit_name: viewer.session.name(),
            credit_hidden: body.hide_credit,
            profile_url: None,
            consent_id,
            source_created_at: None,
        },
        |clip_id| media::stage_upload(&studio, clip_id, &finished),
    )
    .await;
    let clip_id = match inserted {
        Ok(id) => id,
        Err(dl_clip_studio::Error::Io(error)) => {
            tracing::error!(%error, "Clip Studio: Upload nicht übernommen");
            let _ = tokio::fs::remove_file(&finished.path).await;
            return Err(Fail::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Die Datei konnte nicht übernommen werden. Bitte lade den Clip erneut hoch.",
            ));
        }
        Err(error) => {
            let _ = tokio::fs::remove_file(&finished.path).await;
            return Err(error.into());
        }
    };
    jobs::wake(&studio, kind::MEDIA_PROCESS);
    studio.events.publish("clip", clip_id, 0);
    Reply::new()
        .toast("Upload fertig. Dein Clip wird jetzt geprüft.")
        .reset()
        .done()
}

async fn withdraw(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
) -> Out {
    let creator = session_guard(&studio, &headers).await?;
    let clip = clips::withdraw(&studio.pool, id, creator).await?;
    studio.events.publish("clip", clip.id, clip.revision);
    Reply::new()
        .html(fragments::my_clip_row(
            &clip,
            None,
            studio.cfg.max_upload_bytes,
        ))
        .toast("Clip zurückgezogen.")
        .done()
}

async fn card(studio: &Studio, clip: &Clip, viewer: &Viewer) -> ApiResult<Markup> {
    let rejections = clips::rejections(&studio.pool, &[clip.id]).await?;
    Ok(fragments::clip_card(
        clip,
        viewer,
        rejections.get(&clip.id),
        studio.cfg.max_upload_bytes,
    ))
}

async fn card_and_queue(studio: &Studio, clip: &Clip, viewer: &Viewer) -> ApiResult<Reply> {
    let queue = Queue::load(studio).await?;
    let card = card(studio, clip, viewer).await?;
    Ok(Reply::new().html(maud::html! { (card) (work_queue(&queue, viewer)) }))
}

async fn queue_section(State(studio): State<Shared>, headers: HeaderMap) -> Out {
    let viewer = read_guard(&studio, &headers, Action::ViewPool).await?;
    let queue = Queue::load(&studio).await?;
    Reply::new().html(work_queue(&queue, &viewer)).done()
}

async fn clip_row(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
) -> Out {
    let viewer = read_guard(&studio, &headers, Action::ViewPool).await?;
    let clip = clips::get(&studio.pool, id).await?;
    Reply::new()
        .html(card(&studio, &clip, &viewer).await?)
        .done()
}

async fn serve(path: std::path::PathBuf, request: Request) -> Response {
    match ServeFile::new(path).oneshot(request).await {
        Ok(response) => {
            let mut response = response.into_response();
            response.headers_mut().insert(
                CACHE_CONTROL,
                axum::http::HeaderValue::from_static("private, no-cache"),
            );
            response
        }
        Err(never) => match never {},
    }
}

async fn clip_viewable(
    studio: &Studio,
    headers: &HeaderMap,
    id: i64,
) -> ApiResult<dl_clip_studio::model::Clip> {
    let access = auth::resolve(studio, headers).await;
    let clip = clips::get(&studio.pool, id).await?;
    let pool_viewer = access
        .viewer()
        .is_some_and(|viewer| viewer.can(Action::ViewPool));
    let creator = access
        .session()
        .and_then(|session| i64::try_from(session.user_id).ok())
        .is_some_and(|user| clip.creator_discord_id == Some(user));
    if !(pool_viewer || creator) {
        return Err(access
            .require(Action::ViewPool)
            .err()
            .unwrap_or_else(Fail::forbidden));
    }
    Ok(clip)
}

async fn clip_files(
    studio: &Studio,
    headers: &HeaderMap,
    id: i64,
) -> ApiResult<dl_clip_studio::model::Clip> {
    let clip = clip_viewable(studio, headers, id).await?;
    if clip.state == ClipState::Erased.as_str() {
        return Err(Fail::new(StatusCode::NOT_FOUND, "Keine Datei vorhanden."));
    }
    Ok(clip)
}

async fn clip_media(
    State(studio): State<Shared>,
    ApiPath(id): ApiPath<i64>,
    request: Request,
) -> Response {
    let clip = match clip_files(&studio, request.headers(), id).await {
        Ok(clip) => clip,
        Err(fail) => return fail.into_response(),
    };
    let Some(relative) = clip.media_path else {
        return Fail::new(StatusCode::NOT_FOUND, "Keine Datei vorhanden.").into_response();
    };
    serve(studio.cfg.storage_root.join(relative), request).await
}

async fn clip_poster(
    State(studio): State<Shared>,
    ApiPath(id): ApiPath<i64>,
    request: Request,
) -> Response {
    if let Err(fail) = clip_files(&studio, request.headers(), id).await {
        return fail.into_response();
    }
    serve(media::poster_path(&studio, id), request).await
}

#[derive(Debug, Deserialize)]
struct ModerateBody {
    rev: i64,
    state: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    from: String,
}

fn decision<'a>(state: &str, reason: &'a str) -> ApiResult<clips::Decision<'a>> {
    match state {
        "ready" => Ok(clips::Decision::Approve),
        "blocked" if reason.trim().is_empty() => Err(Fail::bad_request(
            "Bitte schreib kurz, warum der Clip abgelehnt wird.",
        )),
        "blocked" if reason.chars().count() > 500 => Err(Fail::bad_request(
            "Der Grund darf höchstens 500 Zeichen lang sein.",
        )),
        "blocked" => Ok(clips::Decision::Reject(reason)),
        _ => Err(Fail::bad_request("Unbekannter Status.")),
    }
}

async fn moderate(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<ModerateBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Moderate, Bucket::Write).await?;
    let decision = decision(&body.state, &body.reason)?;
    let clip = clips::moderate(&studio.pool, id, body.rev, decision, viewer.discord_id()).await?;
    studio.events.publish("clip", clip.id, clip.revision);
    let toast = match decision {
        clips::Decision::Approve => "Clip freigegeben.",
        clips::Decision::Reject(_) => "Clip abgelehnt.",
    };
    let reply = card_and_queue(&studio, &clip, &viewer).await?.toast(toast);
    if body.from == "queue" {
        reply.refresh().done()
    } else {
        reply.done()
    }
}

#[derive(Debug, Deserialize)]
struct NotesBody {
    rev: i64,
    #[serde(default)]
    note: String,
    #[serde(default)]
    tags: String,
}

fn parse_tags(raw: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    raw.split(',')
        .map(|tag| tag.trim().chars().take(32).collect::<String>())
        .filter(|tag| !tag.is_empty() && seen.insert(tag.to_lowercase()))
        .take(10)
        .collect()
}

async fn notes(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<NotesBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    let note: String = body.note.trim().chars().take(500).collect();
    let note = (!note.is_empty()).then_some(note);
    let clip = clips::update_notes(
        &studio.pool,
        id,
        body.rev,
        note.as_deref(),
        &parse_tags(&body.tags),
    )
    .await?;
    studio.events.publish("clip", clip.id, clip.revision);
    card_and_queue(&studio, &clip, &viewer)
        .await?
        .toast("Gespeichert.")
        .done()
}

#[derive(Debug, Deserialize)]
struct BulkBody {
    #[serde(default)]
    ids: Vec<i64>,
    action: String,
    project_id: Option<i64>,
    #[serde(default)]
    reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Skip {
    NoMedia,
    Pending,
    Duplicate,
    Locked,
    Changed,
    Failed,
}

impl Skip {
    fn text(self, count: usize) -> &'static str {
        match self {
            Self::NoMedia => "ohne Videodatei",
            Self::Pending if count == 1 => "wird noch geprüft",
            Self::Pending => "werden noch geprüft",
            Self::Duplicate => "doppelt eingereicht",
            Self::Locked => "nicht mehr zu entscheiden",
            Self::Changed => "gerade von jemand anderem geändert",
            Self::Failed => "wegen eines technischen Fehlers",
        }
    }
}

#[derive(Debug, Default)]
struct BulkOutcome {
    changed: usize,
    skipped: BTreeMap<Skip, usize>,
}

impl BulkOutcome {
    fn text(&self, total: usize) -> String {
        let noun = if total == 1 { "Clip" } else { "Clips" };
        let head = format!("{} von {total} {noun} geändert.", self.changed);
        if self.skipped.is_empty() {
            return head;
        }
        let reasons: Vec<String> = self
            .skipped
            .iter()
            .map(|(skip, count)| format!("{count} {}", skip.text(*count)))
            .collect();
        format!("{head} Übersprungen: {}.", reasons.join(", "))
    }
}

fn skip_reason(clip: &Clip, decision: clips::Decision<'_>) -> Option<Skip> {
    match ClipState::parse(&clip.state) {
        Some(ClipState::Ready | ClipState::Blocked | ClipState::Quarantine) => {
            let approve = matches!(decision, clips::Decision::Approve);
            (approve && clip.media_path.is_none()).then_some(Skip::NoMedia)
        }
        Some(ClipState::Processing) => Some(Skip::Pending),
        Some(ClipState::Withdrawn | ClipState::Published | ClipState::Erased) | None => {
            Some(Skip::Locked)
        }
    }
}

fn skip_error(id: i64, error: dl_clip_studio::Error) -> Skip {
    match error {
        dl_clip_studio::Error::Duplicate => Skip::Duplicate,
        dl_clip_studio::Error::Conflict => Skip::Changed,
        dl_clip_studio::Error::NotFound => Skip::Locked,
        error => {
            tracing::error!(%error, clip_id = id, "Clip Studio: Sammelentscheidung fehlgeschlagen");
            Skip::Failed
        }
    }
}

async fn moderate_latest(
    studio: &Studio,
    id: i64,
    decision: clips::Decision<'_>,
    actor_id: i64,
) -> Result<Clip, Skip> {
    let clip = clips::get(&studio.pool, id)
        .await
        .map_err(|error| skip_error(id, error))?;
    if let Some(skip) = skip_reason(&clip, decision) {
        return Err(skip);
    }
    clips::moderate(&studio.pool, id, clip.revision, decision, actor_id)
        .await
        .map_err(|error| skip_error(id, error))
}

async fn bulk(State(studio): State<Shared>, headers: HeaderMap, Json(body): Json<BulkBody>) -> Out {
    if body.ids.is_empty() || body.ids.len() > 50 {
        return Err(Fail::bad_request("Bitte 1 bis 50 Clips auswählen."));
    }
    match body.action.as_str() {
        "ready" | "blocked" => {
            let viewer = write_guard(&studio, &headers, Action::Moderate, Bucket::Write).await?;
            let decision = decision(&body.action, &body.reason)?;
            let mut outcome = BulkOutcome::default();
            for id in &body.ids {
                match moderate_latest(&studio, *id, decision, viewer.discord_id()).await {
                    Ok(clip) => {
                        studio.events.publish("clip", clip.id, clip.revision);
                        outcome.changed += 1;
                    }
                    Err(skip) => *outcome.skipped.entry(skip).or_default() += 1,
                }
            }
            Reply::new()
                .toast(&outcome.text(body.ids.len()))
                .refresh()
                .done()
        }
        "add" => {
            write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
            let project_id = body
                .project_id
                .ok_or_else(|| Fail::bad_request("Bitte ein Projekt wählen."))?;
            let (project, items) = projects::get(&studio.pool, project_id).await?;
            let mut ordered: Vec<i64> = items.iter().map(|item| item.clip_id).collect();
            for id in &body.ids {
                if !ordered.contains(id) {
                    ordered.push(*id);
                }
            }
            let updated =
                projects::set_items(&studio.pool, project.id, project.revision, &ordered).await?;
            studio
                .events
                .publish("project", updated.id, updated.revision);
            Reply::new()
                .toast(&format!("Zu „{}“ hinzugefügt.", updated.title))
                .refresh()
                .done()
        }
        _ => Err(Fail::bad_request("Unbekannte Aktion.")),
    }
}

#[derive(Debug, Deserialize)]
struct ProjectBody {
    #[serde(default)]
    rev: i64,
    title: String,
    #[serde(default)]
    intro: String,
}

fn clean_intro(raw: &str) -> Option<String> {
    let intro: String = raw.trim().chars().take(1000).collect();
    (!intro.is_empty()).then_some(intro)
}

async fn create_project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<ProjectBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    let title: String = body.title.trim().chars().take(100).collect();
    let project = projects::create(
        &studio.pool,
        studio.guild_id(),
        &title,
        clean_intro(&body.intro).as_deref(),
        viewer.discord_id(),
    )
    .await?;
    Reply::new()
        .redirect(pages::path(&format!("/studio/projekte/{}", project.id)))
        .done()
}

async fn update_project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<ProjectBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    let title: String = body.title.trim().chars().take(100).collect();
    let project = projects::update(
        &studio.pool,
        id,
        body.rev,
        &title,
        clean_intro(&body.intro).as_deref(),
        Some(viewer.discord_id()),
    )
    .await?;
    studio
        .events
        .publish("project", project.id, project.revision);
    Reply::new()
        .toast("Gespeichert.")
        .rev(project.revision)
        .done()
}

#[derive(Debug, Deserialize)]
struct ItemsBody {
    rev: i64,
    #[serde(default)]
    clip_ids: Vec<i64>,
}

async fn set_items(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<ItemsBody>,
) -> Out {
    write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    projects::set_items(&studio.pool, id, body.rev, &body.clip_ids).await?;
    let (project, items) = projects::get(&studio.pool, id).await?;
    studio
        .events
        .publish("project", project.id, project.revision);
    let step = steps::load(&studio, &project, &items).await?;
    Reply::new()
        .html(maud::html! {
            (fragments::project_items(&project, &items, true))
            (steps::step_list(&project, !items.is_empty(), step))
        })
        .rev(project.revision)
        .done()
}

async fn project_steps(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
) -> Out {
    read_guard(&studio, &headers, Action::BuildProject).await?;
    let (project, items) = projects::get(&studio.pool, id).await?;
    let step = steps::load(&studio, &project, &items).await?;
    Reply::new()
        .html(steps::step_list(&project, !items.is_empty(), step))
        .done()
}

#[derive(Debug, Deserialize)]
struct RevBody {
    rev: i64,
}

async fn complete_project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<RevBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    let project = projects::complete(&studio.pool, id, body.rev, viewer.discord_id()).await?;
    studio
        .events
        .publish("project", project.id, project.revision);
    Reply::new().toast("Projekt abgeschlossen.").reload().done()
}

async fn reopen_project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<RevBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::BuildProject, Bucket::Write).await?;
    let project = projects::reopen(&studio.pool, id, body.rev, viewer.discord_id()).await?;
    studio
        .events
        .publish("project", project.id, project.revision);
    let (project, items) = projects::get(&studio.pool, id).await?;
    let progress = steps::load(&studio, &project, &items).await?;
    Reply::new()
        .toast(progress.reopened_text())
        .redirect(pages::path(&format!("/studio/projekte/{id}")))
        .done()
}

async fn export_zip(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
) -> Response {
    let access = auth::resolve(&studio, &headers).await;
    let here = pages::path(&format!("/studio/projekte/{id}"));
    match export_stream(&studio, &access, id).await {
        Ok(response) => response,
        Err(fail) => pages::download_failure(&studio, &access, &here, fail),
    }
}

async fn export_stream(studio: &Shared, access: &auth::Access, id: i64) -> ApiResult<Response> {
    let actor = access.require(Action::Export)?.discord_id();
    let bundle = projects::load_export(&studio.pool, id).await?;
    let root = studio.cfg.storage_root.clone();
    let missing = missing_media(&bundle, &root).await;
    if !missing.is_empty() {
        return Err(dl_clip_studio::Error::Unusable(missing).into());
    }
    let filename = format!(
        "community-clips-{}-{}.zip",
        id,
        export::slug(&bundle.project.title)
    );
    let (mut writer, reader) = tokio::io::duplex(256 * 1024);
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<bool>();
    let studio = Shared::clone(studio);
    tokio::spawn(async move {
        let result = export::write_zip(&mut writer, &bundle, root, None).await;
        if result.is_ok() {
            note_export(&studio, &bundle, actor).await;
        }
        if let Err(error) = &result {
            tracing::warn!(%error, project_id = id, "Clip Studio: Schnittpaket abgebrochen");
        }
        let _ = done_tx.send(result.is_ok());
    });
    let tail = futures_util::stream::once(async move {
        match done_rx.await {
            Ok(true) => None,
            _ => Some(Err(std::io::Error::other("Schnittpaket abgebrochen"))),
        }
    })
    .filter_map(std::future::ready);
    let body = ReaderStream::new(reader).chain(tail);
    Ok((
        [
            (CONTENT_TYPE, "application/zip".to_string()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(body),
    )
        .into_response())
}

async fn note_export(studio: &Studio, bundle: &export::Bundle, actor: i64) {
    let project = &bundle.project;
    let clip_ids: Vec<i64> = bundle.clips.iter().map(|clip| clip.clip_id).collect();
    match projects::record_export(&studio.pool, project.id, &clip_ids, actor).await {
        Ok(true) => studio
            .events
            .publish("project", project.id, project.revision),
        Ok(false) => {
            tracing::info!(
                project_id = project.id,
                "Clip Studio: Schnittpaket enthält einen gelöschten Clip"
            );
        }
        Err(error) => {
            tracing::warn!(%error, project_id = project.id, "Clip Studio: Schnittpaket nicht vermerkt");
        }
    }
}

async fn missing_media(bundle: &export::Bundle, root: &std::path::Path) -> Vec<i64> {
    let mut missing = Vec::new();
    for clip in &bundle.clips {
        if !media::is_stored(root, clip.media_path.as_deref()).await {
            missing.push(clip.clip_id);
        }
    }
    missing
}

#[derive(Debug, Deserialize)]
struct PublicationBody {
    project_id: i64,
    project_rev: i64,
    upload_id: String,
    #[serde(default)]
    thumbnail_upload_id: Option<String>,
}

async fn create_publication(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<PublicationBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Publish, Bucket::Write).await?;
    if !studio.youtube_ready() {
        return Err(Fail::new(
            StatusCode::SERVICE_UNAVAILABLE,
            upload::YOUTUBE_PENDING,
        ));
    }
    let owner = viewer.session.user_id;
    let thumbnail = match body
        .thumbnail_upload_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        Some(id) => Some(upload::finish_thumbnail(&studio, id, owner).await?),
        None => None,
    };
    let finished = match upload::finish(&studio, &body.upload_id, owner, UploadKind::Final).await {
        Ok(finished) => finished,
        Err(fail) => {
            discard(thumbnail.as_ref().map(|thumb| thumb.path.clone())).await;
            return Err(fail);
        }
    };
    let relative = format!("finals/{}.mp4", body.upload_id);
    let thumbnail_relative = thumbnail
        .as_ref()
        .map(|thumb| upload::thumbnail_relative(&relative, &thumb.ext));
    let stored = adopt_final(
        &studio,
        &finished,
        &relative,
        thumbnail.as_ref().zip(thumbnail_relative.as_deref()),
    )
    .await;
    if let Err(fail) = stored {
        discard(thumbnail.as_ref().map(|thumb| thumb.path.clone())).await;
        discard(Some(finished.path.clone())).await;
        return Err(fail);
    }
    let created = publications::create(
        &studio.pool,
        body.project_id,
        body.project_rev,
        &relative,
        viewer.discord_id(),
    )
    .await;
    let publication = match created {
        Ok(publication) => publication,
        Err(error) => {
            discard(Some(studio.cfg.storage_root.join(&relative))).await;
            discard(thumbnail_relative.map(|path| studio.cfg.storage_root.join(path))).await;
            return Err(error.into());
        }
    };
    jobs::wake(&studio, kind::PUBLISH_UPLOAD);
    studio
        .events
        .publish("publication", publication.id, publication.revision);
    Reply::new()
        .toast("Video übernommen. Der Upload zu YouTube läuft.")
        .reload()
        .done()
}

async fn discard(path: Option<std::path::PathBuf>) {
    if let Some(path) = path {
        let _ = tokio::fs::remove_file(path).await;
    }
}

async fn adopt_final(
    studio: &Studio,
    finished: &upload::Finished,
    relative: &str,
    thumbnail: Option<(&upload::Finished, &str)>,
) -> ApiResult<()> {
    let root = &studio.cfg.storage_root;
    tokio::fs::rename(&finished.path, root.join(relative))
        .await
        .map_err(|error| {
            tracing::error!(%error, "Clip Studio: finales Video nicht übernommen");
            Fail::internal()
        })?;
    if let Some((thumb, thumb_relative)) = thumbnail {
        if let Err(error) = tokio::fs::rename(&thumb.path, root.join(thumb_relative)).await {
            tracing::error!(%error, "Clip Studio: Vorschaubild nicht übernommen");
            discard(Some(root.join(relative))).await;
            return Err(Fail::internal());
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
struct ScheduleBody {
    rev: i64,
    #[serde(default)]
    at: String,
    #[serde(default)]
    now: Option<String>,
}

fn schedule_failure(error: dl_clip_studio::Error) -> Fail {
    let blocked = matches!(error, dl_clip_studio::Error::Unusable(_));
    let fail = Fail::from(error);
    if blocked {
        fail.show_current_state()
    } else {
        fail
    }
}

async fn schedule(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<ScheduleBody>,
) -> Out {
    write_guard(&studio, &headers, Action::Publish, Bucket::Write).await?;
    let now = Utc::now();
    let at = if body.now.as_deref() == Some("true") {
        now
    } else {
        pages::parse_berlin_input(&body.at)
            .ok_or_else(|| Fail::bad_request("Bitte Datum und Uhrzeit angeben."))?
    };
    if at < now - chrono::Duration::minutes(1) {
        return Err(Fail::bad_request(
            "Der Zeitpunkt liegt in der Vergangenheit.",
        ));
    }
    let publication = publications::schedule(&studio.pool, id, body.rev, at)
        .await
        .map_err(schedule_failure)?;
    studio
        .events
        .publish("publication", publication.id, publication.revision);
    studio.fast_wake.notify_one();
    Reply::new()
        .html(pages::publication_view(&studio, publication.id).await?)
        .toast("Veröffentlichung geplant.")
        .done()
}

async fn cancel(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<RevBody>,
) -> Out {
    write_guard(&studio, &headers, Action::Publish, Bucket::Write).await?;
    let publication = publications::unschedule(&studio.pool, id, body.rev).await?;
    studio
        .events
        .publish("publication", publication.id, publication.revision);
    Reply::new()
        .html(pages::publication_view(&studio, publication.id).await?)
        .toast("Planung aufgehoben.")
        .done()
}

async fn discard_publication(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
    Json(body): Json<RevBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Publish, Bucket::Write).await?;
    let publication =
        publications::discard(&studio.pool, id, body.rev, viewer.discord_id()).await?;
    jobs::wake(&studio, kind::PUBLISH_CLEANUP);
    studio
        .events
        .publish("publication", publication.id, publication.revision);
    Reply::new().toast("Video verworfen.").reload().done()
}

async fn publication_row(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(id): ApiPath<i64>,
) -> Out {
    read_guard(&studio, &headers, Action::Publish).await?;
    Reply::new()
        .html(pages::publication_view(&studio, id).await?)
        .done()
}

#[derive(Debug, Deserialize)]
struct SettingsBody {
    rev: i64,
    #[serde(default)]
    enabled: bool,
    #[serde(default, deserialize_with = "snowflake")]
    cutter_role_id: Option<i64>,
    #[serde(default, deserialize_with = "snowflake")]
    mod_role_id: Option<i64>,
    #[serde(default, deserialize_with = "snowflake")]
    submit_channel_id: Option<i64>,
    #[serde(default, deserialize_with = "snowflake")]
    announce_channel_id: Option<i64>,
    #[serde(default, deserialize_with = "snowflake")]
    team_channel_id: Option<i64>,
    #[serde(default)]
    community_name: String,
    #[serde(default)]
    pitch: String,
    #[serde(default)]
    invite_url: String,
    #[serde(default)]
    hashtags: String,
    #[serde(default)]
    license_version: String,
}

fn snowflake<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<String> = Option::deserialize(deserializer)?;
    match raw.as_deref().map(str::trim) {
        None | Some("") => Ok(None),
        Some(text) => text.parse().map(Some).map_err(serde::de::Error::custom),
    }
}

fn optional_text(raw: &str, max: usize) -> Option<String> {
    let text: String = raw.trim().chars().take(max).collect();
    (!text.is_empty()).then_some(text)
}

async fn update_settings(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<SettingsBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Configure, Bucket::Write).await?;
    if !studio.guild_cached() {
        return Err(Fail::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Der Bot hat den Discord-Server gerade nicht geladen. Bitte in ein paar Minuten erneut speichern.",
        ));
    }
    let invite_url = optional_text(&body.invite_url, 200);
    if invite_url
        .as_deref()
        .is_some_and(|url| !url.starts_with("https://"))
    {
        return Err(Fail::bad_request(
            "Der Einladungslink muss mit https:// beginnen.",
        ));
    }
    let before = studio.settings();
    let patch = SettingsPatch {
        cutter_role_id: body.cutter_role_id,
        mod_role_id: body.mod_role_id,
        submit_channel_id: body.submit_channel_id,
        announce_channel_id: body.announce_channel_id,
        team_channel_id: body.team_channel_id,
        community_name: optional_text(&body.community_name, 80),
        pitch: optional_text(&body.pitch, 500),
        invite_url,
        hashtags: parse_tags(&body.hashtags)
            .into_iter()
            .map(|tag| tag.trim_start_matches('#').to_string())
            .collect(),
        license_version: optional_text(&body.license_version, 64)
            .or(before.license_version.clone()),
        enabled: body.enabled,
    };
    let saved = settings_store::update(
        &studio.pool,
        studio.guild_id(),
        body.rev,
        &patch,
        viewer.discord_id(),
    )
    .await?;
    studio.store_settings(saved.clone());
    jobs::wake(&studio, kind::SUBMIT_PANEL);
    Reply::new()
        .toast("Einstellungen gespeichert.")
        .rev(saved.revision)
        .done()
}

async fn revoke_consent(State(studio): State<Shared>, headers: HeaderMap) -> Out {
    let discord_id = session_guard(&studio, &headers).await?;
    let outcome = consent::revoke(
        &studio.pool,
        SubjectKind::Discord,
        &discord_id.to_string(),
        Some(discord_id),
    )
    .await?;
    for clip_id in &outcome.withdrawn_clip_ids {
        studio.events.publish("clip", *clip_id, 0);
    }
    Reply::new().toast("Zustimmung widerrufen.").reload().done()
}

#[derive(Debug, Deserialize)]
struct EraseBody {
    #[serde(default)]
    confirm: String,
}

async fn erase(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<EraseBody>,
) -> Out {
    let discord_id = session_guard(&studio, &headers).await?;
    if body.confirm != "true" {
        return Err(Fail::bad_request("Bitte die Löschung bestätigen."));
    }
    let mut tx = studio
        .pool
        .begin()
        .await
        .map_err(dl_clip_studio::Error::from)?;
    let counts = privacy::erase(&mut tx, discord_id).await?;
    tx.commit().await.map_err(dl_clip_studio::Error::from)?;
    jobs::wake(&studio, kind::MEDIA_PURGE);
    tracing::info!(
        steps = counts.len(),
        "Clip Studio: Daten auf Wunsch gelöscht"
    );
    Reply::new()
        .toast("Deine Daten wurden gelöscht.")
        .reload()
        .done()
}

async fn export_me(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    let access = auth::resolve(&studio, &headers).await;
    match export_me_body(&studio, &access).await {
        Ok(response) => response,
        Err(fail) => pages::download_failure(&studio, &access, &pages::path("/meine-clips"), fail),
    }
}

async fn export_me_body(studio: &Studio, access: &auth::Access) -> ApiResult<Response> {
    let session = access.session().ok_or_else(|| {
        Fail::new(
            StatusCode::UNAUTHORIZED,
            "Bitte zuerst mit Discord anmelden.",
        )
    })?;
    studio.limiter.hit(session.user_id, Bucket::Write)?;
    let discord_id = i64::try_from(session.user_id).map_err(|_| Fail::forbidden())?;
    let data = privacy::export(&studio.pool, discord_id).await?;
    let body = serde_json::to_vec_pretty(&data).map_err(|_| Fail::internal())?;
    Ok((
        [
            (CONTENT_TYPE, "application/json; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=\"community-clips-daten.json\"",
            ),
            (CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response())
}

#[derive(Debug, Deserialize)]
struct VoteBody {
    clip_id: i64,
}

async fn cast_vote(
    State(studio): State<Shared>,
    headers: HeaderMap,
    ApiPath(publication_id): ApiPath<i64>,
    Json(body): Json<VoteBody>,
) -> Out {
    let viewer = write_guard(&studio, &headers, Action::Vote, Bucket::Write).await?;
    voting::cast(
        &studio.pool,
        publication_id,
        viewer.discord_id(),
        body.clip_id,
        Utc::now(),
    )
    .await?;
    let (publication, items) = publications::get(&studio.pool, publication_id).await?;
    let tally = voting::tally_for(&studio.pool, publication_id, viewer.discord_id()).await?;
    let choices: Vec<(i64, String)> = items
        .into_iter()
        .map(|item| (item.clip_id, item.public_name()))
        .collect();
    Reply::new()
        .html(fragments::vote_panel(
            &publication,
            tally.as_ref(),
            &choices,
            true,
            &[],
        ))
        .toast("Deine Stimme ist gespeichert.")
        .done()
}

async fn health() -> Json<Value> {
    let missing: Vec<&str> = route_probe::missing()
        .iter()
        .map(|route| route.path)
        .collect();
    Json(json!({ "ready": true, "missing_routes": missing }))
}

fn api_path(rest: &str) -> String {
    format!("{BASE}/api{rest}")
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route(&api_path("/health"), get(health))
        .route(&api_path("/events"), get(events::stream))
        .route(&api_path("/uploads"), post(upload::start))
        .route(
            &api_path("/uploads/{id}"),
            get(upload::status)
                .put(upload::chunk)
                .layer(DefaultBodyLimit::max(upload::CHUNK_MAX + 64 * 1024)),
        )
        .route(&api_path("/clips/link"), post(submit_link))
        .route(&api_path("/clips/upload"), post(submit_upload))
        .route(&api_path("/clips/bulk"), post(bulk))
        .route(&api_path("/queue"), get(queue_section))
        .route(&api_path("/clips/{id}/row"), get(clip_row))
        .route(&api_path("/clips/{id}/media"), get(clip_media))
        .route(&api_path("/clips/{id}/poster"), get(clip_poster))
        .route(&api_path("/clips/{id}/withdraw"), post(withdraw))
        .route(&api_path("/clips/{id}/moderate"), post(moderate))
        .route(&api_path("/clips/{id}/notes"), post(notes))
        .route(&api_path("/projects"), post(create_project))
        .route(&api_path("/projects/{id}"), post(update_project))
        .route(&api_path("/projects/{id}/items"), post(set_items))
        .route(&api_path("/projects/{id}/steps"), get(project_steps))
        .route(&api_path("/projects/{id}/complete"), post(complete_project))
        .route(&api_path("/projects/{id}/reopen"), post(reopen_project))
        .route(&api_path("/projects/{id}/export.zip"), get(export_zip))
        .route(&api_path("/publications"), post(create_publication))
        .route(&api_path("/publications/{id}/row"), get(publication_row))
        .route(&api_path("/publications/{id}/schedule"), post(schedule))
        .route(&api_path("/publications/{id}/cancel"), post(cancel))
        .route(
            &api_path("/publications/{id}/discard"),
            post(discard_publication),
        )
        .route(&api_path("/settings"), post(update_settings))
        .route(&api_path("/me/consent/revoke"), post(revoke_consent))
        .route(&api_path("/me/erase"), post(erase))
        .route(&api_path("/me/export"), get(export_me))
        .route(&api_path("/votes/{publication}"), post(cast_vote))
}
