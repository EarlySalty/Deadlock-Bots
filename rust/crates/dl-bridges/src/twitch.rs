//! Twitch-Live-Bridge — Port von `cogs/twitch/live_bridge.py`.
//!
//! Aufgaben:
//! - Klicks auf `twitch-live:*`-Buttons tracken (POST /live/link-click mit
//!   Idempotency-Key) und dem User ephemeral seinen Referral-Link geben.
//! - Beim Start aktive Live-Ankündigungen vom Twitch-Bot laden
//!   (GET /live/active-announcements), damit Klicks auf ältere Nachrichten
//!   weiter den richtigen Referral-Link kennen (ersetzt `bot.add_view`).
//! - Den `twitch_live_tracking`-view_spec des Brokers mit Daten versorgen
//!   (Registry-Eintrag beim Posten — löst die Phase-2-Kopplung auf).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use dl_core::runtime_config;
use dl_discord::{
    BridgeInteraction, BridgeReply, DiscordAdapter, InteractionHandler, InteractionRouter,
    SCAM_REVOKE_PREFIX,
};
use reqwest::Url;
use serde_json::{json, Value};
use tokio::sync::RwLock;

use crate::card_action::{
    disable_card_components, disabled_button_components, post_internal_json, sanitize_code_span,
    ActionClaim, ActionGuardState, CardEditor, TwitchWriteHttpResult, MSG_CARD_UPDATE_FAILED,
    MSG_NOT_CONFIGURED, MSG_UNAUTHORIZED,
};
use crate::matcher_store::MemberPrivacy;

pub const TWITCH_INTERNAL_API_BASE_PATH: &str = "/internal/twitch/v1";
pub const TRACKING_PREFIX: &str = dl_discord::TWITCH_LIVE_TRACKING_PREFIX;
pub const SPAM_LEARNING_PREFIX: &str = dl_discord::SPAM_LEARNING_PREFIX;
pub const CREW_BAN_PREFIX: &str = dl_discord::CREW_BAN_PREFIX;
const CREW_BAN_REASON: &str =
    "Abwerbe-/Diffamierungskampagne im Chat (Crew-Guard-Radar, manuell bestätigt)";
const DEFAULT_BUTTON_LABEL: &str = "Auf Twitch ansehen";
const SPAM_BUTTON_LABEL_SAFE: &str = "Korrigiert: als harmlos gelernt";
const SPAM_BUTTON_LABEL_SPAM: &str = "Korrigiert: als Spam gelernt";
const SPAM_BUTTON_LABEL_UNDO: &str = "Als Spam korrigieren";
const SPAM_BUTTON_LABEL_UNDO_SAFE: &str = "Als harmlos korrigieren";
const SPAM_BUTTON_LABEL_LIFTED: &str = "Harmlos zurückgenommen";
const SPAM_LEARN_REASON: &str = "Manuelle Korrektur (Discord)";
const SPAM_SAFE_REASON: &str = "Manuelle Harmlos-Korrektur (Discord)";
const CREW_BAN_BUTTON_LABEL_DONE: &str = "Auf Banliste gesetzt";

const MSG_SPAM_DENIED: &str = "Keine Berechtigung.";
const MSG_SPAM_INVALID_BUTTON: &str =
    "Dieser Korrektur-Button ist ungültig. Es wurde nichts geändert.";
const MSG_SPAM_LEGACY: &str = "Dieser Button stammt aus dem alten System. Der Bot lernt inzwischen automatisch, und Korrekturen laufen über die neuen Meldungen.";
const MSG_SPAM_IN_FLIGHT: &str = "Diese Korrektur läuft bereits.";
const MSG_SPAM_ALREADY_DONE: &str = "Diese Korrektur wurde bereits übernommen.";
const MSG_SPAM_DONE_SAFE: &str = "Als harmlos gespeichert.";
const MSG_SPAM_DONE_SPAM: &str = "Als Spam gelernt.";
const MSG_SPAM_PATTERN_KEPT: &str = "Die Nachricht ist als harmlos gespeichert. Das Muster selbst wurde dabei nicht entfernt und kann aktiv bleiben.";
const MSG_SPAM_LIFTED: &str = "Die Harmlos-Korrektur ist zurückgenommen. Als Spam gelernt wurde nichts, weil das Muster zu allgemein ist.";
const MSG_SPAM_ALREADY_REMOVED: &str = "Dieses Muster wurde bereits entfernt.";
const MSG_SPAM_TOO_GENERIC: &str =
    "Nicht gelernt: Das Muster ist zu allgemein und besteht nur aus Allerweltswörtern.";
const MSG_SPAM_SAFE_NOT_RECORDED: &str = "Die Harmlos-Rückmeldung wurde nicht gespeichert.";
const MSG_SPAM_REJECTED: &str =
    "Die Korrektur wurde vom Twitch-Bot abgelehnt. Es wurde nichts geändert.";
const MSG_SPAM_UNKNOWN: &str = "Ob es geklappt hat, ist nicht bekannt. Der Twitch-Bot hat nicht rechtzeitig oder nicht lesbar geantwortet. Bitte prüfe im Dashboard, ob die Korrektur übernommen wurde, bevor du es noch einmal versuchst.";

const MSG_CREW_BAN_DENIED: &str = "Dafür fehlen dir die Rechte.";
const MSG_CREW_BAN_INVALID_BUTTON: &str =
    "Dieser Ban-Button ist ungültig. Es wurde nichts geändert.";
const MSG_CREW_BAN_IN_FLIGHT: &str = "Dieser globale Ban läuft bereits.";
const MSG_CREW_BAN_ALREADY_DONE: &str =
    "Dieser Account wurde bereits auf die globale Banliste gesetzt.";
const MSG_CREW_BAN_REJECTED: &str =
    "Der globale Ban wurde vom Twitch-Bot abgelehnt. Der Account wurde nicht auf die Banliste gesetzt.";
const MSG_CREW_BAN_UNKNOWN: &str = "Ob es geklappt hat, ist nicht bekannt. Der Twitch-Bot hat nicht rechtzeitig oder nicht lesbar geantwortet. Bitte prüfe die globale Banliste im Dashboard, bevor du es noch einmal versuchst.";

const MSG_TRACKING_LOAD_FAILED: &str =
    "Der Stream-Link konnte gerade nicht geladen werden. Bitte versuch es gleich noch einmal.";
