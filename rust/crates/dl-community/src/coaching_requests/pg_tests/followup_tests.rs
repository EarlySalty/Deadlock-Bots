use super::flow_tests::{flow_coaching, launched_coaching};
use super::*;
use crate::coaching_rework::texts;
use chrono::Duration;

const COACH_A: u64 = 111;
const COACH_B: u64 = 222;
const COACH_OPTED_OUT: u64 = 333;
const COACH_BROKEN: u64 = 444;
const PLAYER: u64 = 900;

fn dm_texts_to(port: &MockCoachingPort, user_id: u64) -> Vec<String> {
    port.dm_messages
        .lock()
        .expect("dm_messages lock")
        .iter()
        .filter(|(id, _, _)| *id == user_id)
        .filter_map(|(_, _, body)| body["content"].as_str().map(str::to_string))
        .collect()
}

fn coach_chat_mentions(port: &MockCoachingPort, user_id: u64) -> usize {
    port.posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| call.channel_id == COACH_CHAT_CHANNEL_ID && call.mention_users == [user_id])
        .count()
}

async fn seed_session(db: &TestDb, id: &str, coach_id: u64, link_sent_at: DateTime) {
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(id, coach_id, discord_user_id, status, takeaway_link_sent_at, created_at)
        VALUES ($1, $2, $3, 'completed', $4, $4)
        "#,
    )
    .bind(id)
    .bind(coach_id.to_string())
    .bind(i64::try_from(PLAYER).expect("player fits bigint"))
    .bind(link_sent_at)
    .execute(db.pool())
    .await
    .expect("seed session");
}

pub(super) type DateTime = chrono::DateTime<chrono::Utc>;

fn enable_takeaway_reminder(port: &MockCoachingPort) {
    port.takeaway_reminder_on
        .store(true, std::sync::atomic::Ordering::SeqCst);
}

async fn takeaway_reminder_at(db: &TestDb, id: &str) -> Option<DateTime> {
    sqlx::query_scalar("SELECT takeaway_reminder_sent_at FROM coaching.sessions WHERE id = $1")
        .bind(id)
        .fetch_one(db.pool())
        .await
        .expect("takeaway_reminder_sent_at")
}

async fn mark_onboarding_armed(db: &TestDb) {
    sqlx::query(
        "INSERT INTO coaching.launch_steps(step, started_at, done_at) VALUES ('coach_onboarding_seed', NOW(), NOW())",
    )
    .execute(db.pool())
    .await
    .expect("launch step");
}

pub(super) async fn onboarding_row(
    db: &TestDb,
    coach_id: u64,
) -> Option<(Option<DateTime>, Option<String>, Option<DateTime>)> {
    sqlx::query_as(
        r#"
        SELECT welcome_sent_at, welcome_channel, reminder_sent_at
          FROM coaching.coach_onboarding
         WHERE coach_discord_id = $1
        "#,
    )
    .bind(coach_id.to_string())
    .fetch_optional(db.pool())
    .await
    .expect("onboarding row")
}

