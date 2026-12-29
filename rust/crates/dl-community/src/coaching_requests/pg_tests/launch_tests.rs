use super::flow_tests::flow_coaching;
use super::*;
use crate::coaching_rework::launch_plan::TEST_REQUEST_ID;
use crate::coaching_rework::texts;

const COACH_A: u64 = 111;
const COACH_B: u64 = 222;
const OPEN_PLAYER: u64 = 901;
const HANGING_PLAYER: u64 = 902;
pub(super) const OPEN_REQUEST: i32 = 30;
const HANGING_REQUEST: i32 = 31;
const OLD_CARD_MESSAGE: u64 = 7001;

pub(super) async fn exec(db: &TestDb, sql: &str) {
    sqlx::query(sql)
        .execute(db.pool())
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
}

async fn seed_request(db: &TestDb, id: i32, user: u64, status: &str, old_card: Option<u64>) {
    sqlx::query(
        r#"
        INSERT INTO coaching.requests(
            request_uid, bot_request_id, discord_user_id, discord_username, rank, subrank,
            hero, status, created_at, channel_id, message_id
        )
        VALUES ($1, $2, $3, $4, 'Oracle 3', '3', 'Haze', $5, NOW(), $6, $7)
        "#,
    )
    .bind(format!("uid-{id}"))
    .bind(id)
    .bind(i64::try_from(user).expect("user fits bigint"))
    .bind(format!("user{user}"))
    .bind(status)
    .bind(old_card.map(|_| i64::try_from(REQUEST_CHANNEL_ID).expect("channel fits bigint")))
    .bind(old_card.map(|id| i64::try_from(id).expect("message fits bigint")))
    .execute(db.pool())
    .await
    .expect("seed request");
}

pub(super) async fn seed_legacy_world(db: &TestDb) {
    exec(
        db,
        r#"INSERT INTO coaching.coaches(id, discord_user_id, display_name, status, created_at, updated_at)
           VALUES ('web-a', 111, 'A', 'active', NOW(), NOW()),
                  ('web-b', 222, 'B', 'active', NOW(), NOW()),
                  ('web-o', 662995601738170389, 'Owner', 'active', NOW(), NOW())"#,
    )
    .await;
    seed_request(db, TEST_REQUEST_ID, 5, "analyzed", None).await;
    seed_request(
        db,
        OPEN_REQUEST,
        OPEN_PLAYER,
        "analyzed",
        Some(OLD_CARD_MESSAGE),
    )
    .await;
    seed_request(db, HANGING_REQUEST, HANGING_PLAYER, "matched", None).await;
    exec(
        db,
        r#"INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, status, created_at)
           VALUES ('s31', 31, 'web-a', 902, 'active', NOW())"#,
    )
    .await;
}

pub(super) fn set_role_members(port: &MockCoachingPort, members: &[u64]) {
    let mut ids = port.coach_ids.lock().expect("coach_ids lock");
    ids.clear();
    ids.extend_from_slice(members);
}

async fn table_snapshot(db: &TestDb, table: &str) -> String {
    sqlx::query_scalar(&format!(
        "SELECT COALESCE(string_agg(to_jsonb(t)::text, '|' ORDER BY to_jsonb(t)::text), '') FROM {table} t"
    ))
    .fetch_one(db.pool())
    .await
    .expect("snapshot")
}

async fn db_snapshot(db: &TestDb) -> Vec<String> {
    let mut snapshot = Vec::new();
    for table in [
        "coaching.requests",
        "coaching.sessions",
        "coaching.launch_steps",
        "coaching.coach_onboarding",
    ] {
        snapshot.push(table_snapshot(db, table).await);
    }
    snapshot
}

async fn run_all_steps(coaching: &CoachingRequests) -> Vec<LaunchStepOutcome> {
    let mut outcomes = Vec::new();
    for step in LAUNCH_STEPS {
        outcomes.push(coaching.run_launch_step(step).await.expect(step));
    }
    outcomes
}

