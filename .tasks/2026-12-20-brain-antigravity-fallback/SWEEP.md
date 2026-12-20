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
