#![cfg(feature = "testing")]

use dl_central_db::testing::test_pool;
use sqlx::PgPool;

const MIGRATION: &str = include_str!("../migrations/20261202170000_turnier_pug_presets.sql");

const PRE_STATE: &str = r#"
DROP TRIGGER tournaments_fill_legacy_team_formation ON turnier.tournaments;
DROP TRIGGER tournament_presets_fill_legacy_team_formation ON turnier.tournament_presets;
DROP TABLE turnier.discord_message_anchors;
DROP TABLE turnier.captain_pick_pool;
DROP TABLE turnier.captain_pick_sessions;
DROP TABLE turnier.pug_requests;
DELETE FROM turnier.tournament_presets WHERE preset_key IS NOT NULL;
ALTER TABLE turnier.tournaments
    DROP COLUMN team_formation,
    DROP COLUMN match_format,
    DROP COLUMN captain_pick_seconds,
    DROP COLUMN discord_mirror;
ALTER TABLE turnier.tournament_presets
    DROP COLUMN preset_key,
    DROP COLUMN purpose,
    DROP COLUMN team_formation,
    DROP COLUMN match_format,
    DROP COLUMN require_steam_link,
    DROP COLUMN min_rank,
    DROP COLUMN bench_slots,
    DROP COLUMN checkin_lead_minutes,
    DROP COLUMN lobby_settings_preset,
    DROP COLUMN exclude_from_leaderboard,
    DROP COLUMN auto_lobby_enabled,
    DROP COLUMN captain_pick_seconds,
    DROP COLUMN requestable,
    DROP COLUMN sort_order;
"#;

async fn apply_migration(pool: &PgPool) {
    let mut tx = pool.begin().await.expect("begin migration tx");
    sqlx::raw_sql(MIGRATION)
        .execute(&mut *tx)
        .await
        .expect("apply pug preset migration");
    tx.commit().await.expect("commit migration tx");
}

async fn insert_legacy_tournament(pool: &PgPool, name: &str, invite_mode: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO turnier.tournaments
            (name, status, team_size, bracket_format, created_by, created_at, updated_at,
             invite_mode, tournament_mode, series_format, exclude_from_leaderboard,
             tournament_game_mode, auto_lobby_enabled, is_test, match_objective,
             no_show_grace_minutes, source)
         VALUES ($1, 'registration', 6, 'single_elimination', 1, now(), now(),
                 $2, 'bracket_only', 1, false, 'standard', true, false, 'auto', 10, 'manual')
         RETURNING id",
    )
    .bind(name)
    .bind(invite_mode)
    .fetch_one(pool)
    .await
    .expect("insert legacy tournament")
}

async fn insert_legacy_preset(pool: &PgPool, name: &str, invite_mode: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO turnier.tournament_presets
            (name, category, team_size, bracket_format, series_format, tournament_mode,
             tournament_game_mode, match_objective, invite_mode, active, created_by,
             created_at, updated_at)
         VALUES ($1, 'fun', 6, 'single_elimination', 1, 'bracket_only', 'standard', 'auto',
                 $2, true, 1, now(), now())
         RETURNING id",
    )
    .bind(name)
    .bind(invite_mode)
    .fetch_one(pool)
    .await
    .expect("insert legacy preset")
}

