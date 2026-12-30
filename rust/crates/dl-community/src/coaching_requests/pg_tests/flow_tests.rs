use super::*;
use crate::coaching_rework::suggestion_log::LogKind;
use chrono::TimeZone;

const WISH_COACH: u64 = 555;
const MATCH_COACH: u64 = 111;
const OTHER_PROFILE_COACH: u64 = 222;
const CLOSED_COACH: u64 = 333;
const SUPPRESSED_COACH: u64 = 444;
const VACATION_COACH: u64 = 666;
const PLAYER: u64 = 900;

fn t0() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc
        .with_ymd_and_hms(2026, 12, 3, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

pub(super) async fn flow_coaching() -> (
    TestDb,
    Arc<MockCoachingPort>,
    Arc<CoachingRequests>,
    Arc<ManualClock>,
) {
    let db = test_pool().await.expect("test pool");
    let port = Arc::new(MockCoachingPort::default());
    for coach in [12345, MATCH_COACH, CLOSED_COACH, WISH_COACH, 200, 201] {
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((coach, vec![COACH_ROLE_ID]));
    }
    let clock = ManualClock::new(t0());
    let coaching = CoachingRequests::new_with_clock(
        db.pool().clone(),
        port.clone(),
        None,
        1,
        None,
        clock.clone(),
    );
    (db, port, coaching, clock)
}

pub(super) async fn launched_coaching() -> (
    TestDb,
    Arc<MockCoachingPort>,
    Arc<CoachingRequests>,
    Arc<ManualClock>,
) {
    let launched = flow_coaching().await;
    seed_launch_anchor(launched.0.pool()).await;
    launched
}

async fn seed_coaches(db: &TestDb) {
    sqlx::query(
        r#"
        INSERT INTO coaching.coaches(id, discord_user_id, display_name, status, main_heroes,
                                     wanted_heroes, rank_min, rank_max, coach_experience,
                                     time_keys, vacation_from, vacation_until)
        VALUES ('web-match', 111, 'Match', 'active', '{Ivy}', '{}', 'Seeker', 'Eternus',
                'einige', '{flexibel}', NULL, NULL),
               ('web-other', 222, 'Other', 'active', '{Haze}', '{}', 'Initiate', 'Seeker',
                'einige', '{flexibel}', NULL, NULL),
               ('web-closed', 333, 'Closed', 'active', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL),
               ('web-suppressed', 444, 'Suppressed', 'active', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL),
               ('coach-web-1', 555, 'Wish', 'active', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL),
               ('web-owner', 662995601738170389, 'Owner', 'active', '{}', '{}', NULL, NULL, NULL, '{}', NULL, NULL),
               ('web-vacation', 666, 'Vacation', 'active', '{}', '{}', NULL, NULL, NULL, '{}',
                '2026-12-01', '2026-12-10')
        "#,
    )
    .execute(db.pool())
    .await
    .expect("seed coaches");
}

fn new_flow_item(website_request_id: &str) -> Value {
    let mut item = request_created_item(website_request_id, PLAYER);
    item["preferred_coach_id"] = json!("coach-web-1");
    item["experience_key"] = json!("erfahren");
    item["time_keys"] = json!(["werktags_abend"]);
    item["steam_linked"] = json!(true);
    item
}

pub(super) async fn create_new_flow_request(
    coaching: &CoachingRequests,
    website_request_id: &str,
) -> i32 {
    coaching
        .post_request_created_notification(&new_flow_item(website_request_id))
        .await
        .expect("request created");
    request_id_for(coaching, website_request_id).await
}

async fn request_id_for(coaching: &CoachingRequests, website_request_id: &str) -> i32 {
    sqlx::query_scalar::<_, i32>(
        "SELECT bot_request_id FROM coaching.requests WHERE website_request_id = $1",
    )
    .bind(website_request_id)
    .fetch_one(&coaching.pool)
    .await
    .expect("request id")
}

async fn log_channels(db: &TestDb, request_id: i32) -> Vec<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        r#"
        SELECT coach_discord_id, channel
          FROM coaching.suggestion_log
         WHERE bot_request_id = $1
         ORDER BY coach_discord_id
        "#,
    )
    .bind(request_id)
    .fetch_all(db.pool())
    .await
    .expect("log rows")
}

fn dm_recipients(port: &MockCoachingPort) -> Vec<u64> {
    let mut ids: Vec<u64> = port
        .dm_messages
        .lock()
        .expect("dm_messages lock")
        .iter()
        .map(|(user, _, _)| *user)
        .collect();
    ids.sort_unstable();
    ids
}

#[tokio::test]
async fn future_only_skips_old_intake_and_delivers_new_request() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_coaches(&db).await;
    sqlx::query(
        "INSERT INTO coaching.requests(request_uid, bot_request_id, website_request_id,
         discord_user_id, discord_username, rank, subrank, status, created_at)
         VALUES ('old-future-only', 700, 'old-future-only', 900, 'Old', 'Oracle 3', '3', 'pending',
                 now() - interval '1 day')",
    )
    .execute(db.pool())
    .await
    .expect("legacy request");
    assert!(activate_future_only(db.pool()).await.expect("activate"));
    let anchor: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT started_at FROM coaching.launch_steps WHERE step='launch'")
            .fetch_one(db.pool())
            .await
            .expect("anchor");
    clock.set(anchor + chrono::Duration::seconds(1));

    coaching
        .post_request_created_notification(&new_flow_item("old-future-only"))
        .await
        .expect("old request acknowledged silently");
    assert!(port.cards.lock().expect("cards").is_empty());
    assert!(dm_recipients(&port).is_empty());
    let old_started: bool = sqlx::query_scalar(
        "SELECT deadline_start_at IS NOT NULL FROM coaching.requests WHERE bot_request_id=700",
    )
    .fetch_one(db.pool())
    .await
    .expect("legacy marker");
    assert!(!old_started);

    let new_id = create_new_flow_request(&coaching, "new-future-only").await;
    assert!(coaching
        .request_delivery_allowed(i64::from(new_id))
        .await
        .expect("new request"));
    assert_eq!(port.cards.lock().expect("cards").len(), 1);
    assert!(!dm_recipients(&port).is_empty());
}

#[tokio::test]
async fn neue_anfrage_postet_genau_eine_karte_im_anfragen_kanal() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "card-1").await;

    let cards = port.cards.lock().expect("cards lock").clone();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].channel_id, COACHING_REQUESTS_CHANNEL_ID);
    assert_eq!((cards[0].request_id, cards[0].cycle), (request_id, 0));
    assert!(cards[0].mention_users.is_empty());
    let buttons = container_buttons(&cards[0].body);
    let ids: Vec<&str> = buttons
        .iter()
        .filter_map(|button| button["custom_id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            format!("coach_claim_{request_id}"),
            format!("coach_notime_{request_id}")
        ]
    );
    assert_eq!(
        buttons[2]["url"],
        json!(format!(
            "https://deutsche-deadlock-community.de/coaching/coach/anfragen#anfrage-{request_id}"
        ))
    );
    assert!(port
        .channel_texts
        .lock()
        .expect("channel_texts lock")
        .is_empty());

    let row = sqlx::query(
        r#"
        SELECT card_channel_id, card_message_id, channel_id, message_id, deadline_start_at,
               status, experience_key, time_keys
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request row");
    let card_channel: Option<String> = row.get("card_channel_id");
    let card_message: Option<String> = row.get("card_message_id");
    assert_eq!(card_channel, Some(COACHING_REQUESTS_CHANNEL_ID.to_string()));
    assert_eq!(card_message, Some(20_000.to_string()));
    assert_eq!(row.get::<Option<i64>, _>("channel_id"), None);
    assert_eq!(row.get::<Option<i64>, _>("message_id"), None);
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("deadline_start_at"),
        Some(t0())
    );
    assert_eq!(row.get::<String, _>("status"), "analyzed");
    assert_eq!(
        row.get::<Option<String>, _>("experience_key").as_deref(),
        Some("erfahren")
    );
    assert_eq!(
        row.get::<Option<Vec<String>>, _>("time_keys"),
        Some(vec!["werktags_abend".to_string()])
    );
    assert!(port
        .added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .any(|(_, user, role, _)| *user == PLAYER && *role == COACHING_ACTIVE_ROLE_ID));
}

