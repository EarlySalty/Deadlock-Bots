use std::collections::BTreeSet;
use std::str::FromStr;

use dl_central_db::{test_pool, TestDb};
use dl_core::feature_key::FeatureKey;
use dl_guild_settings::basics::{self, BasicsPatch};
use dl_guild_settings::features::FeatureSettings;
use dl_guild_settings::installs::InstallService;
use dl_guild_settings::multi_server::{self, Change, OwnerSource, Stoppable};
use dl_guild_settings::store::{self, Editor, Patch, Source, Stored};
use dl_guild_settings::StoreError;
use serde_json::{json, Value};

const GUILD: i64 = 111;
const EDITOR: Editor = Editor {
    actor_id: Some(7),
    source: Source::Dashboard,
};

async fn server() -> TestDb {
    let db = test_pool().await.expect("test database");
    InstallService::new(db.clone())
        .observe_present(GUILD, Some(1))
        .await
        .expect("install");
    db
}

fn patch(fields: Value) -> Patch {
    Patch {
        enabled: None,
        fields: fields.as_object().cloned().unwrap_or_default(),
    }
}

async fn save(db: &TestDb, feature: FeatureKey, fields: Value) -> Result<Stored, StoreError> {
    let revision = store::load(db, GUILD, feature)
        .await?
        .ok_or(StoreError::NotFound)?
        .revision;
    store::update(db, GUILD, feature, revision, patch(fields), EDITOR).await
}

fn values(stored: &Stored) -> serde_json::Map<String, Value> {
    serde_json::to_value(&stored.settings)
        .expect("serialize")
        .as_object()
        .cloned()
        .unwrap_or_default()
}

async fn log_rows(db: &TestDb) -> Vec<(Option<String>, Option<Value>, Option<Value>)> {
    sqlx::query_as(
        "SELECT setting, old_value, new_value FROM guild_config.change_log \
         WHERE guild_id = $1 ORDER BY id",
    )
    .bind(GUILD)
    .fetch_all(&**db)
    .await
    .expect("change log")
}

#[tokio::test]
async fn second_writer_with_the_same_revision_loses_and_changes_nothing() {
    let db = server().await;
    let first = store::update(
        &db,
        GUILD,
        FeatureKey::Brain,
        0,
        patch(json!({"daily_limit_per_user": 10})),
        EDITOR,
    )
    .await
    .expect("first writer");
    assert_eq!(first.revision, 1);
    let second = store::update(
        &db,
        GUILD,
        FeatureKey::Brain,
        0,
        patch(json!({"daily_limit_per_user": 99})),
        EDITOR,
    )
    .await;
    assert!(matches!(second, Err(StoreError::Conflict { current: 1 })));
    let stored = store::load(&db, GUILD, FeatureKey::Brain)
        .await
        .expect("load")
        .expect("row");
    assert_eq!(values(&stored)["daily_limit_per_user"], json!(10));
    let log = log_rows(&db).await;
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].2, Some(json!(10)));
}

#[tokio::test]
async fn texts_are_logged_as_length_and_hash_only() {
    let db = server().await;
    save(&db, FeatureKey::Welcome, json!({"text": "Hallo Welt"}))
        .await
        .expect("welcome");
    save(
        &db,
        FeatureKey::Faq,
        json!({"entries": [{"language": "de", "question": "Geheime Frage", "answer": "Geheime Antwort"}]}),
    )
    .await
    .expect("faq");
    save(
        &db,
        FeatureKey::Moderation,
        json!({"invite_allowlist": ["geheimcode"]}),
    )
    .await
    .expect("allowlist");
    basics::update(
        &db,
        GUILD,
        0,
        &BasicsPatch {
            language: Some(Some("de".to_owned())),
            community_name: Some(Some("Geheimer Name".to_owned())),
            ..BasicsPatch::default()
        },
        EDITOR,
    )
    .await
    .expect("basics");
    let dump = format!("{:?}", log_rows(&db).await);
    for secret in ["Hallo Welt", "Geheime", "geheimcode"] {
        assert!(!dump.contains(secret), "{secret} is logged in full");
    }
    let log = log_rows(&db).await;
    let text = log
        .iter()
        .find(|row| row.0.as_deref() == Some("text"))
        .and_then(|row| row.2.clone())
        .expect("text row");
    assert_eq!(text["length"], json!(10));
    assert_eq!(text["sha256"].as_str().map(str::len), Some(64));
    assert!(dump.contains("\"de\""));
}

