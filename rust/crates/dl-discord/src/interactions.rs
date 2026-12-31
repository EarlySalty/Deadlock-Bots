//! Interaction- und Slash-Command-Routing.
//!
//! Ersetzt discord.py-Konstrukte aus dem Original:
//! - persistente Views (`bot.add_view` + custom_id-Matching) → [`InteractionRouter`]
//!   mit Exakt-/Präfix-Matchern,
//! - `@app_commands.command` → [`CommandSpec`]-Registry, aus der sowohl die
//!   Discord-Command-Definitionen (Sync) als auch der Dispatch gespeist werden.
//!
//! Handler liefern eine [`BridgeReply`] — die Gateway-Schicht übersetzt sie in
//! die eigentliche Interaction-Response (inkl. der 2-Sekunden-Defer-Schwelle,
//! die das Python-Original für langsame Antworten nutzt).

use std::collections::HashMap;
use std::fmt;
use std::panic::Location;
use std::sync::Arc;

use serde_json::Value;

use crate::guild_gate::{Denied, GuildGate, Language, Registration, Scope};

/// Eingehende Interaction in normalisierter Form.
#[derive(Debug, Clone, Default)]
pub struct BridgeInteraction {
    /// custom_id des Buttons/Selects/Modals ("" bei Slash-Commands).
    pub custom_id: String,
    /// Slash-Command-Name (qualifiziert, z. B. "steam links"); leer bei Komponenten.
    pub command: String,
    /// Slash-Command-Optionen bzw. Modal-/Select-Werte.
    pub options: HashMap<String, Value>,
    pub values: Vec<String>,
    /// Rohtext einer Gateway-Nachricht, wenn ein Message-Subscriber den
    /// Handler wiederverwendet. Leer bei echten Discord-Interactions.
    pub content: String,
    pub interaction_id: u64,
    pub user_id: u64,
    /// Rollen-IDs aus dem Interaction-Member-Payload. Frisch von Discord,
    /// auch wenn der Gateway-Cache das Member nicht vollständig enthält.
    pub role_ids: Vec<u64>,
    /// Discord-Username (str(user)-Äquivalent, für Tracking-Zwecke).
    pub author_name: String,
    /// Discord-Displayname: Guild-Nick vor global_name vor username.
    pub author_display_name: String,
    /// manage_roles ODER administrator (für Rollen-/Legacy-Guards).
    pub author_can_manage_roles: bool,
    /// moderate_members ODER administrator (Timeouts/Timeout-Aufhebung).
    pub author_can_moderate_members: bool,
    /// ban_members ODER administrator (Ban/Unban-Aktionen).
    pub author_can_ban_members: bool,
    /// manage_guild ODER administrator (für Admin-Slash-Commands wie Changelog).
    pub author_can_manage_guild: bool,
    /// manage_messages ODER administrator (für Moderations-Buttons).
    pub author_can_manage_messages: bool,
    /// manage_channels ODER administrator (für TempVoice-Lane-Mod-Guards).
    pub author_can_manage_channels: bool,
    /// Ob Discord einen Guild-Member-Kontext mitgeliefert hat.
    pub member_present: bool,
    pub guild_id: u64,
    pub channel_id: u64,
    /// Nachricht, an der die Komponente hing (None bei Slash-Commands).
    pub message_id: Option<u64>,
}

/// Modal-Definition (z. B. Steam-Freundescode).
#[derive(Debug, Clone)]
pub struct ModalSpec {
    pub custom_id: String,
    pub title: String,
    pub fields: Vec<ModalField>,
}

#[derive(Debug, Clone)]
pub struct ModalField {
    pub custom_id: String,
    pub label: String,
    pub placeholder: String,
    /// Optional vorbelegter Wert des Discord-Textfelds.
    pub value: Option<String>,
    pub required: bool,
    pub min_length: u16,
    pub max_length: u16,
    /// true = mehrzeiliges Textfeld (Discord style 2).
    pub paragraph: bool,
}

