use serde_json::Value;
use sqlx::PgConnection;

use crate::redact::redact;
use crate::store::Editor;
use crate::StoreError;

pub(crate) struct Change {
    pub(crate) setting: String,
    pub(crate) old: Value,
    pub(crate) new: Value,
}

pub(crate) async fn record(
    conn: &mut PgConnection,
    guild_id: i64,
    feature: Option<&str>,
    changes: &[Change],
    editor: Editor,
    revision: i64,
) -> Result<(), StoreError> {
    for change in changes {
        sqlx::query(
            "INSERT INTO guild_config.change_log \
             (guild_id, feature, setting, old_value, new_value, actor_id, source, revision) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(guild_id)
        .bind(feature)
        .bind(&change.setting)
        .bind(redact(&change.setting, &change.old))
        .bind(redact(&change.setting, &change.new))
        .bind(editor.actor_id)
        .bind(editor.source.as_str())
        .bind(revision)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
