//! Steam-Bridge — Port von `cogs/steam_bridge.py`.
//!
//! Keine Business-Logik: Discord-Ereignisse gehen als JSON an den
//! Rust-Steam-Bot, dessen Antwort (`reply_text`/`reply_embed`/`ephemeral`/
//! `link_button`/`buttons`) wird als Discord-Antwort gerendert. Einzige
//! lokale UI: das Freundescode-Modal.

use std::sync::Arc;
use std::time::Duration;

use dl_central_db::kv;
use dl_core::runtime_config;
use dl_discord::interactions::{ChannelMessage, ModalField, ModalSpec};
use dl_discord::{
    BridgeInteraction, BridgeReply, ChannelSender, CommandSpec, Dispatcher, ImmediateDefer,
    InteractionHandler, InteractionRouter, MemberEvent, ResponseMessageHook,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

pub const DEFAULT_API_URL: &str = "http://127.0.0.1:8783";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
const RANKCHECK_FORWARD_TIMEOUT: Duration = Duration::from_secs(120);

/// `/invite` wartet steam-seitig synchron auf ZWEI Steam-Tasks (erst der
/// Freundschafts-Check, dann der Invite), jeder mit bis zu 45 s Budget.
/// Der Bridge-Timeout muss echt darüber liegen. Bei den ursprünglichen 30 s
/// brach die Bridge mitten im Vorgang ab, während der Invite-Task bei Steam
/// weiterlief: der Admin sah einen Fehler, die Einladung ging trotzdem raus,
/// und der Poller schickte sie später ein zweites Mal.
pub const INVITE_FORWARD_TIMEOUT_SECS: u64 = 120;
pub const STEAM_BOT_FRIEND_CODE: u32 = 820_142_646;
/// Worst Case auf der Steam-Seite: `steam-flows::invite::TASK_WAIT` (45 s) mal
/// die zwei Tasks, die `/invite` nacheinander abwartet. Liegt drüben in einem
/// anderen Repo, deshalb hier als Vertrag festgehalten statt importiert.
const STEAM_INVITE_WORST_CASE_SECS: u64 = 45 * 2;

// Der Vertrag gilt zur Compile-Zeit: wer das Bridge-Timeout senkt oder das
// Steam-Budget hebt, bekommt keinen roten Test, sondern gar kein Binary.
const _: () = assert!(
    INVITE_FORWARD_TIMEOUT_SECS > STEAM_INVITE_WORST_CASE_SECS,
    "Bridge-Timeout für /invite liegt unter dem Steam-Worst-Case: die Bridge \
     bricht ab, während der Invite-Task bei Steam noch läuft"
);

/// custom_ids der persistenten Panels (inkl. Legacy-IDs alter Posts).
pub const PANEL_CUSTOM_IDS: [&str; 8] = [
    "steam_link_panel:open",
    "steam_link_panel:friend_code",
    "steam_link_panel:rankcheck",
    "linkpanel_friend_code",
    "linkpanel_rank_check",
    "steam_link_panel:unlink",
    "steam_link_panel:unlink:confirm",
    "steam_link_panel:refriend",
];

/// Präfix aller Plus-Panel-Buttons. Anders als beim Link-Panel steht hier
/// keine feste Liste: `slot_add`/`slot_remove` tragen die SteamID64 im
/// custom_id, die Menge ist also erst zur Laufzeit bekannt. Deshalb eine
/// Präfix-Route.
///
/// Der Wert ist der Vertrag mit `steam_flows::plus::panel::CUSTOM_ID_PREFIX`
/// im Steam-Bot-Repo; dort erkennt der Handler seine Aktionen am selben
/// Präfix. Zwei Repos, eine Zeichenkette — wer sie hier ändert, muss sie dort
/// mitändern, sonst laufen die Klicks ins Leere.
pub const PLUS_CUSTOM_ID_PREFIX: &str = dl_discord::STEAM_PLUS_PREFIX;

const FRIEND_CODE_MODAL_IDS: [&str; 2] = ["steam_link_panel:friend_code", "linkpanel_friend_code"];
const RANKCHECK_IDS: [&str; 2] = ["steam_link_panel:rankcheck", "linkpanel_rank_check"];
const FRIEND_CODE_MODAL_CUSTOM_ID: &str = dl_discord::STEAM_FRIEND_CODE_MODAL_CUSTOM_ID;
const FRIEND_CODE_SUBMIT_CUSTOM_ID: &str = "steam_link_panel:friend_code:submit";
pub const STEAM_PANEL_KV_NS: &str = "steam_link_panel";
pub const STEAM_PANEL_KV_KEY: &str = "panel_ref";
pub const RANG_GUIDE_OWNED_CHANNEL_ID: u64 = 1_398_021_105_339_334_666;

fn steam_panel_write_blocked(channel_id: u64) -> bool {
    channel_id == RANG_GUIDE_OWNED_CHANNEL_ID
}
pub const BRD09_STEAM_PANEL_POSTED_MSG: &str = "✅ Steam-Panel gepostet.";
pub const BRD09_STEAM_PANEL_MESSAGE_ID_OPTION_DESC: &str =
    "ID einer bestehenden Message, die editiert werden soll (optional)";

fn component_forward_timeout(custom_id: &str) -> Duration {
    if RANKCHECK_IDS.contains(&custom_id) {
        RANKCHECK_FORWARD_TIMEOUT
    } else {
        DEFAULT_TIMEOUT
    }
}

const POSTED_IN_CHANNEL_MSG: &str = "✅ Antwort im Kanal gepostet.";

const MSG_STEAM_UNREACHABLE: &str =
    "Der Steam-Bot ist gerade nicht erreichbar. Es wurde nichts geändert. Bitte versuch es gleich noch einmal.";
const MSG_STEAM_UNAUTHORIZED: &str =
    "Die interne Anmeldung am Steam-Bot wurde abgelehnt. Bitte melde das einem Admin.";
const MSG_STEAM_REJECTED: &str =
    "Die Anfrage wurde vom Steam-Bot abgelehnt. Es wurde nichts geändert.";
const MSG_STEAM_UNKNOWN: &str = "Ob die Aktion geklappt hat, ist nicht bekannt. Der Steam-Bot hat nicht rechtzeitig oder nicht lesbar geantwortet. Bitte prüfe den aktuellen Stand, bevor du es noch einmal versuchst.";
const MSG_STEAM_PANEL_CONTENT_FAILED: &str = "Der Inhalt für das Panel konnte gerade nicht geladen werden. Es wurde kein Panel gepostet oder geändert. Bitte versuch es gleich noch einmal.";
const MSG_STEAM_PANEL_REF_LOAD_FAILED: &str = "Die gespeicherte Panel-Referenz konnte gerade nicht geladen werden. Es wurde kein neues Panel gepostet. Bitte versuch es gleich noch einmal.";
const MSG_STEAM_PANEL_GUIDE_CHANNEL: &str = "In diesem Channel steht der Rang-Guide. Hier wird kein Steam-Panel gepostet oder geändert. Bitte nutz dafür einen anderen Channel.";

#[derive(Debug, Clone, PartialEq)]
pub enum SteamEventOutcome {
    Ok(Value),
    Unauthorized,
    Rejected { status: u16 },
    Unreachable { detail: String },
    Unknown { detail: String },
}

/// Admin-Text-Kommandos (Prefix !), die an den Steam-Bot durchgereicht werden.
const ADMIN_COMMANDS: [&str; 6] = [
    "!steam_status",
    "!steam_friend_request",
    "!steam_lobby_convar",
    "!steam_lobby_apply",
    "!steam_lobby_event",
    "!steam_lobby_events",
];

// ── HTTP-Client ────────────────────────────────────────────────────────────

fn http_client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_millis(
            runtime_config::INTERNAL_API_CONNECT_TIMEOUT_MS,
        ))
        .pool_idle_timeout(Duration::from_millis(
            runtime_config::HTTP_POOL_IDLE_TIMEOUT_MS,
        ))
}

pub struct SteamBotClient {
    pub(crate) http: reqwest::Client,
    pub(crate) operating_http: Option<reqwest::Client>,
    pub(crate) base_url: String,
    pub(crate) token: Option<String>,
}