/// Antwort eines Handlers — deklarativ, damit Tests ohne Discord laufen.
#[derive(Clone, Default)]
pub struct BridgeReply {
    pub content: Option<String>,
    /// Roh-Embeds im Discord-API-Format.
    pub embeds: Vec<Value>,
    /// Komplette components-Struktur (Action-Rows) im Discord-API-Format.
    pub components: Option<Value>,
    pub ephemeral: bool,
    /// Optionaler direkter Discord-Message-Flags-Wert. Wenn gesetzt, hat er
    /// Vorrang vor `ephemeral`; genutzt fuer Components-V2-Interaction-Replies.
    pub message_flags: Option<u64>,
    /// Optionales Discord-allowed_mentions-Objekt fuer Replies mit Text in
    /// Embeds oder Components-V2-TextDisplays.
    pub allowed_mentions: Option<Value>,
    /// Einmaliger Fallback, falls Discord die primaere Response ablehnt.
    pub fallback: Option<Box<BridgeReply>>,
    /// Statt einer Nachricht ein Modal öffnen (nur als Erst-Antwort möglich).
    pub modal: Option<ModalSpec>,
    /// Antwort in den Kanal posten statt als Interaction-Reply
    /// (publish_steam_panel-Muster: Panel öffentlich, Bestätigung ephemeral).
    pub channel_message: Option<ChannelMessage>,
    /// Datei-Anhänge (z. B. der DSGVO-Datenexport als JSON). Default leer —
    /// bestehende Handler bleiben unverändert. Der Dispatch reicht sie als
    /// `Vec<CreateAttachment>` an serenity durch (Multipart erledigt serenity).
    pub attachments: Vec<BridgeAttachment>,
    /// Nur für Komponenten-Interaktionen (Button/Select): die bestehende
    /// Nachricht in-place editieren statt eine neue zu senden (Discord-Callback
    /// `UPDATE_MESSAGE`/Typ 7). Bei Slash/Modal ignoriert. Update-Antworten
    /// sollten `ephemeral` nicht setzen (die Nachricht behält ihre Sichtbarkeit).
    pub update_message: bool,
    /// Optionaler Hook, der nach erfolgreichem Senden die erzeugte Message-ID
    /// bekommt. Domain-Code nutzt das fuer persistente View-KV, ohne dass der
    /// Discord-Dispatch Domänendetails kennen muss.
    pub response_message_hook: Option<Arc<dyn ResponseMessageHook>>,
    pub followups: Vec<BridgeReply>,
}

impl fmt::Debug for BridgeReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeReply")
            .field("content", &self.content)
            .field("embeds", &self.embeds)
            .field("components", &self.components)
            .field("ephemeral", &self.ephemeral)
            .field("message_flags", &self.message_flags)
            .field("allowed_mentions", &self.allowed_mentions)
            .field("fallback", &self.fallback.as_ref().map(|_| "<reply>"))
            .field("modal", &self.modal)
            .field("channel_message", &self.channel_message)
            .field("attachments", &self.attachments)
            .field("update_message", &self.update_message)
            .field(
                "response_message_hook",
                &self.response_message_hook.as_ref().map(|_| "<hook>"),
            )
            .field("followups", &self.followups)
            .finish()
    }
}

#[async_trait::async_trait]
pub trait ResponseMessageHook: Send + Sync {
    async fn on_response_message(&self, message_id: u64);
}

