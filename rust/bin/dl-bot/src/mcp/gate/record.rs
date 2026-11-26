use dl_access_gate::{
    AuthorizeRequest, AuthorizeResponse, OutcomeRequest, Reason, ReceiptRequest,
    MAX_OUTCOME_DETAIL_CHARS, MAX_REDACTED_ARGS_BYTES,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, Semaphore},
    time::Instant,
};

const QUEUE: usize = 1024;
const SECRET_MARKERS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "key",
    "authorization",
    "cookie",
    "credential",
    "auth",
    "session",
    "bearer",
    "pass",
    "pwd",
    "otp",
    "jwt",
    "signature",
];

pub struct Decision {
    pub decision_id: String,
    pub request: AuthorizeRequest,
    pub user_id: Option<i64>,
    pub channel_id: Option<i64>,
    pub target_user_id: Option<i64>,
    pub target_role_id: Option<i64>,
    pub allowed: bool,
    pub reason: &'static str,
    pub shadow: bool,
    pub confirm_required: bool,
    pub place_ok: bool,
}

enum Entry {
    Refusal(Box<Decision>),
}

#[derive(Clone, Copy)]
pub struct Retention {
    pub purge_every: Duration,
    pub days: i32,
}

#[derive(Clone)]
pub struct Recorder {
    pool: sqlx::PgPool,
    queue: mpsc::Sender<Entry>,
    allow_slots: Arc<Semaphore>,
}

impl Recorder {
    pub fn start(pool: sqlx::PgPool) -> Self {
        let (queue, receiver) = mpsc::channel(QUEUE);
        tokio::spawn(write_loop(pool.clone(), receiver));
        Self {
            pool,
            queue,
            allow_slots: Arc::new(Semaphore::new(QUEUE)),
        }
    }

