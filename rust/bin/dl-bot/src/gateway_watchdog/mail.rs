use std::time::Duration;

use anyhow::Context;
use dl_core::bot_config::GatewayWatchdogConfig;
use lettre::{
    message::{header::ContentType, Mailbox},
    transport::smtp::authentication::Credentials,
    Message, SmtpTransport, Transport,
};

use super::state::Mailer;

const PASSWORD_SECRET: &str = "INFISICAL_SMTP_PASSWORD";
const SMTP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub subject: String,
    pub body: String,
}

pub fn outage_message(alert_after_seconds: u64, restart_after_seconds: u64) -> Mail {
    Mail {
        subject: "Deadlock-Bot: keine Verbindung zu Discord".into(),
        body: format!(
            "Der Deadlock-Bot hat seit {} Minuten keine Verbindung zum Discord-Gateway. Sprachkanäle und andere Bot-Funktionen gehen gerade nicht. Nach {} Minuten ohne Verbindung startet er sich selbst neu. Log: journalctl -u deadlock-bot-rust",
            alert_after_seconds / 60,
            restart_after_seconds / 60,
        ),
    }
}

pub fn recovery_message(outage_seconds: u64) -> Mail {
    Mail {
        subject: "Deadlock-Bot: Störung behoben".into(),
        body: format!(
            "Der Deadlock-Bot ist wieder mit Discord verbunden. Dauer der Störung: {} Minuten.",
            outage_seconds / 60
        ),
    }
}

pub fn test_message(alert_after_seconds: u64, restart_after_seconds: u64) -> Mail {
    let alert = outage_message(alert_after_seconds, restart_after_seconds);
    Mail {
        subject: format!("Test: {}", alert.subject),
        body: format!(
            "Das ist eine Testmail, es gibt keine Störung. So sieht die echte Meldung aus:\n\n{}",
            alert.body
        ),
    }
}

pub struct SmtpMailer {
    config: GatewayWatchdogConfig,
}

impl SmtpMailer {
    pub fn new(config: GatewayWatchdogConfig) -> Self {
        Self { config }
    }

    fn transport(&self) -> anyhow::Result<SmtpTransport> {
        let password = dl_core::token_snapshot::value(PASSWORD_SECRET)
            .context("Passwort des Mailkontos fehlt im Infisical-Snapshot")?;
        Ok(SmtpTransport::starttls_relay(&self.config.smtp_host)?
            .port(self.config.smtp_port)
            .timeout(Some(SMTP_TIMEOUT))
            .credentials(Credentials::new(
                self.config.sender_address.clone(),
                password.to_owned(),
            ))
            .build())
    }
}

fn compose(config: &GatewayWatchdogConfig, mail: Mail) -> anyhow::Result<Message> {
    let sender = Mailbox::new(
        Some(config.sender_name.clone()),
        config.sender_address.parse()?,
    );
    let mut message = Message::builder().from(sender).subject(mail.subject);
    for recipient in &config.recipients {
        message = message.to(recipient.parse()?);
    }
    Ok(message.header(ContentType::TEXT_PLAIN).body(mail.body)?)
}

#[async_trait::async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, mail: Mail) -> anyhow::Result<()> {
        let message = compose(&self.config, mail)?;
        let transport = self.transport()?;
        tokio::task::spawn_blocking(move || transport.send(&message))
            .await
            .context("Mailversand abgebrochen")?
            .context("Mailserver hat die Nachricht nicht angenommen")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_texts_match_the_approved_wording() {
        let config = GatewayWatchdogConfig::default();
        let alert = outage_message(config.alert_after_seconds, config.restart_after_seconds);
        assert_eq!(alert.subject, "Deadlock-Bot: keine Verbindung zu Discord");
        assert_eq!(alert.body, "Der Deadlock-Bot hat seit 10 Minuten keine Verbindung zum Discord-Gateway. Sprachkanäle und andere Bot-Funktionen gehen gerade nicht. Nach 60 Minuten ohne Verbindung startet er sich selbst neu. Log: journalctl -u deadlock-bot-rust");
        let recovered = recovery_message(4_379);
        assert_eq!(recovered.subject, "Deadlock-Bot: Störung behoben");
        assert_eq!(
            recovered.body,
            "Der Deadlock-Bot ist wieder mit Discord verbunden. Dauer der Störung: 72 Minuten."
        );
    }

    #[test]
    fn one_message_addresses_every_recipient() {
        let config = GatewayWatchdogConfig {
            recipients: vec!["a@example.de".into(), "b@example.de".into()],
            ..GatewayWatchdogConfig::default()
        };
        let message = compose(&config, recovery_message(600)).expect("message");
        let recipients: Vec<String> = message
            .envelope()
            .to()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(recipients, config.recipients);
    }
}
