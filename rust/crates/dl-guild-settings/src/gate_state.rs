use std::collections::BTreeSet;

use dl_core::feature_key::FeatureKey;
use sqlx::PgPool;

use crate::multi_server::{self, MultiServer};
use crate::StoreError;

#[derive(Clone, Debug, sqlx::FromRow)]
pub struct Server {
    pub guild_id: i64,
    pub status: String,
    pub unavailable: bool,
    pub deletion_requested: bool,
    pub paused: bool,
    pub stopped: bool,
    pub language: Option<String>,
    pub revision: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct FeatureSwitch {
    pub guild_id: i64,
    pub feature: FeatureKey,
    pub enabled: bool,
    pub revision: i64,
}

#[derive(Clone, Debug)]
pub struct GateState {
    pub home_guild_id: i64,
    pub home_rows: Vec<i64>,
    pub servers: Vec<Server>,
    pub switches: Vec<FeatureSwitch>,
    pub unknown_features: BTreeSet<String>,
    pub multi_server: Option<MultiServer>,
}

pub async fn load(pool: &PgPool, guild_id: Option<i64>) -> Result<GateState, StoreError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let home_guild_id: i64 = sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(&mut *tx)
        .await?;
    let home_rows: Vec<i64> =
        sqlx::query_scalar("SELECT guild_id FROM core.guild_installs WHERE is_home")
            .fetch_all(&mut *tx)
            .await?;
    let servers: Vec<Server> = sqlx::query_as(
        "SELECT i.guild_id, i.status, i.unavailable_since IS NOT NULL AS unavailable, \
         i.deletion_requested_at IS NOT NULL AS deletion_requested, \
         i.owner_paused_at IS NOT NULL AS paused, i.owner_stopped_at IS NOT NULL AS stopped, \
         s.language, COALESCE(s.revision, 0) AS revision \
         FROM core.guild_installs i \
         LEFT JOIN core.guild_settings s ON s.guild_id = i.guild_id \
         WHERE NOT i.is_home AND ($1::bigint IS NULL OR i.guild_id = $1)",
    )
    .bind(guild_id)
    .fetch_all(&mut *tx)
    .await?;
    let rows: Vec<(i64, String, bool, i64)> = sqlx::query_as(
        "SELECT guild_id, feature, enabled, revision FROM guild_config.feature \
         WHERE feature NOT IN ('clip_studio', 'patch_notes') \
         AND ($1::bigint IS NULL OR guild_id = $1) \
         UNION ALL \
         SELECT guild_id, 'clip_studio', enabled, revision FROM clip_studio.settings \
         WHERE ($1::bigint IS NULL OR guild_id = $1) \
         UNION ALL \
         SELECT guild_id, 'patch_notes', enabled AND sender = 'master_bot', revision \
         FROM patchnotes.guild_settings WHERE ($1::bigint IS NULL OR guild_id = $1)",
    )
    .bind(guild_id)
    .fetch_all(&mut *tx)
    .await?;
    let multi_server = multi_server::row(&mut *tx)
        .await?
        .and_then(|row| row.interpret().ok());
    tx.commit().await?;
    let mut switches = Vec::with_capacity(rows.len());
    let mut unknown_features = BTreeSet::new();
    for (guild_id, key, enabled, revision) in rows {
        match key.parse() {
            Ok(feature) => switches.push(FeatureSwitch {
                guild_id,
                feature,
                enabled,
                revision,
            }),
            Err(_) => {
                unknown_features.insert(key);
            }
        }
    }
    Ok(GateState {
        home_guild_id,
        home_rows,
        servers,
        switches,
        unknown_features,
        multi_server,
    })
}