#[tokio::test]
async fn vorschlaege_gehen_an_passende_coaches_und_fallen_bei_zu_dms_auf_coach_chat() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    port.dm_outcomes.lock().expect("dm_outcomes lock").extend([
        (CLOSED_COACH, DmOutcome::Closed),
        (SUPPRESSED_COACH, DmOutcome::Suppressed),
    ]);
    port.precheck_result
        .lock()
        .expect("precheck_result lock")
        .replace(PrecheckSummary {
            matches: 20,
            win_rate: 0.55,
            avg_kda: "3.1".to_string(),
            top_heroes: vec!["Ivy".to_string()],
        });
    let request_id = create_new_flow_request(&coaching, "suggest-1").await;

    assert_eq!(
        dm_recipients(&port),
        vec![MATCH_COACH, CLOSED_COACH, SUPPRESSED_COACH, WISH_COACH]
    );
    for excluded in [OTHER_PROFILE_COACH, VACATION_COACH, OWNER_EXCLUDE_ID] {
        assert!(!dm_recipients(&port).contains(&excluded));
    }
    let dms = port.dm_messages.lock().expect("dm_messages lock").clone();
    assert!(dms
        .iter()
        .all(|(_, intent, _)| *intent == CoachingDmIntent::CoachDuty));
    let content = |user: u64| -> String {
        dms.iter()
            .find(|(id, _, _)| *id == user)
            .and_then(|(_, _, body)| body["content"].as_str().map(str::to_string))
            .unwrap_or_default()
    };
    assert!(content(WISH_COACH).starts_with("Player900 hat dich als Wunschcoach angegeben!"));
    let suggestion = content(MATCH_COACH);
    assert!(suggestion.starts_with("Neue Coaching-Anfrage von Player900"));
    assert!(suggestion.contains("Held und Rang passen zu deinem Profil."));
    assert!(suggestion.contains("Erfahrung: Erfahren (300 bis 1000 Spiele)"));
    assert!(suggestion.contains("Zeiten: Werktags abends"));
    assert!(suggestion.contains("Pre-Check: 20 Spiele, 55 % Siegquote"));
    let dm_ids: Vec<String> = dms[0].2["components"][0]["components"]
        .as_array()
        .expect("dm buttons")
        .iter()
        .filter_map(|button| button["custom_id"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        dm_ids,
        vec![
            format!("coach_claim_{request_id}"),
            format!("coach_notime_{request_id}")
        ]
    );

    let posted = port.posted.lock().expect("posted lock").clone();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].channel_id, COACH_CHAT_CHANNEL_ID);
    assert_eq!(posted[0].mention_users, vec![CLOSED_COACH]);
    assert!(posted[0].body["content"]
        .as_str()
        .unwrap_or_default()
        .starts_with("<@333> Ich konnte dir keine DM schicken"));

    assert_eq!(
        log_channels(&db, request_id).await,
        vec![
            ("111".to_string(), "dm".to_string()),
            ("333".to_string(), "mention".to_string()),
            ("555".to_string(), "dm".to_string()),
        ]
    );
}

#[tokio::test]
async fn erneuter_lauf_der_anlage_sendet_keine_zweite_karte_und_keine_zweite_dm() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(MATCH_COACH);
    let item = new_flow_item("retry-1");
    assert!(coaching
        .post_request_created_notification(&item)
        .await
        .is_err());
    let request_id = request_id_for(&coaching, "retry-1").await;
    assert!(!log_channels(&db, request_id)
        .await
        .iter()
        .any(|(coach, _)| coach == "111"));

    port.dm_errors.lock().expect("dm_errors lock").clear();
    coaching
        .post_request_created_notification(&item)
        .await
        .expect("retry");
    coaching
        .post_request_created_notification(&item)
        .await
        .expect("third run");

    assert_eq!(port.cards.lock().expect("cards lock").len(), 1);
    assert_eq!(
        dm_recipients(&port),
        vec![
            MATCH_COACH,
            MATCH_COACH,
            CLOSED_COACH,
            SUPPRESSED_COACH,
            WISH_COACH
        ]
    );
    assert_eq!(log_channels(&db, request_id).await.len(), 4);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn erneute_anlage_nach_annahme_sendet_keine_vorschlags_dm() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(MATCH_COACH);
    let item = new_flow_item("redeliver-claimed");
    assert!(coaching
        .post_request_created_notification(&item)
        .await
        .is_err());
    let request_id = request_id_for(&coaching, "redeliver-claimed").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), WISH_COACH, 1))
        .await;
    port.dm_errors.lock().expect("dm_errors lock").clear();
    let dms_before = dm_recipients(&port);

    coaching
        .post_request_created_notification(&item)
        .await
        .expect("redelivery");

    assert_eq!(dm_recipients(&port), dms_before);
    assert!(!log_channels(&db, request_id)
        .await
        .iter()
        .any(|(coach, _)| coach == "111"));
    assert_eq!(port.cards.lock().expect("cards lock").len(), 1);
}

fn click(custom_id: String, user_id: u64, guild_id: u64) -> BridgeInteraction {
    BridgeInteraction {
        custom_id,
        user_id,
        guild_id,
        channel_id: 500,
        ..BridgeInteraction::default()
    }
}

async fn reaction_of(db: &TestDb, request_id: i32, coach: u64) -> Option<String> {
    sqlx::query_scalar(
        r#"
        SELECT reaction
          FROM coaching.suggestion_log
         WHERE bot_request_id = $1 AND coach_discord_id = $2
         ORDER BY cycle DESC
         LIMIT 1
        "#,
    )
    .bind(request_id)
    .bind(coach.to_string())
    .fetch_optional(db.pool())
    .await
    .expect("reaction")
    .flatten()
}

async fn sessions_of(db: &TestDb, request_id: i32) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as::<_, (String, String, Option<String>)>(
        r#"
        SELECT coach_id, COALESCE(status, ''), end_reason
          FROM coaching.sessions
         WHERE bot_request_id = $1
         ORDER BY created_at, coach_id
        "#,
    )
    .bind(request_id)
    .fetch_all(db.pool())
    .await
    .expect("sessions")
}

