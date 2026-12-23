use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use dl_clip_studio::model::{
    outbox_kind, Action, Clip, ClipState, FailedJob, PoolFilter, Project, ProjectItem,
    ProjectState, Publication, SourceKind,
};
use dl_clip_studio::store::publications::{self, BlockedClip};
use dl_clip_studio::store::{clips, outbox, projects};
use maud::{html, Markup};
use serde::Deserialize;
use serenity::all::{ChannelType, GuildId};

use super::fragments::{self, api};
use super::queue::{work_queue, Queue};
use super::steps::{self, Fix, Progress, Standing};
use super::{berlin_date, gate, path, Ctx, Nav, PageParams, PagePath};
use crate::clip_studio::auth::Viewer;
use crate::clip_studio::{media, route_probe, Shared, Studio};

#[derive(Debug, Default, Deserialize)]
pub struct PoolQuery {
    pub state: Option<String>,
    pub source: Option<String>,
    pub before: Option<i64>,
}

const STATE_FILTERS: [(&str, &str); 6] = [
    ("", "Alle außer wartenden"),
    ("quarantine", "Wartet auf Moderation"),
    ("ready", "Bereit"),
    ("processing", "Wird geprüft"),
    ("blocked", "Abgelehnt"),
    ("published", "Im Video"),
];

const SOURCE_FILTERS: [(&str, &str); 5] = [
    ("", "Alle Quellen"),
    ("file", "Upload"),
    ("twitch", "Twitch"),
    ("medal", "Medal"),
    ("youtube", "YouTube"),
];

fn select(name: &str, label: &str, options: &[(&str, &str)], current: &str) -> Markup {
    html! {
        label class="ccs-field" {
            span { (label) }
            select name=(name) {
                @for (value, text) in options {
                    option value=(value) selected[*value == current] { (text) }
                }
            }
        }
    }
}

pub async fn pool(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PageParams(query): PageParams<PoolQuery>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/studio");
    let viewer = match gate(&ctx.access, Action::ViewPool, &here) {
        Ok(viewer) => viewer.clone(),
        Err(markup) => return ctx.page("Studio", Nav::Studio, &here, markup),
    };
    let state = query.state.clone().unwrap_or_default();
    let source = query.source.clone().unwrap_or_default();
    let filter = PoolFilter {
        state: ClipState::parse(&state),
        source_kind: SourceKind::parse(&source),
        before_id: query.before,
        hide_waiting: ClipState::parse(&state).is_none(),
    };
    let page = match clips::list_pool(&ctx.studio.pool, ctx.studio.guild_id(), &filter).await {
        Ok(page) => page,
        Err(error) => return ctx.fail(error),
    };
    let open_projects = if viewer.can(Action::BuildProject) {
        match projects::list(&ctx.studio.pool, ctx.studio.guild_id(), None).await {
            Ok(page) => page.rows,
            Err(error) => return ctx.fail(error),
        }
    } else {
        Vec::new()
    };
    let ids: Vec<i64> = page.rows.iter().map(|clip| clip.id).collect();
    let rejections = match clips::rejections(&ctx.studio.pool, &ids).await {
        Ok(rejections) => rejections,
        Err(error) => return ctx.fail(error),
    };
    let queue = match Queue::load(&ctx.studio).await {
        Ok(queue) => queue,
        Err(error) => return ctx.fail(error),
    };
    let active = match active_projects(&ctx.studio, &open_projects).await {
        Ok(active) => active,
        Err(error) => return ctx.fail(error),
    };
    let failures = match visible_failures(&ctx.studio, &viewer).await {
        Ok(failures) => failures,
        Err(error) => return ctx.fail(error),
    };
    let next = page.next_before_id.map(|before| {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        if !state.is_empty() {
            params.append_pair("state", &state);
        }
        if !source.is_empty() {
            params.append_pair("source", &source);
        }
        params.append_pair("before", &before.to_string());
        format!("{here}?{}#archiv", params.finish())
    });
    let body = html! {
        h1 class="ccs-h1-compact" { "Studio" }
        (work_queue(&queue, &viewer))
        @if viewer.can(Action::BuildProject) { (project_panel(&active, &open_projects)) }
        (failed_jobs(&failures))
        @if queue.counts.total > 0 {
            section class="ccs-section" id="archiv" aria-labelledby="archiv-title" {
                (super::section_head("archiv-title", "Archiv"))
                form class="ccs-toolbar" method="get" action={ (here) "#archiv" } {
                    (select("state", "Status", &STATE_FILTERS, &state))
                    (select("source", "Quelle", &SOURCE_FILTERS, &source))
                    label class="ccs-field ccs-field-search" {
                        span { "Auf dieser Seite suchen" }
                        span class="ccs-search" {
                            (super::icon("search"))
                            input type="search" placeholder="Name, Notiz oder Tag" autocomplete="off" data-card-search;
                        }
                    }
                    button class="ccs-btn" { "Filtern" }
                }
                p class="ccs-meta ccs-search-empty" data-card-search-empty hidden { "Auf dieser Seite passt kein Clip zur Suche." }
                @if page.rows.is_empty() {
                    p class="ccs-empty" { (archive_empty(filter.hide_waiting && source.is_empty() && query.before.is_none())) }
                } @else {
                    div class="ccs-grid" data-live="clip" {
                        @for clip in &page.rows { (fragments::clip_card(clip, &viewer, rejections.get(&clip.id), ctx.studio.cfg.max_upload_bytes)) }
                    }
                    @if let Some(next) = next {
                        p { a class="ccs-btn ccs-btn-quiet" href=(next) { "Ältere Clips" } }
                    }
                }
            }
            (bulk_bar(&viewer, &open_projects))
        }
    };
    ctx.page("Studio", Nav::Studio, &here, body)
}

