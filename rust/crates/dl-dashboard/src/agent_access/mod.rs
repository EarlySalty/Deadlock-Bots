mod event;
mod http;
mod internal;
mod rejections;
mod socket;
mod store;
#[cfg(all(test, feature = "testing"))]
mod tests;

use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use axum::http::{header, HeaderMap};
use axum::Router;
use dl_core::bot_config::AgentAccessConfig;
use sha2::{Digest, Sha256};

use crate::DashboardApp;

pub(crate) use rejections::RejectionAggregator;
pub use socket::spawn;

pub const COOKIE_NAME: &str = "agent_dash_session";
pub const TOKEN_PREFIX: &str = "agt_";

const COOKIE_DOMAIN: &str = "deutsche-deadlock-community.de";
const LOGIN_ORIGIN: &str = "https://deutsche-deadlock-community.de";
const CLIENT_IP_HEADER: &str = "x-ddc-client-ip";
const SESSION_SECONDS: i64 = 45 * 60;
const MAX_LIVE_SESSIONS: i64 = 8;
const MAX_CODE_TTL_SECONDS: u32 = 60;
const SECRET_BYTES: usize = 32;

const SERVICES: [&str; 6] = [
    "twitch",
    "discord-admin",
    "tierlist",
    "activity-stats",
    "turniere",
    "website",
];

#[derive(Debug, Clone, Copy)]
pub(super) struct Target {
    pub name: &'static str,
    pub service: &'static str,
    pub url: &'static str,
}

const TARGETS: [Target; 6] = [
    Target {
        name: "twitch",
        service: "twitch",
        url: "https://deutsche-deadlock-community.de/twitch/dashboard",
    },
    Target {
        name: "twitch-admin",
        service: "twitch",
        url: "https://admin.deutsche-deadlock-community.de/twitch/admin",
    },
    Target {
        name: "discord-admin",
        service: "discord-admin",
        url: "https://admin.deutsche-deadlock-community.de/admin",
    },
    Target {
        name: "tierlist",
        service: "tierlist",
        url: "https://deutsche-deadlock-community.de/builds/",
    },
    Target {
        name: "turniere",
        service: "turniere",
        url: "https://deutsche-deadlock-community.de/turnier",
    },
    Target {
        name: "website",
        service: "website",
        url: "https://deutsche-deadlock-community.de/coaching/",
    },
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid agent_access.{field}: {reason}")]
pub struct ConfigError {
    pub field: &'static str,
    pub reason: &'static str,
}

impl ConfigError {
    fn new(field: &'static str, reason: &'static str) -> Self {
        Self { field, reason }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Identity {
    pub twitch_user_id: String,
    pub twitch_login: String,
    pub discord_user_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub socket_path: PathBuf,
    pub allowed_client_ips: Vec<IpAddr>,
    pub enabled_services: Vec<String>,
    pub code_ttl_seconds: u32,
    pub request_timeout: Duration,
    pub rejection_retention_days: u32,
    pub identity: Identity,
}

impl Settings {
    pub fn from_config(config: &AgentAccessConfig) -> Result<Option<Self>, ConfigError> {
        if config == &AgentAccessConfig::default() {
            return Ok(None);
        }
        let socket_path = PathBuf::from(config.socket_path.trim());
        if !socket_path.is_absolute() {
            return Err(ConfigError::new("socket_path", "must be an absolute path"));
        }
        if config.allowed_client_ips.is_empty() {
            return Err(ConfigError::new(
                "allowed_client_ips",
                "must contain at least one IP address",
            ));
        }
        let allowed_client_ips = config
            .allowed_client_ips
            .iter()
            .map(|raw| {
                parse_ip(raw).ok_or_else(|| {
                    ConfigError::new("allowed_client_ips", "contains an invalid IP address")
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if config
            .enabled_services
            .iter()
            .any(|service| !SERVICES.contains(&service.as_str()))
        {
            return Err(ConfigError::new(
                "enabled_services",
                "contains an unknown service",
            ));
        }
        if config.rejection_retention_days == 0 {
            return Err(ConfigError::new(
                "rejection_retention_days",
                "must be at least 1",
            ));
        }
        Ok(Some(Self {
            socket_path,
            allowed_client_ips,
            enabled_services: config.enabled_services.clone(),
            code_ttl_seconds: config.code_ttl_seconds.clamp(1, MAX_CODE_TTL_SECONDS),
            request_timeout: config.request_timeout(),
            rejection_retention_days: config.rejection_retention_days,
            identity: Identity {
                twitch_user_id: required(&config.twitch_user_id, "twitch_user_id")?,
                twitch_login: required(&config.twitch_login, "twitch_login")?,
                discord_user_id: required(&config.discord_user_id, "discord_user_id")?,
                display_name: required(&config.display_name, "display_name")?,
            },
        }))
    }

    fn allows(&self, ip: IpAddr) -> bool {
        self.allowed_client_ips.contains(&ip)
    }

    fn service_enabled(&self, service: &str) -> bool {
        self.enabled_services
            .iter()
            .any(|enabled| enabled == service)
    }
}

fn required(value: &str, field: &'static str) -> Result<String, ConfigError> {
    let value = value.trim();
    if value.is_empty() {
        Err(ConfigError::new(field, "must not be empty"))
    } else {
        Ok(value.to_string())
    }
}

fn parse_ip(raw: &str) -> Option<IpAddr> {
    raw.trim()
        .parse::<IpAddr>()
        .ok()
        .map(|ip| ip.to_canonical())
}

fn client_ip(headers: &HeaderMap) -> Option<IpAddr> {
    let mut values = headers.get_all(CLIENT_IP_HEADER).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    parse_ip(value.to_str().ok()?)
}

fn agent_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .filter(|(name, _)| *name == COOKIE_NAME)
        .map(|(_, value)| value.to_string())
        .take(4)
        .collect()
}

fn lookup_hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

fn known_service(raw: &str) -> Option<&'static str> {
    SERVICES.iter().copied().find(|service| *service == raw)
}

fn lookup_target(target: &str) -> Option<&'static Target> {
    TARGETS.iter().find(|entry| entry.name == target)
}

fn target_url(target: &str) -> Option<&'static str> {
    lookup_target(target).map(|entry| entry.url)
}

pub async fn flush(app: &DashboardApp) {
    if let Err(error) = app.agent_rejections().flush_all(app.pool()).await {
        tracing::warn!(%error, "pending agent access rejections not flushed on shutdown");
    }
}

pub(crate) fn router() -> Router<DashboardApp> {
    http::router().merge(internal::router())
}
