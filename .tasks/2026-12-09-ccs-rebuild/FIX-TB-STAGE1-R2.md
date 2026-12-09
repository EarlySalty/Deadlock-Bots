# Gate fixer brief, Twitch-Bot stage 1 round 2

Worktree /home/nathanael/.worktrees/Twitch-Bot-ccs-stage1, branch feat/ccs-stage1. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-tbs1-r2.log (read fully). Prior: WORKER-TB-STAGE1.md "Gate round 1 fix". Load skill gate-learning first; one ledger line per finding. Next round is round 3; close every class completely.

## Facts
- ops/caddy/dead-lock-de.caddy in this repo is not deployed: live /etc/caddy/Caddyfile is owned by the Caddy repo (/home/nathanael/repos/Caddy, branch feat/ccs-rebuild has gate ALLOW and already carries the dead-lock.de and main-domain legacy clip redirects). Only docs and ops/tests/dead_lock_website_caddy.test.mjs reference the copy.

## Orchestrator decisions
- 7, 9, 10, 11, 12, 13: delete the stale copy ops/caddy/dead-lock-de.caddy and the test that only checks that copy (keep any test part that checks something this repo deploys). Docs (TWITCH_PATH_MIGRATION.md, DOMAINS_OAUTH.md, .tasks note if referenced as current) name the Caddy repo as the single source for dead-lock.de and main-domain routing.
- 18: make the deploy order enforced, not prose: deploy-twitch-release (or the repo's pre-deploy check it already runs) aborts a release that removes the contest router unless https://deutsche-deadlock-community.de/clips answers 308 to /community-clips/ and /community-clips/ answers 200; clear German-free operator error in English. Document it in TWITCH_PATH_MIGRATION.md.
- 17, 28: the migration must not crash-loop. Live count is 0. Guard only rows the removed consumer would have credited (partner not technically paused, submission resolves); rows it could never credit are deleted with the table and their count raised as NOTICE. Keep the abort for creditable rows, with a message that matches reality.
- 8: every exit of the Twitch dashboard login (auth_login.rs sites listed in 8) renders a designed German page with a next step (link back to the dashboard start or the partner info page), using the page style the removed community_clips_* helpers or other dashboard error pages already use; status codes stay.
- 14, 15, 19: Verwaltung: no standalone "Status prüfen" button; status refreshes on its own (on focus or a short interval) or the action is phrased as the real next step. Scope chips show plain German labels, not scope ids. The Steam card never shows "Verbunden" together with the "Verbindungslink ist gerade nicht verfügbar" text; show one consistent state.
- 16: Uplink waitlist rows without name show a human fallback (e.g. "Unbekannter Kanal") with the id only in a tooltip or not at all.
- 2-6, 20, 26, 30: remove every dead contest string and its test assertion (dictionary.ts :255, :485, landingEnglish.ts contest block ~370-473, en/social.ts:406 if in your touched set, website/tests/landingEnglish.test.mjs:244). Update the Ursache block to cover the twins.
- 1: the product walk must run all combinations. If it runs out of its fixed time budget under load, add a per-target time budget key to /home/nathanael/Documents/claude-config/tools/sichtpruefung (fuer-kritiker.mjs/produkt.mjs, opt-in, default unchanged) and set it for target "uplink"; commit only your hunks there, do not push.
- 21: remove install-twitch-contest-peer and its call in deploy-twitch-release.
- 22, 29: check read-only whether the live bot TOML has a `[community_clips]` table header (grep the header line only, no values); if it does, tolerate the table (serde ignore) instead of failing.
- Others leave.

## Checks
No test-suite runs; compile tests and single touched test files only. cargo clippy -D warnings (SQLX_OFFLINE=true) on touched crates, rustfmt, dashboard_v2 tsc + build + eslint, website build. fuer-kritiker.mjs for this worktree must report geprueft with the product walk complete. Moli at 390 and 1280 on Verwaltung, Uplink and one login error page.

## Report
Append "Gate round 2 fix" to WORKER-TB-STAGE1.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