/// Backoff der Start-Rehydrierung (der Twitch-Bot kann später hochkommen).
const RESTORE_RETRY_DELAYS: [u64; 5] = [1, 2, 5, 10, 30];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordProfileLinkOutcome {
    Done,
    NotFound,
    Unauthorized,
    Rejected { status: u16, detail: String },
    Unknown { detail: String },
    OptedOut,
    PrivacyUnavailable { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkResolution {
    Linked,
    Blocked { until: i64 },
    Untouched,
    NotSent,
}

#[async_trait::async_trait]
pub trait LinkResolver: Send + Sync {
    async fn resolve_link(
        &self,
        outcome: &DiscordProfileLinkOutcome,
        discord_user_id: u64,
        login: &str,
        now: i64,
    ) -> LinkResolution;
}

#[derive(Debug, thiserror::Error)]
pub enum TwitchBridgeError {
    #[error("{0}")]
    Api(String),
    #[error("Twitch internal API request failed with status {0}")]
    Status(u16),
}

/// Eine aktive Live-Ankündigung (Schlüssel: custom_id des Buttons).
#[derive(Debug, Clone)]
pub struct Announcement {
    pub streamer_login: String,
    pub tracking_token: String,
    pub referral_url: String,
    pub button_label: String,
    pub channel_id: u64,
    pub message_id: u64,
}

/// custom_id wie TwitchLiveTrackingView.build_custom_id.
pub fn build_custom_id(streamer_login: &str, tracking_token: &str) -> String {
    let login_part: String = streamer_login
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(24)
        .collect();
    let login_part = if login_part.is_empty() {
        "stream".to_string()
    } else {
        login_part
    };
    let token_part: String = tracking_token.chars().take(32).collect();
    let token_part = if token_part.is_empty() {
        "track".to_string()
    } else {
        token_part
    };
    format!("{TRACKING_PREFIX}{login_part}:{token_part}")
}

// ── API-Client ─────────────────────────────────────────────────────────────

pub struct TwitchApiClient {
    pub(crate) http: reqwest::Client,
    pub(crate) base_url: String,
    pub(crate) token: String,
}

impl TwitchApiClient {
    /// ENVs wie das Original; `None` wenn kein TWITCH_INTERNAL_API_TOKEN gesetzt ist.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Option<Arc<Self>> {
        let get = |key: &str| {
            lookup(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let token = get("TWITCH_INTERNAL_API_TOKEN")?;
        let base_url = get("TWITCH_INTERNAL_API_BASE_URL").unwrap_or_else(|| {
            let host = get("TWITCH_INTERNAL_API_HOST").unwrap_or_else(|| "127.0.0.1".to_string());
            let port = get("TWITCH_INTERNAL_API_PORT")
                .and_then(|p| p.parse::<u16>().ok())
                .unwrap_or(8776);
            format!("http://{host}:{port}")
        });
        let allow_non_loopback = get("TWITCH_INTERNAL_API_ALLOW_NON_LOOPBACK")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
            .unwrap_or(false);
        let timeout = get("TWITCH_INTERNAL_API_TIMEOUT_SEC")
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| v.max(0.5))
            .unwrap_or(10.0);
        match Self::try_new(
            base_url,
            token,
            Duration::from_secs_f64(timeout),
            allow_non_loopback,
        ) {
            Ok(client) => Some(client),
            Err(err) => {
                tracing::warn!(%err, "Twitch internal API config ungueltig");
                None
            }
        }
    }

    pub fn try_new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        timeout: Duration,
        allow_non_loopback: bool,
    ) -> Result<Arc<Self>, TwitchBridgeError> {
        let base_url = normalize_internal_api_base_url(&base_url.into(), allow_non_loopback)
            .map_err(TwitchBridgeError::Api)?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_millis(
                runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .pool_idle_timeout(Duration::from_millis(
                runtime_config::HTTP_POOL_IDLE_TIMEOUT_MS,
            ))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| TwitchBridgeError::Api(err.to_string()))?;
        Ok(Arc::new(Self {
            http,
            base_url,
            token: token.into(),
        }))
    }

    #[cfg(test)]
    pub fn new(
        base_url: impl Into<String>,
        token: impl Into<String>,
        timeout: Duration,
    ) -> Arc<Self> {
        Self::try_new(base_url, token, timeout, false).expect("valid Twitch API client")
    }

    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        payload: Option<&Value>,
        idempotency_key: Option<&str>,
    ) -> Result<Value, TwitchBridgeError> {
        let url = format!("{}{TWITCH_INTERNAL_API_BASE_PATH}{path}", self.base_url);
        let mut request = self
            .http
            .request(method, &url)
            .header("X-Internal-Token", &self.token);
        if let Some(key) = idempotency_key {
            request = request.header("Idempotency-Key", key);
        }
        if let Some(payload) = payload {
            request = request.json(payload);
        }
        let response = request
            .send()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))?;
        let status = response.status();
        if status.is_success() {
            if status == reqwest::StatusCode::NO_CONTENT {
                return Ok(Value::Null);
            }
            response
                .json()
                .await
                .map_err(|e| TwitchBridgeError::Api(e.to_string()))
        } else {
            let body: Value = response.json().await.unwrap_or(Value::Null);
            let message = body
                .get("error")
                .and_then(|e| e.get("message"))
                .or_else(|| body.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string);
            match message.filter(|m| !m.is_empty()) {
                Some(message) => Err(TwitchBridgeError::Api(message)),
                None => Err(TwitchBridgeError::Status(status.as_u16())),
            }
        }
    }

    pub async fn link_candidates(&self) -> Result<Vec<Value>, TwitchBridgeError> {
        let data = self
            .request(
                reqwest::Method::GET,
                "/streamers/link-candidates",
                None,
                None,
            )
            .await?;
        let entries = data
            .get("entries")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                TwitchBridgeError::Api("link candidates payload is invalid".to_string())
            })?;
        Ok(entries.iter().filter(|e| e.is_object()).cloned().collect())
    }

    pub async fn link_discord_profile_checked<P: MemberPrivacy + ?Sized>(
        &self,
        privacy: &P,
        resolver: &dyn LinkResolver,
        login: &str,
        discord_user_id: u64,
        discord_display_name: &str,
        now: i64,
    ) -> (DiscordProfileLinkOutcome, LinkResolution) {
        let login = login.to_lowercase();
        let outcome = self
            .post_discord_profile(privacy, &login, discord_user_id, discord_display_name)
            .await;
        let resolution = resolver
            .resolve_link(&outcome, discord_user_id, &login, now)
            .await;
        (outcome, resolution)
    }

    async fn post_discord_profile<P: MemberPrivacy + ?Sized>(
        &self,
        privacy: &P,
        login: &str,
        discord_user_id: u64,
        discord_display_name: &str,
    ) -> DiscordProfileLinkOutcome {
        match privacy.hidden_members(&[discord_user_id]).await {
            Ok(hidden) if hidden.contains(&discord_user_id) => {
                return DiscordProfileLinkOutcome::OptedOut;
            }
            Ok(_) => {}
            Err(err) => {
                return DiscordProfileLinkOutcome::PrivacyUnavailable {
                    detail: err.to_string(),
                };
            }
        }
        let path = format!("/streamers/{login}/discord-profile");
        let payload = json!({
            "discord_user_id": discord_user_id.to_string(),
            "discord_display_name": discord_display_name,
            "mark_member": true,
        });
        match post_internal_json(&self.http, &self.base_url, &self.token, &path, &payload).await {
            TwitchWriteHttpResult::OkBody(body) => match parse_bool_field(&body, "ok") {
                Ok(true) => DiscordProfileLinkOutcome::Done,
                Ok(false) => DiscordProfileLinkOutcome::Unknown {
                    detail: "ok=false in 2xx response".to_string(),
                },
                Err(detail) => DiscordProfileLinkOutcome::Unknown { detail },
            },
            TwitchWriteHttpResult::NotFound => DiscordProfileLinkOutcome::NotFound,
            TwitchWriteHttpResult::Unauthorized => DiscordProfileLinkOutcome::Unauthorized,
            TwitchWriteHttpResult::Rejected { status, detail } => {
                DiscordProfileLinkOutcome::Rejected { status, detail }
            }
            TwitchWriteHttpResult::ServiceUnavailable => DiscordProfileLinkOutcome::Unknown {
                detail: "HTTP 503".to_string(),
            },
            TwitchWriteHttpResult::Unknown { detail } => {
                DiscordProfileLinkOutcome::Unknown { detail }
            }
        }
    }

    pub async fn active_announcements(&self) -> Result<Vec<Announcement>, TwitchBridgeError> {
        let payload = self
            .request(
                reqwest::Method::GET,
                "/live/active-announcements",
                None,
                None,
            )
            .await?;
        let Some(items) = payload.as_array() else {
            return Err(TwitchBridgeError::Api(
                "active live announcements payload is invalid".to_string(),
            ));
        };
        let mut entries = Vec::new();
        for item in items {
            let get_str = |key: &str| {
                item.get(key)
                    .map(|v| match v {
                        Value::String(s) => s.trim().to_string(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default()
            };
            let get_u64 = |key: &str| {
                item.get(key)
                    .and_then(|v| match v {
                        Value::Number(n) => n.as_u64(),
                        Value::String(s) => s.trim().parse::<u64>().ok(),
                        _ => None,
                    })
                    .unwrap_or(0)
            };
            let announcement = Announcement {
                streamer_login: get_str("streamer_login").to_lowercase(),
                tracking_token: get_str("tracking_token"),
                referral_url: get_str("referral_url"),
                button_label: {
                    let label = get_str("button_label");
                    if label.is_empty() {
                        DEFAULT_BUTTON_LABEL.to_string()
                    } else {
                        label.chars().take(80).collect()
                    }
                },
                channel_id: get_u64("channel_id"),
                message_id: get_u64("message_id"),
            };
            if announcement.streamer_login.is_empty()
                || announcement.tracking_token.is_empty()
                || announcement.message_id == 0
            {
                return Err(TwitchBridgeError::Api(
                    "active live announcement entry is invalid".to_string(),
                ));
            }
            if !is_valid_referral_url(&announcement.referral_url) {
                tracing::warn!(
                    streamer = %announcement.streamer_login,
                    "Twitch-Live-Ankuendigung mit ungueltiger referral_url uebersprungen"
                );
                continue;
            }
            entries.push(announcement);
        }
        Ok(entries)
    }

    /// Read-only Diagnose für Ticket-Auto-Hilfe:
    /// `GET /internal/twitch/v1/diagnose?discord_id=<id>`.
    pub async fn diagnose_discord_user(
        &self,
        discord_user_id: u64,
    ) -> Result<Value, TwitchBridgeError> {
        let path = format!("/diagnose?discord_id={discord_user_id}");
        self.request(reqwest::Method::GET, &path, None, None).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn record_link_click(
        &self,
        announcement: &Announcement,
        discord_user_id: u64,
        discord_username: &str,
        guild_id: Option<u64>,
        channel_id: u64,
        message_id: u64,
        idempotency_key: &str,
    ) -> Result<(), TwitchBridgeError> {
        let payload = json!({
            "streamer_login": announcement.streamer_login,
            "tracking_token": announcement.tracking_token,
            "discord_user_id": discord_user_id.to_string(),
            "discord_username": discord_username,
            "guild_id": guild_id.filter(|v| *v > 0).map(|v| v.to_string()),
            "channel_id": channel_id.to_string(),
            "message_id": message_id.to_string(),
            "source_hint": "discord_button",
        });
        self.request(
            reqwest::Method::POST,
            "/live/link-click",
            Some(&payload),
            Some(idempotency_key),
        )
        .await
        .map(|_| ())
    }

    pub async fn learn_spam_pattern(&self, pattern: &str, reason: &str) -> SpamLearningApiOutcome {
        self.post_spam_learn(json!({
            "verdict": "spam",
            "pattern": pattern,
            "patternType": "phrase",
            "reason": reason,
        }))
        .await
    }

    pub async fn learn_spam_review(&self, review_id: i64, reason: &str) -> SpamLearningApiOutcome {
        self.post_spam_learn(json!({
            "verdict": "spam",
            "review_id": review_id,
            "reason": reason,
        }))
        .await
    }

    async fn post_spam_learn(&self, payload: Value) -> SpamLearningApiOutcome {
        match post_internal_json(
            &self.http,
            &self.base_url,
            &self.token,
            "/spam-learning",
            &payload,
        )
        .await
        {
            TwitchWriteHttpResult::OkBody(body) => match parse_bool_field(&body, "learned") {
                Ok(true) => SpamLearningApiOutcome::Learned {
                    pattern_id: parse_pattern_id(&body),
                },
                Ok(false) if parse_bool_field(&body, "lifted") == Ok(true) => {
                    SpamLearningApiOutcome::Lifted
                }
                Ok(false) => SpamLearningApiOutcome::Refused {
                    reason: SpamLearningRefusal::PatternTooGeneric,
                },
                Err(detail) => SpamLearningApiOutcome::Unknown { detail },
            },
            other => map_spam_learning_http_error(other, false),
        }
    }

    pub async fn record_safe_spam_feedback(
        &self,
        pattern: &str,
        reason: &str,
    ) -> SpamLearningApiOutcome {
        self.post_safe_feedback(json!({
            "verdict": "clean",
            "pattern": pattern,
            "sourceChannel": "discord-correction",
            "reason": reason,
        }))
        .await
    }

    pub async fn record_safe_spam_review(
        &self,
        review_id: i64,
        reason: &str,
    ) -> SpamLearningApiOutcome {
        self.post_safe_feedback(json!({
            "verdict": "clean",
            "review_id": review_id,
            "reason": reason,
        }))
        .await
    }

    async fn post_safe_feedback(&self, payload: Value) -> SpamLearningApiOutcome {
        match post_internal_json(
            &self.http,
            &self.base_url,
            &self.token,
            "/spam-learning/safe",
            &payload,
        )
        .await
        {
            TwitchWriteHttpResult::OkBody(body) => match parse_bool_field(&body, "recorded") {
                Ok(true) => SpamLearningApiOutcome::Done,
                Ok(false) => SpamLearningApiOutcome::Refused {
                    reason: SpamLearningRefusal::SafeFeedbackNotRecorded,
                },
                Err(detail) => SpamLearningApiOutcome::Unknown { detail },
            },
            other => map_spam_learning_http_error(other, false),
        }
    }

    pub async fn correct_spam_pattern(
        &self,
        table: &str,
        id: i64,
        review_id: Option<i64>,
    ) -> SpamLearningApiOutcome {
        let mut payload = json!({ "table": table, "id": id });
        if let Some(review_id) = review_id {
            payload["review_id"] = json!(review_id);
        }
        match post_internal_json(
            &self.http,
            &self.base_url,
            &self.token,
            "/spam-learning/correct",
            &payload,
        )
        .await
        {
            TwitchWriteHttpResult::OkBody(body) => map_correct_response(&body),
            other => map_spam_learning_http_error(other, review_id.is_none()),
        }
    }

    /// Streamer-Vorschlag aus der Community weiterreichen
    /// (`POST /scout/community-suggestion`, Community-Streamer-Brücke Paket F).
    /// Liefert HTTP-Status und Body unverändert, damit der Aufrufer zwischen
    /// endgültigen Ablehnungen (4xx) und Fehlern zum erneuten Versuch
    /// unterscheiden kann. `Err` nur, wenn keine Antwort ankam.
    pub async fn post_community_suggestion(
        &self,
        payload: &Value,
        idempotency_key: &str,
    ) -> Result<(u16, Value), TwitchBridgeError> {
        let url = format!(
            "{}{TWITCH_INTERNAL_API_BASE_PATH}/scout/community-suggestion",
            self.base_url
        );
        let response = self
            .http
            .post(&url)
            .header("X-Internal-Token", &self.token)
            .header("Idempotency-Key", idempotency_key)
            .json(payload)
            .send()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))?;
        let status = response.status().as_u16();
        let body: Value = response.json().await.unwrap_or(Value::Null);
        Ok((status, body))
    }

    /// Nur die neuen Community-Scoutkopien des Mitglieds exportieren.
    pub async fn export_scout_privacy(&self, discord_id: i64) -> Result<Value, TwitchBridgeError> {
        let response = self
            .http
            .get(format!(
                "{}{TWITCH_INTERNAL_API_BASE_PATH}/scout/community-privacy/export",
                self.base_url
            ))
            .header("X-Internal-Token", &self.token)
            .query(&[("discord_user_id", discord_id.to_string())])
            .send()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))?;
        if !response.status().is_success() {
            return Err(TwitchBridgeError::Status(response.status().as_u16()));
        }
        response
            .json()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))
    }

    pub async fn post_scout_privacy(
        &self,
        action: &str,
        payload: &Value,
    ) -> Result<Value, TwitchBridgeError> {
        if !matches!(action, "erase" | "consent") {
            return Err(TwitchBridgeError::Api(
                "Ungültige Scout-Privacyoperation".into(),
            ));
        }
        let response = self
            .http
            .post(format!(
                "{}{TWITCH_INTERNAL_API_BASE_PATH}/scout/community-privacy/{action}",
                self.base_url
            ))
            .header("X-Internal-Token", &self.token)
            .json(payload)
            .send()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))?;
        if !response.status().is_success() {
            return Err(TwitchBridgeError::Status(response.status().as_u16()));
        }
        response
            .json()
            .await
            .map_err(|e| TwitchBridgeError::Api(e.to_string()))
    }

    pub async fn add_global_ban(
        &self,
        login: &str,
        chatter_id: &str,
        reason: &str,
    ) -> CrewBanApiOutcome {
        match post_internal_json(
            &self.http,
            &self.base_url,
            &self.token,
            "/globalban/add",
            &json!({
                "login": login,
                "chatter_id": chatter_id,
                "reason": reason,
            }),
        )
        .await
        {
            TwitchWriteHttpResult::OkBody(body) => match parse_bool_field(&body, "ok") {
                Ok(true) => CrewBanApiOutcome::Banned,
                Ok(false) => CrewBanApiOutcome::Unknown {
                    detail: "ok=false in 2xx response".to_string(),
                },
                Err(detail) => CrewBanApiOutcome::Unknown { detail },
            },
            TwitchWriteHttpResult::Unauthorized => CrewBanApiOutcome::Unauthorized,
            TwitchWriteHttpResult::NotFound => CrewBanApiOutcome::Rejected {
                status: 404,
                detail: "not_found".to_string(),
            },
            TwitchWriteHttpResult::Rejected { status, detail } => {
                CrewBanApiOutcome::Rejected { status, detail }
            }
            TwitchWriteHttpResult::ServiceUnavailable => CrewBanApiOutcome::Unknown {
                detail: "HTTP 503".to_string(),
            },
            TwitchWriteHttpResult::Unknown { detail } => CrewBanApiOutcome::Unknown { detail },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpamLearningRefusal {
    PatternTooGeneric,
    SafeFeedbackNotRecorded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpamLearningApiOutcome {
    Done,
    Learned { pattern_id: Option<i64> },
    PatternKept,
    Lifted,
    AlreadyRemoved,
    Refused { reason: SpamLearningRefusal },
    Unauthorized,
    Rejected { status: u16, detail: String },
    Unknown { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrewBanApiOutcome {
    Banned,
    Unauthorized,
    Rejected { status: u16, detail: String },
    Unknown { detail: String },
}

#[async_trait::async_trait]
pub trait SpamLearningClient: Send + Sync {
    async fn learn_spam_pattern(&self, pattern: &str, reason: &str) -> SpamLearningApiOutcome;
    async fn record_safe_spam_feedback(
        &self,
        pattern: &str,
        reason: &str,
    ) -> SpamLearningApiOutcome;
    async fn learn_spam_review(&self, review_id: i64, reason: &str) -> SpamLearningApiOutcome;
    async fn record_safe_spam_review(&self, review_id: i64, reason: &str)
        -> SpamLearningApiOutcome;
    async fn correct_spam_pattern(
        &self,
        table: &str,
        id: i64,
        review_id: Option<i64>,
    ) -> SpamLearningApiOutcome;
}

#[async_trait::async_trait]
impl SpamLearningClient for TwitchApiClient {
    async fn learn_spam_pattern(&self, pattern: &str, reason: &str) -> SpamLearningApiOutcome {
        TwitchApiClient::learn_spam_pattern(self, pattern, reason).await
    }

    async fn record_safe_spam_feedback(
        &self,
        pattern: &str,
        reason: &str,
    ) -> SpamLearningApiOutcome {
        TwitchApiClient::record_safe_spam_feedback(self, pattern, reason).await
    }

    async fn learn_spam_review(&self, review_id: i64, reason: &str) -> SpamLearningApiOutcome {
        TwitchApiClient::learn_spam_review(self, review_id, reason).await
    }

    async fn record_safe_spam_review(
        &self,
        review_id: i64,
        reason: &str,
    ) -> SpamLearningApiOutcome {
        TwitchApiClient::record_safe_spam_review(self, review_id, reason).await
    }

    async fn correct_spam_pattern(
        &self,
        table: &str,
        id: i64,
        review_id: Option<i64>,
    ) -> SpamLearningApiOutcome {
        TwitchApiClient::correct_spam_pattern(self, table, id, review_id).await
    }
}

#[async_trait::async_trait]
pub trait CrewBanClient: Send + Sync {
    async fn add_global_ban(
        &self,
        login: &str,
        chatter_id: &str,
        reason: &str,
    ) -> CrewBanApiOutcome;
}

#[async_trait::async_trait]
impl CrewBanClient for TwitchApiClient {
    async fn add_global_ban(
        &self,
        login: &str,
        chatter_id: &str,
        reason: &str,
    ) -> CrewBanApiOutcome {
        TwitchApiClient::add_global_ban(self, login, chatter_id, reason).await
    }
}

fn parse_bool_field(body: &str, field: &str) -> Result<bool, String> {
    let parsed: Value = serde_json::from_str(body).map_err(|err| format!("invalid json: {err}"))?;
    parsed
        .get(field)
        .and_then(Value::as_bool)
        .ok_or_else(|| format!("missing boolean field {field}"))
}

fn parse_pattern_id(body: &str) -> Option<i64> {
    serde_json::from_str::<Value>(body)
        .ok()?
        .get("pattern_id")?
        .as_i64()
        .filter(|id| *id > 0)
}

fn map_correct_response(body: &str) -> SpamLearningApiOutcome {
    if parse_bool_field(body, "recorded") == Ok(true) {
        return match parse_bool_field(body, "deleted") {
            Ok(false) => SpamLearningApiOutcome::PatternKept,
            _ => SpamLearningApiOutcome::Done,
        };
    }
    match parse_bool_field(body, "deleted") {
        Ok(true) => SpamLearningApiOutcome::Done,
        Ok(false) => SpamLearningApiOutcome::AlreadyRemoved,
        Err(detail) => SpamLearningApiOutcome::Unknown { detail },
    }
}

fn map_spam_learning_http_error(
    result: TwitchWriteHttpResult,
    not_found_means_removed: bool,
) -> SpamLearningApiOutcome {
    match result {
        TwitchWriteHttpResult::NotFound if not_found_means_removed => {
            SpamLearningApiOutcome::AlreadyRemoved
        }
        TwitchWriteHttpResult::NotFound => SpamLearningApiOutcome::Rejected {
            status: 404,
            detail: "not_found".to_string(),
        },
        TwitchWriteHttpResult::Unauthorized => SpamLearningApiOutcome::Unauthorized,
        TwitchWriteHttpResult::Rejected { status, detail } => {
            SpamLearningApiOutcome::Rejected { status, detail }
        }
        TwitchWriteHttpResult::ServiceUnavailable => SpamLearningApiOutcome::Unknown {
            detail: "HTTP 503".to_string(),
        },
        TwitchWriteHttpResult::Unknown { detail } => SpamLearningApiOutcome::Unknown { detail },
        TwitchWriteHttpResult::OkBody(_) => SpamLearningApiOutcome::Unknown {
            detail: "unexpected ok body in error mapper".to_string(),
        },
    }
}

fn is_loopback_host(host: &str) -> bool {
    let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if normalized == "localhost" {
        return true;
    }
    normalized
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn normalize_internal_api_base_url(
    value: &str,
    allow_non_loopback: bool,
) -> Result<String, String> {
    let mut raw = value.trim().to_string();
    if raw.is_empty() {
        return Err("base_url is required".to_string());
    }
    if !raw.contains("://") {
        raw = format!("http://{raw}");
    }
    let mut parsed = Url::parse(&raw).map_err(|_| "base_url is invalid".to_string())?;
    if parsed.scheme().is_empty() || parsed.host_str().is_none() {
        return Err("base_url is invalid".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("base_url must not contain credentials".to_string());
    }
    let host = parsed
        .host_str()
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .ok_or_else(|| "base_url is invalid".to_string())?;
    if !allow_non_loopback && !is_loopback_host(host) {
        return Err("base_url host must resolve to loopback unless explicitly allowed".to_string());
    }
    let mut path = parsed.path().trim_end_matches('/').to_string();
    let internal_base = TWITCH_INTERNAL_API_BASE_PATH.trim_end_matches('/');
    if path == internal_base {
        path.clear();
    } else if path.ends_with(internal_base) {
        let keep = path.len() - internal_base.len();
        path.truncate(keep);
        path = path.trim_end_matches('/').to_string();
    }
    parsed.set_path(&path);
    parsed.set_query(None);
    parsed.set_fragment(None);
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

fn is_valid_referral_url(value: &str) -> bool {
    let Ok(parsed) = Url::parse(value.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
}

// ── Registry (ersetzt bot.add_view-Rehydrierung) ───────────────────────────

#[derive(Default)]
pub struct TrackingRegistry {
    by_custom_id: RwLock<HashMap<String, Announcement>>,
}

impl TrackingRegistry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub async fn insert(&self, announcement: Announcement) {
        if !is_valid_referral_url(&announcement.referral_url) {
            return;
        }
        let custom_id = build_custom_id(&announcement.streamer_login, &announcement.tracking_token);
        self.by_custom_id
            .write()
            .await
            .insert(custom_id, announcement);
    }

    pub async fn get(&self, custom_id: &str) -> Option<Announcement> {
        self.by_custom_id.read().await.get(custom_id).cloned()
    }

    pub async fn replace_all(&self, announcements: Vec<Announcement>) {
        let mut map = HashMap::new();
        for announcement in announcements {
            if !is_valid_referral_url(&announcement.referral_url) {
                continue;
            }
            let custom_id =
                build_custom_id(&announcement.streamer_login, &announcement.tracking_token);
            map.insert(custom_id, announcement);
        }
        *self.by_custom_id.write().await = map;
    }
}

/// Start-Rehydrierung mit Backoff — wie `_restore_active_announcements_with_retry`.
pub fn spawn_restore(
    client: Arc<TwitchApiClient>,
    registry: Arc<TrackingRegistry>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut attempt = 0usize;
        loop {
            match client.active_announcements().await {
                Ok(announcements) => {
                    let count = announcements.len();
                    registry.replace_all(announcements).await;
                    tracing::info!(count, "Twitch-Live-Bridge: Ankündigungen rehydriert");
                    return;
                }
                Err(err) => {
                    let delay = RESTORE_RETRY_DELAYS[attempt.min(RESTORE_RETRY_DELAYS.len() - 1)];
                    attempt += 1;
                    tracing::warn!(%err, attempt, delay, "Twitch-Live-Rehydrierung fehlgeschlagen — Retry");
                    tokio::time::sleep(Duration::from_secs(delay)).await;
                }
            }
        }
    })
}

// ── Klick-Handler ──────────────────────────────────────────────────────────

pub struct TrackingClickHandler {
    pub client: Option<Arc<TwitchApiClient>>,
    pub registry: Arc<TrackingRegistry>,
}

#[async_trait::async_trait]
impl InteractionHandler for TrackingClickHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        // Announcement auflösen; bei Miss einmal frisch vom Twitch-Bot laden
        // (robuster als Python, das nur registrierte Views kennt).
        let mut announcement = self.registry.get(&interaction.custom_id).await;
        if announcement.is_none() {
            let Some(client) = &self.client else {
                tracing::error!(
                    custom_id = %interaction.custom_id,
                    result = "not_configured",
                    "Twitch-Live-Klick ohne Twitch-API-Client"
                );
                return BridgeReply::ephemeral_text(MSG_NOT_CONFIGURED);
            };
            match client.active_announcements().await {
                Ok(fresh) => {
                    self.registry.replace_all(fresh).await;
                    announcement = self.registry.get(&interaction.custom_id).await;
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        custom_id = %interaction.custom_id,
                        "Twitch-Live-Ankündigungen konnten beim Klick nicht geladen werden"
                    );
                    return BridgeReply::ephemeral_text(MSG_TRACKING_LOAD_FAILED);
                }
            }
        }
        let Some(announcement) = announcement else {
            tracing::warn!(custom_id = %interaction.custom_id,
                "Twitch-Live-Klick ohne bekannte Ankündigung");
            return BridgeReply::ephemeral_text("⚠️ Diese Live-Ankündigung ist nicht mehr aktiv.");
        };
        if !is_valid_referral_url(&announcement.referral_url) {
            tracing::warn!(
                streamer = %announcement.streamer_login,
                "Twitch-Live-Klick mit ungueltiger referral_url uebersprungen"
            );
            return BridgeReply::ephemeral_text("⚠️ Diese Live-Ankündigung ist nicht mehr aktiv.");
        }

        // Klick tracken (best effort — der User bekommt seinen Link immer)
        let channel_id = if interaction.channel_id > 0 {
            interaction.channel_id
        } else {
            announcement.channel_id
        };
        let message_id = interaction.message_id.unwrap_or(announcement.message_id);
        if let Some(client) = self
            .client
            .as_ref()
            .filter(|_| channel_id > 0 && message_id > 0)
        {
            let idempotency_key = format!("twitch-live-click-{}", interaction.interaction_id);
            if let Err(err) = client
                .record_link_click(
                    &announcement,
                    interaction.user_id,
                    &interaction.author_name,
                    (interaction.guild_id > 0).then_some(interaction.guild_id),
                    channel_id,
                    message_id,
                    &idempotency_key,
                )
                .await
            {
                tracing::error!(%err, streamer = %announcement.streamer_login,
                    "Twitch-Live-Klick konnte nicht gespeichert werden");
            }
        }

        BridgeReply {
            content: Some(format!(
                "Hier ist dein Twitch-Link für **{}**.",
                announcement.streamer_login
            )),
            components: Some(json!([{ "type": 1, "components": [{
                "type": 2, "style": 5,
                "label": announcement.button_label,
                "url": announcement.referral_url,
            }]}])),
            ephemeral: true,
            ..BridgeReply::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpamUndo {
    LearnReview(i64),
    SafeReview(i64),
    Correct { pattern_id: i64, review_id: i64 },
}

impl SpamUndo {
    fn button(self, verdict_id: Option<i64>) -> Value {
        let (style, label, target) = match self {
            SpamUndo::LearnReview(review_id) => (
                4,
                SPAM_BUTTON_LABEL_UNDO,
                format!("learn-review:{review_id}"),
            ),
            SpamUndo::SafeReview(review_id) => (
                3,
                SPAM_BUTTON_LABEL_UNDO_SAFE,
                format!("safe-review:{review_id}"),
            ),
            SpamUndo::Correct {
                pattern_id,
                review_id,
            } => (
                3,
                SPAM_BUTTON_LABEL_UNDO_SAFE,
                format!("correct:spam:{pattern_id}:{review_id}"),
            ),
        };
        json!({
            "type": 2,
            "style": style,
            "label": label,
            "custom_id": match verdict_id {
                Some(verdict_id) => format!("{SPAM_LEARNING_PREFIX}{target}:{verdict_id}"),
                None => format!("{SPAM_LEARNING_PREFIX}{target}"),
            },
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletedSpamLearning {
    toward_spam: bool,
    button_label: &'static str,
    undo: Option<SpamUndo>,
    verdict_id: Option<i64>,
}

pub struct SpamLearningHandler {
    client: Option<Arc<dyn SpamLearningClient>>,
    card_editor: Arc<dyn CardEditor>,
    state: Arc<ActionGuardState<CardClickKey, CompletedSpamLearning>>,
}

impl SpamLearningHandler {
    pub fn new(
        client: Option<Arc<dyn SpamLearningClient>>,
        card_editor: Arc<dyn CardEditor>,
    ) -> Self {
        Self {
            client,
            card_editor,
            state: ActionGuardState::new(),
        }
    }
}

pub struct CrewBanHandler {
    client: Option<Arc<dyn CrewBanClient>>,
    card_editor: Arc<dyn CardEditor>,
    owner_id: Option<u64>,
    state: Arc<ActionGuardState<CardClickKey, ()>>,
}

impl CrewBanHandler {
    pub fn new(
        client: Option<Arc<dyn CrewBanClient>>,
        card_editor: Arc<dyn CardEditor>,
        owner_id: Option<u64>,
    ) -> Self {
        Self {
            client,
            card_editor,
            owner_id,
            state: ActionGuardState::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SpamLearningAction<'a> {
    Correct {
        table: &'a str,
        id: i64,
        review_id: Option<i64>,
    },
    Safe {
        pattern: &'a str,
    },
    Learn {
        pattern: &'a str,
    },
    SafeReview {
        review_id: i64,
    },
    LearnReview {
        review_id: i64,
    },
    Legacy,
}

impl SpamLearningAction<'_> {
    fn toward_spam(&self) -> bool {
        matches!(self, Self::Learn { .. } | Self::LearnReview { .. })
    }

    fn undo_after(&self, outcome: &SpamLearningApiOutcome) -> Option<SpamUndo> {
        match *self {
            Self::Correct { review_id, .. } => review_id.map(SpamUndo::LearnReview),
            Self::SafeReview { review_id } => Some(SpamUndo::LearnReview(review_id)),
            Self::LearnReview { review_id } => match *outcome {
                SpamLearningApiOutcome::Learned {
                    pattern_id: Some(pattern_id),
                } => Some(SpamUndo::Correct {
                    pattern_id,
                    review_id,
                }),
                SpamLearningApiOutcome::Lifted => Some(SpamUndo::SafeReview(review_id)),
                _ => None,
            },
            Self::Safe { .. } | Self::Learn { .. } | Self::Legacy => None,
        }
    }
}

fn parse_positive_id(raw: &str) -> Option<i64> {
    raw.parse().ok().filter(|id| *id > 0)
}

fn parse_spam_learning_custom_id(custom_id: &str) -> Option<SpamLearningAction<'_>> {
    let rest = custom_id.strip_prefix(SPAM_LEARNING_PREFIX)?;
    if let Some(rest) = rest.strip_prefix("correct:") {
        let (table, ids) = rest.split_once(':')?;
        if table != "spam" {
            return None;
        }
        let (id, review_id) = match ids.split_once(':') {
            Some((id, review_id)) => (id, Some(parse_positive_id(review_id)?)),
            None => (ids, None),
        };
        let id = parse_positive_id(id)?;
        return Some(SpamLearningAction::Correct {
            table,
            id,
            review_id,
        });
    }
    if let Some(review_id) = rest.strip_prefix("safe-review:") {
        let review_id = parse_positive_id(review_id)?;
        return Some(SpamLearningAction::SafeReview { review_id });
    }
    if let Some(review_id) = rest.strip_prefix("learn-review:") {
        let review_id = parse_positive_id(review_id)?;
        return Some(SpamLearningAction::LearnReview { review_id });
    }
    if let Some(pattern) = rest.strip_prefix("safe:") {
        return (pattern.trim().chars().count() >= 4)
            .then_some(SpamLearningAction::Safe { pattern });
    }
    if let Some(pattern) = rest.strip_prefix("learn:") {
        return (pattern.trim().chars().count() >= 4)
            .then_some(SpamLearningAction::Learn { pattern });
    }
    Some(SpamLearningAction::Legacy)
}

fn split_verdict_suffix(custom_id: &str) -> Option<(&str, Option<i64>)> {
    let Some(rest) = custom_id.strip_prefix(SPAM_LEARNING_PREFIX) else {
        return Some((custom_id, None));
    };
    let parts_without_suffix = match rest.split(':').next() {
        Some("learn-review" | "safe-review") => 2,
        Some("correct") => 4,
        _ => return Some((custom_id, None)),
    };
    if rest.split(':').count() != parts_without_suffix + 1 {
        return Some((custom_id, None));
    }
    let (base, verdict_id) = custom_id.rsplit_once(':')?;
    Some((base, Some(parse_positive_id(verdict_id)?)))
}

type CardClickKey = (Option<u64>, String);

fn card_click_key(interaction: &BridgeInteraction) -> CardClickKey {
    (interaction.message_id, interaction.custom_id.clone())
}

fn spam_card_key(interaction: &BridgeInteraction) -> CardClickKey {
    match interaction.message_id {
        Some(message_id) => (Some(message_id), String::new()),
        None => card_click_key(interaction),
    }
}

fn revoke_button(verdict_id: i64) -> Value {
    json!({
        "type": 2,
        "style": 4,
        "label": "Rückgängig",
        "custom_id": format!("{SCAM_REVOKE_PREFIX}{verdict_id}"),
    })
}

fn corrected_components(done: &CompletedSpamLearning) -> Value {
    let mut components = disabled_button_components(2, done.button_label, "spam-learning:done");
    if let Some(buttons) = components[0]["components"].as_array_mut() {
        if let Some(undo) = done.undo {
            buttons.push(undo.button(done.verdict_id));
        }
        if let Some(verdict_id) = done.verdict_id {
            buttons.insert(0, revoke_button(verdict_id));
        }
    }
    components
}

fn parse_crew_ban_custom_id(custom_id: &str) -> Option<(&str, &str)> {
    let (chatter_id, login) = custom_id.strip_prefix(CREW_BAN_PREFIX)?.split_once(':')?;
    (!chatter_id.trim().is_empty() && !login.trim().is_empty()).then_some((chatter_id, login))
}

fn completed_crew_ban_components(custom_id: &str) -> Value {
    disabled_button_components(4, CREW_BAN_BUTTON_LABEL_DONE, custom_id)
}

#[async_trait::async_trait]
impl InteractionHandler for SpamLearningHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if !interaction.author_can_manage_messages && !interaction.author_can_manage_guild {
            tracing::warn!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "denied",
                "Spam-Learning-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_SPAM_DENIED);
        }

        let parsed = split_verdict_suffix(&interaction.custom_id).and_then(|(base, verdict_id)| {
            Some((parse_spam_learning_custom_id(base)?, verdict_id))
        });
        let Some((action, verdict_id)) = parsed else {
            tracing::warn!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "invalid_custom_id",
                "Spam-Learning-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_SPAM_INVALID_BUTTON);
        };

        if action == SpamLearningAction::Legacy {
            tracing::info!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "legacy",
                "Spam-Learning-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_SPAM_LEGACY);
        }

        let Some(client) = &self.client else {
            tracing::error!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "not_configured",
                "Spam-Learning-Klick ohne Twitch-API-Client"
            );
            return BridgeReply::ephemeral_text(MSG_NOT_CONFIGURED);
        };

        let action_key = spam_card_key(&interaction);
        let Some((mut claim_guard, previous)) =
            self.state.try_claim_over_completed(action_key.clone())
        else {
            tracing::info!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                message_id = interaction.message_id,
                result = "already_in_flight",
                "Spam-Learning-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_SPAM_IN_FLIGHT);
        };
        let toward_spam = action.toward_spam();
        if let Some(done) = previous.filter(|done| done.value.toward_spam == toward_spam) {
            if done.needs_card_update(interaction.message_id)
                && disable_card_components(
                    &*self.card_editor,
                    &interaction,
                    corrected_components(&done.value),
                    "spam_learning",
                )
                .await
            {
                self.state
                    .mark_card_updated(&action_key, interaction.message_id);
            }
            tracing::info!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                message_id = interaction.message_id,
                result = "already_completed",
                "Spam-Learning-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_SPAM_ALREADY_DONE);
        }

        let outcome = match action {
            SpamLearningAction::Correct {
                table,
                id,
                review_id,
            } => client.correct_spam_pattern(table, id, review_id).await,
            SpamLearningAction::Safe { pattern } => {
                client
                    .record_safe_spam_feedback(pattern, SPAM_SAFE_REASON)
                    .await
            }
            SpamLearningAction::SafeReview { review_id } => {
                client
                    .record_safe_spam_review(review_id, SPAM_SAFE_REASON)
                    .await
            }
            SpamLearningAction::Learn { pattern } => {
                client.learn_spam_pattern(pattern, SPAM_LEARN_REASON).await
            }
            SpamLearningAction::LearnReview { review_id } => {
                client.learn_spam_review(review_id, SPAM_LEARN_REASON).await
            }
            SpamLearningAction::Legacy => return BridgeReply::ephemeral_text(MSG_SPAM_LEGACY),
        };

        let (button_label, done_text) = match outcome {
            SpamLearningApiOutcome::Lifted => (SPAM_BUTTON_LABEL_LIFTED, MSG_SPAM_LIFTED),
            SpamLearningApiOutcome::PatternKept => (SPAM_BUTTON_LABEL_SAFE, MSG_SPAM_PATTERN_KEPT),
            _ if toward_spam => (SPAM_BUTTON_LABEL_SPAM, MSG_SPAM_DONE_SPAM),
            _ => (SPAM_BUTTON_LABEL_SAFE, MSG_SPAM_DONE_SAFE),
        };
        let undo = action.undo_after(&outcome);

        match outcome {
            SpamLearningApiOutcome::Done
            | SpamLearningApiOutcome::Learned { .. }
            | SpamLearningApiOutcome::PatternKept
            | SpamLearningApiOutcome::Lifted => {
                let done = CompletedSpamLearning {
                    toward_spam,
                    button_label,
                    undo,
                    verdict_id,
                };
                let card_updated = disable_card_components(
                    &*self.card_editor,
                    &interaction,
                    corrected_components(&done),
                    "spam_learning",
                )
                .await;
                claim_guard.mark_completed(done);
                let mut text = done_text.to_string();
                if card_updated {
                    self.state
                        .mark_card_updated(&action_key, interaction.message_id);
                } else {
                    text.push('\n');
                    text.push_str(MSG_CARD_UPDATE_FAILED);
                }
                tracing::info!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    card_updated,
                    result = "done",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(text)
            }
            SpamLearningApiOutcome::AlreadyRemoved => {
                tracing::info!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    result = "already_removed",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_SPAM_ALREADY_REMOVED)
            }
            SpamLearningApiOutcome::Refused {
                reason: SpamLearningRefusal::PatternTooGeneric,
            } => {
                tracing::info!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    result = "refused_too_generic",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_SPAM_TOO_GENERIC)
            }
            SpamLearningApiOutcome::Refused {
                reason: SpamLearningRefusal::SafeFeedbackNotRecorded,
            } => {
                tracing::warn!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    result = "refused_not_recorded",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_SPAM_SAFE_NOT_RECORDED)
            }
            SpamLearningApiOutcome::Unauthorized => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    result = "unauthorized",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_UNAUTHORIZED)
            }
            SpamLearningApiOutcome::Rejected { status, detail } => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    status,
                    %detail,
                    result = "rejected",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_SPAM_REJECTED)
            }
            SpamLearningApiOutcome::Unknown { detail } => {
                self.state.forget_completed(&action_key);
                tracing::error!(
                    actor_id = interaction.user_id,
                    custom_id = %interaction.custom_id,
                    message_id = interaction.message_id,
                    %detail,
                    result = "unknown",
                    "Spam-Learning-Klick"
                );
                BridgeReply::ephemeral_text(MSG_SPAM_UNKNOWN)
            }
        }
    }
}

