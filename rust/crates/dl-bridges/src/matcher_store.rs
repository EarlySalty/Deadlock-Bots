use std::collections::HashSet;

use async_trait::async_trait;
use dl_central_db::{
    lock_streamer_link_members, lock_streamer_link_state, streamer_link_subject_hidden,
    strip_hidden_link_members, STREAMER_LINK_MANUAL_PENDING, STREAMER_LINK_PENDING,
    STREAMER_LINK_PROCESSED, STREAMER_LINK_TAKEOVER,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Processed,
    Pending,
    ManualPending,
}

impl Bucket {
    fn as_str(self) -> &'static str {
        match self {
            Self::Processed => STREAMER_LINK_PROCESSED,
            Self::Pending => STREAMER_LINK_PENDING,
            Self::ManualPending => STREAMER_LINK_MANUAL_PENDING,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Put {
        bucket: Bucket,
        key: String,
        record: Value,
    },
    Delete {
        bucket: Bucket,
        key: String,
    },
}

impl Change {
    pub fn mark(login: &str, status: &str, extra: Value) -> Self {
        let mut record = Map::new();
        record.insert("status".into(), json!(status));
        record.insert("at".into(), json!(chrono::Utc::now().to_rfc3339()));
        if let Value::Object(extra) = extra {
            record.extend(extra);
        }
        Self::Put {
            bucket: Bucket::Processed,
            key: login.to_lowercase(),
            record: Value::Object(record),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LinkState {
    pub processed: Map<String, Value>,
    pub pending: Map<String, Value>,
    pub manual_pending: Map<String, Value>,
}

impl LinkState {
    pub fn is_handled(&self, login: &str) -> bool {
        let login = login.to_lowercase();
        let processed = self.processed.get(&login).is_some_and(|mark| {
            mark.get("status").and_then(Value::as_str) != Some("no_match")
                || self.manual_pending.get(&login).is_none_or(delivered)
        });
        processed
            || self.pending.values().any(|p| {
                p.get("login").and_then(Value::as_str) == Some(login.as_str()) && delivered(p)
            })
    }

    fn bucket_mut(&mut self, bucket: Bucket) -> &mut Map<String, Value> {
        match bucket {
            Bucket::Processed => &mut self.processed,
            Bucket::Pending => &mut self.pending,
            Bucket::ManualPending => &mut self.manual_pending,
        }
    }

    pub fn apply(&mut self, change: &Change) {
        match change {
            Change::Put {
                bucket,
                key,
                record,
            } => {
                self.bucket_mut(*bucket).insert(key.clone(), record.clone());
            }
            Change::Delete { bucket, key } => {
                self.bucket_mut(*bucket).remove(key);
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("Datenbank: {0}")]
    Database(#[from] sqlx::Error),
    #[error("unbekannter Bereich im gespeicherten Stand: {0}")]
    UnknownBucket(String),
    #[error("der alte Stand ist noch nicht übernommen")]
    NotTakenOver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    Stored,
    Handled,
    MemberHidden,
}

#[async_trait]
pub trait MemberPrivacy: Send + Sync {
    async fn hidden_members(&self, user_ids: &[u64]) -> Result<HashSet<u64>, StoreError>;
}

#[async_trait]
impl MemberPrivacy for PgPool {
    async fn hidden_members(&self, user_ids: &[u64]) -> Result<HashSet<u64>, StoreError> {
        let ids: Vec<i64> = user_ids
            .iter()
            .filter_map(|id| i64::try_from(*id).ok())
            .collect();
        let hidden = dl_central_db::hidden_privacy_users(self, &ids).await?;
        Ok(hidden
            .into_iter()
            .filter_map(|id| u64::try_from(id).ok())
            .collect())
    }
}

#[async_trait]
pub trait LinkStore: MemberPrivacy {
    async fn load(&self) -> Result<LinkState, StoreError>;
    async fn claim(&self, login: &str, changes: &[Change]) -> Result<Claim, StoreError>;
    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError>;
    async fn reopen(&self, login: &str) -> Result<(), StoreError>;
    async fn set_card(
        &self,
        bucket: Bucket,
        key: &str,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), StoreError>;
}

fn delivered(record: &Value) -> bool {
    record.get("message_id").and_then(Value::as_u64).is_some()
}

struct Scrubbed {
    changes: Vec<Change>,
    proposal_dropped: bool,
}

async fn scrub(
    tx: &mut Transaction<'_, Postgres>,
    changes: &[Change],
) -> Result<Scrubbed, sqlx::Error> {
    let records = changes.iter().filter_map(|change| match change {
        Change::Put { record, .. } => Some(record),
        Change::Delete { .. } => None,
    });
    let hidden = lock_streamer_link_members(tx, records).await?;
    let mut scrubbed = Scrubbed {
        changes: Vec::with_capacity(changes.len()),
        proposal_dropped: false,
    };
    for change in changes {
        let mut change = change.clone();
        if let Change::Put { bucket, record, .. } = &mut change {
            if *bucket == Bucket::Pending && streamer_link_subject_hidden(record, &hidden) {
                scrubbed.proposal_dropped = true;
                continue;
            }
            strip_hidden_link_members(record, &hidden);
        }
        scrubbed.changes.push(change);
    }
    Ok(scrubbed)
}

async fn write(tx: &mut Transaction<'_, Postgres>, changes: &[Change]) -> Result<(), sqlx::Error> {
    for change in changes {
        match change {
            Change::Put {
                bucket,
                key,
                record,
            } => {
                sqlx::query(
                    "INSERT INTO bot.streamer_link_state (bucket, key, record)
                     VALUES ($1, $2, $3)
                     ON CONFLICT (bucket, key)
                     DO UPDATE SET record = EXCLUDED.record, updated_at = now()",
                )
                .bind(bucket.as_str())
                .bind(key)
                .bind(record)
                .execute(&mut **tx)
                .await?;
            }
            Change::Delete { bucket, key } => {
                sqlx::query("DELETE FROM bot.streamer_link_state WHERE bucket = $1 AND key = $2")
                    .bind(bucket.as_str())
                    .bind(key)
                    .execute(&mut **tx)
                    .await?;
            }
        }
    }
    Ok(())
}

fn state_from_rows(rows: Vec<sqlx::postgres::PgRow>) -> Result<LinkState, StoreError> {
    let mut state = LinkState::default();
    for row in rows {
        let name: String = row.try_get("bucket")?;
        let bucket = match name.as_str() {
            STREAMER_LINK_PROCESSED => Bucket::Processed,
            STREAMER_LINK_PENDING => Bucket::Pending,
            STREAMER_LINK_MANUAL_PENDING => Bucket::ManualPending,
            STREAMER_LINK_TAKEOVER => continue,
            _ => return Err(StoreError::UnknownBucket(name)),
        };
        state
            .bucket_mut(bucket)
            .insert(row.try_get("key")?, row.try_get("record")?);
    }
    Ok(state)
}

async fn delete_login(
    tx: &mut Transaction<'_, Postgres>,
    login: &str,
    with_manual_prompt: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM bot.streamer_link_state
          WHERE (bucket = 'processed' AND key = $1)
             OR (bucket = 'manual_pending' AND key = $1 AND $2)
             OR (bucket = 'pending' AND record ->> 'login' = $1)",
    )
    .bind(login)
    .bind(with_manual_prompt)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub struct PgLinkStore {
    pool: PgPool,
}

impl PgLinkStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl LinkStore for PgLinkStore {
    async fn load(&self) -> Result<LinkState, StoreError> {
        let rows = sqlx::query("SELECT bucket, key, record FROM bot.streamer_link_state")
            .fetch_all(&self.pool)
            .await?;
        let taken_over = rows.iter().any(|row| {
            row.try_get::<&str, _>("bucket")
                .is_ok_and(|bucket| bucket == STREAMER_LINK_TAKEOVER)
        });
        if !taken_over {
            return Err(StoreError::NotTakenOver);
        }
        state_from_rows(rows)
    }

    async fn claim(&self, login: &str, changes: &[Change]) -> Result<Claim, StoreError> {
        let login = login.to_lowercase();
        let mut tx = self.pool.begin().await?;
        let scrubbed = scrub(&mut tx, changes).await?;
        lock_streamer_link_state(&mut tx).await?;
        let rows = sqlx::query(
            "SELECT bucket, key, record FROM bot.streamer_link_state
              WHERE (bucket IN ('processed', 'manual_pending') AND key = $1)
                 OR (bucket = 'pending' AND record ->> 'login' = $1)",
        )
        .bind(&login)
        .fetch_all(&mut *tx)
        .await?;
        if state_from_rows(rows)?.is_handled(&login) {
            return Ok(Claim::Handled);
        }
        if scrubbed.proposal_dropped {
            return Ok(Claim::MemberHidden);
        }
        delete_login(&mut tx, &login, true).await?;
        write(&mut tx, &scrubbed.changes).await?;
        tx.commit().await?;
        Ok(Claim::Stored)
    }

    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let scrubbed = scrub(&mut tx, changes).await?;
        lock_streamer_link_state(&mut tx).await?;
        write(&mut tx, &scrubbed.changes).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn reopen(&self, login: &str) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        lock_streamer_link_state(&mut tx).await?;
        let taken_over: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM bot.streamer_link_state WHERE bucket = $1)",
        )
        .bind(STREAMER_LINK_TAKEOVER)
        .fetch_one(&mut *tx)
        .await?;
        if !taken_over {
            return Err(StoreError::NotTakenOver);
        }
        delete_login(&mut tx, &login.to_lowercase(), false).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn set_card(
        &self,
        bucket: Bucket,
        key: &str,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        lock_streamer_link_state(&mut tx).await?;
        sqlx::query(
            "UPDATE bot.streamer_link_state
                SET record = record || $3, updated_at = now()
              WHERE bucket = $1 AND key = $2",
        )
        .bind(bucket.as_str())
        .bind(key)
        .bind(json!({"channel_id": channel_id, "message_id": message_id}))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[async_trait]
impl MemberPrivacy for PgLinkStore {
    async fn hidden_members(&self, user_ids: &[u64]) -> Result<HashSet<u64>, StoreError> {
        self.pool.hidden_members(user_ids).await
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct MemoryLinkStore {
    state: std::sync::Mutex<LinkState>,
    pub(crate) hidden: std::sync::Mutex<HashSet<u64>>,
    pub(crate) fail_load: std::sync::atomic::AtomicBool,
    pub(crate) fail_apply: std::sync::atomic::AtomicBool,
    pub(crate) fail_set_card: std::sync::atomic::AtomicBool,
    pub(crate) fail_hidden: std::sync::atomic::AtomicBool,
    pub(crate) clean_reads: std::sync::atomic::AtomicUsize,
    pub(crate) not_taken_over: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl MemoryLinkStore {
    pub(crate) fn snapshot(&self) -> LinkState {
        self.state.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn down(flag: &std::sync::atomic::AtomicBool) -> Result<(), StoreError> {
        if flag.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(StoreError::Database(sqlx::Error::PoolClosed));
        }
        Ok(())
    }

    fn taken_over(&self) -> Result<(), StoreError> {
        if self
            .not_taken_over
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(StoreError::NotTakenOver);
        }
        Ok(())
    }
}

#[cfg(test)]
#[async_trait]
impl MemberPrivacy for MemoryLinkStore {
    async fn hidden_members(&self, user_ids: &[u64]) -> Result<HashSet<u64>, StoreError> {
        use std::sync::atomic::Ordering::SeqCst;
        Self::down(&self.fail_load)?;
        let clean = self.clean_reads.load(SeqCst);
        if clean > 0 {
            self.clean_reads.store(clean - 1, SeqCst);
            return Ok(HashSet::new());
        }
        Self::down(&self.fail_hidden)?;
        let hidden = self.hidden.lock().map(|h| h.clone()).unwrap_or_default();
        Ok(user_ids
            .iter()
            .copied()
            .filter(|id| hidden.contains(id))
            .collect())
    }
}

#[cfg(test)]
#[async_trait]
impl LinkStore for MemoryLinkStore {
    async fn load(&self) -> Result<LinkState, StoreError> {
        Self::down(&self.fail_load)?;
        self.taken_over()?;
        Ok(self.snapshot())
    }

    async fn claim(&self, login: &str, changes: &[Change]) -> Result<Claim, StoreError> {
        Self::down(&self.fail_apply)?;
        let login = login.to_lowercase();
        let Ok(mut state) = self.state.lock() else {
            return Err(StoreError::Database(sqlx::Error::PoolClosed));
        };
        if state.is_handled(&login) {
            return Ok(Claim::Handled);
        }
        state.processed.remove(&login);
        state.manual_pending.remove(&login);
        state
            .pending
            .retain(|_, p| p.get("login").and_then(Value::as_str) != Some(login.as_str()));
        changes.iter().for_each(|change| state.apply(change));
        Ok(Claim::Stored)
    }

    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError> {
        Self::down(&self.fail_apply)?;
        if let Ok(mut state) = self.state.lock() {
            changes.iter().for_each(|change| state.apply(change));
        }
        Ok(())
    }

    async fn reopen(&self, login: &str) -> Result<(), StoreError> {
        Self::down(&self.fail_apply)?;
        self.taken_over()?;
        let login = login.to_lowercase();
        if let Ok(mut state) = self.state.lock() {
            state.processed.remove(&login);
            state
                .pending
                .retain(|_, p| p.get("login").and_then(Value::as_str) != Some(login.as_str()));
        }
        Ok(())
    }

    async fn set_card(
        &self,
        bucket: Bucket,
        key: &str,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), StoreError> {
        Self::down(&self.fail_set_card)?;
        if let Ok(mut state) = self.state.lock() {
            if let Some(record) = state
                .bucket_mut(bucket)
                .get_mut(key)
                .and_then(Value::as_object_mut)
            {
                record.insert("channel_id".into(), json!(channel_id));
                record.insert("message_id".into(), json!(message_id));
            }
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    fn put(bucket: Bucket, key: &str, record: Value) -> Change {
        Change::Put {
            bucket,
            key: key.into(),
            record,
        }
    }

    fn manual_prompt(login: &str) -> [Change; 2] {
        [
            Change::mark(login, "no_match", json!({})),
            put(
                Bucket::ManualPending,
                login,
                json!({"login": login, "message_id": null, "channel_id": null}),
            ),
        ]
    }

    fn proposal(token: &str, login: &str, member: u64) -> [Change; 1] {
        [put(
            Bucket::Pending,
            token,
            json!({"login": login, "discord_user_id": member.to_string(), "message_id": null}),
        )]
    }

    async fn taken_over() -> Result<(dl_central_db::TestDb, PgLinkStore), Box<dyn std::error::Error>>
    {
        let db = dl_central_db::testing::test_pool().await?;
        dl_central_db::take_over_link_state(db.pool(), Vec::new()).await?;
        let store = PgLinkStore::new(db.pool().clone());
        Ok((db, store))
    }

    #[tokio::test]
    async fn pg_store_refuses_until_the_old_state_is_taken_over(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = dl_central_db::testing::test_pool().await?;
        let store = PgLinkStore::new(db.pool().clone());
        assert!(matches!(store.load().await, Err(StoreError::NotTakenOver)));
        assert!(matches!(
            store.reopen("beispiel_a").await,
            Err(StoreError::NotTakenOver)
        ));
        dl_central_db::take_over_link_state(db.pool(), Vec::new()).await?;
        assert!(store.load().await?.processed.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn pg_store_hands_out_each_login_only_once_after_delivery(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = taken_over().await?;
        let changes = manual_prompt("beispiel_a");
        assert_eq!(store.claim("Beispiel_A", &changes).await?, Claim::Stored);
        assert!(!store.load().await?.is_handled("beispiel_a"));

        let first = proposal("eins", "beispiel_a", 11);
        assert_eq!(store.claim("beispiel_a", &first).await?, Claim::Stored);
        let state = store.load().await?;
        assert!(state.manual_pending.is_empty() && state.processed.is_empty());

        let second = proposal("zwei", "beispiel_a", 11);
        assert_eq!(store.claim("beispiel_a", &second).await?, Claim::Stored);
        assert_eq!(store.load().await?.pending.len(), 1);
        store.set_card(Bucket::Pending, "zwei", 1, 2).await?;
        store.set_card(Bucket::Pending, "eins", 1, 2).await?;

        let second_store = PgLinkStore::new(db.pool().clone());
        let state = second_store.load().await?;
        assert!(state.is_handled("BEISPIEL_A"));
        assert_eq!(state.pending.len(), 1);
        assert_eq!(state.pending["zwei"]["message_id"], 2);
        assert_eq!(
            second_store.claim("beispiel_a", &changes).await?,
            Claim::Handled
        );

        second_store.reopen("Beispiel_A").await?;
        assert!(!second_store.load().await?.is_handled("beispiel_a"));
        Ok(())
    }

    #[tokio::test]
    async fn pg_store_gives_concurrent_claims_to_exactly_one_writer(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, store) = taken_over().await?;
        let changes = [Change::mark("beispiel_a", "auto_linked", json!({}))];
        let (one, two) = tokio::join!(
            store.claim("beispiel_a", &changes),
            store.claim("beispiel_a", &changes)
        );
        let outcomes = [one?, two?];
        assert!(outcomes.contains(&Claim::Stored) && outcomes.contains(&Claim::Handled));
        Ok(())
    }

    #[tokio::test]
    async fn pg_store_keeps_opted_out_members_out() -> Result<(), Box<dyn std::error::Error>> {
        let (db, store) = taken_over().await?;
        dl_central_db::testing::block_member(db.pool(), 11, false).await?;
        assert_eq!(store.hidden_members(&[11, 12]).await?, HashSet::from([11]));
        assert_eq!(
            store
                .claim("beispiel_a", &proposal("eins", "beispiel_a", 11))
                .await?,
            Claim::MemberHidden
        );
        assert!(store.load().await?.pending.is_empty());

        store
            .apply(&[Change::mark(
                "beispiel_a",
                "linked",
                json!({"discord_user_id": "11", "score": 90, "by": "<@11>"}),
            )])
            .await?;
        let state = store.load().await?;
        let mark = &state.processed["beispiel_a"];
        assert_eq!(mark["status"], "linked");
        for field in ["discord_user_id", "score", "by"] {
            assert!(mark.get(field).is_none(), "{field}");
        }
        Ok(())
    }
}
