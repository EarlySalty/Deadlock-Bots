use dl_access_gate::{
    AuthorizeRequest, AuthorizeResponse, OutcomeRequest, Reason, ReceiptRequest,
    MAX_OUTCOME_DETAIL_CHARS,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, Semaphore},
    time::Instant,
};

// A process-local admission ceiling, not a durability or throughput promise.
const QUEUE: usize = 1024;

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
    audit_slots: Arc<Semaphore>,
}

impl Recorder {
    pub fn start(pool: sqlx::PgPool) -> Self {
        let (queue, receiver) = mpsc::channel(QUEUE);
        tokio::spawn(write_loop(pool.clone(), receiver));
        Self {
            pool,
            queue,
            audit_slots: Arc::new(Semaphore::new(QUEUE)),
        }
    }

    pub async fn prepare(&self, mut decision: Decision, epoch: String, deadline: Instant) -> bool {
        let Ok(slot) = self.audit_slots.clone().try_acquire_owned() else {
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
        // The exact request digest was computed before discarding opaque arguments.
        if decision.request.args_redacted.is_some() {
            decision.request.args_redacted = Some(Map::new());
        }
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
        let _slot = self.audit_slots.try_acquire().ok()?;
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
        let _slot = self.audit_slots.try_acquire().ok()?;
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
        let Ok(_slot) = self.audit_slots.try_acquire() else {
            return false;
        };
        insert(&self.pool, decision).await.is_ok()
    }

    pub fn refusal(&self, mut decision: Decision) -> bool {
        if decision.request.args_redacted.is_some() {
            decision.request.args_redacted = Some(Map::new());
        }
        // The refusal itself remains a refusal even when recording is unavailable.
        match self.queue.try_send(Entry::Refusal(Box::new(decision))) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!("access gate refusal not queued, record queue full");
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                tracing::warn!("access gate refusal not queued, record writer closed");
                false
            }
        }
    }

    pub async fn outcome(&self, outcome: OutcomeRequest) -> bool {
        let Ok(_slot) = self.audit_slots.try_acquire() else {
            return false;
        };
        matches!(attach(&self.pool, outcome).await, Ok(1))
    }
}

fn without_nul(text: &str) -> String {
    text.replace('\0', "")
}

// Arbitrary caller JSON may contain third-party identities in any key/value.
// No allowlist can be inferred from secret-looking keys. Persist presence only.
pub fn bounded(value: Option<&Map<String, Value>>) -> Option<Value> {
    value.map(|_| json!({"withheld": true}))
}

