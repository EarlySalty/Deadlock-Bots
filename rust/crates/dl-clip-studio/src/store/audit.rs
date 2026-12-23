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

pub async fn remove_reasons<'e>(executor: impl PgExecutor<'e>, clip_id: i64) -> Result<()> {
    sqlx::query(
        "UPDATE clip_studio.audit SET detail = detail - 'reason'
          WHERE target = 'clip:' || $1::bigint AND detail ? 'reason'",
    )
    .bind(clip_id)
    .execute(executor)
    .await?;
    Ok(())
}
