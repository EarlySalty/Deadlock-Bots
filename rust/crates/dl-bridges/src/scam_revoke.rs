use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use dl_discord::{
    BridgeInteraction, BridgeReply, DiscordAdapter, InteractionHandler, InteractionRouter,
    SCAM_REVOKE_PREFIX,
};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::twitch::{TwitchApiClient, TWITCH_INTERNAL_API_BASE_PATH};

const REVOKE_PATH: &str = "/scam-guard/revoke";
const MAX_COMPLETED_ENTRIES: usize = 4_096;
const BUTTON_LABEL_REVOKED: &str = "Zurückgenommen";
const BUTTON_LABEL_UNBAN_OPEN: &str = "Zurückgenommen (Unban offen)";

const MSG_DENIED: &str = "Dafür fehlen dir die Moderationsrechte.";
const MSG_INVALID_BUTTON: &str = "Dieser Rückgängig-Button ist ungültig.";
const MSG_NOT_CONFIGURED: &str =
    "Die Verbindung zum Twitch-Bot ist gerade nicht eingerichtet. Bitte melde das einem Admin.";
const MSG_IN_FLIGHT: &str = "Diese Rücknahme läuft bereits.";
const MSG_ALREADY_REVOKED: &str = "Diese Entscheidung wurde bereits zurückgenommen.";
const MSG_NOT_FOUND: &str = "Dieser Scam-Fall wurde nicht gefunden.";
const MSG_UNAVAILABLE: &str =
    "Der Scam-Fall konnte gerade nicht gelesen werden. Bitte versuch es gleich noch einmal.";
const MSG_UNAUTHORIZED: &str =
    "Die interne Anmeldung am Twitch-Bot wurde abgelehnt. Bitte melde das einem Admin.";
const MSG_REJECTED: &str =
    "Die Rücknahme wurde vom Twitch-Bot abgelehnt. Der Fall wurde nicht geändert.";
const MSG_UNKNOWN: &str = "Das Ergebnis der Rücknahme ist unbekannt (keine lesbare Antwort vom Twitch-Bot). Bitte prüfe im Twitch-Chat oder im Dashboard, ob der Fall zurückgenommen wurde, bevor du es noch einmal versuchst.";
const MSG_STILL_BANNED_FALLBACK: &str = "Der Fall wurde zurückgenommen, aber der Account konnte auf Twitch nicht entbannt werden. Bitte prüfe die Moderator-Rechte oder entbanne selbst mit /unban.";
const MSG_UNBAN_UNCERTAIN_FALLBACK: &str = "Der Fall wurde zurückgenommen, aber ein möglicher Twitch-Ban wurde nicht aufgehoben. Bitte prüfe den Status im Twitch-Chat.";
const MSG_CARD_UPDATE_FAILED: &str =
    "Hinweis: Der Button an der Karte konnte nicht deaktiviert werden.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScamRevokeSuccess {
    pub channel_login: String,
    pub chatter_login: String,
    pub was_banned: Option<bool>,
    pub unbanned: bool,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScamRevokeApiOutcome {
    Revoked(ScamRevokeSuccess),
    NotFound { message: Option<String> },
    Unavailable,
    Unauthorized,
    Rejected { status: u16 },
    Unknown { detail: String },
}

#[derive(Debug, Deserialize)]
struct ScamRevokeWireResponse {
    status: String,
    #[serde(default)]
    channel_login: Option<String>,
    #[serde(default)]
    chatter_login: Option<String>,
    #[serde(default)]
    was_banned: Option<bool>,
    unbanned: bool,
    #[serde(default)]
    message: Option<String>,
}