#[async_trait::async_trait]
impl InteractionHandler for CrewBanHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let target = parse_crew_ban_custom_id(&interaction.custom_id);
        let (chatter_id, login) = target.unwrap_or(("", ""));
        let is_owner = self
            .owner_id
            .filter(|owner_id| *owner_id > 0)
            .is_some_and(|owner_id| owner_id == interaction.user_id);
        if !is_owner {
            tracing::warn!(
                actor_id = interaction.user_id,
                actor = %interaction.author_name,
                chatter_id,
                login,
                result = "denied",
                "Crew-Radar-Ban-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_CREW_BAN_DENIED);
        }
        let Some((chatter_id, login)) = target else {
            tracing::error!(
                actor_id = interaction.user_id,
                actor = %interaction.author_name,
                custom_id = %interaction.custom_id,
                result = "invalid_custom_id",
                "Crew-Radar-Ban-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_CREW_BAN_INVALID_BUTTON);
        };

        let Some(client) = &self.client else {
            tracing::error!(
                actor_id = interaction.user_id,
                actor = %interaction.author_name,
                chatter_id,
                login,
                result = "not_configured",
                "Crew-Radar-Ban-Klick ohne Twitch-API-Client"
            );
            return BridgeReply::ephemeral_text(MSG_NOT_CONFIGURED);
        };

        let action_key = card_click_key(&interaction);
        let mut claim_guard = match self.state.try_claim(action_key.clone()) {
            ActionClaim::Acquired(guard) => guard,
            ActionClaim::AlreadyInFlight => {
                tracing::info!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    result = "already_in_flight",
                    "Crew-Radar-Ban-Klick"
                );
                return BridgeReply::ephemeral_text(MSG_CREW_BAN_IN_FLIGHT);
            }
            ActionClaim::AlreadyCompleted(done) => {
                if done.needs_card_update(interaction.message_id)
                    && disable_card_components(
                        &*self.card_editor,
                        &interaction,
                        completed_crew_ban_components(&interaction.custom_id),
                        "crew_ban",
                    )
                    .await
                {
                    self.state
                        .mark_card_updated(&action_key, interaction.message_id);
                }
                tracing::info!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    result = "already_completed",
                    "Crew-Radar-Ban-Klick"
                );
                return BridgeReply::ephemeral_text(MSG_CREW_BAN_ALREADY_DONE);
            }
        };

        match client
            .add_global_ban(login, chatter_id, CREW_BAN_REASON)
            .await
        {
            CrewBanApiOutcome::Banned => {
                claim_guard.mark_completed(());
                let card_updated = disable_card_components(
                    &*self.card_editor,
                    &interaction,
                    completed_crew_ban_components(&interaction.custom_id),
                    "crew_ban",
                )
                .await;
                let safe_login = sanitize_code_span(login);
                let mut text = if safe_login.is_empty() {
                    "Der Account wurde auf die globale Banliste gesetzt.".to_string()
                } else {
                    format!("Der Account `{safe_login}` wurde auf die globale Banliste gesetzt.")
                };
                if card_updated {
                    self.state
                        .mark_card_updated(&action_key, interaction.message_id);
                } else {
                    text.push('\n');
                    text.push_str(MSG_CARD_UPDATE_FAILED);
                }
                tracing::info!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    card_updated,
                    result = "success",
                    "Crew-Radar-Ban-Klick"
                );
                BridgeReply::ephemeral_text(text)
            }
            CrewBanApiOutcome::Unauthorized => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    result = "unauthorized",
                    "Crew-Radar-Ban-Klick"
                );
                BridgeReply::ephemeral_text(MSG_UNAUTHORIZED)
            }
            CrewBanApiOutcome::Rejected { status, detail } => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    status,
                    %detail,
                    result = "rejected",
                    "Crew-Radar-Ban-Klick"
                );
                BridgeReply::ephemeral_text(MSG_CREW_BAN_REJECTED)
            }
            CrewBanApiOutcome::Unknown { detail } => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    actor = %interaction.author_name,
                    chatter_id,
                    login,
                    %detail,
                    result = "unknown",
                    "Crew-Radar-Ban-Klick"
                );
                BridgeReply::ephemeral_text(MSG_CREW_BAN_UNKNOWN)
            }
        }
    }
}