fn panel_ids(call: &PostedCall) -> Vec<String> {
    container_buttons(&call.body)
        .iter()
        .filter_map(|button| button["custom_id"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn parallele_claims_im_neuen_ablauf_lassen_nur_einen_gewinnen() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "race-new").await;
    port.display_name_barrier
        .lock()
        .expect("display_name_barrier lock")
        .replace(Arc::new(tokio::sync::Barrier::new(2)));
    let handler_a = CoachingHandler {
        coaching: coaching.clone(),
    };
    let handler_b = CoachingHandler {
        coaching: coaching.clone(),
    };
    let (reply_a, reply_b) = tokio::join!(
        handler_a.handle(click(format!("coach_claim_{request_id}"), 200, 1)),
        handler_b.handle(click(format!("coach_claim_{request_id}"), 201, 1))
    );
    let contents = [
        reply_a.content.unwrap_or_default(),
        reply_b.content.unwrap_or_default(),
    ];
    assert_eq!(
        contents
            .iter()
            .filter(|content| content.starts_with("Die Anfrage gehört jetzt dir."))
            .count(),
        1,
        "{contents:?}"
    );
    assert_eq!(
        contents
            .iter()
            .filter(|content| content.as_str() == "Diese Anfrage ist bereits vergeben.")
            .count(),
        1,
        "{contents:?}"
    );
    assert_eq!(sessions_of(&db, request_id).await.len(), 1);
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
}

#[tokio::test]
async fn claim_loescht_die_karte_und_oeffnet_thread_mit_panel() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "claim-1").await;
    let card_message = port.cards.lock().expect("cards lock")[0].clone();
    let posted_before = port.posted.lock().expect("posted lock").len();
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };

    let reply = handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;

    let threads = port
        .threads_created
        .lock()
        .expect("threads_created lock")
        .clone();
    assert_eq!(
        threads,
        vec![(REQUEST_CHANNEL_ID, "Coaching Player900 (Ivy)".to_string())]
    );
    let thread_id: u64 = sqlx::query_scalar::<_, Option<String>>(
        "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("thread id")
    .and_then(|raw| raw.parse().ok())
    .expect("thread id stored");
    assert_eq!(
        reply.content.as_deref(),
        Some(
            format!("Die Anfrage gehört jetzt dir. Weiter geht es im Thread: <#{thread_id}>")
                .as_str()
        )
    );
    let deleted = port.deleted.lock().expect("deleted lock").clone();
    assert_eq!(deleted, vec![(COACHING_REQUESTS_CHANNEL_ID, 20_000)]);
    assert_eq!(card_message.channel_id, COACHING_REQUESTS_CHANNEL_ID);
    let row = sqlx::query(
        r#"
        SELECT card_channel_id, card_message_id, claimed_at, first_claimed_at, status
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request row");
    assert_eq!(row.get::<Option<String>, _>("card_channel_id"), None);
    assert_eq!(row.get::<Option<String>, _>("card_message_id"), None);
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("claimed_at"),
        Some(t0())
    );
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("first_claimed_at"),
        Some(t0())
    );
    assert_eq!(row.get::<String, _>("status"), "matched");
    assert_eq!(
        reaction_of(&db, request_id, MATCH_COACH).await.as_deref(),
        Some("claimed")
    );

    let posted = port.posted.lock().expect("posted lock").clone();
    assert_eq!(posted.len(), posted_before + 1);
    let panel = &posted[posted_before];
    assert_eq!(panel.channel_id, thread_id);
    assert_eq!(panel.mention_users, vec![MATCH_COACH, PLAYER]);
    assert!(!panel.body.contains_key("content") && !panel.body.contains_key("embeds"));
    assert_eq!(panel.body["flags"], json!(COACHING_COMPONENTS_V2_FLAG));
    assert_eq!(panel.files, vec![REQUEST_BANNER_FILENAME]);
    assert!(message_text(&panel.body).contains("<@900> mit Coach <@111>"));
    let ids = panel_ids(panel);
    assert_eq!(ids[0], format!("coach_release_{request_id}_{PLAYER}"));
    assert_eq!(ids[1], format!("coaching_complete_{request_id}"));
    assert!(ids[2].starts_with("coach_cancel_"));

    let late = handler
        .handle(click(format!("coach_claim_{request_id}"), CLOSED_COACH, 0))
        .await;
    assert_eq!(
        late.content.as_deref(),
        Some("Diese Anfrage ist bereits vergeben.")
    );
    assert!(port
        .channel_texts
        .lock()
        .expect("channel_texts lock")
        .is_empty());
    assert!(port.dm_texts.lock().expect("dm_texts lock").is_empty());
    assert_eq!(
        coaching.ensure_thread_for_claimed(request_id).await,
        Ok(Some(thread_id))
    );
    assert_eq!(
        port.posted.lock().expect("posted lock").len(),
        posted_before + 1
    );
}

#[tokio::test]
async fn freigeben_nach_claim_bringt_die_karte_zurueck_und_nutzt_den_thread_weiter() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "release-1").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    let dms_before = port.dm_messages.lock().expect("dm_messages lock").len();
    clock.advance(chrono::Duration::hours(2));

    let stranger = handler
        .handle(click(
            format!("coach_release_{request_id}_{PLAYER}"),
            CLOSED_COACH,
            1,
        ))
        .await;
    assert_eq!(
        stranger.content.as_deref(),
        Some("❌ Nur der reservierte Coach oder ein Admin kann freigeben.")
    );
    let reply = handler
        .handle(click(
            format!("coach_release_{request_id}_{PLAYER}"),
            MATCH_COACH,
            1,
        ))
        .await;
    assert_eq!(
        reply.content.as_deref(),
        Some("Du hast die Anfrage freigegeben. Sie ist wieder für alle Coaches offen, und du stehst bei ihr unter „Keine Zeit“.")
    );

    let row = sqlx::query(
        r#"
        SELECT status, cycle, claimed_at, first_claimed_at, deadline_start_at,
               assigned_coach_id, card_message_id
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request row");
    assert_eq!(row.get::<String, _>("status"), "analyzed");
    assert_eq!(row.get::<i32, _>("cycle"), 1);
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("claimed_at"),
        None
    );
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("first_claimed_at"),
        Some(t0())
    );
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("deadline_start_at"),
        Some(t0() + chrono::Duration::hours(2))
    );
    assert_eq!(row.get::<Option<String>, _>("assigned_coach_id"), None);
    assert!(row.get::<Option<String>, _>("card_message_id").is_some());
    assert_eq!(
        sessions_of(&db, request_id).await,
        vec![(
            MATCH_COACH.to_string(),
            "aborted".to_string(),
            Some("released".to_string())
        )]
    );
    let opted_out = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM coaching.request_opt_outs WHERE bot_request_id = $1 AND coach_discord_id = $2",
    )
    .bind(request_id)
    .bind(i64::try_from(MATCH_COACH).expect("coach id fits"))
    .fetch_one(db.pool())
    .await
    .expect("opt-out count");
    assert_eq!(opted_out, 1);
    assert_eq!(
        reaction_of(&db, request_id, MATCH_COACH).await.as_deref(),
        Some("released")
    );
    let cards = port.cards.lock().expect("cards lock").clone();
    assert_eq!(cards.len(), 2);
    assert_eq!(
        (cards[1].channel_id, cards[1].cycle),
        (COACHING_REQUESTS_CHANNEL_ID, 1)
    );
    assert!(container_text(&cards[1].body).contains("<@111>"));
    assert_eq!(
        port.dm_messages.lock().expect("dm_messages lock").len(),
        dms_before
    );

    coaching.reconcile_terminal_requests().await;
    let status = sqlx::query_scalar::<_, String>(
        "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("status");
    assert_eq!(status, "analyzed");

    let posted_before = port.posted.lock().expect("posted lock").len();
    let second = handler
        .handle(click(format!("coach_claim_{request_id}"), CLOSED_COACH, 1))
        .await;
    assert!(second
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    let threads = port
        .threads_created
        .lock()
        .expect("threads_created lock")
        .len();
    assert_eq!(threads, 1);
    let unarchived = port
        .unarchived_threads
        .lock()
        .expect("unarchived_threads lock")
        .clone();
    assert_eq!(unarchived.len(), 1);
    let posted = port.posted.lock().expect("posted lock").clone();
    assert_eq!(posted.len(), posted_before + 1);
    assert_eq!(posted[posted_before].channel_id, unarchived[0]);
    assert_eq!(
        posted[posted_before].mention_users,
        vec![CLOSED_COACH, PLAYER]
    );
}

#[tokio::test]
async fn claim_und_keine_zeit_funktionieren_aus_der_dm() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "dm-1").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    port.role_guilds.lock().expect("role_guilds lock").clear();

    let off = handler
        .handle(click(format!("coach_notime_{request_id}"), WISH_COACH, 0))
        .await;
    assert_eq!(
        off.content.as_deref(),
        Some(
            "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
        )
    );
    assert_eq!(
        reaction_of(&db, request_id, WISH_COACH).await.as_deref(),
        Some("no_time")
    );
    let card_edits = port.card_edits.lock().expect("card_edits lock").clone();
    assert!(container_text(&card_edits[card_edits.len() - 1].body).contains("<@555>"));
    handler
        .handle(click(format!("coach_notime_{request_id}"), WISH_COACH, 0))
        .await;
    assert_eq!(reaction_of(&db, request_id, WISH_COACH).await, None);

    let claim = handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 0))
        .await;
    assert!(claim
        .content
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    let guilds = port.role_guilds.lock().expect("role_guilds lock").clone();
    assert!(!guilds.is_empty());
    assert!(guilds.iter().all(|guild| *guild == 1), "{guilds:?}");
}

