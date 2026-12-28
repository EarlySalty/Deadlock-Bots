use std::time::Duration;

use dl_brain::api_ingest::ingest_deadlock_api;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const ACQUIRE_TIMEOUT_SECS: u64 = 30;
const IDLE_TIMEOUT_SECS: u64 = 30;
const MAX_LIFETIME_SECS: u64 = 1_800;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let dsn = std::env::var("DEADLOCK_CENTRAL_DSN")?;
    let options = dsn
        .parse::<PgConnectOptions>()?
        .application_name("deadlock-brain-api-ingest")
        .options([
            ("statement_timeout", "900s"),
            ("lock_timeout", "0"),
            ("idle_in_transaction_session_timeout", "300s"),
        ]);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(ACQUIRE_TIMEOUT_SECS))
        .idle_timeout(Duration::from_secs(IDLE_TIMEOUT_SECS))
        .max_lifetime(Duration::from_secs(MAX_LIFETIME_SECS))
        .connect_with(options)
        .await?;
    let summary = ingest_deadlock_api(&pool).await?;
    println!("{}", serde_json::to_string(&summary)?);
    Ok(())
}
