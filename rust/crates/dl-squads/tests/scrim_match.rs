use serde_json::{json, Value};
use sqlx::Row;

use dl_squads::scrim_match::{
    build_create_custom_lobby_payload, build_invite_player_payload, build_leave_payload,
    build_match_result_payload, build_set_spectator_payload, fetch_scrim_match_result,
    fetch_scrim_match_result_by_steam_match_id, ScrimLobbyStart, ScrimLobbyTimeouts, ScrimMatchErr,
    GC_CREATE_CUSTOM_LOBBY, GC_GET_MATCH_RESULT, GC_LOBBY_INVITE_PLAYER, GC_LOBBY_LEAVE,
    GC_LOBBY_SET_SPECTATOR,
};

const TEST_WAIT_SECONDS: u64 = 5;

fn test_wait() -> std::time::Duration {
    std::time::Duration::from_secs(TEST_WAIT_SECONDS)
}

#[test]
fn gc_task_payloads_match_steam_handler_contracts() {
    assert_eq!(GC_CREATE_CUSTOM_LOBBY, "GC_CREATE_CUSTOM_LOBBY");
    assert_eq!(GC_LOBBY_INVITE_PLAYER, "GC_LOBBY_INVITE_PLAYER");
    assert_eq!(GC_LOBBY_SET_SPECTATOR, "GC_LOBBY_SET_SPECTATOR");
    assert_eq!(GC_LOBBY_LEAVE, "GC_LOBBY_LEAVE");
    assert_eq!(GC_GET_MATCH_RESULT, "GC_GET_MATCH_RESULT");

    let create = build_create_custom_lobby_payload(20);
    assert_eq!(
        sorted_keys(&create),
        [
            "convars",
            "game_mode",
            "is_private",
            "region_mode",
            "scrim_match_id"
        ]
    );
    assert_eq!(create["scrim_match_id"], json!(20));
    assert_eq!(create["game_mode"], json!(1));
    assert_eq!(create["region_mode"], json!(1));
    assert_eq!(create["is_private"], json!(true));
    assert_eq!(
        create["convars"],
        json!({ "citadel_allow_duplicate_heroes": 0 })
    );

    let invite = build_invite_player_payload("4242", 76_561_197_960_265_729);
    assert_eq!(sorted_keys(&invite), ["party_id", "steam_id"]);
    assert_eq!(invite["party_id"], json!("4242"));
    assert_eq!(invite["steam_id"], json!("76561197960265729"));
    assert!(invite.get("steam_id64").is_none());
    assert!(invite.get("account_id").is_none());

    for payload in [
        build_set_spectator_payload("4242"),
        build_leave_payload("4242"),
    ] {
        assert_eq!(sorted_keys(&payload), ["party_id"]);
        assert_eq!(payload["party_id"], json!("4242"));
    }

    let result = build_match_result_payload(Some(987_654_321), Some("4242"));
    assert_eq!(sorted_keys(&result), ["match_id", "party_id"]);
    assert_eq!(result["match_id"], json!(987_654_321));
    assert_eq!(result["party_id"], json!("4242"));

    let result_by_party = build_match_result_payload(None, Some(" 4242 "));
    assert_eq!(sorted_keys(&result_by_party), ["party_id"]);
    assert_eq!(result_by_party["party_id"], json!("4242"));
}

