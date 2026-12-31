use std::collections::hash_map::Entry;

use serde_json::Value;

use crate::home_catalog::Catalog;
use crate::home_legacy::{is_row_list, OldWay};
use crate::home_state::{scope, Scopes};
use crate::redact::redact;
use crate::StoreError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Equal,
    Different,
    Missing,
}

impl Outcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "equal",
            Self::Different => "different",
            Self::Missing => "missing",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub setting: String,
    pub result: Outcome,
    pub legacy_value: Option<String>,
    pub stored_value: Option<String>,
}

#[derive(Debug)]
pub struct CompareReport {
    pub run_id: i64,
    pub items: Vec<Item>,
}

impl CompareReport {
    pub fn count(&self, result: Outcome) -> usize {
        self.items
            .iter()
            .filter(|item| item.result == result)
            .count()
    }

    pub fn compared(&self) -> usize {
        self.count(Outcome::Equal) + self.count(Outcome::Different)
    }
}

pub async fn compare(
    catalog: &Catalog,
    old: &OldWay<'_>,
    build_commit: &str,
) -> Result<CompareReport, StoreError> {
    if build_commit.trim().is_empty() {
        return Err(StoreError::invalid("build_commit"));
    }
    let mut scopes = Scopes::new();
    let mut items = Vec::new();
    for (entry, target) in catalog.settings() {
        if let Entry::Vacant(vacant) = scopes.entry(target.feature) {
            vacant.insert(scope(old.pool, old.guild_id, target.feature).await?);
        }
        let loaded = scopes.get(&target.feature);
        let stored = loaded.and_then(|s| s.value(target)).transpose()?;
        let effective = loaded.and_then(|s| s.effective(target)).transpose()?;
        let legacy = old.value(entry, target).await?;
        let result = match (&legacy, &stored) {
            (Some(legacy), Some(stored))
                if legacy == stored && Some(legacy) == effective.as_ref() =>
            {
                Outcome::Equal
            }
            (None, _) | (_, None) => Outcome::Missing,
            (Some(legacy), Some(Value::Null)) if !legacy.is_null() => Outcome::Missing,
            (Some(_), Some(Value::Array(rows))) if rows.is_empty() && is_row_list(target) => {
                Outcome::Missing
            }
            _ => Outcome::Different,
        };
        let shown = |value: &Value| redact(&target.field, value).to_string();
        items.push(Item {
            setting: entry.setting.clone(),
            result,
            legacy_value: legacy.as_ref().map(shown),
            stored_value: stored.as_ref().map(shown),
        });
    }
    save(catalog, old, build_commit, items).await
}

async fn save(
    catalog: &Catalog,
    old: &OldWay<'_>,
    build_commit: &str,
    items: Vec<Item>,
) -> Result<CompareReport, StoreError> {
    let mut report = CompareReport { run_id: 0, items };
    let count = |value: usize| i32::try_from(value).map_err(|_| StoreError::invalid("catalog"));
    let mut tx = old.pool.begin().await?;
    report.run_id = sqlx::query_scalar(
        "INSERT INTO guild_config.home_compare_runs \
         (build_commit, catalog_sha256, compared, equal, different, missing) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(build_commit)
    .bind(&catalog.sha256)
    .bind(count(report.compared())?)
    .bind(count(report.count(Outcome::Equal))?)
    .bind(count(report.count(Outcome::Different))?)
    .bind(count(report.count(Outcome::Missing))?)
    .fetch_one(&mut *tx)
    .await?;
    for item in &report.items {
        sqlx::query(
            "INSERT INTO guild_config.home_compare_items \
             (run_id, setting, result, legacy_value, stored_value) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(report.run_id)
        .bind(&item.setting)
        .bind(item.result.as_str())
        .bind(&item.legacy_value)
        .bind(&item.stored_value)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(report)
}
