use chrono::Utc;
use dl_community_clips::{contract::Snowflake, publishing::Publisher};
use dl_community_clips_media as e;
use dl_community_clips_publish_bridge::{ea::PgMediaAuthority, Authority, Kind, Request};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{io::Read, sync::Arc};
use uuid::Uuid;
struct Members;
#[async_trait::async_trait]
impl e::pg::Members for Members {
    async fn fresh(&self, g: &str, id: &str) -> e::Result<e::pg::Member> {
        if g == "123" && id == "42" {
            Ok(e::pg::Member {
                roles: vec![],
                dashboard_read: false,
            })
        } else {
            Err(e::Error::Forbidden)
        }
    }
}
fn evidence_keys() {
    static KEYS: std::sync::Once = std::sync::Once::new();
    KEYS.call_once(|| {
        dl_community_clips::rights::evidence::initialize(
            &format!("1;1:{}", "12".repeat(32)),
            &format!("1;1:{}", "34".repeat(32)),
        )
        .unwrap()
    });
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires private PostgreSQL fixture"]
async fn actual_a_renew_and_e_guarded_media() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool().clone();
    let g = Snowflake::try_from("123".to_string()).unwrap();
    let project = Uuid::new_v4();
    let clip = Uuid::new_v4();
    let grant = Uuid::new_v4();
    let publication = Uuid::new_v4();
    let upload = Uuid::new_v4();
    let thumbnail_upload = Uuid::new_v4();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("final.mp4");
    let thumb = temp.path().join("thumb.png");
    assert!(std::process::Command::new("/usr/bin/ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=1280x720:rate=10:color=blue",
            "-t",
            "0.3",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-y"
        ])
        .arg(&file)
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("/usr/bin/ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=1280x720:color=red",
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-y"
        ])
        .arg(&thumb)
        .status()
        .unwrap()
        .success());
    let bytes = std::fs::read(file).unwrap();
    let thumb_bytes = std::fs::read(thumb).unwrap();
    let store = e::store::Store::new(temp.path().join("storage"), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(std::sync::Arc::new(FixtureScanner));
    evidence_keys();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42'),('456','42')").execute(&pool).await.unwrap();
    let wording_hash:String=sqlx::query_scalar("INSERT INTO community_clips.license_versions(guild_id,version,wording,wording_hash,approved_at) VALUES('123','fixture','fixture',sha256(convert_to('fixture','UTF8')),clock_timestamp()) RETURNING encode(wording_hash,'hex')").fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) VALUES('123','fixture',1,decode($1,'hex'),clock_timestamp(),true)").bind(&wording_hash).execute(&pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture',target_channels=ARRAY['channel'] WHERE guild_id='123'").execute(&pool).await.unwrap();
    sqlx::query(
        "SELECT community_clips.observe_eligibility('123','twitch:123',true,clock_timestamp())",
    )
    .execute(&pool)
    .await
    .unwrap();
    let event = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key) VALUES('123',$1,$2,'grant','twitch:123','discord:42','auto','fixture',clock_timestamp(),1,'grant')").bind(event).bind(grant).execute(&mut *tx).await.unwrap();
    dl_community_clips::rights::attestation::RightsAttestation {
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
    let source_ref = Uuid::new_v4().to_string();
    let source_sha = "a".repeat(64);
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height,blob_ref,checksum) VALUES('123','twitch','fixture','123','2132205352',now(),'fixture',1280,720,$1,$2)").bind(&source_ref).bind(&source_sha).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','fixture',$2,'{}','active','selected','ready')").bind(clip).bind(grant).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state,revision) VALUES('123',$1,'fixture','ready',1)").bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES('123',$1,$2,$3,1)").bind(Uuid::new_v4()).bind(project).bind(clip).execute(&pool).await.unwrap();
    let s = store.clone();
    let auth = Arc::new(
        e::pg::PgAuthority::new(
            pool.clone(),
            tokio::runtime::Handle::current(),
            Arc::new(Members),
            "123".into(),
        )
        .unwrap(),
    );
    let gate = auth.clone();
    let video = bytes.clone();
    let image = thumb_bytes.clone();
    let (final_asset, thumbnail) = tokio::task::spawn_blocking(move || {
        let p = e::Principal {
            guild_id: "123".into(),
            actor_id: "discord:42".into(),
        };
        assert_eq!(
            e::api::Authority::project_revision(gate.as_ref(), &p, project).unwrap(),
            1
        );
        let install = |b: &[u8], kind: e::Kind, name: &str| {
            let req = e::store::CreateUpload {
                project_id: project,
                project_revision: 1,
                kind,
                filename: name.into(),
                size_bytes: b.len() as u64,
                sha256: Some(e::sha256(b)),
                operation_key: Uuid::new_v4(),
            };
            let u = s.create(&p, req, gate.as_ref()).unwrap();
            s.append(&p, project, u.upload_id, 0, b, gate.as_ref())
                .unwrap();
            s.complete(
                &p,
                project,
                u.upload_id,
                &e::probe::Sandbox {
                    timeout_seconds: 30,
                },
                gate.as_ref(),
            )
            .unwrap()
        };
        (
            install(&video, e::Kind::FinalVideo, "final.mp4"),
            install(&image, e::Kind::Thumbnail, "thumb.png"),
        )
    })
    .await
    .unwrap();
    sqlx::query(
        "UPDATE community_clips.project_items SET note='editorial note only' WHERE project_id=$1",
    )
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE community_clips.projects SET revision=2 WHERE project_id=$1")
        .bind(project)
        .execute(&pool)
        .await
        .unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT community_clips.upload_revision_valid('123',$1,1)"
    )
    .bind(project)
    .fetch_one(&pool)
    .await
    .unwrap());
    for (id, k, a) in [
        (upload, "final_video", &final_asset),
        (thumbnail_upload, "thumbnail", &thumbnail),
    ] {
        dl_community_clips::media::upload(
            &pool,
            &g,
            dl_community_clips::media::UploadAttestation {
                upload_id: id,
                project_id: project,
                project_revision: 1,
                kind: k.into(),
                sha256: a.checksum.clone(),
                asset_ref: a.asset_ref.to_string(),
                size_bytes: a.size_bytes.to_string(),
            },
        )
        .await
        .unwrap();
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.upload_current('123',$1,2,$2)"
        )
        .bind(project)
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap());
    }
    sqlx::query(
        "UPDATE community_clips.projects SET state='publishing',revision=3 WHERE project_id=$1",
    )
    .bind(project)
    .execute(&pool)
    .await
    .unwrap();
    let manifest = json!({"revision":2,"items":[{"clip_id":clip,"asset_ref":source_ref,"checksum":source_sha}]});
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key) VALUES('123',$1,$2,encode(sha256(convert_to($3::jsonb::text,'UTF8')),'hex'),'channel','queued','p')").bind(publication).bind(project).bind(&manifest).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,thumbnail_upload_id,manifest,metadata,requested_visibility,content_identity) VALUES('123',$1,3,$2,$3,$4,'{}','public',community_clips.project_content_identity('123',(SELECT project_id FROM community_clips.publications WHERE publication_id=$1)))").bind(publication).bind(upload).bind(thumbnail_upload).bind(&manifest).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publication_items VALUES('123',$1,$2,$3,1,'{}',1)")
        .bind(publication)
        .bind(clip)
        .bind(grant)
        .execute(&pool)
        .await
        .unwrap();
    let publisher = Publisher::new(pool.clone());
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    let generation = job["lease_generation"].as_i64().unwrap();
    let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
    assert_eq!(job["final_asset"]["sha256"], final_asset.checksum);
    assert_eq!(job["final_asset"]["bytes"], final_asset.size_bytes);
    assert_eq!(
        job["thumbnail_asset"]["asset_ref"],
        thumbnail.asset_ref.to_string()
    );
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()+interval '10 seconds' WHERE publication_id=$1").bind(publication).execute(&pool).await.unwrap();
    let until = publisher
        .renew(&g, publication, generation, token, "upload")
        .await
        .unwrap();
    assert!(until > Utc::now() + chrono::Duration::minutes(4));
    for (gen, tok, phase) in [
        (generation + 1, token, "upload"),
        (generation, Uuid::new_v4(), "upload"),
        (generation, token, "poll"),
    ] {
        assert!(publisher
            .renew(&g, publication, gen, tok, phase)
            .await
            .is_err());
    }
    assert!(sqlx::query("UPDATE community_clips.verified_uploads SET bytes=bytes+1 WHERE guild_id='123' AND upload_id=$1").bind(upload).execute(&pool).await.is_err());
    let auth = Arc::new(
        e::pg::PgAuthority::new(
            pool.clone(),
            tokio::runtime::Handle::current(),
            Arc::new(Members),
            "123".into(),
        )
        .unwrap(),
    );
    use axum::{
        body::{to_bytes, Body},
        extract::ConnectInfo,
        http::{Request as HttpRequest, StatusCode},
    };
    use dl_community_clips::central::Central;
    use dl_community_clips::service::Service;
    use tower::ServiceExt;
    let service_token = "fixture-publisher-token-bbbbbbbbbbbbbbbb";
    let app = Service::new(Central::new(pool.clone()), g.clone(), service_token)
        .unwrap()
        .publisher_router_with_assets(dl_community_clips_publish_bridge::ea::scoped_router(
            "123".into(),
            auth.clone(),
            store.clone(),
        ));
    let http = |path: String, token: &str, payload: serde_json::Value| {
        HttpRequest::builder()
            .method("POST")
            .uri(path)
            .header("Content-Type", "application/json")
            .header("X-Internal-Token", token)
            .extension(ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(payload.to_string()))
            .unwrap()
    };
    let asset_path = format!("/internal/master/v1/community-clips/publish-assets/{publication}");
    let renew_path =
        format!("/internal/master/v1/community-clips/publish-jobs/{publication}/renew");
    let asset = json!({"lease_generation":generation,"lease_token":token,"kind":"final_video","offset":"1","length":"16"});
    assert_eq!(
        app.clone()
            .oneshot(http(asset_path.clone(), "wrong", asset.clone()))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let res = app
        .clone()
        .oneshot(http(asset_path.clone(), service_token, asset.clone()))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["x-community-asset-ref"].to_str().unwrap(),
        final_asset.asset_ref.to_string()
    );
    assert_eq!(
        to_bytes(res.into_body(), 1024).await.unwrap().as_ref(),
        &bytes[1..17]
    );
    let renew = json!({"lease_generation":generation,"lease_token":token,"phase":"upload"});
    assert_eq!(
        app.clone()
            .oneshot(http(renew_path.clone(), "wrong", renew.clone()))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(app
        .clone()
        .oneshot(http(renew_path.clone(), service_token, renew.clone()))
        .await
        .unwrap()
        .status()
        .is_success());
    let stale = json!({"lease_generation":generation+1,"lease_token":token,"kind":"final_video"});
    assert!(!app
        .clone()
        .oneshot(http(asset_path.clone(), service_token, stale))
        .await
        .unwrap()
        .status()
        .is_success());
    let foreign = Service::new(
        Central::new(pool.clone()),
        Snowflake::try_from("456".to_owned()).unwrap(),
        service_token,
    )
    .unwrap()
    .publisher_router_with_assets(dl_community_clips_publish_bridge::ea::scoped_router(
        "456".into(),
        auth.clone(),
        store.clone(),
    ));
    assert!(!foreign
        .oneshot(http(asset_path.clone(), service_token, asset.clone()))
        .await
        .unwrap()
        .status()
        .is_success());
    let bridge = Arc::new(PgMediaAuthority {
        authority: auth,
        store,
    });
    let proof = Request {
        lease_generation: generation,
        lease_token: token,
        kind: Kind::FinalVideo,
        offset: None,
        length: None,
    };
    let b = bridge.clone();
    let expected = bytes.clone();
    tokio::task::spawn_blocking(move || {
        let binding = b.bind("123", publication, &proof).unwrap();
        assert_eq!(binding.sha256, format!("{:x}", Sha256::digest(&expected)));
        assert!(b.bind("456", publication, &proof).is_err());
        let mut r = b.open("123", publication, &proof, &binding).unwrap();
        let mut actual = vec![];
        r.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, expected);
    })
    .await
    .unwrap();
    assert!(publisher
        .gate(&g, publication, generation, token)
        .await
        .unwrap());
    let event = dl_community_clips::contract::Event {
        version: 1,
        event_id: Uuid::new_v4(),
        request_id: "fixture-poll".into(),
        guild_id: g.clone(),
        occurred_at: Utc::now(),
        payload: json!({"publication_id":publication,"lease_generation":generation,"lease_token":token,"visibility":"private","processing_status":"processing","video_id":"FixtureABCD"}),
    };
    publisher.result(event).await.unwrap();
    let job = publisher.claim(&g).await.unwrap()[0].clone();
    let generation = job["lease_generation"].as_i64().unwrap();
    let token: Uuid = serde_json::from_value(job["lease_token"].clone()).unwrap();
    assert_eq!(job["phase"], "poll");
    assert!(publisher
        .renew(&g, publication, generation, token, "poll")
        .await
        .is_ok());
    let b = bridge.clone();
    let expected = thumb_bytes.clone();
    tokio::task::spawn_blocking(move || {
        let proof = Request {
            lease_generation: generation,
            lease_token: token,
            kind: Kind::Thumbnail,
            offset: None,
            length: None,
        };
        let binding = b.bind("123", publication, &proof).unwrap();
        let mut r = b.open("123", publication, &proof, &binding).unwrap();
        let mut actual = vec![];
        r.read_to_end(&mut actual).unwrap();
        assert_eq!(actual, expected);
        let invalid = Request {
            kind: Kind::FinalVideo,
            ..proof
        };
        assert!(b.bind("123", publication, &invalid).is_err());
    })
    .await
    .unwrap();
    let b = bridge.clone();
    let mut reader = tokio::task::spawn_blocking(move || {
        let proof = Request {
            lease_generation: generation,
            lease_token: token,
            kind: Kind::Thumbnail,
            offset: None,
            length: None,
        };
        let binding = b.bind("123", publication, &proof).unwrap();
        b.open("123", publication, &proof, &binding).unwrap()
    })
    .await
    .unwrap();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key) SELECT guild_id,$1,grant_id,'revoke',creator_id,'discord:42',mode,license_version,effective_from,2,'revoke' FROM community_clips.effective_grants WHERE grant_id=$2").bind(Uuid::new_v4()).bind(grant).execute(&pool).await.unwrap();
    assert!(!app.clone().oneshot(http(asset_path.clone(),service_token,json!({"lease_generation":generation,"lease_token":token,"kind":"thumbnail","offset":"0","length":"8"}))).await.unwrap().status().is_success());
    assert!(publisher
        .renew(&g, publication, generation, token, "poll")
        .await
        .is_err());
    tokio::task::spawn_blocking(move || {
        let mut buf = [0u8; 32];
        assert!(reader.read(&mut buf).is_err());
    })
    .await
    .unwrap();
    sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE publication_id=$1").bind(publication).execute(&pool).await.unwrap();
    assert!(publisher
        .renew(&g, publication, generation, token, "upload")
        .await
        .is_err());
    let b = bridge.clone();
    tokio::task::spawn_blocking(move || {
        let proof = Request {
            lease_generation: generation,
            lease_token: token,
            kind: Kind::FinalVideo,
            offset: None,
            length: None,
        };
        assert!(b.bind("123", publication, &proof).is_err());
    })
    .await
    .unwrap();
    assert!(publisher
        .claim(&g)
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    let state: String = sqlx::query_scalar(
        "SELECT state FROM community_clips.publications WHERE publication_id=$1",
    )
    .bind(publication)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(matches!(state.as_str(), "uncertain" | "cancelled"));
}

