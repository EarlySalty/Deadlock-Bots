use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tower::ServiceExt;

use super::{store, Identity, Settings};
use crate::authority::{MemberAccessInfo, MemberLookup};
use crate::config::DashboardConfig;
use crate::names::NameResolver;
use crate::DashboardApp;

const IP: &str = "203.0.113.7";
const OTHER_IP: &str = "198.51.100.9";
const ORIGIN: &str = "https://deutsche-deadlock-community.de";
const TOKEN: &str = "internal-test-token";
const LOCAL: [u8; 4] = [127, 0, 0, 1];
const REMOTE: [u8; 4] = [192, 0, 2, 10];

struct Nobody;

#[async_trait::async_trait]
impl MemberLookup for Nobody {
    async fn member_access(
        &self,
        _guild_id: Option<u64>,
        _user_id: u64,
    ) -> Option<MemberAccessInfo> {
        None
    }
}

#[async_trait::async_trait]
impl NameResolver for Nobody {
    async fn resolve(&self, _user_ids: &[u64]) -> HashMap<u64, String> {
        HashMap::new()
    }
}

struct Harness {
    dir: tempfile::TempDir,
    db: dl_central_db::TestDb,
    app: DashboardApp,
    router: Router,
}

fn settings(dir: &Path) -> Settings {
    Settings {
        socket_path: dir.join("agent.sock"),
        allowed_client_ips: vec![IP.parse().expect("ip")],
        enabled_services: vec!["twitch".to_string()],
        code_ttl_seconds: 30,
        request_timeout: dl_core::bot_config::AgentAccessConfig::default().request_timeout(),
        rejection_retention_days: 30,
        identity: Identity {
            twitch_user_id: "1001".to_string(),
            twitch_login: "testowner".to_string(),
            discord_user_id: "2002".to_string(),
            display_name: "Test Owner".to_string(),
        },
    }
}

async fn harness_with_settings(agent_access: Option<Settings>) -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("test_pool");
    let mut cfg = DashboardConfig::from_lookup(|key| {
        (key == "TWITCH_INTERNAL_API_TOKEN").then(|| TOKEN.to_string())
    });
    cfg.data_dir = dir.path().to_path_buf();
    cfg.discord_client_id = Some("test-client".to_string());
    cfg.discord_client_secret = Some("test-secret".to_string());
    cfg.agent_access = agent_access.clone();
    let app = DashboardApp::new(cfg, db.pool().clone(), Arc::new(Nobody), Arc::new(Nobody))
        .await
        .expect("app");
    let router = crate::router(app.clone());
    if let Some(settings) = agent_access {
        super::socket::spawn_socket(app.clone(), settings);
    }
    Harness {
        dir,
        db,
        app,
        router,
    }
}

async fn harness() -> Harness {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("test_pool");
    let mut cfg = DashboardConfig::from_lookup(|key| {
        (key == "TWITCH_INTERNAL_API_TOKEN").then(|| TOKEN.to_string())
    });
    cfg.data_dir = dir.path().to_path_buf();
    cfg.discord_client_id = Some("test-client".to_string());
    cfg.discord_client_secret = Some("test-secret".to_string());
    let agent_settings = settings(dir.path());
    cfg.agent_access = Some(agent_settings.clone());
    let app = DashboardApp::new(cfg, db.pool().clone(), Arc::new(Nobody), Arc::new(Nobody))
        .await
        .expect("app");
    let router = crate::router(app.clone());
    super::socket::spawn_socket(app.clone(), agent_settings);
    Harness {
        dir,
        db,
        app,
        router,
    }
}

