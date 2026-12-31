use dl_central_db::{test_pool, TestDb};
use dl_core::bot_config::BotConfig;
use dl_core::runtime_config::BRAIN_DAILY_DEFAULT_USER_LIMIT;
use dl_guild_settings::home_catalog::Catalog;
use dl_guild_settings::home_compare::{compare, CompareReport, Outcome};
use dl_guild_settings::home_legacy::{home_guild_id, LegacySource, NoConstants, OldWay};
use dl_guild_settings::home_seed::seed;
use dl_guild_settings::StoreError;
use serde_json::{json, Value};

struct Constants;

impl LegacySource for Constants {
    fn value(&self, setting: &str) -> Option<Value> {
        let number = setting.bytes().map(i64::from).sum::<i64>() + 5_000;
        Some(match setting {
            "duo_lanes.staging" => json!([{ "channel_id": number }]),
            "moderation.timeout_minutes" => json!(1440),
            "voice_lanes.empty_lane_grace_seconds" => json!(300),
            "activity_stats.min_users" => json!(2),
            "brain.daily_limit_per_user" => json!(BRAIN_DAILY_DEFAULT_USER_LIMIT),
            _ if setting.ends_with(".enabled") => json!(true),
            _ if setting.ends_with("_ids") => json!([number]),
            _ if setting.ends_with("_channel_id") || setting.ends_with("role_id") => json!(number),
            _ => Value::Null,
        })
    }
}

fn config() -> BotConfig {
    parsed("")
}

fn parsed(tables: &str) -> BotConfig {
    BotConfig::parse(&format!("schema_version = 1\n{tables}")).expect("config")
}

async fn database() -> (TestDb, i64) {
    let db = test_pool().await.expect("test database");
    let home = home_guild_id(&db).await.expect("home");
    (db, home)
}

async fn read(old: &OldWay<'_>, name: &str) -> Result<Option<Value>, StoreError> {
    let catalog = Catalog::load().expect("catalog");
    let (entry, target) = catalog
        .settings()
        .find(|(entry, _)| entry.setting == name)
        .expect("setting");
    old.value(entry, target).await
}

fn names(report: &CompareReport, result: Outcome) -> Vec<&str> {
    report
        .items
        .iter()
        .filter(|item| item.result == result)
        .map(|item| item.setting.as_str())
        .collect()
}

#[tokio::test]
async fn a_second_seed_changes_nothing_and_the_comparison_finds_each_change() {
    let (db, home) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = parsed("[runtime.moderation]\ninvite_allowlist = [\"abc\"]\n");
    let old = OldWay::new(&db, &config, &Constants)
        .await
        .expect("old way");

    let first = seed(&catalog, &old, false).await.expect("seed");
    assert!(first.changed > 0);
    assert_eq!(first.unresolved, Vec::<String>::new());
    assert_eq!(seed(&catalog, &old, false).await.expect("seed").changed, 0);
    assert_eq!(seed(&catalog, &old, true).await.expect("seed").changed, 0);

    let clean = compare(&catalog, &old, "test").await.expect("compare");
    assert_eq!(names(&clean, Outcome::Different), Vec::<&str>::new());
    assert_eq!(names(&clean, Outcome::Missing), Vec::<&str>::new());
    assert_eq!(clean.compared(), catalog.settings().count());

    sqlx::query("UPDATE guild_config.live_dot SET role_id = 1 WHERE guild_id = $1")
        .bind(home)
        .execute(&*db)
        .await
        .expect("change id");
    let changed = compare(&catalog, &old, "test").await.expect("compare");
    assert_eq!(names(&changed, Outcome::Different), ["live_dot.role_id"]);

    sqlx::query("UPDATE guild_config.moderation SET invite_allowlist = '{}' WHERE guild_id = $1")
        .bind(home)
        .execute(&*db)
        .await
        .expect("empty list");
    let emptied = compare(&catalog, &old, "test").await.expect("compare");
    assert_eq!(
        names(&emptied, Outcome::Different),
        ["live_dot.role_id", "moderation.invite_allowlist"]
    );

    assert_eq!(seed(&catalog, &old, false).await.expect("seed").changed, 0);
    let refreshed = seed(&catalog, &old, true).await.expect("seed");
    assert_eq!(refreshed.changed, 2);

    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM guild_config.home_compare_runs \
         WHERE build_commit = 'test' AND catalog_sha256 = $1",
    )
    .bind(&catalog.sha256)
    .fetch_one(&*db)
    .await
    .expect("runs");
    assert_eq!(stored, 3);
}

#[tokio::test]
async fn a_value_saved_by_a_person_is_never_overwritten() {
    let (db, home) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = config();
    let old = OldWay::new(&db, &config, &Constants)
        .await
        .expect("old way");
    seed(&catalog, &old, false).await.expect("seed");

    sqlx::query(
        "INSERT INTO guild_config.change_log \
         (guild_id, feature, setting, old_value, new_value, source, revision) \
         VALUES ($1, 'live_dot', 'role_id', '0', '1', 'admin_form', 99)",
    )
    .bind(home)
    .execute(&*db)
    .await
    .expect("admin change");
    sqlx::query("UPDATE guild_config.live_dot SET role_id = 1 WHERE guild_id = $1")
        .bind(home)
        .execute(&*db)
        .await
        .expect("change id");

    assert_eq!(seed(&catalog, &old, true).await.expect("seed").changed, 0);
}

struct NoTimeout;

impl LegacySource for NoTimeout {
    fn value(&self, setting: &str) -> Option<Value> {
        match setting {
            "moderation.timeout_minutes" => Some(Value::Null),
            _ => Constants.value(setting),
        }
    }
}

