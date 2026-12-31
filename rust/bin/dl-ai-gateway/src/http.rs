use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dl_ai::tool_chat::{
    FailureKind, Message, RouteError, Routed, SlotRouter, StopReason, SystemPrompt,
    ToolChatRequest, ToolChoice, ToolSpec,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::Instrument;

pub const SLOT_HEADER: &str = "x-dl-ai-slot";
pub const TIMEOUT_HEADER: &str = "x-dl-ai-timeout-ms";
pub const PROVIDER_TIMEOUT_HEADER: &str = "x-dl-ai-provider-timeout-ms";

static MESSAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Deserialize)]
struct WireRequest {
    max_tokens: Option<u32>,
    #[serde(default)]
    system: Option<SystemPrompt>,
    messages: Vec<Message>,
    #[serde(default)]
    tools: Vec<ToolSpec>,
    #[serde(default)]
    tool_choice: Option<ToolChoice>,
    #[serde(default)]
    stream: bool,
    #[serde(default)]
    slot: Option<String>,
    #[serde(default)]
    output_schema: Option<Value>,
    #[serde(default)]
    cache_control: Option<Value>,
}

pub fn app(router: Arc<SlotRouter>, max_request_bytes: usize) -> Router {
    Router::new()
        .route("/v1/messages", post(messages))
        .route("/healthz", get(health))
        .layer(DefaultBodyLimit::max(max_request_bytes))
        .with_state(router)
}

async fn health(State(router): State<Arc<SlotRouter>>) -> Json<Value> {
    Json(json!({"ok": true, "slots": router.slot_names()}))
}

fn error(status: StatusCode, kind: &str, message: &str) -> Response {
    error_reply(status, json!({"type": kind, "message": message}))
}

fn error_reply(status: StatusCode, detail: Value) -> Response {
    (status, Json(json!({"type": "error", "error": detail}))).into_response()
}

fn invalid(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, "invalid_request_error", message)
}

fn slot_of(headers: &HeaderMap, body: Option<&str>) -> Result<String, &'static str> {
    let header = match headers.get(SLOT_HEADER) {
        Some(value) => Some(value.to_str().map_err(|_| "slot header is not text")?),
        None => None,
    };
    match (header, body) {
        (Some(header), Some(body)) if header != body => Err("slot header and slot field disagree"),
        (Some(slot), _) | (None, Some(slot)) => Ok(slot.to_owned()),
        (None, None) => Err("slot is required (x-dl-ai-slot header or slot field)"),
    }
}

fn budget_of(headers: &HeaderMap, name: &str) -> Result<Option<Duration>, &'static str> {
    let Some(value) = headers.get(name) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(|millis| Some(Duration::from_millis(millis)))
        .ok_or("timeout header must be a positive number of milliseconds")
}

fn into_request(wire: WireRequest) -> Result<ToolChatRequest, &'static str> {
    if wire.stream {
        return Err("streaming is not supported");
    }
    if wire.messages.is_empty() {
        return Err("messages must not be empty");
    }
    let tool_choice = wire.tool_choice.unwrap_or_default();
    tool_choice.check_against(&wire.tools)?;
    if wire.cache_control.is_some() {
        return Err("top-level cache_control is not supported; mark the content blocks instead");
    }
    let request = ToolChatRequest {
        system: wire.system.unwrap_or_default(),
        messages: wire.messages,
        tools: wire.tools,
        tool_choice,
        max_tokens: wire.max_tokens,
        output_schema: wire.output_schema,
    };
    request.check_cache_markers()?;
    Ok(request)
}

fn seconds_until(resets_at: u64) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    resets_at.checked_sub(now).filter(|seconds| *seconds > 0)
}