fn welcome_new(coach_id: u64) -> String {
    texts::welcome_dm(
        &format!("Coach {coach_id}"),
        &format!("<#{COACHING_REQUESTS_CHANNEL_ID}>"),
    )
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn takeaway_reminder_is_sent_once_after_three_days_without_shared_note() {
    let (db, port, coaching, clock) = launched_coaching().await;
    let start = clock.now();
    seed_session(&db, "s-open", COACH_A, start).await;
    seed_session(&db, "s-noted", COACH_B, start).await;
    seed_session(&db, "s-opted-out", COACH_OPTED_OUT, start).await;
    sqlx::query(
        r#"
        INSERT INTO coaching.session_notes(id, session_id, content, visibility)
        VALUES ('n-1', 's-noted', 'Takeaways', 'shared_with_user')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed note");
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_OPTED_OUT, DmOutcome::OptedOut);
    enable_takeaway_reminder(&port);

    clock.advance(Duration::days(3) - Duration::minutes(1));
    coaching.run_coaching_tick().await;
    assert!(dm_texts_to(&port, COACH_A).is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-open").await, None);

    clock.advance(Duration::minutes(1));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(5));
    coaching.run_coaching_tick().await;

    assert_eq!(
        dm_texts_to(&port, COACH_A),
        vec![texts::takeaway_reminder_dm(
            &format!("Coach {PLAYER}"),
            "s-open"
        )]
    );
    assert_eq!(
        takeaway_reminder_at(&db, "s-open").await,
        Some(start + Duration::days(3))
    );
    assert!(dm_texts_to(&port, COACH_B).is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-noted").await, None);
    assert_eq!(dm_texts_to(&port, COACH_OPTED_OUT).len(), 1);
    assert_eq!(coach_chat_mentions(&port, COACH_OPTED_OUT), 0);
    assert!(port.posted.lock().expect("posted lock").is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-opted-out").await, None);
    assert!(takeaway_reminder_given_up(&db, "s-opted-out").await);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn takeaway_reminder_stays_off_without_the_switch() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_session(&db, "s-open", COACH_A, clock.now()).await;

    clock.advance(Duration::days(4));
    coaching.run_coaching_tick().await;

    assert!(dm_texts_to(&port, COACH_A).is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-open").await, None);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn takeaway_reminder_skips_sessions_from_before_the_launch() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_session(&db, "s-legacy", COACH_A, clock.now()).await;
    sqlx::query(
        "UPDATE coaching.sessions SET created_at = $1::timestamptz - interval '1 day' WHERE id = 's-legacy'",
    )
    .bind(TEST_LAUNCH_AT)
    .execute(db.pool())
    .await
    .expect("backdate session");
    enable_takeaway_reminder(&port);

    clock.advance(Duration::days(4));
    coaching.run_coaching_tick().await;

    assert!(dm_texts_to(&port, COACH_A).is_empty());
    assert!(port.posted.lock().expect("posted lock").is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-legacy").await, None);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn tick_without_launch_anchor_sends_nothing() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_session(&db, "s-open", COACH_A, clock.now()).await;
    enable_takeaway_reminder(&port);

    clock.advance(Duration::days(4));
    coaching.run_coaching_tick().await;

    assert!(port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .is_empty());
    assert!(port.posted.lock().expect("posted lock").is_empty());
    assert_eq!(takeaway_reminder_at(&db, "s-open").await, None);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn onboarding_does_nothing_before_the_launch_step() {
    let (db, port, coaching, clock) = flow_coaching().await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A, COACH_B]);

    coaching.on_coach_role_gained(COACH_A).await;
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(8));
    coaching.run_coaching_tick().await;

    assert!(port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .is_empty());
    assert!(onboarding_row(&db, COACH_A).await.is_none());
    assert!(onboarding_row(&db, COACH_B).await.is_none());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn new_coach_gets_one_welcome_and_one_reminder_after_seven_days_and_silent_holders_none() {
    let (db, port, coaching, clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    sqlx::query(
        r#"
        INSERT INTO coaching.coaches(id, discord_user_id, display_name, status, main_heroes,
                                     wanted_heroes, rank_min, rank_max, coach_experience, time_keys)
        VALUES ('web-b', 222, 'B', 'active', '{Ivy}', '{}', 'Seeker', 'Eternus', 'einige', '{flexibel}')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed complete profile");
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A, COACH_B]);
    let start = clock.now();

    coaching.on_coach_role_gained(COACH_A).await;
    coaching.on_coach_role_gained(COACH_A).await;
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;

    assert_eq!(dm_texts_to(&port, COACH_A), vec![welcome_new(COACH_A)]);
    assert!(dm_texts_to(&port, COACH_B).is_empty());
    let (welcome_at, channel, reminder_at) =
        onboarding_row(&db, COACH_A).await.expect("onboarding row");
    assert_eq!(welcome_at, Some(start));
    assert_eq!(channel.as_deref(), Some("dm"));
    assert_eq!(reminder_at, None);

    clock.advance(Duration::days(7) - Duration::minutes(1));
    coaching.run_coaching_tick().await;
    assert_eq!(dm_texts_to(&port, COACH_A).len(), 1);

    clock.advance(Duration::minutes(1));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;

    assert_eq!(
        dm_texts_to(&port, COACH_A),
        vec![
            welcome_new(COACH_A),
            texts::onboarding_reminder(&format!("Coach {COACH_A}"))
        ]
    );
    assert!(dm_texts_to(&port, COACH_B).is_empty());
    let (_, _, reminder_at) = onboarding_row(&db, COACH_A).await.expect("onboarding row");
    assert_eq!(reminder_at, Some(start + Duration::days(7)));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn welcome_on_opt_out_stays_silent_and_is_marked_permanently() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_OPTED_OUT]);
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_OPTED_OUT, DmOutcome::OptedOut);

    coaching.on_coach_role_gained(COACH_OPTED_OUT).await;
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;

    assert_eq!(coach_chat_mentions(&port, COACH_OPTED_OUT), 0);
    assert!(port.posted.lock().expect("posted lock").is_empty());
    let (welcome_at, channel, _) = onboarding_row(&db, COACH_OPTED_OUT)
        .await
        .expect("onboarding row");
    assert!(welcome_at.is_some());
    assert_eq!(channel.as_deref(), Some("opted_out"));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_welcome_is_not_resent_by_the_tick() {
    let (db, port, coaching, clock) = flow_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .push(COACH_BROKEN);
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(COACH_BROKEN);

    coaching.on_coach_role_gained(COACH_BROKEN).await;
    let (welcome_at, channel, _) = onboarding_row(&db, COACH_BROKEN)
        .await
        .expect("onboarding row");
    assert_eq!((welcome_at, channel), (None, None));

    port.dm_errors.lock().expect("dm_errors lock").clear();
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(8));
    coaching.run_coaching_tick().await;

    assert_eq!(
        dm_texts_to(&port, COACH_BROKEN),
        vec![welcome_new(COACH_BROKEN)]
    );
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn erased_pre_launch_holder_gets_no_dm_from_the_tick() {
    let (db, port, coaching, clock) = flow_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids.lock().expect("coach_ids lock").push(COACH_A);

    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;
    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;

    assert!(dm_texts_to(&port, COACH_A).is_empty());
    assert!(onboarding_row(&db, COACH_A).await.is_some());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failing_onboarding_reminder_stops_at_the_attempt_cap() {
    let (db, port, coaching, clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A]);
    coaching.on_coach_role_gained(COACH_A).await;
    assert_eq!(dm_texts_to(&port, COACH_A), vec![welcome_new(COACH_A)]);
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(COACH_A);

    clock.advance(Duration::days(7));
    for _ in 0..30 {
        coaching.run_coaching_tick().await;
        clock.advance(Duration::hours(1));
    }

    let reminder = texts::onboarding_reminder(&format!("Coach {COACH_A}"));
    let attempts = dm_texts_to(&port, COACH_A)
        .iter()
        .filter(|text| **text == reminder)
        .count();
    assert_eq!(attempts, 5);
    let (count, given_up, sent): (i32, bool, bool) = sqlx::query_as(
        "SELECT reminder_attempts, reminder_given_up_at IS NOT NULL, reminder_sent_at IS NOT NULL \
         FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
    )
    .bind(COACH_A.to_string())
    .fetch_one(db.pool())
    .await
    .expect("onboarding row");
    assert_eq!((count, given_up, sent), (5, true, false));
}

async fn takeaway_reminder_given_up(db: &TestDb, id: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM coaching.effect_attempts WHERE effect = 'takeaway_reminder' AND subject = $1 AND gave_up_at IS NOT NULL)",
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .expect("effect attempts")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn undelivered_takeaway_reminder_leaves_the_marker_empty_and_gives_up() {
    let (db, port, coaching, clock) = launched_coaching().await;
    let start = clock.now();
    seed_session(&db, "s-suppressed", COACH_A, start).await;
    seed_session(&db, "s-broken", COACH_BROKEN, start).await;
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_A, DmOutcome::Suppressed);
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(COACH_BROKEN);
    enable_takeaway_reminder(&port);

    clock.advance(Duration::days(3));
    for _ in 0..8 {
        coaching.run_coaching_tick().await;
        clock.advance(Duration::hours(1));
    }

    assert_eq!(dm_texts_to(&port, COACH_A).len(), 1);
    assert_eq!(takeaway_reminder_at(&db, "s-suppressed").await, None);
    assert!(takeaway_reminder_given_up(&db, "s-suppressed").await);
    assert_eq!(dm_texts_to(&port, COACH_BROKEN).len(), 5);
    assert_eq!(takeaway_reminder_at(&db, "s-broken").await, None);
    assert!(takeaway_reminder_given_up(&db, "s-broken").await);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unconfirmed_reminders_are_neither_marked_sent_nor_repeated() {
    let (db, port, coaching, clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A]);
    coaching.on_coach_role_gained(COACH_A).await;
    seed_session(&db, "s-open", COACH_B, clock.now()).await;
    enable_takeaway_reminder(&port);
    for statement in [
        "ALTER TABLE coaching.sessions ADD CONSTRAINT refuse_takeaway CHECK (takeaway_reminder_sent_at IS NULL)",
        "ALTER TABLE coaching.coach_onboarding ADD CONSTRAINT refuse_reminder CHECK (reminder_sent_at IS NULL)",
    ] {
        sqlx::query(statement).execute(db.pool()).await.expect(statement);
    }
    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;
    for statement in [
        "ALTER TABLE coaching.sessions DROP CONSTRAINT refuse_takeaway",
        "ALTER TABLE coaching.coach_onboarding DROP CONSTRAINT refuse_reminder",
    ] {
        sqlx::query(statement)
            .execute(db.pool())
            .await
            .expect(statement);
    }
    for _ in 0..3 {
        clock.advance(Duration::hours(6));
        coaching.run_coaching_tick().await;
    }

    assert_eq!(dm_texts_to(&port, COACH_A).len(), 2);
    assert_eq!(dm_texts_to(&port, COACH_B).len(), 1);
    assert_eq!(takeaway_reminder_at(&db, "s-open").await, None);
    assert!(takeaway_reminder_given_up(&db, "s-open").await);
    let state: (bool, bool) = sqlx::query_as(
        "SELECT reminder_sent_at IS NULL, reminder_given_up_at IS NOT NULL \
         FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
    )
    .bind(COACH_A.to_string())
    .fetch_one(db.pool())
    .await
    .expect("onboarding row");
    assert_eq!(state, (true, true));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_takeaway_dm_keeps_marker_for_reminder_and_never_retries() {
    let (db, port, coaching, clock) = launched_coaching().await;
    let created = clock.now();
    sqlx::query(
        r#"
        INSERT INTO coaching.requests(
            request_uid, bot_request_id, discord_user_id, discord_username,
            rank, subrank, hero, status, created_at
        )
        VALUES ('uid-takeaway-unclear', 7711, $1, 'player', 'Oracle 3', '3', 'Haze', 'completed', $2)
        "#,
    )
    .bind(i64::try_from(PLAYER).expect("player fits bigint"))
    .bind(created)
    .execute(db.pool())
    .await
    .expect("seed request");
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(
            id, bot_request_id, coach_id, discord_user_id, status, end_reason,
            created_at, completed_at, dashboard_posted_at, player_dashboard_dm_at
        )
        VALUES ('s-takeaway-unclear', 7711, $1, $2, 'completed', 'completed', $3, $3, $3, $3)
        "#,
    )
    .bind(COACH_A.to_string())
    .bind(i64::try_from(PLAYER).expect("player fits bigint"))
    .bind(created)
    .execute(db.pool())
    .await
    .expect("seed session");

    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_A, DmOutcome::Uncertain);

    coaching
        .deliver_completion_effects(7711)
        .await
        .expect("first completion delivery");

    let link_sent_at: Option<DateTime> = sqlx::query_scalar(
        "SELECT takeaway_link_sent_at FROM coaching.sessions WHERE id = 's-takeaway-unclear'",
    )
    .fetch_one(db.pool())
    .await
    .expect("takeaway_link_sent_at");
    assert!(
        link_sent_at.is_some(),
        "unclear takeaway DM must persist takeaway_link_sent_at for the reminder query"
    );
    let gave_up: bool = sqlx::query_scalar(
        "SELECT gave_up_at IS NOT NULL FROM coaching.effect_attempts WHERE effect = 'takeaway_dm' AND subject = '7711'",
    )
    .fetch_one(db.pool())
    .await
    .expect("gave_up_at");
    assert!(gave_up, "unclear takeaway DM must not retry");
    assert_eq!(dm_texts_to(&port, COACH_A).len(), 1);

    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .remove(&COACH_A);
    coaching
        .deliver_completion_effects(7711)
        .await
        .expect("second completion delivery");
    assert_eq!(
        dm_texts_to(&port, COACH_A).len(),
        1,
        "takeaway DM must not repeat on subsequent completion tick"
    );

    enable_takeaway_reminder(&port);
    clock.advance(Duration::days(3));
    coaching.run_coaching_tick().await;

    assert!(
        takeaway_reminder_at(&db, "s-takeaway-unclear")
            .await
            .is_some(),
        "reminder query must pick up the unclear takeaway session"
    );
    assert_eq!(dm_texts_to(&port, COACH_A).len(), 2);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_welcome_dm_stays_sending_and_is_not_repeated() {
    let (db, port, coaching, clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A]);
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(COACH_A, DmOutcome::Uncertain);

    coaching.on_coach_role_gained(COACH_A).await;
    port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
    coaching.on_coach_role_gained(COACH_A).await;
    for _ in 0..3 {
        clock.advance(Duration::hours(6));
        coaching.run_coaching_tick().await;
    }

    assert_eq!(dm_texts_to(&port, COACH_A), vec![welcome_new(COACH_A)]);
    let (_, channel, _) = onboarding_row(&db, COACH_A).await.expect("onboarding row");
    assert_eq!(channel.as_deref(), Some("sending"));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_reminder_dms_are_given_up_and_not_marked_sent() {
    let (db, port, coaching, clock) = launched_coaching().await;
    mark_onboarding_armed(&db).await;
    port.coach_ids
        .lock()
        .expect("coach_ids lock")
        .extend([COACH_A]);
    coaching.on_coach_role_gained(COACH_A).await;
    seed_session(&db, "s-unclear", COACH_B, clock.now()).await;
    enable_takeaway_reminder(&port);
    port.dm_outcomes.lock().expect("dm_outcomes lock").extend([
        (COACH_A, DmOutcome::Uncertain),
        (COACH_B, DmOutcome::Uncertain),
    ]);

    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;
    port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
    for _ in 0..3 {
        clock.advance(Duration::hours(6));
        coaching.run_coaching_tick().await;
    }

    assert_eq!(dm_texts_to(&port, COACH_A).len(), 2);
    assert_eq!(dm_texts_to(&port, COACH_B).len(), 1);
    assert_eq!(takeaway_reminder_at(&db, "s-unclear").await, None);
    assert!(takeaway_reminder_given_up(&db, "s-unclear").await);
    let state: (bool, bool) = sqlx::query_as(
        "SELECT reminder_sent_at IS NULL, reminder_given_up_at IS NOT NULL \
         FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
    )
    .bind(COACH_A.to_string())
    .fetch_one(db.pool())
    .await
    .expect("onboarding row");
    assert_eq!(state, (true, true));
}

async fn seed_expired_request(db: &TestDb, coaching: &Arc<CoachingRequests>, key: &str) -> i32 {
    let upsert = coaching
        .upsert_request_created_notification(&notification(key, PLAYER))
        .await
        .expect("upsert");
    let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
    sqlx::query(
        "UPDATE coaching.requests SET status = 'analyzed', deadline_start_at = NULL, created_at = now(), role_removed_at = NULL, role_expires_at = NULL WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .execute(db.pool())
    .await
    .expect("seed request");
    request_id
}

fn removed_role_ids(port: &MockCoachingPort) -> Vec<u64> {
    port.removed_roles
        .lock()
        .expect("removed_roles lock")
        .iter()
        .map(|(_, _, role, _)| *role)
        .collect()
}

#[tokio::test]
async fn expiry_of_ended_request_keeps_role_of_newer_coaching() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    let old = seed_expired_request(&db, &coaching, "expiry-old").await;
    let newer = seed_expired_request(&db, &coaching, "expiry-new").await;
    sqlx::query(
        "UPDATE coaching.requests SET status = 'cancelled', role_expires_at = now() - interval '1 hour' WHERE bot_request_id = $1",
    )
    .bind(old)
    .execute(db.pool())
    .await
    .expect("end old request");
    port.removed_roles
        .lock()
        .expect("removed_roles lock")
        .clear();

    coaching.expire_roles().await;
    assert!(removed_role_ids(&port).is_empty());

    sqlx::query("UPDATE coaching.requests SET status = 'completed' WHERE bot_request_id = $1")
        .bind(newer)
        .execute(db.pool())
        .await
        .expect("end newer request");
    coaching.expire_roles().await;
    assert_eq!(removed_role_ids(&port), [COACHING_ACTIVE_ROLE_ID]);
}

#[tokio::test]
async fn expiry_of_old_reward_keeps_role_of_newer_reward() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_REWARD_ROLE_ID]));
    for (id, expires) in [("reward-old", "-1 hour"), ("reward-new", "4 days")] {
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, discord_user_id, status, completed_at, created_at, reward_role_expires_at
            )
            VALUES ($1, $2, 'completed', now(), now(), now() + $3::interval)
            "#,
        )
        .bind(id)
        .bind(i64::try_from(PLAYER).expect("player fits bigint"))
        .bind(expires)
        .execute(db.pool())
        .await
        .expect("seed reward session");
    }

    coaching.expire_roles().await;

    assert!(removed_role_ids(&port).is_empty());
    let old_marked: bool = sqlx::query_scalar(
        "SELECT reward_role_removed_at IS NOT NULL FROM coaching.sessions WHERE id = 'reward-old'",
    )
    .fetch_one(db.pool())
    .await
    .expect("old reward marker");
    assert!(old_marked);
}

