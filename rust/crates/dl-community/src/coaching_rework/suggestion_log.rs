use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{PgPool, Row};

use super::deadlines::OpenWindow;
use super::matching::{CoachProfile, MatchReason};
use crate::db::{pg_i64_to_u64, CommunityDbResult};

pub(crate) const COACH_DISCORD_ID_SQL: &str =
    "COALESCE(c.discord_user_id, CASE WHEN s.coach_id ~ '^[0-9]{1,19}$' THEN CASE WHEN s.coach_id::numeric <= 9223372036854775807 THEN s.coach_id::bigint END END)";

const CHAIN_KINDS_SQL: &str = "('assignment', 'handoff', 'owner_fallback')";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Suggestion,
    Wish,
    Assignment,
    Handoff,
    OwnerFallback,
}

impl LogKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LogKind::Suggestion => "suggestion",
            LogKind::Wish => "wish",
            LogKind::Assignment => "assignment",
            LogKind::Handoff => "handoff",
            LogKind::OwnerFallback => "owner_fallback",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [
            LogKind::Suggestion,
            LogKind::Wish,
            LogKind::Assignment,
            LogKind::Handoff,
            LogKind::OwnerFallback,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryChannel {
    Dm,
    Mention,
}

impl DeliveryChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryChannel::Dm => "dm",
            DeliveryChannel::Mention => "mention",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    Claimed,
    NoTime,
    Released,
}