impl TwitchApiClient {
    pub async fn revoke_scam_verdict(&self, verdict_id: i64) -> ScamRevokeApiOutcome {
        if verdict_id <= 0 {
            return ScamRevokeApiOutcome::Rejected { status: 400 };
        }
        let url = format!(
            "{}{TWITCH_INTERNAL_API_BASE_PATH}{REVOKE_PATH}",
            self.base_url
        );
        let response = match self
            .http
            .post(&url)
            .header("X-Internal-Token", &self.token)
            .json(&json!({ "verdictId": verdict_id }))
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                return ScamRevokeApiOutcome::Unknown {
                    detail: err.to_string(),
                };
            }
        };

        let status = response.status();
        if status == StatusCode::SERVICE_UNAVAILABLE {
            return ScamRevokeApiOutcome::Unavailable;
        }
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return ScamRevokeApiOutcome::Unauthorized;
        }
        if status.is_client_error() {
            return ScamRevokeApiOutcome::Rejected {
                status: status.as_u16(),
            };
        }
        if !status.is_success() {
            return ScamRevokeApiOutcome::Unknown {
                detail: format!("HTTP {}", status.as_u16()),
            };
        }

        let body = match response.text().await {
            Ok(body) => body,
            Err(err) => {
                return ScamRevokeApiOutcome::Unknown {
                    detail: err.to_string(),
                };
            }
        };
        parse_revoke_response_body(&body)
    }
}

fn trim_non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn parse_revoke_response_body(body: &str) -> ScamRevokeApiOutcome {
    let parsed: ScamRevokeWireResponse = match serde_json::from_str(body) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ScamRevokeApiOutcome::Unknown {
                detail: format!("invalid json: {err}"),
            };
        }
    };
    let message = trim_non_empty(parsed.message);
    match parsed.status.trim() {
        "revoked" => ScamRevokeApiOutcome::Revoked(ScamRevokeSuccess {
            channel_login: trim_non_empty(parsed.channel_login).unwrap_or_default(),
            chatter_login: trim_non_empty(parsed.chatter_login).unwrap_or_default(),
            was_banned: parsed.was_banned,
            unbanned: parsed.unbanned,
            message,
        }),
        "not_found" => ScamRevokeApiOutcome::NotFound { message },
        other => ScamRevokeApiOutcome::Unknown {
            detail: format!("unexpected status: {other}"),
        },
    }
}

#[async_trait::async_trait]
pub trait ScamRevokeClient: Send + Sync {
    async fn revoke_scam_verdict(&self, verdict_id: i64) -> ScamRevokeApiOutcome;
}

#[async_trait::async_trait]
impl ScamRevokeClient for TwitchApiClient {
    async fn revoke_scam_verdict(&self, verdict_id: i64) -> ScamRevokeApiOutcome {
        TwitchApiClient::revoke_scam_verdict(self, verdict_id).await
    }
}

#[async_trait::async_trait]
pub trait ScamRevokeCardEditor: Send + Sync {
    async fn update_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), String>;
}

#[async_trait::async_trait]
impl ScamRevokeCardEditor for DiscordAdapter {
    async fn update_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), String> {
        self.edit_message_components(channel_id, message_id, components)
            .await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletedRevoke {
    button_label: &'static str,
    still_banned_message: Option<String>,
    card_updated: bool,
}

#[derive(Default)]
struct ScamRevokeStateInner {
    in_flight: HashSet<i64>,
    completed: HashMap<i64, CompletedRevoke>,
    completed_order: VecDeque<i64>,
}

#[derive(Default)]
pub struct ScamRevokeState {
    inner: Mutex<ScamRevokeStateInner>,
}

enum Claim {
    Acquired(InFlightGuard),
    AlreadyInFlight,
    AlreadyCompleted(CompletedRevoke),
}

struct InFlightGuard {
    state: Arc<ScamRevokeState>,
    verdict_id: i64,
    disarmed: bool,
}

impl InFlightGuard {
    fn mark_completed(&mut self, done: CompletedRevoke) {
        let mut inner = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.in_flight.remove(&self.verdict_id);
        if !inner.completed.contains_key(&self.verdict_id) {
            while inner.completed.len() >= MAX_COMPLETED_ENTRIES {
                let Some(oldest) = inner.completed_order.pop_front() else {
                    break;
                };
                inner.completed.remove(&oldest);
            }
            inner.completed_order.push_back(self.verdict_id);
        }
        inner.completed.insert(self.verdict_id, done);
        self.disarmed = true;
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut inner = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.in_flight.remove(&self.verdict_id);
    }
}

impl ScamRevokeState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn try_claim(self: &Arc<Self>, verdict_id: i64) -> Claim {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.in_flight.contains(&verdict_id) {
            return Claim::AlreadyInFlight;
        }
        if let Some(done) = inner.completed.get(&verdict_id).cloned() {
            return Claim::AlreadyCompleted(done);
        }
        inner.in_flight.insert(verdict_id);
        Claim::Acquired(InFlightGuard {
            state: Arc::clone(self),
            verdict_id,
            disarmed: false,
        })
    }

    fn mark_card_updated(&self, verdict_id: i64) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = inner.completed.get_mut(&verdict_id) {
            entry.card_updated = true;
        }
    }
}