fn failure_response(failure: RouteError) -> Response {
    match failure {
        RouteError::UnknownSlot => invalid("unknown slot"),
        RouteError::Failed { last, .. } => {
            let (status, kind) = match last.kind {
                FailureKind::Limit | FailureKind::Billing => {
                    (StatusCode::TOO_MANY_REQUESTS, "rate_limit_error")
                }
                FailureKind::Busy | FailureKind::Overloaded => (
                    StatusCode::from_u16(529).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                    "overloaded_error",
                ),
                FailureKind::Timeout => (StatusCode::GATEWAY_TIMEOUT, "timeout_error"),
                FailureKind::InvalidRequest => (StatusCode::BAD_REQUEST, "invalid_request_error"),
                FailureKind::Unavailable | FailureKind::Permanent | FailureKind::Cancelled => {
                    (StatusCode::SERVICE_UNAVAILABLE, "api_error")
                }
                FailureKind::InvalidOutput => (StatusCode::BAD_GATEWAY, "api_error"),
            };
            let mut detail = json!({"type": kind, "message": last.to_string()});
            if let Some(reply) = &last.stopped {
                detail["stop_reason"] = json!(reply.stop_reason);
                detail["model"] = json!(reply.model);
                detail["usage"] = json!(reply.usage);
            }
            let mut retry_after = None;
            if let Some(limit) = &last.usage_limit {
                detail["usage_limit"] = json!({
                    "window": limit.window,
                    "resets_at": limit.resets_at,
                });
                retry_after = limit.resets_at.and_then(seconds_until);
            }
            let mut reply = error_reply(status, detail);
            if let Some(seconds) = retry_after {
                reply
                    .headers_mut()
                    .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
            }
            reply
        }
    }
}

fn message_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let counter = MESSAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("msg_gw{nanos:x}{counter:x}")
}

fn success_response(slot: &str, routed: Routed, observation_id: &str) -> Response {
    let response = routed.response;
    let usage = response.usage.unwrap_or_default();
    let stop_reason = match response.stop_reason {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
    };
    let mut reply = Json(json!({
        "id": observation_id,
        "type": "message",
        "role": "assistant",
        "model": response.model,
        "content": response.content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": usage,
    }))
    .into_response();
    let headers = reply.headers_mut();
    for (name, value) in [
        (SLOT_HEADER, slot.to_owned()),
        ("x-dl-ai-provider", routed.provider),
        ("x-dl-ai-attempts", routed.attempts.to_string()),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    }
    reply
}

