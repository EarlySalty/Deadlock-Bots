use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dl_central_db::testing::{test_dsn, test_pool, TestDb};
use dl_central_migrate::guild_backfill::tables::{CASES, FILLS, LATER, PAIRS};
use dl_central_migrate::guild_backfill::{run, Mode, Order, Report};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;

const CHANNEL: i64 = 4_242;
const FOREIGN: i64 = 77;

const SEED: &str = r#"
INSERT INTO voice.voice_stats(user_id, total_seconds, last_update, total_points) VALUES
 (1, 100, '2026-01-01 10:00:00.123456+00', 5), (2, 200, NULL, 6);
INSERT INTO activity.text_stats(user_id, total_messages, total_points, last_update) VALUES
 (1, 10, 1, now()), (2, 20, 2, NULL);
INSERT INTO activity.user_activity_patterns(user_id, typical_hours, typical_days, activity_score_2w,
 sessions_count_2w, total_minutes_2w, last_active_at, last_analyzed_at, last_pinged_at, ping_count_30d) VALUES
 (1, '[18, 19.50]', '{"mo": 1}', 3, 4, 5, now(), now(), now(), 6),
 (2, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);
INSERT INTO activity.user_co_players(user_id, co_player_id, sessions_together, total_minutes_together,
 last_played_together, user_display_name, co_player_display_name) VALUES
 (1, 2, 3, 40, now(), 'eins', 'zwei'), (2, 1, NULL, NULL, NULL, NULL, NULL);
INSERT INTO voice.router_automove_feedback(user_id, guild_id, lane_id, mode, move_reason, status, moved_at,
 sent_at, responded_at, answer_lobby) VALUES
 (1, core.home_guild_id(), 11, 'casual', 'fill', 'claimed', now(), now(), NULL, NULL),
 (2, core.home_guild_id(), 12, 'ranked', 'affinity', 'responded', now(), now(), now(), 'gut'),
 (3, 77, 13, 'ranked', 'affinity', 'sent', now(), now(), NULL, NULL);
INSERT INTO voice.router_user_prefs(user_id, mode, auto_join, updated_at) VALUES (1, 'casual', true, NULL);
INSERT INTO voice.router_intro_dm(user_id, sent_at) VALUES (1, now());
INSERT INTO voice.tempvoice_bans(owner_id, banned_id, created_at) VALUES (1, 2, now()), (2, 1, NULL);
INSERT INTO voice.tempvoice_owner_prefs(owner_id, region, updated_at) VALUES (1, 'EU', NULL);
INSERT INTO voice.tempvoice_rank_pref(user_id, rank, subrank, updated_at) VALUES (1, 'oracle', 3, now());
INSERT INTO voice.tempvoice_presets(user_id, category_id, name, base_name, member_limit, min_rank, region,
 created_at, updated_at, mode) VALUES (1, 5, 'abend', 'Lane', 6, 'unknown', 'DE', now(), NULL, 'ranked');
INSERT INTO core.user_tags(user_id, tag_key, tag_value, set_at) VALUES (1, 'ton', 'ruhig', now());
INSERT INTO core.user_mod_tags(user_id, mod_tag, set_by, reason, set_at, expires_at) VALUES
 (1, 'hinweis', 9, NULL, now(), NULL);
INSERT INTO steam.beta_invite_tickets(discord_id, guild_id, channel_id, status, created_at, updated_at, closed_at)
 VALUES (1, core.home_guild_id(), 21, 'open', now(), now(), NULL), (2, 77, 22, 'closed', now(), now(), now());
INSERT INTO steam.beta_invite_friendship_auto_poll(discord_id, invite_record_id, guild_id, channel_id,
 steam_id64, active, started_at, next_check_at, attempts_completed, max_attempts, last_error) VALUES
 (1, 31, core.home_guild_id(), 21, 76561190000000001, true, now(), now(), 1, 9, NULL);
INSERT INTO bot.dm_response_tracking(user_id, last_dm_sent, response_count, last_response, status)
 VALUES (1, now(), NULL, NULL, NULL);
INSERT INTO bot.onboarding_pending_verify(user_id, channel_id, updated_at) VALUES (1, 41, NULL);
INSERT INTO bot.brain_daily_usage(scope, subject_id, day, used) VALUES ('discord_user', 1, '2026-12-31', 3);
DELETE FROM voice.rename_global_state;
INSERT INTO voice.rename_global_state(id, last_rename_timestamp, next_worker_id) VALUES (1, now(), 2);
INSERT INTO voice.deadlock_voice_watch(steam_id, guild_id, channel_id, updated_at)
 VALUES ('76561190000000001', core.home_guild_id(), NULL, now());
INSERT INTO activity.voice_feedback_requests(id, user_id, guild_id, sent_at) VALUES
 (51, 1, core.home_guild_id(), now()), (52, 1, NULL, now()), (53, 1, 0, now());
INSERT INTO activity.voice_feedback_responses(id, request_id, user_id, received_at) VALUES
 (61, 51, 1, now()), (62, 52, 1, now()), (63, 53, 1, now()), (64, 999, 1, now()), (65, NULL, 1, now());
INSERT INTO bot.faq_chat_sessions(session_id, user_id, channel_id, guild_id, expires_at, status) VALUES
 ('s1', 1, 71, core.home_guild_id(), now(), 'open'), ('s2', 3, 72, 77, now(), 'open');
INSERT INTO bot.faq_chat_messages(session_id, role, content) VALUES ('s1', 'user', 'a'), ('s2', 'user', 'b');
INSERT INTO voice.tempvoice_lanes(channel_id, guild_id, owner_id, base_name, category_id)
 VALUES (81, core.home_guild_id(), 1, 'Lane', 5);
INSERT INTO voice.rename_requests(channel_id, new_name, status) VALUES (81, 'x', 'done'), (82, 'y', 'done');
INSERT INTO voice.tempvoice_lane_tag_filter(channel_id) VALUES (81), (82);
INSERT INTO activity.voice_mate_ratings(rater_user_id, mate_user_id, rating, channel_id, created_at)
 VALUES (1, 2, 'ok', 81, now()), (2, 1, 'ok', NULL, now());
INSERT INTO bot.survey_waves(started_at, config_snapshot) VALUES (now(), '{}');
INSERT INTO bot.survey_responses(wave_id, user_id, answered_at) SELECT id, 1, now() FROM bot.survey_waves;
INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id, review_post,
 created_at) VALUES ('heimat', core.home_guild_id(), 1, 1, 1, NULL, now()),
 ('wartet', core.home_guild_id(), 1, 2, 1, 'waiting', now()), ('fremd', 77, 1, 3, 3, NULL, now());