impl Harness {
    async fn call(
        &self,
        uri: &str,
        peer: [u8; 4],
        headers: &[(&str, &str)],
        body: Value,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut builder = Request::builder().method("POST").uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut request = builder.body(Body::from(body.to_string())).expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((peer, 40000))));
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, headers, body)
    }

    async fn get(&self, uri: &str) -> (StatusCode, HeaderMap, String) {
        let request = Request::builder()
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let text = String::from_utf8(bytes.to_vec()).expect("utf-8");
        (status, headers, text)
    }

    async fn admin_session(&self, session_id: &str) -> Value {
        let (status, _, body) = self
            .call(
                "/internal/twitch/v1/discord/validate-session",
                LOCAL,
                &[("X-Internal-Token", TOKEN)],
                json!({ "session_id": session_id }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn session_status(&self, session_id: &str) -> Value {
        let request = json!({ "session_ids": [session_id] });
        let (status, body) = self.internal("session-status", request).await;
        assert_eq!(status, StatusCode::OK);
        body["sessions"][0].clone()
    }

    async fn internal(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let uri = format!("/internal/agent/v1/{path}");
        let (status, _, body) = self
            .call(&uri, LOCAL, &[("X-Internal-Token", TOKEN)], body)
            .await;
        (status, body)
    }

    async fn validate(&self, token: &str, ip: &str, service: &str) -> Value {
        let request = json!({ "token": token, "client_ip": ip, "service": service });
        let (status, body) = self.internal("validate", request).await;
        assert_eq!(status, StatusCode::OK);
        body
    }

    async fn socket(&self, request: Value) -> Value {
        let path = self.dir.path().join("agent.sock");
        let mut attempts = 0;
        let stream = loop {
            match UnixStream::connect(&path).await {
                Ok(stream) => break stream,
                Err(error) if attempts > 200 => panic!("socket: {error}"),
                Err(_) => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        let (reader, mut writer) = stream.into_split();
        writer
            .write_all(format!("{request}\n").as_bytes())
            .await
            .expect("write");
        let mut line = String::new();
        BufReader::new(reader)
            .read_line(&mut line)
            .await
            .expect("read");
        serde_json::from_str(&line).expect("reply")
    }

    async fn issue(&self) -> (String, String) {
        let reply = self
            .socket(json!({ "op": "issue", "label": "test agent", "target": "twitch" }))
            .await;
        assert_eq!(reply["ok"], true, "{reply}");
        let url = reply["url"].as_str().expect("url");
        let code = url
            .strip_prefix("https://deutsche-deadlock-community.de/agent-login#")
            .expect("login url");
        let session_id = reply["session_id"].as_str().expect("id");
        (session_id.to_string(), code.to_string())
    }

    async fn redeem(&self, code: &str, headers: &[(&str, &str)]) -> (StatusCode, Option<String>) {
        let (status, headers, _) = self
            .call(
                "/agent-login/redeem",
                LOCAL,
                headers,
                json!({ "code": code }),
            )
            .await;
        let token = headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|cookie| cookie.strip_prefix("agent_dash_session="))
            .and_then(|cookie| cookie.split(';').next())
            .map(str::to_string);
        (status, token)
    }

    async fn sign_in(&self) -> (String, String) {
        let (session_id, code) = self.issue().await;
        let (status, token) = self.redeem(&code, &good_headers()).await;
        assert_eq!(status, StatusCode::OK);
        (session_id, token.expect("cookie"))
    }

    async fn shift_into_past(&self, column: &str, session_id: &str) {
        let sql = format!(
            "UPDATE core.agent_access_sessions SET {column} = now() - interval '1 second' \
             WHERE session_id = $1"
        );
        sqlx::query(&sql)
            .bind(session_id)
            .execute(self.db.pool())
            .await
            .expect("shift");
    }

    async fn event_kinds(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT kind FROM core.agent_access_events ORDER BY seq")
            .fetch_all(self.db.pool())
            .await
            .expect("events")
    }
}

fn good_headers() -> [(&'static str, &'static str); 2] {
    [("X-DDC-Client-IP", IP), ("Origin", ORIGIN)]
}

#[test]
fn only_the_own_uid_passes_the_socket() {
    assert!(super::socket::peer_allowed(Some(1000), 1000));
    assert!(!super::socket::peer_allowed(Some(1001), 1000));
    assert!(!super::socket::peer_allowed(Some(0), 1000));
    assert!(!super::socket::peer_allowed(None, 1000));
}

#[test]
fn incomplete_config_reports_field_without_value() {
    let complete = dl_core::bot_config::AgentAccessConfig {
        socket_path: "/run/example/agent.sock".to_string(),
        allowed_client_ips: vec![IP.to_string()],
        code_ttl_seconds: 600,
        twitch_user_id: "1".to_string(),
        twitch_login: "a".to_string(),
        discord_user_id: "2".to_string(),
        display_name: "A".to_string(),
        ..Default::default()
    };
    let settings = Settings::from_config(&complete)
        .expect("valid")
        .expect("configured");
    assert_eq!(settings.code_ttl_seconds, 60);
    assert_eq!(settings.rejection_retention_days, 30);
    assert!(settings.enabled_services.is_empty());
    assert!(Settings::from_config(&Default::default())
        .expect("default is unconfigured")
        .is_none());

    type ConfigMutation = fn(&mut dl_core::bot_config::AgentAccessConfig);
    let broken: [(&str, Option<&str>, ConfigMutation); 9] = [
        ("socket_path", Some("relative.sock"), |config| {
            config.socket_path = "relative.sock".to_string();
        }),
        ("allowed_client_ips", None, |config| {
            config.allowed_client_ips.clear();
        }),
        ("allowed_client_ips", Some("secret-not-an-ip"), |config| {
            config
                .allowed_client_ips
                .push("secret-not-an-ip".to_string());
        }),
        ("enabled_services", Some("secret-brain"), |config| {
            config.enabled_services.push("secret-brain".to_string());
        }),
        ("rejection_retention_days", None, |config| {
            config.rejection_retention_days = 0;
        }),
        ("twitch_user_id", None, |config| {
            config.twitch_user_id = "  ".to_string();
        }),
        ("twitch_login", None, |config| {
            config.twitch_login = "  ".to_string();
        }),
        ("discord_user_id", None, |config| {
            config.discord_user_id = "  ".to_string();
        }),
        ("display_name", None, |config| {
            config.display_name = "  ".to_string();
        }),
    ];
    for (expected_field, secret_value, change) in broken {
        let mut config = complete.clone();
        change(&mut config);
        let error = Settings::from_config(&config).expect_err(expected_field);
        assert_eq!(error.field, expected_field);
        let rendered = error.to_string();
        assert!(rendered.contains(expected_field), "{rendered}");
        if let Some(secret) = secret_value {
            assert!(!rendered.contains(secret), "{rendered}");
        }
    }
}

#[test]
fn every_target_maps_to_a_known_service() {
    for target in super::TARGETS {
        assert!(
            super::SERVICES.contains(&target.service),
            "target {} refers to unknown service {}",
            target.name,
            target.service
        );
    }
}

#[tokio::test]
async fn issue_redeem_validate_finish() {
    let harness = harness().await;
    let (session_id, code) = harness.issue().await;
    let (status, headers, body) = harness
        .call(
            "/agent-login/redeem",
            LOCAL,
            &good_headers(),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["next"],
        "https://deutsche-deadlock-community.de/twitch/dashboard"
    );
    let cookie = headers[header::SET_COOKIE].to_str().expect("cookie");
    for part in [
        "Domain=deutsche-deadlock-community.de",
        "Path=/",
        "HttpOnly",
        "Secure",
        "SameSite=Strict",
        "Max-Age=2700",
    ] {
        assert!(cookie.contains(part), "{part}: {cookie}");
    }
    let token = cookie
        .strip_prefix("agent_dash_session=")
        .and_then(|rest| rest.split(';').next())
        .expect("token");
    assert!(token.starts_with("agt_"));

    let active = harness.validate(token, IP, "twitch").await;
    assert_eq!(active["active"], true, "{active}");
    assert_eq!(active["session_id"], session_id.as_str());
    assert_eq!(active["label"], "test agent");
    assert_eq!(active["identity"]["twitch_user_id"], "1001");
    assert_eq!(active["identity"]["discord_user_id"], "2002");
    let again = harness.validate(token, IP, "twitch").await;
    assert_eq!(again["expires_at"], active["expires_at"]);

    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.agent_access_sessions \
         WHERE code_hash = $1 OR token_hash = $2",
    )
    .bind(&code)
    .bind(token)
    .fetch_one(harness.db.pool())
    .await
    .expect("count");
    assert_eq!(stored, 0);

    let reply = harness
        .socket(json!({ "op": "finish", "session_id": session_id }))
        .await;
    assert_eq!(reply["state"], "ended", "{reply}");
    assert_eq!(reply["end_reason"], "finished");
    assert_eq!(reply["open"], 0);
    let ended = harness.validate(token, IP, "twitch").await;
    assert_eq!(ended, json!({ "active": false, "reason": "ended" }));
    let (_, status) = harness
        .internal(
            "session-status",
            json!({ "session_ids": [session_id, "unknown"] }),
        )
        .await;
    assert_eq!(status["sessions"][0]["active"], false);
    assert_eq!(status["sessions"][0]["end_reason"], "finished");
    assert_eq!(status["sessions"][1]["active"], false);
    assert_eq!(
        harness.event_kinds().await,
        ["issue", "redeem", "finish", "validate_rejected"]
    );
}

#[tokio::test]
async fn redemption_rejections_do_not_consume_the_code() {
    let harness = harness().await;
    let (session_id, code) = harness.issue().await;
    let wrong_address: [&[(&str, &str)]; 5] = [
        &[("X-DDC-Client-IP", OTHER_IP), ("Origin", ORIGIN)],
        &[("Origin", ORIGIN)],
        &[
            ("X-DDC-Client-IP", IP),
            ("X-DDC-Client-IP", IP),
            ("Origin", ORIGIN),
        ],
        &[
            ("X-DDC-Client-IP", "203.0.113.7, 198.51.100.9"),
            ("Origin", ORIGIN),
        ],
        &[
            ("X-Forwarded-For", IP),
            ("X-Real-IP", IP),
            ("Origin", ORIGIN),
        ],
    ];
    for headers in wrong_address {
        let (status, resp_headers, body) = harness
            .call(
                "/agent-login/redeem",
                LOCAL,
                headers,
                json!({ "code": code }),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?}");
        assert_eq!(body["error"], "agent_address_not_allowed", "{body}");
        assert!(!resp_headers.contains_key(header::SET_COOKIE));
    }
    let wrong_origin: [&[(&str, &str)]; 3] = [
        &[("X-DDC-Client-IP", IP)],
        &[("X-DDC-Client-IP", IP), ("Origin", "https://example.org")],
        &[
            ("X-DDC-Client-IP", IP),
            ("Origin", ORIGIN),
            ("Origin", "https://example.org"),
        ],
    ];
    for headers in wrong_origin {
        let (status, resp_headers, body) = harness
            .call(
                "/agent-login/redeem",
                LOCAL,
                headers,
                json!({ "code": code }),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?}");
        assert_eq!(body["error"], "agent_origin_not_allowed", "{body}");
        assert!(!resp_headers.contains_key(header::SET_COOKIE));
    }
    let (status, headers, body) = harness
        .call(
            "/agent-login/redeem",
            REMOTE,
            &good_headers(),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "agent_address_not_allowed", "{body}");
    assert!(!headers.contains_key(header::SET_COOKIE));

    let (status, token) = harness.redeem(&code, &good_headers()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(token.is_some());
    let (status, second_headers, second_body) = harness
        .call(
            "/agent-login/redeem",
            LOCAL,
            &good_headers(),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        second_body["error"], "agent_session_invalid",
        "{second_body}"
    );
    assert!(!second_headers.contains_key(header::SET_COOKIE));

    let (expired_id, expired_code) = harness.issue().await;
    assert_ne!(expired_id, session_id);
    harness
        .shift_into_past("code_expires_at", &expired_id)
        .await;
    let (status, token) = harness.redeem(&expired_code, &good_headers()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(token.is_none());
}

#[tokio::test]
async fn validation_rejects_ip_service_expiry_and_unknown_tokens() {
    let harness = harness().await;
    let (session_id, token) = harness.sign_in().await;
    for (presented, ip, service, reason) in [
        (token.as_str(), OTHER_IP, "twitch", "wrong_ip"),
        (token.as_str(), "nonsense", "twitch", "wrong_ip"),
        (token.as_str(), IP, "tierlist", "service_not_enabled"),
        ("agt_unknown", IP, "twitch", "unknown"),
        ("plain-session-value", IP, "twitch", "unknown"),
    ] {
        let body = harness.validate(presented, ip, service).await;
        assert_eq!(body, json!({ "active": false, "reason": reason }));
    }
    assert_eq!(harness.session_status(&session_id).await["active"], true);
    harness.shift_into_past("expires_at", &session_id).await;
    let status = harness.session_status(&session_id).await;
    assert_eq!(status["active"], false, "{status}");
    assert_eq!(status["end_reason"], "expired", "{status}");
    let body = harness.validate(&token, IP, "twitch").await;
    assert_eq!(body, json!({ "active": false, "reason": "expired" }));
    let swept = store::sweep_expired(harness.db.pool(), Utc::now())
        .await
        .expect("sweep");
    assert_eq!(swept, 1);
    let swept_again = store::sweep_expired(harness.db.pool(), Utc::now())
        .await
        .expect("second sweep");
    assert_eq!(swept_again, 0);
    let reply = harness
        .socket(json!({ "op": "finish", "session_id": session_id }))
        .await;
    assert_eq!(reply["end_reason"], "expired");
    let expire_events = harness
        .event_kinds()
        .await
        .into_iter()
        .filter(|kind| kind == "expire")
        .count();
    assert_eq!(expire_events, 1);
}

#[tokio::test]
async fn kill_switch_ends_everything_until_enabled_again() {
    let harness = harness().await;
    let (session_id, token) = harness.sign_in().await;
    let (open_id, open_code) = harness.issue().await;
    let reply = harness.socket(json!({ "op": "kill" })).await;
    assert_eq!(reply, json!({ "ok": true, "enabled": false }));
    for id in [&session_id, &open_id] {
        let status = harness.session_status(id).await;
        assert_eq!(status["active"], false, "{status}");
        assert_eq!(status["end_reason"], "killed", "{status}");
    }
    let body = harness.validate(&token, IP, "twitch").await;
    assert_eq!(body, json!({ "active": false, "reason": "killed" }));
    let (status, cookie) = harness.redeem(&open_code, &good_headers()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(cookie.is_none());
    let refused = harness
        .socket(json!({ "op": "issue", "label": "agent", "target": "twitch" }))
        .await;
    assert_eq!(refused["error"], "switched_off");
    let no_enable = harness.socket(json!({ "op": "enable" })).await;
    assert_eq!(no_enable["ok"], false);

    let (status, _) = harness
        .internal("switch", json!({ "action": "enable" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, state) = harness
        .internal("switch", json!({ "action": "enable", "actor": "admin" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["enabled"], true);
    let body = harness.validate(&token, IP, "twitch").await;
    assert_eq!(body, json!({ "active": false, "reason": "killed" }));
    harness.sign_in().await;
}

#[tokio::test]
async fn at_most_eight_live_sessions() {
    let harness = harness().await;
    for _ in 0..8 {
        harness.issue().await;
    }
    let refused = harness
        .socket(json!({ "op": "issue", "label": "agent", "target": "twitch" }))
        .await;
    assert_eq!(refused["error"], "too_many_sessions");
    let bad_target = harness
        .socket(json!({ "op": "issue", "label": "agent", "target": "https://example.org" }))
        .await;
    assert_eq!(bad_target["error"], "invalid_target");
    let bad_label = harness
        .socket(json!({ "op": "issue", "label": "a\nb", "target": "twitch" }))
        .await;
    assert_eq!(bad_label["error"], "invalid_label");
}

#[tokio::test]
async fn finish_over_http_handles_origin_address_and_cookie_rules() {
    let harness = harness().await;
    let (session_id, token) = harness.sign_in().await;
    let cookie = format!("master_dash_session=x; agent_dash_session={token}");

    let (status, headers, body) = harness
        .call(
            "/agent-login/finish",
            LOCAL,
            &[
                ("X-DDC-Client-IP", IP),
                ("Origin", "https://example.org"),
                ("Cookie", &cookie),
            ],
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "agent_origin_not_allowed", "{body}");
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert_eq!(harness.validate(&token, IP, "twitch").await["active"], true);

    let (status, headers, body) = harness
        .call(
            "/agent-login/finish",
            LOCAL,
            &[
                ("X-DDC-Client-IP", OTHER_IP),
                ("Origin", ORIGIN),
                ("Cookie", &cookie),
            ],
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "agent_address_not_allowed", "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|text| text.contains("45 Minuten")),
        "{body}"
    );
    let cleared = headers[header::SET_COOKIE].to_str().expect("cookie");
    assert!(cleared.starts_with("agent_dash_session=;"), "{cleared}");
    assert!(cleared.contains("Max-Age=0"));
    assert_eq!(harness.validate(&token, IP, "twitch").await["active"], true);

    let finish_rejections: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.agent_access_events \
         WHERE kind = 'redeem_rejected' AND route = '/agent-login/finish' AND category = 'client_ip'",
    )
    .fetch_one(harness.db.pool())
    .await
    .expect("count");
    assert_eq!(finish_rejections, 1);

    for value in [
        cookie.as_str(),
        cookie.as_str(),
        "agent_dash_session=agt_nope",
        "",
    ] {
        let (status, headers, _) = harness
            .call(
                "/agent-login/finish",
                LOCAL,
                &[
                    ("X-DDC-Client-IP", IP),
                    ("Origin", ORIGIN),
                    ("Cookie", value),
                ],
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let cleared = headers[header::SET_COOKIE].to_str().expect("cookie");
        assert!(cleared.starts_with("agent_dash_session=;"), "{cleared}");
        assert!(cleared.contains("Max-Age=0"));
    }
    let body = harness.validate(&token, IP, "twitch").await;
    assert_eq!(body, json!({ "active": false, "reason": "ended" }));
    let (_, status) = harness
        .internal("session-status", json!({ "session_ids": [session_id] }))
        .await;
    assert_eq!(status["sessions"][0]["end_reason"], "finished");
}

#[tokio::test]
async fn service_events_are_idempotent_and_drive_the_reset_summary() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    let entry = uuid::Uuid::new_v4().to_string();
    let write = json!({
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "agent_label": "forged",
        "kind": "write",
        "at": Utc::now(),
        "method": "POST",
        "route": "/settings",
        "setting": "example",
        "old_value": null,
        "new_value": { "on": true },
        "entry_id": entry,
    });
    let batch = json!({ "service": "twitch", "events": [write.clone()] });
    for _ in 0..2 {
        let (status, body) = harness.internal("events", batch.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({ "accepted": 1 }));
    }
    let status = json!({ "op": "status", "session_id": session_id });
    let reply = harness.socket(status.clone()).await;
    assert_eq!(reply["open"], 1, "{reply}");

    let reset = |result: &str| {
        json!({ "service": "twitch", "events": [{
            "event_id": uuid::Uuid::new_v4().to_string(),
            "session_id": session_id,
            "kind": "reset",
            "at": Utc::now(),
            "result": result,
            "entry_id": entry,
        }] })
    };
    harness.internal("events", reset("failed")).await;
    let reply = harness.socket(status.clone()).await;
    assert_eq!(reply["open"], 1);
    assert_eq!(reply["resets"]["twitch"]["failed"], 1);
    harness.internal("events", reset("restored")).await;
    let reply = harness.socket(status).await;
    assert_eq!(reply["open"], 0);
    assert_eq!(reply["resets"]["twitch"]["restored"], 1);

    let (_, page) = harness
        .internal(
            "events/list",
            json!({ "limit": 2, "session_id": session_id }),
        )
        .await;
    assert_eq!(page["events"].as_array().map(Vec::len), Some(2));
    assert_eq!(page["events"][0]["agent_label"], "test agent");
    let (_, rest) = harness
        .internal(
            "events/list",
            json!({ "limit": 50, "session_id": session_id, "before": page["next_before"] }),
        )
        .await;
    assert_eq!(rest["next_before"], Value::Null);
    assert_eq!(rest["events"].as_array().map(Vec::len), Some(3));

    let forged_kind = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "kind": "kill",
        "at": Utc::now(),
    }] });
    let (status, _) = harness.internal("events", forged_kind).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn internal_routes_need_loopback_and_token() {
    let harness = harness().await;
    for path in [
        "validate",
        "session-status",
        "events",
        "events/list",
        "switch",
    ] {
        let uri = format!("/internal/agent/v1/{path}");
        for (peer, token) in [(LOCAL, "wrong"), (REMOTE, TOKEN)] {
            let (status, _, _) = harness
                .call(&uri, peer, &[("X-Internal-Token", token)], json!({}))
                .await;
            assert!(
                status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
                "{path}: {status}"
            );
        }
    }
}

#[tokio::test]
async fn store_failure_answers_non_200() {
    let harness = harness().await;
    let (session_id, token) = harness.sign_in().await;
    harness.app.pool().close().await;
    let request = json!({ "token": token, "client_ip": IP, "service": "twitch" });
    let (status, _) = harness.internal("validate", request).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = harness
        .internal("session-status", json!({ "session_ids": [session_id] }))
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, token) = harness.redeem("any-code", &good_headers()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(token.is_none());
}

#[tokio::test]
async fn admin_session_store_refuses_agent_ids() {
    let harness = harness().await;
    let (status, _, body) = harness
        .call(
            "/internal/twitch/v1/discord/import-session",
            LOCAL,
            &[("X-Internal-Token", TOKEN)],
            json!({ "session_id": "  agt_forged", "user_id": "2002" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let now = crate::now_unix_f64();
    let store = crate::session::SessionStore::new(60);
    let new = || crate::session::NewSession {
        user_id: 2002,
        username: "a".to_string(),
        display_name: "a".to_string(),
        reason: "test".to_string(),
        access_level: crate::config::AccessLevel::Full,
    };
    assert!(!store
        .import("agt_forged", new(), None, now)
        .await
        .expect("import"));
    assert!(store
        .touch("agt_forged", now)
        .await
        .expect("touch")
        .is_none());
    assert!(store
        .import("ordinary", new(), None, now)
        .await
        .expect("import"));
}

#[tokio::test]
async fn validate_session_refuses_agent_ids_even_when_stored() {
    let harness = harness().await;
    let (_, token) = harness.sign_in().await;
    let now = crate::now_unix_f64();
    for id in ["control", "to-rename"] {
        let (status, _, body) = harness
            .call(
                "/internal/twitch/v1/discord/import-session",
                LOCAL,
                &[("X-Internal-Token", TOKEN)],
                json!({ "session_id": id, "user_id": "2002" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(harness.admin_session("control").await["valid"], true);
    assert_eq!(harness.admin_session(&token).await["valid"], false);

    let renamed = sqlx::query("UPDATE bot.kv_store SET k = 'agt_planted' WHERE k = 'to-rename'")
        .execute(harness.db.pool())
        .await
        .expect("rename");
    assert_eq!(renamed.rows_affected(), 1);
    let reloaded = crate::session::SessionStore::persistent(harness.db.pool().clone(), 60, now)
        .await
        .expect("reload");
    assert!(reloaded
        .touch("control", now)
        .await
        .expect("touch")
        .is_some());
    assert!(reloaded
        .touch("agt_planted", now)
        .await
        .expect("touch")
        .is_none());
}

#[tokio::test]
async fn login_page_and_script_carry_one_strict_policy() {
    let harness = harness().await;
    for (uri, content_type) in [
        ("/agent-login", "text/html"),
        ("/agent-login/app.js", "javascript"),
        ("/agent-login/app.css", "text/css"),
    ] {
        let (status, headers, body) = harness.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(!body.is_empty(), "{uri}");
        assert!(!headers.contains_key(header::SET_COOKIE));
        let kind = headers[header::CONTENT_TYPE].to_str().expect("type");
        assert!(kind.contains(content_type), "{uri}: {kind}");
        for (name, expected) in [
            (header::CONTENT_SECURITY_POLICY, super::http::LOGIN_CSP),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "same-origin"),
        ] {
            let values: Vec<_> = headers.get_all(&name).iter().collect();
            assert_eq!(values, [expected], "{uri}: {name}");
        }
    }
}

#[tokio::test]
async fn login_page_and_finish_still_work_when_feature_is_off() {
    let harness = harness_with_settings(None).await;
    let (status, headers, body) = harness.get("/agent-login").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("data-agent-access=\"off\""), "{body}");
    assert_eq!(
        headers[header::CONTENT_SECURITY_POLICY],
        super::http::LOGIN_CSP
    );
    for uri in ["/agent-login/app.js", "/agent-login/app.css"] {
        let (status, _, asset) = harness.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(!asset.is_empty(), "{uri}");
    }

    let (status, _, body) = harness
        .call(
            "/agent-login/redeem",
            LOCAL,
            &good_headers(),
            json!({ "code": "anything" }),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "agent_access_off", "{body}");

    let session_id = uuid::Uuid::new_v4().to_string();
    let token = "agt_seeded_feature_off_token";
    let now = Utc::now();
    sqlx::query(
        "INSERT INTO core.agent_access_sessions \
         (session_id, label, target, code_hash, token_hash, created_at, code_expires_at, redeemed_at, expires_at) \
         VALUES ($1, 'seeded', 'twitch', $2, $3, $4, $5, $4, $6)",
    )
    .bind(&session_id)
    .bind(super::lookup_hash("seeded-code"))
    .bind(super::lookup_hash(token))
    .bind(now)
    .bind(now + chrono::Duration::seconds(30))
    .bind(now + chrono::Duration::minutes(45))
    .execute(harness.db.pool())
    .await
    .expect("seed");

    let cookie = format!("agent_dash_session={token}");
    let (status, headers, body) = harness
        .call(
            "/agent-login/finish",
            LOCAL,
            &[("Origin", "https://example.org"), ("Cookie", &cookie)],
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "agent_origin_not_allowed");
    assert!(!headers.contains_key(header::SET_COOKIE));

    let (status, headers, body) = harness
        .call(
            "/agent-login/finish",
            LOCAL,
            &[("Origin", ORIGIN), ("Cookie", &cookie)],
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["ok"], true);
    let cleared = headers[header::SET_COOKIE].to_str().expect("cookie");
    assert!(cleared.starts_with("agent_dash_session=;"), "{cleared}");
    assert!(cleared.contains("Max-Age=0"));
    let end_reason: Option<String> = sqlx::query_scalar(
        "SELECT end_reason FROM core.agent_access_sessions WHERE session_id = $1",
    )
    .bind(&session_id)
    .fetch_one(harness.db.pool())
    .await
    .expect("reason");
    assert_eq!(end_reason.as_deref(), Some("finished"));
}

#[tokio::test]
async fn issue_refuses_targets_whose_service_is_not_enabled() {
    let harness = harness().await;
    let refused = harness
        .socket(json!({ "op": "issue", "label": "agent", "target": "tierlist" }))
        .await;
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["error"], "service_not_enabled", "{refused}");
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM core.agent_access_sessions")
        .fetch_one(harness.db.pool())
        .await
        .expect("count");
    assert_eq!(sessions, 0);

    let issued = harness
        .socket(json!({ "op": "issue", "label": "agent", "target": "twitch-admin" }))
        .await;
    assert_eq!(issued["ok"], true, "{issued}");
    let code = issued["url"]
        .as_str()
        .and_then(|url| url.strip_prefix("https://deutsche-deadlock-community.de/agent-login#"))
        .expect("code");
    let (status, _, body) = harness
        .call(
            "/agent-login/redeem",
            LOCAL,
            &good_headers(),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["next"],
        "https://admin.deutsche-deadlock-community.de/twitch/admin"
    );
}

#[tokio::test]
async fn rejections_are_aggregated_per_window_and_purged_by_retention() {
    let harness = harness().await;
    for _ in 0..5 {
        let (status, _, body) = harness
            .call(
                "/agent-login/redeem",
                LOCAL,
                &[("X-DDC-Client-IP", OTHER_IP), ("Origin", ORIGIN)],
                json!({ "code": "any" }),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(body["error"], "agent_address_not_allowed");
    }
    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'redeem_rejected' AND category = 'client_ip' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("rows");
    assert_eq!(rows, vec![1]);

    let flushed = harness
        .app
        .agent_rejections()
        .flush_due(
            harness.db.pool(),
            Utc::now() + chrono::Duration::seconds(61),
        )
        .await
        .expect("flush_due");
    assert_eq!(flushed, 1);
    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'redeem_rejected' AND category = 'client_ip' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("rows");
    assert_eq!(rows, vec![1, 4]);

    let (session_id, token) = harness.sign_in().await;
    harness
        .socket(json!({ "op": "finish", "session_id": session_id }))
        .await;
    for _ in 0..4 {
        assert_eq!(
            harness
                .validate("agt_made_up", IP, "arbitrary-untrusted")
                .await["reason"],
            "unknown"
        );
        assert_eq!(
            harness.validate(&token, IP, "twitch").await["reason"],
            "ended"
        );
    }
    let unknown_before: Vec<(String, i32)> = sqlx::query_as(
        "SELECT service, occurrences FROM core.agent_access_events \
         WHERE kind = 'validate_rejected' AND category = 'unknown' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("unknown");
    assert_eq!(unknown_before, vec![("issuer".to_string(), 1)]);

    let shutdown_flushed = harness
        .app
        .agent_rejections()
        .flush_all(harness.db.pool())
        .await
        .expect("flush_all");
    assert_eq!(shutdown_flushed, 2);
    let ended_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'validate_rejected' AND category = 'ended' AND session_id = $1 ORDER BY seq",
    )
    .bind(&session_id)
    .fetch_all(harness.db.pool())
    .await
    .expect("ended");
    assert_eq!(ended_rows, vec![1, 3]);

    for _ in 0..4 {
        let reject_batch = json!({ "service": "twitch", "events": [{
            "event_id": uuid::Uuid::new_v4().to_string(),
            "session_id": session_id,
            "kind": "reject",
            "at": Utc::now(),
            "method": "POST",
            "route": "/api/chat/send",
            "category": "chat",
        }] });
        let (status, body) = harness.internal("events", reject_batch).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["accepted"], 1);
    }
    let service_rejects_before: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/chat/send' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("service rejects before flush");
    assert_eq!(service_rejects_before, vec![1]);

    let reject_flushed = harness
        .app
        .agent_rejections()
        .flush_all(harness.db.pool())
        .await
        .expect("flush service rejects");
    assert_eq!(reject_flushed, 1);
    let service_rejects_after: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/chat/send' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("service rejects after flush");
    assert_eq!(service_rejects_after, vec![1, 3]);

    let bad_unknown_session = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": uuid::Uuid::new_v4().to_string(),
        "kind": "reject",
        "at": Utc::now(),
        "method": "POST",
        "route": "/api/chat/send",
        "category": "chat",
    }] });
    assert_eq!(
        harness.internal("events", bad_unknown_session).await.0,
        StatusCode::BAD_REQUEST
    );
    let bad_query_route = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "kind": "reject",
        "at": Utc::now(),
        "method": "GET",
        "route": "/api/secret?token=abc",
        "category": "credentials",
    }] });
    assert_eq!(
        harness.internal("events", bad_query_route).await.0,
        StatusCode::BAD_REQUEST
    );
    let bad_long_route = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "kind": "reject",
        "at": Utc::now(),
        "method": "GET",
        "route": format!("/{}", "a".repeat(201)),
        "category": "other",
    }] });
    assert_eq!(
        harness.internal("events", bad_long_route).await.0,
        StatusCode::BAD_REQUEST
    );
    let bad_zero = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "kind": "reject",
        "at": Utc::now(),
        "occurrences": 0,
    }] });
    assert_eq!(
        harness.internal("events", bad_zero).await.0,
        StatusCode::BAD_REQUEST
    );
    let bad_write_occ = json!({ "service": "twitch", "events": [{
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session_id,
        "kind": "write",
        "at": Utc::now(),
        "occurrences": 2,
    }] });
    assert_eq!(
        harness.internal("events", bad_write_occ).await.0,
        StatusCode::BAD_REQUEST
    );

    sqlx::query("UPDATE core.agent_access_events SET at = now() - interval '31 days'")
        .execute(harness.db.pool())
        .await
        .expect("age all");
    let fresh_reject_id = uuid::Uuid::new_v4().to_string();
    let fresh_batch = json!({ "service": "twitch", "events": [{
        "event_id": fresh_reject_id,
        "session_id": session_id,
        "kind": "reject",
        "at": Utc::now(),
        "method": "DELETE",
        "route": "/api/raid",
        "category": "raid",
    }] });
    let (status, _) = harness.internal("events", fresh_batch).await;
    assert_eq!(status, StatusCode::OK);

    let purged = store::purge_old_rejections(harness.db.pool(), Utc::now(), 30)
        .await
        .expect("purge");
    assert_eq!(purged, 8);
    let remaining_kinds: Vec<String> = harness.event_kinds().await;
    assert_eq!(remaining_kinds, vec!["issue", "redeem", "finish", "reject"]);
}