pub(super) fn dm_texts_to(port: &MockCoachingPort, user_id: u64) -> Vec<String> {
    port.dm_messages
        .lock()
        .expect("dm_messages lock")
        .iter()
        .filter(|(id, _, _)| *id == user_id)
        .filter_map(|(_, _, body)| body["content"].as_str().map(str::to_string))
        .collect()
}

fn collected(coach: u64, open: usize) -> String {
    texts::collected_dm(
        &format!("Coach {coach}"),
        &format!("<#{COACHING_REQUESTS_CHANNEL_ID}>"),
        open,
    )
}

pub(super) fn welcome(coach: u64) -> String {
    texts::welcome_dm(
        &format!("Coach {coach}"),
        &format!("<#{COACHING_REQUESTS_CHANNEL_ID}>"),
    )
}

async fn request_state(
    db: &TestDb,
    id: i32,
) -> (
    Option<String>,
    bool,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
) {
    sqlx::query_as(
        r#"
        SELECT status, is_legacy, deadline_start_at, legacy_migrated_at
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .expect("request state")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn launch_shadow_lists_the_plan_and_changes_nothing() {
    let (db, port, _coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    let before = db_snapshot(&db).await;

    let report = launch_shadow(db.pool()).await.expect("shadow");

    assert_eq!(db_snapshot(&db).await, before);
    assert!(report.contains("#30 player 901"));
    assert!(report.contains("#31 player 902"));
    assert!(report.contains("#76 player 5"));
    assert!(port.cards.lock().expect("cards lock").is_empty());
    assert!(port.posted.lock().expect("posted lock").is_empty());
    assert!(port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .is_empty());
    assert!(port.deleted.lock().expect("deleted lock").is_empty());
    assert!(port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .is_empty());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn launch_execute_twice_equals_execute_once() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    set_role_members(&port, &[COACH_A, COACH_B]);
    let launch_at = clock.now();

    let first = run_all_steps(&coaching).await;
    clock.advance(chrono::Duration::hours(1));
    let second = run_all_steps(&coaching).await;
    sqlx::query("UPDATE coaching.launch_steps SET done_at = NULL WHERE step = ANY($1)")
        .bind(LAUNCH_STEPS.to_vec())
        .execute(db.pool())
        .await
        .expect("reopen steps");
    let rerun = run_all_steps(&coaching).await;
    for (step, outcome) in LAUNCH_STEPS.iter().zip(&rerun) {
        let expected = usize::from(*step == "role_back") * 2;
        assert_eq!(
            *outcome,
            LaunchStepOutcome::Done {
                items: expected,
                manual: Vec::new()
            },
            "{step}"
        );
    }

    assert!(first
        .iter()
        .all(|outcome| matches!(outcome, LaunchStepOutcome::Done { .. })));
    assert!(second
        .iter()
        .all(|outcome| *outcome == LaunchStepOutcome::AlreadyDone));

    let (status, _, _, _) = request_state(&db, TEST_REQUEST_ID).await;
    assert_eq!(status.as_deref(), Some("cancelled"));

    let cards = port.cards.lock().expect("cards lock").clone();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].request_id, OPEN_REQUEST);
    assert_eq!(cards[0].channel_id, COACHING_REQUESTS_CHANNEL_ID);
    assert_eq!(
        request_state(&db, OPEN_REQUEST).await,
        (
            Some("analyzed".to_string()),
            true,
            Some(launch_at),
            Some(launch_at)
        )
    );
    assert_eq!(
        request_state(&db, HANGING_REQUEST).await,
        (
            Some("matched".to_string()),
            true,
            Some(launch_at),
            Some(launch_at)
        )
    );

    let legacy_text =
        texts::legacy_thread_message(&format!("<@{COACH_A}>"), &format!("<@{HANGING_PLAYER}>"));
    let posted = port.posted.lock().expect("posted lock").clone();
    let legacy_posts: Vec<_> = posted
        .iter()
        .filter(|call| call.body["content"].as_str() == Some(legacy_text.as_str()))
        .collect();
    assert_eq!(legacy_posts.len(), 1);
    assert_eq!(legacy_posts[0].mention_users, vec![COACH_A, HANGING_PLAYER]);
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
    let thread_id: Option<i64> =
        sqlx::query_scalar("SELECT discord_thread_id FROM coaching.sessions WHERE id = 's31'")
            .fetch_one(db.pool())
            .await
            .expect("session thread");
    assert_eq!(
        thread_id.and_then(|id| u64::try_from(id).ok()),
        Some(legacy_posts[0].channel_id)
    );

    let restored: Vec<u64> = port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .filter(|(_, _, role, _)| *role == COACHING_ACTIVE_ROLE_ID)
        .map(|(_, user, _, _)| *user)
        .collect();
    assert_eq!(
        restored,
        vec![OPEN_PLAYER, HANGING_PLAYER, OPEN_PLAYER, HANGING_PLAYER]
    );

    assert_eq!(
        port.deleted.lock().expect("deleted lock").clone(),
        vec![(REQUEST_CHANNEL_ID, OLD_CARD_MESSAGE)]
    );

    for coach in [COACH_A, COACH_B] {
        assert_eq!(
            dm_texts_to(&port, coach),
            vec![collected(coach, 1), welcome(coach)]
        );
    }
    assert!(dm_texts_to(&port, OWNER_EXCLUDE_ID).is_empty());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_collected_dm_stays_open_until_the_rerun_delivers_it() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;

    assert!(coaching.run_launch_step("collected_dm").await.is_err());
    assert!(coaching.run_launch_step("unknown").await.is_err());
    for step in ["close_76", "legacy_cards", "legacy_threads"] {
        coaching.run_launch_step(step).await.expect(step);
    }
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(COACH_B);

    let failed = coaching
        .run_launch_step("collected_dm")
        .await
        .expect("collected_dm");
    assert!(matches!(
        failed,
        LaunchStepOutcome::Incomplete { items: 1, ref failures } if failures.len() == 1
    ));
    assert!(!coaching
        .launch_step_done("collected_dm")
        .await
        .expect("done flag"));

    port.dm_errors.lock().expect("dm_errors lock").clear();
    assert_eq!(
        coaching.run_launch_step("collected_dm").await,
        Ok(LaunchStepOutcome::Done {
            items: 1,
            manual: Vec::new()
        })
    );
    assert_eq!(
        coaching.run_launch_step("collected_dm").await,
        Ok(LaunchStepOutcome::AlreadyDone)
    );

    assert_eq!(dm_texts_to(&port, COACH_A), vec![collected(COACH_A, 1)]);
    assert_eq!(
        dm_texts_to(&port, COACH_B),
        vec![collected(COACH_B, 1), collected(COACH_B, 1)]
    );
    let markers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM coaching.launch_steps WHERE step LIKE 'collected_dm:%'",
    )
    .fetch_one(db.pool())
    .await
    .expect("markers");
    assert_eq!(markers, 2);
}

