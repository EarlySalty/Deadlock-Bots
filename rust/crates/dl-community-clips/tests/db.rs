#![allow(clippy::unwrap_used)]
use dl_community_clips::{contract::*, rights::*, store::Store};
use sqlx::{PgPool, Row};
use uuid::Uuid;
fn actor(guild: &str) -> Actor {
    Actor {
        guild_id: Snowflake::try_from(guild.to_owned()).unwrap(),
        actor_id: CreatorId::try_from("discord:42".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("42".to_owned()).unwrap()),
        creator_id: Some(CreatorId::try_from("twitch:123".to_owned()).unwrap()),
        roles: vec![],
        member: true,
        dashboard_read: true,
        auto_eligible: true,
    }
}
async fn setup(pool: &PgPool, guild: &str) {
    // Synthetic approvals and keys exist only in isolated migrated test DBs.
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        dl_community_clips::rights::evidence::initialize(
            &format!("1;1:{}", "31".repeat(32)),
            &format!("1;1:{}", "42".repeat(32)),
        )
        .unwrap()
    });
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=now(),verified_through=required_through WHERE singleton").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES($1,'42')")
        .bind(guild)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions VALUES($1,'fixture-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),now())").bind(guild).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) SELECT guild_id,version,1,wording_hash,now(),true FROM community_clips.license_versions WHERE guild_id=$1 AND version='fixture-v1'").bind(guild).execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture-v1' WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
    sqlx::query(
        "SELECT community_clips.observe_eligibility($1,'twitch:123',true,clock_timestamp())",
    )
    .bind(guild)
    .execute(pool)
    .await
    .unwrap();
}
async fn fixture_grant(pool: &PgPool, a: &Actor, cmd: GrantCommand, key: &str) -> Uuid {
    use dl_community_clips::{central::Central, rights::attestation::RightsAttestation};
    let wording_hash: String = sqlx::query_scalar("SELECT encode(wording_hash,'hex') FROM community_clips.license_versions WHERE guild_id=$1 AND version=$2").bind(a.guild_id.as_str()).bind(&cmd.license_version).fetch_one(pool).await.unwrap();
    let attestation = RightsAttestation {
        license_version: cmd.license_version.clone(),
        policy_revision: 1,
        wording_hash,
        adult_confirmed: true,
        rights_confirmed: true,
        third_party_cleared: true,
        music_cleared: true,
        scope_confirmed: true,
    };
    let result = Central::new(pool.clone())
        .grant_attested(a, cmd, key, &attestation)
        .await
        .unwrap();
    serde_json::from_value(result["grant_id"].clone()).unwrap()
}
#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn legacy_self_projection_denies_unverified_restore_but_preserves_safety() {
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, service::Service};
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let a = actor("123");
    let grant = fixture_grant(
        pool,
        &a,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "restore-self-fixture",
    )
    .await;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height) VALUES('123','twitch','restore-self','123','2132205352',now(),'synthetic',1920,1080)").execute(pool).await.unwrap();
    let clip = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','restore-self',$2,'{}','active','inbox','metadata')")
        .bind(clip).bind(grant).execute(pool).await.unwrap();
    let central = Central::new(pool.clone());
    let open = central.self_community(&a).await.unwrap();
    assert_eq!(open["grants"][0]["grant_id"], serde_json::json!(grant));
    assert_eq!(open["usages"][0]["clip_id"], serde_json::json!(clip));

    // Exercise both separately scoped loopback HTTP adapters, with
    // synthetic credentials that exist only inside this test executable.
    let token = "synthetic-restore-source-fixture-token";
    let source = Service::new(Central::new(pool.clone()), a.guild_id.clone(), token)
        .unwrap()
        .rights_only_router();
    let media_token = "synthetic-restore-media-fixture-token";
    let media = Service::new(Central::new(pool.clone()), a.guild_id.clone(), media_token)
        .unwrap()
        .media_router();
    let request = |path: &str, token: &str| {
        Request::builder()
            .uri(path)
            .header("X-Internal-Token", token)
            .header("X-Community-Clip-Actor", "123")
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap()
    };
    let self_path = "/internal/master/v1/community-clips/self/communities";
    let media_path = "/internal/master/v1/community-clips/sources";
    let response = source
        .clone()
        .oneshot(request(self_path, token))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(
        data["data"][0]["usages"][0]["clip_id"],
        serde_json::json!(clip)
    );
    let response = media
        .clone()
        .oneshot(request(media_path, media_token))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(data["data"][0]["clip_id"], serde_json::json!(clip));
    assert_eq!(data["data"][0]["grant_id"], serde_json::json!(grant));

    // Block a new, disposable restore epoch using the same canonical write
    // fence. Never reopen it: the fixture database is discarded.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=true,restore_id=gen_random_uuid(),revision=revision+1,verified_at=NULL WHERE singleton").execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    assert!(matches!(
        central.self_community(&a).await,
        Err(Error::Forbidden)
    ));
    for response in [
        source
            .clone()
            .oneshot(request(self_path, token))
            .await
            .unwrap(),
        media
            .clone()
            .oneshot(request(media_path, media_token))
            .await
            .unwrap(),
    ] {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert!(!body.contains(&clip.to_string()));
        assert!(!body.contains(&grant.to_string()));
        assert!(!body.contains("restore-self"));
    }
    // Nonempty stored rows rule out a vacuous pass on an empty fixture.
    let stored:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1) AND EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id='123' AND clip_id=$2)").bind(grant).bind(clip).fetch_one(pool).await.unwrap();
    assert!(stored);
    Store::new(pool.clone())
        .revoke(&a, grant, "restore-self-revoke")
        .await
        .unwrap();
    let revoked:bool=sqlx::query_scalar("SELECT status='revoked' FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
    assert!(revoked);
    assert!(matches!(
        central.self_community(&a).await,
        Err(Error::Forbidden)
    ));
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(pool)
            .await
            .unwrap()
    );
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn consent_revoke_gate_and_tenant_fk() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let store = Store::new(pool.clone());
    let a = actor("123");
    let cmd = GrantCommand {
        mode: Mode::Auto,
        license_version: "fixture-v1".into(),
        history_from: None,
        accept: true,
    };
    assert!(matches!(
        store.grant(&a, cmd.clone(), "unattested").await,
        Err(Error::Rights)
    ));
    let grant = fixture_grant(pool, &a, cmd.clone(), "grant-1").await;
    assert_eq!(fixture_grant(pool, &a, cmd, "grant-1").await, grant);
    assert!(matches!(
        store.revoke(&actor("456"), grant, "revoke-1").await,
        Err(Error::NotFound)
    ));
    assert!(sqlx::query(
        "UPDATE community_clips.grant_events SET actor_id='other' WHERE guild_id='123'"
    )
    .execute(pool)
    .await
    .is_err());
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height) VALUES('123','twitch','fixture','123','2132205352',now(),'fixture',1920,1080),('456','twitch','fixture','123','2132205352',now(),'fixture',1920,1080)").execute(pool).await.unwrap();
    let clip = Uuid::new_v4();
    let project = Uuid::new_v4();
    let publication = Uuid::new_v4();
    let clip_insert="INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES($1,$2,'twitch','fixture',$3,'{}','active','inbox','ready')";
    assert!(sqlx::query(clip_insert)
        .bind("456")
        .bind(clip)
        .bind(grant)
        .execute(pool)
        .await
        .is_err());
    sqlx::query(clip_insert)
        .bind("123")
        .bind(clip)
        .bind(grant)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','ready')").bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES('123',$1,$2,$3,1)").bind(Uuid::new_v4()).bind(project).bind(clip).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES('123',$1,$2,repeat('a',64),'fixture','uploading','pub-1')").bind(publication).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_items VALUES('123',$1,$2,$3,1,'{}',1)")
        .bind(publication)
        .bind(clip)
        .bind(grant)
        .execute(pool)
        .await
        .unwrap();
    let gate = store
        .project_gate(&a, project, 1, Operation::Publish)
        .await
        .unwrap();
    // The revoke must wait for the gate transaction; no external effect here.
    let pool2 = pool.clone();
    let a2 = a.clone();
    let task = tokio::spawn(async move { Store::new(pool2).revoke(&a2, grant, "revoke-1").await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!task.is_finished());
    gate.commit().await.unwrap();
    task.await.unwrap().unwrap();
    store.revoke(&a, grant, "revoke-1").await.unwrap();
    assert!(store
        .project_gate(&a, project, 2, Operation::Publish)
        .await
        .is_err());
    let row=sqlx::query("SELECT state,lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(publication).fetch_one(pool).await.unwrap();
    assert_eq!(row.get::<String, _>("state"), "uncertain");
    assert_eq!(row.get::<i64, _>("lease_generation"), 1);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.grant_events WHERE guild_id='123'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(count, 2);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type IN ('grant.changed','clip.blocked')")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(count, 3);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type='publication.uncertain'").fetch_one(pool).await.unwrap(),1);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.privacy_field_registry WHERE schema_name='community_clips'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(count >= 14);
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn central_ingestion_project_publication_and_erasure() {
    use chrono::Utc;
    use dl_community_clips::{
        central::Central,
        editor::{Checklist, Command, Editor, PublishRequest},
        publishing::Publisher,
    };
    use serde_json::{json, Value};
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let a = actor("123");
    let g = a.guild_id.clone();
    let creator = a.creator_id.clone().unwrap();
    let central = Central::new(pool.clone());
    let store = Store::new(pool.clone());
    let editor = Editor::new(pool.clone());
    let publisher = Publisher::new(pool.clone());
    let cmd = GrantCommand {
        mode: Mode::Auto,
        license_version: "fixture-v1".into(),
        history_from: None,
        accept: true,
    };
    let grant = fixture_grant(pool, &a, cmd.clone(), "auto-1").await;
    let make_event = |grant: Uuid, slug: &str| Event {
        version: 1,
        event_id: Uuid::new_v4(),
        request_id: Uuid::new_v4().to_string(),
        guild_id: g.clone(),
        occurred_at: Utc::now(),
        payload: json!({"provider":"twitch","source_id":slug,"broadcaster_id":"123","game_id":"2132205352","created_at":Utc::now(),"title":"Fixture","duration_ms":30000,"width":null,"height":null,"source_uri":format!("https://clips.twitch.tv/{slug}"),"media_ref":null,"grant_id":grant,"grant_revision":1,"broadcaster_login":"fixture_creator"}),
    };
    let e = make_event(grant, "fixture-auto");
    let mut missing = e.clone();
    missing.payload.as_object_mut().unwrap().remove("grant_id");
    assert!(matches!(
        central.ingest(missing, false).await,
        Err(Error::Invalid)
    ));
    let mut wrong = e.clone();
    wrong.payload["broadcaster_id"] = json!("999");
    assert!(matches!(
        central.ingest(wrong, false).await,
        Err(Error::Rights)
    ));
    let mut stale = e.clone();
    stale.payload["grant_revision"] = json!(2);
    assert!(matches!(
        central.ingest(stale, false).await,
        Err(Error::Rights)
    ));
    let mut cross = e.clone();
    cross.guild_id = actor("456").guild_id;
    assert!(matches!(
        central.ingest(cross, false).await,
        Err(Error::Rights)
    ));
    let first = central.ingest(e.clone(), false).await.unwrap();
    let clip: Uuid = serde_json::from_value(first["clip_id"].clone()).unwrap();
    assert_eq!(
        central.ingest(e.clone(), false).await.unwrap()["duplicate"],
        true
    );
    let mut changed = e.clone();
    changed.payload["title"] = json!("Changed");
    assert!(matches!(
        central.ingest(changed, false).await,
        Err(Error::Rights)
    ));
    let row = editor.clip(&a, clip).await.unwrap();
    assert_eq!(row["asset"], "metadata");
    assert_eq!(row["rights"], "active");
    assert!(central
        .observe(&g, &creator, false, Utc::now())
        .await
        .unwrap());
    assert!(central.ingest(e.clone(), false).await.is_err());
    assert!(central
        .observe(&g, &creator, true, Utc::now())
        .await
        .unwrap());
    assert!(central.ingest(e, false).await.is_err());
    let new_grant = fixture_grant(pool, &a, cmd, "auto-2").await;
    assert_ne!(grant, new_grant);
    let state:bool=sqlx::query_scalar("SELECT status='active' AND NOT ingest_current FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
    assert!(state);
    let old = make_event(grant, "old-after-rejoin");
    assert!(central.ingest(old, false).await.is_err());
    let clip2: Uuid = serde_json::from_value(
        central
            .ingest(make_event(new_grant, "fixture-two"), false)
            .await
            .unwrap()["clip_id"]
            .clone(),
    )
    .unwrap();
    let p = editor
        .command(
            &a,
            "create",
            Command::Create {
                title: "Fixture project".into(),
            },
        )
        .await
        .unwrap();
    let project: Uuid = serde_json::from_value(p["project_id"].clone()).unwrap();
    assert!(matches!(
        editor.project(&actor("456"), project).await,
        Err(Error::NotFound)
    ));
    let add = Command::Add {
        project,
        clip_id: clip,
        note: None,
        position: None,
        revision: 1,
    };
    let i1 = editor.command(&a, "add1", add.clone()).await.unwrap();
    assert_eq!(editor.command(&a, "add1", add).await.unwrap(), i1);
    let item1: Uuid = serde_json::from_value(i1["item_id"].clone()).unwrap();
    assert!(matches!(
        editor
            .command(
                &a,
                "stale-add",
                Command::Add {
                    project,
                    clip_id: clip2,
                    note: None,
                    position: None,
                    revision: 1
                }
            )
            .await,
        Err(Error::Conflict(2))
    ));
    let i2 = editor
        .command(
            &a,
            "add2",
            Command::Add {
                project,
                clip_id: clip2,
                note: None,
                position: None,
                revision: 2,
            },
        )
        .await
        .unwrap();
    let item2: Uuid = serde_json::from_value(i2["item_id"].clone()).unwrap();
    editor
        .command(
            &a,
            "edit1",
            Command::Item {
                item: item1,
                note: Some("first".into()),
                included: None,
                revision: 1,
            },
        )
        .await
        .unwrap();
    editor
        .command(
            &a,
            "edit2",
            Command::Item {
                item: item2,
                note: Some("second".into()),
                included: None,
                revision: 1,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        editor
            .command(
                &a,
                "stale-item",
                Command::Item {
                    item: item1,
                    note: Some("stale".into()),
                    included: None,
                    revision: 1
                }
            )
            .await,
        Err(Error::Conflict(2))
    ));
    let reordered = editor
        .command(
            &a,
            "reorder",
            Command::Reorder {
                project,
                item_ids: vec![item2, item1],
                revision: 5,
            },
        )
        .await
        .unwrap();
    assert_eq!(reordered["items"][0]["item_id"], json!(item2));
    assert!(editor
        .command(
            &a,
            "export-before-probe",
            Command::Export {
                project,
                revision: 6
            }
        )
        .await
        .is_err());
    // Fake trusted E attestations. No actual media access or download.
    sqlx::query("UPDATE community_clips.sources SET width=1920,height=1080,blob_ref='fixture-blob',checksum=repeat('a',64) WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_clips SET asset='ready' WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    let export = editor
        .command(
            &a,
            "export-after-probe",
            Command::Export {
                project,
                revision: 6,
            },
        )
        .await
        .unwrap();
    assert_eq!(export["manifest_hash"].as_str().unwrap().len(), 64);
    editor
        .command(
            &a,
            "ready",
            Command::Patch {
                project,
                title: None,
                state: Some(ProjectState::Ready),
                revision: 6,
            },
        )
        .await
        .unwrap();
    let upload = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,7,'final_video','fixture-final',repeat('b',64),100)").bind(upload).bind(project).execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture-channel'],community_pitch='Fixture pitch',invite_url='https://example.invalid/invite',standard_hashtags=ARRAY['#Fixture'] WHERE guild_id='123'").execute(pool).await.unwrap();
    let request = PublishRequest {
        revision: 7,
        upload_id: upload,
        thumbnail_upload_id: None,
        title: "Fixture video".into(),
        intro: None,
        confirmed_item_ids: vec![item2, item1],
        target_channel_ref: "fixture-channel".into(),
        visibility: "public".into(),
        scheduled_at: None,
        checklist: Checklist {
            credits: true,
            pitch: true,
            content_review: true,
        },
    };
    let mut bad = request.clone();
    bad.target_channel_ref = "other".into();
    assert!(matches!(
        editor
            .command(
                &a,
                "bad-target",
                Command::Publish {
                    project,
                    request: bad
                }
            )
            .await,
        Err(Error::Forbidden)
    ));
    let mut bad = request.clone();
    bad.confirmed_item_ids.reverse();
    assert!(matches!(
        editor
            .command(
                &a,
                "bad-order",
                Command::Publish {
                    project,
                    request: bad
                }
            )
            .await,
        Err(Error::Rights)
    ));
    let queued = editor
        .command(
            &a,
            "publish",
            Command::Publish {
                project,
                request: request.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        editor
            .command(&a, "publish", Command::Publish { project, request })
            .await
            .unwrap(),
        queued
    );
    let publication: Uuid = serde_json::from_value(queued["publication_id"].clone()).unwrap();
    assert_eq!(
        publisher
            .operator_action(&g, "42", &[], publication, 0, "retry")
            .await
            .unwrap()["action"],
        "retry"
    );
    assert!(publisher
        .operator_action(&g, "42", &[], publication, 0, "retry")
        .await
        .is_err());
    let first = publisher.claim(&g).await.unwrap()[0].clone();
    // Advance the disposable database lease clock rather than sleeping >5 min.
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id=$1 AND publication_id=$2").bind(g.as_str()).bind(publication).execute(pool).await.unwrap();
    let first_token: Uuid = serde_json::from_value(first["lease_token"].clone()).unwrap();
    assert!(publisher
        .renew(
            &g,
            publication,
            first["lease_generation"].as_i64().unwrap(),
            first_token,
            "upload"
        )
        .await
        .is_err());
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    assert!(
        job["lease_generation"].as_i64().unwrap() > first["lease_generation"].as_i64().unwrap()
    );
    assert_eq!(job["phase"], "upload");
    assert_eq!(job["metadata"]["visibility"], "private");
    let generation = job["lease_generation"].as_i64().unwrap();
    let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
    assert!(publisher
        .gate(&g, publication, generation, token)
        .await
        .unwrap());
    assert!(publisher
        .gate(&g, publication, generation + 1, token)
        .await
        .is_err());
    assert_eq!(
        publisher
            .quota_wait(&g, publication, generation, token, 1)
            .await
            .unwrap()["duplicate"],
        false
    );
    assert_eq!(
        publisher
            .quota_wait(&g, publication, generation, token, 1)
            .await
            .unwrap()["duplicate"],
        true
    );
    assert!(publisher
        .quota_wait(&g, publication, generation, token, 3)
        .await
        .is_err());
    assert!(publisher
        .quota_wait(&g, publication, generation, first_token, 2)
        .await
        .is_err());
    assert!(publisher
        .gate(&g, publication, generation, token)
        .await
        .is_err());
    sqlx::query("UPDATE community_clips.publication_lease_history SET quota_until=clock_timestamp()-interval '1 second' WHERE guild_id=$1 AND publication_id=$2 AND generation=$3").bind(g.as_str()).bind(publication).bind(generation).execute(pool).await.unwrap();
    assert!(publisher
        .gate(&g, publication, generation, token)
        .await
        .unwrap());
    let mk_result = |job: &Value, visibility: &str| Event {
        version: 1,
        event_id: Uuid::new_v4(),
        request_id: Uuid::new_v4().to_string(),
        guild_id: g.clone(),
        occurred_at: Utc::now(),
        payload: json!({"publication_id":publication,"lease_generation":job["lease_generation"],"lease_token":job["lease_token"],"visibility":visibility,"processing_status":"succeeded","video_id":"FixtureABCD"}),
    };
    let staging = mk_result(&job, "private");
    assert_eq!(
        publisher.result(staging.clone()).await.unwrap()["state"],
        "ready_to_publish"
    );
    assert_eq!(publisher.result(staging).await.unwrap()["duplicate"], true);
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    assert_eq!(job["phase"], "publish");
    let generation = job["lease_generation"].as_i64().unwrap();
    let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
    assert!(publisher
        .gate(&g, publication, generation, token)
        .await
        .unwrap());
    // Optional cross-process test: actual A router, actual F Worker/HttpBroker
    // and local HTTP YouTube simulator. The fixture callback revokes rights
    // between external visibility mutation and the F result POST.
    if let Ok(binary) = std::env::var("CCS_FIX03_F_BINARY") {
        assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
        let service = dl_community_clips::service::Service::new(
            central.clone(),
            g.clone(),
            "synthetic-publisher-token-0123456789",
        )
        .unwrap();
        let revoke_pool = pool.clone();
        let revoke_actor = a.clone();
        let app = service.publisher_router().route(
            "/fixture-revoke",
            axum::routing::post(move || {
                let s = Store::new(revoke_pool.clone());
                let a = revoke_actor.clone();
                async move {
                    if s.revoke(&a, grant, "revoke-old").await.is_ok() {
                        axum::http::StatusCode::NO_CONTENT
                    } else {
                        axum::http::StatusCode::CONFLICT
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap()
        });
        let fixture_job = job.to_string();
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(binary)
                .args([
                    "community_publish::tests::cross_a_f_revoked_public_result",
                    "--ignored",
                    "--exact",
                    "--nocapture",
                ])
                .env("CCS_FIX03_A_BASE", base)
                .env("CCS_FIX03_JOB_JSON", fixture_job)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        server.abort();
        assert!(
            output.status.success(),
            "F fixture stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.publication_evidence WHERE guild_id=$1 AND publication_id=$2 AND evidence_only AND observed_visibility='public'").bind(g.as_str()).bind(publication).fetch_one(pool).await.unwrap();
        assert_eq!(n, 1);
        println!("cross A/F: actual HTTP broker + YouTube simulator, revoked result and duplicate accepted once");
    }
    // Revoke between last gate and the mocked result: preserve evidence, never announce.
    store.revoke(&a, grant, "revoke-old").await.unwrap();
    let late = mk_result(&job, "public");
    let mut wrong = late.clone();
    wrong.payload["lease_token"] = json!(Uuid::new_v4());
    assert!(publisher.result(wrong).await.is_err());
    // Exercise the real authenticated HTTP handler, not only the ledger method.
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let token_fixture = "synthetic-publisher-token-0123456789";
    let off = dl_community_clips::service::Service::new(central.clone(), g.clone(), token_fixture)
        .unwrap()
        .publisher_privacy_router();
    let request = |token: &str, e: &Event| {
        Request::builder()
            .method("POST")
            .uri("/internal/master/v1/community-clips/publish-results")
            .header("Content-Type", "application/json")
            .header("X-Internal-Token", token)
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(serde_json::to_vec(e).unwrap()))
            .unwrap()
    };
    assert_eq!(
        off.clone()
            .oneshot(request("wrong", &late))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for duplicate in [false, true] {
        let response = off
            .clone()
            .oneshot(request(token_fixture, &late))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(data["data"]["evidence_only"], true);
        assert_eq!(data["data"]["duplicate"], duplicate);
    }
    let fenced_generation:i64=sqlx::query_scalar("SELECT lease_generation FROM community_clips.publications WHERE guild_id=$1 AND publication_id=$2").bind(g.as_str()).bind(publication).fetch_one(pool).await.unwrap();
    assert!(publisher
        .operator_action(&g, "999", &[], publication, fenced_generation, "inspect")
        .await
        .is_err());
    assert!(publisher
        .operator_action(&g, "42", &[], publication, fenced_generation - 1, "inspect")
        .await
        .is_err());
    let review = publisher
        .operator_action(&g, "42", &[], publication, fenced_generation, "inspect")
        .await
        .unwrap();
    let review_id: Uuid = serde_json::from_value(review["review_id"].clone()).unwrap();
    assert!(publisher
        .operator_action(&g, "42", &[], publication, fenced_generation, "resolve")
        .await
        .is_err());
    assert_eq!(
        publisher.review_jobs(&g).await.unwrap()[0]["review_id"],
        json!(review_id)
    );
    assert!(publisher
        .review_result(
            &actor("456").guild_id,
            review_id,
            publication,
            fenced_generation,
            Some("FixtureABCD"),
            Some("public"),
            "succeeded"
        )
        .await
        .is_err());
    assert_eq!(
        publisher
            .review_result(
                &g,
                review_id,
                publication,
                fenced_generation,
                Some("FixtureABCD"),
                Some("public"),
                "succeeded"
            )
            .await
            .unwrap()["duplicate"],
        false
    );
    assert_eq!(
        publisher
            .review_result(
                &g,
                review_id,
                publication,
                fenced_generation,
                Some("FixtureABCD"),
                Some("public"),
                "succeeded"
            )
            .await
            .unwrap()["duplicate"],
        true
    );
    assert_eq!(
        publisher
            .operator_action(&g, "42", &[], publication, fenced_generation, "resolve")
            .await
            .unwrap()["fence_retained"],
        true
    );
    assert!(publisher
        .review_result(
            &g,
            review_id,
            publication,
            fenced_generation,
            Some("FixtureABCD"),
            Some("private"),
            "succeeded"
        )
        .await
        .is_err());
    assert!(publisher
        .operator_action(&g, "42", &[], publication, fenced_generation, "resolve")
        .await
        .is_err());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.rights_incidents WHERE publication_id=$1 AND reason_code='review_observation_conflict' AND resolved_at IS NULL").bind(publication).fetch_one(pool).await.unwrap(),1);
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    let observed: Option<String> = sqlx::query_scalar(
        "SELECT observed_visibility FROM community_clips.publication_evidence WHERE publication_id=$1 AND evidence_only",
    ).bind(publication).fetch_one(pool).await.unwrap();
    assert_eq!(observed.as_deref(), Some("public"));
    // Global provider identity must not be reused under a different tenant
    // or target alias even if both are otherwise valid publication rows.
    let foreign_project = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('456',$1,'foreign','publishing')").bind(foreign_project).execute(pool).await.unwrap();
    assert!(sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key,video_id) VALUES('456',$1,$2,repeat('a',64),'different-alias','private','duplicate','FixtureABCD')").bind(Uuid::new_v4()).bind(foreign_project).execute(pool).await.is_err());
    assert_eq!(
        editor.publication(&a, publication).await.unwrap()["state"],
        "uncertain"
    );
    let public_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.outbox WHERE event_type='publication.public'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(public_events, 0);
    let erased: i64 = sqlx::query_scalar("SELECT community_clips.erase_identity('twitch:123')")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(erased, 1);
    assert!(!central
        .observe(&g, &creator, true, Utc::now())
        .await
        .unwrap());
    let title:String=sqlx::query_scalar("SELECT title FROM community_clips.sources WHERE guild_id='123' AND source_id='fixture-two'").fetch_one(pool).await.unwrap();
    assert_eq!(title, "[redacted]");
    let review: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.erasure_review WHERE guild_id='123'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(review, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT community_clips.erase_identity('twitch:123')")
            .fetch_one(pool)
            .await
            .unwrap(),
        0
    );
}

// The actual shared host router and the same verified_session/CSRF guard;
// only the external membership provider is a fixture.
struct OperatorFixtureMembers;
#[async_trait::async_trait]
impl dl_community_clips::publication_operator::OperatorMembers for OperatorFixtureMembers {
    async fn fresh_roles(&self, guild: &str, id: &str) -> Result<Vec<String>, Error> {
        if guild != "123" || id == "999" {
            return Err(Error::Forbidden);
        }
        Ok(if id == "43" {
            vec!["77".into()]
        } else {
            vec![]
        })
    }
}
fn operator_fixture(pool: &PgPool, enabled: bool) -> axum::Router {
    dl_community_clips::publication_operator::router(
        pool.clone(),
        "123".into(),
        std::sync::Arc::new(OperatorFixtureMembers),
        enabled,
    )
}
fn fixture_session(guild: &str, id: &str) -> dl_community_clips::dashboard::VerifiedSession {
    let mut a = actor(guild);
    a.discord_user_id = Some(Snowflake::try_from(id.to_owned()).unwrap());
    a.actor_id = CreatorId::try_from(format!("discord:{id}")).unwrap();
    dl_community_clips::dashboard::VerifiedSession {
        actor: a,
        csrf_token: "fixture-csrf".into(),
        expected_origin: "https://fixture.invalid".into(),
    }
}
async fn operator_post(
    router: &axum::Router,
    id: Uuid,
    generation: i64,
    action: &str,
    session: Option<dl_community_clips::dashboard::VerifiedSession>,
    csrf: &str,
) -> (axum::http::StatusCode, serde_json::Value) {
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    let mut request = Request::builder()
        .method("POST")
        .uri(format!(
            "/community-clips/owner/publication-incidents/{id}/action"
        ))
        .header("Content-Type", "application/json")
        .header("Origin", "https://fixture.invalid")
        .header("X-CSRF-Token", csrf);
    if let Some(s) = session {
        request = request.extension(s)
    }
    let response = router
        .clone()
        .oneshot(
            request
                .body(Body::from(
                    serde_json::json!({"generation":generation,"action":action}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let data = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
        .unwrap_or(serde_json::Value::Null);
    (status, data)
}
// A valid frozen fixture with rights and target binding, not a mock gate.
async fn recovery_fixture(pool: &PgPool, guild: &str, visibility: &str) -> (Uuid, Uuid, Uuid) {
    use serde_json::json;
    let g = actor(guild);
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['target'],moderator_role_id='77' WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
    let key = Uuid::new_v4().to_string();
    let grant = fixture_grant(
        pool,
        &g,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "recovery-fixture-grant",
    )
    .await;
    let source = Uuid::new_v4().to_string();
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height,blob_ref,checksum) VALUES($1,'twitch',$2,'123','2132205352',now(),'fixture',1920,1080,'fixture',repeat('a',64))").bind(guild).bind(&source).execute(pool).await.unwrap();
    let clip = Uuid::new_v4();
    let project = Uuid::new_v4();
    let id = Uuid::new_v4();
    let upload = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES($1,$2,'twitch',$3,$4,'{}','active','selected','ready')").bind(guild).bind(clip).bind(source).bind(grant).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES($1,$2,'fixture','publishing')").bind(guild).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES($1,$2,$3,$4,1)").bind(guild).bind(Uuid::new_v4()).bind(project).bind(clip).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES($1,$2,$3,1,'final_video','fixture',encode(sha256(decode(repeat('00',10),'hex')),'hex'),10)").bind(guild).bind(upload).bind(project).execute(pool).await.unwrap();
    let manifest = json!({"revision":1,"items":[{"clip_id":clip,"asset_ref":"fixture","checksum":"a".repeat(64)}]});
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES($1,$2,$3,encode(sha256(convert_to($4::jsonb::text,'UTF8')),'hex'),'target','queued',$5)").bind(guild).bind(id).bind(project).bind(&manifest).bind(key).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility) VALUES($1,$2,1,$3,$4,$5,$6)").bind(guild).bind(id).bind(upload).bind(manifest).bind(json!({"title":"Fixture","description":"Credits:\nSynthetic","tags":[],"visibility":"private","scheduled_at":null})).bind(visibility).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_items(guild_id,publication_id,clip_id,grant_id,position,credit_snapshot,grant_revision) VALUES($1,$2,$3,$4,1,'{}',1)").bind(guild).bind(id).bind(clip).bind(grant).execute(pool).await.unwrap();
    (id, project, grant)
}
fn fixture_result(
    guild: &str,
    job: &serde_json::Value,
    video: &str,
    visibility: &str,
    processing: &str,
) -> Event {
    Event {
        version: 1,
        event_id: Uuid::new_v4(),
        request_id: Uuid::new_v4().to_string(),
        guild_id: actor(guild).guild_id,
        occurred_at: chrono::Utc::now(),
        payload: serde_json::json!({"publication_id":job["publication_id"],"lease_generation":job["lease_generation"],"lease_token":job["lease_token"],"video_id":video,"visibility":visibility,"processing_status":processing}),
    }
}
#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn operator_http_terminal_reconciliation_and_conflicts() {
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, publishing::Publisher, service::Service};
    use serde_json::{json, Value};
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let publisher = Publisher::new(pool.clone());
    let g = actor("123").guild_id;
    let (id, project, _) = recovery_fixture(pool, "123", "private").await;
    let router = operator_fixture(pool, true);
    let post = |gen, action, session, csrf| operator_post(&router, id, gen, action, session, csrf);
    assert_eq!(
        post(0, "retry", None, "fixture-csrf").await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post(0, "retry", Some(fixture_session("123", "42")), "wrong")
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            0,
            "retry",
            Some(fixture_session("456", "42")),
            "fixture-csrf"
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            0,
            "retry",
            Some(fixture_session("123", "999")),
            "fixture-csrf"
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            0,
            "retry",
            Some(fixture_session("123", "44")),
            "fixture-csrf"
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            0,
            "retry",
            Some(fixture_session("123", "43")),
            "fixture-csrf"
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(!post(
        0,
        "retry",
        Some(fixture_session("123", "42")),
        "fixture-csrf"
    )
    .await
    .0
    .is_success());
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    let gen = job["lease_generation"].as_i64().unwrap();
    let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
    assert!(publisher.gate(&g, id, gen, token).await.unwrap());
    // Expire a lease after the mutation marker. A new upload may not be leased.
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE publication_id=$1").bind(id).execute(pool).await.unwrap();
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    let generation = gen + 1;
    let e = fixture_result("123", &job, "ResolveABCD", "private", "succeeded");
    assert_eq!(publisher.result(e).await.unwrap()["evidence_only"], true);
    assert!(!post(
        generation,
        "resolve",
        Some(fixture_session("123", "42")),
        "fixture-csrf"
    )
    .await
    .0
    .is_success());
    assert_eq!(
        post(
            generation,
            "escalate",
            Some(fixture_session("123", "43")),
            "fixture-csrf"
        )
        .await
        .0,
        StatusCode::OK
    );
    let (status, r) = post(
        generation,
        "inspect",
        Some(fixture_session("123", "42")),
        "fixture-csrf",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let review: Uuid = serde_json::from_value(r["data"]["review_id"].clone()).unwrap();
    publisher
        .review_result(
            &g,
            review,
            id,
            generation,
            Some("ResolveABCD"),
            Some("private"),
            "succeeded",
        )
        .await
        .unwrap();
    // Global host-off must not release a publication even with DB enabled.
    let off = operator_fixture(pool, false);
    let (_, r) = operator_post(
        &off,
        id,
        generation,
        "resolve",
        Some(fixture_session("123", "42")),
        "fixture-csrf",
    )
    .await;
    assert_eq!(r["data"]["fence_retained"], true);
    let (status, r) = post(
        generation,
        "resolve",
        Some(fixture_session("123", "42")),
        "fixture-csrf",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(r["data"]["fence_retained"], false);
    assert_eq!(r["data"]["mutation_fence_retained"], true);
    let result:(String,String)=sqlx::query_as("SELECT p.state,pr.state FROM community_clips.publications p JOIN community_clips.projects pr USING(guild_id,project_id) WHERE p.publication_id=$1 AND pr.project_id=$2").bind(id).bind(project).fetch_one(pool).await.unwrap();
    assert_eq!(result, ("private".into(), "published".into()));
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!post(
        generation,
        "resolve",
        Some(fixture_session("123", "42")),
        "fixture-csrf"
    )
    .await
    .0
    .is_success());
    // Distinct tenants concurrently report the same provider identity through
    // their actual authenticated HTTP routers. One owner, one conflict.
    let (a, _, _) = recovery_fixture(pool, "123", "private").await;
    let (b, _, _) = recovery_fixture(pool, "456", "private").await;
    let ga = actor("123").guild_id;
    let gb = actor("456").guild_id;
    let ja = publisher.claim(&ga).await.unwrap()[0].clone();
    let jb = publisher.claim(&gb).await.unwrap()[0].clone();
    for (g, id, j) in [(&ga, a, &ja), (&gb, b, &jb)] {
        assert!(publisher
            .gate(
                g,
                id,
                j["lease_generation"].as_i64().unwrap(),
                serde_json::from_value(j["lease_token"].clone()).unwrap()
            )
            .await
            .unwrap())
    }
    let token = "fixture-remote-race-token-123456789";
    let make = |guild: Snowflake| {
        Service::new(Central::new(pool.clone()), guild, token)
            .unwrap()
            .publisher_router()
    };
    let req = |e: Event| {
        Request::builder()
            .method("POST")
            .uri("/internal/master/v1/community-clips/publish-results")
            .header("X-Internal-Token", token)
            .header("Content-Type", "application/json")
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(serde_json::to_vec(&e).unwrap()))
            .unwrap()
    };
    let (ra, rb) = tokio::join!(
        make(ga).oneshot(req(fixture_result(
            "123",
            &ja,
            "RemoteRace1",
            "private",
            "succeeded"
        ))),
        make(gb).oneshot(req(fixture_result(
            "456",
            &jb,
            "RemoteRace1",
            "private",
            "succeeded"
        )))
    );
    let mut flags = vec![];
    for response in [ra.unwrap(), rb.unwrap()] {
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        flags.push(data["data"]["evidence_only"] == true);
    }
    flags.sort();
    assert_eq!(flags, vec![false, true]);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.publications WHERE video_id='RemoteRace1'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.rights_incidents WHERE publication_id IN ($1,$2) AND reason_code='remote_identity_conflict'").bind(a).bind(b).fetch_one(pool).await.unwrap(),1);
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn cross_a_f_init_quota_and_off_result() {
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, publishing::Publisher, service::Service};
    use serde_json::Value;
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let publisher = Publisher::new(pool.clone());
    let g = actor("123").guild_id;
    let (id, _, _) = recovery_fixture(pool, "123", "private").await;
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    let service = Service::new(
        Central::new(pool.clone()),
        g.clone(),
        "synthetic-publisher-token-0123456789",
    )
    .unwrap();
    let app = service.clone().publisher_router();
    let binary = std::env::var("CCS_FIX03_F_BINARY").expect("cross-process fixture must run");
    assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let fixture = job.to_string();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(binary)
            .args([
                "community_publish::tests::cross_a_f_init_quota_http",
                "--ignored",
                "--exact",
                "--nocapture",
            ])
            .env("CCS_FIX03_A_BASE", base)
            .env("CCS_FIX03_JOB_JSON", fixture)
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    assert!(
        output.status.success(),
        "F quota stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    let wait:(String,bool)=sqlx::query_as("SELECT p.state,i.retry_not_before>clock_timestamp()+interval '14 minutes' FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id) WHERE p.publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(wait, ("queued".into(), true));
    sqlx::query("UPDATE community_clips.publication_intents SET retry_not_before=clock_timestamp()-interval '1 second' WHERE publication_id=$1").bind(id).execute(pool).await.unwrap();
    let next = publisher.claim(&g).await.unwrap()[0].clone();
    assert!(next["lease_generation"].as_i64().unwrap() > job["lease_generation"].as_i64().unwrap());
    assert!(publisher
        .gate(
            &g,
            id,
            next["lease_generation"].as_i64().unwrap(),
            serde_json::from_value(next["lease_token"].clone()).unwrap()
        )
        .await
        .unwrap());
    let event = fixture_result("123", &next, "QuotaOffABC", "private", "succeeded");
    let req = || {
        Request::builder()
            .method("POST")
            .uri("/internal/master/v1/community-clips/publish-results")
            .header("X-Internal-Token", "synthetic-publisher-token-0123456789")
            .header("Content-Type", "application/json")
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(serde_json::to_vec(&event).unwrap()))
            .unwrap()
    };
    let off = service.clone().publisher_privacy_router();
    for (route, duplicate) in [(off, false), (service.publisher_router(), true)] {
        let response = route.oneshot(req()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(data["data"]["evidence_only"], true);
        assert_eq!(data["data"]["duplicate"], duplicate);
    }
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.outbox WHERE event_type='discord.announce'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    println!("cross A/F quota-init: one rejected init, no chunks; delayed new generation; off-only result and replay fenced");
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn cross_a_f_operator_resume_same_object() {
    use axum::Extension;
    use dl_community_clips::{central::Central, publishing::Publisher, service::Service};
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let publisher = Publisher::new(pool.clone());
    let g = actor("123").guild_id;
    let (id, project, _) = recovery_fixture(pool, "123", "public").await;
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    let generation = job["lease_generation"].as_i64().unwrap();
    assert!(publisher
        .gate(
            &g,
            id,
            generation,
            serde_json::from_value(job["lease_token"].clone()).unwrap()
        )
        .await
        .unwrap());
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE publication_id=$1").bind(id).execute(pool).await.unwrap();
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    let app = Service::new(
        Central::new(pool.clone()),
        g.clone(),
        "synthetic-publisher-token-0123456789",
    )
    .unwrap()
    .publisher_router()
    .merge(operator_fixture(pool, true).layer(Extension(fixture_session("123", "42"))));
    let binary = std::env::var("CCS_FIX03_F_BINARY").expect("cross-process fixture must run");
    assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let fixture = job.to_string();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(binary)
            .args([
                "community_publish::tests::cross_a_f_operator_resume_http",
                "--ignored",
                "--exact",
                "--nocapture",
            ])
            .env("CCS_FIX03_A_BASE", base)
            .env("CCS_FIX03_JOB_JSON", fixture)
            .env("CCS_FIX03_POLICY_GENERATION", (generation + 1).to_string())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    assert!(
        output.status.success(),
        "F resume stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    let states:(String,String)=sqlx::query_as("SELECT p.state,pr.state FROM community_clips.publications p JOIN community_clips.projects pr USING(guild_id,project_id) WHERE p.publication_id=$1 AND pr.project_id=$2").bind(id).bind(project).fetch_one(pool).await.unwrap();
    assert_eq!(states, ("public".into(), "published".into()));
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.publication_resume_requests WHERE publication_id=$1 AND acknowledged_at IS NOT NULL").bind(id).fetch_one(pool).await.unwrap(),1);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.publication_quarantines WHERE publication_id=$1 AND released_at IS NOT NULL").bind(id).fetch_one(pool).await.unwrap(),1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.outbox WHERE event_type='discord.announce'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    println!("cross A/F resume: same remote object, archive before durable ACK, new generation, one simulator publish");
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn cross_a_f_operator_compensate_and_erase() {
    use axum::{http::StatusCode, Extension, Json};
    use dl_community_clips::{central::Central, publishing::Publisher, service::Service};
    use serde_json::{json, Value};
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let publisher = Publisher::new(pool.clone());
    let a = actor("123");
    let g = a.guild_id.clone();
    let (id, _, grant) = recovery_fixture(pool, "123", "public").await;
    let first = publisher.claim(&g).await.unwrap()[0].clone();
    assert!(publisher
        .gate(
            &g,
            id,
            first["lease_generation"].as_i64().unwrap(),
            serde_json::from_value(first["lease_token"].clone()).unwrap()
        )
        .await
        .unwrap());
    publisher
        .result(fixture_result(
            "123",
            &first,
            "PolicyABCDE",
            "private",
            "succeeded",
        ))
        .await
        .unwrap();
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    assert_eq!(job["phase"], "publish");
    Store::new(pool.clone())
        .revoke(&a, grant, "policy-revoke")
        .await
        .unwrap();
    let gen: i64 = sqlx::query_scalar(
        "SELECT lease_generation FROM community_clips.publications WHERE publication_id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    let approve_pool = pool.clone();
    let operator = operator_fixture(pool, true).layer(Extension(fixture_session("123", "42")));
    let app=Service::new(Central::new(pool.clone()),g.clone(),"synthetic-publisher-token-0123456789").unwrap().publisher_router()
        .merge(operator).route("/fixture-approve",axum::routing::post(move|Json(body):Json<Value>|{
            let pool=approve_pool.clone();async move{
                // Test harness only: the runtime roles cannot insert approvals.
                let Some(request)=body["request_id"].as_str().and_then(|s|Uuid::parse_str(s).ok()) else{return StatusCode::BAD_REQUEST};
                if sqlx::query("INSERT INTO community_clips.publication_policy_approvals(guild_id,request_id,cutoff) VALUES('123',$1,clock_timestamp())").bind(request).execute(&pool).await.is_ok(){StatusCode::NO_CONTENT}else{StatusCode::CONFLICT}
            }
        }));
    let binary = std::env::var("CCS_FIX03_F_BINARY").expect("cross-process fixture must run");
    assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let fixture = job.to_string();
    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new(binary)
            .args([
                "community_publish::tests::cross_a_f_operator_policy_http",
                "--ignored",
                "--exact",
                "--nocapture",
            ])
            .env("CCS_FIX03_A_BASE", base)
            .env("CCS_FIX03_JOB_JSON", fixture)
            .env("CCS_FIX03_POLICY_GENERATION", gen.to_string())
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    assert!(
        output.status.success(),
        "F policy stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    let receipts:Vec<String>=sqlx::query_scalar("SELECT d.result FROM community_clips.publication_policy_receipts d JOIN community_clips.publication_policy_requests r USING(guild_id,request_id) WHERE r.publication_id=$1 ORDER BY d.result").bind(id).fetch_all(pool).await.unwrap();
    assert_eq!(receipts, vec!["compensated", "erased"]);
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.publication_quarantines WHERE publication_id=$1"
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_clips.outbox WHERE event_type='discord.announce'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
    println!(
        "cross A/F policy: actual operator HTTP, simulator DELETE once, durable erase/ACK replay"
    );
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn publication_terminal_transition_matrix() {
    use chrono::Utc;
    use dl_community_clips::publishing::Publisher;
    use serde_json::{json, Value};
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let a = actor("123");
    let g = a.guild_id.clone();
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['target'] WHERE guild_id='123'").execute(pool).await.unwrap();
    let grant = fixture_grant(
        pool,
        &a,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "matrix-grant",
    )
    .await;
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height,blob_ref,checksum) VALUES('123','twitch','matrix','123','2132205352',now(),'fixture',1920,1080,'fixture',repeat('a',64))").execute(pool).await.unwrap();
    let clip = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','matrix',$2,'{}','active','selected','ready')").bind(clip).bind(grant).execute(pool).await.unwrap();
    let publisher = Publisher::new(pool.clone());
    for (idx, mode, expected_pub, expected_project) in [
        (0, "private", "private", "published"),
        (1, "unlisted", "private", "published"),
        (2, "public", "public", "published"),
        (3, "failed", "failed", "editing"),
        (4, "cancelled", "cancelled", "editing"),
        (5, "rejected", "failed", "blocked"),
    ] {
        let project = Uuid::new_v4();
        let id = Uuid::new_v4();
        let upload = Uuid::new_v4();
        let item = Uuid::new_v4();
        let requested = if matches!(mode, "private" | "unlisted" | "public") {
            mode
        } else {
            "public"
        };
        sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','publishing')").bind(project).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES('123',$1,$2,$3,1)").bind(item).bind(project).bind(clip).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,1,'final_video','fixture',repeat('a',64),1)").bind(upload).bind(project).execute(pool).await.unwrap();
        let manifest = json!({"revision":1,"items":[{"clip_id":clip,"asset_ref":"fixture","checksum":"a".repeat(64)}]});
        sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES('123',$1,$2,encode(sha256(convert_to($3::jsonb::text,'UTF8')),'hex'),'target','queued',$4)").bind(id).bind(project).bind(&manifest).bind(format!("matrix-{idx}")).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility) VALUES('123',$1,1,$2,$3,'{}',$4)").bind(id).bind(upload).bind(manifest).bind(requested).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.publication_items(guild_id,publication_id,clip_id,grant_id,position,credit_snapshot,grant_revision) VALUES('123',$1,$2,$3,1,'{}',1)").bind(id).bind(clip).bind(grant).execute(pool).await.unwrap();
        if mode == "cancelled" {
            publisher
                .operator_action(&g, "42", &[], id, 0, "cancel")
                .await
                .unwrap();
        } else {
            let job = publisher.claim(&g).await.unwrap()[0].clone();
            assert_eq!(job["publication_id"], json!(id));
            let gen = job["lease_generation"].as_i64().unwrap();
            let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
            let video = format!("FixtureAB{idx:02}");
            if mode != "failed" {
                assert!(publisher.gate(&g, id, gen, token).await.unwrap());
            }
            let event = |job: &Value, visibility: &str, status: &str, video: Option<&str>| Event {
                version: 1,
                event_id: Uuid::new_v4(),
                request_id: Uuid::new_v4().to_string(),
                guild_id: g.clone(),
                occurred_at: Utc::now(),
                payload: json!({"publication_id":id,"lease_generation":job["lease_generation"],"lease_token":job["lease_token"],"visibility":visibility,"processing_status":status,"video_id":video}),
            };
            let status = if matches!(mode, "failed" | "rejected") {
                "failed"
            } else {
                "succeeded"
            };
            publisher
                .result(event(
                    &job,
                    "private",
                    status,
                    if mode == "failed" { None } else { Some(&video) },
                ))
                .await
                .unwrap();
            if matches!(mode, "public" | "unlisted") {
                let job = publisher.claim(&g).await.unwrap()[0].clone();
                assert_eq!(job["phase"], "publish");
                assert!(publisher
                    .gate(
                        &g,
                        id,
                        job["lease_generation"].as_i64().unwrap(),
                        serde_json::from_value(job["lease_token"].clone()).unwrap()
                    )
                    .await
                    .unwrap());
                publisher
                    .result(event(&job, mode, "succeeded", Some(&video)))
                    .await
                    .unwrap();
            }
        }
        let (p,pr):(String,String)=sqlx::query_as("SELECT p.state,pr.state FROM community_clips.publications p JOIN community_clips.projects pr USING(guild_id,project_id) WHERE p.guild_id='123' AND p.publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(
            (p.as_str(), pr.as_str()),
            (expected_pub, expected_project),
            "mode={mode}"
        );
        if matches!(mode, "failed" | "cancelled") {
            let gen:i64=sqlx::query_scalar("SELECT lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
            assert!(publisher
                .operator_action(&g, "42", &[], id, gen, "edit")
                .await
                .is_ok());
        }
    }
    let public:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type='discord.announce'").fetch_one(pool).await.unwrap();
    assert_eq!(public, 1);
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn expired_effect_lease_blocks_project_and_deduplicates_incidents() {
    use dl_community_clips::publishing::Publisher;
    use sha2::{Digest, Sha256};
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let g = actor("123").guild_id;
    let project = Uuid::new_v4();
    let id = Uuid::new_v4();
    let upload = Uuid::new_v4();
    let token = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','publishing')").bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,1,'final_video','fixture',repeat('a',64),1)").bind(upload).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key,lease_generation) VALUES('123',$1,$2,repeat('a',64),'fixture','uploading','lease',1)").bind(id).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility,phase,lease_token_hash,lease_until) VALUES('123',$1,1,$2,'{}','{}','public','upload',$3,clock_timestamp()-interval '1 second')").bind(id).bind(upload).bind(Sha256::digest(token.as_bytes()).to_vec()).execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.publication_lease_history SET effect_started=true WHERE guild_id='123' AND publication_id=$1").bind(id).execute(pool).await.unwrap();
    let publisher = Publisher::new(pool.clone());
    assert!(publisher.renew(&g, id, 1, token, "upload").await.is_err());
    for _ in 0..2 {
        assert!(publisher
            .claim(&g)
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty())
    }
    let (state,gen):(String,i64)=sqlx::query_as("SELECT state,lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
    assert_eq!((state.as_str(), gen), ("uncertain", 2));
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM community_clips.projects WHERE guild_id='123' AND project_id=$1"
        )
        .bind(project)
        .fetch_one(pool)
        .await
        .unwrap(),
        "blocked"
    );
    for _ in 0..2 {
        sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES('123',$1,$2,'lease_expired_uncertain')").bind(Uuid::new_v4()).bind(id).execute(pool).await.unwrap();
    }
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.rights_incidents WHERE guild_id='123' AND publication_id=$1 AND reason_code='lease_expired_uncertain' AND resolved_at IS NULL").bind(id).fetch_one(pool).await.unwrap(),1);
    let review = publisher
        .operator_action(&g, "42", &[], id, 2, "inspect")
        .await
        .unwrap();
    let rid: Uuid = serde_json::from_value(review["review_id"].clone()).unwrap();
    let task = publisher.review_jobs(&g).await.unwrap()[0].clone();
    assert_eq!(task["source_generation"], 1);
    assert!(task["video_id"].is_null());
    assert!(publisher
        .review_result(
            &g,
            rid,
            id,
            1,
            Some("Recovered01"),
            Some("private"),
            "succeeded"
        )
        .await
        .is_err());
    assert_eq!(
        publisher
            .review_result(
                &g,
                rid,
                id,
                2,
                Some("Recovered01"),
                Some("private"),
                "succeeded"
            )
            .await
            .unwrap()["accepted"],
        true
    );
    assert_eq!(sqlx::query_scalar::<_,Option<String>>("SELECT video_id FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap().as_deref(),Some("Recovered01"));
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn scoped_submission_media_and_worker_receipt() {
    use dl_community_clips::{
        editor::Editor,
        media::{self, NativeAttestation},
        submission::{self, CanonicalSubmission, SourceInput, Submission},
        worker::{Consumer, Delivery, Worker},
    };
    use serde_json::Value;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let mut a = actor("123");
    a.creator_id = Some(a.actor_id.clone());
    let credit = Credit {
        name: "Fixture".into(),
        platform: "discord".into(),
        profile_url: None,
    };
    let mut input = Submission {
        source: SourceInput {
            provider: "discord".into(),
            source_id: None,
            url: None,
            upload_id: Some(Uuid::new_v4()),
        },
        credit: credit.clone(),
        rights_confirmation: false,
        license_version: "fixture-v1".into(),
    };
    let resolved = CanonicalSubmission {
        provider: "discord".into(),
        source_id: "fixture-upload".into(),
        broadcaster_id: None,
        game_id: DEADLOCK_GAME_ID.into(),
        created_at: chrono::Utc::now(),
        title: "fixture".into(),
        source_uri: None,
        duration_ms: Some(30000),
        credit,
    };
    assert!(
        submission::submit(pool, &a, "submit-1", &input, resolved.clone())
            .await
            .is_err()
    );
    input.rights_confirmation = true;
    let result = submission::submit(pool, &a, "submit-1", &input, resolved.clone())
        .await
        .unwrap();
    assert_eq!(
        submission::submit(pool, &a, "submit-1", &input, resolved.clone())
            .await
            .unwrap(),
        result
    );
    let duplicate = submission::submit(pool, &a, "submit-2", &input, resolved)
        .await
        .unwrap_err();
    assert!(matches!(duplicate, Error::DuplicateSource));
    assert_eq!(duplicate.status(), 409);
    assert_eq!(duplicate.body("fixture".into()).code, "duplicate_source");
    let clip: Uuid = serde_json::from_value(result["clip_id"].clone()).unwrap();
    let grant: Uuid = serde_json::from_value(result["grant_id"].clone()).unwrap();
    let scoped:Option<String>=sqlx::query_scalar("SELECT scope_source_id FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
    assert_eq!(scoped.as_deref(), Some("fixture-upload"));
    let attest = |width, height| NativeAttestation {
        clip_id: clip,
        revision: 1,
        width,
        height,
        checksum: "a".repeat(64),
        asset_ref: "fixture-asset".into(),
    };
    assert!(media::native(pool, &a.guild_id, attest(640, 480))
        .await
        .is_err());
    assert!(
        media::native(pool, &actor("456").guild_id, attest(1920, 1080))
            .await
            .is_err()
    );
    assert_eq!(
        media::native(pool, &a.guild_id, attest(1920, 1080))
            .await
            .unwrap()["revision"],
        2
    );
    assert_eq!(
        media::native(pool, &a.guild_id, attest(1920, 1080))
            .await
            .unwrap()["revision"],
        2
    );
    let row = Editor::new(pool.clone()).clip(&a, clip).await.unwrap();
    assert_eq!(row["asset"], "ready");
    struct MockConsumer;
    #[async_trait::async_trait]
    impl Consumer for MockConsumer {
        async fn deliver(&self, d: &Delivery) -> Result<(), Error> {
            assert_eq!(d.event.guild_id.as_str(), "123");
            Ok(())
        }
    }
    let worker = Worker::new(pool.clone());
    assert!(worker.run_once(&a.guild_id, &MockConsumer).await.unwrap());
    let receipt: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.delivery_log WHERE guild_id='123'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(receipt, 1);
    Store::new(pool.clone())
        .withdraw_clip(&a, clip, 2, "withdraw", false)
        .await
        .unwrap();
    assert!(media::native(pool, &a.guild_id, attest(1920, 1080))
        .await
        .is_err());
    let row: Value = Editor::new(pool.clone()).clip(&a, clip).await.unwrap();
    assert_eq!(row["rights"], "revoked");
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn real_broker_b_wire_shape_and_self_scope() {
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, service::Service};
    use serde_json::{json, Value};
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let token = "fixture-source-token-aaaaaaaaaaaaaaaaaaaa";
    let app = Service::new(Central::new(pool.clone()), actor("123").guild_id, token)
        .unwrap()
        .router();
    let request = |method: &str, path: &str, who: &str, key: Uuid, payload: Value| {
        Request::builder()
            .method(method)
            .uri(format!("/internal/master/v1/community-clips{path}"))
            .header("Content-Type", "application/json")
            .header("X-Internal-Token", token)
            .header("X-Community-Clip-Actor", who)
            .header("X-Idempotency-Key", key.to_string())
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(payload.to_string()))
            .unwrap()
    };
    let response=app.clone().oneshot(request("POST","/self/grants","123",Uuid::new_v4(),json!({"mode":"manual","license_version":"fixture-v1","history_from":null,"accept":true}))).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    let grant: Grant = serde_json::from_value(result["data"].clone()).unwrap();
    let source = json!({"provider":"twitch","source_id":"fixture-b-wire","broadcaster_id":"123","game_id":"2132205352","created_at":chrono::Utc::now(),"title":"fixture","duration_ms":30000,"width":null,"height":null,"source_uri":"https://clips.twitch.tv/fixture-b-wire","media_ref":null,"grant_id":grant.grant_id,"grant_revision":grant.revision});
    let key = Uuid::new_v4();
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/self/submissions",
            "999",
            key,
            source.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = app
        .clone()
        .oneshot(request(
            "POST",
            "/self/submissions",
            "123",
            key,
            source.clone(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let first: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    let response = app
        .clone()
        .oneshot(request("POST", "/self/submissions", "123", key, source))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let second: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(first["data"]["clip_id"], second["data"]["clip_id"]);
    assert_eq!(second["data"]["duplicate"], true);
    let response = app
        .clone()
        .oneshot(request(
            "GET",
            "/self/communities",
            "123",
            Uuid::new_v4(),
            Value::Null,
        ))
        .await
        .unwrap();
    let owned: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(owned["data"][0]["guild_id"], "123");
    assert_eq!(
        owned["data"][0]["usages"][0]["clip_id"],
        first["data"]["clip_id"]
    );
    let response = app
        .oneshot(request(
            "GET",
            "/self/communities",
            "999",
            Uuid::new_v4(),
            Value::Null,
        ))
        .await
        .unwrap();
    let foreign: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(foreign["data"], json!([]));
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn integrated_revocation_redacts_and_erasure_survives_off() {
    use dl_community_clips::editor::{ClipFilter, Command, Editor};
    use serde_json::json;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let a = actor("123");
    let store = Store::new(pool.clone());
    let grant = fixture_grant(
        pool,
        &a,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "g07-grant",
    )
    .await;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title) VALUES('123','twitch','secret-fixture','123','2132205352',now(),'secret-title')").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','secret-fixture',$2,$3,'active','inbox','metadata')").bind(id).bind(grant).bind(json!({"name":"secret-credit"})).execute(pool).await.unwrap();
    let ed = Editor::new(pool.clone());
    assert_eq!(
        ed.clip(&a, id).await.unwrap()["source_id"],
        "secret-fixture"
    );
    let project = ed
        .command(
            &a,
            "g07-project",
            Command::Create {
                title: "fixture project".into(),
            },
        )
        .await
        .unwrap();
    let pid = Uuid::parse_str(project["project_id"].as_str().unwrap()).unwrap();
    let revision = project["revision"].as_u64().unwrap();
    let add = Command::Add {
        project: pid,
        clip_id: id,
        note: Some("secret-note".into()),
        position: None,
        revision,
    };
    ed.command(&a, "g07-add", add.clone()).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    store.revoke(&a, grant, "g07-revoke").await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    let detail = ed.clip(&a, id).await.unwrap();
    for k in [
        "source_id",
        "grant_id",
        "credit",
        "provider",
        "creator_id",
        "source",
    ] {
        assert!(detail[k].is_null(), "{k}");
    }
    assert_eq!(detail["rights"], "revoked");
    let list = ed.clips(&a, ClipFilter::default()).await.unwrap();
    assert_eq!(list["items"][0], detail);
    assert_eq!(
        ed.clips(
            &a,
            ClipFilter {
                creator: Some("twitch:123".into()),
                ..Default::default()
            }
        )
        .await
        .unwrap()["items"],
        json!([])
    );
    assert!(!ed
        .project(&a, pid)
        .await
        .unwrap()
        .to_string()
        .contains("secret-note"));
    assert!(!ed
        .command(&a, "g07-add", add)
        .await
        .unwrap()
        .to_string()
        .contains("secret-note"));
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("SELECT community_clips.erase_identity('twitch:123')")
        .execute(pool)
        .await
        .unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch' AND subject_id='twitch:123' AND acked_at IS NULL").fetch_one(pool).await.unwrap();
    assert_eq!(count, 1);
    sqlx::query("SELECT community_clips.erase_identity('twitch:123')")
        .execute(pool)
        .await
        .unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch'").fetch_one(pool).await.unwrap();
    assert_eq!(count, 1);
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, service::Service};
    use serde_json::Value;
    use tower::ServiceExt;
    let token = "fixture-only-source-token-aaaaaaaaaaaa";
    let publisher_token = "fixture-only-publisher-token-bbbbbbbbbbbb";
    let source = Service::new(Central::new(pool.clone()), actor("123").guild_id, token)
        .unwrap()
        .rights_only_router();
    let foreign = Service::new(Central::new(pool.clone()), actor("456").guild_id, token)
        .unwrap()
        .rights_only_router();
    let publisher = Service::new(
        Central::new(pool.clone()),
        actor("123").guild_id,
        publisher_token,
    )
    .unwrap()
    .publisher_privacy_router();
    let request = |method: &str, path: &str, token: &str, payload: Value| {
        Request::builder()
            .method(method)
            .uri(format!("/internal/master/v1/community-clips{path}"))
            .header("Content-Type", "application/json")
            .header("X-Internal-Token", token)
            .header("X-Community-Clip-Actor", "123")
            .header("X-Idempotency-Key", Uuid::new_v4().to_string())
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(payload.to_string()))
            .unwrap()
    };
    for path in ["/self/grants", "/source-events", "/self/submissions"] {
        assert_eq!(
            source
                .clone()
                .oneshot(request("POST", path, token, json!({})))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let path = "/privacy/erasure-events";
    assert_eq!(
        source
            .clone()
            .oneshot(request("GET", path, publisher_token, Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        publisher
            .clone()
            .oneshot(request(
                "GET",
                "/privacy/publisher-events",
                token,
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let res = source
        .clone()
        .oneshot(request("GET", path, token, Value::Null))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let events: Value =
        serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap();
    let event = &events["data"]["events"][0];
    assert_eq!(event["subject_id"], "twitch:123");
    let ack = json!({"event_id":event["event_id"],"subject_hash":event["subject_hash"]});
    let ack_path = "/privacy/erasure-ack";
    assert!(!foreign
        .oneshot(request("POST", ack_path, token, ack.clone()))
        .await
        .unwrap()
        .status()
        .is_success());
    for _ in 0..2 {
        assert!(source
            .clone()
            .oneshot(request("POST", ack_path, token, ack.clone()))
            .await
            .unwrap()
            .status()
            .is_success());
    }
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch' AND subject_id IS NULL AND acked_at IS NOT NULL").fetch_one(pool).await.unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
#[ignore = "requires private socket database wrapper"]
async fn sqlx_upgrade_and_checksum() {
    use sqlx::{
        migrate::{MigrateError, Migrator},
        postgres::{PgConnectOptions, PgPoolOptions},
    };
    use std::{borrow::Cow, path::Path, str::FromStr};
    let dsn = std::env::var("CENTRAL_TEST_DSN").unwrap();
    assert!(
        dsn.contains("host=%2Ftmp%2Fcommunity-clips-full-"),
        "only private fixture socket"
    );
    let options = PgConnectOptions::from_str(&dsn).unwrap();
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone())
        .await
        .unwrap();
    let dbname = format!("ccs_upgrade_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {dbname}"))
        .execute(&admin)
        .await
        .unwrap();
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.database(&dbname))
        .await
        .unwrap();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-central-db/migrations");
    let mut baseline = Migrator::new(dir.as_path()).await.unwrap();
    baseline.migrations = Cow::Owned(
        baseline
            .iter()
            .filter(|m| m.version <= 20261125133000)
            .cloned()
            .collect(),
    );
    baseline.run(&pool).await.unwrap();
    setup(&pool, "123").await;
    let integrated = Migrator::new(dir.as_path()).await.unwrap();
    integrated.run(&pool).await.unwrap();
    integrated.run(&pool).await.unwrap();
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM community_clips.guild_settings WHERE guild_id='123'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(n, 1);
    for m in integrated.iter() {
        let actual: Vec<u8> = sqlx::query_scalar(
            "SELECT checksum FROM _sqlx_migrations WHERE version=$1 AND success",
        )
        .bind(m.version)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(actual, m.checksum.as_ref(), "version {}", m.version);
    }
    let version = 20261125133000i64;
    let checksum: Vec<u8> =
        sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=$1")
            .bind(version)
            .fetch_one(&pool)
            .await
            .unwrap();
    sqlx::query(
        "UPDATE _sqlx_migrations SET checksum=decode(repeat('00',48),'hex') WHERE version=$1",
    )
    .bind(version)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        matches!(integrated.run(&pool).await,Err(MigrateError::VersionMismatch(v)) if v==version)
    );
    sqlx::query("UPDATE _sqlx_migrations SET checksum=$2 WHERE version=$1")
        .bind(version)
        .bind(checksum)
        .execute(&pool)
        .await
        .unwrap();
    integrated.run(&pool).await.unwrap();
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {dbname} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires private database"]
async fn catalog_search_tags_bulk_and_assignment() {
    use dl_community_clips::editor::{ClipFilter, ClipRevision, Command, Editor};
    use serde_json::json;
    let db = dl_central_db::test_pool().await.unwrap();
    let p = db.pool();
    setup(p, "123").await;
    setup(p, "456").await;
    let a = actor("123");
    let ed = Editor::new(p.clone());
    let store = Store::new(p.clone());
    let grant = fixture_grant(
        p,
        &a,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "cat-grant",
    )
    .await;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    for (id, name) in [(first, "unique-needle"), (second, "unrelated")] {
        sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title) VALUES('123','twitch',$1,'123','2132205352',now(),$1)").bind(name).execute(p).await.unwrap();
        sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch',$2,$3,'{}','active','inbox','metadata')").bind(id).bind(name).bind(grant).execute(p).await.unwrap();
    }
    let cmd = Command::Annotate {
        clip: first,
        revision: 1,
        tags: vec!["teamfight".into()],
        clip_note: "fixture-note".into(),
    };
    let row = ed.command(&a, "annotate", cmd.clone()).await.unwrap();
    assert_eq!(row["tags"], json!(["teamfight"]));
    let q = ed
        .clips(
            &a,
            ClipFilter {
                search: Some("NEEDLE".into()),
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(q["items"][0]["clip_id"], first.to_string());
    let q = ed
        .clips(
            &a,
            ClipFilter {
                tag: Some("teamfight".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(q["items"].as_array().unwrap().len(), 1);
    let rev = row["revision"].as_u64().unwrap();
    let wrong = Command::BulkClip {
        action: "save".into(),
        clips: vec![
            ClipRevision {
                clip_id: first,
                revision: rev,
            },
            ClipRevision {
                clip_id: second,
                revision: 0,
            },
        ],
    };
    assert!(ed.command(&a, "bad-bulk", wrong).await.is_err());
    assert_eq!(ed.clip(&a, first).await.unwrap()["editorial"], "inbox");
    let bulk = Command::BulkClip {
        action: "save".into(),
        clips: vec![
            ClipRevision {
                clip_id: first,
                revision: rev,
            },
            ClipRevision {
                clip_id: second,
                revision: 1,
            },
        ],
    };
    ed.command(&a, "bulk", bulk.clone()).await.unwrap();
    ed.command(&a, "bulk", bulk).await.unwrap();
    assert_eq!(ed.clip(&a, second).await.unwrap()["editorial"], "saved");
    let project = ed
        .command(
            &a,
            "project",
            Command::Create {
                title: "catalog".into(),
            },
        )
        .await
        .unwrap();
    let pid = Uuid::parse_str(project["project_id"].as_str().unwrap()).unwrap();
    let assigned = ed
        .command(
            &a,
            "assign",
            Command::Assign {
                project: pid,
                revision: project["revision"].as_u64().unwrap(),
                responsible: Some(Snowflake::try_from("42".to_owned()).unwrap()),
            },
        )
        .await
        .unwrap();
    assert_eq!(assigned["responsible_id"], "42");
    ed.command(
        &a,
        "add",
        Command::Add {
            project: pid,
            clip_id: first,
            note: None,
            position: None,
            revision: assigned["revision"].as_u64().unwrap(),
        },
    )
    .await
    .unwrap();
    assert_eq!(ed.clip(&a, first).await.unwrap()["project_uses"], 1);
    store.revoke(&a, grant, "catalog-revoke").await.unwrap();
    let r = ed.clip(&a, first).await.unwrap();
    assert_eq!(r["tags"], json!([]));
    assert!(r["clip_note"].is_null());
    let q = ed
        .clips(
            &a,
            ClipFilter {
                search: Some("NEEDLE".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(q["items"], json!([]));
    let replay = ed.command(&a, "annotate", cmd).await.unwrap();
    assert!(replay["clip_note"].is_null());
}

#[tokio::test]
#[ignore = "requires private central DB and actual F test binary"]
async fn cross_a_f_active_visibility_monitor() {
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use dl_community_clips::{central::Central, publishing::Publisher, service::Service};
    use serde_json::{json, Value};
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    sqlx::query(
        "UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture-target']",
    )
    .execute(pool)
    .await
    .unwrap();
    let project = Uuid::new_v4();
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'visibility fixture','published')")
        .bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,video_id,privacy,idempotency_key,lease_generation) VALUES('123',$1,$2,repeat('a',64),'fixture-target','public','MonitorABCD','public','monitor-test',3)")
        .bind(id).bind(project).execute(pool).await.unwrap();
    let g = actor("123").guild_id;
    let publisher = Publisher::new(pool.clone());
    let token = "synthetic-publisher-token-0123456789";
    let service = Service::new(Central::new(pool.clone()), g.clone(), token).unwrap();
    let app = service.clone().publisher_router();
    let make_req = |token: &str| {
        Request::builder()
            .uri("/internal/master/v1/community-clips/publish-visibility")
            .header("X-Internal-Token", token)
            .extension(ConnectInfo(
                "127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(make_req("wrong-token"))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        service
            .clone()
            .publisher_privacy_router()
            .oneshot(make_req(token))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let binary = std::env::var("CCS_FIX03_F_BINARY").expect("actual F test binary");
    assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    for (mode, outcome, mismatch, unverified) in [
        ("private", "observed", 1, 0),
        ("public", "observed", 0, 0),
        ("wrong_channel", "denied", 0, 1),
        ("quota", "quota", 0, 1),
        ("missing", "unknown", 0, 1),
        ("public", "observed", 0, 0),
    ] {
        // Advance the test-only persisted schedule, not the production clock.
        sqlx::query("UPDATE community_clips.publication_visibility_checks SET next_check=clock_timestamp()-interval '1 second', claimed_at=clock_timestamp()-interval '16 seconds', observed_at=CASE WHEN outcome='quota' THEN clock_timestamp()-interval '16 minutes' ELSE observed_at END WHERE guild_id='123'").execute(pool).await.unwrap();
        let (bin, base) = (binary.clone(), base.clone());
        let output = tokio::task::spawn_blocking(move || {
            std::process::Command::new(bin)
                .args([
                    "community_publish::tests::cross_a_f_visibility_http",
                    "--ignored",
                    "--exact",
                    "--nocapture",
                ])
                .env("CCS_FIX03_A_BASE", base)
                .env("CCS_FIX05_VISIBILITY_MODE", mode)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        assert!(
            output.status.success(),
            "F visibility {mode} stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        println!("F {mode}: {}", String::from_utf8_lossy(&output.stdout));
        let row:(String,Option<String>,bool)=sqlx::query_as("SELECT outcome,visibility,claimed_until IS NULL FROM community_clips.publication_visibility_checks WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(row.0, outcome);
        assert_eq!(row.2, true);
        let health: Value = sqlx::query_scalar("SELECT community_clips.operational_health('123')")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(health["visibility_active_mismatches"], mismatch);
        assert_eq!(health["visibility_active_unverified"], unverified);
        assert_eq!(health["visibility"], mismatch + unverified);
        // Same durable health episode function used by the periodic monitor.
        for _ in 0..2 {
            sqlx::query("SELECT community_clips.health_episode('123','visibility',$1)")
                .bind(mismatch + unverified > 0)
                .execute(pool)
                .await
                .unwrap();
        }
        let active:bool=sqlx::query_scalar("SELECT active FROM community_clips.health_episodes WHERE guild_id='123' AND code='visibility'").fetch_one(pool).await.unwrap();
        assert_eq!(active, mismatch + unverified > 0);
        if outcome == "quota" {
            assert!(publisher
                .visibility_jobs(&g)
                .await
                .unwrap()
                .as_array()
                .unwrap()
                .is_empty());
        }
        assert!(publisher
            .visibility_jobs(&actor("456").guild_id)
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty());
        let unchanged:(String,String,i64)=sqlx::query_as("SELECT state,privacy,lease_generation FROM community_clips.publications WHERE publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
        assert_eq!(unchanged, ("public".into(), "public".into(), 3));
    }
    let alerts:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.team_alerts WHERE guild_id='123' AND kind='operations.alert'").fetch_one(pool).await.unwrap();
    assert_eq!(alerts, 2); // mismatch and later unavailable episode, not per retry
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.outbox WHERE event_type IN ('discord.announce','creator.notify','publication.public')").fetch_one(pool).await.unwrap(),0);
    let task: Uuid = sqlx::query_scalar(
        "SELECT task_id FROM community_clips.publication_visibility_checks WHERE publication_id=$1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        publisher
            .visibility_result(
                &g,
                task,
                id,
                3,
                "MonitorABCD",
                "observed",
                Some("public"),
                Some("succeeded")
            )
            .await
            .unwrap()["duplicate"],
        true
    );
    assert!(publisher
        .visibility_result(
            &g,
            task,
            id,
            3,
            "MonitorABCD",
            "observed",
            Some("private"),
            Some("succeeded")
        )
        .await
        .is_err());
    assert!(publisher
        .visibility_result(
            &actor("456").guild_id,
            task,
            id,
            3,
            "MonitorABCD",
            "observed",
            Some("public"),
            Some("succeeded")
        )
        .await
        .is_err());
    sqlx::query("UPDATE community_clips.publication_visibility_checks SET next_check=clock_timestamp()-interval '1 second', claimed_at=clock_timestamp()-interval '16 seconds' WHERE publication_id=$1").bind(id).execute(pool).await.unwrap();
    let (one, two) = tokio::join!(publisher.visibility_jobs(&g), publisher.visibility_jobs(&g));
    let mut jobs = one.unwrap().as_array().unwrap().clone();
    jobs.extend(two.unwrap().as_array().unwrap().clone());
    assert_eq!(jobs.len(), 1);
    let fresh: Uuid = serde_json::from_value(jobs[0]["task_id"].clone()).unwrap();
    assert!(publisher
        .visibility_result(
            &g,
            fresh,
            id,
            3,
            "ForeignABCD",
            "observed",
            Some("public"),
            Some("succeeded")
        )
        .await
        .is_err());
    sqlx::query(
        "UPDATE community_clips.publications SET lease_generation=4 WHERE publication_id=$1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    assert!(publisher
        .visibility_result(
            &g,
            fresh,
            id,
            3,
            "MonitorABCD",
            "observed",
            Some("public"),
            Some("succeeded")
        )
        .await
        .is_err());
    sqlx::query("UPDATE community_clips.publication_visibility_checks SET claimed_until=clock_timestamp()-interval '1 second', claimed_at=clock_timestamp()-interval '16 seconds',next_check=clock_timestamp()-interval '1 second' WHERE publication_id=$1").bind(id).execute(pool).await.unwrap();
    let new = publisher.visibility_jobs(&g).await.unwrap();
    let new_task: Uuid = serde_json::from_value(new[0]["task_id"].clone()).unwrap();
    assert_ne!(new_task, fresh);
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY[]::text[] WHERE guild_id='123'").execute(pool).await.unwrap();
    assert!(publisher
        .visibility_result(
            &g,
            new_task,
            id,
            4,
            "MonitorABCD",
            "observed",
            Some("public"),
            Some("succeeded")
        )
        .await
        .is_err());
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    assert!(publisher.visibility_jobs(&g).await.is_err());
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,target_channels=ARRAY['fixture-target'] WHERE guild_id='123'").execute(pool).await.unwrap();
    assert!(publisher
        .visibility_result(
            &g,
            new_task,
            id,
            4,
            "MonitorABCD",
            "observed",
            Some("public"),
            Some("succeeded")
        )
        .await
        .is_err());
    server.abort();
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn studio_sse_committed_tenant_invalidation() {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use dl_community_clips::dashboard::{router, VerifiedSession};
    use std::time::Duration;
    use tokio_stream::StreamExt;
    use tower::ServiceExt;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    setup(pool, "456").await;
    let app = router(pool.clone(), true, false);
    let session = VerifiedSession {
        actor: actor("123"),
        csrf_token: "fixture".into(),
        expected_origin: "https://fixture.invalid".into(),
    };
    let request = |guild: &str, session: Option<VerifiedSession>| {
        let mut b = Request::builder().uri(format!(
            "/api/community-clips/v1/guilds/{guild}/dashboard/events"
        ));
        if let Some(s) = session {
            b = b.extension(s);
        }
        b.body(Body::empty()).unwrap()
    };
    assert_eq!(
        app.clone()
            .oneshot(request("123", None))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.clone()
            .oneshot(request("456", Some(session.clone())))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    let mut denied = session.clone();
    denied.actor.member = false;
    assert_eq!(
        app.clone()
            .oneshot(request("123", Some(denied)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = app
        .clone()
        .oneshot(request("123", Some(session.clone())))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let mut stream = response.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first = String::from_utf8_lossy(&first);
    assert!(
        first.contains("event: refresh")
            && first.contains("data: {}")
            && first.contains("retry: 5000"),
        "{first}"
    );
    // The hub broadcasts a second invalidation after LISTEN becomes active.
    let mut synced = false;
    for _ in 0..3 {
        let chunk = tokio::time::timeout(Duration::from_secs(4), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let s = String::from_utf8_lossy(&chunk);
        if s.contains("event: refresh") {
            synced = true;
            assert!(s.contains("data: {}"));
            break;
        }
    }
    assert!(synced);
    // Foreign tenant and rolled-back changes must not cause a refresh.
    sqlx::query(
        "UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='456'",
    )
    .execute(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='123'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let quiet = tokio::time::timeout(Duration::from_millis(2600), async {
        while let Some(chunk) = stream.next().await {
            if String::from_utf8_lossy(&chunk.unwrap()).contains("event: refresh") {
                return true;
            }
        }
        false
    })
    .await;
    assert!(
        !matches!(quiet, Ok(true)),
        "foreign or rolled-back notification leaked"
    );
    // Real committed database change, while the original stream remains open.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='123'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'private fixture title','draft')").bind(Uuid::new_v4()).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let changed = tokio::time::timeout(Duration::from_secs(4), async {
        while let Some(chunk) = stream.next().await {
            let data = chunk.unwrap();
            let s = String::from_utf8_lossy(&data);
            if s.contains("event: refresh") {
                assert!(s.contains("data: {}"));
                assert!(!s.contains("private fixture title"));
                return true;
            }
        }
        false
    })
    .await
    .unwrap();
    assert!(changed, "no live invalidation");
    drop(stream);
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        app.clone()
            .oneshot(request("123", Some(session)))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    drop(app);
    // TestDb's synchronous Drop joins a separate teardown thread; close
    // while this async runtime can still process the SSE task cancellation.
    tokio::time::timeout(Duration::from_secs(5), pool.close())
        .await
        .expect("SSE listener must release pool on shutdown");
    println!("actual SSE: authenticated, same connection, committed invalidation, rollback/foreign tenant silent, off denied, pool closed");
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn actor_and_creator_minimization_are_independent_and_preserve_evidence() {
    use dl_community_clips::rights::evidence;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool();
    setup(pool, "123").await;
    let mut a = actor("123");
    // The submitting actor is deliberately not the guild owner or the creator.
    a.actor_id = CreatorId::try_from("discord:42420802".to_owned()).unwrap();
    a.discord_user_id = Some(Snowflake::try_from("42420802".to_owned()).unwrap());
    let grant = fixture_grant(
        pool,
        &a,
        GrantCommand {
            mode: Mode::Auto,
            license_version: "fixture-v1".into(),
            history_from: None,
            accept: true,
        },
        "distinct-role-grant",
    )
    .await;
    let event: Uuid = sqlx::query_scalar("SELECT event_id FROM community_clips.grant_events WHERE guild_id='123' AND grant_id=$1 AND kind='grant'").bind(grant).fetch_one(pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('discord:42420802')")
        .execute(&mut *tx)
        .await
        .unwrap();
    evidence::mark_erased(&mut tx, "discord:42420802")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 100).await.unwrap(), 0);
    sqlx::query("INSERT INTO community_clips.grant_minimization_policies(guild_id,role,revision,approved_at,evidence_sha256,active) VALUES('123','actor',1,clock_timestamp(),repeat('a',64),true)").execute(pool).await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 100).await.unwrap(), 1);
    let (actor_raw, creator_raw): (String, String) = sqlx::query_as("SELECT actor_id,creator_id FROM community_clips.grant_events WHERE guild_id='123' AND event_id=$1").bind(event).fetch_one(pool).await.unwrap();
    assert_eq!(actor_raw, format!("erased:actor:{event}"));
    assert_eq!(creator_raw, "twitch:123");
    let active: bool = sqlx::query_scalar("SELECT status='active' FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
    assert!(active, "actor erasure must not revoke the distinct creator");
    let mut tx = pool.begin().await.unwrap();
    evidence::verify_event(&mut tx, "123", event).await.unwrap();
    tx.commit().await.unwrap();
    // Creator erasure revokes their grant before creator minimization.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('twitch:123')")
        .execute(&mut *tx)
        .await
        .unwrap();
    evidence::mark_erased(&mut tx, "twitch:123").await.unwrap();
    tx.commit().await.unwrap();
    evidence::backfill_batch(pool, 100).await.unwrap();
    let active: bool = sqlx::query_scalar("SELECT status='active' FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(pool).await.unwrap();
    assert!(!active);
    sqlx::query("INSERT INTO community_clips.grant_minimization_policies(guild_id,role,revision,approved_at,evidence_sha256,active) VALUES('123','creator',1,clock_timestamp(),repeat('a',64),true)").execute(pool).await.unwrap();
    let pending: Vec<(Uuid,String)> = sqlx::query_as("SELECT event_id,encode(subject_hash,'hex') FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch' AND subject_hash=community_clips.subject_hash('twitch:123') AND acked_at IS NULL")
        .fetch_all(pool).await.unwrap();
    assert!(
        !pending.is_empty(),
        "Twitch erasure must retain pending ACK"
    );
    assert_eq!(evidence::minimize_erased_batch(pool, 100).await.unwrap(), 0);
    // The actual authenticated central delivery ACK endpoint must commit
    // the original event_id and subject_hash, never a broad SQL update.
    use axum::{
        body::Body,
        extract::ConnectInfo,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let token = "synthetic-privacy-test-fixture-token-only";
    let router = dl_community_clips::service::Service::new(
        dl_community_clips::central::Central::new(pool.clone()),
        a.guild_id.clone(),
        token,
    )
    .unwrap()
    .rights_only_router();
    for (event_id, subject_hash) in pending {
        for (hash, expected) in [
            ("0".repeat(64), StatusCode::NOT_FOUND),
            (subject_hash.clone(), StatusCode::OK),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri("/internal/master/v1/community-clips/privacy/erasure-ack")
                .header("Content-Type", "application/json")
                .header("X-Internal-Token", token)
                .extension(ConnectInfo(
                    "127.0.0.1:30000".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::from(
                    serde_json::json!({"event_id":event_id,"subject_hash":hash}).to_string(),
                ))
                .unwrap();
            assert_eq!(
                router.clone().oneshot(request).await.unwrap().status(),
                expected
            );
        }
    }
    assert!(evidence::minimize_erased_batch(pool, 100).await.unwrap() >= 1);
    let (actor_raw, creator_raw): (String, String) = sqlx::query_as("SELECT actor_id,creator_id FROM community_clips.grant_events WHERE guild_id='123' AND event_id=$1").bind(event).fetch_one(pool).await.unwrap();
    assert_eq!(actor_raw, format!("erased:actor:{event}"));
    assert_eq!(creator_raw, format!("erased:creator:{event}"));
    let mut tx = pool.begin().await.unwrap();
    evidence::verify_event(&mut tx, "123", event).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(evidence::minimize_erased_batch(pool, 100).await.unwrap(), 0);
}
