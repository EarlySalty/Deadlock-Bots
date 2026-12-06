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
    for invalid in [
        "not-an-operation",
        "00000000-0000-0000-0000-000000000000",
        "E9D64A02-1B12-45BE-9A23-00FF9FD48372",
    ] {
        assert!(sqlx::query("INSERT INTO community.scout_privacy_ack_receipts(operation_id,consumer,tenant,epoch,action,status,key_version,subject_tag) VALUES($1,'twitch-scout','global',1,'erase','applied',1,decode(repeat('ab',32),'hex'))").bind(invalid).execute(pool).await.is_err());
    }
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
async fn suppression_contract_is_explicit_irreversible_and_preserves_generation() {
    let db = test_pool().await.unwrap();
    let pool = db.pool();
    let versions = vec![1, 2];
    let tags = vec![vec![1u8; 32], vec![2u8; 32]];
    let other_tags = vec![vec![3u8; 32], vec![4u8; 32]];
    let proofs = vec![vec![5u8; 32], vec![6u8; 32]];
    sqlx::query("UPDATE core.dm_suppression_policy SET active_version=2,lookup_versions=ARRAY[1,2] WHERE singleton").execute(pool).await.unwrap();
    sqlx::query("SELECT core.set_dm_optout(42,'dm_optout_button')")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_put(42,$1,$2,2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let generation: Option<String> =
        sqlx::query_scalar("SELECT core.dm_suppression_consent_generation(42,$1,$2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap();
    let generation = generation.unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=42)"
    )
    .fetch_one(pool)
    .await
    .unwrap());
    sqlx::query("UPDATE core.dm_suppression_policy SET contract_ready=true,contract_verified_at=clock_timestamp(),contract_manifest_sha256=repeat('a',64) WHERE singleton").execute(pool).await.unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(43,$1,$2)")
            .bind(&versions)
            .bind(&other_tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_put(42,$1,$2,2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=42)"
    )
    .fetch_one(pool)
    .await
    .unwrap());
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(42,$1,$2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_lookup(43,$1,$2)")
            .bind(&versions)
            .bind(&other_tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    let retained: Option<String> =
        sqlx::query_scalar("SELECT core.dm_suppression_consent_generation(42,$1,$2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(retained.as_deref(), Some(generation.as_str()));
    assert!(sqlx::query(
        "UPDATE core.dm_suppression_policy SET contract_ready=false WHERE singleton"
    )
    .execute(pool)
    .await
    .is_err());
    let op: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT core.dm_suppression_confirm(42,$1,$2,$3,2,$4,$5)"
    )
    .bind(&versions)
    .bind(&tags)
    .bind(&proofs)
    .bind(&generation)
    .bind(&op)
    .fetch_one(pool)
    .await
    .unwrap());
    sqlx::query("SELECT core.set_dm_optout(42,'dm_optout_button')")
        .execute(pool)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_put(42,$1,$2,2)")
            .bind(&versions)
            .bind(&tags)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT core.dm_suppression_confirm(42,$1,$2,$3,2,$4,$5)"
    )
    .bind(&versions)
    .bind(&tags)
    .bind(&proofs)
    .bind(&generation)
    .bind(&op)
    .fetch_one(pool)
    .await
    .unwrap());
}

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn protected_dm_verified_contract_backfill_generation_and_runtime_claim() {
    use dl_central_db::dm_optout as dm;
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
    assert_eq!(dm::backfill_batch(pool, 100).await.unwrap(), 0);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1)"
    )
    .bind(raw)
    .fetch_one(pool)
    .await
    .unwrap());
    sqlx::query(
        "UPDATE core.dm_suppression_policy SET contract_ready=true,contract_verified_at=clock_timestamp(),contract_manifest_sha256=repeat('a',64) WHERE singleton",
    )
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(dm::backfill_batch(pool, 100).await.unwrap(), 1);
    assert_eq!(dm::backfill_batch(pool, 100).await.unwrap(), 0);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1)"
    )
    .bind(raw)
    .fetch_one(pool)
    .await
    .unwrap());
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_none());
    assert_eq!(
        dm::consent_generation(pool, user).await.unwrap().as_deref(),
        Some(second.as_str())
    );
    let stale = "e9d64a02-1b12-45be-9a23-00ff9fd48372";
    let operation = "e9d64a02-1b12-45be-9a23-0ff9fd483730";
    assert!(!dm::confirm_dm_opt_in(pool, user, &first, stale)
        .await
        .unwrap());
    assert!(dm::confirm_dm_opt_in(pool, user, &second, operation)
        .await
        .unwrap());
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_some());
    dm::set_dm_opted_out(pool, user, "dm_optout_button")
        .await
        .unwrap();
    assert!(!dm::confirm_dm_opt_in(pool, user, &second, operation)
        .await
        .unwrap());
    assert!(dm::claim_dm_send(pool, user).await.unwrap().is_none());
    let other = 42420802_u64;
    sqlx::query("INSERT INTO bot.kv_store(ns,k,v) VALUES('solo_lfg_never_ask',$1,'true')")
        .bind(other.to_string())
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(dm::backfill_batch(pool, 100).await.unwrap(), 1);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=$1)"
    )
    .bind(other as i64)
    .fetch_one(pool)
    .await
    .unwrap());
    sqlx::query("DELETE FROM core.dm_suppression")
        .execute(pool)
        .await
        .unwrap();
    assert!(dm::claim_dm_send(pool, other).await.unwrap().is_none());
    assert!(dm::consent_generation(pool, other).await.unwrap().is_none());
}

#[tokio::test]
#[ignore = "requires private migrated CENTRAL_TEST_DSN"]
async fn bot_role_registers_suppression_keys_and_lookup_answers() {
    let db = test_pool().await.unwrap();
    let pool = db.pool();
    let role_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock')")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(role_exists, "deadlock role must exist in the test cluster");
    sqlx::query("GRANT USAGE ON SCHEMA core TO deadlock")
        .execute(pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL ROLE deadlock")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_register_keys(1,ARRAY[1])")
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    );
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_register_keys(1,ARRAY[1])")
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT core.dm_suppression_register_keys(2,ARRAY[1])")
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT core.dm_suppression_lookup(42,ARRAY[1],ARRAY[decode(repeat('ab',32),'hex')])"
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap());
    tx.commit().await.unwrap();
}