INSERT INTO activity.user_retention_tracking(user_id, guild_id, first_seen_at, last_active_at, total_active_days,
 opted_out, updated_at) VALUES (2, core.home_guild_id(), now(), now(), 1, true, now());
"#;

async fn seeded() -> TestDb {
    let db = test_pool().await.expect("Testdatenbank");
    exec(db.pool(), SEED).await;
    db
}

async fn exec(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sql).execute(pool).await.expect(sql);
}

async fn number(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.expect(sql)
}

async fn go(pool: &PgPool, mode: Mode) -> Report {
    run(pool, mode, CHANNEL).await.expect("Lauf")
}

async fn table_state(pool: &PgPool, table: &str) -> (String, String) {
    let sql =
        format!("SELECT coalesce(string_agg(t::text, E'\\n' ORDER BY t::text), '') FROM {table} t");
    let rows: String = sqlx::query_scalar(&sql).fetch_one(pool).await.expect(table);
    (table.to_string(), rows)
}

async fn state(pool: &PgPool) -> Vec<(String, String)> {
    let mut tables: Vec<&str> = PAIRS.iter().flat_map(|pair| [pair.old, pair.new]).collect();
    tables.extend(FILLS.iter().map(|fill| fill.target.table));
    tables.extend(LATER);
    tables.extend([
        CASES.table,
        "core.dm_optout",
        "core.user_privacy",
        "bot.kv_store",
    ]);
    let mut out = Vec::new();
    for table in tables {
        out.push(table_state(pool, table).await);
    }
    out
}

async fn more_connections(db: &TestDb) -> PgPool {
    PgPoolOptions::new()
        .max_connections(8)
        .connect_with((*db.pool().connect_options()).clone())
        .await
        .expect("weitere Verbindungen")
}

async fn wait_for(pool: &PgPool, sql: &str) {
    let started = Instant::now();
    while number(pool, sql).await == 0 {
        assert!(started.elapsed() < Duration::from_secs(4), "{sql}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const ADVISORY_WAITERS: &str =
    "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted
       AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";
const ROW_WAITERS: &str = "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database()
       AND wait_event_type = 'Lock' AND wait_event IN ('transactionid', 'tuple')";

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn alle_paare_werden_wertgleich_kopiert_und_ein_zweiter_lauf_aendert_nichts() {
    let db = seeded().await;
    for pair in &PAIRS {
        assert!(
            number(&db, &format!("SELECT count(*) FROM {}", pair.old)).await > 0,
            "{} ohne Testzeile",
            pair.old
        );
    }
    let report = go(&db, Mode::Apply).await;
    assert!(report.is_clean() && report.committed, "{report}");
    for (pair, counts) in PAIRS.iter().zip(&report.pairs) {
        assert_eq!(counts.inserted, counts.old_rows, "{}", pair.new);
        let columns = pair.copied().collect::<Vec<_>>().join(", ");
        let old = table_state(&db, &format!("(SELECT {columns} FROM {})", pair.old)).await;
        let new = table_state(&db, &format!("(SELECT {columns} FROM {})", pair.new)).await;
        assert_eq!(old.1, new.1, "{}", pair.new);
        assert!(!new.1.is_empty());
    }
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM voice.guild_router_feedback WHERE user_id = 3 AND guild_id = 77"
        )
        .await,
        1
    );
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM steam.guild_beta_invite_tickets WHERE discord_id = 2 AND guild_id = 77"
        )
        .await,
        1
    );
    for table in LATER {
        assert_eq!(
            number(&db, &format!("SELECT count(*) FROM {table}")).await,
            0
        );
    }
    let before = state(&db).await;
    let second = go(&db, Mode::Apply).await;
    assert!(second.is_clean());
    assert_eq!(second.changed_rows(), 0, "{second}");
    assert_eq!(before, state(&db).await);
    assert!(go(&db, Mode::Check).await.is_clean());
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn fuellung_folgt_nur_der_elternzeile_und_heimatfaelle_bekommen_den_kanal() {
    let db = seeded().await;
    let report = go(&db, Mode::Apply).await;
    let filled: Vec<(&str, i64, i64)> = report
        .fills
        .iter()
        .map(|fill| (fill.table, fill.with_guild, fill.without_guild))
        .collect();
    assert_eq!(
        filled,
        vec![
            ("activity.voice_feedback_responses", 1, 4),
            ("activity.voice_mate_ratings", 1, 1),
            ("bot.survey_waves", 0, 1),
            ("bot.survey_responses", 0, 1),
            ("bot.claimed_threads", 0, 0),
            ("bot.notification_log", 0, 0),
            ("bot.faq_chat_messages", 2, 0),
            ("voice.rename_requests", 1, 1),
            ("voice.tempvoice_lane_tag_filter", 1, 1),
        ]
    );
    assert_eq!(
        number(
            &db,
            "SELECT guild_id FROM bot.faq_chat_messages WHERE session_id = 's2'"
        )
        .await,
        FOREIGN
    );
    let cases: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT case_id, review_channel_id FROM moderation.ai_moderation_cases ORDER BY case_id",
    )
    .fetch_all(db.pool())
    .await
    .expect("Fälle");
    assert_eq!(
        cases,
        vec![
            ("fremd".into(), None),
            ("heimat".into(), Some(CHANNEL)),
            ("wartet".into(), None)
        ]
    );
    let moved = run(db.pool(), Mode::Apply, CHANNEL + 1)
        .await
        .expect("Kanal gewechselt");
    assert_eq!(moved.changed_rows(), 0);
    assert!(run(db.pool(), Mode::Apply, 0).await.is_err());
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn spaetere_aenderungen_und_loeschungen_werden_nachgezogen() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE voice.voice_stats SET total_seconds = 101, last_update = NULL WHERE user_id = 1;
         DELETE FROM voice.voice_stats WHERE user_id = 2;
         INSERT INTO voice.voice_stats(user_id, total_seconds, total_points) VALUES (3, 1, 1);
         DELETE FROM voice.deadlock_voice_watch;
         DELETE FROM voice.rename_global_state;
         UPDATE activity.user_co_players SET user_display_name = NULL WHERE user_id = 1;
         UPDATE steam.beta_invite_tickets SET guild_id = 77 WHERE discord_id = 1;",
    )
    .await;
    let before = state(&db).await;
    let check = go(&db, Mode::Check).await;
    assert!(!check.is_clean() && !check.committed);
    assert_eq!(before, state(&db).await);
    let voice = &check.pairs[0];
    assert_eq!((voice.missing_in_new, voice.extra_in_new), (2, 2));

    let report = go(&db, Mode::Apply).await;
    assert!(report.is_clean(), "{report}");
    let voice = &report.pairs[0];
    assert_eq!((voice.inserted, voice.updated, voice.deleted), (1, 1, 1));
    assert_eq!(
        number(&db, "SELECT count(*) FROM voice.guild_voice_watch").await,
        0
    );
    assert_eq!(
        number(
            &db,
            "SELECT guild_id FROM steam.guild_beta_invite_tickets WHERE discord_id = 1"
        )
        .await,
        FOREIGN
    );
    assert!(go(&db, Mode::Check).await.is_clean());
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn probelauf_prueft_alles_und_hinterlaesst_nichts() {
    let db = seeded().await;
    let before = state(&db).await;
    let report = go(&db, Mode::DryRun).await;
    assert!(report.is_clean() && !report.committed);
    assert!(report.changed_rows() > 0);
    assert_eq!(before, state(&db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_entfernt_das_uebernommene_und_laesst_fremdes_stehen() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO voice.guild_voice_stats(guild_id, user_id, total_seconds, total_points) VALUES (77, 1, 5, 5);
         INSERT INTO steam.guild_beta_invite_tickets(guild_id, discord_id, channel_id, status, created_at, updated_at)
           VALUES (77, 1, 9, 'open', now(), now());
         UPDATE voice.rename_requests SET guild_id = 77 WHERE channel_id = 82;",
    )
    .await;
    let before = state(&db).await;
    let applied = go(&db, Mode::Apply).await;
    assert!(applied.is_clean(), "{applied}");
    assert_ne!(before, state(&db).await);
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.is_clean() && undone.committed, "{undone}");
    assert_eq!(before, state(&db).await);
    assert_eq!(go(&db, Mode::Undo).await.changed_rows(), 0);
    assert!(go(&db, Mode::Apply).await.is_clean());
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_raeumt_auch_kopien_deren_quelle_inzwischen_fehlt_oder_anders_ist() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "DELETE FROM voice.voice_stats WHERE user_id = 1;
         UPDATE voice.voice_stats SET total_seconds = 999 WHERE user_id = 2;
         DELETE FROM voice.guild_lane_bans WHERE owner_id = 1;",
    )
    .await;
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.is_clean());
    assert_eq!(undone.pairs[0].without_source, 1);
    for pair in &PAIRS {
        assert_eq!(
            number(
                &db,
                &format!(
                    "SELECT count(*) FROM {} WHERE guild_id = core.home_guild_id()",
                    pair.new
                )
            )
            .await,
            0,
            "{}",
            pair.new
        );
    }
    assert_eq!(
        number(&db, "SELECT count(*) FROM voice.voice_stats").await,
        1
    );
}

