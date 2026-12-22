#![cfg(feature = "testing")]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use dl_core::bot_config::BotConfig;
use dl_dashboard::agent_access::{self, Settings};
use dl_dashboard::{DashboardApp, DashboardConfig};
use reqwest::{header, StatusCode};
use serde_json::{json, Value};

const IP: &str = "203.0.113.7";
const ORIGIN: &str = "https://deutsche-deadlock-community.de";
const TOKEN: &str = "internal-test-token";

fn write_config(dir: &Path) -> PathBuf {
    let socket = dir.join("agent.sock");
    let path = dir.join("web.toml");
    let text = format!(
        "schema_version = 1\n\
         [agent_access]\n\
         socket_path = \"{}\"\n\
         allowed_client_ips = [\"{IP}\"]\n\
         enabled_services = [\"twitch\"]\n\
         code_ttl_seconds = 30\n\
         twitch_user_id = \"1001\"\n\
         twitch_login = \"testowner\"\n\
         discord_user_id = \"2002\"\n\
         display_name = \"Test Owner\"\n",
        socket.display()
    );
    std::fs::write(&path, text).expect("config");
    path
}

async fn wait_for_socket(path: &Path) {
    for _ in 0..200 {
        if tokio::net::UnixStream::connect(path).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("socket did not come up");
}

async fn agent_dash(config: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-dash"));
    command.arg("--config").arg(config).args(arguments);
    tokio::task::spawn_blocking(move || command.output().expect("agent-dash"))
        .await
        .expect("join")
}

fn reply(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!("no reply: {}", String::from_utf8_lossy(&output.stderr));
    })
}

struct Web {
    base: String,
    client: reqwest::Client,
}

impl Web {
    async fn redeem(&self, code: &str, ip: &str) -> reqwest::Response {
        self.client
            .post(format!("{}/agent-login/redeem", self.base))
            .header("X-DDC-Client-IP", ip)
            .header(header::ORIGIN, ORIGIN)
            .json(&json!({ "code": code }))
            .send()
            .await
            .expect("redeem")
    }

    async fn validate(&self, token: &str) -> Value {
        self.client
            .post(format!("{}/internal/agent/v1/validate", self.base))
            .header("X-Internal-Token", TOKEN)
            .json(&json!({ "token": token, "client_ip": IP, "service": "twitch" }))
            .send()
            .await
            .expect("validate")
            .json()
            .await
            .expect("body")
    }
}

async fn serve(dir: &Path, config: &Path, pool: sqlx::PgPool) -> Web {
    let mut cfg = DashboardConfig::from_lookup(|key| {
        (key == "TWITCH_INTERNAL_API_TOKEN").then(|| TOKEN.to_string())
    });
    cfg.data_dir = dir.to_path_buf();
    cfg.broker_base = "http://127.0.0.1:9".to_string();
    let file = BotConfig::load(config).expect("config");
    cfg.agent_access = Settings::from_config(&file.agent_access).expect("valid settings");
    let app = DashboardApp::from_config(cfg, pool).await.expect("app");
    agent_access::spawn(app.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("address"));
    let service = dl_dashboard::router(app).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    wait_for_socket(Path::new(&file.agent_access.socket_path)).await;
    Web {
        base,
        client: reqwest::Client::new(),
    }
}

async fn sign_in(web: &Web, config: &Path) -> (String, String) {
    let output = agent_dash(config, &["login", "--target", "twitch", "--label", "e2e"]).await;
    assert!(output.status.success());
    let issued = reply(&output);
    let session_id = issued["session_id"].as_str().expect("id").to_string();
    let code = issued["url"]
        .as_str()
        .and_then(|url| url.split_once("/agent-login#"))
        .map(|(_, code)| code.to_string())
        .expect("code");
    let response = web.redeem(&code, IP).await;
    assert_eq!(response.status(), StatusCode::OK);
    let token = response.headers()[header::SET_COOKIE]
        .to_str()
        .ok()
        .and_then(|cookie| cookie.strip_prefix("agent_dash_session="))
        .and_then(|cookie| cookie.split(';').next())
        .expect("cookie")
        .to_string();
    assert_eq!(
        web.redeem(&code, IP).await.status(),
        StatusCode::UNAUTHORIZED
    );
    (session_id, token)
}

#[tokio::test]
async fn agent_dash_drives_a_whole_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("test_pool");
    let config = write_config(dir.path());
    let web = serve(dir.path(), &config, db.pool().clone()).await;

    let refused = agent_dash(
        &config,
        &["login", "--target", "tierlist", "--label", "e2e"],
    )
    .await;
    assert!(!refused.status.success());
    let refused_body = reply(&refused);
    assert_eq!(
        refused_body["error"], "service_not_enabled",
        "{refused_body}"
    );
    assert!(
        refused_body["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{refused_body}"
    );

    let (session_id, token) = sign_in(&web, &config).await;
    assert_eq!(web.validate(&token).await["active"], true);
    let status = reply(&agent_dash(&config, &["status", &session_id]).await);
    assert_eq!(status["state"], "active", "{status}");

    let finished = agent_dash(&config, &["finish", &session_id]).await;
    assert!(finished.status.success());
    let finished = reply(&finished);
    assert_eq!(finished["end_reason"], "finished", "{finished}");
    assert_eq!(finished["open"], 0);
    assert_eq!(web.validate(&token).await["reason"], "ended");

    let (_, second) = sign_in(&web, &config).await;
    let killed = agent_dash(&config, &["kill"]).await;
    assert!(killed.status.success());
    assert_eq!(web.validate(&second).await["reason"], "killed");
    let refused = agent_dash(&config, &["login", "--target", "twitch", "--label", "e2e"]).await;
    assert!(!refused.status.success());
    assert_eq!(reply(&refused)["error"], "switched_off");
}
