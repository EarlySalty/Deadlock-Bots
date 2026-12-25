use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::CentralDbError;

const CENTRAL_DSN_ENV: &str = "DEADLOCK_CENTRAL_DSN";
const MAX_CONNECTIONS: u32 = 8;
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolProfile {
    pub application_name: &'static str,
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_lifetime: Duration,
    pub statement_timeout: Duration,
    pub lock_timeout: Duration,
    pub idle_in_transaction_timeout: Duration,
}

impl PoolProfile {
    pub const BOT: Self = Self {
        application_name: "dl-bot",
        max_connections: 12,
        min_connections: 2,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(300),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(300),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const WEB: Self = Self {
        application_name: "dl-web",
        max_connections: 6,
        min_connections: 1,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(300),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(300),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const AI_GATEWAY: Self = Self {
        application_name: "dl-ai-gateway",
        max_connections: 4,
        min_connections: 1,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(300),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(30),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(60),
    };

    pub const KNOWLEDGE: Self = Self {
        application_name: "dl-knowledge",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(300),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(300),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const KNOWLEDGE_USAGE: Self = Self {
        application_name: "dl-knowledge-usage",
        max_connections: 1,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(300),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(300),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const AI_PROVIDER_CHECK: Self = Self {
        application_name: "dl-ai-provider-check",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(30),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(60),
    };

    pub const VERBINDER: Self = Self {
        application_name: "dl-verbinder",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(300),
    };

    pub const INSIGHTS_SYNC: Self = Self {
        application_name: "dl-insights-sync",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(300),
    };

    pub const COMMUNITY_POINTS_SYNC: Self = Self {
        application_name: "dl-community-points-sync",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const CENTRAL_SYNC: Self = Self {
        application_name: "dl-central-sync",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(300),
    };

    pub const RECONCILIATION: Self = Self {
        application_name: "dl-reconciliation",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(300),
    };

    pub const BRAIN_API_INGEST: Self = Self {
        application_name: "deadlock-brain-api-ingest",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(900),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::from_secs(300),
    };

    pub const CENTRAL_MIGRATE: Self = Self {
        application_name: "dl-central-migrate",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::ZERO,
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const KNOWLEDGE_CLI: Self = Self {
        application_name: "dl-knowledge-cli",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::ZERO,
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    pub const BOT_COACHING_LAUNCH: Self = Self {
        application_name: "dl-bot-coaching-launch",
        max_connections: 2,
        min_connections: 0,
        acquire_timeout: Duration::from_secs(10),
        idle_timeout: Duration::from_secs(30),
        max_lifetime: Duration::from_secs(1800),
        statement_timeout: Duration::from_secs(300),
        lock_timeout: Duration::ZERO,
        idle_in_transaction_timeout: Duration::ZERO,
    };

    fn pool_options(&self) -> PgPoolOptions {
        PgPoolOptions::new()
            .max_connections(self.max_connections)
            .min_connections(self.min_connections)
            .acquire_timeout(self.acquire_timeout)
            .idle_timeout(self.idle_timeout)
            .max_lifetime(self.max_lifetime)
    }

    fn connect_options(&self, options: PgConnectOptions) -> PgConnectOptions {
        options.application_name(self.application_name).options([
            ("statement_timeout", self.statement_timeout.as_millis()),
            ("lock_timeout", self.lock_timeout.as_millis()),
            (
                "idle_in_transaction_session_timeout",
                self.idle_in_transaction_timeout.as_millis(),
            ),
        ])
    }
}

fn pool_options() -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        .acquire_timeout(ACQUIRE_TIMEOUT)
}

pub async fn connect_pool(dsn: &str) -> Result<sqlx::PgPool, CentralDbError> {
    Ok(pool_options().connect(dsn).await?)
}

pub async fn connect_pool_with(options: PgConnectOptions) -> Result<sqlx::PgPool, CentralDbError> {
    Ok(pool_options().connect_with(options).await?)
}

pub async fn connect_pool_profile(
    dsn: &str,
    profile: &PoolProfile,
) -> Result<sqlx::PgPool, CentralDbError> {
    connect_pool_profile_with(dsn.parse()?, profile).await
}

pub async fn connect_pool_profile_with(
    options: PgConnectOptions,
    profile: &PoolProfile,
) -> Result<sqlx::PgPool, CentralDbError> {
    Ok(profile
        .pool_options()
        .connect_with(profile.connect_options(options))
        .await?)
}

pub fn dsn_from_env() -> Result<String, CentralDbError> {
    std::env::var(CENTRAL_DSN_ENV).map_err(|source| CentralDbError::EnvVar {
        name: CENTRAL_DSN_ENV,
        source,
    })
}