#[tokio::test]
async fn geladenes_ergebnis_bleibt_gespeichert_wenn_lobby_leave_fehlschlaegt(
) -> Result<(), Box<dyn std::error::Error>> {
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    for (id, name) in [(1, "A"), (2, "B")] {
        sqlx::query("INSERT INTO scrim.teams(id, name, created_at) VALUES($1, $2, now())")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"
        INSERT INTO scrim.matches(
            id, team_a_id, team_b_id, status, lobby_state, party_id, steam_match_id,
            created_at, updated_at
        )
        VALUES(10, 1, 2, 'scheduled', 'result_fetching', 'party-10', 987654321, now(), now())
        "#,
    )
    .execute(pool)
    .await?;

    let pool_for_fetch = pool.clone();
    let fetch = tokio::spawn(async move {
        fetch_scrim_match_result_by_steam_match_id(
            &pool_for_fetch,
            10,
            987_654_321,
            &ScrimLobbyTimeouts::default(),
        )
        .await
    });
    let result_task = wait_for_steam_task(pool, GC_GET_MATCH_RESULT).await?;
    sqlx::query("UPDATE steam.steam_tasks SET status = 'DONE', result = $2::jsonb WHERE id = $1")
        .bind(result_task)
        .bind(json!({ "final": true, "match_id": 987654321, "winning_team": 0 }))
        .execute(pool)
        .await?;

    let leave_task = wait_for_steam_task(pool, GC_LOBBY_LEAVE).await?;
    sqlx::query(
        "UPDATE steam.steam_tasks SET status = 'FAILED', error = 'leave failed' WHERE id = $1",
    )
    .bind(leave_task)
    .execute(pool)
    .await?;

    let outcome = tokio::time::timeout(test_wait(), fetch).await???;
    assert_eq!(outcome.winner_team_id, Some(1));
    let row = sqlx::query(
        "SELECT lobby_state, winner_team_id, result_json FROM scrim.matches WHERE id = 10",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "finished");
    assert_eq!(row.get::<Option<i32>, _>("winner_team_id"), Some(1));
    assert!(row.get::<Option<Value>, _>("result_json").is_some());
    Ok(())
}

#[tokio::test]
async fn explizite_lookup_id_bleibt_bei_result_ohne_eigene_match_id_erhalten(
) -> Result<(), Box<dyn std::error::Error>> {
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    for (id, name) in [(1, "A"), (2, "B")] {
        sqlx::query("INSERT INTO scrim.teams(id, name, created_at) VALUES($1, $2, now())")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"
        INSERT INTO scrim.matches(
            id, team_a_id, team_b_id, status, lobby_state, steam_match_id, created_at, updated_at
        )
        VALUES(11, 1, 2, 'scheduled', 'result_fetching', 111, now(), now())
        "#,
    )
    .execute(pool)
    .await?;

    let pool_for_fetch = pool.clone();
    let fetch = tokio::spawn(async move {
        fetch_scrim_match_result_by_steam_match_id(
            &pool_for_fetch,
            11,
            222,
            &ScrimLobbyTimeouts::default(),
        )
        .await
    });
    let result_task = wait_for_steam_task(pool, GC_GET_MATCH_RESULT).await?;
    sqlx::query("UPDATE steam.steam_tasks SET status = 'DONE', result = $2::jsonb WHERE id = $1")
        .bind(result_task)
        .bind(json!({ "final": true, "winning_team": 1 }))
        .execute(pool)
        .await?;

    let outcome = tokio::time::timeout(test_wait(), fetch).await???;
    assert_eq!(outcome.steam_match_id, Some(222));
    let primary_id: Option<i64> =
        sqlx::query_scalar("SELECT steam_match_id FROM scrim.matches WHERE id = 11")
            .fetch_one(pool)
            .await?;
    assert_eq!(primary_id, Some(111));
    Ok(())
}