async fn messages(
    State(router): State<Arc<SlotRouter>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let wire: WireRequest = match serde_json::from_slice(&body) {
        Ok(wire) => wire,
        Err(_) => return invalid("body is not a supported Messages request"),
    };
    let slot = match slot_of(&headers, wire.slot.as_deref()) {
        Ok(slot) => slot,
        Err(reason) => return invalid(reason),
    };
    let request = match into_request(wire) {
        Ok(request) => request,
        Err(reason) => return invalid(reason),
    };
    let budget = match budget_of(&headers, TIMEOUT_HEADER) {
        Ok(budget) => budget,
        Err(reason) => return invalid(reason),
    };
    let provider_cap = match budget_of(&headers, PROVIDER_TIMEOUT_HEADER) {
        Ok(provider_cap) => provider_cap,
        Err(reason) => return invalid(reason),
    };
    let started = Instant::now();
    let observation_id = message_id();
    let span =
        tracing::info_span!("ai_gateway_call", gateway_observation = %observation_id, slot = %slot);
    let outcome = router
        .complete_capped(&slot, &request, budget, provider_cap)
        .instrument(span)
        .await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut response = match outcome {
        Ok(routed) => {
            let usage = routed.response.usage.unwrap_or_default();
            tracing::info!(
                gateway_observation = %observation_id,
                slot = %slot,
                provider = %routed.provider,
                attempts = routed.attempts,
                tools = request.tools.len(),
                latency_ms,
                usage_reported = routed.response.usage.is_some(),
                input_tokens = usage.input_tokens,
                output_tokens = usage.output_tokens,
                cache_creation_input_tokens = usage.cache_creation_input_tokens,
                cache_read_input_tokens = usage.cache_read_input_tokens,
                "AI_GATEWAY_SERVED"
            );
            success_response(&slot, routed, &observation_id)
        }
        Err(failure) => {
            tracing::warn!(gateway_observation = %observation_id, slot = %slot, latency_ms, failure = ?failure, "AI_GATEWAY_FAILED");
            failure_response(failure)
        }
    };
    if let Ok(value) = HeaderValue::from_str(&observation_id) {
        response
            .headers_mut()
            .insert("x-dl-ai-observation-id", value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::Request;
    use dl_ai::tool_chat::{
        BackendError, CallTarget, ContentBlock, LedgerEntry, LedgerOutcome, ProviderHandle,
        StoppedReply, Target, ToolBackend, ToolChatResponse, Usage, UsageLedger, UsageLimit,
    };
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct ToolThenAnswer {
        seen: Mutex<Vec<ToolChatRequest>>,
    }

    #[async_trait]
    impl ToolBackend for ToolThenAnswer {
        fn forwards_tool_choice(&self) -> bool {
            true
        }

        async fn complete(
            &self,
            request: &ToolChatRequest,
            target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            if let Ok(mut seen) = self.seen.lock() {
                seen.push(request.clone());
            }
            let has_result = request.messages.iter().any(|message| {
                message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
            });
            let (content, stop_reason) = if has_result {
                (
                    vec![ContentBlock::Text {
                        text: "done".into(),
                        cache_control: None,
                    }],
                    StopReason::EndTurn,
                )
            } else {
                (
                    vec![ContentBlock::ToolUse {
                        id: "toolu_1".into(),
                        name: "lookup".into(),
                        input: json!({"q": "x"}),
                        cache_control: None,
                    }],
                    StopReason::ToolUse,
                )
            };
            Ok(ToolChatResponse {
                model: target.model.clone(),
                content,
                stop_reason,
                usage: Some(Usage {
                    input_tokens: 4,
                    output_tokens: 1,
                    cache_creation_input_tokens: 40,
                    cache_read_input_tokens: 900,
                }),
                request_id: None,
            })
        }
    }

    struct NoLedger;
    struct NoEntry;

    #[async_trait]
    impl LedgerEntry for NoEntry {
        async fn finish(self: Box<Self>, _outcome: LedgerOutcome<'_>) {}
    }

    #[async_trait]
    impl UsageLedger for NoLedger {
        async fn begin(
            &self,
            _slot: &str,
            _provider: &str,
            _model: &str,
        ) -> Result<Box<dyn LedgerEntry>, BackendError> {
            Ok(Box::new(NoEntry))
        }
    }

    fn test_app() -> (Router, Arc<ToolThenAnswer>) {
        let backend = Arc::new(ToolThenAnswer {
            seen: Mutex::new(Vec::new()),
        });
        (app_over(backend.clone()), backend)
    }

    fn app_over(backend: Arc<dyn ToolBackend>) -> Router {
        let router = SlotRouter::new(
            BTreeMap::from([(
                "brain_answer".to_owned(),
                vec![Target {
                    provider: "fake".into(),
                    model: "fake-model".into(),
                    timeout: Duration::from_secs(5),
                    queue_timeout: None,
                    max_tokens: 100,
                    attempts: 1,
                    retry_backoff: Duration::ZERO,
                    deadline: Duration::from_secs(5),
                    cancel_on_shutdown: false,
                    temperature: None,
                    effort: None,
                }],
            )]),
            BTreeMap::from([(
                "fake".to_owned(),
                ProviderHandle::new(backend, 1, Duration::from_secs(1)),
            )]),
            Arc::new(NoLedger),
        );
        app(Arc::new(router), 1 << 20)
    }

    async fn post(app: &Router, slot: Option<&str>, body: Value) -> (StatusCode, HeaderMap, Value) {
        post_with(app, slot, &[], body).await
    }

    async fn post_with(
        app: &Router,
        slot: Option<&str>,
        extra: &[(&str, &str)],
        body: Value,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut request = Request::post("/v1/messages").header("content-type", "application/json");
        if let Some(slot) = slot {
            request = request.header(SLOT_HEADER, slot);
        }
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::from(body.to_string())).expect("request"))
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    struct FailingWith(BackendError);

    #[async_trait]
    impl ToolBackend for FailingWith {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            Err(self.0.clone())
        }
    }

    #[tokio::test]
    async fn a_plan_limit_is_a_429_with_window_and_reset_time() {
        let refused = |error| async move {
            post(
                &app_over(Arc::new(FailingWith(error))),
                Some("brain_answer"),
                json!({"messages": [{"role": "user", "content": "q"}]}),
            )
            .await
        };
        let future = 4_102_444_800_u64;
        for (resets_at, announced) in [(Some(future), true), (Some(1), false), (None, false)] {
            let (status, headers, body) = refused(BackendError::usage_limit(UsageLimit {
                window: Some("five_hour".into()),
                resets_at,
            }))
            .await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(
                body,
                json!({"type": "error", "error": {
                    "type": "rate_limit_error",
                    "message": "limit: usage_limit",
                    "usage_limit": {"window": "five_hour", "resets_at": resets_at}
                }})
            );
            let seconds = headers
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
            assert_eq!(seconds.is_some(), announced);
            assert!(seconds.is_none_or(|seconds| seconds < future));
        }
        let (status, headers, body) =
            refused(BackendError::new(FailureKind::Limit, "http_429")).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert!(headers.get(header::RETRY_AFTER).is_none());
        assert_eq!(
            body,
            json!({"type": "error", "error": {"type": "rate_limit_error", "message": "limit: http_429"}})
        );
    }

    #[tokio::test]
    async fn image_blocks_reach_the_backend_and_the_anthropic_wire_unchanged() {
        let (app, backend) = test_app();
        let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}});
        let (status, _, _) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 50, "messages": [{"role": "user", "content": [image.clone(), {"type": "text", "text": "q"}]}]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        assert!(matches!(
            seen[0].messages[0].content[0],
            ContentBlock::Image { .. }
        ));
        let wire = dl_ai::tool_chat::wire_request(
            &seen[0],
            &CallTarget {
                model: "m".into(),
                max_tokens: 5,
                temperature: None,
                effort: None,
            },
        );
        assert_eq!(wire["messages"][0]["content"][0], image);
        assert!(!format!("{:?}", seen[0]).contains("iVBORw0KGgo="));
    }

    #[tokio::test]
    async fn messages_api_runs_a_tool_round_on_the_requested_slot() {
        let (app, backend) = test_app();
        let tools = json!([{"name": "lookup", "description": "d", "input_schema": {"type": "object"}, "cache_control": {"type": "ephemeral"}}]);
        let (status, headers, first) = post(
            &app,
            Some("brain_answer"),
            json!({"model": "ignored", "max_tokens": 50, "system": [{"type": "text", "text": "sys"}], "tools": tools, "messages": [{"role": "user", "content": "q"}], "temperature": 0.1}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers
                .get("x-dl-ai-provider")
                .and_then(|v| v.to_str().ok()),
            Some("fake")
        );
        assert_eq!(
            headers
                .get("x-dl-ai-observation-id")
                .and_then(|v| v.to_str().ok()),
            first["id"].as_str()
        );
        assert_eq!(first["stop_reason"], "tool_use");
        assert_eq!(first["model"], "fake-model");
        assert_eq!(first["usage"]["input_tokens"], 4);
        let tool_use = first["content"][0].clone();
        assert_eq!(tool_use["type"], "tool_use");
        let (status, _, second) = post(
            &app,
            None,
            json!({"slot": "brain_answer", "max_tokens": 50, "tools": tools, "messages": [
                {"role": "user", "content": "q"},
                {"role": "assistant", "content": [tool_use]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "r"}]}]}
            ]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(second["stop_reason"], "end_turn");
        assert_eq!(second["content"], json!([{"type": "text", "text": "done"}]));
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        assert_eq!(seen[0].system.text(), "sys");
        assert_eq!(seen[0].max_tokens, Some(50));
        assert_eq!(seen[0].tools.len(), 1);
        assert_eq!(seen[0].output_schema, None);
    }

    fn anthropic_wire(request: &ToolChatRequest) -> Value {
        dl_ai::tool_chat::wire_request(
            request,
            &CallTarget {
                model: "m".into(),
                max_tokens: 5,
                temperature: None,
                effort: None,
            },
        )
    }

    async fn rejection(app: &Router, body: Value) -> (StatusCode, Value) {
        let (status, _, reply) = post(app, Some("brain_answer"), body).await;
        (status, reply["error"]["message"].clone())
    }

    #[tokio::test]
    async fn prompt_cache_markers_reach_the_anthropic_wire_and_cache_usage_comes_back() {
        let (app, backend) = test_app();
        let marker = json!({"type": "ephemeral"});
        let hour = json!({"type": "ephemeral", "ttl": "1h"});
        let image = json!({"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="});
        let (status, _, reply) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 50,
                "system": [
                    {"type": "text", "text": "persona", "cache_control": hour},
                    {"type": "text", "text": "per request"}
                ],
                "tools": [
                    {"name": "first", "input_schema": {"type": "object"}},
                    {"name": "lookup", "input_schema": {"type": "object"}, "cache_control": hour}
                ],
                "messages": [
                    {"role": "user", "content": [{"type": "image", "source": image, "cache_control": marker}, {"type": "text", "text": "q"}]},
                    {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {}}]},
                    {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": [
                        {"type": "text", "text": "row", "cache_control": marker},
                        {"type": "text", "text": "tail"}
                    ]}]},
                    {"role": "user", "content": "next"}
                ]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{reply}");
        assert_eq!(reply["usage"]["cache_creation_input_tokens"], 40);
        assert_eq!(reply["usage"]["cache_read_input_tokens"], 900);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        let wire = anthropic_wire(&seen[0]);
        assert_eq!(
            wire["system"],
            json!([
                {"type": "text", "text": "persona", "cache_control": hour},
                {"type": "text", "text": "per request"}
            ])
        );
        assert_eq!(wire["tools"][1]["cache_control"], hour);
        assert_eq!(wire["messages"][0]["content"][0]["cache_control"], marker);
        assert_eq!(
            wire["messages"][2]["content"][0]["content"],
            json!([{"type": "text", "text": "row", "cache_control": marker}, {"type": "text", "text": "tail"}])
        );
        assert_eq!(wire.to_string().matches("cache_control").count(), 4);

        let (status, _, _) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 50,
                "messages": [
                    {"role": "user", "content": "q"},
                    {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "lookup", "input": {}, "cache_control": marker}]},
                    {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "row", "cache_control": marker}]},
                    {"role": "assistant", "content": [{"type": "text", "text": "answer", "cache_control": marker}]},
                    {"role": "user", "content": "next"}
                ]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        let wire = anthropic_wire(seen.last().expect("request"));
        assert_eq!(wire["messages"][1]["content"][0]["cache_control"], marker);
        assert_eq!(wire["messages"][2]["content"][0]["cache_control"], marker);
        assert_eq!(wire["messages"][2]["content"][0]["content"], "row");
        assert_eq!(wire["messages"][3]["content"][0]["cache_control"], marker);

        let (status, _, _) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 5, "system": "sys", "messages": [{"role": "user", "content": "q"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        let plain = anthropic_wire(seen.last().expect("request"));
        assert_eq!(plain["system"], "sys");
        assert!(!plain.to_string().contains("cache_control"));
    }

    #[tokio::test]
    async fn requests_anthropic_would_reject_for_their_cache_markers_fail_at_the_gateway() {
        let (app, backend) = test_app();
        let marker = json!({"type": "ephemeral"});
        let text = |cache: &Value| json!({"type": "text", "text": "t", "cache_control": cache});
        let user = |blocks: Vec<Value>| json!([{"role": "user", "content": blocks}]);
        let cases = [
            (
                json!({"max_tokens": 5, "messages": user(vec![text(&marker); 5])}),
                "at most 4 cache_control breakpoints are allowed per request",
            ),
            (
                json!({"max_tokens": 5, "messages": user(vec![text(&json!({"type": "ephemeral", "ttl": "2h"}))])}),
                "cache_control ttl must be \"5m\" or \"1h\"",
            ),
            (
                json!({"max_tokens": 5, "system": [text(&json!({"type": "persistent"}))], "messages": user(vec![text(&json!(null))])}),
                "cache_control type must be \"ephemeral\"",
            ),
            (
                json!({"max_tokens": 5, "system": [text(&marker)], "messages": user(vec![text(&json!({"type": "ephemeral", "ttl": "1h"}))])}),
                "a cache_control with ttl \"1h\" must not follow a 5m breakpoint (tools, system, messages order)",
            ),
            (
                json!({"max_tokens": 5, "messages": user(vec![json!({"type": "text", "text": "", "cache_control": marker})])}),
                "cache_control cannot be set on an empty text block",
            ),
            (
                json!({"max_tokens": 5, "cache_control": marker, "messages": user(vec![text(&json!(null))])}),
                "top-level cache_control is not supported; mark the content blocks instead",
            ),
        ];
        for (body, expected) in cases {
            let (status, message) = rejection(&app, body.clone()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(message, expected, "{body}");
        }
        for unknown in [
            json!({"type": "text", "text": "t", "cache": marker}),
            json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "t", "cache": marker}]}),
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "x"}, "cache": marker}),
        ] {
            let (status, _) = rejection(
                &app,
                json!({"max_tokens": 5, "messages": user(vec![unknown.clone()])}),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{unknown}");
        }
        let (status, _) = rejection(
            &app,
            json!({"max_tokens": 5, "system": [{"type": "text", "text": "s", "cache": marker}], "messages": user(vec![text(&json!(null))])}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(backend.seen.lock().map(|s| s.is_empty()).unwrap_or(false));
    }

    #[tokio::test]
    async fn the_brain_request_shape_is_served_with_its_three_markers() {
        let (app, backend) = test_app();
        let marker = json!({"type": "ephemeral"});
        let (status, _, _) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 50,
                "system": [{"type": "text", "text": "grounded rules", "cache_control": marker}],
                "tools": [
                    {"name": "find_entity", "description": "d", "input_schema": {"type": "object"}},
                    {"name": "lookup", "description": "d", "input_schema": {"type": "object"}, "cache_control": marker}
                ],
                "messages": [
                    {"role": "user", "content": "earlier question"},
                    {"role": "assistant", "content": [{"type": "text", "text": "earlier answer", "cache_control": marker}]},
                    {"role": "user", "content": "evidence and question"}
                ]}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        let wire = anthropic_wire(&seen[0]);
        assert_eq!(wire.to_string().matches("cache_control").count(), 3);
        assert_eq!(wire["system"][0]["cache_control"], marker);
        assert_eq!(wire["tools"][1]["cache_control"], marker);
        assert_eq!(wire["messages"][1]["content"][0]["cache_control"], marker);
    }

    #[tokio::test]
    async fn tool_choice_is_validated_and_reaches_the_backend_unchanged() {
        let (app, backend) = test_app();
        let tools = json!([
            {"name": "first", "input_schema": {"type": "object"}},
            {"name": "lookup", "input_schema": {"type": "object"}}
        ]);
        let ask = |choice: Value, tools: Value| json!({"max_tokens": 5, "tools": tools, "tool_choice": choice, "messages": [{"role": "user", "content": "q"}]});
        for (choice, expected) in [
            (json!({"type": "auto"}), ToolChoice::Auto),
            (json!({"type": "none"}), ToolChoice::None),
            (json!({"type": "any"}), ToolChoice::Any),
            (
                json!({"type": "tool", "name": "lookup"}),
                ToolChoice::Tool {
                    name: "lookup".into(),
                },
            ),
        ] {
            let (status, _, reply) = post(
                &app,
                Some("brain_answer"),
                ask(choice.clone(), tools.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{choice} {reply}");
            let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
            let last = seen.last().expect("request");
            assert_eq!(last.tool_choice, expected);
            assert_eq!(last.tools.len(), 2);
        }
        for (choice, tools, expected) in [
            (
                json!({"type": "tool", "name": "ghost"}),
                tools.clone(),
                "tool_choice names a tool that is not in tools",
            ),
            (
                json!({"type": "any"}),
                json!([]),
                "tool_choice any needs at least one tool",
            ),
        ] {
            let (status, message) = rejection(&app, ask(choice, tools)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(message, expected);
        }
        let (status, _) = rejection(&app, ask(json!({"type": "sometimes"}), tools)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    struct Stalled {
        started: Arc<AtomicU64>,
        dropped: Arc<AtomicU64>,
    }

    struct DropCount(Arc<AtomicU64>);

    impl Drop for DropCount {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl ToolBackend for Stalled {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            let _guard = DropCount(self.dropped.clone());
            self.started.fetch_add(1, Ordering::SeqCst);
            std::future::pending().await
        }
    }

    fn stalled() -> (Arc<Stalled>, Arc<AtomicU64>, Arc<AtomicU64>) {
        let started = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let backend = Arc::new(Stalled {
            started: started.clone(),
            dropped: dropped.clone(),
        });
        (backend, started, dropped)
    }

    #[tokio::test]
    async fn the_timeout_header_caps_the_whole_call_and_bad_values_are_rejected() {
        let (backend, started, dropped) = stalled();
        let app = app_over(backend);
        let body = json!({"max_tokens": 5, "messages": [{"role": "user", "content": "q"}]});
        let began = Instant::now();
        let (status, _, reply) = post_with(
            &app,
            Some("brain_answer"),
            &[(TIMEOUT_HEADER, "150")],
            body.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{reply}");
        assert!(began.elapsed() < Duration::from_secs(3));
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        for bad in ["0", "-5", "soon", "1.5", ""] {
            let (status, _, _) = post_with(
                &app,
                Some("brain_answer"),
                &[(TIMEOUT_HEADER, bad)],
                body.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad:?}");
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_client_disconnect_drops_the_upstream_call() {
        use tokio::io::AsyncWriteExt;
        let (backend, started, dropped) = stalled();
        let app = app_over(backend);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let payload =
            json!({"max_tokens": 5, "messages": [{"role": "user", "content": "q"}]}).to_string();
        let mut client = tokio::net::TcpStream::connect(address)
            .await
            .expect("connect");
        let head = format!(
            "POST /v1/messages HTTP/1.1\r\nhost: gateway\r\ncontent-type: application/json\r\nx-dl-ai-slot: brain_answer\r\ncontent-length: {}\r\n\r\n{payload}",
            payload.len()
        );
        client.write_all(head.as_bytes()).await.expect("send");
        for _ in 0..100 {
            if started.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 0);
        drop(client);
        for _ in 0..100 {
            if dropped.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        server.abort();
    }

    struct Refusing;

    #[async_trait]
    impl ToolBackend for Refusing {
        async fn complete(
            &self,
            _request: &ToolChatRequest,
            _target: &CallTarget,
        ) -> Result<ToolChatResponse, BackendError> {
            Err(BackendError::stopped(
                "refusal",
                StoppedReply {
                    stop_reason: Some("refusal"),
                    model: "claude-opus-5-6".into(),
                    usage: Some(Usage {
                        input_tokens: 3,
                        output_tokens: 4,
                        ..Usage::default()
                    }),
                    request_id: None,
                },
            ))
        }
    }

    #[tokio::test]
    async fn a_billed_reply_without_usable_output_tells_the_caller_why_and_what_it_used() {
        let (status, _, body) = post(
            &app_over(Arc::new(Refusing)),
            Some("brain_answer"),
            json!({"max_tokens": 5, "messages": [{"role": "user", "content": "q"}]}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["error"]["type"], "api_error");
        assert_eq!(body["error"]["message"], "invalid_output: refusal");
        assert_eq!(body["error"]["stop_reason"], "refusal");
        assert_eq!(body["error"]["model"], "claude-opus-5-6");
        assert_eq!(body["error"]["usage"]["output_tokens"], 4);
    }

    #[tokio::test]
    async fn output_schema_is_optional_and_forwarded_when_present() {
        let (app, backend) = test_app();
        let schema = json!({"type": "object", "required": ["answer"]});
        let (status, _, _) = post(
            &app,
            Some("brain_answer"),
            json!({"max_tokens": 5, "messages": [{"role": "user", "content": "q"}], "output_schema": schema}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let seen = backend.seen.lock().map(|s| s.clone()).unwrap_or_default();
        assert_eq!(seen[0].output_schema, Some(schema));
    }

    #[tokio::test]
    async fn missing_conflicting_or_unknown_slots_and_streams_are_rejected() {
        let (app, _) = test_app();
        let base = json!({"max_tokens": 5, "messages": [{"role": "user", "content": "q"}]});
        assert_eq!(
            post(&app, None, base.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        let mut conflicting = base.clone();
        conflicting["slot"] = json!("other");
        assert_eq!(
            post(&app, Some("brain_answer"), conflicting).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            post(&app, Some("nope"), base.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        let mut stream = base;
        stream["stream"] = json!(true);
        assert_eq!(
            post(&app, Some("brain_answer"), stream).await.0,
            StatusCode::BAD_REQUEST
        );
    }
}
