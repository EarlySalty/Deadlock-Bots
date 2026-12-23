# Gate sweep, round 1 (base of the fix: `761d9372d`)

Code: `rust/crates/dl-ai/src/tool_chat/claude_plan.rs`, `claude_reply.rs` (new), `anthropic_http.rs`.

## Class 1: a billed reply that ended for good keeps stop reason, model, usage and session id and is not repeated

Search: every `Err(`, `ok_or_else`, `map_err`, `?` and `BackendError::` in `parse_result`, `last_result`, `run` and `complete` of `claude_plan.rs`, compared with every exit of `parse_response` in `anthropic_http.rs`.
Members: 26. Fixed 12, exempt 14.

| # | Exit | State | Now, or reason for the exemption |
|---|---|---|---|
| 1 | failed result, `stop_reason: max_tokens` or text "output token maximum" | fixed | `output_token_maximum`, 502. Also ended early, see class 2 |
| 2 | failed result, `refusal` | fixed | `refusal`, 502 |
| 3 | failed result, `schema_enforcement_failed` | fixed | same name, 502 |
| 4 | failed result, `model_context_window_exceeded` or text "context window limit" | fixed | same name, 502 |
| 5 | failed result, `error_max_structured_output_retries` with another stop reason | fixed | `structured_output_retries`, 502, `stop_reason` null |
| 6 | failed result, other unknown subtype | fixed | `unexpected_subtype`, 502 |
| 7 | failed result, subtype `success`, unknown stop reason, usage above zero | fixed | `stop_reason`, 502, `stop_reason` null |
| 8 | successful result with another subtype | fixed | `unexpected_subtype` with reply data |
| 9 | successful result without `structured_output` | fixed | `missing_structured_output`, or the stop reason when it is a known one |
| 10 | successful result, `modelUsage` names no single model | fixed | `unknown_model`; model from the stream, else empty |
| 11 | `complete`: `emulation::decision` rejects the output | fixed | same reason as before, plus model, usage, session id |
| 12 | `last_result`: `oversized_output` | fixed | plus the data seen in the stream |
| 13 | failed result with `api_error_status` set (400, 401, 5xx) | exempt | the last API call failed, so the call is transient; 503 as before. When an earlier turn of the same CLI run was billed, its usage is lost (open point) |
| 14 | 529 or "overloaded" | exempt | meaning unchanged |
| 15 | plan limit, with or without the rejected-window event | exempt | 429 `usage_limit` unchanged. A reply that carries billed data wins over the event |
| 16 | 429 or rate limit text | exempt | 429 `rate_limit` unchanged |
| 17 | `error_during_execution`, or `success` with zero usage and no known stop reason | exempt | transport failure inside the CLI; `result_error`, transient |
| 18 | `stdout_failed` | exempt | broken pipe, transient |
| 19 | `no_result`, `exit_failure`, `wait_failed` | exempt | the CLI ended without a result. After a truncated generation the truncation is reported instead. `wait_failed` no longer discards a result that was read |
| 20 | `stdin_failed` | exempt | only without a result, transient |
| 21 | `spawn_failed`, `no_stdin`, `no_stdout` | exempt | before the call |
| 22 | `prompt_file` | exempt | before the call |
| 23 | `schema`, `content` | exempt | before the call |
| 24 | `emulation::prompt` | exempt | before the call |
| 25 | `slot_timeout` in the router | exempt | the reply had not ended |
| 26 | line that is not JSON | exempt | skipped as before; the result line decides |

Edges:

- Usage missing or all zero: `usage` is filled from the stream, else null. The CLI's `usage` leaves out the last turn after exhausted retries (308 against 385 output tokens), so the larger value of `usage` and `modelUsage` counts per field.
- Model missing: filled from the stream, else an empty string. Before, the requested model was reported although no reply had named it.
- Zero usage does not make an ending transient when the CLI names it: a known stop reason, the two error texts, exhausted output retries and unknown subtypes are 502 with `usage` null. Only member 7 needs usage above zero, because subtype `success` with an unknown stop reason says nothing about a reply by itself.
- A valid structured output is served whatever its stop reason is: the CLI has checked it against the schema.

