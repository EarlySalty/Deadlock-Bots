//! Persistent server-authorized submission intent. MEDIA maps this snapshot to
//! its own typed Intent; no browser-provided actor, grant, asset or verdict is
//! trusted. All mutating calls are under the existing privacy/guild fence.
use crate::{
    contract::{Credit, Error},
    rights::{Actor, attestation::RightsAttestation},
    store::{Store, db},
};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Sha256;
use sqlx::{PgPool, Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};
use uuid::Uuid;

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
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum IntentSource {
    Upload {
        bytes: u64,
        sha256: String,
    },
    /// Canonical clip ID, not an arbitrary URL. Only a verified Twitch creator
    /// link can authorize this path. YT/Medal remain denied until their actual
    /// verified creator port and approved import method exist.
    Twitch {
        clip_id: String,
    },
}
#[derive(Clone)]
pub struct IntentSnapshot {
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub upload_id: Option<Uuid>,
    pub operation: Uuid,
    pub revision: u64,
    pub expires_at: u64,
    pub actor_binding: String,
    pub actor_key_version: u32,
    pub rights_binding: String,
    pub source: IntentSource,
    pub creator_id: String,
    pub credit: Credit,
    pub attestation: RightsAttestation,
    pub consumed: Option<(Uuid, Uuid)>, // clip, grant
}
#[derive(sqlx::FromRow)]
struct Row {
    created_at: chrono::DateTime<chrono::Utc>,
    upload_id: Option<Uuid>,
    revision: i64,
    policy_revision: i64,
    actor_id: String,
    creator_id: String,
    actor_key_version: i32,
    actor_binding: String,
    rights_binding: String,
    source: Value,
    credit: Value,
    attestation: Value,
    expires_epoch: i64,
    cancelled: bool,
    consumed_clip: Option<Uuid>,
    consumed_grant: Option<Uuid>,
}
#[derive(sqlx::FromRow)]
struct Policy {
    revision: i64,
    file_enabled: bool,
    twitch_enabled: bool,
    max_bytes: i64,
    ttl_seconds: i32,
}
async fn policy(tx: &mut Transaction<'_, Postgres>, g: &str) -> Result<Policy, Error> {
    sqlx::query_as("SELECT revision,file_enabled,twitch_enabled,max_bytes,ttl_seconds
    FROM community_clips.web_intent_policies WHERE guild_id=$1 AND approved_at<=clock_timestamp() FOR SHARE")
    .bind(g).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(Error::Forbidden)
}
/// Only the currently approved terms may be presented by the authenticated
/// host. This projection cannot manufacture assent or enable an import.
#[derive(Clone, Serialize)]
pub struct Configuration {
    pub license_version: String,
    pub policy_revision: i64,
    pub wording_hash: String,
    pub file_enabled: bool,
    pub twitch_enabled: bool,
    pub max_bytes: u64,
}
pub async fn configuration(pool: &PgPool, actor: &Actor) -> Result<Configuration, Error> {
    actor_subject(actor)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    let guild = actor.guild_id.as_str();
    let p = policy(&mut tx, guild).await?;
    let terms: (String, i64, String) = sqlx::query_as("SELECT a.license_version,a.revision,encode(a.wording_hash,'hex')
        FROM community_clips.grant_attestation_policies a
        JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(a.guild_id,a.license_version)
        JOIN community_clips.guild_settings g ON g.guild_id=a.guild_id
        WHERE a.guild_id=$1 AND a.active AND a.approved_at IS NOT NULL AND a.revoked_at IS NULL
        AND l.approved_at IS NOT NULL AND a.wording_hash=l.wording_hash AND g.enabled
        AND g.current_license_version=a.license_version AND community_clips.privacy_restore_ready()
        AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($2))")
        .bind(guild).bind(actor_subject(actor)?).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(Error::Rights)?;
    let result = Configuration {
        license_version: terms.0,
        policy_revision: terms.1,
        wording_hash: terms.2,
        file_enabled: p.file_enabled,
        twitch_enabled: p.twitch_enabled,
        max_bytes: u64::try_from(p.max_bytes).map_err(|_| Error::Storage)?,
    };
    tx.commit().await.map_err(db)?;
    Ok(result)
}
fn actor_subject(actor: &Actor) -> Result<&str, Error> {
    let id = actor
        .discord_user_id
        .as_ref()
        .filter(|_| actor.member)
        .ok_or(Error::Forbidden)?;
    let subject = actor.actor_id.as_str();
    if subject != format!("discord:{}", id.as_str()) {
        return Err(Error::Forbidden);
    }
    Ok(subject)
}
async fn source_creator(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    source: &IntentSource,
    p: &Policy,
) -> Result<String, Error> {
    match source {
        IntentSource::Upload { bytes, sha256 }
            if p.file_enabled
                && *bytes > 0
                && i64::try_from(*bytes).is_ok_and(|v| v <= p.max_bytes)
                && sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
        {
            Ok(actor_subject(actor)?.to_owned())
        }
        IntentSource::Twitch { clip_id }
            if p.twitch_enabled
                && !clip_id.is_empty()
                && clip_id.len() <= 256
                && clip_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            let discord = actor
                .discord_user_id
                .as_ref()
                .ok_or(Error::Forbidden)?
                .as_str()
                .parse::<i64>()
                .map_err(|_| Error::Invalid)?;
            let linked:Vec<String> = sqlx::query_scalar("SELECT platform_user_id FROM core.discord_platform_connections WHERE discord_id=$1 AND platform='twitch' AND verified ORDER BY platform_user_id FOR SHARE")
                .bind(discord).fetch_all(&mut **tx).await.map_err(db)?;
            if linked.len() != 1
                || linked[0]
                    .parse::<u64>()
                    .ok()
                    .filter(|v| *v > 0)
                    .map(|v| v.to_string())
                    .as_deref()
                    != Some(linked[0].as_str())
            {
                return Err(Error::Rights);
            }
            Ok(format!("twitch:{}", linked[0]))
        }
        _ => Err(Error::Forbidden),
    }
}
fn valid_credit(c: &Credit) -> bool {
    let text =
        |s: &str, max| !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control);
    text(&c.name, 150)
        && text(&c.platform, 32)
        && c.profile_url.as_ref().is_none_or(|v| {
            v.starts_with("https://") && text(v, 1024) && !v.chars().any(char::is_whitespace)
        })
}
async fn check_subjects(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    creator: &str,
    att: &RightsAttestation,
) -> Result<(), Error> {
    let allowed:bool=sqlx::query_scalar("SELECT community_clips.privacy_restore_ready() AND EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=$1 AND enabled)")
        .bind(actor.guild_id.as_str()).fetch_one(&mut **tx).await.map_err(db)?;
    if !allowed {
        return Err(Error::Forbidden);
    }
    att.require_current(tx, actor.guild_id.as_str(), &att.license_version)
        .await?;
    let erased:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash IN (community_clips.subject_hash($1),community_clips.subject_hash($2)))")
        .bind(actor_subject(actor)?).bind(creator).fetch_one(&mut **tx).await.map_err(db)?;
    if erased {
        return Err(Error::Rights);
    }
    let id = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Forbidden)?
        .as_str()
        .parse::<i64>()
        .map_err(|_| Error::Invalid)?;
    let denied:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND (opted_out OR deleted_at IS NOT NULL)) OR EXISTS(SELECT 1 FROM community_clips.erasure_blocks WHERE guild_id=$2 AND subject_hash IN (community_clips.subject_hash($3),community_clips.subject_hash($4)))")
        .bind(id).bind(actor.guild_id.as_str()).bind(actor_subject(actor)?).bind(creator).fetch_one(&mut **tx).await.map_err(db)?;
    if denied {
        return Err(Error::Rights);
    }

    Ok(())
}
fn bindings(g: &str, op: Uuid, r: &Row) -> Result<(String, String), Error> {
    let a = serde_json::to_vec(&(g, op, &r.actor_id)).map_err(|_| Error::Storage)?;
    let a = tag(r.actor_key_version, b"actor", &a)?;
    let b = serde_json::to_vec(&(
        g,
        op,
        r.revision,
        r.policy_revision,
        &a,
        &r.creator_id,
        &r.source,
        &r.credit,
        &r.attestation,
        r.expires_epoch,
    ))
    .map_err(|_| Error::Storage)?;
    Ok((a, tag(r.actor_key_version, b"rights", &b)?))
}
async fn row(tx: &mut Transaction<'_, Postgres>, g: &str, op: Uuid) -> Result<Option<Row>, Error> {
    sqlx::query_as("SELECT created_at,upload_id,revision,policy_revision,actor_id,creator_id,actor_key_version,actor_binding,rights_binding,source,credit,attestation,expires_epoch,cancelled_at IS NOT NULL AS cancelled,consumed_clip,consumed_grant FROM community_clips.web_submission_intents WHERE guild_id=$1 AND operation_id=$2 AND redacted_at IS NULL")
    .bind(g).bind(op).fetch_optional(&mut **tx).await.map_err(db)
}
pub async fn current(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
) -> Result<IntentSnapshot, Error> {
    let g = actor.guild_id.as_str();
    let r = row(tx, g, op).await?.ok_or(Error::NotFound)?;
    if r.actor_id != actor_subject(actor)? {
        return Err(Error::NotFound);
    }
    let p = policy(tx, g).await?;
    let now: i64 =
        sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
    if r.cancelled || r.policy_revision != p.revision || r.expires_epoch <= now {
        return Err(Error::Rights);
    }
    let source: IntentSource =
        serde_json::from_value(r.source.clone()).map_err(|_| Error::Storage)?;
    let credit: Credit = serde_json::from_value(r.credit.clone()).map_err(|_| Error::Storage)?;
    let attestation: RightsAttestation =
        serde_json::from_value(r.attestation.clone()).map_err(|_| Error::Storage)?;
    if source_creator(tx, actor, &source, &p).await? != r.creator_id || !valid_credit(&credit) {
        return Err(Error::Rights);
    }
    let (a, b) = bindings(g, op, &r)?;
    if a != r.actor_binding || b != r.rights_binding {
        return Err(Error::Rights);
    }
    check_subjects(tx, actor, &r.creator_id, &attestation).await?;
    let consumed = match (r.consumed_clip, r.consumed_grant) {
        (Some(c), Some(g)) => Some((c, g)),
        (None, None) => None,
        _ => return Err(Error::Storage),
    };
    Ok(IntentSnapshot {
        created_at: r.created_at,
        upload_id: r.upload_id,
        operation: op,
        revision: u64::try_from(r.revision).map_err(|_| Error::Storage)?,
        expires_at: u64::try_from(r.expires_epoch).map_err(|_| Error::Storage)?,
        actor_binding: a,
        actor_key_version: u32::try_from(r.actor_key_version).map_err(|_| Error::Storage)?,
        rights_binding: b,
        source,
        creator_id: r.creator_id,
        credit,
        attestation,
        consumed,
    })
}
/// The authenticated host must obtain fresh membership before calling begin.
/// This is not an HTTP request type; no identity or grant is accepted from JSON.
pub async fn begin(
    pool: &PgPool,
    actor: &Actor,
    op: Uuid,
    source: IntentSource,
    credit: Credit,
    attestation: RightsAttestation,
) -> Result<IntentSnapshot, Error> {
    if op.is_nil() || !valid_credit(&credit) {
        return Err(Error::Invalid);
    }
    let g = actor.guild_id.as_str();
    let subject = actor_subject(actor)?;
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    let p = policy(&mut tx, g).await?;
    let creator = source_creator(&mut tx, actor, &source, &p).await?;
    check_subjects(&mut tx, actor, &creator, &attestation).await?;
    let source = serde_json::to_value(source).map_err(|_| Error::Invalid)?;
    let credit = serde_json::to_value(credit).map_err(|_| Error::Invalid)?;
    let attestation = serde_json::to_value(attestation).map_err(|_| Error::Invalid)?;
    if let Some(old) = row(&mut tx, g, op).await? {
        if old.actor_id != subject {
            return Err(Error::NotFound);
        }
        if old.creator_id != creator
            || old.source != source
            || old.credit != credit
            || old.attestation != attestation
        {
            return Err(Error::Rights);
        }
    } else {
        // A scrubbed operation retains its original ID. Do not recreate it
        // merely because the raw input has been intentionally removed.
        let retired:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.web_submission_intents WHERE guild_id=$1 AND operation_id=$2)")
            .bind(g).bind(op).fetch_one(&mut *tx).await.map_err(db)?;
        if retired {
            return Err(Error::Rights);
        }
        let version = KEYS.get().ok_or(Error::Storage)?.active;
        let now: i64 =
            sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        let expiry = now
            .checked_add(i64::from(p.ttl_seconds))
            .ok_or(Error::Storage)?;
        let mut r = Row {
            created_at: chrono::Utc::now(),
            upload_id: None,
            revision: 1,
            policy_revision: p.revision,
            actor_id: subject.to_owned(),
            creator_id: creator,
            actor_key_version: version,
            actor_binding: String::new(),
            rights_binding: String::new(),
            source,
            credit,
            attestation,
            expires_epoch: expiry,
            cancelled: false,
            consumed_clip: None,
            consumed_grant: None,
        };
        (r.actor_binding, r.rights_binding) = bindings(g, op, &r)?;
        sqlx::query("INSERT INTO community_clips.web_submission_intents(guild_id,operation_id,revision,policy_revision,actor_id,creator_id,actor_key_version,actor_binding,rights_binding,source,credit,attestation,expires_epoch)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)")
        .bind(g).bind(op).bind(r.revision).bind(r.policy_revision).bind(r.actor_id).bind(r.creator_id).bind(r.actor_key_version).bind(r.actor_binding).bind(r.rights_binding)
        .bind(r.source).bind(r.credit).bind(r.attestation).bind(r.expires_epoch).execute(&mut *tx).await.map_err(db)?;
    }
    let result = current(&mut tx, actor, op).await?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
