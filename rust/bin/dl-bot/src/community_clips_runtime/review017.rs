//! One connected REVIEW-017 run. No seeded grants, clips, jobs, results or effects.
//! External endpoints are synthetic. A/C/D/E run in this host process, B/F in
//! their own test binaries using a separate full-migration DB and runtime roles.
use super::super::{
    a_media_consumer::Lifecycle, c_media_wiring, fanout, submission_tests, LocalCentral, Members,
};
use super::*;
use axum::{body::to_bytes, extract::Request as AxRequest};
use serde_json::{json, Value};
use std::{
    path::{Path as FsPath, PathBuf},
    sync::Mutex,
    time::Duration,
};

#[derive(Default)]
struct AckFault {
    mode: std::sync::atomic::AtomicUsize,
    hits: std::sync::atomic::AtomicUsize,
}
async fn fault_ack(
    axum::extract::State(fault): axum::extract::State<Arc<AckFault>>,
    req: AxRequest,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use std::sync::atomic::Ordering::SeqCst;
    if req.method() == axum::http::Method::POST
        && (req.uri().path().ends_with("/privacy/erasure-ack")
            || req.uri().path().ends_with("/privacy/publisher-ack"))
    {
        match fault.mode.load(SeqCst) {
            1 => {
                fault.hits.fetch_add(1, SeqCst);
                tokio::time::sleep(Duration::from_secs(20)).await;
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            2 => {
                let response = next.run(req).await;
                assert!(response.status().is_success());
                fault.hits.fetch_add(1, SeqCst);
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            _ => {}
        }
    }
    next.run(req).await
}
async fn crash_at_ack(binary: &str, filter: &str, values: &[(&str, &str)], fault: &AckFault) {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::Ordering::SeqCst;
    fault.hits.store(0, SeqCst);
    fault.mode.store(1, SeqCst);
    let p = std::env::var(binary).unwrap();
    assert!(p.starts_with("/var/tmp/ccs-"));
    let mut child = tokio::process::Command::new(p)
        .args([filter, "--ignored", "--nocapture", "--test-threads=1"])
        .envs(values.iter().copied())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while fault.hits.load(SeqCst) == 0 {
            assert!(
                child.try_wait().unwrap().is_none(),
                "consumer exited before ACK"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("consumer reached ACK after local commit");
    child.start_kill().unwrap();
    let status = child.wait().await.unwrap();
    assert_eq!(status.signal(), Some(9));
    assert_eq!(fault.hits.load(SeqCst), 1);
    println!("CCS OPS SIGKILL at ACK boundary: {filter}");
}
#[derive(Default)]
struct ExternalFault {
    scenario: String,
    hits: std::sync::atomic::AtomicUsize,
}
async fn fault_external(
    axum::extract::State(fault): axum::extract::State<Arc<ExternalFault>>,
    req: AxRequest,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use std::sync::atomic::Ordering::SeqCst;
    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let chunk = req
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| !v.starts_with("bytes */"));
    let (kind, req) = if method == "POST"
        && (path.ends_with("/channels/789/messages") || path.ends_with("/channels/888/messages"))
    {
        let (parts, body) = req.into_parts();
        let raw = to_bytes(body, 1024 * 1024).await.unwrap();
        let value: Value = serde_json::from_slice(&raw).unwrap();
        let kind = if path.ends_with("/888/messages") {
            "dm"
        } else if value.get("poll").is_some() {
            "poll"
        } else {
            "announce"
        };
        (
            kind,
            AxRequest::from_parts(parts, axum::body::Body::from(raw)),
        )
    } else {
        (
            match (method.as_str(), path.as_str(), chunk) {
                ("POST", "/upload/youtube/v3/videos", _) => "init",
                ("PUT", "/upload/youtube/v3/videos", true) => "chunk",
                ("PUT", "/youtube/v3/videos", _) => "visibility",
                ("POST", p, _) if p.ends_with("/users/@me/channels") => "dm-open",
                _ => "",
            },
            req,
        )
    };
    let scenario = if fault.scenario == "revoke-after-chunk" {
        "chunk-after"
    } else {
        fault.scenario.as_str()
    };
    if !kind.is_empty() && scenario == format!("{kind}-before") {
        fault.hits.fetch_add(1, SeqCst);
        tokio::time::sleep(Duration::from_secs(30)).await;
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let response = next.run(req).await;
    if !kind.is_empty() && scenario == format!("{kind}-after") {
        assert!(response.status().is_success());
        fault.hits.fetch_add(1, SeqCst);
        tokio::time::sleep(Duration::from_secs(30)).await;
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    response
}
async fn crash_external(
    phase: &str,
    a_publish: &str,
    sim_base: &str,
    publication: &str,
    fault: &ExternalFault,
) {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::Ordering::SeqCst;
    let p = std::env::var("CCS017_B_SOCIAL_BINARY").unwrap();
    assert!(p.starts_with("/var/tmp/ccs-"));
    let mut child = tokio::process::Command::new(p)
        .args([
            "review017_publisher_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .envs([
            ("CCS017_A_PUBLISH", a_publish),
            ("CCS017_SIM", sim_base),
            ("CCS017_PUBLICATION", publication),
            ("CCS017_F_PHASE", phase),
        ])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while fault.hits.load(SeqCst) == 0 {
            assert!(
                child.try_wait().unwrap().is_none(),
                "publisher exited before external boundary"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("external mutation boundary reached");
    child.start_kill().unwrap();
    assert_eq!(child.wait().await.unwrap().signal(), Some(9));
    assert_eq!(fault.hits.load(SeqCst), 1);
    println!("CCS17 EXTERNAL SIGKILL {}", fault.scenario);
}
async fn fanout_process(sim: &str, fault: Option<&ExternalFault>) {
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::Ordering::SeqCst;
    let p = std::env::current_exe().unwrap();
    assert!(p.starts_with("/var/tmp/ccs-"));
    let mut child = tokio::process::Command::new(p)
        .args([
            "review017_fanout_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("CCS017_SIM", sim)
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    if let Some(fault) = fault {
        tokio::time::timeout(Duration::from_secs(30), async {
            while fault.hits.load(SeqCst) == 0 {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "fanout exited before mutation"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Discord boundary reached");
        child.start_kill().unwrap();
        assert_eq!(child.wait().await.unwrap().signal(), Some(9));
        assert_eq!(fault.hits.load(SeqCst), 1);
        println!("CCS17 DISCORD SIGKILL {}", fault.scenario);
    } else {
        let status = tokio::time::timeout(Duration::from_secs(60), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(status.success(), "fanout restart {status}");
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "only isolated REVIEW-017 parent with actual connected fixture"]
async fn review017_fanout_child() {
    let dsn = std::env::var("CCS017_A_DSN").unwrap();
    assert!(dsn.starts_with("postgresql://deadlock@localhost/") && dsn.contains("ccs-review017-"));
    let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
    let role: (String, bool) = sqlx::query_as(
        "SELECT current_user::text,(SELECT rolsuper FROM pg_roles WHERE rolname=current_user)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(role, ("deadlock".into(), false));
    let dir = PathBuf::from(std::env::var("CCS017_DIR").unwrap());
    assert!(dir.starts_with("/tmp/ccs-review017-"));
    let sim = std::env::var("CCS017_SIM").unwrap();
    let addr: SocketAddr = sim
        .strip_prefix("http://127.0.0.1:")
        .map(|p| format!("127.0.0.1:{p}"))
        .unwrap()
        .parse()
        .unwrap();
    let discord = dl_discord::DiscordAdapter::local_simulator(addr);
    discord
        .http
        .set_application_id(serenity::all::ApplicationId::new(7));
    discord.link_dm_gate(pool.clone());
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
            members,
            "123".into(),
        )
        .unwrap(),
    );
    let store = e::store::Store::new(dir.join("private-media"), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(Arc::new(Scanner));
    let lifecycle = Lifecycle {
        authority,
        store,
        orphan_ttl: 3600,
        upload_ttl: 3600,
    };
    let mux = fanout::Mux::new(pool.clone(), discord, lifecycle);
    let fan = a::worker::Worker::new(pool.clone());
    let guild = Snowflake::try_from("123".to_string()).unwrap();
    for _ in 0..100 {
        if !fan.run_once(&guild, &mux).await.unwrap() {
            break;
        }
    }
    pool.close().await;
}
const PREFIX: &str = "/api/community-clips/v1/guilds/123";
const ORIGIN: &str = "https://admin.deutsche-deadlock-community.de";
const HOST: &str = "admin.deutsche-deadlock-community.de";
const REMOTE_ID: &str = "Review017AB";
#[derive(Default)]
struct Effects {
    token: usize,
    helix: usize,
    download: usize,
    callback: usize,
    reply: usize,
    start: usize,
    resume: usize,
    chunk: usize,
    inspect: usize,
    visibility_write: usize,
    channel: usize,
    announcement: usize,
    dm_open: usize,
    dm: usize,
    poll: usize,
    remote_public: bool,
    uploaded: bool,
    bytes: Vec<u8>,
    team_fail: bool,
    team_sent: usize,
    soak_member_mode: usize,
    soak_503: usize,
    soak_429: usize,
    soak_team_nonces: std::collections::HashSet<String>,
    soak_oauth_actor: Option<String>,
    unexpected: Vec<String>,
}
fn message(id: u64, channel: &str, body: &Value) -> Value {
    let mut v = serde_json::to_value(serenity::all::Message::default()).unwrap();
    v["id"] = json!(id.to_string());
    v["channel_id"] = json!(channel);
    v["content"] = body["content"].clone();
    if !v["content"].is_string() {
        v["content"] = json!("")
    }
    v
}
fn stage(n: u32, evidence: impl std::fmt::Display) {
    println!("CCS017 STAGE {n:02} {evidence}");
}
async fn serve(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap()
    });
    (format!("http://{addr}"), task)
}
async fn child(binary: &str, filter: &str, values: &[(&str, &str)]) {
    let p = std::env::var(binary).unwrap();
    assert!(p.starts_with("/var/tmp/ccs-"));
    let status = tokio::process::Command::new(p)
        .args([filter, "--ignored", "--nocapture", "--test-threads=1"])
        .envs(values.iter().copied())
        .kill_on_drop(true)
        .status()
        .await
        .unwrap();
    assert!(status.success(), "child {filter}: {status}");
}
async fn wait_count(pool: &sqlx::PgPool, query: &str, n: i64) {
    let until = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        if sqlx::query_scalar::<_, i64>(query)
            .fetch_one(pool)
            .await
            .unwrap()
            == n
        {
            return;
        }
        assert!(tokio::time::Instant::now() < until, "timeout {query}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}
fn mkvideo(path: &FsPath, color: &str) {
    assert!(std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            &format!("color=size=1280x720:rate=10:color={color}"),
            "-t",
            "0.5",
            "-c:v",
            "libx264",
            "-threads",
            "1",
            "-pix_fmt",
            "yuv420p",
            "-y"
        ])
        .arg(path)
        .status()
        .unwrap()
        .success());
}
struct Scanner;
impl e::scan::Scanner for Scanner {
    fn scan(&self, _: &FsPath, _: u64) -> e::scan::Verdict {
        e::scan::Verdict::Clean
    }
    fn available(&self) -> bool {
        true
    }
}
struct Client {
    http: reqwest::Client,
    base: String,
    cookie: String,
    csrf: String,
}
impl Client {
    fn req(&self, method: &str, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method.parse().unwrap(), format!("{}{path}", self.base))
            .header("Host", HOST)
            .header("Origin", ORIGIN)
            .header("Cookie", &self.cookie)
            .header("X-CSRF-Token", &self.csrf)
            .header("Idempotency-Key", Uuid::new_v4().to_string())
    }
    async fn data(&self, method: &str, path: &str, body: Value) -> Value {
        let r = self.req(method, path).json(&body).send().await.unwrap();
        let status = r.status();
        let b = r.text().await.unwrap();
        assert!(status.is_success(), "{method} {path}: {status} {b}");
        serde_json::from_str::<Value>(&b).unwrap()["data"].clone()
    }
    async fn bytes(&self, path: &str) -> Vec<u8> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        let mut retries = 0;
        loop {
            let r = self.req("GET", path).send().await.unwrap();
            let status = r.status();
            let retry_after =
                r.headers().get("retry-after").and_then(|h| h.to_str().ok()) == Some("1");
            let b = r.bytes().await.unwrap();
            if status.is_success() {
                return b.to_vec();
            }
            let code = serde_json::from_slice::<Value>(&b)
                .ok()
                .and_then(|v| v["code"].as_str().map(str::to_owned));
            if std::env::var("CCS18_SOAK").as_deref() == Ok("1")
                && status == StatusCode::SERVICE_UNAVAILABLE
                && retry_after
                && code.as_deref() == Some("media_busy")
                && retries < 4
                && tokio::time::Instant::now() + Duration::from_secs(1) < deadline
            {
                retries += 1;
                println!("CCS18 MEDIA_BUSY GET {path} retry {retries}");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            panic!("GET {path}: {status} code={code:?} retries={retries}");
        }
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "requires isolated REVIEW-017 orchestrator and two fully migrated private DBs"]
async fn review017_connected_workflow() {
    let dsn = std::env::var("CCS017_A_DSN").unwrap();
    assert!(dsn.starts_with("postgresql://deadlock@localhost/") && dsn.contains("ccs-review017-"));
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(20)
        .connect(&dsn)
        .await
        .unwrap();
    let role: (String, bool) = sqlx::query_as(
        "SELECT current_user::text,(SELECT rolsuper FROM pg_roles WHERE rolname=current_user)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(role, ("deadlock".into(), false));
    let dir = PathBuf::from(std::env::var("CCS017_DIR").unwrap());
    assert!(dir.starts_with("/tmp/ccs-review017-"));
    let gateway = std::env::var("CCS017_GATEWAY").unwrap();
    assert!(gateway.starts_with("ws://127.0.0.1:"));
    let v1 = dir.join("source1.mp4");
    let v2 = dir.join("source2.mp4");
    mkvideo(&v1, "blue");
    mkvideo(&v2, "red");
    let originals = Arc::new([std::fs::read(&v1).unwrap(), std::fs::read(&v2).unwrap()]);
    let effects = Arc::new(Mutex::new(Effects::default()));
    let sim_effects = effects.clone();
    let sim_originals = originals.clone();
    let sim_dir = dir.clone();
    let sim_gateway = gateway.clone();
    let ext_fault = Arc::new(ExternalFault {
        scenario: std::env::var("CCS17_FAULT").unwrap_or_default(),
        ..Default::default()
    });
    let sim=Router::new().fallback(move |req:AxRequest|{
        let e=sim_effects.clone();let originals=sim_originals.clone();let dir=sim_dir.clone();let gateway=sim_gateway.clone();
        async move{
            let path=req.uri().path().to_owned();let query=req.uri().query().unwrap_or("").to_owned();
            let method=req.method().as_str().to_owned();let headers=req.headers().clone();
            let body=to_bytes(req.into_body(),16*1024*1024).await.unwrap();
            let value=serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            let mut e=e.lock().unwrap();
            match (method.as_str(),path.as_str()){
                ("GET",p) if p.ends_with("/gateway")=>Json(json!({"url":gateway})).into_response(),
                ("GET",p) if p.ends_with("/gateway/bot")=>Json(json!({"url":gateway,"shards":1,"session_start_limit":{"total":1000,"remaining":1000,"reset_after":60000,"max_concurrency":1}})).into_response(),
                ("POST","/twitch/token")=>{e.token+=1;Json(json!({"access_token":"fixture-twitch-token","expires_in":3600,"token_type":"bearer"})).into_response()},
                ("GET","/helix/clips")=>{
                    assert_eq!(headers["authorization"],"Bearer fixture-twitch-token");assert!(query.contains("broadcaster_id=321"));
                    e.helix+=1;
                    Json(json!({"data":[{"id":"review017helix","url":"https://clips.twitch.tv/review017helix","broadcaster_id":"321","broadcaster_name":"ccsfixture","game_id":"2132205352","created_at":(chrono::Utc::now()-chrono::Duration::minutes(20)).to_rfc3339_opts(chrono::SecondsFormat::Secs,true),"title":"Review017 captured metadata","duration":30.0,"view_count":1}],"pagination":{}})).into_response()
                }
                ("POST","/internal/v1/discord/initiate")=>Json(json!({"authorize_url":"https://discord.com/oauth2/authorize?state=fixture","state_id":"fixture"})).into_response(),
                ("POST","/internal/v1/discord/consume-result")=>Json(json!({"discord_id":e.soak_oauth_actor.as_deref().unwrap_or("42"),"discord_name":"FixtureMember"})).into_response(),
                ("GET",p) if p.ends_with("/guilds/123/members/42")||p.ends_with("/guilds/123/members/321")=>{
                    if e.soak_member_mode==1 {e.soak_503+=1;return (StatusCode::SERVICE_UNAVAILABLE,Json(json!({"code":0,"message":"fixture outage"}))).into_response();}
                    if e.soak_member_mode==2 {e.soak_429+=1;return (StatusCode::TOO_MANY_REQUESTS,Json(json!({"message":"rate limited","retry_after":0.1,"global":false}))).into_response();}
                    let mut m=submission_tests::member(p.rsplit('/').next().unwrap());m["guild_id"]=json!("123");Json(m).into_response()
                }
                ("GET",p) if p.starts_with("/attachments/")||p.starts_with("/ephemeral-attachments/")=>{
                    e.download+=1;let idx=usize::from(p.starts_with("/attachments/"));([("content-type","video/mp4")],originals[idx].clone()).into_response()
                }
                ("POST",p) if p.contains("/interactions/")&&p.ends_with("/callback")=>{e.callback+=1;StatusCode::NO_CONTENT.into_response()},
                (_,p) if p.contains("/webhooks/")=>{
                    if value["content"].as_str().is_some_and(|s|s.contains("zur Prüfung eingereicht")){e.reply+=1;}
                    Json(message(987,"456",&value)).into_response()
                }
                ("GET",p) if p.ends_with("/channels/790")=>{
                    if e.team_fail {(StatusCode::SERVICE_UNAVAILABLE,Json(json!({"code":0,"message":"fixture outage"}))).into_response()}
                    else {Json(json!({"id":"790","guild_id":"123","type":0,"name":"fixture-private","position":0,"permission_overwrites":[{"id":"123","type":0,"allow":"0","deny":"1024"}],"nsfw":false})).into_response()}
                },
                ("POST",p) if p.ends_with("/channels/790/messages")=>{
                    assert!(!e.team_fail);assert_eq!(value["allowed_mentions"]["parse"],json!([]));
                    assert!(value["content"].as_str().unwrap().contains("Team-Inbox"));
                    assert!(e.soak_team_nonces.insert(value["nonce"].as_str().unwrap().to_owned()),"duplicate team nonce");e.team_sent+=1;Json(message(910+e.team_sent as u64,"790",&value)).into_response()
                },
                ("GET",p) if p.ends_with("/channels/789")=>Json(json!({"id":"789","guild_id":"123","type":0,"name":"fixture-announcements","position":0,"permission_overwrites":[],"nsfw":false})).into_response(),
                ("POST",p) if p.ends_with("/users/@me/channels")=>{
                    assert!(e.remote_public);
                    let expected:Value=serde_json::from_str(include_str!("review017_dm_open.json")).unwrap();
                    assert_eq!(value,expected);e.dm_open+=1;
                    Json(json!({"id":"888","type":1,"recipients":[{"id":"321","username":"Fixture","discriminator":"0","avatar":null}]})).into_response()
                }
                ("POST",p) if p.ends_with("/channels/789/messages")||p.ends_with("/channels/888/messages")=>{
                    assert!(e.remote_public);assert_eq!(value["allowed_mentions"]["parse"],json!([]));
                    assert!(value["content"].as_str().unwrap().contains(REMOTE_ID));
                    assert!(value["content"].as_str().unwrap().contains("Studio-Referenz"));
                    if p.ends_with("/888/messages"){
                        assert!(value["components"].to_string().contains("dm_optout:global"));e.dm+=1;
                        Json(message(901,"888",&value)).into_response()
                    }else if value.get("poll").is_some(){
                        assert_eq!(value["poll"]["answers"].as_array().unwrap().len(),2);e.poll+=1;
                        Json(message(902,"789",&value)).into_response()
                    }else{e.announcement+=1;Json(message(900,"789",&value)).into_response()}
                }
                ("GET","/youtube/v3/channels")=>{
                    assert_eq!(headers["authorization"],"Bearer synthetic-youtube-token");e.channel+=1;
                    Json(json!({"items":[{"id":"UC-test","contentDetails":{"relatedPlaylists":{"uploads":"playlist"}}}]})).into_response()
                }
                ("POST","/upload/youtube/v3/videos")=>{
                    assert_eq!(value["status"]["privacyStatus"],"private");assert!(!e.remote_public);e.start+=1;
                    let base=std::fs::read_to_string(dir.join("sim-base")).unwrap();
                    (StatusCode::OK,[("location",format!("{base}/upload/youtube/v3/videos?upload_id=review017"))]).into_response()
                }
                ("PUT","/upload/youtube/v3/videos")=>{
                    assert!(query.contains("upload_id=review017"));
                    let range=headers["content-range"].to_str().unwrap();
                    if range.starts_with("bytes */"){e.resume+=1;assert!(!e.uploaded);StatusCode::PERMANENT_REDIRECT.into_response()}
                    else{
                        assert!(!e.uploaded);let expected=std::fs::read(dir.join("final.mp4")).unwrap();
                        assert_eq!(body.as_ref(),expected.as_slice());assert_eq!(range,format!("bytes 0-{}/{}",expected.len()-1,expected.len()));
                        e.bytes=body.to_vec();e.uploaded=true;e.chunk+=1;
                        Json(json!({"id":REMOTE_ID,"status":{"privacyStatus":"private"}})).into_response()
                    }
                }
                ("GET","/youtube/v3/videos")=>{
                    assert!(e.uploaded);assert!(query.contains(REMOTE_ID));e.inspect+=1;
                    Json(json!({"items":[{"id":REMOTE_ID,"snippet":{"channelId":"UC-test"},"status":{"privacyStatus":if e.remote_public{"public"}else{"private"},"uploadStatus":"processed"},"processingDetails":{"processingStatus":"succeeded"}}]})).into_response()
                }
                ("PUT","/youtube/v3/videos")=>{
                    assert!(e.uploaded);assert!(!e.remote_public);assert_eq!(value["id"],REMOTE_ID);assert_eq!(value["status"]["privacyStatus"],"public");
                    e.remote_public=true;e.visibility_write+=1;Json(json!({"id":REMOTE_ID,"status":{"privacyStatus":"public"}})).into_response()
                }
                _=>{e.unexpected.push(format!("{method} {path}"));(StatusCode::NOT_FOUND,Json(json!({"code":10007,"message":"fixture not found"}))).into_response()}
            }
        }
    });
    let sim = sim.layer(axum::middleware::from_fn_with_state(
        ext_fault.clone(),
        fault_external,
    ));
    let (sim_base, sim_task) = serve(sim).await;
    std::fs::write(dir.join("sim-base"), &sim_base).unwrap();
    let addr: SocketAddr = sim_base.strip_prefix("http://").unwrap().parse().unwrap();
    let discord = dl_discord::DiscordAdapter::local_simulator(addr);
    discord
        .http
        .set_application_id(serenity::all::ApplicationId::new(7));
    discord.link_dm_gate(pool.clone());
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
    let store = e::store::Store::new(dir.join("private-media"), 10_000_000, 50_000_000)
        .unwrap()
        .with_scanner(Arc::new(Scanner));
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
        resolver,
        central,
        lifecycle: lifecycle.clone(),
        enabled: true,
    };
    let source_fault = Arc::new(AckFault::default());
    let publisher_fault = Arc::new(AckFault::default());
    let (a_source, source_task) = serve(
        a::service::Service::new(
            a::central::Central::new(pool.clone()),
            guild.clone(),
            "review017-source-token-only-aaaaaaaa",
        )
        .unwrap()
        .router()
        .layer(axum::middleware::from_fn_with_state(
            source_fault.clone(),
            fault_ack,
        )),
    )
    .await;
    let (a_publish, publish_task) = serve(
        a::service::Service::new(
            a::central::Central::new(pool.clone()),
            guild.clone(),
            "review017-publish-token-only-bbbbbbb",
        )
        .unwrap()
        .publisher_router_with_assets(runtime.publisher_assets())
        .layer(axum::middleware::from_fn_with_state(
            publisher_fault.clone(),
            fault_ack,
        )),
    )
    .await;
    let app = build(
        Host {
            runtime: runtime.clone(),
            relay: dl_webcore::dashboard::DashboardClient::new(
                sim_base.clone(),
                Some("fixture-relay-token-only-aaaaaaaaaaa".into()),
                None,
            ),
            origin: ORIGIN.into(),
            editorial: true,
        },
        Some((
            Arc::new(e::export::Signer::new(vec![7; 32]).unwrap()),
            10_000_000,
        )),
    )
    .unwrap();
    let (admin, admin_task) = serve(app).await;
    // Real B session/router -> A service -> B durable grant; actual Helix scan -> actual B delivery.
    child(
        "CCS017_B_DASH_BINARY",
        "review017_promotion_child",
        &[("CCS017_A_SOURCE", &a_source), ("CCS017_B_MODE", "grant")],
    )
    .await;
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.effective_grants WHERE guild_id='123' AND creator_id='twitch:321' AND status='active'").fetch_one(&pool).await.unwrap(),1);
    child(
        "CCS017_B_SOCIAL_BINARY",
        "review017_capture_child",
        &[("CCS017_SIM", &sim_base)],
    )
    .await;
    child(
        "CCS017_B_DASH_BINARY",
        "review017_promotion_child",
        &[("CCS017_A_SOURCE", &a_source), ("CCS017_B_MODE", "deliver")],
    )
    .await;
    let twitch_clip:Uuid=sqlx::query_scalar("SELECT clip_id FROM community_clips.guild_clips WHERE guild_id='123' AND source_id='review017helix' AND provider='twitch' AND rights='active'").fetch_one(&pool).await.unwrap();
    // Native Discord originals from the SAME verified linked person; no unauthorized Twitch download.
    // Gateway fixture delivers wire frames, real Serenity client/Handler dispatches the modal.
    let events:Vec<Value>=[("ephemeral-attachments",0usize),("attachments",1usize)].into_iter().enumerate().map(|(i,(path,idx))|
        {let m=submission_tests::member("321");json!({"type":5,"id":(654+i).to_string(),"application_id":"7","data":submission_tests::fixture(originals[idx].len(),path),"guild_id":"123","channel_id":"456","token":"fixture-only","version":1,"locale":"de","guild_locale":"de","entitlements":[],"attachment_size_limit":10000000,"member":m,"user":m["user"]})}).collect();
    std::fs::write(
        dir.join("gateway-events.json"),
        serde_json::to_vec(&events).unwrap(),
    )
    .unwrap();
    let mut gw = dl_discord::gateway::build_loopback_gateway(
        addr,
        discord.clone(),
        submission_tests::router(&runtime, addr),
        pool.clone(),
    )
    .await
    .unwrap();
    let manager = gw.shard_manager.clone();
    let gateway_task = tokio::spawn(async move { gw.start().await.unwrap() });
    wait_count(&pool,"SELECT count(*) FROM community_clips.pending_submissions WHERE guild_id='123' AND actor_id='discord:321' AND clip_id IS NULL",2).await;
    for _ in 0..100 {
        if effects.lock().unwrap().reply == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    {
        let e = effects.lock().unwrap();
        assert_eq!(
            (e.token, e.helix, e.download, e.callback, e.reply),
            (1, 1, 2, 2, 2)
        );
    }
    stage(
        3,
        format!("Twitch clip {twitch_clip}, 2 original upload receipts, actual gateway/REST/Helix"),
    );
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let login = http
        .get(format!("{admin}/community-clips/login"))
        .header("Host", HOST)
        .send()
        .await
        .unwrap();
    assert!(login.status().is_redirection());
    let nonce = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cb = http
        .get(format!(
            "{admin}/community-clips/oauth-complete?state_id=fixture"
        ))
        .header("Host", HOST)
        .header("Cookie", nonce)
        .send()
        .await
        .unwrap();
    assert!(cb.status().is_redirection());
    let cookie = cb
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
    let mut c = Client {
        http,
        base: admin,
        cookie,
        csrf: String::new(),
    };
    let dash = c
        .data("GET", &format!("{PREFIX}/dashboard"), Value::Null)
        .await;
    c.csrf = dash["csrf_token"].as_str().unwrap().to_owned();
    let catalog = c.data("GET", &format!("{PREFIX}/clips"), Value::Null).await;
    assert!(catalog.to_string().contains(&twitch_clip.to_string()));
    let pending = c.data("GET", "/community-clips/review", Value::Null).await;
    let ids: Vec<String> = pending["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["operation_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2);
    stage(
        4,
        "D catalog captured Twitch clip plus quarantine review queue",
    );
    let mut clips = Vec::new();
    for op in ids {
        let preview = c
            .bytes(&format!("/community-clips/review/{op}/preview"))
            .await;
        assert!(originals.iter().any(|b| b == &preview));
        let approved = c
            .data(
                "POST",
                &format!("/community-clips/review/{op}/approve"),
                json!({"confirmed_deadlock":true}),
            )
            .await;
        clips.push(approved["clip_id"].as_str().unwrap().to_owned());
    }
    assert_ne!(clips[0], clips[1]);
    stage(5, format!("reviewed native originals {}", clips.join(",")));
    for _ in 0..2 {
        runtime.import_original_once().await.unwrap();
    }
    wait_count(&pool,"SELECT count(*) FROM community_clips.guild_clips WHERE guild_id='123' AND provider='upload' AND asset='ready' AND rights='active'",2).await;
    for id in &clips {
        let raw = c.bytes(&format!("{PREFIX}/clips/{id}/preview")).await;
        assert!(originals.iter().any(|b| b == &raw));
    }
    stage(
        6,
        "actual E native media attestation and D preview exact original bytes",
    );
    let p = c
        .data(
            "POST",
            &format!("{PREFIX}/projects"),
            json!({"title":"REVIEW-017 synthetic highlights"}),
        )
        .await;
    let project = p["project_id"].as_str().unwrap().to_owned();
    let mut rev = p["revision"].as_u64().unwrap();
    let mut items = Vec::new();
    for id in &clips {
        let item = c
            .data(
                "POST",
                &format!("{PREFIX}/projects/{project}/items"),
                json!({"clip_id":id,"revision":rev,"note":"fixture cut"}),
            )
            .await;
        items.push(item["item_id"].as_str().unwrap().to_owned());
        rev += 1;
    }
    let ready = c
        .data(
            "PATCH",
            &format!("{PREFIX}/projects/{project}"),
            json!({"revision":rev,"state":"ready"}),
        )
        .await;
    rev = ready["revision"].as_u64().unwrap();
    stage(
        7,
        format!("actual D editor project {project} revision {rev}"),
    );
    let export = c
        .data(
            "POST",
            &format!("{PREFIX}/projects/{project}/exports"),
            json!({"revision":rev}),
        )
        .await;
    let exid = export["export_id"].as_str().unwrap();
    let zip = c.bytes(&format!("{PREFIX}/exports/{exid}/download")).await;
    std::fs::write(dir.join("export.zip"), &zip).unwrap();
    // Simulated human cutter uses the exact exported native assets, verifies manifest
    // and produces the final video with ffmpeg (not a synthetic unrelated upload).
    let python = r#"import pathlib,sys,zipfile,json,hashlib,subprocess
d=pathlib.Path(sys.argv[1]); ids=json.loads(sys.argv[2]); proof=sys.argv[3]
with zipfile.ZipFile(d/'export.zip') as z:
 m=z.read('manifest.json'); assert hashlib.sha256(m).hexdigest()==proof
 doc=json.loads(m); assert [i['clip_id'] for i in doc['items']]==ids
 for n,i in enumerate(doc['items'],1):
  raw=z.read(f'clips/{n:03}.mp4'); assert hashlib.sha256(raw).hexdigest()==i['checksum']
  assert raw in [(d/'source1.mp4').read_bytes(),(d/'source2.mp4').read_bytes()]
  (d/f'cut{n}.mp4').write_bytes(raw)
 assert len(doc['items'])==2
(d/'concat.txt').write_text("file 'cut1.mp4'\nfile 'cut2.mp4'\n")
subprocess.run(['ffmpeg','-nostdin','-loglevel','error','-f','concat','-safe','1','-i',str(d/'concat.txt'),'-c','copy','-y',str(d/'final.mp4')],check=True)
"#;
    assert!(tokio::process::Command::new("python3")
        .arg("-c")
        .arg(python)
        .arg(&dir)
        .arg(serde_json::to_string(&clips).unwrap())
        .arg(export["manifest_hash"].as_str().unwrap())
        .status()
        .await
        .unwrap()
        .success());
    stage(
        8,
        format!(
            "export {exid}, manifest {} and two original digests verified",
            export["manifest_hash"]
        ),
    );
    let bytes = std::fs::read(dir.join("final.mp4")).unwrap();
    let sha = e::sha256(&bytes);
    let upload_path = format!("{PREFIX}/projects/{project}/uploads");
    let upload_final = async |revision: u64| {
        let up=c.data("POST",&upload_path,json!({"revision":revision,"kind":"final_video","filename":"final.mp4","size_bytes":bytes.len().to_string(),"sha256":sha})).await;
        let upload = up["upload_id"].as_str().unwrap().to_owned();
        let path = format!("{upload_path}/{upload}");
        let r = c
            .req("PATCH", &path)
            .header("Content-Type", "application/offset+octet-stream")
            .header("Upload-Offset", "0")
            .body(bytes.clone())
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "final chunk {}", r.status());
        let complete = c
            .data("POST", &format!("{path}/complete"), Value::Null)
            .await;
        assert_eq!(complete["verified"], true);
        upload
    };
    let mut upload = upload_final(rev).await;
    if std::env::var("CCS17_CONTENT").as_deref() == Ok("1") {
        let project_id = Uuid::parse_str(&project).unwrap();
        let item_id = Uuid::parse_str(&items[0]).unwrap();
        let item_path = format!("{PREFIX}/project-items/{item_id}");
        let identity = async || {
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT community_clips.project_content_identity('123',$1)",
            )
            .bind(project_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let item_rev = async || {
            sqlx::query_scalar::<_,i64>("SELECT revision FROM community_clips.project_items WHERE guild_id='123' AND item_id=$1").bind(item_id).fetch_one(&pool).await.unwrap()
        };
        let current_rev = async || {
            sqlx::query_scalar::<_,i64>("SELECT revision FROM community_clips.projects WHERE guild_id='123' AND project_id=$1").bind(project_id).fetch_one(&pool).await.unwrap() as u64
        };
        let original = identity().await;
        let old_upload = Uuid::parse_str(&upload).unwrap();
        c.data(
            "PATCH",
            &item_path,
            json!({"revision":item_rev().await,"note":"editorial note after final upload"}),
        )
        .await;
        rev = current_rev().await;
        assert_eq!(identity().await, original);
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.upload_current('123',$1,$2,$3)"
        )
        .bind(project_id)
        .bind(rev as i64)
        .bind(old_upload)
        .fetch_one(&pool)
        .await
        .unwrap());
        let stale_rev = item_rev().await - 1;
        let denied = c
            .req("PATCH", &item_path)
            .json(&json!({"revision":stale_rev,"note":"stale"}))
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::CONFLICT);
        c.data(
            "PATCH",
            &item_path,
            json!({"revision":item_rev().await,"included":false}),
        )
        .await;
        assert_ne!(identity().await, original);
        c.data(
            "PATCH",
            &item_path,
            json!({"revision":item_rev().await,"included":true}),
        )
        .await;
        let reverted = identity().await;
        assert_ne!(
            reverted, original,
            "structural revert must not resurrect old proof"
        );
        rev = current_rev().await;
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.upload_current('123',$1,$2,$3)"
        )
        .bind(project_id)
        .bind(rev as i64)
        .bind(old_upload)
        .fetch_one(&pool)
        .await
        .unwrap());
        let denied=c.req("POST",&format!("{PREFIX}/projects/{project}/publish")).json(&json!({"revision":rev,"upload_id":upload,"thumbnail_upload_id":null,"title":"old proof must fail","intro":"fixture","confirmed_item_ids":items,"target_channel_ref":"fixture","visibility":"public","scheduled_at":null,"checklist":{"credits":true,"pitch":true,"content_review":true}})).send().await.unwrap();
        assert!(
            denied.status().is_client_error(),
            "old proof accepted or server failure {}",
            denied.status()
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.publications WHERE guild_id='123' AND project_id=$1").bind(project_id).fetch_one(&pool).await.unwrap(),0);
        upload = upload_final(rev).await;
        assert_ne!(upload, old_upload.to_string());
        c.data(
            "PATCH",
            &item_path,
            json!({"revision":item_rev().await,"note":"fresh proof still valid after a note"}),
        )
        .await;
        rev = current_rev().await;
        assert_eq!(identity().await, reverted);
        println!("CCS17 CONTENT: stale CAS denied, note preserved identity, structural revert blocked old proof, fresh verified upload after revert");
    }
    stage(
        9,
        format!("final upload {upload}, bytes {}, sha256 {sha}", bytes.len()),
    );
    let result=c.data("POST",&format!("{PREFIX}/projects/{project}/publish"),json!({"revision":rev,"upload_id":upload,"thumbnail_upload_id":null,"title":"REVIEW-017 synthetic highlights","intro":"fixture","confirmed_item_ids":items,"target_channel_ref":"fixture","visibility":"public","scheduled_at":null,"checklist":{"credits":true,"pitch":true,"content_review":true}})).await;
    let publication = result["publication_id"].as_str().unwrap().to_owned();
    let pid = Uuid::parse_str(&publication).unwrap();
    let publish_child = async |phase: &str| {
        // actual F claim/gates/media HTTP/resumable uploader/journal and result processing
        child(
            "CCS017_B_SOCIAL_BINARY",
            "review017_publisher_child",
            &[
                ("CCS017_A_PUBLISH", &a_publish),
                ("CCS017_SIM", &sim_base),
                ("CCS017_PUBLICATION", &publication),
                ("CCS017_F_PHASE", phase),
            ],
        )
        .await;
    };
    if ["init-", "chunk-", "visibility-", "revoke-"]
        .iter()
        .any(|p| ext_fault.scenario.starts_with(p))
    {
        let publisher = a::publishing::Publisher::new(pool.clone());
        let first = publisher.claim(&guild).await.unwrap();
        assert_eq!(first.as_array().unwrap().len(), 1);
        let old_gen = first[0]["lease_generation"].as_i64().unwrap();
        let old_token = Uuid::parse_str(first[0]["lease_token"].as_str().unwrap()).unwrap();
        sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND publication_id=$1").bind(pid).execute(&pool).await.unwrap();
        assert!(publisher
            .renew(&guild, pid, old_gen, old_token, "upload")
            .await
            .is_err());
        // F claims a new generation through real HTTP and passes the durable effect gate.
        if ext_fault.scenario.starts_with("visibility-") {
            publish_child("upload").await;
        }
        let phase = if ext_fault.scenario.starts_with("visibility-") {
            "publish"
        } else {
            "upload"
        };
        crash_external(phase, &a_publish, &sim_base, &publication, &ext_fault).await;
        let gen=sqlx::query_scalar::<_,i64>("SELECT lease_generation FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap();
        assert!(gen > old_gen);
        assert!(sqlx::query_scalar::<_,bool>("SELECT effect_started FROM community_clips.publication_lease_history WHERE guild_id='123' AND publication_id=$1 AND generation=$2").bind(pid).bind(gen).fetch_one(&pool).await.unwrap());
        {
            let e = effects.lock().unwrap();
            let expected = match ext_fault.scenario.as_str() {
                "init-before" => (0, 0, 0),
                "init-after" | "chunk-before" => (1, 0, 0),
                "chunk-after" | "visibility-before" | "revoke-after-chunk" => (1, 1, 0),
                "visibility-after" => (1, 1, 1),
                _ => panic!("unknown fault"),
            };
            assert_eq!((e.start, e.chunk, e.visibility_write), expected);
            assert_eq!((e.announcement, e.dm, e.poll), (0, 0, 0));
        }
        if ext_fault.scenario == "revoke-after-chunk" {
            let (grant,creator):(Uuid,String)=sqlx::query_as("SELECT a.grant_id,a.creator_id FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id) WHERE i.guild_id='123' AND i.publication_id=$1 ORDER BY i.position LIMIT 1").bind(pid).fetch_one(&pool).await.unwrap();
            assert_eq!(creator, "discord:321");
            let creator = a::contract::CreatorId::try_from(creator).unwrap();
            let actor = a::rights::Actor {
                guild_id: guild.clone(),
                actor_id: creator.clone(),
                discord_user_id: Some(Snowflake::try_from("321".to_string()).unwrap()),
                creator_id: Some(creator),
                roles: vec![],
                member: true,
                dashboard_read: false,
                auto_eligible: false,
            };
            a::store::Store::new(pool.clone())
                .revoke(&actor, grant, &Uuid::new_v4().to_string())
                .await
                .unwrap();
            assert_eq!(sqlx::query_scalar::<_,String>("SELECT status FROM community_clips.effective_grants WHERE guild_id='123' AND grant_id=$1").bind(grant).fetch_one(&pool).await.unwrap(),"revoked");
            assert!(!sqlx::query_scalar::<_, bool>(
                "SELECT community_clips.publication_use_gate('123',$1)"
            )
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap());
            println!("CCS17 REVOKE active native grant after chunk effect while old generation remains unresolved");
        }
        sqlx::query("UPDATE community_clips.publication_intents SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND publication_id=$1").bind(pid).execute(&pool).await.unwrap();
        assert_eq!(publisher.claim(&guild).await.unwrap(), json!([]));
        let (state,new_gen,url):(String,i64,Option<String>)=sqlx::query_as("SELECT state,lease_generation,public_url FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "uncertain");
        assert!(new_gen > gen && url.is_none());
        assert_eq!(publisher.claim(&guild).await.unwrap(), json!([]));
        assert!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.rights_incidents WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap()>0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type IN ('discord.announce','creator.notify') AND payload->>'publication_id'=$1").bind(&publication).fetch_one(&pool).await.unwrap(),0);
        println!("CCS17 EXTERNAL PASS {} generation {gen}->{new_gen}; uncertain, no new lease, no public URL or fanout",ext_fault.scenario);
        manager.shutdown_all().await;
        gateway_task.abort();
        sim_task.abort();
        source_task.abort();
        publish_task.abort();
        admin_task.abort();
        pool.close().await;
        return;
    }
    publish_child("upload").await;
    let state:(String,String,Option<String>,Option<String>)=sqlx::query_as("SELECT state,privacy,video_id,public_url FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap();
    assert_eq!(
        state,
        (
            "ready_to_publish".into(),
            "private".into(),
            Some(REMOTE_ID.into()),
            None
        )
    );
    {
        let e = effects.lock().unwrap();
        assert!(e.uploaded && !e.remote_public);
        assert_eq!(
            (
                e.start,
                e.resume,
                e.chunk,
                e.visibility_write,
                e.announcement,
                e.dm,
                e.poll
            ),
            (1, 1, 1, 0, 0, 0, 0)
        );
        assert_eq!(e.bytes, bytes);
    }
    stage(10,format!("actual private resumable upload, A ready_to_publish, {publication}, {REMOTE_ID}, zero fanout"));
    publish_child("publish").await;
    let state:(String,String,Option<String>,Option<String>)=sqlx::query_as("SELECT state,privacy,video_id,public_url FROM community_clips.publications WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap();
    assert_eq!(
        state,
        (
            "public".into(),
            "public".into(),
            Some(REMOTE_ID.into()),
            Some(format!("https://www.youtube.com/watch?v={REMOTE_ID}"))
        )
    );
    stage(
        11,
        format!("same remote object verified public {REMOTE_ID}"),
    );
    if ["announce-", "poll-", "dm-"]
        .iter()
        .any(|p| ext_fault.scenario.starts_with(p))
    {
        fanout_process(&sim_base, Some(&ext_fault)).await;
        let operation = if ext_fault.scenario.starts_with("announce-") {
            format!("announce:{publication}")
        } else if ext_fault.scenario.starts_with("poll-") {
            format!("poll:{publication}")
        } else {
            format!("dm:{publication}:discord:321")
        };
        let (state,msg,event):(String,Option<String>,Uuid)=sqlx::query_as("SELECT state,message_id,event_id FROM community_clips.discord_effects WHERE guild_id='123' AND operation=$1").bind(&operation).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "sending");
        assert!(msg.is_none());
        let target_count = || {
            let e = effects.lock().unwrap();
            if ext_fault.scenario.starts_with("announce-") {
                e.announcement
            } else if ext_fault.scenario.starts_with("poll-") {
                e.poll
            } else if ext_fault.scenario.starts_with("dm-open-") {
                e.dm_open
            } else {
                e.dm
            }
        };
        assert_eq!(
            target_count(),
            usize::from(ext_fault.scenario.ends_with("-after"))
        );
        sqlx::query("UPDATE community_clips.discord_effects SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND operation=$1").bind(&operation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE community_clips.outbox SET lease_until=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND event_id=$1").bind(event).execute(&pool).await.unwrap();
        fanout_process(&sim_base, None).await;
        let (state,msg):(String,Option<String>)=sqlx::query_as("SELECT state,message_id FROM community_clips.discord_effects WHERE guild_id='123' AND operation=$1").bind(&operation).fetch_one(&pool).await.unwrap();
        assert_eq!(state, "uncertain");
        assert!(msg.is_none());
        assert_eq!(
            target_count(),
            usize::from(ext_fault.scenario.ends_with("-after"))
        );
        assert_eq!(ext_fault.hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(sqlx::query_scalar::<_,bool>("SELECT delivered_at IS NULL FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1").bind(event).fetch_one(&pool).await.unwrap());
        println!("CCS17 DISCORD PASS {}: durable sending->uncertain, restart does not re-send, unresolved event not ACKed",ext_fault.scenario);
        manager.shutdown_all().await;
        gateway_task.abort();
        sim_task.abort();
        source_task.abort();
        publish_task.abort();
        admin_task.abort();
        pool.close().await;
        return;
    }
    let mux = fanout::Mux::new(pool.clone(), discord.clone(), lifecycle);
    let fan = a::worker::Worker::new(pool.clone());
    // Actual outbox loop drains all due events; no synthetic result or fanout rows.
    for _ in 0..100 {
        if !fan.run_once(&guild, &mux).await.unwrap() {
            break;
        }
    }
    let rows:Vec<(String,String,Option<String>)>=sqlx::query_as("SELECT operation,state,message_id FROM community_clips.discord_effects WHERE guild_id='123' AND operation LIKE $1 ORDER BY operation").bind(format!("%{publication}%")).fetch_all(&pool).await.unwrap();
    println!("CCS017 effects {rows:?}");
    let check = |key: String, msg: &str| {
        assert!(
            rows.iter()
                .any(|(k, s, m)| k == &key && s == "sent" && m.as_deref() == Some(msg)),
            "missing effect {key}"
        )
    };
    check(format!("announce:{publication}"), "900");
    stage(12, "Discord REST announcement + durable sent receipt");
    check(format!("dm:{publication}:discord:321"), "901");
    stage(
        13,
        "Creator DM to verified linked creator, global opt-out button and durable receipt",
    );
    check(format!("poll:{publication}"), "902");
    stage(14, "Discord native poll two candidates and durable receipt");
    {
        let e = effects.lock().unwrap();
        assert_eq!(
            (
                e.start,
                e.resume,
                e.chunk,
                e.visibility_write,
                e.announcement,
                e.dm_open,
                e.dm,
                e.poll
            ),
            (1, 1, 1, 1, 1, 1, 1, 1)
        );
        assert!(e.inspect >= 3);
        assert!(e.unexpected.is_empty(), "{:?}", e.unexpected);
        println!(
            "CCS017 COUNTS {}",
            json!({"twitch_token":e.token,"helix":e.helix,"discord_download":e.download,"discord_callback":e.callback,"discord_reply":e.reply,"youtube_init":e.start,"youtube_resume":e.resume,"youtube_chunk":e.chunk,"youtube_inspect":e.inspect,"youtube_visibility":e.visibility_write,"youtube_channels":e.channel,"discord_announcement":e.announcement,"discord_dm_open":e.dm_open,"discord_dm":e.dm,"discord_poll":e.poll})
        );
    }
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.outbox WHERE guild_id='123' AND event_type IN ('discord.announce','creator.notify') AND payload->>'publication_id'=$1 AND delivered_at IS NOT NULL").bind(&publication).fetch_one(&pool).await.unwrap(),2);
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.publication_items WHERE guild_id='123' AND publication_id=$1").bind(pid).fetch_one(&pool).await.unwrap(),2);
    println!("CCS017 COMPLETE same project {project} publication {publication} export {exid} upload {upload}");
    if std::env::var("CCS18_DRAIN_REGRESSION").as_deref() == Ok("1") {
        drain_regression(&pool, pid, &guild, &fan, &mux, &runtime).await;
    }
    if std::env::var("CCS17_MONITOR").as_deref() == Ok("1")
        || std::env::var("CCS18_SOAK").as_deref() == Ok("1")
    {
        // A second real project and attested final upload provide a queued intent
        // for a rights-gate failure without touching the first public object.
        sqlx::query(
            "UPDATE community_clips.discord_config SET team_channel_id='790' WHERE guild_id='123'",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture','fixture2'] WHERE guild_id='123'").execute(&pool).await.unwrap();
        let p2 = c
            .data(
                "POST",
                &format!("{PREFIX}/projects"),
                json!({"title":"coupled monitor queued fixture"}),
            )
            .await;
        let p2 = p2["project_id"].as_str().unwrap().to_owned();
        let p2id = Uuid::parse_str(&p2).unwrap();
        let mut r2 = 0u64;
        let mut items2 = Vec::new();
        r2 = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM community_clips.projects WHERE guild_id='123' AND project_id=$1",
        )
        .bind(p2id)
        .fetch_one(&pool)
        .await
        .unwrap() as u64;
        for id in &clips {
            let it = c
                .data(
                    "POST",
                    &format!("{PREFIX}/projects/{p2}/items"),
                    json!({"clip_id":id,"revision":r2,"note":"monitor"}),
                )
                .await;
            items2.push(it["item_id"].as_str().unwrap().to_owned());
            r2 += 1;
        }
        let ready = c
            .data(
                "PATCH",
                &format!("{PREFIX}/projects/{p2}"),
                json!({"revision":r2,"state":"ready"}),
            )
            .await;
        r2 = ready["revision"].as_u64().unwrap();
        let p2uploads = format!("{PREFIX}/projects/{p2}/uploads");
        let up=c.data("POST",&p2uploads,json!({"revision":r2,"kind":"final_video","filename":"monitor.mp4","size_bytes":bytes.len().to_string(),"sha256":sha})).await;
        let up = up["upload_id"].as_str().unwrap().to_owned();
        let p2path = format!("{p2uploads}/{up}");
        let response = c
            .req("PATCH", &p2path)
            .header("Content-Type", "application/offset+octet-stream")
            .header("Upload-Offset", "0")
            .body(bytes.clone())
            .send()
            .await
            .unwrap();
        assert!(response.status().is_success());
        assert_eq!(
            c.data("POST", &format!("{p2path}/complete"), Value::Null)
                .await["verified"],
            true
        );
        for _ in 0..5 {
            let r=c.data("POST",&p2uploads,json!({"revision":r2,"kind":"final_video","filename":"reserve.mp4","size_bytes":"9100000","sha256":null})).await;
            assert!(r["upload_id"].is_string());
        }
        let health = runtime.worker.store.clone();
        let local = tokio::task::spawn_blocking(move || health.storage_health("123").unwrap())
            .await
            .unwrap();
        assert!(
            local["guild_reserved_bytes"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                >= 45_500_000
        );
        let pub2=c.data("POST",&format!("{PREFIX}/projects/{p2}/publish"),json!({"revision":r2,"upload_id":up,"thumbnail_upload_id":null,"title":"monitor queued","intro":"fixture","confirmed_item_ids":items2,"target_channel_ref":"fixture2","visibility":"public","scheduled_at":null,"checklist":{"credits":true,"pitch":true,"content_review":true}})).await;
        let pub2 = Uuid::parse_str(pub2["publication_id"].as_str().unwrap()).unwrap();
        if std::env::var("CCS18_SOAK").as_deref() == Ok("1") {
            soak18(
                &c,
                &runtime,
                &pool,
                &dir,
                &guild,
                &effects,
                &a_source,
                &a_publish,
                &sim_base,
                &publication,
                pid,
                pub2,
                &clips,
                &bytes,
                &sha,
                exid,
            )
            .await;
            manager.shutdown_all().await;
            gateway_task.abort();
            sim_task.abort();
            source_task.abort();
            publish_task.abort();
            admin_task.abort();
            pool.close().await;
            return;
        }

        // Drain only the normal ledger events before inducing three coupled faults.
        for _ in 0..100 {
            if !fan.run_once(&guild, &mux).await.unwrap() {
                break;
            }
        }
        sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture'] WHERE guild_id='123'").execute(&pool).await.unwrap();
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.publication_use_gate('123',$1)"
        )
        .bind(pub2)
        .fetch_one(&pool)
        .await
        .unwrap());
        {
            let mut e = effects.lock().unwrap();
            e.remote_public = false;
            e.team_fail = true;
        }
        let mut visibility =
            tokio::process::Command::new(std::env::var("CCS017_B_SOCIAL_BINARY").unwrap())
                .args([
                    "review017_publisher_child",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .envs([
                    ("CCS017_A_PUBLISH", a_publish.as_str()),
                    ("CCS017_SIM", sim_base.as_str()),
                    ("CCS017_PUBLICATION", publication.as_str()),
                    ("CCS017_F_PHASE", "visibility-loop"),
                ])
                .kill_on_drop(true)
                .spawn()
                .unwrap();
        wait_count(&pool,"SELECT count(*) FROM community_clips.publication_visibility_checks WHERE guild_id='123' AND outcome='observed' AND visibility='private'",1).await;
        let health: Value = sqlx::query_scalar("SELECT community_clips.operational_health('123')")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(health["visibility_active_mismatches"], 1);
        assert_eq!(health["rights_gate"], 1);
        runtime.start_background();
        wait_count(&pool,"SELECT count(*) FROM community_clips.health_episodes WHERE guild_id='123' AND code IN ('visibility','rights_gate','storage_budget') AND active",3).await;
        wait_count(&pool,"SELECT count(*) FROM community_clips.team_alerts a JOIN community_clips.health_episodes h ON (a.guild_id,a.subject_id)=(h.guild_id,h.episode_id) JOIN community_clips.outbox o ON (a.guild_id,a.alert_id)=(o.guild_id,o.event_id) WHERE a.guild_id='123' AND h.code IN ('visibility','rights_gate','storage_budget') AND o.attempts>0 AND o.delivered_at IS NULL",3).await;
        assert_eq!(effects.lock().unwrap().team_sent, 0);
        println!("CCS17 MONITOR three active health episodes, actual F observation and real A worker, Discord unavailable");
        effects.lock().unwrap().team_fail = false;
        wait_count(&pool,"SELECT count(*) FROM community_clips.team_alerts a JOIN community_clips.health_episodes h ON (a.guild_id,a.subject_id)=(h.guild_id,h.episode_id) JOIN community_clips.outbox o ON (a.guild_id,a.alert_id)=(o.guild_id,o.event_id) WHERE a.guild_id='123' AND h.code IN ('visibility','rights_gate','storage_budget') AND o.delivered_at IS NOT NULL",3).await;
        assert_eq!(effects.lock().unwrap().team_sent, 3);
        // Bounded test: only scheduler due timestamp advanced, not an observation.
        // F still performs the real read-only request at its real 15s cadence.
        effects.lock().unwrap().remote_public = true;
        sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture','fixture2'] WHERE guild_id='123'").execute(&pool).await.unwrap();
        sqlx::query("UPDATE community_clips.publication_visibility_checks SET next_check=clock_timestamp() WHERE guild_id='123' AND publication_id=$1").bind(pid).execute(&pool).await.unwrap();
        let store = runtime.worker.store.clone();
        tokio::task::spawn_blocking(move || {
            store.reconcile(e::store::now(), 1).unwrap();
        })
        .await
        .unwrap();
        wait_count(&pool,"SELECT count(*) FROM community_clips.publication_visibility_checks WHERE guild_id='123' AND outcome='observed' AND visibility='public'",1).await;
        wait_count(&pool,"SELECT count(*) FROM community_clips.health_episodes WHERE guild_id='123' AND code IN ('visibility','rights_gate','storage_budget') AND NOT active",3).await;
        assert!(sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.publication_use_gate('123',$1)"
        )
        .bind(pub2)
        .fetch_one(&pool)
        .await
        .unwrap());
        std::fs::write(dir.join("visibility-stop"), "stop").unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(25), visibility.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        {
            let e = effects.lock().unwrap();
            assert_eq!(
                (
                    e.start,
                    e.chunk,
                    e.visibility_write,
                    e.announcement,
                    e.dm,
                    e.poll,
                    e.team_sent
                ),
                (1, 1, 1, 1, 1, 1, 3)
            );
        }
        println!("CCS17 MONITOR PASS: three coupled alarms delivered exactly once and all three recovered; F read-only cadence and actual A periodic worker, due-time fixture acceleration");
    }
    if std::env::var("CCS017_OPS").as_deref() == Ok("1") {
        use std::sync::atomic::Ordering::SeqCst;
        // Use the real legacy erasure entry point, which resolves the verified
        // Twitch identity before unlink. No manually fabricated privacy event.
        sqlx::query("UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='123'")
            .execute(&pool)
            .await
            .unwrap();
        dl_community::privacy::delete_user_data(
            &pool,
            321,
            "ops-fixture".into(),
            chrono::Utc::now().timestamp(),
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM core.discord_platform_connections WHERE discord_id=321"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            0
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.erased_subjects WHERE subject_hash IN (community_clips.subject_hash('twitch:321'),community_clips.subject_hash('discord:321'))").fetch_one(&pool).await.unwrap(),2);
        let bp = sqlx::PgPool::connect(&std::env::var("CCS017_B_DASH_DSN").unwrap())
            .await
            .unwrap();
        let fp = sqlx::PgPool::connect(&std::env::var("CCS017_B_BOT_DSN").unwrap())
            .await
            .unwrap();
        let pending = |consumer: &'static str| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND consumer=$1 AND acked_at IS NULL").bind(consumer).fetch_one(&pool).await.unwrap()
            }
        };
        let source_pending = pending("twitch").await;
        let publisher_pending = pending("publisher").await;
        assert_eq!(source_pending, 1);
        assert!(publisher_pending >= 1);
        crash_at_ack(
            "CCS017_B_DASH_BINARY",
            "review017_promotion_child",
            &[
                ("CCS017_A_SOURCE", &a_source),
                ("CCS017_B_MODE", "privacy-crash"),
            ],
            &source_fault,
        )
        .await;
        assert_eq!(pending("twitch").await, source_pending);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_promotion.erasure_receipts WHERE guild_id='123'"
            )
            .fetch_one(&bp)
            .await
            .unwrap(),
            1
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_promotion.sources WHERE owner_id='321'"
            )
            .fetch_one(&bp)
            .await
            .unwrap(),
            0
        );
        source_fault.hits.store(0, SeqCst);
        source_fault.mode.store(2, SeqCst);
        child(
            "CCS017_B_DASH_BINARY",
            "review017_promotion_child",
            &[
                ("CCS017_A_SOURCE", &a_source),
                ("CCS017_B_MODE", "privacy-error"),
            ],
        )
        .await;
        assert_eq!(source_fault.hits.load(SeqCst), 1);
        assert_eq!(pending("twitch").await, 0);
        source_fault.mode.store(0, SeqCst);
        child(
            "CCS017_B_DASH_BINARY",
            "review017_promotion_child",
            &[
                ("CCS017_A_SOURCE", &a_source),
                ("CCS017_B_MODE", "privacy-drain"),
            ],
        )
        .await;
        crash_at_ack(
            "CCS017_B_SOCIAL_BINARY",
            "review017_publisher_child",
            &[
                ("CCS017_A_PUBLISH", &a_publish),
                ("CCS017_SIM", &sim_base),
                ("CCS017_PUBLICATION", &publication),
                ("CCS017_F_PHASE", "privacy-crash"),
            ],
            &publisher_fault,
        )
        .await;
        assert_eq!(pending("publisher").await, publisher_pending);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_publish.privacy_receipts WHERE guild_id='123'"
            )
            .fetch_one(&fp)
            .await
            .unwrap(),
            1
        );
        publisher_fault.hits.store(0, SeqCst);
        publisher_fault.mode.store(2, SeqCst);
        publish_child("privacy-error").await;
        assert_eq!(publisher_fault.hits.load(SeqCst), 1);
        assert_eq!(pending("publisher").await, publisher_pending - 1);
        publisher_fault.mode.store(0, SeqCst);
        publish_child("privacy-drain").await;
        assert_eq!(pending("publisher").await, 0);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM community_publish.privacy_receipts WHERE guild_id='123'"
            )
            .fetch_one(&fp)
            .await
            .unwrap(),
            publisher_pending
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND (acked_at IS NULL OR subject_id IS NOT NULL)").fetch_one(&pool).await.unwrap(),0);
        assert!(!sqlx::query_scalar::<_, bool>(
            "SELECT community_clips.observe_eligibility('123','twitch:321',true,now())"
        )
        .fetch_one(&pool)
        .await
        .unwrap());
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.discord_effects WHERE guild_id='123' AND operation LIKE 'dm:%' AND target='321'").fetch_one(&pool).await.unwrap(),0);
        {
            let e = effects.lock().unwrap();
            assert_eq!(
                (
                    e.start,
                    e.chunk,
                    e.visibility_write,
                    e.announcement,
                    e.dm,
                    e.poll
                ),
                (1, 1, 1, 1, 1, 1)
            );
        }
        bp.close().await;
        fp.close().await;
        println!("CCS OPS ERASURE ACK PASS B={source_pending} F={publisher_pending}; both SIGKILL, lost ACK after A commit, restart and drain, no duplicate provider effect");
    }
    manager.shutdown_all().await;
    gateway_task.abort();
    sim_task.abort();
    source_task.abort();
    publish_task.abort();
    admin_task.abort();
    pool.close().await;
}

// Test-only full-duration scenario. No fixture acceleration of TTL/monitor leases.
// Test-only drain accounting. Only the exact initial, validated publication
// retention schedule may remain pending; future retries are never exempt.
async fn drain_snapshot(pool: &sqlx::PgPool, publication: Uuid) -> Vec<Value> {
    let mut conn = pool.acquire().await.unwrap();
    drain_snapshot_conn(&mut conn, publication).await
}
async fn drain_snapshot_conn(conn: &mut sqlx::PgConnection, publication: Uuid) -> Vec<Value> {
    sqlx::query_scalar::<_,Value>(r#"SELECT jsonb_build_object(
        'event_id',o.event_id,
        'request_id',CASE WHEN o.request_id ~ '^[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$' THEN o.request_id ELSE '[redacted]' END,
        'event_type',CASE WHEN o.event_type IN ('discord.announce','creator.notify','team.alert','publication.public','retention.due','grant.changed','source.upserted','clip.blocked','project.changed','export.ready','publication.processing','publication.failed','publication.uncertain') THEN o.event_type ELSE '[unknown]' END,
        'occurred_at',o.occurred_at,'not_before',o.not_before,'attempts',o.attempts,
        'generation',o.lease_generation,'lease_until',o.lease_until,
        'dead_letter',o.dead_letter,'delivered_at',o.delivered_at,'payload_redacted',o.payload='{}'::jsonb,
        'reason',CASE WHEN o.payload->>'reason'='published_ttl' THEN 'published_ttl' END,
        'asset_ref',CASE WHEN o.payload->>'asset_ref' ~ '^[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$' THEN o.payload->>'asset_ref' END,
        'payload_not_before',CASE WHEN o.event_type='retention.due' AND o.payload->>'not_before' ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}([.][0-9]+)?(Z|[+-][0-9]{2}:[0-9]{2})$' THEN o.payload->>'not_before' END,
        'receipts',(SELECT coalesce(jsonb_agg(CASE WHEN d.consumer IN ('community-clips-fanout-v1','community-clips-media-retention','community-clips-ledger','community-clips-discord','community-clips-off-uncertain','community-clips-off-cancelled') THEN d.consumer ELSE '[unknown]' END ORDER BY d.consumer),'[]')
          FROM community_clips.delivery_log d WHERE (d.guild_id,d.event_id)=(o.guild_id,o.event_id)),
        'scheduled',CASE WHEN o.event_type='retention.due' AND o.payload->>'reason'='published_ttl'
          AND o.request_id ~ '^[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}$'
          AND o.attempts=0 AND o.lease_generation=0 AND o.lease_until IS NULL
          AND NOT o.dead_letter AND o.delivered_at IS NULL
          AND o.not_before>clock_timestamp()+interval '180 seconds'
          AND abs(extract(epoch FROM o.not_before-o.occurred_at)-1209600)<5
          AND NOT EXISTS(SELECT 1 FROM community_clips.delivery_log d WHERE (d.guild_id,d.event_id)=(o.guild_id,o.event_id))
          AND EXISTS(SELECT 1 FROM community_clips.publication_items i
            JOIN community_clips.guild_clips c USING(guild_id,clip_id)
            JOIN community_clips.sources s USING(guild_id,provider,source_id)
            WHERE i.guild_id=o.guild_id AND i.publication_id=$1 AND
              (s.blob_ref=o.payload->>'asset_ref' OR (s.provider='upload' AND s.source_id=o.payload->>'asset_ref')))
          AND EXISTS(SELECT 1 FROM community_clips.media_public_refs r WHERE r.guild_id=o.guild_id
            AND r.publication_id=$1 AND r.asset_ref=o.payload->>'asset_ref')
          THEN CASE WHEN pg_input_is_valid(o.payload->>'not_before','timestamp with time zone') THEN coalesce(abs(extract(epoch FROM ((o.payload->>'not_before')::timestamptz-o.not_before)))<=0.000001,false) ELSE false END
          ELSE false END)
        FROM community_clips.outbox o WHERE o.guild_id='123'
        AND (o.delivered_at IS NULL OR o.dead_letter) ORDER BY o.event_id"#)
        .bind(publication).fetch_all(conn).await.unwrap()
}
fn scheduled_baseline(rows: &[Value]) -> Vec<Value> {
    let expected: Vec<_> = rows
        .iter()
        .filter(|r| r["scheduled"] == true)
        .cloned()
        .collect();
    assert_eq!(
        expected.len(),
        2,
        "expected exactly two published-original retention schedules: {rows:?}"
    );
    assert_ne!(expected[0]["asset_ref"], expected[1]["asset_ref"]);
    assert_eq!(expected[0]["request_id"], expected[1]["request_id"]);
    expected
}
fn drain_complete(rows: &[Value], expected: &[Value]) -> bool {
    rows == expected && expected.len() == 2 && expected.iter().all(|r| r["scheduled"] == true)
}
async fn drain_regression(
    pool: &sqlx::PgPool,
    publication: Uuid,
    guild: &Snowflake,
    fan: &a::worker::Worker,
    mux: &fanout::Mux,
    runtime: &Runtime,
) {
    let rows = drain_snapshot(pool, publication).await;
    let expected = scheduled_baseline(&rows);
    assert_eq!(rows.len(), 2, "old drain would reject both future events");
    assert!(drain_complete(&rows, &expected));
    for (field, value) in [
        ("attempts", json!(1)),
        ("generation", json!(1)),
        ("dead_letter", json!(true)),
        ("lease_until", json!("active")),
        ("scheduled", json!(false)),
        ("event_type", json!("creator.notify")),
        ("event_id", json!("other")),
        ("not_before", json!("changed")),
        ("payload_not_before", json!("changed")),
        ("receipts", json!(["unexpected"])),
        ("asset_ref", json!("wrong-asset")),
        ("request_id", json!("different-operation")),
    ] {
        let mut changed = rows.clone();
        changed[0][field] = value;
        assert!(
            !drain_complete(&changed, &expected),
            "accepted changed {field}"
        );
    }
    let mut extra = rows.clone();
    extra.push(rows[0].clone());
    assert!(!drain_complete(&extra, &expected));
    assert!(!drain_complete(&rows[..1], &expected));
    let claimable: i64 =
        sqlx::query_scalar("SELECT count(*) FROM community_clips.claim_outbox_mode('123',60,true)")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(claimable, 0);
    assert_eq!(drain_snapshot(pool, publication).await, expected);
    println!("CCS18 DRAIN BASELINE {}", json!(expected));
    let id = Uuid::parse_str(expected[0]["event_id"].as_str().unwrap()).unwrap();
    let asset = expected[0]["asset_ref"].as_str().unwrap();
    let control = expected[1]["asset_ref"].as_str().unwrap();
    // Real database negative cases, rolled back individually. The old
    // snapshot comparison tests alone could miss a SQL-classification bug.
    for (name, statement) in [
        ("due", "UPDATE community_clips.outbox SET not_before=clock_timestamp()-interval '1 second' WHERE guild_id='123' AND event_id=$1"),
        ("changed_due", "UPDATE community_clips.outbox SET not_before=not_before+interval '1 day' WHERE guild_id='123' AND event_id=$1"),
        ("retry", "UPDATE community_clips.outbox SET attempts=1,not_before=clock_timestamp()+interval '1 hour' WHERE guild_id='123' AND event_id=$1"),
        ("lease", "UPDATE community_clips.outbox SET lease_until=clock_timestamp()+interval '60 seconds' WHERE guild_id='123' AND event_id=$1"),
        ("generation", "UPDATE community_clips.outbox SET lease_generation=1 WHERE guild_id='123' AND event_id=$1"),
        ("dead_letter", "UPDATE community_clips.outbox SET dead_letter=true WHERE guild_id='123' AND event_id=$1"),
        ("unknown_type", "UPDATE community_clips.outbox SET event_type='fixture.unknown' WHERE guild_id='123' AND event_id=$1"),
        ("extra_unknown", "INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload) SELECT guild_id,gen_random_uuid(),request_id,'fixture.unknown','{}'::jsonb FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1"),
        ("partial_receipt", "INSERT INTO community_clips.delivery_log(guild_id,event_id,consumer) VALUES('123',$1,'community-clips-media-retention')"),
    ] {
        let mut tx=pool.begin().await.unwrap();
        assert_eq!(sqlx::query(statement).bind(id).execute(&mut *tx).await.unwrap().rows_affected(),1);
        let changed=drain_snapshot_conn(&mut *tx,publication).await;
        assert!(!drain_complete(&changed,&expected),"accepted real database case {name}");
        tx.rollback().await.unwrap();
        assert_eq!(drain_snapshot(pool,publication).await,expected);
        println!("CCS18 DRAIN SQL NEGATIVE PASS {name}");
    }
    // Controlled time ONLY in the short, isolated regression fixture.
    // Move exactly one genuine publication schedule and corresponding
    // authoritative public-ref timestamp onto a near-future test timeline.
    // No clock change, no production migration, no fake ACK, no soak use.
    assert_eq!(std::env::var("CCS18_DRAIN_REGRESSION").as_deref(), Ok("1"));
    assert_ne!(std::env::var("CCS18_SOAK").as_deref(), Ok("1"));
    let mut tx = pool.begin().await.unwrap();
    let due: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar("SELECT clock_timestamp()+interval '5 seconds'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(sqlx::query("UPDATE community_clips.outbox SET occurred_at=$2-interval '14 days',not_before=$2,payload=jsonb_set(payload,'{not_before}',to_jsonb($2::timestamptz)) WHERE guild_id='123' AND event_id=$1 AND attempts=0 AND lease_generation=0 AND delivered_at IS NULL AND NOT dead_letter").bind(id).bind(due).execute(&mut *tx).await.unwrap().rows_affected(),1);
    assert_eq!(sqlx::query("UPDATE community_clips.media_public_refs SET confirmed_at=$3-interval '14 days' WHERE guild_id='123' AND publication_id=$1 AND asset_ref=$2").bind(publication).bind(asset).bind(due).execute(&mut *tx).await.unwrap().rows_affected(),1);
    tx.commit().await.unwrap();
    assert!(
        !fan.run_once(guild, mux).await.unwrap(),
        "future event claimed prematurely"
    );
    assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id='123' AND asset_ref=$1)").bind(asset).fetch_one(pool).await.unwrap());
    let until = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let ready:bool=sqlx::query_scalar("SELECT not_before<=clock_timestamp() FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1").bind(id).fetch_one(pool).await.unwrap();
        if ready {
            break;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "controlled due boundary not reached"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(!drain_complete(
        &drain_snapshot(pool, publication).await,
        &expected
    ));
    // Probe a real claim and stale ACK inside an isolated rolled-back transaction;
    // the actual worker below still has to claim and deliver the genuine event.
    let mut tx = pool.begin().await.unwrap();
    let claimed: (Uuid, i64) = sqlx::query_as(
        "SELECT event_id,lease_generation FROM community_clips.claim_outbox_mode('123',60,true)",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(claimed, (id, 1));
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT community_clips.ack_outbox('123',$1,0)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    assert!(
        fan.run_once(guild, mux).await.unwrap(),
        "due event not processed"
    );
    let ack: (i32,i64,bool,bool,bool)=sqlx::query_as("SELECT attempts,lease_generation,delivered_at IS NOT NULL,lease_until IS NULL,dead_letter FROM community_clips.outbox WHERE guild_id='123' AND event_id=$1").bind(id).fetch_one(pool).await.unwrap();
    assert_eq!(ack, (1, 1, true, true, false));
    let receipts:Vec<String>=sqlx::query_scalar("SELECT consumer FROM community_clips.delivery_log WHERE guild_id='123' AND event_id=$1 ORDER BY consumer").bind(id).fetch_all(pool).await.unwrap();
    assert_eq!(
        receipts,
        vec![
            "community-clips-fanout-v1".to_owned(),
            "community-clips-media-retention".to_owned()
        ]
    );
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id='123' AND asset_ref=$1)").bind(asset).fetch_one(pool).await.unwrap(),"retention not committed");
    assert!(!sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id='123' AND asset_ref=$1)").bind(control).fetch_one(pool).await.unwrap(),"unaged control retired");
    let store = runtime.worker.store.clone();
    let inventory = tokio::task::spawn_blocking(move || store.inventory("123").unwrap())
        .await
        .unwrap();
    assert!(
        !inventory.iter().any(|r| r.asset.to_string() == asset),
        "retired original remains in inventory"
    );
    assert!(
        inventory.iter().any(|r| r.asset.to_string() == control),
        "unaged control missing"
    );
    assert!(
        !fan.run_once(guild, mux).await.unwrap(),
        "duplicate claim or control claimed"
    );
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT community_clips.ack_outbox('123',$1,1)")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap(),
        "duplicate ACK accepted"
    );
    assert_eq!(
        drain_snapshot(pool, publication).await,
        vec![expected[1].clone()]
    );
    println!(
        "CCS18 DRAIN DUE ACK PASS {}",
        json!({"event_id":id,"asset_ref":asset,"due":due,"attempts":ack.0,"generation":ack.1,"receipts":receipts,"retired":true,"control_preserved":true})
    );
    println!("CCS18 DRAIN REGRESSION PASS {}", json!(expected));
}

async fn soak18(
    c: &Client,
    runtime: &Runtime,
    pool: &sqlx::PgPool,
    dir: &FsPath,
    guild: &Snowflake,
    effects: &Arc<Mutex<Effects>>,
    a_source: &str,
    a_publish: &str,
    sim_base: &str,
    publication: &str,
    pid: Uuid,
    pub2: Uuid,
    clips: &[String],
    bytes: &[u8],
    sha: &str,
    initial_export: &str,
) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let evidence = PathBuf::from(std::env::var("CCS017_LOG").unwrap());
    assert!(evidence.ends_with(std::env::var("CCS18_RUN_NAME").unwrap()));
    let mut journal = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(evidence.join("soak-samples.jsonl"))
        .unwrap();
    let log = |file: &mut std::fs::File, value: Value| {
        writeln!(file, "{}", value).unwrap();
        file.sync_data().unwrap();
    };

    let expected_retention = scheduled_baseline(&drain_snapshot(pool, pid).await);
    log(
        &mut journal,
        json!({"event":"retention_baseline","rows":expected_retention}),
    );
    effects.lock().unwrap().soak_oauth_actor = Some("321".into());
    let login = c
        .http
        .get(format!("{}/community-clips/login", c.base))
        .header("Host", HOST)
        .send()
        .await
        .unwrap();
    assert!(login.status().is_redirection());
    let nonce = login.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cb = c
        .http
        .get(format!(
            "{}/community-clips/oauth-complete?state_id=fixture",
            c.base
        ))
        .header("Host", HOST)
        .header("Cookie", nonce)
        .send()
        .await
        .unwrap();
    assert!(cb.status().is_redirection());
    let nonowner_cookie = cb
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
    effects.lock().unwrap().soak_oauth_actor = None;
    let mut nonowner = Client {
        http: c.http.clone(),
        base: c.base.clone(),
        cookie: nonowner_cookie,
        csrf: String::new(),
    };
    let token = nonowner
        .req("GET", "/community-clips/session")
        .send()
        .await
        .unwrap();
    assert_eq!(token.status(), StatusCode::OK);
    nonowner.csrf = token.json::<Value>().await.unwrap()["csrf_token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        nonowner
            .req("GET", "/community-clips/owner/config")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let addr: SocketAddr = c.base.strip_prefix("http://").unwrap().parse().unwrap();
    let cfg = dir.join("soak-browser.json");
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&cfg)
        .unwrap()
        .write_all(
            json!({"port":addr.port(),"cookie":c.cookie})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let cert = dir.join("fixture.crt");
    let key = dir.join("fixture.key");
    assert!(tokio::process::Command::new("/usr/bin/openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=fixture.invalid",
            "-addext",
            "subjectAltName=DNS:admin.deutsche-deadlock-community.de",
            "-out"
        ])
        .arg(&cert)
        .arg("-keyout")
        .arg(&key)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .unwrap()
        .success());
    let mut browser = tokio::process::Command::new("node")
        .arg(std::env::var("CCS18_BROWSER_SCRIPT").unwrap())
        .arg(dir)
        .arg(evidence.join("browser.jsonl"))
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let ready = tokio::time::Instant::now() + Duration::from_secs(120);
    while !dir.join("soak-browser-ready").is_file() {
        assert!(
            browser.try_wait().unwrap().is_none(),
            "browser failed startup"
        );
        assert!(
            tokio::time::Instant::now() < ready,
            "browser startup timeout"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    effects.lock().unwrap().remote_public = false;
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture'] WHERE guild_id='123'").execute(pool).await.unwrap();
    let mut visibility =
        tokio::process::Command::new(std::env::var("CCS017_B_SOCIAL_BINARY").unwrap())
            .args([
                "review017_publisher_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .envs([
                ("CCS017_A_PUBLISH", a_publish),
                ("CCS017_SIM", sim_base),
                ("CCS017_PUBLICATION", publication),
                ("CCS017_F_PHASE", "visibility-loop"),
                ("CCS18_SOAK", "1"),
            ])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
    runtime.start_background();
    let start = tokio::time::Instant::now();
    let duration = Duration::from_secs(7260);
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut rounds = 0u64;
    let (mut owner_ok, mut export_ok, mut media_ok, mut erase_ok, mut conflict_count) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    let deadlocks: i64 = sqlx::query_scalar(
        "SELECT deadlocks FROM pg_stat_database WHERE datname=current_database()",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    log(
        &mut journal,
        json!({"event":"SOAK_START","wall":chrono::Utc::now().to_rfc3339(),"minimum_seconds":7200,"target_seconds":7260,"tabs":10}),
    );
    // Independent outage schedule, not tied to request completion or artificially advanced time.
    let ep = effects.clone();
    let fp = pool.clone();
    let faults = tokio::spawn(async move {
        let mut minute = tokio::time::interval(Duration::from_secs(60));
        minute.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        for n in 0..120u64 {
            minute.tick().await;
            {
                let mut e = ep.lock().unwrap();
                e.soak_member_mode = if n % 2 == 0 { 1 } else { 2 };
                e.team_fail = true;
            }
            println!(
                "CCS18 FAULT minute {n} mode {}",
                if n % 2 == 0 { "503" } else { "429" }
            );
            tokio::time::sleep(Duration::from_secs(18)).await;
            {
                let mut e = ep.lock().unwrap();
                e.soak_member_mode = 0;
                e.team_fail = false;
            }
            // Force SSE invalidation through an ordinary config revision change in fixture.
            sqlx::query("UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='123'").execute(&fp).await.unwrap();
        }
    });
    let mut phase = usize::MAX;
    let mut latest_export = initial_export.to_owned();
    while start.elapsed() < duration {
        tick.tick().await;
        if start.elapsed() >= duration {
            break;
        }
        assert!(
            browser.try_wait().unwrap().is_none(),
            "browser exited before soak end"
        );
        assert!(
            visibility.try_wait().unwrap().is_none(),
            "visibility exited before soak end"
        );
        let elapsed = start.elapsed().as_secs();
        let next_phase = if elapsed < 1800 {
            0
        } else if elapsed < 3600 {
            1
        } else if elapsed < 5400 {
            2
        } else {
            3
        };
        if next_phase != phase {
            phase = next_phase;
            effects.lock().unwrap().remote_public = phase % 2 == 1;
            let targets = if phase % 2 == 1 {
                vec!["fixture", "fixture2"]
            } else {
                vec!["fixture"]
            };
            sqlx::query(
                "UPDATE community_clips.guild_settings SET target_channels=$1 WHERE guild_id='123'",
            )
            .bind(targets)
            .execute(pool)
            .await
            .unwrap();
            println!("CCS18 PHASE {phase} at {elapsed}s (natural visibility due times)");
        }
        // Execute competing mutations after the recurring 18s outage window.
        tokio::time::sleep(Duration::from_secs(20)).await;
        // Unchanged rights/owner context; create fresh project using actual protected HTTP API.
        let p = c
            .data(
                "POST",
                &format!("{PREFIX}/projects"),
                json!({"title":format!("Soak round {rounds}")}),
            )
            .await;
        let project = p["project_id"].as_str().unwrap();
        let revision = p["revision"].as_u64().unwrap();
        c.data(
            "POST",
            &format!("{PREFIX}/projects/{project}/items"),
            json!({"clip_id":clips[0],"revision":revision,"note":"soak"}),
        )
        .await;
        let ready = c
            .data(
                "PATCH",
                &format!("{PREFIX}/projects/{project}"),
                json!({"revision":revision+1,"state":"ready"}),
            )
            .await;
        let revision = ready["revision"].as_u64().unwrap();
        let owner_path = format!("{PREFIX}/projects/{project}/responsible");
        let export_path = format!("{PREFIX}/projects/{project}/exports");
        let upload_path = format!("{PREFIX}/projects/{project}/uploads");
        let preview_path = format!("{PREFIX}/clips/{}/preview", clips[0]);
        let user = 70000000 + rounds as i64;
        // Test-only identity fixture: real linked synthetic account data, then legacy erasure.
        sqlx::query("INSERT INTO core.discord_platform_connections(discord_id,platform,platform_user_id,platform_login,verified) VALUES($1,'twitch',$2,$3,true)").bind(user).bind(user.to_string()).bind(format!("soak{user}")).execute(pool).await.unwrap();
        let erase = dl_community::privacy::delete_user_data(
            pool,
            user,
            "soak-fixture".into(),
            chrono::Utc::now().timestamp(),
        );
        let assign = json!({"revision":revision,"responsible_id":"42"});
        let export = json!({"revision":revision});
        let upload = json!({"revision":revision,"kind":"final_video","filename":"soak.mp4","size_bytes":bytes.len().to_string(),"sha256":sha});
        let t = tokio::time::Instant::now();
        let (o1, o2, ex, up, pr, er) = tokio::join!(
            c.req("POST", &owner_path).json(&assign).send(),
            c.req("POST", &owner_path).json(&assign).send(),
            c.req("POST", &export_path).json(&export).send(),
            c.req("POST", &upload_path).json(&upload).send(),
            c.req("GET", &preview_path).send(),
            erase
        );
        er.unwrap();
        erase_ok += 1;
        let statuses = [o1.unwrap().status(), o2.unwrap().status()];
        assert_eq!(
            statuses.iter().filter(|s| s.is_success()).count(),
            1,
            "owner CAS must have one winner: {statuses:?}"
        );
        assert_eq!(
            statuses
                .iter()
                .filter(|s| **s == StatusCode::CONFLICT)
                .count(),
            1
        );
        owner_ok += 1;
        conflict_count += 1;
        assert_eq!(pr.unwrap().status(), StatusCode::OK);
        let ex = ex.unwrap();
        let up = up.unwrap();
        let check = |s: StatusCode| {
            assert!(
                s.is_success()
                    || s == StatusCode::CONFLICT
                    || s == StatusCode::UNPROCESSABLE_ENTITY
                    || s == StatusCode::FORBIDDEN,
                "unexpected concurrent status {s}"
            )
        };
        check(ex.status());
        check(up.status());
        let rev = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM community_clips.projects WHERE guild_id='123' AND project_id=$1",
        )
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(pool)
        .await
        .unwrap() as u64;
        let ex = if ex.status().is_success() {
            ex.json::<Value>().await.unwrap()["data"].clone()
        } else {
            conflict_count += 1;
            c.data("POST", &export_path, json!({"revision":rev})).await
        };
        let ex = if ex["revision"].as_u64() != Some(rev) {
            c.data("POST", &export_path, json!({"revision":rev})).await
        } else {
            ex
        };
        let exid = ex["export_id"].as_str().unwrap();
        latest_export = exid.to_owned();
        let zip = c.bytes(&format!("{PREFIX}/exports/{exid}/download")).await;
        assert!(zip.starts_with(b"PK"));
        println!(
            "CCS18 EXPORT round {} bytes={} limit=10000000",
            rounds + 1,
            zip.len()
        );
        export_ok += 1;
        let up = if up.status().is_success() {
            up.json::<Value>().await.unwrap()["data"].clone()
        } else {
            conflict_count += 1;
            c.data("POST",&upload_path,json!({"revision":rev,"kind":"final_video","filename":"soak.mp4","size_bytes":bytes.len().to_string(),"sha256":sha})).await
        };
        let id = up["upload_id"].as_str().unwrap();
        let path = format!("{upload_path}/{id}");
        let chunk = c
            .req("PATCH", &path)
            .header("Content-Type", "application/offset+octet-stream")
            .header("Upload-Offset", "0")
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap();
        assert!(chunk.status().is_success(), "soak chunk {}", chunk.status());
        let done = c
            .data("POST", &format!("{path}/complete"), Value::Null)
            .await;
        assert_eq!(done["verified"], true);
        media_ok += 1;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM core.discord_platform_connections WHERE discord_id=$1"
            )
            .bind(user)
            .fetch_one(pool)
            .await
            .unwrap(),
            0
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.erased_subjects WHERE subject_hash IN (community_clips.subject_hash('discord:'||$1::bigint::text),community_clips.subject_hash('twitch:'||$1::bigint::text))").bind(user).fetch_one(pool).await.unwrap(),2);
        assert!(!sqlx::query_scalar::<_,bool>("SELECT community_clips.observe_eligibility('123','twitch:'||$1::bigint::text,true,now())").bind(user).fetch_one(pool).await.unwrap());
        child(
            "CCS017_B_DASH_BINARY",
            "review017_promotion_child",
            &[
                ("CCS017_A_SOURCE", a_source),
                ("CCS017_B_MODE", "soak-privacy-drain"),
            ],
        )
        .await;
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.privacy_deliveries WHERE consumer='twitch' AND acked_at IS NULL").fetch_one(pool).await.unwrap(),0);
        // Negative checks are actual HTTP requests; no data from foreign tenant or missing CSRF.
        let unauthorized = nonowner
            .req("POST", &owner_path)
            .json(&json!({"revision":rev,"responsible_id":"42"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::FORBIDDEN);
        let foreign = c
            .req("GET", "/api/community-clips/v1/guilds/456/dashboard")
            .send()
            .await
            .unwrap();
        assert!(matches!(foreign.status().as_u16(), 403 | 404));
        let bad = c
            .http
            .post(format!("{}{PREFIX}/projects", c.base))
            .header("Host", HOST)
            .header("Origin", ORIGIN)
            .header("Cookie", &c.cookie)
            .json(&json!({"title":"must not exist"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::FORBIDDEN);
        let stats:Value=sqlx::query_scalar("SELECT jsonb_build_object('pending',count(*) FILTER(WHERE delivered_at IS NULL AND NOT dead_letter),'dead_letter',count(*) FILTER(WHERE dead_letter),'oldest_pending_s',coalesce(extract(epoch FROM now()-min(occurred_at) FILTER(WHERE delivered_at IS NULL AND NOT dead_letter)),0),'attempts',coalesce(sum(attempts),0)) FROM community_clips.outbox WHERE guild_id='123'").fetch_one(pool).await.unwrap();
        let db:Value=sqlx::query_scalar("SELECT jsonb_build_object('deadlocks',d.deadlocks,'connections',d.numbackends,'lock_waiters',(SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND wait_event_type='Lock'),'temp_bytes',d.temp_bytes) FROM pg_stat_database d WHERE datname=current_database()").fetch_one(pool).await.unwrap();
        assert_eq!(db["deadlocks"].as_i64().unwrap(), deadlocks);
        let health: Value = sqlx::query_scalar("SELECT community_clips.operational_health('123')")
            .fetch_one(pool)
            .await
            .unwrap();
        let store = runtime.worker.store.clone();
        let storage = tokio::task::spawn_blocking(move || store.storage_health("123").unwrap())
            .await
            .unwrap();
        let rss = std::fs::read_to_string("/proc/self/status")
            .unwrap()
            .lines()
            .filter(|l| {
                l.starts_with("VmRSS:") || l.starts_with("Threads:") || l.starts_with("FDSize:")
            })
            .collect::<Vec<_>>()
            .join("; ");
        let external = {
            let e = effects.lock().unwrap();
            assert_eq!(
                (
                    e.start,
                    e.chunk,
                    e.visibility_write,
                    e.announcement,
                    e.dm_open,
                    e.dm,
                    e.poll
                ),
                (1, 1, 1, 1, 1, 1, 1)
            );
            assert!(e.unexpected.is_empty(), "{:?}", e.unexpected);
            json!({"member_503":e.soak_503,"member_429":e.soak_429,"team_sent":e.team_sent,"team_unique":e.soak_team_nonces.len(),"provider_inspect":e.inspect})
        };
        rounds += 1;
        log(
            &mut journal,
            json!({"event":"round","elapsed_s":start.elapsed().as_secs(),"wall":chrono::Utc::now().to_rfc3339(),"round":rounds,"phase":phase,"mutation_ms":t.elapsed().as_millis(),"owner_ok":owner_ok,"media_ok":media_ok,"export_ok":export_ok,"erase_ok":erase_ok,"conflicts":conflict_count,"db":db,"outbox":stats,"health":health,"storage":storage,"rss":rss,"external":external}),
        );
    }
    faults.abort();
    let _ = faults.await;
    {
        let mut e = effects.lock().unwrap();
        e.soak_member_mode = 0;
        e.team_fail = false;
        e.remote_public = true;
    }
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY['fixture','fixture2'] WHERE guild_id='123'").execute(pool).await.unwrap();
    assert!(start.elapsed() >= Duration::from_secs(7200));
    assert!(
        rounds >= 100
            && owner_ok == rounds
            && export_ok == rounds
            && media_ok == rounds
            && erase_ok == rounds
            && conflict_count >= rounds
    );
    // Natural cadence, no manual next_check/lease/TTL adjustment.
    let limit = tokio::time::Instant::now() + Duration::from_secs(180);
    loop {
        let active:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.health_episodes WHERE guild_id='123' AND code IN ('visibility','rights_gate','storage_budget') AND active").fetch_one(pool).await.unwrap();
        let rows = drain_snapshot(pool, pid).await;
        let complete = drain_complete(&rows, &expected_retention);
        log(
            &mut journal,
            json!({"event":"drain","active":active,"rows":rows,"complete":complete}),
        );
        if active == 0 && complete {
            break;
        }
        assert!(
            tokio::time::Instant::now() < limit,
            "recovery/drain timeout: {active} active / rows {rows:?}"
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    let episodes:i64=sqlx::query_scalar("SELECT count(DISTINCT code) FROM community_clips.health_episodes WHERE guild_id='123' AND code IN ('visibility','rights_gate','storage_budget')").fetch_one(pool).await.unwrap();
    assert_eq!(episodes, 3);
    let delivered:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.discord_effects WHERE guild_id='123' AND operation LIKE 'team:%' AND state='sent'").fetch_one(pool).await.unwrap();
    assert_eq!(delivered as usize, effects.lock().unwrap().team_sent);
    let observations:i64=sqlx::query_scalar("SELECT count(*) FROM community_clips.publication_visibility_checks WHERE guild_id='123' AND publication_id=$1 AND outcome='observed' AND visibility='public'").bind(pid).fetch_one(pool).await.unwrap();
    assert_eq!(observations, 1);
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT community_clips.publication_use_gate('123',$1)")
            .bind(pub2)
            .fetch_one(pool)
            .await
            .unwrap()
    );
    // While all ten browser tabs and A/F workers remain alive, erase the actual linked contributor.
    assert!(c
        .req("GET", &format!("{PREFIX}/exports/{latest_export}/download"))
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    let (preview, export, erasure) = tokio::join!(
        c.req("GET", &format!("{PREFIX}/clips/{}/preview", clips[0]))
            .send(),
        c.req("GET", &format!("{PREFIX}/exports/{latest_export}/download"))
            .send(),
        dl_community::privacy::delete_user_data(
            pool,
            321,
            "soak-final".into(),
            chrono::Utc::now().timestamp()
        )
    );
    let _ = (preview.unwrap(), export.unwrap());
    erasure.unwrap();
    child(
        "CCS017_B_DASH_BINARY",
        "review017_promotion_child",
        &[
            ("CCS017_A_SOURCE", a_source),
            ("CCS017_B_MODE", "soak-privacy-drain"),
        ],
    )
    .await;
    wait_count(pool,"SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND acked_at IS NULL",0).await;
    assert!(!nonowner
        .req("GET", "/community-clips/session")
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    for id in clips {
        let r = c
            .req("GET", &format!("{PREFIX}/clips/{id}/preview"))
            .send()
            .await
            .unwrap();
        assert!(
            r.status().is_client_error(),
            "erased preview {}",
            r.status()
        );
    }
    let r = c
        .req("GET", &format!("{PREFIX}/exports/{latest_export}/download"))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "erased export {}", r.status());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.privacy_deliveries WHERE guild_id='123' AND (acked_at IS NULL OR subject_id IS NOT NULL)").fetch_one(pool).await.unwrap(),0);
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT community_clips.publication_use_gate('123',$1)"
    )
    .bind(pid)
    .fetch_one(pool)
    .await
    .unwrap());
    assert!(!sqlx::query_scalar::<_, bool>(
        "SELECT community_clips.observe_eligibility('123','twitch:321',true,now())"
    )
    .fetch_one(pool)
    .await
    .unwrap());
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM community_clips.discord_effects WHERE guild_id='123' AND operation LIKE 'dm:%' AND target='321'").fetch_one(pool).await.unwrap(),0);
    let b = sqlx::PgPool::connect(&std::env::var("CCS017_B_DASH_DSN").unwrap())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_promotion.erasure_receipts WHERE guild_id='123'"
        )
        .fetch_one(&b)
        .await
        .unwrap(),
        rounds as i64 + 1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_promotion.sources WHERE owner_id='321'"
        )
        .fetch_one(&b)
        .await
        .unwrap(),
        0
    );
    b.close().await;
    let f = sqlx::PgPool::connect(&std::env::var("CCS017_B_BOT_DSN").unwrap())
        .await
        .unwrap();
    assert!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM community_publish.privacy_receipts WHERE guild_id='123'"
        )
        .fetch_one(&f)
        .await
        .unwrap()
            >= 1
    );
    f.close().await;
    // Final erasure can emit local ledger work. The already-proven 14-day
    // schedules remain valid even when E has retired the underlying asset.
    // A delivered row redacted by erasure is terminal evidence, not pending
    // work; a still-undelivered dead letter is never exempt. Independent
    // pre-teardown verification also checks prior ACKs of redacted rows.
    let final_limit = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        let rows = drain_snapshot(pool, pid).await;
        let pending: Vec<_> = rows
            .iter()
            .filter(|r| r["delivered_at"].is_null())
            .cloned()
            .collect();
        let terminal_redactions_ok =
            rows.iter()
                .filter(|r| !r["delivered_at"].is_null())
                .all(|r| {
                    r["dead_letter"] == true
                        && r["payload_redacted"] == true
                        && r["lease_until"].is_null()
                        && matches!(
                            r["event_type"].as_str(),
                            Some("creator.notify" | "source.upserted")
                        )
                });
        let complete = drain_complete(&pending, &expected_retention) && terminal_redactions_ok;
        log(
            &mut journal,
            json!({"event":"post_erasure_drain","rows":rows,"complete":complete}),
        );
        if complete {
            break;
        }
        assert!(
            tokio::time::Instant::now() < final_limit,
            "post-erasure drain incomplete: {rows:?}"
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    std::fs::write(dir.join("visibility-stop"), "stop").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(30), visibility.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    std::fs::write(dir.join("soak-browser-stop"), "stop").unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(45), browser.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let e = effects.lock().unwrap();
    assert_eq!(
        (
            e.start,
            e.chunk,
            e.visibility_write,
            e.announcement,
            e.dm_open,
            e.dm,
            e.poll
        ),
        (1, 1, 1, 1, 1, 1, 1)
    );
    assert!(
        e.soak_503 > 0
            && e.soak_429 > 0
            && e.team_sent >= 3
            && e.soak_team_nonces.len() == e.team_sent
            && e.unexpected.is_empty()
    );
    log(
        &mut journal,
        json!({"event":"PASS","elapsed_s":start.elapsed().as_secs(),"rounds":rounds,"owner_ok":owner_ok,"media_ok":media_ok,"export_ok":export_ok,"erase_ok":erase_ok,"conflicts":conflict_count,"team_sent":e.team_sent,"member_503":e.soak_503,"member_429":e.soak_429,"tabs":10}),
    );
    println!(
        "CCS18 SOAK PASS actual elapsed {}s, {rounds} rounds",
        start.elapsed().as_secs()
    );
}
