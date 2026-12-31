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
use dl_discord::Scope;
pub use mailer::GatewayMailer;
pub use reminder::TokenReminder;
pub use service::{DevAccess, PrivacyCheck};
pub use store::PgDevAccessStore;

pub const CUSTOM_ID_PREFIX: &str = "devzugang:";
pub const MSG_DEV_ACCESS_NOT_CONFIGURED: &str =
    "Der Dev-Zugang ist gerade nicht eingerichtet. Es wurde nichts geändert. Bitte melde das einem Admin.";

struct UnconfiguredDevAccessHandler;

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for UnconfiguredDevAccessHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        if service::parse_custom_id(&interaction.custom_id).is_none() {
            return dl_discord::BridgeReply::ephemeral_text("Dieser Knopf ist ungültig.");
        }
        tracing::error!(
            actor_id = interaction.user_id,
            custom_id = %interaction.custom_id,
            result = "not_configured",
            "Dev-Zugang-Klick ohne Konfiguration"
        );
        dl_discord::BridgeReply::ephemeral_text(MSG_DEV_ACCESS_NOT_CONFIGURED)
    }
}

pub fn register(
    router: &mut dl_discord::InteractionRouter,
    dev_access: Option<std::sync::Arc<DevAccess>>,
) {
    let handler: std::sync::Arc<dyn dl_discord::InteractionHandler> = match dev_access {
        Some(dev_access) => dev_access,
        None => std::sync::Arc::new(UnconfiguredDevAccessHandler),
    };
    router.on_prefix(CUSTOM_ID_PREFIX, Scope::HomeOnly, handler);
}
