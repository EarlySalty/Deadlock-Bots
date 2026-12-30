mod home_settings;
mod multi_server;
mod test_home;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "dl-guild-admin")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    HomeSettings {
        #[command(subcommand)]
        action: home_settings::Action,
    },
    MultiServer {
        #[command(subcommand)]
        action: multi_server::Action,
    },
    TestHome {
        #[arg(long)]
        guild_id: i64,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let pool = dl_central_db::connect_pool(&dl_central_db::dsn_from_env()?).await?;
    match cli.command {
        Command::HomeSettings { action } => {
            println!("{}", home_settings::run(&pool, action).await?);
        }
        Command::MultiServer { action } => {
            println!("{}", multi_server::run(&pool, action).await?);
        }
        Command::TestHome { guild_id } => {
            let previous = test_home::run(&pool, guild_id).await?;
            println!("home server changed from {previous} to {guild_id}");
        }
    }
    Ok(())
}
