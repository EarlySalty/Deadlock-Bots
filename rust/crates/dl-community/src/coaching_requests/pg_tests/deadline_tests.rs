use super::flow_tests::{create_new_flow_request, flow_coaching, launched_coaching};
use super::*;
use crate::coaching_rework::texts;
use chrono::Duration;

const COACH_A: u64 = 111;
const COACH_B: u64 = 333;
const PLAYER: u64 = 900;

fn click(custom_id: String, user_id: u64) -> BridgeInteraction {
    BridgeInteraction {
        custom_id,
        user_id,
        guild_id: 1,
        channel_id: 500,
        ..BridgeInteraction::default()
    }
}

fn handler(coaching: &Arc<CoachingRequests>) -> CoachingHandler {
    CoachingHandler {
        coaching: coaching.clone(),
    }
}

async fn seed_two_coaches(db: &TestDb) {
    sqlx::query(
        r#"
        INSERT INTO coaching.coaches(id, discord_user_id, display_name, status)
        VALUES ('web-a', 111, 'A', 'active'),
               ('web-b', 333, 'B', 'active')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed coaches");
}

async fn chain_rows(db: &TestDb, request_id: i32) -> Vec<(String, String, i32)> {
    sqlx::query_as::<_, (String, String, i32)>(
        r#"
        SELECT coach_discord_id, kind, cycle
          FROM coaching.suggestion_log
         WHERE bot_request_id = $1 AND kind IN ('assignment', 'handoff', 'owner_fallback')
         ORDER BY sent_at, id
        "#,
    )
    .bind(request_id)
    .fetch_all(db.pool())
    .await
    .expect("chain rows")
}

fn dm_count(port: &MockCoachingPort) -> usize {
    port.dm_messages.lock().expect("dm_messages lock").len()
}

fn post_count(port: &MockCoachingPort) -> usize {
    port.posted.lock().expect("posted lock").len()
}

fn last_dm(port: &MockCoachingPort) -> (u64, CoachingDmIntent, Map<String, Value>) {
    port.dm_messages
        .lock()
        .expect("dm_messages lock")
        .last()
        .cloned()
        .expect("dm sent")
}

fn button_ids(body: &Map<String, Value>) -> Vec<String> {
    body["components"][0]["components"]
        .as_array()
        .map(|buttons| {
            buttons
                .iter()
                .filter_map(|button| button["custom_id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn content(body: &Map<String, Value>) -> String {
    body.get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

async fn request_state(
    db: &TestDb,
    request_id: i32,
) -> (
    String,
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
) {
    sqlx::query_as(
        r#"
        SELECT COALESCE(status, ''), reminder_14_sent_at, silent_closed_at
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request state")
}

#[tokio::test]
async fn zuweisung_ab_tag_sieben_naechster_nach_keine_zeit_und_24h_dann_owner_dann_nichts() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "assign-1").await;
    port.dm_messages.lock().expect("dm_messages lock").clear();

    clock.advance(Duration::days(7) - Duration::minutes(1));
    coaching.run_coaching_tick().await;
    assert!(chain_rows(&db, request_id).await.is_empty());
    assert_eq!(dm_count(&port), 0);

    clock.advance(Duration::minutes(1));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    let rows = chain_rows(&db, request_id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "assignment");
    let first: u64 = rows[0].0.parse().expect("coach id");
    assert_eq!(dm_count(&port), 1);
    let (recipient, intent, body) = last_dm(&port);
    assert_eq!((recipient, intent), (first, CoachingDmIntent::CoachDuty));
    assert!(content(&body).starts_with("Die Anfrage von"));
    assert_eq!(
        button_ids(&body),
        vec![
            format!("coach_claim_{request_id}"),
            format!("coach_notime_{request_id}")
        ]
    );
    let respond_by = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT respond_by FROM coaching.suggestion_log WHERE bot_request_id = $1 AND kind = 'assignment'",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("respond_by");
    assert_eq!(respond_by, Some(clock.now() + Duration::hours(24)));

    handler(&coaching)
        .handle(click(format!("coach_notime_{request_id}"), first))
        .await;
    coaching.run_coaching_tick().await;
    let rows = chain_rows(&db, request_id).await;
    assert_eq!(rows.len(), 2);
    let second: u64 = rows[1].0.parse().expect("coach id");
    assert_ne!(second, first);
    assert_eq!(last_dm(&port).0, second);

    clock.advance(Duration::hours(23));
    coaching.run_coaching_tick().await;
    assert_eq!(dm_count(&port), 2);
    clock.advance(Duration::hours(1));
    coaching.run_coaching_tick().await;
    let rows = chain_rows(&db, request_id).await;
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows[2],
        (
            OWNER_EXCLUDE_ID.to_string(),
            "owner_fallback".to_string(),
            0
        )
    );
    let (owner, _, owner_body) = last_dm(&port);
    assert_eq!(owner, OWNER_EXCLUDE_ID);
    assert!(content(&owner_body).contains("Sie liegt jetzt bei dir."));

    let posts = post_count(&port);
    for _ in 0..3 {
        clock.advance(Duration::days(2));
        coaching.run_coaching_tick().await;
    }
    assert_eq!(dm_count(&port), 3);
    assert_eq!(post_count(&port), posts);
    assert_eq!(chain_rows(&db, request_id).await.len(), 3);
}

#[tokio::test]
async fn offene_anfrage_an_tag_sechzig_wird_nicht_geschlossen_und_bekommt_keine_nachricht() {
    let (db, port, coaching, clock) = launched_coaching().await;
    let request_id = create_new_flow_request(&coaching, "open-60").await;
    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;
    assert_eq!(chain_rows(&db, request_id).await.len(), 1);
    let dms = dm_count(&port);
    let posts = post_count(&port);

    clock.advance(Duration::days(53));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    assert_eq!(dm_count(&port), dms);
    assert_eq!(post_count(&port), posts);
    let (status, _, closed) = request_state(&db, request_id).await;
    assert_eq!(status, "analyzed");
    assert_eq!(closed, None);
}

async fn claim(coaching: &Arc<CoachingRequests>, request_id: i32, coach: u64) {
    let reply = handler(coaching)
        .handle(click(format!("coach_claim_{request_id}"), coach))
        .await;
    assert!(reply
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
}

fn reminders_posted(port: &MockCoachingPort) -> Vec<Vec<u64>> {
    port.posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| message_text(&call.body).contains("seit 14 Tagen angenommen"))
        .map(|call| call.mention_users.clone())
        .collect()
}

#[tokio::test]
async fn erinnerung_tag_14_weitergabe_tag_21_und_stilles_schliessen_tag_30_ab_erster_annahme() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "claimed-1").await;
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;

    clock.set(claimed_at + Duration::days(14) - Duration::minutes(1));
    coaching.run_coaching_tick().await;
    assert!(reminders_posted(&port).is_empty());
    clock.set(claimed_at + Duration::days(14));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    assert_eq!(reminders_posted(&port), vec![vec![COACH_A, PLAYER]]);
    assert!(request_state(&db, request_id).await.1.is_some());

    let dms = dm_count(&port);
    clock.set(claimed_at + Duration::days(21));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    assert_eq!(
        chain_rows(&db, request_id).await,
        vec![(COACH_B.to_string(), "handoff".to_string(), 0)]
    );
    assert_eq!(dm_count(&port), dms + 1);
    let (recipient, intent, body) = last_dm(&port);
    assert_eq!((recipient, intent), (COACH_B, CoachingDmIntent::CoachDuty));
    assert!(content(&body).starts_with("Das Coaching von"));
    assert_eq!(
        button_ids(&body),
        vec![
            format!("coach_handoff_claim_{request_id}"),
            format!("coach_handoff_notime_{request_id}")
        ]
    );

    let stranger = handler(&coaching)
        .handle(click(format!("coach_handoff_claim_{request_id}"), 999))
        .await;
    assert_eq!(
        stranger.content.as_deref(),
        Some("Diese Anfrage ist bereits vergeben.")
    );
    let owner = handler(&coaching)
        .handle(click(format!("coach_handoff_claim_{request_id}"), COACH_A))
        .await;
    assert!(owner
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    clock.advance(Duration::hours(2));
    let taken = handler(&coaching)
        .handle(click(format!("coach_handoff_claim_{request_id}"), COACH_B))
        .await;
    assert!(taken
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    let again = handler(&coaching)
        .handle(click(format!("coach_handoff_claim_{request_id}"), COACH_B))
        .await;
    assert!(again
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    let late_stranger = handler(&coaching)
        .handle(click(format!("coach_handoff_claim_{request_id}"), COACH_A))
        .await;
    assert_eq!(
        late_stranger.content.as_deref(),
        Some("Diese Anfrage ist bereits vergeben.")
    );
    let sessions = sqlx::query_as::<_, (String, String, Option<String>)>(
        "SELECT coach_id, status, end_reason FROM coaching.sessions WHERE bot_request_id = $1 ORDER BY created_at",
    )
    .bind(request_id)
    .fetch_all(db.pool())
    .await
    .expect("sessions");
    assert_eq!(
        sessions,
        vec![
            (
                COACH_A.to_string(),
                "aborted".to_string(),
                Some("released".to_string())
            ),
            (COACH_B.to_string(), "active".to_string(), None),
        ]
    );

    clock.set(claimed_at + Duration::days(30) - Duration::minutes(1));
    coaching.run_coaching_tick().await;
    assert_eq!(request_state(&db, request_id).await.0, "matched");
    let dms = dm_count(&port);
    let posts = post_count(&port);
    clock.set(claimed_at + Duration::days(30));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;
    let (status, _, closed) = request_state(&db, request_id).await;
    assert_eq!(status, "cancelled");
    assert_eq!(closed, Some(claimed_at + Duration::days(30)));
    assert_eq!(dm_count(&port), dms);
    assert_eq!(post_count(&port), posts);
}

#[tokio::test]
async fn keine_zeit_bei_weitergabe_fragt_den_naechsten_und_am_ende_den_owner() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "handoff-notime").await;
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    clock.set(claimed_at + Duration::days(21));
    coaching.run_coaching_tick().await;
    let reply = handler(&coaching)
        .handle(click(format!("coach_handoff_notime_{request_id}"), COACH_B))
        .await;
    assert_eq!(reply.content.as_deref(), Some(texts::handoff_declined()));
    let again = handler(&coaching)
        .handle(click(format!("coach_handoff_notime_{request_id}"), COACH_B))
        .await;
    assert_eq!(again.content.as_deref(), Some(texts::handoff_declined()));
    coaching.run_coaching_tick().await;
    assert_eq!(
        chain_rows(&db, request_id).await,
        vec![
            (COACH_B.to_string(), "handoff".to_string(), 0),
            (OWNER_EXCLUDE_ID.to_string(), "handoff".to_string(), 0),
        ]
    );
    assert_eq!(last_dm(&port).0, OWNER_EXCLUDE_ID);
    let dms = dm_count(&port);
    clock.advance(Duration::days(2));
    coaching.run_coaching_tick().await;
    assert_eq!(dm_count(&port), dms);
}

#[tokio::test]
async fn freigabe_startet_die_fristen_neu() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "restart-1").await;
    let start = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    clock.set(start + Duration::days(14));
    coaching.run_coaching_tick().await;
    assert_eq!(reminders_posted(&port).len(), 1);

    clock.set(start + Duration::days(15));
    handler(&coaching)
        .handle(click(
            format!("coach_release_{request_id}_{PLAYER}"),
            COACH_A,
        ))
        .await;
    let (status, reminder, _) = request_state(&db, request_id).await;
    assert_eq!((status.as_str(), reminder), ("analyzed", None));
    clock.set(start + Duration::days(16));
    claim(&coaching, request_id, COACH_B).await;

    clock.set(start + Duration::days(29));
    coaching.run_coaching_tick().await;
    assert_eq!(reminders_posted(&port).len(), 1);
    clock.set(start + Duration::days(30));
    coaching.run_coaching_tick().await;
    assert_eq!(request_state(&db, request_id).await.0, "matched");
    assert_eq!(reminders_posted(&port).len(), 2);
    assert_eq!(reminders_posted(&port)[1], vec![COACH_B, PLAYER]);
    clock.set(start + Duration::days(37));
    coaching.run_coaching_tick().await;
    assert_eq!(
        chain_rows(&db, request_id).await,
        vec![(OWNER_EXCLUDE_ID.to_string(), "handoff".to_string(), 1)]
    );
}

async fn handoff_marker(db: &TestDb, request_id: i32) -> Option<chrono::DateTime<chrono::Utc>> {
    sqlx::query_scalar("SELECT handoff_21_at FROM coaching.requests WHERE bot_request_id = $1")
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("handoff marker")
}

async fn cleanup_state(
    db: &TestDb,
    request_id: i32,
) -> (
    Option<chrono::DateTime<chrono::Utc>>,
    Option<chrono::DateTime<chrono::Utc>>,
) {
    sqlx::query_as(
        "SELECT role_removed_at, close_cleanup_done_at FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("cleanup state")
}

#[tokio::test]
async fn erneute_annahme_nach_freigabe_setzt_den_tag_dreissig_anker_neu() {
    let (db, _port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "reanchor-1").await;
    let start = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    let released = start + Duration::days(15);
    clock.set(released);
    handler(&coaching)
        .handle(click(
            format!("coach_release_{request_id}_{PLAYER}"),
            COACH_A,
        ))
        .await;
    clock.set(released + Duration::days(10));
    claim(&coaching, request_id, COACH_B).await;

    clock.set(released + Duration::days(30));
    coaching.run_coaching_tick().await;
    let (status, _, closed) = request_state(&db, request_id).await;
    assert_eq!((status.as_str(), closed), ("matched", None));

    clock.set(released + Duration::days(40));
    coaching.run_coaching_tick().await;
    let (status, _, closed) = request_state(&db, request_id).await;
    assert_eq!(status, "cancelled");
    assert_eq!(closed, Some(released + Duration::days(40)));
}

#[tokio::test]
async fn weitergabe_ohne_zugestelltes_angebot_bleibt_offen_bis_zur_zustellung() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "handoff-lost").await;
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .extend([COACH_B, OWNER_EXCLUDE_ID]);

    clock.set(claimed_at + Duration::days(21));
    coaching.run_coaching_tick().await;
    assert!(chain_rows(&db, request_id).await.is_empty());
    assert_eq!(handoff_marker(&db, request_id).await, None);

    port.dm_errors.lock().expect("dm_errors lock").clear();
    clock.advance(Duration::minutes(5));
    coaching.run_coaching_tick().await;
    assert_eq!(
        chain_rows(&db, request_id).await,
        vec![(COACH_B.to_string(), "handoff".to_string(), 0)]
    );
    assert!(handoff_marker(&db, request_id).await.is_some());
    assert_eq!(last_dm(&port).0, COACH_B);
}