#[tokio::test]
async fn repeated_own_claim_is_answered_as_claimed_by_that_coach() {
    let (db, _port, coaching, _clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "claim-repeat").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let claim = || click(format!("coach_claim_{request_id}"), MATCH_COACH, 1);

    let first = handler.handle(claim()).await;
    let again = handler.handle(claim()).await;
    let stranger = handler
        .handle(click(format!("coach_claim_{request_id}"), WISH_COACH, 1))
        .await;

    assert!(first
        .content
        .as_deref()
        .unwrap_or_default()
        .starts_with("Die Anfrage gehört jetzt dir."));
    assert_eq!(again.content, first.content);
    assert_eq!(
        stranger.content.as_deref(),
        Some("Diese Anfrage ist bereits vergeben.")
    );
    assert_eq!(sessions_of(&db, request_id).await.len(), 1);
}

#[tokio::test]
async fn weitergabe_an_coach_beendet_die_alte_session_und_behaelt_die_erste_annahme() {
    let (db, port, coaching, clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "transfer-1").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    clock.advance(chrono::Duration::days(21));

    assert!(matches!(
        coaching
            .transfer_to_coach_checked(request_id, WISH_COACH, LogKind::Handoff)
            .await,
        Ok(Some(_))
    ));
    assert_eq!(
        coaching
            .transfer_to_coach_checked(request_id, WISH_COACH, LogKind::Handoff)
            .await,
        Ok(None)
    );
    assert_eq!(
        sessions_of(&db, request_id).await,
        vec![
            (
                MATCH_COACH.to_string(),
                "aborted".to_string(),
                Some("released".to_string())
            ),
            (WISH_COACH.to_string(), "active".to_string(), None),
        ]
    );
    let row = sqlx::query(
        "SELECT claimed_at, first_claimed_at, assigned_coach_id FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request row");
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("first_claimed_at"),
        Some(t0())
    );
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("claimed_at"),
        Some(t0() + chrono::Duration::days(21))
    );
    assert_eq!(
        row.get::<Option<String>, _>("assigned_coach_id").as_deref(),
        Some("555")
    );
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
    let posted = port.posted.lock().expect("posted lock").clone();
    assert_eq!(posted.len(), 2);
    assert_eq!(posted[1].mention_users, vec![WISH_COACH, PLAYER]);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn weitergabe_bricht_keine_session_ab_die_im_voice_laeuft() {
    let (db, _port, coaching, clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "transfer-voice").await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    sqlx::query(
        "UPDATE coaching.sessions SET voice_started_at = $1 WHERE bot_request_id = $2 AND status = 'active'",
    )
    .bind(clock.now())
    .bind(request_id)
    .execute(db.pool())
    .await
    .expect("start voice");
    clock.advance(chrono::Duration::days(21));

    assert_eq!(
        coaching
            .transfer_to_coach_checked(request_id, WISH_COACH, LogKind::Handoff)
            .await,
        Ok(None)
    );
    assert_eq!(
        sessions_of(&db, request_id).await,
        vec![(MATCH_COACH.to_string(), "active".to_string(), None)]
    );
}

async fn claimed_thread(
    db: &TestDb,
    coaching: &Arc<CoachingRequests>,
    website: &str,
) -> (i32, u64) {
    let request_id = create_new_flow_request(coaching, website).await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    let thread_id = sqlx::query_scalar::<_, Option<String>>(
        "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("thread id")
    .and_then(|raw| raw.parse().ok())
    .expect("thread id stored");
    (request_id, thread_id)
}

async fn session_id_of(db: &TestDb, request_id: i32) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT id FROM coaching.sessions WHERE bot_request_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("session id")
}

fn set_voice(port: &MockCoachingPort, channel: Option<u64>) {
    let mut voice = port.voice_channels.lock().expect("voice_channels lock");
    voice.clear();
    if let Some(channel) = channel {
        voice.insert(PLAYER, channel);
        voice.insert(MATCH_COACH, channel);
    }
}

fn dm_contents_for(port: &MockCoachingPort, user: u64) -> Vec<(CoachingDmIntent, String)> {
    port.dm_messages
        .lock()
        .expect("dm_messages lock")
        .iter()
        .filter(|(recipient, _, _)| *recipient == user)
        .map(|(_, intent, body)| {
            (
                *intent,
                body.get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn voice_abschluss_erst_nach_zehn_minuten_trennung_mit_thread_link_vor_dem_schliessen() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "voice-10").await;
    let session_id = session_id_of(&db, request_id).await;
    port.dm_messages.lock().expect("dm_messages lock").clear();

    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(5));
    coaching.survey_sessions_for_member(PLAYER).await;
    coaching.scan_survey_sessions().await;
    assert_eq!(
        sessions_of(&db, request_id).await[0].1,
        "active",
        "5 Minuten getrennt beendet die Session nicht"
    );
    assert!(port
        .locked_threads
        .lock()
        .expect("locked_threads lock")
        .is_empty());

    clock.advance(chrono::Duration::minutes(5));
    coaching.survey_sessions_for_member(PLAYER).await;
    let sessions = sessions_of(&db, request_id).await;
    assert_eq!(sessions[0].1, "completed");
    assert_eq!(sessions[0].2.as_deref(), Some("completed"));

    let events = port.events.lock().expect("events lock").clone();
    let post_at = events
        .iter()
        .rposition(|event| *event == format!("post:{thread_id}"))
        .expect("dashboard link posted in thread");
    let lock_at = events
        .iter()
        .position(|event| *event == format!("lock:{thread_id}"))
        .expect("thread locked");
    assert!(post_at < lock_at, "{events:?}");
    let posted = port.posted.lock().expect("posted lock").clone();
    let link = posted
        .iter()
        .rev()
        .find(|call| call.channel_id == thread_id)
        .expect("thread post");
    assert_eq!(link.mention_users, vec![PLAYER]);
    assert!(message_text(&link.body)
        .contains("https://deutsche-deadlock-community.de/coaching/mein-coaching"));

    let coach_dms = dm_contents_for(&port, MATCH_COACH);
    assert_eq!(coach_dms.len(), 1);
    assert_eq!(coach_dms[0].0, CoachingDmIntent::Regular);
    assert!(coach_dms[0].1.contains(&format!(
        "https://deutsche-deadlock-community.de/coaching/coach/coachings/{session_id}"
    )));
    let player_dms = dm_contents_for(&port, PLAYER);
    assert_eq!(player_dms.len(), 1);
    assert_eq!(player_dms[0].0, CoachingDmIntent::Regular);
    assert!(player_dms[0]
        .1
        .contains("https://deutsche-deadlock-community.de/coaching/mein-coaching"));
    assert!(port
        .dm_embeds
        .lock()
        .expect("dm_embeds lock")
        .iter()
        .any(|(user, _)| *user == PLAYER));
    let takeaway_sent = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT takeaway_link_sent_at FROM coaching.sessions WHERE id = $1",
    )
    .bind(&session_id)
    .fetch_one(db.pool())
    .await
    .expect("takeaway_link_sent_at");
    assert_eq!(takeaway_sent, Some(t0() + chrono::Duration::minutes(10)));
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1"
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("request status"),
        "completed"
    );
}

