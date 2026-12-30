#![cfg(feature = "testing")]

use dl_central_db::testing::test_pool;

const RANK_NAME_MIGRATION: &str =
    include_str!("../migrations/20261230160000_tempvoice_rank_names.sql");

#[tokio::test]
#[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
async fn scrim_ranks_convert_by_signup_time_not_by_last_edit() {
    let db = test_pool().await.expect("create migrated test pool");
    let pool = db.pool();
    sqlx::raw_sql(
        "INSERT INTO scrim.participants
            (id, display_name, rank, rank_source, status, source, created_at, updated_at)
         VALUES
            (1, 'a', 'emissary 4', 'self', 'active', 'web_form', '2026-07-16', '2026-08-20'),
            (2, 'b', 'Emissary', 'self', 'active', 'web_form', '2026-10-20', '2026-10-20'),
            (3, 'c', 'Archon 1', 'self', 'active', 'web_form', '2026-08-02', '2026-08-02')",
    )
    .execute(pool)
    .await
    .expect("seed participants");

    sqlx::raw_sql(RANK_NAME_MIGRATION)
        .execute(pool)
        .await
        .expect("run rank name migration");

    let ranks: Vec<String> = sqlx::query_scalar("SELECT rank FROM scrim.participants ORDER BY id")
        .fetch_all(pool)
        .await
        .expect("read ranks");
    assert_eq!(ranks, ["Ritualist 4", "Emissary", "Emissary 1"]);
}
