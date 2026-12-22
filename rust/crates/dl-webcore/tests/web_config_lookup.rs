use std::time::Duration;

use dl_webcore::WebConfig;

#[test]
fn web_config_from_env_reads_agent_validate_timeout_through_runtime_lookup() {
    let dir = std::env::temp_dir().join(format!("dl-webcore-cfg-lookup-{}", std::process::id()));
    let config_dir = dir.join("config");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&config_dir).expect("create config dir");
    std::fs::write(
        config_dir.join("bot.toml"),
        "schema_version = 1\n[runtime.web]\nagent_validate_timeout_ms = 1750\n",
    )
    .expect("write bot.toml");

    let previous = std::env::current_dir().expect("cwd");
    std::env::set_current_dir(&dir).expect("chdir");
    let loaded = WebConfig::from_env();
    let _ = std::env::set_current_dir(previous);
    let _ = std::fs::remove_dir_all(&dir);

    let expected_ms = 1_750;
    assert_eq!(
        loaded.agent_validate_timeout,
        Duration::from_millis(expected_ms)
    );
}
