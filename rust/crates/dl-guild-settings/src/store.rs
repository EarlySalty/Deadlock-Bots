use std::collections::HashSet;

use dl_core::feature_key::FeatureKey;
use dl_core::runtime_config::BRAIN_DAILY_DEFAULT_USER_LIMIT;
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::basics::require_install;
use crate::change_log::{self, Change};
use crate::error::{invalid_field, invalid_list};
use crate::features::{self, FeatureSettings};
use crate::table::List;
use crate::{person, shape, Notice, StoreError};

const MODERATION_TIMEOUT_MINUTES: i32 = 1440;
const EMPTY_LANE_GRACE_SECONDS: i32 = 300;
const ACTIVITY_MIN_USERS: i32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Dashboard,
    AdminForm,
    Command,
    Setup,
    HomeSeed,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dashboard => "dashboard",
            Self::AdminForm => "admin_form",
            Self::Command => "command",
            Self::Setup => "setup",
            Self::HomeSeed => "home_seed",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Editor {
    pub actor_id: Option<i64>,
    pub source: Source,
}

#[derive(Clone, Debug, Default)]
pub struct Patch {
    pub enabled: Option<bool>,
    pub fields: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub feature: FeatureKey,
    pub enabled: bool,
    pub revision: i64,
    pub settings: FeatureSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    pub enabled: bool,
    pub revision: i64,
}

fn require_feature_row(feature: FeatureKey) -> Result<(), StoreError> {
    if feature.has_feature_row() {
        Ok(())
    } else {
        Err(StoreError::invalid("feature"))
    }
}

pub async fn switch(
    pool: &PgPool,
    guild_id: i64,
    feature: FeatureKey,
) -> Result<Option<Switch>, StoreError> {
    let sql = match feature {
        FeatureKey::ClipStudio => {
            "SELECT enabled, revision FROM clip_studio.settings WHERE guild_id = $1"
        }
        FeatureKey::PatchNotes => {
            "SELECT enabled, revision FROM patchnotes.guild_settings WHERE guild_id = $1"
        }
        _ => "SELECT enabled, revision FROM guild_config.feature WHERE guild_id = $1 AND feature = $2",
    };
    let mut query = sqlx::query_as::<_, (bool, i64)>(sql).bind(guild_id);
    if feature.has_feature_row() {
        query = query.bind(feature.as_str());
    }
    let row = query.fetch_optional(pool).await?;
    Ok(row.map(|(enabled, revision)| Switch { enabled, revision }))
}

pub async fn load(
    pool: &PgPool,
    guild_id: i64,
    feature: FeatureKey,
) -> Result<Option<Stored>, StoreError> {
    require_feature_row(feature)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let row: Option<(bool, i64)> = sqlx::query_as(
        "SELECT enabled, revision FROM guild_config.feature WHERE guild_id = $1 AND feature = $2",
    )
    .bind(guild_id)
    .bind(feature.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some((enabled, revision)) = row else {
        return Ok(None);
    };
    let values = read_values(&mut tx, guild_id, feature).await?;
    let settings = typed(feature, values)?;
    tx.commit().await?;
    Ok(Some(Stored {
        feature,
        enabled,
        revision,
        settings,
    }))
}

pub fn effective(mut stored: Stored) -> Stored {
    match &mut stored.settings {
        FeatureSettings::Moderation(settings) => {
            settings
                .timeout_minutes
                .get_or_insert(MODERATION_TIMEOUT_MINUTES);
        }
        FeatureSettings::Brain(settings) => {
            settings
                .daily_limit_per_user
                .get_or_insert(BRAIN_DAILY_DEFAULT_USER_LIMIT as i32);
        }
        FeatureSettings::VoiceLanes(settings) => {
            settings
                .empty_lane_grace_seconds
                .get_or_insert(EMPTY_LANE_GRACE_SECONDS);
        }
        FeatureSettings::ActivityStats(settings) => {
            settings.min_users.get_or_insert(ACTIVITY_MIN_USERS);
        }
        _ => {}
    }
    stored
}

fn typed(feature: FeatureKey, values: Map<String, Value>) -> Result<FeatureSettings, StoreError> {
    FeatureSettings::from_json(feature, Value::Object(values))
        .map_err(|error| StoreError::Database(sqlx::Error::Decode(Box::new(error))))
}

async fn read_values(
    conn: &mut PgConnection,
    guild_id: i64,
    feature: FeatureKey,
) -> Result<Map<String, Value>, StoreError> {
    let mut values = Map::new();
    if let Some(table) = features::table(feature) {
        let row: Option<Value> = sqlx::query_scalar(table.select)
            .bind(guild_id)
            .fetch_optional(&mut *conn)
            .await?;
        if let Some(Value::Object(row)) = row {
            values = row;
        }
    }
    if let Some(list) = shape::list(feature) {
        let rows: Vec<Value> = sqlx::query_scalar(list.select)
            .bind(guild_id)
            .fetch_all(&mut *conn)
            .await?;
        values.insert(list.field.to_owned(), Value::Array(rows));
    }
    Ok(values)
}

pub(crate) fn as_map(settings: &FeatureSettings) -> Result<Map<String, Value>, StoreError> {
    match serde_json::to_value(settings) {
        Ok(Value::Object(values)) => Ok(values),
        Ok(Value::Null) => Ok(Map::new()),
        _ => Err(StoreError::invalid("settings")),
    }
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::Object(fields) => fields.values().any(contains_nul),
        _ => false,
    }
}