    pub async fn prepare(&self, decision: Decision, epoch: String, deadline: Instant) -> bool {
        let Ok(slot) = self.allow_slots.clone().try_acquire_owned() else {
            return false;
        };
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        let Ok(delta) = chrono::Duration::from_std(remaining) else {
            return false;
        };
        let Some(expires) = chrono::Utc::now().checked_add_signed(delta) else {
            return false;
        };
        let Some(binding) = request_binding(&decision.request) else {
            return false;
        };
        let pending = Pending {
            expires,
            binding,
            epoch,
            place_ok: decision.place_ok,
        };
        let (done, finished) = oneshot::channel();
        let pool = self.pool.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let inserted = insert_with_state(&pool, &decision, Some(&pending))
                .await
                .is_ok();
            let _ = done.send(inserted);
        });
        matches!(
            tokio::time::timeout_at(deadline, finished).await,
            Ok(Ok(true))
        ) && Instant::now() < deadline
    }

    pub async fn acknowledge(
        &self,
        receipt: &ReceiptRequest,
        epoch: &str,
        verdict: &super::Verdict,
    ) -> Option<AuthorizeResponse> {
        let binding = request_binding(&receipt.request)?;
        let mut tx = self.pool.begin().await.ok()?;
        let subjects: std::collections::BTreeSet<i64> = [
            receipt.request.user_id.as_deref(),
            receipt.request.target_user_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::parse::<i64>)
        .collect::<Result<_, _>>()
        .ok()?;
        for user in subjects {
            if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user)
                .await
                .ok()?
            {
                return None;
            }
        }
        let row: (bool, bool, bool) = sqlx::query_as(
            "UPDATE bot.access_gate_decisions SET delivery_state='acknowledged', allowed=true, reason='allowed', place_ok=proposed_place_ok
            WHERE decision_id=$1 AND caller=$2 AND receipt_binding=$3 AND receipt_epoch=$4
              AND delivery_state IN ('pending','acknowledged') AND receipt_until>clock_timestamp()
              AND confirm_required=$5 AND shadow=$6 AND proposed_place_ok=$7
            RETURNING confirm_required,shadow,place_ok")
            .bind(&receipt.decision_id).bind(&receipt.request.caller).bind(binding).bind(epoch)
            .bind(verdict.confirm_required).bind(verdict.shadow).bind(verdict.place_ok)
            .fetch_optional(&mut *tx).await.map_err(|error| {
                tracing::warn!(code=?error.as_database_error().and_then(|e|e.code()),"audit receipt database refusal");
            }).ok()??;
        tx.commit().await.ok()?;
        Some(AuthorizeResponse {
            decision_id: receipt.decision_id.clone(),
            allowed: true,
            reason: Reason::Allowed,
            confirm_required: row.0,
            shadow: row.1,
            place_ok: row.2,
        })
    }

    pub async fn pending_refusal(
        &self,
        receipt: &ReceiptRequest,
        reason: Reason,
    ) -> Option<AuthorizeResponse> {
        let binding = request_binding(&receipt.request)?;
        let (confirm_required,shadow):(bool,bool)=sqlx::query_as(
            "SELECT confirm_required,shadow FROM bot.access_gate_decisions WHERE decision_id=$1 AND caller=$2 AND receipt_binding=$3 AND delivery_state IN ('pending','acknowledged') AND receipt_until>clock_timestamp()")
            .bind(&receipt.decision_id).bind(&receipt.request.caller).bind(binding)
            .fetch_optional(&self.pool).await.ok()??;
        Some(AuthorizeResponse {
            decision_id: receipt.decision_id.clone(),
            allowed: false,
            reason,
            confirm_required,
            shadow,
            place_ok: false,
        })
    }

    pub async fn record_issued(&self, decision: &Decision) -> bool {
        insert(&self.pool, decision).await.is_ok()
    }

    pub fn refusal(&self, decision: Decision) {
        if self
            .queue
            .try_send(Entry::Refusal(Box::new(decision)))
            .is_err()
        {
            tracing::warn!("access gate refusal dropped, record queue full");
        }
    }

    pub async fn outcome(&self, outcome: OutcomeRequest) -> bool {
        matches!(attach(&self.pool, outcome).await, Ok(1))
    }
}

fn without_nul(text: &str) -> String {
    text.replace('\0', "")
}

fn redact(value: &Value) -> Option<Value> {
    Some(match value {
        Value::Object(map) => Value::Object(redact_map(map)?),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect::<Option<Vec<_>>>()?),
        Value::String(text) => Value::String(without_nul(text)),
        other => other.clone(),
    })
}

fn redact_map(map: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut result = Map::new();
    for (key, value) in map {
        let key = without_nul(key);
        let lowered = key.to_ascii_lowercase();
        let value = if SECRET_MARKERS.iter().any(|marker| lowered.contains(marker)) {
            json!("[redacted]")
        } else {
            redact(value)?
        };
        if result.insert(key, value).is_some() {
            return None;
        }
    }
    Some(result)
}

pub fn bounded(value: Option<&Map<String, Value>>) -> Option<Value> {
    let Some(redacted) = redact_map(value?) else {
        return Some(json!({"redacted":true,"reason":"key_collision"}));
    };
    let redacted = Value::Object(redacted);
    let bytes = redacted.to_string().len();
    if bytes > MAX_REDACTED_ARGS_BYTES {
        return Some(json!({"truncated":true,"bytes":bytes}));
    }
    Some(redacted)
}

