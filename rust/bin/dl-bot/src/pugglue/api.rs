use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::turnierglue::INTERNAL_API_ERROR as FALLBACK_MESSAGE;

const INTERNAL_TOKEN_HEADER: &str = "X-Internal-Token";
const BASE_PATH: &str = "/internal/turnier/v1/pug";

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Preset {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub team_size: Option<i64>,
    #[serde(default)]
    pub team_formation: Option<String>,
    #[serde(default)]
    pub match_format: Option<String>,
    #[serde(default)]
    pub require_steam_link: bool,
    #[serde(default)]
    pub min_rank_label: Option<String>,
    #[serde(default)]
    pub checkin_lead_minutes: Option<i64>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PugRequest {
    pub id: i64,
    #[serde(default)]
    pub preset_name: Option<String>,
    pub requested_by: String,
    #[serde(default)]
    pub requested_name: Option<String>,
    pub start_at: String,
    pub state: String,
    #[serde(default)]
    pub decided_by: Option<String>,
    #[serde(default)]
    pub decline_reason: Option<String>,
    #[serde(default)]
    pub tournament_id: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct SignupCounts {
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub checked_in: Option<i64>,
    #[serde(default)]
    pub capacity: Option<i64>,
    #[serde(default)]
    pub waitlist: Option<i64>,
    #[serde(default)]
    pub teams: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Player {
    pub discord_id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub rank_label: Option<String>,
    #[serde(default)]
    pub checked_in: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PickTeam {
    pub team_id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub captain_id: Option<String>,
    #[serde(default)]
    pub members: Vec<String>,
    #[serde(default)]
    pub rank_sum: Option<f64>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Pick {
    pub turn_index: i64,
    pub team_id: i64,
    pub discord_id: String,
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct CaptainPick {
    pub turn_index: i64,
    pub total_turns: i64,
    #[serde(default)]
    pub deadline: Option<String>,
    #[serde(default)]
    pub team_on_turn: Option<i64>,
    #[serde(default)]
    pub teams: Vec<PickTeam>,
    #[serde(default)]
    pub pool: Vec<Player>,
    #[serde(default)]
    pub picks: Vec<Pick>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Team {
    pub team_id: i64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct MatchState {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub winner_team_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
pub struct Actions {
    #[serde(default)]
    pub signup: bool,
    #[serde(default)]
    pub withdraw: bool,
    #[serde(default)]
    pub checkin: bool,
    #[serde(default)]
    pub pick: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Tournament {
    pub id: i64,
    pub name: String,
    pub phase: String,
    #[serde(default)]
    pub team_formation: Option<String>,
    #[serde(default)]
    pub match_format: Option<String>,
    #[serde(default)]
    pub start_at: Option<String>,
    #[serde(default)]
    pub checkin_opens_at: Option<String>,
    #[serde(default)]
    pub team_size: Option<i64>,
    #[serde(default)]
    pub signup_mode: Option<String>,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub team_signup_url: Option<String>,
    #[serde(default)]
    pub signups: SignupCounts,
    #[serde(default)]
    pub players: Vec<Player>,
    #[serde(default)]
    pub captain_pick: Option<CaptainPick>,
    #[serde(default)]
    pub teams: Vec<Team>,
    #[serde(default, rename = "match")]
    pub match_state: Option<MatchState>,
    #[serde(default)]
    pub actions: Actions,
    #[serde(default)]
    pub terminal: bool,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Anchor {
    pub entity_kind: String,
    pub entity_id: i64,
    pub slot: String,
    pub channel_id: String,
    pub message_id: String,
    pub render_hash: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct GoneEntity {
    pub entity_kind: String,
    pub entity_id: i64,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct SyncSnapshot {
    pub requests: Vec<PugRequest>,
    pub tournaments: Vec<Tournament>,
    pub anchors: Vec<Anchor>,
    pub gone: Vec<GoneEntity>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedRequest {
    pub created: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DecisionResult {
    pub request: PugRequest,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnchorWrite {
    pub entity_kind: String,
    pub entity_id: i64,
    pub slot: String,
    pub channel_id: String,
    pub message_id: String,
    pub render_hash: String,
    pub delete: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
    pub web_url: Option<String>,
}

impl ApiError {
    fn transport(detail: &str) -> Self {
        Self {
            status: None,
            code: "transport".to_string(),
            message: detail.to_string(),
            web_url: None,
        }
    }

    pub fn category(&self) -> &'static str {
        match self.status {
            _ if self.is_unauthorized() => "unauthorized",
            None => "transport",
            Some(status) if status >= 500 => "server",
            Some(status) if (200..300).contains(&status) => "malformed_success",
            Some(status)
                if (400..500).contains(&status)
                    && !self.code.trim().is_empty()
                    && !self.message.trim().is_empty() =>
            {
                "business_rejection"
            }
            _ => "malformed_rejection",
        }
    }

    pub fn user_message(&self) -> String {
        if self.category() != "business_rejection" {
            return FALLBACK_MESSAGE.to_string();
        }
        let base = self.message.clone();
        match self.web_url.as_deref().and_then(super::render::public_url) {
            Some(url) if !base.contains(&url) => format!("{base}\n{url}"),
            _ => base,
        }
    }

    pub fn write_outcome_unknown(&self) -> bool {
        match self.status {
            None => !matches!(self.message.as_str(), "missing_token" | "connect_failed"),
            Some(status) => !(400..500).contains(&status) || status == 408,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        self.status == Some(401) || self.code == "unauthorized"
    }

    pub fn is_turn_conflict(&self) -> bool {
        self.category() == "business_rejection"
            && matches!(
                self.code.as_str(),
                "stale_turn" | "not_your_turn" | "player_unavailable" | "closed"
            )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Turnier-API: {}", self.category())?;
        if let Some(status) = self.status {
            write!(f, " (HTTP {status})")?;
        }
        if matches!(self.category(), "transport" | "malformed_success") {
            write!(f, " ({})", self.message)?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default)]
    error: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    web_url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PresetList {
    presets: Vec<Preset>,
}

#[derive(Clone)]
pub struct PugClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
}

impl PugClient {
    pub fn new(base_url: String, token: String, timeout: Duration) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(timeout)
            .build()
            .map_err(|error| format!("HTTP-Client für die PUG-API: {error}"))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
        })
    }

    pub fn has_token(&self) -> bool {
        !self.token.trim().is_empty()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{BASE_PATH}{path}", self.base_url)
    }

    pub async fn presets(&self) -> Result<Vec<Preset>, ApiError> {
        let list: PresetList = self.send(self.http.get(self.url("/presets"))).await?;
        Ok(list.presets)
    }

    pub async fn sync(&self) -> Result<SyncSnapshot, ApiError> {
        self.send(self.http.get(self.url("/sync"))).await
    }

    pub async fn tournament(&self, tournament_id: i64) -> Result<Option<Tournament>, ApiError> {
        let snapshot: SyncSnapshot = self
            .send(
                self.http
                    .get(self.url(&format!("/sync?tournament_id={tournament_id}"))),
            )
            .await?;
        Ok(snapshot
            .tournaments
            .into_iter()
            .find(|tournament| tournament.id == tournament_id))
    }

    pub async fn create_request(
        &self,
        actor_id: u64,
        actor_name: &str,
        preset_id: i64,
        start_at: &str,
    ) -> Result<CreatedRequest, ApiError> {
        let body = serde_json::json!({
            "actor_id": actor_id.to_string(),
            "actor_name": actor_name,
            "preset_id": preset_id,
            "start_at": start_at,
        });
        self.send(self.http.post(self.url("/requests")).json(&body))
            .await
    }

    pub async fn decide(
        &self,
        request_id: i64,
        actor_id: u64,
        role_ids: &[u64],
        approve: bool,
        reason: Option<String>,
    ) -> Result<DecisionResult, ApiError> {
        let body = serde_json::json!({
            "actor_id": actor_id.to_string(),
            "role_ids": role_ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "decision": if approve { "approve" } else { "decline" },
            "reason": reason,
        });
        self.send(
            self.http
                .post(self.url(&format!("/requests/{request_id}/decision")))
                .json(&body),
        )
        .await
    }

    pub async fn act(&self, tournament_id: i64, body: &Value) -> Result<(), ApiError> {
        self.send(
            self.http
                .post(self.url(&format!("/tournaments/{tournament_id}/actions")))
                .json(body),
        )
        .await
        .and_then(|result: ActionResult| {
            let confirmed = result.ok.then_some(());
            confirmed.ok_or_else(|| ApiError::transport("unconfirmed"))
        })
    }

    pub async fn write_anchor(&self, anchor: &AnchorWrite) -> Result<(), ApiError> {
        let _: Value = self
            .send(self.http.post(self.url("/anchors")).json(anchor))
            .await?;
        Ok(())
    }

    async fn send<T: serde::de::DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, ApiError> {
        if !self.has_token() {
            return Err(ApiError::transport("missing_token"));
        }
        let response = request
            .header(INTERNAL_TOKEN_HEADER, &self.token)
            .send()
            .await
            .map_err(|error| {
                ApiError::transport(if error.is_connect() {
                    "connect_failed"
                } else if error.is_timeout() {
                    "deadline_exceeded"
                } else {
                    "send_failed"
                })
            })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|_| ApiError::transport("response_body_unavailable"))?;
        if !status.is_success() {
            let parsed: Option<ErrorBody> = serde_json::from_str(&body).ok();
            let (code, message, web_url) = parsed
                .map(|error| (error.error, error.message, error.web_url))
                .unwrap_or_else(|| ("internal".to_string(), String::new(), None));
            return Err(ApiError {
                status: Some(status.as_u16()),
                code,
                message,
                web_url,
            });
        }
        serde_json::from_str(&body).map_err(|error| ApiError {
            status: Some(status.as_u16()),
            code: "invalid_response".to_string(),
            message: format!("{:?}", error.classify()),
            web_url: None,
        })
    }
}