impl SteamBotClient {
    /// ENVs wie das Original: STEAM_BOT_API_URL + Token-Kette
    /// TWITCH_INTERNAL_API_TOKEN → MASTER_BROKER_TOKEN → MAIN_BOT_INTERNAL_TOKEN.
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Arc<Self> {
        let get = |key: &str| {
            lookup(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let base_url = get("STEAM_BOT_API_URL").unwrap_or_else(|| DEFAULT_API_URL.to_string());
        let token = get("TWITCH_INTERNAL_API_TOKEN")
            .or_else(|| get("MASTER_BROKER_TOKEN"))
            .or_else(|| get("MAIN_BOT_INTERNAL_TOKEN"));
        Self::new(base_url, token)
    }

    pub fn new(base_url: impl Into<String>, token: Option<String>) -> Arc<Self> {
        Arc::new(Self {
            http: http_client_builder().build().unwrap_or_default(),
            operating_http: http_client_builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token,
        })
    }

    pub async fn post_event_outcome(
        &self,
        kind: &str,
        data: Map<String, Value>,
        timeout: Duration,
    ) -> SteamEventOutcome {
        let url = format!("{}/events/discord", self.base_url);
        let mut payload = Map::new();
        payload.insert("kind".into(), json!(kind));
        payload.extend(data);

        let mut request = self.http.post(&url).json(&payload).timeout(timeout);
        if let Some(token) = &self.token {
            request = request.header("X-Internal-Token", token);
        }
        match request.send().await {
            Ok(response) => {
                let status = response.status();
                if status == reqwest::StatusCode::UNAUTHORIZED
                    || status == reqwest::StatusCode::FORBIDDEN
                {
                    tracing::error!(%url, %status, "steam-bridge: interne Anmeldung abgelehnt");
                    return SteamEventOutcome::Unauthorized;
                }
                if status.is_client_error() {
                    let body = response.text().await.unwrap_or_default();
                    tracing::warn!(
                        %url,
                        %status,
                        body = %body.chars().take(200).collect::<String>(),
                        "steam-bridge: Anfrage vom Steam-Bot abgelehnt"
                    );
                    return SteamEventOutcome::Rejected {
                        status: status.as_u16(),
                    };
                }
                if status != reqwest::StatusCode::OK {
                    let body = response.text().await.unwrap_or_default();
                    tracing::warn!(
                        %url,
                        %status,
                        body = %body.chars().take(200).collect::<String>(),
                        "steam-bridge: unerwarteter HTTP-Status vom Steam-Bot"
                    );
                    return SteamEventOutcome::Unknown {
                        detail: format!("HTTP {}", status.as_u16()),
                    };
                }
                match response.json::<Value>().await {
                    Ok(value) if value.is_object() => SteamEventOutcome::Ok(value),
                    Ok(_) => {
                        tracing::warn!(%url, "steam-bridge: unerwartetes JSON-Format vom Steam-Bot");
                        SteamEventOutcome::Unknown {
                            detail: "unexpected json root".to_string(),
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%url, %err, "steam-bridge: Antwort-JSON nicht lesbar");
                        SteamEventOutcome::Unknown {
                            detail: err.to_string(),
                        }
                    }
                }
            }
            Err(err) if err.is_connect() && !err.is_timeout() => {
                tracing::warn!(%url, %err, "steam-bridge: Steam-Bot nicht erreichbar");
                SteamEventOutcome::Unreachable {
                    detail: err.to_string(),
                }
            }
            Err(err) => {
                tracing::warn!(%url, %err, "steam-bridge: Antwort vom Steam-Bot ausgeblieben");
                SteamEventOutcome::Unknown {
                    detail: err.to_string(),
                }
            }
        }
    }

    pub async fn post_voice_return(&self, user_id: u64) {
        let mut data = Map::new();
        data.insert("voice_return".into(), json!({ "user_id": user_id }));
        let _ = self
            .post_event_outcome("voice_return", data, DEFAULT_TIMEOUT)
            .await;
    }

    fn interaction_payload(interaction: &BridgeInteraction, custom_id: &str) -> Map<String, Value> {
        let mut inner = Map::new();
        inner.insert("custom_id".into(), json!(custom_id));
        inner.insert("user_id".into(), json!(interaction.user_id));
        inner.insert("guild_id".into(), json!(interaction.guild_id));
        inner.insert("channel_id".into(), json!(interaction.channel_id));
        if !interaction.values.is_empty() {
            inner.insert("values".into(), json!(interaction.values));
        }
        let discord_name = if interaction.author_display_name.trim().is_empty() {
            &interaction.author_name
        } else {
            &interaction.author_display_name
        };
        inner.insert("data".into(), json!({ "discord_name": discord_name }));
        let mut data = Map::new();
        data.insert("interaction".into(), Value::Object(inner));
        data
    }

    /// Slash-Command-Wire-Objekt (Vertrag: data.name + data.options.<key>).
    fn slash_payload(
        interaction: &BridgeInteraction,
        name: &str,
        options: Option<Map<String, Value>>,
    ) -> Map<String, Value> {
        Self::slash_event_payload(interaction.user_id, interaction.guild_id, name, options)
    }

    fn slash_event_payload(
        user_id: u64,
        guild_id: u64,
        name: &str,
        options: Option<Map<String, Value>>,
    ) -> Map<String, Value> {
        let mut command_data = Map::new();
        command_data.insert("name".into(), json!(name));
        if let Some(options) = options.filter(|o| !o.is_empty()) {
            command_data.insert("options".into(), Value::Object(options));
        }
        let mut inner = Map::new();
        inner.insert("custom_id".into(), json!(""));
        inner.insert("user_id".into(), json!(user_id));
        inner.insert("guild_id".into(), json!(guild_id));
        inner.insert("data".into(), Value::Object(command_data));
        let mut data = Map::new();
        data.insert("interaction".into(), Value::Object(inner));
        data
    }

    pub async fn invite_from_bot(
        &self,
        bot_id: u64,
        guild_id: u64,
        friend_code: &str,
        target_id: u64,
    ) -> Result<String, String> {
        if bot_id == 0 {
            return Err("Die Discord-ID des Bots fehlt".into());
        }
        let options = Map::from_iter([
            ("freundescode".into(), json!(friend_code)),
            ("user".into(), json!(target_id)),
        ]);
        let payload = Self::slash_event_payload(bot_id, guild_id, "invite", Some(options));
        match self
            .post_event_outcome(
                "slash_command",
                payload,
                Duration::from_secs(INVITE_FORWARD_TIMEOUT_SECS),
            )
            .await
        {
            SteamEventOutcome::Ok(value) => value
                .get("reply_text")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| MSG_STEAM_UNKNOWN.to_string()),
            SteamEventOutcome::Unreachable { .. } => Err(MSG_STEAM_UNREACHABLE.to_string()),
            SteamEventOutcome::Unauthorized => Err(MSG_STEAM_UNAUTHORIZED.to_string()),
            SteamEventOutcome::Rejected { .. } => Err(MSG_STEAM_REJECTED.to_string()),
            SteamEventOutcome::Unknown { .. } => Err(MSG_STEAM_UNKNOWN.to_string()),
        }
    }

    pub async fn fetch_steam_link_url(&self, user_id: u64) -> Option<String> {
        let mut inner = Map::new();
        inner.insert("custom_id".into(), json!("steam_link_panel:open"));
        inner.insert("user_id".into(), json!(user_id));
        inner.insert("guild_id".into(), json!(0));
        inner.insert("channel_id".into(), json!(0));
        let mut data = Map::new();
        data.insert("interaction".into(), Value::Object(inner));
        let SteamEventOutcome::Ok(result) = self
            .post_event_outcome("interaction", data, DEFAULT_TIMEOUT)
            .await
        else {
            return None;
        };
        result
            .get("link_button")
            .and_then(|b| b.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|url| !url.is_empty())
    }
}

fn render(outcome: SteamEventOutcome) -> BridgeReply {
    let result = match outcome {
        SteamEventOutcome::Ok(result) => result,
        SteamEventOutcome::Unreachable { .. } => {
            return BridgeReply::ephemeral_text(MSG_STEAM_UNREACHABLE);
        }
        SteamEventOutcome::Unauthorized => {
            return BridgeReply::ephemeral_text(MSG_STEAM_UNAUTHORIZED);
        }
        SteamEventOutcome::Rejected { .. } => {
            return BridgeReply::ephemeral_text(MSG_STEAM_REJECTED);
        }
        SteamEventOutcome::Unknown { .. } => {
            return BridgeReply::ephemeral_text(MSG_STEAM_UNKNOWN);
        }
    };

    let ephemeral = result
        .get("ephemeral")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let content = result
        .get("reply_text")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let embeds = result
        .get("reply_embed")
        .and_then(Value::as_object)
        .filter(|embed| !embed.is_empty())
        .map(|embed| vec![Value::Object(embed.clone())])
        .unwrap_or_default();
    let components = build_components(&result);
    let post_in_channel = result
        .get("post_in_channel")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    if post_in_channel && content.is_some() {
        return BridgeReply {
            channel_message: Some(ChannelMessage {
                target_channel_id: None,
                content,
                embeds,
                components,
                edit_message_id: None,
                confirmation: POSTED_IN_CHANNEL_MSG.to_string(),
                response_message_hook: None,
            }),
            ephemeral: true,
            ..BridgeReply::default()
        };
    }

    if content.is_none() && embeds.is_empty() && components.is_none() {
        return BridgeReply::ephemeral_text(MSG_STEAM_UNKNOWN);
    }

    BridgeReply {
        content,
        embeds,
        components,
        ephemeral,
        ..BridgeReply::default()
    }
}

fn admin_command_reply(outcome: &SteamEventOutcome) -> (Option<String>, Vec<Value>) {
    let failure = match outcome {
        SteamEventOutcome::Unreachable { .. } => MSG_STEAM_UNREACHABLE,
        SteamEventOutcome::Unauthorized => MSG_STEAM_UNAUTHORIZED,
        SteamEventOutcome::Rejected { .. } => MSG_STEAM_REJECTED,
        SteamEventOutcome::Unknown { .. } => MSG_STEAM_UNKNOWN,
        SteamEventOutcome::Ok(result) => {
            let content = result
                .get("reply_text")
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string);
            let embeds: Vec<Value> = result
                .get("reply_embed")
                .and_then(Value::as_object)
                .filter(|embed| !embed.is_empty())
                .map(|embed| vec![Value::Object(embed.clone())])
                .unwrap_or_default();
            if content.is_some() || !embeds.is_empty() {
                return (content, embeds);
            }
            MSG_STEAM_UNKNOWN
        }
    };
    (Some(failure.to_string()), Vec::new())
}

