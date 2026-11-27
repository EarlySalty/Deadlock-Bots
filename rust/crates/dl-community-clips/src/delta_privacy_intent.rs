//! Authoritative I2 intent. Trusted host supplies a freshly authenticated
//! Actor; neither client identity nor a client-provided receipt grants rights.
use crate::{
    contract::{Credit, Error},
    rights::{attestation::RightsAttestation, Actor},
    store::{db, Store},
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::{PgPool, Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};
use uuid::Uuid;
// Reimport is an extension of this canonical intent authority, not an
// independent session, grant, or receipt authority.
#[path = "delta_privacy_reimport.rs"]
pub mod reimport;

type TagMac = Hmac<Sha256>;
struct Keys {
    active: i32,
    versions: BTreeMap<i32, TagMac>,
}
static KEYS: OnceLock<Keys> = OnceLock::new();
fn parse(value: &str) -> Result<Keys, Error> {
    let mut p = value.split(';');
    let active = p
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .filter(|v| *v > 0)
        .ok_or(Error::Storage)?;
    let mut versions = BTreeMap::new();
    let mut used = BTreeSet::new();
    for part in p {
        let (v, h) = part.split_once(':').ok_or(Error::Storage)?;
        let v = v
            .parse::<i32>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or(Error::Storage)?;
        if h.len() != 64 || !h.is_ascii() || versions.contains_key(&v) {
            return Err(Error::Storage);
        }
        let mut raw = [0u8; 32];
        for (i, b) in raw.iter_mut().enumerate() {
            *b = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).map_err(|_| Error::Storage)?;
        }
        if !used.insert(raw) {
            return Err(Error::Storage);
        }
        versions.insert(v, TagMac::new_from_slice(&raw).map_err(|_| Error::Storage)?);
    }
    if !versions.contains_key(&active) {
        return Err(Error::Storage);
    }
    Ok(Keys { active, versions })
}
pub fn initialize(value: &str) -> Result<(), Error> {
    KEYS.set(parse(value)?).map_err(|_| Error::Storage)
}
fn tag(version: i32, domain: &[u8], data: &[u8]) -> Result<String, Error> {
    let mut m = KEYS
        .get()
        .and_then(|k| k.versions.get(&version))
        .ok_or(Error::Storage)?
        .clone();
    m.update(b"ccs:web-intent:v1\0");
    m.update(&version.to_be_bytes());
    m.update(&(domain.len() as u64).to_be_bytes());
    m.update(domain);
    m.update(data);
    Ok(m.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

// Independent operation keyring; creator bindings additionally use the
// independent creator-evidence keyring. No key or identity in logs.
fn operation_binding(
    creator: bool,
    version: Option<i32>,
    guild: &str,
    subject: &str,
    op: Uuid,
    purpose: &[u8],
    facts: &[u8],
) -> Result<(i32, String), Error> {
    if creator {
        return crate::rights::evidence::intent_binding(
            true, version, guild, subject, op, purpose, facts,
        );
    }
    let version = version
        .or_else(|| KEYS.get().map(|k| k.active))
        .ok_or(Error::Storage)?;
    let data = serde_json::to_vec(&(guild, subject, op, facts)).map_err(|_| Error::Invalid)?;
    Ok((version, tag(version, purpose, &data)?))
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    Upload {
        bytes: i64,
        sha256: String,
    },
    Twitch {
        source_id: String,
        canonical_uri: String,
    },
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub source: Source,
    pub credit: Credit,
    pub attestation: RightsAttestation,
}
#[derive(Clone, sqlx::FromRow)]
struct Row {
    created_at: chrono::DateTime<chrono::Utc>,
    reimport_generation: Option<Uuid>,
    upload_id: Option<Uuid>,
    revision: i64,
    policy_revision: i64,
    expires_epoch: i64,
    actor_key_version: i32,
    actor_binding: String,
    creator_key_version: i32,
    creator_binding: String,
    rights_binding: String,
    actor_id: Option<String>,
    creator_id: Option<String>,
    input: Option<serde_json::Value>,
    consumed_grant: Option<Uuid>,
    consumed_clip: Option<Uuid>,
}
#[derive(Clone, sqlx::FromRow)]
pub struct Configuration {
    pub revision: i64,
    pub max_upload_bytes: i64,
    pub intent_ttl_seconds: i32,
    pub allow_upload: bool,
    pub allow_twitch: bool,
    pub license_version: String,
    pub license_policy_revision: i64,
    pub wording_hash: String,
}
pub struct Snapshot {
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub upload_id: Option<Uuid>,
    pub operation: Uuid,
    pub revision: i64,
    pub expires_epoch: i64,
    pub actor_key_version: i32,
    pub actor_binding: String,
    pub rights_binding: String,
    pub creator_id: String,
    pub input: Input,
}
pub enum Status {
    Pending(Snapshot),
    Accepted { grant: Uuid, clip: Uuid },
}

fn subject(actor: &Actor) -> Result<String, Error> {
    let id = actor
        .discord_user_id
        .as_ref()
        .filter(|_| actor.member)
        .ok_or(Error::Forbidden)?;
    let subject = format!("discord:{}", id.as_str());
    if actor.actor_id.as_str() != subject {
        return Err(Error::Forbidden);
    }
    Ok(subject)
}
fn bounded(v: &str, n: usize) -> bool {
    !v.trim().is_empty() && v.len() <= n && !v.chars().any(char::is_control)
}
fn sha(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
async fn configuration_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
) -> Result<Configuration, Error> {
    sqlx::query_as("SELECT p.revision,p.max_upload_bytes,p.intent_ttl_seconds,p.allow_upload,p.allow_twitch,
       l.version AS license_version,a.revision AS license_policy_revision,encode(a.wording_hash,'hex') AS wording_hash
       FROM community_clips.submission_intent_policies p
       JOIN community_clips.guild_settings s USING(guild_id)
       JOIN community_clips.license_versions l ON (s.guild_id,s.current_license_version)=(l.guild_id,l.version)
       JOIN community_clips.grant_attestation_policies a ON (a.guild_id,a.license_version)=(l.guild_id,l.version)
       WHERE p.guild_id=$1 AND p.active AND p.approved_at IS NOT NULL AND s.enabled
       AND a.active AND a.approved_at IS NOT NULL AND a.revoked_at IS NULL
       AND a.wording_hash=l.wording_hash AND l.approved_at IS NOT NULL AND community_clips.privacy_restore_ready() FOR SHARE OF p,a,l")
       .bind(guild).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)
}
pub async fn configuration(pool: &PgPool, actor: &Actor) -> Result<Configuration, Error> {
    let who = subject(actor)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    require_not_erased(&mut tx, &who, &who).await?;
    require_purpose(&mut tx, actor.guild_id.as_str(), &who, &who).await?;
    let cfg = configuration_tx(&mut tx, actor.guild_id.as_str()).await?;
    tx.commit().await.map_err(db)?;
    Ok(cfg)
}
async fn require_not_erased(
    tx: &mut Transaction<'_, Postgres>,
    actor: &str,
    creator: &str,
) -> Result<(), Error> {
    let erased: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects
      WHERE subject_hash IN (community_clips.subject_hash($1),community_clips.subject_hash($2)))",
    )
    .bind(actor)
    .bind(creator)
    .fetch_one(&mut **tx)
    .await
    .map_err(db)?;
    if erased {
        return Err(Error::Rights);
    }
    Ok(())
}
async fn require_purpose(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    actor: &str,
    creator: &str,
) -> Result<(), Error> {
    let id = actor
        .strip_prefix("discord:")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| *n > 0)
        .ok_or(Error::Forbidden)?;
    let denied:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND (opted_out OR deleted_at IS NOT NULL)) OR EXISTS(SELECT 1 FROM community_clips.erasure_blocks WHERE guild_id=$2 AND subject_hash IN(community_clips.subject_hash($3),community_clips.subject_hash($4)))")
      .bind(id).bind(guild).bind(actor).bind(creator).fetch_one(&mut **tx).await.map_err(db)?;
    if denied {
        return Err(Error::Rights);
    }
    Ok(())
}
async fn creator_for(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    actor: &str,
    input: &Input,
    cfg: &Configuration,
    generation: Option<Uuid>,
    created_at: chrono::DateTime<chrono::Utc>,
) -> Result<String, Error> {
    input.attestation.validate(&cfg.license_version)?;
    if input.attestation.policy_revision != cfg.license_policy_revision
        || input.attestation.wording_hash != cfg.wording_hash
        || !bounded(&input.credit.name, 150)
        || !bounded(&input.credit.platform, 32)
        || input.credit.profile_url.is_some()
    {
        return Err(Error::Rights);
    }
    let creator = match &input.source {
        Source::Upload { bytes, sha256 }
            if cfg.allow_upload && *bytes > 0 && *bytes <= cfg.max_upload_bytes && sha(sha256) =>
        {
            actor.to_owned()
        }
        Source::Twitch {
            source_id,
            canonical_uri,
        } if cfg.allow_twitch
            && bounded(source_id, 256)
            && source_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && canonical_uri == &format!("https://clips.twitch.tv/{source_id}") =>
        {
            // Only a currently verified, unambiguous platform link can bind a
            // Twitch creator. E independently checks the clip's broadcaster.
            let id = actor
                .strip_prefix("discord:")
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|n| *n > 0)
                .ok_or(Error::Forbidden)?;
            let links:Vec<String>=sqlx::query_scalar("SELECT platform_user_id FROM core.discord_platform_connections
             WHERE discord_id=$1 AND platform='twitch' AND verified ORDER BY platform_user_id LIMIT 2 FOR SHARE")
              .bind(id).fetch_all(&mut **tx).await.map_err(db)?;
            if links.len() != 1
                || !links[0]
                    .parse::<u64>()
                    .is_ok_and(|n| n > 0 && n.to_string() == links[0])
            {
                return Err(Error::Rights);
            }
            format!("twitch:{}", links[0])
        }
        _ => return Err(Error::Forbidden),
    };
    if let Some(generation) = generation {
        if creator != actor || !matches!(input.source, Source::Upload { .. }) {
            return Err(Error::Rights);
        }
        reimport::require_subject_upload(tx, guild, actor, generation, created_at).await?;
    } else {
        require_not_erased(tx, actor, &creator).await?;
        require_purpose(tx, guild, actor, &creator).await?;
    }
    input
        .attestation
        .require_current(tx, guild, &cfg.license_version)
        .await?;
    Ok(creator)
}
// Preserve the original encoding for pre-existing ordinary intent receipts;
// only explicitly new reimport operations carry the extra generation.
fn rights_facts(
    policy: i64,
    expiry: i64,
    creator: &str,
    input: &[u8],
    generation: Option<Uuid>,
) -> Result<Vec<u8>, Error> {
    match generation {
        Some(g) => serde_json::to_vec(&(policy, expiry, creator, input, "web_manual_upload", g)),
        None => serde_json::to_vec(&(policy, expiry, creator, input)),
    }
    .map_err(|_| Error::Invalid)
}
fn canonical(input: &Input) -> Result<Vec<u8>, Error> {
    serde_json::to_vec(input).map_err(|_| Error::Invalid)
}
async fn read(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    op: Uuid,
) -> Result<Option<Row>, Error> {
    sqlx::query_as("SELECT created_at,reimport_generation,upload_id,revision,policy_revision,expires_epoch,actor_key_version,actor_binding,creator_key_version,creator_binding,
      rights_binding,actor_id,creator_id,input,consumed_grant,consumed_clip FROM community_clips.submission_intents WHERE guild_id=$1 AND operation_id=$2")
      .bind(guild).bind(op).fetch_optional(&mut **tx).await.map_err(db)
}
fn verify_actor(guild: &str, op: Uuid, who: &str, row: &Row) -> Result<(), Error> {
    let (_, tag) = operation_binding(
        false,
        Some(row.actor_key_version),
        guild,
        who,
        op,
        b"actor",
        &[],
    )?;
    if tag != row.actor_binding {
        return Err(Error::NotFound);
    }
    Ok(())
}
async fn pending(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    op: Uuid,
    who: &str,
    row: Row,
) -> Result<Snapshot, Error> {
    verify_actor(guild, op, who, &row)?;
    if row.actor_id.as_deref() != Some(who) {
        return Err(Error::NotFound);
    }
    let now: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
    if row.expires_epoch <= now {
        return Err(Error::Rights);
    }
    let cfg = configuration_tx(tx, guild).await?;
    if cfg.revision != row.policy_revision {
        return Err(Error::Rights);
    }
    let input: Input =
        serde_json::from_value(row.input.ok_or(Error::Rights)?).map_err(|_| Error::Rights)?;
    let creator = creator_for(
        tx,
        guild,
        who,
        &input,
        &cfg,
        row.reimport_generation,
        row.created_at,
    )
    .await?;
    if row.creator_id.as_deref() != Some(creator.as_str()) {
        return Err(Error::Rights);
    }
    let (_, ctag) = operation_binding(
        true,
        Some(row.creator_key_version),
        guild,
        &creator,
        op,
        b"creator",
        &[],
    )?;
    let data = canonical(&input)?;
    let facts = rights_facts(
        row.policy_revision,
        row.expires_epoch,
        &ctag,
        &data,
        row.reimport_generation,
    )?;
    let (_, rights) = operation_binding(
        false,
        Some(row.actor_key_version),
        guild,
        who,
        op,
        b"rights",
        &facts,
    )?;
    if ctag != row.creator_binding || rights != row.rights_binding {
        return Err(Error::Rights);
    }
    Ok(Snapshot {
        created_at: row.created_at,
        upload_id: row.upload_id,
        operation: op,
        revision: row.revision,
        expires_epoch: row.expires_epoch,
        actor_key_version: row.actor_key_version,
        actor_binding: row.actor_binding,
        rights_binding: row.rights_binding,
        creator_id: creator,
        input,
    })
}
/// Exact idempotent begin, never refresh expiry or accept changed declarations
/// under an old operation. No receipt or Grant is created at this stage.
pub async fn begin(pool: &PgPool, actor: &Actor, op: Uuid, input: Input) -> Result<Status, Error> {
    begin_scoped(pool, actor, op, input, None).await
}
/// Only the trusted restricted WEB session supplies this generation.
pub async fn begin_reimport(
    pool: &PgPool,
    actor: &Actor,
    op: Uuid,
    input: Input,
    generation: Uuid,
) -> Result<Status, Error> {
    if generation.is_nil() || !matches!(input.source, Source::Upload { .. }) {
        return Err(Error::Rights);
    }
    begin_scoped(pool, actor, op, input, Some(generation)).await
}
async fn begin_scoped(
    pool: &PgPool,
    actor: &Actor,
    op: Uuid,
    input: Input,
    generation: Option<Uuid>,
) -> Result<Status, Error> {
    if op.is_nil() {
        return Err(Error::Invalid);
    }
    let who = subject(actor)?;
    let guild = actor.guild_id.as_str();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    if generation.is_none() {
        require_not_erased(&mut tx, &who, &who).await?;
    }
    if let Some(row) = read(&mut tx, guild, op).await? {
        if row.reimport_generation != generation {
            return Err(Error::Rights);
        }
        let old = status_row(&mut tx, guild, op, &who, row).await?;
        // An accepted operation no longer contains raw declarations. Do not
        // pretend to accept a changed begin body under the old operation.
        match &old {
            Status::Pending(s) if canonical(&s.input)? == canonical(&input)? => {}
            _ => return Err(Error::Rights),
        }
        tx.commit().await.map_err(db)?;
        return Ok(old);
    }
    let cfg = configuration_tx(&mut tx, guild).await?;
    let created_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let creator = creator_for(&mut tx, guild, &who, &input, &cfg, generation, created_at).await?;
    let expires_epoch: i64 = sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint+$1::bigint",
    )
    .bind(i64::from(cfg.intent_ttl_seconds))
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let (av, atag) = operation_binding(false, None, guild, &who, op, b"actor", &[])?;
    let (cv, ctag) = operation_binding(true, None, guild, &creator, op, b"creator", &[])?;
    let data = canonical(&input)?;
    let facts = rights_facts(cfg.revision, expires_epoch, &ctag, &data, generation)?;
    let (_, rights) = operation_binding(false, Some(av), guild, &who, op, b"rights", &facts)?;
    sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,
      actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input,reimport_generation,created_at)
      VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)")
