#![allow(clippy::unwrap_used)]
use chrono::{Duration, Utc};
use dl_community_clips::{contract::*, rights::*};
use serde_json::Value;
fn fixtures() -> Value {
    serde_json::from_str(include_str!("../fixtures/v1.json")).unwrap()
}
fn actor(guild: Snowflake) -> Actor {
    Actor {
        guild_id: guild,
        actor_id: CreatorId::try_from("discord:42".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("42".to_owned()).unwrap()),
        creator_id: Some(CreatorId::try_from("twitch:123".to_owned()).unwrap()),
        roles: vec![],
        member: true,
        dashboard_read: true,
        auto_eligible: true,
    }
}
#[test]
fn fixture_shapes_and_envelopes() {
    let f = fixtures();
    let grant: Grant = serde_json::from_value(f["grant"].clone()).unwrap();
    let _: Source = serde_json::from_value(f["source"].clone()).unwrap();
    let _: GuildClip = serde_json::from_value(f["clip"].clone()).unwrap();
    let _: Project = serde_json::from_value(f["project"].clone()).unwrap();
    let _: Publication = serde_json::from_value(f["publication"].clone()).unwrap();
    for event in f["events"].as_object().unwrap().values() {
        let mut e: Event = serde_json::from_value(event.clone()).unwrap();
        e.validate(&grant.guild_id).unwrap();
        e.version = 2;
        assert!(matches!(e.validate(&grant.guild_id), Err(Error::Invalid)));
    }
    assert_eq!(f["routes"].as_array().unwrap().len(), 25);
}
#[test]
fn ids_and_cas() {
    assert!(serde_json::from_str::<Snowflake>("42").is_err());
    assert!(Snowflake::try_from("0042".to_owned()).is_err());
    assert!(Snowflake::try_from("18446744073709551616".to_owned()).is_err());
    assert!(matches!(cas(2, 3), Err(Error::Conflict(3))));
    assert_eq!(cas(3, 3).unwrap(), 4);
}
#[test]
fn acl_no_admin_escalation_and_tenant_concealment() {
    let grant: Grant = serde_json::from_value(fixtures()["grant"].clone()).unwrap();
    let mut a = actor(grant.guild_id.clone());
    let policy = Policy {
        guild_id: grant.guild_id,
        enabled: true,
        owner: Snowflake::try_from("1".to_owned()).unwrap(),
        moderator: None,
        cutter: Some(Snowflake::try_from("99".to_owned()).unwrap()),
    };
    authorize(&policy, &a, Operation::Read).unwrap();
    assert!(matches!(
        authorize(&policy, &a, Operation::Publish),
        Err(Error::Forbidden)
    ));
    a.roles.push(Snowflake::try_from("99".to_owned()).unwrap());
    authorize(&policy, &a, Operation::Publish).unwrap();
    assert!(authorize(&policy, &a, Operation::Configure).is_err());
    a.guild_id = Snowflake::try_from("777".to_owned()).unwrap();
    assert!(matches!(
        authorize(&policy, &a, Operation::Read),
        Err(Error::NotFound)
    ));
}
#[test]
fn range_manual_auto_and_broadcaster() {
    let f = fixtures();
    let mut grant: Grant = serde_json::from_value(f["grant"].clone()).unwrap();
    let mut source: Source = serde_json::from_value(f["source"].clone()).unwrap();
    let mut a = actor(grant.guild_id.clone());
    let now = grant.effective_from + Duration::hours(1);
    permits_source(&grant, &a, &source, false, now).unwrap();
    source.created_at = grant.effective_from - Duration::days(1);
    assert!(permits_source(&grant, &a, &source, false, now).is_err());
    grant.history_from = Some(source.created_at);
    permits_source(&grant, &a, &source, false, now).unwrap();
    a.auto_eligible = false;
    assert!(permits_source(&grant, &a, &source, false, now).is_err());
    grant.mode = Mode::Manual;
    permits_source(&grant, &a, &source, true, now).unwrap();
    source.broadcaster_id = Snowflake::try_from("999".to_owned()).unwrap();
    assert!(permits_source(&grant, &a, &source, true, now).is_err());
    assert!(validate_grant(
        &GrantCommand {
            mode: Mode::Auto,
            license_version: "old".into(),
            history_from: None,
            accept: true
        },
        "current",
        Utc::now()
    )
    .is_err());
}
#[test]
fn gate_independent_axes() {
    assert!(valid_native_media(Some(1280), Some(720)));
    assert!(valid_native_media(Some(720), Some(1280)));
    assert!(!valid_native_media(Some(1920), Some(719)));
    assert!(!valid_native_media(None, Some(1080)));
    use_gate(Rights::Active, Asset::Ready, true, true).unwrap();
    assert!(use_gate(Rights::Revoked, Asset::Ready, true, true).is_err());
    assert!(use_gate(Rights::Active, Asset::Ready, false, true).is_err());
    assert!(use_gate(Rights::Active, Asset::Metadata, true, true).is_err());
}