fn archive_empty(unfiltered: bool) -> &'static str {
    if unfiltered {
        "Noch ist kein Clip entschieden. Freigegebene und abgelehnte Clips erscheinen hier."
    } else {
        "Keine Clips für diesen Filter."
    }
}

const ACTIVE_PROJECTS: usize = 5;

struct ActiveProject {
    project: Project,
    extent: String,
    step: Progress,
}

async fn active_projects(
    studio: &Studio,
    all: &[Project],
) -> dl_clip_studio::Result<Vec<ActiveProject>> {
    let mut active = Vec::new();
    for project in all
        .iter()
        .filter(|project| project.state != ProjectState::Published.as_str())
        .take(ACTIVE_PROJECTS)
    {
        let (project, items) = projects::get(&studio.pool, project.id).await?;
        let step = steps::load(studio, &project, &items).await?;
        active.push(ActiveProject {
            extent: steps::extent(&items),
            step,
            project,
        });
    }
    Ok(active)
}

fn project_panel(active: &[ActiveProject], all: &[Project]) -> Markup {
    let others: Vec<_> = all
        .iter()
        .filter(|project| !active.iter().any(|entry| entry.project.id == project.id))
        .collect();
    html! {
        section class="ccs-panel" aria-labelledby="projects-title" {
            h2 id="projects-title" { "Offene Projekte" }
            @if active.is_empty() {
                p class="ccs-meta" { "Gerade ist kein Projekt offen. Leg eins an und füge ihm freigegebene Clips aus dem Archiv hinzu." }
            } @else {
                ul class="ccs-list" {
                    @for entry in active {
                        li class="ccs-row ccs-project-row" {
                            div class="ccs-grow" {
                                a class="ccs-row-link" href=(path(&format!("/studio/projekte/{}", entry.project.id))) { strong { (entry.project.title) } }
                                p class="ccs-meta" { (entry.extent) }
                            }
                            span class={ "ccs-badge ccs-badge-project-" (entry.project.state) } { (project_state(&entry.project.state)) }
                            p class="ccs-project-next" { span class="ccs-meta" { "Nächster Schritt" } " " (entry.step.next_text()) }
                        }
                    }
                }
            }
            form class="ccs-joined ccs-new-project" data-api=(format!("POST {}", api("/projects"))) {
                label class="ccs-sr" for="new-project" { "Titel für neues Projekt" }
                input id="new-project" name="title" required maxlength="100" placeholder="Titel für ein neues Projekt";
                button class="ccs-btn" { "Projekt anlegen" }
            }
            @if !others.is_empty() {
                details class="ccs-notes" {
                    summary { "Weitere Projekte (" (others.len()) ")" }
                    ul class="ccs-list" {
                        @for project in others {
                            li class="ccs-row" {
                                a class="ccs-grow ccs-row-link" href=(path(&format!("/studio/projekte/{}", project.id))) { strong { (project.title) } }
                                span class="ccs-meta" { (project_state(&project.state)) " · " (berlin_date(project.updated_at)) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn project_state(state: &str) -> &'static str {
    match ProjectState::parse(state) {
        Some(ProjectState::Open) => "In Arbeit",
        Some(ProjectState::Completed) => "Fertig zum Veröffentlichen",
        Some(ProjectState::Published) => "Veröffentlicht",
        None => "Unbekannt",
    }
}

fn bulk_bar(viewer: &Viewer, open_projects: &[dl_clip_studio::model::Project]) -> Markup {
    let editable: Vec<_> = open_projects
        .iter()
        .filter(|project| project.state == ProjectState::Open.as_str())
        .collect();
    html! {
        form id="ccs-bulk" class="ccs-bulk" data-api=(format!("POST {}", api("/clips/bulk"))) data-bulk {
            span class="ccs-bulk-count" aria-live="polite" { "0 ausgewählt" }
            @if viewer.can(Action::Moderate) {
                button class="ccs-btn" name="action" value="ready" { "Freigeben" }
                details class="ccs-reject" {
                    summary class="ccs-btn ccs-btn-danger" { "Ablehnen" }
                    div class="ccs-stack" {
                        label for="bulk-reason" { "Grund für alle ausgewählten Clips" }
                        textarea id="bulk-reason" name="reason" rows="2" maxlength="500" aria-describedby="bulk-reason-hint" {}
                        p id="bulk-reason-hint" class="ccs-meta" { "Einsender sehen den Text in „Meine Clips“ und im Daten-Download. Bei Clips ohne Einsender sieht ihn im Daten-Download, wer den Twitch-Kanal verknüpft hat." }
                        button class="ccs-btn ccs-btn-danger" name="action" value="blocked" { "Ausgewählte ablehnen" }
                    }
                }
            }
            @if viewer.can(Action::BuildProject) && !editable.is_empty() {
                label class="ccs-sr" for="bulk-project" { "Projekt" }
                select id="bulk-project" name="project_id" data-int {
                    @for project in &editable { option value=(project.id) { (project.title) } }
                }
                button class="ccs-btn ccs-btn-primary" name="action" value="add" { "Zum Projekt" }
            }
        }
    }
}

pub async fn clip(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/studio/clips/{id}"));
    if let Err(markup) = gate(&ctx.access, Action::ViewPool, &here) {
        return ctx.page("Clip", Nav::Studio, &here, markup);
    }
    let clip = match clips::get(&ctx.studio.pool, id).await {
        Ok(clip) => clip,
        Err(dl_clip_studio::Error::NotFound) => {
            return super::not_found_page(&ctx.studio, &ctx.access)
        }
        Err(error) => return ctx.fail(error),
    };
    if clip.state == ClipState::Erased.as_str() {
        return super::not_found_page(&ctx.studio, &ctx.access);
    }
    let lost = fragments::has_media(&clip)
        && !media::is_stored(&ctx.studio.cfg.storage_root, clip.media_path.as_deref()).await;
    let body = clip_view(&clip, lost);
    ctx.page("Clip", Nav::Studio, &here, body)
}

fn clip_view(clip: &Clip, lost: bool) -> Markup {
    let id = clip.id;
    html! {
        p { a class="ccs-row-link" href=(path(&format!("/studio#clip-{id}"))) { "Zurück zum Studio" } }
        h1 class="ccs-h1-compact" { "Clip " (id) " von " (clip.credit_name) }
        section class="ccs-panel ccs-stack" {
            @if lost {
                p class="ccs-callout" { "Die Videodatei zu diesem Clip liegt nicht mehr auf dem Server. Bitte melde das dem Server-Owner." }
            } @else {
                (fragments::player(clip))
            }
            (fragments::clip_facts(clip))
            (fragments::original_link(clip))
        }
    }
}

pub async fn project(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/studio/projekte/{id}"));
    if let Err(markup) = gate(&ctx.access, Action::BuildProject, &here) {
        return ctx.page("Projekt", Nav::Studio, &here, markup);
    }
    let (project, items) = match projects::get(&ctx.studio.pool, id).await {
        Ok(found) => found,
        Err(error) => return ctx.fail(error),
    };
    let step = match steps::load(&ctx.studio, &project, &items).await {
        Ok(step) => step,
        Err(error) => return ctx.fail(error),
    };
    let open = project.state == ProjectState::Open.as_str();
    let body = html! {
        p { a class="ccs-row-link" href=(path("/studio")) { "Zurück zum Studio" } }
        h1 class="ccs-h1-compact" { (project.title) }
        p class="ccs-meta" { (project_state(&project.state)) }
        div class="ccs-project" {
            (fragments::project_items(&project, &items, open))
            (steps::step_list(&project, !items.is_empty(), step))
            @if open { (project_texts(&project)) }
        }
    };
    ctx.page(&project.title, Nav::Studio, &here, body)
}

fn project_texts(project: &Project) -> Markup {
    html! {
        section class="ccs-panel" {
            h2 { "Titel und Beschreibung" }
            form class="ccs-stack" data-api=(format!("POST {}", api(&format!("/projects/{}", project.id)))) {
                input type="hidden" name="rev" value=(project.revision) data-int data-rev;
                label for="project-title" { "Titel" }
                input id="project-title" name="title" required maxlength="100" value=(project.title);
                label for="project-intro" { "Einleitung für die Videobeschreibung" }
                textarea id="project-intro" name="intro" rows="3" maxlength="1000" { (project.intro.as_deref().unwrap_or_default()) }
                button class="ccs-btn" { "Speichern" }
            }
        }
    }
}

struct PublishState<'a> {
    project: &'a Project,
    standing: Standing,
    fix: Option<Fix>,
    blocked: Vec<String>,
    retry: bool,
    recut: bool,
    youtube_ready: bool,
}

async fn publish_state<'a>(
    studio: &Studio,
    project: &'a Project,
    items: &[ProjectItem],
    latest: Option<&Publication>,
) -> dl_clip_studio::Result<PublishState<'a>> {
    let standing = steps::standing(studio, project, latest).await?;
    let fix = Progress::current(project, items, false, latest, &standing).fix;
    let mut blocked: Vec<String> = items
        .iter()
        .filter(|item| !item.usable)
        .map(|item| format!("{}. {}", item.position, item.shown_name()))
        .collect();
    if let Standing::Outdated(deleted) = &standing {
        blocked.extend(deleted.iter().map(BlockedClip::label));
    }
    let retry =
        latest.is_none_or(|publication| matches!(publication.state.as_str(), "failed" | "cleaned"));
    Ok(PublishState {
        project,
        standing,
        fix,
        blocked,
        retry,
        recut: steps::recut(studio, project, items).await?,
        youtube_ready: studio.youtube_ready(),
    })
}

fn reopen_reason(state: &PublishState<'_>) -> String {
    if state.blocked.is_empty() {
        return "In diesem Projekt sind keine Clips mehr. Öffne es wieder, füge Clips hinzu, schließe es erneut ab und lade dann das neu geschnittene Video hoch.".into();
    }
    format!("Diese Clips dürfen nicht mehr verwendet werden: {}. Öffne das Projekt wieder, prüfe die Clips, schließe es erneut ab und lade dann das neu geschnittene Video hoch.", state.blocked.join(", "))
}

fn publication_region(publication: &Publication, state: Option<&PublishState<'_>>) -> Markup {
    let blocker = match state.map(|state| &state.standing) {
        Some(Standing::Stuck(blocker)) => Some(blocker),
        _ => None,
    };
    html! {
        div id="publication" data-row=(api(&format!("/publications/{}/row", publication.id))) data-kind="publication" data-id=(publication.id) {
            (fragments::publication_status(publication, blocker))
            @if let Some(state) = state { (publish_next(state)) }
        }
    }
}

pub async fn publication_view(
    studio: &Studio,
    publication_id: i64,
) -> dl_clip_studio::Result<Markup> {
    let (publication, _) = publications::get(&studio.pool, publication_id).await?;
    let Some(project_id) = publication.project_id else {
        let blocker = publications::blocker(&studio.pool, &publication).await?;
        return Ok(html! {
            div id="publication" data-row=(api(&format!("/publications/{}/row", publication.id))) data-kind="publication" data-id=(publication.id) {
                (fragments::publication_status(&publication, blocker.as_ref()))
            }
        });
    };
    let (project, items) = projects::get(&studio.pool, project_id).await?;
    let latest = publications::latest_for_project(&studio.pool, project_id)
        .await?
        .unwrap_or(publication);
    let state = publish_state(studio, &project, &items, Some(&latest)).await?;
    Ok(publication_region(&latest, Some(&state)))
}

fn publish_next(state: &PublishState<'_>) -> Markup {
    let project = state.project;
    let id = project.id;
    html! {
        @if state.fix == Some(Fix::Reopen) {
            section class="ccs-panel" {
                h2 { "Projekt wieder öffnen" }
                p class="ccs-callout" { (reopen_reason(state)) }
                form data-api=(format!("POST {}", api(&format!("/projects/{id}/reopen")))) data-confirm="Projekt wieder öffnen? Danach kannst du die Reihenfolge ändern." {
                    input type="hidden" name="rev" value=(project.revision) data-int;
                    button class="ccs-btn ccs-btn-primary" { "Projekt wieder öffnen" }
                }
            }
        } @else if project.state == ProjectState::Completed.as_str() && state.retry && !state.youtube_ready {
            section class="ccs-panel" {
                h2 { "Veröffentlichung folgt" }
                p class="ccs-callout" { "Die Veröffentlichung auf YouTube wird gerade freigeschaltet. Bis dahin lädst du das Schnittpaket im Projekt herunter." }
            }
        } @else if project.state == ProjectState::Completed.as_str() && state.retry {
            section class="ccs-panel" {
                h2 { "Fertiges Video hochladen" }
                p class="ccs-meta" { "MP4-Datei. Das Video geht zuerst privat zu YouTube und wird erst zum geplanten Zeitpunkt öffentlich." }
                form class="ccs-stack" data-upload="final" data-finish=(api("/publications")) {
                    input type="hidden" name="project_id" value=(project.id) data-int;
                    input type="hidden" name="project_rev" value=(project.revision) data-int;
                    label for="final-file" { "Fertiges Video" }
                    (fragments::file_picker("final-file", html! {
                        input id="final-file" class="ccs-file-input" type="file" name="file" required accept="video/mp4" aria-describedby="final-file-name";
                    }))
                    label for="final-thumbnail" { "Vorschaubild (optional)" }
                    (fragments::file_picker("final-thumbnail", html! {
                        input id="final-thumbnail" class="ccs-file-input" type="file" name="thumbnail" accept="image/jpeg,image/png" data-extra-upload="thumbnail" data-field="thumbnail_upload_id" aria-describedby="final-thumbnail-name final-thumbnail-hint";
                    }))
                    p id="final-thumbnail-hint" class="ccs-meta" { "JPG oder PNG, höchstens 2 MB. Ideal sind 1280 × 720 Pixel. YouTube zeigt es als Titelbild des Videos." }
                    progress class="ccs-progress" max="100" value="0" hidden {}
                    button class="ccs-btn ccs-btn-primary" { "Hochladen und an YouTube übergeben" }
                }
            }
        } @else if project.state == ProjectState::Open.as_str() {
            section class="ccs-panel" {
                h2 { "Projekt noch offen" }
                @if state.fix == Some(Fix::Remove) {
                    p class="ccs-callout" { "Diese Clips dürfen nicht mehr verwendet werden: " (state.blocked.join(", ")) ". Entferne sie im Projekt, bevor du es abschließt." }
                } @else if state.recut {
                    p class="ccs-callout" { (steps::RECUT) }
                } @else {
                    p { "Ein Video lädst du hoch, sobald das Projekt abgeschlossen ist." }
                }
                a class="ccs-btn ccs-btn-primary" href=(path(&format!("/studio/projekte/{id}"))) { "Zum Projekt" }
            }
        }
    }
}

pub async fn publish(
    State(studio): State<Shared>,
    headers: HeaderMap,
    PagePath(id): PagePath<i64>,
) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path(&format!("/studio/veroeffentlichen/{id}"));
    if let Err(markup) = gate(&ctx.access, Action::Publish, &here) {
        return ctx.page("Veröffentlichen", Nav::Studio, &here, markup);
    }
    let (project, items) = match projects::get(&ctx.studio.pool, id).await {
        Ok(found) => found,
        Err(error) => return ctx.fail(error),
    };
    let latest = match publications::latest_for_project(&ctx.studio.pool, id).await {
        Ok(latest) => latest,
        Err(error) => return ctx.fail(error),
    };
    let state = match publish_state(&ctx.studio, &project, &items, latest.as_ref()).await {
        Ok(state) => state,
        Err(error) => return ctx.fail(error),
    };
    let body = html! {
        p { a class="ccs-row-link" href=(path(&format!("/studio/projekte/{id}"))) { "Zurück zum Projekt" } }
        h1 class="ccs-h1-compact" { "Veröffentlichen: " (project.title) }
        p class="ccs-meta" { (steps::extent(&items)) }
        @match &latest {
            Some(publication) => { (publication_region(publication, Some(&state))) }
            None => { (publish_next(&state)) }
        }
        @if let (Some(url), true) = (&ctx.studio.cfg.tb_dashboard_url, ctx.studio.youtube_ready()) {
            p class="ccs-meta" { "YouTube-Konto und Kanal verwaltest du im " a href=(url) { "Partner-Dashboard" } "." }
        }
    };
    ctx.page("Veröffentlichen", Nav::Studio, &here, body)
}

fn job_label(kind: &str) -> &'static str {
    match kind {
        outbox_kind::MEDIA_PROCESS => "Clip verarbeiten",
        outbox_kind::PUBLISH_UPLOAD => "Video an YouTube übergeben",
        outbox_kind::PUBLISH_CLEANUP => "Fehlgeschlagene Veröffentlichung aufräumen",
        outbox_kind::PUBLISH_VISIBILITY => "Video öffentlich schalten",
        outbox_kind::TEAM_NOTIFY => "Team über neuen Clip informieren",
        outbox_kind::SUBMIT_PANEL => "Einreichen-Panel aktualisieren",
        outbox_kind::ANNOUNCE => "Ankündigung posten",
        outbox_kind::VOTE_CLOSE => "Abstimmungsergebnis posten",
        outbox_kind::CREATOR_NOTIFY => "Einreicher benachrichtigen",
        outbox_kind::MEDIA_PURGE => "Dateien eines gelöschten Clips entfernen",
        _ => "Sonstige Aufgabe",
    }
}

fn job_next_step(kind: &str, can_configure: bool) -> &'static str {
    match kind {
        outbox_kind::MEDIA_PROCESS => "Bitte die einreichende Person, den Clip noch einmal einzureichen.",
        outbox_kind::PUBLISH_UPLOAD => "Öffne die Veröffentlichung und lade das Video erneut hoch.",
        outbox_kind::PUBLISH_VISIBILITY => "Öffne die Veröffentlichung. Dort steht, ob du sie neu planen kannst oder das Video verwerfen musst.",
        outbox_kind::PUBLISH_CLEANUP => "Prüfe im YouTube-Studio, ob ein privates Video übrig ist, und lösche es dort.",
        outbox_kind::TEAM_NOTIFY => "Prüfe den Team-Kanal und die Rechte des Bots. Neue Clips findest du jederzeit in der Clip-Übersicht.",
        outbox_kind::SUBMIT_PANEL if !can_configure => "Melde das dem Server-Owner.",
        outbox_kind::SUBMIT_PANEL => "Prüfe den Kanal für das Einreichen-Panel und die Rechte des Bots und speichere die Einstellungen erneut.",
        outbox_kind::ANNOUNCE | outbox_kind::VOTE_CLOSE => "Prüfe den Ankündigungskanal und die Rechte des Bots. Die Nachricht wird nicht nachgeholt.",
        outbox_kind::CREATOR_NOTIFY => "Die Einreichenden wurden nicht benachrichtigt. Das wird nicht nachgeholt.",
        outbox_kind::MEDIA_PURGE => "Die tägliche Aufräumrunde versucht es erneut. Melde dich beim Bot-Team, wenn der Eintrag bleibt.",
        _ => "Melde dich beim Bot-Team, wenn das öfter passiert.",
    }
}

struct FailureEntry {
    task: &'static str,
    subject: String,
    href: Option<String>,
    failed_at: chrono::DateTime<chrono::Utc>,
    reason: &'static str,
    next: &'static str,
}

async fn clip_subject(studio: &Studio, clip_id: i64) -> (String, Option<String>) {
    match clips::get(&studio.pool, clip_id).await {
        Ok(clip) => (
            format!("Clip von {}", clip.credit_name),
            Some(path(&format!(
                "/studio?state={}#clip-{}",
                clip.state, clip.id
            ))),
        ),
        Err(_) => ("Gelöschter Clip".into(), None),
    }
}

async fn publication_subject(studio: &Studio, publication_id: i64) -> (String, Option<String>) {
    let project_id = match publications::get(&studio.pool, publication_id).await {
        Ok((publication, _)) => publication.project_id,
        Err(_) => None,
    };
    let Some(project_id) = project_id else {
        return ("Gelöschte Veröffentlichung".into(), None);
    };
    let title = match projects::get(&studio.pool, project_id).await {
        Ok((project, _)) => format!("Video „{}“", project.title),
        Err(_) => "Gelöschtes Video".into(),
    };
    (
        title,
        Some(path(&format!("/studio/veroeffentlichen/{project_id}"))),
    )
}

async fn failure_subject(
    studio: &Studio,
    viewer: &Viewer,
    job: &FailedJob,
) -> (String, Option<String>) {
    match job.kind.as_str() {
        outbox_kind::MEDIA_PROCESS | outbox_kind::TEAM_NOTIFY => {
            clip_subject(studio, job.ref_id).await
        }
        outbox_kind::SUBMIT_PANEL => (
            "Einreichen-Panel in Discord".into(),
            viewer
                .can(Action::Configure)
                .then(|| path("/studio/einstellungen")),
        ),
        outbox_kind::MEDIA_PURGE => ("Gelöschter Clip".into(), None),
        _ => publication_subject(studio, job.ref_id).await,
    }
}

async fn visible_failures(
    studio: &Studio,
    viewer: &Viewer,
) -> dl_clip_studio::Result<Vec<FailureEntry>> {
    if !viewer.can(Action::Publish) {
        return Ok(Vec::new());
    }
    let since = chrono::Utc::now() - chrono::Duration::days(30);
    let failures = outbox::recent_failures(&studio.pool, since, 20).await?;
    let mut entries = Vec::with_capacity(failures.len());
    for job in &failures {
        let (subject, href) = failure_subject(studio, viewer, job).await;
        entries.push(FailureEntry {
            task: job_label(&job.kind),
            subject,
            href,
            failed_at: job.failed_at,
            reason: fragments::failure_text(job.last_error.as_deref().unwrap_or_default()),
            next: job_next_step(&job.kind, viewer.can(Action::Configure)),
        });
    }
    Ok(entries)
}

fn failed_jobs(failures: &[FailureEntry]) -> Markup {
    html! {
        @if !failures.is_empty() {
            details class="ccs-system" open {
                summary {
                    span { "Abgebrochene Hintergrundaufgaben" }
                    span class="ccs-count" { (failures.len()) }
                }
                div class="ccs-system-body" {
                    p class="ccs-meta" { "Aufgaben der letzten 30 Tage, die nicht mehr wiederholt werden." }
                    ul class="ccs-list" {
                        @for entry in failures {
                            li class="ccs-row" {
                                div class="ccs-grow" {
                                    strong {
                                        (entry.task) ": "
                                        @if let Some(href) = &entry.href { a class="ccs-touch" href=(href) { (entry.subject) } } @else { (entry.subject) }
                                    }
                                    p class="ccs-meta" { (berlin_date(entry.failed_at)) }
                                    p { (entry.reason) }
                                    p class="ccs-meta" { "Nächster Schritt: " (entry.next) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

struct GuildChoices {
    cached: bool,
    roles: Vec<(i64, String)>,
    channels: Vec<(i64, String)>,
}

fn guild_choices(studio: &Studio) -> GuildChoices {
    let Some(guild) = studio
        .adapter
        .cache()
        .guild(GuildId::new(studio.cfg.guild_id.max(1)))
    else {
        return GuildChoices {
            cached: false,
            roles: Vec::new(),
            channels: Vec::new(),
        };
    };
    let mut roles: Vec<(i64, String)> = guild
        .roles
        .values()
        .filter(|role| !role.managed && role.id.get() != studio.cfg.guild_id)
        .filter_map(|role| {
            i64::try_from(role.id.get())
                .ok()
                .map(|id| (id, role.name.clone()))
        })
        .collect();
    roles.sort_by_key(|role| role.1.to_lowercase());
    let mut channels: Vec<(i64, String)> = guild
        .channels
        .values()
        .filter(|channel| matches!(channel.kind, ChannelType::Text | ChannelType::News))
        .filter_map(|channel| {
            i64::try_from(channel.id.get())
                .ok()
                .map(|id| (id, format!("#{}", channel.name)))
        })
        .collect();
    channels.sort_by(|a, b| a.1.cmp(&b.1));
    GuildChoices {
        cached: true,
        roles,
        channels,
    }
}

fn id_select(name: &str, label: &str, options: &[(i64, String)], current: Option<i64>) -> Markup {
    html! {
        label class="ccs-field" {
            span { (label) }
            select name=(name) data-id {
                option value="" { "Nicht gesetzt" }
                @if let Some(stored) = current.filter(|stored| !options.iter().any(|(id, _)| id == stored)) {
                    option value=(stored) selected { "Gespeichert, gerade nicht in Discord gefunden" }
                }
                @for (id, text) in options {
                    option value=(id) selected[current == Some(*id)] { (text) }
                }
            }
        }
    }
}

pub async fn settings(State(studio): State<Shared>, headers: HeaderMap) -> Response {
    let ctx = Ctx::load(studio, &headers).await;
    let here = path("/studio/einstellungen");
    if let Err(markup) = gate(&ctx.access, Action::Configure, &here) {
        return ctx.page("Einstellungen", Nav::Settings, &here, markup);
    }
    let settings = ctx.studio.settings();
    let choices = guild_choices(&ctx.studio);
    let body = html! {
        h1 { "Einstellungen" }
        @if !choices.cached {
            p class="ccs-callout" role="alert" { "Der Bot hat den Discord-Server gerade nicht geladen. Rollen und Kanäle lassen sich nicht prüfen, deshalb ist Speichern gesperrt. Lade die Seite in ein paar Minuten neu." }
        }
        form class="ccs-settings" data-api=(format!("POST {}", api("/settings"))) data-dirty {
            input type="hidden" name="rev" value=(settings.revision) data-int data-rev;
            div class="ccs-settings-grid" {
                div class="ccs-col" {
                    section class="ccs-panel" aria-labelledby="set-status" {
                        h2 id="set-status" { "Status" }
                        label class="ccs-switch" {
                            input type="checkbox" role="switch" name="enabled" value="true" checked[settings.enabled];
                            span class="ccs-switch-track" aria-hidden="true" {}
                            span class="ccs-switch-text" {
                                strong { "Clip Studio aktiv" }
                                span class="ccs-meta" { "Einreichungen, Discord-Posts und Veröffentlichungen" }
                            }
                        }
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-rollen" {
                        h2 id="set-rollen" { "Rollen" }
                        (id_select("cutter_role_id", "Cutter-Rolle", &choices.roles, settings.cutter_role_id))
                        (id_select("mod_role_id", "Moderationsrolle", &choices.roles, settings.mod_role_id))
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-kanaele" {
                        h2 id="set-kanaele" { "Discord-Kanäle" }
                        (id_select("submit_channel_id", "Kanal für das Einreichen-Panel", &choices.channels, settings.submit_channel_id))
                        (id_select("announce_channel_id", "Kanal für Ankündigungen und Ergebnisse", &choices.channels, settings.announce_channel_id))
                        (id_select("team_channel_id", "Team-Kanal für neue Clips", &choices.channels, settings.team_channel_id))
                    }
                }
                div class="ccs-col" {
                    section class="ccs-panel ccs-stack" aria-labelledby="set-texte" {
                        h2 id="set-texte" { "Community-Texte" }
                        label for="community-name" { "Name der Community" }
                        input id="community-name" name="community_name" maxlength="80" value=(settings.community_name.clone().unwrap_or_default());
                        label for="pitch" { "Kurzer Aufruf zum Einreichen" }
                        textarea id="pitch" name="pitch" rows="4" maxlength="500" { (settings.pitch.clone().unwrap_or_default()) }
                    }
                    section class="ccs-panel ccs-stack" aria-labelledby="set-einladung" {
                        h2 id="set-einladung" { "Einladung und Hashtags" }
                        label for="invite-url" { "Einladungslink für die Videobeschreibung" }
                        input id="invite-url" type="url" name="invite_url" maxlength="200" value=(settings.invite_url.clone().unwrap_or_default());
                        label for="hashtags" { "Hashtags, durch Komma getrennt" }
                        input id="hashtags" name="hashtags" maxlength="300" value=(settings.hashtags.join(", "));
                        p class="ccs-meta" { "Nutzungsbedingungen: " (settings.license_version.as_deref().map_or_else(|| "nicht gesetzt".into(), super::version_label)) "." }
                        input type="hidden" name="license_version" value=(settings.license_version.clone().unwrap_or_default());
                    }
                }
            }
            div class="ccs-savebar" {
                span class="ccs-dirty-hint" data-dirty-hint hidden { "Ungespeicherte Änderungen" }
                button class="ccs-btn ccs-btn-primary" disabled[!choices.cached] { "Speichern" }
            }
        }
        (missing_routes())
    };
    ctx.page("Einstellungen", Nav::Settings, &here, body)
}

fn missing_routes() -> Markup {
    let missing = route_probe::missing();
    html! {
        @if !missing.is_empty() {
            section class="ccs-panel ccs-stack" role="alert" {
                h2 { "Fehlende Website-Adressen" }
                p { "Diese Adressen der Website haben bei mehreren Prüfungen hintereinander nicht geantwortet. Die Knöpfe dorthin bleiben sichtbar, bitte prüf die Website." }
                ul {
                    @for route in &missing {
                        li { (route.label) ": " code { (route.path) } }
                    }
                }
            }
        }
    }
}