#[tokio::test]
async fn nicht_finales_ergebnis_beendet_das_match_nicht() -> Result<(), Box<dyn std::error::Error>>
{
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    for (id, name) in [(1, "A"), (2, "B")] {
        sqlx::query("INSERT INTO scrim.teams(id, name, created_at) VALUES($1, $2, now())")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"
        INSERT INTO scrim.matches(
            id, team_a_id, team_b_id, status, lobby_state, party_id, created_at, updated_at
        )
        VALUES(12, 1, 2, 'scheduled', 'result_fetching', '4242', now(), now())
        "#,
    )
    .execute(pool)
    .await?;

    let pool_for_fetch = pool.clone();
    let fetch = tokio::spawn(async move {
        fetch_scrim_match_result(&pool_for_fetch, 12, &ScrimLobbyTimeouts::default()).await
    });
    let result_task = wait_for_steam_task(pool, GC_GET_MATCH_RESULT).await?;
    sqlx::query("UPDATE steam.steam_tasks SET status = 'DONE', result = $2::jsonb WHERE id = $1")
        .bind(result_task)
        .bind(json!({ "status": "in_progress", "final": false, "match_id": "700" }))
        .execute(pool)
        .await?;

    let outcome = tokio::time::timeout(test_wait(), fetch).await??;
    assert!(matches!(
        outcome,
        Err(ScrimMatchErr::ResultNotFinal { match_id: 12, .. })
    ));
    let row = sqlx::query(
        "SELECT lobby_state, steam_match_id, result_json FROM scrim.matches WHERE id = 12",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "result_fetching");
    assert_eq!(row.get::<Option<i64>, _>("steam_match_id"), None);
    assert!(row.get::<Option<Value>, _>("result_json").is_none());
    let leaves: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM steam.steam_tasks WHERE type = $1")
        .bind(GC_LOBBY_LEAVE)
        .fetch_one(pool)
        .await?;
    assert_eq!(leaves, 0);

    let pool_for_second_fetch = pool.clone();
    let second_fetch = tokio::spawn(async move {
        fetch_scrim_match_result(&pool_for_second_fetch, 12, &ScrimLobbyTimeouts::default()).await
    });
    let second_task = wait_for_steam_task_after(pool, GC_GET_MATCH_RESULT, result_task).await?;
    let second_payload: Value =
        sqlx::query_scalar("SELECT payload::jsonb FROM steam.steam_tasks WHERE id = $1")
            .bind(second_task)
            .fetch_one(pool)
            .await?;
    assert_eq!(second_payload, json!({ "party_id": "4242" }));

    sqlx::query("UPDATE steam.steam_tasks SET status = 'DONE', result = $2::jsonb WHERE id = $1")
        .bind(second_task)
        .bind(json!({ "final": true, "match_id": 701, "winning_team": 1 }))
        .execute(pool)
        .await?;
    let leave_task = wait_for_steam_task(pool, GC_LOBBY_LEAVE).await?;
    sqlx::query("UPDATE steam.steam_tasks SET status = 'DONE', result = '{}'::jsonb WHERE id = $1")
        .bind(leave_task)
        .execute(pool)
        .await?;

    let final_outcome = tokio::time::timeout(test_wait(), second_fetch).await???;
    assert_eq!(final_outcome.steam_match_id, Some(701));
    assert_eq!(final_outcome.winner_team_id, Some(2));
    let finished_row = sqlx::query(
        "SELECT lobby_state, steam_match_id, winner_team_id FROM scrim.matches WHERE id = 12",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(finished_row.get::<String, _>("lobby_state"), "finished");
    assert_eq!(
        finished_row.get::<Option<i64>, _>("steam_match_id"),
        Some(701)
    );
    assert_eq!(
        finished_row.get::<Option<i32>, _>("winner_team_id"),
        Some(2)
    );
    Ok(())
}

async fn wait_for_steam_task_after(
    pool: &sqlx::PgPool,
    task_type: &str,
    after_id: i64,
) -> Result<i64, Box<dyn std::error::Error>> {
    for _ in 0..100 {
        if let Some(id) = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM steam.steam_tasks WHERE type = $1 AND id > $2 ORDER BY id DESC LIMIT 1",
        )
        .bind(task_type)
        .bind(after_id)
        .fetch_optional(pool)
        .await?
        {
            return Ok(id);
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Err(format!("Steam task {task_type} after {after_id} was not created").into())
}

async fn wait_for_steam_task(
    pool: &sqlx::PgPool,
    task_type: &str,
) -> Result<i64, Box<dyn std::error::Error>> {
    for _ in 0..100 {
        if let Some(id) = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM steam.steam_tasks WHERE type = $1 ORDER BY id DESC LIMIT 1",
        )
        .bind(task_type)
        .fetch_optional(pool)
        .await?
        {
            return Ok(id);
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Err(format!("Steam task {task_type} was not created").into())
}

#[cfg(feature = "testing")]
#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
async fn resolve_team_steam_ids_splittet_linked_und_unlinked(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_central_db::{testing::test_pool, upsert_user};
    use dl_squads::model::SeedPlayer;
    use dl_squads::scrim_match::resolve_team_steam_ids;
    use dl_squads::store::{add_team_member, create_team, upsert_participant_by_discord};
    use std::collections::BTreeMap;

    let db = test_pool().await?;
    let pool = db.pool();
    upsert_user(pool, 101, Some("a"), None, None).await?;
    upsert_user(pool, 102, Some("b"), None, None).await?;

    let p1 = upsert_participant_by_discord(pool, 101, "A").await?;
    let p2 = upsert_participant_by_discord(pool, 102, "B").await?;
    let p3 = dl_squads::store::upsert_participant_by_name(
        pool,
        &SeedPlayer {
            name: "C".to_string(),
            rank: None,
            roles: None,
            availability: BTreeMap::new(),
            coach: None,
            note: None,
        },
    )
    .await?;
    let team_id = create_team(pool, "Team", None, None, None).await?;
    add_team_member(pool, team_id, p1, None, false, false).await?;
    add_team_member(pool, team_id, p2, None, false, false).await?;
    add_team_member(pool, team_id, p3, None, false, false).await?;

    insert_link(pool, 101, 76_561_197_960_265_729, false).await?;
    insert_link(pool, 102, 76_561_197_960_265_730, false).await?;
    insert_link(pool, 102, 76_561_197_960_265_731, true).await?;

    let (linked, unlinked) = resolve_team_steam_ids(pool, team_id).await?;

    assert_eq!(
        linked,
        vec![(p1, 76_561_197_960_265_729), (p2, 76_561_197_960_265_731),]
    );
    assert_eq!(unlinked, vec![p3]);
    Ok(())
}

#[cfg(feature = "testing")]
async fn insert_link(
    pool: &sqlx::PgPool,
    discord_id: i64,
    steam_id64: i64,
    primary_account: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO core.steam_links(
            discord_id, steam_id, steam_id64, verified, primary_account,
            is_steam_friend, linked_at, updated_at
        )
        VALUES($1, $2, $3, TRUE, $4, TRUE, now(), now())
        "#,
    )
    .bind(discord_id)
    .bind(steam_id64.to_string())
    .bind(steam_id64)
    .bind(primary_account)
    .execute(pool)
    .await?;
    Ok(())
}

fn sorted_keys(value: &Value) -> Vec<&str> {
    let mut keys = value
        .as_object()
        .map(|object| object.keys().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    keys.sort_unstable();
    keys
}

async fn seed_lobby_match(pool: &sqlx::PgPool, lobby_state: &str) -> Result<(), sqlx::Error> {
    for (id, name) in [(1, "A"), (2, "B")] {
        sqlx::query("INSERT INTO scrim.teams(id, name, created_at) VALUES($1, $2, now())")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query(
        r#"
        INSERT INTO scrim.matches(id, team_a_id, team_b_id, status, lobby_state, created_at, updated_at)
        VALUES(20, 1, 2, 'scheduled', $1, now(), now())
        "#,
    )
    .bind(lobby_state)
    .execute(pool)
    .await?;
    Ok(())
}

struct FakeGc(tokio::task::JoinHandle<()>);

impl Drop for FakeGc {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn fake_gc(pool: &sqlx::PgPool, failing_type: Option<&'static str>) -> FakeGc {
    let pool = pool.clone();
    FakeGc(tokio::spawn(async move {
        loop {
            let _ = sqlx::query(
                "UPDATE steam.steam_tasks SET status = 'DONE', result = $1::jsonb, \
                 updated_at = now(), finished_at = now() \
                 WHERE status = 'PENDING' AND type = 'GC_CREATE_CUSTOM_LOBBY'",
            )
            .bind(json!({ "success": true, "party_id": "4711", "join_code": "abc12" }))
            .execute(&pool)
            .await;
            let _ = sqlx::query(
                "UPDATE steam.steam_tasks SET status = 'FAILED', error = 'mock failure', \
                 updated_at = now(), finished_at = now() \
                 WHERE status = 'PENDING' AND type = $1",
            )
            .bind(failing_type.unwrap_or(""))
            .execute(&pool)
            .await;
            let _ = sqlx::query(
                "UPDATE steam.steam_tasks SET status = 'DONE', result = '{}'::jsonb, \
                 updated_at = now(), finished_at = now() \
                 WHERE status = 'PENDING' AND type <> 'GC_CREATE_CUSTOM_LOBBY' AND type <> $1",
            )
            .bind(failing_type.unwrap_or(""))
            .execute(&pool)
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }))
}

async fn task_count(pool: &sqlx::PgPool, task_type: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM steam.steam_tasks WHERE type = $1")
        .bind(task_type)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn lobby_anfrage_ist_idempotent_und_schickt_nichts_an_steam(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::{request_scrim_lobby_gated, ScrimLobbyRequest};
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    seed_lobby_match(pool, "card_posted").await?;

    let first = request_scrim_lobby_gated(pool, 20, "test", "click").await?;
    assert_eq!(first, ScrimLobbyRequest::Requested);
    let second = request_scrim_lobby_gated(pool, 20, "test", "click").await?;
    assert_eq!(second, ScrimLobbyRequest::InProgress);

    sqlx::query(
        "UPDATE scrim.matches SET lobby_state = 'lobby_posted', party_id = '4711', join_code = 'abc12' WHERE id = 20",
    )
    .execute(pool)
    .await?;
    let third = request_scrim_lobby_gated(pool, 20, "test", "click").await?;
    assert_eq!(
        third,
        ScrimLobbyRequest::Open {
            join_code: "ABC12".to_string()
        }
    );
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM steam.steam_tasks")
        .fetch_one(pool)
        .await?;
    assert_eq!(total, 0);
    Ok(())
}

#[tokio::test]
async fn erstellte_lobby_steht_offen_mit_code_und_convars() -> Result<(), Box<dyn std::error::Error>>
{
    use dl_squads::scrim_match::create_scrim_lobby;
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    seed_lobby_match(pool, "starting").await?;
    let _gc = fake_gc(pool, None);

    let ScrimLobbyStart::Created(outcome) =
        create_scrim_lobby(pool, 20, &ScrimLobbyTimeouts::default()).await?
    else {
        return Err("lobby creation was superseded".into());
    };
    assert_eq!(outcome.party_id, "4711");
    let row =
        sqlx::query("SELECT lobby_state, party_id, join_code FROM scrim.matches WHERE id = 20")
            .fetch_one(pool)
            .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "lobby_open");
    assert_eq!(
        row.get::<Option<String>, _>("party_id").as_deref(),
        Some("4711")
    );
    assert!(row.get::<Option<String>, _>("join_code").is_some());
    let payload: Value = sqlx::query_scalar(
        "SELECT payload::jsonb FROM steam.steam_tasks WHERE type = 'GC_CREATE_CUSTOM_LOBBY'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(
        payload["convars"],
        json!({ "citadel_allow_duplicate_heroes": 0 })
    );
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 0);
    Ok(())
}

#[tokio::test]
async fn fehler_nach_erstellung_verlaesst_lobby_und_gibt_match_frei(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::create_scrim_lobby;
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    seed_lobby_match(pool, "starting").await?;
    let _gc = fake_gc(pool, Some(GC_LOBBY_SET_SPECTATOR));

    assert!(create_scrim_lobby(pool, 20, &ScrimLobbyTimeouts::default())
        .await
        .is_err());
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 1);
    let leave_payload: Value = sqlx::query_scalar(
        "SELECT payload::jsonb FROM steam.steam_tasks WHERE type = 'GC_LOBBY_LEAVE'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(leave_payload["party_id"], json!("4711"));
    let row = sqlx::query("SELECT party_id, join_code FROM scrim.matches WHERE id = 20")
        .fetch_one(pool)
        .await?;
    assert!(row.get::<Option<String>, _>("party_id").is_none());
    assert!(row.get::<Option<String>, _>("join_code").is_none());
    let state: String = sqlx::query_scalar("SELECT lobby_state FROM scrim.matches WHERE id = 20")
        .fetch_one(pool)
        .await?;
    assert_eq!(state, "start_failed");
    Ok(())
}

#[tokio::test]
async fn nicht_eingereihter_leave_wird_vom_recovery_tick_nachgeholt(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::{
        create_scrim_lobby, recover_stale_scrim_lobbies, request_scrim_lobby_gated,
        ScrimLobbyRequest,
    };
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    let timeouts = ScrimLobbyTimeouts::default();
    seed_lobby_match(pool, "starting").await?;
    sqlx::query(
        r#"
        CREATE FUNCTION pg_temp_reject_leave() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            RAISE EXCEPTION 'leave enqueue rejected';
        END
        $$
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "CREATE TRIGGER reject_leave BEFORE INSERT ON steam.steam_tasks \
         FOR EACH ROW WHEN (NEW.type = 'GC_LOBBY_LEAVE') EXECUTE FUNCTION pg_temp_reject_leave()",
    )
    .execute(pool)
    .await?;
    let gc = fake_gc(pool, Some(GC_LOBBY_SET_SPECTATOR));

    assert!(create_scrim_lobby(pool, 20, &timeouts).await.is_err());
    let row =
        sqlx::query("SELECT lobby_state, party_id, join_code FROM scrim.matches WHERE id = 20")
            .fetch_one(pool)
            .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "start_failed");
    assert_eq!(
        row.get::<Option<String>, _>("party_id").as_deref(),
        Some("4711")
    );
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 0);
    assert!(matches!(
        request_scrim_lobby_gated(pool, 20, "test", "click").await?,
        ScrimLobbyRequest::Unavailable { .. }
    ));

    let blocked = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    assert!(blocked.parties_released.is_empty());
    drop(gc);

    sqlx::query("DROP TRIGGER reject_leave ON steam.steam_tasks")
        .execute(pool)
        .await?;
    let recovered = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    assert_eq!(recovered.parties_released, vec![20]);
    let leave: (String, Value) = sqlx::query_as(
        "SELECT status, payload::jsonb FROM steam.steam_tasks WHERE type = 'GC_LOBBY_LEAVE'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(leave.0, "PENDING");
    assert_eq!(leave.1["party_id"], json!("4711"));
    let row =
        sqlx::query("SELECT lobby_state, party_id, join_code FROM scrim.matches WHERE id = 20")
            .fetch_one(pool)
            .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "start_failed");
    assert!(row.get::<Option<String>, _>("party_id").is_none());
    assert!(row.get::<Option<String>, _>("join_code").is_none());

    let again = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    assert!(again.parties_released.is_empty());
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 1);
    assert_eq!(
        request_scrim_lobby_gated(pool, 20, "test", "click").await?,
        ScrimLobbyRequest::Requested
    );
    Ok(())
}

#[tokio::test]
async fn laufender_leave_wird_nicht_doppelt_eingereiht() -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::recover_stale_scrim_lobbies;
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    seed_lobby_match(pool, "start_failed").await?;
    sqlx::query("UPDATE scrim.matches SET party_id = ' 4711 ', join_code = '' WHERE id = 20")
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO steam.steam_tasks(type, payload, status) VALUES('GC_LOBBY_LEAVE', $1, 'RUNNING')")
        .bind(build_leave_payload("4711"))
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO scrim.matches(id, team_a_id, team_b_id, status, lobby_state, join_code, created_at, updated_at) \
         VALUES(21, 1, 2, 'scheduled', 'start_failed', 'STALE', now(), now())",
    )
    .execute(pool)
    .await?;

    let recovered = recover_stale_scrim_lobbies(pool, &ScrimLobbyTimeouts::default()).await?;
    assert_eq!(recovered.parties_released, vec![20, 21]);
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 1);
    let held: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM scrim.matches WHERE party_id IS NOT NULL OR join_code IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(held, 0);
    Ok(())
}