#[tokio::test]
async fn finish_db_error_keeps_cookie() {
    let harness = harness().await;
    let (_, token) = harness.sign_in().await;
    harness.app.pool().close().await;
    let cookie = format!("agent_dash_session={token}");
    let (status, headers, body) = harness
        .call(
            "/agent-login/finish",
            LOCAL,
            &[
                ("X-DDC-Client-IP", IP),
                ("Origin", ORIGIN),
                ("Cookie", &cookie),
            ],
            json!({}),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["error"], "agent_session_unavailable");
    assert!(!headers.contains_key(header::SET_COOKIE));
}

#[tokio::test]
async fn finish_from_disallowed_address_without_cookie_omits_cookie_claim() {
    let harness = harness().await;
    for (cookie, expect_clear) in [
        (None, false),
        (Some("master_dash_session=x"), false),
        (Some("agent_dash_session="), true),
    ] {
        let mut headers = vec![("X-DDC-Client-IP", OTHER_IP), ("Origin", ORIGIN)];
        if let Some(value) = cookie {
            headers.push(("Cookie", value));
        }
        let (status, resp_headers, body) = harness
            .call("/agent-login/finish", LOCAL, &headers, json!({}))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{cookie:?}: {body}");
        assert_eq!(body["error"], "agent_address_not_allowed", "{body}");
        let message = body["message"].as_str().expect("message");
        assert!(message.contains("Adresse"), "{message}");
        assert!(!message.contains("Cookie"), "{message}");
        assert!(!message.contains("45 Minuten"), "{message}");
        assert_eq!(
            resp_headers.contains_key(header::SET_COOKIE),
            expect_clear,
            "{cookie:?}"
        );
    }
}

