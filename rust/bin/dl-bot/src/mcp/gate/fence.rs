use super::policy::{Policy, PolicyStore};
use dl_access_gate::resource::{ResourceDecision, Stage};
use sqlx::PgPool;
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

struct Published {
    epoch: String,
    digest: String,
    enabled: bool,
}

pub(super) struct FencePublisher {
    pool: PgPool,
    store: Arc<PolicyStore>,
    published: Mutex<Option<Published>>,
}

impl FencePublisher {
    pub(super) fn start(
        pool: PgPool,
        store: Arc<PolicyStore>,
        interval: Duration,
        timeout: Duration,
    ) -> Arc<Self> {
        let publisher = Arc::new(Self {
            pool,
            store,
            published: Mutex::new(None),
        });
        let weak = Arc::downgrade(&publisher);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let Some(publisher) = weak.upgrade() else {
                    break;
                };
                let _ = tokio::time::timeout(timeout, publisher.sync()).await;
            }
        });
        publisher
    }

    pub(super) async fn sync(&self) -> Option<(Arc<Policy>, String)> {
        let mut previous = self.published.lock().await;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.reload())
            .await
            .ok()?;
        let snapshot = self.store.snapshot();
        let target = match &snapshot {
            Some((policy, digest)) => Published {
                epoch: policy.epoch.clone(),
                digest: digest.clone(),
                enabled: policy
                    .strict_import
                    .as_ref()
                    .is_some_and(|p| p.is_enabled()),
            },
            None => {
                if previous.as_ref().is_some_and(|p| !p.enabled) {
                    return None;
                }
                Published {
                    epoch: hex::encode(rand::random::<[u8; 16]>()),
                    digest: "0".repeat(64),
                    enabled: false,
                }
            }
        };
        if previous.as_ref().is_none_or(|p| p.epoch != target.epoch) {
            let expected = previous.as_ref().map(|p| p.epoch.as_str());
            let result: bool =
                sqlx::query_scalar("SELECT brain_authority.publish_epoch($1,$2,$3,$4)")
                    .bind(expected)
                    .bind(&target.epoch)
                    .bind(&target.digest)
                    .bind(target.enabled)
                    .fetch_one(&self.pool)
                    .await
                    .ok()?;
            if !result {
                return None;
            }
            *previous = Some(target);
        }
        let published = previous.as_ref()?;
        let (policy, digest) = snapshot?;
        if published.epoch != policy.epoch || published.digest != digest || !published.enabled {
            return None;
        }
        Some((policy, digest))
    }

    pub(super) async fn issue(&self, decision: &ResourceDecision, request_hash: &str) -> bool {
        if decision.request.stage != Stage::PreActivate {
            return true;
        }
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let Ok(expiry) = i64::try_from(decision.expires_at_ms) else {
            return false;
        };
        sqlx::query_scalar::<_, bool>("SELECT brain_authority.issue_permit($1,$2,$3,$4,$5,$6,$7)")
            .bind(&decision.decision_id)
            .bind(&decision.policy_epoch)
            .bind(&decision.policy_digest)
            .bind(request_hash)
            .bind(&decision.request.manifest_sha256)
            .bind(&decision.request.release_id)
            .bind(expiry)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
    }
}
