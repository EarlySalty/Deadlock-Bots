# Task: gateway slots for the forum evaluation

## Goal

`dl-ai-gateway` serves a bulk job of Deadlock Brain that evaluates the official forum: `brain_forum_extract` on `claude-sonnet-5-6` and `brain_forum_synthesis` on `claude-opus-5-6`.

## Change: subscription instead of API (user decision)

Both slots now run on `claude_plan_forum` (kind `claude_plan`, `concurrency` 2, `queue_timeout_ms` 300000, no fallback). The provider `anthropic_forum` is gone. Sections below that name the API provider describe the first version; this section and "Notes for the caller" are current.

- Own semaphore per provider entry, so the job takes no place of the shared `claude_plan` entry. Both entries use the same `work_dir`; prompt files carry the process id and a process-wide counter.
- The subscription window itself is shared. A forum run that exhausts it also blocks `claude_plan` for the live Brain slots. In the live config that is their first provider, so they move to antigravity and then to the paid API.
- Data sent: system prompt, forum text and schema, plus what the CLI adds itself (working directory path, OS version, date, model name, a `metadata` field). Same command line as the other `claude_plan` slots: no tools, no MCP servers, no settings, no session persistence.
- The CLI alone would repeat a truncated answer up to 5 times. The gateway follows the stream, reports `max_tokens` after the first truncated generation and ends the CLI. That generation still has to end inside the 600 s slot timeout.
- The parser changes apply to every slot on a `claude_plan` provider. Slots with a target behind `claude_plan` fall back as before. The `moderation_*` slots have it last: a refusal or exhausted output retries now end as 502 without a second attempt, before as 503 with one. Details in `GATE-SWEEP.md`.

### Bug fixed on the way: truncated CLI answers

- Mechanism: with `stop_reason: max_tokens` the CLI ends with `error_max_structured_output_retries`. The parser mapped that to `Unavailable`, and the gateway repeated the whole call. Shown with the real CLI against a local stub.
- Why it was possible: for failed results `parse_result` recognised a truncation only by the text "output token maximum" and never read `stop_reason`.
- Why nobody noticed: no test covered a failed result with a stop reason, and the reported reason was only `result_error`.
- Same pattern elsewhere: `antigravity_plan` and `chat_backend` still cannot report an upstream truncation (follow-up). The other billed endings of the CLI had the same defect and are fixed with it, see `GATE-SWEEP.md`.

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
| `queue_timeout_ms` | 300000 | Applies per attempt. |
| `deadline_ms` | 1805000 | Two attempts with queue and call, plus one backoff. |
| `cancel_on_shutdown` | true | Both forum slots only. The job is resumable, so its calls end at once when the gateway stops. |
| `shutdown_drain_ms` | 5000 | Whole gateway. Time live calls get after the stop signal. 5000 is also the upper bound and the default when the key is missing. |
| `concurrency` | 2 | Shared by both slots, own pool. |

`temperature` stays unset because both models reject other values than 1. `effort` stays unset; the API default is `medium`.

## Bug fixed on the way

- Mechanism: `parse_response` mapped every stop reason except `end_turn`, `stop_sequence`, `tool_use` and `max_tokens` to `invalid_output: stop_reason`. For `refusal`, `schema_enforcement_failed` and `model_context_window_exceeded` the API answers HTTP 200 with billed usage; reason, model and usage were dropped. Shown by the fixture test in `anthropic_http.rs`, not by a live call.
- Why it was possible: `BackendError` carried only a kind and a fixed reason, so a failure had no place for model or usage.
- Why nobody noticed: the slots with a fallback were answered by the next provider, and the ledger row only said `invalid_output` without tokens.
- Same pattern in the parser: missing model, missing content, malformed or unknown content block and unknown stop reason now keep model, usage and request id too. `body_too_large` and `invalid_json` have no readable usage.
- Same pattern elsewhere: `claude_plan` (fixed by the subscription change), `antigravity_plan` and `chat_backend` build their stop reason locally in `emulation::decision` and cannot report an upstream truncation. This is outside this change. `codex_plan` uses the same parser and is fixed with it.

Routing and HTTP status stay as before (502, fallback allowed). The error JSON gained `stop_reason`, `model` and `usage`.

## Stopping the gateway (gate round 1)

- Mechanism: the shutdown waited for every open request without a limit, so a 600 s forum call kept all callers out until the process was killed. The binding limit is not the 90 s of systemd: `dl-infisical-env` kills its child 10 s after the stop signal. A killed call leaves its ledger row in `started`.
- Why it was possible: the drain was written for slots that end after 120 s at most and had no limit of its own.
- Why nobody noticed: no test covered the stop path, and the launcher limit is not visible in the unit or the gateway config.
- Now: at the stop signal running, queued and waiting forum calls end at once. Live calls get `shutdown_drain_ms`, then they are cancelled too. Cancelled calls close their ledger row as `cancelled`. The longest possible stop is 5 s drain, 3.5 s to close and 0.5 s for the runtime, 9 s in total. `TimeoutStopSec=15` is the outer limit.
- Class swept in the branch: every await a call can hang on (`grep -n "await" router.rs`): queue, ledger begin, backend, retry backoff and ledger finish (own 2 s limit). In `drain.rs` the wait for connections and the wait for ledger writes of dropped calls share the hard limit.
- Same pattern elsewhere: the 10 s in `dl-infisical-env` is hard-coded and applies to every service it starts. Live calls that need more than 5 s after a stop signal are therefore cut off; more time needs a launcher option first.
- Rollout: the first restart still runs the old binary's shutdown. The release installer does not copy the unit file, so `TimeoutStopSec` has to be installed separately.

