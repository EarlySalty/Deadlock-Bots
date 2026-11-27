#![allow(clippy::unwrap_used)]
//! DB-level operation retirement: deliberately uses only synthetic IDs and
//! synthetic bindings. The production adapter's HMAC checks are independent.
use dl_community_clips::{contract::Snowflake, submission::intent};
use sqlx::PgPool;
use uuid::Uuid;

async fn pending(pool: &PgPool, guild: &str, op: Uuid, expired: bool) {
    sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,
       actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input)
       VALUES($1,$2,1,floor(extract(epoch FROM clock_timestamp()))::bigint+$3,1,repeat('a',64),1,repeat('b',64),
       repeat('c',64),'discord:42','twitch:123','{}'::jsonb)")
       .bind(guild).bind(op).bind(if expired {-60_i64}else{600_i64}).execute(pool).await.unwrap();
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper with PRIVACY expand"]
async fn pending_intent_expiry_is_bounded_scrub_and_irreversible() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42'),('456','43')")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id IN ('123','456')",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,max_upload_bytes,intent_ttl_seconds)
      VALUES('123',1,1024,600),('456',1,1024,600)").execute(pool).await.unwrap();
    let one = Uuid::new_v4();
    let two = Uuid::new_v4();
    let fresh = Uuid::new_v4();
    pending(pool, "123", one, true).await;
    pending(pool, "123", two, true).await;
    pending(pool, "123", fresh, false).await;
    // Same operation UUID in another tenant: a global expiry or an
    // UPDATE that joins on operation_id alone must not scrub this row.
    pending(pool, "456", one, true).await;
    let guild = Snowflake::try_from("123".to_owned()).unwrap();
    assert_eq!(intent::expire_pending(pool, &guild, 1).await.unwrap(), 1);
    assert_eq!(intent::expire_pending(pool, &guild, 1).await.unwrap(), 1);
    assert_eq!(intent::expire_pending(pool, &guild, 1).await.unwrap(), 0);
    let retired: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.submission_intents
      WHERE guild_id='123' AND cancelled_at IS NOT NULL AND actor_id IS NULL AND creator_id IS NULL
      AND input IS NULL AND consumed_at IS NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(retired, 2);
    let raw: bool = sqlx::query_scalar(
        "SELECT actor_id='discord:42' AND cancelled_at IS NULL
       FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1",
    )
    .bind(fresh)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(raw);
    let foreign_pending: bool = sqlx::query_scalar(
        "SELECT cancelled_at IS NULL AND actor_id='discord:42'
          AND creator_id='twitch:123' AND input='{}'::jsonb
         FROM community_clips.submission_intents WHERE guild_id='456' AND operation_id=$1",
    )
    .bind(one)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(foreign_pending);
    let other_guild = Snowflake::try_from("456".to_owned()).unwrap();
    assert_eq!(
        intent::expire_pending(pool, &other_guild, 1).await.unwrap(),
        1
    );
    assert_eq!(
        intent::expire_pending(pool, &other_guild, 1).await.unwrap(),
        0
    );
    let foreign_retired: bool = sqlx::query_scalar(
        "SELECT cancelled_at IS NOT NULL AND actor_id IS NULL AND creator_id IS NULL
          AND input IS NULL AND consumed_at IS NULL
         FROM community_clips.submission_intents WHERE guild_id='456' AND operation_id=$1",
    )
    .bind(one)
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(foreign_retired);
    assert!(sqlx::query("UPDATE community_clips.submission_intents SET cancelled_at=NULL,
      actor_id='discord:42',creator_id='twitch:123',input='{}'::jsonb WHERE guild_id='123' AND operation_id=$1")
      .bind(one).execute(pool).await.is_err());
    assert!(sqlx::query(
        "UPDATE community_clips.submission_intents SET expires_epoch=expires_epoch+600
       WHERE guild_id='123' AND operation_id=$1"
    )
    .bind(two)
    .execute(pool)
    .await
    .is_err());
    assert!(sqlx::query(
        "DELETE FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1"
    )
    .bind(one)
    .execute(pool)
    .await
    .is_err());
    assert!(sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input)
      VALUES('123',$1,1,floor(extract(epoch FROM clock_timestamp()))::bigint+600,1,repeat('a',64),1,repeat('b',64),repeat('c',64),'discord:42','twitch:123','{}'::jsonb)")
      .bind(one).execute(pool).await.is_err());
}