#[tokio::test]
async fn future_only_activation_blocks_legacy_launch_and_survey() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    assert!(activate_future_only(db.pool()).await.expect("activate"));
    assert!(!activate_future_only(db.pool()).await.expect("idempotent"));
    for step in LAUNCH_STEPS {
        assert!(coaching.run_launch_step(step).await.is_err(), "{step}");
    }
    assert!(!coaching
        .request_delivery_allowed(i64::from(OPEN_REQUEST))
        .await
        .expect("old request"));
    assert!(!coaching
        .session_delivery_allowed("s31")
        .await
        .expect("old session"));
    exec(
        &db,
        "UPDATE coaching.sessions SET created_at=now()+interval '1 minute' WHERE id='s31'",
    )
    .await;
    assert!(!coaching
        .session_delivery_allowed("s31")
        .await
        .expect("new session on old request"));
    coaching
        .send_survey("s31", HANGING_PLAYER, "Coach")
        .await
        .expect("suppressed survey");
    assert!(port.dm_messages.lock().expect("DMs").is_empty());
    assert!(port.dm_embeds.lock().expect("survey DMs").is_empty());
    assert!(port.cards.lock().expect("cards").is_empty());
    assert!(port.posted.lock().expect("posts").is_empty());
}

#[tokio::test]
async fn future_only_completes_legacy_voice_session_without_dm() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    port.future_only_required
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(!coaching
        .session_delivery_allowed("s31")
        .await
        .expect("missing marker"));
    assert!(!coaching
        .request_delivery_allowed(i64::from(OPEN_REQUEST))
        .await
        .expect("missing marker"));
    coaching.scan_survey_sessions().await;
    assert!(port.dm_embeds.lock().expect("DMs").is_empty());

    assert!(activate_future_only(db.pool()).await.expect("activate"));
    let anchor: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT started_at FROM coaching.launch_steps WHERE step='launch'")
            .fetch_one(db.pool())
            .await
            .expect("anchor");
    clock.set(anchor + chrono::Duration::minutes(1));
    exec(
        &db,
        "UPDATE coaching.sessions SET created_at=now()+interval '1 second' WHERE id='s31'",
    )
    .await;
    port.role_ids
        .lock()
        .expect("roles")
        .push((HANGING_PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    {
        let mut voice = port.voice_channels.lock().expect("voice");
        voice.insert(HANGING_PLAYER, 7000);
        voice.insert(COACH_A, 7000);
    }
    coaching.scan_survey_sessions().await;
    port.voice_channels.lock().expect("voice").clear();
    clock.advance(chrono::Duration::minutes(11));
    coaching.scan_survey_sessions().await;
    let status: String = sqlx::query_scalar("SELECT status FROM coaching.sessions WHERE id='s31'")
        .fetch_one(db.pool())
        .await
        .expect("status");
    assert_eq!(status, "completed");
    let status: String =
        sqlx::query_scalar("SELECT status FROM coaching.requests WHERE bot_request_id=31")
            .fetch_one(db.pool())
            .await
            .expect("request status");
    assert_eq!(status, "completed");
    assert!(port.dm_embeds.lock().expect("survey DMs").is_empty());
    assert!(port.dm_texts.lock().expect("legacy DMs").is_empty());
    assert!(port.dm_messages.lock().expect("DMs").is_empty());
    assert!(port
        .removed_roles
        .lock()
        .expect("roles")
        .iter()
        .any(|(_, id, role, _)| *id == HANGING_PLAYER && *role == COACHING_ACTIVE_ROLE_ID));
}

const PRE_LAUNCH_HOLDER: u64 = 777;
const POST_LAUNCH_GAIN: u64 = 888;
const UNKNOWN_COACH_PLAYER: u64 = 903;
const UNKNOWN_COACH_REQUEST: i32 = 32;

async fn run_steps(coaching: &CoachingRequests, steps: &[&str]) {
    for step in steps {
        coaching.run_launch_step(step).await.expect(step);
    }
}

pub(super) fn coach_chat_posts_for(port: &MockCoachingPort, user_id: u64) -> usize {
    port.posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| call.channel_id == COACH_CHAT_CHANNEL_ID && call.mention_users == [user_id])
        .count()
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn collected_dm_reaches_a_coach_who_opted_out_of_regular_dms() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    port.regular_dm_opted_out
        .lock()
        .expect("regular_dm_opted_out lock")
        .insert(COACH_A);
    run_steps(&coaching, &["close_76", "legacy_cards", "collected_dm"]).await;

    let to_a: Vec<CoachingDmIntent> = port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .iter()
        .filter(|(id, _, _)| *id == COACH_A)
        .map(|(_, intent, _)| *intent)
        .collect();
    assert_eq!(to_a, vec![CoachingDmIntent::CoachDuty]);
    assert_eq!(coach_chat_posts_for(&port, COACH_A), 0);
    assert_eq!(dm_texts_to(&port, COACH_A), vec![collected(COACH_A, 1)]);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn pre_launch_role_holders_are_never_welcomed_but_later_gains_are() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    set_role_members(&port, &[COACH_A, COACH_B, PRE_LAUNCH_HOLDER]);
    run_all_steps(&coaching).await;
    assert!(coaching
        .launch_step_done("welcome_existing_coaches")
        .await
        .expect("done flag"));

    clock.advance(chrono::Duration::hours(1));
    set_role_members(
        &port,
        &[COACH_A, COACH_B, PRE_LAUNCH_HOLDER, POST_LAUNCH_GAIN],
    );
    coaching.on_coach_role_gained(POST_LAUNCH_GAIN).await;
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;

    assert!(dm_texts_to(&port, PRE_LAUNCH_HOLDER).is_empty());
    assert_eq!(coach_chat_posts_for(&port, PRE_LAUNCH_HOLDER), 0);
    let seeded: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT welcome_sent_at FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
    )
    .bind(PRE_LAUNCH_HOLDER.to_string())
    .fetch_one(db.pool())
    .await
    .expect("seeded onboarding row");
    assert_eq!(seeded, None);
    assert_eq!(
        dm_texts_to(&port, POST_LAUNCH_GAIN),
        vec![welcome(POST_LAUNCH_GAIN)]
    );
    for coach in [COACH_A, COACH_B] {
        assert_eq!(
            dm_texts_to(&port, coach),
            vec![collected(coach, 1), welcome(coach)]
        );
    }
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn onboarding_seed_fails_closed_without_a_member_list() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    port.coach_ids_error
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let outcome = coaching
        .run_launch_step("coach_onboarding_seed")
        .await
        .expect("seed step");

    assert!(matches!(
        outcome,
        LaunchStepOutcome::Incomplete { items: 0, .. }
    ));
    assert!(port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .is_empty());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn launch_without_welcome_steps_welcomes_only_later_role_gains() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    set_role_members(&port, &[COACH_A, COACH_B, PRE_LAUNCH_HOLDER]);
    run_steps(
        &coaching,
        &[
            "close_76",
            "legacy_cards",
            "legacy_threads",
            "role_back",
            "delete_old_cards",
            "coach_onboarding_seed",
        ],
    )
    .await;
    assert!(!coaching
        .launch_step_done("welcome_existing_coaches")
        .await
        .expect("done flag"));
    let start = clock.now() + chrono::Duration::hours(1);

    clock.advance(chrono::Duration::hours(1));
    set_role_members(
        &port,
        &[COACH_A, COACH_B, PRE_LAUNCH_HOLDER, POST_LAUNCH_GAIN],
    );
    coaching.on_coach_role_gained(POST_LAUNCH_GAIN).await;
    coaching.run_coaching_tick().await;
    clock.advance(chrono::Duration::days(7));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;

    for coach in [COACH_A, COACH_B, PRE_LAUNCH_HOLDER] {
        let texts = dm_texts_to(&port, coach);
        assert!(!texts.contains(&welcome(coach)), "coach {coach}: {texts:?}");
        assert!(
            !texts.contains(&texts::onboarding_reminder(&format!("Coach {coach}"))),
            "coach {coach}: {texts:?}"
        );
    }
    assert!(dm_texts_to(&port, PRE_LAUNCH_HOLDER).is_empty());
    assert_eq!(coach_chat_posts_for(&port, PRE_LAUNCH_HOLDER), 0);
    assert_eq!(
        dm_texts_to(&port, POST_LAUNCH_GAIN),
        vec![
            welcome(POST_LAUNCH_GAIN),
            texts::onboarding_reminder(&format!("Coach {POST_LAUNCH_GAIN}"))
        ]
    );
    let welcomed_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT welcome_sent_at FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
    )
    .bind(POST_LAUNCH_GAIN.to_string())
    .fetch_one(db.pool())
    .await
    .expect("onboarding row");
    assert_eq!(welcomed_at, Some(start));
}