fn reject_event(event_id: &str, session_id: &str, route: &str) -> Value {
    json!({
        "event_id": event_id,
        "session_id": session_id,
        "kind": "reject",
        "at": Utc::now(),
        "method": "POST",
        "route": route,
        "category": "chat",
    })
}

#[tokio::test]
async fn service_reject_batch_redelivery_counts_once() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    let write_id = uuid::Uuid::new_v4().to_string();
    let e1 = uuid::Uuid::new_v4().to_string();
    let e2 = uuid::Uuid::new_v4().to_string();
    let e3 = uuid::Uuid::new_v4().to_string();
    let batch = json!({
        "service": "twitch",
        "events": [
            {
                "event_id": write_id,
                "session_id": session_id,
                "kind": "write",
                "at": Utc::now(),
                "method": "POST",
                "route": "/api/settings",
                "setting": "demo",
                "entry_id": uuid::Uuid::new_v4().to_string(),
            },
            reject_event(&e1, &session_id, "/api/redeliver"),
            reject_event(&e2, &session_id, "/api/redeliver"),
            reject_event(&e3, &session_id, "/api/redeliver"),
        ]
    });
    for _ in 0..2 {
        let (status, body) = harness.internal("events", batch.clone()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({ "accepted": 4 }));
    }
    let uppercase_duplicate = json!({
        "service": "twitch",
        "events": [reject_event(&e2.to_ascii_uppercase(), &session_id, "/api/redeliver")]
    });
    let (status, body) = harness.internal("events", uppercase_duplicate).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let flushed = harness
        .app
        .agent_rejections()
        .flush_all(harness.db.pool())
        .await
        .expect("flush_all");
    assert_eq!(flushed, 1);

    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/redeliver' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("rows");
    assert_eq!(rows, vec![1, 2]);
    let writes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.agent_access_events WHERE kind = 'write' AND event_id = $1",
    )
    .bind(&write_id)
    .fetch_one(harness.db.pool())
    .await
    .expect("writes");
    assert_eq!(writes, 1);
}

