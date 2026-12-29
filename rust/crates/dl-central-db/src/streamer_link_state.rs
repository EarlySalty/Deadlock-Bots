use std::collections::BTreeSet;

use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Transaction};

use crate::{lock_user_privacy_and_is_opted_out, CentralDbError};

pub const STREAMER_LINK_PROCESSED: &str = "processed";
pub const STREAMER_LINK_PENDING: &str = "pending";
pub const STREAMER_LINK_MANUAL_PENDING: &str = "manual_pending";
pub const STREAMER_LINK_TAKEOVER: &str = "legacy_import";

const LEGACY_SECTIONS: [&str; 3] = [
    STREAMER_LINK_PROCESSED,
    STREAMER_LINK_MANUAL_PENDING,
    STREAMER_LINK_PENDING,
];
const SUBJECT_FIELDS: [&str; 4] = ["discord_user_id", "discord_display_name", "reason", "score"];

#[derive(Debug, Clone)]
pub struct LegacyLinkRow {
    bucket: &'static str,
    key: String,
    record: Value,
    moderator_name_dropped: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct LinkStateTakeover {
    pub already_taken_over: bool,
    pub processed: u64,
    pub manual_pending: u64,
    pub pending: u64,
    pub kept_existing: u64,
    pub opted_out_redacted: u64,
    pub moderator_names_dropped: u64,
}

pub async fn lock_streamer_link_state(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('bot.streamer_link_state', 0))")
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn lock_streamer_link_members<'a>(
    tx: &mut Transaction<'_, Postgres>,
    records: impl IntoIterator<Item = &'a Value>,
) -> Result<BTreeSet<i64>, sqlx::Error> {
    let members: BTreeSet<i64> = records
        .into_iter()
        .flat_map(|record| [subject_id(record), moderator_id(record)])
        .flatten()
        .collect();
    let mut hidden = BTreeSet::new();
    for member in members {
        if lock_user_privacy_and_is_opted_out(tx, member).await? {
            hidden.insert(member);
        }
    }
    Ok(hidden)
}

pub fn streamer_link_subject_hidden(record: &Value, hidden: &BTreeSet<i64>) -> bool {
    subject_id(record).is_some_and(|id| hidden.contains(&id))
}

pub fn strip_hidden_link_members(record: &mut Value, hidden: &BTreeSet<i64>) -> bool {
    let subject = streamer_link_subject_hidden(record, hidden);
    let moderator = moderator_id(record).is_some_and(|id| hidden.contains(&id));
    if let Some(record) = record.as_object_mut() {
        if subject {
            for field in SUBJECT_FIELDS {
                record.remove(field);
            }
        }
        if moderator {
            record.remove("by");
        }
    }
    subject || moderator
}

fn positive_id(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|id| *id > 0)
}

fn subject_id(record: &Value) -> Option<i64> {
    match record.get("discord_user_id")? {
        Value::String(text) => positive_id(text),
        Value::Number(number) => number.as_i64().filter(|id| *id > 0),
        _ => None,
    }
}

fn moderator_id(record: &Value) -> Option<i64> {
    let mention = record.get("by")?.as_str()?;
    positive_id(mention.strip_prefix("<@")?.strip_suffix('>')?)
}

fn invalid(reason: &str) -> CentralDbError {
    CentralDbError::InvalidInput(reason.to_string())
}

pub fn parse_legacy_link_state(raw: &str) -> Result<Vec<LegacyLinkRow>, CentralDbError> {
    let document: Value =
        serde_json::from_str(raw).map_err(|_| invalid("Datei ist kein gültiges JSON"))?;
    let document = document
        .as_object()
        .filter(|object| object.len() == LEGACY_SECTIONS.len())
        .ok_or_else(|| invalid("erwartet genau processed, pending und manual_pending"))?;
    let mut rows = Vec::new();
    for bucket in LEGACY_SECTIONS {
        let section = document
            .get(bucket)
            .and_then(Value::as_object)
            .ok_or_else(|| invalid("erwartet genau processed, pending und manual_pending"))?;
        for (key, record) in section {
            rows.push(legacy_row(bucket, key, record)?);
        }
    }
    Ok(rows)
}

