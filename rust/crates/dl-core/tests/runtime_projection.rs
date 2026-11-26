use dl_core::{
    bot_config::BotConfig,
    operating_config::fingerprint,
    runtime_config::{StartBound, START_BOUNDS},
};

#[test]
fn typed_runtime_values_reach_existing_constructor_keys() {
    let config = BotConfig::parse(
        r#"
schema_version=1
[discord]
guild_id="1234"
[features]
gateway=true
[services]
master_broker_port=17770
dashboard_port=17766
[runtime.start]
command_scope="both"
presence_intent=false
broker_channels=[111,222]
[runtime.bridges]
matcher_enabled=false
twitch_timeout_seconds=3.5
[runtime.dashboard]
discord_client_id="3456"
session_ttl_seconds=3600
[runtime.web]
cors_origins=["https://example.invalid"]
"#,
    )
    .expect("typisierte Testkonfiguration");
    for (key, value) in [
        ("MAIN_GUILD_ID", "1234"),
        ("OUR_GUILD_ID", "1234"),
        ("DL_BOT_GATEWAY", "1"),
        ("DL_ENABLE_PRESENCE_INTENT", "0"),
        ("COMMAND_SYNC_START_SCOPE", "both"),
        ("MASTER_BROKER_CHANNEL_ALLOWLIST_IDS", "111,222"),
        ("MASTER_BROKER_BASE_URL", "http://127.0.0.1:17770"),
        ("DASHBOARD_INTERNAL_API_BASE", "http://127.0.0.1:17766"),
        ("STREAMER_LINK_ENABLED", "0"),
        ("TWITCH_INTERNAL_API_TIMEOUT_SEC", "3.5"),
        ("DISCORD_OAUTH_CLIENT_ID", "3456"),
        ("MASTER_DASHBOARD_SESSION_TTL_SEC", "3600"),
    ] {
        assert_eq!(config.runtime_value(key).as_deref(), Some(value), "{key}");
    }
    assert!(config
        .runtime_value(dl_core::runtime_config::TWITCH_TOKEN_NAME)
        .is_none());
    assert!(config.runtime_value("UNDECLARED_VALUE").is_none());
}

#[test]
fn explicit_paths_resolve_from_config_and_not_the_process_directory() {
    let directory = tempfile::tempdir().expect("Testverzeichnis");
    let path = directory.path().join("bot.toml");
    std::fs::write(
        &path,
        "schema_version=1\n[runtime.dashboard]\ndata_dir='state'\n",
    )
    .expect("Testdatei");
    let config = BotConfig::load(&path).expect("Config");
    assert_eq!(
        config.runtime.dashboard.data_dir.as_deref(),
        Some(directory.path().join("state").as_path())
    );
    assert_eq!(
        fingerprint(&config).expect("Fingerprint"),
        fingerprint(&BotConfig::load(&path).expect("Config")).expect("Fingerprint")
    );
}

#[test]
fn dangerous_invalid_or_secret_runtime_fields_fail_before_clients() {
    for section in [
        "[runtime.start]\nmcp_host='0.0.0.0'",
        "[runtime.start]\nbroker_idempotency_ttl_seconds=nan",
        "[runtime.start]\ncommand_scope='invalid'",
        "[runtime.bridges]\ntwitch_timeout_seconds=inf",
        "[runtime.bridges]\nturnier_api_url='http://user:secret@127.0.0.1/'",
        "[runtime.dashboard]\nsession_ttl_seconds=0",
        "[runtime.dashboard]\nmaster_broker_token='secret'",
        "[runtime.web]\ntierlist_refresh='true'",
    ] {
        assert!(
            BotConfig::parse(&format!("schema_version=1\n{section}\n")).is_err(),
            "{section}"
        );
    }
}

#[test]
fn shipped_access_gate_and_mcp_timings_validate() {
    let shipped = BotConfig::parse(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../config/bot.toml"
    )))
    .expect("shipped bot.toml");
    let start = &shipped.runtime.start;
    let timings = start
        .access_gate_timings()
        .expect("valid gate timings")
        .expect("all gate timings shipped");
    assert!(timings.lookup_timeout_ms <= timings.decision_timeout_ms);
    let mcp = start.mcp_timings().expect("valid MCP timings");
    assert!(mcp.public_facts_cache_secs.is_some() && mcp.discord_timeout_ms.is_some());
    let without = BotConfig::parse("schema_version=1\n[runtime.start]\nmcp_port=8890\n")
        .expect("keys are optional");
    assert_eq!(without.runtime.start.access_gate_timings().ok(), Some(None));
    assert_eq!(
        without.runtime.start.access_gate_retention().ok(),
        Some(None)
    );
    for section in [
        "access_gate_lookup_timeout_ms=5000\naccess_gate_decision_timeout_ms=4999".to_owned(),
        "mcp_discord_timeout_ms=18446744073709551615".to_owned(),
    ]
    .into_iter()
    .chain(START_BOUNDS.iter().flat_map(|bound| {
        [bound.min.checked_sub(1), bound.max.checked_add(1)]
            .into_iter()
            .flatten()
            .map(|value| format!("{}={value}", bound.key))
    })) {
        assert!(parse_start(&section).is_err(), "{section}");
    }
    for bound in START_BOUNDS {
        for value in [bound.min, bound.max] {
            let section = format!("{}={value}", bound.key);
            assert!(parse_start(&section).is_ok(), "{section}");
        }
    }
}

fn parse_start(section: &str) -> Result<BotConfig, dl_core::bot_config::BotConfigError> {
    BotConfig::parse(&format!("schema_version=1\n[runtime.start]\n{section}\n"))
}

fn contract_row<'a>(contract: &'a str, bound: &StartBound) -> Vec<&'a str> {
    let prefix = format!("| `{}` |", bound.key);
    let row = contract
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("CONTRACT.md has no row for {}", bound.key));
    row.split('|').map(str::trim).collect()
}

#[test]
fn contract_operating_values_follow_the_start_bounds_and_shipped_config() {
    let contract = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../dl-access-gate/CONTRACT.md"
    ));
    let shipped: toml::Value = toml::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../config/bot.toml"
    )))
    .expect("shipped bot.toml");
    let rows = contract
        .lines()
        .filter(|line| line.starts_with("| `access_gate_") || line.starts_with("| `mcp_"))
        .count();
    assert_eq!(rows, START_BOUNDS.len());
    for bound in START_BOUNDS {
        let cells = contract_row(contract, &bound);
        assert!(
            cells[2].starts_with(&format!("{} to {}", bound.min, bound.max)),
            "{}: {}",
            bound.key,
            cells[2]
        );
        let value = shipped
            .get("runtime")
            .and_then(|runtime| runtime.get("start"))
            .and_then(|start| start.get(bound.key))
            .and_then(toml::Value::as_integer)
            .unwrap_or_else(|| panic!("config/bot.toml ships no {}", bound.key));
        assert_eq!(cells[3], value.to_string(), "{}", bound.key);
    }
}
