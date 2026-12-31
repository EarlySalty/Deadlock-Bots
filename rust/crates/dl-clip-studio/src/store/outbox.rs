use crate::model::{outbox_kind, FailedJob, Lane, OutboxJob};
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
        "INSERT INTO clip_studio.outbox (lane, kind, ref_id, due_at, first_due_at, scheduled_at)
         VALUES ($1, $2, $3, $4, $4, $4)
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

pub async fn enqueue_now<'e>(
    executor: impl PgExecutor<'e>,
    kind: &str,
    ref_id: i64,
) -> Result<Lane> {
    let lane = outbox_kind::lane_for(kind);
    enqueue(executor, lane, kind, ref_id, Utc::now()).await?;
    Ok(lane)
}

pub async fn enqueue_erased_purges<'e>(executor: impl PgExecutor<'e>) -> Result<u64> {
    let done = sqlx::query(
        "INSERT INTO clip_studio.outbox (lane, kind, ref_id, due_at, first_due_at, scheduled_at)
         SELECT $1, $2, c.id, now(), now(), now() FROM clip_studio.clips c
          WHERE c.state = 'erased'
         ON CONFLICT (kind, ref_id) WHERE done_at IS NULL DO NOTHING",
    )
    .bind(outbox_kind::lane_for(outbox_kind::MEDIA_PURGE).as_str())
    .bind(outbox_kind::MEDIA_PURGE)
    .execute(executor)
    .await?;
    Ok(done.rows_affected())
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
          RETURNING id, kind, ref_id, attempts, first_due_at, scheduled_at",
    )
    .bind(lane.as_str())
    .bind(now)
    .bind(limit)
    .bind(now + lease)
    .fetch_all(pool)
    .await?)
}

pub async fn pause(pool: &PgPool, id: i64, reason: &str, retry_at: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "UPDATE clip_studio.outbox SET attempts = GREATEST(attempts - 1, 0), last_error = $2,
             first_due_at = first_due_at + GREATEST($3 - now(), interval '0'), due_at = $3
          WHERE id = $1",
    )
    .bind(id)
    .bind(reason)
    .bind(retry_at)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn wait(pool: &PgPool, id: i64, reason: &str, retry_at: DateTime<Utc>) -> Result<()> {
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

pub async fn give_up(pool: &PgPool, id: i64, error: &str) -> Result<()> {
    sqlx::query(
        "UPDATE clip_studio.outbox SET done_at = now(), failed_at = now(), last_error = $2
          WHERE id = $1 AND done_at IS NULL",
    )
    .bind(id)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn recent_failures(
    pool: &PgPool,
    since: DateTime<Utc>,
    limit: i64,
) -> Result<Vec<FailedJob>> {
    Ok(sqlx::query_as(
        "SELECT id, kind, ref_id, attempts, last_error, failed_at FROM clip_studio.outbox
          WHERE failed_at IS NOT NULL AND failed_at >= $1
          ORDER BY failed_at DESC, id DESC LIMIT $2",
    )
    .bind(since)
    .bind(limit)
    .fetch_all(pool)
    .await?)
}