#[tokio::test]
async fn aufraeumen_nach_stillem_schliessen_ueberlebt_einen_neustart() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "cleanup-1").await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(PLAYER);

    clock.set(claimed_at + Duration::days(30));
    coaching.run_coaching_tick().await;
    assert_eq!(request_state(&db, request_id).await.0, "cancelled");
    assert_eq!(cleanup_state(&db, request_id).await, (None, None));
    assert!(port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .is_empty());

    let restarted = CoachingRequests::new_with_clock(
        db.pool().clone(),
        port.clone(),
        None,
        1,
        None,
        clock.clone(),
    );
    port.role_errors.lock().expect("role_errors lock").clear();
    clock.advance(Duration::minutes(5));
    restarted.run_coaching_tick().await;
    let (role_removed, cleanup_done) = cleanup_state(&db, request_id).await;
    assert_eq!(role_removed, Some(clock.now()));
    assert_eq!(cleanup_done, Some(clock.now()));
    let removed: Vec<(u64, u64)> = port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .iter()
        .map(|(_, user, role, _)| (*user, *role))
        .collect();
    assert_eq!(removed, vec![(PLAYER, COACHING_ACTIVE_ROLE_ID)]);

    clock.advance(Duration::minutes(5));
    restarted.run_coaching_tick().await;
    assert_eq!(
        port.removed_roles.lock().expect("removed_roles lock").len(),
        1
    );
}

