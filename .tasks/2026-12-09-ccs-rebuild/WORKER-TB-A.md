# WORKER TB-A: Twitch-Bot removal of old CCS and clip contests

Repo: /home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild (Deadlock-Twitch-Bot), branch feat/ccs-rebuild, commits 06d8d9a62 and e504f7afc, pushed. Not merged.

## Removed

Rust
- tb-social-media: `community_publish/` (broker, journal, runtime, youtube, delta media compensation, tests), `community_link_import.rs`, `clip_pool/community_capture.rs`, plus the capture tap and heartbeat in `clip_pool/worker.rs` and `observe_community_page` in `clip/repository.rs` and `clip/service.rs`.
- tb-dashboard-api: `community_promotion*.rs` (6 modules, plus review017 tests), `tests/community_promotion_contract.rs`, `handlers/clip_contest.rs` with `handlers/clip_contest/`, `handlers/social_media_clip_contest.rs`. Also removed: the route `/social-media/api/clips/{id}/clip-contest`, the whole `/clips` router (`build_clip_contest_router`), `contest_writer_pool`, `build_router_with_contest_writer` and the `contest_writer` parameter of `build_router_with_analysis_writer`, `ContestCentralPool`, `website::clips_page_handler`, the Community-Clips login detours in `auth_login.rs` (marker cookie, start/finish middleware, not_partner redirect, `/clips` Twitch login branch), and `create_clip_contest_session` and `load_clip_contest_session`.
- tb-dashboard bin: `spawn_clip_contest_finalize_loop`, contest writer pool, `community_promotion_runtime` wiring.
- tb-bot bin: `BrokerClipContest`, the clip contest wiring, `LinkImportWorker`, the `community_publish` runtime, community capture, the `COMMUNITY_PUBLISH` and `COMMUNITY_CAPTURE` settles, and the internal API `ClipContestExt` layer.
- tb-chat: `!clipcontest` (command, catalog entry, `clip_contest_submit.rs` with tests). The unused dev-dependency `tb-db` is gone too.
- tb-transport-discord: `submit_twitch_clip`, `ClipSubmitResult`, `CLIP_SUBMIT_PATH`.
- tb-internal-api: `handlers/clip_contest.rs` with tests and the `{base}/clips/contest/submit` route.
- tb-config:
  - `TB_BOT` lost `COMMUNITY_PUBLISH`, `COMMUNITY_LINK_IMPORT` and `COMMUNITY_CAPTURE`. `TB_DASHBOARD` lost `COMMUNITY_PROMOTION`. The keys survive only as test fixtures.
  - `global.rs` lost `community_clips` (`CommunityClips` config, broker refresh window). Live bot.toml has no `[community_clips]` section.
- tb-effort:
  - The contest source `clips` is gone, and with it the readiness counts (`ensure_ready` 7 to 6, `ensure_display_ready` 6 to 5, tb-raid season close 7 to 6).
  - `clip_available` and its goal route are gone, so the clip quest is no longer assigned.
  - Test fixtures were adjusted.
- Removed the orphaned SQL fixtures `rust/tests/delta_media_compensation_contract.sql` and `rust/tests/community_publish_quarantine_roles.sql`, both of which only probed `community_publish`.
- Removed `rust/test-support/ccs_pg_fixture.rs`, `rust/tests/community_clip_role_fixture.sql` and the `!clipcontest` line in `rust/knowledge/bot/chat-befehle.md`.

Ops
- `ops/systemd/dashboard.conf`: the `TB_COMMUNITY_PROMOTION_*` lines.
- `twitch-runtime-roles.sql`: the `community_promotion.apply_runtime_roles()` call and `twitch_clip_contest_forwards` in the dashboard read list.
- `test_community_runtime_roles.sql` and `ops/tests/partner-challenge-roles.sql`: the contest and grant probes.

Docs
- Deleted `docs/clip-contest.md`.
- Removed the contest sections in `docs/API.md` and `docs/DATABASE.md`, the `clip_submitted` row in `docs/partner-effort-engine.md`, and `!clipcontest` in `docs/streamer/COMMANDS.md`.

