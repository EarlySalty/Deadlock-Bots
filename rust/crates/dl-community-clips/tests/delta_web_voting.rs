#![allow(clippy::unwrap_used)]
//! Isolated DB voting state-machine test. Synthetic confirmation is inserted
//! only by the disposable DB owner; real Publisher observation is a separate E2E.
use dl_community_clips::{
    central::Central,
    contract::*,
    rights::{attestation::RightsAttestation, Actor},
    store::{
        delta_web_voting::{self as vote, VoterKeys},
        Store,
    },
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
fn actor(g: &str, id: &str) -> Actor {
    Actor {
        guild_id: Snowflake::try_from(g.to_owned()).unwrap(),
        actor_id: CreatorId::try_from(format!("discord:{id}")).unwrap(),
        discord_user_id: Some(Snowflake::try_from(id.to_owned()).unwrap()),
        creator_id: None,
        member: true,
        roles: vec![],
        dashboard_read: false,
        auto_eligible: false,
    }
}
async fn fixture(pool: &PgPool) -> (Uuid, Uuid, Uuid, [Uuid; 2]) {
    dl_community_clips::rights::evidence::initialize(
        &format!("1;1:{}", "31".repeat(32)),
        &format!("1;1:{}", "42".repeat(32)),
    )
    .unwrap();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true),('456','99',true)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions VALUES('123','fixture-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),now())").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture-v1' WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query(
        "SELECT community_clips.observe_eligibility('123','twitch:123',true,clock_timestamp())",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut owner = actor("123", "42");
    owner.creator_id = Some(CreatorId::try_from("twitch:123".to_owned()).unwrap());
    let wording_hash:String=sqlx::query_scalar("SELECT encode(wording_hash,'hex') FROM community_clips.license_versions WHERE guild_id='123'").fetch_one(pool).await.unwrap();
    let grant = Central::new(pool.clone())
        .grant_attested(
            &owner,
            GrantCommand {
                mode: Mode::Manual,
                license_version: "fixture-v1".into(),
                history_from: None,
                accept: true,
            },
            "fixture-vote-grant",
            &RightsAttestation {
                license_version: "fixture-v1".into(),
                policy_revision: 1,
                wording_hash,
                adult_confirmed: true,
                rights_confirmed: true,
                third_party_cleared: true,
                music_cleared: true,
                scope_confirmed: true,
            },
        )
        .await
        .unwrap();
    let grant: Uuid = serde_json::from_value(grant["grant_id"].clone()).unwrap();
    let clips = [Uuid::new_v4(), Uuid::new_v4()];
    let project = Uuid::new_v4();
    let publication = Uuid::new_v4();
    let upload = Uuid::new_v4();
    let event = Uuid::new_v4();
    let announce = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','published')").bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,1,'final_video','fixture',repeat('a',64),1)").bind(upload).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,video_id,public_url,privacy,idempotency_key,lease_generation) VALUES('123',$1,$2,repeat('a',64),'fixture','public','fixtureABC1','https://example.invalid/fixture','public','fixture-vote',1)").bind(publication).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility,content_identity) VALUES('123',$1,1,$2,'{}','{}','public',decode(repeat('01',32),'hex'))").bind(publication).bind(upload).execute(pool).await.unwrap();
    for (i, clip) in clips.iter().enumerate() {
        let src = format!("fixture-vote-{i}");
        sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,created_at,title,game_id,width,height) VALUES('123','twitch',$1,'123',now(),'fixture','2132205352',1920,1080)").bind(&src).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch',$2,$3,'{}','active','selected','ready')").bind(clip).bind(&src).bind(grant).execute(pool).await.unwrap();
        sqlx::query(
            "INSERT INTO community_clips.publication_items VALUES('123',$1,$2,$3,$4,'{}',1)",
        )
        .bind(publication)
        .bind(clip)
        .bind(grant)
        .bind((i + 1) as i32)
        .execute(pool)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO community_clips.publication_public_confirmations(guild_id,publication_id,event_id,observation_id,video_id,generation,content_identity,public_at) VALUES('123',$1,$2,$3,'fixtureABC1',1,decode(repeat('01',32),'hex'),clock_timestamp())").bind(publication).bind(event).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.web_vote_policies VALUES('123',1,2,3600,'current_member','shared_rank',clock_timestamp())").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload,lease_generation,lease_until) VALUES('123',$1,'fixture','discord.announce',$2,1,clock_timestamp()+interval '1 hour')").bind(announce).bind(json!({"publication_id":publication,"public_url":"https://example.invalid/fixture"})).execute(pool).await.unwrap();
    (publication, event, announce, clips)
}
#[tokio::test]
#[ignore = "requires isolated central DB wrapper"]
async fn confirmed_vote_pins_policy_and_serializes_ballots_and_erasure() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    let (publication, event, announce, clips) = fixture(pool).await;
    let store = Store::new(pool.clone());
    let owner = actor("123", "42");
    let keys = VoterKeys::new(1, [(1, [7; 32])].into_iter().collect()).unwrap();
    assert!(
        vote::open_from_confirmation(&store, &owner, publication, event, 1, 1, 1)
            .await
            .is_err()
    );
    sqlx::query("INSERT INTO community_clips.web_vote_cutovers VALUES('123',1,clock_timestamp(),repeat('a',40),repeat('b',64))").execute(pool).await.unwrap();
    assert!(
        vote::announcement_mode(&store, &owner.guild_id, announce, 0, Some(&keys), true)
            .await
            .is_err()
    );
    assert!(
        vote::announcement_mode(&store, &owner.guild_id, announce, 1, Some(&keys), false)
            .await
            .is_err()
    );
    assert!(
        vote::announcement_mode(&store, &owner.guild_id, announce, 1, Some(&keys), true)
            .await
            .unwrap()
    );
    assert!(
        vote::announcement_mode(&store, &owner.guild_id, announce, 1, Some(&keys), true)
            .await
            .unwrap()
    );
    let contest = vote::open_from_confirmation(&store, &owner, publication, event, 1, 1, 1)
        .await
        .unwrap();
    assert!(
        vote::open_from_confirmation(&store, &owner, publication, Uuid::new_v4(), 1, 1, 1)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM community_clips.web_vote_contests")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let mut voter = actor("123", "43");
    let op1 = Uuid::new_v4();
    let op2 = Uuid::new_v4();
    assert!(vote::view(&store, &actor("456", "43"), contest)
        .await
        .is_err());
    voter.member = false;
    assert!(
        vote::cast(&store, &keys, &voter, contest, op1, 0, vec![clips[0]])
            .await
            .is_err()
    );
    voter.member = true;
    let (one, two) = tokio::join!(
        vote::cast(&store, &keys, &voter, contest, op1, 0, vec![clips[0]]),
        vote::cast(&store, &keys, &voter, contest, op2, 0, vec![clips[1]])
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let (op, clip) = if one.is_ok() {
        (op1, clips[0])
    } else {
        (op2, clips[1])
    };
    vote::cast(&store, &keys, &voter, contest, op, 0, vec![clip])
        .await
        .unwrap();
    assert!(
        vote::cast(&store, &keys, &voter, contest, op, 0, vec![Uuid::new_v4()])
            .await
            .is_err()
    );
    assert!(vote::finalize(&store, &owner, contest, 0).await.is_err());
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(community_clips.subject_hash('discord:43'))").execute(&mut *tx).await.unwrap();
    assert_eq!(
        keys.erase_ballots(&mut tx, "123", "discord:43")
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    assert!(
        vote::cast(&store, &keys, &voter, contest, op, 0, vec![clip])
            .await
            .is_err()
    );
    assert!(vote::view(&store, &voter, contest).await.is_err());
    vote::cancel(&store, &owner, contest, 0).await.unwrap();
    vote::cancel(&store, &owner, contest, 0).await.unwrap();
    assert!(vote::finalize(&store, &owner, contest, 1).await.is_err());
}