pub fn register(
    router: &mut InteractionRouter,
    client: Option<Arc<TwitchApiClient>>,
    registry: Arc<TrackingRegistry>,
) {
    router.on_prefix(
        TRACKING_PREFIX,
        Arc::new(TrackingClickHandler { client, registry }),
    );
}

pub fn register_spam_learning(
    router: &mut InteractionRouter,
    client: Option<Arc<TwitchApiClient>>,
    adapter: Arc<DiscordAdapter>,
) {
    let client: Option<Arc<dyn SpamLearningClient>> =
        client.map(|inner| inner as Arc<dyn SpamLearningClient>);
    let card_editor: Arc<dyn CardEditor> = adapter;
    router.on_prefix(
        SPAM_LEARNING_PREFIX,
        Arc::new(SpamLearningHandler::new(client, card_editor)),
    );
}

pub fn register_crew_ban(
    router: &mut InteractionRouter,
    client: Option<Arc<TwitchApiClient>>,
    adapter: Arc<DiscordAdapter>,
    owner_id: Option<u64>,
) {
    let client: Option<Arc<dyn CrewBanClient>> =
        client.map(|inner| inner as Arc<dyn CrewBanClient>);
    let card_editor: Arc<dyn CardEditor> = adapter;
    router.on_prefix(
        CREW_BAN_PREFIX,
        Arc::new(CrewBanHandler::new(client, card_editor, owner_id)),
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn typed_toml_host_reaches_actual_twitch_constructor() {
        for host in ["127.0.0.1", "::1"] {
            let config = dl_core::bot_config::BotConfig::parse(&format!(
                "schema_version=1\n[runtime.bridges]\ntwitch_host='{host}'\n"
            ))
            .expect("Loopback-Konfiguration");
            let client = super::TwitchApiClient::from_env(|key| {
                if key == "TWITCH_INTERNAL_API_TOKEN" {
                    Some("synthetic-test-token".into())
                } else {
                    config.runtime_value(key)
                }
            });
            assert!(client.is_some(), "gültiger Host {host}");
        }
        assert!(dl_core::bot_config::BotConfig::parse(
            "schema_version=1\n[runtime.bridges]\ntwitch_host='192.0.2.1'\n"
        )
        .is_err());
    }

    use super::*;
    use std::collections::VecDeque;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use tokio::sync::Notify;

    #[derive(Default)]
    struct RecordingEditor {
        edits: Mutex<Vec<(u64, u64, Value)>>,
        fail: Mutex<bool>,
    }

    impl RecordingEditor {
        fn set_fail(&self, fail: bool) {
            *self.fail.lock().expect("lock") = fail;
        }

        fn edits(&self) -> Vec<(u64, u64, Value)> {
            self.edits.lock().expect("lock").clone()
        }
    }

    #[async_trait::async_trait]
    impl CardEditor for RecordingEditor {
        async fn update_components(
            &self,
            channel_id: u64,
            message_id: u64,
            components: Value,
        ) -> Result<(), String> {
            if *self.fail.lock().expect("lock") {
                return Err("discord edit failed".to_string());
            }
            self.edits
                .lock()
                .expect("lock")
                .push((channel_id, message_id, components));
            Ok(())
        }
    }

    struct BlockingSpamClient {
        calls: AtomicUsize,
        entered: Notify,
        release: Notify,
    }

    impl BlockingSpamClient {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                entered: Notify::new(),
                release: Notify::new(),
            })
        }
    }

    #[async_trait::async_trait]
    impl SpamLearningClient for BlockingSpamClient {
        async fn learn_spam_pattern(
            &self,
            _pattern: &str,
            _reason: &str,
        ) -> SpamLearningApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            SpamLearningApiOutcome::Done
        }

        async fn record_safe_spam_feedback(
            &self,
            _pattern: &str,
            _reason: &str,
        ) -> SpamLearningApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            SpamLearningApiOutcome::Done
        }

        async fn correct_spam_pattern(
            &self,
            _table: &str,
            _id: i64,
            _review_id: Option<i64>,
        ) -> SpamLearningApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            SpamLearningApiOutcome::Done
        }

        async fn learn_spam_review(
            &self,
            _review_id: i64,
            _reason: &str,
        ) -> SpamLearningApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            SpamLearningApiOutcome::Done
        }

        async fn record_safe_spam_review(
            &self,
            _review_id: i64,
            _reason: &str,
        ) -> SpamLearningApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            SpamLearningApiOutcome::Done
        }
    }

    struct BlockingCrewBanClient {
        calls: AtomicUsize,
        entered: Notify,
        release: Notify,
    }

    impl BlockingCrewBanClient {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                entered: Notify::new(),
                release: Notify::new(),
            })
        }
    }

    #[async_trait::async_trait]
    impl CrewBanClient for BlockingCrewBanClient {
        async fn add_global_ban(
            &self,
            _login: &str,
            _chatter_id: &str,
            _reason: &str,
        ) -> CrewBanApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            CrewBanApiOutcome::Banned
        }
    }

    fn spam_mod_click(custom_id: &str) -> BridgeInteraction {
        BridgeInteraction {
            custom_id: custom_id.to_string(),
            user_id: 99,
            channel_id: 500,
            message_id: Some(700),
            author_can_manage_messages: true,
            ..BridgeInteraction::default()
        }
    }

    fn crew_owner_click(custom_id: &str) -> BridgeInteraction {
        BridgeInteraction {
            custom_id: custom_id.to_string(),
            user_id: 42,
            author_name: "nani".to_string(),
            channel_id: 500,
            message_id: Some(700),
            ..BridgeInteraction::default()
        }
    }

    async fn mock_raw_post_server(
        path: &'static str,
        status: axum::http::StatusCode,
        body: String,
        delay: Duration,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, String)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = received.clone();
        let app = axum::Router::new().route(
            path,
            axum::routing::post(move |headers: axum::http::HeaderMap, raw: String| {
                let rec = rec.clone();
                let body = body.clone();
                async move {
                    let token = headers
                        .get("X-Internal-Token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    rec.lock().expect("lock").push((token, raw));
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    (status, body)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), received, handle)
    }

    async fn mock_twitch_bot(
        announcements: Value,
        click_response: Value,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, Value)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_get = received.clone();
        let rec_post = received.clone();
        let app = axum::Router::new()
            .route(
                "/internal/twitch/v1/live/active-announcements",
                axum::routing::get(move || {
                    let announcements = announcements.clone();
                    let received = rec_get.clone();
                    async move {
                        received
                            .lock()
                            .expect("lock")
                            .push(("GET".into(), Value::Null));
                        axum::Json(announcements)
                    }
                }),
            )
            .route(
                "/internal/twitch/v1/live/link-click",
                axum::routing::post(
                    move |headers: axum::http::HeaderMap, body: axum::Json<Value>| {
                        let received = rec_post.clone();
                        let click_response = click_response.clone();
                        async move {
                            let idem = headers
                                .get("Idempotency-Key")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string();
                            received
                                .lock()
                                .expect("lock")
                                .push((format!("POST:{idem}"), body.0));
                            axum::Json(click_response)
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), received, handle)
    }

    /// Mock des Twitch-Bots: /spam-learning, /spam-learning/safe und
    /// /spam-learning/correct.
    /// `correct_status` steuert die Antwort des correct-Endpoints (200/404).
    async fn mock_spam_learning_bot(
        learned: bool,
        correct_status: u16,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, Value)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_learn = received.clone();
        let rec_safe = received.clone();
        let rec_correct = received.clone();
        let app = axum::Router::new()
            .route(
                "/internal/twitch/v1/spam-learning",
                axum::routing::post(move |body: axum::Json<Value>| {
                    let received = rec_learn.clone();
                    async move {
                        received
                            .lock()
                            .expect("lock")
                            .push(("learn".into(), body.0));
                        axum::Json(json!({"ok": true, "learned": learned}))
                    }
                }),
            )
            .route(
                "/internal/twitch/v1/spam-learning/safe",
                axum::routing::post(move |body: axum::Json<Value>| {
                    let received = rec_safe.clone();
                    async move {
                        received.lock().expect("lock").push(("safe".into(), body.0));
                        axum::Json(json!({"ok": true, "recorded": true}))
                    }
                }),
            )
            .route(
                "/internal/twitch/v1/spam-learning/correct",
                axum::routing::post(move |body: axum::Json<Value>| {
                    let received = rec_correct.clone();
                    async move {
                        received
                            .lock()
                            .expect("lock")
                            .push(("correct".into(), body.0));
                        let status = axum::http::StatusCode::from_u16(correct_status)
                            .unwrap_or(axum::http::StatusCode::OK);
                        (
                            status,
                            axum::Json(json!({
                                "ok": correct_status == 200,
                                "deleted": correct_status == 200,
                                "pattern": "eballo.com",
                            })),
                        )
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), received, handle)
    }

    async fn mock_global_ban_bot(
        response_status: u16,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, Value)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec_add = received.clone();
        let app = axum::Router::new().route(
            "/internal/twitch/v1/globalban/add",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, body: axum::Json<Value>| {
                    let received = rec_add.clone();
                    async move {
                        let token = headers
                            .get("X-Internal-Token")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        received.lock().expect("lock").push((token, body.0));
                        let status = axum::http::StatusCode::from_u16(response_status)
                            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
                        (status, axum::Json(json!({"ok": status.is_success()})))
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), received, handle)
    }

    fn announcement_json() -> Value {
        json!([{
            "streamer_login": "DragSkope",
            "message_id": "555",
            "tracking_token": "tok123",
            "referral_url": "https://twitch.tv/dragskope?ref=x",
            "button_label": "",
            "channel_id": "777",
        }])
    }

    #[test]
    fn custom_id_wie_python() {
        assert_eq!(
            build_custom_id("DragSkope", "tok123"),
            "twitch-live:dragskope:tok123"
        );
        // Sonderzeichen raus, Kürzung, Fallbacks
        assert_eq!(build_custom_id("", ""), "twitch-live:stream:track");
        assert_eq!(
            build_custom_id("abc-def_ghi", &"x".repeat(40)),
            format!("twitch-live:abcdefghi:{}", "x".repeat(32))
        );
    }

    #[test]
    fn spam_learning_custom_id_validierung() {
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:correct:spam:123"),
            Some(SpamLearningAction::Correct {
                table: "spam",
                id: 123,
                review_id: None
            })
        );
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:correct:spam:123:456"),
            Some(SpamLearningAction::Correct {
                table: "spam",
                id: 123,
                review_id: Some(456)
            })
        );
        for broken in [
            "123:",
            "123:0",
            "123:-1",
            "123:abc",
            "123:456:7",
            ":456",
            "0:456",
        ] {
            assert!(
                parse_spam_learning_custom_id(&format!("spam-learning:correct:spam:{broken}"))
                    .is_none(),
                "{broken}"
            );
        }
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:learn:eballo.com kaufen"),
            Some(SpamLearningAction::Learn {
                pattern: "eballo.com kaufen"
            })
        );
        // Muster mit Doppelpunkten bleiben intakt (kein weiteres Splitting).
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:learn:https://eballo.com"),
            Some(SpamLearningAction::Learn {
                pattern: "https://eballo.com"
            })
        );
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:safe:aha, so sammelt man viewer"),
            Some(SpamLearningAction::Safe {
                pattern: "aha, so sammelt man viewer"
            })
        );
        // Kaputte IDs / fremde Tabellen / zu kurze Muster → None
        assert!(parse_spam_learning_custom_id("spam-learning:correct:spam:abc").is_none());
        assert!(parse_spam_learning_custom_id("spam-learning:correct:spam:0").is_none());
        assert!(parse_spam_learning_custom_id("spam-learning:correct:spam:-5").is_none());
        assert!(parse_spam_learning_custom_id("spam-learning:correct:safe:12").is_none());
        assert!(parse_spam_learning_custom_id("spam-learning:safe:ab").is_none());
        assert!(parse_spam_learning_custom_id("spam-learning:learn:ab").is_none());
        // Alte v1-Buttons → Legacy (freundliche Antwort statt Crash)
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:spam:abc"),
            Some(SpamLearningAction::Legacy)
        );
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:done-spam:abc"),
            Some(SpamLearningAction::Legacy)
        );
    }

    #[test]
    fn internal_api_base_url_wird_wie_python_gehaertet() {
        assert_eq!(
            normalize_internal_api_base_url("127.0.0.1:8776/internal/twitch/v1", false)
                .expect("normalized"),
            "http://127.0.0.1:8776"
        );
        assert!(normalize_internal_api_base_url("https://u:p@127.0.0.1:8776", false).is_err());
        assert!(normalize_internal_api_base_url("https://example.com", false).is_err());
        assert_eq!(
            normalize_internal_api_base_url("https://example.com/internal/twitch/v1", true)
                .expect("override"),
            "https://example.com"
        );
    }

    #[tokio::test]
    async fn active_announcements_ueberspringt_defekte_referral_urls() {
        let (url, _received, server) = mock_twitch_bot(
            json!([
                {
                    "streamer_login": "bad",
                    "message_id": "1",
                    "tracking_token": "bad",
                    "referral_url": "javascript:alert(1)",
                    "channel_id": "7"
                },
                {
                    "streamer_login": "good",
                    "message_id": "2",
                    "tracking_token": "good",
                    "referral_url": "https://twitch.tv/good",
                    "channel_id": "7"
                }
            ]),
            json!({"ok": true}),
        )
        .await;
        let client = TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let restored = client.active_announcements().await.expect("announcements");

        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].streamer_login, "good");
        server.abort();
    }

    #[tokio::test]
    async fn klick_trackt_und_liefert_referral_link() {
        let (url, received, server) =
            mock_twitch_bot(announcement_json(), json!({"ok": true})).await;
        let client = TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let registry = TrackingRegistry::new();
        registry
            .replace_all(client.active_announcements().await.expect("announcements"))
            .await;

        let handler = TrackingClickHandler {
            client: Some(client),
            registry,
        };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "twitch-live:dragskope:tok123".to_string(),
                interaction_id: 999,
                user_id: 42,
                author_name: "tester".to_string(),
                guild_id: 1,
                channel_id: 777,
                message_id: Some(555),
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.content.expect("text").contains("dragskope"));
        assert!(reply.ephemeral);
        let components = reply.components.expect("components");
        assert_eq!(
            components[0]["components"][0]["url"],
            "https://twitch.tv/dragskope?ref=x"
        );
        // Default-Label, weil button_label leer war
        assert_eq!(
            components[0]["components"][0]["label"],
            DEFAULT_BUTTON_LABEL
        );

        let sent = received.lock().expect("lock");
        let click = sent
            .iter()
            .find(|(m, _)| m.starts_with("POST:"))
            .expect("click request");
        assert_eq!(click.0, "POST:twitch-live-click-999");
        assert_eq!(click.1["streamer_login"], "dragskope");
        assert_eq!(click.1["discord_user_id"], "42");
        assert_eq!(click.1["message_id"], "555");
        server.abort();
    }

    #[tokio::test]
    async fn korrektur_klick_loescht_muster_und_deaktiviert_button() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());

        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click("spam-learning:correct:spam:123"))
            .await;

        assert!(reply.ephemeral);
        assert!(!reply.update_message);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DONE_SAFE));
        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].0, 500);
        assert_eq!(edits[0].1, 700);
        let button = &edits[0].2[0]["components"][0];
        assert_eq!(button["label"], SPAM_BUTTON_LABEL_SAFE);
        assert_eq!(button["custom_id"], "spam-learning:done");
        assert_eq!(button["disabled"], true);
        let sent = received.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "correct");
        assert_eq!(sent[0].1["table"], "spam");
        assert_eq!(sent[0].1["id"], 123);
        assert!(sent[0].1.get("review_id").is_none());
        server.abort();
    }

    async fn click_correct_against(
        custom_id: &str,
        status: axum::http::StatusCode,
        body: Value,
    ) -> (Option<String>, usize, Vec<Value>) {
        let (url, received, server) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning/correct",
            status,
            body.to_string(),
            Duration::ZERO,
        )
        .await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler.handle(spam_mod_click(custom_id)).await;
        let sent = received
            .lock()
            .expect("lock")
            .iter()
            .map(|(_, raw)| serde_json::from_str(raw).expect("json"))
            .collect();
        server.abort();
        (reply.content, editor.edits().len(), sent)
    }

    #[tokio::test]
    async fn korrektur_klick_wertet_recorded_und_deleted_aus() {
        for (body, message, edits) in [
            (
                json!({"ok": true, "deleted": false, "recorded": true}),
                MSG_SPAM_PATTERN_KEPT,
                1,
            ),
            (json!({"ok": true, "deleted": true}), MSG_SPAM_DONE_SAFE, 1),
            (
                json!({"ok": true, "deleted": true, "recorded": false}),
                MSG_SPAM_DONE_SAFE,
                1,
            ),
            (
                json!({"ok": true, "deleted": false}),
                MSG_SPAM_ALREADY_REMOVED,
                0,
            ),
        ] {
            let (content, edited, sent) = click_correct_against(
                "spam-learning:correct:spam:123:456",
                axum::http::StatusCode::OK,
                body.clone(),
            )
            .await;
            assert_eq!(content.as_deref(), Some(message), "{body}");
            assert_eq!(edited, edits, "{body}");
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0]["id"], 123);
            assert_eq!(sent[0]["review_id"], 456);
        }
    }

    #[tokio::test]
    async fn korrektur_klick_mit_unbekannter_review_id_meldet_ablehnung() {
        for status in [
            axum::http::StatusCode::NOT_FOUND,
            axum::http::StatusCode::BAD_REQUEST,
        ] {
            let (content, edited, _) = click_correct_against(
                "spam-learning:correct:spam:123:456",
                status,
                json!({"ok": false}),
            )
            .await;
            assert_eq!(content.as_deref(), Some(MSG_SPAM_REJECTED), "{status}");
            assert_eq!(edited, 0);
        }
    }

    #[test]
    fn verdict_suffix_wird_nur_an_review_und_correct_ids_gelesen() {
        for (custom_id, base, verdict_id) in [
            ("learn-review:456:7", "learn-review:456", Some(7)),
            ("safe-review:456:7", "safe-review:456", Some(7)),
            ("correct:spam:1:456:7", "correct:spam:1:456", Some(7)),
            ("learn-review:456", "learn-review:456", None),
            ("correct:spam:1:456", "correct:spam:1:456", None),
            ("learn:ab:cd:ef", "learn:ab:cd:ef", None),
        ] {
            let full = format!("spam-learning:{custom_id}");
            let base = format!("spam-learning:{base}");
            assert_eq!(
                split_verdict_suffix(&full),
                Some((base.as_str(), verdict_id))
            );
        }
        for broken in ["0", "-1", "abc", ""] {
            let custom_id = format!("spam-learning:learn-review:456:{broken}");
            assert_eq!(split_verdict_suffix(&custom_id), None, "{custom_id}");
        }
    }

    #[tokio::test]
    async fn lern_und_ruecknahme_klick_behalten_rueckgaengig() {
        let client = ScriptedSpamClient::new([
            SpamLearningApiOutcome::Learned {
                pattern_id: Some(123),
            },
            SpamLearningApiOutcome::Done,
        ]);
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());

        handler
            .handle(spam_mod_click("spam-learning:learn-review:456:1738"))
            .await;
        let first = editor.edits()[0].2.clone();
        assert_eq!(first[0]["components"][0]["custom_id"], "scam-revoke:1738");
        assert_eq!(first[0]["components"][1]["custom_id"], "spam-learning:done");
        let follow_up = first[0]["components"][2]["custom_id"]
            .as_str()
            .expect("follow-up")
            .to_string();
        assert_eq!(follow_up, "spam-learning:correct:spam:123:456:1738");

        handler.handle(spam_mod_click(&follow_up)).await;
        let second = editor.edits()[1].2.clone();
        assert_eq!(second[0]["components"][0]["custom_id"], "scam-revoke:1738");
        assert_eq!(
            second[0]["components"][2]["custom_id"],
            "spam-learning:learn-review:456:1738"
        );
    }

    #[test]
    fn review_custom_ids_nehmen_nur_positive_ids() {
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:safe-review:456"),
            Some(SpamLearningAction::SafeReview { review_id: 456 })
        );
        assert_eq!(
            parse_spam_learning_custom_id("spam-learning:learn-review:456"),
            Some(SpamLearningAction::LearnReview { review_id: 456 })
        );
        for prefix in ["safe-review", "learn-review"] {
            for broken in ["", "0", "-1", "abc", "456:7"] {
                let custom_id = format!("spam-learning:{prefix}:{broken}");
                assert!(
                    parse_spam_learning_custom_id(&custom_id).is_none(),
                    "{custom_id}"
                );
            }
        }
    }

    fn undo_row(review_id: i64) -> Value {
        json!([{
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 2,
                    "label": SPAM_BUTTON_LABEL_SAFE,
                    "custom_id": "spam-learning:done",
                    "disabled": true,
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": SPAM_BUTTON_LABEL_UNDO,
                    "custom_id": format!("spam-learning:learn-review:{review_id}"),
                },
            ],
        }])
    }

    #[tokio::test]
    async fn harmlos_klick_mit_review_id_laesst_sich_zuruecknehmen() {
        for (custom_id, path) in [
            (
                "spam-learning:correct:spam:123:456",
                "/internal/twitch/v1/spam-learning/correct",
            ),
            (
                "spam-learning:safe-review:456",
                "/internal/twitch/v1/spam-learning/safe",
            ),
        ] {
            let (url, _received, server) = mock_raw_post_server(
                path,
                axum::http::StatusCode::OK,
                json!({"ok": true, "recorded": true}).to_string(),
                Duration::ZERO,
            )
            .await;
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let editor = Arc::new(RecordingEditor::default());
            let handler = SpamLearningHandler::new(Some(client), editor.clone());

            editor.set_fail(true);
            handler.handle(spam_mod_click(custom_id)).await;
            editor.set_fail(false);
            let repeated = handler.handle(spam_mod_click(custom_id)).await;

            assert_eq!(repeated.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
            let edits = editor.edits();
            assert_eq!(edits.len(), 1, "{custom_id}");
            assert_eq!(edits[0].2, undo_row(456), "{custom_id}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn harmlos_dann_zuruecknehmen_endet_im_spam_zustand() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());

        handler
            .handle(spam_mod_click("spam-learning:correct:spam:123:456"))
            .await;
        handler
            .handle(spam_mod_click("spam-learning:learn-review:456"))
            .await;
        let repeated = handler
            .handle(spam_mod_click("spam-learning:learn-review:456"))
            .await;

        assert_eq!(repeated.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
        let calls: Vec<String> = received
            .lock()
            .expect("lock")
            .iter()
            .map(|(kind, _)| kind.clone())
            .collect();
        assert_eq!(calls, ["correct", "learn"]);
        let edits = editor.edits();
        assert_eq!(edits.len(), 2);
        assert_eq!(
            edits[1].2,
            disabled_button_components(2, SPAM_BUTTON_LABEL_SPAM, "spam-learning:done")
        );
        server.abort();
    }

    fn harmless_undo_row(custom_id: &str) -> Value {
        json!([{
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 2,
                    "label": SPAM_BUTTON_LABEL_SPAM,
                    "custom_id": "spam-learning:done",
                    "disabled": true,
                },
                {
                    "type": 2,
                    "style": 3,
                    "label": SPAM_BUTTON_LABEL_UNDO_SAFE,
                    "custom_id": custom_id,
                },
            ],
        }])
    }

    struct ScriptedSpamClient {
        outcomes: Mutex<VecDeque<SpamLearningApiOutcome>>,
        calls: Mutex<Vec<&'static str>>,
    }

    impl ScriptedSpamClient {
        fn new(outcomes: impl IntoIterator<Item = SpamLearningApiOutcome>) -> Arc<Self> {
            Arc::new(Self {
                outcomes: Mutex::new(outcomes.into_iter().collect()),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn next(&self, call: &'static str) -> SpamLearningApiOutcome {
            self.calls.lock().expect("lock").push(call);
            self.outcomes
                .lock()
                .expect("lock")
                .pop_front()
                .expect("scripted outcome")
        }

        fn calls(&self) -> Vec<&'static str> {
            self.calls.lock().expect("lock").clone()
        }
    }

    #[async_trait::async_trait]
    impl SpamLearningClient for ScriptedSpamClient {
        async fn learn_spam_pattern(&self, _: &str, _: &str) -> SpamLearningApiOutcome {
            self.next("learn")
        }

        async fn record_safe_spam_feedback(&self, _: &str, _: &str) -> SpamLearningApiOutcome {
            self.next("safe")
        }

        async fn learn_spam_review(&self, _: i64, _: &str) -> SpamLearningApiOutcome {
            self.next("learn-review")
        }

        async fn record_safe_spam_review(&self, _: i64, _: &str) -> SpamLearningApiOutcome {
            self.next("safe-review")
        }

        async fn correct_spam_pattern(
            &self,
            _: &str,
            _: i64,
            _: Option<i64>,
        ) -> SpamLearningApiOutcome {
            self.next("correct")
        }
    }

    #[tokio::test]
    async fn richtungswechsel_wird_jedes_mal_gesendet_und_doppelklick_nicht() {
        let learned = SpamLearningApiOutcome::Learned {
            pattern_id: Some(123),
        };
        let client = ScriptedSpamClient::new([
            learned.clone(),
            SpamLearningApiOutcome::Done,
            learned,
            SpamLearningApiOutcome::Done,
        ]);
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client.clone()), editor.clone());
        let spam = "spam-learning:learn-review:456";
        let safe = "spam-learning:correct:spam:123:456";

        for custom_id in [spam, safe, spam, safe] {
            handler.handle(spam_mod_click(custom_id)).await;
            let repeated = handler.handle(spam_mod_click(custom_id)).await;
            assert_eq!(repeated.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
        }

        assert_eq!(
            client.calls(),
            ["learn-review", "correct", "learn-review", "correct"]
        );
        let cards: Vec<Value> = editor.edits().into_iter().map(|edit| edit.2).collect();
        assert_eq!(
            cards,
            [
                harmless_undo_row(safe),
                undo_row(456),
                harmless_undo_row(safe),
                undo_row(456),
            ]
        );
    }

    #[tokio::test]
    async fn unklarer_ausgang_sperrt_die_vorige_richtung_nicht() {
        let client = ScriptedSpamClient::new([
            SpamLearningApiOutcome::Done,
            SpamLearningApiOutcome::Unknown {
                detail: "timeout".to_string(),
            },
            SpamLearningApiOutcome::Done,
        ]);
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client.clone()), editor);

        for custom_id in [
            "spam-learning:safe-review:456",
            "spam-learning:learn-review:456",
            "spam-learning:safe-review:456",
        ] {
            handler.handle(spam_mod_click(custom_id)).await;
        }

        assert_eq!(
            client.calls(),
            ["safe-review", "learn-review", "safe-review"]
        );
    }

    #[tokio::test]
    async fn abgelehnte_gegenrichtung_laesst_den_vorigen_stand_gelten() {
        let client = ScriptedSpamClient::new([
            SpamLearningApiOutcome::Done,
            SpamLearningApiOutcome::Refused {
                reason: SpamLearningRefusal::PatternTooGeneric,
            },
        ]);
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client.clone()), editor);

        handler
            .handle(spam_mod_click("spam-learning:safe-review:456"))
            .await;
        handler
            .handle(spam_mod_click("spam-learning:learn-review:456"))
            .await;
        let repeated = handler
            .handle(spam_mod_click("spam-learning:safe-review:456"))
            .await;

        assert_eq!(repeated.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
        assert_eq!(client.calls(), ["safe-review", "learn-review"]);
    }

    #[tokio::test]
    async fn gegenklick_waehrend_eines_laufenden_klicks_wird_nicht_gesendet() {
        let blocking = BlockingSpamClient::new();
        let editor = Arc::new(RecordingEditor::default());
        let handler = Arc::new(SpamLearningHandler::new(Some(blocking.clone()), editor));

        let entered = blocking.entered.notified();
        let first_handler = handler.clone();
        let first_task = tokio::spawn(async move {
            first_handler
                .handle(spam_mod_click("spam-learning:learn-review:456"))
                .await
        });
        entered.await;

        let opposite = handler
            .handle(spam_mod_click("spam-learning:correct:spam:123:456"))
            .await;

        assert_eq!(opposite.content.as_deref(), Some(MSG_SPAM_IN_FLIGHT));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);
        blocking.release.notify_waiters();
        first_task.await.expect("first task");
    }

    #[tokio::test]
    async fn antwortfelder_bestimmen_gegenknopf_und_hinweis() {
        for (custom_id, path, body, message, card) in [
            (
                "spam-learning:learn-review:456",
                "/internal/twitch/v1/spam-learning",
                json!({"ok": true, "learned": true, "lifted": false, "pattern_id": 123}),
                MSG_SPAM_DONE_SPAM,
                harmless_undo_row("spam-learning:correct:spam:123:456"),
            ),
            (
                "spam-learning:learn-review:456",
                "/internal/twitch/v1/spam-learning",
                json!({"ok": true, "learned": true, "pattern_id": null}),
                MSG_SPAM_DONE_SPAM,
                disabled_button_components(2, SPAM_BUTTON_LABEL_SPAM, "spam-learning:done"),
            ),
            (
                "spam-learning:correct:spam:123:456",
                "/internal/twitch/v1/spam-learning/correct",
                json!({"ok": true, "deleted": false, "recorded": true}),
                MSG_SPAM_PATTERN_KEPT,
                undo_row(456),
            ),
        ] {
            let (url, _received, server) = mock_raw_post_server(
                path,
                axum::http::StatusCode::OK,
                body.to_string(),
                Duration::ZERO,
            )
            .await;
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let editor = Arc::new(RecordingEditor::default());
            let handler = SpamLearningHandler::new(Some(client), editor.clone());

            let reply = handler.handle(spam_mod_click(custom_id)).await;

            assert_eq!(reply.content.as_deref(), Some(message), "{body}");
            assert_eq!(editor.edits()[0].2, card, "{body}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn review_klicks_senden_die_review_id_statt_eines_musters() {
        for (custom_id, path, body, verdict, reason, components) in [
            (
                "spam-learning:safe-review:456",
                "/internal/twitch/v1/spam-learning/safe",
                json!({"ok": true, "recorded": true}),
                "clean",
                SPAM_SAFE_REASON,
                undo_row(456),
            ),
            (
                "spam-learning:learn-review:456",
                "/internal/twitch/v1/spam-learning",
                json!({"ok": true, "learned": true}),
                "spam",
                SPAM_LEARN_REASON,
                disabled_button_components(2, SPAM_BUTTON_LABEL_SPAM, "spam-learning:done"),
            ),
        ] {
            let (url, received, server) = mock_raw_post_server(
                path,
                axum::http::StatusCode::OK,
                body.to_string(),
                Duration::ZERO,
            )
            .await;
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let editor = Arc::new(RecordingEditor::default());
            let handler = SpamLearningHandler::new(Some(client), editor.clone());

            handler.handle(spam_mod_click(custom_id)).await;

            let sent: Value =
                serde_json::from_str(&received.lock().expect("lock")[0].1).expect("json");
            assert_eq!(
                sent,
                json!({"verdict": verdict, "review_id": 456, "reason": reason})
            );
            assert_eq!(editor.edits()[0].2, components, "{custom_id}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn zuruecknahme_ohne_lernen_ist_ein_erfolg_nur_wenn_etwas_aufgehoben_wurde() {
        for (body, message, card) in [
            (
                json!({"ok": true, "learned": false, "lifted": true}),
                MSG_SPAM_LIFTED,
                Some(SPAM_BUTTON_LABEL_LIFTED),
            ),
            (
                json!({"ok": true, "learned": false, "lifted": false}),
                MSG_SPAM_TOO_GENERIC,
                None,
            ),
            (
                json!({"ok": true, "learned": false}),
                MSG_SPAM_TOO_GENERIC,
                None,
            ),
            (
                json!({"ok": true, "learned": true, "lifted": true}),
                MSG_SPAM_DONE_SPAM,
                Some(SPAM_BUTTON_LABEL_SPAM),
            ),
        ] {
            let (url, _received, server) = mock_raw_post_server(
                "/internal/twitch/v1/spam-learning",
                axum::http::StatusCode::OK,
                body.to_string(),
                Duration::ZERO,
            )
            .await;
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let editor = Arc::new(RecordingEditor::default());
            let handler = SpamLearningHandler::new(Some(client), editor.clone());

            let reply = handler
                .handle(spam_mod_click("spam-learning:learn-review:456"))
                .await;

            assert_eq!(reply.content.as_deref(), Some(message), "{body}");
            let cards: Vec<Value> = editor.edits().into_iter().map(|edit| edit.2).collect();
            let expected: Vec<Value> = card
                .into_iter()
                .map(|label| {
                    let mut row = disabled_button_components(2, label, "spam-learning:done");
                    if label == SPAM_BUTTON_LABEL_LIFTED {
                        row[0]["components"]
                            .as_array_mut()
                            .expect("buttons")
                            .push(SpamUndo::SafeReview(456).button(None));
                    }
                    row
                })
                .collect();
            assert_eq!(cards, expected, "{body}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn review_klick_mit_unbekannter_id_meldet_ablehnung() {
        for (custom_id, path) in [
            (
                "spam-learning:safe-review:456",
                "/internal/twitch/v1/spam-learning/safe",
            ),
            (
                "spam-learning:learn-review:456",
                "/internal/twitch/v1/spam-learning",
            ),
        ] {
            let (url, _received, server) = mock_raw_post_server(
                path,
                axum::http::StatusCode::CONFLICT,
                json!({"ok": false}).to_string(),
                Duration::ZERO,
            )
            .await;
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let editor = Arc::new(RecordingEditor::default());
            let handler = SpamLearningHandler::new(Some(client), editor.clone());

            let reply = handler.handle(spam_mod_click(custom_id)).await;

            assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_REJECTED));
            assert!(editor.edits().is_empty());
            server.abort();
        }
    }

    #[tokio::test]
    async fn korrektur_klick_auf_geloeschtes_muster_gibt_hinweis() {
        let (url, _received, server) = mock_spam_learning_bot(true, 404).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());

        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click("spam-learning:correct:spam:999"))
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_ALREADY_REMOVED));
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn lern_klick_postet_muster_aus_custom_id() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());

        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click(
                "spam-learning:learn:Best Viewers Eballo .com (remove the space)",
            ))
            .await;

        assert!(reply.ephemeral);
        assert!(!reply.update_message);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DONE_SPAM));
        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].2[0]["components"][0]["label"],
            SPAM_BUTTON_LABEL_SPAM
        );
        assert_eq!(edits[0].2[0]["components"][0]["disabled"], true);
        let sent = received.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "learn");
        assert_eq!(sent[0].1["verdict"], "spam");
        assert_eq!(
            sent[0].1["pattern"],
            "Best Viewers Eballo .com (remove the space)"
        );
        assert_eq!(sent[0].1["patternType"], "phrase");
        server.abort();
    }

    #[tokio::test]
    async fn lern_klick_mit_generischem_muster_meldet_gate_ablehnung() {
        let (url, _received, server) = mock_spam_learning_bot(false, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());

        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click("spam-learning:learn:best viewers"))
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_TOO_GENERIC));
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn harmlos_klick_speichert_feedback_und_deaktiviert_button() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());

        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click(
                "spam-learning:safe:aha, so sammelt man viewer",
            ))
            .await;

        assert!(reply.ephemeral);
        assert!(!reply.update_message);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DONE_SAFE));
        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].2[0]["components"][0]["label"],
            SPAM_BUTTON_LABEL_SAFE
        );
        assert_eq!(edits[0].2[0]["components"][0]["disabled"], true);
        let sent = received.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "safe");
        assert_eq!(sent[0].1["pattern"], "aha, so sammelt man viewer");
        assert_eq!(sent[0].1["verdict"], "clean");
        server.abort();
    }

    #[tokio::test]
    async fn alter_v1_button_gibt_freundliche_antwort() {
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new("http://127.0.0.1:9", "tok", Duration::from_secs(1));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(spam_mod_click("spam-learning:spam:deadbeef"))
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_LEGACY));
        assert!(!reply.content.as_deref().unwrap_or("").contains('—'));
        assert!(editor.edits().is_empty());
    }

    #[tokio::test]
    async fn spam_learning_klick_ohne_berechtigung_wird_abgelehnt() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "spam-learning:correct:spam:1".to_string(),
                channel_id: 500,
                message_id: Some(700),
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DENIED));
        assert!(received.lock().expect("lock").is_empty());
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn spam_learning_slow_answer_completes_and_edits_card() {
        let (url, received, server) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning/correct",
            axum::http::StatusCode::OK,
            json!({"ok": true, "deleted": true, "pattern": "eballo.com"}).to_string(),
            Duration::from_millis(120),
        )
        .await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());

        let reply = handler
            .handle(spam_mod_click("spam-learning:correct:spam:77"))
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DONE_SAFE));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert_eq!(editor.edits().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn spam_learning_double_click_in_flight_and_after_completion_calls_twitch_only_once() {
        let blocking = BlockingSpamClient::new();
        let editor = Arc::new(RecordingEditor::default());
        let handler = Arc::new(SpamLearningHandler::new(
            Some(blocking.clone()),
            editor.clone(),
        ));

        let entered = blocking.entered.notified();
        let first_handler = handler.clone();
        let first_task = tokio::spawn(async move {
            first_handler
                .handle(spam_mod_click("spam-learning:correct:spam:105"))
                .await
        });
        entered.await;

        let mut second_mod = spam_mod_click("spam-learning:correct:spam:105");
        second_mod.user_id = 100;
        let concurrent = handler.handle(second_mod).await;
        assert_eq!(concurrent.content.as_deref(), Some(MSG_SPAM_IN_FLIGHT));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);

        blocking.release.notify_waiters();
        let first_reply = first_task.await.expect("first task");
        assert_eq!(first_reply.content.as_deref(), Some(MSG_SPAM_DONE_SAFE));

        let after_done = handler
            .handle(spam_mod_click("spam-learning:correct:spam:105"))
            .await;
        assert_eq!(after_done.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);
        assert_eq!(editor.edits().len(), 1);
    }

    #[tokio::test]
    async fn same_correction_on_a_new_card_is_sent_again() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(Some(client), editor.clone());

        handler
            .handle(spam_mod_click("spam-learning:learn:billige viewer kaufen"))
            .await;
        let mut later_card = spam_mod_click("spam-learning:learn:billige viewer kaufen");
        later_card.message_id = Some(701);
        let later = handler.handle(later_card).await;

        assert_eq!(later.content.as_deref(), Some(MSG_SPAM_DONE_SPAM));
        assert_eq!(received.lock().expect("lock").len(), 2);
        assert_eq!(editor.edits().len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn same_crew_ban_on_a_new_card_is_sent_again() {
        let (url, received, server) = mock_global_ban_bot(200).await;
        let client: Arc<dyn CrewBanClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));

        handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        let mut later_card = crew_owner_click("crew_ban:1509530433:sieg_deutschland");
        later_card.message_id = Some(701);
        let later = handler.handle(later_card).await;

        assert!(later
            .content
            .expect("later")
            .contains("globale Banliste gesetzt"));
        assert_eq!(received.lock().expect("lock").len(), 2);
        assert_eq!(editor.edits().len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn spam_learning_refused_and_not_done_leave_button_active_and_allow_retry() {
        let (url_unauth, _, server_unauth) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning/safe",
            axum::http::StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}).to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_bad_req, rec_bad_req, server_bad_req) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning/safe",
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error": {"message": "pattern too short"}}).to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_not_recorded, _, server_not_recorded) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning/safe",
            axum::http::StatusCode::OK,
            json!({"ok": true, "recorded": false}).to_string(),
            Duration::ZERO,
        )
        .await;

        let editor = Arc::new(RecordingEditor::default());
        for (url, expected) in [
            (url_unauth, MSG_UNAUTHORIZED),
            (url_bad_req.clone(), MSG_SPAM_REJECTED),
            (url_not_recorded, MSG_SPAM_SAFE_NOT_RECORDED),
        ] {
            let client: Arc<dyn SpamLearningClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let handler = SpamLearningHandler::new(Some(client), editor.clone());
            let reply = handler
                .handle(spam_mod_click("spam-learning:safe:harmloser chat text"))
                .await;
            assert!(reply.ephemeral);
            assert_eq!(reply.content.as_deref(), Some(expected));
        }

        let retry_client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url_bad_req, "tok", Duration::from_secs(5));
        let retry_handler = SpamLearningHandler::new(Some(retry_client), editor.clone());
        let _ = retry_handler
            .handle(spam_mod_click("spam-learning:safe:harmloser chat text"))
            .await;
        let _ = retry_handler
            .handle(spam_mod_click("spam-learning:safe:harmloser chat text"))
            .await;
        assert_eq!(rec_bad_req.lock().expect("lock").len(), 3);
        assert!(editor.edits().is_empty());

        server_unauth.abort();
        server_bad_req.abort();
        server_not_recorded.abort();
    }

    #[tokio::test]
    async fn spam_learning_unknown_outcomes_report_unknown_without_disabling_button() {
        let (url_timeout, _, server_timeout) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning",
            axum::http::StatusCode::OK,
            json!({"ok": true, "learned": true}).to_string(),
            Duration::from_millis(300),
        )
        .await;
        let (url_500, _, server_500) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning",
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "boom".to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_503, _, server_503) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning",
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "busy".to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_bad_json, _, server_bad_json) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning",
            axum::http::StatusCode::OK,
            "not-json".to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_missing_field, _, server_missing_field) = mock_raw_post_server(
            "/internal/twitch/v1/spam-learning",
            axum::http::StatusCode::OK,
            json!({"ok": true}).to_string(),
            Duration::ZERO,
        )
        .await;

        let editor = Arc::new(RecordingEditor::default());
        for (url, timeout) in [
            (url_timeout, Duration::from_millis(50)),
            (url_500, Duration::from_secs(2)),
            (url_503, Duration::from_secs(2)),
            (url_bad_json, Duration::from_secs(2)),
            (url_missing_field, Duration::from_secs(2)),
        ] {
            let client: Arc<dyn SpamLearningClient> = TwitchApiClient::new(url, "tok", timeout);
            let handler = SpamLearningHandler::new(Some(client), editor.clone());
            let reply = handler
                .handle(spam_mod_click("spam-learning:learn:eballo.com spam text"))
                .await;
            assert!(reply.ephemeral);
            let text = reply.content.expect("text");
            assert_eq!(text, MSG_SPAM_UNKNOWN);
            assert!(text.starts_with("Ob es geklappt hat, ist nicht bekannt."));
            assert!(!text.contains("500") && !text.contains("503") && !text.contains("HTTP"));
        }

        assert!(editor.edits().is_empty());
        server_timeout.abort();
        server_500.abort();
        server_503.abort();
        server_bad_json.abort();
        server_missing_field.abort();
    }

    #[tokio::test]
    async fn spam_learning_card_edit_failure_retries_card_without_second_twitch_call() {
        let (url, received, server) = mock_spam_learning_bot(true, 200).await;
        let client: Arc<dyn SpamLearningClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        editor.set_fail(true);
        let handler = SpamLearningHandler::new(Some(client), editor.clone());

        let first = handler
            .handle(spam_mod_click("spam-learning:correct:spam:202"))
            .await;
        let first_text = first.content.expect("first");
        assert!(first_text.contains(MSG_SPAM_DONE_SAFE));
        assert!(first_text.contains(MSG_CARD_UPDATE_FAILED));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert!(editor.edits().is_empty());

        editor.set_fail(false);
        let second = handler
            .handle(spam_mod_click("spam-learning:correct:spam:202"))
            .await;
        assert_eq!(second.content.as_deref(), Some(MSG_SPAM_ALREADY_DONE));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert_eq!(editor.edits().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn spam_learning_missing_client_and_invalid_id_fail_cleanly() {
        let editor = Arc::new(RecordingEditor::default());
        let handler = SpamLearningHandler::new(None, editor.clone());

        let missing = handler
            .handle(spam_mod_click("spam-learning:correct:spam:55"))
            .await;
        assert_eq!(missing.content.as_deref(), Some(MSG_NOT_CONFIGURED));

        let invalid = handler
            .handle(spam_mod_click("spam-learning:correct:spam:0"))
            .await;
        assert_eq!(invalid.content.as_deref(), Some(MSG_SPAM_INVALID_BUTTON));
        assert!(editor.edits().is_empty());
    }

    #[tokio::test]
    async fn crew_ban_klick_von_fremder_user_id_ruft_api_nicht_auf() {
        let (url, received, server) = mock_global_ban_bot(200).await;
        let client: Arc<dyn CrewBanClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = CrewBanHandler::new(Some(client.clone()), editor.clone(), Some(42));
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "crew_ban:1509530433:sieg_deutschland".to_string(),
                user_id: 7,
                author_name: "fremd".to_string(),
                channel_id: 500,
                message_id: Some(700),
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_CREW_BAN_DENIED));

        for owner_id in [None, Some(0)] {
            let no_owner_handler =
                CrewBanHandler::new(Some(client.clone()), editor.clone(), owner_id);
            let denied = no_owner_handler
                .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
                .await;
            assert_eq!(denied.content.as_deref(), Some(MSG_CREW_BAN_DENIED));
        }

        assert!(received.lock().expect("lock").is_empty());
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn crew_ban_erfolg_postet_schema_und_deaktiviert_button() {
        let (url, received, server) = mock_global_ban_bot(200).await;
        let client: Arc<dyn CrewBanClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));
        let reply = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;

        assert!(reply.ephemeral);
        assert!(!reply.update_message);
        let text = reply.content.expect("text");
        assert!(text.contains("`sieg_deutschland`"));
        assert!(text.contains("globale Banliste"));

        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].0, 500);
        assert_eq!(edits[0].1, 700);
        let button = &edits[0].2[0]["components"][0];
        assert_eq!(button["label"], CREW_BAN_BUTTON_LABEL_DONE);
        assert_eq!(button["style"], 4);
        assert_eq!(button["custom_id"], "crew_ban:1509530433:sieg_deutschland");
        assert_eq!(button["disabled"], true);

        let sent = received.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "tok");
        assert_eq!(sent[0].1["login"], "sieg_deutschland");
        assert_eq!(sent[0].1["chatter_id"], "1509530433");
        assert_eq!(
            sent[0].1["reason"],
            "Abwerbe-/Diffamierungskampagne im Chat (Crew-Guard-Radar, manuell bestätigt)"
        );
        server.abort();
    }

    #[tokio::test]
    async fn crew_ban_slow_answer_completes_and_edits_card() {
        let (url, received, server) = mock_raw_post_server(
            "/internal/twitch/v1/globalban/add",
            axum::http::StatusCode::OK,
            json!({"ok": true, "login": "sieg_deutschland", "reason": CREW_BAN_REASON}).to_string(),
            Duration::from_millis(120),
        )
        .await;
        let client: Arc<dyn CrewBanClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));

        let reply = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;

        assert!(reply.ephemeral);
        assert!(reply.content.expect("text").contains("globale Banliste"));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert_eq!(editor.edits().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn crew_ban_double_click_in_flight_and_after_completion_calls_twitch_only_once() {
        let blocking = BlockingCrewBanClient::new();
        let editor = Arc::new(RecordingEditor::default());
        let handler = Arc::new(CrewBanHandler::new(
            Some(blocking.clone()),
            editor.clone(),
            Some(42),
        ));

        let entered = blocking.entered.notified();
        let first_handler = handler.clone();
        let first_task = tokio::spawn(async move {
            first_handler
                .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
                .await
        });
        entered.await;

        let concurrent = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        assert_eq!(concurrent.content.as_deref(), Some(MSG_CREW_BAN_IN_FLIGHT));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);

        blocking.release.notify_waiters();
        let first_reply = first_task.await.expect("first task");
        assert!(first_reply
            .content
            .expect("first")
            .contains("globale Banliste"));

        let after_done = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        assert_eq!(
            after_done.content.as_deref(),
            Some(MSG_CREW_BAN_ALREADY_DONE)
        );
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);
        assert_eq!(editor.edits().len(), 1);
    }

    #[tokio::test]
    async fn crew_ban_refused_and_invalid_never_return_platzhalter() {
        let (url_unauth, _, server_unauth) = mock_global_ban_bot(401).await;
        let (url_bad_req, rec_bad_req, server_bad_req) = mock_global_ban_bot(400).await;
        let editor = Arc::new(RecordingEditor::default());

        for (url, expected) in [
            (url_unauth, MSG_UNAUTHORIZED),
            (url_bad_req, MSG_CREW_BAN_REJECTED),
        ] {
            let client: Arc<dyn CrewBanClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));
            let reply = handler
                .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
                .await;
            assert!(reply.ephemeral);
            let text = reply.content.expect("text");
            assert_eq!(text, expected);
            assert!(!text.contains("Platzhalter"));
            assert!(!text.contains("HTTP") && !text.contains("400") && !text.contains("401"));
        }

        let no_client_handler = CrewBanHandler::new(None, editor.clone(), Some(42));
        let invalid = no_client_handler
            .handle(crew_owner_click("crew_ban:onlyone"))
            .await;
        assert_eq!(
            invalid.content.as_deref(),
            Some(MSG_CREW_BAN_INVALID_BUTTON)
        );
        assert!(!invalid
            .content
            .as_deref()
            .unwrap_or("")
            .contains("Platzhalter"));

        let missing = no_client_handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        assert_eq!(missing.content.as_deref(), Some(MSG_NOT_CONFIGURED));

        assert_eq!(rec_bad_req.lock().expect("lock").len(), 1);
        assert!(editor.edits().is_empty());
        server_unauth.abort();
        server_bad_req.abort();
    }

    #[tokio::test]
    async fn crew_ban_unknown_outcomes_report_unknown_without_platzhalter_or_http_numbers() {
        let (url_timeout, _, server_timeout) = mock_raw_post_server(
            "/internal/twitch/v1/globalban/add",
            axum::http::StatusCode::OK,
            json!({"ok": true}).to_string(),
            Duration::from_millis(300),
        )
        .await;
        let (url_503, _, server_503) = mock_global_ban_bot(503).await;
        let (url_500, _, server_500) = mock_global_ban_bot(500).await;
        let (url_bad_json, _, server_bad_json) = mock_raw_post_server(
            "/internal/twitch/v1/globalban/add",
            axum::http::StatusCode::OK,
            "<html>error</html>".to_string(),
            Duration::ZERO,
        )
        .await;
        let (url_ok_false, _, server_ok_false) = mock_raw_post_server(
            "/internal/twitch/v1/globalban/add",
            axum::http::StatusCode::OK,
            json!({"ok": false}).to_string(),
            Duration::ZERO,
        )
        .await;

        let editor = Arc::new(RecordingEditor::default());
        for (url, timeout) in [
            (url_timeout, Duration::from_millis(50)),
            (url_503, Duration::from_secs(2)),
            (url_500, Duration::from_secs(2)),
            (url_bad_json, Duration::from_secs(2)),
            (url_ok_false, Duration::from_secs(2)),
        ] {
            let client: Arc<dyn CrewBanClient> = TwitchApiClient::new(url, "tok", timeout);
            let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));
            let reply = handler
                .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
                .await;
            assert!(reply.ephemeral);
            let text = reply.content.expect("text");
            assert_eq!(text, MSG_CREW_BAN_UNKNOWN);
            assert!(text.starts_with("Ob es geklappt hat, ist nicht bekannt."));
            assert!(!text.contains("Platzhalter"));
            assert!(!text.contains("503") && !text.contains("500") && !text.contains("HTTP"));
        }

        assert!(editor.edits().is_empty());
        server_timeout.abort();
        server_503.abort();
        server_500.abort();
        server_bad_json.abort();
        server_ok_false.abort();
    }

    #[tokio::test]
    async fn crew_ban_card_edit_failure_retries_card_without_second_twitch_call() {
        let (url, received, server) = mock_global_ban_bot(200).await;
        let client: Arc<dyn CrewBanClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        editor.set_fail(true);
        let handler = CrewBanHandler::new(Some(client), editor.clone(), Some(42));

        let first = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        let first_text = first.content.expect("first");
        assert!(first_text.contains("globale Banliste"));
        assert!(first_text.contains(MSG_CARD_UPDATE_FAILED));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert!(editor.edits().is_empty());

        editor.set_fail(false);
        let second = handler
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        assert_eq!(second.content.as_deref(), Some(MSG_CREW_BAN_ALREADY_DONE));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert_eq!(editor.edits().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn cancelled_in_flight_clicks_release_guard_for_retry() {
        let spam_client = BlockingSpamClient::new();
        let spam_editor = Arc::new(RecordingEditor::default());
        let spam_handler = Arc::new(SpamLearningHandler::new(
            Some(spam_client.clone()),
            spam_editor.clone(),
        ));

        let entered = spam_client.entered.notified();
        let first_handler = spam_handler.clone();
        let first_task = tokio::spawn(async move {
            first_handler
                .handle(spam_mod_click("spam-learning:correct:spam:505"))
                .await
        });
        entered.await;
        first_task.abort();
        let _ = first_task.await;

        let second_entered = spam_client.entered.notified();
        let second_handler = spam_handler.clone();
        let second_task = tokio::spawn(async move {
            second_handler
                .handle(spam_mod_click("spam-learning:correct:spam:505"))
                .await
        });
        second_entered.await;
        spam_client.release.notify_waiters();
        let reply = second_task.await.expect("second task");
        assert_eq!(reply.content.as_deref(), Some(MSG_SPAM_DONE_SAFE));
        assert_eq!(spam_client.calls.load(Ordering::SeqCst), 2);
        assert_eq!(spam_editor.edits().len(), 1);

        let ban_client = BlockingCrewBanClient::new();
        let ban_editor = Arc::new(RecordingEditor::default());
        let ban_handler = Arc::new(CrewBanHandler::new(
            Some(ban_client.clone()),
            ban_editor.clone(),
            Some(42),
        ));

        let ban_entered = ban_client.entered.notified();
        let first_ban_handler = ban_handler.clone();
        let first_ban_task = tokio::spawn(async move {
            first_ban_handler
                .handle(crew_owner_click("crew_ban:505:cancelled_user"))
                .await
        });
        ban_entered.await;
        first_ban_task.abort();
        let _ = first_ban_task.await;

        let second_ban_entered = ban_client.entered.notified();
        let second_ban_handler = ban_handler.clone();
        let second_ban_task = tokio::spawn(async move {
            second_ban_handler
                .handle(crew_owner_click("crew_ban:505:cancelled_user"))
                .await
        });
        second_ban_entered.await;
        ban_client.release.notify_waiters();
        let ban_reply = second_ban_task.await.expect("second ban task");
        assert!(ban_reply.content.expect("ban").contains("globale Banliste"));
        assert_eq!(ban_client.calls.load(Ordering::SeqCst), 2);
        assert_eq!(ban_editor.edits().len(), 1);
    }

    #[tokio::test]
    async fn every_card_button_answers_without_twitch_client() {
        let mut router = InteractionRouter::new();
        let adapter = DiscordAdapter::new("synthetic-unused-token");
        register_spam_learning(&mut router, None, adapter.clone());
        register_crew_ban(&mut router, None, adapter, Some(42));
        register(&mut router, None, TrackingRegistry::new());
        crate::matcher::register(&mut router, None);

        let spam = router
            .resolve_component("spam-learning:correct:spam:1")
            .expect("spam handler");
        let spam_reply = spam
            .handle(spam_mod_click("spam-learning:correct:spam:1"))
            .await;
        assert_eq!(spam_reply.content.as_deref(), Some(MSG_NOT_CONFIGURED));

        let ban = router
            .resolve_component("crew_ban:1509530433:sieg_deutschland")
            .expect("crew ban handler");
        let ban_reply = ban
            .handle(crew_owner_click("crew_ban:1509530433:sieg_deutschland"))
            .await;
        assert_eq!(ban_reply.content.as_deref(), Some(MSG_NOT_CONFIGURED));

        for custom_id in [
            "twitch-live:dragskope:tok123",
            "slm:link:token",
            "slm:reject:token",
            "slm:manual:dragskope",
            "slm:manual_submit:dragskope",
        ] {
            let reply = router
                .resolve_component(custom_id)
                .expect(custom_id)
                .handle(BridgeInteraction {
                    author_can_manage_roles: true,
                    ..spam_mod_click(custom_id)
                })
                .await;
            assert!(reply.ephemeral, "{custom_id}");
            assert!(reply.modal.is_none(), "{custom_id}");
            assert_eq!(
                reply.content.as_deref(),
                Some(MSG_NOT_CONFIGURED),
                "{custom_id}"
            );
        }
    }

    #[tokio::test]
    async fn tracking_click_reports_load_error_instead_of_inactive_when_refresh_fails() {
        let client = TwitchApiClient::new("http://127.0.0.1:9", "tok", Duration::from_secs(1));
        let handler = TrackingClickHandler {
            client: Some(client),
            registry: TrackingRegistry::new(),
        };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "twitch-live:dragskope:tok123".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_TRACKING_LOAD_FAILED));
        assert!(!reply
            .content
            .as_deref()
            .unwrap_or("")
            .contains("nicht mehr aktiv"));
    }

    #[tokio::test]
    async fn link_candidates_rejects_malformed_2xx_response() {
        let app = axum::Router::new().route(
            "/internal/twitch/v1/streamers/link-candidates",
            axum::routing::get(|| async { (axum::http::StatusCode::OK, "not-json") }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TwitchApiClient::new(format!("http://{addr}"), "tok", Duration::from_secs(2));
        assert!(client.link_candidates().await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn unbekannter_klick_laedt_frisch_nach() {
        let (url, _received, server) =
            mock_twitch_bot(announcement_json(), json!({"ok": true})).await;
        let client = TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let registry = TrackingRegistry::new(); // leer!
        let handler = TrackingClickHandler {
            client: Some(client),
            registry,
        };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "twitch-live:dragskope:tok123".to_string(),
                interaction_id: 1,
                user_id: 2,
                channel_id: 777,
                message_id: Some(555),
                ..BridgeInteraction::default()
            })
            .await;
        // Nach Refresh gefunden → Link kommt
        assert!(reply.content.expect("text").contains("dragskope"));
        server.abort();
    }

    #[tokio::test]
    async fn wirklich_unbekannt_gibt_hinweis() {
        let (url, _received, server) = mock_twitch_bot(json!([]), json!({"ok": true})).await;
        let client = TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let handler = TrackingClickHandler {
            client: Some(client),
            registry: TrackingRegistry::new(),
        };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "twitch-live:wer:auchimmer".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        assert!(reply.content.expect("text").contains("nicht mehr aktiv"));
        server.abort();
    }

    #[tokio::test]
    async fn klick_mit_defekter_referral_url_liefert_keinen_button() {
        let (url, _received, server) = mock_twitch_bot(
            json!([{
                "streamer_login": "bad",
                "message_id": "2",
                "tracking_token": "tok",
                "referral_url": "notaurl",
                "channel_id": "1"
            }]),
            json!({"ok": true}),
        )
        .await;
        let client = TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let registry = TrackingRegistry::new();
        registry
            .insert(Announcement {
                streamer_login: "bad".to_string(),
                tracking_token: "tok".to_string(),
                referral_url: "notaurl".to_string(),
                button_label: DEFAULT_BUTTON_LABEL.to_string(),
                channel_id: 1,
                message_id: 2,
            })
            .await;
        let handler = TrackingClickHandler {
            client: Some(client),
            registry,
        };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "twitch-live:bad:tok".to_string(),
                interaction_id: 1,
                user_id: 2,
                channel_id: 1,
                message_id: Some(2),
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.content.expect("text").contains("nicht mehr aktiv"));
        assert!(reply.components.is_none());
        server.abort();
    }

    #[tokio::test]
    async fn community_suggestion_reicht_status_body_und_schluessel_durch() {
        let received: Arc<Mutex<Vec<(String, String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = received.clone();
        let app = axum::Router::new().route(
            "/internal/twitch/v1/scout/community-suggestion",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, body: axum::Json<Value>| {
                    let rec = rec.clone();
                    async move {
                        let header = |name: &str| {
                            headers
                                .get(name)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default()
                                .to_string()
                        };
                        let conflict = body.0["twitch_login"] == "konflikt";
                        rec.lock().expect("lock").push((
                            header("X-Internal-Token"),
                            header("Idempotency-Key"),
                            body.0,
                        ));
                        if conflict {
                            (
                                axum::http::StatusCode::CONFLICT,
                                axum::Json(json!({"error": "idempotency_conflict"})),
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                axum::Json(json!({"status": "created", "twitch_user_id": "123"})),
                            )
                        }
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = TwitchApiClient::new(format!("http://{addr}"), "tok", Duration::from_secs(2));
        let payload =
            json!({"twitch_login": "name", "suggested_by_discord_id": "123456789012345678"});
        let (status, body) = client
            .post_community_suggestion(&payload, "discord-suggest-7")
            .await
            .expect("antwort");
        assert_eq!(status, 200);
        assert_eq!(body["status"], "created");
        let (status, _) = client
            .post_community_suggestion(&json!({"twitch_login": "konflikt"}), "discord-suggest-8")
            .await
            .expect("antwort");
        assert_eq!(status, 409);
        let seen = received.lock().expect("lock").clone();
        assert_eq!(seen[0].0, "tok");
        assert_eq!(seen[0].1, "discord-suggest-7");
        assert_eq!(seen[0].2, payload);
        server.abort();
    }
}