impl Reaction {
    pub fn as_str(self) -> &'static str {
        match self {
            Reaction::Claimed => "claimed",
            Reaction::NoTime => "no_time",
            Reaction::Released => "released",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLogEntry {
    pub bot_request_id: i32,
    pub coach_discord_id: u64,
    pub kind: LogKind,
    pub cycle: i32,
    pub sent_at: DateTime<Utc>,
    pub channel: DeliveryChannel,
    pub reason: Option<MatchReason>,
    pub respond_by: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpiredWindow {
    pub bot_request_id: i32,
    pub coach_discord_id: u64,
    pub kind: LogKind,
    pub cycle: i32,
    pub respond_by: DateTime<Utc>,
}

fn parse_discord_id(value: &str) -> Option<u64> {
    let parsed = value.trim().parse::<u64>().ok();
    if parsed.is_none() {
        tracing::warn!(
            value,
            "coaching.suggestion_log coach_discord_id ist keine Discord-ID"
        );
    }
    parsed
}

pub async fn insert_entry(pool: &PgPool, entry: &NewLogEntry) -> CommunityDbResult<bool> {
    let inserted = sqlx::query(
        r#"
        INSERT INTO coaching.suggestion_log(
            bot_request_id, coach_discord_id, kind, cycle, sent_at, channel, reason, respond_by
        )
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (bot_request_id, coach_discord_id, kind, cycle) DO NOTHING
        RETURNING id
        "#,
    )
    .bind(entry.bot_request_id)
    .bind(entry.coach_discord_id.to_string())
    .bind(entry.kind.as_str())
    .bind(entry.cycle)
    .bind(entry.sent_at)
    .bind(entry.channel.as_str())
    .bind(entry.reason.map(MatchReason::as_str))
    .bind(entry.respond_by)
    .fetch_optional(pool)
    .await?;
    Ok(inserted.is_some())
}

pub async fn set_reaction(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    kind: LogKind,
    cycle: i32,
    reaction: Reaction,
    reacted_at: DateTime<Utc>,
) -> CommunityDbResult<bool> {
    let updated = sqlx::query(
        r#"
        UPDATE coaching.suggestion_log
           SET reaction = $1, reacted_at = $2
         WHERE bot_request_id = $3
           AND coach_discord_id = $4
           AND kind = $5
           AND cycle = $6
           AND reaction IS NULL
        "#,
    )
    .bind(reaction.as_str())
    .bind(reacted_at)
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(kind.as_str())
    .bind(cycle)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated > 0)
}

pub async fn current_cycle(pool: &PgPool, bot_request_id: i32) -> CommunityDbResult<i32> {
    let cycle: Option<i32> =
        sqlx::query_scalar("SELECT cycle FROM coaching.requests WHERE bot_request_id = $1")
            .bind(bot_request_id)
            .fetch_optional(pool)
            .await?;
    Ok(cycle.unwrap_or(0))
}

pub async fn delete_entry(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    kind: LogKind,
    cycle: i32,
) -> CommunityDbResult<()> {
    sqlx::query(
        r#"
        DELETE FROM coaching.suggestion_log
         WHERE bot_request_id = $1
           AND coach_discord_id = $2
           AND kind = $3
           AND cycle = $4
        "#,
    )
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(kind.as_str())
    .bind(cycle)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_mention(
    pool: &PgPool,
    bot_request_id: i32,
    coach_discord_id: u64,
    kind: LogKind,
    cycle: i32,
) -> CommunityDbResult<()> {
    sqlx::query(
        r#"
        UPDATE coaching.suggestion_log
           SET channel = 'mention'
         WHERE bot_request_id = $1
           AND coach_discord_id = $2
           AND kind = $3
           AND cycle = $4
        "#,
    )
    .bind(bot_request_id)
    .bind(coach_discord_id.to_string())
    .bind(kind.as_str())
    .bind(cycle)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn expired_windows(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> CommunityDbResult<Vec<ExpiredWindow>> {
    let rows = sqlx::query(&format!(
        r#"
        WITH current_cycle AS (
            SELECT bot_request_id, cycle
              FROM coaching.requests
             WHERE bot_request_id IS NOT NULL
        ),
        chain AS (
            SELECT l.bot_request_id, l.coach_discord_id, l.kind, l.cycle, l.reaction, l.respond_by,
                   ROW_NUMBER() OVER (
                       PARTITION BY l.bot_request_id ORDER BY l.sent_at DESC, l.id DESC
                   ) AS position
              FROM coaching.suggestion_log l
              JOIN current_cycle cc
                ON cc.bot_request_id = l.bot_request_id AND cc.cycle = l.cycle
             WHERE l.kind IN {CHAIN_KINDS_SQL}
        )
        SELECT bot_request_id, coach_discord_id, kind, cycle, respond_by
          FROM chain
         WHERE position = 1
           AND reaction IS NULL
           AND respond_by IS NOT NULL
           AND respond_by <= $1
         ORDER BY respond_by, bot_request_id
        "#
    ))
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut windows = Vec::with_capacity(rows.len());
    for row in rows {
        let coach: String = row.try_get("coach_discord_id")?;
        let kind: String = row.try_get("kind")?;
        let (Some(coach_discord_id), Some(kind)) =
            (parse_discord_id(&coach), LogKind::parse(&kind))
        else {
            continue;
        };
        windows.push(ExpiredWindow {
            bot_request_id: row.try_get("bot_request_id")?,
            coach_discord_id,
            kind,
            cycle: row.try_get("cycle")?,
            respond_by: row.try_get("respond_by")?,
        });
    }
    Ok(windows)
}

pub async fn open_window(
    pool: &PgPool,
    bot_request_id: i32,
    cycle: i32,
) -> CommunityDbResult<Option<OpenWindow>> {
    let row = sqlx::query(&format!(
        r#"
        SELECT coach_discord_id, reaction, respond_by
          FROM coaching.suggestion_log
         WHERE bot_request_id = $1 AND cycle = $2 AND kind IN {CHAIN_KINDS_SQL}
         ORDER BY sent_at DESC, id DESC
         LIMIT 1
        "#
    ))
    .bind(bot_request_id)
    .bind(cycle)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let reaction: Option<String> = row.try_get("reaction")?;
    let respond_by: Option<DateTime<Utc>> = row.try_get("respond_by")?;
    let coach: String = row.try_get("coach_discord_id")?;
    Ok(match (reaction, respond_by, parse_discord_id(&coach)) {
        (None, Some(respond_by), Some(coach_discord_id)) => Some(OpenWindow {
            coach_discord_id,
            respond_by,
        }),
        _ => None,
    })
}

pub async fn chain_started(
    pool: &PgPool,
    bot_request_id: i32,
    cycle: i32,
) -> CommunityDbResult<bool> {
    let started: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM coaching.suggestion_log
             WHERE bot_request_id = $1 AND cycle = $2
               AND kind IN ('assignment', 'owner_fallback')
        )
        "#,
    )
    .bind(bot_request_id)
    .bind(cycle)
    .fetch_one(pool)
    .await?;
    Ok(started)
}

pub async fn tried_coaches(
    pool: &PgPool,
    bot_request_id: i32,
    cycle: i32,
    kind: LogKind,
) -> CommunityDbResult<Vec<u64>> {
    let rows: Vec<String> = sqlx::query_scalar(
        r#"
        SELECT coach_discord_id FROM coaching.suggestion_log
         WHERE bot_request_id = $1 AND cycle = $2 AND kind = $3
         ORDER BY coach_discord_id
        "#,
    )
    .bind(bot_request_id)
    .bind(cycle)
    .bind(kind.as_str())
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().filter_map(|id| parse_discord_id(id)).collect())
}

pub async fn owner_tried(
    pool: &PgPool,
    bot_request_id: i32,
    cycle: i32,
) -> CommunityDbResult<bool> {
    let tried: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM coaching.suggestion_log
             WHERE bot_request_id = $1 AND cycle = $2 AND kind = 'owner_fallback'
        )
        "#,
    )
    .bind(bot_request_id)
    .bind(cycle)
    .fetch_one(pool)
    .await?;
    Ok(tried)
}

