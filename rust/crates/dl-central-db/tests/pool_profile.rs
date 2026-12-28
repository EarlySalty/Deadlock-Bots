#![cfg(feature = "testing")]
use dl_central_db::{connect_pool_profile_with, test_pool, PoolProfile};

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn ai_gateway_profile_reaches_the_real_session() {
    let db = test_pool().await.unwrap();
    let options = (*db.pool().connect_options()).clone().options([
        ("statement_timeout", "7s"),
        ("lock_timeout", "7s"),
        ("idle_in_transaction_session_timeout", "7s"),
    ]);
    let pool = connect_pool_profile_with(options, &PoolProfile::AI_GATEWAY)
        .await
        .unwrap();
    for (query, expected) in [
        ("SHOW statement_timeout", "30s"),
        ("SHOW idle_in_transaction_session_timeout", "1min"),
        ("SHOW lock_timeout", "0"),
        ("SHOW application_name", "dl-ai-gateway"),
    ] {
        let actual: String = sqlx::query_scalar(query).fetch_one(&pool).await.unwrap();
        assert_eq!(actual, expected, "{query}");
    }
    assert_eq!(pool.options().get_max_connections(), 4);
    pool.close().await;
}