#[tokio::test]
async fn every_table_column_has_a_field_and_every_list_keeps_null_apart_from_empty() {
    let db = server().await;
    let mut arrays = BTreeSet::new();
    for feature in FeatureKey::ALL.iter().copied() {
        if !feature.has_feature_row() {
            continue;
        }
        let stored = store::load(&db, GUILD, feature)
            .await
            .expect("load")
            .expect("row");
        let fields = values(&stored);
        let columns: Vec<String> = sqlx::query_scalar(
            "SELECT column_name::text FROM information_schema.columns \
             WHERE table_schema = 'guild_config' AND table_name = $1 AND column_name <> 'guild_id'",
        )
        .bind(feature.as_str())
        .fetch_all(&*db)
        .await
        .expect("columns");
        for column in &columns {
            if feature == FeatureKey::ActivityStats && column == "recording_started_at" {
                continue;
            }
            assert!(fields.contains_key(column), "{feature} misses {column}");
        }
        for name in fields.keys() {
            if ["staging", "rules", "forum_tags", "entries", "roles"].contains(&name.as_str()) {
                continue;
            }
            assert!(columns.contains(name), "{feature} has no column {name}");
            let Ok(saved) = save(&db, feature, json!({ name: [] })).await else {
                continue;
            };
            assert_eq!(values(&saved)[name], json!([]), "{feature} {name}");
            let saved = save(&db, feature, json!({ name: null }))
                .await
                .expect("null");
            assert_eq!(values(&saved)[name], Value::Null, "{feature} {name}");
            let saved = save(&db, feature, json!({ name: [] }))
                .await
                .expect("empty again");
            assert_eq!(values(&saved)[name], json!([]), "{feature} {name}");
            arrays.insert((feature.as_str().to_owned(), name.clone()));
        }
    }
    let expected: Vec<(String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text FROM information_schema.columns \
         WHERE table_schema = 'guild_config' AND data_type = 'ARRAY' AND table_name <> 'multi_server'",
    )
    .fetch_all(&*db)
    .await
    .expect("array columns");
    assert_eq!(arrays, expected.into_iter().collect::<BTreeSet<_>>());
    sqlx::query(
        "UPDATE guild_config.activity_stats SET recording_started_at = '2026-01-02 03:04:05+00' \
         WHERE guild_id = $1",
    )
    .bind(GUILD)
    .execute(&*db)
    .await
    .expect("set start");
    save(&db, FeatureKey::ActivityStats, json!({"min_users": 3}))
        .await
        .expect("normal save");
    let unchanged: bool = sqlx::query_scalar(
        "SELECT recording_started_at = '2026-01-02 03:04:05+00' \
         FROM guild_config.activity_stats WHERE guild_id = $1",
    )
    .bind(GUILD)
    .fetch_one(&*db)
    .await
    .expect("start");
    assert!(unchanged);
}

