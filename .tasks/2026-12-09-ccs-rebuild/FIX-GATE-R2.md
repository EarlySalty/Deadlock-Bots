# Gate fixer brief, Deadlock-Bots round 2

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-db-r2.log (read fully). Load skill gate-learning first; one ledger line per finding. Fix every BLOCKING finding at its cause and its whole class inside this branch; LOW only where cheap.

## Orchestrator decisions per finding
- 3, 5, 9, 4, 10, 16 (error pages, redirects): add a router fallback and path/query rejection handling that render the German styled error page with a way back; browser-navigated downloads (export.zip, /api/me/export) redirect to login on 401 and render the styled error page otherwise, never raw JSON. Legacy redirects must only match the exact old paths (no one-segment catch-all); new pages accept their trailing-slash variants.
- 6, 8: one definition of a usable clip shared by export and publication; retention must keep clips of a project until its publication is final (public or failed and cleaned), so credits and consent evidence survive; completed-but-unpublished projects extend the clip deadline.
- 7: add a submit option "Ohne Namensnennung" (natural German label) on both submit forms; stored on the clip; publish description and Discord announcement omit the name then. License text stays.
- 11, 13, 14, 15: these routes live in the Website repo and are live today (checked 2026-12-09: /brand/tokens.css, /brand/nav.css, /brand/nav.js 200, /api/auth/discord/login 302, /beitreten/ 200). Record them as an external contract in a short repo doc next to the clip_studio module docs (or the existing docs pattern) with that evidence, and make the page degrade cleanly (pages stay usable without the brand nav). No new handlers for them in dl-bot.
- 12, 19, 21, 30: every publish/visibility job step has a bounded retry with backoff and a terminal failed state visible in the studio with a retry action; attempts do not grow while the studio is disabled; the upload cap is time-based from runtime config, not a bare count.
- 20: make go_public safe: CAS first into a transitional state, then the YouTube call, then finalize; a conflict after the YouTube call must be repaired, never lost.
- 17: check how the existing privacy replay in this repo keeps tombstones outside the restored data; use the same mechanism. If none exists, fix the false claim in the commit/docs and the report, and write the cause as an entry in /home/nathanael/Documents/claude-config/orchestrierung/OFFENE-URSACHEN.md.
- 18: the new submit panel (clip_studio/discord.rs) also carries the "Streamer vorschlagen" button via streamer_suggest::panel_button(); the old panel message is retired by the new panel post.
- 22, 23, 28, 33: uniqueness only over live rows (partial unique index on non-terminal states; outbox uniqueness only for pending rows or a keyed re-enqueue). The rebuild migration is not applied anywhere yet, so edit it in place; the later DB-D migration as well.
- 24, 25, 26, 27: keep files recoverable until the DB write commits (move after set_media or idempotent retry finding the moved file); ZIP export failure must abort the response so the client sees a failed download; LOW ones if cheap.
- 1, 2 (visual check hooks): make claude-config/tools/sichtpruefung (fuer-kritiker.mjs, produkt.mjs, oberflaeche.json) run for this repo's Clip Studio pages: find out from the tool how it locates and starts the product server and register the Clip Studio listener for this repo. If it needs a running local dl-bot with DB and login, document the exact blocker in your report instead of faking it.

## Checks
No test-suite runs (user decision), except compile tests. cargo check, clippy (no new warnings in touched code), rustfmt. Look at every changed page at 390 and 1280 px with Moli if you can get a server up (skill rolle-sicht-pruefer); if not, say so.

## Report
Append a section "Gate round 2 fix" to WORKER-DB-C.md: per finding what changed. Commit as new commits, push (plain git push as its own command), do not run the gate. Final reply: result, proof, open points.
