# Worker DB-A report

## Removed

- Crates: `dl-community-clips`, `dl-community-clips-media`, `dl-community-clips-publish-bridge` (whole directories, incl. fixtures and tests).
- dl-bot: `src/community_clips_runtime/` (24 files) and its wiring in `main.rs` (134 lines). The DM suppression authority (`core.dm_suppression`, key `CCS_DM_SUPPRESSION_KEYS`) stays and still gates every DM.
- dl-community: `clip_contest.rs`, `clip_contest_tests.rs`, `clips.rs`, `community_clips_privacy.rs`, `community_clips_discord/` (10 files), the clips export/erasure parts of `privacy.rs`, and the clip panel button test in `streamer_suggest_tests.rs`. `streamer_suggest::PANEL_CHANNEL_ID` is now a plain constant.
- dl-broker: `clips.rs`, `clips_tests.rs` and the `/clips/submit` route.
- dl-dashboard: CCS router, the `CommunityClipSession` re-export and the CCS OAuth callback branches in `web.rs`.
- dl-central-db: `ClipImport` and `import_clip_contest_ledger`. `dl-community-points-sync` imports only the qualified-join ledger. The clip point constants stay, because the leaderboards read existing ledger rows.
- dl-core: `CommunityClipsOptions`, its runtime_config lookup and test, the CCS secret names except `CCS_DM_SUPPRESSION_KEYS` and `CCS_SCOUT_ACK_KEYS`, and the 35 `runtime.community_clips.*` rows in `settings_catalog.tsv`.
- `service/static/community-clips/` (19 files).
- `docs/community-tools.md`: the clip-submission, contest and partner-clip sections.
- Retired buttons: `clip_submit_btn_v1`, `clip_perm_yes_v1`, `clip_submit_modal_v1`, `ccs:v1:submit` and the prefixes `clip_vote_select_v1:`, `clip_vote_mine_v1:` now answer "Diese Anfrage gibt es nicht mehr.". The DM intent `ccs_creator_notify` is renamed to `clip_studio_creator_notify`.
- Scout privacy: the replay journal (`ScoutReplay`, `pending_original`, `stored_ack`) was only reachable through the CCS restore path and is deleted as dead code. `enqueue` and `acknowledge` keep their behaviour, minus the journal write.

## Migration

`rust/crates/dl-central-db/migrations/20261209120000_clip_studio_rebuild.sql`

It runs these steps in order:

1. Creates schema `clip_studio` with the 13 tables from PLAN section 3. The brief says 14, but the plan lists 13, and `opt_in_sync` is explicitly "not needed".
2. Carries over the settings and the license text.
3. Drops the 3 scout recovery triggers.
4. Removes the privacy registry rows for the dropped tables.
5. Explicitly drops the 10 `clips` contest tables and `clips.protect_twitch_submitter_privacy()`.
6. Runs a `pg_depend` guard block that raises if any object outside `community_clips` still depends on it, or if any function body references it.
7. Runs `DROP SCHEMA community_clips CASCADE`.

The CASCADE removes only objects inside the schema. The guard proves this at apply time.

`core.lock_invite_privacy_statement` and the Twitch-Bot tables are untouched: `clips.clip_fetch_history`, `clip_last_hashtags`, `clip_templates_global` and `clip_templates_streamer`.

`public.ccs_scout_restore_in_progress()` lives in the Twitch-Bot DB, not in `deadlock`, so this migration needs no DDL for it and it stays callable.

## pg_depend evidence (live `deadlock`, read-only)

The query covered dependents with deptype n or a on the relations, functions and types in `community_clips`, plus the 10 `clips` contest tables and `clips.protect_twitch_submitter_privacy`.

Outside dependents:

- `trigger scout_recovery_ack on community.scout_privacy_ack_receipts` → `community_clips.guard_scout_recovery_write()`
- `trigger scout_recovery_epoch on community.scout_privacy_epochs` → same function
- `trigger scout_recovery_pending on community.scout_privacy_outbox` → same function

All three are dropped explicitly before the schema.

Everything else is internal to the dropped set:

- indexes, constraints and FKs between the contest tables;
- the sequences `clips.clip_contests_id_seq`, `clip_submissions_id_seq` and `clip_windows_id_seq`, owned by their tables (deptype i).

No outside view, FK, default or policy references either set. No default ACLs exist on `community_clips`.

The function bodies were also checked with a regex on `pg_proc.prosrc` against the 10 contest table names: 0 functions outside `pg_catalog`. The view definitions were checked against the contest tables and `community_clips.`. The only hit is `community_clips.visibility_monitor_subjects`, which lives inside the dropped schema.

## Settings carried over

| Source | Target |
|---|---|
| `guild_settings.guild_id::bigint` | `settings.guild_id` |
| not carried (decision 14: the owner sets role ids anew) | `cutter_role_id`, `mod_role_id` stay NULL |
| `discord_config` submit/announce/team channel ids (LEFT JOIN) | `submit_channel_id`, `announce_channel_id`, `team_channel_id` |
| `community_name` | `community_name` |
| `community_pitch` | `pitch` |
| `invite_url` | `invite_url` |
| `standard_hashtags` | `hashtags` |
| `current_license_version` | `license_version` |
| `enabled` | `enabled` |
| `license_versions.wording` | `license_versions.text` |
| `license_versions.wording_hash` | `license_versions.text_hash` |
| `license_versions.approved_at` | `license_versions.created_at` (COALESCE now()) |

Only the license version that the guild currently uses is carried over. The migration raises in two cases:

- there is more than one guild row;
- the copied count differs from the source count.

No secret columns are read.

## Checks

- `cargo check --workspace --all-targets --exclude dl-knowledge`: exit 0. dl-knowledge cannot build on this host because the OpenSSL headers are missing in openssl-sys. That is unrelated to this change.
- `cargo fmt --check`: no findings in the touched files. 15 untouched files on the branch were already unformatted and were left alone.
- `cargo clippy --workspace --all-targets -- -D warnings`: red on an existing `result_large_err` in `dl-discord/src/gateway.rs:852`, a file I did not touch. Without `-D`, clippy reports no warnings in touched code.
- Migration on a fresh scratch DB (container timescale pg16): `fresh_migrations_schema` and `community_points_roundtrip` pass. It was not run against live `deadlock`, because the repo has no documented dry-run path for that. It is proven on scratch only.
- `rg -n "community_clips|dl_community_clips|clip_contest" rust/` matches only the migrations, plus these frozen or legacy files:
  - `rust/docs/db-schema.sql`, a generated dump of the old sqlite DB;
  - `rust/docs/_work/sp1/*`, historical inventories;
  - `dl-central-db/tests/deadlock_mentions_outside_role_guard.txt`, which freezes old migration file names;
  - `dl-central-etl/ledger/deadlock-sqlite3/clips.toml`. The legacy sqlite source still has these tables and ETL verify requires every source table in the ledger, so their columns are marked `status = "dropped"`.
All test runs used `--features testing -- --include-ignored` against the scratch container. For the baseline I ran the same commands on a detached `origin/main` worktree against a second scratch database migrated with main's migrations.

