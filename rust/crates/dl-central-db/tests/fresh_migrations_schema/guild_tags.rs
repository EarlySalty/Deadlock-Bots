use sqlx::PgPool;

use crate::guild_rollbacks::{execute, migrate_to, rollbacks, upgrade_from};

const BEFORE_TAGS: i64 = 20261231120600;
const LAST_TAGS: i64 = 20261231120700;
const TABLES: [&str; 2] = ["guild_user_tags", "guild_user_mod_tags"];

const OLD_ROWS: &str = "
    INSERT INTO core.user_tags (user_id, tag_key, tag_value, set_at)
    VALUES (1, 'k', 'v', NULL), (2, 'k', 'v', '2026-01-02 03:04:05+00');
    INSERT INTO core.user_mod_tags (user_id, mod_tag, set_by, set_at)
    VALUES (1, 'm', 9, NULL), (2, 'm', 9, '2026-01-02 03:04:05+00');";

const COPY_TAGS: &str = "
    INSERT INTO core.guild_user_tags (guild_id, user_id, tag_key, tag_value, set_at)
    SELECT core.home_guild_id(), user_id, tag_key, tag_value, set_at FROM core.user_tags";

const COPY_MOD_TAGS: &str = "
    INSERT INTO core.guild_user_mod_tags
        (guild_id, user_id, mod_tag, set_by, reason, set_at, expires_at)
    SELECT core.home_guild_id(), user_id, mod_tag, set_by, reason, set_at, expires_at
      FROM core.user_mod_tags";

async fn rejects_empty_time(pool: &PgPool, table: &str) -> bool {
    sqlx::query_scalar(
        "SELECT attnotnull FROM pg_attribute
          WHERE attrelid = ('core.' || $1)::regclass AND attname = 'set_at'",
    )
    .bind(table)
    .fetch_one(pool)
    .await
    .expect("set_at column")
}

async fn copied_times(pool: &PgPool, old: &str, new: &str) -> bool {
    sqlx::query_scalar(&format!(
        "SELECT count(*) = 2 AND bool_and(old.set_at IS NOT DISTINCT FROM new.set_at)
           FROM core.{old} old JOIN core.{new} new USING (user_id)"
    ))
    .fetch_one(pool)
    .await
    .expect("copied rows")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn tags_ohne_zeit_werden_unveraendert_kopiert() {
    upgrade_from(BEFORE_TAGS, |pool| async move {
        execute(&pool, OLD_ROWS).await;
        for copy in [COPY_TAGS, COPY_MOD_TAGS] {
            let refused = sqlx::raw_sql(copy).execute(&pool).await;
            let code = refused.err().and_then(|err| {
                err.as_database_error()
                    .and_then(|err| err.code().map(|code| code.into_owned()))
            });
            assert_eq!(code.as_deref(), Some("23502"), "{copy}");
        }

        migrate_to(&pool, LAST_TAGS).await;
        execute(&pool, COPY_TAGS).await;
        execute(&pool, COPY_MOD_TAGS).await;
        assert!(copied_times(&pool, "user_tags", "guild_user_tags").await);
        assert!(copied_times(&pool, "user_mod_tags", "guild_user_mod_tags").await);

        execute(
            &pool,
            "INSERT INTO core.guild_user_tags (guild_id, user_id, tag_key, tag_value)
             VALUES (7, 3, 'k', 'v');
             INSERT INTO core.guild_user_mod_tags (guild_id, user_id, mod_tag)
             VALUES (7, 3, 'm')",
        )
        .await;
        for table in TABLES {
            let filled: bool = sqlx::query_scalar(&format!(
                "SELECT set_at IS NOT NULL FROM core.{table} WHERE user_id = 3"
            ))
            .fetch_one(&pool)
            .await
            .expect("default time");
            assert!(filled, "{table}");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn tagrueckweg_verlangt_die_zeit_nur_ohne_leere_zeilen() {
    upgrade_from(LAST_TAGS, |pool| async move {
        execute(&pool, OLD_ROWS).await;
        execute(&pool, COPY_TAGS).await;
        for _ in 0..2 {
            for rollback in rollbacks(BEFORE_TAGS, LAST_TAGS) {
                execute(&pool, rollback).await;
            }
            assert!(!rejects_empty_time(&pool, "guild_user_tags").await);
            assert!(rejects_empty_time(&pool, "guild_user_mod_tags").await);
        }
        assert!(copied_times(&pool, "user_tags", "guild_user_tags").await);

        execute(
            &pool,
            "DELETE FROM core.guild_user_tags WHERE set_at IS NULL",
        )
        .await;
        for rollback in rollbacks(BEFORE_TAGS, LAST_TAGS) {
            execute(&pool, rollback).await;
        }
        assert!(rejects_empty_time(&pool, "guild_user_tags").await);
    })
    .await;
}
