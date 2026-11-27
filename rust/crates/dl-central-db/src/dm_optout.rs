//! Global DM suppression. Raw legacy rows remain a denying fence during expand;
//! only explicitly authorized consent can clear protected entries.
use crate::CentralDbError;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use sqlx::{Acquire, PgPool, Postgres, Transaction};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

type TagMac = Hmac<Sha256>;
pub struct SuppressionKeys {
    active: i32,
    keys: BTreeMap<i32, TagMac>,
}
static KEYS: OnceLock<SuppressionKeys> = OnceLock::new();

fn unavailable() -> CentralDbError {
    CentralDbError::InvalidInput("DM suppression authority unavailable".into())
}
fn db_user_id(user_id: u64) -> Result<i64, CentralDbError> {
    i64::try_from(user_id)
        .ok()
        .filter(|value| *value > 0)
        .ok_or_else(unavailable)
}
impl SuppressionKeys {
    /// Protected secret-manager snapshot only: active;version:64-hex;...
    /// No default key; no logging, Debug, or serialization.
    pub fn from_protected_snapshot(value: &str) -> Result<Self, CentralDbError> {
        let mut parts = value.split(';');
        let active = parts
            .next()
            .and_then(|v| v.parse::<i32>().ok())
            .filter(|v| *v > 0)
            .ok_or_else(unavailable)?;
        let mut keys = BTreeMap::new();
        let mut used = BTreeSet::new();
        for entry in parts {
            let (version, encoded) = entry.split_once(':').ok_or_else(unavailable)?;
            let version = version
                .parse::<i32>()
                .ok()
                .filter(|v| *v > 0)
                .ok_or_else(unavailable)?;
            let raw = hex::decode(encoded).map_err(|_| unavailable())?;
            if raw.len() != 32 || keys.contains_key(&version) || !used.insert(raw.clone()) {
                return Err(unavailable());
            }
            keys.insert(
                version,
                TagMac::new_from_slice(&raw).map_err(|_| unavailable())?,
            );
        }
        if !keys.contains_key(&active) {
            return Err(unavailable());
        }
        Ok(Self { active, keys })
    }
    fn tags(&self, user_id: i64) -> (Vec<i32>, Vec<Vec<u8>>) {
        self.keys
            .iter()
            .map(|(&version, template)| {
                let mut mac = template.clone();
                mac.update(b"deadlock:global-dm-suppression:v1\0");
                mac.update(&version.to_be_bytes());
                mac.update(&user_id.to_be_bytes());
                (version, mac.finalize().into_bytes().to_vec())
            })
            .unzip()
    }
}
pub fn initialize_suppression_keys(protected_snapshot: &str) -> Result<(), CentralDbError> {
    KEYS.set(SuppressionKeys::from_protected_snapshot(
        protected_snapshot,
    )?)
    .map_err(|_| unavailable())
}
async fn lock(tx: &mut Transaction<'_, Postgres>, user_id: i64) -> Result<(), CentralDbError> {
    sqlx::query("SELECT core.dm_suppression_lock($1)")
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
async fn lookup(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    keys: &SuppressionKeys,
) -> Result<bool, CentralDbError> {
    let (versions, tags) = keys.tags(user_id);
    Ok(
        sqlx::query_scalar("SELECT core.dm_suppression_lookup($1,$2,$3)")
            .bind(user_id)
            .bind(versions)
            .bind(tags)
            .fetch_one(&mut **tx)
            .await?,
    )
}
/// Read within an existing transaction, e.g. a survey outbox preflight.
pub async fn lookup_dm_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
) -> Result<bool, CentralDbError> {
    if user_id <= 0 {
        return Err(unavailable());
    }
    lookup(tx, user_id, KEYS.get().ok_or_else(unavailable)?).await
}
pub async fn is_dm_opted_out(pool: &PgPool, user_id: u64) -> Result<bool, CentralDbError> {
    let user_id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let mut tx = pool.begin().await?;
    let result = lookup(&mut tx, user_id, keys).await?;
    tx.commit().await?;
    Ok(result)
}
/// Keep the claim alive through the bounded external dispatch. Writers and
/// legacy refresh triggers take the same transaction lock.
pub async fn claim_dm_send(
    pool: &PgPool,
    user_id: u64,
) -> Result<Option<Transaction<'static, Postgres>>, CentralDbError> {
    let user_id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, user_id).await?;
    if lookup(&mut tx, user_id, keys).await? {
        return Ok(None);
    }
    Ok(Some(tx))
}
pub async fn set_dm_opted_out(
    pool: &PgPool,
    user_id: u64,
    source: &str,
) -> Result<(), CentralDbError> {
    let user_id = db_user_id(user_id)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, user_id).await?;
    sqlx::query("SELECT core.set_dm_optout($1,$2)")
        .bind(user_id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
    if let Some(keys) = KEYS.get() {
        let (versions, tags) = keys.tags(user_id);
        // A stale key policy must not discard the durable legacy deny.
        // A protected-write SQL error must not roll back the raw denying row.
        // Isolate the attempted projection in a savepoint; the durable
        // backfill marker remains pending if it cannot commit.
        let mut projection = tx.begin().await?;
        let protected =
            sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_put($1,$2,$3,$4)")
                .bind(user_id)
                .bind(versions)
                .bind(tags)
                .bind(keys.active)
                .fetch_one(&mut *projection)
                .await;
        match protected {
            Ok(true) => projection.commit().await?,
            _ => {
                projection.rollback().await?;
                tracing::warn!("DM suppression protected write pending");
            }
        }
    }
    tx.commit().await?;
    Ok(())
}
/// The old unbound API cannot authorize a new opt-in. All authenticated
/// callers must present the generation that was displayed before consent.
pub async fn clear_dm_opted_out(_pool: &PgPool, _user_id: u64) -> Result<(), CentralDbError> {
    Err(unavailable())
}
pub async fn consent_generation(
    pool: &PgPool,
    user_id: u64,
) -> Result<Option<String>, CentralDbError> {
    let id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let (versions, tags) = keys.tags(id);
    Ok(
        sqlx::query_scalar("SELECT core.dm_suppression_consent_generation($1,$2,$3)")
            .bind(id)
            .bind(versions)
            .bind(tags)
            .fetch_one(pool)
            .await?,
    )
}
/// Only called from authenticated, purpose-specific UI confirmation. Replays
/// cannot clear a newer generation. Missing keys, legacy denies, stale
/// generations and another subject's operation never permit an effect.
pub async fn confirm_dm_opt_in(
    pool: &PgPool,
    user_id: u64,
    generation: &str,
    operation: &str,
) -> Result<bool, CentralDbError> {
    if generation.len() != 36 || operation.len() != 36 {
        return Err(unavailable());
    }
    let id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let (versions, tags) = keys.tags(id);
    let proofs: Vec<Vec<u8>> = keys
        .keys
        .iter()
        .map(|(&version, template)| {
            let mut m = template.clone();
            m.update(b"deadlock:global-dm-consent:v1\0");
            m.update(&version.to_be_bytes());
            m.update(&id.to_be_bytes());
            m.update(generation.as_bytes());
            m.update(operation.as_bytes());
            m.finalize().into_bytes().to_vec()
        })
        .collect();
    Ok(
        sqlx::query_scalar("SELECT core.dm_suppression_confirm($1,$2,$3,$4,$5,$6,$7)")
            .bind(id)
            .bind(versions)
            .bind(tags)
            .bind(proofs)
            .bind(keys.active)
            .bind(generation)
            .bind(operation)
            .fetch_one(pool)
            .await?,
    )
}
/// Approved raw compaction only. The database policy (not this caller)
/// authorizes the irreversible minimization. Older binaries must be drained
/// and all consumers proven before an operator enables the policy.
pub async fn compact_protected_dm(pool: &PgPool, user_id: u64) -> Result<bool, CentralDbError> {
    let id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let (versions, tags) = keys.tags(id);
    Ok(
        sqlx::query_scalar("SELECT core.dm_suppression_compact($1,$2,$3,$4)")
            .bind(id)
            .bind(versions)
            .bind(tags)
            .bind(keys.active)
            .fetch_one(pool)
            .await?,
    )
}
/// Resume bounded raw-ID minimization only under an independently approved
/// policy. Every row is revalidated under the same lock as a new deny or
/// explicit opt-in. A concurrent removal is harmless; a missing key fails
/// closed and leaves the raw row as the retry record.
pub async fn compact_batch(pool: &PgPool, limit: i32) -> Result<u64, CentralDbError> {
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let ids: Vec<i64> = sqlx::query_scalar("SELECT core.dm_suppression_compaction_batch($1,$2)")
        .bind(keys.active)
        .bind(limit.clamp(1, 500))
        .fetch_all(pool)
        .await?;
    let mut done = 0;
    for id in ids {
        let id = u64::try_from(id).map_err(|_| unavailable())?;
        if compact_protected_dm(pool, id).await? {
            done += 1;
        }
    }
    Ok(done)
}

