//! Real router/session/DB/Discord adapter and Mux, loopback-only fixture APIs.
use super::super::{a_media_consumer::Lifecycle, c_media_wiring, fanout, LocalCentral, Members};
use super::*;
use axum::{
    body::{to_bytes, Body},
    http::Request as HttpRequest,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

// Reuse the same actual Rust privacy test in the full host fixture.
#[path = "../../../../crates/dl-community/tests/ccs_privacy_runtime.rs"]
mod nonowner_privacy;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn studio_local_host_auth_and_fanout() {
    let db = dl_central_db::test_pool().await.unwrap();
    let pool = db.pool().clone();
    // The test owns this disposable database; simulate a verified restore only here.
    sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=false, verified_through=required_through, verified_at=clock_timestamp() WHERE singleton").execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.guild_settings(guild_id,owner_id,enabled) VALUES('123','42',true),('456','99',false)").execute(&pool).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let external = Arc::new(AtomicUsize::new(0));
    let counts = calls.clone();
    let effects = external.clone();
    let mode = Arc::new(AtomicUsize::new(0));
    let m = mode.clone();
    let member_calls = Arc::new(AtomicUsize::new(0));
    let mc = member_calls.clone();
    let fixture_pool = pool.clone();
    let oauth_user = Arc::new(AtomicUsize::new(42));
    let fixture_user = oauth_user.clone();
    let simulator=Router::new().fallback(move |req:Request| {
        let counts=counts.clone();let effects=effects.clone();let m=m.clone();let mc=mc.clone();let fp=fixture_pool.clone();let fu=fixture_user.clone();
        async move{
            let path=req.uri().path().to_string();
            match path.as_str(){
                // Test-only simulator control, bound to loopback, never in product router.
                "/fixture/control/0"|"/fixture/control/1"|"/fixture/control/2"=>{
                    let phase=path.rsplit('/').next().unwrap().parse::<usize>().unwrap();
                    m.store(phase,Ordering::SeqCst);
                    sqlx::query("UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='123'").execute(&fp).await.unwrap();
                    Json(json!({"member_calls":mc.load(Ordering::SeqCst)})).into_response()
                }
                "/fixture/stats"=>Json(json!({"member_calls":mc.load(Ordering::SeqCst)})).into_response(),
                "/internal/v1/discord/initiate"=>{
                    if req.headers().get("X-Internal-Token").and_then(|v|v.to_str().ok())!=Some("fixture-relay-token-only-aaaaaaaaaaa"){return StatusCode::FORBIDDEN.into_response()}
                    counts.fetch_add(1,Ordering::SeqCst);
                    Json(json!({"authorize_url":"https://discord.com/oauth2/authorize?state=fixture","state_id":"fixture"})).into_response()
                }
                "/internal/v1/discord/consume-result"=>{
                    if req.headers().get("X-Internal-Token").and_then(|v|v.to_str().ok())!=Some("fixture-relay-token-only-aaaaaaaaaaa"){return StatusCode::FORBIDDEN.into_response()}
                    counts.fetch_add(1,Ordering::SeqCst);
                    Json(json!({"discord_id":fu.load(Ordering::SeqCst).to_string(),"discord_name":"Fixture"})).into_response()
                }
                _ if path.ends_with("/guilds/123/members/42") || path.ends_with("/guilds/123/members/43")=>{
                    mc.fetch_add(1,Ordering::SeqCst);
                    if m.load(Ordering::SeqCst)==1{return (StatusCode::SERVICE_UNAVAILABLE,Json(json!({"code":0,"message":"fixture outage"}))).into_response()}
                    if m.load(Ordering::SeqCst)==2{return (StatusCode::TOO_MANY_REQUESTS,Json(json!({"message":"rate limited","retry_after":0.1,"global":false}))).into_response()}
                    let mut value=serde_json::to_value(serenity::all::Member::default()).unwrap();
                    value["user"]["id"]=json!(path.rsplit('/').next().unwrap());value["user"]["username"]=json!("Fixture");value["roles"]=json!([]);
                    Json(value).into_response()
                }
                _ if path.ends_with("/channels/333")=>{
                    if m.load(Ordering::SeqCst)==3{return (StatusCode::SERVICE_UNAVAILABLE,Json(json!({"code":0,"message":"fixture channel outage"}))).into_response()}
                    Json(json!({"id":"333","guild_id":"123","type":0,"name":"fixture-private","position":0,"permission_overwrites":[{"id":"123","type":0,"allow":"0","deny":"1024"}],"nsfw":false})).into_response()
                }
                _ if path.ends_with("/channels/333/messages")=>{
                    effects.fetch_add(1,Ordering::SeqCst);
                    let body=to_bytes(req.into_body(),65536).await.unwrap();let body:Value=serde_json::from_slice(&body).unwrap();
                    assert!(body["content"].as_str().unwrap().contains("Studio-Referenz"));
                    assert_eq!(body["allowed_mentions"]["parse"],json!([]));
                    let mut msg=serde_json::to_value(serenity::all::Message::default()).unwrap();
                    msg["id"]=json!("444");msg["channel_id"]=json!("333");msg["content"]=body["content"].clone();
                    Json(msg).into_response()
                }
                _=>{effects.fetch_add(1,Ordering::SeqCst);(StatusCode::NOT_FOUND,Json(json!({"code":10007,"message":"fixture not found"}))).into_response()}
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, simulator).await.unwrap() });
    let discord = dl_discord::DiscordAdapter::local_simulator(addr);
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
    let dir = tempfile::tempdir().unwrap();
    let store = e::store::Store::new(dir.path().join("private"), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(std::sync::Arc::new(FixtureScanner));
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
    let guild = Snowflake::try_from("123".to_string()).unwrap();
    let central = Arc::new(LocalCentral {
        pool: pool.clone(),
        guild: guild.clone(),
        handle: tokio::runtime::Handle::current(),
    });
    let lifecycle = Lifecycle {
        authority: authority.clone(),
        store,
        orphan_ttl: 3600,
        upload_ttl: 3600,
    };
    let runtime = Runtime {
        guild: "123".into(),
        pool: pool.clone(),
        discord: discord.clone(),
        members,
        authority,
        worker,
        providers: Arc::new(e::worker::AuthorizedOriginals::default()),
        resolver,
        central,
        lifecycle: lifecycle.clone(),
        enabled: true,
        web_vote_ready: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let origin = "https://admin.deutsche-deadlock-community.de";
    let h = Host {
        runtime: runtime.clone(),
        relay: dl_webcore::dashboard::DashboardClient::new(
            format!("http://{addr}"),
            Some("fixture-relay-token-only-aaaaaaaaaaa".into()),
            None,
        ),
        origin: origin.into(),
        editorial: true,
    };
    let user = build(
        Host {
            origin: USER_ORIGIN.into(),
            editorial: false,
            ..h.clone()
        },
        None,
    )
    .unwrap();
    // Same-origin audience separation must remain effective even when the same
    // browser sends both __Host cookies to either listener.
    let same_origin_studio = Host {
        origin: USER_ORIGIN.into(),
        ..h.clone()
    };
    let same_origin_self = Host {
        origin: USER_ORIGIN.into(),
        editorial: false,
        ..h.clone()
    };
    let fixture_secret = token();
    assert_ne!(
        same_origin_studio.session_cookie(),
        same_origin_self.session_cookie()
    );
    assert_ne!(
        same_origin_studio.oauth_cookie(),
        same_origin_self.oauth_cookie()
    );
    assert_ne!(
        same_origin_studio.callback_path(),
        same_origin_self.callback_path()
    );
    assert_ne!(
        bound_hash(&same_origin_studio, "session", &fixture_secret),
        bound_hash(&same_origin_self, "session", &fixture_secret)
    );
    assert_ne!(
        csrf_token(&same_origin_studio, &fixture_secret),
        csrf_token(&same_origin_self, &fixture_secret)
    );
    let shared_app = build(
        same_origin_studio.clone(),
        Some((
            Arc::new(e::export::Signer::new(vec![7; 32]).unwrap()),
            10_000_000,
        )),
    )
    .unwrap();
    let shared_cookie = format!("{}={}", same_origin_self.session_cookie(), fixture_secret);
    let response = shared_app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri(same_origin_studio.session_path())
                .header("Host", "deutsche-deadlock-community.de")
                .header("Cookie", shared_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let app = build(
        h,
        Some((
            Arc::new(e::export::Signer::new(vec![7; 32]).unwrap()),
            10_000_000,
        )),
    )
    .unwrap();
    let req = |method: &str, path: &str, cookie: &str, csrf: &str, origin: &str, body: Value| {
        HttpRequest::builder()
            .method(method)
            .uri(path)
            .header(
                "Host",
                if origin == USER_ORIGIN {
                    "deutsche-deadlock-community.de"
                } else {
                    "admin.deutsche-deadlock-community.de"
                },
            )
            .header("Cookie", cookie)
            .header("X-CSRF-Token", csrf)
            .header("Origin", origin)
            .header("Content-Type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let boot = "/api/community-clips/v1/guilds/123/dashboard";
    assert_eq!(
        app.clone()
            .oneshot(req("GET", boot, "", "", "", Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let login = app
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/login",
            "",
            "",
            "",
            Value::Null,
        ))
        .await
        .unwrap();
    assert!(login.status().is_redirection());
    let nonce = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let callback = "/community-clips/oauth-complete?state_id=fixture";
    let bad = app
        .clone()
        .oneshot(req("GET", callback, "", "", "", Value::Null))
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::FORBIDDEN);
    let complete = app
        .clone()
        .oneshot(req("GET", callback, &nonce, "", "", Value::Null))
        .await
        .unwrap();
    assert!(complete.status().is_redirection());
    let session = complete
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| {
            v.to_str()
                .ok()
                .filter(|v| v.starts_with("__Host-ccs_session="))
        })
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(
        app.clone()
            .oneshot(req("GET", callback, &nonce, "", "", Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let response = app
        .clone()
        .oneshot(req("GET", boot, &session, "", "", Value::Null))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let data: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    let csrf = data["data"]["csrf_token"].as_str().unwrap();
    let stored: String = sqlx::query_scalar(
        "SELECT csrf_token FROM community_clips.admin_sessions WHERE guild_id='123'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_ne!(stored, csrf);
    assert_eq!(stored, csrf_hash(csrf));
    assert_eq!(
        user.clone()
            .oneshot(req(
                "GET",
                "/community-clips/session",
                &session,
                "",
                USER_ORIGIN,
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(matches!(
        user.clone()
            .oneshot(req("GET", boot, &session, "", USER_ORIGIN, Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));
    assert!(matches!(
        app.clone()
            .oneshot(req(
                "GET",
                "/community-clips/self/status",
                &session,
                "",
                "",
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
    ));
    assert!(permitted_origin(USER_ORIGIN, USER_ORIGIN, false));
    assert!(permitted_origin(USER_ORIGIN, USER_ORIGIN, true));
    assert!(!permitted_origin(
        "https://example.invalid",
        "https://other.invalid",
        true
    ));
    assert!(!canonical_origin("https://example.invalid/path"));
    let create = "/api/community-clips/v1/guilds/123/projects";
    assert_eq!(
        app.clone()
            .oneshot(req(
                "POST",
                create,
                &session,
                "",
                origin,
                json!({"title":"blocked"})
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.clone()
            .oneshot(req(
                "POST",
                create,
                &session,
                csrf,
                "https://example.invalid",
                json!({"title":"blocked"})
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert!(!app
        .clone()
        .oneshot(req(
            "GET",
            "/api/community-clips/v1/guilds/456/dashboard",
            &session,
            "",
            "",
            Value::Null
        ))
        .await
        .unwrap()
        .status()
        .is_success());
    assert_eq!(
        app.clone()
            .oneshot(req(
                "GET",
                "/community-clips/owner/config",
                &session,
                "",
                "",
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    // Real E storage reservations, not a manually asserted health flag.
    // Only the fixture authorizer is synthetic; the store, monitor, episode,
    // inbox, retry and Discord delivery below are actual production functions.
    let reserved = runtime.worker.store.clone();
    tokio::task::spawn_blocking(move || {
        let p = e::Principal {
            guild_id: "123".into(),
            actor_id: "discord:42".into(),
        };
        let project = Uuid::new_v4();
        let gate = ReservationFixtureGate(project);
        for _ in 0..5 {
            reserved
                .create(
                    &p,
                    e::store::CreateUpload {
                        project_id: project,
                        project_revision: 1,
                        kind: e::Kind::FinalVideo,
                        filename: "fixture.mp4".into(),
                        size_bytes: 9_100_000,
                        sha256: None,
                        operation_key: Uuid::new_v4(),
                    },
                    &gate,
                )
                .unwrap();
        }
        assert_eq!(
            reserved.storage_health("123").unwrap()["guild_reserved_bytes"],
            "45500000"
        );
    })
    .await
    .unwrap();
    super::super::team::monitor(&runtime).await.unwrap();
    super::super::team::monitor(&runtime).await.unwrap();
    assert!(sqlx::query_scalar::<_,bool>("SELECT active FROM community_clips.health_episodes WHERE guild_id='123' AND code='storage_budget'").fetch_one(&pool).await.unwrap());
    {
        let ul = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let al = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ua = ul.local_addr().unwrap();
        let aa = al.local_addr().unwrap();
        let uc = user.clone();
        let ac = app.clone();
        let u = tokio::spawn(async move { axum::serve(ul, uc).await.unwrap() });
        let a = tokio::spawn(async move { axum::serve(al, ac).await.unwrap() });
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let d = tempfile::tempdir().unwrap();
        let cf = d.path().join("Caddyfile");
        std::fs::write(&cf,format!("{{\n admin off\n auto_https off\n}}\nhttp://:{port} {{\n bind 127.0.0.1\n @admin host admin.deutsche-deadlock-community.de\n handle @admin {{\n  reverse_proxy {aa}\n }}\n @user host deutsche-deadlock-community.de\n handle @user {{\n  reverse_proxy {ua}\n }}\n handle {{\n  respond 404\n }}\n}}\n")).unwrap();
        let mut proxy = tokio::process::Command::new("/usr/bin/caddy")
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(&cf)
            .env("HOME", d.path())
            .env("XDG_DATA_HOME", d.path())
            .env("XDG_CONFIG_HOME", d.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut up = false;
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                up = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(up);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let proxied = |host: &str, path: &str, cookie: &str| {
            http.get(format!("http://127.0.0.1:{port}{path}"))
                .header("Host", host)
                .header("Cookie", cookie)
        };
        assert_eq!(
            proxied("admin.deutsche-deadlock-community.de", boot, &session)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            200
        );
        assert!(matches!(
            proxied("deutsche-deadlock-community.de", boot, &session)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            403 | 404
        ));
        assert_eq!(
            proxied("untrusted.invalid", boot, &session)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16(),
            404
        );
        proxy.kill().await.unwrap();
        let _ = proxy.wait().await;
        // Retain the legacy dual-host HTTP assertions above; exercise the actual
        // same-origin audience split through the TLS reverse proxy below.
        let sl = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sa = sl.local_addr().unwrap();
        let same_origin_server =
            tokio::spawn(async move { axum::serve(sl, shared_app).await.unwrap() });
        let cert = d.path().join("fixture.crt");
        let key = d.path().join("fixture.key");
        assert!(tokio::process::Command::new("/usr/bin/openssl").args(["req","-x509","-newkey","rsa:2048","-nodes","-days","1","-subj","/CN=fixture.invalid","-addext","subjectAltName=DNS:admin.deutsche-deadlock-community.de,DNS:deutsche-deadlock-community.de","-out"]).arg(&cert).arg("-keyout").arg(&key).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().await.unwrap().success());
        std::fs::write(&cf,format!("{{\n admin off\n auto_https off\n}}\nhttps://:{port} {{\n bind 127.0.0.1\n tls {} {}\n @studio {{\n  host deutsche-deadlock-community.de\n  path /community-clips/studio/* /community-clips/123/* /community-clips/team/* /community-clips/owner/* /community-clips/review/* /api/community-clips/v1/*\n }}\n handle @studio {{\n  reverse_proxy {sa} {{\n   header_up -Forwarded\n   header_up -X-Forwarded-Host\n   flush_interval -1\n  }}\n }}\n @self {{\n  host deutsche-deadlock-community.de\n  path /community-clips/login /community-clips/oauth-complete /community-clips/session /community-clips/logout /community-clips/self/* /community-clips/submit/api/* /community-clips/vote/api/*\n }}\n handle @self {{\n  reverse_proxy {ua} {{\n   header_up -Forwarded\n   header_up -X-Forwarded-Host\n  }}\n }}\n handle {{\n  respond 404\n }}\n}}\n",cert.display(),key.display())).unwrap();
        let mut tls = tokio::process::Command::new("/usr/bin/caddy")
            .args(["run", "--adapter", "caddyfile", "--config"])
            .arg(&cf)
            .env("HOME", d.path())
            .env("XDG_DATA_HOME", d.path())
            .env("XDG_CONFIG_HOME", d.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut up = false;
        for _ in 0..100 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                up = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(up);
        let mut browser = tokio::process::Command::new("/usr/bin/timeout")
            .arg("210s")
            .arg("node")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/src/community_clips_runtime/host_browser.cjs"
            ))
            .arg(port.to_string())
            .arg(addr.port().to_string())
            .env("HOME", d.path())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        assert!(browser.wait().await.unwrap().success());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.audit WHERE guild_id='123' AND action='team_alert.ack'").fetch_one(&pool).await.unwrap(),1);
        tls.kill().await.unwrap();
        let _ = tls.wait().await;
        u.abort();
        a.abort();
        same_origin_server.abort();
    }
    // Ten independent concurrent requests through the actual host middleware.
    for (phase, expected) in [
        (0, StatusCode::OK),
        (1, StatusCode::SERVICE_UNAVAILABLE),
        (2, StatusCode::SERVICE_UNAVAILABLE),
        (0, StatusCode::OK),
    ] {
        mode.store(phase, Ordering::SeqCst);
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..10 {
            let app = app.clone();
            let r = req("GET", boot, &session, "", "", Value::Null);
            set.spawn(async move { app.oneshot(r).await.unwrap().status() });
        }
        tokio::time::timeout(std::time::Duration::from_secs(12), async {
            while let Some(r) = set.join_next().await {
                assert_eq!(r.unwrap(), expected);
            }
        })
        .await
        .unwrap();
    }
    let login = user
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/login",
            "",
            "",
            USER_ORIGIN,
            Value::Null,
        ))
        .await
        .unwrap();
    assert!(login.status().is_redirection());
    let unonce = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert_eq!(
        app.clone()
            .oneshot(req("GET", callback, &unonce, "", "", Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let ucomplete = user
        .clone()
        .oneshot(req("GET", callback, &unonce, "", USER_ORIGIN, Value::Null))
        .await
        .unwrap();
    assert!(ucomplete.status().is_redirection());
    let usession = ucomplete
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| {
            v.to_str()
                .ok()
                .filter(|v| v.starts_with("__Host-ccs_session="))
        })
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    assert_ne!(usession, session);
    assert_eq!(
        user.clone()
            .oneshot(req(
                "GET",
                "/community-clips/session",
                &usession,
                "",
                USER_ORIGIN,
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(req("GET", boot, &usession, "", "", Value::Null))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    // Concurrent read fences do not serialize; exclusive erasure cannot pass them.
    let mut read1 = pool.begin().await.unwrap();
    let mut read2 = pool.begin().await.unwrap();
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *read1)
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        sqlx::query("SELECT community_clips.lock_privacy_read_fence()").execute(&mut *read2),
    )
    .await
    .unwrap()
    .unwrap();
    let ep = pool.clone();
    let erasure = tokio::spawn(async move {
        sqlx::query("SELECT community_clips.erase_identity('discord:999')")
            .execute(&ep)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!erasure.is_finished());
    read1.commit().await.unwrap();
    read2.commit().await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), erasure)
        .await
        .unwrap()
        .unwrap();
    let project = Uuid::new_v4();
    let pid = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('123',$1,'fixture','published')").bind(project).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,privacy,public_url,idempotency_key) VALUES('123',$1,$2,repeat('a',64),'fixture','public','public','https://example.invalid/fixture','fixture')").bind(pid).bind(project).execute(&pool).await.unwrap();
    let event = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES('123',$1,'fixture','publication.public',$2)").bind(event).bind(json!({"publication_id":pid})).execute(&pool).await.unwrap();
    let mux = fanout::Mux::new(pool.clone(), discord.clone(), lifecycle.clone());
    let worker = a::worker::Worker::new(pool.clone());
    assert!(worker.run_once(&guild, &mux).await.unwrap());
    let receipts:Vec<String>=sqlx::query_scalar("SELECT consumer FROM community_clips.delivery_log WHERE guild_id='123' AND event_id=$1 ORDER BY consumer").bind(event).fetch_all(&pool).await.unwrap();
    assert_eq!(
        receipts,
        vec![
            "community-clips-fanout-v1",
            "community-clips-ledger",
            "community-clips-media-retention"
        ]
    );
    assert!(!worker.run_once(&guild, &mux).await.unwrap());
    // No Discord effects are triggered by unverified events.
    let denied = Uuid::new_v4();
    sqlx::query("INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) VALUES('123',$1,'fixture','discord.announce',$2)").bind(denied).bind(json!({"publication_id":Uuid::new_v4()})).execute(&pool).await.unwrap();
    worker.run_once(&guild, &mux).await.unwrap();
    assert!(!sqlx::query_scalar::<_,bool>("SELECT delivered_at IS NOT NULL FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1").bind(denied).fetch_one(&pool).await.unwrap());
    assert_eq!(external.load(Ordering::SeqCst), 0);
    // Reuse the real Discord adapter and durable journal for a safety alert while off.
    sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified,team_channel_id) VALUES('123','111','222','https://example.invalid/license',24,10000000,true,'333')").execute(&pool).await.unwrap();
    sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("SELECT community_clips.cancel_off_discord('123',false)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.delivery_log WHERE guild_id='123' AND event_id=$1 AND consumer='community-clips-off-cancelled')").bind(denied).fetch_one(&pool).await.unwrap());
    super::super::team::monitor(&runtime).await.unwrap();
    super::super::team::monitor(&runtime).await.unwrap();
    let alert:Uuid=sqlx::query_scalar("SELECT alert_id FROM community_clips.team_alerts WHERE guild_id='123' AND kind='operations.alert'").fetch_one(&pool).await.unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.team_alerts WHERE guild_id='123' AND kind='operations.alert'").fetch_one(&pool).await.unwrap(),1);
    mode.store(3, Ordering::SeqCst);
    assert!(worker.run_once_mode(&guild, &mux, false).await.unwrap());
    assert_eq!(external.load(Ordering::SeqCst), 0);
    sqlx::query("UPDATE community_clips.outbox SET not_before=clock_timestamp() WHERE guild_id='123' AND event_id=$1").bind(alert).execute(&pool).await.unwrap();
    mode.store(0, Ordering::SeqCst);
    assert!(worker.run_once_mode(&guild, &mux, false).await.unwrap());
    let status:Vec<(String,String,i64)>=sqlx::query_as("SELECT operation,state,generation FROM community_clips.discord_effects WHERE guild_id='123'").fetch_all(&pool).await.unwrap();
    let pending:Vec<(String,i32,i64,bool)>=sqlx::query_as("SELECT event_type,attempts,lease_generation,delivered_at IS NOT NULL FROM community_clips.outbox WHERE guild_id='123'").fetch_all(&pool).await.unwrap();
    assert_eq!(
        external.load(Ordering::SeqCst),
        1,
        "effects={status:?}, outbox={pending:?}, channel={:?}",
        discord
            .http
            .get_channel(serenity::all::ChannelId::new(333))
            .await
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id='123' AND operation='team:'||$1::text AND state='sent')").bind(alert).fetch_one(&pool).await.unwrap());
    assert!(!worker.run_once_mode(&guild, &mux, false).await.unwrap());
    let inbox = app
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/team/inbox",
            &session,
            "",
            "",
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let data: Value =
        serde_json::from_slice(&to_bytes(inbox.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(data["data"]["alerts"][0]["alert_id"], json!(alert));
    let ack = format!("/community-clips/team/inbox/{alert}/ack");
    assert_eq!(
        app.clone()
            .oneshot(req("POST", &ack, &session, "", origin, json!({})))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    for _ in 0..2 {
        assert_eq!(
            app.clone()
                .oneshot(req("POST", &ack, &session, csrf, origin, json!({})))
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(
        app.clone()
            .oneshot(req(
                "POST",
                &format!("/community-clips/team/inbox/{}/ack", Uuid::new_v4()),
                &session,
                csrf,
                origin,
                json!({})
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    // The reservations aged during the browser test. Real storage reconciliation
    // releases them and the actual monitor closes the existing health episode.
    let reserved = runtime.worker.store.clone();
    tokio::task::spawn_blocking(move || {
        reserved.reconcile(e::store::now(), 1).unwrap();
        assert_eq!(
            reserved.storage_health("123").unwrap()["guild_reserved_bytes"],
            "0"
        );
    })
    .await
    .unwrap();
    super::super::team::monitor(&runtime).await.unwrap();
    assert!(!sqlx::query_scalar::<_,bool>("SELECT active FROM community_clips.health_episodes WHERE guild_id='123' AND code='storage_budget'").fetch_one(&pool).await.unwrap());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.team_alerts a JOIN community_clips.health_episodes h ON (a.guild_id,a.subject_id)=(h.guild_id,h.episode_id) WHERE a.guild_id='123' AND h.code='storage_budget'").fetch_one(&pool).await.unwrap(),1);

    // Optional bounded operational rehearsal: the actual periodic worker, not
    // manual monitor invocations or forced retry timestamps.
    if std::env::var("CCS_OPS_PERIODIC").as_deref() == Ok("1") {
        let reserved = runtime.worker.store.clone();
        tokio::task::spawn_blocking(move || {
            let p = e::Principal {
                guild_id: "123".into(),
                actor_id: "discord:42".into(),
            };
            let project = Uuid::new_v4();
            let gate = ReservationFixtureGate(project);
            for _ in 0..5 {
                reserved
                    .create(
                        &p,
                        e::store::CreateUpload {
                            project_id: project,
                            project_revision: 1,
                            kind: e::Kind::FinalVideo,
                            filename: "fixture.mp4".into(),
                            size_bytes: 9_100_000,
                            sha256: None,
                            operation_key: Uuid::new_v4(),
                        },
                        &gate,
                    )
                    .unwrap();
            }
            assert_eq!(
                reserved.storage_health("123").unwrap()["guild_reserved_bytes"],
                "45500000"
            );
        })
        .await
        .unwrap();

        let mut off = runtime.clone();
        off.enabled = false;
        mode.store(3, Ordering::SeqCst);
        let baseline_effects = external.load(Ordering::SeqCst);
        let began = tokio::time::Instant::now();
        off.start_background();
        let next_alert = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            loop {
                if let Some(id) = sqlx::query_scalar::<_, Uuid>("SELECT a.alert_id FROM community_clips.team_alerts a JOIN community_clips.health_episodes h ON (a.guild_id,a.subject_id)=(h.guild_id,h.episode_id) JOIN community_clips.outbox o ON (o.guild_id,o.event_id)=(a.guild_id,a.alert_id) WHERE a.guild_id='123' AND h.code='storage_budget' AND h.active AND a.alert_id<>$1 AND o.attempts>0 AND o.delivered_at IS NULL").bind(alert).fetch_optional(&pool).await.unwrap() {
                    break id;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }).await.expect("periodic monitor must open episode and worker attempt failed delivery");
        assert_eq!(external.load(Ordering::SeqCst), baseline_effects);
        println!(
            "CCS OPS PERIODIC alarm queued after simulated Discord 503 at {:?}",
            began.elapsed()
        );
        mode.store(0, Ordering::SeqCst);
        tokio::time::timeout(std::time::Duration::from_secs(90), async {
            loop {
                if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1 AND delivered_at IS NOT NULL)").bind(next_alert).fetch_one(&pool).await.unwrap() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }).await.expect("periodic worker must retry without adjusting clock");
        assert_eq!(external.load(Ordering::SeqCst), baseline_effects + 1);
        assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id='123' AND operation='team:'||$1::text AND state='sent')").bind(next_alert).fetch_one(&pool).await.unwrap());
        println!(
            "CCS OPS PERIODIC durable alert retry at {:?}",
            began.elapsed()
        );
        let reserved = runtime.worker.store.clone();
        tokio::task::spawn_blocking(move || {
            reserved.reconcile(e::store::now(), 1).unwrap();
            assert_eq!(
                reserved.storage_health("123").unwrap()["guild_reserved_bytes"],
                "0"
            );
        })
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(90), async {
            loop {
                if !sqlx::query_scalar::<_,bool>("SELECT active FROM community_clips.health_episodes WHERE guild_id='123' AND code='storage_budget'").fetch_one(&pool).await.unwrap() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }).await.expect("next actual periodic monitor tick must close storage episode");
        assert_eq!(external.load(Ordering::SeqCst), baseline_effects + 1);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.team_alerts a JOIN community_clips.health_episodes h ON (a.guild_id,a.subject_id)=(h.guild_id,h.episode_id) WHERE a.guild_id='123' AND h.code='storage_budget'").fetch_one(&pool).await.unwrap(),1);
        println!("CCS OPS PERIODIC PASS: actual off worker, storage episode, durable retry, recovery at {:?}",began.elapsed());
    }

    sqlx::query("SELECT community_clips.erase_identity('discord:42')")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!app
        .oneshot(req("GET", boot, &session, "", "", Value::Null))
        .await
        .unwrap()
        .status()
        .is_success());
    // Exercise the real scoped OAuth/session/PrivacyBinding on the same
    // isolated runtime after erasure. No injected VerifiedSession or mock
    // privacy authority. The erased owner cannot use a positive submit login.
    mode.store(0, Ordering::SeqCst);
    let recovery = build_with_web(
        same_origin_self.clone(),
        None,
        None,
        None,
        None,
        Some(Arc::new(delta_web_privacy_binding::PrivacyBinding(
            runtime.clone(),
        ))),
    )
    .unwrap();
    assert_eq!(
        recovery
            .clone()
            .oneshot(req(
                "GET",
                "/community-clips/session",
                &usession,
                "",
                USER_ORIGIN,
                Value::Null
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mut previous = String::new();
    let mut backup_rows = None;
    for (step, purpose) in ["submit", "privacy", "privacy", "privacy"]
        .into_iter()
        .enumerate()
    {
        if step == 2 {
            // Synthetic fixture only: start a new canonical restore epoch.
            // Do not release the fence or invent a complete replay proof.
            sqlx::query("UPDATE community_clips.privacy_restore_fence SET blocked=true,restore_id=gen_random_uuid(),revision=revision+1,verified_at=NULL WHERE singleton")
                .execute(&pool).await.unwrap();
            assert_eq!(
                recovery
                    .clone()
                    .oneshot(req(
                        "GET",
                        "/community-clips/session",
                        &previous,
                        "",
                        USER_ORIGIN,
                        Value::Null
                    ))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        if step == 2 {
            backup_rows = Some(seed_blocked_backup_rows(&pool).await);
        }
        let response = recovery
            .clone()
            .oneshot(req(
                "GET",
                &format!("/community-clips/login?next={purpose}"),
                "",
                "",
                USER_ORIGIN,
                Value::Null,
            ))
            .await
            .unwrap();
        assert!(response.status().is_redirection());
        let nonce = response.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let response = recovery
            .clone()
            .oneshot(req("GET", callback, &nonce, "", USER_ORIGIN, Value::Null))
            .await
            .unwrap();
        if step == 0 {
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            continue;
        }
        assert!(response.status().is_redirection());
        assert_eq!(response.headers()["location"], "/community-clips/privacy/");
        let raw = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .find_map(|v| {
                v.to_str()
                    .ok()
                    .filter(|s| s.starts_with("__Host-ccs_session="))
            })
            .unwrap();
        assert!(raw.contains("Max-Age=900"));
        assert!(raw.contains("Secure") && raw.contains("HttpOnly") && raw.contains("SameSite=Lax"));
        let cookie = raw.split(';').next().unwrap().to_owned();
        for forbidden in [
            "/community-clips/vote/api/contests",
            "/community-clips/self/status",
        ] {
            assert_eq!(
                recovery
                    .clone()
                    .oneshot(req("GET", forbidden, &cookie, "", USER_ORIGIN, Value::Null))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::FORBIDDEN
            );
        }
        let response = recovery
            .clone()
            .oneshot(req(
                "GET",
                "/community-clips/self/privacy/api/status",
                &cookie,
                "",
                USER_ORIGIN,
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["cache-control"], "no-store");
        let status: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(status["data"]["reimport_ready"], false);
        if step >= 2 {
            let (scoped_grant, scoped_clip, _, _) = backup_rows.unwrap();
            // Check exactly the rows the scoped status used to select, not
            // merely a total count in the database.
            assert_backup_rows(&pool, 42, scoped_grant, scoped_clip, true).await;
            assert!(!status.to_string().contains(&scoped_grant.to_string()));
            assert!(!status.to_string().contains(&scoped_clip.to_string()));
            assert!(status["data"].get("reimport_offer").is_none());
            assert!(status["data"].get("reimport_generation").is_none());
            assert_eq!(status["data"]["erase_status"], "restore_blocked");
            assert_eq!(status["data"]["grants"], json!([]));
            assert_eq!(status["data"]["clips"], json!([]));
            assert_eq!(status["data"]["allowed_actions"], json!(["erase"]));
        }
        let command =
            json!({"operation_id":Uuid::new_v4(),"command":{"action":"erase","confirmed":true}});
        assert_eq!(
            recovery
                .clone()
                .oneshot(req(
                    "POST",
                    "/community-clips/self/privacy/api/commands",
                    &cookie,
                    "",
                    USER_ORIGIN,
                    command.clone()
                ))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        // Obtain the actual CSRF token from the authenticated session route.
        let response = recovery
            .clone()
            .oneshot(req(
                "GET",
                "/community-clips/session",
                &cookie,
                "",
                USER_ORIGIN,
                Value::Null,
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        let csrf = body["csrf_token"].as_str().unwrap().to_owned();
        assert!(!csrf.is_empty());
        if step >= 2 {
            for denied in [
                json!({"action":"dm_opt_out"}),
                json!({"action":"dm_opt_in","confirmed":true,"generation":Uuid::new_v4()}),
                json!({"action":"reimport_consent","confirmed":true,"prospective_only":true,
                  "offer":{"generation":Uuid::new_v4(),"policy_revision":8123,"license_version":"backup-fixture",
                    "license_policy_revision":1,"wording_hash":"a".repeat(64)}}),
            ] {
                let response = recovery
                    .clone()
                    .oneshot(req(
                        "POST",
                        "/community-clips/self/privacy/api/commands",
                        &cookie,
                        &csrf,
                        USER_ORIGIN,
                        json!({"operation_id":Uuid::new_v4(),"command":denied}),
                    ))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
        }
        if step == 2 {
            // Force a real in-flight request past session middleware and
            // onto the privacy read lock while a new epoch is uncommitted.
            let mut rotate = pool.begin().await.unwrap();
            sqlx::query("SELECT community_clips.lock_privacy_fence()")
                .execute(&mut *rotate)
                .await
                .unwrap();
            sqlx::query("UPDATE community_clips.privacy_restore_fence SET restore_id=gen_random_uuid(),revision=revision+1 WHERE singleton AND blocked")
                .execute(&mut *rotate).await.unwrap();
            let pending = tokio::spawn(recovery.clone().oneshot(req(
                "GET",
                "/community-clips/self/privacy/api/status",
                &cookie,
                "",
                USER_ORIGIN,
                Value::Null,
            )));
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let waiting: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock' AND wait_event='advisory' AND query='SELECT community_clips.lock_privacy_read_fence()')")
                        .fetch_one(&pool).await.unwrap();
                    if waiting { break; }
                    assert!(!pending.is_finished(), "status must wait on the real read fence");
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            }).await.expect("in-flight status request did not reach privacy read fence");
            rotate.commit().await.unwrap();
            let response = tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                recovery
                    .clone()
                    .oneshot(req(
                        "GET",
                        "/community-clips/session",
                        &cookie,
                        "",
                        USER_ORIGIN,
                        Value::Null
                    ))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        if step == 3 {
            // Confirmed, authenticated, correctly CSRF-bound safety mutation.
            let response = recovery
                .clone()
                .oneshot(req(
                    "POST",
                    "/community-clips/self/privacy/api/commands",
                    &cookie,
                    &csrf,
                    USER_ORIGIN,
                    command,
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let result: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(result["data"]["local_fence_committed"], true);
            let (g, c, _, _) = backup_rows.unwrap();
            assert_erased_backup(&pool, 42, g, c).await;
            assert_eq!(
                recovery
                    .clone()
                    .oneshot(req(
                        "GET",
                        "/community-clips/session",
                        &cookie,
                        "",
                        USER_ORIGIN,
                        Value::Null
                    ))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
        previous = cookie;
    }

    // A second synthetic OAuth identity has no tombstone and gets an
    // ordinary session even though the restore remains blocked.
    oauth_user.store(43, Ordering::SeqCst);
    let response = recovery
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/login?next=privacy",
            "",
            "",
            USER_ORIGIN,
            Value::Null,
        ))
        .await
        .unwrap();
    assert!(response.status().is_redirection());
    let nonce = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let response = recovery
        .clone()
        .oneshot(req("GET", callback, &nonce, "", USER_ORIGIN, Value::Null))
        .await
        .unwrap();
    assert!(response.status().is_redirection());
    let raw = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| {
            v.to_str()
                .ok()
                .filter(|v| v.starts_with("__Host-ccs_session="))
        })
        .unwrap();
    assert!(raw.contains("Max-Age=28800"));
    let cookie = raw.split(';').next().unwrap().to_owned();
    let (_, _, g, c) = backup_rows.unwrap();
    assert_backup_rows(&pool, 43, g, c, false).await;
    let legacy = recovery
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/self/status",
            &cookie,
            "",
            USER_ORIGIN,
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::FORBIDDEN);
    let legacy_body = to_bytes(legacy.into_body(), 65536).await.unwrap();
    let legacy_text = String::from_utf8_lossy(&legacy_body);
    assert!(!legacy_text.contains(&g.to_string()) && !legacy_text.contains(&c.to_string()));

    let response = recovery
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/self/privacy/api/status",
            &cookie,
            "",
            USER_ORIGIN,
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let status: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(status["data"]["grants"], json!([]));
    assert_eq!(status["data"]["clips"], json!([]));
    assert_eq!(status["data"]["erase_status"], "restore_blocked");
    assert_eq!(
        status["data"]["allowed_actions"],
        json!(["erase", "dm_opt_out"])
    );
    assert_eq!(status["data"]["reimport_ready"], false);
    assert!(status["data"].get("reimport_offer").is_none());
    assert!(status["data"].get("dm_consent_generation").is_none());
    assert!(
        !status.to_string().contains(&g.to_string())
            && !status.to_string().contains(&c.to_string())
    );
    let response = recovery
        .clone()
        .oneshot(req(
            "GET",
            "/community-clips/session",
            &cookie,
            "",
            USER_ORIGIN,
            Value::Null,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
    let csrf = body["csrf_token"].as_str().unwrap().to_owned();
    let dm = json!({"operation_id":Uuid::new_v4(),"command":{"action":"dm_opt_out"}});
    assert_eq!(
        recovery
            .clone()
            .oneshot(req(
                "POST",
                "/community-clips/self/privacy/api/commands",
                &cookie,
                "",
                USER_ORIGIN,
                dm.clone()
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = recovery
        .clone()
        .oneshot(req(
            "POST",
            "/community-clips/self/privacy/api/commands",
            &cookie,
            &csrf,
            USER_ORIGIN,
            dm,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=43)"
    )
    .fetch_one(&pool)
    .await
    .unwrap());
    let erase =
        json!({"operation_id":Uuid::new_v4(),"command":{"action":"erase","confirmed":true}});
    let response = recovery
        .clone()
        .oneshot(req(
            "POST",
            "/community-clips/self/privacy/api/commands",
            &cookie,
            &csrf,
            USER_ORIGIN,
            erase,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_erased_backup(&pool, 43, g, c).await;
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT community_clips.privacy_restore_ready()")
            .fetch_one(&pool)
            .await
            .unwrap()
    );
    server.abort();
}

// A logical data-only backup may contain rows that ordinary live writers
// could no longer create. Model precisely that state in the disposable DB,
// never disable the production guards or use a privileged HTTP endpoint.
// CHECK/NOT NULL constraints remain active; FK/row triggers are restored before
// commit and before any status/mutation is exercised.
async fn seed_blocked_backup_rows(pool: &sqlx::PgPool) -> (Uuid, Uuid, Uuid, Uuid) {
    assert_eq!(
        std::env::var("CCS_QA_ISOLATED").as_deref(),
        Ok("1"),
        "private QA driver required"
    );
    let mut tx = pool.begin().await.unwrap();
    let isolated:bool=sqlx::query_scalar("SELECT current_database() LIKE 'dlcentral_test_%' AND session_user='postgres'
      AND current_user=session_user AND inet_server_addr() IS NULL AND current_setting('session_replication_role')='origin'
      AND NOT community_clips.privacy_restore_ready()").fetch_one(&mut *tx).await.unwrap();
    assert!(
        isolated,
        "backup import requires the disposable local owner fixture"
    );
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO community_clips.license_versions VALUES('123','backup-fixture','fixture-only',sha256(convert_to('fixture-only','UTF8')),clock_timestamp())")
        .execute(&mut *tx).await.unwrap();
    sqlx::query("INSERT INTO community_clips.submission_intent_policies(guild_id,revision,approved_at,active,max_upload_bytes,intent_ttl_seconds,allow_upload) VALUES('123',8123,clock_timestamp(),false,1024,600,true)")
        .execute(&mut *tx).await.unwrap();
    // Data-only import, transaction-local, synthetic IDs only. Restore the
    // original trigger mode explicitly before the test exercises any API.
    sqlx::query("SET LOCAL session_replication_role='replica'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut ids = Vec::new();
    for uid in [42_i64, 43] {
        let grant = Uuid::new_v4();
        let clip = Uuid::new_v4();
        let source = Uuid::new_v4().to_string();
        let subject = format!("discord:{uid}");
        sqlx::query("INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key,scope_source_id)
          VALUES('123',$1,$2,'grant',$3,$3,'manual','backup-fixture',clock_timestamp(),1,$4,$5)")
            .bind(Uuid::new_v4()).bind(grant).bind(&subject).bind(format!("backup-fixture:{uid}")).bind(&source).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO community_clips.effective_grants(guild_id,grant_id,creator_id,mode,license_version,effective_from,status,revision,scope_source_id)
          VALUES('123',$1,$2,'manual','backup-fixture',clock_timestamp(),'active',1,$3)")
            .bind(grant).bind(&subject).bind(&source).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO community_clips.sources(guild_id,provider,source_id,game_id,created_at,title) VALUES('123','upload',$1,'2132205352',clock_timestamp(),'backup-fixture-private')")
            .bind(&source).execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset) VALUES('123',$1,'upload',$2,$3,'{}','active','inbox','metadata')")
            .bind(clip).bind(&source).bind(grant).execute(&mut *tx).await.unwrap();
        if uid == 42 {
            // This is the exact shape the restricted status query would
            // expose: a consumed purpose-bound operation after last erasure.
            let generation: Uuid = sqlx::query_scalar(
                "SELECT community_clips.reimport_current_generation('123','discord:42')",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            sqlx::query("INSERT INTO community_clips.submission_intents(guild_id,operation_id,policy_revision,expires_epoch,actor_key_version,actor_binding,creator_key_version,creator_binding,rights_binding,created_at,consumed_at,consumed_grant,consumed_clip,upload_id,reimport_generation)
              VALUES('123',$1,8123,extract(epoch from clock_timestamp())::bigint+600,1,repeat('a',64),1,repeat('b',64),repeat('c',64),clock_timestamp(),clock_timestamp(),$2,$3,$4,$5)")
                .bind(Uuid::new_v4()).bind(grant).bind(clip).bind(Uuid::new_v4()).bind(generation).execute(&mut *tx).await.unwrap();
        }
        ids.push((grant, clip));
    }
    sqlx::query("SET LOCAL session_replication_role='origin'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let complete:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.guild_clips c
      JOIN community_clips.effective_grants g USING(guild_id,grant_id)
      JOIN community_clips.grant_events e ON (e.guild_id,e.grant_id,e.revision)=(g.guild_id,g.grant_id,g.revision)
      JOIN community_clips.sources s ON (s.guild_id,s.provider,s.source_id)=(c.guild_id,c.provider,c.source_id)
      JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(g.guild_id,g.license_version)
      WHERE c.guild_id='123' AND c.clip_id=ANY($1) AND g.creator_id=e.creator_id")
        .bind(vec![ids[0].1,ids[1].1]).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(complete, 2);
    tx.commit().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, String>("SHOW session_replication_role")
            .fetch_one(pool)
            .await
            .unwrap(),
        "origin"
    );
    (ids[0].0, ids[0].1, ids[1].0, ids[1].1)
}
async fn assert_backup_rows(pool: &sqlx::PgPool, uid: i64, grant: Uuid, clip: Uuid, scoped: bool) {
    let (grants,clips):(i64,i64)=sqlx::query_as("SELECT
      (SELECT count(*) FROM community_clips.effective_grants a WHERE a.guild_id='123' AND a.grant_id=$2 AND a.creator_id=$1 AND a.status='active'
       AND (NOT $4 OR EXISTS(SELECT 1 FROM community_clips.submission_intents i WHERE i.guild_id=a.guild_id AND i.consumed_grant=a.grant_id AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1))))),
      (SELECT count(*) FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE c.guild_id='123' AND c.clip_id=$3 AND c.grant_id=$2 AND a.creator_id=$1 AND c.rights='active'
       AND (NOT $4 OR EXISTS(SELECT 1 FROM community_clips.submission_intents i WHERE i.guild_id=c.guild_id AND i.consumed_grant=c.grant_id AND i.consumed_clip=c.clip_id AND i.reimport_generation IS NOT NULL AND i.created_at>(SELECT last_erased_at FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1)))))")
       .bind(format!("discord:{uid}")).bind(grant).bind(clip).bind(scoped).fetch_one(pool).await.unwrap();
    assert_eq!(
        (grants, clips),
        (1, 1),
        "actual backup rows must match the status projection"
    );
}
async fn assert_erased_backup(pool: &sqlx::PgPool, uid: i64, grant: Uuid, clip: Uuid) {
    let (tombstone,revoked,blocked):(bool,bool,bool)=sqlx::query_as("SELECT
      EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash($1)),
      EXISTS(SELECT 1 FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$2 AND status='revoked'),
      EXISTS(SELECT 1 FROM community_clips.guild_clips WHERE guild_id='123' AND clip_id=$3 AND rights NOT IN ('active','pending'))")
        .bind(format!("discord:{uid}")).bind(grant).bind(clip).fetch_one(pool).await.unwrap();
    assert_eq!((tombstone, revoked, blocked), (true, true, true));
}

struct ReservationFixtureGate(Uuid);
impl e::Gate for ReservationFixtureGate {
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.principal.guild_id == "123"
            && c.principal.actor_id == "discord:42"
            && c.action == e::Action::Upload
            && c.resource == self.0
            && c.revision == Some(1)
            && c.asset.is_none()
            && c.lease.is_none()
        {
            Ok(())
        } else {
            Err(e::Error::Forbidden)
        }
    }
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
