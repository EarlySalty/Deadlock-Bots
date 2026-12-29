use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};

use reqwest::header::HeaderValue;

use super::backend::{
    output_token_limit, BackendError, CallTarget, FailureKind, StoppedReply, ToolBackend,
    CLAUDE_MAX_OUTPUT_TOKENS,
};
use super::config::ConfigError;
use super::types::{
    ContentBlock, StopReason, ToolChatRequest, ToolChatResponse, ToolChoice, Usage,
};

const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

pub struct AnthropicHttpBackend {
    http: reqwest::Client,
    messages_url: String,
    api_key: Option<HeaderValue>,
    forwards_tool_choice: bool,
}

impl AnthropicHttpBackend {
    pub fn new(base_url: &str, timeout: Duration) -> Self {
        Self::build(base_url, timeout, None, false)
    }

    pub fn with_api_key(base_url: &str, timeout: Duration, key: &str) -> Result<Self, ConfigError> {
        let api_key = sensitive_header(key, "API key")?;
        Ok(Self::build(base_url, timeout, Some(api_key), true))
    }

    fn build(
        base_url: &str,
        timeout: Duration,
        api_key: Option<HeaderValue>,
        forwards_tool_choice: bool,
    ) -> Self {
        let http = crate::http_client_builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self {
            http,
            messages_url: format!("{}/messages", base_url.trim_end_matches('/')),
            api_key,
            forwards_tool_choice,
        }
    }

    fn request(&self, request: &ToolChatRequest, target: &CallTarget) -> reqwest::RequestBuilder {
        let builder = self
            .http
            .post(&self.messages_url)
            .header("anthropic-version", "2023-06-01")
            .json(&wire_request(request, target));
        match &self.api_key {
            Some(key) => builder.header("x-api-key", key.clone()),
            None => builder,
        }
    }
}

fn sensitive_header(value: &str, label: &str) -> Result<HeaderValue, ConfigError> {
    let mut header = HeaderValue::from_str(value.trim())
        .map_err(|_| ConfigError::Invalid(format!("{label} is not a valid header value")))?;
    header.set_sensitive(true);
    Ok(header)
}

fn sent_output_tokens(max_tokens: u32) -> u32 {
    output_token_limit(max_tokens, 0, CLAUDE_MAX_OUTPUT_TOKENS).unwrap_or(0)
}

pub fn wire_request(request: &ToolChatRequest, target: &CallTarget) -> Value {
    let mut body = json!({
        "model": target.model,
        "max_tokens": sent_output_tokens(target.max_tokens),
        "messages": request.messages,
    });
    if let Some(system) = request.system.wire() {
        body["system"] = system;
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools);
        if request.tool_choice != ToolChoice::Auto {
            body["tool_choice"] = json!(request.tool_choice);
        }
    }
    if let Some(schema) = &request.output_schema {
        body["output_config"] = json!({"format": {"type": "json_schema", "schema": schema}});
    }
    if let Some(temperature) = target.temperature {
        body["temperature"] = json!(temperature);
    }
    body
}

pub fn parse_response(body: &Value) -> Result<ToolChatResponse, BackendError> {
    let usage = serde_json::from_value::<Usage>(body["usage"].clone()).ok();
    let request_id = body["id"].as_str().map(str::to_owned);
    let model = body["model"].as_str().map(str::to_owned);
    match (&model, parse_output(body)) {
        (Some(model), Ok((content, stop_reason))) => Ok(ToolChatResponse {
            model: model.clone(),
            content,
            stop_reason,
            usage,
            request_id,
        }),
        (_, outcome) => Err(BackendError::stopped(
            outcome.err().unwrap_or("missing_model"),
            StoppedReply {
                stop_reason: unusable_stop(body),
                model: model.unwrap_or_default(),
                usage,
                request_id,
            },
        )),
    }
}

