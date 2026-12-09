use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use dl_clip_studio::consent;
use dl_clip_studio::model::{Lane, NewClip, PublicationState, SourceKind};
use dl_clip_studio::store::{clips, publications};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::jobs::{self, kind};
use super::{media, Shared, Studio};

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

fn store_error(error: dl_clip_studio::Error) -> (StatusCode, Json<Value>) {
    use dl_clip_studio::Error as E;
    match error {
        E::NotFound => refuse(StatusCode::NOT_FOUND, "not_found"),
        E::Duplicate => refuse(StatusCode::CONFLICT, "duplicate"),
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
    let link = media::parse_link(&request.url)
        .filter(|link| link.kind == SourceKind::Twitch)
        .ok_or_else(|| refuse(StatusCode::BAD_REQUEST, "not_a_twitch_clip"))?;
    let broadcaster_id = request.broadcaster_id.trim();
    if broadcaster_id.is_empty() || !broadcaster_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(StatusCode::BAD_REQUEST, "broadcaster_id"));
    }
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
            profile_url,
            consent_id,
        },
    )
    .await
    .map_err(store_error)?;
    jobs::enqueue(&studio, Lane::Media, kind::MEDIA_PROCESS, clip_id).await;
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
    let broadcaster_id = request.broadcaster_id.trim();
    if broadcaster_id.is_empty() || !broadcaster_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refuse(StatusCode::BAD_REQUEST, "broadcaster_id"));
    }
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

async fn final_media(
    State(studio): State<Shared>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(publication_id): Path<i64>,
    request: Request,
) -> Response {
    if let Err(refused) = authorize(&studio, peer, request.headers()) {
        return refused.into_response();
    }
    let publication = match publications::get(&studio.pool, publication_id).await {
        Ok((publication, _)) => publication,
        Err(error) => return store_error(error).into_response(),
    };
    let servable = [PublicationState::Uploading, PublicationState::Private]
        .iter()
        .any(|state| state.as_str() == publication.state);
    let Some(path) = publication.final_path.filter(|_| servable) else {
        return refuse(StatusCode::NOT_FOUND, "not_found").into_response();
    };
    let file = studio.cfg.storage_root.join(path);
    match ServeFile::new(file).oneshot(request).await {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    }
}

pub fn router(studio: Shared) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/opt-ins"), get(opt_ins))
        .route(&format!("{PREFIX}/clips"), post(import_clip))
        .route(&format!("{PREFIX}/consents"), post(consents))
        .route(&format!("{PREFIX}/media/{{id}}"), get(final_media))
        .with_state(studio)
}
