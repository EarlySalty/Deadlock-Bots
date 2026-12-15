use chrono::{DateTime, Utc};
use dl_central_db::kv;
use serde::{Deserialize, Serialize};

const NAMESPACE: &str = "gateway_watchdog";
const KEY: &str = "outage";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outage {
    pub since: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
    pub alerted_at: Option<DateTime<Utc>>,
    pub recovered_at: Option<DateTime<Utc>>,
}

#[async_trait::async_trait]
pub trait OutageStore: Send + Sync {
    async fn load(&self) -> anyhow::Result<Option<Outage>>;
    async fn save(&self, outage: Option<&Outage>) -> anyhow::Result<()>;
}

pub struct KvOutageStore {
    pool: sqlx::PgPool,
}

impl KvOutageStore {
    pub fn new(pool: sqlx::PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait::async_trait]
impl OutageStore for KvOutageStore {
    async fn load(&self) -> anyhow::Result<Option<Outage>> {
        let raw = kv::get(&self.pool, NAMESPACE, KEY).await?;
        Ok(raw.and_then(|raw| {
            serde_json::from_str(&raw)
                .inspect_err(|error| {
                    tracing::warn!(%error, "Gateway-Watchdog: gespeicherte Störung verworfen");
                })
                .ok()
        }))
    }

    async fn save(&self, outage: Option<&Outage>) -> anyhow::Result<()> {
        match outage {
            Some(outage) => {
                let raw = serde_json::to_string(outage)?;
                kv::set(&self.pool, NAMESPACE, KEY, &raw).await?;
            }
            None => kv::delete(&self.pool, NAMESPACE, KEY).await?,
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_outage_survives_a_new_store_and_is_removed_after_recovery() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("isolated central test database");
        let since = DateTime::from_timestamp(1_790_000_000, 123_456_789).expect("timestamp");
        let outage = Outage {
            since,
            observed_at: since + chrono::TimeDelta::seconds(615),
            alerted_at: Some(since + chrono::TimeDelta::seconds(600)),
            recovered_at: None,
        };
        let before = KvOutageStore::new(db.pool().clone());
        assert_eq!(before.load().await.expect("load"), None);
        before.save(Some(&outage)).await.expect("save");
        let after = KvOutageStore::new(db.pool().clone());
        assert_eq!(after.load().await.expect("load"), Some(outage));
        after.save(None).await.expect("delete");
        assert_eq!(before.load().await.expect("load"), None);
    }
}