/// Bounded Housekeeping, with the same transaction fence as consent and
/// receipt consumption. A retired operation is never reusable.
pub async fn expire_pending(pool: &PgPool, limit: i32) -> Result<u64, Error> {
    let count: i64 = sqlx::query_scalar("SELECT community_clips.expire_web_intents($1)")
        .bind(limit.clamp(1, 500))
        .fetch_one(pool)
        .await
        .map_err(db)?;
    u64::try_from(count).map_err(|_| Error::Storage)
}
/// Bind the E upload handle once. A lost start response cannot select a
/// different upload; the MEDIA authority remains the source of its value.
pub async fn bind_upload(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    op: Uuid,
    upload: Uuid,
) -> Result<(), Error> {
    if upload.is_nil() {
        return Err(Error::Invalid);
    }
    let state = current(tx, actor, op).await?;
    if !matches!(state.source, IntentSource::Upload { .. })
        || state.consumed.is_some()
        || state.upload_id.is_some_and(|v| v != upload)
    {
        return Err(Error::Rights);
    }
    let changed=sqlx::query("UPDATE community_clips.web_submission_intents SET upload_id=$3 WHERE guild_id=$1 AND operation_id=$2 AND cancelled_at IS NULL AND consumed_at IS NULL AND (upload_id IS NULL OR upload_id=$3)")
        .bind(actor.guild_id.as_str()).bind(op).bind(upload).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if changed != 1 {
        return Err(Error::Rights);
    }
    Ok(())
}