async fn reminder_14_given_up(db: &TestDb) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM coaching.effect_attempts WHERE effect = 'reminder_14' AND gave_up_at IS NOT NULL)",
    )
    .fetch_one(db.pool())
    .await
    .expect("effect attempts")
}

#[tokio::test]
async fn aufgegebene_erinnerung_tag_14_bleibt_unmarkiert_und_wird_nicht_wiederholt() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "reminder-lost").await;
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    port.thread_post_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);

    clock.set(claimed_at + Duration::days(14));
    for _ in 0..8 {
        coaching.run_coaching_tick().await;
        clock.advance(Duration::hours(1));
    }
    assert_eq!(request_state(&db, request_id).await.1, None);
    assert!(reminder_14_given_up(&db).await);

    port.thread_post_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.run_coaching_tick().await;
    assert!(reminders_posted(&port).is_empty());
    assert_eq!(request_state(&db, request_id).await.1, None);
}

fn outward_effects(port: &MockCoachingPort) -> [usize; 7] {
    [
        port.dm_messages.lock().expect("dm_messages lock").len(),
        port.posted.lock().expect("posted lock").len(),
        port.message_edits.lock().expect("message_edits lock").len(),
        port.cards.lock().expect("cards lock").len(),
        port.card_edits.lock().expect("card_edits lock").len(),
        port.added_roles.lock().expect("added_roles lock").len(),
        port.removed_roles.lock().expect("removed_roles lock").len(),
    ]
}

