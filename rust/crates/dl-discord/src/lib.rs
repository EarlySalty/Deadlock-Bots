//! Discord-Glue für dl-bot.
//!
//! - [`adapter`]: serenity-basierte Implementierung der Ports von dl-broker
//!   und dl-changelog. REST-Aktionen funktionieren OHNE Gateway (nur Token);
//!   Cache-abhängige Abfragen (Voice-Member, Rollen-Mitglieder) brauchen die
//!   Gateway-Verbindung und melden das sonst sauber als Fehler.
//! - [`dispatcher`]: der EINE Event-Verteiler — Domänen subscriben auf
//!   normalisierte Events statt eigene Listener zu registrieren (ersetzt die
//!   5×voice/6×message-Listener-Wildwuchs des Python-Originals).
//! - [`gateway`]: serenity-Client-Aufbau. Der Gateway-Start ist user-gated
//!   (DL_BOT_GATEWAY=1) — bis zum Cutover hält der Python-Bot die Session.

pub mod adapter;
pub mod audit_log;
pub mod components_v2;
mod core_user_sync;
pub mod dispatch;
pub mod dispatcher;
pub mod dm_gate;
pub mod gateway;
pub mod guild_gate;
pub mod guild_scope;
pub mod interactions;
pub mod invite_tracker;
pub mod mcp_guard;
pub mod member_chunks;
pub mod supporter_welcome;
pub mod voice_cache;

pub use adapter::{DiscordAdapter, DISCORD_CALL_TIMEOUT_MESSAGE};
pub use dispatcher::{
    ChannelEvent, Dispatcher, GatewayEvent, InteractionEvent, MemberEvent, MessageAttachment,
    MessageDeleteEvent, MessageEvent, MessageRevisionEvent, PresenceEvent, RoleEvent,
    ScopedReceiver, VoiceEvent,
};
pub use dl_core::feature_key::FeatureKey;
pub use guild_gate::{log_scope_registrations, GuildGate, Scope};
pub use guild_scope::GuildScope;
pub use interactions::{
    BridgeAttachment, BridgeInteraction, BridgeReply, ChannelSender, CommandSpec, ImmediateDefer,
    InteractionHandler, InteractionRouter, ModalField, ModalSpec, ResponseMessageHook,
    CREW_BAN_PREFIX, MAX_ATTACHMENT_BYTES, SCAM_REVOKE_PREFIX, SLM_LINK_PREFIX,
    SLM_MANUAL_SUBMIT_PREFIX, SLM_REJECT_PREFIX, SPAM_LEARNING_PREFIX,
    STEAM_DEFERRED_COMPONENT_IDS, STEAM_FRIEND_CODE_MODAL_CUSTOM_ID, STEAM_PLUS_PREFIX,
    TWITCH_LIVE_TRACKING_PREFIX,
};
pub use invite_tracker::InviteTracker;

mod community;
pub use community::STREAMER_VC;

mod community_voice;
mod streamer_voice;
