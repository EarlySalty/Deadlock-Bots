use chrono::{DateTime, Utc};
use dl_clip_studio::description::{self, Credit};
use dl_clip_studio::model::{Publication, PublicationState};
use dl_clip_studio::store::{audit, projects, publications};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::jobs::{self, kind};
use super::media::Outcome;
use super::{upload, Studio};

const TOKEN_HEADER: &str = "X-Internal-Token";
const YOUTUBE_CATEGORY_GAMING: &str = "20";
const MAX_TITLE: usize = 100;

#[derive(Debug, Serialize)]
pub struct UploadRequest {
    pub publication_id: i64,
    pub media_url: String,
    pub size_bytes: u64,
    pub title: String,
    pub description: String,
    pub tags: Vec<String>,
    pub category_id: &'static str,
    pub privacy: &'static str,
    pub made_for_kids: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UploadStatus {
    pub state: String,
    pub video_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Visibility {
    pub video_id: String,
    pub privacy: String,
}

fn base(studio: &Studio) -> Result<&str, String> {
    studio
        .cfg
        .tb_api_base
        .as_deref()
        .ok_or_else(|| "CLIP_STUDIO_TB_API_BASE fehlt".to_string())
}

async fn call(
    studio: &Studio,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(reqwest::StatusCode, Value), String> {
    let url = format!("{}{path}", base(studio)?);
    let mut request = studio
        .http
        .request(method, url)
        .header(TOKEN_HEADER, &studio.internal_token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.map_err(|error| error.to_string())?;
    let status = response.status();
    let value = response.json::<Value>().await.unwrap_or(Value::Null);
    Ok((status, value))
}

pub fn title_for(project_title: &str) -> String {
    project_title
        .chars()
        .filter(|c| *c != '<' && *c != '>')
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_TITLE)
        .collect()
}

async fn build_request(
    studio: &Studio,
    publication: &Publication,
) -> Result<UploadRequest, String> {
    let (publication, items) = publications::get(&studio.pool, publication.id)
        .await
        .map_err(|e| e.to_string())?;
    let project_id = publication.project_id.ok_or("Projekt fehlt")?;
    let (project, _) = projects::get(&studio.pool, project_id)
        .await
        .map_err(|e| e.to_string())?;
    let settings = studio.settings();
    let credits: Vec<Credit<'_>> = items
        .iter()
        .filter_map(|item| {
            item.public_credit().map(|name| Credit {
                name,
                url: item.profile_url.as_deref(),
            })
        })
        .collect();
    let path = publication
        .final_path
        .as_deref()
        .ok_or("Finale Datei fehlt")?;
    let size_bytes = tokio::fs::metadata(studio.cfg.storage_root.join(path))
        .await
        .map_err(|e| e.to_string())?
        .len();
    let thumbnail_url = upload::existing_thumbnail(studio, path).await.map(|_| {
        format!(
            "{}/internal/master/v1/ccs/media/{}/thumbnail",
            studio.cfg.broker_base, publication.id
        )
    });
    Ok(UploadRequest {
        publication_id: publication.id,
        media_url: format!(
            "{}/internal/master/v1/ccs/media/{}",
            studio.cfg.broker_base, publication.id
        ),
        size_bytes,
        title: title_for(&project.title),
        description: description::render(
            project.intro.as_deref(),
            &settings,
            &credits,
            Some(
                &studio
                    .cfg
                    .page_url(&format!("/abstimmung/{}", publication.id)),
            ),
        ),
        tags: settings.hashtags.clone(),
        category_id: YOUTUBE_CATEGORY_GAMING,
        privacy: "private",
        made_for_kids: false,
        thumbnail_url,
    })
}

fn expired(studio: &Studio, since: DateTime<Utc>) -> bool {
    let limit = chrono::Duration::from_std(studio.cfg.publish_timeout)
        .unwrap_or_else(|_| chrono::Duration::days(1));
    Utc::now() - since > limit
}

async fn retry_or_fail(
    studio: &Studio,
    publication: &Publication,
    since: DateTime<Utc>,
    reason: String,
) -> Result<Outcome, String> {
    if expired(studio, since) {
        tracing::warn!(publication_id = publication.id, %reason, "Clip Studio: Upload aufgegeben");
        return fail_publication(studio, publication, "upload_timeout").await;
    }
    Ok(Outcome::Retry(reason))
}

pub async fn upload_step(
    studio: &Studio,
    publication_id: i64,
    since: DateTime<Utc>,
) -> Result<Outcome, String> {
    let (publication, _) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    if publication.state != PublicationState::Uploading.as_str() {
        return Ok(Outcome::Done);
    }
    match poll_upload(studio, &publication, since).await {
        Ok(outcome) => Ok(outcome),
        Err(reason) => retry_or_fail(studio, &publication, since, reason).await,
    }
}

async fn poll_upload(
    studio: &Studio,
    publication: &Publication,
    since: DateTime<Utc>,
) -> Result<Outcome, String> {
    let path = format!("/internal/ccs/youtube/uploads/{}", publication.id);
    let (status, body) = call(studio, Method::GET, &path, None).await?;
    if status == reqwest::StatusCode::NOT_FOUND {
        return start_upload(studio, publication).await;
    }
    if !status.is_success() {
        return Err(format!("tb upload status {status}"));
    }
    let upload: UploadStatus = serde_json::from_value(body).map_err(|e| e.to_string())?;
    if let (Some(video_id), false) = (upload.video_id.as_deref(), upload.state == "done") {
        publications::note_video_id(&studio.pool, publication.id, video_id)
            .await
            .map_err(|e| e.to_string())?;
    }
    match (upload.state.as_str(), upload.video_id) {
        ("done", Some(video_id)) => {
            let updated = publications::set_uploaded(
                &studio.pool,
                publication.id,
                publication.revision,
                &video_id,
            )
            .await
            .map_err(|e| e.to_string())?;
            studio
                .events
                .publish("publication", updated.id, updated.revision);
            Ok(Outcome::Done)
        }
        ("failed", _) => {
            tracing::warn!(publication_id = publication.id, error = ?upload.error, "Clip Studio: YouTube-Upload fehlgeschlagen");
            fail_publication(studio, publication, "upload_failed").await
        }
        (state, _) => retry_or_fail(studio, publication, since, format!("Upload {state}")).await,
    }
}

async fn start_upload(studio: &Studio, publication: &Publication) -> Result<Outcome, String> {
    let request = match build_request(studio, publication).await {
        Ok(request) => request,
        Err(reason) => {
            tracing::warn!(publication_id = publication.id, %reason, "Clip Studio: Upload nicht vorbereitet");
            return fail_publication(studio, publication, "final_missing").await;
        }
    };
    let body = serde_json::to_value(&request).map_err(|e| e.to_string())?;
    let (status, reply) = call(
        studio,
        Method::POST,
        "/internal/ccs/youtube/uploads",
        Some(body),
    )
    .await?;
    if status.is_client_error()
        && !matches!(
            status,
            reqwest::StatusCode::TOO_MANY_REQUESTS
                | reqwest::StatusCode::CONFLICT
                | reqwest::StatusCode::REQUEST_TIMEOUT
        )
    {
        tracing::warn!(publication_id = publication.id, %status, %reply, "Clip Studio: Upload abgelehnt");
        return fail_publication(studio, publication, "upload_rejected").await;
    }
    if !status.is_success() {
        return Err(format!("tb upload start {status}: {reply}"));
    }
    Ok(Outcome::Retry("Upload gestartet".into()))
}

pub async fn fail_publication(
    studio: &Studio,
    publication: &Publication,
    reason: &str,
) -> Result<Outcome, String> {
    let failed =
        publications::mark_failed(&studio.pool, publication.id, publication.revision, reason)
            .await
            .map_err(|e| e.to_string())?;
    jobs::wake(studio, kind::PUBLISH_CLEANUP);
    let _ = audit::record(
        &studio.pool,
        None,
        "publication_failed",
        &format!("publication:{}", publication.id),
        &json!({ "reason": reason }),
    )
    .await;
    studio
        .events
        .publish("publication", failed.id, failed.revision);
    Ok(Outcome::Done)
}

async fn set_public(studio: &Studio, video_id: &str) -> Result<bool, String> {
    let path = format!("/internal/ccs/youtube/videos/{video_id}/visibility");
    let (status, body) = call(
        studio,
        Method::POST,
        &path,
        Some(json!({ "privacy": "public" })),
    )
    .await?;
    if !status.is_success() {
        return Err(format!("tb visibility {status}"));
    }
    let confirmed: Visibility = serde_json::from_value(body).map_err(|e| e.to_string())?;
    Ok(confirmed.video_id == video_id && confirmed.privacy == "public")
}

pub async fn tick(studio: &Studio) {
    let due = match publications::due_scheduled(&studio.pool, Utc::now()).await {
        Ok(due) => due,
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: fällige Veröffentlichungen nicht lesbar");
            return;
        }
    };
    for publication in due {
        match publications::begin_public(&studio.pool, publication.id, publication.revision).await {
            Ok(started) => {
                studio
                    .events
                    .publish("publication", started.id, started.revision);
                jobs::wake(studio, kind::PUBLISH_VISIBILITY);
            }
            Err(dl_clip_studio::Error::Conflict) => {}
            Err(error) => {
                tracing::warn!(publication_id = publication.id, %error, "Clip Studio: Veröffentlichung nicht gestartet");
            }
        }
    }
}

pub async fn visibility_step(
    studio: &Studio,
    publication_id: i64,
    since: DateTime<Utc>,
) -> Result<Outcome, String> {
    let (publication, _) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    if publication.state != PublicationState::GoingPublic.as_str() {
        return Ok(Outcome::Done);
    }
    match publications::regate(&studio.pool, publication.id).await {
        Ok(()) => {}
        Err(dl_clip_studio::Error::Unusable(_) | dl_clip_studio::Error::Conflict) => {
            return fail_publication(studio, &publication, "regate_failed").await;
        }
        Err(error) => return Err(error.to_string()),
    }
    let Some(video_id) = publication.video_id.as_deref() else {
        return fail_publication(studio, &publication, "video_missing").await;
    };
    let confirmed = match set_public(studio, video_id).await {
        Ok(true) => true,
        Ok(false) => false,
        Err(reason) => return visibility_retry(studio, &publication, since, reason).await,
    };
    if !confirmed {
        return visibility_retry(
            studio,
            &publication,
            since,
            "Sichtbarkeit nicht bestätigt".into(),
        )
        .await;
    }
    let updated = publications::mark_public(&studio.pool, publication.id, Utc::now())
        .await
        .map_err(|e| e.to_string())?;
    studio
        .events
        .publish("publication", updated.id, updated.revision);
    studio.fast_wake.notify_one();
    Ok(Outcome::Done)
}

async fn visibility_retry(
    studio: &Studio,
    publication: &Publication,
    since: DateTime<Utc>,
    reason: String,
) -> Result<Outcome, String> {
    if !expired(studio, since) {
        return Ok(Outcome::Retry(reason));
    }
    tracing::warn!(publication_id = publication.id, %reason, "Clip Studio: Veröffentlichung aufgegeben");
    to_private(studio, publication).await
}

async fn to_private(studio: &Studio, publication: &Publication) -> Result<Outcome, String> {
    let back = publications::back_to_private(
        &studio.pool,
        publication.id,
        publication.revision,
        "visibility_failed",
    )
    .await
    .map_err(|e| e.to_string())?;
    studio.events.publish("publication", back.id, back.revision);
    Ok(Outcome::Done)
}

pub async fn cleanup_step(studio: &Studio, publication_id: i64) -> Result<Outcome, String> {
    let (publication, _) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(Outcome::Done),
        Err(error) => return Err(error.to_string()),
    };
    if publication.state != PublicationState::Failed.as_str() {
        return Ok(Outcome::Done);
    }
    let path = match publication.video_id.as_deref() {
        Some(video_id) => format!("/internal/ccs/youtube/videos/{video_id}"),
        None => format!("/internal/ccs/youtube/uploads/{}", publication.id),
    };
    let (status, _) = call(studio, Method::DELETE, &path, None).await?;
    if !(status.is_success() || status == reqwest::StatusCode::NOT_FOUND) {
        return Ok(Outcome::Retry(format!("tb delete {status}")));
    }
    let cleaned = publications::mark_cleaned(&studio.pool, publication.id, publication.revision)
        .await
        .map_err(|e| e.to_string())?;
    studio
        .events
        .publish("publication", cleaned.id, cleaned.revision);
    Ok(Outcome::Done)
}

pub async fn give_up(studio: &Studio, job_kind: &str, publication_id: i64) -> Result<(), String> {
    let (publication, _) = match publications::get(&studio.pool, publication_id).await {
        Ok(found) => found,
        Err(dl_clip_studio::Error::NotFound) => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let outcome = match (job_kind, PublicationState::parse(&publication.state)) {
        (kind::PUBLISH_UPLOAD, Some(PublicationState::Uploading)) => {
            fail_publication(studio, &publication, "upload_timeout").await
        }
        (kind::PUBLISH_VISIBILITY, Some(PublicationState::GoingPublic)) => {
            to_private(studio, &publication).await
        }
        _ => Ok(Outcome::Done),
    };
    outcome.map(|_| ())
}
