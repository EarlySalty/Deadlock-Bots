use super::policy::{Policy, PolicyStore};
use dl_access_gate::resource::{ResourceDecision, Stage};
use sqlx::{PgConnection, PgPool};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

#[derive(Clone, PartialEq, Eq)]
struct Published {
    epoch: String,
    digest: String,
    enabled: bool,
}
#[derive(Default)]
struct PublisherState {
    connection: Option<PgConnection>,
    published: Option<Published>,
    pending: Option<Published>,
    conflict: bool,
}

pub(super) struct FencePublisher {
    pool: PgPool,
    store: Arc<PolicyStore>,
    state: Mutex<PublisherState>,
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
            state: Mutex::new(PublisherState::default()),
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

    async fn acquire(&self) -> Option<PgConnection> {
        let mut connection = self.pool.acquire().await.ok()?.detach();
        let claimed: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_lock(hashtext('brain.authority.publisher.v1')::bigint)",
        )
        .fetch_one(&mut connection)
        .await
        .ok()?;
        claimed.then_some(connection)
    }

    async fn current(connection: &mut PgConnection) -> sqlx::Result<Option<Published>> {
        let (epoch, digest, enabled): (Option<String>, Option<String>, bool) = sqlx::query_as(
            "SELECT epoch,digest,enabled FROM brain_authority.epoch WHERE singleton",
        )
        .fetch_one(connection)
        .await?;
        Ok(epoch.zip(digest).map(|(epoch, digest)| Published {
            epoch,
            digest,
            enabled,
        }))
    }

    pub(super) async fn sync(&self) -> Option<(Arc<Policy>, String)> {
        let mut state = self.state.lock().await;
        if state.conflict {
            return None;
        }
        // A detached connection owns the session lock until it is dropped.
        // A cancelled query never returns a locked connection to the pool.
        let new_session = state.connection.is_none();
        if new_session {
            state.connection = Some(self.acquire().await?);
        }
        let mut connection = state.connection.take()?;
        let observed = Self::current(&mut connection).await.ok()?;
        if let Some(pending) = state.pending.take() {
            if observed.as_ref() == Some(&pending) {
                state.published = Some(pending);
            } else if observed != state.published {
                state.conflict = true;
                return None;
            }
        }
        if !new_session && observed != state.published {
            state.conflict = true;
            return None;
        }
        if new_session {
            state.published = observed.clone();
        }
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || {
            if new_session {
                store.reload_for_takeover();
            } else {
                store.reload();
            }
        })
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
                    .is_some_and(|p| p.is_enabled())
                    && !observed
                        .as_ref()
                        .is_some_and(|p| !p.enabled && p.digest == *digest),
            },
            None => {
                if let Some(old) = observed.as_ref().filter(|p| !p.enabled) {
                    state.connection = Some(connection);
                    state.published = Some(old.clone());
                    return None;
                }
                Published {
                    epoch: hex::encode(rand::random::<[u8; 16]>()),
                    digest: "0".repeat(64),
                    enabled: false,
                }
            }
        };
        if observed.as_ref() != Some(&target) {
            let expected = observed.as_ref().map(|p| p.epoch.as_str());
            state.pending = Some(target.clone());
            let result: bool =
                sqlx::query_scalar("SELECT brain_authority.publish_epoch($1,$2,$3,$4)")
                    .bind(expected)
                    .bind(&target.epoch)
                    .bind(&target.digest)
                    .bind(target.enabled)
                    .fetch_one(&mut connection)
                    .await
                    .ok()?;
            if !result {
                state.conflict = true;
                return None;
            }
            state.pending = None;
            state.published = Some(target.clone());
        }
        state.connection = Some(connection);
        let (policy, digest) = snapshot?;
        (target.enabled && target.epoch == policy.epoch && target.digest == digest)
            .then_some((policy, digest))
    }

    pub(super) async fn claim_challenge(
        &self,
        epoch: &str,
        digest: &str,
        key: &str,
        hash: &str,
        expires: i64,
    ) -> bool {
        let Some((policy, current_digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != epoch || current_digest != digest {
            return false;
        }
        let mut state = self.state.lock().await;
        if state.conflict
            || !state
                .published
                .as_ref()
                .is_some_and(|p| p.enabled && p.epoch == epoch && p.digest == digest)
        {
            return false;
        }
        let Some(mut connection) = state.connection.take() else {
            return false;
        };
        let result =
            sqlx::query_scalar::<_, bool>("SELECT brain_authority.claim_challenge($1,$2,$3,$4,$5)")
                .bind(key)
                .bind(hash)
                .bind(epoch)
                .bind(digest)
                .bind(expires)
                .fetch_one(&mut connection)
                .await;
        match result {
            Ok(claimed) => {
                state.connection = Some(connection);
                claimed
            }
            Err(_) => false,
        }
    }

    pub(super) async fn claim_projected_read(
        &self,
        decision: &ResourceDecision,
        key: &str,
    ) -> bool {
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let (Ok(wire), Ok(expiry)) = (
            serde_json::to_string(&decision.request),
            i64::try_from(decision.expires_at_ms),
        ) else {
            return false;
        };
        sqlx::query_scalar::<_, bool>(
            "SELECT brain_authority.claim_projected_read($1,$2,$3,$4,$5,$6)",
        )
        .bind(&decision.decision_id)
        .bind(key)
        .bind(wire)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(expiry)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    pub(super) async fn lookup_delivery(&self, key: &str, hash: &str) -> Option<(String, String)> {
        sqlx::query_as("SELECT decision_id,state FROM brain_authority.delivery_lookup($1,$2)")
            .bind(key)
            .bind(hash)
            .fetch_optional(&self.pool)
            .await
            .ok()?
    }

    pub(super) async fn deliver_once<F, E>(
        &self,
        decision: &ResourceDecision,
        key: &str,
        hash: &str,
        effect: E,
    ) -> Option<String>
    where
        F: std::future::Future<Output = Option<String>>,
        E: FnOnce(Option<String>) -> F,
    {
        let (policy, digest) = self.sync().await?;
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return None;
        }
        let expires = i64::try_from(decision.expires_at_ms).ok()?;
        let claimed: bool =
            sqlx::query_scalar("SELECT brain_authority.claim_delivery($1,$2,$3,$4,$5,$6)")
                .bind(&decision.decision_id)
                .bind(key)
                .bind(hash)
                .bind(&decision.policy_epoch)
                .bind(&decision.policy_digest)
                .bind(expires)
                .fetch_one(&self.pool)
                .await
                .ok()?;
        if !claimed {
            return None;
        }
        // The operation claim commits before any external request. Never replay an ambiguous effect.
        let mut tx = self.pool.begin().await.ok()?;
        sqlx::query("SET LOCAL lock_timeout = '1s'")
            .execute(&mut *tx)
            .await
            .ok()?;
        let body = if decision.request.projected_read() {
            let wire = serde_json::to_string(&decision.request).ok()?;
            let body: Option<String> =
                sqlx::query_scalar("SELECT brain_authority.projected_delivery_body($1,$2)")
                    .bind(&decision.decision_id)
                    .bind(wire)
                    .fetch_one(&mut *tx)
                    .await
                    .ok()?;
            Some(body?)
        } else {
            let current: bool =
                sqlx::query_scalar("SELECT brain_authority.delivery_current($1,$2)")
                    .bind(&decision.decision_id)
                    .bind(hash)
                    .fetch_one(&mut *tx)
                    .await
                    .ok()?;
            if !current {
                return Some("unknown".into());
            }
            let wire = serde_json::to_string(&decision.request).ok()?;
            let current: bool =
                sqlx::query_scalar("SELECT brain_authority.legacy_resources_current($1)")
                    .bind(wire)
                    .fetch_one(&mut *tx)
                    .await
                    .ok()?;
            if !current {
                return Some("unknown".into());
            }
            None
        };
        let response = effect(body).await;
        let state = if response.is_some() {
            "accepted"
        } else {
            "unknown"
        };
        let stored: bool =
            sqlx::query_scalar("SELECT brain_authority.finish_delivery($1,$2,$3,$4)")
                .bind(&decision.decision_id)
                .bind(hash)
                .bind(state)
                .bind(response)
                .fetch_one(&mut *tx)
                .await
                .ok()?;
        if !stored {
            return Some("unknown".into());
        }
        if tx.commit().await.is_ok() {
            return Some(state.into());
        }
        self.delivery_receipt(&decision.decision_id, hash).await
    }

    pub(super) async fn delivery_receipt(&self, id: &str, hash: &str) -> Option<String> {
        let result: Option<String> =
            sqlx::query_scalar("SELECT brain_authority.delivery_receipt($1,$2)")
                .bind(id)
                .bind(hash)
                .fetch_one(&self.pool)
                .await
                .ok()?;
        Some(if result.as_deref() == Some("accepted") {
            "accepted".into()
        } else {
            "unknown".into()
        })
    }

    pub(super) async fn browser_session(
        &self,
        proof: &dl_access_gate::resource::RuntimeBrowserProof,
    ) -> Option<(i64, String, String)> {
        sqlx::query_as(
            "SELECT user_id,attestation,proof_hash FROM brain_authority.browser_session($1,$2)",
        )
        .bind(&proof.session_token)
        .bind(&proof.csrf_token)
        .fetch_optional(&self.pool)
        .await
        .ok()?
    }

    pub(super) async fn issue_browser_runtime(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
        proof: &dl_access_gate::resource::RuntimeBrowserProof,
        proof_hash: &str,
    ) -> bool {
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let Ok(expiry) = i64::try_from(decision.expires_at_ms) else {
            return false;
        };
        sqlx::query_scalar::<_, bool>(
            "SELECT brain_authority.issue_browser_runtime_permit($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(&decision.decision_id)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(wire)
        .bind(expiry)
        .bind(&proof.session_token)
        .bind(&proof.csrf_token)
        .bind(proof_hash)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    pub(super) async fn claim_provider(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
        endpoint_hash: &str,
    ) -> bool {
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let Ok(expiry) = i64::try_from(decision.expires_at_ms) else {
            return false;
        };
        sqlx::query_scalar::<_, bool>("SELECT brain_authority.claim_provider($1,$2,$3,$4,$5,$6)")
            .bind(&decision.decision_id)
            .bind(&decision.policy_epoch)
            .bind(&decision.policy_digest)
            .bind(wire)
            .bind(endpoint_hash)
            .bind(expiry)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
    }

    pub(super) async fn provider_receipt(
        &self,
        query: &dl_access_gate::resource::ProviderReceiptQuery,
    ) -> dl_access_gate::resource::ProviderReceipt {
        use dl_access_gate::resource::{ProviderEffectState, ProviderReceipt};
        let result: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT state,response_hash FROM brain_authority.provider_receipt($1,$2)",
        )
        .bind(&query.request_id)
        .bind(&query.request_sha256)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let response_sha256 =
            result.and_then(|(state, hash)| (state == "accepted").then_some(hash).flatten());
        ProviderReceipt {
            request_id: query.request_id.clone(),
            request_sha256: query.request_sha256.clone(),
            state: if response_sha256.is_some() {
                ProviderEffectState::Accepted
            } else {
                ProviderEffectState::Unknown
            },
            response_sha256,
        }
    }

    pub(super) async fn provider_effect<F>(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
        endpoint_hash: &str,
        query: &dl_access_gate::resource::ProviderReceiptQuery,
        effect: F,
    ) -> Option<()>
    where
        F: std::future::Future<Output = Option<String>>,
    {
        // Only the caller that received the new claim acknowledgement may enter.
        // Recovery never calls this method. The epoch lock fences retire/reload.
        let mut tx = self.pool.begin().await.ok()?;
        sqlx::query("SET LOCAL lock_timeout = '1s'")
            .execute(&mut *tx)
            .await
            .ok()?;
        let current: bool =
            sqlx::query_scalar("SELECT brain_authority.provider_dispatch_current($1,$2,$3)")
                .bind(&decision.decision_id)
                .bind(wire)
                .bind(endpoint_hash)
                .fetch_one(&mut *tx)
                .await
                .ok()?;
        if !current {
            return None;
        }
        let response = effect.await;
        let state = if response.is_some() {
            "accepted"
        } else {
            "unknown"
        };
        let stored: bool =
            sqlx::query_scalar("SELECT brain_authority.finish_provider($1,$2,$3,$4)")
                .bind(&decision.decision_id)
                .bind(&query.request_sha256)
                .bind(state)
                .bind(response)
                .fetch_one(&mut *tx)
                .await
                .ok()?;
        if !stored {
            return None;
        }
        tx.commit().await.ok()
    }

    pub(super) async fn issue_runtime(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
    ) -> bool {
        self.issue_runtime_inner(decision, wire, None).await
    }

    pub(super) async fn issue_human_runtime(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
        challenge: &str,
    ) -> bool {
        self.issue_runtime_inner(decision, wire, Some(challenge))
            .await
    }

    async fn issue_runtime_inner(
        &self,
        decision: &dl_access_gate::resource::RuntimeDecision,
        wire: &str,
        challenge: Option<&str>,
    ) -> bool {
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let Ok(expiry) = i64::try_from(decision.expires_at_ms) else {
            return false;
        };
        let mut state = self.state.lock().await;
        if state.conflict
            || !state.published.as_ref().is_some_and(|p| {
                p.enabled && p.epoch == decision.policy_epoch && p.digest == digest
            })
        {
            return false;
        }
        let Some(mut connection) = state.connection.take() else {
            return false;
        };
        let mut query = sqlx::query_scalar::<_, bool>(if challenge.is_some() {
            "SELECT brain_authority.issue_human_runtime_permit($1,$2,$3,$4,$5,$6)"
        } else {
            "SELECT brain_authority.issue_runtime_permit($1,$2,$3,$4,$5)"
        })
        .bind(&decision.decision_id)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(wire)
        .bind(expiry);
        if let Some(challenge) = challenge {
            query = query.bind(challenge);
        }
        let result = query.fetch_one(&mut connection).await;
        match result {
            Ok(issued) => {
                state.connection = Some(connection);
                issued
            }
            Err(_) => false,
        }
    }

    pub(super) async fn legacy_current(
        &self,
        request: &dl_access_gate::resource::ResourceRequest,
    ) -> bool {
        let Ok(wire) = serde_json::to_string(request) else {
            return false;
        };
        sqlx::query_scalar::<_, bool>("SELECT brain_authority.legacy_resources_current($1)")
            .bind(wire)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
    }

    pub(super) async fn issue(&self, decision: &ResourceDecision, request_hash: &str) -> bool {
        if decision.request.stage != Stage::PreActivate {
            return self.legacy_current(&decision.request).await;
        }
        let Ok(wire) = serde_json::to_string(&decision.request) else {
            return false;
        };
        let Some((policy, digest)) = self.sync().await else {
            return false;
        };
        if policy.epoch != decision.policy_epoch || digest != decision.policy_digest {
            return false;
        }
        let Ok(expiry) = i64::try_from(decision.expires_at_ms) else {
            return false;
        };
        let mut state = self.state.lock().await;
        if state.conflict
            || !state.published.as_ref().is_some_and(|p| {
                p.enabled && p.epoch == decision.policy_epoch && p.digest == digest
            })
        {
            return false;
        }
        let Some(mut connection) = state.connection.take() else {
            return false;
        };
        let result = sqlx::query_scalar::<_, bool>(
            "SELECT brain_authority.issue_permit($1,$2,$3,$4,$5,$6,$7,$8)",
        )
        .bind(&decision.decision_id)
        .bind(&decision.policy_epoch)
        .bind(&decision.policy_digest)
        .bind(request_hash)
        .bind(&decision.request.manifest_sha256)
        .bind(&decision.request.release_id)
        .bind(expiry)
        .bind(wire)
        .fetch_one(&mut connection)
        .await;
        match result {
            Ok(issued) => {
                state.connection = Some(connection);
                issued
            }
            Err(_) => false,
        }
    }
}