#[tokio::test]
async fn the_coaching_tick_removes_an_expired_reward_role() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_REWARD_ROLE_ID]));
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(
            id, discord_user_id, status, completed_at, created_at, reward_role_expires_at
        )
        VALUES ('reward-due', $1, 'completed', now(), now(), now() - interval '1 hour')
        "#,
    )
    .bind(i64::try_from(PLAYER).expect("player fits bigint"))
    .execute(db.pool())
    .await
    .expect("seed expired reward session");

    coaching.run_coaching_tick().await;

    assert_eq!(removed_role_ids(&port), [COACHING_REWARD_ROLE_ID]);
}

#[tokio::test]
async fn the_coaching_tick_deletes_queued_coaching_posts_and_retries_failures() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    sqlx::query(
        "INSERT INTO coaching.discord_erasure_queue(kind, channel_id, message_id)
         VALUES ('message', 600, 601), ('thread', 700, 0)",
    )
    .execute(db.pool())
    .await
    .expect("seed queue");
    port.delete_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);

    coaching.run_coaching_tick().await;

    let attempts: Vec<i32> =
        sqlx::query_scalar("SELECT attempts FROM coaching.discord_erasure_queue")
            .fetch_all(db.pool())
            .await
            .expect("attempts");
    assert_eq!(attempts, [1, 1]);

    port.delete_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.run_coaching_tick().await;

    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM coaching.discord_erasure_queue")
        .fetch_one(db.pool())
        .await
        .expect("left");
    assert_eq!(left, 0);
    assert!(port
        .deleted
        .lock()
        .expect("deleted lock")
        .contains(&(600, 601)));
    assert_eq!(
        *port.deleted_threads.lock().expect("deleted_threads lock"),
        [700]
    );
}

