//! Dateibasierte Discord-Konfiguration ohne ENV-Overrides.
//!
//! Der Lader verändert weder Prozess-ENV noch Dateien. Die Port-Konfiguration
//! von dl-bot und dl-web verwendet ihn über dl-core::Config. Weitere
//! Modulkonfigurationen sind noch nicht vollständig migriert.

use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Read,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::runtime_config::PathKind;

const MAX_CONFIG_BYTES: u64 = 256 * 1024;
pub const DISCORD_GUILD_INVITE_LIMIT: u16 = 1000;
pub const TWITCH_INVITE_LINKS_RANGE: RangeInclusive<u16> = 0..=DISCORD_GUILD_INVITE_LIMIT;
const _: () = assert!(*TWITCH_INVITE_LINKS_RANGE.start() == 0);
pub const TWITCH_INVITE_EVALUATION_INTERVAL_SECONDS_RANGE: RangeInclusive<u64> = 1..=86_400;
pub const CONCIERGE_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 1..=110;
pub const TEMPVOICE_EMPTY_LANE_GRACE_SECONDS_RANGE: RangeInclusive<u64> = 1..=86_400;
pub const GATEWAY_WATCHDOG_STALE_SECONDS_RANGE: RangeInclusive<u64> = 90..=600;
pub const GATEWAY_WATCHDOG_THRESHOLD_SECONDS_RANGE: RangeInclusive<u64> = 120..=86_400;
pub const GATEWAY_WATCHDOG_INTERVAL_SECONDS_RANGE: RangeInclusive<u64> = 1..=600;
pub const GATEWAY_WATCHDOG_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 1..=120;
pub const GATEWAY_WATCHDOG_MAX_RECIPIENTS: usize = 20;
pub const LLM_MAX_OUTPUT_TOKENS_RANGE: RangeInclusive<u32> = 1..=32_768;
pub const LLM_TEMPERATURE_RANGE: RangeInclusive<f64> = 0.0..=2.0;
pub const LLM_REQUEST_TIMEOUT_SECONDS_RANGE: RangeInclusive<u64> = 1..=110;
pub const DEFAULT_CONFIG_PATH: &str = "config/bot.toml";