#[tokio::test]
async fn takeaway_link_geht_bei_geschlossener_dm_in_den_coach_chat() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, _thread_id) = claimed_thread(&db, &coaching, "voice-closed").await;
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(MATCH_COACH, DmOutcome::Closed);
    let posted_before = port.posted.lock().expect("posted lock").len();
    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;

    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    let posted = port.posted.lock().expect("posted lock").clone();
    let fallback = posted[posted_before..]
        .iter()
        .find(|call| call.channel_id == COACH_CHAT_CHANNEL_ID)
        .expect("coach-chat fallback");
    assert_eq!(fallback.mention_users, vec![MATCH_COACH]);
    assert!(fallback.body["content"]
        .as_str()
        .unwrap_or_default()
        .contains("/coaching/coach/coachings/"));
}

#[tokio::test]
async fn abbrechen_schliesst_den_thread_mit_no_show() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "no-show").await;
    let session_id = session_id_of(&db, request_id).await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let cancel = format!("coach_cancel_{session_id}_{PLAYER}");

    handler.handle(click(cancel.clone(), MATCH_COACH, 1)).await;

    let sessions = sessions_of(&db, request_id).await;
    assert_eq!(sessions[0].1, "cancelled");
    assert_eq!(sessions[0].2.as_deref(), Some("no_show"));
    assert_eq!(
        port.channel_texts.lock().expect("channel_texts lock").len(),
        1
    );
    assert_eq!(
        port.locked_threads
            .lock()
            .expect("locked_threads lock")
            .clone(),
        vec![thread_id]
    );
    let again = handler.handle(click(cancel, MATCH_COACH, 1)).await;
    assert_eq!(
        again.content.as_deref(),
        Some("Diese Session läuft nicht mehr.")
    );
    assert_eq!(
        port.locked_threads
            .lock()
            .expect("locked_threads lock")
            .len(),
        1
    );
}

#[tokio::test]
async fn abbrechen_im_thread_postet_eine_karte() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "no-show-card").await;
    let session_id = session_id_of(&db, request_id).await;
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    let mut cancel = click(
        format!("coach_cancel_{session_id}_{PLAYER}"),
        MATCH_COACH,
        1,
    );
    cancel.channel_id = thread_id;

    handler.handle(cancel).await;

    let posted = port.posted.lock().expect("posted lock");
    let notice = posted.last().expect("cancel notice");
    assert_eq!(notice.channel_id, thread_id);
    assert!(notice.body.get("content").is_none());
    assert!(message_text(&notice.body).contains("abgebrochen"));
    assert!(port
        .channel_texts
        .lock()
        .expect("channel_texts lock")
        .is_empty());
}

#[tokio::test]
async fn silent_close_schliesst_still_und_ist_idempotent() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "silent-1").await;
    let open_id = create_new_flow_request(&coaching, "silent-2").await;
    let posted_before = port.posted.lock().expect("posted lock").len();
    let dms_before = port.dm_messages.lock().expect("dm_messages lock").len();

    assert_eq!(coaching.silent_close(request_id).await, Ok(true));

    let row = sqlx::query(
        "SELECT status, silent_closed_at FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request row");
    assert_eq!(
        row.get::<Option<String>, _>("status").as_deref(),
        Some("cancelled")
    );
    assert_eq!(
        row.get::<Option<chrono::DateTime<chrono::Utc>>, _>("silent_closed_at"),
        Some(t0())
    );
    let sessions = sessions_of(&db, request_id).await;
    assert_eq!(sessions[0].1, "aborted");
    assert_eq!(sessions[0].2.as_deref(), Some("silent_close"));
    assert_eq!(
        port.locked_threads
            .lock()
            .expect("locked_threads lock")
            .clone(),
        vec![thread_id]
    );
    assert!(port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .is_empty());
    assert_eq!(
        port.posted.lock().expect("posted lock").len(),
        posted_before
    );
    assert_eq!(
        port.dm_messages.lock().expect("dm_messages lock").len(),
        dms_before
    );

    let deleted_before = port.deleted.lock().expect("deleted lock").len();
    assert_eq!(coaching.silent_close(open_id).await, Ok(true));
    assert_eq!(
        port.deleted.lock().expect("deleted lock").len(),
        deleted_before + 1
    );
    assert!(port
        .removed_roles
        .lock()
        .expect("removed_roles lock")
        .iter()
        .any(|(_, user, role, _)| *user == PLAYER && *role == COACHING_ACTIVE_ROLE_ID));
    assert_eq!(coaching.silent_close(request_id).await, Ok(false));
    assert_eq!(
        port.locked_threads
            .lock()
            .expect("locked_threads lock")
            .clone(),
        vec![thread_id]
    );
}

#[tokio::test]
async fn silent_close_wiederholt_fehlgeschlagenes_thread_schliessen() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "silent-retry").await;
    port.failing_thread_locks
        .lock()
        .expect("failing_thread_locks lock")
        .insert(thread_id);

    assert!(coaching.silent_close(request_id).await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1"
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("status"),
        "cancelled"
    );
    assert!(port
        .locked_threads
        .lock()
        .expect("locked_threads lock")
        .is_empty());

    port.failing_thread_locks
        .lock()
        .expect("failing_thread_locks lock")
        .clear();
    clock.advance(chrono::Duration::minutes(1));
    assert_eq!(coaching.silent_close(request_id).await, Ok(false));
    assert_eq!(
        port.locked_threads
            .lock()
            .expect("locked_threads lock")
            .clone(),
        vec![thread_id]
    );

    let other = create_new_flow_request(&coaching, "silent-other").await;
    sqlx::query("UPDATE coaching.requests SET status = 'completed' WHERE bot_request_id = $1")
        .bind(other)
        .execute(db.pool())
        .await
        .expect("complete other");
    let deleted_before = port.deleted.lock().expect("deleted lock").len();
    assert_eq!(coaching.silent_close(other).await, Ok(false));
    assert_eq!(
        port.deleted.lock().expect("deleted lock").len(),
        deleted_before
    );
}