pub fn parse_scam_revoke_custom_id(custom_id: &str) -> Option<i64> {
    let raw_id = custom_id.strip_prefix(SCAM_REVOKE_PREFIX)?;
    if raw_id.is_empty() || !raw_id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw_id.parse::<i64>().ok().filter(|id| *id > 0)
}

pub fn is_authorized_moderator(interaction: &BridgeInteraction, expected_guild_id: u64) -> bool {
    expected_guild_id > 0
        && interaction.guild_id == expected_guild_id
        && interaction.member_present
        && (interaction.author_can_moderate_members || interaction.author_can_ban_members)
}

fn revoked_components(verdict_id: i64, label: &str) -> Value {
    json!([{
        "type": 1,
        "components": [{
            "type": 2,
            "style": 2,
            "label": label,
            "custom_id": format!("{SCAM_REVOKE_PREFIX}{verdict_id}"),
            "disabled": true,
        }],
    }])
}

fn sanitize_code_span(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '`')
        .collect::<String>()
        .trim()
        .to_string()
}

fn target_phrase(chatter_login: &str, channel_login: &str) -> String {
    let chatter = sanitize_code_span(chatter_login);
    let channel = sanitize_code_span(channel_login);
    match (chatter.is_empty(), channel.is_empty()) {
        (false, false) => format!(" für `{chatter}` in `{channel}`"),
        (false, true) => format!(" für `{chatter}`"),
        (true, false) => format!(" in `{channel}`"),
        (true, true) => String::new(),
    }
}

fn format_revoked_reply(success: &ScamRevokeSuccess) -> (String, &'static str, bool) {
    let target = target_phrase(&success.chatter_login, &success.channel_login);
    if !success.unbanned {
        if let Some(message) = &success.message {
            return (message.clone(), BUTTON_LABEL_UNBAN_OPEN, true);
        }
        return match success.was_banned {
            Some(false) => (
                format!("Scam-Entscheidung{target} zurückgenommen (kein aktiver Twitch-Ban)."),
                BUTTON_LABEL_REVOKED,
                false,
            ),
            Some(true) => (
                MSG_STILL_BANNED_FALLBACK.to_string(),
                BUTTON_LABEL_UNBAN_OPEN,
                true,
            ),
            None => (
                MSG_UNBAN_UNCERTAIN_FALLBACK.to_string(),
                BUTTON_LABEL_UNBAN_OPEN,
                true,
            ),
        };
    }
    (
        format!("Scam-Entscheidung{target} zurückgenommen und auf Twitch entbannt."),
        BUTTON_LABEL_REVOKED,
        false,
    )
}

pub struct ScamRevokeHandler {
    client: Option<Arc<dyn ScamRevokeClient>>,
    card_editor: Arc<dyn ScamRevokeCardEditor>,
    expected_guild_id: u64,
    state: Arc<ScamRevokeState>,
}

impl ScamRevokeHandler {
    pub fn new(
        client: Option<Arc<dyn ScamRevokeClient>>,
        card_editor: Arc<dyn ScamRevokeCardEditor>,
        expected_guild_id: u64,
    ) -> Self {
        Self {
            client,
            card_editor,
            expected_guild_id,
            state: ScamRevokeState::new(),
        }
    }

    async fn disable_card_button(
        &self,
        interaction: &BridgeInteraction,
        verdict_id: i64,
        label: &'static str,
    ) -> bool {
        let Some(message_id) = interaction.message_id else {
            tracing::warn!(verdict_id, "Scam-Revoke-Klick ohne message_id");
            return false;
        };
        if interaction.channel_id == 0 {
            tracing::warn!(verdict_id, message_id, "Scam-Revoke-Klick ohne channel_id");
            return false;
        }
        match self
            .card_editor
            .update_components(
                interaction.channel_id,
                message_id,
                revoked_components(verdict_id, label),
            )
            .await
        {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    %err,
                    verdict_id,
                    channel_id = interaction.channel_id,
                    message_id,
                    "Scam-Revoke-Karte konnte nicht aktualisiert werden"
                );
                false
            }
        }
    }
}

