#![allow(clippy::unwrap_used)]
use dl_community_clips::rights::{attestation::RightsAttestation, evidence};
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires disposable migrated central fixture"]
async fn distinct_actor_creator_minimization_respects_policy_holds_and_acks() {
    evidence::initialize(
        &format!("1;1:{}", "12".repeat(32)),
        &format!("1;1:{}", "34".repeat(32)),
    )
    .unwrap();
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp()").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','90',true)").execute(pool).await.unwrap();
    let wording_hash:String=sqlx::query_scalar("INSERT INTO community_clips.license_versions(guild_id,version,wording,wording_hash,approved_at) VALUES('123','fixture','synthetic legal fixture',sha256(convert_to('synthetic legal fixture','UTF8')),clock_timestamp()) RETURNING encode(wording_hash,'hex')").fetch_one(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) VALUES('123','fixture',1,decode($1,'hex'),clock_timestamp(),true)").bind(&wording_hash).execute(pool).await.unwrap();
    let event = Uuid::new_v4();
    let grant = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id) VALUES('123',$1,$2,'grant','discord:43','discord:42','manual','fixture',clock_timestamp(),1,'synthetic','fixture-source')").bind(event).bind(grant).execute(&mut *tx).await.unwrap();
    RightsAttestation {
        license_version: "fixture".into(),
        policy_revision: 1,
        wording_hash,
        adult_confirmed: true,
        rights_confirmed: true,
        third_party_cleared: true,
        music_cleared: true,
        scope_confirmed: true,
    }
    .record(&mut tx, "123", event, &[0; 32])
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('discord:42')")
        .execute(&mut *tx)
        .await
        .unwrap();
    evidence::mark_erased(&mut tx, "discord:42").await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 20).await.unwrap(), 0);
    sqlx::query("INSERT INTO community_clips.grant_minimization_policies(guild_id,role,revision,approved_at,evidence_sha256,active) VALUES('123','actor',1,clock_timestamp(),repeat('a',64),true),('123','creator',1,clock_timestamp(),repeat('b',64),true)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.retention_holds(guild_id,object_kind,object_ref,revision,reason_code,approved_at,review_at,expires_at) VALUES('123','actor_evidence',$1,1,'legal_claim',clock_timestamp(),clock_timestamp()+interval '1 day',clock_timestamp()+interval '2 days')").bind(event.to_string()).execute(pool).await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 20).await.unwrap(), 0);
    sqlx::query("DELETE FROM community_clips.retention_holds WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 20).await.unwrap(), 1);
    let pair:(String,String)=sqlx::query_as("SELECT actor_id,creator_id FROM community_clips.grant_events WHERE guild_id='123' AND event_id=$1").bind(event).fetch_one(pool).await.unwrap();
    assert_eq!(pair, (format!("erased:actor:{event}"), "discord:43".into()));
    let status: String = sqlx::query_scalar(
        "SELECT status FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1",
    )
    .bind(grant)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(status, "active");
    let mut tx = pool.begin().await.unwrap();
    evidence::verify_event(&mut tx, "123", event).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 20).await.unwrap(), 0);
    assert!(sqlx::query("UPDATE community_clips.grant_events SET actor_id='discord:42' WHERE guild_id='123' AND event_id=$1").bind(event).execute(pool).await.is_err());
    assert!(sqlx::query("UPDATE community_clips.grant_events SET idempotency_key='tamper' WHERE guild_id='123' AND event_id=$1").bind(event).execute(pool).await.is_err());
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('discord:43')")
        .execute(&mut *tx)
        .await
        .unwrap();
    evidence::mark_erased(&mut tx, "discord:43").await.unwrap();
    tx.commit().await.unwrap();
    // Any safety revoke may have been emitted without current evidence.
    evidence::backfill_batch(pool, 100).await.unwrap();
    // Pending publisher / Twitch deletion receipts must block minimization.
    // For this synthetic Discord-only grant, insert a pending receipt.
    sqlx::query("INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,subject_id) VALUES('123','twitch',community_clips.subject_hash('discord:43'),'discord:43')").execute(pool).await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 20).await.unwrap(), 0);
    sqlx::query("UPDATE community_clips.privacy_deliveries SET acked_at=clock_timestamp(),subject_id=NULL WHERE guild_id='123' AND consumer='twitch'").execute(pool).await.unwrap();
    assert!(evidence::minimize_erased_batch(pool, 20).await.unwrap() >= 1);
    let creator: String = sqlx::query_scalar(
        "SELECT creator_id FROM community_clips.grant_events WHERE guild_id='123' AND event_id=$1",
    )
    .bind(event)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(creator, format!("erased:creator:{event}"));
    let mut tx = pool.begin().await.unwrap();
    evidence::verify_event(&mut tx, "123", event).await.unwrap();
    tx.commit().await.unwrap();
}