#[tokio::test]
async fn karte_wird_auch_ueber_zwei_prozesse_nur_einmal_gepostet() {
    let (db, port, coaching, clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "card-race").await;
    sqlx::query(
        "UPDATE coaching.requests SET card_channel_id = NULL, card_message_id = NULL WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .execute(db.pool())
    .await
    .expect("drop card");
    port.own_messages.lock().expect("own_messages lock").clear();
    let cards_before = port.cards.lock().expect("cards lock").len();
    let other = CoachingRequests::new_with_clock(
        db.pool().clone(),
        port.clone(),
        None,
        1,
        None,
        clock.clone(),
    );
    port.block_next_card
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let first = tokio::spawn({
        let coaching = coaching.clone();
        async move { coaching.post_card_for(request_id).await }
    });
    port.card_arrived.notified().await;
    let second = tokio::spawn(async move { other.post_card_for(request_id).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    port.card_release.notify_one();

    let first = first.await.expect("first task");
    let second = second.await.expect("second task");
    assert_eq!((first, second), (Ok(true), Ok(false)));
    assert_eq!(
        port.cards.lock().expect("cards lock").len(),
        cards_before + 1
    );
}

#[tokio::test]
async fn gefundene_karte_wird_bearbeitet_statt_neu_gepostet() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    let request_id = create_new_flow_request(&coaching, "card-found").await;
    let posted = sqlx::query_scalar::<_, String>(
        "SELECT card_message_id::text FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("card id");
    sqlx::query(
        "UPDATE coaching.requests SET card_channel_id = NULL, card_message_id = NULL WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .execute(db.pool())
    .await
    .expect("drop card");
    let cards_before = port.cards.lock().expect("cards lock").len();
    let edits_before = port.card_edits.lock().expect("card_edits lock").len();

    assert_eq!(coaching.post_card_for(request_id).await, Ok(true));

    assert_eq!(port.cards.lock().expect("cards lock").len(), cards_before);
    assert_eq!(
        port.card_edits.lock().expect("card_edits lock").len(),
        edits_before + 1
    );
    let recorded = sqlx::query_scalar::<_, String>(
        "SELECT card_message_id::text FROM coaching.requests WHERE bot_request_id = $1",
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("card id");
    assert_eq!(recorded, posted);
}

async fn panel_note(db: &TestDb, key: &str) -> Option<String> {
    kv::get(db.pool(), PANEL_KV_NS, key)
        .await
        .expect("panel note")
}

#[tokio::test]
async fn verlorene_panel_antwort_wird_beim_naechsten_start_uebernommen() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    port.panel_answer_lost
        .store(true, std::sync::atomic::Ordering::SeqCst);

    coaching.ensure_panel().await;
    assert!(panel_note(&db, PANEL_KV_KEY).await.is_none());
    assert!(panel_note(&db, PANEL_PENDING_KV_KEY).await.is_some());

    port.read_back_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    coaching.ensure_panel().await;
    assert_eq!(port.panel_posts.lock().expect("panel_posts lock").len(), 1);

    port.read_back_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.ensure_panel().await;
    assert_eq!(port.panel_posts.lock().expect("panel_posts lock").len(), 1);
    assert!(panel_note(&db, PANEL_KV_KEY).await.is_some());
    assert!(panel_note(&db, PANEL_PENDING_KV_KEY).await.is_none());
}

async fn cleanup_markers(db: &TestDb, request_id: i32) -> (bool, bool) {
    sqlx::query_as::<_, (bool, bool)>(
        r#"
        SELECT role_removed_at IS NOT NULL, close_cleanup_done_at IS NOT NULL
          FROM coaching.requests
         WHERE bot_request_id = $1
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("cleanup markers")
}

fn fail_terminal_side_effects(port: &MockCoachingPort, thread_id: u64) {
    port.role_ids
        .lock()
        .expect("role_ids lock")
        .push((PLAYER, vec![COACHING_ACTIVE_ROLE_ID]));
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(PLAYER);
    port.failing_thread_locks
        .lock()
        .expect("failing_thread_locks lock")
        .insert(thread_id);
}

fn heal_terminal_side_effects(port: &MockCoachingPort) {
    port.role_errors.lock().expect("role_errors lock").clear();
    port.failing_thread_locks
        .lock()
        .expect("failing_thread_locks lock")
        .clear();
}

fn player_role_removed(port: &MockCoachingPort) -> bool {
    port.removed_roles
        .lock()
        .expect("removed_roles lock")
        .iter()
        .any(|(_, user, role, _)| *user == PLAYER && *role == COACHING_ACTIVE_ROLE_ID)
}

fn thread_locked(port: &MockCoachingPort, thread_id: u64) -> bool {
    port.locked_threads
        .lock()
        .expect("locked_threads lock")
        .contains(&thread_id)
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_role_and_thread_cleanup_after_voice_completion_is_retried_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "cleanup-done").await;
    fail_terminal_side_effects(&port, thread_id);

    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    assert_eq!(cleanup_markers(&db, request_id).await, (false, false));
    assert!(!thread_locked(&port, thread_id));

    coaching.run_deadline_tick().await;
    assert_eq!(cleanup_markers(&db, request_id).await, (false, false));

    heal_terminal_side_effects(&port);
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    assert_eq!(cleanup_markers(&db, request_id).await, (true, true));
    assert!(player_role_removed(&port));
    assert!(thread_locked(&port, thread_id));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_role_and_thread_cleanup_after_no_show_is_retried_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "cleanup-no-show").await;
    let session_id = session_id_of(&db, request_id).await;
    fail_terminal_side_effects(&port, thread_id);
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };

    handler
        .handle(click(
            format!("coach_cancel_{session_id}_{PLAYER}"),
            MATCH_COACH,
            1,
        ))
        .await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "cancelled");
    assert_eq!(cleanup_markers(&db, request_id).await, (false, false));
    assert!(!thread_locked(&port, thread_id));

    heal_terminal_side_effects(&port);
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    assert_eq!(cleanup_markers(&db, request_id).await, (true, true));
    assert!(player_role_removed(&port));
    assert!(thread_locked(&port, thread_id));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn empty_voice_cache_never_completes_a_running_session() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "voice-cache").await;

    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    port.voice_cache_missing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.scan_survey_sessions().await;
    coaching.survey_sessions_for_member(PLAYER).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "active");
    assert!(!thread_locked(&port, thread_id));

    port.voice_cache_missing
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.survey_sessions_for_member(PLAYER).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
}

async fn thread_ids_of(db: &TestDb, request_id: i32) -> (Option<String>, Option<i64>) {
    sqlx::query_as::<_, (Option<String>, Option<i64>)>(
        r#"
        SELECT r.thread_id, s.discord_thread_id
          FROM coaching.requests r
          JOIN coaching.sessions s ON s.bot_request_id = r.bot_request_id
         WHERE r.bot_request_id = $1
           AND s.status = 'active'
        "#,
    )
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("thread ids")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_thread_creation_after_claim_is_retried_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "thread-retry").await;
    port.thread_create_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    assert_eq!(thread_ids_of(&db, request_id).await, (None, None));

    coaching.run_deadline_tick().await;
    assert_eq!(thread_ids_of(&db, request_id).await, (None, None));

    port.thread_create_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    let (request_thread, session_thread) = thread_ids_of(&db, request_id).await;
    let thread_id = request_thread.expect("request thread");
    assert_eq!(
        session_thread.map(|id| id.to_string()),
        Some(thread_id.clone())
    );
    let thread_id: u64 = thread_id.parse().expect("numeric thread");
    let panels = port
        .posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| call.channel_id == thread_id)
        .count();
    assert_eq!(panels, 1);

    coaching.run_deadline_tick().await;
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_panel_post_after_claim_is_retried_in_the_same_thread() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "panel-retry").await;
    port.thread_post_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    let (request_thread, session_thread) = thread_ids_of(&db, request_id).await;
    assert!(request_thread.is_some());
    assert_eq!(session_thread, None);

    port.thread_post_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.run_deadline_tick().await;
    let (retried_request_thread, session_thread) = thread_ids_of(&db, request_id).await;
    assert_eq!(retried_request_thread, request_thread);
    assert_eq!(
        session_thread.map(|id| id.to_string()),
        request_thread.clone()
    );
    let thread_id: u64 = request_thread
        .expect("request thread")
        .parse()
        .expect("numeric thread");
    let panels = port
        .posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| call.channel_id == thread_id)
        .count();
    assert_eq!(panels, 1);
    assert_eq!(
        port.threads_created
            .lock()
            .expect("threads_created lock")
            .len(),
        1
    );
}

async fn request_marker(db: &TestDb, request_id: i32, column: &str) -> bool {
    sqlx::query_scalar::<_, bool>(&format!(
        "SELECT {column} IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1"
    ))
    .bind(request_id)
    .fetch_one(db.pool())
    .await
    .expect("request marker")
}

