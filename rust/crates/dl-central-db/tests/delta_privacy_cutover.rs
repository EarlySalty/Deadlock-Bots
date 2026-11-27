#![cfg(feature = "testing")]
use dl_central_db::test_pool;

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn pending_scout_delete_requires_exact_durable_receipt_after_cutover() {
    let db = test_pool().await.unwrap();
    let pool = db.pool();
    sqlx::query(
        "UPDATE community.scout_privacy_ack_policy SET require_bound_ack=true WHERE singleton",
    )
    .execute(pool)
    .await
    .unwrap();
    let op: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community.scout_privacy_outbox(operation_id,discord_id,epoch,action) VALUES($1,42,1,'erase')").bind(&op).execute(pool).await.unwrap();
    assert!(
        sqlx::query("DELETE FROM community.scout_privacy_outbox WHERE operation_id=$1")
            .bind(&op)
            .execute(pool)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO community.scout_privacy_ack_receipts(operation_id,consumer,tenant,epoch,action,status,key_version,subject_tag) VALUES($1,'twitch-scout','global',2,'erase','applied',1,decode(repeat('ab',32),'hex'))").bind(&op).execute(pool).await.unwrap();
    assert!(
        sqlx::query("DELETE FROM community.scout_privacy_outbox WHERE operation_id=$1")
            .bind(&op)
            .execute(pool)
            .await
            .is_err()
    );
    // Only the private migrator fixture corrects a fabricated wrong receipt.
    sqlx::query("DELETE FROM community.scout_privacy_ack_receipts WHERE operation_id=$1")
        .bind(&op)
        .execute(pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO community.scout_privacy_ack_receipts(operation_id,consumer,tenant,epoch,action,status,key_version,subject_tag) VALUES($1,'twitch-scout','global',1,'erase','replayed',1,decode(repeat('ab',32),'hex'))").bind(&op).execute(&mut *tx).await.unwrap();
    assert!(
        sqlx::query("DELETE FROM community.scout_privacy_outbox WHERE operation_id=$1")
            .bind(&op)
            .execute(&mut *tx)
            .await
            .is_err()
    );
    // A failed statement aborts the savepoint, so retry the exact receipt
    // and marker inside a fresh transaction before testing atomic rollback.
    tx.rollback().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO community.scout_privacy_ack_receipts(operation_id,consumer,tenant,epoch,action,status,key_version,subject_tag) VALUES($1,'twitch-scout','global',1,'erase','replayed',1,decode(repeat('ab',32),'hex'))").bind(&op).execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE community.scout_privacy_outbox SET ack_key_version=1,ack_subject_tag=decode(repeat('ab',32),'hex') WHERE operation_id=$1").bind(&op).execute(&mut *tx).await.unwrap();
    assert_eq!(
        sqlx::query("DELETE FROM community.scout_privacy_outbox WHERE operation_id=$1")
            .bind(&op)
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    tx.rollback().await.unwrap();
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community.scout_privacy_outbox WHERE operation_id=$1)",
    )
    .bind(&op)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(pending);
    let receipt: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM community.scout_privacy_ack_receipts WHERE operation_id=$1)",
    )
    .bind(&op)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(!receipt);
}

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn suppression_policy_missing_or_incomplete_keyring_never_authorizes() {
    let db = test_pool().await.unwrap();
    let pool = db.pool();
    let tags = vec![vec![1u8; 32], vec![2u8; 32]];
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(42,$1,$2)")
            .bind(vec![1, 2])
            .bind(&tags)
            .fetch_one(pool)
            .await
            .is_err()
    );
    sqlx::query("UPDATE core.dm_suppression_policy SET active_version=2,lookup_versions=ARRAY[1,2] WHERE singleton").execute(pool).await.unwrap();
    sqlx::query("SELECT core.set_dm_optout(42,'dm_optout_button')")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_put(42,$1,$2,2)")
            .bind(vec![1, 2])
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(42,$1,$2)")
            .bind(vec![1, 2])
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(42,$1,$2)")
            .bind(vec![2])
            .bind(vec![tags[1].clone()])
            .fetch_one(pool)
            .await
            .is_err()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(43,$1,$2)")
            .bind(vec![1, 2])
            .bind(&vec![vec![3u8; 32], vec![4u8; 32]])
            .fetch_one(pool)
            .await
            .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn protected_dm_compaction_backfill_generation_and_runtime_claim() {
    use dl_central_db::dm_optout as dm;
    // Synthetic fixture key only; no runtime credential or network effect.
    dm::initialize_suppression_keys(&format!("2;1:{};2:{}", "13".repeat(32), "24".repeat(32)))
        .unwrap();
    let db = test_pool().await.unwrap();
    let pool = db.pool();
    let user = 42420801_u64;
    let raw = user as i64;
    sqlx::query("UPDATE core.dm_suppression_policy SET active_version=2,lookup_versions=ARRAY[1,2] WHERE singleton").execute(pool).await.unwrap();
    dm::set_dm_opted_out(pool, user, "dm_optout_button")
        .await
        .unwrap();
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_none());
    let first = dm::consent_generation(pool, user).await.unwrap().unwrap();
    // The old generation was already projected. A new legacy deny must
    // invalidate the marker; otherwise the worker misses it forever.
    sqlx::query("SELECT core.set_dm_optout($1,'dm_optout_button')")
        .bind(raw)
        .execute(pool)
        .await
        .unwrap();
    let pending: Option<i32> =
        sqlx::query_scalar("SELECT protected_version FROM core.dm_optout WHERE user_id=$1")
            .bind(raw)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(pending, None);
    assert_eq!(dm::backfill_batch(pool, 100).await.unwrap(), 1);
    let second = dm::consent_generation(pool, user).await.unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(dm::compact_batch(pool, 100).await.unwrap(), 0);
    sqlx::query(
        "UPDATE core.dm_suppression_policy SET raw_compaction_approved=true WHERE singleton",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(dm::compact_batch(pool, 100).await.unwrap(), 1);
    assert_eq!(dm::compact_batch(pool, 100).await.unwrap(), 0);
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1)"
        )
        .bind(raw)
        .fetch_one(pool)
        .await
        .unwrap()
    );
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_none());
    assert_eq!(
        dm::consent_generation(pool, user).await.unwrap().as_deref(),
        Some(second.as_str())
    );
    let stale = "e9d64a02-1b12-45be-9a23-0ff9fd48372f";
    let operation = "e9d64a02-1b12-45be-9a23-0ff9fd483730";
    assert!(
        !dm::confirm_dm_opt_in(pool, user, &first, stale)
            .await
            .unwrap()
    );
    assert!(
        dm::confirm_dm_opt_in(pool, user, &second, operation)
            .await
            .unwrap()
    );
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_some());
    dm::set_dm_opted_out(pool, user, "dm_optout_button")
        .await
        .unwrap();
    assert!(
        !dm::confirm_dm_opt_in(pool, user, &second, operation)
            .await
            .unwrap()
    );
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_none());
}
