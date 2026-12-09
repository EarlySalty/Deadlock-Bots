# Worker brief DB-A: removal, scout decoupling, migration, crate skeleton

Repo/worktree: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Work only there, absolute paths. Read first: PLAN.md (sections 3, 6, 9) and DECISIONS-2026-12-09.md in this folder, plus docs/token-storage-db.md.

## Goal
The old Community Clip Studio and the legacy Discord clip contest are gone from Deadlock-Bots, the scout privacy feature works without them, a new migration creates schema `clip_studio` and drops the old data, and an empty crate `rust/crates/dl-clip-studio` exists in the workspace.

## Scope
1. Delete code per PLAN section 6 "Code removal list". Before deleting, use `graphify query`/`affected` (code-suche skill) to find every caller; remove wiring cleanly. Keep the DM suppression authority in main.rs (`core.dm_suppression`, key `CCS_DM_SUPPRESSION_KEYS`) working.
2. Scout privacy decoupling (critic H1): `dl-community/src/scout_privacy.rs` imports `dl_community_clips::scout_journal` and reads `community_clips.privacy_restore_fence`; triggers on `community.scout_privacy_*` call `community_clips.guard_scout_recovery_write()`; Twitch-Bot tb-scout calls `public.ccs_scout_restore_in_progress()`. Move what is live into schema `community` (or delete replay only if you prove it dead), keep `public.ccs_scout_restore_in_progress()` callable with the same signature for now (the Twitch-Bot package switches later), so nothing breaks on deploy.
3. One new migration (next free number, never edit applied ones) in the order of PLAN section 6: create `clip_studio` schema with the 14 tables from PLAN section 3, carry over settings from `community_clips.guild_settings` + `discord_config` (inspect columns read-only with psql `deadlock`, no secret columns), license version text, scout decoupling DDL, explicit drops of the 10 contest tables and `clips.protect_twitch_submitter_privacy`, then drop schema `community_clips`. No CASCADE on objects with outside dependents; prove with a `pg_depend` query against the live DB (read-only) which outside objects reference `community_clips` and `clips` contest tables, and handle each explicitly. Keep `core.lock_invite_privacy_statement`. Do not touch Twitch-Bot tables in `clips` (clip_fetch_history, clip_templates_*, clip_last_hashtags).
4. Remove the 35 CCS rows from settings_catalog.tsv and runtime_config keys, rename intent `ccs_creator_notify` in retired_buttons.rs as needed so retired buttons still answer, update tests `fresh_migrations_schema.rs` and `community_points_roundtrip.rs`.
5. Crate skeleton `dl-clip-studio` (Cargo.toml, lib.rs with `pub mod` stubs only as needed to compile) added to the workspace.

## Not in scope
Domain logic, pages, Twitch-Bot, Website, Caddy, deploy. Do not run migrations against the live DB.

## Rules
No code comments. No `.unwrap()` in production paths. Rust builds per /home/nathanael/Documents/claude-config/machines/v50671/RUST-BUILDS.md (shared sccache, no competing release builds). Never read or print secrets. Stage only your files, commit verified states with messages ending `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, push to origin feat/ccs-rebuild. Do not merge.

## Acceptance (prove each)
- `cargo check --workspace --all-targets`, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings` (or the repo's configured lint command) green.
- The migration applies on a fresh scratch DB (use the repo's existing migration test path, e.g. fresh_migrations_schema test) and against a copy-shaped check: run it inside `BEGIN; ... ROLLBACK;` on the live `deadlock` DB only if the repo already has a documented dry-run path; otherwise report that it was proven on scratch only.
- `rg -n "community_clips|dl_community_clips|clip_contest" rust/` returns only the old migration files and the new migration.
- scout privacy tests still pass.
- Line delta reported (`git diff --stat origin/main`).

## Report
Write WORKER-DB-A.md in this folder: what was removed, the pg_depend evidence, migration file name, settings carried over (column mapping), open risks. Last line: branch, head SHA, checks state.
