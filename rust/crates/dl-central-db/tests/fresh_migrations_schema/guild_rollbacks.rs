use std::{borrow::Cow, collections::BTreeSet};

use dl_central_db::{connect_pool, testing::test_pool};
use sqlx::PgPool;

const LAST_BEFORE: i64 = 20261230120000;
pub(crate) const LAST_PACKAGE: i64 = 20261231090800;
const BASE_SCHEMA: i64 = 20261230130900;
const BEFORE_OPTOUT: i64 = 20261230173300;

macro_rules! rollback {
    ($version:literal, $name:literal) => {
        (
            $version,
            include_str!(concat!(
                "../../rollbacks/",
                $version,
                "_",
                $name,
                "_rollback.sql"
            )),
        )
    };
}

const ROLLBACKS: [(i64, &str); 32] = [
    rollback!(20261231150000, "dm_optin_lifts_retired_survey_optouts"),
    rollback!(20261231120700, "guild_tags_set_at_nullable"),
    rollback!(20261231120600, "clip_guild_registry"),
    rollback!(20261231120500, "clip_guild_tables"),
    rollback!(20261231120400, "clip_guild_parent_triggers"),
    rollback!(20261231120300, "clip_guild_foreign_keys"),
    rollback!(20261231120200, "clip_guild_unique_indexes"),
    rollback!(20261231120100, "clip_guild_columns"),
    rollback!(20261231120000, "coaching_thread_channel"),
    rollback!(20261231090800, "guild_module_registry"),
    rollback!(20261231090700, "turnier_guild_parent_triggers"),
    rollback!(20261231090600, "scrim_guild_parent_triggers"),
    rollback!(20261231090500, "coaching_guild_parent_triggers"),
    rollback!(20261231090400, "guild_parent_function"),
    rollback!(20261231090300, "guild_module_unique_indexes"),
    rollback!(20261231090200, "turnier_guild_columns"),
    rollback!(20261231090100, "scrim_guild_columns"),
    rollback!(20261231090000, "coaching_guild_columns"),
    rollback!(20261230173600, "portal_member_sessions"),
    rollback!(20261230173500, "guild_unique_indexes"),
    rollback!(20261230173400, "guild_dm_optout"),
    rollback!(20261230173300, "guild_registry_owners"),
    rollback!(20261230173200, "guild_operator_tables"),
    rollback!(20261230173100, "guild_row_columns"),
    rollback!(20261230173000, "guild_person_tables"),
    rollback!(20261230130900, "guild_table_registry"),
    rollback!(20261230130500, "portal"),
    rollback!(20261230130400, "guild_moderation"),
    rollback!(20261230130300, "guild_usage"),
    rollback!(20261230130200, "patchnotes_sender"),
    rollback!(20261230130100, "guild_config"),
    rollback!(20261230130000, "guild_lifecycle"),
];

pub(crate) fn rollbacks(after: i64, up_to: i64) -> Vec<&'static str> {
    ROLLBACKS
        .iter()
        .filter(|(version, _)| *version > after && *version <= up_to)
        .map(|(_, sql)| *sql)
        .collect()
}

const ADDED_INDEXES: [&str; 5] = [
    "CREATE INDEX guild_concierge_profiles_opted_out_idx ON bot.guild_concierge_profiles \
     USING btree (user_id) WHERE opted_out",
    "CREATE INDEX guild_nudge_state_opted_out_idx ON steam.guild_nudge_state \
     USING btree (user_id) WHERE opt_out",
    "CREATE INDEX guild_retention_tracking_opted_out_idx ON activity.guild_retention_tracking \
     USING btree (user_id) WHERE opted_out",
    "CREATE UNIQUE INDEX concierge_pate_requests_one_open_per_guild_user ON \
     bot.concierge_pate_requests USING btree (guild_id, user_id) WHERE (status = 'open'::text)",
    "CREATE UNIQUE INDEX lfg_posts_guild_owner_active_uidx ON voice.lfg_posts \
     USING btree (guild_id, owner_id) \
     WHERE (status = ANY (ARRAY['creating'::text, 'open'::text]))",
];

async fn applied(pool: &PgPool) -> Vec<(i64, String)> {
    sqlx::query_as(
        "SELECT version, installed_on::text FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(pool)
    .await
    .expect("applied migrations")
}

pub(crate) async fn execute(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sql)
        .execute(pool)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
}

