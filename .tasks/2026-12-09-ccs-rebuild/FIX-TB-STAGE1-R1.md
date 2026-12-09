# Gate fixer brief, Twitch-Bot stage 1 round 1

Worktree /home/nathanael/.worktrees/Twitch-Bot-ccs-stage1, branch feat/ccs-stage1. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-tbs1-r1.log (read fully). Context: WORKER-TB-STAGE1.md, DECISIONS-2026-12-09.md (24). Load skill gate-learning first; one ledger line per finding.

## Facts
- The Caddy repo branch feat/ccs-rebuild (head 342bf5d, /home/nathanael/.worktrees/Caddy-ccs-rebuild) owns the live config. It now 308s on the main domain `/clips`, `/clips/*`, `/streamer/clips`, `/streamer/clips/`, `/streamer/clips/index.html` and extension-less `/streamer/clips/...` to `/community-clips/`, does the same on dead-lock.de to the main domain, and serves unknown extension-less `/streamer/...` pages with the streamer landing instead of an empty 404. Deploy order: dl-bot and Caddy go live before this branch.

## Orchestrator decisions
- 4, 6, 7, 8: in this repo's ops/caddy/dead-lock-de.caddy copy, use a temporary redirect (302) for the legacy clip paths, so no browser caches it permanently before the target is live; mirror the Caddy repo's paths (incl. the extension-less deep paths). Document the deploy-order guard in TWITCH_PATH_MIGRATION.md.
- 5, 9, 11, 14: update TWITCH_PATH_MIGRATION.md rows for main-domain `/clips*` and `/streamer/clips*` to the Caddy repo behaviour above with commit 342bf5d as evidence. No TB router.
- 10, 12: until stage 2, submit_clip weekly quests of the running week are retired cleanly: not shown, not counted toward the all-quests bonus, no new handout; the Clipjäger achievement is not shown as reachable. Stage 2 restores them (note it in WORKER-TB-STAGE1.md for stage 2).
- 13: check live read-only (no secret output) how many twitch_clip_contest_effort_outbox rows are not yet credited. The migration must not lose credit: credit them in the migration the way the removed consumer would, or abort the migration with a clear error if uncredited rows exist; state the live count in the report.
- 1, 2, 3: register website/public/subsite-metadata.js and the touched dashboard_v2 file in /home/nathanael/Documents/claude-config/tools/sichtpruefung/ziele.json (target "uplink") so fuer-kritiker.mjs and produkt.mjs run for this branch and pass; commit only that file in claude-config. Look at touched pages with Moli at 390 and 1280.
- LOW 15, 17: remove the dead strings. Others leave.

## Checks
No test-suite runs, compile tests and single touched test files only. cargo clippy -D warnings (SQLX_OFFLINE=true) on touched crates, rustfmt, dashboard_v2 tsc + build + eslint if touched, website build.

## Report
Append "Gate round 1 fix" to WORKER-TB-STAGE1.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
