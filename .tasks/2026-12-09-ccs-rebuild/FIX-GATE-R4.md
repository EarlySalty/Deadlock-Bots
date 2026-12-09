# Gate fixer brief, Deadlock-Bots round 4

Worktree /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild. Verdict: /tmp/claude-1000/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/scratchpad/gate-db-r4.log (headline line 1 lists the open items; STILL #36, #58, #62, #72 refer to the numbering of the previous verdict, read it in the round 3 log /home/nathanael/.claude/projects/-home-nathanael-repos-Deadlock-Bots/5b87eb54-d4b2-4f6e-82ec-d677c84cb0e2/tool-results/buuxhmkk8.txt and WORKER-DB-C.md "Gate round 3 fix"). Load skill gate-learning first; one ledger line per finding. Scope note: decision 24 (DECISIONS-2026-12-09.md), stage 1 without YouTube publishing until CLIP_STUDIO_TB_API_BASE is set; commit 7a6b0f9f.

## Orchestrator decisions
- Settings panel "Abgebrochene Hintergrundaufgaben": no raw ids, attempt counts or raw error text for users. Each entry names the affected clip or video by title with a link to its page, a plain German reason mapped from a fixed set of error kinds, and the next step. Raw error stays in logs only. Check every other user-facing place that renders outbox or failure_reason text and apply the same mapping (one shared function).
- #58: the upload give-up clock does not run while the studio is disabled (pause or shift the deadline by the disabled time), applied to every time-based give-up of the same kind.
- #62, #72 (login, brand, join routes): keep them external (no handlers). Make the dependency checkable from this repo: at Clip Studio startup dl-bot probes `/brand/tokens.css`, `/brand/nav.css`, `/brand/nav.js`, `/api/auth/discord/login` (expect a redirect) and `/beitreten/` against `public_origin` with the configured http timeout, in the background, and logs one clear error per missing route; the pages keep working without them. Reference the probe from docs/community-clips-externe-routen.md and add it to the live-proof list in WORKER-DB-C.md.
- #36: fix as stated in the round 3 verdict and the round 3 brief FIX-GATE-R3.md.
- Finding 1: correct the Ursache block in AUDIT-2026-12-09.md (line ~145) so mechanism and every layer hold at HEAD.

## Checks
No test-suite runs, compile tests only. cargo check, clippy (no new warnings in touched code), rustfmt. fuer-kritiker.mjs and produkt.mjs for this repo must pass (their start-window fix is in the claude-config working tree; commit only that file in claude-config if it is still uncommitted and the checkout allows a clean single-file commit). Look at the settings page and the publish page (stage 1 notice) with Moli at 390, 1280 and 2560 as owner; shots to scratchpad/shots-r4/.

## Report
Append "Gate round 4 fix" to WORKER-DB-C.md. New commits, push as its own plain git command, do not run the gate. Final reply: result, proof, open points, detail path.