dashboard_v2
- Deleted `CommunityPromotion.tsx`, `communityPromotionApi.ts`, `communityClipsRoute.ts`, `pages/CommunityClips.tsx`, the communityPromotion tests and fixtures, and `tests/clipContest.test.ts`.
- Removed the matching entries in `App.tsx`, `navigation.ts`, `pageLoaders.ts`, `prefetchDashboard.ts` and `DashboardSidebar.tsx` (nav item and `'community-clips'` route key).
- Removed the Community-Clips card in `SocialMediaManager.tsx`.
- Removed the clip contest button and API (`submitClipToContest`, `ClipContestResult`) in `ClipCard.tsx`, `PipelineClips.tsx` and `api/socialMedia.ts`.
- Removed the contest strings in `i18n/dictionary.ts` and `i18n/en/pages.ts`, and the `package.json` scripts `test:community-promotion` and `test:clip-contest`.
- `tourGuard.test.ts` now probes `/approval/1/cancel` instead of the removed route.
- Nav slot for TB-B: `bot/dashboard_v2/src/components/layout/DashboardSidebar.tsx`, the main nav item list, directly after the `Social-Media-Manager` item (before `Uplink`). That is where the old "Clips einreichen" item sat. The free route key in `App.tsx` is the former `community-clips` branch before `isSocialMediaManagerRoute`. No placeholder was left behind.

## Migration

`rust/migrations/20261209120000_drop_legacy_ccs_and_clip_contest.sql`

It drops:
- triggers `promotion_membership_lost` (streamer_guilds), `promotion_guild_lost` (discord_guilds) and `promotion_identity_lost` (twitch_streamer_identities)
- `DROP SCHEMA community_promotion CASCADE` and `DROP SCHEMA community_publish CASCADE`
- 7 tables: `twitch_clip_contest_effort_outbox`, `_hall_of_fame`, `_moderation`, `_votes`, `_submissions`, `_months`, `_forwards`
- functions `twitch_clip_contest_active_partner(text)`, `clip_contest_append_only()` and `clip_contest_keep_finalized_month()`

It also:
- redefines `twitch_apply_partner_challenge_roles()` without the contest tables or grants
- strips all `twitchcontest` rights

Evidence: read-only psql on `twitch_analytics`, run 2026-12-09.

Row counts:
- `community_promotion`: 13 tables, all 0 rows except `capture_runtime`=1 and `capture_worker`=1 (worker heartbeats).
- `community_publish`: 9 tables, all 0 rows except `guild_retry`=1.
- Contest: `forwards`=1, `months`=4, all others 0.

Dependencies:
- No view or foreign key from outside depends on these objects.
- Public functions that reference them: only `clip_contest_*` and `twitch_apply_partner_challenge_roles` (redefined here).
- Code search after the removal finds no remaining reader.
- `pg_proc.prosrc` scan of every function outside the two schemas for `community_promotion|community_publish|twitch_clip_contest`: the only hit is `twitch_apply_partner_challenge_roles`, which is redefined here. `ccs_privacy_*` and `ccs_scout_restore_in_progress()` do not reference them.
- `pg_depend` scan for dependents of any dropped table, type or function: only TOAST tables, their own indexes and the three triggers dropped explicitly first. CASCADE removes nothing else.
- The redefined function was diffed against its latest repo definition (`20261105120000_partner_channel_separation.sql`). The only differences are the removed contest tables and grants, plus `REVOKE USAGE` instead of `GRANT USAGE` on public for twitchcontest. Nothing else regresses.
- `ops/tests/partner-challenge-roles.sql` still holds: it only asserts that twitchcontest lacks rights.

Kept: `public.ccs_privacy_*` and `public.ccs_scout_restore_in_progress()`.

No YouTube connection table exists in the TB DB. A `%youtube%` catalog query finds only `twitch_vod_youtube_*` VOD tables. The old CCS got YouTube credentials from the broker, so TB-B must create its own connection table per docs/token-storage-db.md.

