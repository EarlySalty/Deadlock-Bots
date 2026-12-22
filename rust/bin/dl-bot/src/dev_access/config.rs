use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

const CONFIG_PATH: &str = "assets/dev_access.toml";

#[derive(Debug, Clone, Deserialize)]
pub struct GithubConfig {
    pub owner: String,
    pub permission: String,
    pub repos: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TailscaleConfig {
    pub tailnet: String,
    pub machines: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReminderConfig {
    pub recipient: String,
    pub lead_days: u32,
    pub check_interval_hours: u32,
    pub token_console_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DevAccessConfig {
    pub guild_id: u64,
    pub owner_user_ids: Vec<u64>,
    pub moderator_role_ids: Vec<u64>,
    pub dev_role_id: u64,
    pub confirm_ttl_secs: u64,
    #[serde(default = "default_http_timeout_secs")]
    pub http_timeout_secs: u64,
    #[serde(default = "default_intent_timeout_secs")]
    pub intent_timeout_secs: u64,
    pub github: GithubConfig,
    pub tailscale: TailscaleConfig,
    pub reminder: ReminderConfig,
}

fn default_http_timeout_secs() -> u64 {
    15
}

fn default_intent_timeout_secs() -> u64 {
    8
}

impl DevAccessConfig {
    pub fn load(release_root: &Path) -> Result<Self, String> {
        let path = release_root.join(CONFIG_PATH);
        let raw = std::fs::read_to_string(&path)
            .map_err(|err| format!("{} nicht lesbar: {err}", path.display()))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let config: Self =
            toml::from_str(raw).map_err(|err| format!("dev_access.toml ungültig: {err}"))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if self.guild_id == 0 || self.dev_role_id == 0 {
            return Err("dev_access.toml: guild_id und dev_role_id müssen gesetzt sein".into());
        }
        if self.owner_user_ids.is_empty() && self.moderator_role_ids.is_empty() {
            return Err("dev_access.toml: niemand darf Dev-Rechte vergeben".into());
        }
        if !(60..=3600).contains(&self.confirm_ttl_secs) {
            return Err(
                "dev_access.toml: confirm_ttl_secs muss zwischen 60 und 3600 liegen".into(),
            );
        }
        if !(1..=120).contains(&self.http_timeout_secs) {
            return Err("dev_access.toml: http_timeout_secs muss zwischen 1 und 120 liegen".into());
        }
        if !(1..=30).contains(&self.intent_timeout_secs) {
            return Err(
                "dev_access.toml: intent_timeout_secs muss zwischen 1 und 30 liegen".into(),
            );
        }
        if !valid_github_name(&self.github.owner)
            || self.github.repos.is_empty()
            || !self.github.repos.iter().all(|repo| valid_repo_name(repo))
        {
            return Err("dev_access.toml: GitHub-Owner oder Repo-Liste ungültig".into());
        }
        if !matches!(
            self.github.permission.as_str(),
            "pull" | "triage" | "push" | "maintain"
        ) {
            return Err("dev_access.toml: GitHub-Berechtigung ungültig".into());
        }
        if self.tailscale.tailnet.trim().is_empty()
            || self.tailscale.machines.is_empty()
            || self.tailscale.machines.iter().any(|m| m.trim().is_empty())
        {
            return Err("dev_access.toml: Tailscale-Tailnet oder Maschinen fehlen".into());
        }
        if !self.reminder.recipient.contains('@')
            || !(1..=60).contains(&self.reminder.lead_days)
            || !(1..=168).contains(&self.reminder.check_interval_hours)
            || !self.reminder.token_console_url.starts_with("https://")
        {
            return Err("dev_access.toml: Abschnitt [reminder] ungültig".into());
        }
        Ok(())
    }

    pub fn http_timeout(&self) -> Duration {
        Duration::from_secs(self.http_timeout_secs)
    }

    pub fn intent_timeout(&self) -> Duration {
        Duration::from_secs(self.intent_timeout_secs)
    }

    pub fn may_act(&self, user_id: u64, role_ids: &[u64]) -> bool {
        self.owner_user_ids.contains(&user_id)
            || role_ids
                .iter()
                .any(|role| self.moderator_role_ids.contains(role))
    }
}

pub fn valid_github_name(login: &str) -> bool {
    let bytes = login.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 39
        && bytes[0] != b'-'
        && bytes[bytes.len() - 1] != b'-'
        && !login.contains("--")
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

fn valid_repo_name(repo: &str) -> bool {
    !repo.is_empty()
        && repo.len() <= 100
        && repo != "."
        && repo != ".."
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
