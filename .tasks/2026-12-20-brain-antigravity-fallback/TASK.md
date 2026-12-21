# Task: Antigravity Helium (High) FAQ Fallback for Deadlock Brain

## Goal

Add a locked-down Antigravity CLI (`agy`) fallback provider (`antigravity_plan`) to `dl-ai-gateway` for Deadlock Brain slots (`brain_answer`, `brain_bot_task`, `brain_core_v2`, `brain_core_v2_shadow`), using `gemini-helium-high` with `high` reasoning effort and the Codex-derived `no-em-dashes` writing skill, strictly restricted to Brain FAQ responses with zero system, filesystem, shell, web, or MCP privileges.

## Boundaries

- Only Brain slots (`brain_answer`, `brain_bot_task`, `brain_core_v2`, `brain_core_v2_shadow`) use `antigravity_plan` as fallback (after `claude_plan`). Moderation slots (`moderation_text`, `moderation_verify`, `moderation_image`) stay unchanged.
- Do not create any new token files on disk; reuse the existing `~/.gemini/antigravity-cli/antigravity-oauth-token` via symlink inside an isolated per-call `HOME` with an empty `mcp_config.json` (`{"mcpServers":{}}`) and `--no-server`.
- Do not execute any system, shell, filesystem, URL, browser, or MCP tools inside `agy`: use a dedicated `brain-faq` custom agent (`excludeDefaultComponents: true`, `tools: [finish]`, `commandExecutionPolicy: off`) plus strict `--settings` deny rules and fail-closed stream monitoring on unexpected tool calls.
- Do not modify `/home/nathanael/.config/deadlock-bots/dl-ai-gateway.toml`, restart services, or deploy to `/opt/deadlock/bots/current` without maintainer merge/approval.
- Do not extend legacy Python code.

## Acceptance Criteria

1. `dl-ai-gateway` validates `config/dl-ai-gateway.toml` with `[providers.antigravity_plan]` (`kind = "antigravity_plan"`, `effort = "high"`) and Brain slots falling back to `{ provider = "antigravity_plan", model = "gemini-helium-high", effort = "high" }`, while moderation slots do not reference `antigravity_plan`.
2. A live run of `AntigravityPlanBackend::complete` against the real `/home/nathanael/.local/bin/agy` binary with `gemini-helium-high` + `effort = "high"` returns a valid `ToolChatResponse` (both plain answer and forced `submit_answer` tool call), produces zero em dashes (`—`), exposes zero system/MCP tools (verified against an adversarial prompt), and leaves zero temporary directories or token files behind after completion.
3. All deterministic checks in `CODE-REVIEW.md` section 12 (`cargo fmt --all -- --check`, `SQLX_OFFLINE=true cargo clippy --workspace --all-targets -- -D warnings`, `SQLX_OFFLINE=true cargo build --workspace`, `SQLX_OFFLINE=true cargo test -p dl-ai -p dl-ai-gateway`, `git diff --check`) are green.