### Effect on the other `claude_plan` slots

The kind of members 2 to 7 changes from `Unavailable` to `InvalidOutput`. Members 8 to 12 were `InvalidOutput` before (checked against `761d9372d`). Both kinds allow the fallback.

- `claude_plan` with a target behind it (`brain_*` slots): same path as before, the next target answers.
- `claude_plan` as the last target (`moderation_*` slots): 502 without a second attempt, before 503 with one. Justified: the CLI has already used its own retries, and the second attempt bills the same content again.
- The early end of class 2 applies to these slots too. The CLI could sometimes continue a cut text or thinking turn and still deliver an answer. Now the next target answers, and for `moderation_*` the call ends as 502. Justified: the task asks for the report after the first truncated generation, each continuation bills the whole prompt again, and the live slots give `claude_plan` 20 to 30 s per attempt.
- No caller separates 502 from 503: `gateway_chat.rs` maps both to `Provider`, Brain's `transport.rs` tests for a server error.

## Class 2: a truncated answer is reported as `max_tokens` after the first truncated generation

Search: every way the CLI goes on after a generation that hit a token limit, measured with the real CLI 2.1.355 against a local stub and a dummy token.
Members: 6. Fixed 5, exempt 1.

| Generation | Upstream calls, CLI alone | Through the gateway, `attempts = 2` | State |
|---|---|---|---|
| tool call cut off | 5 | 1 | fixed |
| tool call cut off, slow stream | 5 | 1 | fixed |
| text cut off | 4 | 1 | fixed |
| thinking cut off | 4 | 1 | fixed |
| context window full | 4 | 1, once 2 | fixed |
| `max_tokens` with a complete, valid output | 1 | 1, HTTP 200 | exempt, the answer is usable |

How: `StreamedReply` follows the stream. When a generation ended at the limit and the CLI rejects its output or continues, the gateway reports the truncation and kills the CLI. No timeout is involved.

The kill races the CLI's next request. In 47 gateway runs over the five fixed members 46 had one upstream call and one (context window) had two. The guarantee is therefore: one truncated generation is reported, at most a second request may be started and aborted. Its usage is not in the report.

Rejected: `MAX_STRUCTURED_OUTPUT_RETRIES` 0 or 1. It gives one upstream call and a normal answer still works, but the result then has `stop_reason: null` and zero usage, and the CLI no longer repairs an output that misses the schema. The live slots rely on that repair.

Remaining limit: the first generation itself has to end inside the 600 s slot timeout. For 20512 tokens that needs about 35 tokens per second. Not measured against the real API.

## Control runs through the gateway

| Case | HTTP | Upstream calls |
|---|---|---|
| valid answer | 200 | 1 |
| first output misses the schema, second is valid | 200 | 2 |
| output misses the schema every time | 502 `structured_output_retries` | 5, not repeated by the router |
| `refusal` | 502 `refusal` | 2, the CLI continues once by itself |
| `schema_enforcement_failed` | 502 | 2, same |
| text without structured output, unknown stop reason | 502 `missing_structured_output` | 2, same |
| empty reply | 502 `missing_structured_output` | 3 |
| HTTP 500 | 503 `result_error` | 2, one per gateway attempt |
| first output misses the schema, then HTTP 500 | 503 `result_error`, usage of the first turn lost | 3 |
| HTTP 400 | 503 `result_error` | 8, the CLI tries 4 times per gateway attempt (as before) |
| 429 with a rejected window in the headers | 429 `usage_limit` with window and reset | 1 |
| 429 without limit headers | 429 `usage_limit`, window and reset null (as before) | 1 |
| 529 | 529 `upstream_overloaded` | 2 |

No CLI process was left after any run. The runs used the example binary with slot `brain_answer` and one `claude_plan` target. The wrapper set `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, which production does not. Three runs without it (tool call cut, text cut, valid answer; other hosts blocked by a dead proxy) gave the same results.

Covered by unit tests only: `unexpected_subtype`, `unknown_model`, `oversized_output`, `stop_reason` and an output that `emulation::decision` rejects.

## Same pattern outside the branch

`antigravity_plan` and `chat_backend` cannot report an upstream truncation (follow-up in TASK.md).
