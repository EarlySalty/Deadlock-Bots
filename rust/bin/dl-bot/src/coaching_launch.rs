use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context;
use dl_community::coaching_requests::{
    activate_future_only, launch_shadow, CoachingRequests, LaunchStepOutcome, FUTURE_ONLY_STEP,
    LAUNCH_STEPS,
};

const SUBCOMMAND: &str = "coaching-launch";
const GUILD_ID: u64 = 1289721245281292288;

#[derive(Debug, PartialEq, Eq)]
pub enum LaunchCommand {
    Shadow,
    FutureOnly,
    Execute(String),
    Usage,
}

pub fn requested(mut args: impl Iterator<Item = String>) -> Option<LaunchCommand> {
    if args.next().as_deref() != Some(SUBCOMMAND) {
        return None;
    }
    let rest: Vec<String> = args.collect();
    let parts: Vec<&str> = rest.iter().map(String::as_str).collect();
    Some(match parts.as_slice() {
        [] | ["--shadow"] => LaunchCommand::Shadow,
        ["--execute", "--step", FUTURE_ONLY_STEP] => LaunchCommand::FutureOnly,
        ["--execute", "--step", step] if LAUNCH_STEPS.contains(step) => {
            LaunchCommand::Execute((*step).to_string())
        }
        _ => LaunchCommand::Usage,
    })
}

pub async fn run(
    command: LaunchCommand,
    options: &dl_core::runtime_config::CommunityOptions,
) -> anyhow::Result<ExitCode> {
    match command {
        LaunchCommand::Usage => {
            eprintln!(
                "usage: dl-bot {SUBCOMMAND} [--shadow] | --execute --step <{FUTURE_ONLY_STEP}|{}>",
                LAUNCH_STEPS.join("|")
            );
            Ok(ExitCode::from(64))
        }
        LaunchCommand::Shadow => {
            let pool = connect().await?;
            println!(
                "{}",
                launch_shadow(&pool).await.map_err(anyhow::Error::msg)?
            );
            Ok(ExitCode::SUCCESS)
        }
        LaunchCommand::FutureOnly => {
            let pool = connect().await?;
            let activated = activate_future_only(&pool)
                .await
                .map_err(anyhow::Error::msg)?;
            println!(
                "future_only: {}",
                if activated {
                    "activated"
                } else {
                    "already active"
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        LaunchCommand::Execute(step) => execute(&step, options).await,
    }
}

async fn connect() -> anyhow::Result<sqlx::PgPool> {
    let dsn = dl_core::token_snapshot::value("DEADLOCK_CENTRAL_DSN")
        .context("Zentraler DB-Zugang fehlt im privaten Infisical-Snapshot.")?;
    dl_central_db::connect_pool_profile(dsn, &dl_central_db::PoolProfile::BOT_COACHING_LAUNCH)
        .await
        .map_err(|_| anyhow::anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))
}

async fn execute(
    step: &str,
    options: &dl_core::runtime_config::CommunityOptions,
) -> anyhow::Result<ExitCode> {
    let pool = connect().await?;
    let token = crate::env("DISCORD_TOKEN").context("DISCORD_TOKEN fehlt")?;
    let adapter = dl_discord::DiscordAdapter::new(&token);
    adapter.link_dm_gate(pool.clone());
    let website = dl_community::coaching::WebsiteClient::from_env(dl_core::runtime_config::lookup);
    let glue = crate::coaching_seam::coaching_glue(adapter, options, website.clone(), false)
        .context("HTTP-Client für Coaching-Karten")?;
    let coaching = CoachingRequests::new(
        pool,
        Arc::new(glue),
        None,
        GUILD_ID,
        website.map(|client| client as Arc<dyn dl_community::coaching::CoachingWebsiteSyncClient>),
    );
    let outcome = coaching
        .run_launch_step(step)
        .await
        .map_err(anyhow::Error::msg)?;
    println!("{step}: {outcome:?}");
    Ok(match outcome {
        LaunchStepOutcome::Incomplete { .. } => ExitCode::from(2),
        LaunchStepOutcome::AlreadyDone | LaunchStepOutcome::Done { .. } => ExitCode::SUCCESS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<LaunchCommand> {
        requested(args.iter().map(|arg| (*arg).to_string()))
    }

    #[test]
    fn launch_subcommand_parses_shadow_and_execute_only() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&["--other"]), None);
        assert_eq!(parse(&[SUBCOMMAND]), Some(LaunchCommand::Shadow));
        assert_eq!(
            parse(&[SUBCOMMAND, "--execute", "--step", "future_only"]),
            Some(LaunchCommand::FutureOnly)
        );
        assert_eq!(
            parse(&[SUBCOMMAND, "--shadow"]),
            Some(LaunchCommand::Shadow)
        );
        assert_eq!(
            parse(&[SUBCOMMAND, "--execute", "--step", "close_76"]),
            Some(LaunchCommand::Execute("close_76".to_string()))
        );
        assert_eq!(
            parse(&[SUBCOMMAND, "--execute"]),
            Some(LaunchCommand::Usage)
        );
        assert_eq!(
            parse(&[SUBCOMMAND, "--execute", "--step", "close_77"]),
            Some(LaunchCommand::Usage)
        );
    }
}
