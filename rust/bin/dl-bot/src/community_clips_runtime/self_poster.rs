use super::{a, delta_web_privacy_binding::PrivacyBinding, e, Host};
use a::{contract::Error, dashboard::VerifiedSession};
use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const POSTER_TIMEOUT_SECONDS: u32 = 20;
const POSTER_LEASE_SECONDS: u64 = 60;

struct OwnerGate {
    pool: PgPool,
    subjects: Vec<String>,
    handle: tokio::runtime::Handle,
}
impl OwnerGate {
    fn decide(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.action != e::Action::Preview
            || c.lease.is_some()
            || c.revision.is_some()
            || self.subjects.first().map(String::as_str) != Some(c.principal.actor_id.as_str())
        {
            return Err(e::Error::Forbidden);
        }
        let asset = c.asset.ok_or(e::Error::Forbidden)?;
        let owned: bool = self
            .handle
            .block_on(owned_clip(
                &self.pool,
                &c.principal.guild_id,
                c.resource,
                asset,
                &self.subjects,
            ))
            .map_err(|_| e::Error::Storage)?;
        if owned {
            Ok(())
        } else {
            Err(e::Error::Forbidden)
        }
    }
}
impl e::Gate for OwnerGate {
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        self.decide(c)
    }
    fn recheck(&self, c: &e::Check<'_>) -> e::Result<()> {
        self.decide(c)
    }
}
pub(super) async fn owned_clip(
    pool: &PgPool,
    guild: &str,
    clip: Uuid,
    asset: Uuid,
    subjects: &[String],
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND s.blob_ref=$3 AND g.creator_id=ANY($4) AND c.rights='active' AND c.asset='ready' AND g.status='active' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref=s.blob_ref))")
        .bind(guild)
        .bind(clip)
        .bind(asset.to_string())
        .bind(subjects)
        .fetch_one(pool)
        .await
}
pub(super) async fn clip_asset(
    pool: &PgPool,
    guild: &str,
    clip: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    let blob: Option<Option<String>> = sqlx::query_scalar("SELECT s.blob_ref FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE c.guild_id=$1 AND c.clip_id=$2")
        .bind(guild)
        .bind(clip)
        .fetch_optional(pool)
        .await?;
    Ok(blob.flatten().and_then(|b| Uuid::parse_str(&b).ok()))
}
fn missing() -> Response {
    StatusCode::NOT_FOUND.into_response()
}
fn busy() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "5")],
    )
        .into_response()
}
pub(super) enum Poster {
    Jpeg(Vec<u8>),
    Missing,
    Busy,
}
pub(super) struct Cut {
    pub(super) pool: PgPool,
    pub(super) store: e::store::Store,
    pub(super) sandbox: e::probe::Sandbox,
    pub(super) guild: String,
    pub(super) actor: String,
    pub(super) subjects: Vec<String>,
}
pub(super) async fn cut(c: Cut, clip: Uuid) -> Poster {
    let asset = match clip_asset(&c.pool, &c.guild, clip).await {
        Ok(Some(asset)) => asset,
        Ok(None) => return Poster::Missing,
        Err(_) => return Poster::Busy,
    };
    let gate = Arc::new(OwnerGate {
        pool: c.pool,
        subjects: c.subjects,
        handle: tokio::runtime::Handle::current(),
    });
    let access = e::store::Access {
        principal: e::Principal {
            guild_id: c.guild,
            actor_id: c.actor,
        },
        action: e::Action::Preview,
        resource: clip,
        revision: None,
        asset,
        lease: None,
    };
    let (store, sandbox) = (c.store, c.sandbox);
    let result = e::pg::spawn_blocking_scoped(move || {
        let mut reader = store.open(gate, access, e::store::now() + POSTER_LEASE_SECONDS)?;
        reader.poster(&sandbox)
    })
    .await;
    match result {
        Ok(Ok(jpeg)) => Poster::Jpeg(jpeg),
        Ok(Err(e::Error::Busy | e::Error::Storage | e::Error::Provider)) | Err(_) => Poster::Busy,
        Ok(Err(_)) => Poster::Missing,
    }
}
pub(super) async fn poster(
    State(h): State<Host>,
    Extension(s): Extension<VerifiedSession>,
    Path(clip): Path<Uuid>,
) -> Response {
    let subjects = match PrivacyBinding(h.runtime.clone())
        .self_subjects(&s.actor)
        .await
    {
        Ok(subjects) => subjects,
        Err(Error::Storage) => return busy(),
        Err(_) => return missing(),
    };
    let c = Cut {
        pool: h.runtime.pool.clone(),
        store: h.runtime.worker.store.clone(),
        sandbox: e::probe::Sandbox {
            timeout_seconds: h
                .runtime
                .worker
                .probe
                .timeout_seconds
                .clamp(1, POSTER_TIMEOUT_SECONDS),
        },
        guild: s.actor.guild_id.as_str().to_owned(),
        actor: s.actor.actor_id.as_str().to_owned(),
        subjects,
    };
    match cut(c, clip).await {
        Poster::Jpeg(jpeg) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            jpeg,
        )
            .into_response(),
        Poster::Missing => missing(),
        Poster::Busy => busy(),
    }
}