async fn assert_undo_refused(db: &TestDb, expected: &[&str]) {
    let before = state(db).await;
    let undone = go(db, Mode::Undo).await;
    assert!(!undone.is_clean() && !undone.committed, "{undone}");
    assert_eq!(undone.blockers.len(), expected.len(), "{undone}");
    for (blocker, text) in undone.blockers.iter().zip(expected) {
        assert!(blocker.starts_with(text), "{undone}");
    }
    assert!(!undone.to_string().contains("blieben zurück"), "{undone}");
    assert_eq!(before, state(db).await);
}

async fn assert_undone(db: &TestDb, before: &[(String, String)]) {
    let undone = go(db, Mode::Undo).await;
    assert!(undone.is_clean() && undone.committed, "{undone}");
    assert_eq!(before, state(db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn kopien_anderer_server_folgen_ihrer_quelle_und_verschwinden_mit_ihr() {
    let db = seeded().await;
    let untouched = state(&db).await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE steam.beta_invite_tickets SET guild_id = core.home_guild_id() WHERE discord_id = 2;
         UPDATE voice.router_automove_feedback SET status = 'responded' WHERE user_id = 3;
         INSERT INTO voice.deadlock_voice_watch(steam_id, guild_id, updated_at) VALUES ('9', 77, now());
         INSERT INTO steam.beta_invite_friendship_auto_poll(discord_id, invite_record_id, guild_id, channel_id,
           steam_id64, active, started_at, next_check_at, attempts_completed, max_attempts)
           VALUES (4, 32, 77, 21, 76561190000000004, true, now(), now(), 1, 9);",
    )
    .await;
    assert!(!go(&db, Mode::Check).await.is_clean());
    assert!(go(&db, Mode::Apply).await.is_clean());
    let tickets = "SELECT count(*) FROM steam.guild_beta_invite_tickets WHERE discord_id = 2";
    assert_eq!(number(&db, tickets).await, 1);
    exec(
        &db,
        "DELETE FROM voice.router_automove_feedback WHERE user_id = 3;
         DELETE FROM voice.deadlock_voice_watch WHERE steam_id = '9';
         DELETE FROM steam.beta_invite_friendship_auto_poll WHERE discord_id = 4;",
    )
    .await;
    let check = go(&db, Mode::Check).await;
    assert_eq!(check.differences(), 3, "{check}");
    assert!(go(&db, Mode::Apply).await.is_clean());
    for pair in &PAIRS {
        assert_eq!(
            number(&db, &format!("SELECT count(*) FROM {}", pair.new)).await,
            number(&db, &format!("SELECT count(*) FROM {}", pair.old)).await,
            "{}",
            pair.new
        );
    }
    exec(&db, "DELETE FROM voice.router_automove_feedback").await;
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.is_clean() && undone.committed, "{undone}");
    let now = state(&db).await;
    for ((table, before), (_, after)) in untouched.iter().zip(&now) {
        if PAIRS.iter().any(|pair| pair.new == table) || table == "bot.kv_store" {
            assert_eq!(before, after, "{table}");
        }
    }
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn ungleichheit_nach_der_kopie_rollt_alles_zurueck_und_laesst_fremde_zeilen_stehen() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO steam.guild_beta_invite_tickets(guild_id, discord_id, channel_id, status, created_at, updated_at)
           VALUES (77, 2, 999, 'open', now(), now())",
    )
    .await;
    let before = state(&db).await;
    let report = go(&db, Mode::Apply).await;
    assert!(report.blockers.is_empty(), "{report}");
    assert!(!report.is_clean() && !report.committed, "{report}");
    assert_eq!(report.differences(), 1, "{report}");
    assert_eq!(before, state(&db).await);
    let replacing = Order {
        mode: Mode::Apply,
        replace_home: true,
    };
    let report = run(&db, replacing, CHANNEL).await.expect("Lauf");
    assert!(!report.is_clean() && !report.committed, "{report}");
    assert_eq!(before, state(&db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn heimatzeilen_anderer_programme_werden_nur_auf_ausdruecklichen_wunsch_ersetzt() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE voice.guild_voice_stats SET total_seconds = 777 WHERE user_id = 1;
         INSERT INTO activity.guild_text_stats(guild_id, user_id, total_messages, total_points)
           VALUES (core.home_guild_id(), 555, 1, 1);",
    )
    .await;
    let before = state(&db).await;
    for mode in [Mode::DryRun, Mode::Apply, Mode::Undo] {
        let report = go(&db, mode).await;
        assert!(!report.is_clean() && !report.committed, "{report}");
        assert_eq!(report.blockers.len(), 2, "{report}");
        assert!(report.blockers[0].starts_with("voice.guild_voice_stats: 1"));
        assert!(report.blockers[1].starts_with("activity.guild_text_stats: 1"));
    }
    assert_eq!(before, state(&db).await);
    let replacing = Order {
        mode: Mode::Apply,
        replace_home: true,
    };
    let report = run(&db, replacing, CHANNEL).await.expect("Lauf");
    assert!(report.is_clean() && report.committed, "{report}");
    assert_eq!(report.changed_rows(), 2, "{report}");
    assert!(go(&db, Mode::Undo).await.is_clean());
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_ohne_lauf_laesst_werte_anderer_programme_stehen() {
    let db = seeded().await;
    exec(
        &db,
        "UPDATE bot.faq_chat_messages SET guild_id = 77 WHERE session_id = 's2'",
    )
    .await;
    let before = state(&db).await;
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.is_clean(), "{undone}");
    assert_eq!(undone.changed_rows(), 0);
    assert!(undone.to_string().ends_with("Nichts zu entfernen."));
    assert_eq!(before, state(&db).await);
    exec(
        &db,
        "INSERT INTO voice.guild_voice_stats(guild_id, user_id, total_seconds, total_points)
           VALUES (core.home_guild_id(), 555, 5, 5)",
    )
    .await;
    let before = state(&db).await;
    assert!(!go(&db, Mode::Undo).await.is_clean());
    assert_eq!(before, state(&db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_nimmt_nur_eigene_fuellwerte_auch_ohne_elternzeile_und_mit_neuem_kanal() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "INSERT INTO voice.rename_requests(channel_id, guild_id, new_name, status)
           VALUES (81, core.home_guild_id(), 'neu', 'done');
         INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id,
           review_channel_id, created_at) VALUES ('schreiber', core.home_guild_id(), 1, 9, 1, 4242, now());
         UPDATE voice.rename_requests SET status = 'open' WHERE new_name = 'x';
         UPDATE moderation.ai_moderation_cases SET action = 'nichts' WHERE case_id = 'heimat';
         DELETE FROM voice.tempvoice_lanes;",
    )
    .await;
    let undone = run(&db, Mode::Undo, CHANNEL + 1).await.expect("Rückweg");
    assert!(undone.is_clean() && undone.committed, "{undone}");
    let left: Vec<(String, i64)> = sqlx::query_as(
        "SELECT 'umbenennung ' || new_name, guild_id FROM voice.rename_requests WHERE guild_id IS NOT NULL
         UNION ALL SELECT 'tag', guild_id FROM voice.tempvoice_lane_tag_filter WHERE guild_id IS NOT NULL
         UNION ALL SELECT 'wertung', guild_id FROM activity.voice_mate_ratings WHERE guild_id IS NOT NULL
         UNION ALL SELECT 'fall ' || case_id, review_channel_id FROM moderation.ai_moderation_cases
           WHERE review_channel_id IS NOT NULL ORDER BY 1",
    )
    .fetch_all(db.pool())
    .await
    .expect("Reste");
    let home = number(&db, "SELECT core.home_guild_id()").await;
    assert_eq!(
        left,
        vec![
            ("fall schreiber".to_string(), CHANNEL),
            ("umbenennung neu".to_string(), home)
        ]
    );
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_meldet_uebernommene_werte_die_er_nicht_sicher_entfernen_kann() {
    let db = seeded().await;
    exec(
        &db,
        "UPDATE bot.survey_waves SET guild_id = core.home_guild_id()",
    )
    .await;
    let before = state(&db).await;
    go(&db, Mode::Apply).await;
    assert_undone(&db, &before).await;
    go(&db, Mode::Apply).await;
    exec(&db, "UPDATE bot.survey_responses SET answered_at = now()").await;
    assert_undo_refused(&db, &["bot.survey_responses: 1 Werte"]).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn rueckweg_haelt_an_sobald_der_neue_schreibweg_einen_fall_fuehrt() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE moderation.ai_moderation_cases SET review_post = 'posted', review_channel_id = 4242,
           mod_review_message_id = 5 WHERE case_id = 'heimat'",
    )
    .await;
    assert_undo_refused(&db, &["moderation.ai_moderation_cases: 1 Fälle"]).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn echte_personenloeschung_laesst_weder_kopien_noch_verweise_zurueck() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id, created_at)
           VALUES ('123456789012345678-1700000000', core.home_guild_id(), 1, 123456789012345678, 1, now())",
    )
    .await;
    assert!(go(&db, Mode::Apply).await.is_clean());
    dl_community::privacy::delete_user_data(db.pool(), 1, "Test".into(), 1_798_700_000)
        .await
        .expect("Personenlöschung");
    let noted = "SELECT count(*) FROM bot.kv_store WHERE ns = 'guild_backfill'";
    assert!(number(&db, noted).await > 0);
    assert_eq!(
        number(
            &db,
            &format!("{noted} AND (v LIKE '%123456789012345678%' OR v LIKE '%heimat%')")
        )
        .await,
        0
    );
    for pair in PAIRS.iter().filter(|pair| pair.keys.contains(&"user_id")) {
        assert_eq!(
            number(
                &db,
                &format!("SELECT count(*) FROM {} WHERE user_id = 1", pair.new)
            )
            .await,
            0,
            "{}",
            pair.new
        );
    }
    let check = go(&db, Mode::Check).await;
    assert!(check.is_clean(), "{check}");
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.is_clean() && undone.committed, "{undone}");
}

