//! Durable external-effect admission for Broker mutations.
//! A committed STARTED row precedes the external call. An abandoned STARTED
//! row remains unknown forever until an explicitly authorized reconciliation
//! contract exists. No lease takeover, raw payload or bearer URL persistence.
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

pub(crate) struct EffectJournal {
    pub(crate) pool: PgPool,
}

pub(crate) struct EffectPermit {
    action: String,
    key_hash: String,
    payload_hash: String,
}

pub(crate) enum Admission {
    Execute(EffectPermit),
    Confirmed,
    Unknown,
    Conflict,
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl EffectJournal {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(crate) async fn begin(&self, action: &str, operation_key: &str, payload_hash: &str)
        -> Result<Admission, sqlx::Error>
    {
        let key_hash = digest(operation_key.as_bytes());
        // Autocommit on the pool: do not hand out execution authority before
        // the durable write has completed. An uncertain DB result is a denial.
        let inserted = sqlx::query(
            "INSERT INTO bot.broker_effect_receipts(action,operation_key_hash,payload_hash,state)
             VALUES($1,$2,$3,'started') ON CONFLICT(action,operation_key_hash) DO NOTHING"
        ).bind(action).bind(&key_hash).bind(payload_hash)
            .execute(&self.pool).await?.rows_affected();
        if inserted == 1 {
            return Ok(Admission::Execute(EffectPermit {
                action: action.to_owned(), key_hash, payload_hash: payload_hash.to_owned(),
            }));
        }
        let (stored_hash, state): (String, String) = sqlx::query_as(
            "SELECT payload_hash,state FROM bot.broker_effect_receipts WHERE action=$1 AND operation_key_hash=$2"
        ).bind(action).bind(&key_hash).fetch_one(&self.pool).await?;
        if stored_hash != payload_hash {
            return Ok(Admission::Conflict);
        }
        Ok(if state == "confirmed" { Admission::Confirmed } else { Admission::Unknown })
    }

    /// Read-only reconciliation: no mutation, raw result, or operation enumeration.
    /// A legacy success without an actual positive message ID is still unknown.
    pub(crate) async fn message_receipt(&self, operation_key: &str, payload_hash: &str)
        -> Result<&'static str, sqlx::Error>
    {
        let row: Option<(String,String,Option<i64>)> = sqlx::query_as(
            "SELECT payload_hash,state,confirmed_message_id FROM bot.broker_effect_receipts
             WHERE action='discord.send_message' AND operation_key_hash=$1"
        ).bind(digest(operation_key.as_bytes())).fetch_optional(&self.pool).await?;
        Ok(match row {
            Some((hash,state,Some(id))) if hash == payload_hash && state == "confirmed" && id > 0 => "confirmed",
            Some((hash,_,_)) if hash == payload_hash => "unknown",
            // Deliberately do not distinguish wrong payload from absence.
            _ => "not_confirmed",
        })
    }

    pub(crate) async fn settle(&self, permit: EffectPermit, status: u16, body: &Value)
        -> Result<bool, sqlx::Error>
    {
        // A generic HTTP error does not prove that the side effect did not run.
        let message_id = if permit.action == "discord.send_message" {
            body.pointer("/result/message_id").and_then(Value::as_i64).filter(|id| *id > 0)
        } else { None };
        let confirmed = (200..300).contains(&status) && body["ok"].as_bool() == Some(true)
            && (permit.action != "discord.send_message" || message_id.is_some());
        let message_id = if confirmed { message_id } else { None };
        let state = if confirmed { "confirmed" } else { "unknown" };
        let response_hash = digest(body.to_string().as_bytes());
        let affected = sqlx::query(
            "UPDATE bot.broker_effect_receipts
             SET state=$4,settled_at=statement_timestamp(),response_status=$5,response_hash=$6,confirmed_message_id=$7
             WHERE action=$1 AND operation_key_hash=$2 AND payload_hash=$3 AND state='started'"
        ).bind(permit.action).bind(permit.key_hash).bind(permit.payload_hash)
            .bind(state).bind(i32::from(status)).bind(response_hash).bind(message_id)
            .execute(&self.pool).await?.rows_affected();
        Ok(affected == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn agent18_f16_message_receipt_requires_exact_positive_id() {
        let db=dl_central_db::testing::test_pool().await.unwrap();
        let journal=EffectJournal::new(db.pool().clone());
        let h=digest(b"channel and content");
        let other=digest(b"other channel");
        assert_eq!(journal.message_receipt("key",&h).await.unwrap(),"not_confirmed");
        let Admission::Execute(p)=journal.begin("discord.send_message","key",&h).await.unwrap() else { panic!("admit"); };
        assert_eq!(journal.message_receipt("key",&h).await.unwrap(),"unknown");
        assert!(journal.settle(p,200,&json!({"ok":true,"result":{"message_id":123}})).await.unwrap());
        assert_eq!(journal.message_receipt("key",&h).await.unwrap(),"confirmed");
        assert_eq!(journal.message_receipt("key",&other).await.unwrap(),"not_confirmed");
        let Admission::Execute(p)=journal.begin("discord.send_message","no-id",&h).await.unwrap() else { panic!("admit"); };
        assert!(journal.settle(p,200,&json!({"ok":true})).await.unwrap());
        assert_eq!(journal.message_receipt("no-id",&h).await.unwrap(),"unknown");
    }

    #[tokio::test]
    async fn agent18_runtime_durable_effect_denies_replay_conflict_and_unavailable_db() {
        let db = dl_central_db::testing::test_pool().await.expect("authorized throwaway database");
        let pool = db.pool().clone();
        let journal = EffectJournal::new(pool.clone());
        let h = digest(b"recipient A");
        let other = digest(b"recipient B");
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let first = crate::run_durable_effect(&journal, "req-a", "discord.send_message", "key-a", &h, || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (200, json!({"ok":true,"result":{"message_id":123}}))
        }).await;
        assert_eq!(first.status().as_u16(), 200);
        let restarted = EffectJournal::new(pool.clone());
        for hash in [&h, &other] {
            let response = crate::run_durable_effect(&restarted, "req-b", "discord.send_message", "key-a", hash, || async {
                panic!("a replay or conflict must not reach the effect closure");
            }).await;
            assert_eq!(response.status().as_u16(), 409);
        }
        let failed = crate::run_durable_effect(&journal, "req-c", "discord.send_message", "key-b", &h, || async {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            (502, json!({"ok":false}))
        }).await;
        assert_eq!(failed.status().as_u16(), 502);
        let unknown = crate::run_durable_effect(&restarted, "req-d", "discord.send_message", "key-b", &h, || async {
            panic!("an uncertain outcome must not be repeated");
        }).await;
        assert_eq!(unknown.status().as_u16(), 409);
        pool.close().await;
        let unavailable = crate::run_durable_effect(&restarted, "req-e", "discord.send_message", "key-c", &h, || async {
            panic!("missing journal must not allow an effect");
        }).await;
        assert_eq!(unavailable.status().as_u16(), 503);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn agent18_durable_effect_restart_race_and_binding() {
        let db = dl_central_db::testing::test_pool().await.expect("authorized throwaway database");
        let pool = db.pool().clone();
        let a = EffectJournal::new(pool.clone());
        let b = EffectJournal::new(pool.clone());
        let h = digest(b"recipient A and exact payload");
        let other = digest(b"recipient B");
        let (first, second) = tokio::join!(a.begin("discord.send_message", "operation-a", &h),
            b.begin("discord.send_message", "operation-a", &h));
        let permit = match (first.unwrap(), second.unwrap()) {
            (Admission::Execute(p), Admission::Unknown) | (Admission::Unknown, Admission::Execute(p)) => p,
            _ => panic!("only one committed admission"),
        };
        drop(a);
        drop(b);
        // A fresh process/store cannot take over an abandoned operation.
        let fresh = EffectJournal::new(pool.clone());
        assert!(matches!(fresh.begin("discord.send_message","operation-a",&h).await.unwrap(), Admission::Unknown));
        assert!(matches!(fresh.begin("discord.send_message","operation-a",&other).await.unwrap(), Admission::Conflict));
        // Only a matching in-flight receipt can settle.
        assert!(fresh.settle(permit, 200, &json!({"ok":true,"result":{"message_id":123,"invite_url":"synthetic secret"}})).await.unwrap());
        assert!(matches!(fresh.begin("discord.send_message","operation-a",&h).await.unwrap(), Admission::Confirmed));
        let state: (String,String) = sqlx::query_as("SELECT state,response_hash FROM bot.broker_effect_receipts WHERE action=$1 AND operation_key_hash=$2")
            .bind("discord.send_message").bind(digest(b"operation-a")).fetch_one(&pool).await.unwrap();
        assert_eq!(state.0, "confirmed");
        assert_eq!(state.1.len(), 64);
        let Admission::Execute(p) = fresh.begin("discord.send_message","operation-b",&h).await.unwrap() else { panic!("new operation"); };
        assert!(fresh.settle(p, 502, &json!({"ok":false})).await.unwrap());
        let restarted = EffectJournal::new(pool.clone());
        assert!(matches!(restarted.begin("discord.send_message","operation-b",&h).await.unwrap(), Admission::Unknown));
        let Admission::Execute(p) = restarted.begin("discord.send_message","operation-c",&h).await.unwrap() else { panic!("new operation"); };
        drop(p); // simulate cancellation after admission, no settled receipt
        assert!(matches!(fresh.begin("discord.send_message","operation-c",&h).await.unwrap(), Admission::Unknown));
    }
}