#[tokio::test]
async fn basics_keep_null_apart_from_empty_and_validate_the_time_zone() {
    let db = server().await;
    let empty = BasicsPatch {
        mod_role_ids: Some(Some(Vec::new())),
        ..BasicsPatch::default()
    };
    let saved = basics::update(&db, GUILD, 0, &empty, EDITOR)
        .await
        .expect("empty");
    assert_eq!(saved.mod_role_ids, Some(Vec::new()));
    assert_eq!(saved.effective_time_zone(), "UTC");
    let cleared = BasicsPatch {
        mod_role_ids: Some(None),
        ..BasicsPatch::default()
    };
    let saved = basics::update(&db, GUILD, saved.revision, &cleared, EDITOR)
        .await
        .expect("cleared");
    assert_eq!(saved.mod_role_ids, None);
    let wrong = BasicsPatch {
        time_zone: Some(Some("Mars/Olympus".to_owned())),
        ..BasicsPatch::default()
    };
    let result = basics::update(&db, GUILD, saved.revision, &wrong, EDITOR).await;
    assert!(matches!(result, Err(StoreError::Invalid { field }) if field == "time_zone"));
    let stale = basics::update(&db, GUILD, 0, &empty, EDITOR).await;
    assert!(matches!(stale, Err(StoreError::Conflict { .. })));
}

#[tokio::test]
async fn invalid_input_names_the_field_and_changes_nothing() {
    let db = server().await;
    for (feature, fields, field) in [
        (FeatureKey::Brain, json!({"unknown": 1}), "unknown"),
        (
            FeatureKey::DmMentors,
            json!({"channel_id": 1}),
            "channel_id",
        ),
        (
            FeatureKey::Moderation,
            json!({"timeout_minutes": "x"}),
            "timeout_minutes",
        ),
        (
            FeatureKey::Moderation,
            json!({"timeout_minutes": -1}),
            "timeout_minutes",
        ),
        (FeatureKey::Welcome, json!({"channel_id": 0}), "channel_id"),
        (FeatureKey::Welcome, json!({"text": "a\u{0}b"}), "text"),
        (
            FeatureKey::Lfg,
            json!({"forum_tags": [{"purpose": "nope", "tag_id": 1}]}),
            "forum_tags",
        ),
        (
            FeatureKey::Faq,
            json!({"entries": [{"entry_id": 424242, "language": "de", "question": "q", "answer": "a"}]}),
            "entries",
        ),
    ] {
        let result = save(&db, feature, fields).await;
        assert!(
            matches!(&result, Err(StoreError::Invalid { field: got }) if got == field),
            "{feature} {field}: {result:?}"
        );
    }
    let orphan = basics::update(&db, 999, 0, &BasicsPatch::default(), EDITOR).await;
    assert!(matches!(orphan, Err(StoreError::NotFound)));
    assert!(basics::load(&db, 999).await.expect("load").is_none());
    assert!(log_rows(&db).await.is_empty());
    let missing = store::update(&db, 999, FeatureKey::Brain, 0, Patch::default(), EDITOR).await;
    assert!(matches!(missing, Err(StoreError::NotFound)));
    assert!(store::load(&db, 999, FeatureKey::Brain)
        .await
        .expect("load")
        .is_none());
}

#[tokio::test]
async fn row_lists_are_replaced_per_feature() {
    let db = server().await;
    let lanes = save(
        &db,
        FeatureKey::VoiceLanes,
        json!({"staging": [{"channel_id": 1, "lane_kind": "casual", "position": 1}]}),
    )
    .await
    .expect("voice lanes");
    save(
        &db,
        FeatureKey::BeginnerLanes,
        json!({"staging": [{"channel_id": 2}]}),
    )
    .await
    .expect("beginner");
    save(
        &db,
        FeatureKey::DuoLanes,
        json!({"staging": [{"channel_id": 3}]}),
    )
    .await
    .expect("duo");
    let again = store::load(&db, GUILD, FeatureKey::VoiceLanes)
        .await
        .expect("load")
        .expect("row");
    assert_eq!(again.settings, lanes.settings);
    let taken = save(
        &db,
        FeatureKey::DuoLanes,
        json!({"staging": [{"channel_id": 2}]}),
    )
    .await;
    assert!(matches!(taken, Err(StoreError::Invalid { field }) if field == "staging"));
    let faq = save(
        &db,
        FeatureKey::Faq,
        json!({"entries": [{"language": "de", "question": "q", "answer": "a"}]}),
    )
    .await
    .expect("faq");
    let FeatureSettings::Faq(faq) = faq.settings else {
        panic!("faq settings");
    };
    let id = faq.entries[0].entry_id.expect("entry id");
    let changed = save(
        &db,
        FeatureKey::Faq,
        json!({"entries": [{"entry_id": id, "language": "en", "question": "q2", "answer": "a2"}]}),
    )
    .await
    .expect("faq update");
    assert_eq!(values(&changed)["entries"][0]["entry_id"], json!(id));
    let roles = save(
        &db,
        FeatureKey::RankRoles,
        json!({"roles": [{"rank_value": 1, "subrank": 2, "role_id": 3}]}),
    )
    .await
    .expect("rank roles");
    assert_eq!(values(&roles)["roles"][0]["role_id"], json!(3));
    let rules = save(
        &db,
        FeatureKey::Moderation,
        json!({"rules": [{"violation": "spam", "action": "timeout"}]}),
    )
    .await
    .expect("rules");
    assert_eq!(values(&rules)["rules"][0]["violation"], json!("spam"));
}

