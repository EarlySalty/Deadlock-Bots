use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use dl_core::feature_key::FeatureKey;
use dl_guild_settings::home_catalog::{Catalog, CatalogError, Legacy};

#[path = "support/id_scan.rs"]
mod id_scan;

const SETTINGS_CATALOG: &str = include_str!("../../dl-core/src/settings_catalog.tsv");
const TAGS: [&str; 5] = ["channel", "role", "categor", "guild", "forum"];

fn catalog() -> Catalog {
    Catalog::load().expect("home catalog")
}

fn scanned() -> BTreeSet<String> {
    let rust = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    id_scan::scan_workspace(&rust)
        .into_iter()
        .map(|((file, item), count)| format!("{file}#{item}*{count}"))
        .collect()
}

#[test]
fn every_id_in_the_code_is_in_the_catalog() {
    let listed: BTreeSet<String> = catalog()
        .entries
        .iter()
        .flat_map(|entry| &entry.sources)
        .filter_map(|source| match source {
            Legacy::Code(Some(places)) => Some(places),
            _ => None,
        })
        .flat_map(|places| places.split('+').map(str::to_owned))
        .collect();
    let found = scanned();
    let unlisted: Vec<_> = found.difference(&listed).collect();
    let gone: Vec<_> = listed.difference(&found).collect();
    assert!(
        unlisted.is_empty() && gone.is_empty(),
        "add to home_catalog.tsv: {unlisted:#?}\nremove from home_catalog.tsv: {gone:#?}"
    );
}

#[test]
fn every_tagged_config_field_is_in_the_catalog() {
    let fields: BTreeSet<&str> = SETTINGS_CATALOG
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split('\t').next())
        .collect();
    let listed: BTreeSet<String> = catalog()
        .entries
        .iter()
        .flat_map(|entry| &entry.sources)
        .filter_map(|source| match source {
            Legacy::Config(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    let unlisted: Vec<_> = fields
        .iter()
        .filter(|path| TAGS.iter().any(|tag| path.contains(tag)) && !listed.contains(**path))
        .collect();
    let unknown: Vec<_> = listed
        .iter()
        .filter(|path| !fields.contains(path.as_str()))
        .collect();
    assert!(
        unlisted.is_empty() && unknown.is_empty(),
        "{unlisted:?} {unknown:?}"
    );
}

#[test]
fn every_switch_and_every_name_appears_once() {
    let catalog = catalog();
    let mut names = BTreeMap::new();
    for entry in &catalog.entries {
        *names.entry(entry.setting.as_str()).or_insert(0) += 1;
    }
    assert!(names.values().all(|count| *count == 1), "{names:?}");
    for feature in FeatureKey::ALL.iter().filter(|key| key.has_feature_row()) {
        let name = format!("{}.enabled", feature.as_str());
        assert!(names.contains_key(name.as_str()), "{name}");
    }
}

#[test]
fn a_secret_field_is_refused() {
    let text =
        "setting\tlegacy_source\tclass\ttarget\na\tconfig:runtime.ai.api_key\thome_only\t-\n";
    assert_eq!(
        Catalog::parse(text),
        Err(CatalogError::Secret("runtime.ai.api_key".to_owned()))
    );
}

#[test]
fn ids_are_found_plain_with_underscores_and_as_text() {
    let id = "1".repeat(18);
    let grouped = format!("{}_{}_{}", "1".repeat(6), "1".repeat(6), "1".repeat(6));
    let source = format!(
        "const PLAIN: u64 = {id};\n\
         const GROUPED: u64 = {grouped}_u64;\n\
         const TEXT: &str = \"<#{id}>\";\n\
         #[cfg(test)]\nmod tests {{ const HIDDEN: u64 = {id}; }}\n"
    );
    let found = id_scan::scan_source(&source).ids;
    assert_eq!(
        found.keys().map(String::as_str).collect::<Vec<_>>(),
        ["GROUPED", "PLAIN", "TEXT"]
    );
}