async fn seed_closed_coaching_with_newer_request(
    db: &TestDb,
    coaching: &Arc<CoachingRequests>,
    port: &MockCoachingPort,
    key: &str,
    first_click: BridgeInteraction,
) {
    let request_id = seed_expired_request(db, coaching, &format!("{key}-old")).await;
    sqlx::query(
        "UPDATE coaching.requests SET status = 'matched', message_id = 8890, channel_id = $2 WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel fits bigint"))
    .execute(db.pool())
    .await
    .expect("seed matched request");
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(
            id, bot_request_id, coach_id, discord_user_id, discord_username,
            discord_channel_id, status, created_at
        )
        VALUES ($1, $2, '200', $3, 'Player', 500, 'active', now())
        "#,
    )
    .bind(key)
    .bind(request_id)
    .bind(i64::try_from(PLAYER).expect("player fits bigint"))
    .execute(db.pool())
    .await
    .expect("seed session");
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let edits = port.request_edits.lock().expect("edits lock").len();
    handler.handle(first_click).await;
    wait_for_edit_after(port, edits).await;
    seed_expired_request(db, coaching, &format!("{key}-new")).await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    port.removed_roles
        .lock()
        .expect("removed_roles lock")
        .clear();
}

async fn wait_for_edit_after(port: &MockCoachingPort, edits: usize) {
    for _ in 0..200 {
        if port.request_edits.lock().expect("edits lock").len() > edits {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("no card update");
}

fn coach_click(custom_id: String) -> BridgeInteraction {
    BridgeInteraction {
        custom_id,
        user_id: 200,
        guild_id: 1,
        channel_id: 500,
        ..BridgeInteraction::default()
    }
}

#[tokio::test]
async fn repeated_cancel_keeps_role_while_newer_coaching_is_open() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    let custom_id = format!("coach_cancel_repeat-cancel_{PLAYER}");
    seed_closed_coaching_with_newer_request(
        &db,
        &coaching,
        &port,
        "repeat-cancel",
        coach_click(custom_id.clone()),
    )
    .await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };

    handler.handle(coach_click(custom_id)).await;

    assert!(removed_role_ids(&port).is_empty());
}