/// Durable resumable expand backfill. The protected_version on each existing
/// raw row is committed with the protected tag, so interruption needs no
/// separate raw subject cursor and rows added below any prior cursor are seen.
pub async fn backfill_batch(pool: &PgPool, limit: i64) -> Result<u64, CentralDbError> {
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let ids:Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM core.dm_optout WHERE protected_version IS DISTINCT FROM $1 ORDER BY user_id LIMIT $2")
        .bind(keys.active).bind(limit.clamp(1,500)).fetch_all(pool).await?;
    let mut done = 0;
    for id in ids {
        let mut tx = pool.begin().await?;
        lock(&mut tx, id).await?;
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1 AND protected_version IS DISTINCT FROM $2)")
          .bind(id).bind(keys.active).fetch_one(&mut *tx).await?;
        if exists {
            let (versions, tags) = keys.tags(id);
            let wrote: bool = sqlx::query_scalar("SELECT core.dm_suppression_put($1,$2,$3,$4)")
                .bind(id)
                .bind(versions)
                .bind(tags)
                .bind(keys.active)
                .fetch_one(&mut *tx)
                .await?;
            if !wrote {
                return Err(unavailable());
            }
            done += 1;
        }
        tx.commit().await?;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_bind_subject_and_version_and_retain_old_key() {
        let k = SuppressionKeys::from_protected_snapshot(&format!(
            "2;1:{};2:{}",
            hex::encode([1u8; 32]),
            hex::encode([2u8; 32])
        ))
        .unwrap();
        let (versions, tags) = k.tags(42);
        assert_eq!(versions, vec![1, 2]);
        assert_ne!(tags[0], tags[1]);
        assert_ne!(tags, k.tags(43).1);
        assert!(SuppressionKeys::from_protected_snapshot("2").is_err());
    }
}
