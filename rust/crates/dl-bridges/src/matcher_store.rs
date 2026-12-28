use async_trait::async_trait;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bucket {
    Processed,
    Pending,
    ManualPending,
}

impl Bucket {
    fn as_str(self) -> &'static str {
        match self {
            Self::Processed => "processed",
            Self::Pending => "pending",
            Self::ManualPending => "manual_pending",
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
        self.processed.contains_key(&login)
            || self
                .pending
                .values()
                .any(|p| p.get("login").and_then(Value::as_str) == Some(login.as_str()))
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
}

#[async_trait]
pub trait LinkStore: Send + Sync {
    async fn load(&self) -> Result<LinkState, StoreError>;
    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError>;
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
        let mut state = LinkState::default();
        for row in rows {
            let name: String = row.try_get("bucket")?;
            let bucket = match name.as_str() {
                "processed" => Bucket::Processed,
                "pending" => Bucket::Pending,
                "manual_pending" => Bucket::ManualPending,
                _ => return Err(StoreError::UnknownBucket(name)),
            };
            state
                .bucket_mut(bucket)
                .insert(row.try_get("key")?, row.try_get("record")?);
        }
        Ok(state)
    }

    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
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
                    .execute(&mut *tx)
                    .await?;
                }
                Change::Delete { bucket, key } => {
                    sqlx::query(
                        "DELETE FROM bot.streamer_link_state WHERE bucket = $1 AND key = $2",
                    )
                    .bind(bucket.as_str())
                    .bind(key)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct MemoryLinkStore {
    state: std::sync::Mutex<LinkState>,
    pub(crate) fail_load: std::sync::atomic::AtomicBool,
    pub(crate) fail_apply: std::sync::atomic::AtomicBool,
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
}

#[cfg(test)]
#[async_trait]
impl LinkStore for MemoryLinkStore {
    async fn load(&self) -> Result<LinkState, StoreError> {
        Self::down(&self.fail_load)?;
        Ok(self.snapshot())
    }

    async fn apply(&self, changes: &[Change]) -> Result<(), StoreError> {
        Self::down(&self.fail_apply)?;
        if let Ok(mut state) = self.state.lock() {
            changes.iter().for_each(|change| state.apply(change));
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pg_store_keeps_state_across_instances() -> Result<(), Box<dyn std::error::Error>> {
        let db = dl_central_db::testing::test_pool().await?;
        let first = PgLinkStore::new(db.pool().clone());
        let pending = Change::Put {
            bucket: Bucket::Pending,
            key: "token".into(),
            record: json!({"login": "beispiel_b"}),
        };
        let manual = Change::Put {
            bucket: Bucket::ManualPending,
            key: "beispiel_a".into(),
            record: json!({"login": "beispiel_a"}),
        };
        let changes = [
            Change::mark("Beispiel_A", "no_match", json!({})),
            pending,
            manual,
        ];
        first.apply(&changes).await?;
        first.apply(&changes).await?;

        let second = PgLinkStore::new(db.pool().clone());
        let state = second.load().await?;
        assert_eq!(state.processed.len(), 1);
        assert_eq!(state.pending.len(), 1);
        assert_eq!(state.manual_pending.len(), 1);
        assert!(state.is_handled("BEISPIEL_A"));
        assert!(state.is_handled("beispiel_b"));

        second
            .apply(&[Change::Delete {
                bucket: Bucket::Pending,
                key: "token".into(),
            }])
            .await?;
        assert!(!second.load().await?.is_handled("beispiel_b"));
        Ok(())
    }
}