#[async_trait::async_trait]
impl InteractionHandler for ScamRevokeHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if !is_authorized_moderator(&interaction, self.expected_guild_id) {
            tracing::warn!(
                actor_id = interaction.user_id,
                guild_id = interaction.guild_id,
                member_present = interaction.member_present,
                custom_id = %interaction.custom_id,
                result = "denied",
                "Scam-Revoke-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_DENIED);
        }

        let Some(verdict_id) = parse_scam_revoke_custom_id(&interaction.custom_id) else {
            tracing::warn!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "invalid_custom_id",
                "Scam-Revoke-Klick"
            );
            return BridgeReply::ephemeral_text(MSG_INVALID_BUTTON);
        };

        let Some(client) = &self.client else {
            tracing::error!(
                actor_id = interaction.user_id,
                verdict_id,
                result = "not_configured",
                "Scam-Revoke-Klick ohne Twitch-API-Client"
            );
            return BridgeReply::ephemeral_text(MSG_NOT_CONFIGURED);
        };

        let mut claim_guard = match self.state.try_claim(verdict_id) {
            Claim::Acquired(guard) => guard,
            Claim::AlreadyInFlight => {
                tracing::info!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    result = "already_in_flight",
                    "Scam-Revoke-Klick"
                );
                return BridgeReply::ephemeral_text(MSG_IN_FLIGHT);
            }
            Claim::AlreadyCompleted(done) => {
                if !done.card_updated
                    && self
                        .disable_card_button(&interaction, verdict_id, done.button_label)
                        .await
                {
                    self.state.mark_card_updated(verdict_id);
                }
                tracing::info!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    result = "already_revoked",
                    "Scam-Revoke-Klick"
                );
                let text = match done.still_banned_message {
                    Some(message) => format!("{MSG_ALREADY_REVOKED}\n{message}"),
                    None => MSG_ALREADY_REVOKED.to_string(),
                };
                return BridgeReply::ephemeral_text(text);
            }
        };

        match client.revoke_scam_verdict(verdict_id).await {
            ScamRevokeApiOutcome::Revoked(success) => {
                let (mut text, button_label, unban_open) = format_revoked_reply(&success);
                claim_guard.mark_completed(CompletedRevoke {
                    button_label,
                    still_banned_message: unban_open.then(|| text.clone()),
                    card_updated: false,
                });
                let card_updated = self
                    .disable_card_button(&interaction, verdict_id, button_label)
                    .await;
                if card_updated {
                    self.state.mark_card_updated(verdict_id);
                } else {
                    text.push('\n');
                    text.push_str(MSG_CARD_UPDATE_FAILED);
                }
                tracing::info!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    was_banned = ?success.was_banned,
                    unbanned = success.unbanned,
                    card_updated,
                    result = "revoked",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(text)
            }
            ScamRevokeApiOutcome::NotFound { message } => {
                tracing::info!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    result = "not_found",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(message.unwrap_or_else(|| MSG_NOT_FOUND.to_string()))
            }
            ScamRevokeApiOutcome::Unavailable => {
                tracing::warn!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    result = "unavailable",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(MSG_UNAVAILABLE)
            }
            ScamRevokeApiOutcome::Unauthorized => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    result = "unauthorized",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(MSG_UNAUTHORIZED)
            }
            ScamRevokeApiOutcome::Rejected { status } => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    status,
                    result = "rejected",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(MSG_REJECTED)
            }
            ScamRevokeApiOutcome::Unknown { detail } => {
                tracing::error!(
                    actor_id = interaction.user_id,
                    verdict_id,
                    %detail,
                    result = "unknown",
                    "Scam-Revoke-Klick"
                );
                BridgeReply::ephemeral_text(MSG_UNKNOWN)
            }
        }
    }
}