fn parse_output(body: &Value) -> Result<(Vec<ContentBlock>, StopReason), &'static str> {
    if let Some(stop_reason) = unusable_stop(body) {
        return Err(stop_reason);
    }
    let mut content = Vec::new();
    for block in body["content"].as_array().ok_or("missing_content")? {
        content.extend(parse_block(block)?);
    }
    let stop_reason = match body["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => StopReason::EndTurn,
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        _ => return Err("stop_reason"),
    };
    Ok((content, stop_reason))
}

fn parse_block(block: &Value) -> Result<Option<ContentBlock>, &'static str> {
    let field = |name| text_field(block, name).ok_or("content_block");
    match block["type"].as_str() {
        Some("thinking" | "redacted_thinking") => Ok(None),
        Some("text") => Ok(Some(ContentBlock::Text {
            text: field("text")?,
            cache_control: None,
        })),
        Some("tool_use") => Ok(Some(ContentBlock::ToolUse {
            id: field("id")?,
            name: field("name")?,
            input: block.get("input").cloned().ok_or("content_block")?,
            cache_control: None,
        })),
        _ => Err("unknown_block"),
    }
}

fn unusable_stop(body: &Value) -> Option<&'static str> {
    unusable_stop_reason(body["stop_reason"].as_str()?)
}

pub(super) fn unusable_stop_reason(stop_reason: &str) -> Option<&'static str> {
    match stop_reason {
        "refusal" => Some("refusal"),
        "schema_enforcement_failed" => Some("schema_enforcement_failed"),
        "model_context_window_exceeded" => Some("model_context_window_exceeded"),
        _ => None,
    }
}

fn text_field(block: &Value, field: &str) -> Option<String> {
    block[field].as_str().map(str::to_owned)
}

fn status_error(status: reqwest::StatusCode, body: &[u8]) -> BackendError {
    match status.as_u16() {
        429 => BackendError::new(FailureKind::Limit, "http_429"),
        529 => BackendError::new(FailureKind::Unavailable, "http_529"),
        400 | 402 | 403 if is_billing_error(body) => {
            BackendError::new(FailureKind::Billing, "billing")
        }
        402 => BackendError::new(FailureKind::Billing, "billing"),
        401 | 403 => BackendError::new(FailureKind::Permanent, "http_auth"),
        408 | 500..=599 => BackendError::new(FailureKind::Unavailable, "http_status"),
        400..=499 => BackendError::new(FailureKind::InvalidRequest, "http_4xx"),
        _ => BackendError::new(FailureKind::Permanent, "http_status"),
    }
}

fn is_billing_error(body: &[u8]) -> bool {
    let Ok(body) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let error = &body["error"];
    if error["type"].as_str() == Some("billing_error") {
        return true;
    }
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    [
        "credit balance",
        "billing",
        "spend limit",
        "usage limit",
        "budget",
    ]
    .iter()
    .any(|marker| message.contains(marker))
}

fn sanitize_error_snippet(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(240)
        .collect::<String>()
        .trim()
        .to_string()
}

fn extract_anthropic_error_summary(body: &[u8]) -> (String, String) {
    if let Ok(parsed) = serde_json::from_slice::<Value>(body) {
        let error = &parsed["error"];
        let kind = error["type"]
            .as_str()
            .map(sanitize_error_snippet)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let message = error["message"]
            .as_str()
            .map(sanitize_error_snippet)
            .unwrap_or_default();
        return (kind, message);
    }
    let text = sanitize_error_snippet(&String::from_utf8_lossy(body));
    ("raw".to_string(), text)
}