async fn refused(pool: &PgPool, sql: &str) {
    let result = sqlx::raw_sql(sql).execute(pool).await;
    assert!(result.is_err(), "muss abgelehnt werden: {sql}");
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn rueckwege_laufen_zweimal_und_der_migrator_wendet_nichts_erneut_an() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    let before = applied(pool).await;

    for (_, rollback) in ROLLBACKS.iter().chain(ROLLBACKS.iter()) {
        execute(pool, rollback).await;
    }
    sqlx::migrate!("./migrations")
        .run(pool)
        .await
        .expect("migrator after rollback");

    assert_eq!(applied(pool).await, before);
    assert_kept_after_rollback(pool).await;
    execute(
        pool,
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id) VALUES (7, 1)",
    )
    .await;
}

async fn assert_kept_after_rollback(pool: &PgPool) {
    refused(pool, "DELETE FROM core.guild_installs WHERE is_home").await;
    refused(pool, "UPDATE core.guild_installs SET is_home = false").await;
    let kept: bool = sqlx::query_scalar(
        "SELECT to_regclass('core.foreign_ai_usage') IS NOT NULL
            AND to_regclass('public.llm_usage_guild_finished_idx') IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .expect("view and index");
    assert!(kept, "view and index must survive the rollback");
    let usage = |guild_id: i64, origin: &str| {
        format!(
            "INSERT INTO public.llm_usage
                (ts, source, purpose, provider, model, success, project, service, attempt_state,
                 guild_id, origin)
             VALUES ('2026-12-01T00:00:00Z', 's', 'alt', 'p', 'm', 1, 'p', 's', 'succeeded',
                     {guild_id}, '{origin}')"
        )
    };
    execute(pool, &usage(8, "member")).await;
    refused(pool, &usage(0, "member")).await;
    refused(pool, &usage(8, "x")).await;
}

async fn assert_install_rules(pool: &PgPool) {
    let removed = |guild_id: i64, previous: &str| {
        format!(
            "INSERT INTO core.guild_installs
                (guild_id, status, previous_status, removed_at, delete_after)
             VALUES ({guild_id}, 'removed', {previous}, now(), now() + interval '720 hours')"
        )
    };
    refused(pool, &removed(9, "NULL")).await;
    refused(pool, &removed(9, "'removed'")).await;
    refused(pool, &removed(9, "'deleting'")).await;
    execute(pool, &removed(9, "'active'")).await;
    execute(pool, &removed(10, "'pending_setup'")).await;
}

async fn save_settings(pool: &PgPool, change: &str) -> i64 {
    sqlx::query_scalar(&format!(
        "UPDATE patchnotes.guild_settings
            SET {change}, updated_by_user_id = 5, updated_at = now()
          WHERE guild_id = 11
          RETURNING revision"
    ))
    .fetch_one(pool)
    .await
    .expect("save settings")
}

async fn stored_settings(pool: &PgPool) -> (i64, Option<i64>) {
    sqlx::query_as(
        "SELECT revision, updated_by_user_id FROM patchnotes.guild_settings WHERE guild_id = 11",
    )
    .fetch_one(pool)
    .await
    .expect("stored settings")
}

async fn assert_revision_counts_saves_once(pool: &PgPool) {
    execute(
        pool,
        "INSERT INTO core.user_privacy (user_id, opted_out) VALUES (5, true);
         INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id) VALUES (11, NULL)",
    )
    .await;
    assert_eq!(save_settings(pool, "language = 'en'").await, 1);
    assert_eq!(stored_settings(pool).await, (1, None));
    assert_eq!(save_settings(pool, "language = 'en'").await, 1);
    assert_eq!(save_settings(pool, "revision = 40").await, 1);
    assert_eq!(stored_settings(pool).await, (1, None));
}

async fn seed_todays_rows(pool: &PgPool) {
    for statement in [
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id) VALUES (7, 1)",
        "INSERT INTO public.llm_usage
            (ts, source, purpose, model, success, project, service, provider, attempt_state)
         VALUES ('2026-12-01T00:00:00Z', 'alt', 'alt', 'm', 1, 'p', 's', 'p', 'legacy')",
        "INSERT INTO moderation.scam_image_hashes (sha256, phash, dhash, case_id, source)
         VALUES ('aa', 1, 2, 'fall', 'alt')",
    ] {
        execute(pool, statement).await;
    }
}

