use serde_json::{Map, Value};

use super::anthropic_http::unusable_stop_reason;
use super::backend::{BackendError, StoppedReply};
use super::types::Usage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ending {
    reason: &'static str,
    stop_reason: Option<&'static str>,
}

impl Ending {
    const TRUNCATED: Self = Self {
        reason: "output_token_maximum",
        stop_reason: Some("max_tokens"),
    };
    const CONTEXT_FULL: Self = Self::stop("model_context_window_exceeded");

    const fn stop(reason: &'static str) -> Self {
        Self {
            reason,
            stop_reason: Some(reason),
        }
    }

    const fn defect(reason: &'static str) -> Self {
        Self {
            reason,
            stop_reason: None,
        }
    }

    fn of_stop(stop_reason: &Value) -> Option<Self> {
        match stop_reason.as_str()? {
            "max_tokens" => Some(Self::TRUNCATED),
            other => unusable_stop_reason(other).map(Self::stop),
        }
    }

    fn of_cut_generation(stop_reason: &Value) -> Option<Self> {
        Self::of_stop(stop_reason)
            .filter(|ending| matches!(*ending, Self::TRUNCATED | Self::CONTEXT_FULL))
    }

    fn of_error_text(text: &str) -> Option<Self> {
        if text.contains("output token maximum") {
            Some(Self::TRUNCATED)
        } else if text.contains("context window limit") {
            Some(Self::CONTEXT_FULL)
        } else {
            None
        }
    }

    fn of_error_subtype(subtype: &Value) -> Option<Self> {
        match subtype.as_str()? {
            "error_max_structured_output_retries" => {
                Some(Self::defect("structured_output_retries"))
            }
            "success" | "error_during_execution" => None,
            _ => Some(Self::defect("unexpected_subtype")),
        }
    }
}

pub(super) fn error_after_reply(line: &Value, requested_model: &str) -> Option<BackendError> {
    if !line["api_error_status"].is_null() {
        return None;
    }
    let ending = Ending::of_stop(&line["stop_reason"])
        .or_else(|| Ending::of_error_text(line["result"].as_str().unwrap_or_default()))
        .or_else(|| Ending::of_error_subtype(&line["subtype"]))?;
    Some(rejected(line, requested_model, ending))
}

pub(super) fn error_after_unknown_stop(
    line: &Value,
    requested_model: &str,
) -> Option<BackendError> {
    let replied = line["api_error_status"].is_null()
        && line["subtype"] == "success"
        && line["stop_reason"]
            .as_str()
            .is_some_and(|reason| reason != "stop_sequence")
        && billed_usage(line, requested_model).is_some();
    replied.then(|| rejected(line, requested_model, Ending::defect("stop_reason")))
}

pub(super) fn unusable_reply(
    line: &Value,
    requested_model: &str,
    defect: &'static str,
) -> BackendError {
    let ending = Ending::of_stop(&line["stop_reason"]).unwrap_or(Ending::defect(defect));
    rejected(line, requested_model, ending)
}

fn rejected(line: &Value, requested_model: &str, ending: Ending) -> BackendError {
    BackendError::stopped(
        ending.reason,
        StoppedReply {
            stop_reason: ending.stop_reason,
            model: served_model(line, requested_model).unwrap_or_default(),
            usage: billed_usage(line, requested_model),
            request_id: session_id(line),
        },
    )
}

pub(super) fn served_model(line: &Value, requested: &str) -> Option<String> {
    let models: &Map<String, Value> = line["modelUsage"].as_object()?;
    if models.contains_key(requested) {
        return Some(requested.to_owned());
    }
    let mut names = models.keys();
    match (names.next(), names.next()) {
        (Some(only), None) => Some(only.clone()),
        _ => None,
    }
}

pub(super) fn usage(reported: &Value) -> Usage {
    let field = |name: &str| reported[name].as_u64().unwrap_or(0);
    Usage {
        input_tokens: field("input_tokens"),
        output_tokens: field("output_tokens"),
        cache_creation_input_tokens: field("cache_creation_input_tokens"),
        cache_read_input_tokens: field("cache_read_input_tokens"),
    }
}

pub(super) fn reported(usage: Usage) -> Option<Usage> {
    (usage != Usage::default()).then_some(usage)
}

