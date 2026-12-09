use crate::Result;
use serde_json::Value;
use sqlx::PgExecutor;

pub async fn record<'e>(
    executor: impl PgExecutor<'e>,
    actor_id: Option<i64>,
    action: &str,
    target: &str,
    detail: &Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO clip_studio.audit (actor_id, action, target, detail)
         VALUES ($1, $2, $3, $4::text::jsonb)",
    )
    .bind(actor_id)
    .bind(action)
    .bind(target)
    .bind(detail.to_string())
    .execute(executor)
    .await?;
    Ok(())
}
