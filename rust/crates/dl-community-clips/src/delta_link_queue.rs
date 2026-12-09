use crate::contract::Error;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

pub const MAX_ATTEMPTS: i32 = 3;
pub const LEASE_SECONDS: f64 = 900.0;
pub const RETRY_SECONDS: f64 = 60.0;
pub const TERMINAL: [&str; 4] = ["unavailable", "too_large", "too_long", "unsupported"];

fn db(_: sqlx::Error) -> Error {
    Error::Storage
}

#[derive(Clone, PartialEq, Eq)]
pub struct Claim {
    pub operation_id: Uuid,
    pub provider: String,
    pub url: String,
    pub max_upload_bytes: u64,
    pub lease_token: String,
}

impl std::fmt::Debug for Claim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Claim")
            .field("operation_id", &self.operation_id)
            .field("provider", &self.provider)
            .field("url", &self.url)
            .field("max_upload_bytes", &self.max_upload_bytes)
            .field("lease_token", &"[redacted]")
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub actor: String,
    pub max_upload_bytes: u64,
}

pub fn lease_hash(token: &str) -> Result<String, Error> {
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Forbidden);
    }
    Ok(hex::encode(Sha256::digest(token.as_bytes())))
}

pub async fn create(
    conn: &mut PgConnection,
    guild: &str,
    op: Uuid,
    provider: &str,
    source_id: &str,
    canonical_uri: &str,
) -> Result<(), Error> {
    let native: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id=$1 AND provider=$2 AND source_id=$3)")
        .bind(guild)
        .bind(provider)
        .bind(source_id)
        .fetch_one(&mut *conn)
        .await
        .map_err(db)?;
    if native {
        return Err(Error::DuplicateSource);
    }
    sqlx::query("INSERT INTO community_clips.link_imports(guild_id,operation_id,provider,source_id,canonical_uri) VALUES($1,$2,$3,$4,$5)")
        .bind(guild)
        .bind(op)
        .bind(provider)
        .bind(source_id)
        .bind(canonical_uri)
        .execute(&mut *conn)
        .await
        .map_err(|e| match e {
            sqlx::Error::Database(d) if d.code().as_deref() == Some("23505") => {
                Error::DuplicateSource
            }
            _ => Error::Storage,
        })?;
    Ok(())
}

pub async fn failure(pool: &PgPool, guild: &str, op: Uuid) -> Result<Option<String>, Error> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT failure_code FROM community_clips.link_imports WHERE guild_id=$1 AND operation_id=$2",
    )
    .bind(guild)
    .bind(op)
    .fetch_optional(pool)
    .await
    .map_err(db)?
    .ok_or(Error::NotFound)
}

async fn expire_denied(pool: &PgPool, guild: &str) -> Result<(), Error> {
    let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as("SELECT l.operation_id,i.actor_id FROM community_clips.link_imports l JOIN community_clips.submission_intents i USING(guild_id,operation_id) WHERE l.guild_id=$1 AND l.state IN ('pending','leased')")
        .bind(guild)
        .fetch_all(pool)
        .await
        .map_err(db)?;
    let mut conn = pool.acquire().await.map_err(db)?;
    for (op, actor) in rows {
        let denied = match actor {
            Some(actor) => {
                match super::intent::purpose_denied(&mut conn, guild, &actor, &actor).await {
                    Ok(denied) => denied,
                    Err(Error::Forbidden) => true,
                    Err(e) => return Err(e),
                }
            }
            None => true,
        };
        if denied {
            sqlx::query("UPDATE community_clips.link_imports SET state='failed',failure_code='expired',lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp() WHERE guild_id=$1 AND operation_id=$2 AND state IN ('pending','leased')")
                .bind(guild)
                .bind(op)
                .execute(&mut *conn)
                .await
                .map_err(db)?;
        }
    }
    Ok(())
}

