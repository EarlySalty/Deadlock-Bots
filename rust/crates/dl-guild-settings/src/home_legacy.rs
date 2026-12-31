use dl_core::bot_config::BotConfig;
use dl_core::feature_key::FeatureKey;
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::features::FeatureSettings;
use crate::home_catalog::{Entry, Legacy, Target};
use crate::store::assign_lane_kind;
use crate::{shape, StoreError};

pub const ENABLED: &str = "enabled";
const INVITE_ALLOWLIST: &str = "moderation.invite_allowlist";
const SCAN_CHANNELS: &str = "moderation.scan_channel_ids";

pub trait LegacySource: Sync {
    fn value(&self, setting: &str) -> Option<Value>;
}

pub struct NoConstants;

impl LegacySource for NoConstants {
    fn value(&self, _setting: &str) -> Option<Value> {
        None
    }
}

pub struct OldWay<'a> {
    pub pool: &'a PgPool,
    pub guild_id: i64,
    config: Value,
    constants: &'a dyn LegacySource,
}

pub async fn home_guild_id(pool: &PgPool) -> Result<i64, StoreError> {
    Ok(sqlx::query_scalar("SELECT core.home_guild_id()")
        .fetch_one(pool)
        .await?)
}

impl<'a> OldWay<'a> {
    pub async fn new(
        pool: &'a PgPool,
        config: &BotConfig,
        constants: &'a dyn LegacySource,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            pool,
            guild_id: home_guild_id(pool).await?,
            config: serde_json::to_value(config).map_err(|_| StoreError::invalid("config"))?,
            constants,
        })
    }

    pub async fn value(&self, entry: &Entry, target: &Target) -> Result<Option<Value>, StoreError> {
        for source in &entry.sources {
            let found = match source {
                Legacy::Config(path) if entry.setting == INVITE_ALLOWLIST => {
                    return plain_invite_codes(self.configured(path))
                        .map(|codes| normalize(target, codes))
                        .transpose();
                }
                Legacy::Config(path) => self
                    .configured(path)
                    .filter(|value| entry.setting != SCAN_CHANNELS || !is_empty_list(value))
                    .cloned(),
                Legacy::VoiceConfig(field) => self.voice_config(field).await?,
                Legacy::RankRoles => self.rank_roles().await?,
                Legacy::Code(_) => {
                    return match self.constants.value(&entry.setting) {
                        Some(value) => normalize(target, value).map(Some),
                        None => Ok(None),
                    };
                }
            };
            if let Some(value) = found.filter(|value| !value.is_null()) {
                return normalize(target, value).map(Some);
            }
        }
        normalize(target, Value::Null).map(Some)
    }

    fn configured(&self, path: &str) -> Option<&Value> {
        path.split('.')
            .try_fold(&self.config, |value, key| value.get(key))
    }

    async fn voice_config(&self, field: &str) -> Result<Option<Value>, StoreError> {
        let raw: Option<String> =
            sqlx::query_scalar("SELECT v FROM bot.kv_store WHERE ns = 'voice_cfg' AND k = $1")
                .bind(self.guild_id.to_string())
                .fetch_optional(self.pool)
                .await?;
        raw.map_or(Ok(None), |raw| voice_config_field(&raw, field))
    }

    async fn rank_roles(&self) -> Result<Option<Value>, StoreError> {
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT to_jsonb(r) FROM (SELECT rank_value, subrank, role_id \
             FROM voice.deadlock_subrank_roles WHERE guild_id = $1 AND role_id > 0 ORDER BY rank_value, subrank) AS r",
        )
        .bind(self.guild_id)
        .fetch_all(self.pool)
        .await?;
        Ok((!rows.is_empty()).then_some(Value::Array(rows)))
    }
}

fn is_empty_list(value: &Value) -> bool {
    value.as_array().is_some_and(Vec::is_empty)
}

fn is_invite_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

fn plain_invite_codes(configured: Option<&Value>) -> Option<Value> {
    let mut codes: Vec<Value> = Vec::new();
    for entry in configured.and_then(Value::as_array).into_iter().flatten() {
        if !entry.as_str().is_some_and(is_invite_code) {
            return None;
        }
        if !codes.contains(entry) {
            codes.push(entry.clone());
        }
    }
    Some(Value::Array(codes))
}

fn voice_config_field(raw: &str, field: &str) -> Result<Option<Value>, StoreError> {
    let invalid = || StoreError::invalid(field);
    let data: Map<String, Value> = serde_json::from_str(raw).map_err(|_| invalid())?;
    let Some(value) = data.get(field) else {
        return Ok(None);
    };
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .map(|number| Some(Value::from(number)))
        .ok_or_else(invalid)
}

pub(crate) fn is_row_list(target: &Target) -> bool {
    target
        .feature
        .and_then(shape::list)
        .is_some_and(|list| list.field == target.field)
}

pub(crate) fn normalize(target: &Target, value: Value) -> Result<Value, StoreError> {
    let invalid = || StoreError::invalid(target.field.clone());
    if value.is_null() {
        return Ok(if is_row_list(target) {
            Value::Array(Vec::new())
        } else {
            Value::Null
        });
    }
    if target.field == ENABLED {
        return value.is_boolean().then_some(value).ok_or_else(invalid);
    }
    let value = if target.field.ends_with("_ids") && value.is_number() {
        Value::Array(vec![value])
    } else {
        value
    };
    match target.feature {
        None => Ok(canonical(target, value)),
        Some(feature) => typed(feature, target, value)
            .map(|value| canonical(target, value))
            .ok_or_else(invalid),
    }
}

fn typed(feature: FeatureKey, target: &Target, mut value: Value) -> Option<Value> {
    if let Some(list) = shape::list(feature).filter(|list| list.field == target.field) {
        assign_lane_kind(list, &mut value).ok()?;
    }
    let fields = Map::from_iter([(target.field.clone(), value)]);
    let settings = FeatureSettings::from_json(feature, Value::Object(fields)).ok()?;
    serde_json::to_value(settings)
        .ok()?
        .get(&target.field)
        .cloned()
}

fn canonical(target: &Target, value: Value) -> Value {
    let Value::Array(mut items) = value else {
        return value;
    };
    match target.field.as_str() {
        "staging" => items.sort_by_key(|row| {
            (
                row.get("position").and_then(Value::as_i64),
                row.get("channel_id").and_then(Value::as_i64),
            )
        }),
        "entries" => {
            for row in items.iter_mut().filter_map(Value::as_object_mut) {
                row.remove("entry_id");
            }
            items.sort_by_key(|row| row.get("position").and_then(Value::as_i64));
        }
        _ => items.sort_by_key(Value::to_string),
    }
    Value::Array(items)
}
