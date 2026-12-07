use crate::contract::Error;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

pub const MAX_ATTEMPTS: i32 = 3;
pub const LEASE_SECONDS: f64 = 900.0;
pub const RETRY_SECONDS: f64 = 60.0;
pub const TERMINAL: [&str; 4] = ["unavailable", "too_large", "too_long", "unsupported"];

fn db(_: sqlx::Error) -> Error {
    Error::Storage
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub operation_id: Uuid,
    pub provider: String,
    pub url: String,
    pub max_upload_bytes: u64,
    pub lease_token: String,
}

pub fn lease_hash(token: &str) -> Result<String, Error> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Forbidden);
    }
    Ok(hex::encode(Sha256::digest(token.as_bytes())))
}

pub async fn ensure(pool: &PgPool, guild: &str, op: Uuid) -> Result<Option<String>, Error> {
    sqlx::query("INSERT INTO community_clips.link_imports(guild_id,operation_id) VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(guild)
        .bind(op)
        .execute(pool)
        .await
        .map_err(db)?;
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT failure_code FROM community_clips.link_imports WHERE guild_id=$1 AND operation_id=$2",
    )
    .bind(guild)
    .bind(op)
    .fetch_one(pool)
    .await
    .map_err(db)
}

async fn sweep(pool: &PgPool, guild: &str) -> Result<(), Error> {
    sqlx::query("UPDATE community_clips.link_imports l SET state='failed',failure_code='expired',lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp() FROM community_clips.submission_intents i WHERE l.guild_id=$1 AND l.state IN ('pending','leased') AND (i.guild_id,i.operation_id)=(l.guild_id,l.operation_id) AND (i.consumed_at IS NOT NULL OR i.cancelled_at IS NOT NULL OR i.expires_epoch<=extract(epoch from clock_timestamp()))")
        .bind(guild)
        .execute(pool)
        .await
        .map_err(db)?;
    sqlx::query("UPDATE community_clips.link_imports SET state='failed',failure_code='download_failed',lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp() WHERE guild_id=$1 AND attempts>=$2 AND (state='pending' OR (state='leased' AND lease_until<clock_timestamp()))")
        .bind(guild)
        .bind(MAX_ATTEMPTS)
        .execute(pool)
        .await
        .map_err(db)?;
    Ok(())
}

pub async fn claim(pool: &PgPool, guild: &str) -> Result<Option<Claim>, Error> {
    sweep(pool, guild).await?;
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let row: Option<(Uuid, Option<String>, Option<String>, i64)> = sqlx::query_as("WITH due AS (SELECT l.operation_id FROM community_clips.link_imports l JOIN community_clips.submission_intents i USING(guild_id,operation_id) WHERE l.guild_id=$1 AND l.next_attempt_at<=clock_timestamp() AND (l.state='pending' OR (l.state='leased' AND l.lease_until<clock_timestamp())) AND i.input->'source'->>'kind'='link' ORDER BY l.next_attempt_at,l.created_at LIMIT 1 FOR UPDATE OF l SKIP LOCKED) UPDATE community_clips.link_imports l SET state='leased',lease_hash=$2,lease_until=clock_timestamp()+make_interval(secs=>$3),attempts=l.attempts+1,updated_at=clock_timestamp() FROM due,community_clips.submission_intents i,community_clips.submission_intent_policies p WHERE l.guild_id=$1 AND l.operation_id=due.operation_id AND (i.guild_id,i.operation_id)=(l.guild_id,l.operation_id) AND (p.guild_id,p.revision)=(i.guild_id,i.policy_revision) RETURNING l.operation_id,i.input->'source'->>'provider',i.input->'source'->>'canonical_uri',p.max_upload_bytes")
        .bind(guild)
        .bind(lease_hash(&token)?)
        .bind(LEASE_SECONDS)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
    let Some((operation_id, provider, url, max)) = row else {
        return Ok(None);
    };
    Ok(Some(Claim {
        operation_id,
        provider: provider.ok_or(Error::Storage)?,
        url: url.ok_or(Error::Storage)?,
        max_upload_bytes: u64::try_from(max).map_err(|_| Error::Storage)?,
        lease_token: token,
    }))
}

pub async fn leased_actor(
    pool: &PgPool,
    guild: &str,
    op: Uuid,
    token: &str,
) -> Result<String, Error> {
    sqlx::query_scalar::<_, Option<String>>("SELECT i.actor_id FROM community_clips.link_imports l JOIN community_clips.submission_intents i USING(guild_id,operation_id) WHERE l.guild_id=$1 AND l.operation_id=$2 AND l.state='leased' AND l.lease_hash=$3 AND l.lease_until>clock_timestamp()")
        .bind(guild)
        .bind(op)
        .bind(lease_hash(token)?)
        .fetch_optional(pool)
        .await
        .map_err(db)?
        .flatten()
        .ok_or(Error::Forbidden)
}

pub async fn settle(
    pool: &PgPool,
    guild: &str,
    op: Uuid,
    token: &str,
    failure: Option<&str>,
) -> Result<(), Error> {
    let done = sqlx::query("UPDATE community_clips.link_imports SET state=CASE WHEN $4::text IS NULL THEN 'delivered' ELSE 'failed' END,failure_code=$4,lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp() WHERE guild_id=$1 AND operation_id=$2 AND state='leased' AND lease_hash=$3")
        .bind(guild)
        .bind(op)
        .bind(lease_hash(token)?)
        .bind(failure)
        .execute(pool)
        .await
        .map_err(db)?
        .rows_affected();
    if done != 1 {
        return Err(Error::Forbidden);
    }
    Ok(())
}

pub async fn retry(pool: &PgPool, guild: &str, op: Uuid, token: &str) -> Result<(), Error> {
    let done = sqlx::query("UPDATE community_clips.link_imports SET state=CASE WHEN attempts>=$4 THEN 'failed' ELSE 'pending' END,failure_code=CASE WHEN attempts>=$4 THEN 'download_failed' END,lease_hash=NULL,lease_until=NULL,next_attempt_at=clock_timestamp()+make_interval(secs=>$5*attempts),updated_at=clock_timestamp() WHERE guild_id=$1 AND operation_id=$2 AND state='leased' AND lease_hash=$3")
        .bind(guild)
        .bind(op)
        .bind(lease_hash(token)?)
        .bind(MAX_ATTEMPTS)
        .bind(RETRY_SECONDS)
        .execute(pool)
        .await
        .map_err(db)?
        .rows_affected();
    if done != 1 {
        return Err(Error::Forbidden);
    }
    Ok(())
}

pub async fn report(
    pool: &PgPool,
    guild: &str,
    op: Uuid,
    token: &str,
    code: &str,
) -> Result<(), Error> {
    if TERMINAL.contains(&code) {
        settle(pool, guild, op, token, Some(code)).await
    } else if code == "download_failed" {
        retry(pool, guild, op, token).await
    } else {
        Err(Error::Invalid)
    }
}
