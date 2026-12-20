use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ContentBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        content: ToolResultContent,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Image {
        source: ImageSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultContent {
    Text(String),
    Blocks(Vec<ResultBlock>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResultBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SystemPrompt {
    Text(String),
    Blocks(Vec<SystemBlock>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SystemBlock {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheKind {
    Ephemeral,
    #[serde(other)]
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CacheTtl {
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "1h")]
    OneHour,
    #[serde(other)]
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheControl {
    #[serde(rename = "type")]
    pub kind: CacheKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<CacheTtl>,
}

pub const MAX_CACHE_BREAKPOINTS: usize = 4;

type Marker = (Option<CacheControl>, bool);

impl CacheControl {
    pub const fn ephemeral() -> Self {
        Self {
            kind: CacheKind::Ephemeral,
            ttl: None,
        }
    }

    fn lifetime(self) -> Result<CacheTtl, &'static str> {
        if self.kind != CacheKind::Ephemeral {
            return Err("cache_control type must be \"ephemeral\"");
        }
        match self.ttl {
            None | Some(CacheTtl::FiveMinutes) => Ok(CacheTtl::FiveMinutes),
            Some(CacheTtl::OneHour) => Ok(CacheTtl::OneHour),
            Some(CacheTtl::Unsupported) => Err("cache_control ttl must be \"5m\" or \"1h\""),
        }
    }
}

impl Default for ToolResultContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<&str> for ToolResultContent {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl ToolResultContent {
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .map(|ResultBlock::Text { text, .. }| text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    fn markers(&self) -> Vec<Marker> {
        match self {
            Self::Text(_) => Vec::new(),
            Self::Blocks(blocks) => blocks
                .iter()
                .map(
                    |ResultBlock::Text {
                         text,
                         cache_control,
                     }| (*cache_control, text.is_empty()),
                )
                .collect(),
        }
    }
}

impl Default for SystemPrompt {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<&str> for SystemPrompt {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

impl From<String> for SystemPrompt {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl SystemPrompt {
    pub fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Blocks(blocks) => blocks
                .iter()
                .map(|SystemBlock::Text { text, .. }| text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        }
    }

    pub fn wire(&self) -> Option<Value> {
        match self {
            Self::Text(text) if text.is_empty() => None,
            Self::Text(text) => Some(Value::String(text.clone())),
            Self::Blocks(blocks) => {
                let kept: Vec<&SystemBlock> = blocks
                    .iter()
                    .filter(|SystemBlock::Text { text, .. }| !text.is_empty())
                    .collect();
                if kept.is_empty() {
                    None
                } else {
                    serde_json::to_value(kept).ok()
                }
            }
        }
    }

    fn markers(&self) -> Vec<Marker> {
        match self {
            Self::Text(_) => Vec::new(),
            Self::Blocks(blocks) => blocks
                .iter()
                .map(
                    |SystemBlock::Text {
                         text,
                         cache_control,
                     }| (*cache_control, text.is_empty()),
                )
                .collect(),
        }
    }
}

impl ContentBlock {
    fn markers(&self) -> Vec<Marker> {
        match self {
            Self::Text {
                text,
                cache_control,
            } => vec![(*cache_control, text.is_empty())],
            Self::ToolUse { cache_control, .. } | Self::Image { cache_control, .. } => {
                vec![(*cache_control, false)]
            }
            Self::ToolResult {
                content,
                cache_control,
                ..
            } => content
                .markers()
                .into_iter()
                .chain(std::iter::once((*cache_control, false)))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSourceKind {
    Base64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSource {
    #[serde(rename = "type")]
    pub kind: ImageSourceKind,
    pub media_type: String,
    pub data: String,
}

impl std::fmt::Debug for ImageSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ImageSource")
            .field("media_type", &self.media_type)
            .field("data_len", &self.data.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(deserialize_with = "message_content")]
    pub content: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_control: Option<CacheControl>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoice {
    #[default]
    Auto,
    None,
    Any,
    Tool {
        name: String,
    },
}

impl ToolChoice {
    pub fn forces_tool(&self) -> bool {
        matches!(self, Self::Any | Self::Tool { .. })
    }

    pub fn check_against(&self, tools: &[ToolSpec]) -> Result<(), &'static str> {
        match self {
            Self::Any if tools.is_empty() => Err("tool_choice any needs at least one tool"),
            Self::Tool { name } if !tools.iter().any(|tool| &tool.name == name) => {
                Err("tool_choice names a tool that is not in tools")
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolChatRequest {
    pub system: SystemPrompt,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: ToolChoice,
    pub max_tokens: Option<u32>,
    pub output_schema: Option<Value>,
}

impl ToolChatRequest {
    pub fn has_images(&self) -> bool {
        self.messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|block| matches!(block, ContentBlock::Image { .. }))
    }

    pub fn check_cache_markers(&self) -> Result<(), &'static str> {
        let markers: Vec<(CacheControl, bool)> = self
            .tools
            .iter()
            .map(|tool| (tool.cache_control, false))
            .chain(self.system.markers())
            .chain(
                self.messages
                    .iter()
                    .flat_map(|message| message.content.iter().flat_map(ContentBlock::markers)),
            )
            .filter_map(|(marker, empty)| marker.map(|marker| (marker, empty)))
            .collect();
        if markers.len() > MAX_CACHE_BREAKPOINTS {
            return Err("at most 4 cache_control breakpoints are allowed per request");
        }
        let mut longest_allowed = CacheTtl::OneHour;
        for (marker, empty) in markers {
            if empty {
                return Err("cache_control cannot be set on an empty text block");
            }
            let lifetime = marker.lifetime()?;
            if lifetime > longest_allowed {
                return Err(
                    "a cache_control with ttl \"1h\" must not follow a 5m breakpoint (tools, system, messages order)",
                );
            }
            longest_allowed = lifetime;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    ToolUse,
    MaxTokens,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_creation_input_tokens: u64,
    #[serde(default)]
    pub cache_read_input_tokens: u64,
}

impl Usage {
    pub fn total_input(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_creation_input_tokens)
            .saturating_add(self.cache_read_input_tokens)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolChatResponse {
    pub model: String,
    pub content: Vec<ContentBlock>,
    pub stop_reason: StopReason,
    pub usage: Option<Usage>,
    pub request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum MessageContent {
    Text(String),
    Blocks(Vec<ContentBlock>),
}

fn message_content<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ContentBlock>, D::Error> {
    Ok(match MessageContent::deserialize(deserializer)? {
        MessageContent::Text(text) => vec![ContentBlock::Text {
            text,
            cache_control: None,
        }],
        MessageContent::Blocks(blocks) => blocks,
    })
}