#[tokio::test]
async fn an_unset_value_that_gets_a_product_default_is_reported() {
    let (db, _) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = config();
    let old = OldWay::new(&db, &config, &NoTimeout)
        .await
        .expect("old way");
    seed(&catalog, &old, false).await.expect("seed");

    let report = compare(&catalog, &old, "test").await.expect("compare");
    assert_eq!(
        names(&report, Outcome::Different),
        ["moderation.timeout_minutes"]
    );
}

struct NoLiveDotSwitch;

impl LegacySource for NoLiveDotSwitch {
    fn value(&self, setting: &str) -> Option<Value> {
        match setting {
            "live_dot.enabled" => None,
            _ => Constants.value(setting),
        }
    }
}

#[tokio::test]
async fn values_without_a_known_switch_are_reported_and_not_written() {
    let (db, home) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = config();
    let old = OldWay::new(&db, &config, &NoLiveDotSwitch)
        .await
        .expect("old way");

    let report = seed(&catalog, &old, false).await.expect("seed");

    assert_eq!(report.unresolved, ["live_dot.enabled", "live_dot.role_id"]);
    let rows: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM guild_config.live_dot WHERE guild_id = $1) \
         + (SELECT count(*) FROM guild_config.feature WHERE guild_id = $1 AND feature = 'live_dot')",
    )
    .bind(home)
    .fetch_one(&*db)
    .await
    .expect("live dot rows");
    assert_eq!(rows, 0);
    assert!(compare(&catalog, &old, " ").await.is_err());
}

#[tokio::test]
async fn an_unset_config_switch_without_constants_stays_unresolved() {
    let (db, _) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = config();
    let old = OldWay::new(&db, &config, &NoConstants)
        .await
        .expect("old way");

    let report = seed(&catalog, &old, false).await.expect("seed");

    assert!(report
        .unresolved
        .contains(&"moderation_ai.enabled".to_owned()));
}

#[tokio::test]
async fn a_switch_seeded_as_off_is_not_flipped_by_a_later_seed() {
    let (db, _) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let off = parsed("[runtime.moderation]\nai_moderator = false\n");
    let old = OldWay::new(&db, &off, &Constants).await.expect("old way");
    seed(&catalog, &old, false).await.expect("seed");

    let on = parsed("[runtime.moderation]\nai_moderator = true\n");
    let old = OldWay::new(&db, &on, &Constants).await.expect("old way");

    assert_eq!(seed(&catalog, &old, false).await.expect("seed").changed, 0);
    assert_eq!(seed(&catalog, &old, true).await.expect("seed").changed, 1);
}

#[tokio::test]
async fn config_values_honoured_only_under_a_condition_are_left_to_the_code_source() {
    let (db, _) = database().await;
    let config = parsed(
        "[runtime.community]\nconcierge_pate_channel_id = 999\n\
         scrim_category_id = 998\nconcierge_proactive = true\n",
    );
    let old = OldWay::new(&db, &config, &NoConstants)
        .await
        .expect("old way");

    for name in [
        "mentors.request_channel_id",
        "scrims.category_id",
        "dm_mentors.enabled",
    ] {
        assert_eq!(read(&old, name).await.expect(name), None, "{name}");
    }
}

#[tokio::test]
async fn an_empty_configured_scan_list_falls_through_to_the_code_source() {
    let (db, _) = database().await;
    let config = parsed("[runtime.moderation]\nscan_channel_ids = []\n");
    let old = OldWay::new(&db, &config, &Constants)
        .await
        .expect("old way");

    let name = "moderation.scan_channel_ids";
    assert_eq!(read(&old, name).await.expect(name), Constants.value(name));
}

#[tokio::test]
async fn voice_config_values_are_read_as_the_tracker_reads_them() {
    let (db, home) = database().await;
    let config = config();
    let old = OldWay::new(&db, &config, &Constants)
        .await
        .expect("old way");
    let key = home.to_string();

    dl_central_db::kv::set(
        &db,
        "voice_cfg",
        &key,
        r#"{"grace_period_duration":"90","session_timeout":120}"#,
    )
    .await
    .expect("voice config");
    for (name, wanted) in [
        ("activity_stats.grace_period_seconds", 90),
        ("activity_stats.session_timeout_seconds", 120),
        ("activity_stats.min_users", 2),
    ] {
        assert_eq!(read(&old, name).await.expect(name), Some(json!(wanted)));
    }

    for raw in [
        "[]",
        r#"{"min_users_for_tracking":1.5}"#,
        r#"{"min_users_for_tracking":null}"#,
        r#"{"min_users_for_tracking":"many"}"#,
    ] {
        dl_central_db::kv::set(&db, "voice_cfg", &key, raw)
            .await
            .expect("voice config");
        assert!(
            read(&old, "activity_stats.min_users").await.is_err(),
            "{raw}"
        );
    }
}

#[tokio::test]
async fn a_rank_role_row_without_a_role_is_not_seeded() {
    let (db, home) = database().await;
    let catalog = Catalog::load().expect("catalog");
    let config = config();
    sqlx::query(
        "INSERT INTO voice.deadlock_subrank_roles (guild_id, rank_value, subrank, role_id) \
         VALUES ($1, 1, 1, 0), ($1, 1, 2, 555)",
    )
    .bind(home)
    .execute(&*db)
    .await
    .expect("subrank roles");
    let old = OldWay::new(&db, &config, &Constants)
        .await
        .expect("old way");

    seed(&catalog, &old, false).await.expect("seed");

    let seeded: Vec<i64> =
        sqlx::query_scalar("SELECT role_id FROM guild_config.rank_role WHERE guild_id = $1")
            .bind(home)
            .fetch_all(&*db)
            .await
            .expect("rank roles");
    assert_eq!(seeded, [555]);
}
