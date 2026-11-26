#![allow(clippy::unwrap_used)]
use dl_community_clips::{contract::*, mock::MockAdapter};
#[tokio::test]
async fn receipt_replay_and_wrong_tenant() {
    let mock = MockAdapter::new().unwrap();
    let f: serde_json::Value = serde_json::from_str(include_str!("../fixtures/v1.json")).unwrap();
    let event: Event = serde_json::from_value(f["events"]["source.upserted"].clone()).unwrap();
    assert_eq!(
        mock.source_events(event.clone()).await.unwrap()["duplicate"],
        false
    );
    assert_eq!(
        mock.source_events(event.clone()).await.unwrap()["duplicate"],
        true
    );
    let mut changed = event.clone();
    changed.payload["title"] = "changed".into();
    assert!(matches!(
        mock.source_events(changed).await,
        Err(Error::Rights)
    ));
    let mut wrong = event.clone();
    wrong.guild_id = Snowflake::try_from("99".to_owned()).unwrap();
    assert!(matches!(
        mock.source_events(wrong).await,
        Err(Error::NotFound)
    ));
    assert!(mock.sources(event.guild_id).await.unwrap().is_array());
}
