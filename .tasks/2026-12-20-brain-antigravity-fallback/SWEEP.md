# Integrator Twin Sweep (Round 1 -> Round 2)

## Class 1: Datenschutz disclosure texts naming external AI providers
- Pattern: `Fireworks` / `Anthropic` across `assets/` and `rust/bin/dl-bot/src/`
- Members found (2):
  1. `assets/regelwerk_texts.toml:28` — FIXED (names Claude/Anthropic and Gemini/Google for Deadlock Brain alongside Fireworks AI)
  2. `rust/bin/dl-bot/src/serversync/regelwerk_publish.rs:66` — FIXED (identical updated compile default)

## Class 2: Inclusive `input_tokens` double-counted with `cache_read_input_tokens`
- Pattern: `cache_read` across `git diff origin/main...HEAD`
- Members found (1):
  1. `rust/crates/dl-ai/src/tool_chat/antigravity_plan.rs` (`usage()`) — FIXED (subtracts `cache_read_tokens` from inclusive `input_tokens` when `total == input + output` or `total == 0`, verified empirically on live 2-turn `agy` result `9846 + 383 = 10229` with `cache_read_tokens = 5170`; preserves disjoint reporting too)

## Class 3: Fallback time budget (queue + call timeout + caller ceiling)
- Pattern: `queue_timeout_ms` / `timeout_ms` / `request_timeout_ms` / `deadline_ms` / `refresh_timeout_ms` in `config/dl-ai-gateway.toml` and `rust/crates/dl-ai/src/tool_chat/config.rs`
- Members found (7):
  1. `config/dl-ai-gateway.toml` `[providers.claude_plan]` — FIXED (`queue_timeout_ms = 5000`)
  2. `config/dl-ai-gateway.toml` `[providers.antigravity_plan]` — FIXED (`queue_timeout_ms = 5000`, `refresh_timeout_ms = 10000`)
  3. `config/dl-ai-gateway.toml` `[providers.anthropic_api]` — FIXED (`queue_timeout_ms = 5000`, `request_timeout_ms = 25000`)
  4. `config/dl-ai-gateway.toml` `[slots.brain_answer|brain_core_v2|brain_core_v2_shadow|brain_bot_task]` — FIXED (`timeout_ms = 25000`, `attempts = 2`, `retry_backoff_ms = 1000`, `deadline_ms = 120000`, `claude_plan` `timeout_ms = 30000`, `antigravity_plan` `timeout_ms = 55000`; total preceding worst case 65 s leaves 55 s inside both 120 s slot deadline and 120 s `dl-bot` ceiling)
  5. `rust/crates/dl-ai/src/tool_chat/config.rs` (`ProviderConfig::validate`) — FIXED (requires positive `refresh_timeout_ms` for `AntigravityPlan`)
  6. `rust/crates/dl-ai/src/tool_chat/config.rs` (`shipped_gateway_config_serves_brain_slots_over_api_with_plan_fallback`) — FIXED (asserts full queue + timeout + refresh budget against 120 s ceiling)
  7. `rust/crates/dl-ai/src/tool_chat/chat_backend.rs` (`supports_images`) — FIXED (`false` override matching actual behavior)

## Round 2 -> Round 3 Twin Sweep: Shared provider `queue_timeout_ms` vs per-target `queue_timeout_ms`
- Pattern: `queue_timeout_ms` across `config/dl-ai-gateway.toml`, `rust/crates/dl-ai/src/tool_chat/{config,router}.rs`
- Members checked (6):
  1. `[providers.claude_plan]` — FIXED (restored `queue_timeout_ms = 300000` so moderation slots keep full 40 s deadline wait)
  2. `[providers.antigravity_plan]` — FIXED (`queue_timeout_ms = 120000` so last Brain target waits within remaining 120 s deadline)
  3. `[providers.anthropic_api]` — EXEMPT/INTENTIONAL (`queue_timeout_ms = 5000`, exclusively used by Brain slots with two fallbacks behind it; moderation uses `anthropic_moderation`)
  4. `[slots.brain_answer|brain_core_v2|brain_core_v2_shadow|brain_bot_task]` `claude_plan` fallback — FIXED (per-target `queue_timeout_ms = 5000` overrides only Brain's Claude hop without affecting moderation slots)
  5. `[slots.moderation_text|moderation_verify|moderation_image]` `claude_plan` fallback — VERIFIED (`queue_timeout` = `None`, inherits `300000`, guarded by unit test)
  6. `Target::queue_timeout` / `SlotRouter::attempt` — FIXED (rejects `0`, inherits provider `queue_timeout` when `None`, covered by config and router unit tests)

## Round 3 -> Round 4 Twin Sweep: `target.queue_timeout` vs `last_target` after `can_serve` filtering
- Pattern: `queue_timeout` / `last_target` in `rust/crates/dl-ai/src/tool_chat/router.rs`
- Members checked (2):
  1. `SlotRouter::attempt_with_retries` -> passes `last_target` (computed on `targets` AFTER `can_serve` capability filtering) to `SlotRouter::attempt`.
  2. `SlotRouter::attempt` -> uses `handle.queue_timeout` when `last_target == true` (covers image requests where `antigravity_plan` is filtered out, forced-tool requests where later targets are filtered out, and single-target/last targets) and `target.queue_timeout.unwrap_or(handle.queue_timeout)` only when another servable fallback remains (`last_target == false`). Covered by deterministic test `target_queue_timeout_is_skipped_when_capability_filtering_makes_it_last_target`.