| Target | Branch (passed/failed) | Baseline main (passed/failed) | Notes |
|---|---|---|---|
| dl-community lib | 704 / 4 | 736 / 8 | All 4 branch failures are in the main failure set; they are DB lock-wait visibility timeouts in concierge, faq, privacy and streamer_suggest. Main also fails `alle_migration_user_id_spalten_sind_im_privacy_vertrag` on the `community_clips.youtube_*` columns; on the branch it passes. 6/6 `scout_privacy` tests pass. |
| dl-dashboard lib | 178 / 14 | 178 / 14 | The same 14 tests fail on both. `test_pool()` hardcodes peer auth to `/var/run/postgresql` as `postgres`, and the connection is rejected. |
| dl-bot (incl. retired_buttons) | 527 / 0 | n/a | |
| dl-broker lib | 50 / 0 | n/a | 1 skipped: `coaching_nudge_live_ueber_privaten_launcher`, which needs the real secret snapshot and the live broker. Not run, by rule. |
| dl-central-db (all targets) | all green except scrim_db_foundation 6 / 2 | scrim_db_foundation 6 / 2 | Same message on both: registry labels for `bot.twitch_streamer_invites` and `core.dm_optout`. Passing on the branch: `fresh_migrations_schema` 4/0, `community_points_roundtrip` 3/0, `core_users_roundtrip` 5/0, `integration_core` 1/0 (after the scratch DB was migrated). |
| dl-central-etl | lib 18/0, verify_teeth 28/0, etl_engine 7/2, etl_deadlock_sqlite3 0/1, etl_tournament 0/1, etl_barrier 0/3 | etl_engine 7/2, etl_deadlock_sqlite3 0/1, etl_tournament 0/1, etl_barrier not run | etl_engine, etl_deadlock_sqlite3 and etl_tournament fail identically on both: a scrim delete trigger, an FK truncate, a missing `/home/naniadm` source path, and a tournament count. All 3 etl_barrier tests panic at etl_barrier.rs:264 because `/home/naniadm/Documents/Website/builds/backend/deadlock.db` is missing; that is the environment, before any ledger is read. No main baseline was run for etl_barrier. The real sqlite ETL run stops before verify. The fully dropped tables in `clips.toml` follow the engine's dropped-only path (engine.rs:235 `validate_dropped_only_table`), which has a precedent in `tournament/turnier.toml` `_sqlx_migrations`. |
| dl-core lib | 61 / 2 | n/a | The 2 failures are private Infisical snapshot tests. They need the secret snapshot and cannot run here. |
| dl-community-points-sync | 13 / 0 | n/a | |
| dl-clip-studio | 0 / 0 | n/a | Empty crate. |

`sqlx migrate run` of all migrations, including the new one, on the empty scratch DB: rc 0.

Carry-over test on a scratch DB, migrated up to 20261208050000 and then seeded:

- Seed data: one guild with role ids, license versions v0 and v1 (current v1), and a discord_config row.
- Applying the new migration gives rc 0.
- `clip_studio.settings` has the guild, NULL role ids, the three channel ids, name, pitch, invite, hashtags, `license_version` v1 and enabled true.
- `clip_studio.license_versions` holds only v1, with its text and a 32-byte hash.
- Schema `community_clips` is gone.

## Open risks

- The Twitch-Bot must deploy its removals first, because the broker `/clips/submit` route is gone.
- After the deploy, the streamer-suggest panel button has no refreshing clip panel until DB-C.
- `clip_studio.audit.actor_id` is in the privacy backlog. The privacy scanner does not match `creator_discord_id` and `broadcaster_id`, so DB-B must register them.
- The role ids are not carried over (decision 14). The owner must set the cutter and mod roles once before the studio works.
- The brief asks to carry over the settings and the license text, while decision 21 reads "channel IDs only". I followed the brief for name, pitch, invite, hashtags and license, and the decision for the role ids. That split is my own choice.
- `enabled` is copied as is, and it is `true` live. The new studio is switched on as soon as code reads it; decide before DB-B wiring.
- The scout replay journal was deleted as dead code. The Twitch-Bot keeps calling `public.ccs_scout_restore_in_progress()` in its own DB.
- The migration is proven on scratch only, not on a copy of live data.
- The existing fmt, clippy and OpenSSL issues are listed above.

## Line delta

`git diff --shortstat origin/main` at code head `798d8d0b`: 158 files changed, 1111 insertions(+), 53788 deletions(-). This includes the task docs on the branch. The code changes alone are about 610 insertions and 53788 deletions.

TESTNACHWEIS[TW-1]: dl-community 704 passed, 4 failed against a baseline of 736 passed, 8 failed; dl-dashboard 178 passed, 14 failed against a baseline of 178 passed, 14 failed. The failures are a subset of, or identical to, the origin/main baseline. Other targets are in the table above.

branch feat/ccs-rebuild, head 798d8d0b (report committed on top), checks: check (excl. dl-knowledge) green, fmt clean in touched files, clippy -D red only on existing dl-discord gateway.rs:852, tests green or matching the origin/main baseline, with env- and secret-bound tests not runnable here
