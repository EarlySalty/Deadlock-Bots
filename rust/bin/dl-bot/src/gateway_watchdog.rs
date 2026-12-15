mod mail;
mod probe;
mod state;
mod store;

use std::{process::ExitCode, sync::Arc, time::Duration};

use dl_core::bot_config::GatewayWatchdogConfig;
use tokio::sync::mpsc::UnboundedSender;

use crate::master::{MasterAction, RESTART_EXIT_CODE};
pub use probe::GatewayLink;

const TEST_MAIL_COMMAND: &str = "gateway-watchdog-test-mail";

pub fn spawn(
    config: GatewayWatchdogConfig,
    pool: sqlx::PgPool,
    links: [Arc<GatewayLink>; 2],
    restart: UnboundedSender<MasterAction>,
) {
    let shutdown_grace = Duration::from_secs(config.shutdown_grace_seconds);
    let watchdog = state::Watchdog::new(
        config.clone(),
        links.to_vec(),
        store::KvOutageStore::new(pool),
        mail::SmtpMailer::new(config),
    );
    tokio::spawn(async move {
        watchdog.run_until_restart_is_due().await;
        tracing::error!("Gateway-Watchdog: keine Verbindung zu Discord, Prozess startet neu");
        force_exit_after(shutdown_grace);
        if restart.send(MasterAction::Restart).is_err() {
            tracing::error!("Gateway-Watchdog: geordneter Neustart nicht erreichbar");
        }
    });
}

fn force_exit_after(grace: Duration) {
    let code = i32::from(RESTART_EXIT_CODE);
    let spawned = std::thread::Builder::new()
        .name("gateway-watchdog-exit".into())
        .spawn(move || {
            std::thread::sleep(grace);
            std::process::exit(code);
        });
    if spawned.is_err() {
        std::process::exit(code);
    }
}

pub fn test_mail_requested(mut args: impl Iterator<Item = String>) -> bool {
    args.any(|arg| arg == TEST_MAIL_COMMAND)
}

pub async fn send_mail_to(
    config: &GatewayWatchdogConfig,
    recipient: &str,
    subject: &str,
    body: &str,
) -> anyhow::Result<()> {
    use state::Mailer;
    let config = GatewayWatchdogConfig {
        recipients: vec![recipient.to_owned()],
        ..config.clone()
    };
    mail::SmtpMailer::new(config)
        .send(mail::Mail {
            subject: subject.to_owned(),
            body: body.to_owned(),
        })
        .await
}

pub async fn send_test_mail(config: &GatewayWatchdogConfig) -> anyhow::Result<ExitCode> {
    use state::Mailer;
    mail::SmtpMailer::new(config.clone())
        .send(mail::test_message(
            config.alert_after_seconds,
            config.restart_after_seconds,
        ))
        .await?;
    println!("Testmail vom Mailserver angenommen.");
    Ok(ExitCode::SUCCESS)
}