pub const MAX_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
pub const SCAM_REVOKE_PREFIX: &str = "scam-revoke:";
pub const TWITCH_LIVE_TRACKING_PREFIX: &str = "twitch-live:";
pub const SPAM_LEARNING_PREFIX: &str = "spam-learning:";
pub const CREW_BAN_PREFIX: &str = "crew_ban:";
pub const SLM_LINK_PREFIX: &str = "slm:link:";
pub const SLM_REJECT_PREFIX: &str = "slm:reject:";
pub const SLM_MANUAL_SUBMIT_PREFIX: &str = "slm:manual_submit:";
pub const STEAM_PLUS_PREFIX: &str = "steam_plus:";
pub const STEAM_FRIEND_CODE_MODAL_CUSTOM_ID: &str = "steam_bridge:friend_code_modal";
pub const STEAM_DEFERRED_COMPONENT_IDS: [&str; 6] = [
    "steam_link_panel:open",
    "steam_link_panel:rankcheck",
    "linkpanel_rank_check",
    "steam_link_panel:unlink",
    "steam_link_panel:unlink:confirm",
    "steam_link_panel:refriend",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImmediateDefer {
    #[default]
    None,
    Ephemeral,
    Public,
    Update,
}

const EPHEMERAL_DEFER_PREFIXES: &[&str] = &[
    "aimod:accept:",
    "aimod:ban:",
    "aimod:denysubmit:",
    "aimod:untimeout:",
    "aimod:unban:",
    "coach_claim_",
    "coach_handoff_claim_",
    "coach_handoff_notime_",
    "coach_notime_",
    "coach_release_",
    "coach_cancel_",
    "coaching_complete_",
    "devzugang:ok:",
    "devzugang:no:",
    SCAM_REVOKE_PREFIX,
    TWITCH_LIVE_TRACKING_PREFIX,
    SPAM_LEARNING_PREFIX,
    CREW_BAN_PREFIX,
    SLM_LINK_PREFIX,
    SLM_REJECT_PREFIX,
    SLM_MANUAL_SUBMIT_PREFIX,
    STEAM_PLUS_PREFIX,
    "turnier-lobby:create:",
    "turnier-proposal:y:",
    "turnier-proposal:n-modal:",
    "turnier-proposal:change-modal:",
    "scrimreq:v1:",
    "scrimrepl:v1:",
    "scrimlobby:v1:create:",
    "pug:time:",
    "pug:req:approve:",
    "pug:req:reason:",
    "pug:t:",
    "pug:pick:",
    "pug:pickmenu:",
    "support:tier:",
    "faq_chat:close",
    "lfg:open_lane:",
    "lfg:join:",
    "router_spawn_",
    "router_mode_",
    "tv_moderation:",
];

const EPHEMERAL_DEFER_IDS: &[&str] = &[
    STEAM_FRIEND_CODE_MODAL_CUSTOM_ID,
    "support:tip",
    "support:manage",
    "support:twitch",
    "twitch_link_panel:open",
    "welcome:team",
    "steam:openid",
    "privacy:confirm",
    "privacy:export",
    "streamer_suggest_modal_v1",
    "faq_chat:start",
    "lfg:publish_lane",
    "router_autojoin_toggle",
    "router_automove_feedback:modal",
    "tv_prefs_name_limit_modal",
    "tv_rank_gate",
    "tv_rank_gate_rank",
    "tv_rank_gate_tolerance",
    "tv_rank_gate_confirm",
    "tv_region_de",
    "tv_region_e",
    "tv_owner_claim",
    "tv_limit_modal",
    "tv_kick",
    "tv_kick_sel",
    "tv_ban",
    "tv_ban_sel",
    "tv_unban",
    "tv_unban_sel",
    "tv_tpl_duo",
    "tv_tpl_trio",
    "tv_tpl_reset",
    "tv_preset_save_modal",
    "tv_preset_load",
    "tv_preset_pick",
    "tv_rank_pref",
    "tv_rank_pref_sel",
    "tv_rename_modal",
    "tv_lane_rename_modal",
    "tv_panel_post",
    "tv_tag_filter",
    "tv_tagf_age",
    "tv_tagf_tone",
    "tv_tagf_rb",
    "tv_lurker",
    "tv_mode_switch_select",
    "tv_minrank",
    "tv_subrank_perm",
    "tv_subrank",
];

const UPDATE_DEFER_PREFIXES: &[&str] = &["pug:pickpage:", "lfg:create:mode:", "lfg:post:"];

const UPDATE_DEFER_IDS: &[&str] = &[
    "lfg:watch:activate",
    "router_dm_done",
    "router_automove_feedback:dm_optout:global",
    "tv_prefs_open",
    "tv_prefs_mode_casual",
    "tv_prefs_mode_ranked",
    "tv_prefs_mode_street_brawl",
    "tv_prefs_rank",
    "tv_prefs_rank_main",
    "tv_prefs_rank_sub",
    "tv_prefs_delete",
    "tv_prefs_apply_lane",
];

pub const LANE_ACTION_PREFIX: &str = "tv_lane:";

pub fn parse_lane_action(custom_id: &str) -> Option<(u64, &str)> {
    let rest = custom_id.strip_prefix(LANE_ACTION_PREFIX)?;
    let (lane, action) = rest.split_once(':')?;
    let lane_id = lane.parse::<u64>().ok().filter(|id| *id != 0)?;
    (!action.is_empty()).then_some((lane_id, action))
}

pub fn component_immediate_defer(custom_id: &str) -> ImmediateDefer {
    let custom_id = parse_lane_action(custom_id).map_or(custom_id, |(_, action)| action);
    let listed = |ids: &[&str], prefixes: &[&str]| {
        ids.contains(&custom_id) || prefixes.iter().any(|prefix| custom_id.starts_with(prefix))
    };
    if listed(UPDATE_DEFER_IDS, UPDATE_DEFER_PREFIXES) {
        ImmediateDefer::Update
    } else if listed(EPHEMERAL_DEFER_IDS, EPHEMERAL_DEFER_PREFIXES)
        || STEAM_DEFERRED_COMPONENT_IDS.contains(&custom_id)
    {
        ImmediateDefer::Ephemeral
    } else {
        ImmediateDefer::None
    }
}

#[derive(Debug, Clone)]
pub struct BridgeAttachment {
    pub filename: String,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct ChannelMessage {
    pub target_channel_id: Option<u64>,
    pub content: Option<String>,
    pub embeds: Vec<Value>,
    pub components: Option<Value>,
    pub edit_message_id: Option<u64>,
    /// Bestätigungstext als ephemere Interaction-Antwort.
    pub confirmation: String,
    pub response_message_hook: Option<Arc<dyn ResponseMessageHook>>,
}

impl fmt::Debug for ChannelMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChannelMessage")
            .field("target_channel_id", &self.target_channel_id)
            .field("content", &self.content)
            .field("embeds", &self.embeds)
            .field("components", &self.components)
            .field("edit_message_id", &self.edit_message_id)
            .field("confirmation", &self.confirmation)
            .field(
                "response_message_hook",
                &self.response_message_hook.as_ref().map(|_| "<hook>"),
            )
            .finish()
    }
}