#[tokio::test]
async fn ohne_launch_anker_bleiben_alle_schleifen_stumm_und_starten_erst_mit_dem_anker() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_two_coaches(&db).await;
    seed_legacy_due_rows(&db, clock.now()).await;
    let request_id = create_new_flow_request(&coaching, "pre-anchor").await;
    let claimed_at = clock.now();
    claim(&coaching, request_id, COACH_A).await;
    let before = outward_effects(&port);

    for day in [14, 21, 30] {
        clock.set(claimed_at + Duration::days(day));
        coaching.run_coaching_tick().await;
        coaching.scan_survey_sessions().await;
        coaching.expire_roles().await;
    }
    assert_eq!(outward_effects(&port), before);
    assert_eq!(request_state(&db, request_id).await.0, "matched");
    assert_eq!(legacy_due_markers(&db).await, (0, 0, 0));

    sqlx::query(
        "INSERT INTO coaching.launch_steps(step, started_at, done_at) VALUES ('launch', $1, $1)",
    )
    .bind(clock.now())
    .execute(db.pool())
    .await
    .expect("late launch anchor");
    clock.set(claimed_at + Duration::days(14));
    coaching.run_coaching_tick().await;
    coaching.scan_survey_sessions().await;
    coaching.expire_roles().await;
    assert_eq!(reminders_posted(&port), vec![vec![COACH_A, PLAYER]]);
    let after = outward_effects(&port);
    assert_eq!((after[5], after[6]), (before[5], before[6]));
    assert_eq!(legacy_due_markers(&db).await, (0, 0, 0));
}

