use std::str::FromStr;

use dl_core::feature_key::FeatureKey;
use sha2::{Digest, Sha256};

pub const CATALOG: &str = include_str!("../home_catalog.tsv");

const SECRET_WORDS: [&str; 7] = [
    "token",
    "secret",
    "password",
    "api_key",
    "dsn",
    "webhook",
    "credential",
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CatalogError {
    #[error("home catalog line {0} is not valid")]
    Line(usize),
    #[error("home catalog names a secret field: {0}")]
    Secret(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Setting,
    HomeOnly,
    Product,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Legacy {
    Config(String),
    VoiceConfig(String),
    RankRoles,
    Code(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub feature: Option<FeatureKey>,
    pub field: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub setting: String,
    pub sources: Vec<Legacy>,
    pub class: Class,
    pub target: Option<Target>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub sha256: String,
}

impl Catalog {
    pub fn load() -> Result<Self, CatalogError> {
        Self::parse(CATALOG)
    }

    pub fn parse(text: &str) -> Result<Self, CatalogError> {
        let entries = text
            .lines()
            .enumerate()
            .skip(1)
            .map(|(index, line)| entry(line, index + 1))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            entries,
            sha256: hex::encode(Sha256::digest(text.as_bytes())),
        })
    }

    pub fn settings(&self) -> impl Iterator<Item = (&Entry, &Target)> {
        self.entries
            .iter()
            .filter(|entry| entry.class == Class::Setting)
            .filter_map(|entry| entry.target.as_ref().map(|target| (entry, target)))
    }

    pub fn code_settings(&self) -> impl Iterator<Item = &str> {
        self.settings()
            .filter(|(entry, _)| {
                entry
                    .sources
                    .iter()
                    .any(|source| matches!(source, Legacy::Code(_)))
            })
            .map(|(entry, _)| entry.setting.as_str())
    }
}

fn entry(line: &str, number: usize) -> Result<Entry, CatalogError> {
    let invalid = || CatalogError::Line(number);
    let columns: Vec<&str> = line.split('\t').collect();
    let [setting, sources, class, target] = columns[..] else {
        return Err(invalid());
    };
    let sources = sources
        .split('|')
        .map(|source| legacy(source).ok_or_else(invalid))
        .collect::<Result<Vec<_>, _>>()?;
    for source in &sources {
        if let Legacy::Config(path) | Legacy::VoiceConfig(path) = source {
            if SECRET_WORDS.iter().any(|word| path.contains(word)) {
                return Err(CatalogError::Secret(path.clone()));
            }
        }
    }
    let class = match class {
        "setting" => Class::Setting,
        "home_only" => Class::HomeOnly,
        "product" => Class::Product,
        _ => return Err(invalid()),
    };
    let target = match (class, target) {
        (Class::Setting, target) => Some(parse_target(target).ok_or_else(invalid)?),
        (_, "-") => None,
        _ => return Err(invalid()),
    };
    Ok(Entry {
        setting: setting.to_owned(),
        sources,
        class,
        target,
    })
}

fn legacy(source: &str) -> Option<Legacy> {
    if source == "code" {
        return Some(Legacy::Code(None));
    }
    if source == "table:voice.deadlock_subrank_roles" {
        return Some(Legacy::RankRoles);
    }
    if let Some(places) = source.strip_prefix("code:") {
        return Some(Legacy::Code(Some(places.to_owned())));
    }
    if let Some(path) = source.strip_prefix("config:") {
        return Some(Legacy::Config(path.to_owned()));
    }
    source
        .strip_prefix("kv:voice_cfg#")
        .map(|field| Legacy::VoiceConfig(field.to_owned()))
}

fn parse_target(target: &str) -> Option<Target> {
    let (scope, field) = target.split_once('.')?;
    let feature = match scope {
        "basics" => None,
        key => Some(FeatureKey::from_str(key).ok()?),
    };
    Some(Target {
        feature,
        field: field.to_owned(),
    })
}
