# Worker brief TB stage 1: Twitch-Bot contest removal only

Decision 24 in DECISIONS-2026-12-09.md (this folder): Twitch-Bot goes live in two stages. Stage 1 is only the removal of the old Twitch clip contest and the old community clip parts (what TB-A did, see WORKER-TB-A.md), with clean redirects. Everything new from TB-B (Community-Clips dashboard page, discovery, YouTube job API, ccs_* tables, submit_clip coupling, tb-config `[community_clips]`) stays out; it lives on in branch feat/ccs-rebuild for stage 2.

## Setup
New worktree /home/nathanael/.worktrees/Twitch-Bot-ccs-stage1, branch feat/ccs-stage1 from origin/main of the Twitch-Bot repo. Source of the removal: TB-A commits 06d8d9a62 and e504f7afc plus the removal-related parts of later commits on feat/ccs-rebuild (worktree /home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild; contest page out of website/, `/clips` redirects, ALLOWED_NEXT_PREFIXES, docs). Cherry-pick or port; do not carry any TB-B addition. The TB-A migration that drops the contest tables stays as it is in that branch if it is not applied anywhere (check live read-only: `_sqlx_migrations`/the repo's migration table, no secrets).

## Must hold (from gate round 3 on feat/ccs-rebuild, verdict /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-tb-r3.log, findings 11, 13-17, 19-20, 22, 24-25, 28-32, 35-36, 41-42 where they concern the removal)
- Every old contest URL ends on a working page: dead-lock.de `/clips*`, `/streamer/clips*` 308 to https://deutsche-deadlock-community.de/community-clips/; main-domain `/clips*` is answered by the Caddy repo (branch feat/ccs-rebuild there, gate ALLOW, 308 to /community-clips/) and served by dl-bot (Deadlock-Bots feat/ccs-rebuild). Record this as an external route contract in docs (TWITCH_PATH_MIGRATION.md, linked from the route docs) with that evidence; correct every doc line that claims a TB router answers /clips. No TB router for /clips.
- Runtime role SQL (ops/systemd/twitch-runtime-roles.sql) consistent with the removed tables only; no grants on tables stage 1 does not create.
- website tests and docs (API.md, DATABASE.md) no longer reference removed routes or tables.
- The submit_clip quest stays exactly as on origin/main.

## Checks
No test-suite runs (user decision), compile tests only. cargo check + clippy -D warnings with SQLX_OFFLINE=true on touched crates (refresh offline data / schema snapshot the repo's way if needed), rustfmt, dashboard_v2 tsc + build + eslint if touched, website build. Look at the dead-lock.de redirects and any touched page with Moli (claude-config/wissen/agent-browser.md); register nothing new in sichtpruefung unless a touched page needs it.

## Report
WORKER-TB-STAGE1.md in this folder: commits carried over, what was left for stage 2, redirect map, live proof list, ops cleanup (twitchcontest role, pg_hba entry, install-twitch-contest-peer). Commit and push feat/ccs-stage1, never merge, do not run the gate. Final reply: result, proof, open points, detail path.
