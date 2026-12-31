use std::time::Duration;

use sqlx::PgPool;

use crate::guild_rollbacks::{execute, migrate_server_packages, upgrade_from};

const BEFORE_UNIQUE: i64 = 20261230173400;

const LFG_OLD: &str = "CREATE UNIQUE INDEX lfg_posts_owner_active_uidx
    ON voice.lfg_posts (owner_id) WHERE status IN ('creating', 'open')";
const LFG_INSERT: &str = "INSERT INTO voice.lfg_posts
    (guild_id, forum_channel_id, owner_id, mode, requested_slots, status, expires_at)
    VALUES (5, {delay}, 7, 'casual', 1, 'open', now())";

const REQUEST_OLD: &str = "CREATE UNIQUE INDEX concierge_pate_requests_one_open_per_user
    ON bot.concierge_pate_requests (user_id) WHERE status = 'open'";
const REQUEST_INSERT: &str = "INSERT INTO bot.concierge_pate_requests
    (user_id, guild_id, channel_id, message_id, status, created_at, updated_at)
    VALUES (7, 5, {delay}, 1, 'open', now(), now())";

const MENTORING_OLD: &str = "CREATE UNIQUE INDEX concierge_patenschaften_user_active_idx
    ON bot.concierge_patenschaften (user_id) WHERE released_at IS NULL";
const MENTORING_INSERT: &str = "INSERT INTO bot.concierge_patenschaften
    (user_id, pate_id, guild_id, channel_id, created_at)
    VALUES (7, 8, 5, {delay}, now())
    ON CONFLICT (user_id) WHERE released_at IS NULL DO NOTHING";

async fn put_slow_index_before(pool: &PgPool, table: &str, column: &str, old: &str) {
    let old_name = old
        .split_whitespace()
        .nth(3)
        .expect("index name in statement");
    let schema = table.split('.').next().expect("schema");
    execute(
        pool,
        &format!(
            "DROP INDEX {schema}.{old_name};
             CREATE INDEX ON {table} (public.slow_probe({column}));
             {old}"
        ),
    )
    .await;
}

async fn two_sessions(pool: &PgPool, statement: &str) -> Vec<String> {
    let run = |delay: u64| {
        let pool = pool.clone();
        let sql = statement.replace("{delay}", &delay.to_string());
        async move {
            tokio::time::sleep(Duration::from_millis(delay / 10)).await;
            sqlx::query(&sql).execute(&pool).await
        }
    };
    let (first, second) = tokio::join!(run(500), run(1500));
    [first, second]
        .into_iter()
        .filter_map(Result::err)
        .map(|err| {
            err.as_database_error()
                .and_then(|db| db.constraint())
                .unwrap_or_else(|| panic!("unexpected error: {err}"))
                .to_string()
        })
        .collect()
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn alte_schreibwege_treffen_den_zweiten_index_nicht() {
    upgrade_from(BEFORE_UNIQUE, |pool| async move {
        execute(
            &pool,
            "CREATE FUNCTION public.slow_probe(delay_ms bigint) RETURNS bigint
             LANGUAGE plpgsql IMMUTABLE
             AS $$ BEGIN PERFORM pg_sleep(delay_ms / 1000.0); RETURN delay_ms; END $$",
        )
        .await;
        put_slow_index_before(&pool, "voice.lfg_posts", "forum_channel_id", LFG_OLD).await;
        put_slow_index_before(
            &pool,
            "bot.concierge_pate_requests",
            "channel_id",
            REQUEST_OLD,
        )
        .await;
        put_slow_index_before(
            &pool,
            "bot.concierge_patenschaften",
            "channel_id",
            MENTORING_OLD,
        )
        .await;
        migrate_server_packages(&pool).await;

        assert_eq!(
            two_sessions(&pool, LFG_INSERT).await,
            ["lfg_posts_owner_active_uidx"]
        );
        assert_eq!(
            two_sessions(&pool, REQUEST_INSERT).await,
            ["concierge_pate_requests_one_open_per_user"]
        );
        execute(&pool, "DELETE FROM bot.concierge_pate_requests").await;
        let untargeted = format!("{REQUEST_INSERT} ON CONFLICT DO NOTHING");
        assert_eq!(two_sessions(&pool, &untargeted).await, Vec::<String>::new());
        assert_eq!(
            two_sessions(&pool, MENTORING_INSERT).await,
            Vec::<String>::new()
        );
    })
    .await;
}
