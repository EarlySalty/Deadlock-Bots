use std::collections::BTreeMap;

use dl_core::feature_key::FeatureKey;
use serde_json::{Map, Value};

use crate::basics::{self, BasicsPatch};
use crate::home_catalog::{Catalog, Entry, Target};
use crate::home_legacy::{is_row_list, normalize, OldWay, ENABLED};
use crate::home_state::{scope, Scope};
use crate::store::{self, Editor, Patch, Source};
use crate::StoreError;

const EDITOR: Editor = Editor {
    actor_id: None,
    source: Source::HomeSeed,
};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SeedReport {
    pub changed: usize,
    pub unresolved: Vec<String>,
}

pub async fn seed(
    catalog: &Catalog,
    old: &OldWay<'_>,
    refresh_unedited: bool,
) -> Result<SeedReport, StoreError> {
    let mut report = SeedReport::default();
    let mut scopes: BTreeMap<Option<&str>, Vec<(&Entry, &Target)>> = BTreeMap::new();
    for (entry, target) in catalog.settings() {
        let key = target.feature.map(FeatureKey::as_str);
        scopes.entry(key).or_default().push((entry, target));
    }
    for entries in scopes.into_values() {
        let feature = entries.first().and_then(|(_, target)| target.feature);
        let mut wanted = Vec::new();
        for (entry, target) in entries {
            match old.value(entry, target).await? {
                Some(value) => wanted.push((target, value)),
                None => report.unresolved.push(entry.setting.clone()),
            }
        }
        write(old, feature, wanted, refresh_unedited, &mut report).await?;
    }
    Ok(report)
}

async fn write(
    old: &OldWay<'_>,
    feature: Option<FeatureKey>,
    wanted: Vec<(&Target, Value)>,
    refresh_unedited: bool,
    report: &mut SeedReport,
) -> Result<(), StoreError> {
    let current = scope(old.pool, old.guild_id, feature).await?;
    let mut fields = Map::new();
    for (target, value) in wanted {
        if writable(old, &current, target, &value, refresh_unedited).await? {
            fields.insert(target.field.clone(), value);
        }
    }
    let changed = fields.len();
    if changed == 0 {
        return Ok(());
    }
    match feature {
        Some(feature) => {
            let enabled = fields.remove(ENABLED).and_then(|value| value.as_bool());
            let patch = Patch { enabled, fields };
            match current.revision {
                Some(revision) => {
                    store::update(old.pool, old.guild_id, feature, revision, patch, EDITOR).await?;
                }
                None if patch.enabled.is_some() => {
                    store::create(old.pool, old.guild_id, feature, patch, EDITOR).await?;
                }
                None => {
                    let skipped = patch.fields.keys();
                    report
                        .unresolved
                        .extend(skipped.map(|field| format!("{}.{field}", feature.as_str())));
                    return Ok(());
                }
            }
        }
        None => {
            let patch = basics_patch(fields)?;
            let revision = current.revision.unwrap_or(0);
            basics::update(old.pool, old.guild_id, revision, &patch, EDITOR).await?;
        }
    }
    report.changed += changed;
    Ok(())
}

async fn writable(
    old: &OldWay<'_>,
    current: &Scope,
    target: &Target,
    value: &Value,
    refresh_unedited: bool,
) -> Result<bool, StoreError> {
    let stored = match current.value(target) {
        Some(stored) => stored?,
        None => normalize(target, Value::Null)?,
    };
    if stored == *value {
        return Ok(false);
    }
    let unset = match &stored {
        Value::Null => true,
        Value::Array(items) => items.is_empty() && is_row_list(target),
        _ => target.field == ENABLED,
    };
    let last: Option<String> = sqlx::query_scalar(
        "SELECT source FROM guild_config.change_log \
         WHERE guild_id = $1 AND feature IS NOT DISTINCT FROM $2 AND setting = $3 \
         ORDER BY id DESC LIMIT 1",
    )
    .bind(old.guild_id)
    .bind(target.feature.map(FeatureKey::as_str))
    .bind(&target.field)
    .fetch_optional(old.pool)
    .await?;
    Ok(match last {
        None => unset,
        Some(source) => refresh_unedited && source == Source::HomeSeed.as_str(),
    })
}

fn basics_patch(fields: Map<String, Value>) -> Result<BasicsPatch, StoreError> {
    let mut patch = BasicsPatch::default();
    for (name, value) in fields {
        if name != "mod_role_ids" {
            return Err(StoreError::invalid(name));
        }
        patch.mod_role_ids =
            Some(serde_json::from_value(value).map_err(|_| StoreError::invalid("mod_role_ids"))?);
    }
    Ok(patch)
}
