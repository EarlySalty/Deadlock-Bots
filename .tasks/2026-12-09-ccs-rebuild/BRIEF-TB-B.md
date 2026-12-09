# Worker brief TB-B: Twitch-Bot new Clip Studio parts

Repo/worktree: /home/nathanael/.worktrees/Twitch-Bot-ccs-rebuild (Deadlock-Twitch-Bot), branch feat/ccs-rebuild (TB-A removal already there). Read first in /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild/.tasks/2026-12-09-ccs-rebuild/: CONTRACT-TB.md (all sections; section C is built by DB-D in parallel, build against it as written), PLAN.md sections 1-5 and 8, DECISIONS-2026-12-09.md (12, 21, 22, 23), WORKER-TB-A.md. Put your report into that folder.

## Goal
Streamers opt in and pick clips in the Social Media Studio, tb-bot discovers and imports their Deadlock clips, and tb-bot runs YouTube uploads as jobs for dl-bot, all per CONTRACT-TB.md.

## Scope
1. Discovery: Helix clip discovery for opted-in streamers (`GET /opt-ins`), Deadlock clips only, min 720p, from `granted_at` on plus the chosen historical range, `POST /clips` with retry/backoff; 409 counts as done, 503 retries later, 403 stops for that streamer. Reuse the existing clip pool fetch code (clip_fetch_history) where it fits.
2. YouTube job API (contract section B incl. thumbnail from section C) on the tb-bot internal listener, idempotent per publication_id, state in Postgres. Uses the kept uploader in `tb-social-media/src/uploaders/youtube/jobs.rs`. New owner YouTube connection table plus connect flow in the dashboard, tokens encrypted per docs/token-storage-db.md (tb-crypto), OAuth callback only on allowed hosts (skill caddy-admin-host-tabu; `/twitch/auth/*` on the admin host is allowed).
3. Dashboard section "Community-Clips" in the Social Media Studio nav slot TB-A left (`DashboardSidebar.tsx`): one consent checkbox incl. 18+ (license text from `GET /opt-ins`, hidden while license is null or studio disabled), manual or auto mode, historical range, own clips newest first with thumbnail (proxied poster, else Twitch thumbnail), pagination, clear German status per clip, usages with YouTube link, withdraw, Helix pick list for manual selection, opt-out. dashboard_v2 components and styling, fluid at 390/1280/2560, usable < 1 s. Use the ui-ux-design skill; German UI text with real umlauts.
4. Decision 23: partner challenge quest `submit_clip` handout resumes; it completes when the streamer's manual pick returns 200 from `POST /clips`. The 70 already assigned quests become completable.
5. Switch tb-scout off `public.ccs_scout_restore_in_progress()` only if the removal made it dead; otherwise leave it and say why.

## Not in scope
Deadlock-Bots, Website, Caddy, deploy, live migration.

## Checks
No test-suite runs (user decision). cargo check + clippy -D warnings on touched crates, rustfmt on touched files, dashboard_v2 tsc + build + eslint on touched files.

## Report
WORKER-TB-B.md: routes and ports, config keys, migrations, own choices, what to prove live. Last line: branch, head SHA, checks state. Commit and push to origin feat/ccs-rebuild of the Twitch-Bot repo, never merge.