#[tokio::test]
async fn repeated_complete_keeps_role_while_newer_coaching_is_open() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    let old_request = coaching
        .upsert_request_created_notification(&notification("repeat-complete-old", PLAYER))
        .await
        .expect("upsert")
        .local_request_id;
    let custom_id = format!("coaching_complete_{old_request}");
    seed_closed_coaching_with_newer_request(
        &db,
        &coaching,
        &port,
        "repeat-complete",
        coach_click(custom_id.clone()),
    )
    .await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let edits = port.request_edits.lock().expect("edits lock").len();

    handler.handle(coach_click(custom_id)).await;
    wait_for_edit_after(&port, edits).await;

    assert!(!removed_role_ids(&port).contains(&COACHING_ACTIVE_ROLE_ID));
}

async fn reopen_completion_rewards(
    db: &TestDb,
    port: &MockCoachingPort,
    session_id: &str,
    expires_at: DateTime,
) {
    sqlx::query(
        r#"
        UPDATE coaching.sessions
           SET reward_role_granted_at = NULL,
               survey_sent_at = NULL,
               reward_role_expires_at = $2
         WHERE id = $1
        "#,
    )
    .bind(session_id)
    .bind(expires_at)
    .execute(db.pool())
    .await
    .expect("reopen rewards");
    sqlx::query("DELETE FROM coaching.effect_attempts WHERE subject = $1")
        .bind(session_id)
        .execute(db.pool())
        .await
        .expect("clear attempts");
    port.role_ids.lock().expect("role_ids lock").clear();
    port.added_roles.lock().expect("added_roles lock").clear();
    port.dm_embeds.lock().expect("dm_embeds lock").clear();
}