fn player_role_granted(port: &MockCoachingPort) -> bool {
    port.added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .any(|(_, user, role, _)| *user == PLAYER && *role == COACHING_ACTIVE_ROLE_ID)
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_role_grant_on_new_request_is_retried_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(PLAYER);
    let request_id = create_new_flow_request(&coaching, "role-retry").await;
    assert!(!request_marker(&db, request_id, "role_assigned_at").await);

    coaching.run_deadline_tick().await;
    assert!(!request_marker(&db, request_id, "role_assigned_at").await);

    port.role_errors.lock().expect("role_errors lock").clear();
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    assert!(request_marker(&db, request_id, "role_assigned_at").await);
    assert!(player_role_granted(&port));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_card_post_on_new_request_is_retried_by_the_tick() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    port.card_post_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let request_id = create_new_flow_request(&coaching, "card-retry").await;
    assert!(!request_marker(&db, request_id, "card_message_id").await);
    assert!(!player_role_granted(&port));

    port.card_post_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.run_deadline_tick().await;
    assert!(request_marker(&db, request_id, "card_message_id").await);
    assert!(player_role_granted(&port));
    coaching.run_deadline_tick().await;
    assert_eq!(port.cards.lock().expect("cards lock").len(), 1);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn suggestions_follow_a_retried_card_post_exactly_once() {
    let (db, port, coaching, _clock) = launched_coaching().await;
    seed_coaches(&db).await;
    port.card_post_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let request_id = create_new_flow_request(&coaching, "card-retry-dm").await;
    assert!(dm_recipients(&port).is_empty());

    port.card_post_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    coaching.run_deadline_tick().await;
    let sent = dm_recipients(&port);
    assert!(sent.contains(&MATCH_COACH));
    assert!(sent.contains(&WISH_COACH));

    coaching.run_deadline_tick().await;
    coaching
        .post_request_created_notification(&new_flow_item("card-retry-dm"))
        .await
        .expect("redelivered notification");
    coaching.run_deadline_tick().await;
    assert_eq!(dm_recipients(&port), sent);
    assert_eq!(log_channels(&db, request_id).await.len(), sent.len());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_card_delete_after_claim_is_retried_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let request_id = create_new_flow_request(&coaching, "delete-retry").await;
    port.delete_fails
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let handler = CoachingHandler {
        coaching: coaching.clone(),
    };
    handler
        .handle(click(format!("coach_claim_{request_id}"), MATCH_COACH, 1))
        .await;
    assert!(request_marker(&db, request_id, "card_message_id").await);

    coaching.run_deadline_tick().await;
    assert!(request_marker(&db, request_id, "card_message_id").await);

    port.delete_fails
        .store(false, std::sync::atomic::Ordering::SeqCst);
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    assert!(!request_marker(&db, request_id, "card_message_id").await);
    assert_eq!(port.deleted.lock().expect("deleted lock").len(), 1);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_completion_dm_keeps_the_thread_open_until_the_tick_delivers_it() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "completion-retry").await;
    port.dm_messages.lock().expect("dm_messages lock").clear();
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(PLAYER);

    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    assert!(!thread_locked(&port, thread_id));

    coaching.run_deadline_tick().await;
    assert!(!thread_locked(&port, thread_id));

    assert_eq!(dm_contents_for(&port, MATCH_COACH).len(), 1);
    port.dm_errors.lock().expect("dm_errors lock").clear();
    port.dm_messages.lock().expect("dm_messages lock").clear();
    clock.advance(chrono::Duration::minutes(1));
    coaching.run_deadline_tick().await;
    assert!(thread_locked(&port, thread_id));
    coaching.run_deadline_tick().await;
    assert_eq!(dm_contents_for(&port, PLAYER).len(), 1);
    assert!(dm_contents_for(&port, MATCH_COACH).is_empty());
    let dashboard_posts = port
        .posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| {
            call.channel_id == thread_id
                && message_text(&call.body).contains("/coaching/mein-coaching")
        })
        .count();
    assert_eq!(dashboard_posts, 1);
}

fn survey_count(port: &MockCoachingPort) -> usize {
    port.dm_embeds
        .lock()
        .expect("dm_embeds lock")
        .iter()
        .filter(|(user, _)| *user == PLAYER)
        .count()
}

fn reward_role_granted(port: &MockCoachingPort) -> bool {
    port.added_roles
        .lock()
        .expect("added_roles lock")
        .iter()
        .any(|(_, user, role, _)| *user == PLAYER && *role == COACHING_REWARD_ROLE_ID)
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failed_survey_dm_and_reward_role_are_retried_once_by_the_tick() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, _thread_id) = claimed_thread(&db, &coaching, "reward-retry").await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(PLAYER);
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(PLAYER);

    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    assert_eq!(survey_count(&port), 0);
    assert!(!reward_role_granted(&port));

    port.dm_errors.lock().expect("dm_errors lock").clear();
    port.role_errors.lock().expect("role_errors lock").clear();
    clock.advance(chrono::Duration::minutes(3));
    coaching.run_deadline_tick().await;
    coaching.run_deadline_tick().await;
    assert_eq!(survey_count(&port), 1);
    assert!(reward_role_granted(&port));
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn reward_role_is_not_granted_after_its_expiry() {
    let (db, port, coaching, clock) = flow_coaching().await;
    seed_coaches(&db).await;
    let (_request_id, _thread_id) = claimed_thread(&db, &coaching, "reward-expired").await;
    port.role_errors
        .lock()
        .expect("role_errors lock")
        .insert(PLAYER);
    set_voice(&port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(&port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;

    port.role_errors.lock().expect("role_errors lock").clear();
    clock.advance(chrono::Duration::seconds(REWARD_ROLE_DURATION_SECS + 60));
    coaching.run_deadline_tick().await;
    assert!(!reward_role_granted(&port));
}

fn survey_attempts(port: &MockCoachingPort) -> usize {
    port.dm_embed_attempts
        .load(std::sync::atomic::Ordering::SeqCst)
}

async fn complete_voice_session(
    port: &MockCoachingPort,
    coaching: &CoachingRequests,
    clock: &ManualClock,
) {
    set_voice(port, Some(7_000));
    coaching.survey_sessions_for_member(PLAYER).await;
    set_voice(port, None);
    clock.advance(chrono::Duration::minutes(11));
    coaching.survey_sessions_for_member(PLAYER).await;
}

async fn survey_given_up(db: &TestDb) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM coaching.effect_attempts WHERE effect = 'survey_dm' AND gave_up_at IS NOT NULL)",
    )
    .fetch_one(db.pool())
    .await
    .expect("effect attempts")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn closed_survey_dm_gives_up_after_the_first_attempt() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, _thread_id) = claimed_thread(&db, &coaching, "survey-closed").await;
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(PLAYER, DmOutcome::Closed);
    complete_voice_session(&port, &coaching, &clock).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    assert_eq!(survey_attempts(&port), 1);
    assert!(survey_given_up(&db).await);

    for _ in 0..30 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }
    assert_eq!(survey_attempts(&port), 1);
    assert_eq!(survey_count(&port), 0);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn failing_survey_dm_stops_at_the_attempt_cap() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (_request_id, _thread_id) = claimed_thread(&db, &coaching, "survey-cap").await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(PLAYER);
    complete_voice_session(&port, &coaching, &clock).await;

    for _ in 0..30 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }
    assert_eq!(survey_attempts(&port), 5);
    assert!(survey_given_up(&db).await);
    assert_eq!(survey_count(&port), 0);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn transient_survey_dm_failure_is_retried_with_backoff_until_it_succeeds() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (_request_id, _thread_id) = claimed_thread(&db, &coaching, "survey-backoff").await;
    port.dm_errors
        .lock()
        .expect("dm_errors lock")
        .insert(PLAYER);
    complete_voice_session(&port, &coaching, &clock).await;
    assert_eq!(survey_attempts(&port), 1);

    clock.advance(chrono::Duration::minutes(3));
    coaching.run_deadline_tick().await;
    assert_eq!(survey_attempts(&port), 2);
    coaching.run_deadline_tick().await;
    assert_eq!(survey_attempts(&port), 2);

    port.dm_errors.lock().expect("dm_errors lock").clear();
    clock.advance(chrono::Duration::minutes(2));
    coaching.run_deadline_tick().await;
    assert_eq!(survey_attempts(&port), 3);
    assert_eq!(survey_count(&port), 1);
    assert!(!survey_given_up(&db).await);
    for _ in 0..5 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }
    assert_eq!(survey_count(&port), 1);
}