async fn seed_unknown_coach_request(db: &TestDb) {
    seed_request(
        db,
        UNKNOWN_COACH_REQUEST,
        UNKNOWN_COACH_PLAYER,
        "matched",
        None,
    )
    .await;
    exec(
        db,
        r#"INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, status, created_at)
           VALUES ('s32', 32, 'web-gone', 903, 'active', NOW())"#,
    )
    .await;
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn hanging_request_with_unknown_coach_is_a_reported_skip_and_does_not_block_role_back() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    seed_unknown_coach_request(&db).await;

    let shadow = launch_shadow(db.pool()).await.expect("shadow");
    assert!(shadow.contains("Needs manual action"));
    assert!(shadow.contains("#32 player 903"));

    run_steps(&coaching, &["close_76", "legacy_cards"]).await;
    let threads = coaching
        .run_launch_step("legacy_threads")
        .await
        .expect("legacy_threads");
    let LaunchStepOutcome::Done { items, manual } = threads else {
        panic!("legacy_threads not done: {threads:?}");
    };
    assert_eq!(items, 1);
    assert_eq!(manual.len(), 1);
    assert!(manual[0].contains("#32") && manual[0].contains("needs manual action"));
    let detail: serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM coaching.launch_steps WHERE step = 'legacy_threads'",
    )
    .fetch_one(db.pool())
    .await
    .expect("detail");
    assert_eq!(detail["manual"].as_array().map(Vec::len), Some(1));

    assert!(matches!(
        coaching.run_launch_step("role_back").await,
        Ok(LaunchStepOutcome::Done { .. })
    ));
    let restored: Vec<u64> = port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .map(|(_, user, _, _)| *user)
        .collect();
    assert_eq!(restored, vec![OPEN_PLAYER, HANGING_PLAYER]);
    let (status, is_legacy, _, _) = request_state(&db, UNKNOWN_COACH_REQUEST).await;
    assert_eq!((status.as_deref(), is_legacy), (Some("matched"), false));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn role_back_stays_incomplete_while_a_role_call_fails() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    run_steps(&coaching, &["close_76", "legacy_cards", "legacy_threads"]).await;
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(OPEN_PLAYER);

    let failed = coaching
        .run_launch_step("role_back")
        .await
        .expect("role_back");
    assert!(matches!(
        failed,
        LaunchStepOutcome::Incomplete { items: 1, ref failures } if failures.len() == 1
    ));
    assert!(!coaching.launch_step_done("role_back").await.expect("flag"));

    port.role_errors.lock().expect("role_errors lock").clear();
    assert!(matches!(
        coaching.run_launch_step("role_back").await,
        Ok(LaunchStepOutcome::Done { .. })
    ));
    let restored: Vec<u64> = port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .map(|(_, user, _, _)| *user)
        .collect();
    assert_eq!(restored, vec![HANGING_PLAYER, OPEN_PLAYER, HANGING_PLAYER]);
}