pub fn bounded_detail(detail: Option<String>) -> Option<String> {
    detail
        .map(|text| {
            without_nul(&text)
                .chars()
                .take(MAX_OUTCOME_DETAIL_CHARS)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty())
}

async fn write_loop(pool: sqlx::PgPool, mut receiver: mpsc::Receiver<Entry>) {
    while let Some(entry) = receiver.recv().await {
        match entry {
            Entry::Refusal(decision) => {
                if let Err(error) = insert(&pool, &decision).await {
                    tracing::warn!(%error, "access gate refusal not recorded");
                }
            }
        }
    }
}

struct Pending {
    expires: chrono::DateTime<chrono::Utc>,
    binding: String,
    epoch: String,
    place_ok: bool,
}

fn request_binding(request: &AuthorizeRequest) -> Option<String> {
    Some(hex::encode(Sha256::digest(
        serde_json::to_vec(request).ok()?,
    )))
}

pub(super) async fn insert(pool: &sqlx::PgPool, decision: &Decision) -> sqlx::Result<()> {
    insert_with_state(pool, decision, None).await
}

async fn insert_with_state(
    pool: &sqlx::PgPool,
    decision: &Decision,
    pending: Option<&Pending>,
) -> sqlx::Result<()> {
    let request = &decision.request;
    let mut tx = pool.begin().await?;
    let subjects: std::collections::BTreeSet<i64> = [decision.user_id, decision.target_user_id]
        .into_iter()
        .flatten()
        .collect();
    for user in subjects {
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user).await? {
            return Err(sqlx::Error::Protocol("audit subject opted out".into()));
        }
    }
    sqlx::query(
        "INSERT INTO bot.access_gate_decisions (decision_id, caller, origin, user_id, channel_id, dm, capability, class, internal, target_user_id, target_role_id, args_hash, args_redacted, allowed, reason, shadow, confirm_required, place_ok, delivery_state, receipt_until, receipt_binding, receipt_epoch, proposed_place_ok) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)",
    )
    .bind(&decision.decision_id)
    .bind(&request.caller)
    .bind(request.origin.as_str())
    .bind(decision.user_id)
    .bind(decision.channel_id)
    .bind(request.dm)
    .bind(&request.capability)
    .bind(request.class.as_str())
    .bind(request.internal)
    .bind(decision.target_user_id)
    .bind(decision.target_role_id)
    .bind(&request.args_hash)
    .bind(bounded(request.args_redacted.as_ref()))
    .bind(pending.is_none() && decision.allowed)
    .bind(if pending.is_some() { "record_unavailable" } else { decision.reason })
    .bind(decision.shadow)
    .bind(decision.confirm_required)
    .bind(pending.is_none() && decision.place_ok)
    .bind(if pending.is_some() { "pending" } else if decision.allowed { "authority_issued" } else { "refused" })
    .bind(pending.map(|p| p.expires))
    .bind(pending.map(|p| &p.binding))
    .bind(pending.map(|p| &p.epoch))
    .bind(pending.map(|p| p.place_ok))
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

async fn attach(pool: &sqlx::PgPool, outcome: OutcomeRequest) -> sqlx::Result<u64> {
    sqlx::query(
        "UPDATE bot.access_gate_decisions SET outcome = $3, outcome_detail = $4, outcome_at = coalesce(outcome_at, now()) WHERE decision_id = $1 AND caller = $2 AND delivery_state='acknowledged' AND (outcome IS NULL OR (outcome = $3 AND outcome_detail IS NOT DISTINCT FROM $4))",
    )
    .bind(&outcome.decision_id)
    .bind(&outcome.caller)
    .bind(outcome.status.as_str())
    .bind(bounded_detail(outcome.detail))
    .execute(pool)
    .await
    .map(|done| done.rows_affected())
}

pub async fn purge_loop(pool: sqlx::PgPool, retention: Retention) {
    let mut ticker = tokio::time::interval(retention.purge_every);
    loop {
        ticker.tick().await;
        let result = sqlx::query(
            "DELETE FROM bot.access_gate_decisions WHERE decided_at < now() - make_interval(days => $1)",
        )
        .bind(retention.days)
        .execute(&pool)
        .await;
        match result {
            Ok(done) if done.rows_affected() > 0 => {
                tracing::info!(rows = done.rows_affected(), "access gate decisions purged")
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "access gate purge failed"),
        }
    }
}
