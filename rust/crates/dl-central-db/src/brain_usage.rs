use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Europe::Berlin;
use sqlx::PgPool;

use crate::CentralDbError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSubject {
    DiscordUser(u64),
}

impl UsageSubject {
    fn scope(self) -> &'static str {
        match self {
            Self::DiscordUser(_) => "discord_user",
        }
    }

    fn id(self) -> Result<i64, CentralDbError> {
        let Self::DiscordUser(id) = self;
        i64::try_from(id)
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| CentralDbError::InvalidInput("Brain-Nutzungssubjekt ungültig".into()))
    }

    fn privacy_user(self) -> Option<i64> {
        match self {
            Self::DiscordUser(id) => i64::try_from(id).ok(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DailyUse {
    Counted { used: u64 },
    OptedOut,
    Exhausted,
}

pub fn usage_day(now: DateTime<Utc>) -> NaiveDate {
    now.with_timezone(&Berlin).date_naive()
}

pub async fn brain_withheld(pool: &PgPool, user_id: u64) -> Result<bool, CentralDbError> {
    let user_id = UsageSubject::DiscordUser(user_id).id()?;
    let sql = format!(
        "SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id = $1 AND {})",
        crate::PRIVACY_HIDDEN_PREDICATE
    );
    Ok(sqlx::query_scalar(&sql)
        .bind(user_id)
        .fetch_one(pool)
        .await?)
}

pub async fn take_daily_use(
    pool: &PgPool,
    subject: UsageSubject,
    day: NaiveDate,
    limit: u64,
) -> Result<DailyUse, CentralDbError> {
    let subject_id = subject.id()?;
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut tx = pool.begin().await?;
    if let Some(user_id) = subject.privacy_user() {
        if crate::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tx.commit().await?;
            return Ok(DailyUse::OptedOut);
        }
    }
    if limit < 1 {
        tx.commit().await?;
        return Ok(DailyUse::Exhausted);
    }
    sqlx::query("DELETE FROM bot.brain_daily_usage WHERE day < $1")
        .bind(day)
        .execute(&mut *tx)
        .await?;
    let used: Option<i64> = sqlx::query_scalar(
        "INSERT INTO bot.brain_daily_usage AS usage (scope, subject_id, day, used)
         VALUES ($1, $2, $3, 1)
         ON CONFLICT (scope, subject_id, day)
         DO UPDATE SET used = usage.used + 1
          WHERE usage.used < $4
         RETURNING used",
    )
    .bind(subject.scope())
    .bind(subject_id)
    .bind(day)
    .bind(limit)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match used {
        Some(used) => DailyUse::Counted {
            used: u64::try_from(used).unwrap_or_default(),
        },
        None => DailyUse::Exhausted,
    })
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    fn day(value: &str) -> NaiveDate {
        NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap_or_default()
    }

    #[tokio::test]
    async fn limit_counts_per_user_and_day_and_never_passes_the_limit() -> Result<(), CentralDbError>
    {
        let db = crate::testing::test_pool().await?;
        let pool = db.pool();
        let today = day("2026-12-10");
        let user = UsageSubject::DiscordUser(41);
        for used in 1..=3 {
            assert_eq!(
                take_daily_use(pool, user, today, 3).await?,
                DailyUse::Counted { used }
            );
        }
        for _ in 0..3 {
            assert_eq!(
                take_daily_use(pool, user, today, 3).await?,
                DailyUse::Exhausted
            );
        }
        assert_eq!(
            take_daily_use(pool, user, today, 5).await?,
            DailyUse::Counted { used: 4 }
        );
        assert_eq!(
            take_daily_use(pool, UsageSubject::DiscordUser(42), today, 3).await?,
            DailyUse::Counted { used: 1 }
        );
        let tomorrow = day("2026-12-11");
        assert_eq!(
            take_daily_use(pool, user, tomorrow, 3).await?,
            DailyUse::Counted { used: 1 }
        );
        let old_days: i64 =
            sqlx::query_scalar("SELECT count(*) FROM bot.brain_daily_usage WHERE day < $1")
                .bind(tomorrow)
                .fetch_one(pool)
                .await?;
        assert_eq!(old_days, 0);
        Ok(())
    }

    #[tokio::test]
    async fn parallel_questions_never_exceed_the_limit() -> Result<(), CentralDbError> {
        let db = crate::testing::test_pool().await?;
        let pool = db.pool().clone();
        let today = day("2026-12-10");
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let pool = pool.clone();
            tasks.spawn(async move {
                take_daily_use(&pool, UsageSubject::DiscordUser(7), today, 5).await
            });
        }
        let mut counted = 0;
        let mut exhausted = 0;
        while let Some(result) = tasks.join_next().await {
            match result.map_err(|error| CentralDbError::InvalidInput(error.to_string()))?? {
                DailyUse::Counted { .. } => counted += 1,
                DailyUse::Exhausted => exhausted += 1,
                DailyUse::OptedOut => {}
            }
        }
        assert_eq!((counted, exhausted), (5, 15));
        Ok(())
    }

    #[tokio::test]
    async fn opted_out_member_is_withheld_without_a_stored_count() -> Result<(), CentralDbError> {
        let db = crate::testing::test_pool().await?;
        let pool = db.pool();
        crate::testing::block_member(pool, 9, false).await?;
        assert_eq!(
            take_daily_use(pool, UsageSubject::DiscordUser(9), day("2026-12-10"), 1).await?,
            DailyUse::OptedOut
        );
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM bot.brain_daily_usage")
            .fetch_one(pool)
            .await?;
        assert_eq!(rows, 0);
        Ok(())
    }

    #[tokio::test]
    async fn opted_out_and_deleted_members_are_withheld() -> Result<(), CentralDbError> {
        let db = crate::testing::test_pool().await?;
        let pool = db.pool();
        crate::testing::block_member(pool, 9, false).await?;
        crate::testing::block_member(pool, 10, true).await?;
        assert!(brain_withheld(pool, 9).await?);
        assert!(brain_withheld(pool, 10).await?);
        assert!(!brain_withheld(pool, 11).await?);
        Ok(())
    }
}
