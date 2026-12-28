# Result C2: gateway slot brain_core_v2_discord

State: branch `earlysalty/discord-sonnet-slot` pushed, not merged, not deployed (Rust pause through 2027-01-04).

## Change
- `config/dl-ai-gateway.toml`: new slot `brain_core_v2_discord`, copy of `brain_core_v2` with primary model `claude-sonnet-5-6` on `claude_plan`. No other value changed.
- `rust/crates/dl-ai/src/tool_chat/config.rs`: the shipped-config test covers the new slot with its own primary model (same provider order and time budget); the mirror test asserts the Discord targets equal `brain_core_v2` except for that model.
- `docs/onboarding-redesign/2026-07-02-ki-charakter-design.md`: dated addendum.

## Other slot lists
Searched with `git grep` for slot names outside the toml. No further list needs the new slot:
- Gateway router: slots come from the config; `http.rs` rejects only unknown slots.
- Ledger (`llm_usage`, migration `20261005120200_llm_usage_attempts.sql`): no slot column; the only CHECK is on `attempt_state`.
- `dl-ai-gateway --check-providers`: groups by provider, not by slot.
- `chat_provider.rs` use-case slots, `settings_catalog.tsv`, `docs/admin-betriebskatalog.md`: moderation only.
- `examples/isolated_m6_cli_gateway.rs`: uses `brain_answer` only.
- `dl-bot/src/main.rs`: matches are function and setting names (`brain_answer_timeout`, `community_brain_answers`), not slot names.
- `dl-bot/examples/install_discord_release.rs`: copies `config/dl-ai-gateway.toml` from the release source to the live path after `--check-config`, so the slot arrives with the next Discord release. No slot list or count there.

## Proof
- `cargo-slot test -p dl-ai` on ionos (cargo-remote syncs the working tree via `git ls-files --cached --others`): exit 0, 237 passed, 0 failed, 2 ignored; includes `shipped_gateway_config_serves_brain_slots_over_the_plan_with_api_fallback` and `the_core_v2_slots_mirror_the_brain_answer_slot`.
- `cargo-slot clippy -p dl-ai --all-targets -- -D warnings`: exit 0.
- `cargo fmt -p dl-ai -- --check`: exit 1 only for `gateway_chat.rs`, which this branch does not touch; `tool_chat/config.rs` is clean.

## Open points
- Deploy pending. The gateway with this config must be live before Brain sets `engine.core.discord_slot`.
- The 30 s primary timeout was set with Haiku. A slower Sonnet answer would fall through to the paid Haiku API; check `llm_usage` for this slot after the deploy.
- The new slot shares the `claude_plan` pool (concurrency 3) with the other brain slots.
- Existing format drift in `rust/crates/dl-ai/src/gateway_chat.rs`, left as is.