.bind(guild).bind(op).bind(cfg.revision).bind(expires_epoch).bind(av).bind(atag).bind(cv).bind(ctag).bind(rights)
      .bind(&who).bind(creator).bind(serde_json::to_value(input).map_err(|_|Error::Invalid)?).bind(generation).bind(created_at)
      .execute(&mut *tx).await.map_err(db)?;
    let row = read(&mut tx, guild, op).await?.ok_or(Error::NotFound)?;
    let result = status_row(&mut tx, guild, op, &who, row).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
async fn status_row(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    op: Uuid,
    who: &str,
    row: Row,
) -> Result<Status, Error> {
    verify_actor(guild, op, who, &row)?;
    if let Some(generation) = row.reimport_generation {
        reimport::require_subject_upload(tx, guild, who, generation, row.created_at).await?;
    } else {
        require_not_erased(tx, who, who).await?;
        require_purpose(tx, guild, who, who).await?;
    }
    if let (Some(grant), Some(clip)) = (row.consumed_grant, row.consumed_clip) {
        let ok:bool=sqlx::query_scalar("SELECT community_clips.grant_attestation_ok($1,$2) AND EXISTS(
          SELECT 1 FROM community_clips.guild_clips c WHERE c.guild_id=$1 AND c.grant_id=$2 AND c.clip_id=$3 AND c.rights='active')")
          .bind(guild).bind(grant).bind(clip).fetch_one(&mut **tx).await.map_err(db)?;
        if !ok {
            return Err(Error::Rights);
        }
        crate::rights::attestation::require_grant(tx, guild, grant).await?;
        return Ok(Status::Accepted { grant, clip });
    }
    Ok(Status::Pending(pending(tx, guild, op, who, row).await?))
}
/// The HTTP uploader must prove that its server-issued session audience
/// matches the immutable operation's scope. This preflight cannot authorize
/// another operation: all later MEDIA/PRIVACY steps revalidate current() and
/// an erased or cancelled UUID can never be reused.
pub async fn require_session_scope(
    pool: &PgPool,
    actor: &Actor,
    op: Uuid,
    generation: Option<Uuid>,
) -> Result<(), Error> {
    let who = subject(actor)?;
    let g = actor.guild_id.as_str();
    let mut tx = Store::new(pool.clone()).lock(&actor.guild_id).await?;
    let row = read(&mut tx, g, op).await?.ok_or(Error::NotFound)?;
    if row.reimport_generation != generation {
        return Err(Error::Rights);
    }
    status_row(&mut tx, g, op, &who, row).await?;
    tx.commit().await.map_err(db)
}
/// Only the canonical attested submission finalizer uses this exception to
/// the ordinary erasure gate, and only after rechecking the exact operation.
pub(crate) async fn reimport_operation(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
) -> Result<bool, Error> {
    let who = subject(actor)?;
    let g = actor.guild_id.as_str();
    let row = read(tx, g, op).await?.ok_or(Error::NotFound)?;
    let is_reimport = row.reimport_generation.is_some();
    status_row(tx, g, op, &who, row).await?;
    Ok(is_reimport)
}
pub async fn configuration_reimport(
    pool: &PgPool,
    actor: &Actor,
    generation: Uuid,
) -> Result<Configuration, Error> {
    let who = subject(actor)?;
    let g = actor.guild_id.as_str();
    let mut tx = Store::new(pool.clone()).lock(&actor.guild_id).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    reimport::require_subject_upload(&mut tx, g, &who, generation, now).await?;
    let mut cfg = configuration_tx(&mut tx, g).await?;
    cfg.allow_twitch = false;
    tx.commit().await.map_err(db)?;
    Ok(cfg)
}
/// Caller owns the existing privacy/guild transaction and has authenticated
/// fresh membership. MEDIA calls this on every gate/review/consume.
pub async fn current(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
) -> Result<Status, Error> {
    let who = subject(actor)?;
    let guild = actor.guild_id.as_str();
    let row = read(tx, guild, op).await?.ok_or(Error::NotFound)?;
    status_row(tx, guild, op, &who, row).await
}
/// Bounded, guild-scoped housekeeping. Retire expired operations while
/// retaining the non-reusable operation binding. Never delete a consumed
/// receipt, and never renew expiry or reopen an operation.
pub async fn expire_pending(
    pool: &PgPool,
    guild: &crate::contract::Snowflake,
    limit: u32,
) -> Result<u64, Error> {
    if limit == 0 || limit > 500 {
        return Err(Error::Invalid);
    }
    let store = Store::new(pool.clone());
    let mut tx = store.lock(guild).await?;
    let n = sqlx::query("WITH due AS (
        SELECT operation_id FROM community_clips.submission_intents
        WHERE guild_id=$1 AND consumed_at IS NULL AND cancelled_at IS NULL
          AND expires_epoch<=floor(extract(epoch FROM clock_timestamp()))::bigint
        ORDER BY expires_epoch,operation_id LIMIT $2 FOR UPDATE)
        UPDATE community_clips.submission_intents i SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp()
        FROM due WHERE i.guild_id=$1 AND i.operation_id=due.operation_id
          AND i.consumed_at IS NULL AND i.cancelled_at IS NULL")
        .bind(guild.as_str()).bind(i64::from(limit)).execute(&mut *tx).await.map_err(db)?.rows_affected();
    tx.commit().await.map_err(db)?;
    Ok(n)
}
/// Actor-scoped host read, using the same lock ordering as begin/finalize.
pub async fn status(pool: &PgPool, actor: &Actor, op: Uuid) -> Result<Status, Error> {
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    let result = current(&mut tx, actor, op).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
/// Bind the E upload handle once, after MEDIA's begin_file returned the
/// actual durable handle. Replaying begin cannot substitute a different file.
pub async fn bind_upload(
    pool: &PgPool,
    actor: &Actor,
    op: Uuid,
    upload: Uuid,
) -> Result<(), Error> {
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    bind_upload_locked(&mut tx, actor, op, upload).await?;
    tx.commit().await.map_err(db)?;
    Ok(())
}
/// Trusted MEDIA adapter uses the already-held tenant and privacy transaction.
pub async fn bind_upload_locked(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
    upload: Uuid,
) -> Result<(), Error> {
    if upload.is_nil() {
        return Err(Error::Invalid);
    }
    let Status::Pending(s) = current(tx, actor, op).await? else {
        return Err(Error::Rights);
    };
    if !matches!(s.input.source, Source::Upload { .. }) || s.upload_id.is_some_and(|v| v != upload)
    {
        return Err(Error::Rights);
    }
    let n=sqlx::query("UPDATE community_clips.submission_intents SET upload_id=$3 WHERE guild_id=$1 AND operation_id=$2 AND consumed_at IS NULL AND cancelled_at IS NULL AND (upload_id IS NULL OR upload_id=$3)")
        .bind(actor.guild_id.as_str()).bind(op).bind(upload).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if n != 1 {
        return Err(Error::Rights);
    }
    Ok(())
}
/// For trusted reviewer composition only. Returns the pending subject to the
/// host identity authority, never the browser or reviewer response.
pub async fn review_subject(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    op: Uuid,
) -> Result<String, Error> {
    let row = read(tx, guild, op).await?.ok_or(Error::NotFound)?;
    row.actor_id.ok_or(Error::Rights)
}
pub fn reviewer_binding(
    guild: &str,
    reviewer: &Actor,
    op: Uuid,
    asset: Uuid,
) -> Result<(i32, String), Error> {
    if reviewer.guild_id.as_str() != guild {
        return Err(Error::NotFound);
    }
    operation_binding(
        false,
        None,
        guild,
        &subject(reviewer)?,
        op,
        b"reviewer",
        asset.as_bytes(),
    )
}
/// Only called after MEDIA has consumed its exact reviewed receipt under the
/// same transaction. Any subsequent Grant/Clip/receipt failure rolls this back.
pub async fn mark_consumed(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
    grant: Uuid,
    clip: Uuid,
) -> Result<(), Error> {
    let Status::Pending(s) = current(tx, actor, op).await? else {
        return Err(Error::Rights);
    };
    if grant.is_nil() || clip.is_nil() {
        return Err(Error::Invalid);
    }
    // Require the E ledger itself, not merely a successful adapter return.
    // This query is intentionally fail-closed before migration 92000.
    let matched: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community_clips.web_media_receipts
         WHERE guild_id=$1 AND operation_id=$2 AND intent_revision=$3 AND actor_key_version=$4
         AND actor_binding=$5 AND rights_binding=$6 AND expires_epoch=$7
         AND consumed_grant=$8 AND consumed_clip=$9 AND consumed_at IS NOT NULL
         AND reviewed_at IS NOT NULL AND expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint)"
    ).bind(actor.guild_id.as_str()).bind(op).bind(s.revision).bind(s.actor_key_version)
     .bind(&s.actor_binding).bind(&s.rights_binding).bind(s.expires_epoch).bind(grant).bind(clip)
     .fetch_one(&mut **tx).await.map_err(db)?;
    if !matched {
        return Err(Error::Rights);
    }
    let n = sqlx::query(
        "UPDATE community_clips.submission_intents SET actor_id=NULL,creator_id=NULL,input=NULL,
      consumed_at=clock_timestamp(),consumed_grant=$4,consumed_clip=$5
      WHERE guild_id=$1 AND operation_id=$2 AND rights_binding=$3 AND consumed_at IS NULL",
    )
    .bind(actor.guild_id.as_str())
    .bind(op)
    .bind(s.rights_binding)
    .bind(grant)
    .bind(clip)
    .execute(&mut **tx)
    .await
    .map_err(db)?
    .rows_affected();
    if n != 1 {
        return Err(Error::Rights);
    }
    Ok(())
}