fn apply(
    feature: FeatureKey,
    current: &Map<String, Value>,
    fields: Map<String, Value>,
) -> Result<Map<String, Value>, StoreError> {
    let mut merged = current.clone();
    for (name, mut value) in fields {
        if !current.contains_key(&name) || contains_nul(&value) {
            return Err(StoreError::invalid(name));
        }
        if let Some(list) = shape::list(feature).filter(|list| list.field == name) {
            assign_lane_kind(list, &mut value)?;
        }
        merged.insert(name.clone(), value);
        if FeatureSettings::from_json(feature, Value::Object(merged.clone())).is_err() {
            return Err(StoreError::invalid(name));
        }
    }
    Ok(merged)
}

pub(crate) fn assign_lane_kind(list: &List, value: &mut Value) -> Result<(), StoreError> {
    if list.field != "staging" {
        return Ok(());
    }
    let rows = value
        .as_array_mut()
        .ok_or_else(|| StoreError::invalid(list.field))?;
    for row in rows {
        let row = row
            .as_object_mut()
            .ok_or_else(|| StoreError::invalid(list.field))?;
        let given = row.get("lane_kind").and_then(Value::as_str).unwrap_or("");
        let kind = match list.lane_kind {
            Some(fixed) if given.is_empty() || given == fixed => fixed,
            None if !matches!(
                given,
                "" | crate::rows::BEGINNER_LANE_KIND | crate::rows::DUO_LANE_KIND
            ) =>
            {
                continue
            }
            _ => return Err(StoreError::invalid(list.field)),
        };
        row.insert("lane_kind".to_owned(), Value::from(kind));
    }
    Ok(())
}

fn known_entry_ids(
    current: &Map<String, Value>,
    next: &Map<String, Value>,
) -> Result<(), StoreError> {
    let ids = |values: &Map<String, Value>| -> Vec<i64> {
        values
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.get("entry_id").and_then(Value::as_i64))
            .collect()
    };
    let existing: HashSet<i64> = ids(current).into_iter().collect();
    let mut seen = HashSet::new();
    if ids(next)
        .into_iter()
        .all(|id| existing.contains(&id) && seen.insert(id))
    {
        Ok(())
    } else {
        Err(StoreError::invalid("entries"))
    }
}

async fn write_values(
    conn: &mut PgConnection,
    guild_id: i64,
    feature: FeatureKey,
    next: &Map<String, Value>,
    changes: &[Change],
) -> Result<(), StoreError> {
    let list = shape::list(feature);
    let is_list = |change: &Change| list.is_some_and(|list| list.field == change.setting);
    if let Some(table) = features::table(feature) {
        if changes.iter().any(|change| !is_list(change)) {
            let mut row = next.clone();
            if let Some(list) = list {
                row.remove(list.field);
            }
            sqlx::query(table.write)
                .bind(guild_id)
                .bind(Value::Object(row))
                .execute(&mut *conn)
                .await
                .map_err(|error| invalid_field(error, feature.as_str()))?;
        }
    }
    if let Some(list) = list {
        if changes.iter().any(is_list) {
            sqlx::query(list.delete)
                .bind(guild_id)
                .execute(&mut *conn)
                .await?;
            let rows = next
                .get(list.field)
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            sqlx::query(list.insert)
                .bind(guild_id)
                .bind(rows)
                .execute(&mut *conn)
                .await
                .map_err(|error| invalid_list(error, list.field))?;
        }
    }
    Ok(())
}

fn difference(current: &Map<String, Value>, next: &Map<String, Value>) -> Vec<Change> {
    next.iter()
        .filter(|(name, value)| current.get(*name) != Some(*value))
        .map(|(name, value)| Change {
            setting: name.clone(),
            old: current.get(name).cloned().unwrap_or(Value::Null),
            new: value.clone(),
        })
        .collect()
}

