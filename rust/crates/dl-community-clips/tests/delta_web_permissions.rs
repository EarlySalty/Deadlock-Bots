#![allow(clippy::unwrap_used)]
use dl_community_clips::{
    contract::*,
    rights::Actor,
    store::delta_web_permissions::{check_actor, check_subject, Action},
};
use sqlx::{PgPool, Postgres, Transaction};
async fn lock(pool: &PgPool, g: &str) -> Transaction<'static, Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE")
        .bind(g)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    tx
}
#[tokio::test]
#[ignore = "requires isolated central DB wrapper"]
async fn explicit_permissions_no_legacy_fallback_and_immediate_revocation() {
    let db = dl_central_db::test_pool().await.unwrap();
    let p = db.pool();
    // Test-only restore completion on the disposable migration fixture.
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton").execute(p).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,moderator_role_id,cutter_role_id,enabled) VALUES('123','42','50','60',true),('456','99','50','60',true)").execute(p).await.unwrap();
    let mut tx = lock(p, "123").await;
    let roles = vec!["50".to_owned(), "60".to_owned()];
    let actions = [
        Action::Read,
        Action::Edit,
        Action::Review,
        Action::Export,
        Action::Upload,
        Action::Approve,
        Action::Schedule,
        Action::Publish,
        Action::VoteManage,
        Action::Incident,
        Action::OperatorInspect,
        Action::OperatorResolve,
        Action::OperatorRetry,
        Action::TeamRead,
        Action::TeamAck,
        Action::Configure,
        Action::RolesManage,
        Action::TargetsManage,
    ];
    for action in actions {
        assert!(check_subject(&mut tx, "123", "43", &roles, action)
            .await
            .is_err());
        assert_eq!(
            check_subject(&mut tx, "123", "42", &[], action)
                .await
                .unwrap(),
            0
        );
    }
    sqlx::query(
        "INSERT INTO community_clips.web_permission_policy(guild_id,revision) VALUES('123',1)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    for action in actions {
        if !action.owner_only() {
            sqlx::query("INSERT INTO community_clips.web_role_permissions VALUES('123','50',$1)")
                .bind(action.as_str())
                .execute(&mut *tx)
                .await
                .unwrap();
        }
    }
    for action in actions {
        assert_eq!(
            check_subject(&mut tx, "123", "43", &roles, action)
                .await
                .is_ok(),
            !action.owner_only()
        );
    }
    assert!(sqlx::query(
        "INSERT INTO community_clips.web_role_permissions VALUES('123','50','roles.manage')"
    )
    .execute(&mut *tx)
    .await
    .is_err());
    tx.rollback().await.unwrap(); // deliberate constraint failure rolls back transaction
    let mut tx = lock(p, "123").await;
    sqlx::query(
        "INSERT INTO community_clips.web_permission_policy(guild_id,revision) VALUES('123',1)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO community_clips.web_role_permissions VALUES('123','50','export'),('123','50','team.ack')").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let mut tx = lock(p, "123").await;
    assert_eq!(
        check_subject(&mut tx, "123", "43", &roles, Action::Export)
            .await
            .unwrap(),
        1
    );
    let actor = Actor {
        guild_id: Snowflake::try_from("456".to_owned()).unwrap(),
        actor_id: CreatorId::try_from("discord:43".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("43".to_owned()).unwrap()),
        creator_id: None,
        roles: vec![Snowflake::try_from("50".to_owned()).unwrap()],
        member: true,
        dashboard_read: true,
        auto_eligible: false,
    };
    assert!(matches!(
        check_actor(&mut tx, "123", &actor, Action::Export).await,
        Err(Error::NotFound)
    ));
    let mut actor = actor;
    actor.guild_id = Snowflake::try_from("123".to_owned()).unwrap();
    actor.member = false;
    assert!(matches!(
        check_actor(&mut tx, "123", &actor, Action::Export).await,
        Err(Error::Forbidden)
    ));
    assert!(check_subject(&mut tx, "123", "43", &[], Action::Export)
        .await
        .is_err());
    sqlx::query(
        "DELETE FROM community_clips.web_role_permissions WHERE guild_id='123' AND action='export'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("UPDATE community_clips.web_permission_policy SET revision=2 WHERE guild_id='123'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = lock(p, "123").await;
    assert!(check_subject(&mut tx, "123", "43", &roles, Action::Export)
        .await
        .is_err());
    assert_eq!(
        check_subject(&mut tx, "123", "43", &roles, Action::TeamAck)
            .await
            .unwrap(),
        2
    );
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(check_subject(&mut tx, "123", "42", &[], Action::Publish)
        .await
        .is_err());
    assert!(check_subject(&mut tx, "123", "43", &roles, Action::TeamAck)
        .await
        .is_ok());
    tx.commit().await.unwrap();
}
