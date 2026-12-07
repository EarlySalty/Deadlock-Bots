#![allow(clippy::unwrap_used)]
use dl_community_clips::{
    contract::{CreatorId, Credit, Error, Snowflake},
    rights::{attestation::RightsAttestation, evidence, Actor},
    submission::{
        self,
        intent::{self, Input},
        CanonicalSubmission, ReviewedAsset, ReviewedSubmission, SourceInput, Submission,
    },
};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

struct Reviewed {
    asset: Uuid,
}

const DIGEST: &str = "ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12ab12";

#[async_trait::async_trait]
impl ReviewedSubmission for Reviewed {
    async fn consume(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        operation: Uuid,
        _creator: &str,
        _attestation: &RightsAttestation,
        _resolved: &CanonicalSubmission,
        grant: Uuid,
        clip: Uuid,
    ) -> Result<ReviewedAsset, Error> {
        sqlx::query("INSERT INTO community_clips.web_media_receipts(guild_id,operation_id,intent_revision,actor_key_version,actor_binding,rights_binding,provenance,provider,scan_policy,source_id,asset_ref,digest,bytes,duration_ms,width,height,expires_epoch,reviewed_at,reviewer_key_version,reviewer_binding,consumed_at,consumed_clip,consumed_grant)
          SELECT guild_id,operation_id,revision,actor_key_version,actor_binding,rights_binding,repeat('e',64),'upload','reputation_required',$3::text,$3,$4,2048,30000,1920,1080,expires_epoch,clock_timestamp(),1,repeat('d',64),clock_timestamp(),$5,$6
          FROM community_clips.submission_intents WHERE guild_id=$1 AND operation_id=$2")
            .bind(actor.guild_id.as_str())
            .bind(operation)
            .bind(self.asset)
            .bind(DIGEST)
            .bind(clip)
            .bind(grant)
            .execute(&mut **tx)
            .await
            .unwrap();
        Ok(ReviewedAsset {
            asset: self.asset,
            digest: DIGEST.into(),
            bytes: 2048,
            width: 1920,
            height: 1080,
            duration_ms: 30000,
        })
    }
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn link_snapshot_finalizes_as_upload_through_consume_trigger() {
    evidence::initialize(
        &format!("1;1:{}", "12".repeat(32)),
        &format!("1;1:{}", "34".repeat(32)),
    )
    .unwrap();
    intent::initialize(&format!("1;1:{}", "56".repeat(32))).unwrap();
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','90',true)").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions VALUES('123','fixture','synthetic fixture',sha256(convert_to('synthetic fixture','UTF8')),now())").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload,allow_link) VALUES('123',1,now(),true,4096,600,true,true)").execute(pool).await.unwrap();
    let a = Actor {
        guild_id: Snowflake::try_from("123".to_owned()).unwrap(),
        actor_id: CreatorId::try_from("discord:42".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("42".to_owned()).unwrap()),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    };
    let cfg = intent::configuration(pool, &a).await.unwrap();
    let credit = Credit::Named {
        name: "fixture".into(),
        platform: "twitch".into(),
        profile_url: None,
    };
    let attestation = RightsAttestation {
        license_version: cfg.license_version.clone(),
        policy_revision: cfg.license_policy_revision,
        wording_hash: cfg.wording_hash,
        adult_confirmed: true,
        rights_confirmed: true,
        third_party_cleared: true,
        music_cleared: true,
        scope_confirmed: true,
    };
    let op = Uuid::new_v4();
    intent::begin(
        pool,
        &a,
        op,
        Input {
            source: intent::link_source("twitch", "LinkClip").unwrap(),
            credit: credit.clone(),
            attestation: attestation.clone(),
        },
    )
    .await
    .unwrap();
    let created_at: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT created_at FROM community_clips.submission_intents WHERE guild_id='123' AND operation_id=$1")
        .bind(op)
        .fetch_one(pool)
        .await
        .unwrap();
    let asset = Uuid::new_v4();
    let input = Submission {
        source: SourceInput {
            provider: "upload".into(),
            source_id: None,
            url: None,
            upload_id: None,
        },
        credit: credit.clone(),
        rights_confirmation: true,
        license_version: cfg.license_version,
    };
    let resolved = CanonicalSubmission {
        provider: "upload".into(),
        source_id: asset.to_string(),
        broadcaster_id: None,
        game_id: "2132205352".into(),
        created_at,
        title: "Community-Original".into(),
        source_uri: None,
        duration_ms: Some(30000),
        credit,
    };
    let result = submission::submit_attested(
        pool,
        &a,
        &op.to_string(),
        op,
        &input,
        resolved.clone(),
        &attestation,
        &Reviewed { asset },
    )
    .await
    .unwrap();
    let clip: Uuid = serde_json::from_value(result["clip_id"].clone()).unwrap();
    let replay = submission::submit_attested(
        pool,
        &a,
        &op.to_string(),
        op,
        &input,
        resolved,
        &attestation,
        &Reviewed { asset },
    )
    .await
    .unwrap();
    assert_eq!(replay["clip_id"], result["clip_id"]);
    assert_eq!(replay["grant_id"], result["grant_id"]);
    let counts: (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM community_clips.guild_clips WHERE guild_id='123'),(SELECT count(*) FROM community_clips.grant_events WHERE guild_id='123' AND idempotency_key=$1)")
        .bind(format!("submission:{op}"))
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(counts, (1, 1));
    let stored: (String, String, String) = sqlx::query_as("SELECT provider,source_id,asset FROM community_clips.guild_clips WHERE guild_id='123' AND clip_id=$1")
        .bind(clip)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(stored, ("upload".into(), asset.to_string(), "ready".into()));
    let creator: String = sqlx::query_scalar("SELECT g.creator_id FROM community_clips.guild_clips c JOIN community_clips.effective_grants g USING(guild_id,grant_id) WHERE c.guild_id='123' AND c.clip_id=$1")
        .bind(clip)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(creator, "discord:42");
    let link: (String, Option<String>) = sqlx::query_as("SELECT provider,canonical_uri FROM community_clips.link_imports WHERE guild_id='123' AND operation_id=$1")
        .bind(op)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(
        link,
        (
            "twitch".into(),
            Some("https://clips.twitch.tv/LinkClip".into())
        )
    );
}