impl BridgeReply {
    pub fn ephemeral_text(text: impl Into<String>) -> Self {
        Self {
            content: Some(text.into()),
            ephemeral: true,
            ..Self::default()
        }
    }
}

#[async_trait::async_trait]
pub trait InteractionHandler: Send + Sync {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply;
}

/// Nachrichten direkt in einen Kanal senden (für Listener außerhalb von
/// Interactions, z. B. die !steam_*-Admin-Kommandos). Implementiert vom
/// DiscordAdapter; Tests nutzen Mocks.
#[async_trait::async_trait]
pub trait ChannelSender: Send + Sync {
    async fn send_to_channel(
        &self,
        channel_id: u64,
        content: Option<&str>,
        embeds: &[Value],
    ) -> Result<u64, String>;
}

enum Matcher {
    Exact(String),
    Prefix(String),
}

impl Matcher {
    fn matches(&self, custom_id: &str) -> bool {
        match self {
            Matcher::Exact(id) => custom_id == id,
            Matcher::Prefix(prefix) => custom_id.starts_with(prefix.as_str()),
        }
    }
}

/// Slash-Command-Definition — Quelle für Sync UND Dispatch.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    /// Discord-API-Definition (name, description, options, permissions …).
    pub definition: Value,
}

pub(crate) struct Route {
    pub(crate) scope: Scope,
    pub(crate) handler: Arc<dyn InteractionHandler>,
}

pub(crate) struct Refusal {
    pub(crate) reason: Denied,
    pub(crate) language: Language,
}

#[derive(Default)]
pub struct InteractionRouter {
    gate: Option<GuildGate>,
    component_routes: Vec<(Matcher, Route)>,
    command_routes: HashMap<String, Route>,
    command_defers: HashMap<String, ImmediateDefer>,
    command_specs: Vec<CommandSpec>,
    registrations: Vec<Registration>,
}

