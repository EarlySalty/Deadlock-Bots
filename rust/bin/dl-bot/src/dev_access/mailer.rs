use std::sync::Arc;

use dl_core::bot_config::GatewayWatchdogConfig;

use super::ports::ReminderMailer;

pub struct GatewayMailer {
    config: GatewayWatchdogConfig,
}

impl GatewayMailer {
    pub fn new(config: GatewayWatchdogConfig) -> Arc<Self> {
        Arc::new(Self { config })
    }
}

#[async_trait::async_trait]
impl ReminderMailer for GatewayMailer {
    async fn send(&self, recipient: &str, subject: &str, body: &str) -> Result<(), String> {
        crate::gateway_watchdog::send_mail_to(&self.config, recipient, subject, body)
            .await
            .map_err(|error| format!("{error:#}"))
    }
}
