use std::net::SocketAddr;
use std::sync::atomic::Ordering;

use axum::extract::{ConnectInfo, Path, Query, Request, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use dl_clip_studio::consent;
use dl_clip_studio::model::{
    BroadcasterClip, ClipCursor, ClipState, ClipUsage, NewClip, PublicationState, SourceKind,
};
use dl_clip_studio::store::{clips, publications};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::jobs::{self, kind};
use super::{media, upload, Shared, Studio};

const TOKEN_HEADER: &str = "X-Internal-Token";
const PREFIX: &str = "/internal/master/v1/ccs";

type Reply = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn refuse(status: StatusCode, code: &str) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": code })))
}

fn same_secret(supplied: &str, expected: &str) -> bool {
    let left = Sha256::digest(supplied.as_bytes());
    let right = Sha256::digest(expected.as_bytes());
    left.iter()
        .zip(right.iter())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn authorize(
    studio: &Studio,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<(), (StatusCode, Json<Value>)> {
    if !peer.ip().is_loopback() {
        return Err(refuse(StatusCode::FORBIDDEN, "loopback_only"));
    }
    let supplied = headers
        .get(TOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if studio.internal_token.is_empty() || !same_secret(supplied, &studio.internal_token) {
        return Err(refuse(StatusCode::UNAUTHORIZED, "internal_auth"));
    }
    Ok(())
}

fn broadcaster(raw: &str) -> Result<&str, (StatusCode, Json<Value>)> {
    let id = raw.trim();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(StatusCode::BAD_REQUEST, "broadcaster_id"));
    }
    Ok(id)
}

fn store_error(error: dl_clip_studio::Error) -> (StatusCode, Json<Value>) {
    use dl_clip_studio::Error as E;
    match error {
        E::NotFound => refuse(StatusCode::NOT_FOUND, "not_found"),
        E::Duplicate => refuse(StatusCode::CONFLICT, "duplicate"),
        E::Conflict => refuse(StatusCode::CONFLICT, "conflict"),
        E::NoConsent => refuse(StatusCode::FORBIDDEN, "no_consent"),
        E::ImportBlocked => refuse(StatusCode::FORBIDDEN, "import_blocked"),
        E::Invalid(reason) => refuse(StatusCode::BAD_REQUEST, reason),
        other => {
            tracing::error!(error = %other, "Clip Studio: interne Route fehlgeschlagen");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal")
        }
    }
}

async fn opt_ins(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Reply {
    authorize(&studio, peer, &headers)?;
    let opt_ins = consent::active_auto(&studio.pool)
        .await
        .map_err(store_error)?;
    let settings = studio.settings();
    Ok(Json(json!({
        "ok": true,
        "enabled": settings.enabled,
        "opt_ins": opt_ins,
        "license": {
            "version": settings.license_version,
            "text": settings.license_text,
            "checkbox": settings.license_checkbox,
        },
    })))
}

#[derive(Debug, Deserialize)]
struct ImportRequest {
    broadcaster_id: String,
    url: String,
    created_at: DateTime<Utc>,
    credit_name: String,
    profile_url: Option<String>,
}

async fn import_clip(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<ImportRequest>,
) -> Reply {
    authorize(&studio, peer, &headers)?;
    if !studio.settings().enabled {
        return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "disabled"));
    }
    if !studio.members_reconciled.load(Ordering::SeqCst)
        || !studio.adapter.members_complete(studio.cfg.guild_id)
    {
        return Err(refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            "members_not_reconciled",
        ));
    }
    let link = media::parse_link(&request.url)
        .filter(|link| link.kind == SourceKind::Twitch)
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "not_a_twitch_clip"))?;
    let broadcaster_id = broadcaster(&request.broadcaster_id)?;
    let consent_id = consent::import_consent(&studio.pool, broadcaster_id, request.created_at)
        .await
        .map_err(store_error)?;
    let credit_name: String = request.credit_name.trim().chars().take(80).collect();
    if credit_name.is_empty() {
        return Err(refuse(StatusCode::BAD_REQUEST, "credit_name"));
    }
    let profile_url = request.profile_url.filter(|url| {
        url.starts_with("https://www.twitch.tv/") || url.starts_with("https://twitch.tv/")
    });
    let clip_id = clips::insert(
        &studio.pool,
        &NewClip {
            guild_id: studio.guild_id(),
            source_kind: SourceKind::Twitch,
            source_url: Some(link.url),
            external_id: Some(link.external_id),
            creator_discord_id: None,
            broadcaster_id: Some(broadcaster_id.to_string()),
            credit_name,
            credit_hidden: false,
            profile_url,
            consent_id,
            source_created_at: Some(request.created_at),
        },
    )
    .await
    .map_err(store_error)?;
    jobs::wake(&studio, kind::MEDIA_PROCESS);
    studio.events.publish("clip", clip_id, 0);
    Ok(Json(json!({ "ok": true, "clip_id": clip_id })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConsentAction {
    Grant,
    OptOut,
}

#[derive(Debug, Deserialize)]
struct ConsentRequest {
    broadcaster_id: String,
    action: ConsentAction,
    license_version: Option<String>,
    range_from: Option<DateTime<Utc>>,
    range_to: Option<DateTime<Utc>>,
}

async fn consents(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<ConsentRequest>,
) -> Reply {
    authorize(&studio, peer, &headers)?;
    let broadcaster_id = broadcaster(&request.broadcaster_id)?;
    match request.action {
        ConsentAction::Grant => {
            let version = request
                .license_version
                .as_deref()
                .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "license_version"))?;
            let granted = consent::grant_auto(
                &studio.pool,
                broadcaster_id,
                version,
                request.range_from,
                request.range_to,
            )
            .await
            .map_err(store_error)?;
            Ok(Json(json!({ "ok": true, "consent_id": granted.id })))
        }
        ConsentAction::OptOut => {
            let ended = consent::opt_out_auto(&studio.pool, broadcaster_id)
                .await
                .map_err(store_error)?;
            Ok(Json(json!({ "ok": true, "ended": ended })))
        }
    }
}

