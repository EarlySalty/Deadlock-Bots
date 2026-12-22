mod event;
mod http;
mod internal;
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

const TARGETS: [(&str, &str); 6] = [
    (
        "twitch",
        "https://deutsche-deadlock-community.de/twitch/dashboard",
    ),
    (
        "twitch-admin",
        "https://admin.deutsche-deadlock-community.de/twitch/admin",
    ),
    (
        "discord-admin",
        "https://admin.deutsche-deadlock-community.de/admin",
    ),
    ("tierlist", "https://deutsche-deadlock-community.de/builds/"),
    ("turniere", "https://deutsche-deadlock-community.de/turnier"),
    (
        "website",
        "https://deutsche-deadlock-community.de/coaching/",
    ),
];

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
    pub identity: Identity,
}

impl Settings {
    pub fn from_config(config: &AgentAccessConfig) -> Option<Self> {
        let socket_path = PathBuf::from(config.socket_path.trim());
        let allowed_client_ips = config
            .allowed_client_ips
            .iter()
            .map(|raw| parse_ip(raw))
            .collect::<Option<Vec<_>>>()?;
        let services_known = config
            .enabled_services
            .iter()
            .all(|service| SERVICES.contains(&service.as_str()));
        if !socket_path.is_absolute() || allowed_client_ips.is_empty() || !services_known {
            return None;
        }
        Some(Self {
            socket_path,
            allowed_client_ips,
            enabled_services: config.enabled_services.clone(),
            code_ttl_seconds: config.code_ttl_seconds.clamp(1, MAX_CODE_TTL_SECONDS),
            request_timeout: config.request_timeout(),
            identity: Identity {
                twitch_user_id: required(&config.twitch_user_id)?,
                twitch_login: required(&config.twitch_login)?,
                discord_user_id: required(&config.discord_user_id)?,
                display_name: required(&config.display_name)?,
            },
        })
    }

    fn allows(&self, ip: IpAddr) -> bool {
        self.allowed_client_ips.contains(&ip)
    }
}

fn required(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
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

fn target_url(target: &str) -> Option<&'static str> {
    TARGETS
        .iter()
        .find(|(name, _)| *name == target)
        .map(|(_, url)| *url)
}

pub(crate) fn router() -> Router<DashboardApp> {
    http::router().merge(internal::router())
}