pub async fn load_coach_profiles(pool: &PgPool) -> CommunityDbResult<Vec<CoachProfile>> {
    let rows = sqlx::query(
        r#"
        SELECT discord_user_id, main_heroes, wanted_heroes, rank_min, rank_max,
               coach_experience, time_keys, vacation_from, vacation_until
          FROM coaching.coaches
         WHERE discord_user_id IS NOT NULL AND status = 'active'
         ORDER BY discord_user_id
        "#,
    )
    .fetch_all(pool)
    .await?;
    let mut profiles = Vec::with_capacity(rows.len());
    for row in rows {
        let discord_id: i64 = row.try_get("discord_user_id")?;
        profiles.push(CoachProfile {
            discord_id: pg_i64_to_u64(discord_id, "coaching.coaches.discord_user_id")?,
            main_heroes: row.try_get("main_heroes")?,
            wanted_heroes: row.try_get("wanted_heroes")?,
            rank_min: row.try_get("rank_min")?,
            rank_max: row.try_get("rank_max")?,
            coach_experience: row.try_get("coach_experience")?,
            time_keys: row.try_get("time_keys")?,
            vacation_from: row.try_get::<Option<NaiveDate>, _>("vacation_from")?,
            vacation_until: row.try_get::<Option<NaiveDate>, _>("vacation_until")?,
        });
    }
    Ok(profiles)
}

pub async fn running_coachings(pool: &PgPool) -> CommunityDbResult<HashMap<u64, u32>> {
    let rows = sqlx::query(&format!(
        r#"
        SELECT coach, COUNT(*) AS running
          FROM (
            SELECT {COACH_DISCORD_ID_SQL} AS coach
              FROM coaching.sessions s
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE s.status = 'active'
          ) active
         WHERE coach IS NOT NULL
         GROUP BY coach
        "#
    ))
    .fetch_all(pool)
    .await?;
    let mut running = HashMap::with_capacity(rows.len());
    for row in rows {
        let coach: i64 = row.try_get("coach")?;
        let count: i64 = row.try_get("running")?;
        running.insert(
            pg_i64_to_u64(coach, "coaching.sessions.coach")?,
            u32::try_from(count).unwrap_or(u32::MAX),
        );
    }
    Ok(running)
}