async fn serve_private(
    path: std::path::PathBuf,
    request: Request,
    cache: Option<&'static str>,
) -> Response {
    if !tokio::fs::try_exists(&path).await.unwrap_or(false) {
        return refuse(StatusCode::NOT_FOUND, "not_found").into_response();
    }
    let mut response = match ServeFile::new(path).oneshot(request).await {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    };
    if let Some(cache) = cache {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}

async fn servable_final(
    studio: &Studio,
    publication_id: i64,
) -> Result<String, (StatusCode, Json<Value>)> {
    let (publication, _) = publications::get(&studio.pool, publication_id)
        .await
        .map_err(store_error)?;
    let servable = [PublicationState::Uploading, PublicationState::Private]
        .iter()
        .any(|state| state.as_str() == publication.state);
    publication
        .final_path
        .filter(|_| servable)
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "not_found"))
}

async fn final_media(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(publication_id): Path<i64>,
    request: Request,
) -> Response {
    if let Err(refused) = authorize(&studio, peer, request.headers()) {
        return refused.into_response();
    }
    match servable_final(&studio, publication_id).await {
        Ok(path) => serve_private(studio.cfg.storage_root.join(path), request, None).await,
        Err(refused) => refused.into_response(),
    }
}

async fn final_thumbnail(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(publication_id): Path<i64>,
    request: Request,
) -> Response {
    if let Err(refused) = authorize(&studio, peer, request.headers()) {
        return refused.into_response();
    }
    let path = match servable_final(&studio, publication_id).await {
        Ok(path) => path,
        Err(refused) => return refused.into_response(),
    };
    match upload::existing_thumbnail(&studio, &path).await {
        Some(file) => serve_private(file, request, None).await,
        None => refuse(StatusCode::NOT_FOUND, "not_found").into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct BroadcasterQuery {
    #[serde(default)]
    broadcaster_id: String,
    before: Option<String>,
}

fn youtube_url(usage: &ClipUsage) -> Option<String> {
    usage
        .video_id
        .as_deref()
        .filter(|_| usage.state == PublicationState::Public.as_str())
        .map(|id| format!("https://www.youtube.com/watch?v={id}"))
}

async fn clip_json(studio: &Studio, clip: &BroadcasterClip) -> Value {
    let has_poster = tokio::fs::try_exists(media::poster_path(studio, clip.id))
        .await
        .unwrap_or(false);
    let usages: Vec<Value> = clip
        .usages
        .iter()
        .map(|usage| {
            json!({
                "publication_id": usage.publication_id,
                "title": usage.title,
                "state": usage.state,
                "youtube_url": youtube_url(usage),
            })
        })
        .collect();
    json!({
        "clip_id": clip.id,
        "url": clip.source_url,
        "created_at": clip.created_at,
        "imported_at": clip.imported_at,
        "state": clip.state,
        "state_reason": clip.state_reason,
        "has_poster": has_poster,
        "usages": usages,
    })
}

async fn broadcaster_clips(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<BroadcasterQuery>,
) -> Reply {
    authorize(&studio, peer, &headers)?;
    let broadcaster_id = broadcaster(&query.broadcaster_id)?;
    let before = match query.before.as_deref().filter(|raw| !raw.is_empty()) {
        Some(raw) => {
            Some(ClipCursor::parse(raw).ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "before"))?)
        }
        None => None,
    };
    let page = clips::list_by_broadcaster(&studio.pool, broadcaster_id, before)
        .await
        .map_err(store_error)?;
    let mut rows = Vec::with_capacity(page.clips.len());
    for clip in &page.clips {
        rows.push(clip_json(&studio, clip).await);
    }
    Ok(Json(json!({
        "ok": true,
        "clips": rows,
        "next": page.next.map(|cursor| cursor.encode()),
    })))
}

