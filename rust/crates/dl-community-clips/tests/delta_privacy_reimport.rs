#![allow(clippy::unwrap_used)]
//! Disposable central DB: exact purpose, generation, replay and retirement.
use dl_community_clips::{
    contract::{CreatorId, Credit, Snowflake},
    rights::{attestation::RightsAttestation, evidence, Actor},
    submission::intent::{self, reimport, Input, Source},
};
use uuid::Uuid;

fn actor(guild: &str, member: bool) -> Actor {
    Actor {
        guild_id: Snowflake::try_from(guild.to_owned()).unwrap(),
        actor_id: CreatorId::try_from("discord:43".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("43".to_owned()).unwrap()),
        creator_id: None,
        roles: vec![],
        member,
        dashboard_read: false,
        auto_eligible: false,
    }
}

#[tokio::test]
#[ignore = "requires disposable migrated central fixture"]
async fn prospective_reimport_generation_consent_and_revocation() {
    evidence::initialize(
        &format!("1;1:{}", "12".repeat(32)),
        &format!("1;1:{}", "34".repeat(32)),
    )
    .unwrap();
    intent::initialize(&format!("1;1:{}", "56".repeat(32))).unwrap();

    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    for guild in ["123", "456"] {
        sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES($1,'90',true)").bind(guild).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.license_versions VALUES($1,'fixture','synthetic fixture',sha256(convert_to('synthetic fixture','UTF8')),now())").bind(guild).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload) VALUES($1,1,now(),true,1024,600,true)").bind(guild).execute(pool).await.unwrap();
    }
    let a = actor("123", true);
    let cfg = intent::configuration(pool, &a).await.unwrap();
    let input = Input {
        source: Source::Upload {
            bytes: 16,
            sha256: "a".repeat(64),
        },
        credit: Credit {
            name: "fixture".into(),
            platform: "discord".into(),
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
    };
    let old = Uuid::new_v4();
    intent::begin(pool, &a, old, input.clone()).await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('discord:43')")
        .execute(pool)
        .await
        .unwrap();
    assert!(reimport::offer(pool, &a).await.unwrap().is_none());
    assert!(intent::begin(pool, &a, Uuid::new_v4(), input.clone())
        .await
        .is_err());
    assert!(sqlx::query("UPDATE community_clips.submission_intent_policies SET allow_reimport_upload=true WHERE guild_id='123' AND revision=1").execute(pool).await.is_err());
    sqlx::query("UPDATE community_clips.submission_intent_policies SET active=false WHERE guild_id='123' AND revision=1").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_reimport_upload) VALUES('123',2,now(),true,1024,600,true,true)").execute(pool).await.unwrap();
    let offer = reimport::offer(pool, &a).await.unwrap().unwrap();
    let consent = Uuid::new_v4();
    assert!(
        reimport::confirm(pool, &actor("123", false), consent, &offer, true)
            .await
            .is_err()
    );
    assert!(
        reimport::confirm(pool, &actor("456", true), consent, &offer, true)
            .await
            .is_err()
    );
    assert!(reimport::confirm(pool, &a, consent, &offer, false)
        .await
        .is_err());
    let mut wrong = offer.clone();
    wrong.wording_hash = "b".repeat(64);
    assert!(reimport::confirm(pool, &a, consent, &wrong, true)
        .await
        .is_err());
    assert!(
        intent::begin_reimport(pool, &a, Uuid::new_v4(), input.clone(), offer.generation)
            .await
            .is_err()
    );
    // The canonical positive authority cannot commit without its sealed
    // source event. This integration test executable owns its capture key.
    assert!(reimport::confirm(pool, &a, consent, &offer, true)
        .await
        .is_err());
    assert!(!reimport::state(pool, &a).await.unwrap().unwrap().1);
    dl_community_clips::rights::restore::scout_journal::initialize_capture(
        &format!("1;1:{}", "78".repeat(32)),
        1,
    )
    .unwrap();
    reimport::confirm(pool, &a, consent, &offer, true)
        .await
        .unwrap();
    reimport::confirm(pool, &a, consent, &offer, true)
        .await
        .unwrap();
    assert!(reimport::confirm(pool, &a, Uuid::new_v4(), &offer, true)
        .await
        .is_err());
    assert!(
        intent::begin_reimport(pool, &a, old, input.clone(), offer.generation)
            .await
            .is_err()
    );
    let op = Uuid::new_v4();
    intent::begin_reimport(pool, &a, op, input.clone(), offer.generation)
        .await
        .unwrap();
    intent::require_session_scope(pool, &a, op, Some(offer.generation))
        .await
        .unwrap();
    assert!(intent::require_session_scope(pool, &a, op, None)
        .await
        .is_err());
    assert!(
        intent::require_session_scope(pool, &a, op, Some(Uuid::new_v4()))
            .await
            .is_err()
    );
    let mut provider = input.clone();
    provider.source = Source::Twitch {
        source_id: "fixture".into(),
        canonical_uri: "https://clips.twitch.tv/fixture".into(),
    };
    assert!(
        intent::begin_reimport(pool, &a, Uuid::new_v4(), provider, offer.generation)
            .await
            .is_err()
    );
    let revoke = Uuid::new_v4();
    reimport::revoke(pool, &actor("123", false), offer.generation, revoke)
        .await
        .unwrap();
    reimport::revoke(pool, &actor("123", false), offer.generation, revoke)
        .await
        .unwrap();
    assert!(intent::status(pool, &a, op).await.is_err());
    let captured:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_journal_outbox WHERE domain='reimport_upload' AND tenant='123' AND operation_id IN ($1,$2) AND sealed_payload IS NOT NULL")
       .bind(consent).bind(revoke).fetch_one(pool).await.unwrap();
    assert_eq!(
        captured, 2,
        "exact consent and revoke retries must not append duplicate events"
    );
    let scrubbed:bool=sqlx::query_scalar("SELECT actor_id IS NULL AND creator_id IS NULL AND input IS NULL AND cancelled_at IS NOT NULL FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1").bind(op).fetch_one(pool).await.unwrap();
    assert!(scrubbed);
    let next = reimport::offer(pool, &a).await.unwrap().unwrap();
    assert_ne!(next.generation, offer.generation);
    assert!(reimport::confirm(pool, &a, consent, &offer, true)
        .await
        .is_err());
    reimport::confirm(pool, &a, Uuid::new_v4(), &next, true)
        .await
        .unwrap();
    assert!(
        intent::begin_reimport(pool, &a, op, input.clone(), next.generation)
            .await
            .is_err()
    );
    let new_op = Uuid::new_v4();
    intent::begin_reimport(pool, &a, new_op, input.clone(), next.generation)
        .await
        .unwrap();
    reimport::revoke(pool, &actor("123", false), offer.generation, revoke)
        .await
        .unwrap();
    assert!(intent::status(pool, &a, new_op).await.is_ok());
    sqlx::query("SELECT community_clips.erase_identity('discord:43')")
        .execute(pool)
        .await
        .unwrap();
    assert!(intent::status(pool, &a, new_op).await.is_err());
    let scrubbed:bool=sqlx::query_scalar("SELECT actor_id IS NULL AND creator_id IS NULL AND input IS NULL AND cancelled_at IS NOT NULL FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1")
        .bind(new_op).fetch_one(pool).await.unwrap();
    assert!(
        scrubbed,
        "repeat erasure must cancel and scrub the new pending intent"
    );
    assert!(sqlx::query("DELETE FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:43')").execute(pool).await.is_err());
    assert!(
        sqlx::query("TRUNCATE community_clips.reimport_consent_receipts")
            .execute(pool)
            .await
            .is_err()
    );
    assert!(reimport::confirm(pool, &a, Uuid::new_v4(), &next, true)
        .await
        .is_err());
    let tombstone:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:43'))").fetch_one(pool).await.unwrap();
    // A verified restore must use a fresh canonical restore_id; old positive
    // purpose evidence and all earlier intents stay unusable in that epoch.
    let third = reimport::offer(pool, &a).await.unwrap().unwrap();
    reimport::confirm(pool, &a, Uuid::new_v4(), &third, true)
        .await
        .unwrap();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=true,restore_id=gen_random_uuid(),revision=revision+1,verified_at=NULL WHERE singleton").execute(pool).await.unwrap();
    assert!(reimport::offer(pool, &a).await.unwrap().is_none());
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    let restored = reimport::offer(pool, &a).await.unwrap().unwrap();
    assert_ne!(restored.generation, third.generation);
    assert!(reimport::confirm(pool, &a, Uuid::new_v4(), &third, true)
        .await
        .is_err());
    assert_eq!(reimport::state(pool, &a).await.unwrap().unwrap().1, false);
    reimport::confirm(pool, &a, Uuid::new_v4(), &restored, true)
        .await
        .unwrap();
    assert!(tombstone);
    // Two different operations competing for the same current consent:
    // only one can create the immutable receipt. Replay of its exact ID is
    // accepted, but neither a different actor nor another tenant inherits it.
    reimport::revoke(pool, &a, restored.generation, Uuid::new_v4())
        .await
        .unwrap();
    let race_offer = reimport::offer(pool, &a).await.unwrap().unwrap();
    let c1 = Uuid::new_v4();
    let c2 = Uuid::new_v4();
    let (r1, r2) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(
            reimport::confirm(pool, &a, c1, &race_offer, true),
            reimport::confirm(pool, &a, c2, &race_offer, true)
        )
    })
    .await
    .unwrap();
    assert_ne!(
        r1.is_ok(),
        r2.is_ok(),
        "exactly one competing consent must commit"
    );
    let winner = if r1.is_ok() { c1 } else { c2 };
    reimport::confirm(pool, &a, winner, &race_offer, true)
        .await
        .unwrap();
    let mut other = a.clone();
    other.discord_user_id = Some(Snowflake::try_from("44".to_owned()).unwrap());
    other.actor_id = CreatorId::try_from("discord:44".to_owned()).unwrap();
    assert!(reimport::confirm(pool, &other, winner, &race_offer, true)
        .await
        .is_err());
    assert!(intent::begin_reimport(
        pool,
        &other,
        Uuid::new_v4(),
        input.clone(),
        race_offer.generation
    )
    .await
    .is_err());
    let operation = Uuid::new_v4();
    let (started, revoked) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(
            intent::begin_reimport(pool, &a, operation, input.clone(), race_offer.generation),
            reimport::revoke(pool, &a, race_offer.generation, Uuid::new_v4())
        )
    })
    .await
    .unwrap();
    revoked.unwrap();
    assert!(intent::status(pool, &a, operation).await.is_err());
    let retired:Option<bool>=sqlx::query_scalar("SELECT cancelled_at IS NOT NULL AND actor_id IS NULL AND creator_id IS NULL AND input IS NULL AND consumed_at IS NULL FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1")
        .bind(operation).fetch_optional(pool).await.unwrap();
    assert_eq!(retired, if started.is_ok() { Some(true) } else { None });

    // An upload binding may win the race before erasure, but it can never
    // remain usable after erasure commits. A previous receipt cannot grant
    // access even if a new consent is later obtained.
    let upload_offer = reimport::offer(pool, &a).await.unwrap().unwrap();
    reimport::confirm(pool, &a, Uuid::new_v4(), &upload_offer, true)
        .await
        .unwrap();
    let upload_op = Uuid::new_v4();
    intent::begin_reimport(pool, &a, upload_op, input.clone(), upload_offer.generation)
        .await
        .unwrap();
    let upload = Uuid::new_v4();
    let (_bound, erased) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(
            intent::bind_upload(pool, &a, upload_op, upload),
            sqlx::query("SELECT community_clips.erase_identity('discord:43')").execute(pool)
        )
    })
    .await
    .unwrap();
    erased.unwrap();
    assert!(intent::status(pool, &a, upload_op).await.is_err());
    let next_offer = reimport::offer(pool, &a).await.unwrap().unwrap();
    assert_ne!(next_offer.generation, upload_offer.generation);
    reimport::confirm(pool, &a, Uuid::new_v4(), &next_offer, true)
        .await
        .unwrap();
    assert!(intent::bind_upload(pool, &a, upload_op, upload)
        .await
        .is_err());
    assert!(
        intent::begin_reimport(pool, &a, upload_op, input.clone(), next_offer.generation)
            .await
            .is_err()
    );
    assert!(intent::status(pool, &a, old).await.is_err());

    // A fully rolled back erasure must not invalidate a current consent or
    // leave a partially rotated tenant generation.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('discord:43')")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(reimport::state_locked(&mut tx, &a)
        .await
        .unwrap()
        .is_some_and(|(o, ready)| o.generation != next_offer.generation && !ready));
    tx.rollback().await.unwrap();
    assert_eq!(
        reimport::state(pool, &a).await.unwrap(),
        Some((next_offer, true))
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(reimport::state_locked(&mut tx, &actor("123", false))
        .await
        .is_err());
    tx.rollback().await.unwrap();

    let restore:Uuid=sqlx::query_scalar("UPDATE community_clips.privacy_restore_fence SET blocked=true,restore_id=gen_random_uuid(),revision=revision+1,verified_at=NULL WHERE singleton RETURNING restore_id").fetch_one(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.privacy_restore_requirements(restore_id,stream,backup_id,start_sequence,start_tail,end_sequence,end_tail,coverage_manifest_sha256)
      VALUES($1,'central',$2,0,decode(repeat('00',32),'hex'),0,decode(repeat('00',32),'hex'),decode(repeat('ab',32),'hex'))").bind(restore).bind(Uuid::new_v4()).execute(pool).await.unwrap();
    assert!(sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp() WHERE singleton").execute(pool).await.is_err());
    assert!(reimport::offer(pool, &a).await.unwrap().is_none());
    let mut tx = pool.begin().await.unwrap();
    assert!(reimport::state_locked(&mut tx, &a).await.unwrap().is_none());
    tx.rollback().await.unwrap();
    let mut creator = a.clone();
    creator.creator_id = Some(CreatorId::try_from("twitch:43".to_owned()).unwrap());
    assert!(matches!(
        dl_community_clips::central::Central::new(pool.clone())
            .self_community(&creator)
            .await,
        Err(dl_community_clips::contract::Error::Forbidden)
    ));
    assert!(matches!(
        evidence::export_subject(pool, "discord:43").await,
        Err(dl_community_clips::contract::Error::Forbidden)
    ));
    // Historical consumer can preserve the original evidence in this
    // blocked epoch; it cannot grant a fresh upload permission.
    use dl_community_clips::rights::restore::{
        scout_journal::{DomainEvent, SealingKeys},
        Entry, Kind, Stream,
    };
    let sealing = SealingKeys::new(1, vec![(1, [0x78; 32])]).unwrap();
    let rows:Vec<(i64,Uuid,String,i32,Vec<u8>)>=sqlx::query_as("SELECT sequence,event_id,kind,journal_key_version,sealed_payload FROM community_clips.privacy_journal_outbox WHERE domain='reimport_upload' AND tenant='123' ORDER BY sequence")
        .fetch_all(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    for (sequence, event_id, kind, key_version, sealed_payload) in rows {
        let entry = Entry {
            sequence,
            event_id,
            stream: Stream::Central,
            kind: match kind.as_str() {
                "consent" => Kind::Consent,
                "revoke" => Kind::Revoke,
                _ => panic!("unexpected recovery kind"),
            },
            tenant: "123".into(),
            previous: [0; 32],
            key_version,
            sealed_payload,
            tag: [0; 32],
        };
        let event = sealing.open(&entry).unwrap();
        assert!(matches!(
            &event,
            DomainEvent::ReimportConsent { .. } | DomainEvent::ReimportRevoke { .. }
        ));
        reimport::replay_historical(&mut tx, &event).await.unwrap();
        reimport::replay_historical(&mut tx, &event).await.unwrap();
        let mut wrong = entry.clone();
        wrong.tenant = "456".into();
        assert!(sealing.open(&wrong).is_err());
    }
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
}
