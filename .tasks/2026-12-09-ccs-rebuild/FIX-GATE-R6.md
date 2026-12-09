# Fixer brief, Deadlock-Bots after the Gate-Manager stop (user decision option A)

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict and manager report: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-db-r6.log (read fully). Prior: WORKER-DB-C.md "Gate round 5 fix". Load skill gate-learning first; one ledger line per finding.

## User decision 2026-12-09 (option A)
Login (/api/auth/discord/login), /beitreten/, /brand/* and the /community-clips proxy mount stay owned by the Website repo and the Caddy repo. The gate now counts paths of the Caddy repo's site block deutsche-deadlock-community.de (origin/master) as served (gate change #39); the Caddy branch is merged before this one. Record this decision in DECISIONS-2026-12-09.md as decision 25.

## Do
- route_probe.rs becomes monitoring only: it no longer hides login or join buttons, never turns health to 503, and pages always render the normal links. Keep the owner view panel "Fehlende Website-Adressen" and the log line, and only report a route as missing after it failed on several consecutive passes (retries with a short backoff inside a pass, a failure threshold across passes), so one blip shows nothing (#85).
- Remove the degraded notices and the preview flag that only existed for them, unless the owner panel preview needs it.
- docs/community-clips-externe-routen.md: state decision 25, the Caddy location of each route and the live proof.
- Rewrite the Ursache blocks in AUDIT-2026-12-09.md (#36 line 1, #76 line 145, #79 line 146) so every layer holds at HEAD after this change.
- HOOK-TWIN trivia lines stay.

## Checks
No test-suite runs, compile tests only. cargo check, clippy (no new warnings in touched code), rustfmt. fuer-kritiker.mjs and produkt.mjs for this repo pass. Moli at 390 and 1280 on the owner settings page and the anonymous start page; shots to scratchpad/shots-r6/.

## Report
Append "Gate round 6 fix" to WORKER-DB-C.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
