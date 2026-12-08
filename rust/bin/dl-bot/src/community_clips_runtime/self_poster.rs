use super::{a, e, Host};
use a::dashboard::VerifiedSession;
use axum::{
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension,
};
use sqlx::PgPool;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;
use uuid::Uuid;

const POSTER_TIMEOUT_SECONDS: u32 = 20;
const PROBE_KILL_AFTER_SECONDS: u64 = 2;
const POSTER_LEASE_SECONDS: u64 =
    2 * (POSTER_TIMEOUT_SECONDS as u64 + PROBE_KILL_AFTER_SECONDS) + 30;
const POSTER_CUTS: usize = 2;
const POSTER_WAIT: Duration = Duration::from_secs(5);
const POSTER_CACHE_BYTES: usize = 32 * 1024 * 1024;

static CUTS: Semaphore = Semaphore::const_new(POSTER_CUTS);
static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);

type Key = (String, Uuid);
#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Arc<Vec<u8>>>,
    order: VecDeque<Key>,
    bytes: usize,
}
impl Cache {
    fn get(&self, key: &Key) -> Option<Arc<Vec<u8>>> {
        self.entries.get(key).cloned()
    }
    fn put(&mut self, key: Key, jpeg: Arc<Vec<u8>>) {
        if jpeg.len() > POSTER_CACHE_BYTES || self.entries.contains_key(&key) {
            return;
        }
        self.bytes += jpeg.len();
        self.order.push_back(key.clone());
        self.entries.insert(key, jpeg);
        while self.bytes > POSTER_CACHE_BYTES {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(gone) = self.entries.remove(&old) {
                self.bytes -= gone.len();
            }
        }
    }
}
fn cached(key: &Key) -> Option<Arc<Vec<u8>>> {
    CACHE.lock().ok().and_then(|c| c.get(key))
}
fn remember(key: Key, jpeg: Arc<Vec<u8>>) {
    if let Ok(mut c) = CACHE.lock() {
        c.put(key, jpeg);
    }
}

struct OwnerGate {
    pool: PgPool,
    handle: tokio::runtime::Handle,
}
impl OwnerGate {
    fn decide(&self, c: &e::Check<'_>, fenced: bool) -> e::Result<()> {
        if c.action != e::Action::Preview || c.lease.is_some() || c.revision.is_some() {
            return Err(e::Error::Forbidden);
        }
        let asset = c.asset.ok_or(e::Error::Forbidden)?;
        let owned = self
            .handle
            .block_on(owned_clip(
                &self.pool,
                &c.principal.guild_id,
                &c.principal.actor_id,
                c.resource,
                asset,
                fenced,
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
        self.decide(c, true)
    }
    fn recheck(&self, c: &e::Check<'_>) -> e::Result<()> {
        self.decide(c, false)
    }
}
pub(super) async fn owned_clip(
    pool: &PgPool,
    guild: &str,
    actor: &str,
    clip: Uuid,
    asset: Uuid,
    fenced: bool,
) -> Result<bool, sqlx::Error> {
    let Some(discord) = actor
        .strip_prefix("discord:")
        .and_then(|v| v.parse::<i64>().ok())
        .filter(|v| *v > 0)
    else {
        return Ok(false);
    };
    let mut tx = pool.begin().await?;
    sqlx::query(if fenced {
        "SELECT community_clips.lock_privacy_read_fence()"
    } else {
        "SET TRANSACTION READ ONLY"
    })
    .execute(&mut *tx)
    .await?;
    let enabled: Option<bool> = sqlx::query_scalar(if fenced {
        "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE"
    } else {
        "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1"
    })
    .bind(guild)
    .fetch_optional(&mut *tx)
    .await?;
    let owned = if enabled == Some(true) {
        sqlx::query_scalar("SELECT community_clips.privacy_restore_ready() AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($4)) AND EXISTS(SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.sources s USING(guild_id,provider,source_id) JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id=$1 AND c.clip_id=$2 AND s.blob_ref=$3 AND (g.creator_id=$4 OR g.creator_id IN (SELECT 'twitch:'||p.platform_user_id FROM core.discord_platform_connections p WHERE p.discord_id=$5 AND p.platform='twitch' AND p.verified)) AND c.rights='active' AND c.asset='ready' AND g.status='active' AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=c.guild_id AND t.asset_ref=s.blob_ref) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects x WHERE x.subject_hash=community_clips.subject_hash(g.creator_id)))")
            .bind(guild)
            .bind(clip)
            .bind(asset.to_string())
            .bind(actor)
            .bind(discord)
            .fetch_one(&mut *tx)
            .await?
    } else {
        false
    };
    tx.commit().await?;
    Ok(owned)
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
    Jpeg(Arc<Vec<u8>>),
    Missing,
    Busy,
}
pub(super) struct Cut {
    pub(super) pool: PgPool,
    pub(super) store: e::store::Store,
    pub(super) sandbox: e::probe::Sandbox,
    pub(super) guild: String,
    pub(super) actor: String,
}
fn outcome(result: Result<e::Result<Arc<Vec<u8>>>, tokio::task::JoinError>) -> Poster {
    match result {
        Ok(Ok(jpeg)) => Poster::Jpeg(jpeg),
        Ok(Err(e::Error::Busy | e::Error::Storage | e::Error::Provider)) | Err(_) => Poster::Busy,
        Ok(Err(_)) => Poster::Missing,
    }
}
pub(super) async fn cut(c: Cut, clip: Uuid) -> Poster {
    let asset = match clip_asset(&c.pool, &c.guild, clip).await {
        Ok(Some(asset)) => asset,
        Ok(None) => return Poster::Missing,
        Err(_) => return Poster::Busy,
    };
    let key = (c.guild.clone(), asset);
    let gate = Arc::new(OwnerGate {
        pool: c.pool,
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
    let store = c.store;
    if let Some(jpeg) = cached(&key) {
        let (store, gate) = (store.clone(), gate.clone());
        let access = access.clone();
        return outcome(
            e::pg::spawn_blocking_scoped(move || {
                store.admitted(gate.as_ref(), &access).map(|()| jpeg)
            })
            .await,
        );
    }
    let Ok(Ok(permit)) = tokio::time::timeout(POSTER_WAIT, CUTS.acquire()).await else {
        return Poster::Busy;
    };
    let sandbox = c.sandbox;
    let poster = outcome(
        e::pg::spawn_blocking_scoped(move || {
            let _permit = permit;
            let mut reader = store.open(gate, access, e::store::now() + POSTER_LEASE_SECONDS)?;
            reader.poster(&sandbox).map(Arc::new)
        })
        .await,
    );
    if let Poster::Jpeg(jpeg) = &poster {
        remember(key, jpeg.clone());
    }
    poster
}
pub(super) async fn poster(
    State(h): State<Host>,
    Extension(s): Extension<VerifiedSession>,
    Path(clip): Path<Uuid>,
) -> Response {
    if s.actor.guild_id.as_str() != h.runtime.guild {
        return missing();
    }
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
    };
    match cut(c, clip).await {
        Poster::Jpeg(jpeg) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            jpeg.as_ref().clone(),
        )
            .into_response(),
        Poster::Missing => missing(),
        Poster::Busy => busy(),
    }
}
