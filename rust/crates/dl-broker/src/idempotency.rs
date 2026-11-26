//! Idempotency-Store — Semantik wie master_broker.py:
//! - Erfolgreiche (ok && 2xx) Antworten werden pro `action:key` gecacht (TTL).
//! - Wiederholung mit gleichem Payload-Hash → gecachte Antwort, `cached: true`.
//! - Wiederholung mit anderem Payload → 409 idempotency_conflict.
//! - Läuft dieselbe Aktion noch → Warten auf das Ergebnis (Timeout → 504).
//! - Unklarer Ausgang (abgelaufen/5xx) sperrt denselben Schlüssel bis zur
//!   Reconciliation; dieser Store ist noch prozesslokal, nicht crash-dauerhaft.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::watch;

#[derive(Debug, Clone)]
pub struct IdempotencyConfig {
    pub ttl: Duration,
    pub max_entries: usize,
    pub inflight_ttl: Duration,
    pub waiter_timeout: Duration,
}

impl IdempotencyConfig {
    /// ENV-Namen wie das Original (MASTER_BROKER_IDEMPOTENCY_*).
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let pos_f64 = |key: &str, default: f64| -> f64 {
            lookup(key)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| *v > 0.0)
                .unwrap_or(default)
        };
        let ttl = pos_f64("MASTER_BROKER_IDEMPOTENCY_TTL_SECONDS", 600.0);
        Self {
            ttl: Duration::from_secs_f64(ttl),
            max_entries: lookup("MASTER_BROKER_IDEMPOTENCY_MAX_ENTRIES")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(1024),
            inflight_ttl: Duration::from_secs_f64(pos_f64(
                "MASTER_BROKER_IDEMPOTENCY_INFLIGHT_TTL_SECONDS",
                ttl.max(300.0),
            )),
            waiter_timeout: Duration::from_secs_f64(pos_f64(
                "MASTER_BROKER_IDEMPOTENCY_WAITER_TIMEOUT_SECONDS",
                15.0,
            )),
        }
    }
}

struct Record {
    payload_hash: String,
    status: u16,
    body: Value,
    created: Instant,
}

struct Inflight {
    generation: Arc<()>,
    payload_hash: String,
    tx: watch::Sender<Option<(u16, Value)>>,
    rx: watch::Receiver<Option<(u16, Value)>>,
    created: Instant,
}

#[derive(Default)]
struct Inner {
    records: HashMap<String, Record>,
    inflight: HashMap<String, Inflight>,
    uncertain: HashMap<String, String>,
}

/// Opaque, single-use authority to settle one exact execution generation.
/// Kept alive independently of expiry, so identity cannot be recycled while
/// a delayed completion still holds it.
pub struct ExecutionPermit {
    cache_key: String,
    generation: Arc<()>,
}

pub enum Decision {
    /// Aktion ausführen — Aufrufer MUSS danach `settle` mit diesem Permit rufen.
    Execute(ExecutionPermit),
    /// Gecachte Antwort (Status, Body) — Body noch ohne `cached: true`.
    Cached(u16, Value),
    /// Eine andere Anfrage läuft — auf deren Ergebnis warten.
    Pending(watch::Receiver<Option<(u16, Value)>>),
    /// The previous execution may already have produced an external effect.
    Uncertain,
    /// No room to retain another in-flight/uncertain effect safely.
    Capacity,
}

pub struct IdempotencyStore {
    config: IdempotencyConfig,
    inner: tokio::sync::Mutex<Inner>,
}

impl IdempotencyStore {
    pub fn new(config: IdempotencyConfig) -> Self {
        Self {
            config,
            inner: tokio::sync::Mutex::new(Inner::default()),
        }
    }

    pub fn waiter_timeout(&self) -> Duration {
        self.config.waiter_timeout
    }

    fn cache_key(action: &str, key: &str) -> String {
        format!("{action}:{key}")
    }