async fn seed_legacy_due_rows(db: &TestDb, now: chrono::DateTime<chrono::Utc>) {
    sqlx::query(
        r#"
        INSERT INTO coaching.requests(
            request_uid, bot_request_id, discord_user_id, discord_username, rank, subrank,
            hero, status, created_at, role_expires_at
        )
        VALUES ('uid-legacy-9001', 9001, 9100, 'legacy', 'Oracle 3', '3', 'Haze', 'matched',
                $1::timestamptz - INTERVAL '60 days', $1::timestamptz - INTERVAL '1 hour')
        "#,
    )
    .bind(now)
    .execute(db.pool())
    .await
    .expect("seed legacy request");
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(
            id, bot_request_id, coach_id, discord_user_id, status, created_at,
            completed_at, reward_role_expires_at, voice_started_at, voice_last_seen_at
        )
        VALUES ('legacy-reward', NULL, 'web-a', 9101, 'completed', $1::timestamptz - INTERVAL '60 days',
                $1::timestamptz - INTERVAL '50 days', $1::timestamptz - INTERVAL '1 hour', NULL, NULL),
               ('legacy-active', 9001, 'web-a', 9100, 'active', $1::timestamptz - INTERVAL '60 days',
                NULL, NULL, $1::timestamptz - INTERVAL '59 days', $1::timestamptz - INTERVAL '59 days')
        "#,
    )
    .bind(now)
    .execute(db.pool())
    .await
    .expect("seed legacy sessions");
}

