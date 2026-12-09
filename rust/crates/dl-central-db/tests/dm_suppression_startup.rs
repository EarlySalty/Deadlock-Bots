#![cfg(feature = "testing")]
use dl_central_db::{dm_optout, test_pool};
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn bot_startup_registers_keys_so_lookup_answers_as_bot_role() {
    let db = test_pool().await.unwrap();
    sqlx::query("GRANT USAGE ON SCHEMA core TO deadlock")
        .execute(db.pool())
        .await
        .unwrap();
    let options = (*db.pool().connect_options()).clone();
    let bot = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE deadlock").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .unwrap();
    let current: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&bot)
        .await
        .unwrap();
    assert_eq!(current, "deadlock");
    assert!(dm_optout::is_dm_opted_out(&bot, 42).await.is_err());
    let snapshot = format!("2;1:{};2:{}", "1f".repeat(32), "2e".repeat(32));
    dm_optout::start_suppression_authority(&bot, &snapshot)
        .await
        .unwrap();
    let active: Option<i32> =
        sqlx::query_scalar("SELECT active_version FROM core.dm_suppression_policy WHERE singleton")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(active, Some(2));
    assert!(!dm_optout::is_dm_opted_out(&bot, 42).await.unwrap());
    dm_optout::set_dm_opted_out(db.pool(), 42, "test")
        .await
        .unwrap();
    assert!(dm_optout::is_dm_opted_out(&bot, 42).await.unwrap());
    dm_optout::register_suppression_policy(&bot).await.unwrap();
    assert!(dm_optout::is_dm_opted_out(&bot, 42).await.unwrap());
    bot.close().await;
}