async fn bounded_body(mut response: reqwest::Response) -> Result<Vec<u8>, BackendError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| BackendError::new(FailureKind::Unavailable, "body_transport"))?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(BackendError::new(
                FailureKind::InvalidOutput,
                "body_too_large",
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[async_trait]
impl ToolBackend for AnthropicHttpBackend {
    fn forwards_tool_choice(&self) -> bool {
        self.forwards_tool_choice
    }

    fn sent_max_tokens(&self, target: &CallTarget) -> Option<u32> {
        Some(sent_output_tokens(target.max_tokens))
    }

    async fn complete(
        &self,
        request: &ToolChatRequest,
        target: &CallTarget,
    ) -> Result<ToolChatResponse, BackendError> {
        request
            .check_cache_markers()
            .map_err(|reason| BackendError::new(FailureKind::InvalidRequest, reason))?;
        let response = self
            .request(request, target)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    BackendError::new(FailureKind::Timeout, "http_timeout")
                } else {
                    BackendError::new(FailureKind::Unavailable, "transport")
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            let body = bounded_body(response).await.unwrap_or_default();
            let (error_type, error_message) = extract_anthropic_error_summary(&body);
            tracing::warn!(
                status = status.as_u16(),
                model = %target.model,
                error_type = %error_type,
                error_message = %error_message,
                "Anthropic API HTTP error"
            );
            return Err(status_error(status, &body));
        }
        let body = bounded_body(response).await?;
        let body: Value = serde_json::from_slice(&body)
            .map_err(|_| BackendError::new(FailureKind::InvalidOutput, "invalid_json"))?;
        parse_response(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_chat::types::{
        CacheControl, CacheKind, CacheTtl, SystemBlock, SystemPrompt, ToolSpec,
    };

    #[test]
    fn messages_response_maps_blocks_stop_reason_and_usage() {
        let parsed = parse_response(&json!({
            "id": "msg_1", "model": "m", "stop_reason": "tool_use",
            "content": [
                {"type": "thinking", "thinking": "x", "signature": "s"},
                {"type": "text", "text": "a", "citations": null},
                {"type": "tool_use", "id": "t1", "name": "n", "input": {}, "caller": {"type": "direct"}}
            ],
            "usage": {"input_tokens": 3, "output_tokens": 4}
        }))
        .expect("parsed");
        assert_eq!(parsed.stop_reason, StopReason::ToolUse);
        assert_eq!(parsed.content.len(), 2);
        assert_eq!(parsed.usage.map(|u| u.output_tokens), Some(4));
    }

    #[test]
    fn a_billed_reply_without_usable_output_keeps_its_reason_model_and_usage() {
        for stop_reason in [
            "refusal",
            "schema_enforcement_failed",
            "model_context_window_exceeded",
        ] {
            let error = parse_response(&json!({
                "id": "msg_1", "model": "claude-opus-5-6", "stop_reason": stop_reason,
                "stop_details": null, "content": [],
                "usage": {"input_tokens": 3, "output_tokens": 4}
            }))
            .expect_err("unusable reply");
            assert_eq!(error.kind, FailureKind::InvalidOutput);
            assert_eq!(error.reason, stop_reason);
            let stopped = error.stopped.expect("stopped reply");
            assert_eq!(stopped.stop_reason, Some(stop_reason));
            assert_eq!(stopped.model, "claude-opus-5-6");
            assert_eq!(stopped.usage.map(|usage| usage.output_tokens), Some(4));
            assert_eq!(stopped.request_id.as_deref(), Some("msg_1"));
        }
    }

    #[test]
    fn a_billed_reply_the_parser_rejects_keeps_its_model_and_usage() {
        let text = json!([{"type": "text", "text": "a"}]);
        for (model, content, stop_reason, reason) in [
            (
                json!("m"),
                json!([{"type": "new"}]),
                "end_turn",
                "unknown_block",
            ),
            (
                json!("m"),
                json!([{"type": "text"}]),
                "end_turn",
                "content_block",
            ),
            (json!("m"), json!(null), "end_turn", "missing_content"),
            (json!("m"), text.clone(), "new_reason", "stop_reason"),
            (json!(null), text, "end_turn", "missing_model"),
        ] {
            let error = parse_response(&json!({
                "id": "msg_1", "model": model, "stop_reason": stop_reason,
                "content": content, "usage": {"input_tokens": 3, "output_tokens": 4}
            }))
            .expect_err("unusable reply");
            assert_eq!(error.kind, FailureKind::InvalidOutput);
            assert_eq!(error.reason, reason);
            let stopped = error.stopped.expect("reply details");
            assert_eq!(stopped.stop_reason, None, "{reason}");
            assert_eq!(stopped.model, model.as_str().unwrap_or_default());
            assert_eq!(stopped.usage.map(|usage| usage.output_tokens), Some(4));
            assert_eq!(stopped.request_id.as_deref(), Some("msg_1"));
        }
    }

    #[test]
    fn api_failures_that_another_provider_can_serve_allow_fallback() {
        let billing = br#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#;
        for (status, body) in [
            (429, &b""[..]),
            (529, b""),
            (500, b""),
            (503, b""),
            (401, b""),
            (400, billing),
            (400, br#"{"error":{"type":"billing_error","message":"x"}}"#),
        ] {
            let status = reqwest::StatusCode::from_u16(status).expect("status");
            assert!(
                status_error(status, body).kind.allows_fallback(),
                "{status}"
            );
        }
        let invalid =
            br#"{"error":{"type":"invalid_request_error","message":"max_tokens too large"}}"#;
        assert_eq!(
            status_error(reqwest::StatusCode::BAD_REQUEST, invalid).kind,
            FailureKind::InvalidRequest
        );
        for (status, body, code) in [
            (400, &billing[..], "billing"),
            (
                402,
                br#"{"error":{"type":"billing_error","message":"x"}}"#,
                "billing",
            ),
            (429, b"", "rate_limited"),
        ] {
            let status = reqwest::StatusCode::from_u16(status).expect("status");
            assert_eq!(
                status_error(status, body).kind.ledger_code(),
                code,
                "{status}"
            );
        }
        for code in [408, 500, 502, 503, 504, 529] {
            let status = reqwest::StatusCode::from_u16(code).expect("status");
            let error = status_error(status, b"");
            assert_eq!(error.kind, FailureKind::Unavailable, "{code}");
            assert!(!error.kind.retryable(), "{code}");
            assert!(error.kind.retryable_without_fallback(), "{code}");
        }
        for (code, body) in [
            (302, &b""[..]),
            (400, b""),
            (401, b""),
            (402, b""),
            (403, b""),
            (404, b""),
            (405, b""),
            (429, b""),
            (400, billing),
        ] {
            let status = reqwest::StatusCode::from_u16(code).expect("status");
            let error = status_error(status, body);
            assert!(!error.kind.retryable(), "{code}");
            assert!(!error.kind.retryable_without_fallback(), "{code}");
        }
    }

    fn plain_request(output_schema: Option<Value>) -> ToolChatRequest {
        ToolChatRequest {
            system: "sys".into(),
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: Default::default(),
            max_tokens: None,
            output_schema,
        }
    }

    #[test]
    fn wire_request_adds_output_config_only_when_schema_is_set() {
        let target = CallTarget {
            model: "m".into(),
            max_tokens: 7,
            temperature: None,
            effort: None,
        };
        let schema = json!({"type": "object", "properties": {"answer": {"type": "string"}}, "required": ["answer"], "additionalProperties": false});
        let body = wire_request(&plain_request(Some(schema.clone())), &target);
        assert_eq!(body["output_config"]["format"]["type"], "json_schema");
        assert_eq!(body["output_config"]["format"]["schema"], schema);
        assert_eq!(body["system"], "sys");
        let plain = wire_request(&plain_request(None), &target);
        assert!(plain.get("output_config").is_none());
        assert!(plain.get("temperature").is_none());
        let pinned = CallTarget {
            temperature: Some(0.0),
            ..target
        };
        assert_eq!(
            wire_request(&plain_request(None), &pinned)["temperature"],
            json!(0.0)
        );
    }

    #[test]
    fn tool_choice_maps_to_the_anthropic_wire_only_when_it_is_not_auto() {
        let target = CallTarget {
            model: "m".into(),
            max_tokens: 7,
            temperature: None,
            effort: None,
        };
        let tool = |name: &str| ToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            cache_control: None,
        };
        let with = |tool_choice: ToolChoice, tools: Vec<ToolSpec>| ToolChatRequest {
            tools,
            tool_choice,
            ..plain_request(None)
        };
        let wire = |request: &ToolChatRequest| wire_request(request, &target);
        assert!(wire(&with(ToolChoice::Auto, vec![tool("a")]))
            .get("tool_choice")
            .is_none());
        for (choice, expected) in [
            (ToolChoice::None, json!({"type": "none"})),
            (ToolChoice::Any, json!({"type": "any"})),
            (
                ToolChoice::Tool { name: "a".into() },
                json!({"type": "tool", "name": "a"}),
            ),
        ] {
            let body = wire(&with(choice.clone(), vec![tool("a")]));
            assert_eq!(body["tool_choice"], expected);
            assert_eq!(body["tools"][0]["name"], "a");
            assert!(wire(&with(choice, Vec::new())).get("tool_choice").is_none());
        }
    }

    #[test]
    fn system_blocks_keep_their_cache_control_on_the_anthropic_wire() {
        let target = CallTarget {
            model: "m".into(),
            max_tokens: 7,
            temperature: None,
            effort: None,
        };
        let request = ToolChatRequest {
            system: SystemPrompt::Blocks(vec![
                SystemBlock::Text {
                    text: "persona".into(),
                    cache_control: Some(CacheControl {
                        kind: CacheKind::Ephemeral,
                        ttl: Some(CacheTtl::OneHour),
                    }),
                },
                SystemBlock::Text {
                    text: "per request".into(),
                    cache_control: None,
                },
            ]),
            ..plain_request(None)
        };
        assert_eq!(
            wire_request(&request, &target)["system"],
            json!([
                {"type": "text", "text": "persona", "cache_control": {"type": "ephemeral", "ttl": "1h"}},
                {"type": "text", "text": "per request"}
            ])
        );
    }

    #[test]
    fn only_the_direct_api_backend_forwards_tool_choice() {
        let local = AnthropicHttpBackend::new("http://127.0.0.1:1/v1", Duration::from_secs(1));
        assert!(!local.forwards_tool_choice());
        let direct = AnthropicHttpBackend::with_api_key(
            "https://api.example/v1",
            Duration::from_secs(1),
            "sk-test",
        )
        .expect("backend");
        assert!(direct.forwards_tool_choice());
    }

    #[test]
    fn api_key_backend_sends_key_and_version_headers() {
        let backend = AnthropicHttpBackend::with_api_key(
            "https://api.example/v1/",
            Duration::from_secs(5),
            "sk-test",
        )
        .expect("backend");
        let request = ToolChatRequest {
            system: "".into(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: None,
            tool_choice: Default::default(),
            output_schema: None,
        };
        let target = CallTarget {
            model: "m".into(),
            max_tokens: 1,
            temperature: None,
            effort: None,
        };
        let built = backend.request(&request, &target).build().expect("request");
        assert_eq!(built.url().as_str(), "https://api.example/v1/messages");
        assert_eq!(built.headers()["anthropic-version"], "2023-06-01");
        let key = &built.headers()["x-api-key"];
        assert_eq!(key, "sk-test");
        assert!(key.is_sensitive());
        assert!(!format!("{:?}", built.headers()).contains("sk-test"));
        assert!(built.headers().get("anthropic-workspace-id").is_none());
    }

    #[test]
    fn wire_request_adds_thinking_reserve_up_to_the_model_limit() {
        let backend = AnthropicHttpBackend::new("http://127.0.0.1:1/v1", Duration::from_secs(1));
        for (asked, expected) in [
            (0, 0),
            (1_216, 9_408),
            (16_384, 32_768),
            (100_000, 128_000),
            (u32::MAX, 128_000),
        ] {
            let target = CallTarget {
                model: "claude-haiku-5-5".into(),
                max_tokens: asked,
                temperature: None,
                effort: None,
            };
            assert_eq!(
                wire_request(&plain_request(None), &target)["max_tokens"],
                json!(expected),
                "{asked}"
            );
            assert_eq!(backend.sent_max_tokens(&target), Some(expected), "{asked}");
        }
    }
}