#[tokio::test]
async fn service_reject_partial_batch_failure_is_idempotent_on_retry() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION core.fail_on_route() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.route = '/api/fail-once' THEN \
                 RAISE EXCEPTION 'simulated db failure'; \
             END IF; \
             RETURN NEW; \
         END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER fail_on_route_trg \
         BEFORE INSERT ON core.agent_access_events \
         FOR EACH ROW EXECUTE FUNCTION core.fail_on_route();",
    )
    .execute(harness.db.pool())
    .await
    .expect("trigger");

    let e1 = uuid::Uuid::new_v4().to_string();
    let e2 = uuid::Uuid::new_v4().to_string();
    let e3 = uuid::Uuid::new_v4().to_string();
    let batch = json!({
        "service": "twitch",
        "events": [
            reject_event(&e1, &session_id, "/api/ok"),
            reject_event(&e2, &session_id, "/api/ok"),
            reject_event(&e3, &session_id, "/api/fail-once"),
        ]
    });

    let (status, _) = harness.internal("events", batch.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);

    sqlx::raw_sql(
        "DROP TRIGGER fail_on_route_trg ON core.agent_access_events; \
         DROP FUNCTION core.fail_on_route();",
    )
    .execute(harness.db.pool())
    .await
    .expect("drop trigger");

    let (status, body) = harness.internal("events", batch).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "accepted": 3 }));

    let flushed = harness
        .app
        .agent_rejections()
        .flush_all(harness.db.pool())
        .await
        .expect("flush_all");
    assert_eq!(flushed, 1);

    let ok_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/ok' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("ok_rows");
    assert_eq!(ok_rows, vec![1, 1]);

    let recovered_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/fail-once' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("recovered_rows");
    assert_eq!(recovered_rows, vec![1]);
}

