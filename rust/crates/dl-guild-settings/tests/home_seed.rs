use dl_central_db::{test_pool, TestDb};
use dl_core::bot_config::BotConfig;
use dl_core::runtime_config::BRAIN_DAILY_DEFAULT_USER_LIMIT;
use dl_guild_settings::home_catalog::Catalog;
use dl_guild_settings::home_compare::{compare, CompareReport, Outcome};
use dl_guild_settings::home_legacy::{home_guild_id, LegacySource, NoConstants, OldWay};
use dl_guild_settings::home_seed::seed;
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
