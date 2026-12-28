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
- H11, `Update` skip: an update with unchanged mute state still appends to `user_counts`, advances `last_update`, can finalize an expired grace session and drops the state of opted-out users (`dl-voice/src/tracker.rs`). The batched opt-out read is done.
- H13: every voice event rewrites `voice_observed_at` and serves as heartbeat for the 240 s freshness window (`dl-bot/src/twitch_invites_voice.rs:143`), so unchanged events are not redundant.
- H21, observation pruning: readers rely on the persistent sequence without a time window, pruning would change `voice_started_at` on rejoin. The clone-free readiness check is done.
- S8, `coaching_requests/launch.rs`: the helpers of the launch step take a pool (`future_only.rs`, `coach_followups.rs`, `launch_plan.rs`) and their writes must commit before the step runs, so one held connection cannot serve the whole step. The `flow.rs` half is done.
- H8, `faq.rs`: the second ownership read happens after waiting for the chat lock and can differ from the first one after a session cleanup or an erasure. The other three call sites are done.

## Known differences of Wave 0 and Wave 1
All limits below are the values of plan sections 2.1 and 2.2. Each one ends on the error path the call already had.
- Database sessions now have a `statement_timeout`: 300 s for `dl-bot`, `dl-web`, `dl-knowledge` and the coaching launch, 30 s for `dl-ai-gateway` and the provider check, 900 s for batch jobs, none for migrations and the knowledge CLI. A statement or lock wait above that fails instead of waiting.
- C11/C12: Discord REST calls of the bot end after 60 s (5 s connect). Only `send_attachment_public` (clips) uses a client without a total limit, with its own rate limiter. The moderation review card with evidence images stays on the 60 s client. Its images are collected within 5 s, so the upload is small, but `post_moderation_case` still drops a send error without a log, as before.
- W13: a Brain question with an attached image fails with the existing image error when one image takes more than 10 s to download (5 s connect). A bad image is reported at once, before the wait for a Brain slot.
- C13/C14/C16: the tournament proposal call ends after 60 s (3 s connect), vanity calls after 15 s. A timed out call that changes state may still have completed on the server.
- `dl-ai`: 5 s connect limit and 90 s pool idle for all AI clients. The request limits are unchanged.
- H10: when a member is not in the cache and the REST read fails, the nickname from the event payload is used.
- A member page that takes more than 15 s ends the sweep of that guild until the next tick.

## Known differences of Wave 2
- S3: the pre-check reads the last committed privacy state. A message that arrives while an opt-in is still uncommitted is dropped instead of waiting for the commit.
- H5: a guide reply that is already being sent completes, other events are handled meanwhile.
- W14: role permissions come from the gateway cache when it is confirmed ready and complete, otherwise from REST. Parallel cache misses each compute their own result.
- C13: Discord calls in `dl-voice/src/glue.rs` that hung now fail after 15 s.
- H3: expired detector entries of idle users stay in memory up to about 60 s longer. A cancelled detection releases its claim.

## Known differences of Wave 3
- H14: voice updates without a channel change (mute, deafen, stream) no longer trigger the coaching session check. The 60 s poll and join, leave and move events still do. `voice_last_seen_at` can be up to about 60 s older, which moves the end of a session by at most that.
- W6: a session extension is written at most once per 60 s. A crash loses up to 60 s of extension. While Postgres is down, a page request inside that window is no longer answered with the retry page by the session check itself; the test `session_store_failure_on_the_dashboard_offers_a_retry` now uses a session whose write is due. A session row that is deleted outside of `dl-web` is not written back. Expired rows are deleted at startup.
- W4 and W5: the parts of the dashboard start page may ask for up to three connections each while the pool stays at six. The effect under load is not measured. `overview` takes "now" before its queries.
- W2 (tierlist): default settings are written once per process, so rows deleted by hand come back after a restart. API connects fail after 5 s. When two parallel reads fail, a different error may be logged.
- S8: a failed opt-out read is reported before the coaching card is posted.
- H8: the ownership warning is not logged for channels that already fail the private check.
- W21/C13: Steam and retrieval clients keep connections alive. The oversize log carries `limit` instead of `bytes`.
- W17 and W19: bulk statements drop earlier duplicates of the same key, can leave gaps in id sequences and report conversion errors before database errors. `detect_and_record_drift` has no production caller.
- Joined reads: when one query fails, its siblings finish first.