#[tokio::test]
async fn failed_immediate_reject_whose_bucket_was_removed_counts_on_retry() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION core.fail_immediate() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.route = '/api/immediate-fail' THEN \
                 RAISE EXCEPTION 'simulated immediate failure'; \
             END IF; \
             RETURN NEW; \
         END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER fail_immediate_trg \
         BEFORE INSERT ON core.agent_access_events \
         FOR EACH ROW EXECUTE FUNCTION core.fail_immediate();",
    )
    .execute(harness.db.pool())
    .await
    .expect("trigger");

    let e1 = uuid::Uuid::new_v4().to_string();
    let batch = json!({
        "service": "twitch",
        "events": [reject_event(&e1, &session_id, "/api/immediate-fail")]
    });
    let (status, _) = harness.internal("events", batch.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(harness.app.agent_rejections().bucket_len(), 0);
    assert_eq!(harness.app.agent_rejections().seen_len(), 0);

    sqlx::raw_sql(
        "DROP TRIGGER fail_immediate_trg ON core.agent_access_events; \
         DROP FUNCTION core.fail_immediate();",
    )
    .execute(harness.db.pool())
    .await
    .expect("drop trigger");

    let (status, body) = harness.internal("events", batch).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows: Vec<(String, i32)> = sqlx::query_as(
        "SELECT event_id, occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/immediate-fail' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("rows");
    assert_eq!(rows, vec![(e1, 1)]);
}

#[tokio::test]
async fn reject_counted_into_pending_when_earlier_window_flush_fails_does_not_double_count() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    let aggregator = super::rejections::RejectionAggregator::default();
    let t0 = Utc::now();
    let make_record = |id: &str, at: chrono::DateTime<Utc>| super::rejections::RejectionRecord {
        event_id: Some(id.to_string()),
        kind: super::event::Kind::Reject,
        service: "twitch",
        method: Some("POST".to_string()),
        route: Some("/api/flush-fail".to_string()),
        reason: "chat".to_string(),
        session_id: Some(session_id.clone()),
        agent_label: Some("test agent".to_string()),
        occurrences: 1,
        at,
    };

    let e1 = uuid::Uuid::new_v4().to_string();
    let e2 = uuid::Uuid::new_v4().to_string();
    let e3 = uuid::Uuid::new_v4().to_string();
    let e4 = uuid::Uuid::new_v4().to_string();

    aggregator
        .record(harness.db.pool(), make_record(&e1, t0), t0)
        .await
        .expect("e1");
    aggregator
        .record(harness.db.pool(), make_record(&e2, t0), t0)
        .await
        .expect("e2");
    aggregator
        .record(harness.db.pool(), make_record(&e3, t0), t0)
        .await
        .expect("e3");

    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION core.fail_flush() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.route = '/api/flush-fail' THEN \
                 RAISE EXCEPTION 'simulated flush failure'; \
             END IF; \
             RETURN NEW; \
         END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER fail_flush_trg \
         BEFORE INSERT ON core.agent_access_events \
         FOR EACH ROW EXECUTE FUNCTION core.fail_flush();",
    )
    .execute(harness.db.pool())
    .await
    .expect("trigger");

    let t1 = t0 + chrono::Duration::seconds(super::rejections::WINDOW_SECONDS + 1);
    let err = aggregator
        .record(harness.db.pool(), make_record(&e4, t1), t1)
        .await;
    assert!(err.is_err(), "expected flush error");

    sqlx::raw_sql(
        "DROP TRIGGER fail_flush_trg ON core.agent_access_events; \
         DROP FUNCTION core.fail_flush();",
    )
    .execute(harness.db.pool())
    .await
    .expect("drop trigger");

    let t2 = t1 + chrono::Duration::seconds(1);
    aggregator
        .record(harness.db.pool(), make_record(&e4, t1), t2)
        .await
        .expect("e4 retry must succeed without double counting");

    let flushed = aggregator
        .flush_due(harness.db.pool(), t2)
        .await
        .expect("flush_due");
    assert_eq!(flushed, 1);

    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/flush-fail' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("rows");
    assert_eq!(rows, vec![1, 3]);
}

