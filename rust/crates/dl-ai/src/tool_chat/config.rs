use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use super::antigravity_plan::load_skills;

pub const MAX_SHUTDOWN_DRAIN: Duration = Duration::from_secs(5);
const EFFORT_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    pub listen: SocketAddr,
    pub max_request_bytes: usize,
    #[serde(default = "longest_shutdown_drain_ms")]
    pub shutdown_drain_ms: u64,
    pub providers: BTreeMap<String, ProviderConfig>,
    #[serde(default)]
    pub software: BTreeMap<String, SoftwareConfig>,
    #[serde(default)]
    pub slots: BTreeMap<String, SlotConfig>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoftwareConfig {
    pub labels: Vec<String>,
    pub max_tokens: u32,
    pub attempts: u32,
    pub retry_backoff_ms: u64,
    pub deadline_ms: u64,
    pub providers: Vec<SoftwareProvider>,
    #[serde(default)]
    pub background: BTreeMap<String, BackgroundJob>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoftwareProvider {
    pub provider: String,
    pub model: String,
    pub timeout_ms: u64,
    pub queue_timeout_ms: Option<u64>,
    pub effort: Option<String>,
    #[serde(default)]
    pub label_models: BTreeMap<String, String>,
    pub background_provider: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundJob {
    pub timeout_ms: u64,
    pub deadline_ms: u64,
    pub max_tokens: u32,
    pub attempts: u32,
    pub retry_backoff_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    ClaudePlan,
    CodexPlan,
    Fireworks,
    OpenaiCompatible,
    AnthropicApi,
    AntigravityPlan,
}

impl ProviderKind {
    pub fn is_paid(self) -> bool {
        matches!(
            self,
            Self::AnthropicApi | Self::Fireworks | Self::OpenaiCompatible
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClaudePlan => "claude_plan",
            Self::CodexPlan => "codex_plan",
            Self::Fireworks => "fireworks",
            Self::OpenaiCompatible => "openai_compatible",
            Self::AnthropicApi => "anthropic_api",
            Self::AntigravityPlan => "antigravity_plan",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub concurrency: usize,
    pub queue_timeout_ms: u64,
    pub claude_bin: Option<PathBuf>,
    pub agy_bin: Option<PathBuf>,
    pub effort: Option<String>,
    #[serde(default)]
    pub skill_files: Vec<PathBuf>,
    pub refresh_timeout_ms: Option<u64>,
    pub work_dir: Option<PathBuf>,
    pub max_output_bytes: Option<usize>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    #[serde(default, rename = "workspace_id_env")]
    pub ignored_workspace_id_env: Option<serde::de::IgnoredAny>,
    pub request_timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlotConfig {
    pub provider: String,
    pub model: String,
    pub timeout_ms: u64,
    pub max_tokens: u32,
    #[serde(default = "single_attempt")]
    pub attempts: u32,
    #[serde(default)]
    pub retry_backoff_ms: u64,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    #[serde(default)]
    pub queue_timeout_ms: Option<u64>,
    #[serde(default)]
    pub cancel_on_shutdown: bool,
    #[serde(default)]
    pub fallback: Vec<FallbackConfig>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub effort: Option<String>,
}

fn single_attempt() -> u32 {
    1
}

fn longest_shutdown_drain_ms() -> u64 {
    u64::try_from(MAX_SHUTDOWN_DRAIN.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackConfig {
    pub provider: String,
    pub model: String,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub queue_timeout_ms: Option<u64>,
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl SoftwareConfig {
    fn answer_slot(&self, label: &str) -> SlotConfig {
        let model =
            |row: &SoftwareProvider| row.label_models.get(label).unwrap_or(&row.model).to_owned();
        let first = &self.providers[0];
        SlotConfig {
            provider: first.provider.clone(),
            model: model(first),
            timeout_ms: first.timeout_ms,
            max_tokens: self.max_tokens,
            attempts: self.attempts,
            retry_backoff_ms: self.retry_backoff_ms,
            deadline_ms: Some(self.deadline_ms),
            queue_timeout_ms: first.queue_timeout_ms,
            cancel_on_shutdown: false,
            fallback: self.providers[1..]
                .iter()
                .map(|row| FallbackConfig {
                    provider: row.provider.clone(),
                    model: model(row),
                    timeout_ms: Some(row.timeout_ms),
                    queue_timeout_ms: row.queue_timeout_ms,
                    max_tokens: None,
                    effort: row.effort.clone(),
                })
                .collect(),
            temperature: None,
            effort: first.effort.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub provider: String,
    pub model: String,
    pub timeout: Duration,
    pub queue_timeout: Option<Duration>,
    pub max_tokens: u32,
    pub attempts: u32,
    pub retry_backoff: Duration,
    pub deadline: Duration,
    pub cancel_on_shutdown: bool,
    pub temperature: Option<f64>,
    pub effort: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config file unreadable: {0}")]
    Read(#[from] std::io::Error),
    #[error("config file invalid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("config value invalid: {0}")]
    Invalid(String),
}

impl GatewayConfig {
    pub fn load(path: &std::path::Path) -> Result<Self, ConfigError> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut config: Self = toml::from_str(text)?;
        config.expand_software()?;
        config.validate()?;
        Ok(config)
    }

    fn expand_software(&mut self) -> Result<(), ConfigError> {
        let invalid = |message: String| Err(ConfigError::Invalid(message));
        let mut expanded = BTreeMap::new();
        for (software, block) in &self.software {
            let prefix = format!("{software}_");
            if let Some(name) = self.slots.keys().find(|name| name.starts_with(&prefix)) {
                return invalid(format!(
                    "slot {name} belongs into the labels of software.{software}"
                ));
            }
            if block.providers.is_empty() {
                return invalid(format!("software.{software} needs at least one provider"));
            }
            if let Some(name) = block
                .providers
                .iter()
                .flat_map(|row| std::iter::once(&row.provider).chain(&row.background_provider))
                .find(|name| !self.providers.contains_key(*name))
            {
                return invalid(format!("software.{software} uses unknown provider {name}"));
            }
            let known = |label: &String| {
                block.labels.contains(label) || block.background.contains_key(label)
            };
            if let Some(label) = block
                .providers
                .iter()
                .flat_map(|row| row.label_models.keys())
                .find(|label| !known(label))
            {
                return invalid(format!(
                    "software.{software} sets a model for unknown label {label}"
                ));
            }
            let answers = block
                .labels
                .iter()
                .map(|label| (label, block.answer_slot(label)));
            let jobs = block.background.iter().filter_map(|(label, job)| {
                let slot = self.background_slot(block, label, job);
                if slot.is_none() {
                    tracing::warn!(
                        software = %software,
                        label = %label,
                        "AI_GATEWAY_BACKGROUND_JOB_WITHOUT_PROVIDER"
                    );
                }
                slot.map(|slot| (label, slot))
            });
            for (label, slot) in answers.chain(jobs) {
                if self.slots.contains_key(label) || expanded.insert(label.clone(), slot).is_some()
                {
                    return invalid(format!("label {label} is defined twice"));
                }
            }
        }
        self.slots.extend(expanded);
        Ok(())
    }

    fn background_slot(
        &self,
        block: &SoftwareConfig,
        label: &str,
        job: &BackgroundJob,
    ) -> Option<SlotConfig> {
        let mut rows = block.providers.iter().filter_map(|row| {
            let model = row.label_models.get(label)?;
            let provider = row.background_provider.as_ref().unwrap_or(&row.provider);
            let free = [&row.provider, provider].iter().all(|name| {
                self.providers
                    .get(*name)
                    .is_some_and(|provider| !provider.kind.is_paid())
            });
            free.then(|| FallbackConfig {
                provider: provider.clone(),
                model: model.clone(),
                timeout_ms: Some(job.timeout_ms),
                queue_timeout_ms: None,
                max_tokens: None,
                effort: row.effort.clone(),
            })
        });
        let first = rows.next()?;
        Some(SlotConfig {
            provider: first.provider,
            model: first.model,
            timeout_ms: job.timeout_ms,
            max_tokens: job.max_tokens,
            attempts: job.attempts,
            retry_backoff_ms: job.retry_backoff_ms,
            deadline_ms: Some(job.deadline_ms),
            queue_timeout_ms: first.queue_timeout_ms,
            cancel_on_shutdown: true,
            fallback: rows.collect(),
            temperature: None,
            effort: first.effort,
        })
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |message: String| Err(ConfigError::Invalid(message));
        if !self.listen.ip().is_loopback() {
            return invalid("listen must be a loopback address".into());
        }
        if self.max_request_bytes == 0 {
            return invalid("max_request_bytes must be positive".into());
        }
        if self.shutdown_drain() > MAX_SHUTDOWN_DRAIN {
            return invalid(format!(
                "shutdown_drain_ms must be at most {}",
                MAX_SHUTDOWN_DRAIN.as_millis()
            ));
        }
        for (name, provider) in &self.providers {
            provider.validate(name)?;
        }
        if self.slots.is_empty() {
            return invalid("at least one slot is required".into());
        }
        for (name, slot) in &self.slots {
            if !valid_name(name) {
                return invalid(format!("slot name {name} is invalid"));
            }
            if slot
                .temperature
                .is_some_and(|temperature| !(0.0..=1.0).contains(&temperature))
            {
                return invalid(format!("slot {name} temperature must be between 0 and 1"));
            }
            if slot.deadline_ms == Some(0) {
                return invalid(format!("slot {name} needs a positive deadline_ms"));
            }
            if !(1..=8).contains(&slot.attempts) || slot.retry_backoff_ms > 60_000 {
                return invalid(format!(
                    "slot {name} needs 1 to 8 attempts and a backoff up to 60000 ms"
                ));
            }
            for target in self.targets(slot) {
                if !self.providers.contains_key(&target.provider) {
                    return invalid(format!(
                        "slot {name} uses unknown provider {}",
                        target.provider
                    ));
                }
                if !valid_model(&target.model) || target.timeout.is_zero() || target.max_tokens == 0
                {
                    return invalid(format!("slot {name} has an invalid target"));
                }
                if target.queue_timeout == Some(Duration::ZERO) {
                    return invalid(format!("slot {name} needs a positive queue_timeout_ms"));
                }
                if !valid_effort(target.effort.as_deref()) {
                    return invalid(format!("slot {name} has an invalid effort"));
                }
                if target.effort.is_some() && !self.takes_effort(&target.provider) {
                    return invalid(format!(
                        "slot {name} sets effort for provider {}, which ignores it",
                        target.provider
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn shutdown_drain(&self) -> Duration {
        Duration::from_millis(self.shutdown_drain_ms)
    }

    fn takes_effort(&self, provider: &str) -> bool {
        self.providers
            .get(provider)
            .is_some_and(|provider| provider.kind == ProviderKind::AntigravityPlan)
    }

    pub fn targets(&self, slot: &SlotConfig) -> Vec<Target> {
        let chain_ms = slot
            .fallback
            .iter()
            .map(|fallback| fallback.timeout_ms.unwrap_or(slot.timeout_ms))
            .fold(slot.timeout_ms, u64::saturating_add);
        let deadline = Duration::from_millis(slot.deadline_ms.unwrap_or(chain_ms));
        let primary = Target {
            provider: slot.provider.clone(),
            model: slot.model.clone(),
            timeout: Duration::from_millis(slot.timeout_ms),
            queue_timeout: slot.queue_timeout_ms.map(Duration::from_millis),
            max_tokens: slot.max_tokens,
            attempts: slot.attempts,
            retry_backoff: Duration::from_millis(slot.retry_backoff_ms),
            deadline,
            cancel_on_shutdown: slot.cancel_on_shutdown,
            temperature: slot.temperature,
            effort: slot.effort.clone(),
        };
        std::iter::once(primary)
            .chain(slot.fallback.iter().map(|fallback| Target {
                provider: fallback.provider.clone(),
                model: fallback.model.clone(),
                timeout: Duration::from_millis(fallback.timeout_ms.unwrap_or(slot.timeout_ms)),
                queue_timeout: fallback.queue_timeout_ms.map(Duration::from_millis),
                max_tokens: fallback.max_tokens.unwrap_or(slot.max_tokens),
                attempts: slot.attempts,
                retry_backoff: Duration::from_millis(slot.retry_backoff_ms),
                deadline,
                cancel_on_shutdown: slot.cancel_on_shutdown,
                temperature: slot.temperature,
                effort: fallback.effort.clone().or_else(|| {
                    slot.effort
                        .clone()
                        .filter(|_| self.takes_effort(&fallback.provider))
                }),
            }))
            .collect()
    }
}

impl ProviderConfig {
    fn validate(&self, name: &str) -> Result<(), ConfigError> {
        let missing = |field: &str| {
            Err(ConfigError::Invalid(format!(
                "provider {name} of kind {} needs {field}",
                self.kind.as_str()
            )))
        };
        if !valid_name(name) || self.concurrency == 0 || self.queue_timeout_ms == 0 {
            return Err(ConfigError::Invalid(format!(
                "provider {name} needs a valid name, concurrency and queue_timeout_ms"
            )));
        }
        if !valid_effort(self.effort.as_deref()) {
            return Err(ConfigError::Invalid(format!(
                "provider {name} has an invalid effort"
            )));
        }
        if self.kind != ProviderKind::AntigravityPlan
            && (self.effort.is_some()
                || !self.skill_files.is_empty()
                || self.refresh_timeout_ms.is_some())
        {
            return Err(ConfigError::Invalid(format!(
                "provider {name} of kind {} takes none of effort, skill_files or refresh_timeout_ms",
                self.kind.as_str()
            )));
        }
        if self.refresh_timeout_ms == Some(0) {
            return Err(ConfigError::Invalid(format!(
                "provider {name} needs a positive refresh_timeout_ms"
            )));
        }
        match self.kind {
            ProviderKind::ClaudePlan => {
                if self.claude_bin.is_none() {
                    return missing("claude_bin");
                }
                if self.work_dir.is_none() {
                    return missing("work_dir");
                }
                if self.max_output_bytes.is_none_or(|bytes| bytes == 0) {
                    return missing("max_output_bytes");
                }
            }
            ProviderKind::AntigravityPlan => {
                if self.agy_bin.is_none() {
                    return missing("agy_bin");
                }
                if self.work_dir.is_none() {
                    return missing("work_dir");
                }
                if self.max_output_bytes.is_none_or(|bytes| bytes == 0) {
                    return missing("max_output_bytes");
                }
                if self.refresh_timeout_ms.is_none_or(|ms| ms == 0) {
                    return missing("refresh_timeout_ms");
                }
                load_skills(name, &self.skill_files)?;
            }
            ProviderKind::CodexPlan => {
                if self.base_url.is_none() {
                    return missing("base_url");
                }
                if self.request_timeout_ms.is_none() {
                    return missing("request_timeout_ms");
                }
            }
            ProviderKind::Fireworks => {
                if self.request_timeout_ms.is_none() {
                    return missing("request_timeout_ms");
                }
            }
            ProviderKind::OpenaiCompatible => {
                if self.base_url.is_none() {
                    return missing("base_url");
                }
                if self.api_key_env.is_none() {
                    return missing("api_key_env");
                }
                if self.request_timeout_ms.is_none() {
                    return missing("request_timeout_ms");
                }
            }
            ProviderKind::AnthropicApi => {
                if self.api_key_env.is_none() {
                    return missing("api_key_env");
                }
                if self.request_timeout_ms.is_none() {
                    return missing("request_timeout_ms");
                }
            }
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn valid_effort(effort: Option<&str>) -> bool {
    effort.is_none_or(|effort| EFFORT_LEVELS.contains(&effort))
}

fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 120
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._/:".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
listen = "127.0.0.1:18790"
max_request_bytes = 1048576

[providers.claude_plan]
kind = "claude_plan"
concurrency = 2
queue_timeout_ms = 1000
claude_bin = "/bin/claude"
work_dir = "/tmp"
max_output_bytes = 1048576

[providers.codex_plan]
kind = "codex_plan"
concurrency = 1
queue_timeout_ms = 1000
base_url = "http://127.0.0.1:18769/v1"
request_timeout_ms = 60000

[slots.brain_answer]
provider = "claude_plan"
model = "claude-haiku-5-5"
timeout_ms = 120000
max_tokens = 4096
fallback = [{ provider = "codex_plan", model = "gpt-6-luna", timeout_ms = 30000 }]
"#;

    #[test]
    fn slots_resolve_into_an_ordered_target_chain() {
        let config = GatewayConfig::parse(SAMPLE).expect("valid config");
        let targets = config.targets(&config.slots["brain_answer"]);
        assert_eq!(targets.len(), 2);
        assert_eq!(targets[0].model, "claude-haiku-5-5");
        assert_eq!(targets[1].provider, "codex_plan");
        assert_eq!(targets[1].timeout, Duration::from_secs(30));
        assert_eq!(targets[1].max_tokens, 4096);
        assert_eq!(targets[0].attempts, 1);
        assert_eq!(targets[0].retry_backoff, Duration::ZERO);
        assert_eq!(targets[0].deadline, Duration::from_secs(150));
        assert_eq!(targets[1].deadline, Duration::from_secs(150));
    }

    #[test]
    fn unsafe_or_incomplete_configs_are_rejected() {
        for broken in [
            SAMPLE.replace("127.0.0.1:18790", "0.0.0.0:18790"),
            SAMPLE.replace("provider = \"codex_plan\"", "provider = \"nope\""),
            SAMPLE.replace("claude_bin = \"/bin/claude\"\n", ""),
            SAMPLE.replace("concurrency = 2", "concurrency = 0"),
            SAMPLE.replace("max_tokens = 4096", "max_tokens = 4096\nsurprise = 1"),
            SAMPLE.replace("max_tokens = 4096", "max_tokens = 4096\nattempts = 0"),
            SAMPLE.replace("max_tokens = 4096", "max_tokens = 4096\nattempts = 9"),
            SAMPLE.replace("max_tokens = 4096", "max_tokens = 4096\ndeadline_ms = 0"),
        ] {
            assert!(GatewayConfig::parse(&broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn anthropic_api_provider_needs_key_env_and_timeout() {
        let provider = "\n[providers.anthropic_api]\nkind = \"anthropic_api\"\nconcurrency = 4\nqueue_timeout_ms = 1000\napi_key_env = \"ANTHROPIC_API_KEY\"\nrequest_timeout_ms = 60000\n";
        let with_api = format!("{SAMPLE}{provider}");
        assert!(GatewayConfig::parse(&with_api).is_ok());
        for field in [
            "api_key_env = \"ANTHROPIC_API_KEY\"\n",
            "request_timeout_ms = 60000\n",
        ] {
            let broken = format!("{SAMPLE}{}", provider.replace(field, ""));
            assert!(GatewayConfig::parse(&broken).is_err(), "{field}");
        }
    }

    const ANTIGRAVITY: &str = r#"
[providers.antigravity_plan]
kind = "antigravity_plan"
concurrency = 2
queue_timeout_ms = 1000
agy_bin = "/bin/agy"
work_dir = "/tmp"
max_output_bytes = 1048576
effort = "high"
refresh_timeout_ms = 10000
"#;

    #[test]
    fn antigravity_provider_needs_its_fields_and_a_known_effort() {
        let parse = |provider: &str| GatewayConfig::parse(&format!("{SAMPLE}{provider}"));
        let config = parse(ANTIGRAVITY).expect("antigravity config");
        let provider = &config.providers["antigravity_plan"];
        assert_eq!(provider.kind.as_str(), "antigravity_plan");
        assert_eq!(provider.effort.as_deref(), Some("high"));
        assert!(provider.skill_files.is_empty());
        assert!(parse(&ANTIGRAVITY.replace("effort = \"high\"\n", "")).is_ok());
        for (field, broken) in [
            ("agy_bin = \"/bin/agy\"\n", ""),
            ("work_dir = \"/tmp\"\n", ""),
            ("max_output_bytes = 1048576\n", ""),
            ("max_output_bytes = 1048576\n", "max_output_bytes = 0\n"),
            ("refresh_timeout_ms = 10000\n", ""),
            ("refresh_timeout_ms = 10000\n", "refresh_timeout_ms = 0\n"),
            ("effort = \"high\"", "effort = \"extreme\""),
        ] {
            assert!(
                parse(&ANTIGRAVITY.replace(field, broken)).is_err(),
                "{field} -> {broken}"
            );
        }
    }

    #[test]
    fn only_antigravity_providers_take_effort_and_skill_files() {
        for field in ["effort = \"high\"", "skill_files = [\"/tmp/skill.md\"]"] {
            for kind in ["claude_plan", "codex_plan"] {
                let header = format!("kind = \"{kind}\"\n");
                let broken = SAMPLE.replace(&header, &format!("{header}{field}\n"));
                assert_ne!(broken, SAMPLE);
                assert!(
                    matches!(GatewayConfig::parse(&broken), Err(ConfigError::Invalid(_))),
                    "{kind}: {field}"
                );
            }
        }
    }

    #[test]
    fn broken_skill_files_fail_the_config_check() {
        let dir = std::env::temp_dir().join(format!("dl-ai-skill-check-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let write = |file: &str, text: &str| {
            std::fs::write(dir.join(file), text).expect("skill");
        };
        write("tone.md", "---\nname: tone\n---\nBe brief.\n");
        write("bare.md", "no frontmatter");
        write("escape.md", "---\nname: ../escape\n---\nx\n");
        let accepted = |file: &str| {
            let path = dir.join(file);
            let skills = format!("skill_files = [\"{}\"]\n", path.display());
            GatewayConfig::parse(&format!("{SAMPLE}{ANTIGRAVITY}{skills}")).is_ok()
        };
        assert!(accepted("tone.md"));
        for broken in ["missing.md", "bare.md", "escape.md", ""] {
            assert!(!accepted(broken), "{broken}");
        }
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn effort_is_set_and_inherited_only_for_antigravity_targets() {
        let with = |slot: &str, fallback: &str| {
            let slots = format!(
                "\n[slots.effort]\nprovider = {slot}\nmodel = \"m\"\ntimeout_ms = 1000\nmax_tokens = 1\nfallback = [{{ provider = {fallback}, model = \"m\" }}]\n"
            );
            GatewayConfig::parse(&format!("{SAMPLE}{ANTIGRAVITY}{slots}")).map(|config| {
                config
                    .targets(&config.slots["effort"])
                    .into_iter()
                    .map(|target| target.effort)
                    .collect::<Vec<_>>()
            })
        };
        let (agy, claude) = ("\"antigravity_plan\"", "\"claude_plan\"");
        let agy_low = "\"antigravity_plan\"\neffort = \"low\"";
        let low = Some("low".to_owned());
        assert_eq!(with(agy, agy).expect("none"), [None, None]);
        assert_eq!(
            with(agy_low, agy).expect("inherited"),
            [low.clone(), low.clone()]
        );
        assert_eq!(
            with(agy_low, claude).expect("not inherited"),
            [low.clone(), None]
        );
        assert_eq!(
            with(agy_low, "\"antigravity_plan\", effort = \"max\"").expect("overridden"),
            [low, Some("max".to_owned())]
        );
        for (slot, fallback) in [
            ("\"claude_plan\"\neffort = \"low\"", agy),
            (agy, "\"claude_plan\", effort = \"low\""),
            ("\"antigravity_plan\"\neffort = \"HIGH\"", agy),
            (agy, "\"antigravity_plan\", effort = \"\""),
        ] {
            assert!(with(slot, fallback).is_err(), "{slot} -> {fallback}");
        }
    }

    #[test]
    fn legacy_workspace_id_env_is_accepted_and_ignored() {
        let provider = "\n[providers.anthropic_api]\nkind = \"anthropic_api\"\nconcurrency = 4\nqueue_timeout_ms = 1000\napi_key_env = \"ANTHROPIC_API_KEY\"\nworkspace_id_env = \"ANTHROPIC_WORKSPACE_ID\"\nrequest_timeout_ms = 60000\n";
        let config = GatewayConfig::parse(&format!("{SAMPLE}{provider}")).expect("legacy config");
        assert!(config.providers["anthropic_api"]
            .ignored_workspace_id_env
            .is_some());
    }

    #[test]
    fn shipped_gateway_config_serves_brain_slots_over_the_plan_with_api_fallback() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        let config = GatewayConfig::parse(shipped).expect("shipped config");
        for (name, primary_model) in [
            ("brain_answer", "claude-haiku-5-5"),
            ("brain_bot_task", "claude-haiku-5-5"),
            ("brain_core_v2", "claude-haiku-5-5"),
            ("brain_core_v2_discord", "claude-sonnet-5-6"),
            ("brain_followup_addressee", "claude-haiku-5-5"),
        ] {
            let slot = &config.slots[name];
            let targets = config.targets(slot);
            let kinds: Vec<_> = targets
                .iter()
                .map(|target| config.providers[&target.provider].kind)
                .collect();
            assert_eq!(
                kinds,
                [
                    ProviderKind::ClaudePlan,
                    ProviderKind::AnthropicApi,
                    ProviderKind::AntigravityPlan
                ],
                "{name}"
            );
            let routes: Vec<_> = targets
                .iter()
                .map(|target| (target.model.as_str(), target.effort.as_deref()))
                .collect();
            assert_eq!(
                routes,
                [
                    (primary_model, None),
                    ("claude-haiku-5-5", None),
                    ("gemini-helium-high", Some("high"))
                ],
                "{name}"
            );
            assert_eq!(slot.deadline_ms, Some(120_000), "{name}");
            let bot_ceiling = Duration::from_secs(120);
            let mut preceding = Duration::ZERO;
            for target in &targets[..2] {
                let provider = &config.providers[&target.provider];
                let queue = target
                    .queue_timeout
                    .unwrap_or(Duration::from_millis(provider.queue_timeout_ms));
                let call = provider
                    .request_timeout_ms
                    .map(Duration::from_millis)
                    .map_or(target.timeout, |request| request.min(target.timeout));
                preceding += queue + call;
            }
            let agy_provider = &config.providers[&targets[2].provider];
            let agy_refresh =
                Duration::from_millis(agy_provider.refresh_timeout_ms.expect("refresh timeout"));
            let budget = targets[2].deadline.min(bot_ceiling);
            assert!(
                preceding + agy_refresh + Duration::from_secs(45) <= budget,
                "{name}: preceding={preceding:?}, agy_refresh={agy_refresh:?}, budget={budget:?}"
            );
            assert!(
                preceding + targets[2].timeout <= budget,
                "{name}: preceding={preceding:?}, agy_timeout={:?}, budget={budget:?}",
                targets[2].timeout
            );
            assert!(targets[2].queue_timeout.is_none(), "{name}");
            assert!(agy_provider.queue_timeout_ms >= 120_000, "{name}");
        }
    }

    const SHIPPED: &str = include_str!("../../../../../config/dl-ai-gateway.toml");

    fn order(config: &GatewayConfig, label: &str) -> Vec<String> {
        config
            .targets(&config.slots[label])
            .into_iter()
            .map(|target| target.provider)
            .collect()
    }

    fn rows_reversed(text: &str) -> String {
        let mut config: toml::Table = toml::from_str(text).expect("toml");
        config["software"]["brain"]["providers"]
            .as_array_mut()
            .expect("provider rows")
            .reverse();
        toml::to_string(&config).expect("serialised config")
    }

    #[test]
    fn every_brain_label_follows_the_one_provider_order() {
        for text in [SHIPPED.to_owned(), rows_reversed(SHIPPED)] {
            let config = GatewayConfig::parse(&text).expect("config");
            let block = &config.software["brain"];
            let expected: Vec<String> = block
                .providers
                .iter()
                .map(|row| row.provider.clone())
                .collect();
            for label in &block.labels {
                assert_eq!(order(&config, label), expected, "{label}");
            }
            assert!(!config.slots.contains_key("brain_core_v2_shadow"));
        }
    }

    #[test]
    fn a_brain_label_cannot_get_its_own_provider_list() {
        for name in ["brain_answer", "brain_own_chain"] {
            let own = format!(
                "{SHIPPED}\n[slots.{name}]\nprovider = \"anthropic_api\"\nmodel = \"claude-haiku-5-5\"\ntimeout_ms = 1000\nmax_tokens = 1\n"
            );
            assert!(
                matches!(GatewayConfig::parse(&own), Err(ConfigError::Invalid(_))),
                "{name}"
            );
        }
    }

    #[test]
    fn a_background_job_never_reaches_a_paid_provider() {
        let mut config: toml::Table = toml::from_str(SHIPPED).expect("toml");
        let rows = config["software"]["brain"]["providers"]
            .as_array_mut()
            .expect("provider rows");
        for row in rows.iter_mut() {
            let models = row
                .as_table_mut()
                .expect("row")
                .entry("label_models")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            models
                .as_table_mut()
                .expect("models")
                .entry("brain_forum_extract")
                .or_insert_with(|| "claude-sonnet-5-6".into());
        }
        rows.reverse();
        let text = toml::to_string(&config).expect("serialised config");
        let config = GatewayConfig::parse(&text).expect("config");
        let targets = config.targets(&config.slots["brain_forum_extract"]);
        assert!(!targets.is_empty());
        assert!(targets
            .iter()
            .all(|target| !config.providers[&target.provider].kind.is_paid()));
        assert!(order(&config, "brain_answer").contains(&"anthropic_api".to_owned()));
    }

    #[test]
    fn a_misspelled_provider_in_a_software_row_is_rejected() {
        for field in ["provider", "background_provider"] {
            let mut config: toml::Table = toml::from_str(SHIPPED).expect("toml");
            config["software"]["brain"]["providers"]
                .as_array_mut()
                .expect("provider rows")[0]
                .as_table_mut()
                .expect("row")
                .insert(field.to_owned(), "claude_plna".into());
            let text = toml::to_string(&config).expect("serialised config");
            assert!(
                matches!(GatewayConfig::parse(&text), Err(ConfigError::Invalid(_))),
                "{field}"
            );
        }
    }

    #[test]
    fn a_background_job_without_a_free_provider_is_not_served() {
        let mut config: toml::Table = toml::from_str(SHIPPED).expect("toml");
        config["software"]["brain"]["providers"]
            .as_array_mut()
            .expect("provider rows")
            .remove(0);
        let text = toml::to_string(&config).expect("serialised config");
        let config = GatewayConfig::parse(&text).expect("config");
        assert!(!config.slots.contains_key("brain_forum_extract"));
        assert!(!config.slots.contains_key("brain_forum_synthesis"));
        assert!(config.slots.contains_key("brain_answer"));
    }

    #[test]
    fn shipped_moderation_slots_do_not_queue_behind_brain_on_the_api() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        let config = GatewayConfig::parse(shipped).expect("shipped config");
        let brain_targets = config.targets(&config.slots["brain_answer"]);
        for name in ["moderation_text", "moderation_verify", "moderation_image"] {
            let slot = &config.slots[name];
            assert!(
                brain_targets
                    .iter()
                    .all(|target| target.provider != slot.provider),
                "{name}"
            );
            assert_eq!(
                config.providers[&slot.provider].kind,
                ProviderKind::AnthropicApi,
                "{name}"
            );
            assert_eq!(slot.model, "claude-haiku-5-5", "{name}");
            assert!(
                config.targets(slot).iter().all(|target| {
                    config.providers[&target.provider].kind != ProviderKind::AntigravityPlan
                }),
                "{name}"
            );
            assert!(
                config
                    .targets(slot)
                    .iter()
                    .all(|target| target.temperature.is_none()),
                "{name}: claude-haiku-5-5 rejects explicit temperature"
            );
            let fallback = &config.targets(slot)[1];
            assert!(fallback.queue_timeout.is_none(), "{name}");
            assert_eq!(
                config.providers[&fallback.provider].queue_timeout_ms, 300_000,
                "{name}"
            );
        }
    }

    #[test]
    fn shipped_forum_slots_have_their_own_pool_and_never_switch_model() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        let config = GatewayConfig::parse(shipped).expect("shipped config");
        for (name, model) in [
            ("brain_forum_extract", "claude-sonnet-5-6"),
            ("brain_forum_synthesis", "claude-opus-5-6"),
        ] {
            let targets = config.targets(&config.slots[name]);
            assert_eq!(targets.len(), 1, "{name}");
            assert_eq!(targets[0].model, model, "{name}");
            assert!(targets[0].temperature.is_none(), "{name}");
            let provider = &config.providers[&targets[0].provider];
            assert_eq!(provider.kind, ProviderKind::ClaudePlan, "{name}");
            assert!(
                config
                    .slots
                    .iter()
                    .filter(|(other, _)| !other.starts_with("brain_forum_"))
                    .flat_map(|(_, slot)| config.targets(slot))
                    .all(|target| target.provider != targets[0].provider),
                "{name}"
            );
        }
    }

    #[test]
    fn only_the_forum_slots_are_cancelled_at_shutdown() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        let config = GatewayConfig::parse(shipped).expect("shipped config");
        for (name, slot) in &config.slots {
            assert!(
                config
                    .targets(slot)
                    .iter()
                    .all(|target| target.cancel_on_shutdown == name.starts_with("brain_forum_")),
                "{name}"
            );
        }
    }

    #[test]
    fn the_shutdown_drain_is_optional_and_bounded() {
        let with = |millis: u64| {
            GatewayConfig::parse(&SAMPLE.replace(
                "max_request_bytes = 1048576",
                &format!("max_request_bytes = 1048576\nshutdown_drain_ms = {millis}"),
            ))
        };
        let unset = GatewayConfig::parse(SAMPLE).expect("config without a drain limit");
        assert_eq!(unset.shutdown_drain(), MAX_SHUTDOWN_DRAIN);
        assert_eq!(with(0).expect("zero").shutdown_drain(), Duration::ZERO);
        assert!(with(5000).is_ok());
        assert!(with(5001).is_err());
    }

    #[test]
    fn slot_temperature_outside_the_api_range_is_rejected() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        for bad in ["-0.1", "1.5"] {
            let broken = shipped.replacen(
                "[slots.moderation_text]\n",
                &format!("[slots.moderation_text]\ntemperature = {bad}\n"),
                1,
            );
            assert!(GatewayConfig::parse(&broken).is_err(), "{bad}");
        }
        let edge = shipped.replacen(
            "[slots.moderation_text]\n",
            "[slots.moderation_text]\ntemperature = 1.0\n",
            1,
        );
        assert!(GatewayConfig::parse(&edge).is_ok());
    }

    #[test]
    fn refresh_timeout_ms_is_validated_only_for_antigravity_plan() {
        let shipped = include_str!("../../../../../config/dl-ai-gateway.toml");
        let parsed = GatewayConfig::parse(shipped).expect("shipped config");
        assert_eq!(
            parsed.providers["antigravity_plan"].refresh_timeout_ms,
            Some(10_000)
        );
        let zero = shipped.replacen("refresh_timeout_ms = 10000", "refresh_timeout_ms = 0", 1);
        assert!(GatewayConfig::parse(&zero).is_err());
        let missing = shipped.replacen("refresh_timeout_ms = 10000\n", "", 1);
        assert!(GatewayConfig::parse(&missing).is_err());
        let foreign = shipped.replacen(
            "[providers.claude_plan]\n",
            "[providers.claude_plan]\nrefresh_timeout_ms = 10000\n",
            1,
        );
        assert!(GatewayConfig::parse(&foreign).is_err());
    }

    #[test]
    fn target_queue_timeout_ms_overrides_only_the_configured_target_and_rejects_zero() {
        let slots = "\n[slots.s]\nprovider = \"claude_plan\"\nmodel = \"m\"\ntimeout_ms = 5000\nqueue_timeout_ms = 250\nmax_tokens = 10\nfallback = [{ provider = \"codex_plan\", model = \"m\", queue_timeout_ms = 500 }, { provider = \"codex_plan\", model = \"m\" }]\n";
        let config = GatewayConfig::parse(&format!("{SAMPLE}{slots}")).expect("config");
        let queues: Vec<_> = config
            .targets(&config.slots["s"])
            .into_iter()
            .map(|target| target.queue_timeout)
            .collect();
        assert_eq!(
            queues,
            [
                Some(Duration::from_millis(250)),
                Some(Duration::from_millis(500)),
                None
            ]
        );
        for broken in [
            slots.replace("queue_timeout_ms = 250", "queue_timeout_ms = 0"),
            slots.replace("queue_timeout_ms = 500", "queue_timeout_ms = 0"),
        ] {
            assert!(
                GatewayConfig::parse(&format!("{SAMPLE}{broken}")).is_err(),
                "{broken}"
            );
        }
    }
}
