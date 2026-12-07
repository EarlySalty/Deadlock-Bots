use super::{a, e, intent, me, media, response, web, Binding, Error, PortError};
use a::submission::link_queue as queue;
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{post, put},
    Json, Router,
};
use http_body_util::BodyExt;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::io::Seek;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

pub(super) const MAX_DURATION_SECONDS: u64 = 600;
const PREFIX: &str = "/internal/master/v1/community-clips/media/link-imports";

pub(super) fn source(provider: web::Provider, url: &str) -> Result<intent::Source, PortError> {
    let reference = e::ingress::provider_reference(url).map_err(|_| Error::Invalid)?;
    let name = match (provider, reference.provider) {
        (web::Provider::Twitch, e::ingress::Provider::Twitch) => "twitch",
        (web::Provider::Youtube, e::ingress::Provider::YouTube) => "youtube",
        (web::Provider::Medal, e::ingress::Provider::Medal) => "medal",
        _ => return Err(Error::Invalid.into()),
    };
    Ok(intent::link_source(name, &reference.source_id)?)
}

pub(super) async fn failure_code(
    pool: &PgPool,
    guild: &str,
    op: Uuid,
) -> Result<Option<String>, Error> {
    queue::failure(pool, guild, op).await
}

fn live(b: &Binding) -> Result<(&PgPool, &str), Error> {
    if !b.policy.runtime.active() {
        return Err(Error::Forbidden);
    }
    Ok((&b.policy.runtime.pool, b.policy.runtime.guild.as_str()))
}

async fn claim_job(b: &Binding) -> Result<Value, Error> {
    let (pool, guild) = live(b)?;
    if !b.policy.runtime.worker.store.admits_new() {
        return Ok(json!({"job":null}));
    }
    let Some(job) = queue::claim(pool, guild).await? else {
        return Ok(json!({"job":null}));
    };
    let reference = e::ingress::provider_reference(&job.url).map_err(|_| Error::Storage)?;
    if intent::link_uri(&job.provider, &reference.source_id).as_deref() != Some(job.url.as_str()) {
        return Err(Error::Storage);
    }
    let max_bytes = job
        .max_upload_bytes
        .min(b.policy.runtime.worker.store.max_upload());
    Ok(json!({"job":{
        "operation_id":job.operation_id,
        "provider":job.provider,
        "url":job.url,
        "max_bytes":max_bytes.to_string(),
        "max_duration_seconds":MAX_DURATION_SECONDS,
        "lease_token":job.lease_token,
    }}))
}

async fn claim(State(b): State<Binding>) -> Response {
    response(claim_job(&b).await)
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Error> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Invalid)
}

async fn spool(b: &Binding, body: Body, length: u64) -> Result<std::fs::File, Error> {
    let file = b
        .policy
        .runtime
        .worker
        .store
        .quarantine()
        .map_err(|_| Error::Storage)?;
    let mut writer =
        tokio::fs::File::from_std(file.as_file().try_clone().map_err(|_| Error::Storage)?);
    let mut body = body;
    let mut written: u64 = 0;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| Error::Invalid)?;
        let Some(data) = frame.data_ref() else {
            continue;
        };
        written = written
            .checked_add(data.len() as u64)
            .filter(|n| *n <= length)
            .ok_or(Error::Invalid)?;
        writer.write_all(data).await.map_err(|_| Error::Storage)?;
    }
    writer.flush().await.map_err(|_| Error::Storage)?;
    if written != length {
        return Err(Error::Invalid);
    }
    let mut reader = file.reopen().map_err(|_| Error::Storage)?;
    reader
        .seek(std::io::SeekFrom::Start(0))
        .map_err(|_| Error::Storage)?;
    Ok(reader)
}

enum Refusal {
    Api(Error),
    TooLarge,
}

impl From<Error> for Refusal {
    fn from(e: Error) -> Self {
        Self::Api(e)
    }
}

fn refused(result: Result<Value, Refusal>) -> Response {
    match result {
        Ok(v) => response(Ok(v)),
        Err(Refusal::Api(e)) => response(Err(e)),
        Err(Refusal::TooLarge) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"code":"too_large","message":"original exceeds the policy limit","request_id":Uuid::new_v4().to_string()})),
        )
            .into_response(),
    }
}

async fn admitted(b: &Binding, length: u64) -> Result<bool, Error> {
    let store = b.policy.runtime.worker.store.clone();
    if !store.admits_new() {
        return Ok(false);
    }
    Ok(
        e::pg::spawn_blocking_scoped(move || store.admit_import(length))
            .await
            .map_err(|_| Error::Storage)?
            .is_ok(),
    )
}