#[tokio::test]
async fn concurrent_requests_with_same_reject_id_count_once() {
    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;

    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION core.slow_concurrent_ok() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.route = '/api/concurrent-ok' THEN \
                 PERFORM pg_sleep(0.15); \
             END IF; \
             RETURN NEW; \
         END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER slow_concurrent_ok_trg \
         BEFORE INSERT ON core.agent_access_events \
         FOR EACH ROW EXECUTE FUNCTION core.slow_concurrent_ok();",
    )
    .execute(harness.db.pool())
    .await
    .expect("trigger");

    let e1 = uuid::Uuid::new_v4().to_string();
    let batch1 = json!({
        "service": "twitch",
        "events": [reject_event(&e1, &session_id, "/api/concurrent-ok")]
    });
    let ((s1, _), (s2, _)) = tokio::join!(
        harness.internal("events", batch1.clone()),
        harness.internal("events", batch1),
    );
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);

    sqlx::raw_sql(
        "DROP TRIGGER slow_concurrent_ok_trg ON core.agent_access_events; \
         DROP FUNCTION core.slow_concurrent_ok();",
    )
    .execute(harness.db.pool())
    .await
    .expect("drop trigger");

    assert_eq!(
        harness
            .app
            .agent_rejections()
            .flush_all(harness.db.pool())
            .await
            .expect("flush_all"),
        0
    );
    let ok_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/concurrent-ok' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("ok_rows");
    assert_eq!(ok_rows, vec![1]);

    sqlx::raw_sql(
        "CREATE SEQUENCE core.test_fail_once_seq; \
         CREATE OR REPLACE FUNCTION core.fail_first_concurrent() RETURNS trigger AS $$ \
         BEGIN \
             IF NEW.route = '/api/concurrent-fail-first' THEN \
                 PERFORM pg_sleep(0.10); \
                 IF nextval('core.test_fail_once_seq') = 1 THEN \
                     RAISE EXCEPTION 'first attempt fails'; \
                 END IF; \
             END IF; \
             RETURN NEW; \
         END; $$ LANGUAGE plpgsql; \
         CREATE TRIGGER fail_first_concurrent_trg \
         BEFORE INSERT ON core.agent_access_events \
         FOR EACH ROW EXECUTE FUNCTION core.fail_first_concurrent();",
    )
    .execute(harness.db.pool())
    .await
    .expect("trigger fail-first");

    let e2 = uuid::Uuid::new_v4().to_string();
    let batch2 = json!({
        "service": "twitch",
        "events": [reject_event(&e2, &session_id, "/api/concurrent-fail-first")]
    });
    let ((r1, _), (r2, _)) = tokio::join!(
        harness.internal("events", batch2.clone()),
        harness.internal("events", batch2),
    );
    let mut statuses = [r1, r2];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::SERVICE_UNAVAILABLE]);

    sqlx::raw_sql(
        "DROP TRIGGER fail_first_concurrent_trg ON core.agent_access_events; \
         DROP FUNCTION core.fail_first_concurrent(); \
         DROP SEQUENCE core.test_fail_once_seq;",
    )
    .execute(harness.db.pool())
    .await
    .expect("cleanup fail-first");

    assert_eq!(
        harness
            .app
            .agent_rejections()
            .flush_all(harness.db.pool())
            .await
            .expect("flush_all"),
        0
    );
    let fail_first_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/concurrent-fail-first' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("fail_first_rows");
    assert_eq!(fail_first_rows, vec![1]);
}