fn billed_usage(line: &Value, requested_model: &str) -> Option<Usage> {
    let per_model = served_model(line, requested_model)
        .map(|model| model_usage(&line["modelUsage"][model]))
        .unwrap_or_default();
    reported(larger(per_model, usage(&line["usage"])))
}

fn model_usage(entry: &Value) -> Usage {
    let field = |name: &str| entry[name].as_u64().unwrap_or(0);
    Usage {
        input_tokens: field("inputTokens"),
        output_tokens: field("outputTokens"),
        cache_creation_input_tokens: field("cacheCreationInputTokens"),
        cache_read_input_tokens: field("cacheReadInputTokens"),
    }
}

fn larger(left: Usage, right: Usage) -> Usage {
    combine(left, right, u64::max)
}

fn combine(left: Usage, right: Usage, join: fn(u64, u64) -> u64) -> Usage {
    Usage {
        input_tokens: join(left.input_tokens, right.input_tokens),
        output_tokens: join(left.output_tokens, right.output_tokens),
        cache_creation_input_tokens: join(
            left.cache_creation_input_tokens,
            right.cache_creation_input_tokens,
        ),
        cache_read_input_tokens: join(left.cache_read_input_tokens, right.cache_read_input_tokens),
    }
}

pub(super) fn session_id(line: &Value) -> Option<String> {
    line["session_id"].as_str().map(str::to_owned)
}

#[derive(Default)]
pub(super) struct StreamedReply {
    model: Option<String>,
    session_id: Option<String>,
    finished_turns: Usage,
    turn: Usage,
    cut: Option<Ending>,
    output_accepted: Option<bool>,
}

impl StreamedReply {
    pub(super) fn observe(&mut self, line: &Value) {
        if let Some(id) = session_id(line) {
            self.session_id = Some(id);
        }
        match line["type"].as_str() {
            Some("stream_event") => self.observe_event(&line["event"]),
            Some("user") => self.output_accepted = Some(accepts_output(line)),
            _ => {}
        }
    }

    fn observe_event(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("message_start") if self.cut.is_some() => self.output_accepted = Some(false),
            Some("message_start") => {
                self.finished_turns = combine(self.finished_turns, self.turn, u64::saturating_add);
                self.turn = usage(&event["message"]["usage"]);
                self.output_accepted = None;
                if let Some(model) = event["message"]["model"].as_str() {
                    self.model = Some(model.to_owned());
                }
            }
            Some("message_delta") => {
                self.turn = larger(self.turn, usage(&event["usage"]));
                let stop_reason = &event["delta"]["stop_reason"];
                if !stop_reason.is_null() {
                    self.cut = Ending::of_cut_generation(stop_reason);
                }
            }
            _ => {}
        }
    }

    pub(super) fn abandoned_cut(&self) -> Option<BackendError> {
        (self.output_accepted == Some(false))
            .then(|| self.cut_reply())
            .flatten()
    }

    pub(super) fn cut_reply(&self) -> Option<BackendError> {
        self.cut.map(|ending| self.stopped(ending))
    }

    pub(super) fn defect(&self, reason: &'static str) -> BackendError {
        self.stopped(Ending::defect(reason))
    }

    fn stopped(&self, ending: Ending) -> BackendError {
        self.complete(BackendError::stopped(
            ending.reason,
            StoppedReply {
                stop_reason: ending.stop_reason,
                model: String::new(),
                usage: None,
                request_id: None,
            },
        ))
    }

    pub(super) fn complete(&self, mut error: BackendError) -> BackendError {
        if let Some(reply) = &mut error.stopped {
            if reply.model.is_empty() {
                reply.model = self.model.clone().unwrap_or_default();
            }
            reply.usage = reply
                .usage
                .or_else(|| reported(combine(self.finished_turns, self.turn, u64::saturating_add)));
            if reply.request_id.is_none() {
                reply.request_id.clone_from(&self.session_id);
            }
        }
        error
    }
}

fn accepts_output(line: &Value) -> bool {
    line["message"]["content"].as_array().is_some_and(|blocks| {
        blocks
            .iter()
            .any(|block| block["type"] == "tool_result" && block["is_error"] != true)
    })
}
