use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

use super::backend::{
    output_token_limit, BackendError, CallTarget, FailureKind, StoppedReply, ToolBackend,
    UsageLimit, CLAUDE_MAX_OUTPUT_TOKENS,
};
use super::claude_reply::{self, StreamedReply};
use super::emulation;
use super::types::{ToolChatRequest, ToolChatResponse, Usage};

const PASSED_ENV: [&str; 5] = ["HOME", "USER", "PATH", "LANG", "XDG_RUNTIME_DIR"];
const ENVELOPE_TOKENS: u32 = 512;

fn sent_output_tokens(max_tokens: u32) -> Option<u32> {
    output_token_limit(max_tokens, ENVELOPE_TOKENS, CLAUDE_MAX_OUTPUT_TOKENS)
}

static PROMPT_FILES: AtomicU64 = AtomicU64::new(0);
static CLI_CALLS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct TurnObservation {
    start_ms: u64,
    first_content_ms: Option<u64>,
    input_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_creation_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl TurnObservation {
    fn observe_usage(&mut self, usage: &Value) {
        for (name, target) in [
            ("input_tokens", &mut self.input_tokens),
            ("cache_read_input_tokens", &mut self.cache_read_tokens),
            (
                "cache_creation_input_tokens",
                &mut self.cache_creation_tokens,
            ),
            ("output_tokens", &mut self.output_tokens),
        ] {
            if let Some(value) = usage.get(name).and_then(Value::as_u64) {
                *target = Some(value);
            }
        }
    }
}

struct CliObservation {
    id: u64,
    started: Instant,
    turn: Option<TurnObservation>,
    turns: u64,
    assistant_messages: HashSet<String>,
    initialized: bool,
    terminal: bool,
    completed: bool,
}

impl CliObservation {
    fn new() -> Self {
        Self {
            id: CLI_CALLS.fetch_add(1, Ordering::Relaxed),
            started: Instant::now(),
            turn: None,
            turns: 0,
            assistant_messages: HashSet::new(),
            initialized: false,
            terminal: false,
            completed: false,
        }
    }

    fn elapsed_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn stage(&self, stage: &'static str) {
        tracing::info!(
            cli_call = self.id,
            stage,
            elapsed_ms = self.elapsed_ms(),
            "AI_CLI_STAGE"
        );
    }

    fn finish_turn(&mut self, complete: bool) {
        if let Some(turn) = self.turn.take() {
            tracing::info!(
                cli_call = self.id,
                turn = self.turns,
                complete,
                start_ms = turn.start_ms,
                first_content_ms = ?turn.first_content_ms,
                end_ms = self.elapsed_ms(),
                input_tokens = ?turn.input_tokens,
                cache_read_tokens = ?turn.cache_read_tokens,
                cache_creation_tokens = ?turn.cache_creation_tokens,
                output_tokens = ?turn.output_tokens,
                "AI_CLI_TURN"
            );
        }
    }

    fn observe(&mut self, value: &Value) {
        match value.get("type").and_then(Value::as_str) {
            Some("system") if value.get("subtype").and_then(Value::as_str) == Some("init") => {
                if !self.initialized {
                    self.initialized = true;
                    self.stage("cli_initialized");
                }
            }
            Some("stream_event") => {
                let event = &value["event"];
                let now = self.elapsed_ms();
                match event.get("type").and_then(Value::as_str) {
                    Some("message_start") => {
                        self.finish_turn(false);
                        self.turns = self.turns.saturating_add(1);
                        let mut turn = TurnObservation {
                            start_ms: now,
                            ..TurnObservation::default()
                        };
                        turn.observe_usage(&event["message"]["usage"]);
                        self.turn = Some(turn);
                    }
                    Some("content_block_delta") => {
                        if let Some(turn) = &mut self.turn {
                            turn.first_content_ms.get_or_insert(now);
                        }
                    }
                    Some("message_delta") => {
                        if let Some(turn) = &mut self.turn {
                            turn.observe_usage(&event["usage"]);
                        }
                    }
                    Some("message_stop") => self.finish_turn(true),
                    _ => {}
                }
            }
            Some("assistant") => {
                let message = &value["message"];
                if let Some(id) = message.get("id").and_then(Value::as_str) {
                    if self.assistant_messages.insert(id.to_owned()) {
                        let mut usage = TurnObservation::default();
                        usage.observe_usage(&message["usage"]);
                        tracing::info!(
                            cli_call = self.id,
                            assistant_message = self.assistant_messages.len(),
                            elapsed_ms = self.elapsed_ms(),
                            input_tokens = ?usage.input_tokens,
                            cache_read_tokens = ?usage.cache_read_tokens,
                            cache_creation_tokens = ?usage.cache_creation_tokens,
                            output_tokens = ?usage.output_tokens,
                            "AI_CLI_ASSISTANT"
                        );
                    }
                }
            }
            Some("result") => {
                self.terminal = true;
                self.finish_turn(false);
                tracing::info!(
                    cli_call = self.id,
                    elapsed_ms = self.elapsed_ms(),
                    reported_duration_ms = ?value.get("duration_ms").and_then(serde_json::Value::as_u64),
                    reported_api_ms = ?value.get("duration_api_ms").and_then(serde_json::Value::as_u64),
                    reported_turns = ?value.get("num_turns").and_then(serde_json::Value::as_u64),
                    observed_stream_turns = self.turns,
                    observed_assistant_messages = self.assistant_messages.len(),
                    input_tokens = ?value["usage"].get("input_tokens").and_then(serde_json::Value::as_u64),
                    cache_read_tokens = ?value["usage"].get("cache_read_input_tokens").and_then(serde_json::Value::as_u64),
                    cache_creation_tokens = ?value["usage"].get("cache_creation_input_tokens").and_then(serde_json::Value::as_u64),
                    output_tokens = ?value["usage"].get("output_tokens").and_then(serde_json::Value::as_u64),
                    "AI_CLI_RESULT"
                );
            }
            _ => {}
        }
    }
}

impl Drop for CliObservation {
    fn drop(&mut self) {
        self.finish_turn(false);
        tracing::info!(
            cli_call = self.id,
            elapsed_ms = self.elapsed_ms(),
            initialized = self.initialized,
            terminal = self.terminal,
            completed = self.completed,
            observed_stream_turns = self.turns,
            "AI_CLI_FINISHED"
        );
    }
}

struct PromptFile(PathBuf);

impl PromptFile {
    async fn write(dir: &Path, text: &str) -> Result<Self, BackendError> {
        let failed = |_| BackendError::new(FailureKind::Permanent, "prompt_file");
        let id = PROMPT_FILES.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("system-{}-{id}.txt", std::process::id()));
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .await
            .map_err(failed)?;
        let prompt = Self(path);
        file.write_all(text.as_bytes()).await.map_err(failed)?;
        file.flush().await.map_err(failed)?;
        Ok(prompt)
    }
}

