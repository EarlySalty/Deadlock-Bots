use dl_central_db::testing::test_pool;
use sqlx::PgPool;

const HOME_PERSON_TABLES: [(&str, &str, &str, &str); 3] = [
    (
        "activity.guild_retention_tracking",
        "guild_id, user_id, first_seen_at, last_active_at, updated_at, opted_out",
        "$1, $2, now(), now(), now(), $3",
        "opted_out",
    ),
    (
        "bot.guild_concierge_profiles",
        "guild_id, user_id, opted_out",
        "$1, $2, $3",
        "opted_out",
    ),
    (
        "steam.guild_nudge_state",
        "guild_id, user_id, opt_out",
        "$1, $2, $3",
        "opt_out",
    ),
];

async fn stored_source(pool: &PgPool, user_id: i64) -> Option<String> {
    sqlx::query_scalar("SELECT source FROM core.dm_optout WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .expect("opt-out")
}

async fn active_source(pool: &PgPool, user_id: i64) -> Option<String> {
    sqlx::query_scalar("SELECT core.dm_optout_active_source($1)")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .expect("active source")
}

#[tokio::test]
#[ignore = "braucht CENTRAL_TEST_DSN; via Test-Skript/CI laufen lassen"]
async fn optout_aus_servertabellen_gilt_global_und_ueberlebt_das_loeschen() {
    let db = test_pool().await.expect("Wegwerf-DB");
    let pool = db.pool();
    for (offset, (table, columns, values, flag)) in (0_i64..).zip(HOME_PERSON_TABLES) {
        let inserted = 100 + offset;
        let updated = 200 + offset;
        let insert = format!("INSERT INTO {table} ({columns}) VALUES ({values})");
        for (user_id, opted) in [(inserted, true), (updated, false)] {
            sqlx::query(&insert)
                .bind(5_i64)
                .bind(user_id)
                .bind(opted)
                .execute(pool)
                .await
                .expect("row");
        }
        assert_eq!(stored_source(pool, inserted).await.as_deref(), Some(table));
        assert_eq!(stored_source(pool, updated).await, None);
        sqlx::query(&format!(
            "UPDATE {table} SET {flag} = true WHERE user_id = $1"
        ))
        .bind(updated)
        .execute(pool)
        .await
        .expect("opt out");
        assert_eq!(stored_source(pool, updated).await.as_deref(), Some(table));
        sqlx::query(&format!("DELETE FROM {table} WHERE guild_id = $1"))
            .bind(5_i64)
            .execute(pool)
            .await
            .expect("purge");
        for user_id in [inserted, updated] {
            assert_eq!(active_source(pool, user_id).await, None);
            assert_eq!(stored_source(pool, user_id).await.as_deref(), Some(table));
        }
    }
}