fn launch_click(custom_id: String, user_id: u64) -> BridgeInteraction {
    BridgeInteraction {
        custom_id,
        user_id,
        guild_id: 1,
        channel_id: 500,
        ..BridgeInteraction::default()
    }
}

async fn request_status(db: &TestDb, id: i32) -> String {
    sqlx::query_scalar(
        "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .expect("request status")
}

async fn request_thread(db: &TestDb, id: i32) -> u64 {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .expect("thread id")
    .and_then(|raw| raw.parse().ok())
    .expect("thread id stored")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn migrated_legacy_requests_stay_on_the_new_flow_after_claim_release_and_voice_end() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    exec(
        &db,
        "UPDATE coaching.requests SET channel_id = 1, message_id = 7002, role_expires_at = NOW() - INTERVAL '1 day' WHERE bot_request_id = 31",
    )
    .await;
    set_role_members(&port, &[COACH_A, COACH_B]);
    run_all_steps(&coaching).await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };

    assert_eq!(
        coaching.uses_new_flow(i64::from(HANGING_REQUEST)).await,
        Ok(true)
    );
    coaching.expire_roles().await;
    assert!(port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .iter()
        .all(|(_, user, _, _)| *user != HANGING_PLAYER));

    handler
        .handle(launch_click(format!("coach_claim_{OPEN_REQUEST}"), COACH_A))
        .await;
    assert_eq!(request_status(&db, OPEN_REQUEST).await, "matched");
    assert_eq!(
        coaching.uses_new_flow(i64::from(OPEN_REQUEST)).await,
        Ok(true)
    );
    handler
        .handle(launch_click(
            format!("coach_release_{OPEN_REQUEST}_{OPEN_PLAYER}"),
            COACH_A,
        ))
        .await;
    assert_eq!(request_status(&db, OPEN_REQUEST).await, "analyzed");

    let thread_id = request_thread(&db, HANGING_REQUEST).await;
    port.dm_messages.lock().expect("dm_messages lock").clear();
    {
        let mut voice = port.voice_channels.lock().expect("voice_channels lock");
        voice.insert(HANGING_PLAYER, 7_000);
        voice.insert(COACH_A, 7_000);
    }
    coaching.survey_sessions_for_member(HANGING_PLAYER).await;
    port.voice_channels
        .lock()
        .expect("voice_channels lock")
        .clear();
    coaching.survey_sessions_for_member(HANGING_PLAYER).await;
    clock.advance(chrono::Duration::minutes(11));
    coaching.scan_survey_sessions().await;
    coaching.survey_sessions_for_member(HANGING_PLAYER).await;

    assert_eq!(request_status(&db, HANGING_REQUEST).await, "completed");
    assert!(port
        .locked_threads
        .lock()
        .expect("locked_threads lock")
        .contains(&thread_id));
    assert!(dm_texts_to(&port, COACH_A)
        .iter()
        .any(|text| text.contains("/coaching/coach/coachings/s31")));
    assert!(!dm_texts_to(&port, HANGING_PLAYER).is_empty());

    seed_request(&db, 40, 940, "matched", Some(7040)).await;
    assert_eq!(coaching.uses_new_flow(40).await, Ok(false));
    assert!(matches!(
        coaching.card_location(40).await,
        Ok(Some(CardLocation::Legacy {
            message_id: 7040,
            ..
        }))
    ));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn out_of_range_numeric_coach_id_resolves_to_no_coach_instead_of_an_error() {
    let (db, _port, coaching, _clock) = flow_coaching().await;
    seed_request(&db, 41, 941, "matched", None).await;
    exec(
        &db,
        r#"INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, status, created_at)
           VALUES ('s41', 41, '99999999999999999999', 941, 'active', NOW())"#,
    )
    .await;

    let session = coaching
        .active_session(41)
        .await
        .expect("active session query")
        .expect("active session");
    assert_eq!(session.id, "s41");
    assert_eq!(session.coach_id, None);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_collected_dm_keeps_its_step_and_is_not_repeated() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_legacy_world(&db).await;
    for step in ["close_76", "legacy_cards", "legacy_threads"] {
        coaching.run_launch_step(step).await.expect(step);
    }
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_B, DmOutcome::Uncertain);

    let first = coaching
        .run_launch_step("collected_dm")
        .await
        .expect("collected_dm");
    assert!(matches!(first, LaunchStepOutcome::Done { .. }), "{first:?}");
    port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
    assert_eq!(
        coaching.run_launch_step("collected_dm").await,
        Ok(LaunchStepOutcome::AlreadyDone)
    );

    assert_eq!(dm_texts_to(&port, COACH_B), vec![collected(COACH_B, 1)]);
}