async fn tournament_formation(pool: &PgPool, id: i64) -> (String, String, i32, bool) {
    sqlx::query_as(
        "SELECT team_formation, match_format, captain_pick_seconds, discord_mirror
         FROM turnier.tournaments WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("read tournament formation")
}

async fn preset_row(pool: &PgPool, id: i64) -> (String, String, bool) {
    sqlx::query_as(
        "SELECT purpose, team_formation, requestable FROM turnier.tournament_presets WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .expect("read preset")
}

type SeedRow = (
    String,
    String,
    String,
    String,
    bool,
    Option<i32>,
    bool,
    String,
);

async fn seeds(pool: &PgPool) -> Vec<SeedRow> {
    sqlx::query_as(
        "SELECT preset_key, team_formation, match_format, invite_mode, require_steam_link,
                min_rank, requestable, match_objective
         FROM turnier.tournament_presets
         WHERE preset_key IS NOT NULL
         ORDER BY sort_order, id",
    )
    .fetch_all(pool)
    .await
    .expect("read seeds")
}

fn expected_seeds() -> Vec<SeedRow> {
    let row = |key: &str, formation: &str, format: &str, invite: &str, steam, rank, req| {
        (
            key.to_string(),
            formation.to_string(),
            format.to_string(),
            invite.to_string(),
            steam,
            rank,
            req,
            "auto".to_string(),
        )
    };
    vec![
        row(
            "quick_pug_6v6",
            "auto",
            "single_match",
            "solo_only",
            false,
            None,
            true,
        ),
        row(
            "weekend_cup_6v6_teams",
            "players",
            "tournament",
            "always",
            false,
            None,
            false,
        ),
        row(
            "fun_custom",
            "auto",
            "single_match",
            "solo_only",
            false,
            None,
            true,
        ),
        row(
            "ranked_pug_6v6",
            "captain_pick",
            "single_match",
            "solo_only",
            true,
            Some(1),
            true,
        ),
    ]
}

async fn check_violation(pool: &PgPool, sql: &str) -> Option<String> {
    sqlx::raw_sql(sql)
        .execute(pool)
        .await
        .err()
        .and_then(|error| {
            error
                .as_database_error()
                .and_then(|db| db.code())
                .map(|c| c.into_owned())
        })
}

#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN"]
async fn fresh_schema_seeds_four_quick_presets_and_new_tables() {
    let db = test_pool().await.expect("fresh migrated test db");
    let pool = db.pool();

    assert_eq!(seeds(pool).await, expected_seeds());

    let new_tournament = insert_legacy_tournament(pool, "Neu", "solo_only").await;
    assert_eq!(
        tournament_formation(pool, new_tournament).await,
        ("orga".to_string(), "tournament".to_string(), 120, false)
    );
    sqlx::query("INSERT INTO turnier.solo_balance_runs (tournament_id, team_count, team_size) VALUES ($1, 2, 1)")
        .bind(new_tournament)
        .execute(pool)
        .await
        .expect("one-player teams may record a balance run");

    for invalid in [
        "UPDATE turnier.solo_balance_runs SET team_size = 0",
        "UPDATE turnier.tournaments SET team_formation = 'chaos'",
        "UPDATE turnier.tournaments SET match_format = 'bo7'",
        "UPDATE turnier.tournaments SET captain_pick_seconds = 10",
        "UPDATE turnier.tournament_presets SET purpose = 'other'",
        "UPDATE turnier.tournament_presets SET min_rank = 0",
        "INSERT INTO turnier.discord_message_anchors
            (entity_kind, entity_id, slot, channel_id, message_id, render_hash)
         VALUES ('match', 1, 'signup', 1, 1, 'x')",
        "INSERT INTO turnier.discord_message_anchors
            (entity_kind, entity_id, slot, channel_id, message_id, render_hash)
         VALUES ('tournament', 1, 'signup', 1, 1, '')",
    ] {
        assert_eq!(
            check_violation(pool, invalid).await.as_deref(),
            Some("23514"),
            "{invalid}"
        );
    }

    let preset_id: i64 = sqlx::query_scalar(
        "SELECT id FROM turnier.tournament_presets WHERE preset_key = 'quick_pug_6v6'",
    )
    .fetch_one(pool)
    .await
    .expect("quick preset id");
    let insert_request = format!(
        "INSERT INTO turnier.pug_requests (preset_id, requested_by, start_at)
         VALUES ({preset_id}, 42, '2026-12-05T19:00:00Z')"
    );
    sqlx::raw_sql(&insert_request)
        .execute(pool)
        .await
        .expect("first pending request");
    assert_eq!(
        check_violation(pool, &insert_request).await.as_deref(),
        Some("23505")
    );
    assert_eq!(
        check_violation(
            pool,
            "UPDATE turnier.pug_requests SET state = 'approved' WHERE requested_by = 42"
        )
        .await
        .as_deref(),
        Some("23514")
    );
    sqlx::raw_sql(
        "UPDATE turnier.pug_requests
         SET state = 'declined', decided_by = 7, decided_at = now(), decline_reason = 'Zu spät'
         WHERE requested_by = 42",
    )
    .execute(pool)
    .await
    .expect("decline request");
    sqlx::raw_sql(&insert_request)
        .execute(pool)
        .await
        .expect("new pending request after decline");

    sqlx::raw_sql(
        "INSERT INTO turnier.discord_message_anchors
            (entity_kind, entity_id, slot, channel_id, message_id, render_hash)
         VALUES ('tournament', 501, 'captain_pick', 1565498999241445446, 1, 'abc')",
    )
    .execute(pool)
    .await
    .expect("valid anchor");

    drop(db);
}

#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN"]
async fn upgrade_backfills_legacy_rows_and_is_rerunnable() {
    let db = test_pool().await.expect("fresh migrated test db");
    let pool = db.pool();

    sqlx::raw_sql(PRE_STATE)
        .execute(pool)
        .await
        .expect("rebuild pre-migration state");
    let solo = insert_legacy_tournament(pool, "Alt solo", "solo_only").await;
    let teams = insert_legacy_tournament(pool, "Alt teams", "always").await;
    let solo_preset = insert_legacy_preset(pool, "Alt solo", "solo_only").await;
    let team_preset = insert_legacy_preset(pool, "Alt teams", "always").await;

    apply_migration(pool).await;

    assert_eq!(
        tournament_formation(pool, solo).await,
        ("orga".to_string(), "tournament".to_string(), 120, false)
    );
    assert_eq!(tournament_formation(pool, teams).await.0, "players");
    assert_eq!(
        preset_row(pool, solo_preset).await,
        ("routine".to_string(), "orga".to_string(), false)
    );
    assert_eq!(preset_row(pool, team_preset).await.1, "players");
    assert_eq!(seeds(pool).await, expected_seeds());

    sqlx::raw_sql(
        "UPDATE turnier.tournament_presets SET name = 'Umbenannt' WHERE preset_key = 'fun_custom'",
    )
    .execute(pool)
    .await
    .expect("orga edits a seeded preset");

    apply_migration(pool).await;

    assert_eq!(seeds(pool).await, expected_seeds());
    let renamed: String = sqlx::query_scalar(
        "SELECT name FROM turnier.tournament_presets WHERE preset_key = 'fun_custom'",
    )
    .fetch_one(pool)
    .await
    .expect("renamed seed");
    assert_eq!(renamed, "Umbenannt");
    assert_eq!(tournament_formation(pool, solo).await.0, "orga");
    assert_eq!(tournament_formation(pool, teams).await.0, "players");

    for (invite_mode, expected) in [
        ("solo_only", "orga"),
        ("always", "players"),
        ("window", "players"),
    ] {
        let tournament = insert_legacy_tournament(pool, "Altschreiber", invite_mode).await;
        let preset = insert_legacy_preset(pool, "Altschreiber", invite_mode).await;
        assert_eq!(
            tournament_formation(pool, tournament).await.0,
            expected,
            "{invite_mode}"
        );
        assert_eq!(
            preset_row(pool, preset).await,
            ("routine".to_string(), expected.to_string(), false),
            "{invite_mode}"
        );
    }

    drop(db);
}

#[test]
fn migration_matches_reviewed_contract() {
    for needle in [
        "SET LOCAL lock_timeout = '5s';",
        "ADD COLUMN IF NOT EXISTS discord_mirror BOOLEAN NOT NULL DEFAULT false",
        "CREATE OR REPLACE FUNCTION turnier.fill_legacy_team_formation()",
        "CHECK (team_formation IN ('auto', 'captain_pick', 'players', 'orga'))",
        "ON CONFLICT (preset_key) WHERE preset_key IS NOT NULL DO NOTHING",
        "CREATE UNIQUE INDEX IF NOT EXISTS pug_requests_open_per_member_time",
        "CREATE TABLE IF NOT EXISTS turnier.discord_message_anchors",
        "PRIMARY KEY (entity_kind, entity_id, slot)",
    ] {
        assert!(MIGRATION.contains(needle), "missing {needle}");
    }
    assert!(!MIGRATION.contains("'core'"));
    assert!(!MIGRATION.contains("SET DEFAULT 'auto'"));
}
