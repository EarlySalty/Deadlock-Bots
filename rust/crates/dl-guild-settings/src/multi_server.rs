use std::str::FromStr;

use dl_core::feature_key::FeatureKey;
use serde_json::Value;
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::{person, Notice, StoreError};

const CLIP_STUDIO_PUBLISH: &str = "clip_studio_publish";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stoppable {
    Feature(FeatureKey),
    ClipStudioPublish,
}

impl Stoppable {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Feature(feature) => feature.as_str(),
            Self::ClipStudioPublish => CLIP_STUDIO_PUBLISH,
        }
    }
}

impl FromStr for Stoppable {
    type Err = StoreError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == CLIP_STUDIO_PUBLISH {
            return Ok(Self::ClipStudioPublish);
        }
        value
            .parse()
            .map(Self::Feature)
            .map_err(|_| StoreError::invalid("stopped_features"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiServer {
    pub foreign_enabled: bool,
    pub stopped: Vec<Stoppable>,
    pub revision: i64,
}

impl MultiServer {
    pub const fn off() -> Self {
        Self {
            foreign_enabled: false,
            stopped: Vec::new(),
            revision: 0,
        }
    }

    pub fn allows(&self, what: Stoppable) -> bool {
        self.foreign_enabled && !self.stopped.contains(&what)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub foreign_enabled: bool,
    pub stopped_features: Vec<String>,
    pub revision: i64,
}

impl Row {
    pub fn interpret(&self) -> Result<MultiServer, StoreError> {
        Ok(MultiServer {
            foreign_enabled: self.foreign_enabled,
            stopped: self
                .stopped_features
                .iter()
                .map(|value| value.parse())
                .collect::<Result<_, _>>()?,
            revision: self.revision,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerSource {
    OwnerOverview,
    AdminTool,
}

impl OwnerSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnerOverview => "owner_overview",
            Self::AdminTool => "admin_tool",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub foreign_enabled: Option<bool>,
    pub stop: Vec<Stoppable>,
    pub resume: Vec<String>,
}

pub async fn row<'e>(executor: impl PgExecutor<'e>) -> Result<Option<Row>, StoreError> {
    let row: Option<(bool, Vec<String>, i64)> = sqlx::query_as(
        "SELECT foreign_enabled, stopped_features, revision FROM guild_config.multi_server WHERE id = 1",
    )
    .fetch_optional(executor)
    .await?;
    Ok(
        row.map(|(foreign_enabled, stopped_features, revision)| Row {
            foreign_enabled,
            stopped_features,
            revision,
        }),
    )
}

pub async fn current(pool: &PgPool) -> MultiServer {
    let read = match row(pool).await {
        Ok(Some(row)) => row.interpret(),
        Ok(None) => Err(StoreError::NotFound),
        Err(error) => Err(error),
    };
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, "multi_server unreadable, foreign servers are off");
        MultiServer::off()
    })
}

pub async fn update(
    pool: &PgPool,
    expected_revision: i64,
    change: &Change,
    actor_id: Option<i64>,
    source: OwnerSource,
) -> Result<Row, StoreError> {
    let mut tx = pool.begin().await?;
    let actor_id = person::storable(&mut tx, actor_id).await?;
    sqlx::query(
        "INSERT INTO guild_config.multi_server (id) VALUES (1) ON CONFLICT (id) DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let (foreign_enabled, mut stopped, revision): (bool, Vec<String>, i64) = sqlx::query_as(
        "SELECT foreign_enabled, stopped_features, revision FROM guild_config.multi_server \
         WHERE id = 1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if revision != expected_revision {
        return Err(StoreError::Conflict { current: revision });
    }
    let was = (foreign_enabled, stopped.clone());
    if change
        .resume
        .iter()
        .any(|value| value.parse::<Stoppable>().is_err() && !stopped.contains(value))
    {
        return Err(StoreError::invalid("resume"));
    }
    stopped.retain(|value| !change.resume.contains(value));
    for what in &change.stop {
        if !stopped.iter().any(|value| value == what.as_str()) {
            stopped.push(what.as_str().to_owned());
        }
    }
    let foreign_enabled = change.foreign_enabled.unwrap_or(foreign_enabled);
    let revision: i64 = sqlx::query_scalar(
        "UPDATE guild_config.multi_server SET foreign_enabled = $1, stopped_features = $2, \
         revision = revision + 1, updated_by = $3, updated_at = now() \
         WHERE id = 1 RETURNING revision",
    )
    .bind(foreign_enabled)
    .bind(&stopped)
    .bind(actor_id)
    .fetch_one(&mut *tx)
    .await?;
    if was.0 != foreign_enabled {
        record(
            &mut tx,
            "foreign_enabled",
            (Value::from(was.0), Value::from(foreign_enabled)),
            actor_id,
            source,
        )
        .await?;
    }
    if was.1 != stopped {
        record(
            &mut tx,
            "stopped_features",
            (Value::from(was.1), Value::from(stopped.clone())),
            actor_id,
            source,
        )
        .await?;
    }
    Notice::default().send(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        foreign_enabled,
        stopped = stopped.join(","),
        revision,
        "multi_server_changed"
    );
    Ok(Row {
        foreign_enabled,
        stopped_features: stopped,
        revision,
    })
}

async fn record(
    conn: &mut PgConnection,
    setting: &str,
    (old, new): (Value, Value),
    actor_id: Option<i64>,
    source: OwnerSource,
) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO guild_config.owner_change_log \
         (guild_id, setting, old_value, new_value, actor_id, source) \
         VALUES (NULL, $1, $2, $3, $4, $5)",
    )
    .bind(setting)
    .bind(old)
    .bind(new)
    .bind(actor_id)
    .bind(source.as_str())
    .execute(conn)
    .await?;
    Ok(())
}
