# Gate fixer brief, Deadlock-Bots round 3

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /home/nathanael/.claude/projects/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/tool-results/buuxhmkk8.txt (copy of scratchpad/gate-db-r3.log, read fully; findings 3-20 are hook twin lines of 21-50). Prior notes: WORKER-DB-C.md. Load skill gate-learning first; one ledger line per finding; update the Ursache block in AUDIT-2026-12-09.md so every layer holds at HEAD (findings 6, 11). Next round is round 4, so close every class completely.

## Orchestrator decisions
- 1, 2 (server did not come up): the website fixer ran `dl-bot ccs-preview` on 8809 at the same time; reproduce the gate's start of target `ccs-bots` in /home/nathanael/Documents/claude-config/tools/sichtpruefung/ziele.json on a free port and make it reliable (no fixed port collision, clear startup error). Then fuer-kritiker.mjs and produkt.mjs for this repo must pass.
- 22, 31, 34, 39, 40 (Ohne Namensnennung): credit_hidden is loaded everywhere the name can surface: export bundle (credits.csv, manifest, description template, cut notes, clip file names), project order view, publication. Hidden clips appear as "Ohne Namensnennung" and the checklist text says so. One shared helper for the public name, Rust and SQL agree on whitespace-only names (60).
- 21, 42: a clip's media is kept while any project referencing it is not final; media_delete_after never wins over a pending reference.
- 43: set_items uses the shared usable_clip definition.
- 23, 24, 45 (outbox without exit): every outbox job has a bounded lifetime from runtime config (attempts and age); past it the job ends in a terminal failed state, logged and visible to the owner in the studio settings; outward Discord posts older than their limit are dropped, never sent late; a disabled studio does not keep jobs alive forever. cleanup_step uses the same bound.
- 26: state change and its follow-up job enqueue commit in one transaction at every site (going_public, create_publication, fail_publication, all twins).
- 30: mark_cleaned keeps the failure_reason.
- 33: when the upload limit fires, dl-bot cancels or deletes the TB upload per CONTRACT-TB section B (store the video_id as soon as TB reports it) so no orphaned private video remains; if the contract lacks a cancel call, use delete by publication_id and note it in the contract.
- 25, 46: staged_file only accepts the final merged output; intermediates are removed before a retry.
- 27, 48: correct CONTRACT-TB.md (states incl. going_public, time-based give-up).
- 28, 32: drop the download attribute; the server sends Content-Disposition attachment on success, so failures show the styled page or login.
- 29, 49: Meine Clips rows show the poster thumbnail and the clip title or source link with date and duration; no raw database id in member-facing text (check the whole member UI for raw ids).
- 35: a completed project with a no-longer-usable clip gets a "Projekt wieder öffnen" action that returns it to editing; texts point to it instead of an impossible recut.
- 36: settings never wipe stored ids: an id not in the cache stays selected as its own option, and a missing guild cache blocks saving with a clear notice.
- 37, 47: these are external routes owned by the Website and Caddy repos (Caddy branch feat/ccs-rebuild proxies `/community-clips*` to 8809, gate ALLOW; Website docs/internal/deployment.md has the matching contract). Make sure docs/community-clips-externe-routen.md states this with the evidence and is linked from the clip_studio module docs; no new handlers.
- 38: size 0 gets 400 with a fitting German message.
- 44: on startup, when a legacy submit panel exists or no new panel is recorded, enqueue SUBMIT_PANEL once (idempotent) so the old panel is retired and replaced.
- 50: hero "Clip einreichen" only for members; others see the matching next step.
- LOW, cheap: 51, 52/59 (preview uses the same client builder as start), 53, 54, 55, 56, 57, 58. Leave others.

## Checks
No test-suite runs (user decision), compile tests only. cargo check, clippy (no new warnings in touched code), rustfmt, `SQLX_OFFLINE=true` with refreshed offline data if queries change. Look at every touched page with Moli at 390, 1280 and 2560 in the affected session states (skill rolle-sicht-pruefer); shots to scratchpad/shots-r3/.

## Report
Append "Gate round 3 fix" to WORKER-DB-C.md. New commits, push as its own plain git command (the branch also has local report commit c6456844 from the website fixer; push it along), do not run the gate. Final reply: result, proof, open points, detail path.