#[tokio::test]
async fn manuell_geoeffnete_lobby_wird_vom_bot_nicht_ueberschrieben(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::create_scrim_lobby;
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    seed_lobby_match(pool, "starting").await?;
    let gc_pool = pool.clone();
    let _gc = FakeGc(tokio::spawn(async move {
        loop {
            let created = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM steam.steam_tasks WHERE status = 'PENDING' AND type = 'GC_CREATE_CUSTOM_LOBBY'",
            )
            .fetch_optional(&gc_pool)
            .await;
            if let Ok(Some(task_id)) = created {
                let _ = sqlx::query(
                    "UPDATE scrim.matches SET lobby_state = 'lobby_open', join_code = 'MANUAL' WHERE id = 20",
                )
                .execute(&gc_pool)
                .await;
                let _ = sqlx::query(
                    "UPDATE steam.steam_tasks SET status = 'DONE', result = $2::jsonb WHERE id = $1",
                )
                .bind(task_id)
                .bind(json!({ "success": true, "party_id": "4711", "join_code": "abc12" }))
                .execute(&gc_pool)
                .await;
            }
            let _ = sqlx::query(
                "UPDATE steam.steam_tasks SET status = 'DONE', result = '{}'::jsonb \
                 WHERE status = 'PENDING' AND type <> 'GC_CREATE_CUSTOM_LOBBY'",
            )
            .execute(&gc_pool)
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }));

    let start = create_scrim_lobby(pool, 20, &ScrimLobbyTimeouts::default()).await?;
    assert_eq!(start, ScrimLobbyStart::Superseded);
    let row =
        sqlx::query("SELECT lobby_state, party_id, join_code FROM scrim.matches WHERE id = 20")
            .fetch_one(pool)
            .await?;
    assert_eq!(row.get::<String, _>("lobby_state"), "lobby_open");
    assert!(row.get::<Option<String>, _>("party_id").is_none());
    assert_eq!(
        row.get::<Option<String>, _>("join_code").as_deref(),
        Some("MANUAL")
    );
    let leave_payload: Value = sqlx::query_scalar(
        "SELECT payload::jsonb FROM steam.steam_tasks WHERE type = 'GC_LOBBY_LEAVE'",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(leave_payload["party_id"], json!("4711"));
    assert_eq!(task_count(pool, GC_LOBBY_INVITE_PLAYER).await?, 0);
    Ok(())
}

#[tokio::test]
async fn haengende_lobby_erstellung_wird_freigegeben_ohne_neuen_versuch(
) -> Result<(), Box<dyn std::error::Error>> {
    use dl_squads::scrim_match::recover_stale_scrim_lobbies;
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    let timeouts = ScrimLobbyTimeouts::default();
    seed_lobby_match(pool, "starting").await?;
    sqlx::query(
        "INSERT INTO scrim.matches(id, team_a_id, team_b_id, status, lobby_state, party_id, join_code, created_at, updated_at) \
         VALUES(21, 1, 2, 'scheduled', 'invited', '5150', 'XYZ', now(), now())",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO scrim.matches(id, team_a_id, team_b_id, status, lobby_state, created_at, updated_at) \
         VALUES(22, 1, 2, 'scheduled', 'starting', now(), now())",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE scrim.matches SET updated_at = now() - make_interval(secs => $1::bigint) WHERE id IN (20, 21)",
    )
    .bind(i64::try_from(timeouts.lobby_stale_after_seconds())? + 1)
    .execute(pool)
    .await?;
    let pending_create: i64 = sqlx::query_scalar(
        "INSERT INTO steam.steam_tasks(type, payload, status) VALUES('GC_CREATE_CUSTOM_LOBBY', $1, 'PENDING') RETURNING id",
    )
    .bind(build_create_custom_lobby_payload(20))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO steam.steam_tasks(type, payload, status, result) VALUES('GC_CREATE_CUSTOM_LOBBY', $1, 'DONE', $2)",
    )
    .bind(build_create_custom_lobby_payload(21))
    .bind(json!({ "success": true, "party_id": "6060", "join_code": "late1" }))
    .execute(pool)
    .await?;

    let recovered = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    let mut start_failed = recovered.start_failed.clone();
    start_failed.sort_unstable();
    assert_eq!(start_failed, vec![20, 21]);

    let rows =
        sqlx::query("SELECT id, lobby_state, party_id, join_code FROM scrim.matches ORDER BY id")
            .fetch_all(pool)
            .await?;
    let states = rows
        .iter()
        .map(|row| {
            (
                row.get::<i32, _>("id"),
                row.get::<String, _>("lobby_state"),
                row.get::<Option<String>, _>("party_id"),
                row.get::<Option<String>, _>("join_code"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        states,
        vec![
            (20, "start_failed".to_string(), None, None),
            (21, "start_failed".to_string(), None, None),
            (22, "starting".to_string(), None, None),
        ]
    );
    let create_status: String =
        sqlx::query_scalar("SELECT status FROM steam.steam_tasks WHERE id = $1")
            .bind(pending_create)
            .fetch_one(pool)
            .await?;
    assert_eq!(create_status, "FAILED");
    let mut left = sqlx::query_scalar::<_, String>(
        "SELECT payload::jsonb ->> 'party_id' FROM steam.steam_tasks WHERE type = 'GC_LOBBY_LEAVE'",
    )
    .fetch_all(pool)
    .await?;
    left.sort();
    assert_eq!(left, vec!["5150".to_string(), "6060".to_string()]);

    let again = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    assert!(again.start_failed.is_empty());
    assert_eq!(task_count(pool, GC_LOBBY_LEAVE).await?, 2);
    assert_eq!(task_count(pool, GC_CREATE_CUSTOM_LOBBY).await?, 2);

    use dl_squads::scrim_match::{request_scrim_lobby_gated, ScrimLobbyRequest};
    assert_eq!(
        request_scrim_lobby_gated(pool, 20, "test", "click").await?,
        ScrimLobbyRequest::Requested
    );
    Ok(())
}

#[tokio::test]
async fn haengender_lobby_knopf_wird_wieder_anforderbar() -> Result<(), Box<dyn std::error::Error>>
{
    use dl_squads::scrim_match::{recover_stale_scrim_lobbies, request_scrim_lobby_card_gated};
    let db = dl_central_db::testing::test_pool().await?;
    let pool = db.pool();
    let timeouts = ScrimLobbyTimeouts::default();
    seed_lobby_match(pool, "card_posting").await?;
    assert!(recover_stale_scrim_lobbies(pool, &timeouts)
        .await?
        .card_post_failed
        .is_empty());
    sqlx::query(
        "UPDATE scrim.matches SET updated_at = now() - make_interval(secs => $1::bigint) WHERE id = 20",
    )
    .bind(i64::try_from(timeouts.card_post_stale_seconds)? + 1)
    .execute(pool)
    .await?;

    let recovered = recover_stale_scrim_lobbies(pool, &timeouts).await?;
    assert_eq!(recovered.card_post_failed, vec![20]);
    let state: String = sqlx::query_scalar("SELECT lobby_state FROM scrim.matches WHERE id = 20")
        .fetch_one(pool)
        .await?;
    assert_eq!(state, "card_post_failed");
    assert_eq!(
        request_scrim_lobby_card_gated(pool, 20, "test", "click").await?,
        dl_squads::scrim_match::ScrimLobbyCardRequest::Requested
    );
    Ok(())
}
