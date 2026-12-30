//! Typisierte Betriebswerte für bestehende Konstruktoren. Die Schlüssel der
//! Projektion sind ausschließlich interne Kompatibilitätsnamen, keine ENV-Map.
use crate::bot_config::{BotConfig, BotConfigError};
use serde::{Deserialize, Serialize};

use crate::feature_key::FeatureKey;
use std::{
    net::IpAddr,
    ops::RangeInclusive,
    path::{Path, PathBuf},
};

pub const STRIPE_MAX_UNIT_AMOUNT_CENTS: i64 = 99_999_999;
pub const SUPPORTER_MIN_CENTS: i64 = 500;
pub const SUPPORTER_TWITCH_CHANNELS: &[&str] = &["earlysalty", "dach_lock", "zro_dl"];
pub const SUPPORTER_TIER_MIN_EUR: u64 = SUPPORTER_MIN_CENTS as u64 / 100;
pub const SUPPORTER_TIER_MAX_EUR: u64 = STRIPE_MAX_UNIT_AMOUNT_CENTS as u64 / 100;
pub const SUPPORTER_MAX_TIERS: usize = 5;
pub const SUPPORTER_CUTOVER_GRACE_DAYS: i32 = 31;
pub const SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE: RangeInclusive<u64> = 60..=86_400;
pub const SUPPORTER_MAX_REVOKES_RANGE: RangeInclusive<u64> = 0..=100;
const _: () = assert!(*SUPPORTER_MAX_REVOKES_RANGE.start() == 0);
pub const SUPPORTER_FUNDING_GOAL_CENTS_RANGE: RangeInclusive<i64> =
    SUPPORTER_MIN_CENTS..=STRIPE_MAX_UNIT_AMOUNT_CENTS;
pub const SUPPORTER_DEFAULT_MAX_REVOKES: u64 = 10;
pub const SUPPORTER_DEFAULT_SYNC_INTERVAL_SECONDS: u64 = 300;
pub const SUPPORTER_DEFAULT_FUNDING_GOAL_CENTS: i64 = 25_000;
pub const SUPPORTER_DEFAULT_TIERS_EUR: &[u64] = &[5, 10, 20, 50];
pub const STEAM_INVITE_TASK_WAIT_SECS: u64 = 90;
pub const STEAM_BOT_STRIPE_TIMEOUT_MS: u64 = 10_000;
pub const SUPPORTER_DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
const _: () = assert!(SUPPORTER_DEFAULT_REQUEST_TIMEOUT_MS > STEAM_BOT_STRIPE_TIMEOUT_MS);
pub const SUPPORTER_REQUEST_TIMEOUT_MS_RANGE: RangeInclusive<u64> =
    SUPPORTER_DEFAULT_REQUEST_TIMEOUT_MS..=60_000;
pub const DISCORD_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const DISCORD_CLIENT_TIMEOUT_MS: u64 = 60_000;
pub const HTTP_CONNECT_TIMEOUT_MS: u64 = 5_000;
pub const HTTP_POOL_IDLE_TIMEOUT_MS: u64 = 90_000;
pub const INTERNAL_API_CONNECT_TIMEOUT_MS: u64 = 3_000;
pub const TURNIER_PROPOSAL_TIMEOUT_MS: u64 = 60_000;
pub const TWITCH_INVITE_SYNC_TIMEOUT_MS: u64 = 15_000;
pub const BRAIN_RETRIEVAL_CONNECT_TIMEOUT_MS: u64 = 500;
pub const BRAIN_RETRIEVAL_TIMEOUT_MS: u64 = 5_000;
pub const DASHBOARD_SESSION_FLUSH_TIMEOUT_MS: u64 = 5_000;
pub const COACHING_DEFAULT_UPLOAD_TIMEOUT_MS: u64 = 60_000;
pub const COACHING_UPLOAD_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 5_000..=120_000;
pub const COACHING_DEFAULT_PRECHECK_TIMEOUT_MS: u64 = 3_000;
pub const COACHING_PRECHECK_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 500..=10_000;
pub const DISCORD_SCOPE_DEFAULT_FETCH_TIMEOUT_MS: u64 = 500;
pub const DISCORD_SCOPE_FETCH_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 100..=5_000;
pub const DISCORD_SCOPE_DEFAULT_CACHE_TTL_MS: u64 = 60_000;
pub const DISCORD_SCOPE_CACHE_TTL_MS_RANGE: RangeInclusive<u64> = 1_000..=600_000;
pub const DISCORD_SCOPE_DEFAULT_FAILURE_TTL_MS: u64 = 10_000;
pub const DISCORD_SCOPE_FAILURE_TTL_MS_RANGE: RangeInclusive<u64> = 1_000..=600_000;
pub const BRAIN_NOTICE_DM_DEFAULT_TIMEOUT_MS: u64 = 3_000;
pub const BRAIN_NOTICE_DM_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 500..=15_000;
pub const BRAIN_PRIVACY_CHECK_DEFAULT_TIMEOUT_MS: u64 = 2_000;
pub const BRAIN_PRIVACY_CHECK_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 100..=10_000;
pub const BRAIN_DAILY_ADMISSION_DEFAULT_TIMEOUT_MS: u64 = 2_000;
pub const BRAIN_DAILY_ADMISSION_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 100..=10_000;
pub const BRAIN_FOLLOWUP_CHECK_DEFAULT_TIMEOUT_MS: u64 = 12_000;
pub const BRAIN_FOLLOWUP_CHECK_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 500..=15_000;
pub const DISCORD_RATE_LIMIT_WAIT_BUDGET_MS: u64 = 2 * DISCORD_REQUEST_TIMEOUT_MS;
pub const DISCORD_CALL_TIMEOUT_MS: u64 =
    DISCORD_REQUEST_TIMEOUT_MS + DISCORD_RATE_LIMIT_WAIT_BUDGET_MS;
pub const DISCORD_UPLOAD_TIMEOUT_MS: u64 = 300_000;
const _: () =
    assert!(DISCORD_CALL_TIMEOUT_MS < *SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.start() * 1_000);

pub const RUNTIME_SPAN_MAX: u64 = 31_536_000;
pub const RUNTIME_DELAY_SECONDS_RANGE: RangeInclusive<u64> = 0..=RUNTIME_SPAN_MAX;
pub const RUNTIME_SPAN_RANGE: RangeInclusive<i64> = 1..=RUNTIME_SPAN_MAX as i64;
pub const BROKER_SECONDS_RANGE: RangeInclusive<f64> = 0.001..=RUNTIME_SPAN_MAX as f64;
pub const BRAIN_API_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 1..=120_000;
pub const BRAIN_API_DEFAULT_TIMEOUT_MS: u64 = 65_000;
pub const AGENT_ACCESS_VALIDATE_TIMEOUT_DEFAULT_MS: u64 = 3_000;
pub const AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE: RangeInclusive<u64> = 100..=30_000;
pub const BROKER_IDEMPOTENCY_MAX_ENTRIES_RANGE: RangeInclusive<usize> = 1..=1_000_000;
pub const BRAIN_DAILY_USER_LIMIT_RANGE: RangeInclusive<usize> = 1..=i64::MAX as usize;
pub const BRAIN_DAILY_DEFAULT_USER_LIMIT: usize = 500;
pub const BRAIN_MAX_QUESTION_LEN_RANGE: RangeInclusive<usize> = 1..=65_536;
pub const BRAIN_IMAGE_MAX_COUNT_RANGE: RangeInclusive<usize> = 1..=4;
pub const BRAIN_IMAGE_JPEG_QUALITY_RANGE: RangeInclusive<u64> = 40..=95;
pub const BRAIN_IMAGE_MAX_DOWNLOAD_BYTES_RANGE: RangeInclusive<u64> = 1..=i64::MAX as u64;
pub const BRAIN_IMAGE_MAX_EDGE_RANGE: RangeInclusive<u64> = 384..=12_000;
pub const PRESENCE_STATUS_MAX_CHARS: usize = 128;
pub const TWITCH_TIMEOUT_SECONDS_RANGE: RangeInclusive<f64> = 0.5..=3600.0;
const PUG_API_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 1..=120;
pub const TURNIER_LOBBY_API_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 1..=600;
pub const SCRIM_LOBBY_WAIT_SECONDS_RANGE: RangeInclusive<u64> = 1..=600;
pub const SCRIM_CARD_POST_STALE_SECONDS_RANGE: RangeInclusive<u64> = 30..=3600;
pub const REPO_REFRESH_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 10..=3600;
pub const UNIT_INTERVAL_RANGE: RangeInclusive<f64> = 0.0..=1.0;
pub const MATCHER_THRESHOLD_RANGE: RangeInclusive<i64> = 0..=100;
pub const MATCHER_MAX_AI_PER_SCAN_RANGE: RangeInclusive<u64> = 0..=1000;
pub const MATCHER_SCAN_INTERVAL_HOURS_RANGE: RangeInclusive<u64> = 0..=8760;
const _: () = assert!(*MATCHER_SCAN_INTERVAL_HOURS_RANGE.start() == 0);
pub const DISCORD_ID_RANGE: RangeInclusive<u64> = 1..=i64::MAX as u64;
pub const PORT_RANGE: RangeInclusive<u16> = 1..=u16::MAX;

pub const MASTER_BROKER_TOKEN_NAME: &str = "MASTER_BROKER_TOKEN";
pub const MAIN_BOT_TOKEN_NAME: &str = "MAIN_BOT_INTERNAL_TOKEN";
pub const TWITCH_TOKEN_NAME: &str = "TWITCH_INTERNAL_API_TOKEN";
pub const BROKER_TOKEN_NAMES: [&str; 3] = [
    MASTER_BROKER_TOKEN_NAME,
    MAIN_BOT_TOKEN_NAME,
    TWITCH_TOKEN_NAME,
];

pub fn token_by_names(lookup: impl Fn(&str) -> Option<String>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| token_value(&lookup, name))
}

