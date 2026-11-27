//! FIX-02 integration fixture. All provider traffic is confined to loopback.
use super::{a, c, c_media_wiring, e, review, LocalCentral, Members, Runtime};
use axum::{
    body::{to_bytes, Body},
    extract::Request,
    http::StatusCode,
    response::IntoResponse,
    Extension, Json, Router,
};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use tower::ServiceExt;

struct LoopbackFetch(std::net::SocketAddr);
impl e::ingress::Fetch for LoopbackFetch {
    fn fetch(
        &self,
        url: &reqwest::Url,
        expected: u64,
        max: u64,
        out: &mut dyn Write,
        gate: &dyn e::Gate,
        check: &e::Check<'_>,
    ) -> e::Result<()> {
        assert!(self.0.ip().is_loopback());
        assert_eq!(url.host_str(), Some("cdn.discordapp.com"));
        e::authorize(gate, check)?;
        if expected == 0 || expected > max {
            return Err(e::Error::Limit);
        }
        // Only the transport is substituted. Worker path validation, authority,
        // durable storage, probe and catalog attestation are production code.
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|_| e::Error::Provider)?;
        let mut response = client
            .get(format!("http://{}{}", self.0, url.path()))
            .send()
            .map_err(|_| e::Error::Provider)?;
        if response.status() != StatusCode::OK
            || response.content_length().is_some_and(|n| n != expected)
        {
            return Err(e::Error::Provider);
        }
        let mut buf = [0u8; 65536];
        let mut total = 0u64;
        loop {
            e::authorize(gate, check)?;
            let n = response.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > expected || total > max {
                return Err(e::Error::Limit);
            }
            out.write_all(&buf[..n])?;
        }
        if total != expected {
            return Err(e::Error::Invalid);
        }
        Ok(())
    }
}
pub(super) fn member(id: &str) -> Value {
    let mut m = serde_json::to_value(serenity::all::Member::default()).unwrap();
    m["user"]["id"] = json!(id);
    m["user"]["username"] = json!("Fixture");
    m["guild_id"] = json!("123");
    m["roles"] = json!([]);
    m
}
pub(super) fn modal(
    data: Value,
    interaction: &str,
    guild: &str,
    has_member: bool,
) -> serenity::all::Interaction {
    let m = member("321");
    serde_json::from_value(json!({
        "type":5, "id":interaction, "application_id":"7", "data":data,
        "guild_id":guild, "channel_id":"456", "token":"fixture-only",
        "version":1, "locale":"de", "guild_locale":"de", "entitlements":[],
        "attachment_size_limit":10000000, "member":if has_member {m.clone()} else {Value::Null},
        "user":m["user"].clone()
    }))
    .unwrap()
}
fn actor(id: &str) -> a::rights::Actor {
    a::rights::Actor {
        guild_id: a::contract::Snowflake::try_from("123".to_owned()).unwrap(),
        actor_id: a::contract::CreatorId::try_from(format!("discord:{id}")).unwrap(),
        discord_user_id: Some(a::contract::Snowflake::try_from(id.to_owned()).unwrap()),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    }
}
pub(super) fn router(
    runtime: &Runtime,
    addr: std::net::SocketAddr,
) -> Arc<dl_discord::InteractionRouter> {
    let mut router = dl_discord::InteractionRouter::new();
    c::register_c(
        &mut router,
        runtime.pool.clone(),
        c_media_wiring::DiscordImporter {
            worker: runtime.worker.clone(),
            fetch: Arc::new(LoopbackFetch(addr)),
            authority: runtime.authority.clone(),
        },
        runtime.resolver.clone(),
    );
    Arc::new(router)
}
pub(super) fn fixture(bytes: usize, path: &str) -> Value {
    let mut data: Value =
        serde_json::from_str(include_str!("../../../../fixtures/ccs-native-modal.json")).unwrap();
    data["resolved"]["attachments"]["432"]["size"] = json!(bytes);
    data["resolved"]["attachments"]["432"]["url"] = json!(format!(
        "https://cdn.discordapp.com/{path}/1/432/original.mp4?ex=ffffffff&hm=fixture"
    ));
    data
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn native_discord_upload_to_reviewed_catalog() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool().clone();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true),('456','99',false)").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions(guild_id,version,wording,wording_hash,approved_at) VALUES('123','ddc-v1','fixture-only',sha256(convert_to('fixture-only','UTF8')),clock_timestamp())").execute(&pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET current_license_version='ddc-v1' WHERE guild_id='123'").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified) VALUES('123','456','789','https://example.invalid/terms',48,10000000,true)").execute(&pool).await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("fixture.mp4");
    assert!(std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=size=1280x720:rate=10:color=blue",
            "-t",
            "0.5",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p"
        ])
        .arg(&video)
        .status()
        .unwrap()
        .success());
    let bytes = std::fs::read(video).unwrap();
    let size = bytes.len();
    let downloads = Arc::new(AtomicUsize::new(0));
    let replies = Arc::new(Mutex::new(Vec::<String>::new()));
    let d = downloads.clone();
    let r = replies.clone();
    let sim = Router::new().fallback(move |req: Request| {
        let bytes = bytes.clone();
        let d = d.clone();
        let r = r.clone();
        async move {
            let path = req.uri().path().to_owned();
            if path.starts_with("/attachments/") || path.starts_with("/ephemeral-attachments/") {
                d.fetch_add(1, Ordering::SeqCst);
                return ([("content-type", "video/mp4")], bytes).into_response();
            }
            if path.ends_with("/guilds/123/members/42") || path.ends_with("/guilds/123/members/321")
            {
                return Json(member(path.rsplit('/').next().unwrap())).into_response();
            }
            if path.contains("/interactions/") && path.ends_with("/callback") {
                return StatusCode::NO_CONTENT.into_response();
            }
            if path.contains("/webhooks/") {
                let data: Value =
                    serde_json::from_slice(&to_bytes(req.into_body(), 65536).await.unwrap())
                        .unwrap();
                if let Some(content) = data["content"].as_str() {
                    r.lock().unwrap().push(content.to_owned());
                }
                let mut msg = serde_json::to_value(serenity::all::Message::default()).unwrap();
                msg["id"] = json!("987");
                msg["channel_id"] = json!("456");
                return Json(msg).into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, sim).await.unwrap() });
    let discord = dl_discord::DiscordAdapter::local_simulator(addr);
    discord
        .http
        .set_application_id(serenity::all::ApplicationId::new(7));
    let members = Arc::new(Members {
        discord: discord.clone(),
        guild: "123".into(),
        read_roles: vec![],
        membership_slots: Arc::new(tokio::sync::Semaphore::new(16)),
    });
    let authority = Arc::new(
        e::pg::PgAuthority::new(
            pool.clone(),
            tokio::runtime::Handle::current(),
            members.clone(),
            "123".into(),
        )
        .unwrap(),
    );
    let store = e::store::Store::new(dir.path().join("private"), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(std::sync::Arc::new(e::scan::HashCheckedScanner::new(
            std::sync::Arc::new(FixtureScanner),
            std::sync::Arc::new(FixtureHash),
        )));
    let worker = Arc::new(e::worker::MediaWorker {
        store: store.clone(),
        probe: e::probe::Sandbox {
            timeout_seconds: 30,
        },
    });
    let resolver = Arc::new(c_media_wiring::Resolver {
        worker: worker.clone(),
        authority: authority.clone(),
        links: None,
    });
    let central = Arc::new(LocalCentral {
        pool: pool.clone(),
        guild: a::contract::Snowflake::try_from("123".to_owned()).unwrap(),
        handle: tokio::runtime::Handle::current(),
    });
    let lifecycle = super::a_media_consumer::Lifecycle {
        authority: authority.clone(),
        store,
        orphan_ttl: 3600,
        upload_ttl: 3600,
    };
    let mut runtime = Runtime {
        guild: "123".into(),
        pool: pool.clone(),
        discord: discord.clone(),
        members,
        authority,
        worker,
        providers: Arc::new(e::worker::AuthorizedOriginals::default()),
        resolver,
        central,
        lifecycle,
        enabled: true,
        web_vote_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    for (i, path) in ["ephemeral-attachments", "attachments"].iter().enumerate() {
        let id = (654 + i).to_string();
        let data = fixture(size, path);
        dl_discord::dispatch::dispatch(
            &discord,
            &router(&runtime, addr),
            &modal(data.clone(), &id, "123", true),
        )
        .await;
        assert_eq!(downloads.load(Ordering::SeqCst), i + 1);
        assert!(replies
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("zur Prüfung eingereicht"));
        let op =
            e::worker::MediaWorker::discord_operation(&format!("discord:submission:{id}")).unwrap();
        // Read operation identity from the actual pending row instead of assuming
        // an attachment URL or caller-chosen ID identifies the catalog item.
        let pending:uuid::Uuid=sqlx::query_scalar("SELECT operation_id FROM community_clips.pending_submissions WHERE guild_id='123' AND clip_id IS NULL").fetch_one(&pool).await.unwrap();
        assert_eq!(pending, op);
        let receipt:(bool,bool)=sqlx::query_as("SELECT checksum IS NOT NULL, consumed FROM community_clips.media_submission_receipts WHERE guild_id='123' AND operation_id=$1").bind(pending).fetch_one(&pool).await.unwrap();
        assert_eq!(receipt, (true, false));
        // Simulate a restart of the durable store and replay an expired URL.
        let store = e::store::Store::new(dir.path().join("private"), 10_000_000, 50_000_000)
            .unwrap()
            .with_scanner(std::sync::Arc::new(e::scan::HashCheckedScanner::new(
                std::sync::Arc::new(FixtureScanner),
                std::sync::Arc::new(FixtureHash),
            )));
        runtime.worker = Arc::new(e::worker::MediaWorker {
            store,
            probe: e::probe::Sandbox {
                timeout_seconds: 30,
            },
        });
        runtime.resolver = Arc::new(c_media_wiring::Resolver {
            worker: runtime.worker.clone(),
            authority: runtime.authority.clone(),
            links: None,
        });
        let mut replay = data;
        replay["resolved"]["attachments"]["432"]["url"] = json!(format!(
            "https://cdn.discordapp.com/{path}/1/432/original.mp4?ex=1"
        ));
        dl_discord::dispatch::dispatch(
            &discord,
            &router(&runtime, addr),
            &modal(replay, &id, "123", true),
        )
        .await;
        assert_eq!(downloads.load(Ordering::SeqCst), i + 1);
        assert!(replies
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("zur Prüfung eingereicht"));
        let app = review::router(runtime.clone()).layer(Extension(a::dashboard::VerifiedSession {
            actor: actor("42"),
            csrf_token: "fixture-csrf".into(),
            expected_origin: "https://fixture.invalid".into(),
        }));
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/community-clips/review/{pending}/approve"))
            .header("content-type", "application/json")
            .header("x-csrf-token", "fixture-csrf")
            .header("origin", "https://fixture.invalid")
            .body(Body::from(r#"{"confirmed_deadlock":true}"#))
            .unwrap();
        assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);
        runtime.import_original_once().await.unwrap();
        let ready:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.guild_clips WHERE guild_id='123' AND provider='upload' AND asset='ready'").fetch_one(&pool).await.unwrap();
        assert_eq!(ready, (i + 1) as i64);
    }
    let mut bad = fixture(size, "attachments");
    bad["resolved"]["attachments"]["432"]["url"] =
        json!("https://cdn.discordapp.com/attachments/1/432/original.mp4?ex=1");
    dl_discord::dispatch::dispatch(
        &discord,
        &router(&runtime, addr),
        &modal(bad, "800", "123", true),
    )
    .await;
    let mut bad = fixture(size, "attachments");
    bad["components"][3]["component"]["values"] = json!([]);
    dl_discord::dispatch::dispatch(
        &discord,
        &router(&runtime, addr),
        &modal(bad, "801", "123", true),
    )
    .await;
    dl_discord::dispatch::dispatch(
        &discord,
        &router(&runtime, addr),
        &modal(fixture(size, "attachments"), "802", "456", true),
    )
    .await;
    dl_discord::dispatch::dispatch(
        &discord,
        &router(&runtime, addr),
        &modal(fixture(size, "attachments"), "803", "123", false),
    )
    .await;
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM community_clips.pending_submissions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 2);
    server.abort();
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
// Synthetic fixture only: never queries an external reputation service.
struct FixtureHash;
impl e::scan::HashReputation for FixtureHash {
    fn lookup(&self, _: &str) -> e::scan::Reputation {
        e::scan::Reputation::Harmless
    }
}
