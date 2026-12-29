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
    fn scoped(&self, scope: &str, subject: &str) -> ScopedTags {
        let mut active = Vec::new();
        let mut all = Vec::with_capacity(self.keys.len());
        for (&version, template) in &self.keys {
            let mut mac = template.clone();
            mac.update(b"deadlock:");
            mac.update(scope.as_bytes());
            mac.update(b"\0");
            mac.update(&version.to_be_bytes());
            mac.update(subject.as_bytes());
            let tag = mac.finalize().into_bytes().to_vec();
            if version == self.active {
                active.clone_from(&tag);
            }
            all.push(tag);
        }
        ScopedTags { active, all }
    }
}
pub struct ScopedTags {
    pub active: Vec<u8>,
    pub all: Vec<Vec<u8>>,
}
pub fn scoped_tags(scope: &str, subject: &str) -> Result<ScopedTags, CentralDbError> {
    if scope.is_empty() || scope.contains('\0') || subject.is_empty() {
        return Err(unavailable());
    }
    Ok(KEYS.get().ok_or_else(unavailable)?.scoped(scope, subject))
}
pub fn initialize_suppression_keys(protected_snapshot: &str) -> Result<(), CentralDbError> {
    KEYS.set(SuppressionKeys::from_protected_snapshot(
        protected_snapshot,
    )?)
    .map_err(|_| unavailable())
}
pub async fn register_suppression_policy(pool: &PgPool) -> Result<(), CentralDbError> {
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let versions: Vec<i32> = keys.keys.keys().copied().collect();
    let registered: bool = sqlx::query_scalar("SELECT core.dm_suppression_register_keys($1,$2)")
        .bind(keys.active)
        .bind(versions)
        .fetch_one(pool)
        .await?;
    if registered {
        Ok(())
    } else {
        Err(unavailable())
    }
}
pub async fn start_suppression_authority(
    pool: &PgPool,
    protected_snapshot: &str,
) -> Result<(), CentralDbError> {
    initialize_suppression_keys(protected_snapshot)?;
    register_suppression_policy(pool).await
}
async fn lock(tx: &mut Transaction<'_, Postgres>, user_id: i64) -> Result<(), CentralDbError> {
    sqlx::query("SELECT core.dm_suppression_lock($1)")
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
#[derive(Clone, Copy)]
enum Suppression {
    DmOrPrivacy,
    DmOnly,
}

impl Suppression {
    fn query(self) -> &'static str {
        match self {
            Suppression::DmOrPrivacy => "SELECT core.dm_suppression_lookup($1,$2,$3)",
            Suppression::DmOnly => "SELECT core.dm_optout_lookup($1,$2,$3)",
        }
    }
}

async fn lookup(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    keys: &SuppressionKeys,
) -> Result<bool, CentralDbError> {
    lookup_scope(tx, user_id, keys, Suppression::DmOrPrivacy).await
}

async fn lookup_scope(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
    keys: &SuppressionKeys,
    scope: Suppression,
) -> Result<bool, CentralDbError> {
    let (versions, tags) = keys.tags(user_id);
    Ok(sqlx::query_scalar(scope.query())
        .bind(user_id)
        .bind(versions)
        .bind(tags)
        .fetch_one(&mut **tx)
        .await?)
}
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
    let (versions, tags) = keys.tags(user_id);
    Ok(sqlx::query_scalar(Suppression::DmOrPrivacy.query())
        .bind(user_id)
        .bind(versions)
        .bind(tags)
        .fetch_one(pool)
        .await?)
}
pub async fn is_global_dm_opted_out(pool: &PgPool, user_id: u64) -> Result<bool, CentralDbError> {
    let user_id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let (versions, tags) = keys.tags(user_id);
    Ok(sqlx::query_scalar(Suppression::DmOnly.query())
        .bind(user_id)
        .bind(versions)
        .bind(tags)
        .fetch_one(pool)
        .await?)
}
pub async fn claim_dm_send(
    pool: &PgPool,
    user_id: u64,
) -> Result<Option<Transaction<'static, Postgres>>, CentralDbError> {
    claim(pool, user_id, Suppression::DmOrPrivacy).await
}
pub async fn claim_requested_dm_send(
    pool: &PgPool,
    user_id: u64,
) -> Result<Option<Transaction<'static, Postgres>>, CentralDbError> {
    claim(pool, user_id, Suppression::DmOnly).await
}
async fn claim(
    pool: &PgPool,
    user_id: u64,
    scope: Suppression,
) -> Result<Option<Transaction<'static, Postgres>>, CentralDbError> {
    let user_id = db_user_id(user_id)?;
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let mut tx = pool.begin().await?;
    lock(&mut tx, user_id).await?;
    if lookup_scope(&mut tx, user_id, keys, scope).await? {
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
pub async fn backfill_batch(pool: &PgPool, limit: i64) -> Result<u64, CentralDbError> {
    let keys = KEYS.get().ok_or_else(unavailable)?;
    let ids:Vec<i64> = sqlx::query_scalar(
        "SELECT user_id FROM core.dm_optout WHERE protected_version IS DISTINCT FROM $1 OR core.dm_suppression_contract_ready() ORDER BY user_id LIMIT $2")
        .bind(keys.active).bind(limit.clamp(1,500)).fetch_all(pool).await?;
    let mut done = 0;
    for id in ids {
        let mut tx = pool.begin().await?;
        lock(&mut tx, id).await?;
        let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1 AND (protected_version IS DISTINCT FROM $2 OR core.dm_suppression_contract_ready()))")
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