fn legacy_row(
    bucket: &'static str,
    key: &str,
    record: &Value,
) -> Result<LegacyLinkRow, CentralDbError> {
    let mut record: Map<String, Value> = record
        .as_object()
        .cloned()
        .ok_or_else(|| invalid("ein Eintrag ist kein Objekt"))?;
    if key.trim().is_empty() {
        return Err(invalid("ein Eintrag hat einen leeren Schlüssel"));
    }
    let required = if bucket == STREAMER_LINK_PROCESSED {
        "status"
    } else {
        "login"
    };
    let present = record
        .get(required)
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty());
    if !present {
        return Err(invalid("einem Eintrag fehlt status oder login"));
    }
    if let Some(login) = record.get_mut("login") {
        let lower = login
            .as_str()
            .ok_or_else(|| invalid("login ist kein Text"))?
            .to_lowercase();
        *login = Value::String(lower);
    }
    for field in ["message_id", "channel_id"] {
        if record
            .get(field)
            .is_some_and(|value| !value.is_null() && value.as_u64().is_none())
        {
            return Err(invalid("eine Karten-ID ist keine Zahl"));
        }
    }
    if record.get("by").is_some_and(|by| !by.is_string()) {
        return Err(invalid("by ist kein Text"));
    }
    let mut record = Value::Object(record);
    let moderator_name_dropped = record.get("by").is_some() && moderator_id(&record).is_none();
    if moderator_name_dropped {
        if let Some(record) = record.as_object_mut() {
            record.remove("by");
        }
    }
    if record.get("discord_user_id").is_some() {
        let id = subject_id(&record).ok_or_else(|| invalid("discord_user_id ist keine ID"))?;
        record["discord_user_id"] = Value::String(id.to_string());
    }
    let key = if bucket == STREAMER_LINK_PENDING {
        key.to_string()
    } else {
        key.to_lowercase()
    };
    Ok(LegacyLinkRow {
        bucket,
        key,
        record,
        moderator_name_dropped,
    })
}

async fn insert_if_absent(
    tx: &mut Transaction<'_, Postgres>,
    bucket: &str,
    key: &str,
    record: &Value,
) -> Result<bool, sqlx::Error> {
    let inserted = sqlx::query(
        "INSERT INTO bot.streamer_link_state (bucket, key, record)
         VALUES ($1, $2, $3)
         ON CONFLICT (bucket, key) DO NOTHING",
    )
    .bind(bucket)
    .bind(key)
    .bind(record)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(inserted == 1)
}