impl Drop for PromptFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub struct ClaudePlanBackend {
    binary: PathBuf,
    work_dir: PathBuf,
    line_limit: usize,
    env: Vec<(&'static str, OsString)>,
}

struct Outcome {
    model: String,
    structured_output: Value,
    usage: Usage,
    session_id: Option<String>,
}

impl Outcome {
    fn rejected(&self, error: BackendError) -> BackendError {
        BackendError {
            stopped: Some(Box::new(StoppedReply {
                stop_reason: None,
                model: self.model.clone(),
                usage: claude_reply::reported(self.usage),
                request_id: self.session_id.clone(),
            })),
            ..error
        }
    }
}

impl ClaudePlanBackend {
    pub fn new(binary: PathBuf, work_dir: PathBuf, line_limit: usize) -> Self {
        let env = PASSED_ENV
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (*name, value)))
            .collect();
        Self {
            binary,
            work_dir,
            line_limit,
            env,
        }
    }

    fn command(&self, model: &str, system: &Path, schema: &str, max_tokens: u32) -> Command {
        let mut command = Command::new(&self.binary);
        command
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--json-schema",
                schema,
                "--model",
                model,
                "--tools",
                "",
                "--strict-mcp-config",
                "--setting-sources",
                "",
                "--disable-slash-commands",
                "--no-session-persistence",
                "--system-prompt-file",
            ])
            .arg(system)
            .current_dir(&self.work_dir)
            .env_clear()
            .envs(self.env.iter().map(|(name, value)| (*name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(limit) = sent_output_tokens(max_tokens) {
            command.env("CLAUDE_CODE_MAX_OUTPUT_TOKENS", limit.to_string());
        }
        command
    }

    async fn run(
        &self,
        model: &str,
        prompt: &emulation::EmulatedPrompt,
        max_tokens: u32,
        observation: &mut CliObservation,
    ) -> Result<Outcome, BackendError> {
        let unavailable = |reason| BackendError::new(FailureKind::Unavailable, reason);
        let permanent = |reason| BackendError::new(FailureKind::Permanent, reason);
        let schema = serde_json::to_string(&prompt.schema)
            .map_err(|_| BackendError::new(FailureKind::InvalidRequest, "schema"))?;
        let mut content: Vec<Value> = prompt
            .images
            .iter()
            .map(|source| json!({"type": "image", "source": source}))
            .collect();
        content.push(json!({"type": "text", "text": prompt.user}));
        let mut input = serde_json::to_vec(&json!({
            "type": "user",
            "message": {"role": "user", "content": content},
        }))
        .map_err(|_| BackendError::new(FailureKind::InvalidRequest, "content"))?;
        input.push(b'\n');
        tracing::info!(
            cli_call = observation.id,
            system_bytes = prompt.system.len(),
            transcript_bytes = prompt.user.len(),
            schema_bytes = schema.len(),
            input_bytes = input.len(),
            elapsed_ms = observation.elapsed_ms(),
            "AI_CLI_INPUT"
        );
        let system = PromptFile::write(&self.work_dir, &prompt.system).await?;
        observation.stage("prompt_file_written");
        let mut child = self
            .command(model, &system.0, &schema, max_tokens)
            .spawn()
            .map_err(|_| permanent("spawn_failed"))?;
        observation.stage("process_spawned");
        let mut stdin = child.stdin.take().ok_or_else(|| permanent("no_stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| permanent("no_stdout"))?;
        let call_id = observation.id;
        let started = observation.started;
        let feed = async move {
            let written = stdin.write_all(&input).await;
            drop(stdin);
            tracing::info!(
                cli_call = call_id,
                stage = "stdin_closed",
                elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                success = written.is_ok(),
                "AI_CLI_STAGE"
            );
            written
        };
        let read = async {
            let outcome =
                last_result(BufReader::new(stdout), self.line_limit, model, observation).await;
            if outcome.is_err() {
                let _ = child.start_kill();
            }
            outcome
        };
        let (written, outcome) = tokio::join!(feed, read);
        let status = child.wait().await;
        observation.stage("process_exited");
        let outcome = outcome?;
        if written.is_err() && outcome.is_none() {
            return Err(unavailable("stdin_failed"));
        }
        match outcome {
            Some(result) => result,
            None => Err(unavailable(match status {
                Ok(status) if status.success() => "no_result",
                Ok(_) => "exit_failure",
                Err(_) => "wait_failed",
            })),
        }
    }
}

#[async_trait]
impl ToolBackend for ClaudePlanBackend {
    fn supports_forced_tool_choice(&self) -> bool {
        true
    }

    fn sent_max_tokens(&self, target: &CallTarget) -> Option<u32> {
        sent_output_tokens(target.max_tokens)
    }

    async fn complete(
        &self,
        request: &ToolChatRequest,
        target: &CallTarget,
    ) -> Result<ToolChatResponse, BackendError> {
        let mut observation = CliObservation::new();
        let prompt = emulation::prompt(request)?;
        observation.stage("prompt_emulated");
        let outcome = self
            .run(&target.model, &prompt, target.max_tokens, &mut observation)
            .await?;
        let (content, stop_reason) = emulation::decision(
            &outcome.structured_output,
            &request.tools,
            &request.tool_choice,
            request.output_schema.as_ref(),
        )
        .map_err(|error| outcome.rejected(error))?;
        observation.stage("decision_validated");
        observation.completed = true;
        Ok(ToolChatResponse {
            model: outcome.model,
            content,
            stop_reason,
            usage: Some(outcome.usage),
            request_id: outcome.session_id,
        })
    }
}

async fn last_result<R: AsyncBufRead + Unpin>(
    mut reader: R,
    limit: usize,
    model: &str,
    observation: &mut CliObservation,
) -> Result<Option<Result<Outcome, BackendError>>, BackendError> {
    let mut last = None;
    let mut rejection = None;
    let mut streamed = StreamedReply::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(limit as u64 + 1)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| BackendError::new(FailureKind::Unavailable, "stdout_failed"))?;
        if read == 0 {
            let last = last.or_else(|| streamed.cut_reply().map(Err));
            return Ok(match (last, rejection) {
                (Some(Ok(outcome)), _) => Some(Ok(outcome)),
                (Some(Err(error)), _) if error.stopped.is_some() => {
                    Some(Err(streamed.complete(error)))
                }
                (_, Some(limit)) => Some(Err(BackendError::usage_limit(limit))),
                (last, None) => last,
            });
        }
        if line.len() > limit {
            return Err(streamed.defect("oversized_output"));
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&line) {
            observation.observe(&value);
            if let Some(info) = rate_limit_info(&value) {
                rejection = rejected_window(info);
            }
            if let Some(result) = parse_result(&value, model) {
                last = Some(result);
            }
            streamed.observe(&value);
            if let Some(cut) = streamed.abandoned_cut().filter(|_| last.is_none()) {
                return Err(cut);
            }
        }
    }
}

fn rate_limit_info(line: &Value) -> Option<&Value> {
    (line.get("type").and_then(Value::as_str) == Some("rate_limit_event"))
        .then(|| &line["rate_limit_info"])
}

fn rejected_window(info: &Value) -> Option<UsageLimit> {
    if info["status"] != "rejected" || info["isUsingOverage"] == true {
        return None;
    }
    let window = info["rateLimitType"]
        .as_str()
        .filter(|name| is_identifier(name));
    let resets_at = window
        .and_then(|name| info["unifiedWindows"][name]["resetsAt"].as_u64())
        .or_else(|| info["resetsAt"].as_u64());
    Some(UsageLimit {
        window: window.map(str::to_owned),
        resets_at,
    })
}

fn is_identifier(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn mentions_limit(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    ["usage limit", "rate limit", "rate_limit", "limit reached"]
        .iter()
        .any(|needle| text.contains(needle))
}

fn mentions_plan_limit(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    !text.contains("not your usage limit")
        && ["usage limit", "hit your"]
            .iter()
            .any(|needle| text.contains(needle))
}

fn parse_result(line: &Value, requested_model: &str) -> Option<Result<Outcome, BackendError>> {
    if line["type"] != "result" {
        return None;
    }
    Some(if line["is_error"] == false {
        parse_reply(line, requested_model)
    } else {
        Err(failed_call(line, requested_model))
    })
}

fn failed_call(line: &Value, requested_model: &str) -> BackendError {
    if let Some(error) = claude_reply::error_after_reply(line, requested_model) {
        return error;
    }
    let status = line["api_error_status"].as_u64();
    let text = line["result"].as_str().unwrap_or_default();
    if status == Some(529) || text.to_ascii_lowercase().contains("overloaded") {
        BackendError::new(FailureKind::Overloaded, "upstream_overloaded")
    } else if mentions_plan_limit(text) {
        BackendError::usage_limit(UsageLimit::default())
    } else if status == Some(429) || mentions_limit(text) {
        BackendError::new(FailureKind::Limit, "rate_limit")
    } else {
        claude_reply::error_after_unknown_stop(line, requested_model)
            .unwrap_or_else(|| BackendError::new(FailureKind::Unavailable, "result_error"))
    }
}

fn parse_reply(line: &Value, requested_model: &str) -> Result<Outcome, BackendError> {
    let unusable = |defect| claude_reply::unusable_reply(line, requested_model, defect);
    if line["subtype"] != "success" {
        return Err(unusable("unexpected_subtype"));
    }
    let structured_output = line
        .get("structured_output")
        .filter(|output| !output.is_null())
        .ok_or_else(|| unusable("missing_structured_output"))?;
    let model = claude_reply::served_model(line, requested_model)
        .ok_or_else(|| unusable("unknown_model"))?;
    Ok(Outcome {
        model,
        structured_output: structured_output.clone(),
        usage: claude_reply::usage(&line["usage"]),
        session_id: claude_reply::session_id(line),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODEL: &str = "claude-haiku-5-5";

    #[test]
    fn stream_observation_tracks_turns_and_unknown_usage() {
        let mut observation = CliObservation::new();
        observation.observe(&json!({"type":"system","subtype":"init"}));
        assert!(observation.initialized);
        observation.observe(&json!({"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":12,"cache_read_input_tokens":3}}}}));
        assert_eq!(observation.turns, 1);
        let turn = observation.turn.as_ref().expect("turn");
        assert_eq!(turn.input_tokens, Some(12));
        assert_eq!(turn.cache_read_tokens, Some(3));
        assert_eq!(turn.cache_creation_tokens, None);
        assert_eq!(turn.output_tokens, None);
        observation.observe(&json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"synthetic private text"}}}));
        observation.observe(&json!({"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}}));
        let turn = observation.turn.as_ref().expect("turn");
        assert!(turn.first_content_ms.is_some());
        assert_eq!(turn.output_tokens, Some(7));
        observation.observe(&json!({"type":"stream_event","event":{"type":"message_stop"}}));
        assert!(observation.turn.is_none());
        for _ in 0..2 {
            observation.observe(&json!({"type":"assistant","message":{"id":"synthetic-message","usage":{"input_tokens":12}}}));
        }
        assert_eq!(observation.assistant_messages.len(), 1);
        observation
            .observe(&json!({"type":"stream_event","event":{"type":"message_start","message":{}}}));
        assert_eq!(observation.turns, 2);
        observation.observe(&json!({"type":"result","num_turns":2}));
        assert!(observation.terminal);
        assert!(observation.turn.is_none());
        assert!(!observation.completed);
    }

    #[test]
    fn success_carries_output_model_usage_and_session() {
        let line = json!({
            "type": "result", "subtype": "success", "is_error": false,
            "structured_output": {"answer": "ok"}, "session_id": "abc-1",
            "usage": {"input_tokens": 12, "output_tokens": 7, "cache_creation_input_tokens": 3, "cache_read_input_tokens": 1},
            "modelUsage": {MODEL: {}}
        });
        let outcome = parse_result(&line, MODEL)
            .and_then(Result::ok)
            .expect("success");
        assert_eq!(outcome.model, MODEL);
        assert_eq!(outcome.structured_output, json!({"answer": "ok"}));
        assert_eq!(outcome.usage.total_input(), 16);
        assert_eq!(outcome.session_id.as_deref(), Some("abc-1"));
    }

    #[test]
    fn limits_and_errors_are_typed() {
        for line in [
            json!({"type": "result", "is_error": true, "api_error_status": 429}),
            json!({"type": "result", "is_error": true, "result": "Claude AI usage limit reached|1"}),
        ] {
            assert_eq!(
                parse_result(&line, MODEL)
                    .and_then(Result::err)
                    .map(|e| e.kind),
                Some(FailureKind::Limit)
            );
        }
        assert_eq!(
            parse_result(
                &json!({"type": "result", "is_error": true, "result": "boom"}),
                MODEL
            )
            .and_then(Result::err)
            .map(|e| e.kind),
            Some(FailureKind::Unavailable)
        );
        for line in [
            json!({"type": "result", "is_error": true, "api_error_status": 529}),
            json!({"type": "result", "is_error": true, "result": "API Error: Repeated 529 Overloaded errors"}),
        ] {
            assert_eq!(
                parse_result(&line, MODEL)
                    .and_then(Result::err)
                    .map(|e| e.kind),
                Some(FailureKind::Overloaded)
            );
        }
        assert!(parse_result(&json!({"type": "assistant"}), MODEL).is_none());
    }

    async fn outcome_of(lines: &[Value]) -> Option<Result<Outcome, BackendError>> {
        let stream: String = lines.iter().map(|line| format!("{line}\n")).collect();
        last_result(
            stream.as_bytes(),
            1 << 20,
            MODEL,
            &mut CliObservation::new(),
        )
        .await
        .expect("stream")
    }

    fn rate_limit_event(status: &str) -> Value {
        json!({"type": "rate_limit_event", "rate_limit_info": {
            "status": status, "resetsAt": 1798055400, "rateLimitType": "seven_day",
            "overageStatus": "rejected", "isUsingOverage": false,
            "unifiedWindows": {
                "five_hour": {"utilization": 0.4, "resetsAt": 1798055400, "status": "allowed"},
                "seven_day": {"utilization": 1, "resetsAt": 1798340400, "status": status}
            }
        }})
    }

    #[tokio::test]
    async fn a_rejected_plan_window_carries_its_name_and_reset_time() {
        let refused = json!({"type": "result", "subtype": "success", "is_error": true,
            "api_error_status": 429, "result": "You've hit your weekly limit · resets 8:50pm (Europe/Berlin)", "modelUsage": {}});
        let expected = BackendError::usage_limit(UsageLimit {
            window: Some("seven_day".into()),
            resets_at: Some(1798340400),
        });
        for lines in [
            vec![rate_limit_event("rejected"), refused.clone()],
            vec![rate_limit_event("rejected")],
        ] {
            assert_eq!(
                outcome_of(&lines).await.and_then(Result::err),
                Some(expected.clone())
            );
        }
        assert_eq!(
            outcome_of(&[refused]).await.and_then(Result::err),
            Some(BackendError::usage_limit(UsageLimit::default()))
        );
        let served = json!({"type": "result", "subtype": "success", "is_error": false,
            "structured_output": {"answer": "ok"}, "modelUsage": {MODEL: {}}});
        assert!(outcome_of(&[rate_limit_event("allowed"), served])
            .await
            .is_some_and(|outcome| outcome.is_ok()));
    }

    #[tokio::test]
    async fn a_temporary_rate_limit_is_not_reported_as_a_plan_limit() {
        for text in [
            "API Error: Server is temporarily limiting requests (not your usage limit)",
            "API Error: Request rejected (429)",
        ] {
            let line = json!({"type": "result", "is_error": true, "api_error_status": 429, "result": text});
            assert_eq!(
                outcome_of(&[rate_limit_event("allowed"), line])
                    .await
                    .and_then(Result::err),
                Some(BackendError::new(FailureKind::Limit, "rate_limit")),
                "{text}"
            );
        }
    }

    #[test]
    fn a_truncated_structured_output_keeps_stop_reason_model_and_usage() {
        let line = json!({"type": "result", "subtype": "error_max_structured_output_retries",
            "is_error": true, "api_error_status": null, "stop_reason": "max_tokens",
            "session_id": "abc-2", "usage": {"input_tokens": 10, "output_tokens": 20512},
            "modelUsage": {MODEL: {}}});
        let error = parse_result(&line, MODEL)
            .and_then(Result::err)
            .expect("truncated");
        assert_eq!(error.kind, FailureKind::InvalidOutput);
        let reply = error.stopped.expect("stopped reply");
        assert_eq!(reply.stop_reason, Some("max_tokens"));
        assert_eq!(reply.model, MODEL);
        assert_eq!(reply.usage.map(|usage| usage.output_tokens), Some(20512));
        assert_eq!(reply.request_id.as_deref(), Some("abc-2"));
    }

    fn billed_result(fields: Value) -> Value {
        let mut line = json!({"type": "result", "subtype": "success", "is_error": true,
            "api_error_status": null, "session_id": "abc-3",
            "usage": {"input_tokens": 40, "output_tokens": 308},
            "modelUsage": {MODEL: {"inputTokens": 50, "outputTokens": 385}}});
        for (name, value) in fields.as_object().expect("fields") {
            line[name] = value.clone();
        }
        line
    }

    #[test]
    fn every_billed_reply_that_ended_keeps_its_reason_model_and_usage() {
        for (fields, reason, stop_reason) in [
            (
                json!({"stop_reason": "refusal", "result": "API Error: flagged, rate limit guide"}),
                "refusal",
                Some("refusal"),
            ),
            (
                json!({"stop_reason": "stop_sequence", "result": "API Error: Claude's response exceeded the 20512 output token maximum."}),
                "output_token_maximum",
                Some("max_tokens"),
            ),
            (
                json!({"stop_reason": "stop_sequence", "result": "API Error: The model has reached its context window limit."}),
                "model_context_window_exceeded",
                Some("model_context_window_exceeded"),
            ),
            (
                json!({"subtype": "error_max_structured_output_retries", "stop_reason": "tool_use"}),
                "structured_output_retries",
                None,
            ),
            (
                json!({"subtype": "error_max_turns", "stop_reason": "tool_use"}),
                "unexpected_subtype",
                None,
            ),
            (json!({"stop_reason": "new_reason"}), "stop_reason", None),
            (
                json!({"is_error": false, "subtype": "new_subtype"}),
                "unexpected_subtype",
                None,
            ),
            (
                json!({"is_error": false, "stop_reason": "end_turn"}),
                "missing_structured_output",
                None,
            ),
            (
                json!({"is_error": false, "stop_reason": "schema_enforcement_failed"}),
                "schema_enforcement_failed",
                Some("schema_enforcement_failed"),
            ),
        ] {
            let error = parse_result(&billed_result(fields), MODEL)
                .and_then(Result::err)
                .expect(reason);
            assert_eq!(error.kind, FailureKind::InvalidOutput, "{reason}");
            assert_eq!(error.reason, reason);
            let reply = error.stopped.expect(reason);
            assert_eq!(reply.stop_reason, stop_reason, "{reason}");
            assert_eq!(reply.model, MODEL, "{reason}");
            assert_eq!(
                reply.usage.map(|usage| usage.output_tokens),
                Some(385),
                "{reason}"
            );
            assert_eq!(reply.request_id.as_deref(), Some("abc-3"), "{reason}");
        }
    }

    #[test]
    fn a_transport_failure_stays_transient_even_after_a_started_reply() {
        for fields in [
            json!({"stop_reason": "stop_sequence", "result": "API Error: API returned an empty or malformed response (HTTP 200)"}),
            json!({"stop_reason": "stop_sequence", "api_error_status": 500, "result": "API Error: 500 boom."}),
            json!({"stop_reason": "refusal", "api_error_status": 500}),
            json!({"subtype": "error_during_execution", "stop_reason": "tool_use"}),
            json!({"stop_reason": null}),
            json!({"stop_reason": "end_turn", "usage": {"input_tokens": 0}, "modelUsage": {}}),
        ] {
            assert_eq!(
                parse_result(&billed_result(fields.clone()), MODEL).and_then(Result::err),
                Some(BackendError::new(FailureKind::Unavailable, "result_error")),
                "{fields}"
            );
        }
    }

    fn started() -> Value {
        json!({"type": "stream_event", "session_id": "abc-4", "event": {"type": "message_start",
            "message": {"model": MODEL, "usage": {"input_tokens": 10, "output_tokens": 1, "cache_read_input_tokens": 3}}}})
    }

    fn stopped_for(stop_reason: &str) -> Value {
        json!({"type": "stream_event", "event": {"type": "message_delta",
            "delta": {"stop_reason": stop_reason}, "usage": {"output_tokens": 77}}})
    }

    fn tool_result(rejected: bool) -> Value {
        json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "content": "synthetic", "is_error": rejected}]}})
    }

    async fn ended_early(lines: &[Value]) -> Option<BackendError> {
        let stream: String = lines.iter().map(|line| format!("{line}\n")).collect();
        last_result(
            stream.as_bytes(),
            1 << 20,
            MODEL,
            &mut CliObservation::new(),
        )
        .await
        .err()
    }

    #[tokio::test]
    async fn the_first_cut_generation_ends_the_call_with_the_streamed_usage() {
        let resumed = json!({"type": "user", "message": {"content": [{"type": "text", "text": "Output token limit hit."}]}});
        for (lines, stop_reason, output_tokens) in [
            (
                vec![started(), tool_result(true), stopped_for("max_tokens")],
                "max_tokens",
                77,
            ),
            (
                vec![started(), stopped_for("max_tokens"), tool_result(true)],
                "max_tokens",
                77,
            ),
            (
                vec![started(), stopped_for("max_tokens"), resumed.clone()],
                "max_tokens",
                77,
            ),
            (
                vec![started(), stopped_for("max_tokens"), started()],
                "max_tokens",
                77,
            ),
            (
                vec![
                    started(),
                    stopped_for("model_context_window_exceeded"),
                    resumed,
                ],
                "model_context_window_exceeded",
                77,
            ),
            (
                vec![
                    started(),
                    stopped_for("tool_use"),
                    tool_result(true),
                    started(),
                    tool_result(true),
                    stopped_for("max_tokens"),
                ],
                "max_tokens",
                154,
            ),
        ] {
            let error = ended_early(&lines).await.expect("ended early");
            assert_eq!(error.kind, FailureKind::InvalidOutput);
            let reply = error.stopped.expect("stopped reply");
            assert_eq!(reply.stop_reason, Some(stop_reason));
            assert_eq!(reply.model, MODEL);
            assert_eq!(
                reply.usage.map(|usage| usage.output_tokens),
                Some(output_tokens)
            );
            assert_eq!(reply.request_id.as_deref(), Some("abc-4"));
        }
        let unfinished = outcome_of(&[started(), stopped_for("max_tokens")]).await;
        assert!(unfinished
            .and_then(Result::err)
            .is_some_and(|error| error.stopped.is_some()));
    }

    #[tokio::test]
    async fn a_valid_or_repairable_output_is_not_cut_short() {
        let served = json!({"type": "result", "subtype": "success", "is_error": false,
            "stop_reason": "max_tokens", "structured_output": {"answer": "ok"}, "modelUsage": {MODEL: {}}});
        for lines in [
            vec![
                started(),
                stopped_for("max_tokens"),
                tool_result(false),
                served.clone(),
            ],
            vec![
                started(),
                tool_result(false),
                stopped_for("max_tokens"),
                served.clone(),
            ],
            vec![
                started(),
                stopped_for("tool_use"),
                tool_result(true),
                started(),
                stopped_for("tool_use"),
                tool_result(false),
                served,
            ],
        ] {
            assert!(outcome_of(&lines)
                .await
                .is_some_and(|outcome| outcome.is_ok()));
        }
    }

    #[tokio::test]
    async fn gaps_in_the_result_line_are_filled_from_the_stream() {
        let result = json!({"type": "result", "subtype": "success", "is_error": true, "stop_reason": "refusal"});
        let error = outcome_of(&[started(), stopped_for("refusal"), result.clone()])
            .await
            .and_then(Result::err)
            .expect("refusal");
        let reply = error.stopped.expect("stopped reply");
        assert_eq!(reply.model, MODEL);
        assert_eq!(reply.usage.map(|usage| usage.output_tokens), Some(77));
        assert_eq!(reply.request_id.as_deref(), Some("abc-4"));
        let error = outcome_of(&[result])
            .await
            .and_then(Result::err)
            .expect("refusal");
        let reply = error.stopped.expect("stopped reply");
        assert_eq!((reply.model.as_str(), reply.usage), ("", None));
    }

    #[test]
    fn an_output_the_decision_rejects_keeps_model_usage_and_session() {
        let outcome = Outcome {
            model: MODEL.into(),
            structured_output: json!({}),
            usage: Usage {
                output_tokens: 7,
                ..Usage::default()
            },
            session_id: Some("abc-5".into()),
        };
        let error = outcome.rejected(BackendError::new(
            FailureKind::InvalidOutput,
            "empty_answer",
        ));
        assert_eq!(error.reason, "empty_answer");
        let reply = error.stopped.expect("stopped reply");
        assert_eq!(reply.model, MODEL);
        assert_eq!(reply.usage.map(|usage| usage.output_tokens), Some(7));
        assert_eq!(reply.request_id.as_deref(), Some("abc-5"));
    }

    #[tokio::test]
    async fn fake_cli_answers_through_the_pool_without_inherited_environment() {
        let dir = std::env::temp_dir().join(format!("dl-ai-claude-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let script = dir.join("claude");
        std::fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nif [ -n \"$DL_SECRET_PROBE\" ]; then leak=1; else leak=0; fi\neval last=\\${$#}\nif grep -q sys \"$last\"; then file=1; else file=0; fi\nsettings=missing; prev=; penult=\nfor a in \"$@\"; do if [ \"$prev\" = --setting-sources ]; then settings=\"[$a]\"; fi; penult=\"$prev\"; prev=\"$a\"; done\nif [ \"$penult\" = --system-prompt-file ]; then prompt_last=1; else prompt_last=0; fi\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"structured_output\":{\"answer\":\"leak=%s max=%s file=%s settings=%s prompt_last=%s\"},\"usage\":{\"input_tokens\":5,\"output_tokens\":2},\"modelUsage\":{\"claude-haiku-5-5\":{}}}\\n' \"$leak\" \"$CLAUDE_CODE_MAX_OUTPUT_TOKENS\" \"$file\" \"$settings\" \"$prompt_last\"\n",
        )
        .expect("script");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        std::env::set_var("DL_SECRET_PROBE", "1");
        let backend = ClaudePlanBackend::new(script, dir.clone(), 1 << 20);
        let request = ToolChatRequest {
            system: "sys".into(),
            messages: vec![super::super::types::Message {
                role: super::super::types::Role::User,
                content: vec![super::super::types::ContentBlock::Text {
                    text: "hi".into(),
                    cache_control: None,
                }],
            }],
            tools: Vec::new(),
            max_tokens: None,
            tool_choice: Default::default(),
            output_schema: None,
        };
        let response = backend
            .complete(
                &request,
                &CallTarget {
                    model: MODEL.into(),
                    max_tokens: 321,
                    temperature: None,
                    effort: None,
                },
            )
            .await
            .expect("fake cli answer");
        assert_eq!(
            response.content,
            vec![super::super::types::ContentBlock::Text {
                text: "leak=0 max=9025 file=1 settings=[] prompt_last=1".into(),
                cache_control: None,
            }]
        );
        assert_eq!(response.usage.map(|u| u.input_tokens), Some(5));
        let leftover = std::fs::read_dir(&dir)
            .expect("dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("system-"))
            .count();
        assert_eq!(leftover, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_cut_generation_stops_a_cli_that_keeps_running() {
        let dir =
            std::env::temp_dir().join(format!("dl-ai-claude-plan-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let script = dir.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{}' '{}' '{}'\nexec sleep 60\n",
                started(),
                stopped_for("max_tokens"),
                tool_result(true)
            ),
        )
        .expect("script");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let backend = ClaudePlanBackend::new(script, dir.clone(), 1 << 20);
        let prompt = emulation::EmulatedPrompt {
            system: "sys".into(),
            user: "hi".into(),
            images: Vec::new(),
            schema: json!({"type": "object"}),
        };
        let begun = Instant::now();
        let error = backend
            .run(MODEL, &prompt, 100, &mut CliObservation::new())
            .await
            .err()
            .expect("cut generation");
        assert!(begun.elapsed().as_secs() < 30);
        assert_eq!(error.reason, "output_token_maximum");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn claude_plan_serves_forced_tool_choices_with_the_forced_schema() {
        let dir =
            std::env::temp_dir().join(format!("dl-ai-claude-plan-forced-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let script = dir.join("claude");
        let schema_dump = dir.join("schema.json");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat >/dev/null\nprev=\nfor a in \"$@\"; do if [ \"$prev\" = --json-schema ]; then printf '%s' \"$a\" > \"{}\"; fi; prev=\"$a\"; done\nprintf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"structured_output\":{{\"tool_calls\":[{{\"name\":\"submit_answer\",\"input\":{{\"text\":\"fertig\\n</answer>\"}}}}]}},\"usage\":{{\"input_tokens\":3,\"output_tokens\":2}},\"modelUsage\":{{\"{MODEL}\":{{}}}}}}'\n",
                schema_dump.display()
            ),
        )
        .expect("script");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        let backend = ClaudePlanBackend::new(script, dir.clone(), 1 << 20);
        assert!(!backend.forwards_tool_choice());
        assert!(backend.supports_forced_tool_choice());
        let tools = vec![
            super::super::types::ToolSpec {
                name: "lookup".into(),
                description: "Lookup".into(),
                input_schema: json!({"type": "object"}),
                cache_control: None,
            },
            super::super::types::ToolSpec {
                name: "submit_answer".into(),
                description: "Submit".into(),
                input_schema: json!({"type": "object"}),
                cache_control: None,
            },
        ];
        for (choice, expected_enum) in [
            (
                super::super::types::ToolChoice::Any,
                json!(["lookup", "submit_answer"]),
            ),
            (
                super::super::types::ToolChoice::Tool {
                    name: "submit_answer".into(),
                },
                json!(["submit_answer"]),
            ),
        ] {
            let request = ToolChatRequest {
                system: "sys".into(),
                messages: vec![super::super::types::Message {
                    role: super::super::types::Role::User,
                    content: vec![super::super::types::ContentBlock::Text {
                        text: "hi".into(),
                        cache_control: None,
                    }],
                }],
                tools: tools.clone(),
                max_tokens: None,
                tool_choice: choice,
                output_schema: None,
            };
            let response = backend
                .complete(
                    &request,
                    &CallTarget {
                        model: MODEL.into(),
                        max_tokens: 100,
                        temperature: None,
                        effort: None,
                    },
                )
                .await
                .expect("forced cli answer");
            assert_eq!(
                response.stop_reason,
                super::super::types::StopReason::ToolUse
            );
            let [super::super::types::ContentBlock::ToolUse { name, input, .. }] =
                response.content.as_slice()
            else {
                panic!("expected tool use block")
            };
            assert_eq!(name, "submit_answer");
            assert_eq!(input["text"], "fertig");
            let seen_schema: Value =
                serde_json::from_str(&std::fs::read_to_string(&schema_dump).expect("schema"))
                    .expect("json");
            assert!(seen_schema["properties"].get("answer").is_none());
            assert_eq!(seen_schema["required"], json!(["tool_calls"]));
            assert_eq!(
                seen_schema["properties"]["tool_calls"]["minItems"],
                json!(1)
            );
            assert_eq!(
                seen_schema["properties"]["tool_calls"]["items"]["properties"]["name"]["enum"],
                expected_enum
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn output_tokens_add_thinking_reserve_and_envelope_up_to_the_model_limit() {
        let backend =
            ClaudePlanBackend::new(PathBuf::from("/bin/claude"), PathBuf::from("/tmp"), 1);
        for (asked, limit) in [
            (0, None),
            (1_216, Some(9_920)),
            (16_384, Some(33_280)),
            (20_000, Some(40_512)),
            (63_800, Some(128_000)),
            (u32::MAX, Some(128_000)),
        ] {
            let call = CallTarget {
                model: MODEL.into(),
                max_tokens: asked,
                temperature: None,
                effort: None,
            };
            assert_eq!(sent_output_tokens(asked), limit, "{asked}");
            assert_eq!(backend.sent_max_tokens(&call), limit, "{asked}");
            let command = backend.command(MODEL, Path::new("/tmp/system.txt"), "{}", asked);
            let env_value = command
                .as_std()
                .get_envs()
                .find_map(|(name, value)| {
                    (name == "CLAUDE_CODE_MAX_OUTPUT_TOKENS").then_some(value)
                })
                .flatten()
                .and_then(|value| value.to_str())
                .map(str::to_owned);
            assert_eq!(env_value, limit.map(|value| value.to_string()), "{asked}");
        }
    }
}
