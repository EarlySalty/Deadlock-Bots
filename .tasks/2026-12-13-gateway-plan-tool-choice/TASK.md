# Gateway: claude_plan fallback honours tool_choice and calls emulated tools

## Goal

Make `claude_plan` serve `ToolChoice::Any` and `ToolChoice::Tool { name }` through structured-output emulation, clarify the emulation system prompt so the CLI model uses `tool_calls` instead of claiming tools are unavailable, route forced `tool_choice` requests to `claude_plan` while keeping incapable backends refused, and strip stray trailing envelope closing tags (such as `</answer>`) from emulated outputs.

## Acceptance criterion

1. `dl-ai` and `dl-ai-gateway` deterministic checks pass (`rustfmt --check`, `cargo clippy -- -D warnings`, `cargo build`, `cargo test`, `git diff --check`, `gitleaks`).
2. Against a temporary local `dl-ai-gateway` binary on an alternate loopback port configured with only `claude_plan` for `brain_core_v2`, using the real `Deadlock-Brain` `origin/main` `prompts/core-v2` prompt and tool definitions:
   - 10 of 10 requests with `tool_choice: {"type": "any"}` return a `tool_use` block (and zero stray trailing envelope tags).
   - 5 of 5 requests with `tool_choice: {"type": "tool", "name": "submit_answer"}` return a `submit_answer` `tool_use` block (and zero stray trailing envelope tags).

## Boundaries (out of scope)

- No changes to `Deadlock-Brain` code or prompts.
- No changes to live config (`~/.config/deadlock-bots/dl-ai-gateway.toml`), live gateway process, or systemd services.
- No model, token limit, or timeout changes.
- No change for callers sending `tool_choice: auto` or no tools apart from the clearer emulation prompt text and stray tag cleanup.
- No merging or deploying.

## Four cause layers

1. **Mechanism (measured 2026-12-13):**
   At 12:55:33Z `anthropic_api` failed with `FailureKind::Billing`; slot `brain_core_v2` fell back to `claude_plan` for 185 calls. 63 of 121 answers returned after one round with zero tool calls and text claiming the lookup tool was unavailable in this session. One answer also leaked a trailing `</answer>` tag into the text.
2. **Why it was possible:**
   - `emulation::system_prompt` appended the JSON tool list after a caller system prompt written for native tools, without telling the CLI model (which runs with `--tools ""` and only sees its internal `StructuredOutput` tool) that the listed tools are executed by the host via `tool_calls` and are not missing.
   - `emulation::schema` ignored `request.tool_choice`, leaving both `answer` and `tool_calls` optional; `emulation::decision` did not enforce `ToolChoice::Any` / `ToolChoice::Tool { name }` / `ToolChoice::None`.
   - `ToolBackend::forwards_tool_choice` returned `false` for `ClaudePlanBackend`, so `router::can_serve` and `router::adapt_tool_choice` refused `Any` and `Tool { .. }` on `claude_plan`, leaving forced rounds with no fallback.
   - `emulation::decision` passed strings from `structured_output` (`answer` and `tool_calls[*].input`) through verbatim; neither `Deadlock-Bots` nor `Deadlock-Brain` `prompts/core-v2` emits `</answer>`, so stray closing tags emitted by the real CLI model inside `structured_output` JSON strings reached callers untouched.
3. **Why nobody noticed earlier:**
   - Under normal operation `anthropic_api` served `brain_core_v2` natively with real tool calling and native `tool_choice`, so `claude_plan` was only exercised when `anthropic_api` hit a billing failure.
   - Existing unit tests for `emulation` and `claude_plan` only tested `ToolChoice::Auto` with synthetic structured output JSON and did not exercise the real CLI with the `core-v2` prompt and forced `tool_choice`.
4. **Where else the same pattern lives (twins):**
   - `ChatProviderBackend` (`rust/crates/dl-ai/src/tool_chat/chat_backend.rs`) shares `emulation::prompt` and `emulation::decision`; it gets the clearer prompt text and stray envelope tag cleanup automatically, while remaining refused for forced `tool_choice` in `SlotRouter` because free-form `json_mode` cannot reliably enforce the forced schema.
   - `AnthropicHttpBackend::new` (`codex_plan` local proxy) also stays refused for forced `tool_choice` in `SlotRouter`.

## Changes

- `rust/crates/dl-ai/src/tool_chat/backend.rs`:
  - Added `ToolBackend::supports_forced_tool_choice(&self) -> bool`, defaulting to `self.forwards_tool_choice()`.
- `rust/crates/dl-ai/src/tool_chat/claude_plan.rs`:
  - Implemented `supports_forced_tool_choice(&self) -> bool { true }` on `ClaudePlanBackend` (keeping `forwards_tool_choice() == false`).
  - Passed `&request.tool_choice` into `emulation::decision`.
  - Added fake-CLI test verifying forced `Any` and `Tool { name }` schemas reach `--json-schema` and stray trailing `</answer>` is stripped from `tool_calls[*].input`.
- `rust/crates/dl-ai/src/tool_chat/router.rs`:
  - `can_serve` checks `backend.supports_forced_tool_choice()` so forced requests route to `claude_plan` as primary or fallback while keeping incapable backends (`codex_plan` proxy, `ChatProviderBackend`) refused.
  - `adapt_tool_choice` passes `ToolChoice::Any` and `ToolChoice::Tool { .. }` through to backends with `supports_forced_tool_choice()`, while still stripping tools for `ToolChoice::None` on non-forwarding backends.
  - Added router tests verifying fallback from failing `anthropic_api` to an emulated-forced backend on `Any` / `Tool { name }`, tool stripping on `None`, and `InvalidRequest("tool_choice_unsupported")` on `AnthropicHttpBackend::new` and `ChatProviderBackend`.
