mod anthropic_http;
mod antigravity_plan;
mod backend;
mod chat_backend;
mod claude_plan;
mod claude_reply;
mod config;
mod emulation;
mod router;
mod types;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub use anthropic_http::{parse_response, wire_request, AnthropicHttpBackend};
pub use antigravity_plan::AntigravityPlanBackend;
pub use backend::{
    output_token_limit, BackendError, CallTarget, FailureKind, StoppedReply, ToolBackend,
    UsageLimit, ANTIGRAVITY_MAX_OUTPUT_TOKENS, CLAUDE_MAX_OUTPUT_TOKENS, MIN_THINKING_TOKENS,
};
pub use chat_backend::ChatProviderBackend;
pub use claude_plan::ClaudePlanBackend;
pub use config::{
    ConfigError, FallbackConfig, GatewayConfig, ProviderConfig, ProviderKind, SlotConfig, Target,
    MAX_SHUTDOWN_DRAIN,
};
pub use router::{
    LedgerEntry, LedgerOutcome, PostgresLedger, ProviderHandle, RouteError, Routed, SlotRouter,
    UsageLedger, SHUTDOWN_CLOSE_BUDGET,
};
pub use types::{
    CacheControl, CacheKind, CacheTtl, ContentBlock, ImageSource, ImageSourceKind, Message,
    ResultBlock, Role, StopReason, SystemBlock, SystemPrompt, ToolChatRequest, ToolChatResponse,
    ToolChoice, ToolResultContent, ToolSpec, Usage, MAX_CACHE_BREAKPOINTS,
};

use crate::{ChatProvider, OpenAiChatProvider, RetryConfig};

const ANTHROPIC_API_BASE_URL: &str = "https://api.anthropic.com/v1";

fn retry(timeout_ms: Option<u64>) -> RetryConfig {
    RetryConfig {
        request_timeout: Duration::from_millis(timeout_ms.unwrap_or(60_000)),
        max_retries: 0,
        ..RetryConfig::default()
    }
}

fn backend(
    name: &str,
    provider: &ProviderConfig,
    lookup: &impl Fn(&str) -> Option<String>,
) -> Result<Arc<dyn ToolBackend>, ConfigError> {
    let missing = |field: &str| ConfigError::Invalid(format!("provider {name} needs {field}"));
    Ok(match provider.kind {
        ProviderKind::ClaudePlan => Arc::new(ClaudePlanBackend::new(
            provider
                .claude_bin
                .clone()
                .ok_or_else(|| missing("claude_bin"))?,
            provider
                .work_dir
                .clone()
                .ok_or_else(|| missing("work_dir"))?,
            provider
                .max_output_bytes
                .ok_or_else(|| missing("max_output_bytes"))?,
        )),
        ProviderKind::AntigravityPlan => Arc::new(
            AntigravityPlanBackend::new(
                provider.agy_bin.clone().ok_or_else(|| missing("agy_bin"))?,
                provider
                    .work_dir
                    .clone()
                    .ok_or_else(|| missing("work_dir"))?,
                provider
                    .max_output_bytes
                    .ok_or_else(|| missing("max_output_bytes"))?,
                provider.effort.clone(),
                antigravity_plan::load_skills(name, &provider.skill_files)?,
            )
            .with_refresh_timeout(provider.refresh_timeout_ms.map(Duration::from_millis)),
        ),
        ProviderKind::CodexPlan => Arc::new(AnthropicHttpBackend::new(
            provider
                .base_url
                .as_deref()
                .ok_or_else(|| missing("base_url"))?,
            Duration::from_millis(provider.request_timeout_ms.unwrap_or(60_000)),
        )),
        ProviderKind::AnthropicApi => {
            let key_name = provider
                .api_key_env
                .as_deref()
                .ok_or_else(|| missing("api_key_env"))?;
            let key = lookup(key_name)
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| missing("its API key in the environment"))?;
            if provider.ignored_workspace_id_env.is_some() {
                tracing::warn!(
                    provider = %name,
                    "workspace_id_env is ignored, the API key alone selects the workspace"
                );
            }
            Arc::new(AnthropicHttpBackend::with_api_key(
                provider
                    .base_url
                    .as_deref()
                    .unwrap_or(ANTHROPIC_API_BASE_URL),
                Duration::from_millis(
                    provider
                        .request_timeout_ms
                        .ok_or_else(|| missing("request_timeout_ms"))?,
                ),
                &key,
            )?)
        }
        ProviderKind::Fireworks => {
            let chat =
                OpenAiChatProvider::from_fireworks_env(lookup, retry(provider.request_timeout_ms))
                    .map_err(|_| missing("a Fireworks API key in the environment"))?;
            Arc::new(ChatProviderBackend::new(
                chat as Arc<dyn ChatProvider>,
                true,
            ))
        }
        ProviderKind::OpenaiCompatible => {
            let key_name = provider
                .api_key_env
                .as_deref()
                .ok_or_else(|| missing("api_key_env"))?;
            let key = lookup(key_name)
                .filter(|key| !key.trim().is_empty())
                .ok_or_else(|| missing("its API key in the environment"))?;
            let chat = OpenAiChatProvider::new_with_retry(
                provider
                    .base_url
                    .clone()
                    .ok_or_else(|| missing("base_url"))?,
                key,
                String::new(),
                retry(provider.request_timeout_ms),
            );
            Arc::new(ChatProviderBackend::new(
                chat as Arc<dyn ChatProvider>,
                false,
            ))
        }
    })
}

pub fn build_router(
    config: &GatewayConfig,
    lookup: impl Fn(&str) -> Option<String>,
    ledger: Arc<dyn UsageLedger>,
) -> Result<SlotRouter, ConfigError> {
    let mut providers = BTreeMap::new();
    for (name, provider) in &config.providers {
        providers.insert(
            name.clone(),
            ProviderHandle::new(
                backend(name, provider, &lookup)?,
                provider.concurrency,
                Duration::from_millis(provider.queue_timeout_ms),
            ),
        );
    }
    let slots = config
        .slots
        .iter()
        .map(|(name, slot)| (name.clone(), config.targets(slot)))
        .collect();
    Ok(SlotRouter::new(slots, providers, ledger))
}
