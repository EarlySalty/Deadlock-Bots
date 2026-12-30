use std::path::PathBuf;

use clap::Subcommand;
use dl_core::bot_config::{BotConfig, DEFAULT_CONFIG_PATH};
use dl_guild_settings::home_catalog::Catalog;
use dl_guild_settings::home_compare::{compare, Outcome};
use dl_guild_settings::home_legacy::{NoConstants, OldWay};
use dl_guild_settings::home_seed::seed;
use sqlx::PgPool;

#[derive(Subcommand)]
pub enum Action {
    Seed {
        #[arg(long)]
        refresh_unedited: bool,
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
    Compare {
        #[arg(long)]
        build_commit: String,
        #[arg(long, default_value = DEFAULT_CONFIG_PATH)]
        config: PathBuf,
    },
}

pub async fn run(pool: &PgPool, action: Action) -> anyhow::Result<String> {
    let catalog = Catalog::load()?;
    match action {
        Action::Seed {
            refresh_unedited,
            config,
        } => {
            let config = BotConfig::load(config)?;
            let old = OldWay::new(pool, &config, &NoConstants).await?;
            let report = seed(&catalog, &old, refresh_unedited).await?;
            Ok(format!(
                "changed={} unresolved={}\n{}",
                report.changed,
                report.unresolved.len(),
                report.unresolved.join("\n")
            ))
        }
        Action::Compare {
            build_commit,
            config,
        } => {
            let config = BotConfig::load(config)?;
            let old = OldWay::new(pool, &config, &NoConstants).await?;
            let report = compare(&catalog, &old, &build_commit).await?;
            Ok(format!(
                "run={} compared={} equal={} different={} missing={}",
                report.run_id,
                report.compared(),
                report.count(Outcome::Equal),
                report.count(Outcome::Different),
                report.count(Outcome::Missing)
            ))
        }
    }
}
