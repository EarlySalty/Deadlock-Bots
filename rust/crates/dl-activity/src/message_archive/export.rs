use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use super::cipher::{content_aad, ArchiveKeyring, SealedContent};

static INSTALLED: OnceLock<Arc<ArchiveKeyring>> = OnceLock::new();

pub fn install_keyring(keyring: Arc<ArchiveKeyring>) {
    if INSTALLED.set(keyring).is_err() {
        tracing::warn!("Nachrichtenarchiv: Schlüssel war bereits installiert");
    }
}

pub fn installed_keyring() -> Option<&'static ArchiveKeyring> {
    INSTALLED.get().map(Arc::as_ref)
}

fn version_value(
    keyring: Option<&ArchiveKeyring>,
    guild_id: i64,
    message_id: i64,
    row: &sqlx::postgres::PgRow,
) -> Result<Value, sqlx::Error> {
    let version: i32 = row.try_get("version")?;
    let kind: String = row.try_get("kind")?;
    let recorded_at: DateTime<Utc> = row.try_get("recorded_at")?;
    let sealed = SealedContent {
        key_id: row.try_get("key_id")?,
        nonce: row.try_get("nonce")?,
        ciphertext: row.try_get("ciphertext")?,
    };
    let opened = keyring.ok_or("schluessel_fehlt").and_then(|keyring| {
        keyring
            .open(&sealed, &content_aad(guild_id, message_id, version))
            .map_err(|_| "nicht_entschluesselbar")
    });
    let content = match opened {
        Ok(content) => json!({
            "status": "ok",
            "content": content.content,
            "attachments": content.attachments,
        }),
        Err(status) => {
            tracing::error!(
                guild_id,
                message_id,
                version,
                status,
                "Nachrichtenarchiv: Version für Auskunft nicht lesbar"
            );
            json!({ "status": status, "content": Value::Null, "attachments": Value::Null })
        }
    };
    Ok(json!({
        "version": version,
        "kind": kind,
        "recorded_at": recorded_at,
        "key_id": sealed.key_id,
        "inhalt": content,
    }))
}

pub async fn export_user_messages(
    pool: &PgPool,
    keyring: Option<&ArchiveKeyring>,
    user_id: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let headers = sqlx::query(
        r#"
        SELECT guild_id, message_id, channel_id, user_id, created_at, deleted_at, source, archived_at
          FROM activity.message_archive
         WHERE user_id = $1
         ORDER BY created_at, message_id
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let version_rows = sqlx::query(
        r#"
        SELECT v.guild_id, v.message_id, v.version, v.kind, v.recorded_at, v.key_id, v.nonce, v.ciphertext
          FROM activity.message_archive_versions v
          JOIN activity.message_archive m
            ON m.guild_id = v.guild_id AND m.message_id = v.message_id
         WHERE m.user_id = $1
         ORDER BY v.guild_id, v.message_id, v.version
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await?;
    let mut versions: BTreeMap<(i64, i64), Vec<Value>> = BTreeMap::new();
    for row in &version_rows {
        let guild_id: i64 = row.try_get("guild_id")?;
        let message_id: i64 = row.try_get("message_id")?;
        versions
            .entry((guild_id, message_id))
            .or_default()
            .push(version_value(keyring, guild_id, message_id, row)?);
    }
    let mut exported = Vec::with_capacity(headers.len());
    for header in headers {
        let guild_id: i64 = header.try_get("guild_id")?;
        let message_id: i64 = header.try_get("message_id")?;
        exported.push(json!({
            "guild_id": guild_id,
            "message_id": message_id,
            "channel_id": header.try_get::<i64, _>("channel_id")?,
            "user_id": header.try_get::<i64, _>("user_id")?,
            "created_at": header.try_get::<DateTime<Utc>, _>("created_at")?,
            "deleted_at": header.try_get::<Option<DateTime<Utc>>, _>("deleted_at")?,
            "source": header.try_get::<String, _>("source")?,
            "archived_at": header.try_get::<DateTime<Utc>, _>("archived_at")?,
            "versions": versions.remove(&(guild_id, message_id)).unwrap_or_default(),
        }));
    }
    Ok(exported)
}