async fn assert_sender_rules(pool: &PgPool) {
    let sender: (String, i64) =
        sqlx::query_as("SELECT sender, revision FROM patchnotes.guild_settings WHERE guild_id = 7")
            .fetch_one(pool)
            .await
            .expect("existing patchnotes row");
    assert_eq!(sender, ("patchnotes_bot".to_string(), 0));

    refused(
        pool,
        "UPDATE patchnotes.guild_settings SET sender = 'master_bot'",
    )
    .await;
    execute(
        pool,
        "DELETE FROM patchnotes.guild_settings WHERE guild_id = 7",
    )
    .await;
    refused(
        pool,
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id, sender)
         VALUES (7, 1, 'master_bot')",
    )
    .await;
    execute(
        pool,
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id, sender)
         VALUES (8, 1, 'master_bot')",
    )
    .await;
    refused(
        pool,
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id, sender)
         VALUES (core.home_guild_id(), 1, 'master_bot')",
    )
    .await;
}

async fn assert_home_rules(pool: &PgPool) {
    let home_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.guild_installs
          WHERE is_home AND guild_id = core.home_guild_id() AND status = 'active'",
    )
    .fetch_one(pool)
    .await
    .expect("home row");
    assert_eq!(home_rows, 1);
    refused(pool, "DELETE FROM core.guild_installs WHERE is_home").await;
    refused(pool, "UPDATE core.guild_installs SET is_home = false").await;
    refused(
        pool,
        "INSERT INTO core.guild_write_fences (guild_id, deletion_id)
         VALUES (core.home_guild_id(), gen_random_uuid())",
    )
    .await;
}

async fn assert_usage_view(pool: &PgPool) {
    execute(
        pool,
        "INSERT INTO core.ai_price_table
            (provider, model, valid_from, input_micro_usd_per_mtok, output_micro_usd_per_mtok,
             cache_read_micro_usd_per_mtok, cache_write_micro_usd_per_mtok)
         VALUES ('p', 'm', '2026-01-01', 1000000, 2000000, 100000, 1250000);
         INSERT INTO public.llm_usage
            (ts, source, purpose, provider, model, success, project, service, attempt_state,
             guild_id, tokens_in, tokens_out, cache_read_tokens, cache_write_tokens, error_code,
             question_id)
         VALUES
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 1, 'p', 's',
             'succeeded', 8, 100, 10, 40, 20, NULL, 'q1'),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 1, 'p', 's',
             'succeeded', 8, NULL, NULL, NULL, NULL, NULL, 'q1'),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, 1000, NULL, NULL, 'timeout', NULL),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'started', 8, NULL, NULL, NULL, NULL, NULL, NULL),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, NULL, NULL, NULL, 'billing', NULL),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, NULL, NULL, NULL, 'rate_limited', NULL),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, NULL, NULL, NULL, 'busy', NULL),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, NULL, NULL, NULL, 'invalid_request', NULL),
            ('2026-12-01T00:00:00Z', 's', 'bot_guild_text', 'p', 'm', 0, 'p', 's',
             'failed', 8, NULL, NULL, NULL, NULL, 'transport', NULL),
            ('2026-12-01T00:00:00Z', 's', 'moderation_guild_text', 'p', 'x', 1, 'p', 's',
             'succeeded', 8, 5, 5, NULL, NULL, NULL, NULL)",
    )
    .await;
    let usage: Vec<(String, i64, i64, i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT slot_group, calls, calls_without_tokens, calls_without_price, tokens_in,
                cost_micro_usd
           FROM core.foreign_ai_usage ORDER BY slot_group",
    )
    .fetch_all(pool)
    .await
    .expect("usage view");
    assert_eq!(
        usage,
        [
            ("brain".to_string(), 8, 7, 0, 100, Some(4 * 89)),
            ("moderation".to_string(), 1, 0, 1, 5, None),
            ("other".to_string(), 1, 1, 0, 0, Some(0)),
        ]
    );
    let shared: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.llm_usage WHERE question_id = 'q1'")
            .fetch_one(pool)
            .await
            .expect("rows of one question");
    assert_eq!(shared, 2);
}

