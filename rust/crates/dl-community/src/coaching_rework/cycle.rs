use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};

use super::suggestion_log::LogKind;
use crate::db::CommunityDbResult;

pub use super::suggestion_log::current_cycle;

pub async fn mark_claimed(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    cycle: i32,
    at: DateTime<Utc>,
) -> CommunityDbResult<u64> {
    let updated = sqlx::query(
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = 'claimed', reacted_at = $1
         WHERE bot_request_id = $2
           AND coach_discord_id = $3
           AND cycle = $4
           AND (reaction IS NULL OR reaction = 'no_time')
        "#,
    )
    .bind(at)
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(cycle)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated)
}

pub async fn mark_claimed_kind(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    kind: LogKind,
    cycle: i32,
    at: DateTime<Utc>,
) -> CommunityDbResult<u64> {
    let updated = sqlx::query(
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = 'claimed', reacted_at = $1
         WHERE bot_request_id = $2
           AND coach_discord_id = $3
           AND kind = $4
           AND cycle = $5
           AND (reaction IS NULL OR reaction = 'no_time')
        "#,
    )
    .bind(at)
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(kind.as_str())
    .bind(cycle)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated)
}

pub async fn mark_released(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    cycle: i32,
    at: DateTime<Utc>,
) -> CommunityDbResult<u64> {
    let updated = sqlx::query(
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = 'released', reacted_at = $1
         WHERE bot_request_id = $2
           AND coach_discord_id = $3
           AND cycle = $4
           AND reaction = 'claimed'
        "#,
    )
    .bind(at)
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(cycle)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated)
}

pub async fn set_no_time(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    cycle: i32,
    no_time: bool,
    at: DateTime<Utc>,
) -> CommunityDbResult<u64> {
    let query = if no_time {
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = 'no_time', reacted_at = $1
         WHERE bot_request_id = $2
           AND coach_discord_id = $3
           AND cycle = $4
           AND reaction IS NULL
        "#
    } else {
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = NULL, reacted_at = NULL
         WHERE bot_request_id = $2
           AND coach_discord_id = $3
           AND cycle = $4
           AND reaction = 'no_time'
           AND $1::timestamptz IS NOT NULL
        "#
    };
    let updated = sqlx::query(query)
        .bind(at)
        .bind(bot_request_id)
        .bind(coach_discord_id.to_string())
        .bind(cycle)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(updated)
}

pub async fn reopen_after_release(
    tx: &mut Transaction<'_, Postgres>,
    bot_request_id: i32,
    at: DateTime<Utc>,
) -> CommunityDbResult<Option<i32>> {
    let cycle = sqlx::query_scalar(
        r#"
        UPDATE coaching.requests
           SET status = 'analyzed',
               assigned_coach_id = NULL,
               reserved_until = NULL,
               cycle = cycle + 1,
               claimed_at = NULL,
               reminder_14_sent_at = NULL,
               handoff_21_at = NULL,
               deadline_start_at = $1,
               updated_at = $1
         WHERE bot_request_id = $2
           AND status = 'matched'
        RETURNING cycle
        "#,
    )
    .bind(at)
    .bind(bot_request_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(cycle)
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;
    use crate::coaching_rework::suggestion_log::{insert_entry, DeliveryChannel, NewLogEntry};
    use chrono::TimeZone;
    use dl_central_db::testing::test_pool;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0)
            .single()
            .unwrap_or_default()
    }

    async fn reaction(pool: &PgPool, coach: u64) -> Option<String> {
        sqlx::query_scalar(
            "SELECT reaction FROM coaching.suggestion_log WHERE bot_request_id = 1 AND coach_discord_id = $1",
        )
        .bind(coach.to_string())
        .fetch_one(pool)
        .await
        .expect("reaction")
    }

    #[tokio::test]
    async fn transitions_follow_claim_release_and_no_time_toggle() {
        let db = test_pool().await.expect("test pool");
        let pool = db.pool();
        sqlx::query(
            r#"
            INSERT INTO coaching.requests(request_uid, bot_request_id, discord_user_id, rank, subrank, status)
            VALUES ('uid-1', 1, 900, 'Oracle', '', 'matched')
            "#,
        )
        .execute(pool)
        .await
        .expect("seed request");
        for coach in [11_u64, 12] {
            let entry = NewLogEntry {
                bot_request_id: 1,
                coach_discord_id: coach,
                kind: LogKind::Suggestion,
                cycle: 0,
                sent_at: t0(),
                channel: DeliveryChannel::Dm,
                reason: None,
                respond_by: None,
            };
            assert!(insert_entry(pool, &entry).await.expect("insert"));
        }
        assert_eq!(
            set_no_time(pool, 1, 12, 0, true, t0())
                .await
                .expect("no time"),
            1
        );
        assert_eq!(reaction(pool, 12).await.as_deref(), Some("no_time"));
        assert_eq!(
            set_no_time(pool, 1, 12, 0, false, t0())
                .await
                .expect("toggle"),
            1
        );
        assert_eq!(reaction(pool, 12).await, None);
        assert_eq!(mark_claimed(pool, 1, 11, 0, t0()).await.expect("claim"), 1);
        assert_eq!(mark_claimed(pool, 1, 13, 0, t0()).await.expect("no row"), 0);
        assert_eq!(
            mark_released(pool, 1, 11, 0, t0()).await.expect("release"),
            1
        );
        assert_eq!(reaction(pool, 11).await.as_deref(), Some("released"));
        let mut tx = pool.begin().await.expect("tx");
        let cycle = reopen_after_release(&mut tx, 1, t0())
            .await
            .expect("reopen");
        tx.commit().await.expect("commit");
        assert_eq!(cycle, Some(1));
        assert_eq!(current_cycle(pool, 1).await.expect("cycle"), 1);
        let mut tx = pool.begin().await.expect("tx");
        let again = reopen_after_release(&mut tx, 1, t0())
            .await
            .expect("reopen again");
        tx.commit().await.expect("commit");
        assert_eq!(again, None);
    }
}