async fn legacy_due_markers(db: &TestDb) -> (i64, i64, i64) {
    sqlx::query_as::<_, (i64, i64, i64)>(
        r#"
        SELECT
            (SELECT COUNT(*) FROM coaching.requests
              WHERE bot_request_id = 9001 AND role_removed_at IS NOT NULL),
            (SELECT COUNT(*) FROM coaching.sessions
              WHERE id = 'legacy-reward' AND reward_role_removed_at IS NOT NULL),
            (SELECT COUNT(*) FROM coaching.sessions
              WHERE id = 'legacy-active' AND (status <> 'active' OR survey_sent_at IS NOT NULL))
        "#,
    )
    .fetch_one(db.pool())
    .await
    .expect("legacy markers")
}

async fn seed_voice_tracked_legacy_session(db: &TestDb, voice_at: chrono::DateTime<chrono::Utc>) {
    sqlx::query(
        r#"
        INSERT INTO coaching.requests(
            request_uid, bot_request_id, discord_user_id, discord_username, rank, subrank,
            hero, status, created_at
        )
        VALUES ('uid-legacy-9002', 9002, 9200, 'legacy-voice', 'Oracle 3', '3', 'Haze',
                'matched', $1::timestamptz - INTERVAL '60 days')
        "#,
    )
    .bind(voice_at)
    .execute(db.pool())
    .await
    .expect("seed voice request");
    sqlx::query(
        r#"
        INSERT INTO coaching.sessions(
            id, bot_request_id, coach_id, discord_user_id, status, created_at,
            voice_started_at, voice_last_seen_at
        )
        VALUES ('legacy-voice', 9002, 'web-a', 9200, 'active', $1::timestamptz - INTERVAL '60 days',
                $1, $1)
        "#,
    )
    .bind(voice_at)
    .execute(db.pool())
    .await
    .expect("seed voice session");
}

