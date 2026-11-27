//! Actual legacy Rust export/erasure path under the restricted DB runtime role.
#![allow(clippy::unwrap_used)]
use dl_community::privacy::{delete_user_data, export_user_data};
use sqlx::postgres::PgPoolOptions;

#[tokio::test]
#[ignore = "requires isolated full-migration central fixture with postgres admin and deadlock role"]
async fn ccs_nonowner_runtime_export_erasure_on_off_before_unlink() {
    let db = dl_central_db::test_pool().await.unwrap();
    let admin = db.pool();
    // Only in a private fixture cluster created by the acceptance harness.
    assert!(sqlx::query_scalar::<_, String>("SELECT current_database()")
        .fetch_one(admin)
        .await
        .unwrap()
        .starts_with("dlcentral_test_"));
    // The fixture's superuser migrated the entire legacy schema. Model the
    // pre-existing legacy runtime DML rights explicitly in this throwaway DB;
    // do NOT grant any Community Clip Studio schema/object privileges here.
    // The new CCS grants must come exclusively from its actual migrations.
    for schema in [
        "core",
        "coaching",
        "scrim",
        "steam",
        "turnier",
        "patchnotes",
        "activity",
        "voice",
        "tierlist",
        "moderation",
        "bot",
        "clips",
        "content",
        "brain",
        "server_config",
        "community",
        "knowledge",
        "community_points",
    ] {
        sqlx::raw_sql(&format!(
            "GRANT USAGE ON SCHEMA {schema} TO deadlock;
            GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA {schema} TO deadlock;
            GRANT USAGE,SELECT ON ALL SEQUENCES IN SCHEMA {schema} TO deadlock;
            GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA {schema} TO deadlock;"
        ))
        .execute(admin)
        .await
        .unwrap();
    }
    let restricted = PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE deadlock").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*admin.connect_options()).clone())
        .await
        .unwrap();
    let role:(String,bool,bool)=sqlx::query_as("SELECT current_user::text,(SELECT rolsuper FROM pg_roles WHERE rolname=current_user), (SELECT pg_get_userbyid(datdba)=current_user FROM pg_database WHERE datname=current_database())").fetch_one(&restricted).await.unwrap();
    assert_eq!(role, ("deadlock".into(), false, false));
    assert!(!sqlx::query_scalar::<_,bool>("SELECT pg_get_userbyid(nspowner)=current_user FROM pg_namespace WHERE nspname='community_clips'").fetch_one(&restricted).await.unwrap());
    for (g, owner, enabled) in [("123", "88", true), ("456", "99", false)] {
        sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES($1,$2)")
            .bind(g)
            .bind(owner)
            .execute(&restricted)
            .await
            .unwrap();
        sqlx::query("INSERT INTO community_clips.license_versions VALUES($1,'fixture-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),now())").bind(g).execute(&restricted).await.unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET enabled=$2,current_license_version='fixture-v1' WHERE guild_id=$1").bind(g).bind(enabled).execute(&restricted).await.unwrap();
        sqlx::query("INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id) VALUES($1,gen_random_uuid(),'discord:42','own-fixture',gen_random_uuid()),($1,gen_random_uuid(),'discord:43','foreign-fixture',gen_random_uuid())").bind(g).execute(&restricted).await.unwrap();
        sqlx::query("INSERT INTO community_clips.editorial_receipts(guild_id,actor_id,idempotency_key,fingerprint,result) VALUES($1,'discord:42','own',decode('01','hex'),'{\"other\":\"private-fixture\"}'),($1,'discord:43','foreign',decode('02','hex'),'{}')").bind(g).execute(&restricted).await.unwrap();
    }
    sqlx::query("INSERT INTO core.discord_platform_connections(discord_id,platform,platform_user_id,platform_login,verified) VALUES(42,'twitch','9876543210','fixture',true),(43,'twitch','9876543211','foreign',true)").execute(&restricted).await.unwrap();
    sqlx::query("SELECT community_clips.observe_eligibility('123','twitch:9876543210',true,now())")
        .execute(&restricted)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key) VALUES('123',gen_random_uuid(),'33333333-3333-4333-8333-333333333333','grant','twitch:9876543210','twitch:9876543210','auto','fixture-v1',now(),1,'fixture-grant')").execute(&restricted).await.unwrap();
    let exported = export_user_data(&restricted, 42, 1700000000)
        .await
        .expect("nonowner Rust export");
    let tables = &exported["tables"];
    let audit = tables["community_clips.audit.actor_id"].as_array().unwrap();
    // The grant projection emits one additional audit for the verified Twitch identity.
    assert_eq!(audit.len(), 3);
    assert_eq!(
        audit
            .iter()
            .filter(|row| row["action"] == "own-fixture")
            .count(),
        2
    );
    assert_eq!(
        audit
            .iter()
            .filter(|row| row["action"] == "grant" && row["guild_id"] == "123")
            .count(),
        1
    );
    assert_eq!(
        tables["community_clips.editorial_receipts.actor_id"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(tables["community_clips.guild_settings.owner_id"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!tables["community_clips.editorial_receipts.actor_id"]
        .to_string()
        .contains("private-fixture"));
    assert!(!tables["community_clips.audit.actor_id"]
        .to_string()
        .contains("foreign-fixture"));
    // Use the actual entry point; its erasure must precede unlinking the verified Twitch identity.
    delete_user_data(&restricted, 42, "fixture".into(), 1700000001)
        .await
        .expect("nonowner Rust erase");
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM core.discord_platform_connections WHERE discord_id=42"
        )
        .fetch_one(&restricted)
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM core.discord_platform_connections WHERE discord_id=43"
        )
        .fetch_one(&restricted)
        .await
        .unwrap(),
        1
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.erased_subjects WHERE subject_hash IN (community_clips.subject_hash('discord:42'),community_clips.subject_hash('twitch:9876543210'))").fetch_one(&restricted).await.unwrap(),2);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.privacy_deliveries WHERE consumer='twitch' AND subject_id='twitch:9876543210' AND acked_at IS NULL").fetch_one(&restricted).await.unwrap(),2);
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT status FROM community_clips.effective_grants WHERE guild_id='123'"
        )
        .fetch_one(&restricted)
        .await
        .unwrap(),
        "revoked"
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.audit WHERE actor_id='system:erased' AND action='own-fixture'").fetch_one(&restricted).await.unwrap(),2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.audit WHERE actor_id='discord:43'"
        )
        .fetch_one(&restricted)
        .await
        .unwrap(),
        2
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.editorial_receipts WHERE actor_id='discord:42'"
        )
        .fetch_one(&restricted)
        .await
        .unwrap(),
        0
    );
    let post = export_user_data(&restricted, 42, 1700000002).await.unwrap();
    assert!(post["tables"]["community_clips.audit.actor_id"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(
        post["tables"]["community_clips.editorial_receipts.actor_id"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT community_clips.observe_eligibility('123','twitch:9876543210',true,now())"
    )
    .fetch_one(&restricted)
    .await
    .unwrap());
    restricted.close().await;
    println!(
        "actual Rust non-owner export/erase, on/off deliveries, before unlink and reimport fence"
    );
}