/// Fehler enthalten keine TOML-Werte und keinen Parser-Quelltext.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum BotConfigError {
    #[error("Config-Datei konnte nicht gelesen werden")]
    Read,
    #[error("Config-Datei überschreitet 256 KiB")]
    TooLarge,
    #[error("Config-Datei enthält kein gültiges UTF-8")]
    Encoding,
    #[error("Config-Syntax oder unbekanntes Feld, Byteposition {offset}")]
    Parse { offset: usize },
    #[error("Ungültige Konfiguration: {0}")]
    Validation(&'static str),
    #[error("Config-Zustand konnte nicht gesperrt werden")]
    Lock,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BotConfig {
    pub schema_version: u32,
    #[serde(default)]
    pub runtime: crate::runtime_config::RuntimeConfig,
    #[serde(default)]
    pub discord: DiscordConfig,
    #[serde(default)]
    pub services: ServiceConfig,
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub features: FeatureConfig,
    #[serde(default)]
    pub moderation: ModerationConfig,
    #[serde(default)]
    pub concierge: ConciergeConfig,
    #[serde(default)]
    pub tempvoice: TempVoiceCleanupConfig,
    #[serde(default)]
    pub gateway_watchdog: GatewayWatchdogConfig,
    #[serde(default)]
    pub twitch_invites: TwitchInvitesConfig,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub agent_access: AgentAccessConfig,
    #[serde(default)]
    pub server_portal: ServerPortalConfig,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentAccessConfig {
    pub socket_path: String,
    pub allowed_client_ips: Vec<String>,
    pub enabled_services: Vec<String>,
    pub code_ttl_seconds: u32,
    pub request_timeout_seconds: u32,
    pub rejection_retention_days: u32,
    pub twitch_user_id: String,
    pub twitch_login: String,
    pub discord_user_id: String,
    pub display_name: String,
}

impl AgentAccessConfig {
    pub fn request_timeout(&self) -> Duration {
        Duration::from_secs(u64::from(self.request_timeout_seconds.max(1)))
    }
}

impl Default for AgentAccessConfig {
    fn default() -> Self {
        Self {
            socket_path: String::new(),
            allowed_client_ips: Vec::new(),
            enabled_services: Vec::new(),
            code_ttl_seconds: 30,
            request_timeout_seconds: 10,
            rejection_retention_days: 30,
            twitch_user_id: String::new(),
            twitch_login: String::new(),
            discord_user_id: String::new(),
            display_name: String::new(),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordConfig {
    /// Snowflakes als Dezimalstrings, damit der gesamte u64-Bereich nutzbar ist.
    pub guild_id: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServiceConfig {
    pub steam_api_url: String,
    pub dashboard_port: u16,
    pub public_stats_port: u16,
    pub master_broker_port: u16,
    pub tierlist_public_port: u16,
    pub changelog_port: u16,
    pub server_portal_port: u16,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            steam_api_url: "http://127.0.0.1:8783".into(),
            dashboard_port: 8766,
            public_stats_port: 8768,
            master_broker_port: 8770,
            tierlist_public_port: 8771,
            changelog_port: 8899,
            server_portal_port: 8774,
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerPortalConfig {
    pub enabled: bool,
    pub install_open: bool,
    pub install_test_user_ids: Vec<u64>,
    pub provisioning_enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    /// Kompatibilitätsfeld für den bisherigen Config::db_path-Vertrag.
    /// Kein Postgres-Zugang und keine Umstellung der produktiven Persistenz.
    /// Relative Pfade beziehen sich wie zuvor auf das Arbeitsverzeichnis.
    pub legacy_snapshot_path: PathBuf,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            legacy_snapshot_path: PathBuf::from("data/deadlock.sqlite3"),
        }
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FeatureConfig {
    pub gateway: bool,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModerationConfig {
    pub enforce: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConciergeConfig {
    pub timeout_seconds: u64,
}

impl Default for ConciergeConfig {
    fn default() -> Self {
        Self {
            timeout_seconds: 100,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TempVoiceCleanupConfig {
    pub empty_lane_grace_seconds: u64,
}

impl Default for TempVoiceCleanupConfig {
    fn default() -> Self {
        Self {
            empty_lane_grace_seconds: 300,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct GatewayWatchdogConfig {
    pub alert_after_seconds: u64,
    pub restart_after_seconds: u64,
    pub heartbeat_stale_seconds: u64,
    pub check_interval_seconds: u64,
    pub mail_retry_seconds: u64,
    pub probe_timeout_seconds: u64,
    pub store_timeout_seconds: u64,
    pub smtp_timeout_seconds: u64,
    pub mail_timeout_seconds: u64,
    pub shutdown_grace_seconds: u64,
    pub recipients: Vec<String>,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub sender_address: String,
    pub sender_name: String,
}

impl Default for GatewayWatchdogConfig {
    fn default() -> Self {
        Self {
            alert_after_seconds: 600,
            restart_after_seconds: 3_600,
            heartbeat_stale_seconds: 120,
            check_interval_seconds: 15,
            mail_retry_seconds: 60,
            probe_timeout_seconds: 5,
            store_timeout_seconds: 10,
            smtp_timeout_seconds: 20,
            mail_timeout_seconds: 60,
            shutdown_grace_seconds: 60,
            recipients: vec!["info@earlysalty.de".into()],
            smtp_host: "mail.naniderechte.cloud".into(),
            smtp_port: 587,
            sender_address: "noreply@deutsche-deadlock-community.de".into(),
            sender_name: "Deadlock-Bot".into(),
        }
    }
}

impl GatewayWatchdogConfig {
    fn validate(&self) -> Result<(), BotConfigError> {
        let invalid = BotConfigError::Validation;
        if !GATEWAY_WATCHDOG_STALE_SECONDS_RANGE.contains(&self.heartbeat_stale_seconds)
            || [self.alert_after_seconds, self.restart_after_seconds]
                .iter()
                .any(|value| !GATEWAY_WATCHDOG_THRESHOLD_SECONDS_RANGE.contains(value))
            || [self.check_interval_seconds, self.mail_retry_seconds]
                .iter()
                .any(|value| !GATEWAY_WATCHDOG_INTERVAL_SECONDS_RANGE.contains(value))
            || [
                self.probe_timeout_seconds,
                self.store_timeout_seconds,
                self.smtp_timeout_seconds,
                self.mail_timeout_seconds,
                self.shutdown_grace_seconds,
            ]
            .iter()
            .any(|value| !GATEWAY_WATCHDOG_TIMEOUT_SECONDS_RANGE.contains(value))
        {
            return Err(invalid(
                "gateway_watchdog enthält Zeiten außerhalb des erlaubten Bereichs",
            ));
        }
        if self.check_interval_seconds >= self.heartbeat_stale_seconds
            || self.heartbeat_stale_seconds >= self.alert_after_seconds
            || self.alert_after_seconds >= self.restart_after_seconds
        {
            return Err(invalid(
                "gateway_watchdog braucht check_interval < heartbeat_stale < alert_after < restart_after",
            ));
        }
        if self.probe_timeout_seconds >= self.heartbeat_stale_seconds
            || self.smtp_timeout_seconds >= self.mail_timeout_seconds
        {
            return Err(invalid(
                "gateway_watchdog braucht probe_timeout < heartbeat_stale und smtp_timeout < mail_timeout",
            ));
        }
        if self.recipients.is_empty()
            || self.recipients.len() > GATEWAY_WATCHDOG_MAX_RECIPIENTS
            || !self.recipients.iter().all(|value| mail_address(value))
            || !mail_address(&self.sender_address)
        {
            return Err(invalid("gateway_watchdog enthält ungültige Mailadressen"));
        }
        if self.smtp_port == 0
            || self.smtp_host.is_empty()
            || !self
                .smtp_host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            || self.sender_name.trim().is_empty()
            || self.sender_name.chars().any(char::is_control)
        {
            return Err(invalid(
                "gateway_watchdog enthält ungültige Mailserverdaten",
            ));
        }
        Ok(())
    }
}

fn mail_address(value: &str) -> bool {
    value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !domain.contains('@')
            && !value
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';'))
    })
}

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    Fireworks,
    Openai,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum UseCase {
    BotPate,
    Faq,
    LfgFreitext,
    ScrimLagebild,
    VerbinderMatch,
    VerbinderKritik,
    AiOnboarding,
    BrainAntwort,
    BrainFollowupAddressee,
    CoachingAnfrage,
    ModerationText,
    ModerationVerify,
    StreamerMatcher,
    TurnierVorschlag,
    VoiceHint,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmConfig {
    /// Nur ein belegter bisheriger DL_LLM_PROVIDER_DEFAULT-Override.
    pub default_provider: Option<Provider>,
    pub fireworks: FireworksConfig,
    pub use_cases: BTreeMap<UseCase, UseCaseConfig>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct UseCaseConfig {
    /// Altbestand für kompatibles Einlesen. Produktive Textpfade nutzen Fireworks.
    pub provider: Option<Provider>,
    /// Altbestand; das produktive Modell kommt aus der gemeinsamen Flash-Auswahl.
    pub model: Option<String>,
    /// Ohne Override bleiben die bisherigen Parameter des Aufrufers erhalten.
    pub max_output_tokens: Option<u32>,
    pub temperature: Option<f64>,
    pub reasoning_effort: Option<String>,
    pub request_timeout_seconds: Option<u64>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FireworksConfig {
    /// Altbestand für kompatibles Einlesen; produktiv gilt die gemeinsame Auswahl.
    pub model: Option<String>,
}

pub(crate) fn snowflake(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u64>().is_ok_and(|id| id != 0)
}

/// Eng begrenzte Namensfamilie. Preview, Pro, Distill und fremde Konten passen nicht.
fn flash_version(model: &str) -> Option<(u32, u32, u32)> {
    let name = model.strip_prefix("accounts/fireworks/models/deepseek-v")?;
    let (version, suffix) = name.split_once("-flash")?;
    let release = if suffix.is_empty() {
        0
    } else {
        let date = suffix.strip_prefix('-')?;
        if !matches!(date.len(), 4 | 8) || !date.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        date.parse::<u32>().ok()?
    };
    let (major, minor) = version.split_once('p').unwrap_or((version, "0"));
    if major.is_empty()
        || minor.is_empty()
        || !major
            .bytes()
            .chain(minor.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major.parse::<u32>().ok()?;
    if major == 0 {
        return None;
    }
    Some((major, minor.parse::<u32>().ok()?, release))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct TwitchInvitesConfig {
    pub personal_links_per_channel: u16,
    pub guild_invite_reserve: u16,
    pub evaluation_interval_seconds: u64,
    pub excluded_voice_channel_ids: Vec<u64>,
    pub sync_dry_run: bool,
}

impl Default for TwitchInvitesConfig {
    fn default() -> Self {
        Self {
            personal_links_per_channel: 0,
            guild_invite_reserve: 50,
            evaluation_interval_seconds: 300,
            excluded_voice_channel_ids: Vec::new(),
            sync_dry_run: false,
        }
    }
}

const RETIRED_KEYS: &[&[&str]] = &[
    &["runtime", "community", "lane_pairing"],
    &["runtime", "bridges", "matcher_state_path"],
    &["runtime", "ai", "brain_retrieval_url"],
    &["runtime", "ai", "brain_discord_build_publish_enabled"],
    &["runtime", "ai", "brain_bin"],
    &["runtime", "ai", "brain_open_test_mode"],
    &["runtime", "start", "mcp_guild_id"],
];

pub(crate) fn strip_retired_keys(document: &mut toml_edit::DocumentMut) -> bool {
    let mut removed = false;
    for path in RETIRED_KEYS {
        removed |= remove_path(document.as_table_mut(), path);
    }
    removed
}

fn remove_path(table: &mut dyn toml_edit::TableLike, path: &[&str]) -> bool {
    match path {
        [] => false,
        [leaf] => table.remove(leaf).is_some(),
        [head, rest @ ..] => table
            .get_mut(head)
            .and_then(toml_edit::Item::as_table_like_mut)
            .is_some_and(|child| remove_path(child, rest)),
    }
}

fn without_retired_keys(text: &str) -> Option<String> {
    let mut document = text.parse::<toml_edit::DocumentMut>().ok()?;
    strip_retired_keys(&mut document).then(|| document.to_string())
}

impl BotConfig {
    pub fn parse(text: &str) -> Result<Self, BotConfigError> {
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(BotConfigError::TooLarge);
        }
        let stripped = without_retired_keys(text);
        let text = stripped.as_deref().unwrap_or(text);
        let config: Self =
            toml::from_str(text).map_err(|error: toml::de::Error| BotConfigError::Parse {
                offset: error.span().map_or(0, |span| span.start),
            })?;
        config.validate()?;
        Ok(config)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, BotConfigError> {
        Self::load_document(path).map(|(config, _)| config)
    }

    pub fn load_document(path: impl AsRef<Path>) -> Result<(Self, String), BotConfigError> {
        let mut bytes = Vec::new();
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = options
            .open(path.as_ref())
            .map_err(|_| BotConfigError::Read)?;
        if !file.metadata().map_err(|_| BotConfigError::Read)?.is_file() {
            return Err(BotConfigError::Read);
        }
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| BotConfigError::Read)?;
        if bytes.len() as u64 > MAX_CONFIG_BYTES {
            return Err(BotConfigError::TooLarge);
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| BotConfigError::Encoding)?;
        let mut config = Self::parse(text)?;
        if let Some(base) = path.as_ref().parent() {
            config.runtime.resolve_paths(base);
        }
        Ok((config, text.to_owned()))
    }

    pub fn validate(&self) -> Result<(), BotConfigError> {
        self.runtime.validate()?;
        let invalid = BotConfigError::Validation;
        if !TWITCH_INVITE_LINKS_RANGE.contains(&self.twitch_invites.personal_links_per_channel)
            || !TWITCH_INVITE_LINKS_RANGE.contains(&self.twitch_invites.guild_invite_reserve)
            || !TWITCH_INVITE_EVALUATION_INTERVAL_SECONDS_RANGE
                .contains(&self.twitch_invites.evaluation_interval_seconds)
            || self
                .twitch_invites
                .excluded_voice_channel_ids
                .iter()
                .any(|id| !crate::runtime_config::DISCORD_ID_RANGE.contains(id))
        {
            return Err(invalid(
                "twitch_invites enthält ungültige Grenzen oder Kanal-IDs",
            ));
        }
        let steam = url::Url::parse(&self.services.steam_api_url)
            .map_err(|_| invalid("services.steam_api_url ist ungültig"))?;
        if !matches!(steam.scheme(), "http" | "https")
            || !steam
                .host_str()
                .and_then(|host| {
                    host.trim_matches(['[', ']'])
                        .parse::<std::net::IpAddr>()
                        .ok()
                })
                .is_some_and(|ip| ip.is_loopback())
            || !steam.username().is_empty()
            || steam.password().is_some()
            || steam.query().is_some()
            || steam.fragment().is_some()
            || steam.path() != "/"
            || steam
                .port_or_known_default()
                .is_some_and(|port| !crate::runtime_config::PORT_RANGE.contains(&port))
        {
            return Err(invalid(
                "services.steam_api_url benötigt eine Loopback-Adresse ohne Zugangsdaten oder Pfad",
            ));
        }
        if self.schema_version != 1 {
            return Err(invalid("schema_version muss 1 sein"));
        }
        if self
            .discord
            .guild_id
            .as_deref()
            .is_some_and(|id| !snowflake(id))
        {
            return Err(invalid(
                "Discord-IDs müssen positive u64-Dezimalstrings sein",
            ));
        }
        if self.features.gateway && self.discord.guild_id.is_none() {
            return Err(invalid("discord.guild_id fehlt bei aktiviertem Gateway"));
        }
        let ports = [
            self.services.dashboard_port,
            self.services.public_stats_port,
            self.services.master_broker_port,
            self.services.tierlist_public_port,
            self.services.changelog_port,
            self.services.server_portal_port,
        ];
        if ports
            .iter()
            .any(|port| !crate::runtime_config::PORT_RANGE.contains(port))
            || ports
                .iter()
                .enumerate()
                .any(|(i, port)| ports[..i].contains(port))
        {
            return Err(invalid("Dienstports müssen positiv und verschieden sein"));
        }
        if self
            .server_portal
            .install_test_user_ids
            .iter()
            .any(|id| !crate::runtime_config::DISCORD_ID_RANGE.contains(id))
        {
            return Err(invalid(
                "server_portal.install_test_user_ids enthält ungültige IDs",
            ));
        }
        let snapshot = &self.storage.legacy_snapshot_path;
        if !PathKind::File.accepts(snapshot) || snapshot.to_string_lossy().contains("://") {
            return Err(invalid(
                "storage.legacy_snapshot_path muss ein lokaler Dateipfad sein",
            ));
        }
        let socket = &self.agent_access.socket_path;
        if !socket.is_empty() && !PathKind::File.accepts(Path::new(socket)) {
            return Err(invalid(
                "agent_access.socket_path muss leer oder ein Dateipfad sein",
            ));
        }
        if !CONCIERGE_TIMEOUT_SECONDS_RANGE.contains(&self.concierge.timeout_seconds) {
            return Err(invalid(
                "concierge.timeout_seconds liegt außerhalb des erlaubten Bereichs",
            ));
        }
        if !TEMPVOICE_EMPTY_LANE_GRACE_SECONDS_RANGE
            .contains(&self.tempvoice.empty_lane_grace_seconds)
        {
            return Err(invalid(
                "tempvoice.empty_lane_grace_seconds liegt außerhalb des erlaubten Bereichs",
            ));
        }
        self.gateway_watchdog.validate()?;
        let fireworks = &self.llm.fireworks;
        if fireworks
            .model
            .as_deref()
            .is_some_and(|id| flash_version(id).is_none())
        {
            return Err(invalid(
                "Fireworks-Pin liegt außerhalb der freigegebenen DeepSeek-Flash-Familie",
            ));
        }
        for (use_case, cfg) in &self.llm.use_cases {
            if cfg
                .max_output_tokens
                .is_some_and(|value| !LLM_MAX_OUTPUT_TOKENS_RANGE.contains(&value))
                || cfg.temperature.is_some_and(|value| {
                    !value.is_finite() || !LLM_TEMPERATURE_RANGE.contains(&value)
                })
                || cfg
                    .request_timeout_seconds
                    .is_some_and(|value| !LLM_REQUEST_TIMEOUT_SECONDS_RANGE.contains(&value))
                || cfg
                    .reasoning_effort
                    .as_deref()
                    .is_some_and(|value| !matches!(value, "none" | "low" | "medium" | "high"))
            {
                return Err(invalid("KI-Parameter außerhalb des erlaubten Bereichs: Ausgabetokens, Temperatur, Zeitlimit oder Denkaufwand none/low/medium/high"));
            }
            if cfg.model.as_deref().is_some_and(|id| {
                id.is_empty()
                    || id.trim() != id
                    || id.chars().any(char::is_control)
                    || (self.provider_for(*use_case) == Provider::Fireworks
                        && flash_version(id).is_none())
            }) {
                return Err(invalid("Modell-Pin für Anwendungsfall ist ungültig"));
            }
        }
        Ok(())
    }

    /// Die Ausnahme-Defaults entsprechen der bestehenden Provider-Fabrik.
    pub fn provider_for(&self, use_case: UseCase) -> Provider {
        self.llm
            .use_cases
            .get(&use_case)
            .and_then(|cfg| cfg.provider)
            .or(self.llm.default_provider)
            .unwrap_or(match use_case {
                UseCase::ModerationVerify | UseCase::TurnierVorschlag | UseCase::VoiceHint => {
                    Provider::Openai
                }
                _ => Provider::Fireworks,
            })
    }
}

/// Validierte Momentaufnahme. Ein fehlerhaftes Neuladen ersetzt den Stand nicht.
/// Ein Aufrufer muss Änderungen danach auch an seine Dienste weiterreichen.
/// Der produktive Startpfad verwendet eine feste Momentaufnahme bis zum Neustart.
pub struct BotConfigStore {
    path: PathBuf,
    current: RwLock<Arc<BotConfig>>,
}

impl BotConfigStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, BotConfigError> {
        let requested = path.as_ref();
        // Den vom Betreiber gewählten Dateinamen erhalten. Das Auflösen der
        // Datei selbst würde einen später umgeschalteten Symlink festhalten.
        let path = if requested.is_absolute() {
            requested.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|_| BotConfigError::Read)?
                .join(requested)
        };
        let config = BotConfig::load(&path)?;
        Ok(Self {
            path,
            current: RwLock::new(Arc::new(config)),
        })
    }

    pub fn snapshot(&self) -> Result<Arc<BotConfig>, BotConfigError> {
        self.current
            .read()
            .map(|value| Arc::clone(&value))
            .map_err(|_| BotConfigError::Lock)
    }

    pub fn reload(&self) -> Result<Arc<BotConfig>, BotConfigError> {
        // Unter derselben Sperre laden und tauschen, damit parallele Reloads
        // keine ältere Momentaufnahme nach einer neueren veröffentlichen.
        let mut current = self.current.write().map_err(|_| BotConfigError::Lock)?;
        let replacement = Arc::new(BotConfig::load(&self.path)?);
        *current = Arc::clone(&replacement);
        Ok(replacement)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MINIMAL: &str = "schema_version = 1\n";

    fn rejected(text: &str) {
        assert!(BotConfig::parse(text).is_err());
    }

    #[test]
    fn minimal_config_has_safe_defaults() {
        let c = BotConfig::parse(MINIMAL).expect("valid");
        assert!(!c.features.gateway);
        assert!(c.llm.fireworks.model.is_none());
    }

    #[test]
    fn gateway_watchdog_defaults_and_order_are_checked() {
        let config = BotConfig::parse(MINIMAL).expect("valid").gateway_watchdog;
        assert_eq!(config.alert_after_seconds, 600);
        assert_eq!(config.restart_after_seconds, 3_600);
        assert_eq!(
            [
                config.probe_timeout_seconds,
                config.store_timeout_seconds,
                config.smtp_timeout_seconds,
                config.mail_timeout_seconds,
                config.shutdown_grace_seconds,
            ],
            [5, 10, 20, 60, 60]
        );
        assert_eq!(config.recipients, ["info@earlysalty.de"]);
        for section in [
            "alert_after_seconds = 3600",
            "heartbeat_stale_seconds = 600",
            "probe_timeout_seconds = 0",
            "store_timeout_seconds = 0",
            "smtp_timeout_seconds = 0",
            "mail_timeout_seconds = 121",
            "shutdown_grace_seconds = 0",
            "smtp_timeout_seconds = 60",
            "probe_timeout_seconds = 100\nheartbeat_stale_seconds = 90",
            "recipients = []",
            "recipients = [\"dev\"]",
            "recipients = [\"a@b.de, c@d.de\"]",
            "smtp_port = 0",
            "unknown = 1",
        ] {
            rejected(&format!("{MINIMAL}[gateway_watchdog]\n{section}\n"));
        }
    }

    #[test]
    fn schema_version_is_required() {
        rejected("");
    }

    #[test]
    fn retired_keys_are_accepted_in_every_form_but_unknown_keys_stay_rejected() {
        for text in [
            "schema_version = 1\n[runtime.community]\nlane_pairing = false\nconcierge_proactive = true\n",
            "schema_version = 1\nruntime.community.lane_pairing = true\nruntime.community.concierge_proactive = true\n",
            "schema_version = 1\n[runtime]\ncommunity = { lane_pairing = false, concierge_proactive = true }\n",
        ] {
            let config = BotConfig::parse(text).expect("retired key tolerated");
            assert_eq!(config.runtime.community.concierge_proactive, Some(true));
        }
        let config = BotConfig::parse(
            "schema_version = 1\n[runtime.ai]\nbrain_retrieval_url = 'http://127.0.0.1:12345'\nbrain_command_enabled = false\n",
        )
        .expect("retired key tolerated");
        assert_eq!(config.runtime.ai.brain_command_enabled, Some(false));
        for retired in [
            "brain_discord_build_publish_enabled = true",
            "brain_discord_build_publish_enabled = false",
            "brain_open_test_mode = true",
            "brain_open_test_mode = false",
            "brain_bin = '/usr/local/bin/brain'",
        ] {
            let config = BotConfig::parse(&format!(
                "schema_version = 1\n[runtime.ai]\n{retired}\nbrain_command_enabled = false\n",
            ))
            .expect("retired key tolerated");
            assert_eq!(config.runtime.ai.brain_command_enabled, Some(false));
        }
        let config = BotConfig::parse(
            "schema_version = 1\n[runtime.start]\nmcp_guild_id = 1\nmcp_port = 8790\n",
        )
        .expect("retired key tolerated");
        assert_eq!(config.runtime.start.mcp_port, Some(8790));
        rejected("schema_version = 1\n[runtime.ai]\nbrain_retrieval_url_x = 'x'\n");
        rejected("schema_version = 1\n[runtime.community]\nlane_pairing_x = false\n");
        rejected("schema_version = 1\n[runtime.start]\nlane_pairing = false\n");
    }

    #[test]
    fn tempvoice_reconcile_grace_default_und_toml_override() {
        assert_eq!(
            BotConfig::parse("schema_version = 1")
                .expect("default")
                .tempvoice
                .empty_lane_grace_seconds,
            300
        );
        assert_eq!(
            BotConfig::parse("schema_version = 1\n[tempvoice]\nempty_lane_grace_seconds = 120")
                .expect("override")
                .tempvoice
                .empty_lane_grace_seconds,
            120
        );
        for invalid in [0, 86401] {
            rejected(&format!(
                "schema_version = 1\n[tempvoice]\nempty_lane_grace_seconds = {invalid}"
            ));
        }
    }

    #[test]
    fn unknown_schema_is_rejected() {
        rejected("schema_version = 2");
    }

    #[test]
    fn unknown_top_level_is_rejected() {
        rejected("schema_version = 1\nllmm = {}");
    }

    #[test]
    fn unknown_nested_field_is_rejected() {
        rejected("schema_version = 1\n[llm.fireworks]\nrefesh_seconds = 10");
    }

    #[test]
    fn secret_fields_are_rejected_without_echo() {
        for text in [
            "schema_version = 1\napi_key = 'SYNTHETIC_SENSITIVE_VALUE'",
            "schema_version = 1\n[llm.fireworks]\nmodel = 'SYNTHETIC_SENSITIVE_VALUE'",
        ] {
            let error = BotConfig::parse(text).err().expect("invalid");
            assert!(!format!("{error:?} {error}").contains("SYNTHETIC_SENSITIVE_VALUE"));
        }
    }

    #[test]
    fn malformed_toml_does_not_echo_input() {
        let error = BotConfig::parse("schema_version = 'SYNTHETIC_SENSITIVE_VALUE")
            .err()
            .expect("invalid");
        assert!(!format!("{error:?} {error}").contains("SYNTHETIC_SENSITIVE_VALUE"));
    }

    #[test]
    fn snowflake_supports_full_u64_range() {
        assert!(BotConfig::parse(
            "schema_version = 1\n[discord]\nguild_id = '18446744073709551615'"
        )
        .is_ok());
    }

    #[test]
    fn zero_negative_and_overflow_ids_are_rejected() {
        for id in ["0", "-1", "18446744073709551616", " 123", ""] {
            rejected(&format!("schema_version = 1\n[discord]\nguild_id = '{id}'"));
        }
    }

    #[test]
    fn gateway_requires_guild_id() {
        rejected("schema_version = 1\n[features]\ngateway = true");
    }

    #[test]
    fn duplicate_or_zero_ports_are_rejected() {
        rejected("schema_version = 1\n[services]\nmaster_broker_port = 0");
        rejected("schema_version = 1\n[services]\nmaster_broker_port = 8899");
    }

    #[test]
    fn a_file_without_server_fields_keeps_the_start_values() {
        let config = BotConfig::parse("schema_version = 1\n").expect("minimal file");
        assert!(config.runtime.guild_settings.stored_features.is_empty());
        assert!(!config.runtime.guild_settings.purge_enabled);
        assert!(!config.server_portal.enabled);
        assert!(!config.server_portal.install_open);
        assert!(config.server_portal.install_test_user_ids.is_empty());
        assert!(!config.server_portal.provisioning_enabled);
        assert_eq!(config.services.server_portal_port, 8774);
        rejected("schema_version = 1\n[runtime.guild_settings]\nstored_features = ['nope']");
        rejected("schema_version = 1\n[server_portal]\ninstall_test_user_ids = [0]");
    }

    #[test]
    fn every_service_port_is_validated() {
        for key in [
            "dashboard_port",
            "public_stats_port",
            "master_broker_port",
            "tierlist_public_port",
            "changelog_port",
            "server_portal_port",
        ] {
            for invalid in [0, -1, 65536] {
                rejected(&format!(
                    "schema_version = 1\n[services]\n{key} = {invalid}"
                ));
            }
        }
        rejected("schema_version = 1\n[services]\ndashboard_port = 8770");
        rejected("schema_version = 1\n[services]\npublic_stats_port = 8771");
        rejected("schema_version = 1\n[services]\nsteam_api_url = 'http://127.0.0.1:0'");
        rejected("schema_version = 1\n[runtime.bridges]\nwebsite_api_url = 'http://example.org:0'");
    }

    #[test]
    fn invalid_storage_paths_do_not_echo_values() {
        for value in [
            "",
            "   ",
            "postgres://SYNTHETIC_SENSITIVE_VALUE@localhost/db",
            "/srv/SYNTHETIC_SENSITIVE_VALUE/",
        ] {
            let text = format!("schema_version = 1\n[storage]\nlegacy_snapshot_path = '{value}'");
            let error = BotConfig::parse(&text).err().expect("invalid");
            assert!(!format!("{error:?} {error}").contains("SYNTHETIC_SENSITIVE_VALUE"));
        }
        for value in ["   ", "/run/agent/", "/"] {
            rejected(&format!(
                "schema_version = 1\n[agent_access]\nsocket_path = '{value}'"
            ));
        }
        rejected("schema_version = 1\n[storage]\nlegacy_snapshot_path = \"bad\\u0000path\"");
        rejected("schema_version = 1\n[storage]\nlegacy_snaphot_path = 'data/db'");
    }

    #[test]
    fn pro_preview_and_foreign_accounts_are_rejected() {
        for name in [
            "accounts/fireworks/models/deepseek-v4-pro",
            "accounts/fireworks/models/deepseek-v4-flash-preview",
            "accounts/other/models/deepseek-v4-flash",
            "accounts/fireworks/models/deepseek-v4-flash-vision-exp",
        ] {
            rejected(&format!(
                "schema_version = 1\n[llm.fireworks]\nmodel = '{name}'"
            ));
        }
    }

    #[test]
    fn unknown_use_case_is_rejected() {
        rejected("schema_version = 1\n[llm.use_cases.bot_pat]\nprovider = 'fireworks'");
    }

    #[test]
    fn existing_provider_exceptions_are_preserved() {
        let c = BotConfig::parse(MINIMAL).expect("valid");
        assert!(c.provider_for(UseCase::VoiceHint) == Provider::Openai);
        assert!(c.provider_for(UseCase::BotPate) == Provider::Fireworks);
    }

    #[test]
    fn absent_file_is_not_silently_defaulted() {
        let directory = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            BotConfig::load(directory.path().join("absent.toml")),
            Err(BotConfigError::Read)
        ));
    }

    #[test]
    fn oversized_input_is_rejected() {
        assert!(matches!(
            BotConfig::parse(&"x".repeat(MAX_CONFIG_BYTES as usize + 1)),
            Err(BotConfigError::TooLarge)
        ));
    }

    #[test]
    fn bad_reload_keeps_previous_snapshot() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("bot.toml");
        std::fs::write(&path, MINIMAL).expect("write");
        let store = BotConfigStore::open(&path).expect("open");
        let before = store.snapshot().expect("snapshot");
        std::fs::write(&path, "broken = [").expect("write");
        assert!(store.reload().is_err());
        assert!(Arc::ptr_eq(&before, &store.snapshot().expect("snapshot")));
        std::fs::write(&path, "schema_version = 1\n[moderation]\nenforce = true").expect("write");
        let after = store.reload().expect("reload");
        assert!(after.moderation.enforce);
        assert!(!before.moderation.enforce);
    }

    #[cfg(unix)]
    #[test]
    fn reload_follows_replaced_symlink() {
        use std::os::unix::fs::symlink;
        let directory = tempfile::tempdir().expect("tempdir");
        let first = directory.path().join("first.toml");
        let second = directory.path().join("second.toml");
        let link = directory.path().join("bot.toml");
        std::fs::write(&first, MINIMAL).expect("write first");
        std::fs::write(&second, "schema_version = 1\n[moderation]\nenforce = true")
            .expect("write second");
        symlink(&first, &link).expect("first link");
        let store = BotConfigStore::open(&link).expect("open");
        assert!(!store.snapshot().expect("snapshot").moderation.enforce);
        let replacement = directory.path().join("next-link");
        symlink(&second, &replacement).expect("second link");
        std::fs::rename(&replacement, &link).expect("replace link");
        assert!(store.reload().expect("reload").moderation.enforce);
    }
}