const REWRITE_TICKETS: &str = "ALTER TABLE steam.guild_beta_invite_tickets
    ALTER COLUMN closed_at TYPE timestamptz USING closed_at + interval '0'";

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn kopien_anderer_server_ohne_herkunft_halten_rueckweg_und_naechsten_lauf_an() {
    for change in [
        "UPDATE steam.guild_beta_invite_tickets SET updated_at = updated_at WHERE guild_id = 77",
        REWRITE_TICKETS,
    ] {
        let db = seeded().await;
        exec(
            &db,
            "DELETE FROM steam.beta_invite_tickets WHERE guild_id <> 77",
        )
        .await;
        go(&db, Mode::Apply).await;
        exec(&db, change).await;
        let check = go(&db, Mode::Check).await;
        assert!(check.is_clean(), "{check}");
        assert_eq!(check.pairs[13].unknown_foreign, 1, "{check}");
        let refused = "steam.guild_beta_invite_tickets: 1 Zeilen anderer Server";
        assert_undo_refused(&db, &[refused]).await;

        exec(&db, "DELETE FROM steam.beta_invite_tickets").await;
        let check = go(&db, Mode::Check).await;
        assert_eq!(check.differences(), 1, "{check}");
        let before = state(&db).await;
        let applied = go(&db, Mode::Apply).await;
        assert_eq!(applied.blockers.len(), 1, "{applied}");
        assert!(applied.blockers[0].starts_with(refused), "{applied}");
        assert_eq!(before, state(&db).await);
        let accepting = Order {
            mode: Mode::Apply,
            replace_home: true,
        };
        let applied = run(&db, accepting, CHANNEL).await.expect("Lauf");
        assert!(applied.is_clean() && applied.committed, "{applied}");
        assert!(go(&db, Mode::Check).await.is_clean());
        assert!(go(&db, Mode::Undo).await.is_clean());
        assert_eq!(
            number(&db, "SELECT count(*) FROM steam.guild_beta_invite_tickets").await,
            1
        );
    }
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn neu_angelegter_filter_unter_gleichem_schluessel_gilt_nicht_als_eigener() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "DELETE FROM voice.tempvoice_lane_tag_filter WHERE channel_id = 81;
         INSERT INTO voice.tempvoice_lane_tag_filter(channel_id, guild_id) VALUES (81, core.home_guild_id());",
    )
    .await;
    assert_undo_refused(&db, &["voice.tempvoice_lane_tag_filter: 1 Werte"]).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn umfragewert_bleibt_bekannt_wenn_die_welle_den_server_wechselt() {
    let db = seeded().await;
    exec(
        &db,
        "UPDATE bot.survey_waves SET guild_id = core.home_guild_id();
         INSERT INTO bot.survey_responses(wave_id, user_id) SELECT id, 2 FROM bot.survey_waves;",
    )
    .await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE bot.survey_responses SET freitext = 'x' WHERE user_id = 1;
         UPDATE bot.survey_waves SET guild_id = 77;",
    )
    .await;
    let applied = go(&db, Mode::Apply).await;
    assert!(applied.is_clean(), "{applied}");
    assert_eq!(applied.changed_rows(), 1, "{applied}");
    assert_undo_refused(&db, &["bot.survey_responses: 1 Werte seit der Übernahme geändert oder von einem anderen Programm gesetzt"]).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn umfrageantwort_eines_anderen_programms_wird_nicht_als_eigener_rest_gemeldet() {
    let db = seeded().await;
    exec(
        &db,
        "UPDATE bot.survey_waves SET guild_id = core.home_guild_id()",
    )
    .await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "INSERT INTO bot.survey_responses(wave_id, user_id, guild_id)
           SELECT id, 3, core.home_guild_id() FROM bot.survey_waves",
    )
    .await;
    assert_undo_refused(&db, &["bot.survey_responses: 1 Werte seit der Übernahme geändert oder von einem anderen Programm gesetzt"]).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn laufnummern_eines_anderen_clusters_beweisen_keine_eigene_zeile() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "INSERT INTO steam.guild_beta_invite_tickets(guild_id, discord_id, channel_id, status, created_at, updated_at)
           VALUES (78, 900, 9, 'open', now(), now());
         INSERT INTO voice.guild_voice_stats(guild_id, user_id, total_seconds, total_points)
           VALUES (core.home_guild_id(), 900, 5, 5);",
    )
    .await;
    exec(
        &db,
        "UPDATE bot.kv_store s SET k = 'runs:1', v = jsonb_build_array(n.xmin::text)::text
           FROM voice.guild_voice_stats n
          WHERE n.user_id = 900 AND s.ns = 'guild_backfill' AND s.k LIKE 'runs%'",
    )
    .await;
    let noted = "SELECT count(*) FROM bot.kv_store s JOIN steam.guild_beta_invite_tickets n
                    ON s.v::jsonb = jsonb_build_array(n.xmin::text)
                 WHERE s.k LIKE 'runs%' AND n.discord_id = 900";
    assert_eq!(number(&db, noted).await, 1);
    let before = state(&db).await;
    for mode in [Mode::Apply, Mode::Undo] {
        let report = go(&db, mode).await;
        assert!(
            !report.is_clean() && !report.blockers.is_empty(),
            "{report}"
        );
        assert_eq!(before, state(&db).await);
    }
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn werte_anderer_programme_werden_bei_faellen_und_fuellungen_gezaehlt() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE moderation.ai_moderation_cases SET review_channel_id = 1 WHERE case_id = 'heimat';
         UPDATE voice.rename_requests SET guild_id = 999;
         UPDATE bot.survey_waves SET guild_id = 78;
         UPDATE bot.survey_responses SET guild_id = 78;",
    )
    .await;
    let check = go(&db, Mode::Check).await;
    assert!(check.is_clean(), "{check}");
    assert_eq!(check.cases.set_by_others, 1, "{check}");
    let others: Vec<(&str, i64)> = check
        .fills
        .iter()
        .filter(|fill| fill.set_by_others > 0)
        .map(|fill| (fill.table, fill.set_by_others))
        .collect();
    assert_eq!(
        others,
        vec![("bot.survey_waves", 1), ("voice.rename_requests", 2)]
    );
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn faelle_ohne_beweisbare_herkunft_halten_den_lauf_an() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id,
           review_channel_id, created_at) VALUES
           ('ohne-zeit', core.home_guild_id(), 1, 8, 1, NULL, NULL),
           ('schreiber', core.home_guild_id(), 1, 9, 1, 4242, now())",
    )
    .await;
    assert_blocked(
        &db,
        &[
            "1 offene Fälle ohne brauchbaren Zeitpunkt",
            "1 offene Fälle tragen den Kanal schon von einem anderen Programm",
        ],
    )
    .await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn wirkungsloses_entfernen_wird_erkannt_und_zurueckgerollt() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "CREATE FUNCTION public.schlucken() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END';
         CREATE TRIGGER schlucker BEFORE DELETE ON voice.guild_voice_stats
           FOR EACH ROW EXECUTE FUNCTION public.schlucken();
         CREATE TRIGGER schlucker BEFORE UPDATE ON moderation.ai_moderation_cases
           FOR EACH ROW EXECUTE FUNCTION public.schlucken();",
    )
    .await;
    let before = state(&db).await;
    let undone = go(&db, Mode::Undo).await;
    assert!(undone.blockers.is_empty() && !undone.committed, "{undone}");
    assert_eq!(undone.pairs[0].extra_in_new, 2, "{undone}");
    assert_eq!(undone.cases.differences, 1, "{undone}");
    assert!(undone.to_string().contains("blieben zurück"), "{undone}");
    assert_eq!(before, state(&db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn fuellwerte_folgen_einem_serverwechsel_der_elternzeile_fremde_werte_nicht() {
    let db = seeded().await;
    let start = state(&db).await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE activity.voice_feedback_requests SET guild_id = 77 WHERE id = 51;
         INSERT INTO voice.rename_requests(channel_id, guild_id, new_name, status) VALUES (81, 78, 'neu', 'done');
         UPDATE voice.voice_stats SET total_seconds = 444 WHERE user_id = 1;",
    )
    .await;
    assert!(!go(&db, Mode::Check).await.is_clean());
    let report = go(&db, Mode::Apply).await;
    assert!(report.is_clean() && report.committed, "{report}");
    assert_eq!(report.changed_rows(), 2, "{report}");
    let renamed = report
        .fills
        .iter()
        .find(|fill| fill.table == "voice.rename_requests")
        .expect("Umbenennungen");
    assert_eq!(renamed.set_by_others, 1);
    assert_eq!(
        number(
            &db,
            "SELECT guild_id FROM activity.voice_feedback_responses WHERE id = 61"
        )
        .await,
        FOREIGN
    );
    exec(
        &db,
        "UPDATE voice.voice_stats SET total_seconds = 100 WHERE user_id = 1;
         DELETE FROM voice.rename_requests WHERE new_name = 'neu';",
    )
    .await;
    assert_undone(&db, &start).await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn gleiche_zahl_in_anderer_schreibweise_wird_nachgezogen() {
    let db = seeded().await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "UPDATE activity.user_activity_patterns SET typical_hours = '[18.0, 19.5]' WHERE user_id = 1",
    )
    .await;
    assert_eq!(go(&db, Mode::Check).await.differences(), 2);
    let report = go(&db, Mode::Apply).await;
    assert!(report.is_clean(), "{report}");
    assert_eq!(report.changed_rows(), 1);
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM activity.guild_activity_patterns
              WHERE user_id = 1 AND typical_hours::text = '[18.0, 19.5]'"
        )
        .await,
        1
    );
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn eigene_zeilen_bleiben_nach_aufraeumen_der_tabellen_erkennbar() {
    let db = seeded().await;
    let start = state(&db).await;
    go(&db, Mode::Apply).await;
    exec(&db, "VACUUM (FREEZE) voice.guild_voice_stats").await;
    exec(&db, "VACUUM FULL steam.guild_beta_invite_tickets").await;
    assert_eq!(go(&db, Mode::Apply).await.changed_rows(), 0);
    assert_undone(&db, &start).await;
    go(&db, Mode::Apply).await;
    exec(
        &db,
        "ALTER TABLE voice.guild_voice_stats ALTER COLUMN total_points TYPE numeric;
         ALTER TABLE voice.guild_voice_stats ALTER COLUMN total_points TYPE bigint;",
    )
    .await;
    let before = state(&db).await;
    assert!(!go(&db, Mode::Undo).await.is_clean());
    assert_eq!(before, state(&db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn zeilen_gesperrter_personen_werden_in_jeder_tabelle_gezaehlt() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO core.users(discord_id) VALUES (1) ON CONFLICT DO NOTHING;
         INSERT INTO core.steam_links(discord_id, steam_id) VALUES (1, '76561190000000001');
         INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (1, true, now());
         DELETE FROM voice.router_automove_feedback WHERE user_id = 1;",
    )
    .await;
    let report = go(&db, Mode::DryRun).await;
    assert!(report.is_clean(), "{report}");
    let hidden: Vec<(&str, i64)> = report
        .pairs
        .iter()
        .map(|pair| (pair.table, pair.hidden_persons))
        .collect();
    for (table, rows) in &hidden {
        let expected = match *table {
            "voice.guild_router_feedback" | "voice.guild_rename_state" => 0,
            "activity.guild_co_players" | "voice.guild_lane_bans" => 2,
            _ => 1,
        };
        assert_eq!(*rows, expected, "{table}");
    }
    assert!(
        report.to_string().contains("Achtung: 20 alte Zeilen"),
        "{report}"
    );
    exec(
        &db,
        "UPDATE core.user_privacy SET user_id = 9 WHERE user_id = 1",
    )
    .await;
    let report = go(&db, Mode::DryRun).await;
    let tags = report
        .pairs
        .iter()
        .find(|pair| pair.table == "core.guild_user_mod_tags")
        .expect("Hinweise");
    assert_eq!(tags.hidden_persons, 1);
}

async fn assert_blocked(db: &TestDb, expected: &[&str]) {
    let before = state(db).await;
    for mode in [Mode::DryRun, Mode::Apply] {
        let report = go(db, mode).await;
        assert!(!report.is_clean() && !report.committed);
        for text in expected {
            assert!(
                report.blockers.iter().any(|blocker| blocker.contains(text)),
                "{text}: {report}"
            );
        }
        assert_eq!(report.blockers.len(), expected.len(), "{report}");
    }
    assert_eq!(before, state(db).await);
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn nicht_uebertragbare_zeilen_werden_alle_benannt_und_halten_den_lauf_an() {
    let db = seeded().await;
    exec(
        &db,
        "ALTER TABLE core.guild_user_tags ALTER COLUMN set_at SET NOT NULL;
         INSERT INTO core.user_tags(user_id, tag_key, tag_value, set_at) VALUES (2, 'ton', 'x', NULL);
         INSERT INTO voice.deadlock_voice_watch(steam_id, guild_id, updated_at) VALUES ('5', NULL, now());
         INSERT INTO steam.beta_invite_tickets(discord_id, guild_id, channel_id, status, created_at, updated_at)
           VALUES (9, 0, 1, 'open', now(), now());
         INSERT INTO voice.rename_global_state(id) VALUES (2);
         INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (1, true, now());",
    )
    .await;
    assert_blocked(
        &db,
        &[
            "core.user_tags.set_at: 1 Zeilen ohne Wert",
            "voice.deadlock_voice_watch.guild_id: 1",
            "steam.beta_invite_tickets.guild_id: 1",
            "voice.rename_global_state: 2 Zeilen",
            "voice.router_automove_feedback: 1 Zeilen von Personen mit Datenschutzsperre",
        ],
    )
    .await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn leere_setzzeit_laeuft_durch_sobald_die_neue_spalte_leer_sein_darf() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO core.user_tags(user_id, tag_key, tag_value, set_at) VALUES (2, 'ton', 'x', NULL);
         ALTER TABLE core.guild_user_tags ALTER COLUMN set_at DROP NOT NULL;",
    )
    .await;
    assert!(go(&db, Mode::Apply).await.is_clean());
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM core.guild_user_tags WHERE user_id = 2 AND set_at IS NULL"
        )
        .await,
        1
    );
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn abweichendes_schema_haelt_den_lauf_an() {
    let db = seeded().await;
    exec(
        &db,
        "ALTER TABLE voice.voice_stats ADD COLUMN neu bigint;
         ALTER TABLE activity.guild_text_stats DROP COLUMN last_update;
         ALTER TABLE voice.guild_router_intro ALTER COLUMN sent_at TYPE timestamp;
         CREATE FUNCTION public.nichts() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END';
         CREATE TRIGGER stoerer BEFORE INSERT ON voice.guild_lane_bans FOR EACH ROW EXECUTE FUNCTION public.nichts();",
    )
    .await;
    assert_blocked(
        &db,
        &[
            "voice.voice_stats.neu: Spalte ist nicht zugeordnet",
            "activity.guild_text_stats.last_update: Spalte fehlt",
            "voice.guild_router_intro.sent_at: Typ",
            "voice.guild_lane_bans: unbekannter Trigger stoerer",
        ],
    )
    .await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn routerantwort_bleibt_bei_dm_abmeldung_erhalten_und_das_tor_gilt_danach_weiter() {
    let db = seeded().await;
    assert_eq!(
        number(&db, "SELECT count(*) FROM core.dm_optout WHERE user_id = 2").await,
        1
    );
    let optout = table_state(&db, "core.dm_optout").await;
    assert!(go(&db, Mode::Apply).await.is_clean());
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM voice.guild_router_feedback WHERE user_id = 2 AND answer_lobby = 'gut'"
        )
        .await,
        1
    );
    assert_eq!(optout, table_state(&db, "core.dm_optout").await);
    exec(
        &db,
        "INSERT INTO voice.guild_router_feedback(guild_id, user_id, lane_id, mode, move_reason, status, moved_at, sent_at)
           VALUES (78, 2, 1, 'casual', 'fill', 'claimed', now(), now())",
    )
    .await;
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM voice.guild_router_feedback WHERE guild_id = 78"
        )
        .await,
        0
    );
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn loeschung_vor_dem_lauf_wird_abgewartet_und_nichts_kehrt_zurueck() {
    let db = seeded().await;
    let pool = more_connections(&db).await;
    let mut erasure = pool.begin().await.expect("Löschung");
    dl_central_db::lock_raw_event_retention_erasure(&mut erasure)
        .await
        .expect("Löschsperre");
    let (report, ()) = tokio::join!(go(&pool, Mode::Apply), async {
        wait_for(&pool, ADVISORY_WAITERS).await;
        sqlx::query("DELETE FROM voice.voice_stats WHERE user_id = 1")
            .execute(&mut *erasure)
            .await
            .expect("alte Zeile löschen");
        erasure.commit().await.expect("Löschung fertig");
    });
    assert!(report.is_clean(), "{report}");
    assert_eq!(
        number(
            &pool,
            "SELECT count(*) FROM voice.guild_voice_stats WHERE user_id = 1"
        )
        .await,
        0
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn loeschung_waehrend_des_laufs_wartet_und_entfernt_danach_die_kopie() {
    let db = seeded().await;
    let pool = more_connections(&db).await;
    let mut holder = pool.begin().await.expect("Halter");
    sqlx::query("SELECT 1 FROM moderation.ai_moderation_cases WHERE case_id = 'heimat' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .expect("Zeilensperre");
    let mut erasure = None;
    let (report, ()) = tokio::join!(go(&pool, Mode::Apply), async {
        wait_for(&pool, ROW_WAITERS).await;
        erasure = Some(tokio::spawn({
            let pool = pool.clone();
            async move {
                let mut tx = pool.begin().await.expect("Löschung");
                dl_central_db::lock_raw_event_retention_erasure(&mut tx)
                    .await
                    .expect("Löschsperre");
                for table in ["voice.voice_stats", "voice.guild_voice_stats"] {
                    let deleted = sqlx::query(&format!("DELETE FROM {table} WHERE user_id = 1"))
                        .execute(&mut *tx)
                        .await
                        .expect(table);
                    assert_eq!(deleted.rows_affected(), 1, "{table}");
                }
                tx.commit().await.expect("Löschung fertig");
            }
        }));
        wait_for(&pool, ADVISORY_WAITERS).await;
        tokio::time::timeout(
            Duration::from_secs(1),
            exec(
                &pool,
                "UPDATE activity.text_stats SET total_messages = 11 WHERE user_id = 1",
            ),
        )
        .await
        .expect("Bot schreibt während des Laufs weiter in alte Tabellen");
        holder.rollback().await.expect("Halter frei");
    });
    assert!(report.is_clean(), "{report}");
    erasure
        .expect("Löschung gestartet")
        .await
        .expect("Löschung");
    assert_eq!(
        number(
            &pool,
            "SELECT count(*) FROM voice.guild_voice_stats WHERE user_id = 1"
        )
        .await,
        0
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn zusammenstoss_mit_einem_schreiber_wiederholt_den_lauf_mit_frischem_stand() {
    let db = seeded().await;
    let pool = more_connections(&db).await;
    let mut writer = pool.begin().await.expect("Schreiber");
    for sql in [
        "UPDATE bot.faq_chat_messages SET content = 'neu' WHERE session_id = 's1'",
        "UPDATE voice.voice_stats SET total_seconds = 555 WHERE user_id = 1",
    ] {
        sqlx::query(sql).execute(&mut *writer).await.expect(sql);
    }
    let (report, ()) = tokio::join!(go(&pool, Mode::Apply), async {
        wait_for(&pool, ROW_WAITERS).await;
        writer.commit().await.expect("Schreiber fertig");
    });
    assert!(report.is_clean(), "{report}");
    assert_eq!(
        number(
            &pool,
            "SELECT total_seconds FROM voice.guild_voice_stats WHERE user_id = 1"
        )
        .await,
        555
    );
    pool.close().await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn abgelaufene_wartezeit_hinterlaesst_nichts_halbes() {
    let db = seeded().await;
    let pool = more_connections(&db).await;
    let before = state(&pool).await;
    let mut holder = pool.begin().await.expect("Halter");
    sqlx::query("SELECT 1 FROM moderation.ai_moderation_cases WHERE case_id = 'heimat' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .expect("Zeilensperre");
    let error = run(&pool, Mode::Apply, CHANNEL)
        .await
        .expect_err("Wartezeit abgelaufen");
    assert!(error.to_string().contains("55P03"), "{error}");
    holder.rollback().await.expect("Halter frei");
    assert_eq!(before, state(&pool).await);
    assert!(go(&pool, Mode::Apply).await.is_clean());
    pool.close().await;
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn datenmenge_wie_im_betrieb_bleibt_weit_unter_der_zeitgrenze() {
    let db = seeded().await;
    exec(
        &db,
        "INSERT INTO activity.user_co_players(user_id, co_player_id, sessions_together, total_minutes_together,
           last_played_together, user_display_name, co_player_display_name)
           SELECT 1000 + i / 40, 5000 + i % 40, i, i, now(), 'name ' || i, 'mit ' || i FROM generate_series(1, 51000) i;
         INSERT INTO voice.voice_stats(user_id, total_seconds, total_points)
           SELECT i, i, i FROM generate_series(1000, 2700) i;
         INSERT INTO activity.text_stats(user_id, total_messages, total_points)
           SELECT i, i, i FROM generate_series(1000, 2900) i;
         INSERT INTO voice.rename_requests(channel_id, new_name, status)
           SELECT i, 'x', 'done' FROM generate_series(1000, 19800) i;
         INSERT INTO moderation.ai_moderation_cases(case_id, guild_id, channel_id, message_id, user_id, created_at)
           SELECT 'c' || i, core.home_guild_id(), 1, 100 + i, 1, now() FROM generate_series(1, 2200) i;",
    )
    .await;
    let mut seconds = Vec::new();
    for mode in [
        Mode::DryRun,
        Mode::Apply,
        Mode::Apply,
        Mode::Check,
        Mode::Undo,
    ] {
        let started = Instant::now();
        let report = go(&db, mode).await;
        assert!(report.is_clean());
        seconds.push((mode, report.changed_rows(), started.elapsed().as_millis()));
    }
    eprintln!("Laufzeiten in ms: {seconds:?}");
    assert!(seconds.iter().all(|(_, _, millis)| *millis < 30_000));
}

fn start_binary(dsn: &str, args: &[&str]) -> (bool, String) {
    let directory = tempfile::tempdir().expect("Startverzeichnis");
    let config = directory.path().join("config");
    std::fs::create_dir(&config).expect("Configverzeichnis");
    std::fs::write(
        config.join("bot.toml"),
        format!("schema_version = 1\n[runtime.moderation]\nchannel_id = {CHANNEL}\n"),
    )
    .expect("Bot-TOML");
    std::fs::write(
        config.join("infisical.json"),
        br#"{"secret_values_fd":3,"project_id":"fixture","environment":"fixture","secret_path":"/","socket_path":"/nonexistent","database_secret":"DEADLOCK_CENTRAL_DSN"}"#,
    )
    .expect("FD3-Testmetadaten");
    let mut child = Command::new("/bin/sh")
        .args(["-c", "exec 3<&0; exec \"$@\"", "guild-backfill-test"])
        .arg(env!("CARGO_BIN_EXE_guild_backfill"))
        .args(args)
        .current_dir(directory.path())
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Start");
    child
        .stdin
        .take()
        .expect("Pipe")
        .write_all(format!(r#"{{"DEADLOCK_CENTRAL_DSN":"{dsn}"}}"#).as_bytes())
        .expect("Zugang");
    let output = child.wait_with_output().expect("Ende");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[tokio::test]
#[ignore = "braucht die Wegwerf-DB aus test-db-run"]
async fn programm_startet_ueber_fd3_und_meldet_den_ausgang_als_exit_code() {
    let db = seeded().await;
    let base = test_dsn().expect("Testzugang");
    let base_name = base
        .parse::<PgConnectOptions>()
        .expect("Testzugang lesbar")
        .get_database()
        .expect("Datenbankname")
        .to_string();
    let name = db
        .pool()
        .connect_options()
        .get_database()
        .expect("Datenbankname")
        .to_string();
    let dsn = base.replacen(&format!("/{base_name}"), &format!("/{name}"), 1);
    assert!(
        dsn != base,
        "Testzugang zeigt nicht auf die eigene Datenbank"
    );

    let (ok, text) = start_binary(&dsn, &["--check", "--config", "config/bot.toml"]);
    assert!(!ok, "{text}");
    let (ok, text) = start_binary(&dsn, &["--apply", "--config", "config/bot.toml"]);
    assert!(ok, "{text}");
    assert!(text.contains("Übernahme gespeichert"), "{text}");
    assert!(
        text.contains("Nicht kopiert: voice.rename_global_state.id"),
        "{text}"
    );
    let (ok, text) = start_binary(&dsn, &["--check", "--config", "config/bot.toml"]);
    assert!(ok, "{text}");
    assert_eq!(
        number(
            &db,
            "SELECT review_channel_id FROM moderation.ai_moderation_cases WHERE case_id = 'heimat'"
        )
        .await,
        CHANNEL
    );
    let (ok, _) = start_binary(&dsn, &["--config", "config/bot.toml"]);
    assert!(!ok);
}