async fn sweep(pool: &PgPool, guild: &str) -> Result<(), Error> {
    sqlx::query("UPDATE community_clips.link_imports l SET state='failed',failure_code='expired',lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp() FROM community_clips.submission_intents i WHERE l.guild_id=$1 AND (i.guild_id,i.operation_id)=(l.guild_id,l.operation_id) AND ((l.state IN ('pending','leased') AND (i.consumed_at IS NOT NULL OR i.cancelled_at IS NOT NULL OR i.expires_epoch<=extract(epoch from clock_timestamp()))) OR (l.state='delivered' AND i.consumed_at IS NULL AND (i.cancelled_at IS NOT NULL OR i.expires_epoch<=extract(epoch from clock_timestamp()))))")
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
    expire_denied(pool, guild).await
}

pub async fn claim(pool: &PgPool, guild: &str) -> Result<Option<Claim>, Error> {
    sweep(pool, guild).await?;
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let row: Option<(Uuid, String, Option<String>, i64)> = sqlx::query_as("WITH due AS (SELECT l.operation_id,p.max_upload_bytes FROM community_clips.link_imports l JOIN community_clips.submission_intents i USING(guild_id,operation_id) JOIN community_clips.guild_settings s USING(guild_id) JOIN community_clips.submission_intent_policies p ON (p.guild_id,p.revision)=(i.guild_id,i.policy_revision) WHERE l.guild_id=$1 AND s.enabled AND p.active AND p.approved_at IS NOT NULL AND p.allow_link AND p.allow_upload AND community_clips.privacy_restore_ready() AND l.source_id IS NOT NULL AND l.next_attempt_at<=clock_timestamp() AND (l.state='pending' OR (l.state='leased' AND l.lease_until<clock_timestamp())) AND i.consumed_at IS NULL AND i.cancelled_at IS NULL AND i.input->'source'->>'kind'='link' ORDER BY l.next_attempt_at,l.created_at LIMIT 1 FOR UPDATE OF l SKIP LOCKED) UPDATE community_clips.link_imports l SET state='leased',lease_hash=$2,lease_until=clock_timestamp()+make_interval(secs=>$3),attempts=l.attempts+1,updated_at=clock_timestamp() FROM due WHERE l.guild_id=$1 AND l.operation_id=due.operation_id RETURNING l.operation_id,l.provider,l.canonical_uri,due.max_upload_bytes")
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
        provider,
        url: url.ok_or(Error::Storage)?,
        max_upload_bytes: u64::try_from(max).map_err(|_| Error::Storage)?,
        lease_token: token,
    }))
}

pub async fn leased(pool: &PgPool, guild: &str, op: Uuid, token: &str) -> Result<Lease, Error> {
    let row: Option<(Option<String>, i64)> = sqlx::query_as("SELECT i.actor_id,p.max_upload_bytes FROM community_clips.link_imports l JOIN community_clips.submission_intents i USING(guild_id,operation_id) JOIN community_clips.submission_intent_policies p ON (p.guild_id,p.revision)=(i.guild_id,i.policy_revision) WHERE l.guild_id=$1 AND l.operation_id=$2 AND l.state='leased' AND l.lease_hash=$3 AND l.lease_until>clock_timestamp()")
        .bind(guild)
        .bind(op)
        .bind(lease_hash(token)?)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
    let (actor, max) = row.ok_or(Error::Forbidden)?;
    Ok(Lease {
        actor: actor.ok_or(Error::Forbidden)?,
        max_upload_bytes: u64::try_from(max).map_err(|_| Error::Storage)?,
    })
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

pub async fn release(pool: &PgPool, guild: &str, op: Uuid, token: &str) -> Result<(), Error> {
    let done = sqlx::query("UPDATE community_clips.link_imports SET state='pending',lease_hash=NULL,lease_until=NULL,attempts=GREATEST(attempts-1,0),next_attempt_at=clock_timestamp()+make_interval(secs=>$4),updated_at=clock_timestamp() WHERE guild_id=$1 AND operation_id=$2 AND state='leased' AND lease_hash=$3")
        .bind(guild)
        .bind(op)
        .bind(lease_hash(token)?)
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
