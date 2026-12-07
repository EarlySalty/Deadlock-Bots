use dl_community_clips::{
    contract::{CreatorId, Credit, Snowflake},
    rights::{attestation::RightsAttestation, evidence, Actor},
    submission::intent::{self, Input, Source, Status},
};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn actor() -> Result<Actor, &'static str> {
    Ok(Actor {
        guild_id: Snowflake::try_from("123".to_owned())?,
        actor_id: CreatorId::try_from("discord:43".to_owned())?,
        discord_user_id: Some(Snowflake::try_from("43".to_owned())?),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    })
}

#[tokio::test]
#[ignore = "requires disposable migrated central fixture"]
async fn opted_out_intent_survives_binding_reload() -> TestResult {
    evidence::initialize(
        &format!("1;1:{}", "12".repeat(32)),
        &format!("1;1:{}", "34".repeat(32)),
    )
    .map_err(|_| "evidence keys")?;
    intent::initialize(&format!("1;1:{}", "56".repeat(32))).map_err(|_| "intent key")?;
    let db = dl_central_db::test_pool().await?;
    let pool = db.pool();
    for sql in [
        "UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton",
        "INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','90',true)",
        "INSERT INTO community_clips.license_versions VALUES('123','fixture','synthetic fixture',sha256(convert_to('synthetic fixture','UTF8')),now())",
        "INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id='123'",
        "UPDATE community_clips.guild_settings SET current_license_version='fixture' WHERE guild_id='123'",
        "INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload) VALUES('123',1,now(),true,1024,600,true)",
    ] {
        sqlx::query(sql).execute(pool).await?;
    }
    let a = actor()?;
    let cfg = intent::configuration(pool, &a)
        .await
        .map_err(|_| "configuration")?;
    let input = Input {
        source: Source::Upload {
            bytes: 16,
            sha256: "a".repeat(64),
        },
        credit: Credit::OptedOut,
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
    let op = Uuid::new_v4();
    intent::begin(pool, &a, op, input.clone())
        .await
        .map_err(|_| "first begin")?;
    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT input->'credit' FROM community_clips.submission_intents WHERE operation_id=$1",
    )
    .bind(op)
    .fetch_one(pool)
    .await?;
    assert_eq!(stored, serde_json::json!({"opt_out": true}));
    match intent::begin(pool, &a, op, input).await {
        Ok(Status::Pending(s)) => assert_eq!(s.input.credit, Credit::OptedOut),
        _ => return Err("reload did not return the pending opted-out intent".into()),
    }
    let named = sqlx::query("UPDATE community_clips.submission_intents SET input=jsonb_set(input,'{credit,name}','\"Nani\"') WHERE operation_id=$1")
        .bind(op)
        .execute(pool)
        .await;
    assert!(named.is_err());
    Ok(())
}