    /// Fehler-String = Vertrag ("idempotency key already used with different payload").
    pub async fn begin(
        &self,
        action: &str,
        idempotency_key: &str,
        payload_hash: &str,
    ) -> Result<Decision, String> {
        let cache_key = Self::cache_key(action, idempotency_key);
        let mut inner = self.inner.lock().await;
        let now = Instant::now();
        Self::prune(&mut inner, &self.config, now);

        if let Some(record) = inner.records.get(&cache_key) {
            if record.payload_hash != payload_hash {
                return Err("idempotency key already used with different payload".to_string());
            }
            return Ok(Decision::Cached(record.status, record.body.clone()));
        }
        if let Some(inflight) = inner.inflight.get(&cache_key) {
            if inflight.payload_hash != payload_hash {
                return Err("idempotency key already used with different payload".to_string());
            }
            return Ok(Decision::Pending(inflight.rx.clone()));
        }

        if let Some(previous_hash) = inner.uncertain.get(&cache_key) {
            if previous_hash != payload_hash {
                return Err("idempotency key already used with different payload".to_string());
            }
            return Ok(Decision::Uncertain);
        }
        // Never evict an uncertain operation just to admit a new mutation.
        if inner.inflight.len() + inner.uncertain.len() >= self.config.max_entries {
            return Ok(Decision::Capacity);
        }
        let (tx, rx) = watch::channel(None);
        let generation = Arc::new(());
        inner.inflight.insert(
            cache_key.clone(),
            Inflight {
                generation: Arc::clone(&generation),
                payload_hash: payload_hash.to_string(),
                tx,
                rx,
                created: now,
            },
        );
        Ok(Decision::Execute(ExecutionPermit {
            cache_key,
            generation,
        }))
    }

    /// Settle only the exact active generation. An expired or foreign permit
    /// cannot mutate a newer execution, its waiters or its cached response.
    pub async fn settle(
        &self,
        permit: ExecutionPermit,
        status: u16,
        body: &Value,
        cache_response: bool,
    ) -> bool {
        let mut inner = self.inner.lock().await;
        let now = Instant::now();
        Self::prune(&mut inner, &self.config, now);
        let current = inner
            .inflight
            .get(&permit.cache_key)
            .is_some_and(|state| Arc::ptr_eq(&state.generation, &permit.generation));
        if !current {
            return false;
        }
        let inflight = inner
            .inflight
            .remove(&permit.cache_key)
            .expect("matched generation under lock");

        if status >= 500 {
            // Generic upstream/transport errors do not prove non-execution.
            inner.uncertain.insert(permit.cache_key, inflight.payload_hash);
        } else if cache_response {
            inner.records.insert(
                permit.cache_key,
                Record {
                    payload_hash: inflight.payload_hash,
                    status,
                    body: body.clone(),
                    created: now,
                },
            );
            if inner.records.len() > self.config.max_entries {
                if let Some(oldest) = inner
                    .records
                    .iter()
                    .min_by_key(|(_, r)| r.created)
                    .map(|(k, _)| k.clone())
                {
                    inner.records.remove(&oldest);
                }
            }
        }
        let _ = inflight.tx.send(Some((status, body.clone())));
        true
    }