impl InteractionRouter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn gated(gate: GuildGate) -> Self {
        Self {
            gate: Some(gate),
            ..Self::default()
        }
    }

    #[track_caller]
    pub fn on_custom_id(
        &mut self,
        id: impl Into<String>,
        scope: Scope,
        handler: Arc<dyn InteractionHandler>,
    ) {
        let id = id.into();
        self.registrations.push(Registration::new(
            scope,
            "on_custom_id",
            &id,
            Location::caller(),
        ));
        self.component_routes
            .push((Matcher::Exact(id), Route { scope, handler }));
    }

    #[track_caller]
    pub fn on_prefix(
        &mut self,
        prefix: impl Into<String>,
        scope: Scope,
        handler: Arc<dyn InteractionHandler>,
    ) {
        let prefix = prefix.into();
        self.registrations.push(Registration::new(
            scope,
            "on_prefix",
            &prefix,
            Location::caller(),
        ));
        self.component_routes
            .push((Matcher::Prefix(prefix), Route { scope, handler }));
    }

    #[track_caller]
    pub fn on_command(
        &mut self,
        qualified_name: impl Into<String>,
        scope: Scope,
        spec: CommandSpec,
        handler: Arc<dyn InteractionHandler>,
    ) {
        self.on_command_with_defer(qualified_name, scope, spec, ImmediateDefer::None, handler);
    }

    #[track_caller]
    pub fn on_command_with_defer(
        &mut self,
        qualified_name: impl Into<String>,
        scope: Scope,
        spec: CommandSpec,
        immediate_defer: ImmediateDefer,
        handler: Arc<dyn InteractionHandler>,
    ) {
        let name = qualified_name.into();
        self.registrations.push(Registration::new(
            scope,
            "on_command",
            &name,
            Location::caller(),
        ));
        self.command_routes
            .insert(name.clone(), Route { scope, handler });
        self.command_defers.insert(name, immediate_defer);
        self.command_specs.push(spec);
    }

    pub(crate) fn registrations(&self) -> &[Registration] {
        &self.registrations
    }

    pub(crate) fn component_route(&self, custom_id: &str) -> Option<&Route> {
        self.component_routes
            .iter()
            .find(|(matcher, _)| matcher.matches(custom_id))
            .map(|(_, route)| route)
    }

    pub(crate) fn command_route(&self, qualified_name: &str) -> Option<&Route> {
        self.command_routes.get(qualified_name)
    }

    pub(crate) fn admit(
        &self,
        home: u64,
        guild_id: Option<u64>,
        scope: Scope,
    ) -> Result<(), Refusal> {
        let Some(guild_id) = guild_id else {
            return Ok(());
        };
        let Some(gate) = &self.gate else {
            return if guild_id == home {
                Ok(())
            } else {
                Err(Refusal {
                    reason: Denied::HomeOnly,
                    language: Language::De,
                })
            };
        };
        gate.enforce(guild_id, scope)
            .map(drop)
            .map_err(|reason| Refusal {
                reason,
                language: gate.language(guild_id),
            })
    }

    pub fn command_immediate_defer(&self, qualified_name: &str) -> ImmediateDefer {
        self.command_defers
            .get(qualified_name)
            .copied()
            .unwrap_or(ImmediateDefer::None)
    }

    /// Discord-Command-Definitionen für den Bulk-Sync.
    pub fn command_definitions(&self) -> Vec<Value> {
        // Subcommands ("steam links") teilen sich eine Top-Level-Definition —
        // Duplikate nach name dedupen, letzter gewinnt.
        let mut by_name: HashMap<String, Value> = HashMap::new();
        for spec in &self.command_specs {
            if let Some(name) = spec.definition.get("name").and_then(Value::as_str) {
                by_name.insert(name.to_string(), spec.definition.clone());
            }
        }
        by_name.into_values().collect()
    }

    pub fn resolve_component(&self, custom_id: &str) -> Option<Arc<dyn InteractionHandler>> {
        self.component_route(custom_id)
            .map(|route| route.handler.clone())
    }

    pub fn resolve_command(&self, qualified_name: &str) -> Option<Arc<dyn InteractionHandler>> {
        self.command_route(qualified_name)
            .map(|route| route.handler.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo(&'static str);

    #[async_trait::async_trait]
    impl InteractionHandler for Echo {
        async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
            BridgeReply::ephemeral_text(self.0)
        }
    }

    #[tokio::test]
    async fn exakt_vor_praefix_nach_registrierungsreihenfolge() {
        let mut router = InteractionRouter::new();
        router.on_custom_id(
            "betainvite:panel:start",
            Scope::HomeOnly,
            Arc::new(Echo("exact")),
        );
        router.on_prefix("betainvite:", Scope::HomeOnly, Arc::new(Echo("prefix")));

        let handler = router
            .resolve_component("betainvite:panel:start")
            .expect("handler");
        let reply = handler.handle(BridgeInteraction::default()).await;
        assert_eq!(reply.content.as_deref(), Some("exact"));

        let handler = router
            .resolve_component("betainvite:intent:community")
            .expect("prefix-handler");
        let reply = handler.handle(BridgeInteraction::default()).await;
        assert_eq!(reply.content.as_deref(), Some("prefix"));

        assert!(router.resolve_component("unbekannt").is_none());
    }

    #[test]
    fn command_definitionen_dedupen_nach_name() {
        let mut router = InteractionRouter::new();
        let spec = |name: &str| CommandSpec {
            definition: json!({ "name": name, "description": "x" }),
        };
        router.on_command(
            "steam links",
            Scope::HomeOnly,
            spec("steam"),
            Arc::new(Echo("a")),
        );
        router.on_command(
            "steam unlink",
            Scope::HomeOnly,
            spec("steam"),
            Arc::new(Echo("b")),
        );
        router.on_command(
            "betainvite",
            Scope::HomeOnly,
            spec("betainvite"),
            Arc::new(Echo("c")),
        );
        assert_eq!(router.command_definitions().len(), 2);
        assert!(router.resolve_command("steam links").is_some());
        assert!(router.resolve_command("steam unlink").is_some());
        assert!(router.resolve_command("gibtsnicht").is_none());
    }
}