/// link_button + buttons → eine Action-Row (Discord-API-Format).
fn build_components(result: &Value) -> Option<Value> {
    let mut buttons: Vec<Value> = Vec::new();

    if let Some(link) = result.get("link_button").and_then(Value::as_object) {
        let url = link.get("url").and_then(Value::as_str).unwrap_or_default();
        if !url.is_empty() {
            let label = link
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("Öffnen");
            buttons.push(json!({ "type": 2, "style": 5, "label": label, "url": url }));
        }
    }

    if let Some(specs) = result.get("buttons").and_then(Value::as_array) {
        for spec in specs {
            let Some(spec) = spec.as_object() else {
                continue;
            };
            let custom_id = spec
                .get("custom_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if custom_id.is_empty() {
                continue;
            }
            let label = spec
                .get("label")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("\u{200b}");
            let style = match spec
                .get("style")
                .and_then(Value::as_str)
                .unwrap_or("secondary")
            {
                "primary" => 1,
                "success" => 3,
                "danger" => 4,
                _ => 2,
            };
            buttons.push(json!({
                "type": 2, "style": style, "label": label, "custom_id": custom_id,
            }));
        }
    }

    (!buttons.is_empty()).then(|| json!([{ "type": 1, "components": buttons }]))
}

fn friend_code_modal() -> ModalSpec {
    ModalSpec {
        custom_id: FRIEND_CODE_MODAL_CUSTOM_ID.to_string(),
        title: "Steam-Freundescode".to_string(),
        fields: vec![ModalField {
            custom_id: "friend_code".to_string(),
            label: "Freundescode".to_string(),
            placeholder: "z. B. 123456789".to_string(),
            value: None,
            required: true,
            min_length: 1,
            max_length: 32,
            paragraph: false,
        }],
    }
}

// ── Handler ────────────────────────────────────────────────────────────────

/// Button-Klicks: Freundescode-IDs öffnen das Modal, alles andere wird
/// 1:1 an den Steam-Bot weitergeleitet.
struct ForwardComponent {
    client: Arc<SteamBotClient>,
}

#[async_trait::async_trait]
impl InteractionHandler for ForwardComponent {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if FRIEND_CODE_MODAL_IDS.contains(&interaction.custom_id.as_str()) {
            return BridgeReply {
                modal: Some(friend_code_modal()),
                ..BridgeReply::default()
            };
        }
        let payload = SteamBotClient::interaction_payload(&interaction, &interaction.custom_id);
        let timeout = component_forward_timeout(&interaction.custom_id);
        let result = self
            .client
            .post_event_outcome("interaction", payload, timeout)
            .await;
        render(result)
    }
}

struct FriendCodeSubmit {
    client: Arc<SteamBotClient>,
}

#[async_trait::async_trait]
impl InteractionHandler for FriendCodeSubmit {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let code = interaction
            .options
            .get("friend_code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut with_value = interaction.clone();
        with_value.values = vec![code];
        let payload =
            SteamBotClient::interaction_payload(&with_value, FRIEND_CODE_SUBMIT_CUSTOM_ID);
        let result = self
            .client
            .post_event_outcome("interaction", payload, DEFAULT_TIMEOUT)
            .await;
        render(result)
    }
}

struct ForwardSlash {
    client: Arc<SteamBotClient>,
    wire_name: &'static str,
    passthrough_options: &'static [&'static str],
    timeout: Duration,
}

#[async_trait::async_trait]
impl InteractionHandler for ForwardSlash {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let mut options = Map::new();
        for key in self.passthrough_options {
            if let Some(value) = interaction.options.get(*key) {
                if !value.is_null() {
                    options.insert((*key).to_string(), value.clone());
                }
            }
        }
        let payload = SteamBotClient::slash_payload(&interaction, self.wire_name, Some(options));
        let result = self
            .client
            .post_event_outcome("slash_command", payload, self.timeout)
            .await;
        render(result)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SteamPanelRef {
    channel_id: u64,
    message_id: u64,
}

#[derive(Clone)]
struct SteamPanelStore {
    pool: PgPool,
}

impl SteamPanelStore {
    fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn get(&self) -> Result<Option<SteamPanelRef>, String> {
        let Some(raw) = kv::get(&self.pool, STEAM_PANEL_KV_NS, STEAM_PANEL_KV_KEY)
            .await
            .map_err(|err| err.to_string())?
        else {
            return Ok(None);
        };
        let value = serde_json::from_str::<Value>(&raw).map_err(|err| err.to_string())?;
        let channel_id = value
            .get("channel_id")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .ok_or_else(|| "invalid panel channel_id".to_string())?;
        let message_id = value
            .get("message_id")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .ok_or_else(|| "invalid panel message_id".to_string())?;
        Ok(Some(SteamPanelRef {
            channel_id,
            message_id,
        }))
    }

    async fn set(&self, channel_id: u64, message_id: u64) {
        let payload = json!({
            "channel_id": channel_id,
            "message_id": message_id,
        })
        .to_string();
        if let Err(err) = kv::set(&self.pool, STEAM_PANEL_KV_NS, STEAM_PANEL_KV_KEY, &payload).await
        {
            tracing::warn!(%err, "Steam-Panel-Referenz konnte nicht gespeichert werden");
        }
    }

    async fn clear(&self) {
        if let Err(err) = kv::delete(&self.pool, STEAM_PANEL_KV_NS, STEAM_PANEL_KV_KEY).await {
            tracing::warn!(%err, "Steam-Panel-Referenz konnte nicht gelöscht werden");
        }
    }
}

struct PersistSteamPanelRef {
    store: SteamPanelStore,
    channel_id: u64,
}

#[async_trait::async_trait]
impl ResponseMessageHook for PersistSteamPanelRef {
    async fn on_response_message(&self, message_id: u64) {
        self.store.set(self.channel_id, message_id).await;
    }
}

async fn fetch_panel_result(
    client: &Arc<SteamBotClient>,
    wire_name: &str,
    user_id: u64,
    guild_id: u64,
) -> SteamEventOutcome {
    let interaction = BridgeInteraction {
        user_id,
        guild_id,
        ..BridgeInteraction::default()
    };
    let payload = SteamBotClient::slash_payload(&interaction, wire_name, None);
    client
        .post_event_outcome("slash_command", payload, DEFAULT_TIMEOUT)
        .await
}

struct CheckRank {
    client: Arc<SteamBotClient>,
}

#[async_trait::async_trait]
impl InteractionHandler for CheckRank {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let target_id = interaction
            .options
            .get("user")
            .and_then(Value::as_u64)
            .unwrap_or(interaction.user_id);
        let mut options = Map::new();
        options.insert("target_user_id".into(), json!(target_id));
        options.insert("target_mention".into(), json!(format!("<@{target_id}>")));
        let payload = SteamBotClient::slash_payload(&interaction, "checkrank", Some(options));
        let result = self
            .client
            .post_event_outcome("slash_command", payload, Duration::from_secs(120))
            .await;
        render(result)
    }
}

struct PublishPanel {
    client: Arc<SteamBotClient>,
    wire_name: &'static str,
    panel_buttons: Value,
    confirmation: &'static str,
    panel_store: Option<SteamPanelStore>,
}