struct FixtureScanner;
impl e::scan::Scanner for FixtureScanner {
    fn scan(&self, _: &std::path::Path, _: u64) -> e::scan::Verdict {
        e::scan::Verdict::Clean
    }
    fn available(&self) -> bool {
        true
    }
}

struct CountingMembers {
    calls: std::sync::atomic::AtomicUsize,
    reachable: std::sync::atomic::AtomicBool,
}
#[async_trait::async_trait]
impl e::pg::Members for CountingMembers {
    async fn fresh(&self, g: &str, id: &str) -> e::Result<e::pg::Member> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if !self.reachable.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(e::Error::Provider);
        }
        Members.fresh(g, id).await
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires private PostgreSQL fixture"]
async fn recheck_takes_no_lookup_and_no_lock() {
    use e::Gate;
    use std::sync::atomic::Ordering;
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool().clone();
    let project = Uuid::new_v4();
    let clip = Uuid::new_v4();
    let grant = Uuid::new_v4();
    evidence_keys();
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_at=clock_timestamp(),verified_through=required_through WHERE singleton").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42')")
        .execute(&pool)
        .await
        .unwrap();
    let wording_hash:String=sqlx::query_scalar("INSERT INTO community_clips.license_versions(guild_id,version,wording,wording_hash,approved_at) VALUES('123','fixture','fixture',sha256(convert_to('fixture','UTF8')),clock_timestamp()) RETURNING encode(wording_hash,'hex')").fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_attestation_policies(guild_id,license_version,revision,wording_hash,approved_at,active) VALUES('123','fixture',1,decode($1,'hex'),clock_timestamp(),true)").bind(&wording_hash).execute(&pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture',target_channels=ARRAY['channel'] WHERE guild_id='123'").execute(&pool).await.unwrap();
    sqlx::query(
        "SELECT community_clips.observe_eligibility('123','twitch:123',true,clock_timestamp())",
    )
    .execute(&pool)
    .await
    .unwrap();
    let event = Uuid::new_v4();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key) VALUES('123',$1,$2,'grant','twitch:123','discord:42','auto','fixture',clock_timestamp(),1,'grant')").bind(event).bind(grant).execute(&mut *tx).await.unwrap();
    dl_community_clips::rights::attestation::RightsAttestation {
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
    let source_ref = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,width,height,blob_ref,checksum) VALUES('123','twitch','fixture','123','2132205352',now(),'fixture',1280,720,$1,$2)").bind(source_ref.to_string()).bind("a".repeat(64)).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'twitch','fixture',$2,'{}','active','selected','ready')").bind(clip).bind(grant).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state,revision) VALUES('123',$1,'fixture','ready',1)").bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.project_items(guild_id,item_id,project_id,clip_id,position) VALUES('123',$1,$2,$3,1)").bind(Uuid::new_v4()).bind(project).bind(clip).execute(&pool).await.unwrap();
    let members = Arc::new(CountingMembers {
        calls: Default::default(),
        reachable: std::sync::atomic::AtomicBool::new(true),
    });
    let auth = Arc::new(
        e::pg::PgAuthority::new(
            pool.clone(),
            tokio::runtime::Handle::current(),
            members.clone(),
            "123".into(),
        )
        .unwrap(),
    );
    let p = e::Principal {
        guild_id: "123".into(),
        actor_id: "discord:42".into(),
    };
    let upload = Target {
        action: e::Action::Upload,
        resource: project,
        revision: Some(1),
        asset: None,
    };
    let preview = Target {
        action: e::Action::Preview,
        resource: clip,
        revision: Some(1),
        asset: Some(source_ref),
    };
    let (gate, principal) = (auth.clone(), p.clone());
    tokio::task::spawn_blocking(move || {
        assert_eq!(
            e::api::Authority::project_revision(gate.as_ref(), &principal, project).unwrap(),
            1
        );
        gate.allowed(&upload.check(&principal)).unwrap();
        gate.allowed(&preview.check(&principal)).unwrap();
    })
    .await
    .unwrap();
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *holder)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM community_clips.guild_settings WHERE guild_id='123' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    members.reachable.store(false, Ordering::SeqCst);
    let before = members.calls.load(Ordering::SeqCst);
    let (gate, principal) = (auth.clone(), p.clone());
    let rechecked = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tokio::task::spawn_blocking(move || {
            (
                gate.recheck(&upload.check(&principal)),
                gate.recheck(&preview.check(&principal)),
            )
        }),
    )
    .await
    .expect("recheck waited on a row lock or the privacy fence")
    .unwrap();
    assert!(rechecked.0.is_ok(), "{:?}", rechecked.0);
    assert!(rechecked.1.is_ok(), "{:?}", rechecked.1);
    assert_eq!(members.calls.load(Ordering::SeqCst), before);
    let mut snapshot = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION READ ONLY")
        .execute(&mut *snapshot)
        .await
        .unwrap();
    sqlx::query("SET LOCAL lock_timeout='2s'")
        .execute(&mut *snapshot)
        .await
        .unwrap();
    let manifest: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT community_clips.project_manifest('123',$1,1)")
            .bind(project)
            .fetch_one(&mut *snapshot)
            .await
            .unwrap();
    assert!(manifest.is_some());
    let publication: bool =
        sqlx::query_scalar("SELECT community_clips.publication_use_gate('123',$1)")
            .bind(Uuid::new_v4())
            .fetch_one(&mut *snapshot)
            .await
            .unwrap();
    assert!(!publication);
    snapshot.rollback().await.unwrap();
    holder.rollback().await.unwrap();
    let gate = auth.clone();
    let denied = tokio::task::spawn_blocking(move || {
        gate.recheck(&upload.check(&e::Principal {
            guild_id: "123".into(),
            actor_id: "discord:77".into(),
        }))
    })
    .await
    .unwrap();
    assert!(denied.is_err());
}
#[derive(Clone, Copy)]
struct Target {
    action: e::Action,
    resource: Uuid,
    revision: Option<u64>,
    asset: Option<Uuid>,
}
impl Target {
    fn check<'a>(&self, p: &'a e::Principal) -> e::Check<'a> {
        e::Check {
            principal: p,
            action: self.action,
            resource: self.resource,
            revision: self.revision,
            asset: self.asset,
            lease: None,
        }
    }
}
