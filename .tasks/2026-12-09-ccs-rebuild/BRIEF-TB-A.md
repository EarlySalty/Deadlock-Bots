# Worker brief TB-A: Twitch-Bot removal of old CCS and clip contests

Repo/worktree: /home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild (Deadlock-Twitch-Bot), branch feat/ccs-rebuild from origin/main. Read first: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild/.tasks/2026-12-09-ccs-rebuild/PLAN.md section 5 and DECISIONS-2026-12-09.md (15, 22). Put your report into that same folder.

## Goal
The old Community Clip Studio parts, the Discord clip contest submit path and the monthly Twitch clip contest are gone from the Twitch-Bot; everything else (Social Media Studio clip pool, uploaders, scout privacy) keeps working. The new parts (discovery, YouTube job API, dashboard section) follow in TB-B against a contract DB-C is writing now; do not build them here.

## Scope
1. Delete everything in PLAN section 5 "Removal" (complete list there incl. decision 22 monthly contest). Use graphify (code-suche skill) to find every caller first and remove wiring cleanly.
2. Keep and if needed move into the uploader proper: tb-social-media `uploaders/youtube.rs` resumable upload, thumbnail and post-upload privacy change (PLAN section 2 YouTube row), so TB-B can use them.
3. Keep `tb-discord-hub` `delta_privacy_dm_keys.rs` and `tb-scout` community_privacy. `public.ccs_scout_restore_in_progress()` stays callable until a later step.
4. One new migration dropping the 6 `twitch_clip_contest_*` tables and the old CCS tables of the Twitch-Bot DB that only the removed code used (prove with code search plus read-only psql on the Twitch-Bot DB; no secret columns, never edit applied migrations). Keep the CCS YouTube connection table only if TB-B can reuse it per docs/token-storage-db.md; otherwise list it for TB-B.
5. dashboard_v2: remove the CommunityPromotion/CommunityClips pages, API and loaders; leave a clean slot in Social Media Studio navigation for TB-B.

## Not in scope
New features, Deadlock-Bots, Website, Caddy, deploy.

## Checks
User decision: no test-suite runs. Acceptance: cargo check + clippy -D warnings on touched crates, cargo fmt --check, dashboard_v2 typecheck/build. Behaviour is proven live after deploy.

## Report
WORKER-TB-A.md: removed items, migration name and dropped tables with evidence, kept uploader API for TB-B, open points. Last line: branch, head SHA, checks state. Commit and push to origin feat/ccs-rebuild of the Twitch-Bot repo, never merge.
