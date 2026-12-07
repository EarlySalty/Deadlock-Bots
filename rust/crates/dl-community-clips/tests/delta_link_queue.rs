#![allow(clippy::unwrap_used)]
use dl_community_clips::{
    contract::{CreatorId, Credit, Error, Snowflake},
    rights::{attestation::RightsAttestation, evidence, Actor},
    submission::{
        intent::{self, Input},
        link_queue as queue,
    },
};
use sqlx::PgPool;
use uuid::Uuid;

fn actor(guild: &str, user: &str) -> Actor {
    Actor {
        guild_id: Snowflake::try_from(guild.to_owned()).unwrap(),
        actor_id: CreatorId::try_from(format!("discord:{user}")).unwrap(),
        discord_user_id: Some(Snowflake::try_from(user.to_owned()).unwrap()),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    }
}

async fn input(pool: &PgPool, a: &Actor, id: &str) -> Input {
    let cfg = intent::configuration(pool, a).await.unwrap();
    Input {
        source: intent::link_source("twitch", id).unwrap(),
        credit: Credit::Named {
            name: "fixture".into(),
            platform: "twitch".into(),
            profile_url: None,
        },
        attestation: RightsAttestation {
            license_version: cfg.license_version,
            policy_revision: cfg.license_policy_revision,
            wording_hash: cfg.wording_hash,
            adult_confirmed: true,
            rights_confirmed: true,
            third_party_cleared: true,
            music_cleared: true,
            scope_confirmed: true,
        },
    }
}

async fn begin(pool: &PgPool, a: &Actor, id: &str) -> Uuid {
    let op = Uuid::new_v4();
    let i = input(pool, a, id).await;
    intent::begin(pool, a, op, i).await.unwrap();
    op
}