#[tokio::test]
async fn switches_and_product_defaults() {
    let db = server().await;
    for feature in [FeatureKey::ClipStudio, FeatureKey::PatchNotes] {
        assert_eq!(
            store::switch(&db, GUILD, feature).await.expect("switch"),
            None
        );
        assert!(store::load(&db, GUILD, feature).await.is_err());
    }
    for feature in FeatureKey::ALL
        .iter()
        .copied()
        .filter(|f| f.has_feature_row())
    {
        let switch = store::switch(&db, GUILD, feature)
            .await
            .expect("switch")
            .expect("row");
        assert_eq!(switch.enabled, feature.enabled_after_setup(), "{feature}");
    }
    let on = store::update(
        &db,
        GUILD,
        FeatureKey::Tickets,
        0,
        Patch {
            enabled: Some(true),
            ..Patch::default()
        },
        EDITOR,
    )
    .await
    .expect("enable");
    assert!(on.enabled);
    assert_eq!(log_rows(&db).await[0].0.as_deref(), Some("enabled"));
    let brain = store::load(&db, GUILD, FeatureKey::Brain)
        .await
        .expect("load")
        .expect("row");
    assert_eq!(values(&brain)["daily_limit_per_user"], Value::Null);
    assert_eq!(
        values(&store::effective(brain))["daily_limit_per_user"],
        json!(500)
    );
}

#[tokio::test]
async fn feature_keys_match_the_database_constraint() {
    let db = test_pool().await.expect("test database");
    let definition: String = sqlx::query_scalar(
        "SELECT pg_get_constraintdef(oid) FROM pg_constraint WHERE conname = 'feature_key_known'",
    )
    .fetch_one(&*db)
    .await
    .expect("constraint");
    let stored: BTreeSet<&str> = definition.split('\'').skip(1).step_by(2).collect();
    let known: BTreeSet<&str> = FeatureKey::ALL
        .iter()
        .map(|feature| feature.as_str())
        .collect();
    assert_eq!(stored, known);
    assert!(FeatureKey::from_str("clip_studio").is_ok());
}

#[tokio::test]
async fn ids_above_the_float_range_survive_every_json_path() {
    const BIG: i64 = 1_400_000_000_000_000_001;
    let db = server().await;
    let welcome = save(&db, FeatureKey::Welcome, json!({"channel_id": BIG}))
        .await
        .expect("single");
    assert_eq!(values(&welcome)["channel_id"], json!(BIG));
    let tickets = save(&db, FeatureKey::Tickets, json!({"team_role_ids": [BIG]}))
        .await
        .expect("array");
    assert_eq!(values(&tickets)["team_role_ids"], json!([BIG]));
    let roles = save(
        &db,
        FeatureKey::RankRoles,
        json!({"roles": [{"rank_value": 1, "subrank": 1, "role_id": BIG}]}),
    )
    .await
    .expect("list");
    assert_eq!(values(&roles)["roles"][0]["role_id"], json!(BIG));
}