async fn session_status(db: &TestDb, id: &str) -> (String, bool) {
    sqlx::query_as::<_, (String, bool)>(
        "SELECT status, survey_sent_at IS NOT NULL FROM coaching.sessions WHERE id = $1",
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .expect("session status")
}

fn survey_embeds_for(port: &MockCoachingPort, user: u64) -> usize {
    port.dm_embeds
        .lock()
        .expect("dm_embeds lock")
        .iter()
        .filter(|(recipient, _)| *recipient == user)
        .count()
}

#[tokio::test]
async fn alte_session_mit_voice_vor_dem_anker_schliesst_erst_nach_gemeinsamem_voice_ab_dem_anker() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_two_coaches(&db).await;
    seed_legacy_due_rows(&db, clock.now()).await;
    let anchor = clock.now();
    seed_voice_tracked_legacy_session(&db, anchor - Duration::hours(1)).await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((9200, vec![COACHING_ACTIVE_ROLE_ID]));
    let before_anchor = outward_effects(&port);

    coaching.scan_survey_sessions().await;
    assert_eq!(outward_effects(&port), before_anchor);
    assert_eq!(survey_embeds_for(&port, 9200), 0);

    sqlx::query(
        "INSERT INTO coaching.launch_steps(step, started_at, done_at) VALUES ('launch', $1, $1)",
    )
    .bind(anchor)
    .execute(db.pool())
    .await
    .expect("launch anchor");
    clock.set(anchor + Duration::hours(1));
    coaching.scan_survey_sessions().await;
    assert_eq!(outward_effects(&port), before_anchor);
    assert_eq!(
        session_status(&db, "legacy-voice").await,
        ("active".into(), false)
    );
    assert_eq!(
        session_status(&db, "legacy-active").await,
        ("active".into(), false)
    );

    {
        let mut voice = port.voice_channels.lock().expect("voice_channels lock");
        voice.insert(9200, 7_000);
        voice.insert(COACH_A, 7_000);
    }
    coaching.scan_survey_sessions().await;
    assert_eq!(outward_effects(&port), before_anchor);
    port.voice_channels
        .lock()
        .expect("voice_channels lock")
        .clear();
    clock.advance(Duration::minutes(11));
    coaching.scan_survey_sessions().await;

    assert_eq!(
        session_status(&db, "legacy-voice").await,
        ("completed".into(), true)
    );
    assert_eq!(survey_embeds_for(&port, 9200), 1);
    assert_eq!(request_state(&db, 9002).await.0, "completed");
    let removed = port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .clone();
    assert!(removed
        .iter()
        .any(|(_, user, role, _)| *user == 9200 && *role == COACHING_ACTIVE_ROLE_ID));
    let added = port.added_roles.lock().expect("added_roles lock").clone();
    assert!(added
        .iter()
        .any(|(_, user, role, _)| *user == 9200 && *role == COACHING_REWARD_ROLE_ID));
    assert_eq!(
        session_status(&db, "legacy-active").await,
        ("active".into(), false)
    );
    assert_eq!(survey_embeds_for(&port, 9100), 0);
    assert_eq!(legacy_due_markers(&db).await, (0, 0, 0));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_assignment_dm_counts_as_offered_and_is_not_repeated() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "assign-unclear").await;
    port.dm_messages.lock().expect("dm_messages lock").clear();
    port.dm_outcomes.lock().expect("dm_outcomes lock").extend([
        (COACH_A, DmOutcome::Uncertain),
        (COACH_B, DmOutcome::Uncertain),
    ]);

    clock.advance(Duration::days(7));
    coaching.run_coaching_tick().await;
    coaching.run_coaching_tick().await;

    let rows = chain_rows(&db, request_id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, "assignment");
    assert_eq!(dm_count(&port), 1);
}

fn panels_posted(port: &MockCoachingPort) -> usize {
    port.posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| {
            serde_json::to_string(&call.body).is_ok_and(|raw| raw.contains("coach_cancel_"))
                && !content(&call.body).contains("seit 14 Tagen angenommen")
        })
        .count()
}

async fn panel_recorded(db: &TestDb, request_id: i32) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT discord_thread_id IS NOT NULL FROM coaching.sessions WHERE bot_request_id = $1 AND status = 'active'",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("session thread")
}

async fn tick_hourly(coaching: &Arc<CoachingRequests>, clock: &ManualClock, ticks: usize) {
    for _ in 0..ticks {
        clock.advance(Duration::hours(1));
        coaching.run_coaching_tick().await;
    }
}

#[tokio::test]
async fn unklare_erinnerung_tag_14_wird_nicht_wiederholt() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "reminder-unclear").await;
    claim(&coaching, request_id, COACH_A).await;
    port.post_unclear_delivered
        .store(true, std::sync::atomic::Ordering::SeqCst);

    clock.advance(Duration::days(14));
    tick_hourly(&coaching, &clock, 4).await;

    assert_eq!(reminders_posted(&port).len(), 1);
    assert!(request_state(&db, request_id).await.1.is_some());
}

#[tokio::test]
async fn klar_abgelehnte_erinnerung_tag_14_wird_nachgeholt() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "reminder-refused").await;
    claim(&coaching, request_id, COACH_A).await;
    port.thread_post_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);

    clock.advance(Duration::days(14));
    coaching.run_coaching_tick().await;
    assert!(reminders_posted(&port).is_empty());
    assert_eq!(request_state(&db, request_id).await.1, None);

    port.thread_post_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    tick_hourly(&coaching, &clock, 2).await;
    assert_eq!(reminders_posted(&port).len(), 1);
}

