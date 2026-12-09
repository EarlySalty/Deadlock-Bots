# Gate fixer brief, Caddy round 3

Worktree /home/nathanael/.worktrees/Caddy-ccs-rebuild, branch feat/ccs-rebuild, base origin/master. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-caddy-r3.log (read fully). Load skill gate-learning first; one ledger line per finding. Skill caddy-admin-host-tabu applies.

## Facts
- /docs, /dokus, /faq were removed from the live /etc/caddy/Caddyfile on 2026-11-09 on purpose (backup /etc/caddy/Caddyfile.bak-docs-removed-20261109-121311). Commit 08b2e13 only mirrors live. Live today they answer plain-text "Not Found".
- The main site ends in `respond "Not Found" 404` (Caddyfile ~1367), which sends bare text for every unknown path.

## User decision (2026-12-09)
- 4, 5: no restore of the docs. The main domain deutsche-deadlock-community.de gets a designed, branded German 404 page for every unknown path (incl. /docs, /dokus, /faq): heading, one short sentence, a link to the start page, status 404, using the shared brand styles (/brand/tokens.css, /brand/nav.css as the other pages do). The page file lives in this repo and is installed by the repo's existing deploy/install path for Caddy files (find it; add the file to it). Use Caddy's error handling so the fallback and `file_server` 404s render it (not `respond`). Keep admin host behaviour unchanged. Text natural German, real umlauts, no dashes.

## Orchestrator decisions
- 1, 2, 6, 7: `/website/clips` and `/website/clips/*` on both hosts 308 to the main-domain `/community-clips/`, before the `handle_path /website*` handlers. Search for any other path that still serves dist/clips and close it the same way.
- 3: update the Ursache block (wherever the previous rounds keep it in this repo or .tasks) so every layer holds at HEAD, incl. the /website/clips twin.
- 8: add the two partner snippet files to the workflow path filter.
- 10: exclude /community-clips* from @non_demo_embed so dl-bot's own CSP stays.
- 12, 14: update tests/dead-lock-alias.test.mjs expectations (/clips/ target, /docs /dokus /faq no longer public pages).
- Others leave.

## Checks
`caddy adapt` the Caddyfile (validate fails locally on log permissions), route order checked in the adapted JSON, node tests in tests/ for touched files. Look at the 404 page with Moli at 390 and 1280 (serve it locally from a temp Caddy on a free port or file URL; no change to live Caddy).

## Report
Append "Gate round 3 fix" to /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild/.tasks/2026-12-09-ccs-rebuild/WORKER-CADDY.md (create if missing). New commits, push as its own plain git command, do not run the gate, do not reload live Caddy. Final reply: result, proof, open points, detail path.
