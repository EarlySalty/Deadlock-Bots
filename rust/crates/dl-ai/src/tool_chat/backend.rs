use async_trait::async_trait;

use super::types::{ToolChatRequest, ToolChatResponse, Usage};

pub const MIN_THINKING_TOKENS: u32 = 8_192;
pub const CLAUDE_MAX_OUTPUT_TOKENS: u32 = 128_000;
pub const ANTIGRAVITY_MAX_OUTPUT_TOKENS: u32 = 65_536;

pub fn output_token_limit(
    max_tokens: u32,
    extra_tokens: u32,
    max_output_tokens: u32,
) -> Option<u32> {
    (max_tokens > 0).then(|| {
        max_tokens
            .saturating_add(max_tokens.max(MIN_THINKING_TOKENS))
            .saturating_add(extra_tokens)
            .min(max_output_tokens)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Limit,
    Billing,
    Unavailable,
    Permanent,
    Busy,
    Overloaded,
    Timeout,
    InvalidRequest,
    InvalidOutput,
    Cancelled,
}

impl FailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Limit => "limit",
            Self::Billing => "billing",
            Self::Unavailable => "unavailable",
            Self::Permanent => "permanent",
            Self::Busy => "busy",
            Self::Overloaded => "overloaded",
            Self::Timeout => "timeout",
            Self::InvalidRequest => "invalid_request",
            Self::InvalidOutput => "invalid_output",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::Overloaded)
    }

    pub fn retryable_without_fallback(self) -> bool {
        matches!(self, Self::Overloaded | Self::Unavailable)
    }

    pub fn allows_fallback(self) -> bool {
        !matches!(self, Self::InvalidRequest | Self::Cancelled)
    }

    pub fn ledger_code(self) -> &'static str {
        match self {
            Self::Limit => "rate_limited",
            Self::Billing => "billing",
            Self::Unavailable | Self::Permanent => "transport",
            Self::Busy | Self::Overloaded => "busy",
            Self::Timeout => "timeout",
            Self::InvalidRequest => "invalid_request",
            Self::InvalidOutput => "invalid_output",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedReply {
    pub stop_reason: Option<&'static str>,
    pub model: String,
    pub usage: Option<Usage>,
    pub request_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UsageLimit {
    pub window: Option<String>,
    pub resets_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendError {
    pub kind: FailureKind,
    pub reason: &'static str,
    pub stopped: Option<Box<StoppedReply>>,
    pub usage_limit: Option<Box<UsageLimit>>,
}

impl BackendError {
    pub fn new(kind: FailureKind, reason: &'static str) -> Self {
        Self {
            kind,
            reason,
            stopped: None,
            usage_limit: None,
        }
    }

    pub fn usage_limit(limit: UsageLimit) -> Self {
        Self {
            kind: FailureKind::Limit,
            reason: "usage_limit",
            stopped: None,
            usage_limit: Some(Box::new(limit)),
        }
    }

    pub fn stopped(reason: &'static str, reply: StoppedReply) -> Self {
        Self {
            kind: FailureKind::InvalidOutput,
            reason,
            stopped: Some(Box::new(reply)),
            usage_limit: None,
        }
    }
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.kind.as_str(), self.reason)
    }
}

impl std::error::Error for BackendError {}

#[derive(Debug, Clone, PartialEq)]
pub struct CallTarget {
    pub model: String,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    pub effort: Option<String>,
}

#[async_trait]
pub trait ToolBackend: Send + Sync {
    async fn complete(
        &self,
        request: &ToolChatRequest,
        target: &CallTarget,
    ) -> Result<ToolChatResponse, BackendError>;

    fn records_own_usage(&self) -> bool {
        false
    }

    fn forwards_tool_choice(&self) -> bool {
        false
    }

    fn supports_forced_tool_choice(&self) -> bool {
        self.forwards_tool_choice()
    }

    fn supports_images(&self) -> bool {
        true
    }

    fn sent_max_tokens(&self, target: &CallTarget) -> Option<u32> {
        Some(target.max_tokens)
    }
}
