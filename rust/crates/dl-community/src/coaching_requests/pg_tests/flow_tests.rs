use super::*;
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
        .request_messages
        .lock()
        .expect("request_messages lock")
        .is_empty());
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