/// Same transaction as MEDIA consume_reviewed and C grant/source/clip insert.
/// Only a verified, current snapshot can be consumed; a different tuple fails.
pub async fn mark_consumed(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    snapshot: &IntentSnapshot,
    clip: Uuid,
    grant: Uuid,
) -> Result<(), Error> {
    if clip.is_nil() || grant.is_nil() {
        return Err(Error::Invalid);
    }
    let current = current(tx, actor, snapshot.operation).await?;
    if current.rights_binding != snapshot.rights_binding
        || current.actor_binding != snapshot.actor_binding
        || current.revision != snapshot.revision
        || current.consumed.is_some_and(|pair| pair != (clip, grant))
    {
        return Err(Error::Rights);
    }
    let changed=sqlx::query("UPDATE community_clips.web_submission_intents SET consumed_at=coalesce(consumed_at,clock_timestamp()),consumed_clip=$3,consumed_grant=$4 WHERE guild_id=$1 AND operation_id=$2 AND cancelled_at IS NULL AND (consumed_at IS NULL OR (consumed_clip=$3 AND consumed_grant=$4))")
        .bind(actor.guild_id.as_str()).bind(snapshot.operation).bind(clip).bind(grant).execute(&mut **tx).await.map_err(db)?.rows_affected();
    if changed != 1 {
        return Err(Error::Rights);
    }
    Ok(())
}
/// In-process review authority lookup. The caller MUST first verify I1 review
/// permission in this transaction, then resolve fresh membership for this
/// exact submitter and call current(). Never serialize this to an HTTP client.
pub async fn pending_review_subject(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    operation: Uuid,
) -> Result<String, Error> {
    let r = row(tx, guild, operation).await?.ok_or(Error::NotFound)?;
    if r.cancelled || r.consumed_clip.is_some() {
        return Err(Error::Rights);
    }
    Ok(r.actor_id)
}

/// Reviewer identity is deliberately separate from the submitter binding.
pub fn reviewer_binding(reviewer: &Actor, operation: Uuid) -> Result<(u32, String), Error> {
    let subject = actor_subject(reviewer)?;
    let version = KEYS.get().ok_or(Error::Storage)?.active;
    let data = serde_json::to_vec(&(reviewer.guild_id.as_str(), operation, subject))
        .map_err(|_| Error::Storage)?;
    Ok((
        u32::try_from(version).map_err(|_| Error::Storage)?,
        tag(version, b"reviewer", &data)?,
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_and_reused_key_versions() {
        let a = "11".repeat(32);
        let b = "22".repeat(32);
        assert!(parse(&format!("2;1:{a};2:{b}")).is_ok());
        for s in [
            format!("2;1:{a}"),
            format!("2;1:{a};2:{a}"),
            format!("1;1:{a};1:{b}"),
            "1;1:bad".into(),
        ] {
            assert!(parse(&s).is_err());
        }
    }
}
