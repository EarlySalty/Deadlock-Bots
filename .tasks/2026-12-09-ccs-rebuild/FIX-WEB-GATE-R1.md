# Gate fixer brief, Website round 1

Worktree /home/nathanael/.worktrees/Website-ccs-rebuild, branch feat/ccs-rebuild, base origin/master. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-web-r1.log (read fully). Context: WORKER-WEB.md in this folder. Load skill gate-learning first; one ledger line per finding.

## Facts the reviewer could not see
- Caddy branch feat/ccs-rebuild (/home/nathanael/.worktrees/Caddy-ccs-rebuild, gate ALLOW) routes `/community-clips*` on the main site to the dl-bot Clip Studio listener 127.0.0.1:8809 ahead of the static file server, and `/clips*` 308 to `/community-clips/`.
- dl-bot branch feat/ccs-rebuild (/home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, `rust/bin/dl-bot/src/clip_studio/pages/mod.rs` LEGACY_REDIRECTS) serves `/community-clips/` and permanently redirects the old `/submit`, `/vote`, `/privacy`, `/self`, `/review`, `/team`, `/owner` subpaths to the new pages.
- Deploy order: Caddy and dl-bot go live before the Website.

## Orchestrator decisions
- 2, 3, 4: record this as an external route contract in the repo's docs (docs/internal/deployment.md or a short sibling doc linked from it): path owner, upstream, legacy map, deploy order, and that `/community-clips*` must never be served or mirrored from this repo. Make the dev/preview server (vite config) proxy `/community-clips` to a configurable local Clip Studio origin (default http://127.0.0.1:8809) so a local preview shows the real studio instead of the SPA fallback. Make sure the SPA fallback and web.config never answer `/community-clips*` with the homepage (404 or pass-through instead).
- 1: make the gate's live product walk run for this branch: find out from /home/nathanael/Documents/claude-config/tools/sichtpruefung (ziele.json, produkt.mjs, fuer-kritiker.mjs) why it looks for dl-landing/src/delta-web-client.mjs and fix the target config (or the missing piece) so the "mitglied" session state is proven. To render the studio pages through the website preview, start the dl-bot Clip Studio preview server (`dl-bot ccs-preview --port 8809 --brand <website brand dir>`, feature `ccs-preview`, see WORKER-DB-C.md "Gate round 2b") alongside. Commit only your own claude-config change, separately.
- 5 (LOW, cheap): exclude `/community-clips*` from the prefetch rule in speculation.json as well.
- 6, 7 pre-existing LOW: leave.

## Checks
No test-suite runs (user decision). Website build and lint as the repo defines them. Look at the nav and a /community-clips/ page through the preview at 390 and 1280 with Moli (claude-config/wissen/agent-browser.md, skill rolle-sicht-pruefer).

## Report
Append "Gate round 1 fix" to WORKER-WEB.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