async fn row(pool: &PgPool, guild: &str, op: Uuid) -> (String, i32, Option<String>) {
    sqlx::query_as("SELECT state,attempts,failure_code FROM community_clips.link_imports WHERE guild_id=$1 AND operation_id=$2")
        .bind(guild)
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

async fn fixture(pool: &PgPool) {
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    for guild in ["123", "456"] {
        sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES($1,'90',true)").bind(guild).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.license_versions VALUES($1,'fixture','synthetic fixture',sha256(convert_to('synthetic fixture','UTF8')),now())").bind(guild).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
        assert!(sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link) VALUES($1,1,now(),true,4096,600,false,true)").bind(guild).execute(pool).await.is_err());
        sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link) VALUES($1,1,now(),true,4096,600,true,true)").bind(guild).execute(pool).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn link_queue_leases_settles_retries_and_expires() {
    evidence::initialize(
        &format!("1;1:{}", "12".repeat(32)),
        &format!("1;1:{}", "34".repeat(32)),
    )
    .unwrap();
    intent::initialize(&format!("1;1:{}", "56".repeat(32))).unwrap();
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    fixture(pool).await;
    let m = actor("123", "42");
    let other = actor("456", "43");

    let foreign = begin(pool, &other, "Z").await;
    let a = begin(pool, &m, "A").await;
    let b = begin(pool, &m, "B").await;
    assert_eq!(row(pool, "123", a).await, ("pending".into(), 0, None));
    assert_eq!(queue::failure(pool, "123", a).await.unwrap(), None);
    assert!(matches!(
        queue::failure(pool, "123", foreign).await,
        Err(Error::NotFound)
    ));

    let dup = Uuid::new_v4();
    let i = input(pool, &m, "A").await;
    assert!(matches!(
        intent::begin(pool, &m, dup, i).await,
        Err(Error::DuplicateSource)
    ));
    let orphan: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1)")
        .bind(dup)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!orphan);
    let i = input(pool, &other, "A").await;
    intent::begin(pool, &other, Uuid::new_v4(), i)
        .await
        .unwrap();

    let (one, two) = tokio::join!(queue::claim(pool, "123"), queue::claim(pool, "123"));
    let (one, two) = (one.unwrap().unwrap(), two.unwrap().unwrap());
    assert_ne!(one.operation_id, two.operation_id);
    assert_ne!(one.lease_token, two.lease_token);
    assert!(!format!("{one:?}").contains(&one.lease_token));
    let mut ops = [one.operation_id, two.operation_id];
    ops.sort();
    let mut want = [a, b];
    want.sort();
    assert_eq!(ops, want);
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(row(pool, "456", foreign).await, ("pending".into(), 0, None));

    let (ja, jb) = if one.operation_id == a {
        (one, two)
    } else {
        (two, one)
    };
    assert_eq!(ja.provider, "twitch");
    assert_eq!(ja.url, "https://clips.twitch.tv/A");
    assert_eq!(ja.max_upload_bytes, 4096);
    let lease = queue::leased(pool, "123", a, &ja.lease_token)
        .await
        .unwrap();
    assert_eq!(lease.actor, "discord:42");
    assert_eq!(lease.max_upload_bytes, 4096);
    assert!(matches!(
        queue::leased(pool, "123", a, &jb.lease_token).await,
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
    assert_eq!(row(pool, "123", a).await, ("delivered".into(), 1, None));
    assert!(matches!(
        queue::settle(pool, "123", a, &ja.lease_token, None).await,
        Err(Error::Forbidden)
    ));
    let i = input(pool, &m, "A").await;
    assert!(matches!(
        intent::begin(pool, &m, Uuid::new_v4(), i).await,
        Err(Error::DuplicateSource)
    ));

    assert!(matches!(
        queue::report(pool, "123", b, &jb.lease_token, "bogus").await,
        Err(Error::Invalid)
    ));
    queue::report(pool, "123", b, &jb.lease_token, "download_failed")
        .await
        .unwrap();
    assert_eq!(row(pool, "123", b).await, ("pending".into(), 1, None));
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    for attempt in 2..=3 {
        due(pool, b).await;
        let job = queue::claim(pool, "123").await.unwrap().unwrap();
        assert_eq!(job.operation_id, b);
        assert_eq!(row(pool, "123", b).await, ("leased".into(), attempt, None));
        queue::retry(pool, "123", b, &job.lease_token)
            .await
            .unwrap();
    }
    assert_eq!(
        row(pool, "123", b).await,
        ("failed".into(), 3, Some("download_failed".into()))
    );
    due(pool, b).await;
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    let again = begin(pool, &m, "B").await;
    assert_eq!(row(pool, "123", again).await, ("pending".into(), 0, None));
    let job = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(job.operation_id, again);
    queue::release(pool, "123", again, &job.lease_token)
        .await
        .unwrap();
    assert_eq!(row(pool, "123", again).await, ("pending".into(), 0, None));
    assert!(matches!(
        queue::report(pool, "123", again, &job.lease_token, "download_failed").await,
        Err(Error::Forbidden)
    ));
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    due(pool, again).await;
    let job = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(job.operation_id, again);
    assert_eq!(row(pool, "123", again).await, ("leased".into(), 1, None));
    queue::report(pool, "123", again, &job.lease_token, "too_long")
        .await
        .unwrap();
    assert_eq!(
        queue::failure(pool, "123", again).await.unwrap(),
        Some("too_long".into())
    );

    let d = begin(pool, &m, "D").await;
    let lost = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(lost.operation_id, d);
    sqlx::query("UPDATE community_clips.link_imports SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND operation_id=$1")
        .bind(d)
        .execute(pool)
        .await
        .unwrap();
    let retaken = queue::claim(pool, "123").await.unwrap().unwrap();
    assert_eq!(retaken.operation_id, d);
    assert!(matches!(
        queue::settle(pool, "123", d, &lost.lease_token, None).await,
        Err(Error::Forbidden)
    ));
    assert_eq!(row(pool, "123", d).await, ("leased".into(), 2, None));
    sqlx::query("UPDATE community_clips.link_imports SET attempts=3,lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND operation_id=$1")
        .bind(d)
        .execute(pool)
        .await
        .unwrap();
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(
        row(pool, "123", d).await,
        ("failed".into(), 3, Some("download_failed".into()))
    );

    let opted = actor("123", "44");
    let o = begin(pool, &opted, "O").await;
    sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out) VALUES(44,true)")
        .execute(pool)
        .await
        .unwrap();
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(
        row(pool, "123", o).await,
        ("failed".into(), 0, Some("expired".into()))
    );

    let k = begin(pool, &m, "K").await;
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(row(pool, "123", k).await, ("pending".into(), 0, None));
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE community_clips.submission_intent_policies SET active=false WHERE guild_id='123' AND revision=1").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link) VALUES('123',2,now(),true,4096,600,true,false)").execute(pool).await.unwrap();
    assert!(queue::claim(pool, "123").await.unwrap().is_none());
    assert_eq!(row(pool, "123", k).await, ("pending".into(), 0, None));

    let stale = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,
       actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,actor_id,creator_id,input)
       VALUES('123',$1,1,floor(extract(epoch FROM clock_timestamp()))::bigint-60,1,repeat('a',64),1,repeat('b',64),
       repeat('c',64),'discord:42','discord:42',$2::jsonb)")
        .bind(stale)
        .bind(r#"{"source":{"kind":"link","provider":"twitch","source_id":"S","canonical_uri":"https://clips.twitch.tv/S"}}"#)
        .execute(pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    queue::create(
        &mut conn,
        "123",
        stale,
        "twitch",
        "S",
        "https://clips.twitch.tv/S",
    )
    .await
    .unwrap();
    drop(conn);
    intent::expire_pending(pool, &Snowflake::try_from("123".to_owned()).unwrap(), 50)
        .await
        .unwrap();
    let scrubbed: (Option<String>, Option<String>, String, Option<String>) = sqlx::query_as("SELECT source_id,canonical_uri,state,failure_code FROM community_clips.link_imports WHERE guild_id='123' AND operation_id=$1")
        .bind(stale)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        scrubbed,
        (None, None, "failed".into(), Some("expired".into()))
    );

    let job = queue::claim(pool, "456").await.unwrap().unwrap();
    assert_eq!(job.operation_id, foreign);
}
