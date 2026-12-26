mod drain;
mod http;
mod provider_check;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use dl_ai::tool_chat::{build_router, GatewayConfig, PostgresLedger};

const RUNTIME_STOP_BUDGET: Duration = Duration::from_millis(500);

#[derive(Parser)]
#[command(name = "dl-ai-gateway")]
struct Cli {
    #[arg(long)]
    config: PathBuf,
    #[arg(long)]
    check_config: bool,
    #[arg(long)]
    check_providers: bool,
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting the runtime")?;
    let outcome = runtime.block_on(run());
    runtime.shutdown_timeout(RUNTIME_STOP_BUDGET);
    outcome
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let cli = Cli::parse();
    let config = GatewayConfig::load(&cli.config)
        .with_context(|| format!("loading {}", cli.config.display()))?;
    if cli.check_config {
        println!("config ok: {} slots", config.slots.len());
        return Ok(());
    }
    dl_core::token_snapshot::load(&cli.config).map_err(anyhow::Error::msg)?;
    let dsn = dl_core::token_snapshot::value("DEADLOCK_CENTRAL_DSN")
        .context("central database access missing from the private snapshot")?;
    let profile = if cli.check_providers {
        &dl_central_db::PoolProfile::AI_PROVIDER_CHECK
    } else {
        &dl_central_db::PoolProfile::AI_GATEWAY
    };
    let pool = dl_central_db::connect_pool_profile(dsn, profile)
        .await
        .context("connecting central database")?;
    if cli.check_providers {
        return provider_check::report(
            &provider_check::failing_providers(&pool, "dl-ai-gateway").await?,
        );
    }
    dl_ai::usage::initialize(pool, "dl-ai-gateway").map_err(anyhow::Error::msg)?;
    let router = build_router(
        &config,
        |key| {
            dl_core::token_snapshot::value(key)
                .map(str::to_owned)
                .or_else(|| std::env::var(key).ok())
        },
        Arc::new(PostgresLedger),
    )?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .with_context(|| format!("binding {}", config.listen))?;
    tracing::info!(listen = %config.listen, slots = ?router.slot_names(), "AI_GATEWAY_LISTENING");
    drain::serve(
        listener,
        Arc::new(router),
        config.max_request_bytes,
        config.shutdown_drain(),
        shutdown(),
    )
    .await
    .context("serving")
}

async fn shutdown() {
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate => {}
    }
}
