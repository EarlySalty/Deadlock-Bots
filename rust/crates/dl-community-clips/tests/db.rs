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
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES($1,'42')")
        .bind(guild)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions VALUES($1,'fixture-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),now())").bind(guild).execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture-v1' WHERE guild_id=$1").bind(guild).execute(pool).await.unwrap();
    sqlx::query(
        "SELECT community_clips.observe_eligibility($1,'twitch:123',true,clock_timestamp())",
    )
    .bind(guild)
    .execute(pool)
    .await
    .unwrap();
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
    let grant = store.grant(&a, cmd.clone(), "grant-1").await.unwrap();
    assert_eq!(store.grant(&a, cmd, "grant-1").await.unwrap(), grant);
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
    let grant = store.grant(&a, cmd.clone(), "auto-1").await.unwrap();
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
    let new_grant = store.grant(&a, cmd, "auto-2").await.unwrap();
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
    assert_eq!(publisher.operator_action(&g,"42",&[],publication,0,"retry").await.unwrap()["action"],"retry");
    assert!(publisher.operator_action(&g,"42",&[],publication,0,"retry").await.is_err());
    let first = publisher.claim(&g).await.unwrap()[0].clone();
    // Advance the disposable database lease clock rather than sleeping >5 min.
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id=$1 AND publication_id=$2").bind(g.as_str()).bind(publication).execute(pool).await.unwrap();
    let first_token:Uuid=serde_json::from_value(first["lease_token"].clone()).unwrap();
    assert!(publisher.renew(&g,publication,first["lease_generation"].as_i64().unwrap(),first_token,"upload").await.is_err());
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    assert!(job["lease_generation"].as_i64().unwrap()>first["lease_generation"].as_i64().unwrap());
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
    assert_eq!(publisher.quota_wait(&g,publication,generation,token,1).await.unwrap()["duplicate"],false);
    assert_eq!(publisher.quota_wait(&g,publication,generation,token,1).await.unwrap()["duplicate"],true);
    assert!(publisher.quota_wait(&g,publication,generation,token,3).await.is_err());
    assert!(publisher.quota_wait(&g,publication,generation,first_token,2).await.is_err());
    assert!(publisher.gate(&g,publication,generation,token).await.is_err());
    sqlx::query("UPDATE community_clips.publication_lease_history SET quota_until=clock_timestamp()-interval '1 second' WHERE guild_id=$1 AND publication_id=$2 AND generation=$3").bind(g.as_str()).bind(publication).bind(generation).execute(pool).await.unwrap();
    assert!(publisher.gate(&g,publication,generation,token).await.unwrap());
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
    if let Ok(binary)=std::env::var("CCS_FIX03_F_BINARY"){
        assert!(binary.starts_with("/var/tmp/ccs-fix03-continuation-20261126/"));
        let service=dl_community_clips::service::Service::new(central.clone(),g.clone(),"synthetic-publisher-token-0123456789").unwrap();
        let revoke_pool=pool.clone();
        let revoke_actor=a.clone();
        let app=service.publisher_router().route("/fixture-revoke",axum::routing::post(move||{
            let s=Store::new(revoke_pool.clone());let a=revoke_actor.clone();
            async move {if s.revoke(&a,grant,"revoke-old").await.is_ok(){axum::http::StatusCode::NO_CONTENT}else{axum::http::StatusCode::CONFLICT}}
        }));
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base=format!("http://{}/",listener.local_addr().unwrap());
        let server=tokio::spawn(async move{
            axum::serve(listener,app.into_make_service_with_connect_info::<std::net::SocketAddr>()).await.unwrap()
        });
        let fixture_job=job.to_string();
        let output=tokio::task::spawn_blocking(move||std::process::Command::new(binary)
            .args(["community_publish::tests::cross_a_f_revoked_public_result","--ignored","--exact","--nocapture"])
            .env("CCS_FIX03_A_BASE",base).env("CCS_FIX03_JOB_JSON",fixture_job).output().unwrap()).await.unwrap();
        server.abort();
        assert!(output.status.success(),"F fixture stdout={} stderr={}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.publication_evidence WHERE guild_id=$1 AND publication_id=$2 AND evidence_only AND observed_visibility='public'").bind(g.as_str()).bind(publication).fetch_one(pool).await.unwrap();
        assert_eq!(n,1);
        println!("cross A/F: actual HTTP broker + YouTube simulator, revoked result and duplicate accepted once");
    }
    // Revoke between last gate and the mocked result: preserve evidence, never announce.
    store.revoke(&a, grant, "revoke-old").await.unwrap();
    let late = mk_result(&job, "public");
    let mut wrong = late.clone();
    wrong.payload["lease_token"] = json!(Uuid::new_v4());
    assert!(publisher.result(wrong).await.is_err());
    // Exercise the real authenticated HTTP handler, not only the ledger method.
    use axum::{body::{Body,to_bytes},extract::ConnectInfo,http::{Request,StatusCode}};
    use tower::ServiceExt;
    let token_fixture="synthetic-publisher-token-0123456789";
    let off=dl_community_clips::service::Service::new(central.clone(),g.clone(),token_fixture).unwrap().publisher_privacy_router();
    let request=|token:&str,e:&Event|Request::builder().method("POST")
        .uri("/internal/master/v1/community-clips/publish-results")
        .header("Content-Type","application/json").header("X-Internal-Token",token)
        .extension(ConnectInfo("127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap()))
        .body(Body::from(serde_json::to_vec(e).unwrap())).unwrap();
    assert_eq!(off.clone().oneshot(request("wrong",&late)).await.unwrap().status(),StatusCode::FORBIDDEN);
    for duplicate in [false,true] {
        let response=off.clone().oneshot(request(token_fixture,&late)).await.unwrap();
        assert_eq!(response.status(),StatusCode::OK);
        let data:Value=serde_json::from_slice(&to_bytes(response.into_body(),65536).await.unwrap()).unwrap();
        assert_eq!(data["data"]["evidence_only"],true);
        assert_eq!(data["data"]["duplicate"],duplicate);
    }
    let fenced_generation:i64=sqlx::query_scalar("SELECT lease_generation FROM community_clips.publications WHERE guild_id=$1 AND publication_id=$2").bind(g.as_str()).bind(publication).fetch_one(pool).await.unwrap();
    assert!(publisher.operator_action(&g,"999",&[],publication,fenced_generation,"inspect").await.is_err());
    assert!(publisher.operator_action(&g,"42",&[],publication,fenced_generation-1,"inspect").await.is_err());
    let review=publisher.operator_action(&g,"42",&[],publication,fenced_generation,"inspect").await.unwrap();
    let review_id:Uuid=serde_json::from_value(review["review_id"].clone()).unwrap();
    assert!(publisher.operator_action(&g,"42",&[],publication,fenced_generation,"resolve").await.is_err());
    assert_eq!(publisher.review_jobs(&g).await.unwrap()[0]["review_id"],json!(review_id));
    assert!(publisher.review_result(&actor("456").guild_id,review_id,publication,fenced_generation,Some("FixtureABCD"),Some("public"),"succeeded").await.is_err());
    assert_eq!(publisher.review_result(&g,review_id,publication,fenced_generation,Some("FixtureABCD"),Some("public"),"succeeded").await.unwrap()["duplicate"],false);
    assert_eq!(publisher.review_result(&g,review_id,publication,fenced_generation,Some("FixtureABCD"),Some("public"),"succeeded").await.unwrap()["duplicate"],true);
    assert!(publisher.review_result(&g,review_id,publication,fenced_generation,Some("FixtureABCD"),Some("private"),"succeeded").await.is_err());
    assert_eq!(publisher.operator_action(&g,"42",&[],publication,fenced_generation,"resolve").await.unwrap()["fence_retained"],true);
    assert!(publisher.claim(&g).await.unwrap().as_array().unwrap().is_empty());
    let observed: Option<String> = sqlx::query_scalar(
        "SELECT observed_visibility FROM community_clips.publication_evidence WHERE publication_id=$1 AND evidence_only",
    ).bind(publication).fetch_one(pool).await.unwrap();
    assert_eq!(observed.as_deref(), Some("public"));
    // Global provider identity must not be reused under a different tenant
    // or target alias even if both are otherwise valid publication rows.
    let foreign_project=Uuid::new_v4();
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

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn publication_terminal_transition_matrix(){
    use dl_community_clips::publishing::Publisher;
    use serde_json::{json,Value};
    use chrono::Utc;
    let db=dl_central_db::test_pool().await.unwrap();let pool=db.pool();
    setup(pool,"123").await;
    let a=actor("123");let g=a.guild_id.clone();
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['target'] WHERE guild_id='123'").execute(pool).await.unwrap();
    let grant=Store::new(pool.clone()).grant(&a,GrantCommand{mode:Mode::Auto,license_version:"fixture-v1".into(),history_from:None,accept:true},"matrix-grant").await.unwrap();
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height,blob_ref,checksum) VALUES('123','twitch','matrix','123','2132205352',now(),'fixture',1920,1080,'fixture',repeat('a',64))").execute(pool).await.unwrap();
    let clip=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','matrix',$2,'{}','active','selected','ready')").bind(clip).bind(grant).execute(pool).await.unwrap();
    let publisher=Publisher::new(pool.clone());
    for (idx,mode,expected_pub,expected_project) in [(0,"private","private","published"),(1,"unlisted","private","published"),(2,"public","public","published"),(3,"failed","failed","editing"),(4,"cancelled","cancelled","editing"),(5,"rejected","failed","blocked")]{
        let project=Uuid::new_v4();let id=Uuid::new_v4();let upload=Uuid::new_v4();let item=Uuid::new_v4();
        let requested=if matches!(mode,"private"|"unlisted"|"public"){mode}else{"public"};
        sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','publishing')").bind(project).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES('123',$1,$2,$3,1)").bind(item).bind(project).bind(clip).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,1,'final_video','fixture',repeat('a',64),1)").bind(upload).bind(project).execute(pool).await.unwrap();
        let manifest=json!({"revision":1,"items":[{"clip_id":clip,"asset_ref":"fixture","checksum":"a".repeat(64)}]});
        sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES('123',$1,$2,encode(sha256(convert_to($3::jsonb::text,'UTF8')),'hex'),'target','queued',$4)").bind(id).bind(project).bind(&manifest).bind(format!("matrix-{idx}")).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility) VALUES('123',$1,1,$2,$3,'{}',$4)").bind(id).bind(upload).bind(manifest).bind(requested).execute(pool).await.unwrap();
        sqlx::query("INSERT INTO community_clips.publication_items(guild_id,publication_id,clip_id,grant_id,position,credit_snapshot,grant_revision) VALUES('123',$1,$2,$3,1,'{}',1)").bind(id).bind(clip).bind(grant).execute(pool).await.unwrap();
        if mode=="cancelled"{
            publisher.operator_action(&g,"42",&[],id,0,"cancel").await.unwrap();
        }else{
            let job=publisher.claim(&g).await.unwrap()[0].clone();
            assert_eq!(job["publication_id"],json!(id));
            let gen=job["lease_generation"].as_i64().unwrap();
            let token:Uuid=serde_json::from_value(job["lease_token"].clone()).unwrap();
            let video=format!("FixtureAB{idx:02}");
            if mode!="failed"{assert!(publisher.gate(&g,id,gen,token).await.unwrap());}
            let event=|job:&Value,visibility:&str,status:&str,video:Option<&str>|Event{version:1,event_id:Uuid::new_v4(),request_id:Uuid::new_v4().to_string(),guild_id:g.clone(),occurred_at:Utc::now(),payload:json!({"publication_id":id,"lease_generation":job["lease_generation"],"lease_token":job["lease_token"],"visibility":visibility,"processing_status":status,"video_id":video})};
            let status=if matches!(mode,"failed"|"rejected"){"failed"}else{"succeeded"};
            publisher.result(event(&job,"private",status,if mode=="failed"{None}else{Some(&video)})).await.unwrap();
            if matches!(mode,"public"|"unlisted"){
                let job=publisher.claim(&g).await.unwrap()[0].clone();
                assert_eq!(job["phase"],"publish");
                assert!(publisher.gate(&g,id,job["lease_generation"].as_i64().unwrap(),serde_json::from_value(job["lease_token"].clone()).unwrap()).await.unwrap());
                publisher.result(event(&job,mode,"succeeded",Some(&video))).await.unwrap();
            }
        }
        let (p,pr):(String,String)=sqlx::query_as("SELECT p.state,pr.state FROM community_clips.publications p JOIN community_clips.projects pr USING(guild_id,project_id) WHERE p.guild_id='123' AND p.publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
        assert_eq!((p.as_str(),pr.as_str()),(expected_pub,expected_project),"mode={mode}");
        if matches!(mode,"failed"|"cancelled"){
            let gen:i64=sqlx::query_scalar("SELECT lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
            assert!(publisher.operator_action(&g,"42",&[],id,gen,"edit").await.is_ok());
        }
    }
    let public:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type='discord.announce'").fetch_one(pool).await.unwrap();
    assert_eq!(public,1);
}

#[tokio::test]
#[ignore = "requires throwaway central DB wrapper"]
async fn expired_effect_lease_blocks_project_and_deduplicates_incidents(){
    use dl_community_clips::publishing::Publisher;
    use sha2::{Digest,Sha256};
    let db=dl_central_db::test_pool().await.unwrap();
    let pool=db.pool();
    setup(pool,"123").await;
    let g=actor("123").guild_id;
    let project=Uuid::new_v4();let id=Uuid::new_v4();let upload=Uuid::new_v4();let token=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','publishing')").bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes) VALUES('123',$1,$2,1,'final_video','fixture',repeat('a',64),1)").bind(upload).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key,lease_generation) VALUES('123',$1,$2,repeat('a',64),'fixture','uploading','lease',1)").bind(id).bind(project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility,phase,lease_token_hash,lease_until) VALUES('123',$1,1,$2,'{}','{}','public','upload',$3,clock_timestamp()-interval '1 second')").bind(id).bind(upload).bind(Sha256::digest(token.as_bytes()).to_vec()).execute(pool).await.unwrap();
    sqlx::query("UPDATE community_clips.publication_lease_history SET effect_started=true WHERE guild_id='123' AND publication_id=$1").bind(id).execute(pool).await.unwrap();
    let publisher=Publisher::new(pool.clone());
    assert!(publisher.renew(&g,id,1,token,"upload").await.is_err());
    for _ in 0..2{assert!(publisher.claim(&g).await.unwrap().as_array().unwrap().is_empty())}
    let (state,gen):(String,i64)=sqlx::query_as("SELECT state,lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap();
    assert_eq!((state.as_str(),gen),("uncertain",2));
    assert_eq!(sqlx::query_scalar::<_,String>("SELECT state FROM community_clips.projects WHERE guild_id='123' AND project_id=$1").bind(project).fetch_one(pool).await.unwrap(),"blocked");
    for _ in 0..2{sqlx::query("INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code) VALUES('123',$1,$2,'lease_expired_uncertain')").bind(Uuid::new_v4()).bind(id).execute(pool).await.unwrap();}
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.rights_incidents WHERE guild_id='123' AND publication_id=$1 AND reason_code='lease_expired_uncertain' AND resolved_at IS NULL").bind(id).fetch_one(pool).await.unwrap(),1);
    let review=publisher.operator_action(&g,"42",&[],id,2,"inspect").await.unwrap();
    let rid:Uuid=serde_json::from_value(review["review_id"].clone()).unwrap();
    let task=publisher.review_jobs(&g).await.unwrap()[0].clone();
    assert_eq!(task["source_generation"],1);
    assert!(task["video_id"].is_null());
    assert!(publisher.review_result(&g,rid,id,1,Some("Recovered01"),Some("private"),"succeeded").await.is_err());
    assert_eq!(publisher.review_result(&g,rid,id,2,Some("Recovered01"),Some("private"),"succeeded").await.unwrap()["accepted"],true);
    assert_eq!(sqlx::query_scalar::<_,Option<String>>("SELECT video_id FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(id).fetch_one(pool).await.unwrap().as_deref(),Some("Recovered01"));
    assert!(publisher.claim(&g).await.unwrap().as_array().unwrap().is_empty());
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
    assert!(submission::submit(pool, &a, "submit-2", &input, resolved)
        .await
        .is_err());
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
    use dl_community_clips::editor::{Editor,ClipFilter,Command};
    use serde_json::json;
    let db=dl_central_db::test_pool().await.unwrap();
    let pool=db.pool();
    setup(pool,"123").await;
    let a=actor("123");
    let store=Store::new(pool.clone());
    let grant=store.grant(&a,GrantCommand{mode:Mode::Auto,license_version:"fixture-v1".into(),history_from:None,accept:true},"g07-grant").await.unwrap();
    let id=Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title) VALUES('123','twitch','secret-fixture','123','2132205352',now(),'secret-title')").execute(pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','secret-fixture',$2,$3,'active','inbox','metadata')").bind(id).bind(grant).bind(json!({"name":"secret-credit"})).execute(pool).await.unwrap();
    let ed=Editor::new(pool.clone());
    assert_eq!(ed.clip(&a,id).await.unwrap()["source_id"],"secret-fixture");
    let project=ed.command(&a,"g07-project",Command::Create{title:"fixture project".into()}).await.unwrap();
    let pid=Uuid::parse_str(project["project_id"].as_str().unwrap()).unwrap();
    let revision=project["revision"].as_u64().unwrap();
    let add=Command::Add{project:pid,clip_id:id,note:Some("secret-note".into()),position:None,revision};
    ed.command(&a,"g07-add",add.clone()).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'").execute(pool).await.unwrap();
    store.revoke(&a,grant,"g07-revoke").await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true WHERE guild_id='123'").execute(pool).await.unwrap();
    let detail=ed.clip(&a,id).await.unwrap();
    for k in ["source_id","grant_id","credit","provider","creator_id","source"] {assert!(detail[k].is_null(),"{k}");}
    assert_eq!(detail["rights"],"revoked");
    let list=ed.clips(&a,ClipFilter::default()).await.unwrap();
    assert_eq!(list["items"][0],detail);
    assert_eq!(ed.clips(&a,ClipFilter{creator:Some("twitch:123".into()),..Default::default()}).await.unwrap()["items"],json!([]));
    assert!(!ed.project(&a,pid).await.unwrap().to_string().contains("secret-note"));
    assert!(!ed.command(&a,"g07-add",add).await.unwrap().to_string().contains("secret-note"));
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'").execute(pool).await.unwrap();
    sqlx::query("SELECT community_clips.erase_identity('twitch:123')").execute(pool).await.unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch' AND subject_id='twitch:123' AND acked_at IS NULL").fetch_one(pool).await.unwrap();
    assert_eq!(count,1);
    sqlx::query("SELECT community_clips.erase_identity('twitch:123')").execute(pool).await.unwrap();
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch'").fetch_one(pool).await.unwrap();
    assert_eq!(count,1);
    use axum::{body::{Body,to_bytes},extract::ConnectInfo,http::{Request,StatusCode}};
    use dl_community_clips::{central::Central,service::Service};
    use serde_json::Value;
    use tower::ServiceExt;
    let token="fixture-only-source-token-aaaaaaaaaaaa";
    let publisher_token="fixture-only-publisher-token-bbbbbbbbbbbb";
    let source=Service::new(Central::new(pool.clone()),actor("123").guild_id,token).unwrap().rights_only_router();
    let foreign=Service::new(Central::new(pool.clone()),actor("456").guild_id,token).unwrap().rights_only_router();
    let publisher=Service::new(Central::new(pool.clone()),actor("123").guild_id,publisher_token).unwrap().publisher_privacy_router();
    let request=|method:&str,path:&str,token:&str,payload:Value|{
        Request::builder().method(method).uri(format!("/internal/master/v1/community-clips{path}"))
            .header("Content-Type","application/json").header("X-Internal-Token",token)
            .header("X-Community-Clip-Actor","123").header("X-Idempotency-Key",Uuid::new_v4().to_string())
            .extension(ConnectInfo("127.0.0.1:12345".parse::<std::net::SocketAddr>().unwrap()))
            .body(Body::from(payload.to_string())).unwrap()
    };
    for path in ["/self/grants","/source-events","/self/submissions"]{
        assert_eq!(source.clone().oneshot(request("POST",path,token,json!({}))).await.unwrap().status(),StatusCode::FORBIDDEN);
    }
    let path="/privacy/erasure-events";
    assert_eq!(source.clone().oneshot(request("GET",path,publisher_token,Value::Null)).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(publisher.clone().oneshot(request("GET","/privacy/publisher-events",token,Value::Null)).await.unwrap().status(),StatusCode::FORBIDDEN);
    let res=source.clone().oneshot(request("GET",path,token,Value::Null)).await.unwrap();
    assert_eq!(res.status(),StatusCode::OK);
    let events:Value=serde_json::from_slice(&to_bytes(res.into_body(),65536).await.unwrap()).unwrap();
    let event=&events["data"]["events"][0];
    assert_eq!(event["subject_id"],"twitch:123");
    let ack=json!({"event_id":event["event_id"],"subject_hash":event["subject_hash"]});
    let ack_path="/privacy/erasure-ack";
    assert!(!foreign.oneshot(request("POST",ack_path,token,ack.clone())).await.unwrap().status().is_success());
    for _ in 0..2{
        assert!(source.clone().oneshot(request("POST",ack_path,token,ack.clone())).await.unwrap().status().is_success());
    }
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer='twitch' AND subject_id IS NULL AND acked_at IS NOT NULL").fetch_one(pool).await.unwrap();
    assert_eq!(n,1);
}

#[tokio::test]
#[ignore = "requires private socket database wrapper"]
async fn sqlx_upgrade_and_checksum() {
    use sqlx::{postgres::{PgConnectOptions,PgPoolOptions},migrate::{Migrator,MigrateError}};
    use std::{str::FromStr,borrow::Cow,path::Path};
    let dsn=std::env::var("CENTRAL_TEST_DSN").unwrap();
    assert!(dsn.contains("host=%2Ftmp%2Fcommunity-clips-full-"),"only private fixture socket");
    let options=PgConnectOptions::from_str(&dsn).unwrap();
    let admin=PgPoolOptions::new().max_connections(1).connect_with(options.clone()).await.unwrap();
    let dbname=format!("ccs_upgrade_{}",Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {dbname}")).execute(&admin).await.unwrap();
    let pool=PgPoolOptions::new().max_connections(1).connect_with(options.database(&dbname)).await.unwrap();
    let dir=Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-central-db/migrations");
    let mut baseline=Migrator::new(dir.as_path()).await.unwrap();
    baseline.migrations=Cow::Owned(baseline.iter().filter(|m|m.version<=20261125133000).cloned().collect());
    baseline.run(&pool).await.unwrap();
    setup(&pool,"123").await;
    let integrated=Migrator::new(dir.as_path()).await.unwrap();
    integrated.run(&pool).await.unwrap();
    integrated.run(&pool).await.unwrap();
    let n:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.guild_settings WHERE guild_id='123'").fetch_one(&pool).await.unwrap();
    assert_eq!(n,1);
    for m in integrated.iter(){
        let actual:Vec<u8>=sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=$1 AND success").bind(m.version).fetch_one(&pool).await.unwrap();
        assert_eq!(actual,m.checksum.as_ref(),"version {}",m.version);
    }
    let version=20261125133000i64;
    let checksum:Vec<u8>=sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=$1").bind(version).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET checksum=decode(repeat('00',48),'hex') WHERE version=$1").bind(version).execute(&pool).await.unwrap();
    assert!(matches!(integrated.run(&pool).await,Err(MigrateError::VersionMismatch(v)) if v==version));
    sqlx::query("UPDATE _sqlx_migrations SET checksum=$2 WHERE version=$1").bind(version).bind(checksum).execute(&pool).await.unwrap();
    integrated.run(&pool).await.unwrap();
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {dbname} WITH (FORCE)")).execute(&admin).await.unwrap();
}


#[tokio::test]
#[ignore = "requires private database"]
async fn catalog_search_tags_bulk_and_assignment(){
 use dl_community_clips::editor::{Editor,ClipFilter,Command,ClipRevision};
 use serde_json::json;
 let db=dl_central_db::test_pool().await.unwrap();let p=db.pool();setup(p,"123").await;setup(p,"456").await;
 let a=actor("123");let ed=Editor::new(p.clone());let store=Store::new(p.clone());
 let grant=store.grant(&a,GrantCommand{mode:Mode::Auto,license_version:"fixture-v1".into(),history_from:None,accept:true},"cat-grant").await.unwrap();
 let first=Uuid::new_v4();let second=Uuid::new_v4();
 for (id,name) in [(first,"unique-needle"),(second,"unrelated")]{
  sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title) VALUES('123','twitch',$1,'123','2132205352',now(),$1)").bind(name).execute(p).await.unwrap();
  sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch',$2,$3,'{}','active','inbox','metadata')").bind(id).bind(name).bind(grant).execute(p).await.unwrap();
 }
 let cmd=Command::Annotate{clip:first,revision:1,tags:vec!["teamfight".into()],clip_note:"fixture-note".into()};
 let row=ed.command(&a,"annotate",cmd.clone()).await.unwrap();assert_eq!(row["tags"],json!(["teamfight"]));
 let q=ed.clips(&a,ClipFilter{search:Some("NEEDLE".into()),limit:Some(1),..Default::default()}).await.unwrap();assert_eq!(q["items"][0]["clip_id"],first.to_string());
 let q=ed.clips(&a,ClipFilter{tag:Some("teamfight".into()),..Default::default()}).await.unwrap();assert_eq!(q["items"].as_array().unwrap().len(),1);
 let rev=row["revision"].as_u64().unwrap();
 let wrong=Command::BulkClip{action:"save".into(),clips:vec![ClipRevision{clip_id:first,revision:rev},ClipRevision{clip_id:second,revision:0}]};
 assert!(ed.command(&a,"bad-bulk",wrong).await.is_err());assert_eq!(ed.clip(&a,first).await.unwrap()["editorial"],"inbox");
 let bulk=Command::BulkClip{action:"save".into(),clips:vec![ClipRevision{clip_id:first,revision:rev},ClipRevision{clip_id:second,revision:1}]};
 ed.command(&a,"bulk",bulk.clone()).await.unwrap();ed.command(&a,"bulk",bulk).await.unwrap();
 assert_eq!(ed.clip(&a,second).await.unwrap()["editorial"],"saved");
 let project=ed.command(&a,"project",Command::Create{title:"catalog".into()}).await.unwrap();
 let pid=Uuid::parse_str(project["project_id"].as_str().unwrap()).unwrap();
 let assigned=ed.command(&a,"assign",Command::Assign{project:pid,revision:project["revision"].as_u64().unwrap(),responsible:Some(Snowflake::try_from("42".to_owned()).unwrap())}).await.unwrap();
 assert_eq!(assigned["responsible_id"],"42");
 ed.command(&a,"add",Command::Add{project:pid,clip_id:first,note:None,position:None,revision:assigned["revision"].as_u64().unwrap()}).await.unwrap();
 assert_eq!(ed.clip(&a,first).await.unwrap()["project_uses"],1);
 store.revoke(&a,grant,"catalog-revoke").await.unwrap();
 let r=ed.clip(&a,first).await.unwrap();assert_eq!(r["tags"],json!([]));assert!(r["clip_note"].is_null());
 let q=ed.clips(&a,ClipFilter{search:Some("NEEDLE".into()),..Default::default()}).await.unwrap();assert_eq!(q["items"],json!([]));
 let replay=ed.command(&a,"annotate",cmd).await.unwrap();assert!(replay["clip_note"].is_null());
}