pub fn register(
    router: &mut InteractionRouter,
    client: Option<Arc<TwitchApiClient>>,
    adapter: Arc<DiscordAdapter>,
    expected_guild_id: u64,
) {
    let client: Option<Arc<dyn ScamRevokeClient>> =
        client.map(|inner| inner as Arc<dyn ScamRevokeClient>);
    let card_editor: Arc<dyn ScamRevokeCardEditor> = adapter;
    router.on_prefix(
        SCAM_REVOKE_PREFIX,
        Arc::new(ScamRevokeHandler::new(
            client,
            card_editor,
            expected_guild_id,
        )),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    const TEST_GUILD_ID: u64 = 1_289_721_245_281_292_288;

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
    impl ScamRevokeCardEditor for RecordingEditor {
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

    struct BlockingClient {
        calls: AtomicUsize,
        entered: Notify,
        release: Notify,
    }

    impl BlockingClient {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                entered: Notify::new(),
                release: Notify::new(),
            })
        }
    }

    #[async_trait::async_trait]
    impl ScamRevokeClient for BlockingClient {
        async fn revoke_scam_verdict(&self, _verdict_id: i64) -> ScamRevokeApiOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_waiters();
            self.release.notified().await;
            ScamRevokeApiOutcome::Revoked(ScamRevokeSuccess {
                channel_login: "streamer".to_string(),
                chatter_login: "scammer".to_string(),
                was_banned: Some(true),
                unbanned: true,
                message: None,
            })
        }
    }

    fn mod_click(custom_id: &str) -> BridgeInteraction {
        BridgeInteraction {
            custom_id: custom_id.to_string(),
            user_id: 99,
            guild_id: TEST_GUILD_ID,
            channel_id: 500,
            message_id: Some(700),
            member_present: true,
            author_can_moderate_members: true,
            ..BridgeInteraction::default()
        }
    }

    async fn mock_revoke_server(
        status: axum::http::StatusCode,
        body: String,
    ) -> (
        String,
        Arc<Mutex<Vec<(String, Value)>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = received.clone();
        let app = axum::Router::new().route(
            "/internal/twitch/v1/scam-guard/revoke",
            axum::routing::post(
                move |headers: axum::http::HeaderMap, raw: axum::Json<Value>| {
                    let rec = rec.clone();
                    let body = body.clone();
                    async move {
                        let token = headers
                            .get("X-Internal-Token")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        rec.lock().expect("lock").push((token, raw.0));
                        (status, body)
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
        (format!("http://{addr}"), received, server)
    }

    #[test]
    fn custom_id_parsing_accepts_only_positive_integers() {
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:42"), Some(42));
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:0"), None);
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:-1"), None);
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:"), None);
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:abc"), None);
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke:42:extra"), None);
        assert_eq!(parse_scam_revoke_custom_id("scam-revoke: 42"), None);
        assert_eq!(parse_scam_revoke_custom_id("other:42"), None);
    }

    #[tokio::test]
    async fn unauthorized_and_incomplete_clicks_fail_closed_without_calling_twitch() {
        let (url, received, server) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "ch",
                "chatter_login": "u",
                "was_banned": true,
                "unbanned": true
            })
            .to_string(),
        )
        .await;
        let client: Arc<dyn ScamRevokeClient> =
            TwitchApiClient::new(url, "secret-token", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);

        let cases = vec![
            BridgeInteraction {
                custom_id: "scam-revoke:42".to_string(),
                guild_id: TEST_GUILD_ID,
                member_present: true,
                ..BridgeInteraction::default()
            },
            BridgeInteraction {
                custom_id: "scam-revoke:42".to_string(),
                guild_id: TEST_GUILD_ID,
                member_present: true,
                author_can_manage_messages: true,
                author_can_manage_roles: true,
                author_can_manage_channels: true,
                ..BridgeInteraction::default()
            },
            BridgeInteraction {
                custom_id: "scam-revoke:42".to_string(),
                guild_id: TEST_GUILD_ID,
                member_present: false,
                author_can_moderate_members: true,
                ..BridgeInteraction::default()
            },
            BridgeInteraction {
                custom_id: "scam-revoke:42".to_string(),
                guild_id: 0,
                member_present: true,
                author_can_ban_members: true,
                ..BridgeInteraction::default()
            },
            BridgeInteraction {
                custom_id: "scam-revoke:42".to_string(),
                guild_id: TEST_GUILD_ID + 1,
                member_present: true,
                author_can_ban_members: true,
                ..BridgeInteraction::default()
            },
        ];

        for interaction in cases {
            let reply = handler.handle(interaction).await;
            assert!(reply.ephemeral);
            assert_eq!(reply.content.as_deref(), Some(MSG_DENIED));
        }

        let zero_guild_handler = ScamRevokeHandler::new(
            Some(TwitchApiClient::new(
                "http://127.0.0.1:9",
                "secret-token",
                Duration::from_secs(1),
            )),
            editor.clone(),
            0,
        );
        let reply = zero_guild_handler.handle(mod_click("scam-revoke:42")).await;
        assert_eq!(reply.content.as_deref(), Some(MSG_DENIED));

        assert!(received.lock().expect("lock").is_empty());
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn revoke_success_sends_contract_payload_and_disables_button() {
        let (url, received, server) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "streamer_a",
                "chatter_login": "chatter_b",
                "was_banned": true,
                "unbanned": true
            })
            .to_string(),
        )
        .await;
        let client: Arc<dyn ScamRevokeClient> =
            TwitchApiClient::new(url, "internal-secret", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);

        let reply = handler.handle(mod_click("scam-revoke:42")).await;

        assert!(reply.ephemeral);
        let text = reply.content.expect("reply text");
        assert!(text.contains("`chatter_b`"));
        assert!(text.contains("`streamer_a`"));
        assert!(text.contains("auf Twitch entbannt"));

        let sent = received.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "internal-secret");
        assert_eq!(sent[0].1, json!({"verdictId": 42}));

        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].0, 500);
        assert_eq!(edits[0].1, 700);
        let button = &edits[0].2[0]["components"][0];
        assert_eq!(button["label"], BUTTON_LABEL_REVOKED);
        assert_eq!(button["disabled"], true);
        assert_eq!(button["custom_id"], "scam-revoke:42");
        server.abort();
    }

    #[tokio::test]
    async fn revoke_shows_server_message_when_unbanned_is_false() {
        let server_message = "Der Fall ist zurückgenommen, aber Twitch hat den Unban abgelehnt. Der Account ist dort weiter gebannt. Prüf die Moderator-Rechte des Bots oder entbanne selbst mit /unban.";
        let (url, _received, server) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "streamer_a",
                "chatter_login": "chatter_b",
                "was_banned": true,
                "unbanned": false,
                "message": server_message
            })
            .to_string(),
        )
        .await;
        let client: Arc<dyn ScamRevokeClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);

        let mut click = mod_click("scam-revoke:77");
        click.author_can_moderate_members = false;
        click.author_can_ban_members = true;

        let reply = handler.handle(click).await;

        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(server_message));

        let edits = editor.edits();
        assert_eq!(edits.len(), 1);
        let button = &edits[0].2[0]["components"][0];
        assert_eq!(button["label"], BUTTON_LABEL_UNBAN_OPEN);
        assert_eq!(button["disabled"], true);
        server.abort();
    }

    #[tokio::test]
    async fn revoke_503_reports_unreadable_and_allows_retry() {
        let (url, received, server) = mock_revoke_server(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": {"code": "service_unavailable", "message": "unavailable"}}).to_string(),
        )
        .await;
        let client: Arc<dyn ScamRevokeClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);

        let first = handler.handle(mod_click("scam-revoke:88")).await;
        let second = handler.handle(mod_click("scam-revoke:88")).await;

        assert_eq!(first.content.as_deref(), Some(MSG_UNAVAILABLE));
        assert_eq!(second.content.as_deref(), Some(MSG_UNAVAILABLE));
        assert_eq!(received.lock().expect("lock").len(), 2);
        assert!(editor.edits().is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn unknown_outcomes_are_reported_as_unknown_without_disabling_button() {
        let (url_500, _, server_500) = mock_revoke_server(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "boom".to_string(),
        )
        .await;
        let (url_bad_json, _, server_bad_json) =
            mock_revoke_server(axum::http::StatusCode::OK, "not-json".to_string()).await;
        let (url_missing_unbanned, _, server_missing_unbanned) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({"status": "revoked"}).to_string(),
        )
        .await;

        let editor = Arc::new(RecordingEditor::default());
        for url in [
            url_500,
            url_bad_json,
            url_missing_unbanned,
            "http://127.0.0.1:9".to_string(),
        ] {
            let client: Arc<dyn ScamRevokeClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(1));
            let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);
            let reply = handler.handle(mod_click("scam-revoke:91")).await;
            assert!(reply.ephemeral);
            assert_eq!(reply.content.as_deref(), Some(MSG_UNKNOWN));
        }

        assert!(editor.edits().is_empty());
        server_500.abort();
        server_bad_json.abort();
        server_missing_unbanned.abort();
    }

    #[tokio::test]
    async fn double_click_in_flight_and_after_completion_calls_twitch_only_once() {
        let blocking = BlockingClient::new();
        let editor = Arc::new(RecordingEditor::default());
        let handler = Arc::new(ScamRevokeHandler::new(
            Some(blocking.clone()),
            editor.clone(),
            TEST_GUILD_ID,
        ));

        let entered = blocking.entered.notified();
        let first_handler = handler.clone();
        let first_task =
            tokio::spawn(async move { first_handler.handle(mod_click("scam-revoke:105")).await });
        entered.await;

        let concurrent = handler.handle(mod_click("scam-revoke:105")).await;
        assert_eq!(concurrent.content.as_deref(), Some(MSG_IN_FLIGHT));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);

        blocking.release.notify_waiters();
        let first_reply = first_task.await.expect("first task");
        assert!(first_reply
            .content
            .expect("first text")
            .contains("auf Twitch entbannt"));

        let after_done = handler.handle(mod_click("scam-revoke:105")).await;
        assert_eq!(after_done.content.as_deref(), Some(MSG_ALREADY_REVOKED));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 1);
        assert_eq!(editor.edits().len(), 1);
    }

    #[tokio::test]
    async fn card_edit_failure_reports_note_and_retries_button_without_second_twitch_call() {
        let (url, received, server) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "streamer_a",
                "chatter_login": "chatter_b",
                "was_banned": true,
                "unbanned": false,
                "message": "Noch gebannt."
            })
            .to_string(),
        )
        .await;
        let client: Arc<dyn ScamRevokeClient> =
            TwitchApiClient::new(url, "tok", Duration::from_secs(5));
        let editor = Arc::new(RecordingEditor::default());
        editor.set_fail(true);
        let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);

        let first = handler.handle(mod_click("scam-revoke:202")).await;
        let first_text = first.content.expect("first");
        assert!(first_text.contains("Noch gebannt."));
        assert!(first_text.contains(MSG_CARD_UPDATE_FAILED));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert!(editor.edits().is_empty());

        editor.set_fail(false);
        let second = handler.handle(mod_click("scam-revoke:202")).await;
        let second_text = second.content.expect("second");
        assert!(second_text.contains(MSG_ALREADY_REVOKED));
        assert!(second_text.contains("Noch gebannt."));
        assert_eq!(received.lock().expect("lock").len(), 1);
        assert_eq!(editor.edits().len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn missing_twitch_client_acknowledges_without_panicking() {
        let editor = Arc::new(RecordingEditor::default());
        let handler = ScamRevokeHandler::new(None, editor.clone(), TEST_GUILD_ID);

        let reply = handler.handle(mod_click("scam-revoke:55")).await;
        assert!(reply.ephemeral);
        assert_eq!(reply.content.as_deref(), Some(MSG_NOT_CONFIGURED));
        assert!(editor.edits().is_empty());
    }

    #[tokio::test]
    async fn not_found_and_4xx_leave_button_active_and_report_honestly() {
        let (url_not_found, _, server_not_found) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "not_found",
                "channel_login": "",
                "chatter_login": "",
                "was_banned": false,
                "unbanned": false
            })
            .to_string(),
        )
        .await;
        let (url_unauth, _, server_unauth) = mock_revoke_server(
            axum::http::StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}).to_string(),
        )
        .await;
        let (url_bad_req, _, server_bad_req) = mock_revoke_server(
            axum::http::StatusCode::BAD_REQUEST,
            json!({"error": "bad_request"}).to_string(),
        )
        .await;

        let editor = Arc::new(RecordingEditor::default());
        for (url, expected) in [
            (url_not_found, MSG_NOT_FOUND),
            (url_unauth, MSG_UNAUTHORIZED),
            (url_bad_req, MSG_REJECTED),
        ] {
            let client: Arc<dyn ScamRevokeClient> =
                TwitchApiClient::new(url, "tok", Duration::from_secs(5));
            let handler = ScamRevokeHandler::new(Some(client), editor.clone(), TEST_GUILD_ID);
            let reply = handler.handle(mod_click("scam-revoke:303")).await;
            assert!(reply.ephemeral);
            assert_eq!(reply.content.as_deref(), Some(expected));
        }

        assert!(editor.edits().is_empty());
        server_not_found.abort();
        server_unauth.abort();
        server_bad_req.abort();
    }

    #[tokio::test]
    async fn unbanned_false_without_message_handles_suggestion_and_still_banned_distinctly() {
        let (url_suggested, _, server_suggested) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "streamer_a",
                "chatter_login": "chatter_b",
                "was_banned": false,
                "unbanned": false
            })
            .to_string(),
        )
        .await;
        let (url_still_banned, _, server_still_banned) = mock_revoke_server(
            axum::http::StatusCode::OK,
            json!({
                "status": "revoked",
                "channel_login": "streamer_a",
                "chatter_login": "chatter_b",
                "was_banned": true,
                "unbanned": false
            })
            .to_string(),
        )
        .await;

        let editor_suggested = Arc::new(RecordingEditor::default());
        let suggested_handler = ScamRevokeHandler::new(
            Some(TwitchApiClient::new(
                url_suggested,
                "tok",
                Duration::from_secs(5),
            )),
            editor_suggested.clone(),
            TEST_GUILD_ID,
        );
        let reply = suggested_handler.handle(mod_click("scam-revoke:401")).await;
        assert!(reply
            .content
            .expect("text")
            .contains("kein aktiver Twitch-Ban"));
        assert_eq!(
            editor_suggested.edits()[0].2[0]["components"][0]["label"],
            BUTTON_LABEL_REVOKED
        );

        let editor_banned = Arc::new(RecordingEditor::default());
        let banned_handler = ScamRevokeHandler::new(
            Some(TwitchApiClient::new(
                url_still_banned,
                "tok",
                Duration::from_secs(5),
            )),
            editor_banned.clone(),
            TEST_GUILD_ID,
        );
        let reply = banned_handler.handle(mod_click("scam-revoke:402")).await;
        assert_eq!(reply.content.as_deref(), Some(MSG_STILL_BANNED_FALLBACK));
        assert_eq!(
            editor_banned.edits()[0].2[0]["components"][0]["label"],
            BUTTON_LABEL_UNBAN_OPEN
        );

        server_suggested.abort();
        server_still_banned.abort();
    }

    #[tokio::test]
    async fn cancelled_in_flight_click_releases_lock_for_next_attempt() {
        let blocking = BlockingClient::new();
        let editor = Arc::new(RecordingEditor::default());
        let handler = Arc::new(ScamRevokeHandler::new(
            Some(blocking.clone()),
            editor.clone(),
            TEST_GUILD_ID,
        ));

        let entered = blocking.entered.notified();
        let first_handler = handler.clone();
        let first_task =
            tokio::spawn(async move { first_handler.handle(mod_click("scam-revoke:505")).await });
        entered.await;
        first_task.abort();
        let _ = first_task.await;

        let next_entered = blocking.entered.notified();
        let second_handler = handler.clone();
        let second_task =
            tokio::spawn(async move { second_handler.handle(mod_click("scam-revoke:505")).await });
        next_entered.await;
        blocking.release.notify_waiters();

        let reply = second_task.await.expect("second task");
        assert!(reply
            .content
            .expect("reply text")
            .contains("auf Twitch entbannt"));
        assert_eq!(blocking.calls.load(Ordering::SeqCst), 2);
        assert_eq!(editor.edits().len(), 1);
    }

    #[tokio::test]
    async fn router_resolves_scam_revoke_prefix_registered_by_register() {
        let mut router = InteractionRouter::new();
        let adapter = DiscordAdapter::new("synthetic-unused-token");
        register(&mut router, None, adapter, TEST_GUILD_ID);

        let handler = router
            .resolve_component("scam-revoke:42")
            .expect("scam-revoke handler registered");
        let reply = handler.handle(mod_click("scam-revoke:42")).await;
        assert_eq!(reply.content.as_deref(), Some(MSG_NOT_CONFIGURED));
    }
}
