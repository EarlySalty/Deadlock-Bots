use std::borrow::Cow;

use dl_central_db::{connect_pool, testing::test_pool};
use sqlx::PgPool;

const LAST_BEFORE: i64 = 20261229180000;

const ROLLBACKS: [&str; 7] = [
    include_str!("../../rollbacks/20261230100900_guild_table_registry_rollback.sql"),
    include_str!("../../rollbacks/20261230100500_portal_rollback.sql"),
    include_str!("../../rollbacks/20261230100400_guild_moderation_rollback.sql"),
    include_str!("../../rollbacks/20261230100300_guild_usage_rollback.sql"),
    include_str!("../../rollbacks/20261230100200_patchnotes_sender_rollback.sql"),
    include_str!("../../rollbacks/20261230100100_guild_config_rollback.sql"),
    include_str!("../../rollbacks/20261230100000_guild_lifecycle_rollback.sql"),
];

async fn applied(pool: &PgPool) -> Vec<(i64, String)> {
    sqlx::query_as(
        "SELECT version, installed_on::text FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(pool)
    .await
    .expect("applied migrations")
}

async fn execute(pool: &PgPool, sql: &str) {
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

    for rollback in ROLLBACKS.iter().chain(ROLLBACKS.iter()) {
        execute(pool, rollback).await;
    }
    sqlx::migrate!("./migrations")
        .run(pool)
        .await
        .expect("migrator after rollback");

    assert_eq!(applied(pool).await, before);
    execute(
        pool,
        "INSERT INTO patchnotes.guild_settings (guild_id, updated_by_user_id) VALUES (7, 1)",
    )
    .await;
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
             guild_id, tokens_in, tokens_out, cache_read_tokens, cache_write_tokens)
         VALUES
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 1, 'p', 's',
             'succeeded', 8, 100, 10, 40, 20),
            ('2026-12-01T00:00:00Z', 's', 'brain_guild_discord', 'p', 'm', 1, 'p', 's',
             'succeeded', 8, NULL, NULL, NULL, NULL),
            ('2026-12-01T00:00:00Z', 's', 'moderation_guild_text', 'p', 'x', 1, 'p', 's',
             'succeeded', 8, 5, 5, NULL, NULL)",
    )
    .await;
    let usage: Vec<(String, i64, i64, i64, Option<i64>)> = sqlx::query_as(
        "SELECT slot_group, calls, calls_without_tokens, tokens_in, cost_micro_usd
           FROM core.foreign_ai_usage ORDER BY slot_group",
    )
    .fetch_all(pool)
    .await
    .expect("usage view");
    assert_eq!(
        usage,
        [
            ("brain".to_string(), 2, 1, 100, Some(178)),
            ("moderation".to_string(), 1, 0, 5, None),
        ]
    );
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn migrationen_laufen_auf_dem_heutigen_schema_mit_bestandsdaten() {
    let admin_dsn = dl_central_db::testing::test_dsn().expect("bestätigte Wegwerf-DB");
    let admin = connect_pool(&admin_dsn)
        .await
        .expect("connect admin database");
    let name = format!("dlcentral_scope_{}", std::process::id());
    execute(&admin, &format!("CREATE DATABASE {name}")).await;
    let (base, _) = admin_dsn
        .rsplit_once('/')
        .expect("DSN contains database path");
    let pool = connect_pool(&format!("{base}/{name}"))
        .await
        .expect("connect fresh database");

    let mut old = sqlx::migrate!("./migrations");
    old.migrations = Cow::Owned(
        old.migrations
            .iter()
            .filter(|migration| migration.version <= LAST_BEFORE)
            .cloned()
            .collect(),
    );
    old.run(&pool).await.expect("schema of main");
    seed_todays_rows(&pool).await;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("new migrations on existing data");

    assert_sender_rules(&pool).await;
    assert_home_rules(&pool).await;
    assert_usage_view(&pool).await;

    pool.close().await;
    execute(&admin, &format!("DROP DATABASE {name} WITH (FORCE)")).await;
}