fn completion_rewards_delivered(port: &MockCoachingPort) -> (bool, bool) {
    let role = port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .any(|(_, _, role_id, _)| *role_id == COACHING_REWARD_ROLE_ID);
    let survey = !port.dm_embeds.lock().expect("dm_embeds lock").is_empty();
    (role, survey)
}

#[tokio::test]
async fn repeated_complete_delivers_rewards_only_while_the_window_is_open() {
    let (db, port, coaching, clock) = launched_coaching().await;
    let old_request = coaching
        .upsert_request_created_notification(&notification("repeat-reward-old", PLAYER))
        .await
        .expect("upsert")
        .local_request_id;
    let custom_id = format!("coaching_complete_{old_request}");
    seed_closed_coaching_with_newer_request(
        &db,
        &coaching,
        &port,
        "repeat-reward",
        coach_click(custom_id.clone()),
    )
    .await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let now = clock.now();

    for (expires_at, delivered) in [
        (now - Duration::days(1), (false, false)),
        (now + Duration::days(1), (true, true)),
    ] {
        reopen_completion_rewards(&db, &port, "repeat-reward", expires_at).await;
        let edits = port.request_edits.lock().expect("edits lock").len();
        handler.handle(coach_click(custom_id.clone())).await;
        wait_for_edit_after(&port, edits).await;
        assert_eq!(completion_rewards_delivered(&port), delivered);
    }
}
