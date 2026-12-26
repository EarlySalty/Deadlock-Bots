# Performance and architecture optimization

## Goal
Implement the consensus plan (4 waves, 14 work packages) for the Deadlock-Bots workspace with zero observable behaviour change. Base: `origin/main` @ `6de9368ca`, branch `perf/discord-bot-optimization`.

## Boundaries
- No SQL migrations, no new dependencies, no edits to existing `sqlx::query!` family SQL strings.
- No in-memory caches for data another process can change or delete.
- Items marked `[D]` need their precondition proven in code first; a failed precondition moves the item to Tier B.
- Tier B items of the plan stay untouched.
- No Rust compilation, deploy or restart on v50671 until 2027-01-04.

## Acceptance criterion
Every wave is green on remote clippy and tests, including the 18 single-crate database runs. `git diff --stat origin/main -- rust/crates/dl-central-db/migrations` is empty, the differential tests for `dl-stats`, `dl-tierlist`, `insights::engagement` and `scrims::load_overview` prove byte-identical JSON, and `gate-review` returns ALLOW. Final state: verified and ready, deploy pending.

## Pre-flight (2026-12-25)
- No active branch or worktree changes the semantics of files owned by W2-ACTIVITY, W2-VOICE or W3-DASHBOARD. No item is excluded.
- `origin/fix/workspace-lints` touches `qualified_invites*.rs` (formatting) and the test module of `visual_brain.rs` (`unwrap` to `expect`). Textual merge conflicts are possible, no semantic race.
- Open PR #481 touches `dl-bot` `main.rs`, `modglue.rs`, `brain_followup.rs`, `dl-ai` `chat_provider.rs`, `transparency.rs` and `dl-community` `brain_reply_owner.rs`. Last update 2026-12-09. It overlaps W1-BOT, W1-AI, W2-BOTGLUE and W3-COMMUNITY textually; edits in those files stay small.
- Production Postgres is reached directly, no pooler process runs on the host, so startup `options` parameters are accepted.

## Tier B outcomes
- H10, reaction half: the tracked-message check is a database lookup (`dl-community/src/reaction_roles.rs:356`) behind a port, so it is no cheap in-process precondition for `get_user`. The nickname half is done.
- C20/pools, `idle_in_transaction_session_timeout`: the precondition fails for `dl-verbinder` (transaction lock shared with a bot path that waits for DM delivery), `dl-central-sync` (SQLite reads inside the transaction) and `dl-reconciliation` (file hashing inside the transaction). Their profiles use 0. `dl-ai-gateway` (60 s) and `dl-insights-sync` (300 s) pass.

## Failures that exist on `origin/main`
- `dl-central-db`, `tests/scrim_db_foundation.rs:5343`: `scrim_privacy_registry_classifies_new_user_id_display_name_and_json_fields` and `scrim_db_foundation_contract_tables_constraints_and_legacy_id_safety` fail on the untouched base with the same message. Four `core.privacy_field_registry` rows (`bot.twitch_streamer_invites.twitch_user_id`, `clip_studio.clips.external_id`, `clip_studio.clips.media_path`, `core.dm_optout.source`) carry labels without CHECK or FK support. The fix needs a migration, which this program excludes. Open follow-up for the maintainer.

- `cargo clippy -- -D warnings` is red on `origin/main` with the current stable toolchain: `double_must_use` from `async-trait` 0.1.x in port traits and `result_large_err` in `dl-server-as-code` and `dl-tierlist`. `origin/fix/workspace-lints` holds the dependency bump, which this program excludes. Waves are judged by diagnostics on changed lines.

## Wave status
- W0-DB: remote clippy with `-D warnings` green. Database tests green in all 29 other test targets, only the two failures above remain.
- W1 (DISCORD, BOT, BINS, AI): remote clippy on 16 crates exits 0, no new diagnostics on changed production lines. Database runs green for `dl-central-db` profile tests, `dl-discord`, `dl-ai`, `dl-bridges`, `dl-web`, `dl-verbinder`, `dl-community-points-sync`, the brain ingest test, `dl-bot` (622 passed, including the 11 ignored database tests) and `dl-knowledge` (142 passed). Not run, because the inputs do not exist on the build host: `golden_retrieval_corpus`, `golden_live_api` (`DL_DOCS_PATH`, `DL_GOLDEN_DIR`, live API) and `six_live_questions_against_approved_snapshot` (production snapshot). `release_root_probe_child` is a helper process, not a test of its own.
