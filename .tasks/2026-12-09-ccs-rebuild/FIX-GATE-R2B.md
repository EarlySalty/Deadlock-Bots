# Fixer brief round 2b: visual check for the Clip Studio pages (gate findings 1, 2)

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-db-r2.log findings 1 and 2; prior fix notes in WORKER-DB-C.md "Gate round 2 fix".

## Goal
The gate's visual check (`/home/nathanael/Documents/claude-config/tools/sichtpruefung`, `fuer-kritiker.mjs`, `produkt.mjs`, target `ccs-bots` and `ccs-live` in `ziele.json`) renders the new dl-bot Clip Studio pages for this branch in every session state (anonymous, outsider, member, team, owner, expired session) at 390 and 1280 px, and the pages look right.

## Orchestrator decision
Build a dev-only preview server in Rust that is never deployed: it mounts the real `clip_studio` page/api/static router on a loopback port with a scratch Postgres (the repo's existing scratch/test DB path, migrations applied, seeded demo clips, projects, a publication and a vote), a membership/role stub selected by the test session, and `ddc_session` JWTs signed with a throwaway dev secret (strict validation stays unchanged; the preview only feeds it a matching key). No Discord, no TB, no media tools; jobs off. Keep it small, no comments, no unwrap outside main setup. Then point `ccs-bots` (and `ccs-live` if it covers the same pages) in `ziele.json` at it: start command, pages per PLAN section 4, session states via the tool's existing login mechanism (`anmelden.mjs`). Commit the claude-config change in its own repo separately (stage only that file).

## Then
Run `fuer-kritiker.mjs` and `produkt.mjs` for this repo until they pass, and look at every page yourself with Moli at 390, 1280 and 2560 (read claude-config/wissen/agent-browser.md; skill rolle-sicht-pruefer). Fix visual or functional defects you find in the pages; German UI text natural with real umlauts. Measure server response and first paint per page; target < 500 ms logged in.

## Checks
No test-suite runs (user decision). cargo check, clippy (no new warnings in touched code), rustfmt.

## Report
Append "Gate round 2b" to WORKER-DB-C.md: preview binary path and how to start it, ziele.json change, screenshots paths, timings, defects fixed. Commit and push (plain git push as its own command), do not run the gate. Final reply: result, proof, open points.
