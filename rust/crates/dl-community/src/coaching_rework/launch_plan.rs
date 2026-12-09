use std::collections::BTreeSet;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use super::suggestion_log::COACH_DISCORD_ID_SQL;
use crate::coaching_requests::{OWNER_EXCLUDE_ID, REQUEST_CHANNEL_ID};
use crate::db::{pg_i64_to_u64, u64_to_i64, CommunityDbResult};

pub const TEST_REQUEST_ID: i32 = 76;
pub const OLD_CARD_CHANNEL_ID: u64 = REQUEST_CHANNEL_ID;
pub const COLLECTED_DM_STEP_PREFIX: &str = "collected_dm:";
pub const OLD_CARD_STEP_PREFIX: &str = "old_card:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRequest {
    pub bot_request_id: i32,
    pub discord_user_id: u64,
    pub discord_username: Option<String>,
    pub status: Option<String>,
    pub hero: Option<String>,
    pub rank: String,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HangingRequest {
    pub request: PlannedRequest,
    pub session_id: String,
    pub coach_discord_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldCard {
    pub bot_request_id: i32,
    pub message_id: u64,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchPlan {
    pub test_request: Option<PlannedRequest>,
    pub open_requests: Vec<PlannedRequest>,
    pub hanging_requests: Vec<HangingRequest>,
    pub role_restore_players: Vec<u64>,
    pub old_cards: Vec<OldCard>,
    pub collected_dm_coaches: Vec<u64>,
    pub welcome_existing_coaches: Vec<u64>,
    pub onboarding_seed_holders: Vec<u64>,
}

const REQUEST_COLUMNS: &str =
    "r.bot_request_id, r.discord_user_id, r.discord_username, r.status, r.hero, r.rank, r.created_at";

fn planned_request(row: &PgRow) -> CommunityDbResult<PlannedRequest> {
    let user: i64 = row.try_get("discord_user_id")?;
    Ok(PlannedRequest {
        bot_request_id: row.try_get("bot_request_id")?,
        discord_user_id: pg_i64_to_u64(user, "coaching.requests.discord_user_id")?,
        discord_username: row.try_get("discord_username")?,
        status: row.try_get("status")?,
        hero: row.try_get("hero")?,
        rank: row.try_get("rank")?,
        created_at: row.try_get("created_at")?,
    })
}

async fn load_test_request(pool: &PgPool) -> CommunityDbResult<Option<PlannedRequest>> {
    let row = sqlx::query(&format!(
        r#"
        SELECT {REQUEST_COLUMNS}
          FROM coaching.requests r
         WHERE r.bot_request_id = $1
           AND COALESCE(r.status, '') NOT IN ('completed', 'cancelled', 'invalid')
        "#
    ))
    .bind(TEST_REQUEST_ID)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(planned_request).transpose()
}

async fn load_open_requests(pool: &PgPool) -> CommunityDbResult<Vec<PlannedRequest>> {
    let rows = sqlx::query(&format!(
        r#"
        SELECT {REQUEST_COLUMNS}
          FROM coaching.requests r
         WHERE r.status = 'analyzed'
           AND r.legacy_migrated_at IS NULL
           AND r.deadline_start_at IS NULL
           AND r.bot_request_id IS NOT NULL
           AND r.bot_request_id <> $1
         ORDER BY r.bot_request_id
        "#
    ))
    .bind(TEST_REQUEST_ID)
    .fetch_all(pool)
    .await?;
    rows.iter().map(planned_request).collect()
}

async fn load_hanging_requests(pool: &PgPool) -> CommunityDbResult<Vec<HangingRequest>> {
    let rows = sqlx::query(&format!(
        r#"
        SELECT DISTINCT ON (r.bot_request_id)
               {REQUEST_COLUMNS}, s.id AS session_id, {COACH_DISCORD_ID_SQL} AS coach_discord_id
          FROM coaching.requests r
          JOIN coaching.sessions s
            ON s.bot_request_id = r.bot_request_id
            OR (
                s.website_request_id IS NOT NULL
                AND r.website_request_id IS NOT NULL
                AND s.website_request_id = r.website_request_id
            )
          LEFT JOIN coaching.coaches c ON c.id = s.coach_id
         WHERE r.status = 'matched'
           AND r.legacy_migrated_at IS NULL
           AND r.deadline_start_at IS NULL
           AND r.bot_request_id IS NOT NULL
           AND r.bot_request_id <> $1
           AND s.status = 'active'
           AND s.voice_started_at IS NULL
         ORDER BY r.bot_request_id, s.created_at DESC NULLS LAST, s.id
        "#
    ))
    .bind(TEST_REQUEST_ID)
    .fetch_all(pool)
    .await?;
    let mut hanging = Vec::with_capacity(rows.len());
    for row in rows {
        let coach: Option<i64> = row.try_get("coach_discord_id")?;
        hanging.push(HangingRequest {
            request: planned_request(&row)?,
            session_id: row.try_get("session_id")?,
            coach_discord_id: coach
                .map(|id| pg_i64_to_u64(id, "coaching.sessions.coach"))
                .transpose()?,
        });
    }
    Ok(hanging)
}

async fn load_old_cards(pool: &PgPool) -> CommunityDbResult<Vec<OldCard>> {
    let rows = sqlx::query(
        r#"
        SELECT r.bot_request_id, r.message_id, r.status
          FROM coaching.requests r
         WHERE r.channel_id = $1
           AND r.message_id IS NOT NULL
           AND r.bot_request_id IS NOT NULL
           AND NOT EXISTS (
               SELECT 1 FROM coaching.launch_steps l
                WHERE l.step = $2 || r.bot_request_id::text
           )
         ORDER BY r.bot_request_id
        "#,
    )
    .bind(u64_to_i64(OLD_CARD_CHANNEL_ID, "old_card_channel_id")?)
    .bind(OLD_CARD_STEP_PREFIX)
    .fetch_all(pool)
    .await?;
    let mut cards = Vec::with_capacity(rows.len());
    for row in rows {
        let message_id: i64 = row.try_get("message_id")?;
        cards.push(OldCard {
            bot_request_id: row.try_get("bot_request_id")?,
            message_id: pg_i64_to_u64(message_id, "coaching.requests.message_id")?,
            status: row.try_get("status")?,
        });
    }
    Ok(cards)
}

const ACTIVE_COACHES_SQL: &str = "SELECT c.discord_user_id FROM coaching.coaches c \
     WHERE c.discord_user_id IS NOT NULL AND c.status = 'active' AND c.discord_user_id <> $1";

fn coach_ids(ids: Vec<i64>) -> CommunityDbResult<Vec<u64>> {
    ids.into_iter()
        .map(|id| pg_i64_to_u64(id, "coaching.coaches.discord_user_id"))
        .collect()
}

async fn load_collected_dm_coaches(pool: &PgPool) -> CommunityDbResult<Vec<u64>> {
    let ids: Vec<i64> = sqlx::query_scalar(&format!(
        r#"
        {ACTIVE_COACHES_SQL}
           AND NOT EXISTS (
               SELECT 1 FROM coaching.launch_steps l
                WHERE l.step = $2 || c.discord_user_id::text
           )
         ORDER BY c.discord_user_id
        "#
    ))
    .bind(u64_to_i64(OWNER_EXCLUDE_ID, "owner_id")?)
    .bind(COLLECTED_DM_STEP_PREFIX)
    .fetch_all(pool)
    .await?;
    coach_ids(ids)
}

async fn load_welcome_existing_coaches(pool: &PgPool) -> CommunityDbResult<Vec<u64>> {
    let ids: Vec<i64> = sqlx::query_scalar(&format!(
        r#"
        {ACTIVE_COACHES_SQL}
           AND NOT EXISTS (
               SELECT 1 FROM coaching.coach_onboarding o
                WHERE o.coach_discord_id = c.discord_user_id::text
                  AND o.welcome_sent_at IS NOT NULL
           )
         ORDER BY c.discord_user_id
        "#
    ))
    .bind(u64_to_i64(OWNER_EXCLUDE_ID, "owner_id")?)
    .fetch_all(pool)
    .await?;
    coach_ids(ids)
}

async fn load_onboarding_seed_holders(pool: &PgPool) -> CommunityDbResult<Vec<u64>> {
    let ids: Vec<i64> = sqlx::query_scalar(&format!(
        r#"
        {ACTIVE_COACHES_SQL}
           AND NOT EXISTS (
               SELECT 1 FROM coaching.coach_onboarding o
                WHERE o.coach_discord_id = c.discord_user_id::text
           )
         ORDER BY c.discord_user_id
        "#
    ))
    .bind(u64_to_i64(OWNER_EXCLUDE_ID, "owner_id")?)
    .fetch_all(pool)
    .await?;
    coach_ids(ids)
}

async fn load_migrated_players(pool: &PgPool) -> CommunityDbResult<Vec<u64>> {
    let ids: Vec<i64> = sqlx::query_scalar(
        r#"
        SELECT DISTINCT discord_user_id
          FROM coaching.requests
         WHERE is_legacy
           AND status IN ('analyzed', 'matched')
           AND discord_user_id IS NOT NULL
        "#,
    )
    .fetch_all(pool)
    .await?;
    ids.into_iter()
        .map(|id| pg_i64_to_u64(id, "coaching.requests.discord_user_id"))
        .collect()
}

fn role_restore_players(
    open: &[PlannedRequest],
    hanging: &[HangingRequest],
    migrated: Vec<u64>,
) -> Vec<u64> {
    open.iter()
        .map(|request| request.discord_user_id)
        .chain(
            hanging
                .iter()
                .filter(|h| h.coach_discord_id.is_some())
                .map(|h| h.request.discord_user_id),
        )
        .chain(migrated)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub async fn load_launch_plan(pool: &PgPool) -> CommunityDbResult<LaunchPlan> {
    let open_requests = load_open_requests(pool).await?;
    let hanging_requests = load_hanging_requests(pool).await?;
    let role_restore_players = role_restore_players(
        &open_requests,
        &hanging_requests,
        load_migrated_players(pool).await?,
    );
    Ok(LaunchPlan {
        test_request: load_test_request(pool).await?,
        open_requests,
        hanging_requests,
        role_restore_players,
        old_cards: load_old_cards(pool).await?,
        collected_dm_coaches: load_collected_dm_coaches(pool).await?,
        welcome_existing_coaches: load_welcome_existing_coaches(pool).await?,
        onboarding_seed_holders: load_onboarding_seed_holders(pool).await?,
    })
}

fn describe_request(request: &PlannedRequest) -> String {
    let created = request.created_at.map_or_else(
        || "unknown".to_string(),
        |at| at.format("%Y-%m-%d").to_string(),
    );
    format!(
        "#{} player {} ({}), status {}, hero {}, rank {}, created {}",
        request.bot_request_id,
        request.discord_user_id,
        request.discord_username.as_deref().unwrap_or("?"),
        request.status.as_deref().unwrap_or("none"),
        request.hero.as_deref().unwrap_or("none"),
        if request.rank.is_empty() {
            "none"
        } else {
            &request.rank
        },
        created,
    )
}

fn push_section<T>(out: &mut String, title: &str, items: &[T], line: impl Fn(&T) -> String) {
    let _ = writeln!(out, "\n{title}: {}", items.len());
    for item in items {
        let _ = writeln!(out, "- {}", line(item));
    }
}

impl LaunchPlan {
    pub fn render_shadow(&self) -> String {
        let mut out = String::from("Coaching launch shadow run (read only, nothing was changed)\n");
        let _ = writeln!(
            out,
            "\nClose test request #{TEST_REQUEST_ID}: {}",
            self.test_request
                .as_ref()
                .map_or_else(|| "nothing to do".to_string(), describe_request)
        );
        push_section(
            &mut out,
            "Open legacy requests, new card in the request channel",
            &self.open_requests,
            describe_request,
        );
        push_section(
            &mut out,
            "Hanging legacy requests, new thread with coach and player mention",
            &self.hanging_requests,
            |hanging| {
                format!(
                    "{}, session {}, coach {}",
                    describe_request(&hanging.request),
                    hanging.session_id,
                    hanging
                        .coach_discord_id
                        .map_or_else(|| "unknown".to_string(), |id| id.to_string())
                )
            },
        );
        let manual: Vec<&HangingRequest> = self
            .hanging_requests
            .iter()
            .filter(|hanging| hanging.coach_discord_id.is_none())
            .collect();
        push_section(
            &mut out,
            "Needs manual action, hanging legacy requests whose coach is unknown (skipped)",
            &manual,
            |hanging| {
                format!(
                    "{}, session {}",
                    describe_request(&hanging.request),
                    hanging.session_id
                )
            },
        );
        push_section(
            &mut out,
            "Players who get the active coaching role back",
            &self.role_restore_players,
            u64::to_string,
        );
        push_section(
            &mut out,
            &format!("Old cards to delete in channel {OLD_CARD_CHANNEL_ID}"),
            &self.old_cards,
            |card| {
                format!(
                    "#{} message {} (status {})",
                    card.bot_request_id,
                    card.message_id,
                    card.status.as_deref().unwrap_or("none")
                )
            },
        );
        push_section(
            &mut out,
            "coach_onboarding_seed, active coaches stored silently as pre-launch holders (the step reads the live role list)",
            &self.onboarding_seed_holders,
            u64::to_string,
        );
        push_section(
            &mut out,
            "collected_dm, not run at launch, coaches for the collected DM",
            &self.collected_dm_coaches,
            u64::to_string,
        );
        push_section(
            &mut out,
            "welcome_existing_coaches, not run at launch, existing coaches for the welcome DM",
            &self.welcome_existing_coaches,
            u64::to_string,
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: i32, user: u64) -> PlannedRequest {
        PlannedRequest {
            bot_request_id: id,
            discord_user_id: user,
            discord_username: Some(format!("user{user}")),
            status: Some("analyzed".to_string()),
            hero: Some("Haze".to_string()),
            rank: "Oracle 3".to_string(),
            created_at: None,
        }
    }

    #[test]
    fn shadow_lists_every_item() {
        let plan = LaunchPlan {
            test_request: Some(request(76, 5)),
            open_requests: vec![request(10, 900)],
            hanging_requests: vec![
                HangingRequest {
                    request: request(20, 901),
                    session_id: "sess-20".to_string(),
                    coach_discord_id: Some(111),
                },
                HangingRequest {
                    request: request(21, 903),
                    session_id: "sess-21".to_string(),
                    coach_discord_id: None,
                },
            ],
            role_restore_players: vec![900, 901],
            old_cards: vec![OldCard {
                bot_request_id: 10,
                message_id: 4242,
                status: Some("analyzed".to_string()),
            }],
            collected_dm_coaches: vec![111, 222],
            welcome_existing_coaches: vec![333],
            onboarding_seed_holders: vec![444],
        };
        let text = plan.render_shadow();
        for needle in [
            "Close test request #76: #76 player 5",
            "new card in the request channel: 1\n- #10 player 900 (user900)",
            "#20 player 901 (user901), status analyzed, hero Haze, rank Oracle 3, created unknown, session sess-20, coach 111",
            "role back: 2\n- 900\n- 901",
            "coach is unknown (skipped): 1\n- #21 player 903 (user903), status analyzed, hero Haze, rank Oracle 3, created unknown, session sess-21",
            "#10 message 4242 (status analyzed)",
            "collected DM: 2\n- 111\n- 222",
            "welcome DM: 1\n- 333",
            "coach_onboarding_seed, active coaches stored silently as pre-launch holders (the step reads the live role list): 1\n- 444",
            "collected_dm, not run at launch",
            "welcome_existing_coaches, not run at launch",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in\n{text}");
        }
        assert!(LaunchPlan::default()
            .render_shadow()
            .contains("#76: nothing to do"));
    }

    #[test]
    fn role_restore_players_are_unique_and_sorted() {
        let hanging = HangingRequest {
            request: request(20, 900),
            session_id: "s".to_string(),
            coach_discord_id: None,
        };
        assert_eq!(
            role_restore_players(
                &[request(11, 902), request(10, 900)],
                &[hanging],
                vec![901, 900]
            ),
            vec![900, 901, 902]
        );
    }
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;
    use dl_central_db::testing::test_pool;

    async fn seed_request(pool: &PgPool, id: i32, user: i64, status: &str) {
        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, discord_user_id, discord_username, rank, subrank,
                hero, status, created_at
            )
            VALUES ($1, $2, $3, $4, 'Oracle 3', '3', 'Haze', $5, NOW())
            "#,
        )
        .bind(format!("uid-{id}"))
        .bind(id)
        .bind(user)
        .bind(format!("user{user}"))
        .bind(status)
        .execute(pool)
        .await
        .expect("seed request");
    }

    async fn exec(pool: &PgPool, sql: &str) {
        sqlx::query(sql).execute(pool).await.expect(sql);
    }

    async fn seed_session(
        pool: &PgPool,
        id: &str,
        request: i32,
        coach: &str,
        status: &str,
        voice: bool,
    ) {
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, status,
                                          voice_started_at, created_at)
            VALUES ($1, $2, $3, 1, $4, CASE WHEN $5 THEN NOW() END, NOW())
            "#,
        )
        .bind(id)
        .bind(request)
        .bind(coach)
        .bind(status)
        .bind(voice)
        .execute(pool)
        .await
        .expect("seed session");
    }

    #[tokio::test]
    async fn launch_plan_predicates_select_exactly_the_legacy_items() {
        let db = test_pool().await.expect("test pool");
        let pool = db.pool();
        seed_request(pool, 76, 5, "analyzed").await;
        seed_request(pool, 10, 900, "analyzed").await;
        seed_request(pool, 11, 903, "analyzed").await;
        seed_request(pool, 12, 904, "analyzed").await;
        seed_request(pool, 13, 902, "analyzed").await;
        seed_request(pool, 20, 900, "matched").await;
        seed_request(pool, 21, 905, "matched").await;
        seed_request(pool, 22, 906, "matched").await;
        seed_request(pool, 23, 907, "matched").await;
        seed_request(pool, 30, 908, "completed").await;
        seed_request(pool, 31, 909, "completed").await;
        exec(
            pool,
            "UPDATE coaching.requests SET legacy_migrated_at = NOW() WHERE bot_request_id = 11",
        )
        .await;
        exec(pool, "UPDATE coaching.requests SET card_channel_id = '1576601921542688828', card_message_id = '77', deadline_start_at = NOW() WHERE bot_request_id = 12").await;
        exec(
            pool,
            "UPDATE coaching.requests SET thread_id = '555', deadline_start_at = NOW() WHERE bot_request_id = 23",
        )
        .await;
        exec(pool, "UPDATE coaching.requests SET channel_id = 1461682293105229979, message_id = 4001 WHERE bot_request_id IN (10, 30)").await;
        exec(pool, "UPDATE coaching.requests SET channel_id = 1461682293105229979 WHERE bot_request_id = 13").await;
        exec(pool, "UPDATE coaching.requests SET channel_id = 123, message_id = 4002 WHERE bot_request_id = 31").await;
        exec(
            pool,
            r#"INSERT INTO coaching.coaches(id, discord_user_id, display_name, status, created_at, updated_at)
               VALUES ('web-a', 111, 'A', 'active', NOW(), NOW()),
                      ('web-b', 222, 'B', 'active', NOW(), NOW()),
                      ('web-c', 333, 'C', 'inactive', NOW(), NOW()),
                      ('web-d', 444, 'D', 'active', NOW(), NOW()),
                      ('web-o', 662995601738170389, 'Owner', 'active', NOW(), NOW())"#,
        )
        .await;
        exec(
            pool,
            "INSERT INTO coaching.launch_steps(step, done_at) VALUES ('collected_dm:222', NOW())",
        )
        .await;
        exec(
            pool,
            r#"INSERT INTO coaching.coach_onboarding(coach_discord_id, role_seen_at, welcome_sent_at)
               VALUES ('222', NOW(), NOW()), ('444', NOW(), NULL)"#,
        )
        .await;
        seed_session(pool, "s20", 20, "web-a", "active", false).await;
        seed_session(pool, "s21", 21, "web-a", "active", true).await;
        seed_session(pool, "s22", 22, "222", "completed", false).await;
        seed_session(pool, "s23", 23, "web-a", "active", false).await;

        let plan = load_launch_plan(pool).await.expect("plan");

        let test = plan.test_request.clone().expect("test request");
        assert_eq!((test.bot_request_id, test.discord_user_id), (76, 5));
        assert_eq!(test.rank, "Oracle 3");
        let open: Vec<i32> = plan
            .open_requests
            .iter()
            .map(|r| r.bot_request_id)
            .collect();
        assert_eq!(open, vec![10, 13]);
        let hanging: Vec<(i32, &str, Option<u64>)> = plan
            .hanging_requests
            .iter()
            .map(|h| {
                (
                    h.request.bot_request_id,
                    h.session_id.as_str(),
                    h.coach_discord_id,
                )
            })
            .collect();
        assert_eq!(hanging, vec![(20, "s20", Some(111))]);
        assert_eq!(plan.role_restore_players, vec![900, 902]);
        let cards: Vec<(i32, u64)> = plan
            .old_cards
            .iter()
            .map(|c| (c.bot_request_id, c.message_id))
            .collect();
        assert_eq!(cards, vec![(10, 4001), (30, 4001)]);
        assert_eq!(plan.collected_dm_coaches, vec![111, 444]);
        assert_eq!(plan.welcome_existing_coaches, vec![111, 444]);

        exec(
            pool,
            "UPDATE coaching.requests SET status = 'cancelled' WHERE bot_request_id = 76",
        )
        .await;
        let after = load_launch_plan(pool).await.expect("plan after close");
        assert!(after.test_request.is_none());
    }
}
