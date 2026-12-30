use std::collections::HashMap;

use dl_core::feature_key::FeatureKey;
use serde_json::Value;
use sqlx::PgPool;

use crate::home_catalog::Target;
use crate::home_legacy::{normalize, ENABLED};
use crate::{basics, store, StoreError};

#[derive(Default)]
pub(crate) struct Scope {
    pub revision: Option<i64>,
    values: serde_json::Map<String, Value>,
    effective: serde_json::Map<String, Value>,
}

impl Scope {
    pub fn value(&self, target: &Target) -> Option<Result<Value, StoreError>> {
        self.pick(&self.values, target)
    }

    pub fn effective(&self, target: &Target) -> Option<Result<Value, StoreError>> {
        self.pick(&self.effective, target)
    }

    fn pick(
        &self,
        values: &serde_json::Map<String, Value>,
        target: &Target,
    ) -> Option<Result<Value, StoreError>> {
        self.revision?;
        let value = values.get(&target.field).cloned();
        Some(normalize(target, value.unwrap_or(Value::Null)))
    }
}

pub(crate) type Scopes = HashMap<Option<FeatureKey>, Scope>;

pub(crate) async fn scope(
    pool: &PgPool,
    guild_id: i64,
    feature: Option<FeatureKey>,
) -> Result<Scope, StoreError> {
    let Some(feature) = feature else {
        let Some(basics) = basics::load(pool, guild_id).await? else {
            return Ok(Scope::default());
        };
        let values = serde_json::Map::from_iter([(
            "mod_role_ids".to_owned(),
            Value::from(basics.mod_role_ids),
        )]);
        return Ok(Scope {
            revision: Some(basics.revision),
            effective: values.clone(),
            values,
        });
    };
    let Some(stored) = store::load(pool, guild_id, feature).await? else {
        return Ok(Scope::default());
    };
    let enabled = Value::Bool(stored.enabled);
    let revision = Some(stored.revision);
    let mut values = fields(&stored);
    let mut effective = fields(&store::effective(stored));
    values.insert(ENABLED.to_owned(), enabled.clone());
    effective.insert(ENABLED.to_owned(), enabled);
    Ok(Scope {
        revision,
        values,
        effective,
    })
}

fn fields(stored: &store::Stored) -> serde_json::Map<String, Value> {
    match serde_json::to_value(&stored.settings) {
        Ok(Value::Object(values)) => values,
        _ => serde_json::Map::new(),
    }
}