async fn recording_start(db: &TestDb) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT recording_started_at::text FROM guild_config.activity_stats WHERE guild_id = $1",
    )
    .bind(GUILD)
    .fetch_optional(&**db)
    .await
    .expect("start")
    .flatten()
}

async fn switch_stats(db: &TestDb, enabled: Option<bool>, fields: Value) {
    let revision = store::load(db, GUILD, FeatureKey::ActivityStats)
        .await
        .expect("load")
        .expect("row")
        .revision;
    let patch = Patch {
        enabled,
        ..patch(fields)
    };
    store::update(
        db,
        GUILD,
        FeatureKey::ActivityStats,
        revision,
        patch,
        EDITOR,
    )
    .await
    .expect("save");
}

#[tokio::test]
async fn recording_starts_only_when_activity_stats_is_switched_on() {
    let db = server().await;
    switch_stats(&db, None, json!({"min_users": 3})).await;
    assert_eq!(recording_start(&db).await, None);
    switch_stats(&db, Some(true), json!({})).await;
    assert!(recording_start(&db).await.is_some());
    sqlx::query(
        "UPDATE guild_config.activity_stats SET recording_started_at = '2026-01-02 03:04:05+00' \
         WHERE guild_id = $1",
    )
    .bind(GUILD)
    .execute(&*db)
    .await
    .expect("set start");
    let before = recording_start(&db).await;
    switch_stats(&db, Some(true), json!({"min_users": 4})).await;
    switch_stats(&db, None, json!({"min_users": 5})).await;
    switch_stats(&db, Some(false), json!({})).await;
    assert_eq!(recording_start(&db).await, before);
    switch_stats(&db, Some(true), json!({})).await;
    assert_ne!(recording_start(&db).await, before);
}

type OwnerLogRow = (Option<i64>, String, Value, Value, Option<i64>, String);

#[tokio::test]
async fn multi_server_changes_are_logged_once_per_changed_value() {
    let db = test_pool().await.expect("test database");
    let change = Change {
        foreign_enabled: Some(true),
        stop: vec![Stoppable::Feature(FeatureKey::Brain)],
        ..Change::default()
    };
    let saved = multi_server::update(&db, 0, &change, Some(7), OwnerSource::OwnerOverview)
        .await
        .expect("update");
    multi_server::update(
        &db,
        saved.revision,
        &change,
        Some(7),
        OwnerSource::AdminTool,
    )
    .await
    .expect("nothing new");
    assert!(
        multi_server::update(&db, 0, &change, Some(7), OwnerSource::AdminTool)
            .await
            .is_err()
    );
    let rows: Vec<OwnerLogRow> = sqlx::query_as(
        "SELECT guild_id, setting, old_value, new_value, actor_id, source \
         FROM guild_config.owner_change_log ORDER BY id",
    )
    .fetch_all(&*db)
    .await
    .expect("owner log");
    let row = |setting: &str, old: Value, new: Value| {
        (
            None,
            setting.to_owned(),
            old,
            new,
            Some(7),
            "owner_overview".to_owned(),
        )
    };
    assert_eq!(
        rows,
        [
            row("foreign_enabled", json!(false), json!(true)),
            row("stopped_features", json!([]), json!(["brain"])),
        ]
    );
}

#[tokio::test]
async fn nothing_is_written_for_a_server_that_is_being_deleted() {
    let db = server().await;
    let service = InstallService::new(db.clone());
    service.observe_removed(GUILD).await.expect("removed");
    save(&db, FeatureKey::Tickets, json!({}))
        .await
        .expect("removed servers can still be edited");
    sqlx::query("UPDATE core.guild_installs SET status = 'deleting' WHERE guild_id = $1")
        .bind(GUILD)
        .execute(&*db)
        .await
        .expect("deleting");
    assert!(matches!(
        save(&db, FeatureKey::Tickets, json!({})).await,
        Err(StoreError::NotFound)
    ));
}