#[tokio::test]
async fn seen_event_id_memory_bound_evicts_oldest_and_sweep_drops_expired() {
    const {
        assert!(super::rejections::SEEN_EVENT_ID_TTL_SECONDS > 120 * 5);
        assert!(super::rejections::MAX_SEEN_EVENT_IDS >= 1_000);
    }

    let harness = harness().await;
    let (session_id, _) = harness.sign_in().await;
    let aggregator = super::rejections::RejectionAggregator::with_max_seen(4);
    let t0 = Utc::now();
    let make_record = |id: Option<String>, kind: super::event::Kind, route: Option<&str>| {
        super::rejections::RejectionRecord {
            event_id: id,
            kind,
            service: "twitch",
            method: Some("POST".to_string()),
            route: route.map(str::to_string),
            reason: "chat".to_string(),
            session_id: Some(session_id.clone()),
            agent_label: Some("test agent".to_string()),
            occurrences: 1,
            at: t0,
        }
    };

    let ids: Vec<String> = (0..6).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    for id in &ids {
        aggregator
            .record(
                harness.db.pool(),
                make_record(
                    Some(id.clone()),
                    super::event::Kind::Reject,
                    Some("/api/bound"),
                ),
                t0,
            )
            .await
            .expect("record");
    }
    assert_eq!(aggregator.seen_len(), 4);

    for id in &ids[2..6] {
        aggregator
            .record(
                harness.db.pool(),
                make_record(
                    Some(id.clone()),
                    super::event::Kind::Reject,
                    Some("/api/bound"),
                ),
                t0,
            )
            .await
            .expect("dedup newest");
    }
    assert_eq!(aggregator.seen_len(), 4);

    aggregator
        .record(
            harness.db.pool(),
            make_record(
                Some(ids[0].clone()),
                super::event::Kind::Reject,
                Some("/api/bound"),
            ),
            t0,
        )
        .await
        .expect("evicted oldest counts again");
    assert_eq!(aggregator.seen_len(), 4);

    let after_ttl =
        t0 + chrono::Duration::seconds(super::rejections::SEEN_EVENT_ID_TTL_SECONDS + 1);
    let flushed = aggregator
        .flush_due(harness.db.pool(), after_ttl)
        .await
        .expect("flush_due");
    assert_eq!(flushed, 1);
    assert_eq!(aggregator.seen_len(), 0);

    let bound_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'reject' AND route = '/api/bound' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("bound_rows");
    assert_eq!(bound_rows, vec![1, 6]);

    for _ in 0..3 {
        aggregator
            .record(
                harness.db.pool(),
                make_record(None, super::event::Kind::ValidateRejected, None),
                after_ttl,
            )
            .await
            .expect("issuer event without id");
    }
    assert_eq!(aggregator.seen_len(), 0);
    assert_eq!(
        aggregator
            .flush_all(harness.db.pool())
            .await
            .expect("flush issuer"),
        1
    );
    let issuer_rows: Vec<i32> = sqlx::query_scalar(
        "SELECT occurrences FROM core.agent_access_events \
         WHERE kind = 'validate_rejected' AND category = 'chat' ORDER BY seq",
    )
    .fetch_all(harness.db.pool())
    .await
    .expect("issuer_rows");
    assert_eq!(issuer_rows, vec![1, 2]);
}