#[async_trait::async_trait]
impl InteractionHandler for PublishPanel {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let target_channel_id = interaction
            .options
            .get("channel")
            .and_then(Value::as_u64)
            .filter(|id| *id > 0)
            .unwrap_or(interaction.channel_id);
        if steam_panel_write_blocked(target_channel_id) {
            return BridgeReply::ephemeral_text(MSG_STEAM_PANEL_GUIDE_CHANNEL);
        }
        let result = match fetch_panel_result(
            &self.client,
            self.wire_name,
            interaction.user_id,
            interaction.guild_id,
        )
        .await
        {
            SteamEventOutcome::Ok(result) => result,
            SteamEventOutcome::Unknown { .. } => {
                return BridgeReply::ephemeral_text(MSG_STEAM_PANEL_CONTENT_FAILED);
            }
            other => return render(other),
        };
        let explicit_message_id = interaction
            .options
            .get("message_id")
            .and_then(|value| match value {
                Value::Number(n) => n.as_u64(),
                Value::String(s) => s.trim().parse::<u64>().ok(),
                _ => None,
            })
            .filter(|id| *id > 0);
        let stored_ref = match &self.panel_store {
            Some(store)
                if explicit_message_id.is_none() && self.wire_name == "publish_steam_panel" =>
            {
                match store.get().await {
                    Ok(panel_ref) => panel_ref,
                    Err(err) => {
                        tracing::warn!(%err, "Steam-Panel-Referenz konnte nicht geladen werden");
                        return BridgeReply::ephemeral_text(MSG_STEAM_PANEL_REF_LOAD_FAILED);
                    }
                }
            }
            _ => None,
        };
        let edit_message_id = explicit_message_id.or_else(|| {
            stored_ref
                .filter(|stored| stored.channel_id == target_channel_id)
                .map(|stored| stored.message_id)
        });
        let response_message_hook = self.panel_store.as_ref().and_then(|store| {
            (self.wire_name == "publish_steam_panel").then(|| {
                Arc::new(PersistSteamPanelRef {
                    store: store.clone(),
                    channel_id: target_channel_id,
                }) as Arc<dyn ResponseMessageHook>
            })
        });
        let content = result
            .get("reply_text")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string);
        let embeds = result
            .get("reply_embed")
            .and_then(Value::as_object)
            .filter(|embed| !embed.is_empty())
            .map(|e| vec![Value::Object(e.clone())])
            .unwrap_or_default();
        if content.is_none() && embeds.is_empty() {
            return BridgeReply::ephemeral_text(MSG_STEAM_PANEL_CONTENT_FAILED);
        }
        BridgeReply {
            channel_message: Some(ChannelMessage {
                target_channel_id: Some(target_channel_id),
                content,
                embeds,
                components: Some(self.panel_buttons.clone()),
                edit_message_id,
                confirmation: self.confirmation.to_string(),
                response_message_hook,
            }),
            ephemeral: true,
            ..BridgeReply::default()
        }
    }
}

/// Panel-Komponenten (Labels aus dem Original-Panel-Posting).
fn steam_panel_components() -> Value {
    json!([{ "type": 1, "components": [
        { "type": 2, "style": 1, "label": "🔗 Steam verknüpfen", "custom_id": "steam_link_panel:open" },
        { "type": 2, "style": 2, "label": "🔢 Freundescode eingeben", "custom_id": "steam_link_panel:friend_code" },
        { "type": 2, "style": 2, "label": "📊 Rang prüfen", "custom_id": "steam_link_panel:rankcheck" },
        { "type": 2, "style": 4, "label": "🔓 Verknüpfung entfernen", "custom_id": "steam_link_panel:unlink" },
    ]}])
}

// ── Registrierung ──────────────────────────────────────────────────────────

/// Registriert alle Steam-Bridge-Routen am InteractionRouter.
pub fn register(router: &mut InteractionRouter, client: Arc<SteamBotClient>) {
    register_inner(router, client, None);
}

pub fn register_with_pool(
    router: &mut InteractionRouter,
    client: Arc<SteamBotClient>,
    pool: PgPool,
) {
    register_inner(router, client, Some(SteamPanelStore::new(pool)));
}

pub fn register_with_db(router: &mut InteractionRouter, client: Arc<SteamBotClient>, pool: PgPool) {
    register_with_pool(router, client, pool);
}

fn register_inner(
    router: &mut InteractionRouter,
    client: Arc<SteamBotClient>,
    panel_store: Option<SteamPanelStore>,
) {
    // Persistente Panel-Buttons
    let forward = Arc::new(ForwardComponent {
        client: client.clone(),
    });
    for id in PANEL_CUSTOM_IDS {
        router.on_custom_id(id, forward.clone());
    }
    router.on_custom_id(
        FRIEND_CODE_MODAL_CUSTOM_ID,
        Arc::new(FriendCodeSubmit {
            client: client.clone(),
        }),
    );

    // Plus-Panel: eine Präfix-Route statt einer Liste, weil slot_add und
    // slot_remove die SteamID64 im custom_id tragen. Weitergeleitet wird
    // unverändert; die Antwort baut `render` aus link_button und buttons, das
    // Format ist dasselbe wie beim Link-Panel.
    router.on_prefix(PLUS_CUSTOM_ID_PREFIX, forward.clone());

    let spec = |definition: Value| CommandSpec { definition };
    let forward_slash =
        |wire_name: &'static str, passthrough: &'static [&'static str], secs: u64| {
            Arc::new(ForwardSlash {
                client: client.clone(),
                wire_name,
                passthrough_options: passthrough,
                timeout: Duration::from_secs(secs),
            })
        };

    router.on_command_with_defer(
        "account_verknüpfen",
        spec(json!({
            "name": "account_verknüpfen",
            "description": "Zeigt den Steam-OpenID-Link zur Account-Verknüpfung.",
        })),
        ImmediateDefer::Ephemeral,
        forward_slash("account_verknüpfen", &[], 15),
    );
    router.on_command_with_defer(
        "steam_rank",
        spec(json!({
            "name": "steam_rank",
            "description": "Fragt den Deadlock-Rang über die Steam PlayerCard ab.",
            "options": [{
                "type": 3, "name": "target",
                "description": "SteamID64/Vanity/Link (leer = dein eigener Account)",
                "required": false,
            }],
        })),
        ImmediateDefer::Ephemeral,
        forward_slash("steam_rank", &["target"], 60),
    );
    router.on_command_with_defer(
        "checkrank",
        spec(json!({
            "name": "checkrank",
            "description": "Prüft den Deadlock-Rang eines Discord-Users per @Mention.",
            "options": [{
                "type": 6, "name": "user",
                "description": "Discord-User (leer = du selbst)",
                "required": false,
            }],
        })),
        ImmediateDefer::Ephemeral,
        Arc::new(CheckRank {
            client: client.clone(),
        }),
    );

    let steam_group = json!({
        "name": "steam",
        "description": "Steam-Links verwalten",
        "options": [
            { "type": 1, "name": "links", "description": "Zeigt deine gespeicherten Steam-Links." },
            { "type": 1, "name": "whoami",
              "description": "Prüft ID/Vanity/Profil-Link und zeigt Persona + SteamID.",
              "options": [{ "type": 3, "name": "steam",
                "description": "SteamID64, Vanity oder steamcommunity-Link", "required": true }] },
            { "type": 1, "name": "setprimary",
              "description": "Markiert einen verknüpften Steam-Account als Primär.",
              "options": [
                { "type": 3, "name": "steam",
                  "description": "SteamID64, Vanity oder steamcommunity-Link", "required": true },
                { "type": 3, "name": "name", "description": "Optionaler Anzeigename", "required": false },
              ] },
            { "type": 1, "name": "unlink", "description": "Entfernt einen Steam-Link.",
              "options": [{ "type": 3, "name": "steam",
                "description": "SteamID64, Vanity oder steamcommunity-Link", "required": true }] },
        ],
    });
    router.on_command_with_defer(
        "steam links",
        spec(steam_group.clone()),
        ImmediateDefer::Ephemeral,
        forward_slash("steam_links", &[], 15),
    );
    router.on_command_with_defer(
        "steam whoami",
        spec(steam_group.clone()),
        ImmediateDefer::Ephemeral,
        forward_slash("steam_whoami", &["steam"], 15),
    );
    router.on_command_with_defer(
        "steam setprimary",
        spec(steam_group.clone()),
        ImmediateDefer::Ephemeral,
        forward_slash("steam_setprimary", &["steam", "name"], 15),
    );
    router.on_command_with_defer(
        "steam unlink",
        spec(steam_group),
        ImmediateDefer::Ephemeral,
        forward_slash("steam_unlink", &["steam"], 15),
    );

    router.on_command_with_defer(
        "invite",
        spec(json!({
            "name": "invite",
            "description": "Lädt jemanden per Steam-Freundescode zum Playtest ein.",
            "options": [
                {"type": 3, "name": "freundescode", "description": "Steam-Freundescode, nur Ziffern, zum Beispiel 1852752823", "required": true},
                {"type": 6, "name": "user", "description": "Das Discord-Mitglied, das den Playtest bekommt", "required": true}
            ],
        })),
        ImmediateDefer::Ephemeral,
        forward_slash("invite", &["freundescode", "user"], INVITE_FORWARD_TIMEOUT_SECS),
    );
    for (name, description) in [
        (
            "steam_rank_sync",
            "(Admin) Synchronisiert Friend-Ranks und Rang-Rollen.",
        ),
        (
            "subrank_sync",
            "(Admin) Startet sofort den Deadlock Subrank-Auto-Sync.",
        ),
        (
            "sync_steam_friends",
            "(Admin) Synchronisiert die Steam-Freundesliste + Verified-Rollen.",
        ),
    ] {
        router.on_command_with_defer(
            name,
            spec(json!({
                "name": name,
                "description": description,
                "default_member_permissions": "8",
            })),
            ImmediateDefer::Ephemeral,
            match name {
                "steam_rank_sync" => forward_slash("steam_rank_sync", &[], 180),
                "subrank_sync" => forward_slash("subrank_sync", &[], 180),
                _ => forward_slash("sync_steam_friends", &[], 180),
            },
        );
    }
    router.on_command_with_defer(
        "publish_steam_panel",
        spec(json!({
            "name": "publish_steam_panel",
            "description": "(Admin) Steam-Verknüpfen-Panel in diesem Channel posten.",
            "default_member_permissions": "8",
            "options": [{
                "type": 3,
                "name": "message_id",
                "description": BRD09_STEAM_PANEL_MESSAGE_ID_OPTION_DESC,
                "required": false
            }],
        })),
        ImmediateDefer::Ephemeral,
        Arc::new(PublishPanel {
            client,
            wire_name: "publish_steam_panel",
            panel_buttons: steam_panel_components(),
            confirmation: BRD09_STEAM_PANEL_POSTED_MSG,
            panel_store,
        }),
    );
}