## Notes for the caller

- Send header `x-dl-ai-slot` with the slot name and `output_schema` in the body. Both models reject a forced `tool_choice`.
- Use the output only at `stop_reason = "end_turn"` and read the last text block. `max_tokens` means truncated; thinking counts toward the limit.
- Success: `model`, `stop_reason`, `usage`. All-zero `usage` means the provider reported none.
- HTTP 502 with `error.usage`: billed but unusable, `error.usage` is null when the provider reported none, with `error.model` and `error.stop_reason`. `error.stop_reason` is null and `error.message` names the cause when the reply had another defect, for example an unknown content block. `error.model` is empty when the reply named none. The gateway does not retry it. `schema_enforcement_failed` can succeed on resend, `refusal` usually repeats.
- HTTP 503 with message `cancelled: shutting_down`: the gateway is restarting. The gateway does not retry it; resend after it is back. A call that was already running may be billed.
- Keep at most 2 calls in flight over both slots. More calls queue and end after 5 minutes as 529 `busy: queue_timeout`.
- A call can take up to about 30 minutes including queue and retry. The client timeout has to cover that, or the caller sets `x-dl-ai-timeout-ms`.
- Subscription limit: HTTP 429, no retry by the gateway. The object `error.usage_limit` marks it:

  `{"type":"error","error":{"type":"rate_limit_error","message":"limit: usage_limit","usage_limit":{"window":"five_hour","resets_at":1798055400}}}`

  `window` is the CLI's name (`five_hour`, `seven_day`), `resets_at` is Unix seconds; both can be null. The header `Retry-After` gives whole seconds until the reset and is present only when the reset is in the future.
- Temporary rate limit: HTTP 429 with message `limit: rate_limit`, without `error.usage_limit` and without `Retry-After`. Before this change `claude_plan` reported these as `limit: usage_limit` too; status and type are unchanged.
- Truncated, after the first truncated generation:

  `{"type":"error","error":{"type":"api_error","message":"invalid_output: output_token_maximum","stop_reason":"max_tokens","model":"claude-opus-5-6","usage":{"input_tokens":10,"output_tokens":77,"cache_creation_input_tokens":2,"cache_read_input_tokens":3}}}`

- Same shape, other endings of a billed reply (message without the `invalid_output: ` prefix, then `error.stop_reason`): `refusal`, `schema_enforcement_failed` and `model_context_window_exceeded` with the same name; `structured_output_retries`, `missing_structured_output`, `unexpected_subtype`, `unknown_model`, `oversized_output` and `stop_reason` with null.
- Failed upstream calls (API status 400, 401, 5xx) and CLI or transport failures stay HTTP 503 (`unavailable: result_error` and similar), without `model` and `usage`. The gateway has already tried them twice. When an earlier turn of that CLI run was billed, its usage is lost.

## Checks, gate round 1 fix of the subscription change

- Real CLI 2.1.355 through the example gateway against a local stub, dummy token: 22 reply shapes and 40 repeats of the truncated ones. Results and upstream call counts in `GATE-SWEEP.md`.
- `cargo-slot test -p dl-ai -p dl-ai-gateway`: 237 and 17 passed, 2 ignored. Clippy for both crates: green. `rustfmt --check` on the changed files and `git diff --check`: green.
- `--check-config` on the repo config: `config ok: 9 slots`.
- Not checked: a real truncated answer from the subscription, and the forum slots themselves.

## Checks, subscription change

- Real CLI, one neutral call per model: `claude-sonnet-5-6` and `claude-opus-5-6` answered with valid structured output, `apiKeySource: none`.
- HTTP, router and real CLI against a local stub that sends the limit headers, with a dummy token: 429 with window, reset time and `Retry-After` for `five_hour` and `seven_day`, one upstream call each. The run used the example binary with slot `brain_answer`, not the forum slots. A real exhausted window was not observed.
- `cargo-slot test -p dl-ai -p dl-ai-gateway`: 230 and 17 passed, 2 ignored. Clippy for both crates: green.
- `--check-config` on the repo config: `config ok: 9 slots`.
- `cargo-slot build --workspace --exclude dl-knowledge`: green. `dl-knowledge` needs OpenSSL headers that the build machine lacks.
- Workspace clippy: red in `dl-tierlist`, `dl-answer`, `dl-community` and `dl-verbinder`, all in files this branch does not change. No code outside `tool_chat` builds a `BackendError` literal.
- `cargo fmt --all -- --check`: red only on files outside this change.
- Not checked: a real call near 600 s or 20000 tokens.

## Checks, first version

- `cargo-slot test -p dl-ai -p dl-ai-gateway`: 227 and 16 passed, 2 ignored.
- `cargo-slot clippy -p dl-ai -p dl-ai-gateway --all-targets --no-deps -- -D warnings`: green. The workspace run stops at an existing `result_large_err` in `dl-discord/src/gateway.rs`.
- `cargo-slot build --workspace --exclude dl-knowledge`: green before the gate round 1 fix, not repeated after it. `dl-knowledge` needs OpenSSL headers that the build machine lacks.
- `cargo fmt --all -- --check`: red on files outside this change, none of the changed files.
- `--check-config` on the repo config: `config ok: 9 slots`.
- Not checked: a real restart of the service. The stop path is tested over a real socket with a recording ledger.
- Not checked: a real API call, because this task allows no paid calls. Opus 5.6 needs 30-day data retention on the organization, otherwise it answers 400.