#[derive(Debug, Deserialize)]
struct PosterQuery {
    #[serde(default)]
    broadcaster_id: String,
}

async fn broadcaster_poster(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(clip_id): Path<i64>,
    Query(query): Query<PosterQuery>,
    request: Request,
) -> Response {
    if let Err(refused) = authorize(&studio, peer, request.headers()) {
        return refused.into_response();
    }
    let broadcaster_id = match broadcaster(&query.broadcaster_id) {
        Ok(id) => id.to_string(),
        Err(refused) => return refused.into_response(),
    };
    let owned = clips::get(&studio.pool, clip_id).await.is_ok_and(|clip| {
        clip.broadcaster_id.as_deref() == Some(broadcaster_id.as_str())
            && clip.state != ClipState::Erased.as_str()
    });
    if !owned {
        return refuse(StatusCode::NOT_FOUND, "not_found").into_response();
    }
    serve_private(
        media::poster_path(&studio, clip_id),
        request,
        Some("private, max-age=300"),
    )
    .await
}

#[derive(Debug, Deserialize)]
struct WithdrawRequest {
    broadcaster_id: String,
}

async fn broadcaster_withdraw(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(clip_id): Path<i64>,
    Json(request): Json<WithdrawRequest>,
) -> Reply {
    authorize(&studio, peer, &headers)?;
    let broadcaster_id = broadcaster(&request.broadcaster_id)?;
    let clip = clips::withdraw_by_broadcaster(&studio.pool, clip_id, broadcaster_id)
        .await
        .map_err(|error| match error {
            dl_clip_studio::Error::Conflict => refuse(StatusCode::CONFLICT, "not_withdrawable"),
            other => store_error(other),
        })?;
    studio.events.publish("clip", clip.id, clip.revision);
    Ok(Json(json!({ "ok": true, "state": clip.state })))
}

pub fn router(studio: Shared) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/opt-ins"), get(opt_ins))
        .route(
            &format!("{PREFIX}/clips"),
            get(broadcaster_clips).post(import_clip),
        )
        .route(
            &format!("{PREFIX}/clips/{{id}}/poster"),
            get(broadcaster_poster),
        )
        .route(
            &format!("{PREFIX}/clips/{{id}}/withdraw"),
            post(broadcaster_withdraw),
        )
        .route(&format!("{PREFIX}/consents"), post(consents))
        .route(&format!("{PREFIX}/media/{{id}}"), get(final_media))
        .route(
            &format!("{PREFIX}/media/{{id}}/thumbnail"),
            get(final_thumbnail),
        )
        .with_state(studio)
}
