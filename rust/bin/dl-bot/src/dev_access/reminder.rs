use std::sync::Arc;
use std::time::Duration;

use super::config::ReminderConfig;
use super::ports::{ApiError, DevAccessStore, ReminderMailer, TailscalePort};

const DAY_SECS: i64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReminderOutcome {
    NoToken,
    NotDue,
    AlreadySent,
    NoMailer,
    Sent,
    Failed(String),
}

pub struct TokenReminder {
    config: ReminderConfig,
    tailscale: Option<Arc<dyn TailscalePort>>,
    mailer: Option<Arc<dyn ReminderMailer>>,
    store: Arc<dyn DevAccessStore>,
}

struct ReminderMail {
    key: String,
    subject: String,
    body: String,
}

impl TokenReminder {
    pub fn new(
        config: ReminderConfig,
        tailscale: Option<Arc<dyn TailscalePort>>,
        mailer: Option<Arc<dyn ReminderMailer>>,
        store: Arc<dyn DevAccessStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            tailscale,
            mailer,
            store,
        })
    }

    pub fn spawn(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        let period = Duration::from_secs(u64::from(self.config.check_interval_hours) * 3600);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(period);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let outcome = self.check(chrono::Utc::now().timestamp()).await;
                match &outcome {
                    ReminderOutcome::Failed(error) => {
                        tracing::warn!(%error, "dev_access_token_reminder_failed")
                    }
                    ReminderOutcome::NoMailer | ReminderOutcome::NoToken => {
                        tracing::warn!(?outcome, "dev_access_token_reminder_undeliverable")
                    }
                    _ => tracing::debug!(?outcome, "dev_access_token_reminder_checked"),
                }
            }
        })
    }

    pub async fn check(&self, now: i64) -> ReminderOutcome {
        let Some(tailscale) = &self.tailscale else {
            return ReminderOutcome::NoToken;
        };
        let mail = match tailscale.token_expiry().await {
            Ok(Some(expires)) if expires - now <= i64::from(self.config.lead_days) * DAY_SECS => {
                self.expiry_mail(expires, now)
            }
            Ok(_) => return ReminderOutcome::NotDue,
            Err(ApiError::Rejected(_)) => self.rejected_mail(now),
            Err(err) => return ReminderOutcome::Failed(err.german()),
        };
        self.deliver(mail).await
    }

    async fn deliver(&self, mail: ReminderMail) -> ReminderOutcome {
        match self.store.reminder_sent(&mail.key).await {
            Ok(true) => return ReminderOutcome::AlreadySent,
            Ok(false) => {}
            Err(err) => return ReminderOutcome::Failed(err),
        }
        let Some(mailer) = &self.mailer else {
            return ReminderOutcome::NoMailer;
        };
        if let Err(err) = mailer
            .send(&self.config.recipient, &mail.subject, &mail.body)
            .await
        {
            return ReminderOutcome::Failed(err);
        }
        match self.store.mark_reminder(&mail.key).await {
            Ok(()) => ReminderOutcome::Sent,
            Err(err) => ReminderOutcome::Failed(err),
        }
    }

    fn renewal_steps(&self) -> String {
        format!(
            "So erneuerst du ihn:\n1. Neuen API-Zugangstoken erstellen: {}\n2. In Infisical den Eintrag `{}` mit dem neuen Token überschreiben.\n3. dl-bot neu starten, damit er den neuen Token lädt.",
            self.config.token_console_url,
            dl_core::runtime_config::DEV_ACCESS_TAILSCALE_TOKEN_NAME
        )
    }

    fn expiry_mail(&self, expires: i64, now: i64) -> ReminderMail {
        let date = chrono::DateTime::from_timestamp(expires, 0)
            .map(|time| time.format("%d.%m.%Y").to_string())
            .unwrap_or_else(|| expires.to_string());
        let days = ((expires - now).max(0) + DAY_SECS - 1) / DAY_SECS;
        ReminderMail {
            key: format!("tailscale:expires:{expires}"),
            subject: format!("Tailscale-Token für die Dev-Zugänge läuft am {date} ab"),
            body: format!(
                "Hallo,\n\nder Tailscale-API-Token, mit dem der Deadlock-Bot Dev-Zugänge verwaltet, läuft am {date} ab (noch {days} Tage).\n\n{}\n\nDiese Mail kommt einmal pro Token.",
                self.renewal_steps()
            ),
        }
    }

    fn rejected_mail(&self, now: i64) -> ReminderMail {
        ReminderMail {
            key: format!("tailscale:rejected:{}", now / (7 * DAY_SECS)),
            subject: "Tailscale-Token für die Dev-Zugänge ist abgelaufen".to_owned(),
            body: format!(
                "Hallo,\n\nTailscale lehnt den API-Token des Deadlock-Bots ab. Er ist abgelaufen oder wurde widerrufen. Bis zum Austausch kann der Bot keine Tailscale-Freigaben vergeben oder entziehen.\n\n{}\n\nSolange der Token abgelehnt wird, kommt diese Mail einmal pro Woche.",
                self.renewal_steps()
            ),
        }
    }
}
