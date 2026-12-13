# Gateway: cache_control, tool_choice, caller timeout, shadow slot

Goal: dl-ai-gateway serves Brain Core v2 prompt caching and its call contract.
Acceptance: system blocks, tools and message blocks carry cache_control to the anthropic_api wire;
tool_choice auto/none/any/tool reaches the anthropic_api wire; x-dl-ai-timeout-ms caps the whole
slot call; client disconnect drops the upstream call; usage keeps cache token counts; slot
brain_core_v2_shadow ships in config/dl-ai-gateway.toml.
Out of scope: live config, deploy, restart, model or cost changes.

## Findings on origin/main 765af22cc (brief said caching never happens; that was stale)

- Already present before this change: SystemPrompt::Blocks and SystemPrompt::wire() keep system
  as blocks on the anthropic wire; ToolSpec, Message ContentBlock, ToolResult blocks and image
  blocks carry cache_control (with 5m/1h ttl); breakpoint validation (max 4, ttl order, empty
  text); Usage carries cache_creation_input_tokens and cache_read_input_tokens, filled by
  parse_response from the anthropic usage object and returned by the gateway and logged in
  AI_GATEWAY_SERVED. Commits 1b5446ed4, a3a883d46, 82f74be08.
- Missing and added here: tool_choice any/tool, caller timeout header, shadow slot.

## Changes

- types.rs: ToolChoice {Auto, None, Any, Tool{name}} (wire-shaped serde), ToolChatRequest.tool_choice.
- anthropic_http.rs: wire_request emits tool_choice when not auto and tools are present.
  Backend flag forwards_tool_choice: true for with_api_key (anthropic_api), false for new()
  (codex_plan proxy).
- backend.rs: ToolBackend::forwards_tool_choice (default false).
- router.rs: complete_within(slot, request, budget) caps the slot deadline (min of slot
  deadline and caller budget; Duration clamp before Instant add, no overflow). Targets that cannot
  forward a forced tool_choice are skipped; if none can, RouteError::Failed InvalidRequest
  "tool_choice_unsupported" (HTTP 400). tool_choice none on a non-forwarding backend strips tools
  (previous behaviour); auto unchanged.
- http.rs: tool_choice parsed to the shared type, validated (any needs tools, tool name must be in
  tools), tools are no longer dropped for none (anthropic keeps the cache prefix). Header
  x-dl-ai-timeout-ms (positive integer ms, else 400) feeds complete_within.
- config/dl-ai-gateway.toml: slot brain_core_v2_shadow, identical to brain_answer.

## Behaviour per backend

| backend | auto | none | any / tool |
|---|---|---|---|
| anthropic_api | omitted | forwarded, tools kept | forwarded |
| claude_plan, codex_plan, fireworks, openai_compatible | as before | tools stripped as before | typed invalid_request tool_choice_unsupported, target skipped in the fallback chain |

Client disconnect: proven by a real TCP test (axum::serve): after the client socket closes the
handler future and the backend future are dropped. reqwest call, semaphore permit and
claude_plan child (kill_on_drop) go with it; a begun ledger row is closed as cancelled by
usage::Attempt::drop.

## Open points

- disable_parallel_tool_use on tool_choice is not carried (was ignored before as well).
- Live config lacks the new slot until the maintainer adds it; deploy not done on purpose.
- With a forced tool_choice and a fallback chain of anthropic_api then claude_plan, the plan
  target is skipped, so an anthropic failure is reported as itself.
- codex_plan is served by the local proxy through AnthropicHttpBackend::new and is treated as
  non-forwarding (conservative); flip it if the proxy is known to accept tool_choice.

## Checks

- rustfmt on touched files clean; the package fmt check only shows the pre-existing diff in
  crates/dl-ai/src/gateway_chat.rs (not touched).
- clippy for dl-ai and dl-ai-gateway with all targets and warnings as errors: clean.
- build of dl-ai-gateway: ok.
- tests for dl-ai and dl-ai-gateway with `--features testing -- --include-ignored` and no-fail-fast:
  dl-ai 183 passed, 1 failed (usage::tests::lokale_datenbank_...: needs CENTRAL_TEST_DSN, unset in
  this shell, file untouched); dl-ai-gateway 11 passed.
- TESTNACHWEIS[TW-1]: 194 passed, 0 ignored | Baseline: 1 rot (CENTRAL_TEST_DSN fehlt)
- git diff --check clean; gitleaks on the staged diff: no leaks.

## Integrator addition 2026-12-13

Slot `brain_core_v2` ships next to `brain_core_v2_shadow`: same provider, model and limits as `brain_answer`.
`brain-serve` refuses equal names for the serving and the shadow slot and its example config names both, so served and shadow traffic stay separately measurable.