## Failures that exist on `origin/main`
- `dl-central-db`, `tests/scrim_db_foundation.rs:5343`: `scrim_privacy_registry_classifies_new_user_id_display_name_and_json_fields` and `scrim_db_foundation_contract_tables_constraints_and_legacy_id_safety` fail on the untouched base with the same message. Four `core.privacy_field_registry` rows (`bot.twitch_streamer_invites.twitch_user_id`, `clip_studio.clips.external_id`, `clip_studio.clips.media_path`, `core.dm_optout.source`) carry labels without CHECK or FK support. The fix needs a migration, which this program excludes. Open follow-up for the maintainer.

- `cargo clippy -- -D warnings` is red on `origin/main` with the current stable toolchain: `double_must_use` from `async-trait` 0.1.x in port traits and `result_large_err` in `dl-server-as-code` and `dl-tierlist`. `origin/fix/workspace-lints` holds the dependency bump, which this program excludes. Waves are judged by diagnostics on changed lines.

- `dl-activity` with `--features testing -- --include-ignored`: 8 tests fail on the untouched base (134 passed, 8 failed) and with Wave 2 (135 passed, 8 failed), same tests and same messages: `analyzer::tests::{member_writer_klassifiziert_und_gated, opt_out_leave_updates_only_qualified_membership_state}`, `lfg_freetext::tests::{idempotenter_outbox_treffer_verbraucht_keinen_invite_slot, invite_cap_begrenzt_einen_gesuchten_spieler_auf_zwei_einladungen, invite_cap_bleibt_auch_bei_fuenf_gesuchten_spielern_bei_sechs}`, `outbox::tests::dispatcher_stellt_registrierte_typen_zu_und_zaehlt_den_rest`, `survey_pulse::tests::{outbox_dispatch_rechecks_gate_and_accounts_only_successful_dm, wave_selects_recent_voice_users_and_exposes_every_skip_reason}`. Two of them report "DM suppression authority unavailable", because the test process installs no suppression keys. The causes of the others are not analysed. Fixed on `main` with `22f0b3b88` and merged here: 144 passed, 0 failed.
- Two tests fail now and then under load, in files this branch does not change. Seen once in the workspace run on `3552b674a`, green in the run before it. Open follow-ups outside this branch:
  - `dl-squads` `tests/scrim_match.rs::nicht_eingereihter_leave_wird_vom_recovery_tick_nachgeholt`: likely cause from reading the code, not reproduced: `fake_gc` marks the failing type `FAILED` and then every remaining pending task `DONE`. A task inserted between the two updates succeeds, so the expected error is missing. The last update has to exclude the failing type. Every test that calls `fake_gc` with a failing type has the same gap.
  - `dl-central-db` `scrim_runtime::tests::laufender_schreibzugriff_serialisiert_runtime_umschaltung`: likely cause, not reproduced: two fixed 2 s limits around a lock wait.

## Branch review
- One fresh reviewer read the whole branch: no high findings. Medium: the 10 s image limit and the 60 s limit on the evidence card, both plan values, now listed above. Low: the tournament, vanity and AI connect limits (same) and moved code comments (left).
- First gate run: mechanical block before the critic, 93 duration literals in timeout lines. All of them are now named constants, shared ones in `dl_core::runtime_config`, others in the crate that uses them, because new dependencies are excluded. The pool profiles use three base profiles. A script compared all 14 profiles field by field with the previous commit: identical.