async fn deliver(b: &Binding, op: Uuid, headers: &HeaderMap, body: Body) -> Result<Value, Refusal> {
    let (pool, guild) = live(b)?;
    let token = header(headers, "X-Lease-Token")?;
    queue::lease_hash(token)?;
    let length = header(headers, "Content-Length")?
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(Error::Invalid)?;
    let lease = queue::leased(pool, guild, op, token).await?;
    let limit = lease
        .max_upload_bytes
        .min(b.policy.runtime.worker.store.max_upload());
    if length > limit {
        queue::settle(pool, guild, op, token, Some("too_large")).await?;
        return Err(Refusal::TooLarge);
    }
    if !admitted(b, length).await? {
        queue::release(pool, guild, op, token).await?;
        return Err(Error::Storage.into());
    }
    let p = e::Principal {
        guild_id: guild.to_owned(),
        actor_id: lease.actor,
    };
    let mut file = spool(b, body, length).await?;
    let api = b.api.clone();
    let max_ms = MAX_DURATION_SECONDS * 1000;
    let imported =
        e::pg::spawn_blocking_scoped(move || api.import_link(&p, op, length, max_ms, &mut file))
            .await
            .map_err(|_| Error::Storage)?;
    match imported {
        Ok(media::LinkImport::Imported(asset)) => {
            queue::settle(pool, guild, op, token, None).await?;
            Ok(json!({"asset_ref":asset.asset_ref}))
        }
        Ok(media::LinkImport::TooLong) => {
            queue::settle(pool, guild, op, token, Some("too_long")).await?;
            Err(Error::Media.into())
        }
        Ok(media::LinkImport::Capacity) | Err(e::Error::Busy) => {
            queue::release(pool, guild, op, token).await?;
            Err(Error::Storage.into())
        }
        Err(e::Error::Invalid | e::Error::Limit) => {
            queue::settle(pool, guild, op, token, Some("media_rejected")).await?;
            Err(Error::Media.into())
        }
        Err(err @ (e::Error::Forbidden | e::Error::NotFound | e::Error::Conflict)) => {
            queue::settle(pool, guild, op, token, Some("expired")).await?;
            Err(me(err).into())
        }
        Err(err @ (e::Error::Storage | e::Error::Provider)) => {
            queue::retry(pool, guild, op, token).await?;
            Err(me(err).into())
        }
    }
}

async fn original(
    State(b): State<Binding>,
    Path(op): Path<Uuid>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    refused(deliver(&b, op, &headers, body).await)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Failure {
    lease_token: String,
    code: String,
}

async fn report(b: &Binding, op: Uuid, f: Failure) -> Result<Value, Error> {
    let (pool, guild) = live(b)?;
    queue::report(pool, guild, op, &f.lease_token, &f.code).await?;
    Ok(json!({"recorded":true}))
}

async fn failure(
    State(b): State<Binding>,
    Path(op): Path<Uuid>,
    Json(f): Json<Failure>,
) -> Response {
    response(report(&b, op, f).await)
}

pub(in super::super) fn router(b: Binding) -> Router {
    Router::new()
        .route(&format!("{PREFIX}/claim"), post(claim))
        .route(
            &format!("{PREFIX}/{{op}}/original"),
            put(original).layer(DefaultBodyLimit::disable()),
        )
        .route(&format!("{PREFIX}/{{op}}/failure"), post(failure))
        .with_state(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_link_round_trips_for_real_url_shapes() {
        let cases = [
            (
                web::Provider::Twitch,
                "https://clips.twitch.tv/FunnyClipSlug-AbCdEf123_xyz",
                "clips.twitch.tv",
            ),
            (
                web::Provider::Twitch,
                "https://www.twitch.tv/somechannel/clip/FunnyClipSlug-AbCdEf123_xyz",
                "clips.twitch.tv",
            ),
            (
                web::Provider::Youtube,
                "https://www.youtube.com/shorts/dQw4w9WgXcQ",
                "www.youtube.com",
            ),
            (
                web::Provider::Youtube,
                "https://youtu.be/dQw4w9WgXcQ",
                "www.youtube.com",
            ),
            (
                web::Provider::Youtube,
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                "www.youtube.com",
            ),
            (
                web::Provider::Youtube,
                "https://www.youtube.com/clip/UgkxAbCdEfGhIjKlMnOpQrStUvWxYz0123",
                "www.youtube.com",
            ),
            (
                web::Provider::Medal,
                "https://medal.tv/clips/abc123XYZ",
                "medal.tv",
            ),
            (
                web::Provider::Medal,
                "https://medal.tv/games/deadlock/clips/abc123XYZ/slug-title",
                "medal.tv",
            ),
        ];
        for (provider, url, host) in cases {
            let Ok(intent::Source::Link {
                provider: name,
                source_id,
                canonical_uri,
            }) = source(provider, url)
            else {
                panic!("rejected {url}");
            };
            let reference = e::ingress::provider_reference(&canonical_uri).expect(url);
            assert_eq!(reference.source_id, source_id, "{url}");
            assert_eq!(
                intent::link_uri(&name, &reference.source_id).as_deref(),
                Some(canonical_uri.as_str()),
                "{url}"
            );
            assert!(
                canonical_uri.starts_with(&format!("https://{host}/")),
                "{url}"
            );
        }
        assert!(source(
            web::Provider::Youtube,
            "https://clips.twitch.tv/FunnyClipSlug"
        )
        .is_err());
        assert!(source(web::Provider::Medal, "https://evil.example/clips/abc").is_err());
    }
}
