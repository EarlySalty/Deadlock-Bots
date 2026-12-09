# Gate fixer brief, Deadlock-Bots round 5 (Gate-Manager round 1 of 4)

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict incl. the Gate-Manager's instructions: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-db-r5.log (read fully; follow the manager's three items exactly). Prior notes: WORKER-DB-C.md "Gate round 4 fix". Load skill gate-learning first; one ledger line per finding.

## Orchestrator additions
- Item 1: staleness is measured from the job's creation time (or a new never-paused column via a new migration; never edit applied migrations). Add an age guard in every outward Discord send path itself (announce, vote close, creator DM, team notice, submit panel if time-sensitive), one shared check.
- Item 3: one module holds the external paths (login, join, brand css/js). The probe result is kept in memory; /community-clips health/readiness output and the owner settings page show which route is missing (German, no raw URLs beyond the path); member-facing pages replace a login or join button whose route failed the probe with a short German notice. Live proof of each route on https://deutsche-deadlock-community.de plus the proxy location (Caddy repo hosts/v50671/Caddyfile, branch feat/ccs-rebuild) goes into docs/community-clips-externe-routen.md. No new handlers, no proxy config here.
- Item 2: rewrite the Ursache blocks after the code is right.

## Checks
No test-suite runs, compile tests only. cargo check, clippy (no new warnings in touched code), rustfmt, SQLX_OFFLINE data refreshed if queries change. fuer-kritiker.mjs and produkt.mjs for this repo pass. Moli at 390 and 1280 on touched pages, incl. the degraded login state; shots to scratchpad/shots-r5/.

## Report
Append "Gate round 5 fix" to WORKER-DB-C.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