pub async fn take_over_link_state(
    pool: &PgPool,
    rows: Vec<LegacyLinkRow>,
) -> Result<LinkStateTakeover, CentralDbError> {
    let mut tx = pool.begin().await?;
    let hidden = lock_streamer_link_members(&mut tx, rows.iter().map(|row| &row.record)).await?;
    lock_streamer_link_state(&mut tx).await?;
    let mut result = LinkStateTakeover {
        already_taken_over: sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM bot.streamer_link_state WHERE bucket = $1)",
        )
        .bind(STREAMER_LINK_TAKEOVER)
        .fetch_one(&mut *tx)
        .await?,
        ..LinkStateTakeover::default()
    };
    if result.already_taken_over {
        return Ok(result);
    }
    for mut row in rows {
        result.moderator_names_dropped += u64::from(row.moderator_name_dropped);
        let proposal_hidden = row.bucket == STREAMER_LINK_PENDING
            && streamer_link_subject_hidden(&row.record, &hidden);
        if strip_hidden_link_members(&mut row.record, &hidden) {
            result.opted_out_redacted += 1;
        }
        if proposal_hidden {
            let login = row.record["login"].as_str().unwrap_or_default().to_string();
            let tombstone = json!({"status": "erased", "at": chrono::Utc::now().to_rfc3339()});
            insert_if_absent(&mut tx, STREAMER_LINK_PROCESSED, &login, &tombstone).await?;
            continue;
        }
        if !insert_if_absent(&mut tx, row.bucket, &row.key, &row.record).await? {
            result.kept_existing += 1;
        } else if row.bucket == STREAMER_LINK_PROCESSED {
            result.processed += 1;
        } else if row.bucket == STREAMER_LINK_MANUAL_PENDING {
            result.manual_pending += 1;
        } else {
            result.pending += 1;
        }
    }
    let marker = json!({"at": chrono::Utc::now().to_rfc3339()});
    insert_if_absent(&mut tx, STREAMER_LINK_TAKEOVER, "done", &marker).await?;
    tx.commit().await?;
    Ok(result)
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    const LEGACY: &str = r#"{
        "processed": {
            "Beispiel_A": {"status": "linked", "at": "x", "discord_user_id": "11", "score": 92, "by": "<@22>"},
            "beispiel_b": {"status": "no_match", "at": "x", "reason": "kein Member"},
            "beispiel_d": {"status": "rejected", "at": "x", "by": "synthetischer_name"}
        },
        "manual_pending": {
            "beispiel_b": {"login": "beispiel_b", "channel_id": 1, "message_id": 2}
        },
        "pending": {
            "tok": {"login": "Beispiel_C", "discord_user_id": 33, "discord_display_name": "C", "reason": "r", "score": 80, "message_id": 3, "channel_id": 1}
        }
    }"#;

    async fn records(pool: &PgPool) -> Result<Vec<(String, String, Value)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT bucket, key, record FROM bot.streamer_link_state
              WHERE bucket <> 'legacy_import' ORDER BY bucket, key",
        )
        .fetch_all(pool)
        .await
    }

    #[tokio::test]
    async fn take_over_writes_once_and_redacts_opted_out_members(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::testing::test_pool().await?;
        for member in [22, 33] {
            crate::testing::block_member(db.pool(), member, false).await?;
        }

        let first = take_over_link_state(db.pool(), parse_legacy_link_state(LEGACY)?).await?;
        assert_eq!(
            first,
            LinkStateTakeover {
                processed: 3,
                manual_pending: 1,
                opted_out_redacted: 2,
                moderator_names_dropped: 1,
                ..LinkStateTakeover::default()
            }
        );
        let stored = records(db.pool()).await?;
        let linked = &stored
            .iter()
            .find(|row| row.0 == "processed" && row.1 == "beispiel_a")
            .ok_or("beispiel_a fehlt")?
            .2;
        assert_eq!(linked["discord_user_id"], "11");
        assert!(linked.get("by").is_none());
        assert!(stored.iter().all(|row| row.0 != "pending"));
        assert!(stored
            .iter()
            .any(|row| row.1 == "beispiel_d" && row.2.get("by").is_none()));
        let erased = &stored
            .iter()
            .find(|row| row.1 == "beispiel_c")
            .ok_or("beispiel_c fehlt")?
            .2;
        assert_eq!(erased["status"], "erased");
        assert!(erased.get("discord_user_id").is_none());

        let second = take_over_link_state(db.pool(), parse_legacy_link_state(LEGACY)?).await?;
        assert!(second.already_taken_over);
        assert_eq!(records(db.pool()).await?, stored);
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_take_over_sets_the_marker_and_blocks_later_imports(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = crate::testing::test_pool().await?;
        assert!(
            !take_over_link_state(db.pool(), Vec::new())
                .await?
                .already_taken_over
        );
        let later = take_over_link_state(db.pool(), parse_legacy_link_state(LEGACY)?).await?;
        assert!(later.already_taken_over);
        assert!(records(db.pool()).await?.is_empty());
        Ok(())
    }

    #[test]
    fn wrong_shapes_are_refused_without_echoing_values() {
        for raw in [
            "kein json SYNTHETISCH",
            "{}",
            r#"{"processed":{},"pending":{}}"#,
            r#"{"processed":{},"pending":{},"manual_pending":{},"SYNTHETISCH":{}}"#,
            r#"{"processed":[],"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{"a":"SYNTHETISCH"},"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{"":{"status":"x"}},"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{"a":{}},"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{"a":{"status":"x","by":["SYNTHETISCH"]}},"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{"a":{"status":"x","discord_user_id":"SYNTHETISCH"}},"pending":{},"manual_pending":{}}"#,
            r#"{"processed":{},"pending":{"t":{}},"manual_pending":{}}"#,
            r#"{"processed":{},"pending":{},"manual_pending":{"a":{"login":"a","message_id":"SYNTHETISCH"}}}"#,
        ] {
            let error = parse_legacy_link_state(raw).err();
            assert!(
                error.is_some_and(|error| !error.to_string().contains("SYNTHETISCH")),
                "{raw}"
            );
        }
    }
}
