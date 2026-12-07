#![allow(clippy::unwrap_used)]
use dl_community_clips::{contract::Error, submission::link_queue as queue};
use sqlx::PgPool;
use uuid::Uuid;

async fn intent(pool: &PgPool, op: Uuid, input: &str, ttl: i64) {
    sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,
       actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input)
       VALUES('123',$1,1,floor(extract(epoch FROM clock_timestamp()))::bigint+$2,1,repeat('a',64),1,repeat('b',64),
       repeat('c',64),'discord:42','discord:42',$3::jsonb)")
        .bind(op)
        .bind(ttl)
        .bind(input)
        .execute(pool)
        .await
        .unwrap();
}

fn link(id: &str) -> String {
    format!(
        r#"{{"source":{{"kind":"link","provider":"twitch","source_id":"{id}","canonical_uri":"https://clips.twitch.tv/{id}"}}}}"#
    )
}

async fn row(pool: &PgPool, op: Uuid) -> (String, i32, Option<String>) {
    sqlx::query_as("SELECT state,attempts,failure_code FROM community_clips.link_imports WHERE guild_id='123' AND operation_id=$1")
        .bind(op)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn due(pool: &PgPool, op: Uuid) {
    sqlx::query("UPDATE community_clips.link_imports SET next_attempt_at=clock_timestamp() WHERE guild_id='123' AND operation_id=$1")
        .bind(op)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn link_queue_leases_settles_retries_and_expires() {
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
    assert!(sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link)
      VALUES('456',1,1024,600,false,true)").execute(pool).await.is_err());
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link)
      VALUES('123',1,4096,600,true,true)").execute(pool).await.unwrap();
    let (a, b, plain, stale) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    intent(pool, a, &link("A"), 600).await;
    intent(pool, b, &link("B"), 600).await;
    intent(pool, plain, "{}", 600).await;
    intent(pool, stale, &link("S"), -60).await;
    for op in [a, b, plain, stale] {
        assert_eq!(queue::ensure(pool, "123", op).await.unwrap(), None);
    }
    assert_eq!(queue::ensure(pool, "123", a).await.unwrap(), None);

    let (one, two) = tokio::join!(queue::claim(pool, "123"), queue::claim(pool, "123"));
    let (one, two) = (one.unwrap().unwrap(), two.unwrap().unwrap());
    assert_ne!(one.operation_id, two.operation_id);
    assert_ne!(one.lease_token, two.lease_token);
    let mut ops = [one.operation_id, two.operation_id];
    ops.sort();
    let mut want = [a, b];
    want.sort();
    assert_eq!(ops, want);
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(
        row(pool, stale).await,
        ("failed".into(), 0, Some("expired".into()))
    );
    assert_eq!(row(pool, plain).await.0, "pending");

    let (ja, jb) = if one.operation_id == a {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(ja.provider, "twitch");
    assert_eq!(ja.url, "https://clips.twitch.tv/A");
    assert_eq!(ja.max_upload_bytes, 4096);
    assert_eq!(
        queue::leased_actor(pool, "123", a, &ja.lease_token)
            .await
            .unwrap(),
        "discord:42"
    );
    assert!(matches!(
        queue::leased_actor(pool, "123", a, &jb.lease_token).await,
        Err(Error::Forbidden)
    ));
    assert!(matches!(queue::lease_hash("short"), Err(Error::Forbidden)));
    assert!(matches!(
        queue::settle(pool, "123", a, &jb.lease_token, None).await,
        Err(Error::Forbidden)
    ));
    queue::settle(pool, "123", a, &ja.lease_token, None)
        .await
        .unwrap();
    assert_eq!(row(pool, a).await, ("delivered".into(), 1, None));
    assert!(matches!(
        queue::settle(pool, "123", a, &ja.lease_token, None).await,
        Err(Error::Forbidden)
    ));

    assert!(matches!(
        queue::report(pool, "123", b, &jb.lease_token, "bogus").await,
        Err(Error::Invalid)
    ));
    queue::report(pool, "123", b, &jb.lease_token, "download_failed")
        .await
        .unwrap();
    assert_eq!(row(pool, b).await, ("pending".into(), 1, None));
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    for attempt in 2..=3 {
        due(pool, b).await;
        let job = queue::claim(pool, "123").await.unwrap().unwrap();
        assert_eq!(job.operation_id, b);
        assert_eq!(row(pool, b).await, ("leased".into(), attempt, None));
        queue::retry(pool, "123", b, &job.lease_token)
            .await
            .unwrap();
    }
    assert_eq!(
        row(pool, b).await,
        ("failed".into(), 3, Some("download_failed".into()))
    );
    due(pool, b).await;
    assert!(queue::claim(pool, "123").await.unwrap().is_none());

    let c = Uuid::new_v4();
    intent(pool, c, &link("C"), 600).await;
    queue::ensure(pool, "123", c).await.unwrap();
    let job = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(job.operation_id, c);
    queue::report(pool, "123", c, &job.lease_token, "too_long")
        .await
        .unwrap();
    assert_eq!(
        queue::ensure(pool, "123", c).await.unwrap(),
        Some("too_long".into())
    );

    let d = Uuid::new_v4();
    intent(pool, d, &link("D"), 600).await;
    queue::ensure(pool, "123", d).await.unwrap();
    let lost = queue::claim(pool, "123").await.unwrap().unwrap();
    sqlx::query("UPDATE community_clips.link_imports SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND operation_id=$1")
        .bind(d)
        .execute(pool)
        .await
        .unwrap();
    let again = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(again.operation_id, d);
    assert!(matches!(
        queue::settle(pool, "123", d, &lost.lease_token, None).await,
        Err(Error::Forbidden)
    ));
    assert_eq!(row(pool, d).await, ("leased".into(), 2, None));
    sqlx::query("UPDATE community_clips.link_imports SET attempts=3,lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND operation_id=$1")
        .bind(d)
        .execute(pool)
        .await
        .unwrap();
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(
        row(pool, d).await,
        ("failed".into(), 3, Some("download_failed".into()))
    );
    assert!(queue::claim(pool, "456").await.unwrap().is_none());
}