fn migrations_up_to(version: i64) -> sqlx::migrate::Migrator {
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.migrations = Cow::Owned(
        migrator
            .migrations
            .iter()
            .filter(|migration| migration.version <= version)
            .cloned()
            .collect(),
    );
    migrator
}

pub(crate) async fn upgrade_from<C, F>(version: i64, check: C)
where
    C: FnOnce(PgPool) -> F,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let admin_dsn = crate::test_dsn();
    let admin = connect_pool(&admin_dsn)
        .await
        .expect("connect admin database");
    let name = crate::fresh_db_name();
    crate::create_fresh_db(&admin, &name).await;
    let pool = connect_pool(&crate::swap_db(&admin_dsn, &name))
        .await
        .expect("connect fresh database");

    let outcome = match migrations_up_to(version).run(&pool).await {
        Ok(()) => tokio::spawn(check(pool.clone())).await,
        Err(err) => {
            crate::drop_db(&admin, &name).await;
            panic!("schema up to {version}: {err}");
        }
    };

    pool.close().await;
    crate::drop_db(&admin, &name).await;
    if let Err(err) = outcome {
        std::panic::resume_unwind(err.into_panic());
    }
}

pub(crate) async fn migrate_all(pool: &PgPool) {
    migrate_to(pool, i64::MAX).await;
}

pub(crate) async fn migrate_server_packages(pool: &PgPool) {
    migrate_to(pool, LAST_PACKAGE).await;
}

pub(crate) async fn migrate_to(pool: &PgPool, version: i64) {
    migrations_up_to(version)
        .run(pool)
        .await
        .expect("new migrations on existing data");
}

async fn optout_objects(pool: &PgPool) -> (String, i64) {
    sqlx::query_as(
        "SELECT pg_get_functiondef('core.dm_optout_active_source(bigint)'::regprocedure),
                (SELECT count(*) FROM pg_trigger
                  WHERE tgname = 'dm_optout_sync' AND NOT tgisinternal)",
    )
    .fetch_one(pool)
    .await
    .expect("opt-out objects")
}

async fn index_definitions(pool: &PgPool) -> BTreeSet<String> {
    sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes
          WHERE schemaname <> 'pg_catalog'
            AND schemaname NOT IN ('coaching', 'scrim', 'turnier')
            AND (schemaname, tablename) <> ('portal', 'member_sessions')",
    )
    .fetch_all(pool)
    .await
    .expect("index definitions")
    .into_iter()
    .collect()
}