pub fn spawn_panel_restore(
    client: Arc<SteamBotClient>,
    pool: PgPool,
    adapter: Arc<dl_discord::DiscordAdapter>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let store = SteamPanelStore::new(pool);
        let panel_ref = match store.get().await {
            Ok(Some(panel_ref)) => panel_ref,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, "Steam-Panel-Referenz konnte beim Start nicht geladen werden");
                return;
            }
        };
        if steam_panel_write_blocked(panel_ref.channel_id) {
            tracing::info!(
                channel_id = panel_ref.channel_id,
                message_id = panel_ref.message_id,
                "Steam-Panel-Restore übersprungen: Kanal gehört dem Rang-Guide (rang-guide-owned-channel-skip)"
            );
            return;
        }
        let SteamEventOutcome::Ok(result) =
            fetch_panel_result(&client, "publish_steam_panel", 0, 0).await
        else {
            return;
        };
        let Some(embed) = result
            .get("reply_embed")
            .and_then(Value::as_object)
            .map(|e| Value::Object(e.clone()))
        else {
            return;
        };
        let mut body = Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), steam_panel_components());
        match adapter
            .edit_raw_public(panel_ref.channel_id, panel_ref.message_id, &body)
            .await
        {
            Ok(()) => tracing::info!(message_id = panel_ref.message_id, "Steam-Panel restored"),
            Err(err) => {
                tracing::warn!(%err, message_id = panel_ref.message_id, "Steam-Panel-Restore fehlgeschlagen");
                if should_clear_panel_ref_after_restore_error(&err) {
                    store.clear().await;
                }
            }
        }
    })
}

fn should_clear_panel_ref_after_restore_error(err: &serenity::Error) -> bool {
    should_clear_panel_ref_after_restore_status(dl_discord::dispatch::panel_edit_status_code(err))
}

fn should_clear_panel_ref_after_restore_status(status: Option<u16>) -> bool {
    dl_discord::dispatch::is_panel_edit_not_found_status(status)
}

// ── Listener (member_remove + !steam_*-Admin-Kommandos) ───────────────────

/// Meldet Server-Austritte an den Steam-Bot (on_member_remove).
pub fn spawn_member_remove_listener(
    dispatcher: &Dispatcher,
    client: Arc<SteamBotClient>,
) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_members();
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(MemberEvent::Remove {
                    guild_id, user_id, ..
                }) => {
                    let mut inner = Map::new();
                    inner.insert("guild_id".into(), json!(guild_id));
                    inner.insert("user_id".into(), json!(user_id));
                    let mut data = Map::new();
                    data.insert("member_remove".into(), Value::Object(inner));
                    let _ = client
                        .post_event_outcome("member_remove", data, DEFAULT_TIMEOUT)
                        .await;
                }
                Ok(MemberEvent::Join { .. })
                | Ok(MemberEvent::Ban { .. })
                | Ok(MemberEvent::Unban { .. })
                | Ok(MemberEvent::ScreeningCompleted { .. })
                | Ok(MemberEvent::NativeOnboardingCompleted { .. }) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "steam-bridge: Member-Events verpasst");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