- Second gate run on `c8e53950f`: BLOCK, one blocking finding. The code review part found nothing of weight high or medium, only low notes (repeated timeout constants, `StatusPort::resolved_base_name` without a caller, two tools on `connect_pool`, the 60 s limit of the evidence card).
- The blocking finding is the live product check: its preview server did not start within 600 s. `rust/bin/dl-bot/src/clip_studio/upload.rs` is the only file of this branch that triggers it (target `ccs-bots`). The preview builds `dl-bot` with a plain local `cargo build`, one job, from an empty build directory. That build does not fit into 600 s.
- That build also breaks the host rule against local Rust builds until 2027-01-04. It ran for about 10 minutes before the gate stopped it, which was only noticed afterwards.
- Maintainer decision on 2026-12-27: only the preview script of the gate changes, so that it builds through the existing Rust queue. The queue itself stays as it is. The script change is merged in the tool repository after its own gate ALLOW. No code of this branch changed for it.
- Third gate run on `ad50281ec`: ALLOW, no finding of weight high or medium, four low notes. They are listed as follow-ups in `TODO.md`. The gate blocks when its live product check does not run, so this ALLOW includes that check. Later commits only touch `.tasks/`.

## Wave status
- W0-DB: remote clippy with `-D warnings` green. Database tests green in all 29 other test targets, only the two failures above remain.
- W1 (DISCORD, BOT, BINS, AI): remote clippy on 16 crates exits 0, no new diagnostics on changed production lines. Database runs green for `dl-central-db` profile tests, `dl-discord`, `dl-ai`, `dl-bridges`, `dl-web`, `dl-verbinder`, `dl-community-points-sync`, the brain ingest test, `dl-bot` (622 passed, including the 11 ignored database tests) and `dl-knowledge` (142 passed). Not run, because the inputs do not exist on the build host: `golden_retrieval_corpus`, `golden_live_api` (`DL_DOCS_PATH`, `DL_GOLDEN_DIR`, live API) and `six_live_questions_against_approved_snapshot` (production snapshot). `release_root_probe_child` is a helper process, not a test of its own.
- W2 (ACTIVITY, VOICE, MODERATION, BOTGLUE): remote clippy on 6 crates exits 0, no new diagnostics on changed lines. Database runs green for `dl-bot` (623 passed), `dl-voice` (477), `dl-moderation` (120), `dl-discord` (100) and the brain ingest test. `dl-activity`: 135 passed, the same 8 failures as on the base (listed above).
- W3 (COMMUNITY, STATS, DASHBOARD, MISC): remote clippy on 8 crates exits 0, no new diagnostics on changed lines. Database runs green for `dl-community` (762 passed), `dl-stats` (23), `dl-tierlist` (13), `dl-dashboard` (235), `dl-web` (3), `dl-server-as-code` (69), `dl-squads` (63) and `dl-knowledge` (142, the three tests named above not run). The differential tests for `dl-stats`, `dl-tierlist`, `insights::engagement` and `scrims::load_overview` compare the JSON bytes with the previous implementation. `child_steam_token_contract` is a helper process started by `steam_token_comes_from_the_snapshot_not_the_environment` and fails by design when called directly, so the run skips it.
- W4-FINAL, on `3552b674a` (merged with `origin/main` at `22f0b3b88`), all remote: workspace `check` and `clippy` exit 0, 527 existing diagnostics, 0 in files of this branch. Workspace tests: 2940 passed, 2 failed, both the load-dependent tests named above, both green in the single runs afterwards. Single database runs: `dl-activity` 144, `dl-ai` 239, `dl-bot` 624, `dl-bridges` 65, `dl-clip-studio` 26, `dl-community` 763, `dl-community-points-sync` 13, `dl-dashboard` 235, `dl-discord` 100, `dl-moderation` 120, `dl-server-as-code` 69, `dl-squads` 63, `dl-stats` 23, `dl-tierlist` 13, `dl-verbinder` 27, `dl-voice` 484, `dl-web` 3, `dl-webcore` 26, all without a failure. `dl-central-db` 105 passed, 2 failed, the two known failures of the base. Merge gate: ALLOW in the third run, see "Branch review".
