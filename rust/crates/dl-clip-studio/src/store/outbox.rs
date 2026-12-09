use crate::model::{Lane, OutboxJob};
use crate::Result;
use chrono::{DateTime, Duration, Utc};
use sqlx::{PgExecutor, PgPool};

pub async fn enqueue<'e>(
    executor: impl PgExecutor<'e>,
    lane: Lane,
    kind: &str,
    ref_id: i64,
    due_at: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO clip_studio.outbox (lane, kind, ref_id, due_at) VALUES ($1, $2, $3, $4)
         ON CONFLICT (kind, ref_id) WHERE done_at IS NULL DO NOTHING",
    )
    .bind(lane.as_str())
    .bind(kind)
    .bind(ref_id)
    .bind(due_at)
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn claim(
    pool: &PgPool,
    lane: Lane,
    now: DateTime<Utc>,
    limit: i64,
    lease: Duration,
) -> Result<Vec<OutboxJob>> {
    Ok(sqlx::query_as(
        "UPDATE clip_studio.outbox SET attempts = attempts + 1, due_at = $4
          WHERE id IN (SELECT id FROM clip_studio.outbox
                        WHERE lane = $1 AND done_at IS NULL AND due_at <= $2
                        ORDER BY due_at, id LIMIT $3 FOR UPDATE SKIP LOCKED)
          RETURNING id, kind, ref_id, attempts",
    )
    .bind(lane.as_str())
    .bind(now)
    .bind(limit)
    .bind(now + lease)
    .fetch_all(pool)
    .await?)
}

pub async fn defer(pool: &PgPool, id: i64, reason: &str, retry_at: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "UPDATE clip_studio.outbox SET attempts = GREATEST(attempts - 1, 0), last_error = $2,
             due_at = $3
          WHERE id = $1",
    )
    .bind(id)
    .bind(reason)
    .bind(retry_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn complete(pool: &PgPool, id: i64) -> Result<()> {
    sqlx::query("UPDATE clip_studio.outbox SET done_at = now(), last_error = NULL WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn fail(pool: &PgPool, id: i64, error: &str, retry_at: DateTime<Utc>) -> Result<()> {
    sqlx::query("UPDATE clip_studio.outbox SET last_error = $2, due_at = $3 WHERE id = $1")
        .bind(id)
        .bind(error)
        .bind(retry_at)
        .execute(pool)
        .await?;
    Ok(())
}