async fn start_recording(conn: &mut PgConnection, guild_id: i64) -> Result<(), StoreError> {
    sqlx::query(
        "INSERT INTO guild_config.activity_stats (guild_id, recording_started_at) \
         VALUES ($1, now()) \
         ON CONFLICT (guild_id) DO UPDATE SET recording_started_at = EXCLUDED.recording_started_at",
    )
    .bind(guild_id)
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn update(
    pool: &PgPool,
    guild_id: i64,
    feature: FeatureKey,
    expected_revision: i64,
    patch: Patch,
    editor: Editor,
) -> Result<Stored, StoreError> {
    write(
        pool,
        guild_id,
        feature,
        Some(expected_revision),
        patch,
        editor,
    )
    .await
}

pub(crate) async fn create(
    pool: &PgPool,
    guild_id: i64,
    feature: FeatureKey,
    patch: Patch,
    editor: Editor,
) -> Result<Stored, StoreError> {
    write(pool, guild_id, feature, None, patch, editor).await
}

async fn write(
    pool: &PgPool,
    guild_id: i64,
    feature: FeatureKey,
    expected_revision: Option<i64>,
    patch: Patch,
    editor: Editor,
) -> Result<Stored, StoreError> {
    require_feature_row(feature)?;
    let mut tx = pool.begin().await?;
    let editor = Editor {
        actor_id: person::storable(&mut tx, editor.actor_id).await?,
        ..editor
    };
    require_install(&mut tx, guild_id).await?;
    let mut created = false;
    if expected_revision.is_none() {
        let inserted = sqlx::query(
            "INSERT INTO guild_config.feature (guild_id, feature, enabled) VALUES ($1, $2, false) \
             ON CONFLICT (guild_id, feature) DO NOTHING",
        )
        .bind(guild_id)
        .bind(feature.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|error| invalid_field(error, "feature"))?;
        created = inserted.rows_affected() > 0;
    }
    let row: Option<(bool, i64)> = sqlx::query_as(
        "SELECT enabled, revision FROM guild_config.feature \
         WHERE guild_id = $1 AND feature = $2 FOR UPDATE",
    )
    .bind(guild_id)
    .bind(feature.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let (was_enabled, current_revision) = row.ok_or(StoreError::NotFound)?;
    if expected_revision.is_some_and(|expected| expected != current_revision) {
        tracing::info!(
            guild_id,
            feature = feature.as_str(),
            "guild_settings_conflict"
        );
        return Err(StoreError::Conflict {
            current: current_revision,
        });
    }
    let current = as_map(&typed(
        feature,
        read_values(&mut tx, guild_id, feature).await?,
    )?)?;
    let settings = FeatureSettings::from_json(
        feature,
        Value::Object(apply(feature, &current, patch.fields)?),
    )
    .map_err(|_| StoreError::invalid("fields"))?;
    let next = as_map(&settings)?;
    let mut changes = difference(&current, &next);
    if feature == FeatureKey::Faq {
        known_entry_ids(&current, &next)?;
    }
    write_values(&mut tx, guild_id, feature, &next, &changes).await?;
    let enabled = patch.enabled.unwrap_or(was_enabled);
    if feature == FeatureKey::ActivityStats && enabled && !was_enabled {
        start_recording(&mut tx, guild_id).await?;
    }
    if created || enabled != was_enabled {
        changes.push(Change {
            setting: "enabled".to_owned(),
            old: Value::Bool(was_enabled),
            new: Value::Bool(enabled),
        });
    }
    let revision: i64 = sqlx::query_scalar(
        "UPDATE guild_config.feature \
         SET enabled = $3, revision = revision + 1, updated_by = $4, updated_at = now() \
         WHERE guild_id = $1 AND feature = $2 RETURNING revision",
    )
    .bind(guild_id)
    .bind(feature.as_str())
    .bind(enabled)
    .bind(editor.actor_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| invalid_field(error, "feature"))?;
    change_log::record(
        &mut tx,
        guild_id,
        Some(feature.as_str()),
        &changes,
        editor,
        revision,
    )
    .await?;
    Notice {
        guild_id: Some(guild_id),
        feature: Some(feature),
        revision: Some(revision),
    }
    .send(&mut tx)
    .await?;
    let settings = typed(feature, read_values(&mut tx, guild_id, feature).await?)?;
    tx.commit().await?;
    tracing::info!(
        guild_id,
        feature = feature.as_str(),
        revision,
        source = editor.source.as_str(),
        "guild_settings_changed"
    );
    Ok(Stored {
        feature,
        enabled,
        revision,
        settings,
    })
}