pub async fn no_time_coaches(pool: &PgPool, bot_request_id: i32) -> CommunityDbResult<Vec<u64>> {
    let rows: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT coach_discord_id FROM coaching.request_opt_outs
         WHERE bot_request_id = $1
         ORDER BY coach_discord_id
        "#,
    )
    .bind(bot_request_id)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|id| pg_i64_to_u64(id, "coaching.request_opt_outs.coach_discord_id"))
        .collect()
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    use dl_central_db::testing::test_pool;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0)
            .single()
            .unwrap_or_default()
    }

    async fn seed_request(pool: &PgPool, id: i32) {
        sqlx::query(
            r#"
            INSERT INTO coaching.requests(request_uid, bot_request_id, discord_user_id, rank, subrank, status)
            VALUES ($1, $2, 900, 'Oracle', '', 'analyzed')
            "#,
        )
        .bind(format!("uid-{id}"))
        .bind(id)
        .execute(pool)
        .await
        .expect("seed request");
    }

    fn entry(
        request: i32,
        coach: u64,
        kind: LogKind,
        cycle: i32,
        sent: DateTime<Utc>,
        window: bool,
    ) -> NewLogEntry {
        NewLogEntry {
            bot_request_id: request,
            coach_discord_id: coach,
            kind,
            cycle,
            sent_at: sent,
            channel: DeliveryChannel::Dm,
            reason: None,
            respond_by: window.then(|| sent + Duration::hours(24)),
        }
    }

    #[tokio::test]
    async fn insert_is_idempotent_and_first_reaction_wins() {
        let db = test_pool().await.expect("test pool");
        let pool = db.pool();
        seed_request(pool, 1).await;
        let coach = 1494372744286965941;
        let mut first = entry(1, coach, LogKind::Suggestion, 0, t0(), false);
        first.reason = Some(MatchReason::EmptyProfile);
        assert!(insert_entry(pool, &first).await.expect("insert"));
        assert!(!insert_entry(pool, &first).await.expect("insert again"));
        let claimed = set_reaction(
            pool,
            1,
            coach,
            LogKind::Suggestion,
            0,
            Reaction::Claimed,
            t0(),
        );
        assert!(claimed.await.expect("react"));
        let late = set_reaction(
            pool,
            1,
            coach,
            LogKind::Suggestion,
            0,
            Reaction::NoTime,
            t0(),
        );
        assert!(!late.await.expect("react again"));
        let (reason, reaction): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT reason, reaction FROM coaching.suggestion_log WHERE bot_request_id = 1",
        )
        .fetch_one(pool)
        .await
        .expect("row");
        assert_eq!(reason.as_deref(), Some("empty_profile"));
        assert_eq!(reaction.as_deref(), Some("claimed"));
    }

    #[tokio::test]
    async fn windows_follow_the_chain_tail_of_the_current_cycle() {
        let db = test_pool().await.expect("test pool");
        let pool = db.pool();
        seed_request(pool, 1).await;
        seed_request(pool, 2).await;
        let start = t0();
        for row in [
            entry(1, 11, LogKind::Assignment, 0, start, true),
            entry(
                1,
                12,
                LogKind::Assignment,
                0,
                start + Duration::hours(24),
                true,
            ),
            entry(2, 21, LogKind::Assignment, 0, start, true),
            entry(
                2,
                22,
                LogKind::Suggestion,
                1,
                start + Duration::hours(2),
                false,
            ),
        ] {
            assert!(insert_entry(pool, &row).await.expect("insert"));
        }
        sqlx::query("UPDATE coaching.requests SET cycle = 1 WHERE bot_request_id = 2")
            .execute(pool)
            .await
            .expect("advance cycle");

        let early = expired_windows(pool, start + Duration::hours(30)).await;
        assert!(early.expect("windows").is_empty());
        let expired = expired_windows(pool, start + Duration::hours(48)).await;
        assert_eq!(
            expired.expect("windows"),
            vec![ExpiredWindow {
                bot_request_id: 1,
                coach_discord_id: 12,
                kind: LogKind::Assignment,
                cycle: 0,
                respond_by: start + Duration::hours(48),
            }]
        );
        assert_eq!(
            open_window(pool, 1, 0).await.expect("open window"),
            Some(OpenWindow {
                coach_discord_id: 12,
                respond_by: start + Duration::hours(48),
            })
        );
        assert_eq!(current_cycle(pool, 1).await.expect("cycle"), 0);
        assert_eq!(current_cycle(pool, 2).await.expect("cycle"), 1);
        assert_eq!(current_cycle(pool, 3).await.expect("cycle"), 0);
        assert!(chain_started(pool, 1, 0).await.expect("started"));
        assert!(!chain_started(pool, 2, 1).await.expect("not started"));
        let tried = tried_coaches(pool, 1, 0, LogKind::Assignment).await;
        assert_eq!(tried.expect("tried"), vec![11, 12]);
        assert!(!owner_tried(pool, 1, 0).await.expect("owner"));

        let owner_sent = start + Duration::hours(49);
        let owner = entry(
            1,
            662995601738170389,
            LogKind::OwnerFallback,
            0,
            owner_sent,
            false,
        );
        assert!(insert_entry(pool, &owner).await.expect("owner insert"));
        assert!(owner_tried(pool, 1, 0).await.expect("owner"));
        let after = expired_windows(pool, start + Duration::hours(72)).await;
        assert!(after.expect("windows").is_empty());
        assert_eq!(open_window(pool, 1, 0).await.expect("window"), None);
    }

    #[tokio::test]
    async fn loaders_read_profiles_running_coachings_and_no_time() {
        let db = test_pool().await.expect("test pool");
        let pool = db.pool();
        seed_request(pool, 1).await;
        sqlx::query(
            r#"
            INSERT INTO coaching.coaches(id, discord_user_id, display_name, status, main_heroes,
                                         wanted_heroes, rank_min, rank_max, coach_experience,
                                         time_keys, vacation_from, vacation_until)
            VALUES ('web-a', 111, 'A', 'active', '{Haze}', '{Vindicta}', 'Seeker', 'Oracle',
                    'einige', '{flexibel}', '2026-12-01', '2026-12-05'),
                   ('web-b', 222, 'B', 'active', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL),
                   ('web-c', 333, 'C', 'inactive', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL)
            "#,
        )
        .execute(pool)
        .await
        .expect("coaches");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, status)
            VALUES ('s1', 1, 'web-a', 900, 'active'),
                   ('s2', 1, '222', 901, 'active'),
                   ('s3', 1, '222', 902, 'active'),
                   ('s4', 1, 'web-a', 903, 'completed'),
                   ('s5', 1, 'not-a-coach', 904, 'active')
            "#,
        )
        .execute(pool)
        .await
        .expect("sessions");
        sqlx::query(
            r#"
            INSERT INTO coaching.request_opt_outs(bot_request_id, coach_discord_id, created_at)
            VALUES (1, 222, NOW()), (1, 111, NOW())
            "#,
        )
        .execute(pool)
        .await
        .expect("opt outs");

        let profiles = load_coach_profiles(pool).await.expect("profiles");
        let ids: Vec<u64> = profiles.iter().map(|p| p.discord_id).collect();
        assert_eq!(ids, vec![111, 222]);
        assert_eq!(profiles[0].main_heroes, vec!["Haze".to_string()]);
        assert_eq!(profiles[0].rank_max.as_deref(), Some("Oracle"));
        assert_eq!(
            profiles[0].vacation_until,
            NaiveDate::from_ymd_opt(2026, 12, 5)
        );
        assert!(super::super::matching::profile_complete(&profiles[0]));

        let running = running_coachings(pool).await.expect("running");
        assert_eq!(running.get(&111), Some(&1));
        assert_eq!(running.get(&222), Some(&2));
        assert_eq!(running.len(), 2);
        let no_time = no_time_coaches(pool, 1).await.expect("no time");
        assert_eq!(no_time, vec![111, 222]);
    }
}