fn without(left: &BTreeSet<String>, right: &BTreeSet<String>) -> Vec<String> {
    left.difference(right).cloned().collect()
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn rueckwege_stellen_das_optout_von_vorher_wieder_her() {
    upgrade_from(BEFORE_OPTOUT, |pool| async move {
        let before = optout_objects(&pool).await;
        let indexes_before = index_definitions(&pool).await;
        migrate_server_packages(&pool).await;
        assert_ne!(optout_objects(&pool).await, before);
        let indexes_migrated = index_definitions(&pool).await;
        for rollback in rollbacks(BEFORE_OPTOUT, LAST_PACKAGE) {
            execute(&pool, rollback).await;
        }
        let indexes_rolled_back = index_definitions(&pool).await;
        assert_eq!(
            (
                without(&indexes_migrated, &indexes_before),
                without(&indexes_before, &indexes_rolled_back),
                without(&indexes_rolled_back, &indexes_before),
            ),
            (ADDED_INDEXES.map(String::from).to_vec(), vec![], vec![])
        );
        for rollback in rollbacks(0, BEFORE_OPTOUT) {
            execute(&pool, rollback).await;
        }
        assert_eq!(optout_objects(&pool).await, before);
    })
    .await;
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn migrationen_laufen_auf_dem_heutigen_schema_mit_bestandsdaten() {
    upgrade_from(LAST_BEFORE, |pool| async move {
        seed_todays_rows(&pool).await;
        migrate_server_packages(&pool).await;
        assert_revision_counts_saves_once(&pool).await;
        assert_sender_rules(&pool).await;
        assert_home_rules(&pool).await;
        assert_install_rules(&pool).await;
        assert_usage_view(&pool).await;
    })
    .await;
}

const CHANGED_TABLES: [&str; 14] = [
    "voice.lfg_posts",
    "bot.concierge_patenschaften",
    "bot.concierge_pate_requests",
    "activity.voice_feedback_responses",
    "activity.voice_mate_ratings",
    "bot.survey_waves",
    "bot.survey_responses",
    "bot.claimed_threads",
    "bot.notification_log",
    "bot.faq_chat_messages",
    "voice.rename_requests",
    "voice.tempvoice_lane_tag_filter",
    "guild_config.activity_stats",
    "patchnotes.guild_settings",
];

async fn seed_changed_tables(pool: &PgPool) {
    execute(
        pool,
        "INSERT INTO activity.voice_feedback_responses (id, user_id, received_at) VALUES (1, 2, now());
         INSERT INTO activity.voice_mate_ratings (rater_user_id, mate_user_id, rating) VALUES (2, 3, 'ok');
         INSERT INTO bot.survey_waves (id, config_snapshot) OVERRIDING SYSTEM VALUE VALUES (1, '{}');
         INSERT INTO bot.survey_responses (wave_id, user_id) VALUES (1, 2);
         INSERT INTO bot.claimed_threads (thread_id) VALUES (4);
         INSERT INTO bot.notification_log (user_id, rank) VALUES (2, 'x');
         INSERT INTO bot.faq_chat_sessions (session_id, user_id, channel_id, guild_id, expires_at)
         VALUES ('s', 2, 5, 6, now());
         INSERT INTO bot.faq_chat_messages (session_id, role, content) VALUES ('s', 'user', 'x');
         INSERT INTO voice.rename_requests (channel_id, new_name) VALUES (5, 'x');
         INSERT INTO voice.tempvoice_lane_tag_filter (channel_id) VALUES (5);
         INSERT INTO voice.lfg_posts
             (guild_id, forum_channel_id, owner_id, mode, requested_slots, status, expires_at)
         VALUES (6, 5, 2, 'casual', 1, 'open', now());
         INSERT INTO bot.concierge_patenschaften (user_id, pate_id, guild_id, created_at)
         VALUES (2, 3, 6, now());
         INSERT INTO bot.concierge_pate_requests
             (user_id, guild_id, channel_id, message_id, created_at)
         VALUES (2, 6, 5, 1, now());
         INSERT INTO guild_config.activity_stats (guild_id) VALUES (6);
         INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id, channel_id, enabled)
         VALUES (20, 1, 5, true)",
    )
    .await;
}

async fn enabled_since(pool: &PgPool, guild_id: i64) -> Option<String> {
    sqlx::query_scalar(&format!(
        "SELECT enabled_at::text FROM patchnotes.guild_settings WHERE guild_id = {guild_id}"
    ))
    .fetch_one(pool)
    .await
    .expect("enabled_at")
}

async fn upsert_enabled(pool: &PgPool, guild_id: i64, enabled: bool) {
    execute(
        pool,
        &format!(
            "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id, channel_id, enabled)
             VALUES ({guild_id}, 1, 5, {enabled})
             ON CONFLICT (guild_id) DO UPDATE SET enabled = EXCLUDED.enabled"
        ),
    )
    .await;
}

async fn assert_enabled_at_rules(pool: &PgPool) {
    upsert_enabled(pool, 20, true).await;
    assert_eq!(enabled_since(pool, 20).await, None);
    upsert_enabled(pool, 20, false).await;
    assert_eq!(enabled_since(pool, 20).await, None);
    upsert_enabled(pool, 20, true).await;
    let switched_on = enabled_since(pool, 20).await;
    assert!(switched_on.is_some());
    upsert_enabled(pool, 20, false).await;
    assert_eq!(enabled_since(pool, 20).await, switched_on);
    upsert_enabled(pool, 21, false).await;
    assert_eq!(enabled_since(pool, 21).await, None);
    upsert_enabled(pool, 22, true).await;
    assert!(enabled_since(pool, 22).await.is_some());
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn zusatzspalten_lassen_bestandszeilen_stehen() {
    upgrade_from(BASE_SCHEMA, |pool| async move {
        seed_changed_tables(&pool).await;
        migrate_server_packages(&pool).await;
        for table in CHANGED_TABLES {
            let rows: i64 = sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
                .fetch_one(&pool)
                .await
                .expect("row count");
            assert_eq!(rows, 1, "{table}");
        }
        assert_enabled_at_rules(&pool).await;
    })
    .await;
}
