//! Discord submission: C/E canonicalize source and credit, A persists consent and
//! clip in one transaction. No network fetch or client-supplied media attestation.
use crate::{
    contract::*,
    rights::{Actor, DEADLOCK_GAME_ID},
    store::{db, valid_key, Store},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceInput {
    pub provider: String,
    pub source_id: Option<String>,
    pub url: Option<String>,
    pub upload_id: Option<Uuid>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Submission {
    pub source: SourceInput,
    pub credit: Credit,
    pub rights_confirmation: bool,
    pub license_version: String,
}
/// Result of trusted provider-specific validation; never deserialize this from
/// browser input. The resolver may return an error rather than fetch unsafe URLs.
#[derive(Debug, Clone)]
pub struct CanonicalSubmission {
    pub provider: String,
    pub source_id: String,
    pub broadcaster_id: Option<Snowflake>,
    pub game_id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub title: String,
    pub source_uri: Option<String>,
    pub duration_ms: Option<u64>,
    pub credit: Credit,
}
#[async_trait::async_trait]
pub trait Resolver: Send + Sync {
    async fn resolve(
        &self,
        actor: &Actor,
        input: &Submission,
    ) -> Result<CanonicalSubmission, Error>;
    async fn resolve_operation(
        &self,
        actor: &Actor,
        key: &str,
        input: &Submission,
    ) -> Result<CanonicalSubmission, Error> {
        let _ = key;
        if input.source.provider == "upload" {
            return Err(Error::Forbidden);
        }
        self.resolve(actor, input).await
    }
}
fn valid_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}
fn valid_url(s: &str) -> bool {
    s.starts_with("https://") && valid_text(s, 1024) && !s.chars().any(char::is_whitespace)
}
pub async fn submit(
    pool: &PgPool,
    actor: &Actor,
    key: &str,
    input: &Submission,
    resolved: CanonicalSubmission,
) -> Result<Value, Error> {
    submit_inner(pool, actor, key, input, resolved, None).await
}

/// Only callable from the authenticated Discord gateway adapter, never from
/// request JSON. Verify the live submit channel inside A's privacy/tenant lock.
pub async fn submit_from_discord(
    pool: &PgPool,
    actor: &Actor,
    key: &str,
    input: &Submission,
    resolved: CanonicalSubmission,
    channel: &str,
) -> Result<Value, Error> {
    submit_inner(pool, actor, key, input, resolved, Some(channel)).await
}

async fn submit_inner(
    pool: &PgPool,
    actor: &Actor,
    key: &str,
    input: &Submission,
    resolved: CanonicalSubmission,
    channel: Option<&str>,
) -> Result<Value, Error> {
    valid_key(key)?;
    let discord = actor
        .discord_user_id
        .as_ref()
        .filter(|_| actor.member)
        .ok_or(Error::Forbidden)?;
    let subject = format!("discord:{}", discord.as_str());
    if actor.actor_id.as_str() != subject || !input.rights_confirmation {
        return Err(Error::Forbidden);
    }
    if input.source.provider != resolved.provider
        || !valid_text(&resolved.provider, 32)
        || !resolved
            .provider
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_')
        || !valid_text(&resolved.source_id, 256)
        || !valid_text(&resolved.title, 500)
        || !valid_text(&resolved.credit.name, 150)
        || !valid_text(&resolved.credit.platform, 32)
        || resolved
            .credit
            .profile_url
            .as_deref()
            .is_some_and(|s| !valid_url(s))
        || resolved
            .source_uri
            .as_deref()
            .is_some_and(|s| !valid_url(s))
        || resolved.game_id != DEADLOCK_GAME_ID
        || resolved.created_at > chrono::Utc::now()
        || resolved.duration_ms == Some(0)
    {
        return Err(Error::Invalid);
    }
    let duration = resolved
        .duration_ms
        .map(i64::try_from)
        .transpose()
        .map_err(|_| Error::Invalid)?;
    let hash = Sha256::digest(serde_json::to_vec(input).map_err(|_| Error::Invalid)?).to_vec();
    let g = actor.guild_id.as_str();
    let store = Store::new(pool.clone());
    let mut tx = store.lock(&actor.guild_id).await?;
    if let Some(channel) = channel {
        let valid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.discord_config WHERE guild_id=$1 AND submit_channel_id=$2 AND readonly_verified)")
            .bind(g).bind(channel).fetch_one(&mut *tx).await.map_err(db)?;
        if !valid {
            return Err(Error::Forbidden);
        }
    }
    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_settings s JOIN community_clips.license_versions l ON (s.guild_id,s.current_license_version)=(l.guild_id,l.version) WHERE s.guild_id=$1 AND s.enabled AND l.approved_at IS NOT NULL AND l.version=$2) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($3) OR ($4::text IS NOT NULL AND subject_hash=community_clips.subject_hash('twitch:'||$4)))")
        .bind(g).bind(&input.license_version).bind(&subject).bind(resolved.broadcaster_id.as_ref().map(Snowflake::as_str)).fetch_one(&mut *tx).await.map_err(db)?;
    if !allowed {
        return Err(Error::Rights);
    }
    if let Some(row)=sqlx::query("SELECT fingerprint,result FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3").bind(g).bind(&subject).bind(key).fetch_optional(&mut *tx).await.map_err(db)? {
        if row.try_get::<Vec<u8>,_>("fingerprint").map_err(db)? != hash {return Err(Error::Rights);}
        return row.try_get("result").map_err(db);
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id=$1 AND provider=$2 AND source_id=$3)").bind(g).bind(&resolved.provider).bind(&resolved.source_id).fetch_one(&mut *tx).await.map_err(db)?;
    if exists {
        return Err(Error::DuplicateSource);
    }
    let grant = Uuid::new_v4();
    let clip = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id) VALUES($1,$2,$3,'grant',$4,$4,'manual',$5,clock_timestamp(),1,$6,$7)")
        .bind(g).bind(Uuid::new_v4()).bind(grant).bind(&subject).bind(&input.license_version).bind(format!("submission:{key}")).bind(&resolved.source_id).execute(&mut *tx).await.map_err(db)?;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,source_uri,duration_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(g).bind(&resolved.provider).bind(&resolved.source_id).bind(resolved.broadcaster_id.as_ref().map(Snowflake::as_str)).bind(&resolved.game_id).bind(resolved.created_at).bind(&resolved.title).bind(&resolved.source_uri).bind(duration).execute(&mut *tx).await.map_err(db)?;
    let credit = serde_json::to_value(resolved.credit).map_err(|_| Error::Invalid)?;
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,submission,rights,editorial,asset) VALUES($1,$2,$3,$4,$5,$6,$7,'active','inbox','metadata')")
        .bind(g).bind(clip).bind(&resolved.provider).bind(&resolved.source_id).bind(grant).bind(credit).bind(json!({"rights_confirmation":true,"license_version":input.license_version,"actor_id":subject})).execute(&mut *tx).await.map_err(db)?;
    let result = json!({"clip_id":clip,"grant_id":grant,"revision":1});
    crate::editor::emit(&mut tx,g,key,"source.upserted",json!({"provider":resolved.provider,"source_id":resolved.source_id,"broadcaster_id":resolved.broadcaster_id,"game_id":resolved.game_id,"created_at":resolved.created_at,"title":resolved.title,"duration_ms":duration,"width":null,"height":null,"source_uri":resolved.source_uri,"media_ref":null})).await?;
    sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES($1,$2,$3,$4,$5)").bind(g).bind(&subject).bind(key).bind(hash).bind(&result).execute(&mut *tx).await.map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok(result)
}