/// Fängt !steam_*-Admin-Kommandos ab und leitet sie weiter.
pub fn spawn_admin_command_listener(
    dispatcher: &Dispatcher,
    client: Arc<SteamBotClient>,
    sender: Arc<dyn ChannelSender>,
) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_messages();
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "steam-bridge: Message-Events verpasst");
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            if event.guild_id.is_none() || !event.content.trim().starts_with("!steam_") {
                continue;
            }
            let content = event.content.trim();
            let mut parts = content.split_whitespace();
            let command = parts.next().unwrap_or_default().to_lowercase();
            if !ADMIN_COMMANDS.contains(&command.as_str()) || !event.author_is_admin {
                continue;
            }
            let args = parts.collect::<Vec<_>>().join(" ");

            let mut inner = Map::new();
            inner.insert(
                "name".into(),
                json!(command.trim_start_matches('!').to_string()),
            );
            inner.insert("args".into(), json!(args));
            inner.insert("invoker_id".into(), json!(event.author_id));
            let mut data = Map::new();
            data.insert("admin_command".into(), Value::Object(inner));

            let result = client
                .post_event_outcome("admin_command", data, DEFAULT_TIMEOUT)
                .await;
            let (content, embeds) = admin_command_reply(&result);
            if let Err(err) = sender
                .send_to_channel(event.channel_id, content.as_deref(), &embeds)
                .await
            {
                tracing::warn!(%err, "steam-bridge: Admin-Antwort senden fehlgeschlagen");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::Mutex;

    #[test]
    fn post_in_channel_reply_goes_to_channel_with_ephemeral_confirmation() {
        let reply = render(SteamEventOutcome::Ok(json!({
            "reply_text": "<@1> abgelehnt",
            "ephemeral": true,
            "post_in_channel": true
        })));
        assert!(reply.content.is_none());
        let message = reply.channel_message.expect("channel message");
        assert_eq!(message.content.as_deref(), Some("<@1> abgelehnt"));
        assert_eq!(message.target_channel_id, None);
        assert_eq!(message.confirmation, POSTED_IN_CHANNEL_MSG);
    }

    /// Mock-Steam-Bot: zeichnet Requests auf, antwortet vorgegeben.
    async fn mock_steam_bot(
        response: Value,
    ) -> (String, Arc<Mutex<Vec<Value>>>, tokio::task::JoinHandle<()>) {
        let received: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let received_clone = received.clone();
        let app = axum::Router::new().route(
            "/events/discord",
            axum::routing::post(move |body: axum::Json<Value>| {
                let received = received_clone.clone();
                let response = response.clone();
                async move {
                    received.lock().expect("mock lock").push(body.0);
                    axum::Json(response)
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

    fn interaction(custom_id: &str) -> BridgeInteraction {
        BridgeInteraction {
            custom_id: custom_id.to_string(),
            user_id: 42,
            author_name: "Nani".to_string(),
            author_display_name: "Nani".to_string(),
            guild_id: 7,
            channel_id: 9,
            ..BridgeInteraction::default()
        }
    }

    #[tokio::test]
    async fn lounge_invite_nutzt_denselben_slash_event_mit_bot_als_admin() {
        let response = "⏳ Für diesen Steam-Account läuft gerade schon eine Einladung.";
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": response })).await;
        let client = SteamBotClient::new(url, None);
        assert_eq!(
            client
                .invite_from_bot(99, 7, "123456789", 42)
                .await
                .expect("invite response"),
            response
        );
        assert_eq!(
            received.lock().expect("received lock").as_slice(),
            &[json!({
                "kind": "slash_command",
                "interaction": {
                    "custom_id": "", "user_id": 99, "guild_id": 7,
                    "data": { "name": "invite", "options": { "freundescode": "123456789", "user": 42 } }
                }
            })]
        );
        assert!(client.invite_from_bot(0, 7, "123456789", 42).await.is_err());
        assert_eq!(received.lock().expect("received lock").len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn lounge_invite_ohne_handler_antwort_ist_ein_fehler() {
        let (url, _, server) = mock_steam_bot(json!({})).await;
        assert!(SteamBotClient::new(url, None)
            .invite_from_bot(99, 7, "123456789", 42)
            .await
            .is_err());
        server.abort();
    }

    #[test]
    fn steam_panel_hat_unlink_button_als_vierten_button() {
        assert_eq!(
            steam_panel_components(),
            json!([{ "type": 1, "components": [
                { "type": 2, "style": 1, "label": "🔗 Steam verknüpfen", "custom_id": "steam_link_panel:open" },
                { "type": 2, "style": 2, "label": "🔢 Freundescode eingeben", "custom_id": "steam_link_panel:friend_code" },
                { "type": 2, "style": 2, "label": "📊 Rang prüfen", "custom_id": "steam_link_panel:rankcheck" },
                { "type": 2, "style": 4, "label": "🔓 Verknüpfung entfernen", "custom_id": "steam_link_panel:unlink" },
            ]}])
        );
    }

    #[tokio::test]
    async fn unlink_button_wird_an_steam_bot_geforwardet() {
        let custom_id = "steam_link_panel:unlink";
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": "ok" })).await;
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new(url, None));

        let reply = router
            .resolve_component(custom_id)
            .expect("unlink route")
            .handle(interaction(custom_id))
            .await;

        assert_eq!(reply.content.as_deref(), Some("ok"));
        assert_eq!(
            received.lock().expect("lock")[0]["interaction"]["custom_id"],
            custom_id
        );
        server.abort();
    }

    #[tokio::test]
    async fn unlink_confirm_button_wird_an_steam_bot_geforwardet() {
        let custom_id = "steam_link_panel:unlink:confirm";
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": "ok" })).await;
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new(url, None));

        let reply = router
            .resolve_component(custom_id)
            .expect("unlink confirm route")
            .handle(interaction(custom_id))
            .await;

        assert_eq!(reply.content.as_deref(), Some("ok"));
        assert_eq!(
            received.lock().expect("lock")[0]["interaction"]["custom_id"],
            custom_id
        );
        server.abort();
    }

    #[tokio::test]
    async fn gerenderter_refriend_button_erreicht_steam_bot_mit_nutzerkontext() {
        let custom_id = "steam_link_panel:refriend";
        let (url, received, server) = mock_steam_bot(json!({
            "reply_text": "Freundschaftsanfrage angefordert",
            "ephemeral": true,
            "buttons": [{
                "custom_id": custom_id,
                "label": "Freundschaftsanfrage erneut senden",
                "style": "secondary"
            }],
        }))
        .await;
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new(url, None));

        let panel = router
            .resolve_command("steam links")
            .expect("Steam-Links-Route")
            .handle(interaction(""))
            .await;
        let button_id = panel.components.as_ref().expect("Steam-Knöpfe")[0]["components"][0]
            ["custom_id"]
            .as_str()
            .expect("Knopf-ID");
        assert_eq!(button_id, custom_id);

        let reply = router
            .resolve_component(button_id)
            .expect("Der vom Steam-Bot erzeugte Re-Friend-Knopf braucht eine Route")
            .handle(interaction(button_id))
            .await;

        assert!(reply.ephemeral);
        assert_eq!(
            reply.content.as_deref(),
            Some("Freundschaftsanfrage angefordert")
        );
        assert_eq!(
            received.lock().expect("lock")[1],
            json!({
                "kind": "interaction",
                "interaction": {
                    "custom_id": custom_id,
                    "user_id": 42,
                    "guild_id": 7,
                    "channel_id": 9,
                    "data": {"discord_name": "Nani"}
                }
            })
        );
        server.abort();
    }

    #[tokio::test]
    async fn unlink_interaktionen_rendern_steam_bot_buttons() {
        for custom_id in ["steam_link_panel:unlink", "steam_link_panel:unlink:confirm"] {
            let (url, _received, server) = mock_steam_bot(json!({
                "reply_embed": { "title": "PLATZHALTER: Verknüpfung entfernen" },
                "ephemeral": true,
                "buttons": [{
                    "custom_id": "steam_link_panel:unlink:confirm",
                    "label": "PLATZHALTER: Entfernen bestätigen",
                    "style": "danger"
                }],
            }))
            .await;
            let mut router = InteractionRouter::new();
            register(&mut router, SteamBotClient::new(url, None));

            let reply = router
                .resolve_component(custom_id)
                .expect("unlink route")
                .handle(interaction(custom_id))
                .await;

            assert!(reply.ephemeral);
            assert_eq!(
                reply.components,
                Some(json!([{ "type": 1, "components": [{
                    "type": 2,
                    "style": 4,
                    "label": "PLATZHALTER: Entfernen bestätigen",
                    "custom_id": "steam_link_panel:unlink:confirm"
                }]}]))
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn voice_return_wire_format() {
        let (url, received, server) = mock_steam_bot(json!({})).await;
        let client = SteamBotClient::new(url, None);

        client.post_voice_return(42).await;

        let sent = received.lock().expect("lock");
        assert_eq!(
            sent[0],
            json!({
                "kind": "voice_return",
                "voice_return": { "user_id": 42 }
            })
        );
        server.abort();
    }

    #[tokio::test]
    async fn button_forward_wire_format_und_rendering() {
        let (url, received, server) = mock_steam_bot(json!({
            "reply_text": "Hallo!",
            "ephemeral": false,
            "link_button": { "label": "Login", "url": "https://example.com/x" },
            "buttons": [{ "custom_id": "steam_link_panel:rankcheck", "label": "Weiter", "style": "primary" }],
        }))
        .await;
        let client = SteamBotClient::new(url, Some("tok".to_string()));
        let handler = ForwardComponent {
            client: client.clone(),
        };

        let reply = handler.handle(interaction("steam_link_panel:open")).await;
        assert_eq!(reply.content.as_deref(), Some("Hallo!"));
        assert!(!reply.ephemeral);
        let components = reply.components.expect("components");
        let row = &components[0]["components"];
        assert_eq!(row[0]["style"], 5); // Link-Button zuerst
        assert_eq!(row[1]["custom_id"], "steam_link_panel:rankcheck");

        let sent = received.lock().expect("lock");
        assert_eq!(sent[0]["kind"], "interaction");
        assert_eq!(sent[0]["interaction"]["custom_id"], "steam_link_panel:open");
        assert_eq!(sent[0]["interaction"]["user_id"], 42);
        assert_eq!(sent[0]["interaction"]["data"]["discord_name"], "Nani");
        server.abort();
    }

    #[tokio::test]
    async fn rankcheck_forward_sendet_display_name_statt_username() {
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": "ok" })).await;
        let client = SteamBotClient::new(url, None);
        let handler = ForwardComponent { client };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "steam_link_panel:rankcheck".to_string(),
                user_id: 42,
                author_name: "discorduser#1234".to_string(),
                author_display_name: "Server Nick".to_string(),
                guild_id: 7,
                channel_id: 9,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(reply.content.as_deref(), Some("ok"));
        let sent = received.lock().expect("lock");
        assert_eq!(
            sent[0]["interaction"]["data"]["discord_name"],
            "Server Nick"
        );
        server.abort();
    }

    const TEST_FRIEND_CODE: &str = "123456789";

    #[tokio::test]
    async fn friend_code_button_oeffnet_modal_lokal() {
        // Kein Server nötig — der Klick darf NICHT geforwarded werden.
        let client = SteamBotClient::new("http://127.0.0.1:9", None);
        let handler = ForwardComponent { client };
        let reply = handler.handle(interaction("linkpanel_friend_code")).await;
        let modal = reply.modal.expect("modal");
        assert_eq!(modal.custom_id, FRIEND_CODE_MODAL_CUSTOM_ID);
        assert_eq!(modal.fields[0].max_length, 32);
        assert!(!modal.fields[0]
            .placeholder
            .contains(&STEAM_BOT_FRIEND_CODE.to_string()));
    }

    #[tokio::test]
    async fn modal_submit_forwardet_friend_code() {
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": "ok" })).await;
        let client = SteamBotClient::new(url, None);
        let handler = FriendCodeSubmit { client };
        let mut itx = interaction(FRIEND_CODE_MODAL_CUSTOM_ID);
        itx.options
            .insert("friend_code".to_string(), json!(TEST_FRIEND_CODE));
        let reply = handler.handle(itx).await;
        assert_eq!(reply.content.as_deref(), Some("ok"));
        let sent = received.lock().expect("lock");
        assert_eq!(
            sent[0]["interaction"]["custom_id"],
            FRIEND_CODE_SUBMIT_CUSTOM_ID
        );
        assert_eq!(sent[0]["interaction"]["values"][0], TEST_FRIEND_CODE);
        server.abort();
    }

    #[tokio::test]
    async fn slash_command_wire_format() {
        let (url, received, server) = mock_steam_bot(json!({ "reply_text": "ok" })).await;
        let client = SteamBotClient::new(url, None);
        let handler = ForwardSlash {
            client,
            wire_name: "steam_whoami",
            passthrough_options: &["steam"],
            timeout: DEFAULT_TIMEOUT,
        };
        let mut itx = interaction("");
        itx.options.insert("steam".to_string(), json!("gabelogan"));
        let _ = handler.handle(itx).await;
        let sent = received.lock().expect("lock");
        assert_eq!(sent[0]["kind"], "slash_command");
        assert_eq!(sent[0]["interaction"]["data"]["name"], "steam_whoami");
        assert_eq!(
            sent[0]["interaction"]["data"]["options"]["steam"],
            "gabelogan"
        );
        server.abort();
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn steam_panel_editiert_gespeicherte_message_im_selben_kanal() {
        let (url, _received, server) = mock_steam_bot(json!({
            "reply_embed": { "title": "Steam" },
        }))
        .await;
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("central test db");
        kv::set(
            db.pool(),
            STEAM_PANEL_KV_NS,
            STEAM_PANEL_KV_KEY,
            r#"{"channel_id":9,"message_id":555}"#,
        )
        .await
        .expect("set");

        let handler = PublishPanel {
            client: SteamBotClient::new(url, None),
            wire_name: "publish_steam_panel",
            panel_buttons: steam_panel_components(),
            confirmation: BRD09_STEAM_PANEL_POSTED_MSG,
            panel_store: Some(SteamPanelStore::new(db.pool().clone())),
        };
        let reply = handler.handle(interaction("")).await;
        let panel = reply.channel_message.expect("panel");

        assert_eq!(panel.target_channel_id, Some(9));
        assert_eq!(panel.edit_message_id, Some(555));
        assert!(panel.response_message_hook.is_some());
        server.abort();
    }

    #[tokio::test]
    async fn panel_without_content_says_nothing_was_posted() {
        for body in [
            json!({}),
            json!({ "reply_text": " ", "reply_embed": {} }),
            Value::String("kein Objekt".to_string()),
        ] {
            let (url, _received, server) = mock_steam_bot(body.clone()).await;
            let handler = PublishPanel {
                client: SteamBotClient::new(url, None),
                wire_name: "publish_steam_panel",
                panel_buttons: steam_panel_components(),
                confirmation: BRD09_STEAM_PANEL_POSTED_MSG,
                panel_store: None,
            };
            let reply = handler.handle(interaction("")).await;
            assert!(reply.channel_message.is_none(), "{body}");
            assert!(reply.ephemeral, "{body}");
            assert_eq!(
                reply.content.as_deref(),
                Some(MSG_STEAM_PANEL_CONTENT_FAILED),
                "{body}"
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn publish_panel_laesst_den_rang_guide_kanal_unberuehrt() {
        let (url, received, server) =
            mock_steam_bot(json!({ "reply_embed": { "title": "Steam" } })).await;
        let handler = PublishPanel {
            client: SteamBotClient::new(url, None),
            wire_name: "publish_steam_panel",
            panel_buttons: steam_panel_components(),
            confirmation: BRD09_STEAM_PANEL_POSTED_MSG,
            panel_store: None,
        };
        for message_id in [None, Some("555")] {
            let mut itx = BridgeInteraction {
                channel_id: RANG_GUIDE_OWNED_CHANNEL_ID,
                ..interaction("")
            };
            if let Some(id) = message_id {
                itx.options.insert("message_id".to_string(), json!(id));
            }
            let reply = handler.handle(itx).await;
            assert!(reply.channel_message.is_none(), "{message_id:?}");
            assert!(reply.ephemeral, "{message_id:?}");
            assert_eq!(
                reply.content.as_deref(),
                Some(MSG_STEAM_PANEL_GUIDE_CHANNEL),
                "{message_id:?}"
            );
        }
        assert!(received.lock().expect("lock").is_empty());
        server.abort();
    }

    #[test]
    fn admin_command_reply_never_stays_empty() {
        for empty in [
            json!({}),
            json!({ "reply_text": "" }),
            json!({ "reply_text": " ", "reply_embed": {} }),
        ] {
            assert_eq!(
                admin_command_reply(&SteamEventOutcome::Ok(empty)),
                (Some(MSG_STEAM_UNKNOWN.to_string()), Vec::new())
            );
        }
        assert_eq!(
            admin_command_reply(&SteamEventOutcome::Ok(json!({ "reply_text": "läuft" }))),
            (Some("läuft".to_string()), Vec::new())
        );
        assert_eq!(
            admin_command_reply(&SteamEventOutcome::Ok(
                json!({ "reply_embed": { "title": "Status" } })
            )),
            (None, vec![json!({ "title": "Status" })])
        );
    }

    #[test]
    fn panel_restore_cleart_ref_nur_bei_not_found() {
        assert!(should_clear_panel_ref_after_restore_status(Some(404)));
        assert!(!should_clear_panel_ref_after_restore_status(Some(403)));
        assert!(!should_clear_panel_ref_after_restore_status(None));
    }

    #[test]
    fn panel_restore_ueberspringt_rang_guide_kanal() {
        assert!(steam_panel_write_blocked(RANG_GUIDE_OWNED_CHANNEL_ID));
        assert!(!steam_panel_write_blocked(9));
    }

    #[tokio::test]
    async fn steam_bot_nicht_erreichbar() {
        let client = SteamBotClient::new("http://127.0.0.1:9", None); // tote Adresse
        let handler = ForwardComponent { client };
        let reply = handler
            .handle(interaction("steam_link_panel:rankcheck"))
            .await;
        assert!(reply.content.expect("text").contains("nicht erreichbar"));
        assert!(reply.ephemeral);
    }

    #[test]
    fn router_registrierung_vollstaendig() {
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new("http://x", None));
        // Panels + Legacy + Modal
        for id in PANEL_CUSTOM_IDS {
            assert!(router.resolve_component(id).is_some(), "{id}");
        }
        let removed_funnel_id = ["beta", "invite:intent:community"].concat();
        assert!(router.resolve_component(&removed_funnel_id).is_none());
        assert!(router
            .resolve_component(FRIEND_CODE_MODAL_CUSTOM_ID)
            .is_some());
        // Slash-Commands
        for name in [
            "account_verknüpfen",
            "steam links",
            "steam whoami",
            "steam setprimary",
            "steam unlink",
            "steam_rank",
            "checkrank",
            "steam_rank_sync",
            "subrank_sync",
            "sync_steam_friends",
            "publish_steam_panel",
            "invite",
        ] {
            assert!(router.resolve_command(name).is_some(), "{name}");
        }
        // 12 Routen, aber nur 9 Top-Level-Definitionen (steam-Gruppe dedupliziert)
        assert_eq!(router.command_definitions().len(), 9);
    }

    /// Die Plus-Buttons tragen die SteamID64 im custom_id, eine Liste fester
    /// IDs würde `slot_add`/`slot_remove` also nie erwischen. Der Test fährt
    /// deshalb beide Formen: die vier statischen Aktionen und zwei mit Suffix.
    #[test]
    fn plus_panel_buttons_werden_ueber_den_praefix_geroutet() {
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new("http://x", None));

        for id in [
            "steam_plus:open",
            "steam_plus:subscribe",
            "steam_plus:status",
            "steam_plus:slots",
            "steam_plus:slot_add:76561198000000001",
            "steam_plus:slot_remove:76561198000000001",
        ] {
            assert!(
                router.resolve_component(id).is_some(),
                "{id} muss beim Steam-Bot landen"
            );
        }

        // Der Präfix endet auf dem Doppelpunkt: eine ID, die nur zufällig so
        // anfängt, darf nicht mitgefangen werden.
        assert!(
            router.resolve_component("steam_plusanderes").is_none(),
            "Präfix greift zu weit"
        );
        // Und das Link-Panel bleibt bei seinen eigenen Handlern.
        assert!(router.resolve_component("steam_link_panel:open").is_some());
    }

    #[test]
    fn invite_command_ist_fuer_alle_mit_freundescode_und_user_option() {
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new("http://x", None));

        assert!(router.resolve_command("invite").is_some());
        let definitions = router.command_definitions();
        let invite = definitions
            .iter()
            .find(|definition| definition["name"] == "invite")
            .expect("invite command definition");

        assert!(invite.get("default_member_permissions").is_none());

        let options = invite["options"].as_array().expect("invite options");
        let shape: Vec<_> = options
            .iter()
            .map(|option| (&option["type"], &option["name"], &option["required"]))
            .collect();
        assert_eq!(
            shape,
            vec![
                (&json!(3), &json!("freundescode"), &json!(true)),
                (&json!(6), &json!("user"), &json!(true)),
            ]
        );

        // Discord zeigt jede description im Command-Picker. Ein durchgerutschter
        // Platzhalter wäre damit user-sichtbar, der Test hält das auf.
        for text in std::iter::once(&invite["description"])
            .chain(options.iter().map(|option| &option["description"]))
        {
            let text = text.as_str().expect("description ist ein String");
            assert_ne!(text, "Platzhalter");
            assert!(!text.is_empty());
            // Discord zaehlt Zeichen, nicht Bytes: len() wäre bei Umlauten zu streng.
            assert!(text.chars().count() <= 100, "Discord-Limit: {text}");
        }
    }

    #[test]
    fn rankcheck_buttons_nutzen_langzeit_timeout() {
        assert_eq!(
            component_forward_timeout("steam_link_panel:rankcheck"),
            Duration::from_secs(120)
        );
        assert_eq!(
            component_forward_timeout("linkpanel_rank_check"),
            Duration::from_secs(120)
        );
        assert_eq!(
            component_forward_timeout("steam_link_panel:open"),
            DEFAULT_TIMEOUT
        );
    }

    #[test]
    fn panel_ids_are_partitioned_into_modal_and_deferred() {
        for id in PANEL_CUSTOM_IDS {
            let is_modal = FRIEND_CODE_MODAL_IDS.contains(&id);
            let is_deferred = dl_discord::STEAM_DEFERRED_COMPONENT_IDS.contains(&id);
            assert_ne!(is_modal, is_deferred, "{id}");
        }
    }

    #[test]
    fn all_steam_slash_commands_request_ephemeral_immediate_defer() {
        let mut router = InteractionRouter::new();
        register(&mut router, SteamBotClient::new("http://127.0.0.1:9", None));
        for name in [
            "account_verknüpfen",
            "steam_rank",
            "checkrank",
            "steam links",
            "steam whoami",
            "steam setprimary",
            "steam unlink",
            "invite",
            "steam_rank_sync",
            "subrank_sync",
            "sync_steam_friends",
            "publish_steam_panel",
        ] {
            assert_eq!(
                router.command_immediate_defer(name),
                ImmediateDefer::Ephemeral,
                "{name}"
            );
        }
    }

    #[derive(Debug, Clone)]
    struct DiscordCall {
        path: String,
        body: Value,
    }

    async fn mock_discord_api() -> (
        Arc<dl_discord::DiscordAdapter>,
        Arc<Mutex<Vec<DiscordCall>>>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        let calls: Arc<Mutex<Vec<DiscordCall>>> = Arc::new(Mutex::new(Vec::new()));
        let calls_clone = calls.clone();
        let notify = Arc::new(tokio::sync::Notify::new());
        let notify_clone = notify.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let calls = calls_clone.clone();
                let notify = notify_clone.clone();
                async move {
                    let path = uri.path().to_string();
                    let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                    calls.lock().expect("calls lock").push(DiscordCall {
                        path: path.clone(),
                        body: parsed,
                    });
                    notify.notify_waiters();
                    if path.contains("/callback") {
                        (axum::http::StatusCode::NO_CONTENT, String::new())
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            json!({
                                "id": "9001",
                                "channel_id": "42",
                                "author": {
                                    "id": "1",
                                    "username": "bot",
                                    "discriminator": "0000"
                                },
                                "content": "",
                                "timestamp": "2026-12-28T00:00:00Z",
                                "tts": false,
                                "mention_everyone": false,
                                "mentions": [],
                                "mention_roles": [],
                                "attachments": [],
                                "embeds": [],
                                "pinned": false,
                                "type": 0
                            })
                            .to_string(),
                        )
                    }
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind discord mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let adapter = dl_discord::DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        (adapter, calls, notify, server)
    }

    fn steam_component_interaction(custom_id: &str) -> serenity::all::Interaction {
        serde_json::from_value(json!({
            "id": "2010",
            "application_id": "1",
            "type": 3,
            "data": { "custom_id": custom_id, "component_type": 2 },
            "guild_id": "7",
            "channel_id": "42",
            "message": {
                "id": "888",
                "channel_id": "42",
                "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                "content": "",
                "timestamp": "2026-12-28T00:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            },
            "member": {
                "user": { "id": "42", "username": "Nani", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-steam",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("component interaction")
    }

    fn steam_modal_interaction(code: &str) -> serenity::all::Interaction {
        serde_json::from_value(json!({
            "id": "2011",
            "application_id": "1",
            "type": 5,
            "data": {
                "custom_id": FRIEND_CODE_MODAL_CUSTOM_ID,
                "components": [{
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "friend_code",
                        "value": code
                    }]
                }]
            },
            "guild_id": "7",
            "channel_id": "42",
            "member": {
                "user": { "id": "42", "username": "Nani", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-steam-modal",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("modal interaction")
    }

    fn steam_command_interaction(name: &str, options: Value) -> serenity::all::Interaction {
        serde_json::from_value(json!({
            "id": "2012",
            "application_id": "1",
            "type": 2,
            "data": {
                "id": "3001",
                "name": name,
                "type": 1,
                "options": options
            },
            "guild_id": "7",
            "channel_id": "42",
            "member": {
                "user": { "id": "42", "username": "Nani", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "8"
            },
            "token": "tok-steam-cmd",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("command interaction")
    }

    #[tokio::test]
    async fn friend_code_buttons_open_modal_without_defer_through_dispatcher() {
        for custom_id in FRIEND_CODE_MODAL_IDS {
            let (adapter, calls, _notify, discord_server) = mock_discord_api().await;
            let mut router = InteractionRouter::new();
            register(&mut router, SteamBotClient::new("http://127.0.0.1:9", None));
            let router = Arc::new(router);

            dl_discord::dispatch::dispatch(
                &adapter,
                &router,
                &steam_component_interaction(custom_id),
            )
            .await;

            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 1, "{custom_id}");
            assert!(recorded[0].path.contains("/callback"), "{custom_id}");
            assert_eq!(recorded[0].body["type"], 9, "{custom_id}");
            assert_eq!(
                recorded[0].body["data"]["custom_id"], FRIEND_CODE_MODAL_CUSTOM_ID,
                "{custom_id}"
            );
            discord_server.abort();
        }
    }

    #[tokio::test]
    async fn steam_button_modal_and_slash_defer_before_slow_steam_bot_through_dispatcher() {
        let release_steam = Arc::new(tokio::sync::Notify::new());
        let app = axum::Router::new().route(
            "/events/discord",
            axum::routing::post({
                let release_steam = release_steam.clone();
                move || {
                    let release_steam = release_steam.clone();
                    async move {
                        release_steam.notified().await;
                        axum::Json(json!({ "reply_text": "Antwort", "ephemeral": true }))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind steam mock");
        let steam_addr = listener.local_addr().expect("addr");
        let steam_server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cases = vec![
            (
                "button:open",
                steam_component_interaction("steam_link_panel:open"),
            ),
            (
                "button:plus",
                steam_component_interaction("steam_plus:slot_add:76561198000000001"),
            ),
            ("modal:friend_code", steam_modal_interaction("123456789")),
            (
                "slash:checkrank",
                steam_command_interaction("checkrank", json!([])),
            ),
            (
                "slash:steam_links",
                steam_command_interaction(
                    "steam",
                    json!([{ "name": "links", "type": 1, "options": [] }]),
                ),
            ),
        ];

        for (label, interaction) in cases {
            let (adapter, calls, notify, discord_server) = mock_discord_api().await;
            let mut router = InteractionRouter::new();
            register(
                &mut router,
                SteamBotClient::new(format!("http://{steam_addr}"), None),
            );
            let router = Arc::new(router);

            let task = tokio::spawn({
                let adapter = adapter.clone();
                let router = router.clone();
                async move {
                    dl_discord::dispatch::dispatch(&adapter, &router, &interaction).await;
                }
            });

            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    let notified = notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if !calls.lock().expect("lock").is_empty() {
                        break;
                    }
                    notified.await;
                }
            })
            .await
            .expect("immediate defer before steam responds");

            {
                let recorded = calls.lock().expect("lock");
                assert_eq!(recorded.len(), 1, "{label}");
                assert_eq!(recorded[0].body["type"], 5, "{label}");
                assert_eq!(recorded[0].body["data"]["flags"], 64, "{label}");
            }

            release_steam.notify_one();
            task.await.expect("dispatch task");

            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 2, "{label}");
            assert!(recorded[1].path.contains("/webhooks/"), "{label}");
            assert_eq!(recorded[1].body["content"], "Antwort", "{label}");
            assert_eq!(recorded[1].body["flags"], 64, "{label}");
            discord_server.abort();
        }
        steam_server.abort();
    }

    #[tokio::test]
    async fn steam_outcomes_distinguish_unauthorized_rejected_and_unknown() {
        for (status, body, expected) in [
            (
                axum::http::StatusCode::UNAUTHORIZED,
                "invalid token".to_string(),
                MSG_STEAM_UNAUTHORIZED,
            ),
            (
                axum::http::StatusCode::BAD_REQUEST,
                "raw bad request detail".to_string(),
                MSG_STEAM_REJECTED,
            ),
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal panic".to_string(),
                MSG_STEAM_UNKNOWN,
            ),
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "gateway error".to_string(),
                MSG_STEAM_UNKNOWN,
            ),
            (
                axum::http::StatusCode::OK,
                "not-json".to_string(),
                MSG_STEAM_UNKNOWN,
            ),
            (
                axum::http::StatusCode::OK,
                "{}".to_string(),
                MSG_STEAM_UNKNOWN,
            ),
        ] {
            let app = axum::Router::new().route(
                "/events/discord",
                axum::routing::post(move || {
                    let body = body.clone();
                    async move { (status, body) }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            let client = SteamBotClient::new(format!("http://{addr}"), None);
            let handler = ForwardComponent { client };
            let reply = handler.handle(interaction("steam_link_panel:open")).await;
            assert!(reply.ephemeral, "status={status}");
            let content = reply.content.expect("content");
            assert_eq!(content, expected, "status={status}");
            assert!(!content.contains("raw"));
            server.abort();
        }
    }

    #[tokio::test]
    async fn steam_timeout_after_send_reports_unknown() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled steam");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let client = SteamBotClient::new(format!("http://{addr}"), None);
        let outcome = client
            .post_event_outcome("interaction", Map::new(), Duration::from_millis(80))
            .await;
        assert!(matches!(outcome, SteamEventOutcome::Unknown { .. }));
        let reply = render(outcome);
        assert_eq!(reply.content.as_deref(), Some(MSG_STEAM_UNKNOWN));
        assert!(reply.ephemeral);
        server.abort();
    }
}