fn token_value(lookup: impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    lookup(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub mod supporter_wire {
    pub const SUPPORTER_TOKEN_NAMES: [&str; 3] = [
        super::TWITCH_TOKEN_NAME,
        super::MASTER_BROKER_TOKEN_NAME,
        super::MAIN_BOT_TOKEN_NAME,
    ];
    pub const CHECKOUT_PATH: &str = "/supporter/v1/checkout";
    pub const TIP_PATH: &str = "/supporter/v1/tip";
    pub const PORTAL_PATH: &str = "/supporter/v1/portal";
    pub const FUNDING_PATH: &str = "/supporter/v1/funding";
    pub const TWITCH_CONNECT_PATH: &str = "/internal/supporter/twitch-connect-link";
    pub const DISCORD_ID_FIELD: &str = "discord_id";
    pub const TIER_FIELD: &str = "tier";
    pub const URL_FIELD: &str = "url";
    pub const ERROR_FIELD: &str = "error";
    pub const STATUS_FIELD: &str = "status";
    pub const STATUS_INCOMPLETE: &str = "incomplete";
    pub const FUNDING_CENTS_FIELD: &str = "monthly_cents_active";
    pub const NO_SUBSCRIPTION: &str = "no_subscription";
    pub const ALREADY_SUBSCRIBED: &str = "already_subscribed";
    pub const UNKNOWN_TIER: &str = "unknown_tier";
    pub const SUPPORTER_NOT_CONFIGURED: &str = "supporter_not_configured";
    pub const TIP_NOT_CONFIGURED: &str = "tip_not_configured";
    pub const PRICES_UNVERIFIED: &str = "prices_unverified";
    pub const AUTH_NOT_CONFIGURED: &str = "auth_not_configured";
    pub const TIP_REF_PREFIX: &str = "tip:";
    pub const TIP_VALID_DAYS: i64 = 31;
}

pub fn supporter_tiers_valid(tiers: &[u64]) -> bool {
    !tiers.is_empty()
        && tiers.len() <= SUPPORTER_MAX_TIERS
        && tiers
            .iter()
            .all(|eur| (SUPPORTER_TIER_MIN_EUR..=SUPPORTER_TIER_MAX_EUR).contains(eur))
        && tiers.windows(2).all(|pair| pair[0] < pair[1])
}

pub fn command_prefix_valid(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

pub fn presence_status_valid(value: &str) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= PRESENCE_STATUS_MAX_CHARS
        && !value.chars().any(char::is_control)
}

pub fn log_filter_valid(value: &str) -> bool {
    tracing_subscriber::EnvFilter::try_new(value).is_ok()
}

trait LookupValue {
    fn lookup_value(&self) -> String;
}
macro_rules! scalar { ($($ty:ty),*) => { $(impl LookupValue for $ty { fn lookup_value(&self) -> String { self.to_string() } })* }; }
scalar!(String, u64, i64, usize, u16, f64);
impl LookupValue for IpAddr {
    fn lookup_value(&self) -> String {
        match self {
            IpAddr::V4(value) => value.to_string(),
            IpAddr::V6(value) => format!("[{value}]"),
        }
    }
}
impl LookupValue for bool {
    fn lookup_value(&self) -> String {
        if *self { "1" } else { "0" }.into()
    }
}
impl LookupValue for PathBuf {
    fn lookup_value(&self) -> String {
        self.to_string_lossy().into_owned()
    }
}
impl<T: LookupValue> LookupValue for Vec<T> {
    fn lookup_value(&self) -> String {
        self.iter()
            .map(LookupValue::lookup_value)
            .collect::<Vec<_>>()
            .join(",")
    }
}

macro_rules! section {
    ($name:ident { $($field:ident : $ty:ty => $($key:literal)|+),* $(,)? } $(internal { $($inner:ident : $inner_ty:ty),* $(,)? })?) => {
        #[derive(Clone, Default, Deserialize, Serialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $(pub $field: Option<$ty>,)* $($(pub $inner: Option<$inner_ty>,)*)? }
        impl $name { fn lookup(&self, key: &str) -> Option<String> { match key { $($($key)|+ => self.$field.as_ref().map(LookupValue::lookup_value),)* _ => None } } }
    };
}

section!(StartOptions {
    log_filter: String => "RUST_LOG",
    owner_id: u64 => "OWNER_ID",
    command_prefix: String => "COMMAND_PREFIX",
    presence_status: String => "DL_BOT_PRESENCE_STATUS",
    command_sync: bool => "DL_BOT_COMMAND_SYNC" | "COMMAND_SYNC_ON_START",
    command_scope: String => "DL_BOT_COMMAND_START_SCOPE" | "DL_BOT_COMMAND_SCOPE" | "COMMAND_SYNC_START_SCOPE",
    command_guild_id: u64 => "DL_BOT_COMMAND_GUILD_ID" | "GUILD_ID",
    presence_intent: bool => "DL_ENABLE_PRESENCE_INTENT",
    pid_file: PathBuf => "DL_BOT_PID_FILE",
    broker_host: IpAddr => "MASTER_BROKER_HOST",
    broker_channels: Vec<u64> => "MASTER_BROKER_ALLOWED_CHANNEL_IDS" | "MASTER_BROKER_ALLOW_CHANNEL_IDS" | "MASTER_BROKER_CHANNEL_ALLOWLIST_IDS",
    broker_guilds: Vec<u64> => "MASTER_BROKER_ALLOWED_GUILD_IDS" | "MASTER_BROKER_ALLOW_GUILD_IDS" | "MASTER_BROKER_GUILD_ALLOWLIST_IDS",
    broker_roles: Vec<u64> => "MASTER_BROKER_ALLOWED_ROLE_IDS" | "MASTER_BROKER_ALLOW_ROLE_IDS" | "MASTER_BROKER_ROLE_ALLOWLIST_IDS",
    broker_idempotency_ttl_seconds: f64 => "MASTER_BROKER_IDEMPOTENCY_TTL_SECONDS",
    broker_inflight_ttl_seconds: f64 => "MASTER_BROKER_IDEMPOTENCY_INFLIGHT_TTL_SECONDS",
    broker_waiter_timeout_seconds: f64 => "MASTER_BROKER_IDEMPOTENCY_WAITER_TIMEOUT_SECONDS",
    broker_idempotency_max_entries: usize => "MASTER_BROKER_IDEMPOTENCY_MAX_ENTRIES",
    mcp_host: IpAddr => "MCP_CONNECTOR_HOST",
    mcp_port: u16 => "MCP_CONNECTOR_PORT",
    mcp_guild_id: u64 => "MCP_DEFAULT_GUILD_ID",
    mcp_export_dir: PathBuf => "MCP_EXPORT_DIR",
    mcp_verified_role_id: u64 => "MCP_VERIFIED_ROLE_ID",
});

section!(BridgeOptions {
    twitch_api_url: String => "TWITCH_INTERNAL_API_BASE_URL",
    twitch_host: IpAddr => "TWITCH_INTERNAL_API_HOST",
    twitch_port: u16 => "TWITCH_INTERNAL_API_PORT",
    twitch_timeout_seconds: f64 => "TWITCH_INTERNAL_API_TIMEOUT_SEC",
    twitch_allow_non_loopback: bool => "TWITCH_INTERNAL_API_ALLOW_NON_LOOPBACK",
    turnier_api_url: String => "TURNIER_INTERNAL_API_BASE_URL",
    pug_api_timeout_seconds: u64 => "TURNIER_PUG_API_TIMEOUT_SECONDS",
    turnier_lobby_api_timeout_seconds: u64 => "TURNIER_LOBBY_API_TIMEOUT_SECONDS",
    website_api_url: String => "WEBSITE_API_BASE",
    matcher_enabled: bool => "STREAMER_LINK_ENABLED",
    matcher_guild_id: u64 => "STREAMER_GUILD_ID",
    matcher_notify_channel_id: u64 => "STREAMER_LINK_NOTIFY_CHANNEL_ID",
    matcher_role_id: u64 => "STREAMER_ROLE_ID",
    matcher_auto_threshold: i64 => "STREAMER_LINK_AUTO_THRESHOLD",
    matcher_review_threshold: i64 => "STREAMER_LINK_REVIEW_THRESHOLD",
    matcher_fuzzy_floor: f64 => "STREAMER_LINK_FUZZY_FLOOR",
    matcher_max_ai_per_scan: u64 => "STREAMER_LINK_MAX_AI_PER_SCAN",
    matcher_scan_interval_hours: u64 => "STREAMER_LINK_SCAN_INTERVAL_HOURS",
    matcher_ai_provider: String => "STREAMER_LINK_AI_PROVIDER",
});

section!(DashboardOptions {
    discord_client_id: String => "DISCORD_OAUTH_CLIENT_ID",
    host: IpAddr => "DASHBOARD_HOST",
    public_url: String => "MASTER_DASHBOARD_PUBLIC_URL",
    listen_url: String => "MASTER_DASHBOARD_LISTEN_URL",
    broker_url: String => "MASTER_BROKER_BASE_URL",
    allowed_origins: Vec<String> => "MASTER_DASHBOARD_ALLOWED_ORIGINS",
    auth_guild_ids: Vec<u64> => "MASTER_DASHBOARD_AUTH_GUILD_IDS",
    owner_user_id: u64 => "MASTER_DASHBOARD_OWNER_USER_ID",
    moderator_role_id: u64 => "MASTER_DASHBOARD_MODERATOR_ROLE_ID",
    audit_bot_user_id: u64 => "DISCORD_BOT_USER_ID",
    session_ttl_seconds: i64 => "MASTER_DASHBOARD_SESSION_TTL_SEC",
    oauth_state_ttl_seconds: i64 => "MASTER_DASHBOARD_OAUTH_STATE_TTL_SEC" | "DEADLOCK_OAUTH_STATE_TTL_SECONDS",
    discord_redirect_uri: String => "MASTER_DASHBOARD_DISCORD_REDIRECT_URI",
    discord_api_base: String => "DISCORD_API_BASE",
    data_dir: PathBuf => "DEADLOCK_DB_DIR",
    mod_audit_dir: PathBuf => "MOD_AUDIT_DIR",
    repostats_base: PathBuf => "REPOSTATS_BASE",
    repostats_out: PathBuf => "REPOSTATS_OUT",
    repostats_bin: PathBuf => "REPOSTATS_BIN",
    repo_refresh_timeout_seconds: u64 => "MASTER_DASHBOARD_REPO_REFRESH_TIMEOUT_SEC",
    insights_guild_id: u64 => "DISCORD_INSIGHTS_GUILD_ID",
    insights_archive_dir: PathBuf => "INSIGHTS_ARCHIVE_DIR",
});

section!(WebOptions {
    cookie_secure: bool => "PUBLIC_STATS_COOKIE_SECURE",
    insecure_cookie: bool => "PUBLIC_STATS_INSECURE_COOKIE",
    cors_origins: Vec<String> => "PUBLIC_STATS_CORS_ORIGINS",
    dashboard_base: String => "DASHBOARD_INTERNAL_API_BASE",
    callback_url: String => "PUBLIC_STATS_CALLBACK_URL",
    stats_host: IpAddr => "PUBLIC_STATS_HOST",
    tierlist_host: IpAddr => "TIERLIST_PUBLIC_HOST",
    static_dir: PathBuf => "DL_STATIC_DIR",
    tierlist_refresh: bool => "DL_TIERLIST_REFRESH",
    agent_validate_timeout_ms: u64 => "AGENT_ACCESS_VALIDATE_TIMEOUT_MS",
});

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoachingRecipientMode {
    FutureOnly,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum CoachingRecipientAllowlist {
    Ids(Vec<u64>),
    Mode(CoachingRecipientMode),
}

section!(CommunityOptions {
    steam_voice_nudge: bool => "DL_STEAM_VOICE_NUDGE_ENABLED",
    lfg_forum_cutover: bool => "DL_LFG_FORUM_CUTOVER",
    lfg_panel_channel_id: u64 => "DL_LFG_PANEL_CHANNEL_ID",
    lfg_forum_channel_id: u64 => "DL_LFG_FORUM_CHANNEL_ID",
    router_auto_move: bool => "DL_ROUTER_AUTO_MOVE_ENABLED",
    router_lobby_fill: bool => "DL_ROUTER_LOBBY_FILL_ENABLED",
    router_auto_move_delay_seconds: u64 => "DL_ROUTER_AUTO_MOVE_DELAY_SECONDS",
    survey_pulse: bool => "SURVEY_PULSE_ENABLED",
    survey_interval_days: i64 => "SURVEY_PULSE_INTERVAL_DAYS",
    scrim_visible_vcs: bool => "DL_SCRIM_VISIBLE_VCS_ENABLED",
    scrim_category_id: u64 => "DL_SCRIM_VISIBLE_VCS_CATEGORY_ID",
    scrim_lagebild: bool => "DL_SCRIM_LAGEBILD_ENABLED",
    scrim_lobby_create_timeout_seconds: u64 => "DL_SCRIM_LOBBY_CREATE_TIMEOUT_SECONDS",
    scrim_lobby_late_create_grace_seconds: u64 => "DL_SCRIM_LOBBY_LATE_CREATE_GRACE_SECONDS",
    scrim_lobby_invite_timeout_seconds: u64 => "DL_SCRIM_LOBBY_INVITE_TIMEOUT_SECONDS",
    scrim_lobby_spectator_timeout_seconds: u64 => "DL_SCRIM_LOBBY_SPECTATOR_TIMEOUT_SECONDS",
    scrim_lobby_leave_timeout_seconds: u64 => "DL_SCRIM_LOBBY_LEAVE_TIMEOUT_SECONDS",
    scrim_result_timeout_seconds: u64 => "DL_SCRIM_RESULT_TIMEOUT_SECONDS",
    scrim_card_post_stale_seconds: u64 => "DL_SCRIM_CARD_POST_STALE_SECONDS",
    player_finder: bool => "PLAYER_FINDER_ENABLED",
    lfg_freetext: bool => "DL_LFG_FREITEXT_ENABLED",
    lfg_freetext_channel_id: u64 => "DL_LFG_FREITEXT_CHANNEL_ID",
    voice_hint: bool => "DL_VOICE_HINT_ENABLED",
    brain_help_channel_id: u64 => "DL_BRAIN_HELP_CHANNEL_ID",
    concierge_enabled: bool => "DL_CONCIERGE_ENABLED",
    concierge_test_users: Vec<u64> => "DL_CONCIERGE_TEST_USER_ALLOWLIST",
    concierge_fallback_category_id: u64 => "DL_CONCIERGE_FALLBACK_CATEGORY_ID",
    concierge_pate_category_id: u64 => "DL_CONCIERGE_PATE_CATEGORY_ID",
    concierge_pate_channel_id: u64 => "DL_CONCIERGE_PATE_CHANNEL_ID",
    concierge_pate_panel_channel_id: u64 => "DL_CONCIERGE_PATE_PANEL_CHANNEL_ID",
    concierge_pate_help_channel_id: u64 => "DL_CONCIERGE_PATE_HELP_CHANNEL_ID",
    concierge_mod_role_id: u64 => "DL_CONCIERGE_MOD_PING_ROLE_ID",
    concierge_active_minutes: i64 => "DL_CONCIERGE_ACTIVE_THRESHOLD_MINUTES",
    concierge_brand_emoji: String => "DL_CONCIERGE_BRAND_EMOJI",
    concierge_free_voice: bool => "CONCIERGE_FREE_VOICE",
    concierge_proactive: bool => "DL_CONCIERGE_PROACTIVE",
    recording_state_dir: PathBuf => "SCRIM_RECORD_STATE_DIR",
    recording_rclone_path: PathBuf => "SCRIM_RECORD_RCLONE_PATH",
    recording_archive_base: String => "SCRIM_RECORD_ARCHIVE_BASE",
} internal {
    supporter_role_grant_apply: bool,
    supporter_role_sync_apply: bool,
    supporter_role_sync_max_revokes: u64,
    supporter_sync_interval_seconds: u64,
    supporter_funding_goal_cents: i64,
    supporter_twitch_api_base: String,
    supporter_request_timeout_ms: u64,
    supporter_tiers_eur: Vec<u64>,
    coaching_upload_timeout_ms: u64,
    coaching_precheck_timeout_ms: u64,
    coaching_recipient_allowlist: CoachingRecipientAllowlist,
    coaching_takeaway_reminder_enabled: bool,
    voice_lane_panel_enabled: bool,
});

section!(ModerationOptions {
    channel_id: u64 => "MODERATION_CHANNEL_ID",
    scan_channel_ids: Vec<u64> => "MOD_SCAN_CHANNEL_IDS" | "AI_MODERATOR_SCAN_CHANNEL_IDS",
    invite_allowlist: Vec<String> => "INVITE_ALLOWLIST_FALLBACK",
    analyze_flag_threshold: f64 => "MOD_ANALYZE_FLAG_THRESHOLD",
    auto_verify_threshold: f64 => "MOD_AUTO_VERIFY_THRESHOLD",
    propose_verify_threshold: f64 => "MOD_PROPOSE_VERIFY_THRESHOLD",
    timeout_minutes: i64 => "MOD_TIMEOUT_MINUTES",
    behavior_proposal_timeout_minutes: i64 => "MOD_BEHAVIOR_PROPOSAL_TIMEOUT_MINUTES",
    ai_moderator: bool => "AI_MODERATOR_ENABLE",
});

section!(AiOptions {
    openai_base_url: String => "OPENAI_BASE_URL",
    openai_model: String => "OPENAI_MODEL" | "AI_OPENAI_MODEL",
    fireworks_base_url: String => "FIREWORK_BASE_URL" | "FIREWORKS_BASE_URL",
    turnier_model: String => "TURNIER_AI_MODEL",
    moderation_text_model: String => "MOD_TEXT_ANALYZE_MODEL",
    moderation_image_model: String => "MOD_IMAGE_ANALYZE_MODEL",
    moderation_verify_model: String => "MOD_VERIFY_MODEL",
    concierge_model: String => "DL_CONCIERGE_MODEL",
    transparency_enabled: bool => "DL_AI_TRANSPARENCY_ENABLED",
    transparency_channel_id: u64 => "DL_AI_TRANSPARENCY_CHANNEL_ID",
    transparency_include_moderation: bool => "DL_AI_TRANSPARENCY_INCLUDE_MODERATION",
    transparency_error_repeat_seconds: u64 => "DL_AI_TRANSPARENCY_ERROR_REPEAT_SECONDS",
    transparency_error_followup_seconds: u64 => "DL_AI_TRANSPARENCY_ERROR_FOLLOWUP_SECONDS",
    brain_command_enabled: bool => "BRAIN_CMD_ENABLED",
    brain_channels: Vec<u64> => "BRAIN_CHANNEL_ALLOWLIST",
    brain_daily_user_limit: usize => "BRAIN_DAILY_USER_LIMIT",
    brain_daily_role_limits: Vec<String> => "BRAIN_DAILY_ROLE_LIMITS",
    brain_max_question_len: usize => "BRAIN_MAX_QUESTION_LEN",
    brain_api_endpoint: String => "BRAIN_API_ENDPOINT",
    brain_api_timeout_ms: u64 => "BRAIN_API_TIMEOUT_MS",
    community_brain_answers: bool => "DL_COMMUNITY_BRAIN_ANSWERS",
    brain_image_max_count: usize => "BRAIN_IMAGE_MAX_COUNT",
    brain_image_max_download_bytes: u64 => "BRAIN_IMAGE_MAX_DOWNLOAD_BYTES",
    brain_image_max_edge: u64 => "BRAIN_IMAGE_MAX_EDGE",
    brain_image_jpeg_quality: u64 => "BRAIN_IMAGE_JPEG_QUALITY",
    brain_image_followup_seconds: u64 => "BRAIN_IMAGE_FOLLOWUP_SECONDS",
} internal {
    discord_scope_fetch_timeout_ms: u64,
    discord_scope_cache_ttl_ms: u64,
    discord_scope_failure_ttl_ms: u64,
    brain_notice_dm_timeout_ms: u64,
    brain_privacy_check_timeout_ms: u64,
    brain_daily_admission_timeout_ms: u64,
    brain_followup_check_timeout_ms: u64,
    brain_voice: bool,
    brain_voice_channels: Vec<u64>,
    brain_serious_channels: Vec<u64>,
});

section!(ClipStudioOptions {
    enabled: bool => "CLIP_STUDIO_ENABLED",
    guild_id: u64 => "CLIP_STUDIO_GUILD_ID",
    bind: String => "CLIP_STUDIO_BIND",
    public_origin: String => "CLIP_STUDIO_PUBLIC_ORIGIN",
    storage_root: PathBuf => "CLIP_STUDIO_STORAGE_ROOT",
    max_upload_bytes: u64 => "CLIP_STUDIO_MAX_UPLOAD_BYTES",
    disk_reserve_bytes: u64 => "CLIP_STUDIO_DISK_RESERVE_BYTES",
    clamd_socket: PathBuf => "CLIP_STUDIO_CLAMD_SOCKET",
    ytdlp_path: PathBuf => "CLIP_STUDIO_YTDLP_PATH",
    ffprobe_path: PathBuf => "CLIP_STUDIO_FFPROBE_PATH",
    ffmpeg_path: PathBuf => "CLIP_STUDIO_FFMPEG_PATH",
    tb_api_base: String => "CLIP_STUDIO_TB_API_BASE",
    tb_dashboard_url: String => "CLIP_STUDIO_TB_DASHBOARD_URL",
    probe_timeout_seconds: u64 => "CLIP_STUDIO_PROBE_TIMEOUT_SECONDS",
    download_timeout_seconds: u64 => "CLIP_STUDIO_DOWNLOAD_TIMEOUT_SECONDS",
    scan_timeout_seconds: u64 => "CLIP_STUDIO_SCAN_TIMEOUT_SECONDS",
    http_timeout_seconds: u64 => "CLIP_STUDIO_HTTP_TIMEOUT_SECONDS",
    publish_timeout_seconds: u64 => "CLIP_STUDIO_PUBLISH_TIMEOUT_SECONDS",
    job_max_attempts: u64 => "CLIP_STUDIO_JOB_MAX_ATTEMPTS",
    job_max_age_seconds: u64 => "CLIP_STUDIO_JOB_MAX_AGE_SECONDS",
    post_max_age_seconds: u64 => "CLIP_STUDIO_POST_MAX_AGE_SECONDS",
});

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GuildSettingsOptions {
    pub stored_features: Vec<FeatureKey>,
    pub purge_enabled: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum PathKind {
    File,
    Directory,
}

impl PathKind {
    pub(crate) fn accepts(self, path: &Path) -> bool {
        let text = path.to_string_lossy();
        !text.trim().is_empty()
            && !text.chars().any(char::is_control)
            && !(matches!(self, Self::File) && text.ends_with('/'))
    }
}

macro_rules! path_settings {
    ($config:ident, $($borrow:tt)+) => {
        [
            ($($borrow)+ $config.start.pid_file, PathKind::File),
            ($($borrow)+ $config.start.mcp_export_dir, PathKind::Directory),
            ($($borrow)+ $config.dashboard.data_dir, PathKind::Directory),
            ($($borrow)+ $config.dashboard.mod_audit_dir, PathKind::Directory),
            ($($borrow)+ $config.dashboard.repostats_base, PathKind::Directory),
            ($($borrow)+ $config.dashboard.repostats_out, PathKind::File),
            ($($borrow)+ $config.dashboard.repostats_bin, PathKind::File),
            ($($borrow)+ $config.dashboard.insights_archive_dir, PathKind::Directory),
            ($($borrow)+ $config.web.static_dir, PathKind::Directory),
            ($($borrow)+ $config.community.recording_state_dir, PathKind::Directory),
            ($($borrow)+ $config.community.recording_rclone_path, PathKind::File),
            ($($borrow)+ $config.clip_studio.storage_root, PathKind::Directory),
            ($($borrow)+ $config.clip_studio.clamd_socket, PathKind::File),
            ($($borrow)+ $config.clip_studio.ytdlp_path, PathKind::File),
            ($($borrow)+ $config.clip_studio.ffprobe_path, PathKind::File),
            ($($borrow)+ $config.clip_studio.ffmpeg_path, PathKind::File),
        ]
    };
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuntimeConfig {
    pub start: StartOptions,
    pub bridges: BridgeOptions,
    pub dashboard: DashboardOptions,
    pub web: WebOptions,
    pub community: CommunityOptions,
    pub moderation: ModerationOptions,
    pub ai: AiOptions,
    pub clip_studio: ClipStudioOptions,
    pub guild_settings: GuildSettingsOptions,
}

impl RuntimeConfig {
    pub fn lookup(&self, key: &str) -> Option<String> {
        self.start
            .lookup(key)
            .or_else(|| self.bridges.lookup(key))
            .or_else(|| self.dashboard.lookup(key))
            .or_else(|| self.web.lookup(key))
            .or_else(|| self.community.lookup(key))
            .or_else(|| self.moderation.lookup(key))
            .or_else(|| self.ai.lookup(key))
            .or_else(|| self.clip_studio.lookup(key))
    }

    pub fn resolve_paths(&mut self, base: &Path) {
        let config = self;
        for (path, _) in path_settings!(config, &mut) {
            if let Some(path) = path {
                if path.is_relative() {
                    *path = base.join(&*path);
                }
            }
        }
    }

    pub fn validate(&self) -> Result<(), BotConfigError> {
        let invalid = || BotConfigError::Validation("Ungültiger Betriebswert in runtime");
        for seconds in [
            self.community.router_auto_move_delay_seconds,
            self.ai.transparency_error_repeat_seconds,
            self.ai.transparency_error_followup_seconds,
        ]
        .into_iter()
        .flatten()
        {
            if !RUNTIME_DELAY_SECONDS_RANGE.contains(&seconds) {
                return Err(invalid());
            }
        }
        if self
            .dashboard
            .repo_refresh_timeout_seconds
            .is_some_and(|seconds| !REPO_REFRESH_TIMEOUT_SECONDS_RANGE.contains(&seconds))
            || self
                .web
                .agent_validate_timeout_ms
                .is_some_and(|ms| !AGENT_ACCESS_VALIDATE_TIMEOUT_MS_RANGE.contains(&ms))
        {
            return Err(invalid());
        }
        if self
            .ai
            .brain_daily_user_limit
            .is_some_and(|limit| !BRAIN_DAILY_USER_LIMIT_RANGE.contains(&limit))
            || self
                .ai
                .brain_daily_role_limits
                .iter()
                .flatten()
                .any(|entry| parse_brain_daily_role_limit(entry).is_none())
        {
            return Err(invalid());
        }
        if self
            .ai
            .brain_max_question_len
            .is_some_and(|length| !BRAIN_MAX_QUESTION_LEN_RANGE.contains(&length))
            || self
                .ai
                .brain_image_max_count
                .is_some_and(|count| !BRAIN_IMAGE_MAX_COUNT_RANGE.contains(&count))
            || self
                .ai
                .brain_image_jpeg_quality
                .is_some_and(|quality| !BRAIN_IMAGE_JPEG_QUALITY_RANGE.contains(&quality))
            || self
                .ai
                .brain_image_max_download_bytes
                .is_some_and(|bytes| !BRAIN_IMAGE_MAX_DOWNLOAD_BYTES_RANGE.contains(&bytes))
            || self
                .ai
                .brain_image_max_edge
                .is_some_and(|edge| !BRAIN_IMAGE_MAX_EDGE_RANGE.contains(&edge))
        {
            return Err(invalid());
        }
        if self
            .ai
            .brain_api_timeout_ms
            .is_some_and(|ms| !BRAIN_API_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .community
                .supporter_sync_interval_seconds
                .is_some_and(|seconds| !SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.contains(&seconds))
            || self
                .community
                .supporter_role_sync_max_revokes
                .is_some_and(|count| !SUPPORTER_MAX_REVOKES_RANGE.contains(&count))
            || self
                .community
                .supporter_funding_goal_cents
                .is_some_and(|cents| !SUPPORTER_FUNDING_GOAL_CENTS_RANGE.contains(&cents))
            || self
                .community
                .supporter_request_timeout_ms
                .is_some_and(|ms| !SUPPORTER_REQUEST_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .community
                .supporter_tiers_eur
                .as_deref()
                .is_some_and(|tiers| !supporter_tiers_valid(tiers))
            || self
                .community
                .coaching_upload_timeout_ms
                .is_some_and(|ms| !COACHING_UPLOAD_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .community
                .coaching_precheck_timeout_ms
                .is_some_and(|ms| !COACHING_PRECHECK_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .ai
                .discord_scope_fetch_timeout_ms
                .is_some_and(|ms| !DISCORD_SCOPE_FETCH_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .ai
                .discord_scope_cache_ttl_ms
                .is_some_and(|ms| !DISCORD_SCOPE_CACHE_TTL_MS_RANGE.contains(&ms))
            || self
                .ai
                .discord_scope_failure_ttl_ms
                .is_some_and(|ms| !DISCORD_SCOPE_FAILURE_TTL_MS_RANGE.contains(&ms))
            || self
                .ai
                .brain_notice_dm_timeout_ms
                .is_some_and(|ms| !BRAIN_NOTICE_DM_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .ai
                .brain_privacy_check_timeout_ms
                .is_some_and(|ms| !BRAIN_PRIVACY_CHECK_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .ai
                .brain_daily_admission_timeout_ms
                .is_some_and(|ms| !BRAIN_DAILY_ADMISSION_TIMEOUT_MS_RANGE.contains(&ms))
            || self
                .ai
                .brain_followup_check_timeout_ms
                .is_some_and(|ms| !BRAIN_FOLLOWUP_CHECK_TIMEOUT_MS_RANGE.contains(&ms))
            || (self.ai.brain_command_enabled == Some(true)
                && self
                    .ai
                    .brain_api_endpoint
                    .as_deref()
                    .is_none_or(str::is_empty))
        {
            return Err(invalid());
        }
        for text in [
            &self.ai.openai_model,
            &self.ai.turnier_model,
            &self.ai.moderation_text_model,
            &self.ai.moderation_image_model,
            &self.ai.moderation_verify_model,
            &self.ai.concierge_model,
            &self.community.recording_archive_base,
        ]
        .into_iter()
        .flatten()
        {
            if text.trim().is_empty() || text.chars().any(char::is_control) {
                return Err(invalid());
            }
        }
        if self
            .start
            .log_filter
            .as_deref()
            .is_some_and(|filter| !log_filter_valid(filter))
        {
            return Err(invalid());
        }
        if self
            .dashboard
            .discord_client_id
            .as_deref()
            .is_some_and(|value| {
                value
                    .parse::<u64>()
                    .map_or(true, |id| !DISCORD_ID_RANGE.contains(&id))
            })
            || self
                .start
                .command_prefix
                .as_deref()
                .is_some_and(|value| !command_prefix_valid(value))
            || self
                .start
                .presence_status
                .as_deref()
                .is_some_and(|value| !presence_status_valid(value))
        {
            return Err(invalid());
        }
        for seconds in [
            self.start.broker_idempotency_ttl_seconds,
            self.start.broker_inflight_ttl_seconds,
            self.start.broker_waiter_timeout_seconds,
        ]
        .into_iter()
        .flatten()
        {
            if !seconds.is_finite() || !BROKER_SECONDS_RANGE.contains(&seconds) {
                return Err(invalid());
            }
        }
        if self
            .start
            .broker_idempotency_max_entries
            .is_some_and(|value| !BROKER_IDEMPOTENCY_MAX_ENTRIES_RANGE.contains(&value))
        {
            return Err(invalid());
        }
        if self
            .start
            .command_scope
            .as_deref()
            .is_some_and(|value| !matches!(value, "guild" | "global" | "both"))
        {
            return Err(invalid());
        }
        for port in [self.start.mcp_port, self.bridges.twitch_port]
            .into_iter()
            .flatten()
        {
            if !PORT_RANGE.contains(&port) {
                return Err(invalid());
            }
        }
        for host in [
            self.start.broker_host,
            self.start.mcp_host,
            self.dashboard.host,
            self.web.stats_host,
            self.web.tierlist_host,
        ]
        .into_iter()
        .flatten()
        {
            if !host.is_loopback() {
                return Err(invalid());
            }
        }
        if self.bridges.twitch_api_url.is_none()
            && !self.bridges.twitch_allow_non_loopback.unwrap_or(false)
            && self
                .bridges
                .twitch_host
                .is_some_and(|host| !host.is_loopback())
        {
            return Err(invalid());
        }
        for threshold in [
            self.moderation.analyze_flag_threshold,
            self.moderation.auto_verify_threshold,
            self.moderation.propose_verify_threshold,
        ]
        .into_iter()
        .flatten()
        {
            if !threshold.is_finite() || !UNIT_INTERVAL_RANGE.contains(&threshold) {
                return Err(invalid());
            }
        }
        for ttl in [
            self.community.survey_interval_days,
            self.community.concierge_active_minutes,
            self.moderation.timeout_minutes,
            self.moderation.behavior_proposal_timeout_minutes,
            self.dashboard.session_ttl_seconds,
            self.dashboard.oauth_state_ttl_seconds,
        ]
        .into_iter()
        .flatten()
        {
            if !RUNTIME_SPAN_RANGE.contains(&ttl) {
                return Err(invalid());
            }
        }
        if self.bridges.twitch_timeout_seconds.is_some_and(|value| {
            !value.is_finite() || !TWITCH_TIMEOUT_SECONDS_RANGE.contains(&value)
        }) || self
            .bridges
            .pug_api_timeout_seconds
            .is_some_and(|value| !PUG_API_TIMEOUT_SECONDS_RANGE.contains(&value))
            || self
                .bridges
                .turnier_lobby_api_timeout_seconds
                .is_some_and(|value| !TURNIER_LOBBY_API_TIMEOUT_SECONDS_RANGE.contains(&value))
            || [
                self.community.scrim_lobby_create_timeout_seconds,
                self.community.scrim_lobby_late_create_grace_seconds,
                self.community.scrim_lobby_invite_timeout_seconds,
                self.community.scrim_lobby_spectator_timeout_seconds,
                self.community.scrim_lobby_leave_timeout_seconds,
                self.community.scrim_result_timeout_seconds,
            ]
            .into_iter()
            .flatten()
            .any(|value| !SCRIM_LOBBY_WAIT_SECONDS_RANGE.contains(&value))
            || self
                .community
                .scrim_card_post_stale_seconds
                .is_some_and(|value| !SCRIM_CARD_POST_STALE_SECONDS_RANGE.contains(&value))
            || self
                .bridges
                .matcher_fuzzy_floor
                .is_some_and(|value| !value.is_finite() || !UNIT_INTERVAL_RANGE.contains(&value))
            || self
                .bridges
                .matcher_max_ai_per_scan
                .is_some_and(|count| !MATCHER_MAX_AI_PER_SCAN_RANGE.contains(&count))
            || self
                .bridges
                .matcher_scan_interval_hours
                .is_some_and(|hours| !MATCHER_SCAN_INTERVAL_HOURS_RANGE.contains(&hours))
        {
            return Err(invalid());
        }
        for threshold in [
            self.bridges.matcher_auto_threshold,
            self.bridges.matcher_review_threshold,
        ]
        .into_iter()
        .flatten()
        {
            if !MATCHER_THRESHOLD_RANGE.contains(&threshold) {
                return Err(invalid());
            }
        }
        for id in [
            self.start.owner_id,
            self.start.command_guild_id,
            self.start.mcp_guild_id,
            self.start.mcp_verified_role_id,
            self.bridges.matcher_guild_id,
            self.bridges.matcher_notify_channel_id,
            self.bridges.matcher_role_id,
            self.dashboard.owner_user_id,
            self.dashboard.moderator_role_id,
            self.dashboard.audit_bot_user_id,
            self.dashboard.insights_guild_id,
            self.community.lfg_panel_channel_id,
            self.community.lfg_forum_channel_id,
            self.community.lfg_freetext_channel_id,
            self.community.brain_help_channel_id,
            self.community.scrim_category_id,
            self.community.concierge_fallback_category_id,
            self.community.concierge_pate_category_id,
            self.community.concierge_pate_channel_id,
            self.community.concierge_pate_panel_channel_id,
            self.community.concierge_pate_help_channel_id,
            self.community.concierge_mod_role_id,
            self.moderation.channel_id,
            self.ai.transparency_channel_id,
        ]
        .into_iter()
        .flatten()
        {
            if !DISCORD_ID_RANGE.contains(&id) {
                return Err(invalid());
            }
        }
        for list in [
            &self.start.broker_channels,
            &self.start.broker_guilds,
            &self.start.broker_roles,
            &self.dashboard.auth_guild_ids,
            &self.community.concierge_test_users,
            &self.moderation.scan_channel_ids,
            &self.ai.brain_channels,
            &self.ai.brain_voice_channels,
            &self.ai.brain_serious_channels,
        ]
        .into_iter()
        .flatten()
        {
            if list.iter().any(|id| !DISCORD_ID_RANGE.contains(id)) {
                return Err(invalid());
            }
        }
        if let (Some(voiced), Some(serious)) = (
            &self.ai.brain_voice_channels,
            &self.ai.brain_serious_channels,
        ) {
            if voiced.iter().any(|id| serious.contains(id)) {
                return Err(invalid());
            }
        }
        if let Some(CoachingRecipientAllowlist::Ids(ids)) =
            &self.community.coaching_recipient_allowlist
        {
            if ids.iter().any(|id| !DISCORD_ID_RANGE.contains(id)) {
                return Err(invalid());
            }
        }
        let config = self;
        for (path, kind) in path_settings!(config, &) {
            if path.as_deref().is_some_and(|path| !kind.accepts(path)) {
                return Err(BotConfigError::Validation(
                    "Pfad in runtime ist leer, enthält Steuerzeichen oder zeigt auf einen Ordner statt auf eine Datei",
                ));
            }
        }
        for (address, local) in [
            (
                &self.bridges.twitch_api_url,
                !self.bridges.twitch_allow_non_loopback.unwrap_or(false),
            ),
            (&self.bridges.turnier_api_url, true),
            (&self.bridges.website_api_url, false),
            (&self.dashboard.public_url, false),
            (&self.dashboard.listen_url, true),
            (&self.dashboard.broker_url, true),
            (&self.dashboard.discord_redirect_uri, false),
            (&self.dashboard.discord_api_base, false),
            (&self.web.dashboard_base, true),
            (&self.community.supporter_twitch_api_base, true),
            (&self.web.callback_url, false),
            (&self.ai.openai_base_url, false),
            (&self.ai.fireworks_base_url, false),
            (&self.clip_studio.public_origin, false),
            (&self.clip_studio.tb_api_base, true),
            (&self.clip_studio.tb_dashboard_url, false),
        ] {
            if let Some(address) = address {
                validate_url(address, local)?;
            }
        }
        if let Some(base) = &self.community.supporter_twitch_api_base {
            if url::Url::parse(base).map_err(|_| invalid())?.path() != "/" {
                return Err(invalid());
            }
        }
        for origins in [&self.dashboard.allowed_origins, &self.web.cors_origins]
            .into_iter()
            .flatten()
        {
            for origin in origins {
                validate_url(origin, false)?;
            }
        }
        if self
            .clip_studio
            .bind
            .as_deref()
            .is_some_and(|bind| bind.parse::<std::net::SocketAddr>().is_err())
            || self.clip_studio.max_upload_bytes == Some(0)
            || [
                self.clip_studio.probe_timeout_seconds,
                self.clip_studio.download_timeout_seconds,
                self.clip_studio.scan_timeout_seconds,
                self.clip_studio.http_timeout_seconds,
                self.clip_studio.publish_timeout_seconds,
                self.clip_studio.job_max_attempts,
                self.clip_studio.job_max_age_seconds,
                self.clip_studio.post_max_age_seconds,
            ]
            .contains(&Some(0))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

fn validate_url(raw: &str, local: bool) -> Result<(), BotConfigError> {
    let invalid =
        || BotConfigError::Validation("Betriebs-URL ist ungültig oder enthält Zugangsdaten");
    let url = url::Url::parse(raw).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url
            .port_or_known_default()
            .is_some_and(|port| !PORT_RANGE.contains(&port))
        || (local
            && !url
                .host_str()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback()))
    {
        return Err(invalid());
    }
    Ok(())
}

impl BotConfig {
    pub fn runtime_value(&self, key: &str) -> Option<String> {
        // Explizite Fälle entsprechen der bestehenden dl-ai-Fabrik. Keine neue
        // Providerentscheidung und keine Katalog-/Latest-Auswahl beim Start.
        use crate::bot_config::{Provider, UseCase};
        let llm_case = key
            .strip_prefix("DL_LLM_PROVIDER_")
            .or_else(|| key.strip_prefix("DL_LLM_MODEL_"))
            .or_else(|| key.strip_prefix("DL_LLM_MAX_OUTPUT_TOKENS_"))
            .or_else(|| key.strip_prefix("DL_LLM_TEMPERATURE_"))
            .or_else(|| key.strip_prefix("DL_LLM_REASONING_EFFORT_"))
            .or_else(|| key.strip_prefix("DL_LLM_REQUEST_TIMEOUT_SECONDS_"))
            .and_then(|suffix| match suffix {
                "BOT_PATE" => Some(UseCase::BotPate),
                "FAQ" => Some(UseCase::Faq),
                "LFG_FREITEXT" => Some(UseCase::LfgFreitext),
                "SCRIM_LAGEBILD" => Some(UseCase::ScrimLagebild),
                "VERBINDER_MATCH" => Some(UseCase::VerbinderMatch),
                "VERBINDER_KRITIK" => Some(UseCase::VerbinderKritik),
                "AI_ONBOARDING" => Some(UseCase::AiOnboarding),
                "BRAIN_ANTWORT" => Some(UseCase::BrainAntwort),
                "BRAIN_FOLLOWUP_ADDRESSEE" => Some(UseCase::BrainFollowupAddressee),
                "COACHING_ANFRAGE" => Some(UseCase::CoachingAnfrage),
                "MODERATION_TEXT" => Some(UseCase::ModerationText),
                "MODERATION_VERIFY" => Some(UseCase::ModerationVerify),
                "STREAMER_MATCHER" => Some(UseCase::StreamerMatcher),
                "TURNIER_VORSCHLAG" => Some(UseCase::TurnierVorschlag),
                "VOICE_HINT" => Some(UseCase::VoiceHint),
                _ => None,
            });
        if let Some(case) = llm_case {
            return self.llm.use_cases.get(&case).and_then(|config| {
                if key.starts_with("DL_LLM_PROVIDER_") {
                    config.provider.map(|provider| {
                        match provider {
                            Provider::Fireworks => "fireworks",
                            Provider::Openai => "openai",
                        }
                        .into()
                    })
                } else if key.starts_with("DL_LLM_MODEL_") {
                    config.model.clone()
                } else if key.starts_with("DL_LLM_MAX_OUTPUT_TOKENS_") {
                    config.max_output_tokens.map(|value| value.to_string())
                } else if key.starts_with("DL_LLM_TEMPERATURE_") {
                    config.temperature.map(|value| value.to_string())
                } else if key.starts_with("DL_LLM_REASONING_EFFORT_") {
                    config.reasoning_effort.clone()
                } else {
                    config
                        .request_timeout_seconds
                        .map(|value| value.to_string())
                }
            });
        }
        match key {
            "DL_LLM_PROVIDER_DEFAULT" => self.llm.default_provider.map(|provider| match provider {
                Provider::Fireworks => "fireworks".into(),
                Provider::Openai => "openai".into(),
            }),
            "FIREWORK_MODEL" | "FIREWORKS_MODEL" => self.llm.fireworks.model.clone(),
            "MAIN_GUILD_ID" | "OUR_GUILD_ID" => self.discord.guild_id.clone(),
            "DL_BOT_GATEWAY" => Some(self.features.gateway.lookup_value()),
            "STEAM_BOT_API_URL" => Some(self.services.steam_api_url.clone()),
            "MASTER_BROKER_BASE_URL" => Some(
                self.runtime
                    .dashboard
                    .broker_url
                    .clone()
                    .unwrap_or_else(|| {
                        format!(
                            "http://{}:{}",
                            self.runtime
                                .start
                                .broker_host
                                .map(|host| host.lookup_value())
                                .unwrap_or_else(|| "127.0.0.1".into()),
                            self.services.master_broker_port
                        )
                    }),
            ),
            "DASHBOARD_INTERNAL_API_BASE" | "MASTER_DASHBOARD_LISTEN_URL" => {
                let explicit = if key == "DASHBOARD_INTERNAL_API_BASE" {
                    &self.runtime.web.dashboard_base
                } else {
                    &self.runtime.dashboard.listen_url
                };
                Some(explicit.clone().unwrap_or_else(|| {
                    format!(
                        "http://{}:{}",
                        self.runtime
                            .dashboard
                            .host
                            .map(|host| host.lookup_value())
                            .unwrap_or_else(|| "127.0.0.1".into()),
                        self.services.dashboard_port
                    )
                }))
            }
            "DEADLOCK_DB_PATH" => Some(self.storage.legacy_snapshot_path.lookup_value()),
            _ => self.runtime.lookup(key),
        }
    }
}

pub const DEV_ACCESS_GITHUB_TOKEN_NAME: &str = "DEV_ACCESS_GITHUB_TOKEN";
pub const DEV_ACCESS_TAILSCALE_TOKEN_NAME: &str = "tailscale";

pub fn secret_value(key: &str) -> Option<String> {
    match key {
        "DISCORD_BRAIN_CLIENT_TOKEN"
        | "DISCORD_PUBLIC_FACTS_TOKEN"
        | "GOOGLE_OAUTH_ID"
        | "GOOGLE_CLIENT_SECRET"
        | "VIRUSTOTAL_API_KEY"
        | DEV_ACCESS_GITHUB_TOKEN_NAME
        | DEV_ACCESS_TAILSCALE_TOKEN_NAME => crate::token_snapshot::value(key)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned),
        "DISCORD_TOKEN"
        | "DISCORD_TOKEN_RANKED"
        | "CHANGELOG_API_TOKEN"
        | MASTER_BROKER_TOKEN_NAME
        | MAIN_BOT_TOKEN_NAME
        | TWITCH_TOKEN_NAME
        | "STEAM_INTERNAL_API_TOKEN"
        | "INTERNAL_API_TOKEN"
        | "TURNIER_INTERNAL_API_TOKEN"
        | "SERVERSYNC_INTERNAL_TOKEN"
        | "COACHING_BOT_TOKEN"
        | "DISCORD_OAUTH_CLIENT_SECRET"
        | "PUBLIC_STATS_SESSION_SECRET"
        | "SESSIONS_ENCRYPTION_KEY"
        | "AUTH_SESSION_SECRET"
        | "JWT_SECRET"
        | "DISCORD_INSIGHTS_USER_TOKEN"
        | "OPENAI_API_KEY"
        | "DEADLOCK_OPENAI_KEY"
        | "FIREWORK_API_KEY"
        | "FIREWORKS_API_KEY"
        | "MISTRAL_API_KEY"
        | "GEMINI_API_KEY"
        | "GOOGLE_API_KEY"
        | "MINIMAX_API_KEY"
        | "MINMAX"
        | "MINIMAX_TOKEN_PLAN_KEY" => {
            // Nach dem privaten Start-Snapshot niemals auf ENV zurückfallen,
            // auch wenn ein erlaubtes Secret darin fehlt.
            let value = if crate::token_snapshot::installed() {
                crate::token_snapshot::value(key).map(str::to_owned)
            } else {
                // Unbetroffene Legacy-Binaries behalten ihren Startvertrag.
                std::env::var(key).ok()
            };
            value
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        }
        _ => None,
    }
}

pub fn lookup(key: &str) -> Option<String> {
    secret_value(key).or_else(|| {
        crate::config::process_bot_config()
            .ok()?
            .snapshot()
            .runtime_value(key)
    })
}

pub fn parse_brain_daily_role_limit(entry: &str) -> Option<(u64, usize)> {
    let (role, limit) = entry.split_once(':')?;
    let role = role.trim().parse::<u64>().ok()?;
    let limit = limit.trim().parse::<usize>().ok()?;
    (DISCORD_ID_RANGE.contains(&role) && BRAIN_DAILY_USER_LIMIT_RANGE.contains(&limit))
        .then_some((role, limit))
}

#[cfg(test)]
mod discord_brain_daily_limit_tests {
    use crate::bot_config::BotConfig;

    #[test]
    fn tagesgrenze_kommt_aus_dem_ai_abschnitt_der_toml_konfiguration() {
        for limit in [1, 50, 75] {
            let config = BotConfig::parse(&format!(
                "schema_version=1\n[runtime.ai]\nbrain_daily_user_limit={limit}\n"
            ))
            .expect("Synthetische Betriebskonfiguration");
            assert_eq!(config.runtime.ai.brain_daily_user_limit, Some(limit));
            assert_eq!(
                config.runtime_value("BRAIN_DAILY_USER_LIMIT"),
                Some(limit.to_string())
            );
        }
        let config = BotConfig::parse("schema_version=1\n").expect("Standardkonfiguration");
        assert_eq!(config.runtime.ai.brain_daily_user_limit, None);
        assert!(
            BotConfig::parse("schema_version=1\n[runtime.ai]\nbrain_daily_user_limit=0\n").is_err()
        );
    }

    #[test]
    fn role_limits_need_a_role_and_a_positive_limit() {
        let config = BotConfig::parse(
            "schema_version=1\n[runtime.ai]\nbrain_daily_role_limits=[\"123:1000\"]\n",
        )
        .expect("role limit config");
        assert_eq!(
            config.runtime.ai.brain_daily_role_limits,
            Some(vec!["123:1000".to_owned()])
        );
        for entry in ["123", "0:10", "123:0", "rolle:5"] {
            assert!(BotConfig::parse(&format!(
                "schema_version=1\n[runtime.ai]\nbrain_daily_role_limits=[\"{entry}\"]\n"
            ))
            .is_err());
        }
    }
}

#[cfg(test)]
mod discord_brain_secret_tests {
    use std::io::Write;
    use std::process::{Command, Stdio};

    #[test]
    fn discord_brain_betriebsfelder_bleiben_geschuetzt_und_ohne_werteexport() {
        let config = crate::bot_config::BotConfig::parse(
            "schema_version=1\n[runtime.ai]\nbrain_api_endpoint='http://127.0.0.1:12345'\nbrain_api_timeout_ms=65000\n[runtime.community]\nbrain_help_channel_id=456\n[runtime.start]\nmcp_verified_role_id=123\n",
        ).expect("Normale Testkonfiguration");
        let catalog = crate::admin_settings::catalog(&config);
        for path in [
            "runtime.ai.brain_api_endpoint",
            "runtime.ai.brain_api_timeout_ms",
            "runtime.community.brain_help_channel_id",
            "runtime.start.mcp_verified_role_id",
        ] {
            let field = catalog
                .fields
                .iter()
                .find(|field| field.path == path)
                .expect("Vollständiger Katalog");
            assert!(!field.writable, "{path}");
            assert!(!catalog.values.contains_key(path), "{path}");
        }
    }

    const CHILD_TEST: &str =
        "runtime_config::discord_brain_secret_tests::privater_discord_snapshot_im_kindprozess";

    #[test]
    fn beide_discord_zugaenge_stammen_getrennt_aus_dem_privaten_snapshot() {
        let directory = tempfile::tempdir().expect("Privater Testordner");
        std::fs::write(directory.path().join("infisical.json"),
            br#"{"secret_values_fd":3,"project_id":"fixture","environment":"fixture","secret_path":"/","socket_path":"/nonexistent","database_secret":"DEADLOCK_CENTRAL_DSN"}"#
        ).expect("Private Testkonfiguration");
        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec 3<&0; exec \"$@\"", "private-fifo-test"])
            .arg(std::env::current_exe().expect("Testbinary"))
            .args(["--ignored", "--exact", CHILD_TEST])
            .env("DL_TEST_CHILD", CHILD_TEST)
            .current_dir(directory.path())
            .stdin(Stdio::piped())
            .spawn()
            .expect("Isolierter Testprozess");
        child.stdin.take().expect("Testpipe").write_all(
            br#"{"DEADLOCK_CENTRAL_DSN":"synthetic-dsn","DISCORD_BRAIN_CLIENT_TOKEN":"fixture-consumer","DISCORD_PUBLIC_FACTS_TOKEN":"fixture-public-facts","TWITCH_INTERNAL_API_TOKEN":"fixture-general"}"#
        ).expect("Privater Testsnapshot");
        assert!(child.wait().expect("Testprozess").success());
    }

    #[test]
    #[ignore = "isolierter Kindprozess mit privater Testpipe"]
    fn privater_discord_snapshot_im_kindprozess() {
        if std::env::var("DL_TEST_CHILD").as_deref() != Ok(CHILD_TEST) {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "DELEGATED: privater_discord_snapshot_im_kindprozess läuft als Kindprozess von beide_discord_zugaenge_stammen_getrennt_aus_dem_privaten_snapshot"
            );
            return;
        }
        for key in ["DISCORD_BRAIN_CLIENT_TOKEN", "DISCORD_PUBLIC_FACTS_TOKEN"] {
            assert!(super::secret_value(key).is_none());
        }
        let path = std::env::current_dir()
            .expect("Testordner")
            .join("bot.toml");
        crate::token_snapshot::load(&path).expect("Privater Testsnapshot");
        assert_eq!(
            super::secret_value("DISCORD_BRAIN_CLIENT_TOKEN").as_deref(),
            Some("fixture-consumer")
        );
        assert_eq!(
            super::secret_value("DISCORD_PUBLIC_FACTS_TOKEN").as_deref(),
            Some("fixture-public-facts")
        );
        assert_eq!(
            super::secret_value(super::TWITCH_TOKEN_NAME).as_deref(),
            Some("fixture-general")
        );
        assert!(super::secret_value("RUST_LOG").is_none());
    }
}

#[cfg(test)]
mod pug_api_timeout_tests {
    use crate::bot_config::BotConfig;

    #[test]
    fn pug_timeout_is_optional_and_bounded() {
        let config = BotConfig::parse("schema_version=1").expect("default bot config");
        assert_eq!(
            config.runtime_value("TURNIER_PUG_API_TIMEOUT_SECONDS"),
            None
        );

        for value in ["1", "120"] {
            let config = BotConfig::parse(&format!(
                "schema_version=1\n[runtime.bridges]\npug_api_timeout_seconds={value}"
            ))
            .expect("valid PUG API timeout");
            assert_eq!(
                config
                    .runtime_value("TURNIER_PUG_API_TIMEOUT_SECONDS")
                    .as_deref(),
                Some(value)
            );
        }

        for value in ["0", "121", "-1", "1.5", "''", "null"] {
            let result = BotConfig::parse(&format!(
                "schema_version=1\n[runtime.bridges]\npug_api_timeout_seconds={value}"
            ));
            assert!(result.is_err(), "unexpectedly accepted {value}");
        }
    }
}

#[cfg(test)]
mod turnier_lobby_api_timeout_tests {
    use crate::bot_config::BotConfig;

    #[test]
    fn turnier_lobby_timeout_is_optional_and_bounded() {
        let config = BotConfig::parse("schema_version=1").expect("default bot config");
        assert_eq!(
            config.runtime_value("TURNIER_LOBBY_API_TIMEOUT_SECONDS"),
            None
        );

        for value in ["1", "600"] {
            let config = BotConfig::parse(&format!(
                "schema_version=1\n[runtime.bridges]\nturnier_lobby_api_timeout_seconds={value}"
            ))
            .expect("valid lobby API timeout");
            assert_eq!(
                config
                    .runtime_value("TURNIER_LOBBY_API_TIMEOUT_SECONDS")
                    .as_deref(),
                Some(value)
            );
        }

        for value in ["0", "601", "-1", "1.5", "''", "null"] {
            let result = BotConfig::parse(&format!(
                "schema_version=1\n[runtime.bridges]\nturnier_lobby_api_timeout_seconds={value}"
            ));
            assert!(result.is_err(), "unexpectedly accepted {value}");
        }
    }
}

#[cfg(test)]
mod scrim_lobby_timeout_tests {
    use crate::bot_config::{BotConfig, BotConfigError};

    const WAIT_KEYS: [(&str, &str); 6] = [
        (
            "scrim_lobby_create_timeout_seconds",
            "DL_SCRIM_LOBBY_CREATE_TIMEOUT_SECONDS",
        ),
        (
            "scrim_lobby_late_create_grace_seconds",
            "DL_SCRIM_LOBBY_LATE_CREATE_GRACE_SECONDS",
        ),
        (
            "scrim_lobby_invite_timeout_seconds",
            "DL_SCRIM_LOBBY_INVITE_TIMEOUT_SECONDS",
        ),
        (
            "scrim_lobby_spectator_timeout_seconds",
            "DL_SCRIM_LOBBY_SPECTATOR_TIMEOUT_SECONDS",
        ),
        (
            "scrim_lobby_leave_timeout_seconds",
            "DL_SCRIM_LOBBY_LEAVE_TIMEOUT_SECONDS",
        ),
        (
            "scrim_result_timeout_seconds",
            "DL_SCRIM_RESULT_TIMEOUT_SECONDS",
        ),
    ];

    fn parse(field: &str, value: &str) -> Result<BotConfig, BotConfigError> {
        BotConfig::parse(&format!(
            "schema_version=1\n[runtime.community]\n{field}={value}"
        ))
    }

    #[test]
    fn scrim_lobby_waits_are_optional_and_bounded() {
        let config = BotConfig::parse("schema_version=1").expect("default bot config");
        for (_, key) in WAIT_KEYS {
            assert_eq!(config.runtime_value(key), None);
        }
        for (field, key) in WAIT_KEYS {
            for value in ["1", "600"] {
                let config = parse(field, value).expect("valid scrim wait");
                assert_eq!(config.runtime_value(key).as_deref(), Some(value));
            }
            for value in ["0", "601", "-1", "1.5", "''", "null"] {
                assert!(parse(field, value).is_err(), "{field} accepted {value}");
            }
        }
    }

    #[test]
    fn scrim_card_post_stale_bound_is_optional_and_bounded() {
        let field = "scrim_card_post_stale_seconds";
        let key = "DL_SCRIM_CARD_POST_STALE_SECONDS";
        let config = BotConfig::parse("schema_version=1").expect("default bot config");
        assert_eq!(config.runtime_value(key), None);
        for value in ["30", "3600"] {
            let config = parse(field, value).expect("valid card post bound");
            assert_eq!(config.runtime_value(key).as_deref(), Some(value));
        }
        for value in ["29", "3601", "-1", "1.5", "''", "null"] {
            assert!(parse(field, value).is_err(), "{field} accepted {value}");
        }
    }
}

#[cfg(test)]
mod supporter_bound_tests {
    use super::*;
    use crate::bot_config::BotConfig;

    fn parse(line: &str) -> bool {
        BotConfig::parse(&format!("schema_version=1\n[runtime.community]\n{line}\n")).is_ok()
    }

    #[test]
    fn token_ketten_nehmen_den_ersten_nicht_leeren_namen() {
        for names in [supporter_wire::SUPPORTER_TOKEN_NAMES, BROKER_TOKEN_NAMES] {
            for first in 0..names.len() {
                let answering = &names[first..];
                let token = token_by_names(
                    |key| {
                        answering
                            .iter()
                            .position(|name| *name == key)
                            .map(|offset| format!(" value-{} ", first + offset))
                    },
                    &names,
                );
                assert_eq!(token, Some(format!("value-{first}")), "{}", names[first]);
            }
            let blank_first = token_by_names(
                |key| match names.iter().position(|name| *name == key) {
                    Some(0) => Some("   ".to_string()),
                    Some(index) => Some(format!("value-{index}")),
                    None => None,
                },
                &names,
            );
            assert_eq!(blank_first.as_deref(), Some("value-1"));
            assert_eq!(token_by_names(|_| None, &names), None);
        }
    }

    #[test]
    fn unterstuetzer_werte_haben_ober_und_untergrenzen() {
        let accepted = [
            format!(
                "supporter_sync_interval_seconds={}",
                SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.start()
            ),
            format!(
                "supporter_sync_interval_seconds={}",
                SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.end()
            ),
            format!(
                "supporter_role_sync_max_revokes={}",
                SUPPORTER_MAX_REVOKES_RANGE.start()
            ),
            format!(
                "supporter_role_sync_max_revokes={}",
                SUPPORTER_MAX_REVOKES_RANGE.end()
            ),
            format!(
                "supporter_funding_goal_cents={}",
                SUPPORTER_FUNDING_GOAL_CENTS_RANGE.start()
            ),
            format!(
                "supporter_funding_goal_cents={}",
                SUPPORTER_FUNDING_GOAL_CENTS_RANGE.end()
            ),
            format!(
                "supporter_request_timeout_ms={}",
                SUPPORTER_REQUEST_TIMEOUT_MS_RANGE.start()
            ),
            format!(
                "supporter_request_timeout_ms={}",
                SUPPORTER_REQUEST_TIMEOUT_MS_RANGE.end()
            ),
            "supporter_twitch_api_base='http://127.0.0.1:8765'".to_owned(),
            format!("supporter_tiers_eur=[{SUPPORTER_TIER_MIN_EUR}]"),
            format!("supporter_tiers_eur=[{SUPPORTER_TIER_MIN_EUR}, {SUPPORTER_TIER_MAX_EUR}]"),
            "supporter_tiers_eur=[5, 10, 20, 50, 100]".to_owned(),
        ];
        for line in &accepted {
            assert!(parse(line), "{line}");
        }
        let rejected = [
            format!(
                "supporter_sync_interval_seconds={}",
                SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.start() - 1
            ),
            format!(
                "supporter_sync_interval_seconds={}",
                SUPPORTER_SYNC_INTERVAL_SECONDS_RANGE.end() + 1
            ),
            format!(
                "supporter_role_sync_max_revokes={}",
                SUPPORTER_MAX_REVOKES_RANGE.end() + 1
            ),
            format!(
                "supporter_funding_goal_cents={}",
                SUPPORTER_FUNDING_GOAL_CENTS_RANGE.start() - 1
            ),
            format!(
                "supporter_funding_goal_cents={}",
                SUPPORTER_FUNDING_GOAL_CENTS_RANGE.end() + 1
            ),
            format!(
                "supporter_request_timeout_ms={}",
                SUPPORTER_REQUEST_TIMEOUT_MS_RANGE.start() - 1
            ),
            format!(
                "supporter_request_timeout_ms={}",
                SUPPORTER_REQUEST_TIMEOUT_MS_RANGE.end() + 1
            ),
            "supporter_steam_api_base='http://127.0.0.1:8783'".to_owned(),
            "supporter_twitch_api_base='http://127.0.0.1:8769/x'".to_owned(),
            "supporter_twitch_api_base='https://example.com'".to_owned(),
            "supporter_twitch_api_base=''".to_owned(),
            "supporter_tiers_eur=[]".to_owned(),
            format!("supporter_tiers_eur=[{}]", SUPPORTER_TIER_MIN_EUR - 1),
            format!(
                "supporter_tiers_eur=[{SUPPORTER_TIER_MIN_EUR}, {}]",
                SUPPORTER_TIER_MAX_EUR + 1
            ),
            "supporter_tiers_eur=[10, 5]".to_owned(),
            "supporter_tiers_eur=[5, 5]".to_owned(),
            "supporter_tiers_eur=[5, 10, 20, 50, 100, 200]".to_owned(),
            "supporter_tiers_eur=[5, 4294967296]".to_owned(),
        ];
        for line in &rejected {
            assert!(!parse(line), "{line}");
        }
    }

    #[test]
    fn discord_scope_werte_haben_ober_und_untergrenzen() {
        let ai = |line: &str| {
            BotConfig::parse(&format!("schema_version=1\n[runtime.ai]\n{line}\n")).is_ok()
        };
        assert!(ai(""));
        for (key, range) in [
            (
                "discord_scope_fetch_timeout_ms",
                DISCORD_SCOPE_FETCH_TIMEOUT_MS_RANGE,
            ),
            (
                "discord_scope_cache_ttl_ms",
                DISCORD_SCOPE_CACHE_TTL_MS_RANGE,
            ),
            (
                "discord_scope_failure_ttl_ms",
                DISCORD_SCOPE_FAILURE_TTL_MS_RANGE,
            ),
            (
                "brain_notice_dm_timeout_ms",
                BRAIN_NOTICE_DM_TIMEOUT_MS_RANGE,
            ),
            (
                "brain_privacy_check_timeout_ms",
                BRAIN_PRIVACY_CHECK_TIMEOUT_MS_RANGE,
            ),
            (
                "brain_daily_admission_timeout_ms",
                BRAIN_DAILY_ADMISSION_TIMEOUT_MS_RANGE,
            ),
            (
                "brain_followup_check_timeout_ms",
                BRAIN_FOLLOWUP_CHECK_TIMEOUT_MS_RANGE,
            ),
        ] {
            assert!(ai(&format!("{key}={}", range.start())), "{key}");
            assert!(ai(&format!("{key}={}", range.end())), "{key}");
            assert!(!ai(&format!("{key}={}", range.start() - 1)), "{key}");
            assert!(!ai(&format!("{key}={}", range.end() + 1)), "{key}");
            assert!(!ai(&format!("{key}=-1")), "{key}");
            assert!(!ai(&format!("{key}=\"\"")), "{key}");
        }
    }

    #[test]
    fn coaching_werte_haben_ober_und_untergrenzen() {
        for (key, range) in [
            (
                "coaching_upload_timeout_ms",
                COACHING_UPLOAD_TIMEOUT_MS_RANGE,
            ),
            (
                "coaching_precheck_timeout_ms",
                COACHING_PRECHECK_TIMEOUT_MS_RANGE,
            ),
        ] {
            assert!(parse(&format!("{key}={}", range.start())), "{key}");
            assert!(parse(&format!("{key}={}", range.end())), "{key}");
            assert!(!parse(&format!("{key}={}", range.start() - 1)), "{key}");
            assert!(!parse(&format!("{key}={}", range.end() + 1)), "{key}");
        }
        assert!(parse("coaching_recipient_allowlist=[]"));
        assert!(parse("coaching_recipient_allowlist=[292362192219668480]"));
        assert!(!parse("coaching_recipient_allowlist=[0]"));
        assert!(parse("coaching_recipient_allowlist=\"future_only\""));
        assert!(!parse("coaching_recipient_allowlist=\"all\""));
        assert!(!parse("coaching_recipient_allowlist=\"\""));
        assert!(!parse("coaching_recipient_allowlist=true"));
        assert!(!parse("coaching_recipient_allowlist=[\"future_only\"]"));
        assert!(parse("coaching_takeaway_reminder_enabled=true"));
        assert!(parse("coaching_takeaway_reminder_enabled=false"));
        assert!(!parse("coaching_takeaway_reminder_enabled=\"ja\""));
    }

    #[test]
    fn brain_followup_addressee_use_case_is_exposed_via_runtime_value() {
        let config = BotConfig::parse(
            "schema_version = 1\n[llm.use_cases.brain_followup_addressee]\nmax_output_tokens = 64\ntemperature = 0.0\nrequest_timeout_seconds = 5\n",
        )
        .expect("BrainFollowupAddressee config");
        assert_eq!(
            config.runtime_value("DL_LLM_MAX_OUTPUT_TOKENS_BRAIN_FOLLOWUP_ADDRESSEE"),
            Some("64".into())
        );
        assert_eq!(
            config.runtime_value("DL_LLM_TEMPERATURE_BRAIN_FOLLOWUP_ADDRESSEE"),
            Some("0".into())
        );
        assert_eq!(
            config.runtime_value("DL_LLM_REQUEST_TIMEOUT_SECONDS_BRAIN_FOLLOWUP_ADDRESSEE"),
            Some("5".into())
        );
    }
}
