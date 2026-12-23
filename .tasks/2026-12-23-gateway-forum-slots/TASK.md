# Task: gateway slots for the forum evaluation

## Goal

`dl-ai-gateway` serves a bulk job of Deadlock Brain that evaluates the official forum: `brain_forum_extract` on `claude-sonnet-5-6` and `brain_forum_synthesis` on `claude-opus-5-6`.

## Boundaries

- Own provider `anthropic_forum`, so the job never takes a place from live Brain answers or moderation.
- No fallback: the job records the model per row and pauses on failure.
- Existing slots and providers stay unchanged. No deploy, no live config change, no paid API call in this task.

## Acceptance criterion

The gateway's own loader accepts the config, both slots have exactly one target on their own provider, and a caller can read model, usage and the reason for truncated or unusable output from every billed reply.

## Settings, chosen by the worker

| Setting | Value | Reason |
|---|---|---|
| `max_tokens` | 20000 | Thinking counts toward it. The official SDKs refuse non-streaming calls above 21,333, and the gateway does not stream. |
| `timeout_ms` | 600000 | Ten minutes. The official docs recommend streaming or batches above that, and the SDKs check for it. |
| `request_timeout_ms` | 610000 | The slot timeout fires first and is reported as a timeout, which is not retried. |
| `queue_timeout_ms` | 300000 | Applies per attempt. |
| `deadline_ms` | 1805000 | Two attempts with queue and call, plus one backoff. |
| `concurrency` | 4 | Shared by both slots, same as the other API providers. |

`temperature` stays unset because both models reject other values than 1. `effort` stays unset; the API default is `medium`.

## Bug fixed on the way

- Mechanism: `parse_response` mapped every stop reason except `end_turn`, `stop_sequence`, `tool_use` and `max_tokens` to `invalid_output: stop_reason`. For `refusal`, `schema_enforcement_failed` and `model_context_window_exceeded` the API answers HTTP 200 with billed usage; reason, model and usage were dropped. Shown by the fixture test in `anthropic_http.rs`, not by a live call.
- Why it was possible: `BackendError` carried only a kind and a fixed reason, so a failure had no place for model or usage.
- Why nobody noticed: the slots with a fallback were answered by the next provider, and the ledger row only said `invalid_output` without tokens.
- Same pattern elsewhere: the ledger also writes no tokens when a 200 reply has an unknown content block or stop reason. `claude_plan`, `antigravity_plan` and `chat_backend` build their stop reason locally in `emulation::decision` and cannot report an upstream truncation. Both are outside this change. `codex_plan` uses the same parser and is fixed with it.

Routing and HTTP status stay as before (502, fallback allowed). The error JSON gained `stop_reason`, `model` and `usage`.

## Notes for the caller

- Send header `x-dl-ai-slot` with the slot name and `output_schema` in the body. Both models reject a forced `tool_choice`.
- Use the output only at `stop_reason = "end_turn"` and read the last text block. `max_tokens` means truncated; thinking counts toward the limit.
- Success: `model`, `stop_reason`, `usage`. All-zero `usage` means the provider reported none.
- HTTP 502 with `error.stop_reason`: billed but unusable, with `error.model` and `error.usage`. The gateway does not retry it. `schema_enforcement_failed` can succeed on resend, `refusal` usually repeats.
- Keep at most 4 calls in flight over both slots. More calls queue and end after 5 minutes as 529 `busy: queue_timeout`.
- A call can take up to about 30 minutes including queue and retry. The client timeout has to cover that, or the caller sets `x-dl-ai-timeout-ms`.
- The API key is shared with Brain answers and moderation, so upstream rate limits are shared too. HTTP 429 is passed on without a retry.

## Checks

- `cargo-slot test -p dl-ai -p dl-ai-gateway`: 224 and 12 passed, 2 ignored.
- `cargo-slot clippy -p dl-ai -p dl-ai-gateway --all-targets --no-deps -- -D warnings`: green. The workspace run stops at an existing `result_large_err` in `dl-discord/src/gateway.rs`.
- `cargo-slot build --workspace --exclude dl-knowledge`: green. `dl-knowledge` needs OpenSSL headers that the build machine lacks.
- `cargo fmt --all -- --check`: red on files outside this change, none of the changed files.
- `--check-config` on the repo config: `config ok: 9 slots`.
- Not checked: a real API call, because this task allows no paid calls. Opus 5.6 needs 30-day data retention on the organization, otherwise it answers 400.
