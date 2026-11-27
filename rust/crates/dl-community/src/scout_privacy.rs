//! Geordnete Datenschutzaufträge für die neuen Twitch-Scoutkopien.
//! UUID und Epoche bleiben bei Fehlern unverändert. Der bestehende Bridgeclient
//! liefert die Aufträge; der flüchtige HTTP-Zustand entscheidet keinen Erfolg.

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{Acquire, PgPool, Postgres, Transaction};
#[cfg(all(test, feature = "testing"))]
use std::sync::Arc;

use dl_bridges::twitch::TwitchApiClient;
use dl_community_clips::{
    contract::Error as ReplayError,
    rights::restore::{
        scout_journal::{self, ScoutEvent, SealingKeys},
        Entry, ReplayConsumer, Stream,
    },
};

#[path = "delta_privacy_receipt_keys.rs"]
mod receipt_keys;
pub use receipt_keys::ReceiptKeys;

const SUBJECT_SQL: &str = "scout-community:discord-privacy:v1:";

/// Aufruf ausschließlich unter dem Nutzerlock der lokalen Privacytransaktion.
pub async fn enqueue(
    tx: &mut Transaction<'_, Postgres>,
    discord_id: i64,
    action: &str,
) -> Result<(), sqlx::Error> {
    // Mit belegter Consentgrenze erzeugt derselbe Wunsch keine neue Epoche.
    let same_action: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community.scout_privacy_epochs
          WHERE subject_hash = sha256(convert_to($1 || $2::text, 'UTF8')) AND action = $3
            AND ($3 <> 'consent' OR activity_since IS NOT NULL))",
    )
    .bind(SUBJECT_SQL)
    .bind(discord_id)
    .bind(action)
    .fetch_one(&mut **tx)
    .await?;
    if same_action {
        return Ok(());
    }
    let (epoch, activity_since): (i64, Option<DateTime<Utc>>) = sqlx::query_as(
        "INSERT INTO community.scout_privacy_epochs(subject_hash, epoch, action, activity_since)
         VALUES (sha256(convert_to($1 || $2::text, 'UTF8')), 1, $3,
                 CASE WHEN $3 = 'consent' THEN clock_timestamp() ELSE NULL END)
         ON CONFLICT(subject_hash) DO UPDATE SET epoch = community.scout_privacy_epochs.epoch + 1,
            action = EXCLUDED.action, activity_since = EXCLUDED.activity_since
         RETURNING epoch, activity_since",
    )
    .bind(SUBJECT_SQL)
    .bind(discord_id)
    .bind(action)
    .fetch_one(&mut **tx)
    .await?;
    let operation_id: String = sqlx::query_scalar(
        "INSERT INTO community.scout_privacy_outbox(operation_id, discord_id, epoch, action, activity_since)
         VALUES (gen_random_uuid()::text, $1, $2, $3, $4) RETURNING operation_id",
    ).bind(discord_id).bind(epoch).bind(action).bind(activity_since).fetch_one(&mut **tx).await?;
    scout_journal::stage(
        tx,
        &ScoutEvent::Request {
            operation_id,
            discord_id,
            epoch,
            action: action.into(),
            activity_since,
        },
    )
    .await
    .map_err(|_| sqlx::Error::Protocol("Scout journal staging unavailable".into()))?;
    Ok(())
}

pub async fn current_epoch(
    tx: &mut Transaction<'_, Postgres>,
    discord_id: i64,
) -> Result<i64, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT epoch FROM community.scout_privacy_epochs
          WHERE subject_hash = sha256(convert_to($1 || $2::text, 'UTF8'))",
    )
    .bind(SUBJECT_SQL)
    .bind(discord_id)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or(0))
}

/// A v2 ACK is accepted only if every field is bound to the stored request.
fn validate_ack(
    response: &Value,
    discord_id: i64,
    operation_id: &str,
    epoch: i64,
    action: &str,
    activity_since: Option<DateTime<Utc>>,
) -> Result<(), String> {
    let response_since = match response.get("activity_since") {
        Some(Value::Null) => None,
        Some(Value::String(value)) => Some(
            DateTime::parse_from_rfc3339(value)
                .map_err(|_| "Scout-Privacyantwort mit ungültiger Einwilligungsgrenze")?
                .with_timezone(&Utc),
        ),
        _ => return Err("Scout-Privacyantwort ohne gültige Einwilligungsgrenze".into()),
    };
    let bound = response["ack_version"].as_u64() == Some(2)
        && response["consumer"].as_str() == Some("twitch-scout")
        && response["tenant"].as_str() == Some("global")
        && response["action"].as_str() == Some(action)
        && matches!(action, "erase" | "consent")
        && (action == "consent") == activity_since.is_some()
        && discord_id > 0
        && epoch > 0
        && response["discord_user_id"].as_str() == Some(discord_id.to_string().as_str())
        && response["operation_id"].as_str() == Some(operation_id)
        && response["epoch"].as_i64() == Some(epoch)
        && matches!(response["status"].as_str(), Some("applied" | "replayed"))
        && response_since == activity_since;
    if !bound {
        return Err("Scout-Datenschutzantwort passt nicht zum gespeicherten Auftrag".into());
    }
    Ok(())
}