#[tokio::test]
async fn unklares_thread_panel_das_im_thread_steht_wird_nicht_neu_gepostet() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "panel-found").await;
    port.post_unclear_delivered
        .store(true, std::sync::atomic::Ordering::SeqCst);

    claim(&coaching, request_id, COACH_A).await;
    tick_hourly(&coaching, &clock, 2).await;

    assert_eq!(panels_posted(&port), 1);
    assert!(panel_recorded(&db, request_id).await);
}

#[tokio::test]
async fn unklares_thread_panel_das_fehlt_wird_nach_dem_nachlesen_gepostet() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "panel-absent").await;
    port.post_unclear_lost
        .store(true, std::sync::atomic::Ordering::SeqCst);

    claim(&coaching, request_id, COACH_A).await;
    assert_eq!(panels_posted(&port), 0);
    assert!(!panel_recorded(&db, request_id).await);

    port.post_unclear_lost
        .store(false, std::sync::atomic::Ordering::SeqCst);
    tick_hourly(&coaching, &clock, 3).await;
    assert_eq!(panels_posted(&port), 1);
    assert!(panel_recorded(&db, request_id).await);
}

#[tokio::test]
async fn ohne_gelesenen_thread_wird_kein_panel_gepostet() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "panel-unread").await;
    port.read_back_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);

    claim(&coaching, request_id, COACH_A).await;
    tick_hourly(&coaching, &clock, 1).await;
    assert_eq!(panels_posted(&port), 0);
    assert!(!panel_recorded(&db, request_id).await);

    port.read_back_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    tick_hourly(&coaching, &clock, 3).await;
    assert_eq!(panels_posted(&port), 1);
    assert!(panel_recorded(&db, request_id).await);
}

async fn request_thread(db: &TestDb, request_id: i32) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request thread")
}

#[tokio::test]
async fn verlorene_thread_antwort_wird_uebernommen() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "thread-lost").await;
    port.thread_answer_lost
        .store(true, std::sync::atomic::Ordering::SeqCst);

    claim(&coaching, request_id, COACH_A).await;

    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
    assert!(request_thread(&db, request_id).await.is_some());
    assert_eq!(panels_posted(&port), 1);
}

#[tokio::test]
async fn thread_einer_anderen_anfrage_desselben_spielers_bleibt_dort() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let first = create_new_flow_request(&coaching, "thread-first").await;
    let second = create_new_flow_request(&coaching, "thread-second").await;

    claim(&coaching, first, COACH_A).await;
    claim(&coaching, second, COACH_B).await;

    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        2
    );
    assert_ne!(
        request_thread(&db, first).await,
        request_thread(&db, second).await
    );
}

#[tokio::test]
async fn thread_wird_auch_ueber_zwei_prozesse_nur_einmal_angelegt() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_two_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "thread-race").await;
    claim(&coaching, request_id, COACH_A).await;
    sqlx::query("UPDATE coaching.requests SET thread_id = NULL WHERE bot_request_id = $1")
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("drop request thread");
    sqlx::query("UPDATE coaching.sessions SET discord_thread_id = NULL WHERE bot_request_id = $1")
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("drop session thread");
    port.existing_threads
        .lock()
        .expect("existing_threads lock")
        .clear();
    let created_before = port
        .threads_created
        .lock()
        .expect("threads_created lock")
        .len();
    let other = CoachingRequests::new_with_clock(
        db.pool().clone(),
        port.clone(),
        None,
        1,
        None,
        clock.clone(),
    );
    port.block_next_thread
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let first = tokio::spawn({
        let coaching = coaching.clone();
        async move { coaching.ensure_thread_for_claimed(request_id).await }
    });
    port.thread_arrived.notified().await;
    let second = tokio::spawn(async move { other.ensure_thread_for_claimed(request_id).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    port.thread_release.notify_one();

    let first = first.await.expect("first task");
    let second = second.await.expect("second task");
    assert!(matches!(first, Ok(Some(_))));
    assert_eq!(first, second);
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        created_before + 1
    );
}
