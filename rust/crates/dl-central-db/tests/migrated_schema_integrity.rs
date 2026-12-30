#![cfg(feature = "testing")]
use dl_central_db::test_pool;

#[tokio::test]
#[ignore = "needs test-db-run"]
async fn migrated_schema_keeps_every_foreign_key_validated_and_every_trigger_enabled() {
    let db = test_pool().await.expect("create migrated test pool");

    let unvalidated_foreign_keys: Vec<(String, String)> = sqlx::query_as(
        "SELECT conrelid::regclass::TEXT, conname::TEXT
           FROM pg_constraint
          WHERE contype = 'f' AND NOT convalidated
          ORDER BY 1, 2",
    )
    .fetch_all(db.pool())
    .await
    .expect("load unvalidated foreign keys");
    assert_eq!(unvalidated_foreign_keys, Vec::<(String, String)>::new());

    let disabled_triggers: Vec<(String, String)> = sqlx::query_as(
        "SELECT tgrelid::regclass::TEXT, tgname::TEXT
           FROM pg_trigger
          WHERE NOT tgisinternal AND tgenabled <> 'O'
          ORDER BY 1, 2",
    )
    .fetch_all(db.pool())
    .await
    .expect("load disabled triggers");
    assert_eq!(disabled_triggers, Vec::<(String, String)>::new());

    let steam_link_triggers: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)
           FROM pg_trigger
          WHERE tgrelid = 'core.steam_links'::regclass AND NOT tgisinternal",
    )
    .fetch_one(db.pool())
    .await
    .expect("count steam_links triggers");
    assert!(
        steam_link_triggers > 0,
        "core.steam_links lost its triggers"
    );
}