/// Ein Mitglied wird während HTTP und Bestätigung unter seinem Nutzerlock
/// gehalten. So kann kein zweiter Zusteller eine spätere Einwilligung vorziehen.
pub async fn deliver_user(
    pool: &PgPool,
    client: &TwitchApiClient,
    discord_id: i64,
) -> Result<(), String> {
    deliver_user_with_receipts(pool, client, discord_id, None).await
}

/// The compatibility entry point above may apply remote erasure, but cannot
/// acknowledge or advance consent without a provisioned receipt key.
pub async fn deliver_user_with_receipts(
    pool: &PgPool,
    client: &TwitchApiClient,
    discord_id: i64,
    keys: Option<&ReceiptKeys>,
) -> Result<(), String> {
    deliver_ordered(pool, client, discord_id, keys, false).await
}

async fn deliver_ordered(
    pool: &PgPool,
    client: &TwitchApiClient,
    discord_id: i64,
    keys: Option<&ReceiptKeys>,
    respect_backoff: bool,
) -> Result<(), String> {
    loop {
        let mut tx = pool
            .begin()
            .await
            .map_err(|_| "Scout transaction unavailable")?;
        crate::privacy::lock_user_privacy(&mut tx, discord_id)
            .await
            .map_err(|_| "Scout subject lock unavailable")?;
        let operation: Option<(String, i64, String, Option<DateTime<Utc>>, bool)> = sqlx::query_as(
            "SELECT operation_id,epoch,action,activity_since,next_attempt_at<=clock_timestamp()
             FROM community.scout_privacy_outbox WHERE discord_id=$1 ORDER BY epoch LIMIT 1",
        )
        .bind(discord_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| "Scout operation lookup failed")?;
        let Some((operation_id, epoch, action, activity_since, due)) = operation else {
            tx.commit().await.map_err(|_| "Scout commit failed")?;
            return Ok(());
        };
        if respect_backoff && !due {
            return Ok(());
        }
        let mut attempt = tx
            .begin()
            .await
            .map_err(|_| "Scout savepoint unavailable")?;
        match acknowledge(
            &mut attempt,
            client,
            discord_id,
            &operation_id,
            epoch,
            &action,
            activity_since,
            keys,
        )
        .await
        {
            Ok(()) => {
                attempt
                    .commit()
                    .await
                    .map_err(|_| "Scout ACK savepoint failed")?;
                tx.commit().await.map_err(|_| "Scout ACK commit failed")?;
            }
            Err(_) => {
                // Roll back only the attempted receipt/delete. The outer
                // subject lock still prevents another worker advancing epoch.
                attempt
                    .rollback()
                    .await
                    .map_err(|_| "Scout ACK rollback failed")?;
                let updated=sqlx::query("UPDATE community.scout_privacy_outbox
                    SET attempts=LEAST(attempts+1,30),
                    next_attempt_at=clock_timestamp()+make_interval(secs=>LEAST(21600,120*(1<<LEAST(attempts,7))))
                    WHERE operation_id=$1 AND discord_id=$2 AND epoch=$3 AND action=$4
                    AND activity_since IS NOT DISTINCT FROM $5")
                    .bind(&operation_id).bind(discord_id).bind(epoch).bind(&action).bind(activity_since)
                    .execute(&mut *tx).await.map_err(|_| "Scout retry schedule failed")?;
                if updated.rows_affected() != 1 {
                    return Err("Scout pending operation changed".into());
                }
                tx.commit().await.map_err(|_| "Scout retry commit failed")?;
                return Err("Scout operation remains pending".into());
            }
        }
    }
}

async fn acknowledge(
    tx: &mut Transaction<'_, Postgres>,
    client: &TwitchApiClient,
    discord_id: i64,
    operation_id: &str,
    epoch: i64,
    action: &str,
    activity_since: Option<DateTime<Utc>>,
    keys: Option<&ReceiptKeys>,
) -> Result<(), String> {
    // Restored pending rows may already have a durable, authenticated
    // receipt. Reuse the original operation rather than issuing a new
    // consent or requiring the remote high-water mark to roll back.
    let stored: Option<(i32, Vec<u8>, i64, String, Option<DateTime<Utc>>, String)> =
        sqlx::query_as(
            "SELECT key_version,subject_tag,epoch,action,activity_since,status
         FROM community.scout_privacy_ack_receipts WHERE operation_id=$1
         AND consumer='twitch-scout' AND tenant='global' AND status IN ('applied','replayed')",
        )
        .bind(operation_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| "Scout receipt lookup failed")?;
    if let Some((version, digest, receipt_epoch, receipt_action, receipt_since, status)) = stored {
        let keys = keys.ok_or("Scout receipt key unavailable; operation remains pending")?;
        if receipt_epoch != epoch
            || receipt_action != action
            || receipt_since != activity_since
            || !keys.verifies(
                version,
                discord_id,
                operation_id,
                epoch,
                action,
                activity_since,
                &status,
                &digest,
            )
        {
            return Err("Scout receipt binding conflict; operation remains pending".into());
        }
    } else {
        if action == "consent" && keys.is_none() {
            return Err("Scout receipt key unavailable; consent remains pending".into());
        }
        let mut payload = json!({"discord_user_id":discord_id.to_string(),"operation_id":operation_id,"epoch":epoch});
        if let Some(since) = activity_since {
            payload["activity_since"] = json!(since.to_rfc3339());
        }
        let response = client
            .post_scout_privacy(action, &payload)
            .await
            .map_err(|_| "Scout remote operation unavailable")?;
        validate_ack(
            &response,
            discord_id,
            operation_id,
            epoch,
            action,
            activity_since,
        )?;
        let keys = keys.ok_or("Scout receipt key unavailable; operation remains pending")?;
        let status = response["status"].as_str().ok_or("invalid ACK status")?;
        let (version, tag) = keys
            .tag(
                discord_id,
                operation_id,
                epoch,
                action,
                activity_since,
                status,
            )
            .ok_or("Scout receipt key unavailable")?;
        let inserted=sqlx::query("INSERT INTO community.scout_privacy_ack_receipts
          (operation_id,consumer,tenant,epoch,action,activity_since,status,key_version,subject_tag)
          VALUES($1,'twitch-scout','global',$2,$3,$4,$5,$6,$7) ON CONFLICT(operation_id) DO NOTHING")
          .bind(operation_id).bind(epoch).bind(action).bind(activity_since).bind(status).bind(version).bind(tag)
          .execute(&mut **tx).await.map_err(|_|"Scout receipt insert failed")?.rows_affected();
        if inserted != 1 {
            return Err("Scout concurrent receipt conflict; retry pending".into());
        }
    }
    let (version, digest, status) = consume_bound_receipt(
        tx,
        discord_id,
        operation_id,
        epoch,
        action,
        activity_since,
        keys,
    )
    .await?;
    scout_journal::stage(
        tx,
        &ScoutEvent::Ack {
            operation_id: operation_id.into(),
            discord_id,
            epoch,
            action: action.into(),
            activity_since,
            status,
            receipt_key_version: version,
            receipt_tag: digest,
        },
    )
    .await
    .map_err(|_| "Scout ACK journal staging unavailable")?;
    Ok(())
}

async fn consume_bound_receipt(
    tx: &mut Transaction<'_, Postgres>,
    discord_id: i64,
    operation_id: &str,
    epoch: i64,
    action: &str,
    activity_since: Option<DateTime<Utc>>,
    keys: Option<&ReceiptKeys>,
) -> Result<(i32, Vec<u8>, String), String> {
    // Re-read exact stored proof, including cryptographic facts, before deletion.
    let (version, digest, status): (i32, Vec<u8>, String)=sqlx::query_as(
        "SELECT key_version,subject_tag,status FROM community.scout_privacy_ack_receipts
        WHERE operation_id=$1 AND epoch=$2 AND action=$3 AND activity_since IS NOT DISTINCT FROM $4")
        .bind(operation_id).bind(epoch).bind(action).bind(activity_since).fetch_one(&mut **tx).await.map_err(|_|"Scout receipt unavailable")?;
    let keys = keys.ok_or("Scout receipt key unavailable")?;
    if !keys.verifies(
        version,
        discord_id,
        operation_id,
        epoch,
        action,
        activity_since,
        &status,
        &digest,
    ) {
        return Err("Scout receipt binding conflict".into());
    }
    let marked=sqlx::query("UPDATE community.scout_privacy_outbox SET ack_key_version=$6,ack_subject_tag=$7
        WHERE operation_id=$1 AND discord_id=$2 AND epoch=$3 AND action=$4 AND activity_since IS NOT DISTINCT FROM $5")
        .bind(operation_id).bind(discord_id).bind(epoch).bind(action).bind(activity_since).bind(version).bind(&digest)
        .execute(&mut **tx).await.map_err(|_|"Scout receipt marker failed")?.rows_affected();
    if marked != 1 {
        return Err("Scout pending row changed".into());
    }
    let deleted = sqlx::query(
        "DELETE FROM community.scout_privacy_outbox
              WHERE operation_id=$1 AND discord_id=$2 AND epoch=$3 AND action=$4
                AND activity_since IS NOT DISTINCT FROM $5",
    )
    .bind(operation_id)
    .bind(discord_id)
    .bind(epoch)
    .bind(action)
    .bind(activity_since)
    .execute(&mut **tx)
    .await
    .map_err(|_| "Scout pending row delete failed")?;
    if deleted.rows_affected() != 1 {
        return Err("Scout pending row changed; receipt not committed".into());
    }
    Ok((version, digest, status))
}

/// Exact Scout-domain replay. This is not the general account-erasure
/// consumer: that domain must replay independently before restore completion.
/// The caller must supply a verified archive and hold the recovery fence.
pub struct ScoutReplay<'a> {
    pub sealing: &'a SealingKeys,
    pub receipts: &'a ReceiptKeys,
}
type Pending = (i64, i64, String, Option<DateTime<Utc>>);
type StoredAck = (i64, String, Option<DateTime<Utc>>, String, i32, Vec<u8>);
async fn pending_original(
    tx: &mut Transaction<'_, Postgres>,
    operation_id: &str,
) -> Result<Option<Pending>, ReplayError> {
    sqlx::query_as("SELECT discord_id,epoch,action,activity_since FROM community.scout_privacy_outbox WHERE operation_id=$1")
        .bind(operation_id).fetch_optional(&mut **tx).await.map_err(|_|ReplayError::Storage)
}
async fn stored_ack(
    tx: &mut Transaction<'_, Postgres>,
    operation_id: &str,
) -> Result<Option<StoredAck>, ReplayError> {
    sqlx::query_as("SELECT epoch,action,activity_since,status,key_version,subject_tag FROM community.scout_privacy_ack_receipts WHERE operation_id=$1 AND consumer='twitch-scout' AND tenant='global'")
        .bind(operation_id).fetch_optional(&mut **tx).await.map_err(|_|ReplayError::Storage)
}

#[async_trait::async_trait]
impl ReplayConsumer for ScoutReplay<'_> {
    fn stream(&self) -> Stream {
        Stream::Central
    }
    async fn apply_original(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        entry: &Entry,
    ) -> Result<(), ReplayError> {
        let blocked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence WHERE singleton AND blocked)")
            .fetch_one(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
        if !blocked {
            return Err(ReplayError::Forbidden);
        }
        if entry.stream != Stream::Central {
            return Err(ReplayError::Forbidden);
        }
        let event = self.sealing.open(entry)?;
        let mut attempt = tx.begin().await.map_err(|_| ReplayError::Storage)?;
        let result = async {
            self.apply_domain(&mut attempt, &event).await?;
            scout_journal::restore_source(&mut attempt, entry, &event).await
        }
        .await;
        match result {
            Ok(()) => attempt.commit().await.map_err(|_| ReplayError::Storage),
            Err(error) => {
                attempt.rollback().await.map_err(|_| ReplayError::Storage)?;
                Err(error)
            }
        }
    }
}

impl ScoutReplay<'_> {
    async fn apply_domain(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        event: &ScoutEvent,
    ) -> Result<(), ReplayError> {
        if matches!(
            event,
            ScoutEvent::ReimportConsent { .. } | ScoutEvent::ReimportRevoke { .. }
        ) {
            return dl_community_clips::submission::intent::reimport::replay_historical(tx, event)
                .await;
        }
        let (operation_id, discord_id, epoch, action, activity_since) = match event {
            ScoutEvent::Request {
                operation_id,
                discord_id,
                epoch,
                action,
                activity_since,
            }
            | ScoutEvent::Ack {
                operation_id,
                discord_id,
                epoch,
                action,
                activity_since,
                ..
            } => (
                operation_id.as_str(),
                *discord_id,
                *epoch,
                action.as_str(),
                *activity_since,
            ),
            _ => return Err(ReplayError::Invalid),
        };
        crate::privacy::lock_user_privacy(tx, discord_id)
            .await
            .map_err(|_| ReplayError::Storage)?;
        let current:Option<(i64,String,Option<DateTime<Utc>>)>=sqlx::query_as(
          "SELECT epoch,action,activity_since FROM community.scout_privacy_epochs WHERE subject_hash=sha256(convert_to($1 || $2::text,'UTF8')) FOR UPDATE")
            .bind(SUBJECT_SQL).bind(discord_id).fetch_optional(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
        let current_epoch = current.as_ref().map_or(0, |r| r.0);
        if current
            .as_ref()
            .is_some_and(|(n, a, t)| *n == epoch && (a != action || *t != activity_since))
        {
            return Err(ReplayError::Rights);
        }
        let pending = pending_original(tx, operation_id).await?;
        if pending.as_ref().is_some_and(|(u, n, a, t)| {
            *u != discord_id || *n != epoch || a != action || *t != activity_since
        }) {
            return Err(ReplayError::Rights);
        }
        let stored = stored_ack(tx, operation_id).await?;
        if let Some((n, a, t, status, v, tag)) = &stored {
            if *n != epoch
                || a != action
                || *t != activity_since
                || !self.receipts.verifies(
                    *v,
                    discord_id,
                    operation_id,
                    epoch,
                    action,
                    activity_since,
                    status,
                    tag,
                )
            {
                return Err(ReplayError::Rights);
            }
        }
        match event {
            ScoutEvent::Request { .. } => {
                if current_epoch >= epoch {
                    // A matching original pending row or receipt proves the
                    // operation; the high-watermark alone does not.
                    if pending.is_some() || stored.is_some() {
                        return Ok(());
                    }
                    return Err(ReplayError::Rights);
                }
                if current_epoch.checked_add(1) != Some(epoch)
                    || pending.is_some()
                    || stored.is_some()
                {
                    return Err(ReplayError::Rights);
                }
                if action == "consent" {
                    // Never turn a restored general opt-out or missing
                    // consent authority into a new permission.
                    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=$1 AND NOT opted_out AND deleted_at IS NULL)")
                        .bind(discord_id).fetch_one(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
                    if !allowed {
                        return Err(ReplayError::Forbidden);
                    }
                }
                let updated=sqlx::query("INSERT INTO community.scout_privacy_epochs(subject_hash,epoch,action,activity_since)
                   VALUES(sha256(convert_to($1 || $2::text,'UTF8')),$3,$4,$5)
                   ON CONFLICT(subject_hash) DO UPDATE SET epoch=excluded.epoch,action=excluded.action,activity_since=excluded.activity_since
                   WHERE community.scout_privacy_epochs.epoch=$3-1")
                    .bind(SUBJECT_SQL).bind(discord_id).bind(epoch).bind(action).bind(activity_since)
                    .execute(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
                if updated.rows_affected() != 1 {
                    return Err(ReplayError::Rights);
                }
                sqlx::query("INSERT INTO community.scout_privacy_outbox(operation_id,discord_id,epoch,action,activity_since) VALUES($1,$2,$3,$4,$5)")
                    .bind(operation_id).bind(discord_id).bind(epoch).bind(action).bind(activity_since)
                    .execute(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
            }
            ScoutEvent::Ack {
                status,
                receipt_key_version,
                receipt_tag,
                ..
            } => {
                if current_epoch < epoch
                    || !self.receipts.verifies(
                        *receipt_key_version,
                        discord_id,
                        operation_id,
                        epoch,
                        action,
                        activity_since,
                        status,
                        receipt_tag,
                    )
                {
                    return Err(ReplayError::Rights);
                }
                if let Some((_, _, _, old_status, old_version, old_tag)) = &stored {
                    if old_status != status
                        || *old_version != *receipt_key_version
                        || old_tag != receipt_tag
                    {
                        return Err(ReplayError::Rights);
                    }
                    if pending.is_none() {
                        return Ok(());
                    }
                } else if pending.is_none() {
                    return Err(ReplayError::Rights);
                }
                let first:Option<String>=sqlx::query_scalar("SELECT operation_id FROM community.scout_privacy_outbox WHERE discord_id=$1 ORDER BY epoch LIMIT 1")
                    .bind(discord_id).fetch_optional(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
                if first.as_deref() != Some(operation_id) {
                    return Err(ReplayError::Rights);
                }
                if stored.is_none() {
                    sqlx::query("INSERT INTO community.scout_privacy_ack_receipts(operation_id,consumer,tenant,epoch,action,activity_since,status,key_version,subject_tag) VALUES($1,'twitch-scout','global',$2,$3,$4,$5,$6,$7)")
                        .bind(operation_id).bind(epoch).bind(action).bind(activity_since).bind(status).bind(receipt_key_version).bind(receipt_tag)
                        .execute(&mut **tx).await.map_err(|_|ReplayError::Storage)?;
                }
                consume_bound_receipt(
                    tx,
                    discord_id,
                    operation_id,
                    epoch,
                    action,
                    activity_since,
                    Some(self.receipts),
                )
                .await
                .map_err(|_| ReplayError::Rights)?;
            }
            _ => return Err(ReplayError::Invalid),
        }
        Ok(())
    }
}

pub async fn deliver_pending(pool: &PgPool, client: &TwitchApiClient) -> Result<(), String> {
    deliver_pending_with_receipts(pool, client, None).await
}

pub async fn deliver_pending_with_receipts(
    pool: &PgPool,
    client: &TwitchApiClient,
    keys: Option<&ReceiptKeys>,
) -> Result<(), String> {
    // Select the oldest unacknowledged epoch per subject, never a later
    // consent while an earlier erase is waiting for retry.
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT discord_id FROM (
            SELECT DISTINCT ON (discord_id) discord_id, next_attempt_at
              FROM community.scout_privacy_outbox ORDER BY discord_id, epoch
         ) pending WHERE next_attempt_at <= clock_timestamp()
         ORDER BY next_attempt_at,discord_id LIMIT 100",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| "Scout retry selection failed")?;
    let mut failed = false;
    for id in ids {
        if deliver_ordered(pool, client, id, keys, true).await.is_err() {
            tracing::warn!("Scout-Datenschutzauftrag bleibt zur Wiederholung gespeichert");
            failed = true;
        }
    }

    if failed {
        return Err("Scout-Datenschutzaufträge noch nicht vollständig bestätigt".into());
    }
    Ok(())
}

pub async fn export(client: &TwitchApiClient, discord_id: i64) -> Result<Value, String> {
    let response = client
        .export_scout_privacy(discord_id)
        .await
        .map_err(|e| e.to_string())?;
    if response["discord_user_id"].as_str() != Some(discord_id.to_string().as_str())
        || !response["suggestions"].is_array()
        || !response["candidates"].is_array()
        || response["epoch"].as_i64().is_none()
    {
        return Err("Scout-Exportantwort ist nicht an das Mitglied gebunden".into());
    }
    Ok(response)
}

#[cfg(all(test, feature = "testing"))]
pub(crate) mod tests {
    use super::*;
    use axum::{
        extract::{Path, State},
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::sync::Mutex;

    fn fixture_keys() -> ReceiptKeys {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        ReceiptKeys::from_protected_snapshot(
            &json!({
                "active_version":1,"keys":[{"version":1,"key_base64":STANDARD.encode([42u8;32])}]
            })
            .to_string(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn sealed_scout_original_request_and_ack_replay() {
        use dl_community_clips::rights::restore::{Kind, Stream};
        use sqlx::types::Uuid;
        let db = dl_central_db::test_pool().await.unwrap();
        let pool = db.pool();
        let keys = fixture_keys();
        let sealing = SealingKeys::new(1, vec![(1, [11; 32])]).unwrap();
        let consumer = ScoutReplay {
            sealing: &sealing,
            receipts: &keys,
        };
        let op = Uuid::new_v4();
        let id = 42420999_i64;
        let request = ScoutEvent::Request {
            operation_id: op.to_string(),
            discord_id: id,
            epoch: 1,
            action: "erase".into(),
            activity_since: None,
        };
        let make_entry = |event_id: Uuid, event: &ScoutEvent| Entry {
            sequence: if event_id == op { 1 } else { 2 },
            event_id,
            stream: Stream::Central,
            kind: event.kind(),
            tenant: "global".into(),
            previous: [0; 32],
            key_version: 1,
            sealed_payload: sealing.seal(event_id, event).unwrap(),
            tag: [0; 32],
        };
        let request_entry = make_entry(op, &request);
        assert!(request_entry.kind == Kind::Erase);
        let (v, tag) = keys
            .tag(id, &op.to_string(), 1, "erase", None, "applied")
            .unwrap();
        let ack_id = Uuid::new_v4();
        let ack = ScoutEvent::Ack {
            operation_id: op.to_string(),
            discord_id: id,
            epoch: 1,
            action: "erase".into(),
            activity_since: None,
            status: "applied".into(),
            receipt_key_version: v,
            receipt_tag: tag,
        };
        let ack_entry = make_entry(ack_id, &ack);
        let mut tx = pool.begin().await.unwrap();
        assert!(consumer.apply_original(&mut tx, &ack_entry).await.is_err());
        consumer
            .apply_original(&mut tx, &request_entry)
            .await
            .unwrap();
        consumer
            .apply_original(&mut tx, &request_entry)
            .await
            .unwrap();
        let mut forged = ack.clone();
        if let ScoutEvent::Ack { receipt_tag, .. } = &mut forged {
            receipt_tag[0] ^= 1;
        }
        assert!(consumer
            .apply_original(&mut tx, &make_entry(ack_id, &forged))
            .await
            .is_err());
        assert!(pending_original(&mut tx, &op.to_string())
            .await
            .unwrap()
            .is_some());
        consumer.apply_original(&mut tx, &ack_entry).await.unwrap();
        consumer.apply_original(&mut tx, &ack_entry).await.unwrap();
        assert!(pending_original(&mut tx, &op.to_string())
            .await
            .unwrap()
            .is_none());
        assert!(stored_ack(&mut tx, &op.to_string())
            .await
            .unwrap()
            .is_some());
        tx.rollback().await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(current_epoch(&mut tx, id).await.unwrap(), 0);
        assert!(stored_ack(&mut tx, &op.to_string())
            .await
            .unwrap()
            .is_none());
        tx.rollback().await.unwrap();
    }

    #[test]
    fn ack_requires_every_binding_field_and_matching_floor() {
        let ack = json!({
            "ack_version":2,"consumer":"twitch-scout","tenant":"global","action":"erase",
            "discord_user_id":"42","operation_id":"op","epoch":1,"status":"applied","activity_since":null
        });
        assert!(validate_ack(&ack, 42, "op", 1, "erase", None).is_ok());
        for (field, wrong) in [
            ("ack_version", json!(1)),
            ("consumer", json!("foreign")),
            ("tenant", json!("foreign")),
            ("action", json!("consent")),
            ("discord_user_id", json!("43")),
            ("operation_id", json!("other")),
            ("epoch", json!(2)),
            ("status", json!("stale")),
            ("activity_since", json!("2026-10-01T00:00:00Z")),
        ] {
            let mut bad = ack.clone();
            bad[field] = wrong;
            assert!(
                validate_ack(&bad, 42, "op", 1, "erase", None).is_err(),
                "{field}"
            );
            let mut absent = ack.clone();
            absent.as_object_mut().unwrap().remove(field);
            assert!(
                validate_ack(&absent, 42, "op", 1, "erase", None).is_err(),
                "{field} missing"
            );
        }
        let mut replay = ack.clone();
        replay["status"] = json!("replayed");
        assert!(validate_ack(&replay, 42, "op", 1, "erase", None).is_ok());
        let floor = DateTime::parse_from_rfc3339("2026-10-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut consent = replay;
        consent["action"] = json!("consent");
        consent["activity_since"] = json!(floor.to_rfc3339());
        assert!(validate_ack(&consent, 42, "op", 1, "consent", Some(floor)).is_ok());
        assert!(validate_ack(&consent, 42, "op", 1, "consent", None).is_err());
    }

    #[derive(Default)]
    struct Remote {
        requests: Vec<Value>,
        epoch: i64,
        operation: Option<Value>,
        lose_first_response: bool,
        suggestions: Vec<Value>,
    }
    async fn operation(
        State(state): State<Arc<Mutex<Remote>>>,
        Path(action): Path<String>,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> axum::response::Response {
        if headers
            .get("X-Internal-Token")
            .and_then(|v| v.to_str().ok())
            != Some("fixture-token")
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let mut state = state.lock().expect("Testzustand");
        state.requests.push(payload.clone());
        let epoch = payload["epoch"].as_i64().expect("Epoche");
        let status = if epoch < state.epoch {
            "stale"
        } else if epoch == state.epoch {
            if state.operation.as_ref() != Some(&payload) {
                return StatusCode::CONFLICT.into_response();
            }
            "replayed"
        } else {
            state.epoch = epoch;
            state.operation = Some(payload.clone());
            if action == "erase" {
                state.suggestions.clear();
            }
            "applied"
        };
        if state.lose_first_response {
            state.lose_first_response = false;
            return StatusCode::BAD_GATEWAY.into_response();
        }
        Json(json!({"ack_version": 2, "consumer": "twitch-scout", "tenant": "global", "action": action,
            "discord_user_id": payload["discord_user_id"], "operation_id": payload["operation_id"],
            "epoch": epoch, "status": status, "activity_since": payload.get("activity_since").cloned().unwrap_or(Value::Null)})).into_response()
    }
    async fn export_handler(
        State(state): State<Arc<Mutex<Remote>>>,
        headers: HeaderMap,
    ) -> axum::response::Response {
        if headers
            .get("X-Internal-Token")
            .and_then(|v| v.to_str().ok())
            != Some("fixture-token")
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let state = state.lock().expect("Testzustand");
        Json(
            json!({"discord_user_id":"42", "epoch":state.epoch, "activity_since":null,
            "suggestions":state.suggestions, "candidates":[]}),
        )
        .into_response()
    }
    async fn server(
        state: Arc<Mutex<Remote>>,
    ) -> (Arc<TwitchApiClient>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Testlistener");
        let address = listener.local_addr().expect("Adresse");
        let router = Router::new()
            .route(
                "/internal/twitch/v1/scout/community-privacy/export",
                get(export_handler),
            )
            .route(
                "/internal/twitch/v1/scout/community-privacy/{action}",
                post(operation),
            )
            .with_state(state);
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.expect("Testserver");
        });
        let client = TwitchApiClient::try_new(
            format!("http://{address}"),
            "fixture-token",
            std::time::Duration::from_secs(2),
            false,
        )
        .expect("Client");
        (client, server)
    }

    // Shared test fixture: exercise the real signed receipt path rather than
    // bypassing the pending-delete trigger to simulate an acknowledgement.
    pub(crate) async fn acknowledge_fixture(pool: &PgPool, user: i64) {
        let (client, server) = server(Arc::new(Mutex::new(Remote::default()))).await;
        let keys = fixture_keys();
        deliver_user_with_receipts(pool, &client, user, Some(&keys))
            .await
            .expect("verified fixture ACK");
        server.abort();
    }

    #[tokio::test]
    async fn delta_privacy_pending_delete_guard_and_exact_retry_schedule() {
        let db = dl_central_db::testing::test_pool().await.unwrap();
        let pool = db.pool();
        let keys = fixture_keys();
        let remote = Arc::new(Mutex::new(Remote {
            lose_first_response: true,
            ..Remote::default()
        }));
        let (client, server) = server(remote.clone()).await;
        let mut tx = pool.begin().await.unwrap();
        crate::privacy::lock_user_privacy(&mut tx, 42)
            .await
            .unwrap();
        enqueue(&mut tx, 42, "erase").await.unwrap();
        enqueue(&mut tx, 42, "consent").await.unwrap();
        tx.commit().await.unwrap();
        assert!(
            sqlx::query("DELETE FROM community.scout_privacy_outbox WHERE discord_id=42")
                .execute(pool)
                .await
                .is_err()
        );
        assert!(deliver_pending_with_receipts(pool, &client, Some(&keys))
            .await
            .is_err());
        let pending:Vec<(i64,i32,bool)>=sqlx::query_as("SELECT epoch,attempts,next_attempt_at>clock_timestamp() FROM community.scout_privacy_outbox ORDER BY epoch").fetch_all(pool).await.unwrap();
        assert_eq!(pending, vec![(1, 1, true), (2, 0, false)]);
        deliver_pending_with_receipts(pool, &client, Some(&keys))
            .await
            .unwrap();
        assert_eq!(remote.lock().unwrap().requests.len(), 1);
        sqlx::query("UPDATE community.scout_privacy_outbox SET next_attempt_at=clock_timestamp() WHERE epoch=1").execute(pool).await.unwrap();
        deliver_pending_with_receipts(pool, &client, Some(&keys))
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM community.scout_privacy_outbox")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community.scout_privacy_ack_receipts"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            2
        );
        server.abort();
    }

    #[tokio::test]
    async fn scout_privacy_verlorene_antwort_db_rollback_retry_und_alte_epoche() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("Echte Wegwerf-DB");
        let pool = db.pool();
        let keys = fixture_keys();
        let remote = Arc::new(Mutex::new(Remote {
            lose_first_response: true,
            suggestions: vec![json!({"reason":"eigener Grund", "twitch_user_id":"111"})],
            ..Remote::default()
        }));
        let (client, server) = server(remote.clone()).await;
        assert_eq!(
            export(&client, 42).await.expect("Scout-Export")["suggestions"]
                .as_array()
                .expect("Scout-Fixture")
                .len(),
            1
        );
        crate::privacy::delete_user_data(pool, 42, "test".into(), Utc::now().timestamp())
            .await
            .expect("Lokale Erasure");
        crate::privacy::set_opt_in(pool, 42, Utc::now().timestamp())
            .await
            .expect("Neue Einwilligung");
        let original: Vec<(String, i64)> = sqlx::query_as(
            "SELECT operation_id, epoch FROM community.scout_privacy_outbox ORDER BY epoch",
        )
        .fetch_all(pool)
        .await
        .expect("Aufträge");
        assert_eq!(original.len(), 2);
        assert!(deliver_user_with_receipts(pool, &client, 42, Some(&keys))
            .await
            .is_err());
        assert!(remote.lock().expect("Testzustand").suggestions.is_empty());
        // Erfolgreiches Remote-Erase, aber zentraler Rollback beim Bestätigen.
        sqlx::raw_sql("CREATE FUNCTION community.reject_scout_ack() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'gezielter ACK-Rollback'; END $$;
          CREATE TRIGGER reject_scout_ack BEFORE DELETE ON community.scout_privacy_outbox FOR EACH ROW EXECUTE FUNCTION community.reject_scout_ack();")
            .execute(pool).await.expect("Rollbackfixture");
        assert!(deliver_user_with_receipts(pool, &client, 42, Some(&keys))
            .await
            .is_err());
        let after: Vec<(String, i64)> = sqlx::query_as(
            "SELECT operation_id, epoch FROM community.scout_privacy_outbox ORDER BY epoch",
        )
        .fetch_all(pool)
        .await
        .expect("Unveränderte Retryaufträge");
        assert_eq!(after, original);
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community.scout_privacy_ack_receipts")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(receipts, 0);
        sqlx::query("DROP TRIGGER reject_scout_ack ON community.scout_privacy_outbox")
            .execute(pool)
            .await
            .expect("Fixture lösen");
        deliver_user_with_receipts(pool, &client, 42, Some(&keys))
            .await
            .expect("Identische Erasereplays vor Consent");
        let requests = remote.lock().expect("Testzustand").requests.clone();
        assert_eq!(requests[0], requests[1]);
        assert_eq!(requests[1], requests[2]);
        assert_eq!(requests.last().expect("Scout-Fixture")["epoch"], 2);
        let (epoch, since): (i64, DateTime<Utc>) = sqlx::query_as(
            "SELECT epoch, activity_since FROM community.scout_privacy_epochs
              WHERE subject_hash = sha256(convert_to('scout-community:discord-privacy:v1:42', 'UTF8'))",
        ).fetch_one(pool).await.expect("Consent bleibt nach echtem Remote-ACK");
        assert_eq!(epoch, 2);
        assert_eq!(
            requests.last().expect("Scout-Fixture")["activity_since"],
            since.to_rfc3339()
        );
        let old = &requests[0];
        let stale = client
            .post_scout_privacy("erase", old)
            .await
            .expect("Verspätetes altes Erase");
        assert_eq!(stale["status"], "stale");
        assert_eq!(remote.lock().expect("Testzustand").epoch, 2);
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community.scout_privacy_outbox")
                .fetch_one(pool)
                .await
                .expect("Bestätigte Aufträge");
        assert_eq!(remaining, 0);
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community.scout_privacy_ack_receipts")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(receipts, 2);
        // Restore an original pending row from before the ACK commit, without
        // rolling back the remote service's newer consent epoch.
        sqlx::query("INSERT INTO community.scout_privacy_outbox(operation_id,discord_id,epoch,action) VALUES($1,42,1,'erase')")
            .bind(&original[0].0).execute(pool).await.unwrap();
        let calls = remote.lock().unwrap().requests.len();
        deliver_user_with_receipts(pool, &client, 42, Some(&keys))
            .await
            .expect("Authenticated local receipt replay");
        assert_eq!(remote.lock().unwrap().requests.len(), calls);
        assert_eq!(remote.lock().unwrap().epoch, 2);
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community.scout_privacy_outbox")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(pending, 0);

        crate::privacy::set_opt_in(pool, 42, Utc::now().timestamp())
            .await
            .expect("Idempotentes Optin");
        let remaining: i64 =
            sqlx::query_scalar("SELECT count(*) FROM community.scout_privacy_outbox")
                .fetch_one(pool)
                .await
                .expect("Kein neues Consent");
        assert_eq!(remaining, 0);
        server.abort();
    }

    #[tokio::test]
    async fn scout_privacy_nicht_erreichbar_bleibt_retry_und_exportfehler() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("Echte Wegwerf-DB");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Port");
        let address = listener.local_addr().expect("Scout-Fixture");
        drop(listener);
        let client = TwitchApiClient::try_new(
            format!("http://{address}"),
            "fixture-token",
            std::time::Duration::from_millis(100),
            false,
        )
        .expect("Scout-Fixture");
        crate::privacy::delete_user_data(db.pool(), 42, "test".into(), Utc::now().timestamp())
            .await
            .expect("Lokale Erasure");
        assert!(deliver_user(db.pool(), &client, 42).await.is_err());
        assert!(export(&client, 42).await.is_err());
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM community.scout_privacy_outbox WHERE discord_id = 42",
        )
        .fetch_one(db.pool())
        .await
        .expect("Scout-Fixture");
        assert_eq!(count, 1);
    }
}
