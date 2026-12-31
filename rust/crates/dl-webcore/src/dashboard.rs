//! Client für die interne API des (noch) Python-Dashboards.
//!
//! Das Dashboard bleibt während der Migration der OAuth-Besitzer; dl-web
//! delegiert dorthin — exakt wie public_stats._call_dashboard_api bzw. der
//! Tierlist-Session-Check. Alle Aufrufe: POST JSON, `X-Internal-Token`,
//! 20-Sekunden-Timeout, Nicht-200 → None (mit Warn-Log).

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::agent_access::AgentIssuer;

pub fn generate_browser_token() -> String {
    let mut raw = [0_u8; 32];
    raw[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    raw[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(raw)
}

pub fn is_browser_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitiateResult {
    pub authorize_url: String,
    pub state_id: String,
    pub state_ttl_seconds: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumeResult {
    pub discord_id: String,
    pub discord_name: String,
    pub discord_avatar: Option<String>,
    pub origin_state_id: Option<String>,
    pub service_metadata: Map<String, Value>,
    pub browser_bound: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumeError {
    BrowserMismatch,
    ExpiredOrUsed,
    Cancelled,
    OAuthFailed,
    ServiceUnavailable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedSession {
    pub user_id: String,
    pub username: String,
    pub display_name: String,
    pub expires_at: f64,
}

#[derive(Clone)]
pub struct DashboardClient {
    http: reqwest::Client,
    base: String,
    relay_token: Option<String>,
    twitch_token: Option<String>,
    agent_validate_timeout: Duration,
}

impl DashboardClient {
    pub fn new(
        base: String,
        relay_token: Option<String>,
        twitch_token: Option<String>,
        agent_validate_timeout: Duration,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(Duration::from_secs(20))
            .build()
            .expect("reqwest-Client bauen");
        Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            relay_token,
            twitch_token,
            agent_validate_timeout,
        }
    }

    #[must_use]
    pub fn agent_issuer(&self) -> AgentIssuer {
        let token = self.twitch_token.as_deref().or(self.relay_token.as_deref());
        AgentIssuer::new(&self.base, token, self.agent_validate_timeout)
    }

    async fn post_raw(
        &self,
        token: Option<&str>,
        path: &str,
        payload: Value,
    ) -> Option<(reqwest::StatusCode, String)> {
        let Some(token) = token.map(str::trim).filter(|t| !t.is_empty()) else {
            tracing::warn!(path, "kein Dashboard-Internal-Token konfiguriert");
            return None;
        };
        let url = format!("{}{}", self.base, path);
        let response = match self
            .http
            .post(&url)
            .header("X-Internal-Token", token)
            .json(&payload)
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                tracing::warn!(path, %err, "Dashboard-API nicht erreichbar");
                return None;
            }
        };
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        Some((status, body))
    }

    async fn post(&self, token: Option<&str>, path: &str, payload: Value) -> Option<Value> {
        let (status, body) = self.post_raw(token, path, payload).await?;
        if status != reqwest::StatusCode::OK {
            tracing::warn!(
                path,
                %status,
                body = %body.chars().take(200).collect::<String>(),
                "Dashboard-API Fehler"
            );
            return None;
        }
        match serde_json::from_str::<Value>(&body) {
            Ok(v) if v.is_object() => Some(v),
            _ => None,
        }
    }

    pub async fn discord_initiate(
        &self,
        redirect_after: &str,
        requesting_service: &str,
    ) -> Option<InitiateResult> {
        self.discord_initiate_payload(json!({
            "scope": "identify",
            "redirect_after": redirect_after,
            "requesting_service": requesting_service,
        }))
        .await
    }

    pub async fn discord_initiate_for_browser(
        &self,
        redirect_after: &str,
        requesting_service: &str,
        browser_token: &str,
        metadata: Option<Value>,
    ) -> Option<InitiateResult> {
        let mut payload = json!({
            "scope": "identify",
            "redirect_after": redirect_after,
            "requesting_service": requesting_service,
            "browser_token": browser_token,
        });
        if let Some(metadata) = metadata {
            payload["metadata"] = metadata;
        }
        self.discord_initiate_payload(payload).await
    }

    async fn discord_initiate_payload(&self, payload: Value) -> Option<InitiateResult> {
        let data = self
            .post(
                self.relay_token.as_deref(),
                "/internal/v1/discord/initiate",
                payload,
            )
            .await?;
        let authorize_url = non_empty_str(&data, "authorize_url")?;
        let state_id = non_empty_str(&data, "state_id")?;
        Some(InitiateResult {
            authorize_url,
            state_id,
            state_ttl_seconds: data.get("state_ttl_seconds").and_then(Value::as_i64),
        })
    }

    pub async fn discord_consume(&self, state_id: &str) -> Option<ConsumeResult> {
        let data = self
            .post(
                self.relay_token.as_deref(),
                "/internal/v1/discord/consume-result",
                json!({ "state_id": state_id }),
            )
            .await?;
        parse_consume_result(&data)
    }

    pub async fn discord_consume_for_browser(
        &self,
        state_id: &str,
        requesting_service: &str,
        browser_tokens: &[String],
    ) -> Result<ConsumeResult, ConsumeError> {
        let (status, body) = self
            .post_raw(
                self.relay_token.as_deref(),
                "/internal/v1/discord/consume-result",
                json!({
                    "state_id": state_id,
                    "requesting_service": requesting_service,
                    "browser_tokens": browser_tokens,
                }),
            )
            .await
            .ok_or(ConsumeError::ServiceUnavailable)?;
        let parsed = serde_json::from_str::<Value>(&body).ok();
        if status != reqwest::StatusCode::OK {
            let code = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(Value::as_str)
                .unwrap_or("");
            tracing::warn!(
                path = "/internal/v1/discord/consume-result",
                %status,
                error_code = code,
                "Dashboard-API Fehler"
            );
            return Err(classify_consume_error(status, code));
        }
        let data = parsed
            .filter(Value::is_object)
            .ok_or(ConsumeError::ServiceUnavailable)?;
        let result = parse_consume_result(&data).ok_or(ConsumeError::OAuthFailed)?;
        if !result.browser_bound {
            return Err(ConsumeError::BrowserMismatch);
        }
        Ok(result)
    }

    pub async fn discord_consume_ccs(
        &self,
        state_id: &str,
        service: &str,
        callback: &str,
    ) -> Option<ConsumeResult> {
        let data = self
            .post(
                self.relay_token.as_deref(),
                "/internal/v1/discord/consume-result",
                json!({"state_id":state_id,"requesting_service":service,"redirect_after":callback}),
            )
            .await?;
        parse_consume_result(&data)
    }
    /// `POST /internal/twitch/v1/discord/validate-session` — prüft einen
    /// `master_dash_session`-Cookie-Wert. Sliding-TTL passiert serverseitig.
    /// `None` bei ungültig/abgelaufen/Fehler.
    pub async fn validate_session(&self, session_id: &str) -> Option<ValidatedSession> {
        let session_id = session_id.trim();
        if session_id.is_empty() {
            return None;
        }
        let data = self
            .post(
                self.twitch_token.as_deref(),
                "/internal/twitch/v1/discord/validate-session",
                json!({ "session_id": session_id }),
            )
            .await?;
        if data.get("valid").and_then(Value::as_bool) != Some(true) {
            return None;
        }
        Some(ValidatedSession {
            user_id: data
                .get("user_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            username: data
                .get("username")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            display_name: data
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            expires_at: data
                .get("expires_at")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        })
    }
}

fn parse_consume_result(data: &Value) -> Option<ConsumeResult> {
    let discord_id = non_empty_str(data, "discord_id")?;
    Some(ConsumeResult {
        discord_id,
        discord_name: data
            .get("discord_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        discord_avatar: data
            .get("discord_avatar")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        origin_state_id: non_empty_str(data, "origin_state_id"),
        service_metadata: data
            .get("service_metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        browser_bound: data
            .get("browser_bound")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn classify_consume_error(status: reqwest::StatusCode, code: &str) -> ConsumeError {
    match (status, code) {
        (reqwest::StatusCode::FORBIDDEN, "browser_mismatch" | "service_mismatch") => {
            ConsumeError::BrowserMismatch
        }
        (reqwest::StatusCode::BAD_REQUEST, "access_denied") => ConsumeError::Cancelled,
        (
            reqwest::StatusCode::NOT_FOUND
            | reqwest::StatusCode::CONFLICT
            | reqwest::StatusCode::ACCEPTED,
            _,
        ) => ConsumeError::ExpiredOrUsed,
        (reqwest::StatusCode::BAD_REQUEST, "missing_state_id") => ConsumeError::ExpiredOrUsed,
        (reqwest::StatusCode::BAD_REQUEST | reqwest::StatusCode::BAD_GATEWAY, _) => {
            ConsumeError::OAuthFailed
        }
        _ => ConsumeError::ServiceUnavailable,
    }
}

fn non_empty_str(data: &Value, key: &str) -> Option<String> {
    data.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
