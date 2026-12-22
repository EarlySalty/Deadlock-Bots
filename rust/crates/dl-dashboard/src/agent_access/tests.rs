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
        identity: Identity {
            twitch_user_id: "1001".to_string(),
            twitch_login: "testowner".to_string(),
            discord_user_id: "2002".to_string(),
            display_name: "Test Owner".to_string(),
        },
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
    cfg.agent_access = Some(settings(dir.path()));
    let app = DashboardApp::new(cfg, db.pool().clone(), Arc::new(Nobody), Arc::new(Nobody))
        .await
        .expect("app");
    let router = crate::router(app.clone());
    super::spawn(app.clone());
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
fn incomplete_config_turns_the_feature_off() {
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
    let settings = Settings::from_config(&complete).expect("complete");
    assert_eq!(settings.code_ttl_seconds, 60);
    assert!(settings.enabled_services.is_empty());
    assert!(Settings::from_config(&Default::default()).is_none());
    let broken: [fn(&mut dl_core::bot_config::AgentAccessConfig); 5] = [
        |config| config.socket_path = "relative.sock".to_string(),
        |config| config.allowed_client_ips.clear(),
        |config| config.allowed_client_ips.push("not-an-ip".to_string()),
        |config| config.enabled_services.push("brain".to_string()),
        |config| config.twitch_login = "  ".to_string(),
    ];
    for change in broken {
        let mut config = complete.clone();
        change(&mut config);
        assert!(Settings::from_config(&config).is_none());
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
    let wrong: [&[(&str, &str)]; 8] = [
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
        &[("X-DDC-Client-IP", IP)],
        &[("X-DDC-Client-IP", IP), ("Origin", "https://example.org")],
        &[
            ("X-DDC-Client-IP", IP),
            ("Origin", ORIGIN),
            ("Origin", "https://example.org"),
        ],
    ];
    for headers in wrong {
        let (status, token) = harness.redeem(&code, headers).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{headers:?}");
        assert!(token.is_none());
    }
    let (status, headers, _) = harness
        .call(
            "/agent-login/redeem",
            REMOTE,
            &good_headers(),
            json!({ "code": code }),
        )
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!headers.contains_key(header::SET_COOKIE));

    let (status, token) = harness.redeem(&code, &good_headers()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(token.is_some());
    let (status, second) = harness.redeem(&code, &good_headers()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(second.is_none());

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
    assert!(swept <= 1);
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
async fn finish_over_http_always_clears_the_cookie() {
    let harness = harness().await;
    let (session_id, token) = harness.sign_in().await;
    let cookie = format!("master_dash_session=x; agent_dash_session={token}");
    let (status, headers, _) = harness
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
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!headers.contains_key(header::SET_COOKIE));
    assert_eq!(harness.validate(&token, IP, "twitch").await["active"], true);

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