// Preserve the prior bounded-detail equality semantics without persisting raw
// free text. This commitment is not anonymous data or proof of execution.
pub fn bounded_detail(detail: Option<String>) -> Option<String> {
    let normalized = without_nul(&detail?)
        .chars()
        .take(MAX_OUTCOME_DETAIL_CHARS)
        .collect::<String>();
    if normalized.is_empty() {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"access-gate-outcome-v1\0");
    hash.update(normalized.as_bytes());
    Some(format!("sha256:{}", hex::encode(hash.finalize())))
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
    let mut tx = pool.begin().await?;
    let Some((user_id, target_user_id)): Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT user_id,target_user_id FROM bot.access_gate_decisions WHERE decision_id=$1 AND caller=$2 AND delivery_state='acknowledged'",
    )
    .bind(&outcome.decision_id)
    .bind(&outcome.caller)
    .fetch_optional(&mut *tx)
    .await? else {
        return Ok(0);
    };
    // Match the lock order of insertion, receipt promotion and subject erasure.
    // Do not take the decision-row lock before the privacy locks.
    let subjects: std::collections::BTreeSet<i64> =
        [user_id, target_user_id].into_iter().flatten().collect();
    for user in subjects {
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user).await? {
            return Ok(0);
        }
    }
    let done = sqlx::query(
        "UPDATE bot.access_gate_decisions SET outcome = $3, outcome_detail = $4, outcome_at = coalesce(outcome_at, now()) WHERE decision_id = $1 AND caller = $2 AND delivery_state='acknowledged' AND (outcome IS NULL OR (outcome = $3 AND outcome_detail IS NOT DISTINCT FROM $4)) AND user_id IS NOT DISTINCT FROM $5 AND target_user_id IS NOT DISTINCT FROM $6",
    )
    .bind(&outcome.decision_id)
    .bind(&outcome.caller)
    .bind(outcome.status.as_str())
    .bind(bounded_detail(outcome.detail))
    .bind(user_id)
    .bind(target_user_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(done.rows_affected())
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

#[cfg(test)]
mod capacity_tests {
    use super::*;
    use dl_access_gate::{ActionClass, Origin, OutcomeStatus};

    fn decision(id: usize, allowed: bool) -> Decision {
        Decision {
            decision_id: format!("{id:032x}"),
            request: AuthorizeRequest {
                caller: "brain".into(),
                origin: Origin::None,
                user_id: None,
                channel_id: None,
                dm: false,
                capability: "knowledge.public.read".into(),
                class: ActionClass::Read,
                internal: false,
                target_user_id: None,
                target_role_id: None,
                args_hash: "0".repeat(64),
                args_redacted: None,
            },
            user_id: None,
            channel_id: None,
            target_user_id: None,
            target_role_id: None,
            allowed,
            reason: if allowed { "allowed" } else { "missing_right" },
            shadow: false,
            confirm_required: false,
            place_ok: false,
        }
    }

    #[tokio::test]
    async fn full_refusal_queue_and_shared_audit_capacity() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("throwaway test DB");
        let recorder = Recorder::start(db.pool().clone());
        let mut lock = db.pool().begin().await.expect("table lock transaction");
        sqlx::query("LOCK TABLE bot.access_gate_decisions IN SHARE MODE")
            .execute(&mut *lock)
            .await
            .expect("block audit writes");
        // One refusal in the worker, exactly QUEUE waiting behind it.
        assert!(recorder.refusal(decision(1, false)));
        tokio::time::timeout(Duration::from_secs(5), async {
            while recorder.queue.capacity() != QUEUE {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("worker takes first refusal");
        for id in 2..=QUEUE + 1 {
            assert!(recorder.refusal(decision(id, false)));
        }
        assert_eq!(recorder.queue.capacity(), 0);
        assert!(!recorder.refusal(decision(QUEUE + 2, false)));

        // All synchronous audit paths must refuse before obtaining a DB connection.
        let held = recorder
            .audit_slots
            .try_acquire_many(QUEUE as u32)
            .expect("occupy entire shared audit admission budget");
        let next = QUEUE + 3;
        let issued = decision(next, true);
        let receipt = ReceiptRequest {
            decision_id: issued.decision_id.clone(),
            request: issued.request.clone(),
        };
        let verdict = super::super::Verdict {
            reason: Reason::Allowed,
            shadow: false,
            confirm_required: false,
            place_ok: false,
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            assert!(
                !recorder
                    .prepare(
                        decision(next + 1, true),
                        "epoch".into(),
                        Instant::now() + Duration::from_secs(5)
                    )
                    .await
            );
            assert!(!recorder.record_issued(&issued).await);
            assert!(recorder
                .acknowledge(&receipt, "epoch", &verdict)
                .await
                .is_none());
            assert!(recorder
                .pending_refusal(&receipt, Reason::RecordUnavailable)
                .await
                .is_none());
            assert!(
                !recorder
                    .outcome(OutcomeRequest {
                        decision_id: issued.decision_id.clone(),
                        caller: "brain".into(),
                        status: OutcomeStatus::Ok,
                        detail: None,
                    })
                    .await
            );
        })
        .await
        .expect("capacity refusal must not wait for DB");
        drop(held);
        lock.commit().await.expect("release table lock");
        assert!(recorder.record_issued(&issued).await);
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM bot.access_gate_decisions WHERE delivery_state='refused' AND NOT allowed",
                ).fetch_one(db.pool()).await.expect("read drained records");
                if count == (QUEUE + 1) as i64 { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("all admitted refusals drained");
        let absent: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bot.access_gate_decisions WHERE decision_id IN ($1,$2)",
        )
        .bind(format!("{:032x}", QUEUE + 2))
        .bind(format!("{:032x}", next + 1))
        .fetch_one(db.pool())
        .await
        .expect("check overflow IDs");
        assert_eq!(absent, 0);
        drop(recorder);
    }

    // This child is deliberately killed by its parent test. It cannot select a
    // production database, and does not create, drop or migrate any database.
    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "subprocess fixture; parent supplies an isolated database"]
    async fn audit_crash_child() {
        use std::str::FromStr;
        assert_eq!(
            std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
            Ok("throwaway-only")
        );
        let name = std::env::var("A20_AUDIT_CRASH_DB").expect("parent database");
        let parent = std::env::var("A20_AUDIT_CRASH_PARENT").expect("parent pid");
        assert!(parent.parse::<u32>().is_ok());
        assert!(name.starts_with(&format!("dlcentral_test_{parent}_")));
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        let dsn = std::env::var("TB_TEST_DATABASE_URL").expect("throwaway DSN");
        let options = sqlx::postgres::PgConnectOptions::from_str(&dsn).expect("test DSN");
        assert_eq!(options.get_host(), "127.0.0.1");
        assert!((40000..=65535).contains(&options.get_port()));
        assert_eq!(options.get_database(), Some("deadlock_test"));
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(
                options
                    .database(&name)
                    .application_name("a20-audit-crash-child"),
            )
            .await
            .expect("child connects to parent test DB");
        let recorder = Recorder::start(pool);
        let epoch = "a".repeat(32);
        let phase = std::env::var("A20_AUDIT_CRASH_PHASE").expect("parent phase");
        match phase.as_str() {
            "blocked" | "pending" => {
                let id = if phase == "blocked" { 1 } else { 2 };
                assert!(
                    recorder
                        .prepare(
                            decision(id, true),
                            epoch,
                            Instant::now() + Duration::from_secs(90)
                        )
                        .await
                );
            }
            "acknowledged" => {
                let issued = decision(2, true);
                let receipt = ReceiptRequest {
                    decision_id: issued.decision_id,
                    request: issued.request,
                };
                let verdict = super::super::Verdict {
                    reason: Reason::Allowed,
                    shadow: false,
                    confirm_required: false,
                    place_ok: false,
                };
                assert!(recorder
                    .acknowledge(&receipt, &epoch, &verdict)
                    .await
                    .is_some());
            }
            _ => panic!("unknown subprocess phase"),
        }
        // No response or outcome is produced. Parent observes the committed
        // database state and sends SIGKILL, not cooperative cancellation.
        std::future::pending::<()>().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn audit_sigkill_before_and_after_commit_recovers_only_exact_receipt() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(
            std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
            Ok("throwaway-only")
        );
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("throwaway test DB");
        let name: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(db.pool())
            .await
            .expect("isolated name");
        let parent = std::process::id().to_string();
        assert!(name.starts_with(&format!("dlcentral_test_{parent}_")));
        let spawn = |phase: &str| {
            let mut cmd =
                tokio::process::Command::new(std::env::current_exe().expect("test binary"));
            cmd.args([
                "--exact",
                "mcp::gate::record::capacity_tests::audit_crash_child",
                "--ignored",
                "--nocapture",
            ])
            .env("A20_AUDIT_CRASH_DB", &name)
            .env("A20_AUDIT_CRASH_PARENT", &parent)
            .env("A20_AUDIT_CRASH_PHASE", phase)
            .kill_on_drop(true);
            cmd.spawn().expect("spawn exact test child")
        };
        async fn kill(mut child: tokio::process::Child) {
            child.start_kill().expect("send SIGKILL");
            let status = child.wait().await.expect("reap child");
            assert_eq!(status.signal(), Some(9));
        }
        let mut lock = db.pool().begin().await.expect("lock transaction");
        sqlx::query("LOCK TABLE bot.access_gate_decisions IN SHARE MODE")
            .execute(&mut *lock)
            .await
            .expect("block child insert");
        let child = spawn("blocked");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE application_name='a20-audit-crash-child' AND datname=current_database() AND wait_event_type='Lock' AND query LIKE 'INSERT INTO bot.access_gate_decisions%')"
                ).fetch_one(db.pool()).await.expect("observe actual blocked audit insert");
                if blocked { break; }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("child entered critical write");
        kill(child).await;
        lock.commit().await.expect("release insert lock");
        let epoch = "a".repeat(32);
        let recorder = Recorder::start(db.pool().clone());
        let blocked_id = decision(1, true).decision_id;
        let false_allow: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM bot.access_gate_decisions WHERE decision_id=$1 AND (allowed OR delivery_state <> 'pending'))"
        ).bind(&blocked_id).fetch_one(db.pool()).await.expect("no false allow");
        assert!(!false_allow);
        let child = spawn("pending");
        let id = decision(2, true).decision_id;
        async fn await_state(pool: &sqlx::PgPool, id: &str, expected: &str) {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let state: Option<(String,bool,bool)> = sqlx::query_as(
                        "SELECT delivery_state,allowed,outcome IS NULL FROM bot.access_gate_decisions WHERE decision_id=$1"
                    ).bind(id).fetch_optional(pool).await.expect("read committed audit");
                    if let Some((state, allowed, no_outcome)) = state {
                        assert!(no_outcome);
                        if state == expected {
                            assert_eq!(allowed, expected == "acknowledged");
                            break;
                        }
                        assert_eq!(state, "pending");
                        assert!(!allowed);
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.expect("observe exact persisted state");
        }
        await_state(db.pool(), &id, "pending").await;
        kill(child).await;
        // A restart cannot promote a pending row without the matching receipt.
        let verdict = super::super::Verdict {
            reason: Reason::Allowed,
            shadow: false,
            confirm_required: false,
            place_ok: false,
        };
        let mut receipt = ReceiptRequest {
            decision_id: id.clone(),
            request: decision(2, true).request,
        };
        receipt.request.args_hash = "f".repeat(64);
        assert!(recorder
            .acknowledge(&receipt, &epoch, &verdict)
            .await
            .is_none());
        receipt.request.args_hash = "0".repeat(64);
        assert!(recorder
            .acknowledge(&receipt, &"b".repeat(32), &verdict)
            .await
            .is_none());
        assert!(
            !recorder
                .outcome(OutcomeRequest {
                    decision_id: id.clone(),
                    caller: "brain".into(),
                    status: OutcomeStatus::Ok,
                    detail: None,
                })
                .await
        );
        await_state(db.pool(), &id, "pending").await;
        let child = spawn("acknowledged");
        await_state(db.pool(), &id, "acknowledged").await;
        kill(child).await;
        // Acknowledged is not an outcome or proof the final answer arrived.
        // A fresh recorder can recover the same exact receipt, not a different request.
        let restarted = Recorder::start(db.pool().clone());
        receipt.request.args_hash = "f".repeat(64);
        assert!(restarted
            .acknowledge(&receipt, &epoch, &verdict)
            .await
            .is_none());
        receipt.request.args_hash = "0".repeat(64);
        assert!(restarted
            .acknowledge(&receipt, &epoch, &verdict)
            .await
            .is_some());
        await_state(db.pool(), &id, "acknowledged").await;
    }

    // Relay the real PostgreSQL protocol without inspecting credentials. The
    // only dropped message is CommandComplete for a successful COMMIT.
    async fn drop_commit_reply(pool: &sqlx::PgPool) -> (sqlx::PgPool, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let options = pool.connect_options();
        assert_eq!(
            std::env::var("TURNIER_TEST_DB_CONFIRM").as_deref(),
            Ok("throwaway-only")
        );
        assert_eq!(options.get_host(), "127.0.0.1");
        assert!((40000..=65535).contains(&options.get_port()));
        assert!(options.get_database().is_some_and(
            |name| name.starts_with(&format!("dlcentral_test_{}_", std::process::id()))
        ));
        let upstream = ("127.0.0.1", options.get_port());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("relay listener");
        let port = listener.local_addr().expect("relay address").port();
        let relay = tokio::spawn(async move {
            let (client, _) = listener.accept().await.expect("audit connects");
            let server = tokio::net::TcpStream::connect(upstream)
                .await
                .expect("isolated PG server");
            let (mut client_read, mut client_write) = client.into_split();
            let (mut server_read, mut server_write) = server.into_split();
            let forward = async {
                tokio::io::copy(&mut client_read, &mut server_write)
                    .await
                    .expect("forward client");
            };
            let intercept = async {
                loop {
                    let tag = server_read.read_u8().await.expect("PG message tag");
                    let size = server_read.read_u32().await.expect("PG message length");
                    assert!((4..=1024 * 1024).contains(&size));
                    let mut bytes = vec![0; (size - 4) as usize];
                    server_read
                        .read_exact(&mut bytes)
                        .await
                        .expect("PG message body");
                    if tag == b'C' && bytes == b"COMMIT\0" {
                        // Actual server COMMIT completed; never forward its result.
                        return;
                    }
                    client_write.write_u8(tag).await.expect("forward tag");
                    client_write.write_u32(size).await.expect("forward size");
                    client_write.write_all(&bytes).await.expect("forward body");
                }
            };
            tokio::select! {
                () = intercept => {},
                () = forward => panic!("connection closed before COMMIT response"),
            }
        });
        let relay_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(
                (*options)
                    .clone()
                    .port(port)
                    .ssl_mode(sqlx::postgres::PgSslMode::Disable),
            );
        (relay_pool, relay)
    }

    #[tokio::test]
    async fn audit_real_tcp_commit_reply_loss_and_exact_recovery() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("throwaway DB");
        let epoch = "a".repeat(32);
        let (pool, relay) = drop_commit_reply(db.pool()).await;
        let recorder = Recorder::start(pool);
        assert!(
            !recorder
                .prepare(
                    decision(1, true),
                    epoch.clone(),
                    Instant::now() + Duration::from_secs(10)
                )
                .await
        );
        tokio::time::timeout(Duration::from_secs(5), relay)
            .await
            .expect("relay observed real COMMIT")
            .expect("relay completed");
        let id = decision(1, true).decision_id;
        let state: (String, bool, bool) = sqlx::query_as(
            "SELECT delivery_state,allowed,outcome IS NULL FROM bot.access_gate_decisions WHERE decision_id=$1"
        ).bind(&id).fetch_one(db.pool()).await.expect("committed row after lost reply");
        assert_eq!(state, ("pending".into(), false, true));

        // New connection, matching receipt. Lose the actual commit result again.
        let (pool, relay) = drop_commit_reply(db.pool()).await;
        let recorder = Recorder::start(pool);
        let receipt = ReceiptRequest {
            decision_id: id.clone(),
            request: decision(1, true).request,
        };
        let verdict = super::super::Verdict {
            reason: Reason::Allowed,
            shadow: false,
            confirm_required: false,
            place_ok: false,
        };
        assert!(recorder
            .acknowledge(&receipt, &epoch, &verdict)
            .await
            .is_none());
        tokio::time::timeout(Duration::from_secs(5), relay)
            .await
            .expect("relay observed real receipt COMMIT")
            .expect("relay completed");
        let state: (String, bool, bool) = sqlx::query_as(
            "SELECT delivery_state,allowed,outcome IS NULL FROM bot.access_gate_decisions WHERE decision_id=$1"
        ).bind(&id).fetch_one(db.pool()).await.expect("committed receipt after lost reply");
        assert_eq!(state, ("acknowledged".into(), true, true));

        let recorder = Recorder::start(db.pool().clone());
        let mut changed = receipt.clone();
        changed.request.args_hash = "f".repeat(64);
        assert!(recorder
            .acknowledge(&changed, &epoch, &verdict)
            .await
            .is_none());
        assert!(recorder
            .acknowledge(&receipt, &"b".repeat(32), &verdict)
            .await
            .is_none());
        assert!(recorder
            .acknowledge(&receipt, &epoch, &verdict)
            .await
            .is_some());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot.access_gate_decisions")
            .fetch_one(db.pool())
            .await
            .expect("one durable decision");
        assert_eq!(count, 1);
    }
}