`tb-db/tests/fresh_schema_snapshot.txt` was edited by hand: 60 `twitch_clip_contest_*` lines removed, because the snapshot only covers the public schema.

## Kept uploader API for TB-B

The file is `rust/crates/tb-social-media/src/uploaders/youtube/jobs.rs`, moved from `community_publish/uploader_support.rs`. It is re-exported via `uploaders::youtube::CommunityFailure`. These are now pub methods on the YouTube uploader:
- `community_transport(self, timeout: Duration) -> Self`
- `community_channel(&self) -> Result<String, CommunityFailure>`
- `community_start(&self, metadata: &Value, size: u64) -> Result<String, CommunityFailure>` returns the resumable session.
- `community_resume(&self, session: &str, size: u64) -> Result<ResumeStand, CommunityFailure>`
- `community_chunk(&self, session: &str, total: u64, offset: u64, bytes: Vec<u8>) -> Result<ChunkOutcome, CommunityFailure>`
- `community_video(&self, id: &str) -> Result<Value, CommunityFailure>`
- `community_visibility(&self, id: &str, visibility: &str, snapshot: &Value) -> Result<(), CommunityFailure>` changes privacy after upload.
- `community_thumbnail(&self, id: &str, bytes: Vec<u8>) -> Result<(), CommunityFailure>`

`CommunityFailure` has the variants `Quota`, `Denied`, `Invalid`, `Transport`, `Status(u16)` and `Malformed`, plus `From<UploadError>`.

## Open points

0. **Scope deviation and data loss.**
   - The brief counted 6 `twitch_clip_contest_*` tables. The migration drops 7, because `_forwards` belonged to the removed Discord submit path.
   - These rows are lost: contest `months`=4 and `forwards`=1, `community_publish.guild_retry`=1, and the 2 capture heartbeat rows in `community_promotion`. Everything else was empty.

1. **Partner challenge clip quest** (consequence of decision 22, needs an orchestrator or user decision).
   - The quest `submit_clip` depended on the monthly contest. It is no longer assigned, and the contest effort source `clips` is gone.
   - 70 partners already hold a `submit_clip` quest for week 2026-12-07. `QuestKind::Clip` stays parseable so those rows still render.
   - Those quests can no longer complete. Nobody ever completed one, because the contest had 0 submissions.
   - `EventKind::ClipSubmitted` and `ClipTop3`, the `challenges.points.clip_*` config and the `clip_hunter` achievement stay, for historical events and config compatibility.
   - The stale row `partner_effort_source_state.source='clips'` stays and is ignored.
2. **Ops cleanup of the `twitchcontest` role.** The role, its pg_hba entry, `ops/systemd/install-twitch-contest-peer` and the call in `deploy-twitch-release` stay, with no rights. Removing them is a separate ops step.
3. **TB-B work.**
   - TB-B creates the YouTube connection table.
   - TB-B re-adds any upload timeout config it needs. The `community_clips` config section is gone.
4. **`cargo fmt --all --check` fails on origin/main already.** About 126 untouched files are unformatted. Only the touched files were formatted; the fmt-only changes elsewhere were reverted.
5. **Deploy order.** The new code and the migration must ship together. Old binaries read the dropped tables.
6. **Commit language.** The commit message is in English per CLAUDE.md and the repo history; the worker system prompt asked for German.
7. **`ops/systemd/test_deploy_twitch_pruefen.py`** still uses `TB_COMMUNITY_PROMOTION_ENABLED` and `community_publish` as synthetic fixture strings. Left as is.

Checks: `cargo-slot clippy --workspace --all-targets -- -D warnings` green (SQLX_OFFLINE). rustfmt is clean on touched files. dashboard_v2 `npm run build` (tsc -b plus vite) is green, and eslint on touched files is clean. Test suites were not run (user decision).

feat/ccs-rebuild @ e504f7afc | clippy -D warnings ok, fmt ok on touched files, dashboard_v2 tsc+build ok, tests not run