- `rust/crates/dl-ai/src/tool_chat/emulation.rs`:
  - `prompt` validates `request.tool_choice.check_against(&request.tools)` as `FailureKind::InvalidRequest`.
  - `schema` takes `&ToolChoice`:
    - `Any`: requires non-empty `tool_calls` (`minItems: 1`), omits `answer`, limits `name` enum to all tools.
    - `Tool { name }`: requires non-empty `tool_calls` (`minItems: 1`), omits `answer`, limits `name` enum to `[name]`.
    - `None`: requires `answer`, omits `tool_calls`.
    - `Auto` / no tools: schema unchanged.
  - `system_prompt` states plainly that listed tools are available in this conversation through `tool_calls`, do not appear as native tools, must not be claimed unavailable, and only count as failed when a `<tool_result>` says so; requires a call for `Any` / `Tool { name }` (filtering the tool definition list to the named tool for `Tool { name }`), keeps the option to answer for `Auto`, and keeps no-tool / `None` prompts unchanged.
  - `decision` takes `&ToolChoice`, rejects any forced output with extra properties (including `answer`), empty `tool_calls`, or disallowed tool names as `FailureKind::InvalidOutput`, rejects non-empty `tool_calls` on `ToolChoice::None` as `FailureKind::InvalidOutput`, and strips unmatched stray trailing envelope closing tags (`</answer>`, `</assistant>`, `</conversation>`, `</user>`, `</tool_call>`, `</tool_result>`, `</invoke>`, `</parameter>`, `</function_calls>`, `</antml:invoke>`, `</antml:parameter>`) from `answer` (string or `output_schema` object strings) and recursively from `tool_calls[*].input` string leaves.
  - Added contract tests for schema, system prompt, decision enforcement, and stray envelope tag stripping.
- `rust/crates/dl-ai/src/tool_chat/chat_backend.rs`:
  - Passed `&request.tool_choice` into `emulation::decision` (remains `supports_forced_tool_choice() == false`).

## Proof

### Deterministic checks
- `rustfmt --edition 2021 --check` on all 5 touched `.rs` files: clean (note: workspace-wide `cargo fmt --all -- --check` has pre-existing unrelated diffs in untouched crates such as `dl-verbinder`).
- `SQLX_OFFLINE=true cargo clippy -p dl-ai -p dl-ai-gateway --all-targets -- -D warnings`: clean.
- `SQLX_OFFLINE=true cargo test -p dl-ai -p dl-ai-gateway`:
  - `dl-ai`: 189 passed, 0 failed, 2 ignored (`usage::tests::journalbeleg_stderr_kind` and `usage::tests::lokale_datenbank_...`).
  - `dl-ai-gateway`: 11 passed, 0 failed, 0 ignored.
- `SQLX_OFFLINE=true cargo build -p dl-ai-gateway`: ok.
- `git diff --check`: clean.
- `gitleaks git --redact --staged`: no leaks found.

### Real loopback gateway check (2026-12-13)
- Built `rust/target/debug/dl-ai-gateway` started on `127.0.0.1:18799` against a throwaway local PostgreSQL 16 instance (temp dir + ephemeral port, `20261005120200_llm_usage_attempts.sql`, torn down on exit) with a temporary config containing only the `claude_plan` provider and `brain_core_v2` slot structure from `~/.config/deadlock-bots/dl-ai-gateway.toml` (live gateway on `127.0.0.1:18790` untouched).
- Loaded real V2 system prompt (`prompts/core-v2/system.md`, `prompts/core-v2/profiles/public_game.md`) and 6 public tools (`game_entity`, `game_mechanics`, `game_patches`, `game_meta`, `community_knowledge`, `submit_answer`) from `Deadlock-Brain` `origin/main`.
- **Phase 1 (`tool_choice: {"type": "any"}`, 10 invented Deadlock game questions): 10/10 passed** (HTTP 200, `x-dl-ai-provider: claude_plan`, `stop_reason: tool_use`, non-empty `tool_use` blocks calling `game_entity`, `game_patches`, `game_meta`, `game_mechanics`; 0 stray envelope tags; 2.4s–4.6s per call).
- **Phase 2 (`tool_choice: {"type": "tool", "name": "submit_answer"}`, 5 simulated final rounds): 5/5 passed** (HTTP 200, `x-dl-ai-provider: claude_plan`, `stop_reason: tool_use`, only `submit_answer` called with valid `status`, `text`, `citations`; 0 stray envelope tags; 3.4s–5.1s per call).

## Open points

- `FailureKind::InvalidOutput` is intentionally not retried inside `SlotRouter` (existing contract tested in `router.rs`), while `allows_fallback()` stays `true`, HTTP maps it to `502`, and `claude -p --json-schema` performs its own internal validation retry.
- `rust/scripts/central_test_db.sh` could not connect to Docker socket as this user (`permission denied` on `/var/run/docker.sock`); the real gateway verification instead used a throwaway local `/usr/lib/postgresql/16/bin` cluster in `/tmp` with the exact `public.llm_usage` migration and cleaned it up on exit.
- Review (`/code-review high` + confirmation) and PR opening are left to the orchestrator thread per task instructions ("Work alone, start no subagents", "Commit and push your branch, then report").
