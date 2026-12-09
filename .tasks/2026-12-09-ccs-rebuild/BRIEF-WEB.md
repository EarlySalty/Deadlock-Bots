# Worker brief WEB: Website removals, nav link, Caddy route

Repos: the Website repo (path and old CCS files per AUDIT-2026-12-09.md and PLAN.md section 1 in this folder) and the Caddy repo /home/nathanael/repos/Caddy. Create your own worktrees `/home/nathanael/.worktrees/<repo>-ccs-rebuild`, branch `feat/ccs-rebuild` from origin/main (or master). Read first in this folder: PLAN.md sections 1, 4, 7, DECISIONS-2026-12-09.md, WORKER-DB-C.md (listener `CLIP_STUDIO_BIND` default 127.0.0.1:8809, static asset paths). Report into this folder.

## Goal
On https://deutsche-deadlock-community.de the path `/community-clips*` (incl. its hashed static assets) goes to the dl-bot Clip Studio listener; old website CCS pages, `ccs.*` brand files and legacy `/clips` routes are gone; the site nav links "Community-Clips" to `/community-clips`.

## Scope
1. Caddy: first reconcile the repo Caddyfile with the live one (`/etc/caddy/...`, read-only; live has CCS blocks around :577-607 the repo lacks), commit the reconcile separately. Then one matcher `/community-clips*` on the main site to 127.0.0.1:8809 with the same headers/compression pattern as neighbours; remove legacy CCS/`/clips` blocks. Admin host untouched (skill caddy-admin-host-tabu). Validate with `caddy validate` / `caddy adapt` on the file; never reload or restart Caddy.
2. Website: remove old CCS pages, routes, backend handlers and `ccs.*` brand files; keep `/brand/tokens.css` and `/brand/nav.css`; add the nav link. Check the `ddc_session` cookie is still issued with path `/` for the whole domain (PLAN section 2 Login row) and report.
3. Find every remaining link to old CCS/`/clips` URLs in the Website and redirect or remove them.

## Not in scope
Deadlock-Bots, Twitch-Bot, deploy, Caddy reload.

## Checks
No test-suite runs (user decision). Website build/lint as the repo defines it, caddy validate.

## Report
WORKER-WEB.md: removed files, Caddy diff summary, reconcile findings, what to prove live. Last lines: per repo branch, head SHA, checks state. Commit and push each branch, never merge.