    fn prune(inner: &mut Inner, config: &IdempotencyConfig, now: Instant) {
        inner
            .records
            .retain(|_, record| now.duration_since(record.created) <= config.ttl);

        let expired: Vec<String> = inner
            .inflight
            .iter()
            .filter(|(_, state)| now.duration_since(state.created) > config.inflight_ttl)
            .map(|(k, _)| k.clone())
            .collect();
        for key in expired {
            if let Some(state) = inner.inflight.remove(&key) {
                inner.uncertain.insert(key.clone(), state.payload_hash);
                let idem = key.split_once(':').map(|(_, k)| k).unwrap_or("");
                let _ = state.tx.send(Some((
                    500,
                    json!({
                        "ok": false,
                        "request_id": crate::random_request_id(),
                        "idempotency_key": idem,
                        "cached": false,
                        "result": null,
                        "error": {
                            "code": "idempotency_expired",
                            "message": "execution generation expired; external outcome may require reconciliation",
                        },
                    }),
                )));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> IdempotencyStore {
        IdempotencyStore::new(IdempotencyConfig {
            ttl: Duration::from_secs(600),
            max_entries: 2,
            inflight_ttl: Duration::from_secs(600),
            waiter_timeout: Duration::from_millis(200),
        })
    }

    async fn execute(store: &IdempotencyStore, key: &str, hash: &str) -> ExecutionPermit {
        let Decision::Execute(permit) = store.begin("a", key, hash).await.expect("begin") else {
            panic!("expected execute");
        };
        permit
    }

    async fn expire(store: &IdempotencyStore, key: &str) {
        store
            .inner
            .lock()
            .await
            .inflight
            .get_mut(&IdempotencyStore::cache_key("a", key))
            .unwrap()
            .created = Instant::now() - store.config.inflight_ttl - Duration::from_secs(1);
    }

    #[tokio::test]
    async fn cache_und_replay() {
        let store = store();
        let permit = execute(&store, "k1", "h1").await;
        let body = json!({"ok": true, "result": {"x": 1}});
        assert!(store.settle(permit, 200, &body, true).await);

        match store.begin("a", "k1", "h1").await.expect("replay") {
            Decision::Cached(status, cached) => {
                assert_eq!(status, 200);
                assert_eq!(cached, body);
            }
            _ => panic!("erwartet Cached"),
        }
    }

    #[tokio::test]
    async fn anderer_payload_ist_konflikt() {
        let store = store();
        let permit = execute(&store, "k1", "h1").await;
        store.settle(permit, 200, &json!({"ok": true}), true).await;
        let err = match store.begin("a", "k1", "ANDERS").await {
            Err(e) => e,
            Ok(_) => panic!("Konflikt erwartet"),
        };
        assert!(err.contains("different payload"));
    }

    #[tokio::test]
    async fn pending_liefert_ergebnis_an_wartende() {
        let store = store();
        let permit = execute(&store, "k1", "h1").await;
        let Decision::Pending(mut rx) = store.begin("a", "k1", "h1").await.expect("zweiter") else {
            panic!("erwartet Pending");
        };
        store.settle(permit, 200, &json!({"ok": true}), true).await;
        rx.changed().await.expect("changed");
        let value = rx.borrow().clone().expect("ergebnis");
        assert_eq!(value.0, 200);
    }

    #[tokio::test]
    async fn definitive_client_rejection_can_retry() {
        let store = store();
        let permit = execute(&store, "k1", "h1").await;
        store
            .settle(permit, 400, &json!({"ok": false}), false)
            .await;
        // Nächster Versuch mit gleichem Key darf erneut ausführen
        assert!(matches!(
            store.begin("a", "k1", "h1").await.expect("retry"),
            Decision::Execute(_)
        ));
    }

    #[tokio::test]
    async fn max_entries_verdraengt_aeltesten() {
        let store = store();
        for (key, hash) in [("k1", "h1"), ("k2", "h2"), ("k3", "h3")] {
            let permit = execute(&store, key, hash).await;
            store.settle(permit, 200, &json!({"ok": true}), true).await;
        }
        // max_entries = 2 → k1 (ältester) ist verdrängt → Execute statt Cached
        assert!(matches!(
            store.begin("a", "k1", "h1").await.expect("again"),
            Decision::Execute(_)
        ));
    }

    #[tokio::test]
    async fn expired_generation_cannot_restart_or_complete_unrelated_waiters() {
        let store = store();
        let old = execute(&store, "k1", "same").await;
        let Decision::Pending(mut old_waiter) = store.begin("a", "k1", "same").await.unwrap()
        else { panic!("expected old pending"); };
        expire(&store, "k1").await;
        assert!(matches!(store.begin("a", "k1", "same").await.unwrap(), Decision::Uncertain));
        old_waiter.changed().await.unwrap();
        assert_eq!(old_waiter.borrow().as_ref().unwrap().0, 500);
        assert!(store.begin("a", "k1", "different").await.is_err());
        let active = execute(&store, "k2", "new").await;
        let Decision::Pending(mut waiter) = store.begin("a", "k2", "new").await.unwrap()
        else { panic!("expected unrelated pending"); };
        assert!(!store.settle(old, 200, &json!({"old":true}), true).await);
        assert!(!waiter.has_changed().unwrap());
        let body = json!({"new":true});
        assert!(store.settle(active, 200, &body, true).await);
        waiter.changed().await.unwrap();
        assert_eq!(waiter.borrow().as_ref().unwrap().1, body);
        assert!(matches!(store.begin("a", "k1", "same").await.unwrap(), Decision::Uncertain));
    }

    #[tokio::test]
    async fn uncertain_gateway_error_cannot_retry_or_evict() {
        let store = store();
        for key in ["k1", "k2"] {
            let permit = execute(&store, key, "h").await;
            assert!(store.settle(permit, 502, &json!({"error":"unknown"}), false).await);
            assert!(matches!(store.begin("a", key, "h").await.unwrap(), Decision::Uncertain));
        }
        assert!(matches!(store.begin("a", "k3", "h").await.unwrap(), Decision::Capacity));
        assert!(store.begin("a", "k1", "other").await.is_err());
        assert!(matches!(store.begin("a", "k1", "h").await.unwrap(), Decision::Uncertain));
    }

    #[tokio::test]
    async fn expired_without_replacement_and_foreign_permit_are_rejected() {
        let store = store();
        let old = execute(&store, "k1", "h").await;
        expire(&store, "k1").await;
        assert!(!store.settle(old, 200, &json!({"old":true}), true).await);
        assert!(matches!(store.begin("a", "k1", "h").await.unwrap(), Decision::Uncertain));
        let active = execute(&store, "k2", "h").await;
        let other = IdempotencyStore::new(store.config.clone());
        let foreign = execute(&other, "k2", "h").await;
        assert!(!store.settle(foreign, 200, &json!({"foreign":true}), true).await);
        assert!(store.settle(active, 200, &json!({"active":true}), true).await);
    }
}
