mod adapters;
mod config;
mod mailer;
mod ports;
mod reminder;
mod service;
mod store;
#[cfg(test)]
mod tests;
mod text;

pub use adapters::{
    AiIntentExtractor, DiscordAccess, GithubHttp, TailscaleHttp, GITHUB_API_BASE,
    TAILSCALE_API_BASE,
};
pub use config::DevAccessConfig;
pub use mailer::GatewayMailer;
pub use reminder::TokenReminder;
pub use service::{DevAccess, PrivacyCheck};
pub use store::PgDevAccessStore;

pub const CUSTOM_ID_PREFIX: &str = "devzugang:";
