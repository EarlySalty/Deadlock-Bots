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
None yet.

## Failures that exist on `origin/main`
- `dl-central-db`, `tests/scrim_db_foundation.rs:5343`: `scrim_privacy_registry_classifies_new_user_id_display_name_and_json_fields` and `scrim_db_foundation_contract_tables_constraints_and_legacy_id_safety` fail on the untouched base with the same message. Four `core.privacy_field_registry` rows (`bot.twitch_streamer_invites.twitch_user_id`, `clip_studio.clips.external_id`, `clip_studio.clips.media_path`, `core.dm_optout.source`) carry labels without CHECK or FK support. The fix needs a migration, which this program excludes. Open follow-up for the maintainer.

## Wave status
- W0-DB: remote clippy with `-D warnings` green. Database tests green in all 29 other test targets, only the two failures above remain.