async fn effect_given_up(db: &TestDb, effect: &str) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM coaching.effect_attempts WHERE effect = $1 AND gave_up_at IS NOT NULL)",
    )
    .bind(effect)
    .fetch_one(db.pool())
    .await
    .expect("effect attempts")
}

async fn completion_markers(db: &TestDb, session_id: &str) -> (bool, bool, bool) {
    sqlx::query_as(
        r#"
        SELECT dashboard_posted_at IS NOT NULL,
               takeaway_link_sent_at IS NOT NULL,
               player_dashboard_dm_at IS NOT NULL
          FROM coaching.sessions
         WHERE id = $1
        "#,
    )
    .bind(session_id)
    .fetch_one(db.pool())
    .await
    .expect("completion markers")
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn undelivered_completion_effects_leave_their_markers_empty_and_give_up() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "completion-undelivered").await;
    let session_id = session_id_of(&db, request_id).await;
    port.dm_outcomes.lock().expect("dm_outcomes lock").extend([
        (MATCH_COACH, DmOutcome::Suppressed),
        (PLAYER, DmOutcome::Closed),
    ]);
    port.existing_threads
        .lock()
        .expect("existing_threads lock")
        .remove(&thread_id);
    complete_voice_session(&port, &coaching, &clock).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");

    for _ in 0..3 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }
    assert_eq!(
        completion_markers(&db, &session_id).await,
        (false, false, false)
    );
    assert!(effect_given_up(&db, "dashboard_post").await);
    assert!(effect_given_up(&db, "takeaway_dm").await);
    assert!(effect_given_up(&db, "player_dm").await);
    let takeaway_dms = dm_contents_for(&port, MATCH_COACH)
        .iter()
        .filter(|(_, text)| text.contains("/coaching/coach/coachings/"))
        .count();
    assert_eq!(takeaway_dms, 1);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_suggestion_dm_stays_logged_as_dm_and_is_not_repeated() {
    let (db, port, coaching, _clock) = flow_coaching().await;
    seed_coaches(&db).await;
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(MATCH_COACH, DmOutcome::Uncertain);

    let request_id = create_new_flow_request(&coaching, "suggest-unclear").await;
    port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
    create_new_flow_request(&coaching, "suggest-unclear").await;

    assert_eq!(dm_contents_for(&port, MATCH_COACH).len(), 1);
    assert!(log_channels(&db, request_id)
        .await
        .contains(&(MATCH_COACH.to_string(), "dm".to_string())));
    assert!(port.posted.lock().expect("posted lock").is_empty());
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn unclear_survey_and_player_dm_are_given_up_and_not_marked_delivered() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, _thread_id) = claimed_thread(&db, &coaching, "player-unclear").await;
    let session_id = session_id_of(&db, request_id).await;
    port.dm_outcomes
        .lock()
        .expect("dm_outcomes lock")
        .insert(PLAYER, DmOutcome::Uncertain);
    complete_voice_session(&port, &coaching, &clock).await;
    let player_dms = dm_contents_for(&port, PLAYER).len();
    let surveys = survey_attempts(&port);
    port.dm_outcomes.lock().expect("dm_outcomes lock").clear();

    for _ in 0..3 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }

    assert_eq!(surveys, 1);
    assert_eq!(survey_attempts(&port), 1);
    assert!(survey_given_up(&db).await);
    assert!(effect_given_up(&db, "player_dm").await);
    assert!(!completion_markers(&db, &session_id).await.2);
    assert_eq!(dm_contents_for(&port, PLAYER).len(), player_dms);
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn delivered_completion_messages_are_not_repeated_when_their_marker_cannot_be_saved() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "completion-unmarked").await;
    let session_id = session_id_of(&db, request_id).await;
    port.dm_messages.lock().expect("dm_messages lock").clear();
    port.posted.lock().expect("posted lock").clear();
    sqlx::query(
        "ALTER TABLE coaching.sessions ADD CONSTRAINT refuse_markers CHECK (dashboard_posted_at IS NULL AND takeaway_link_sent_at IS NULL AND player_dashboard_dm_at IS NULL AND survey_sent_at IS NULL)",
    )
    .execute(db.pool())
    .await
    .expect("refuse markers");
    complete_voice_session(&port, &coaching, &clock).await;
    assert_eq!(sessions_of(&db, request_id).await[0].1, "completed");
    sqlx::query("ALTER TABLE coaching.sessions DROP CONSTRAINT refuse_markers")
        .execute(db.pool())
        .await
        .expect("allow markers");

    for _ in 0..3 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }

    let dashboard_posts = port
        .posted
        .lock()
        .expect("posted lock")
        .iter()
        .filter(|call| call.channel_id == thread_id)
        .count();
    assert_eq!(dashboard_posts, 1);
    assert_eq!(dm_contents_for(&port, MATCH_COACH).len(), 1);
    assert_eq!(dm_contents_for(&port, PLAYER).len(), 1);
    assert_eq!(survey_attempts(&port), 1);
    assert_eq!(
        completion_markers(&db, &session_id).await,
        (false, false, false)
    );
    for effect in ["dashboard_post", "takeaway_dm", "player_dm", "survey_dm"] {
        assert!(effect_given_up(&db, effect).await, "{effect}");
    }
}

#[tokio::test]
#[ignore = "requires DEADLOCK_TEST_DATABASE_URL"]
async fn interrupted_completion_sends_are_not_repeated_after_a_restart() {
    let (db, port, coaching, clock) = launched_coaching().await;
    seed_coaches(&db).await;
    let (request_id, thread_id) = claimed_thread(&db, &coaching, "completion-interrupted").await;
    let session_id = session_id_of(&db, request_id).await;
    port.dm_messages.lock().expect("dm_messages lock").clear();
    port.posted.lock().expect("posted lock").clear();
    let request_subject = request_id.to_string();
    for (effect, subject) in [
        ("dashboard_post", request_subject.as_str()),
        ("takeaway_dm", request_subject.as_str()),
        ("player_dm", request_subject.as_str()),
        ("survey_dm", session_id.as_str()),
    ] {
        coaching
            .claim_effect(effect, subject, clock.now())
            .await
            .expect("claim before the interrupted send");
    }
    complete_voice_session(&port, &coaching, &clock).await;
    for _ in 0..3 {
        clock.advance(chrono::Duration::hours(1));
        coaching.run_deadline_tick().await;
    }

    assert!(port
        .posted
        .lock()
        .expect("posted lock")
        .iter()
        .all(|call| call.channel_id != thread_id));
    assert!(dm_contents_for(&port, MATCH_COACH).is_empty());
    assert!(dm_contents_for(&port, PLAYER).is_empty());
    assert_eq!(survey_attempts(&port), 0);
    assert!(thread_locked(&port, thread_id));
}
