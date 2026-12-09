# Community Clip Studio: lean rebuild

Role: area orchestrator (Teil-Orchestrator) for the Community Clip Studio (CCS) rebuild. Ordered by the main session of the user (thread "merge gate redesign"). Report decisions and the final hand-over to the user directly in this thread.

Rules: /home/nathanael/.claude/CLAUDE.md, claude-config/orchestrierung/ABLAUF.md. Work language English, user-facing text natural German. No code comments. Browser only with Moli, never Brave. Never read or print secrets.

## Goal

Throw away the current CCS code and rebuild the feature minimal and clean. The current build is about 67k lines across Deadlock-Bots (~48.5k), Deadlock-Twitch-Bot (~16k) and the Website (~2.3k), is slow and over-engineered. Target: at most about 20k lines in total, reuse existing building blocks (Twitch clip pool and upload tech, the bot's Discord cache, site login session, brand styles) instead of new layers.

## Sources

- Plan: /home/nathanael/Documents/Deadlock-Brain/.tasks/2026-11-25-community-clip-studio/DESIGN.html (Technical Design v1, the user's negotiated plan; the user says it may be written confusingly in places, check against the user when unclear), plus CONTRACT-ADDENDUM-OWNER-v1.1.md (owner decisions O1 to O19), DECISIONS-A-20261206.md, OPEN-DECISIONS.md in the same folder.
- Audit of the current build (spec vs implementation, bloat, performance causes): /tmp/claude-1000/-home-nathanael-Documents/259cabbe-d30e-4ff0-a7a8-f24377a588b2/scratchpad/ccs-audit.md. Copy it into this task folder first; the scratchpad can be cleared.

## User decisions already made (2026-12-09)

1. Rebuild from scratch, lean; the old code goes.
2. Only one clip pipeline: the old clip contest (`clip_contest.rs`, wired via `modglue.rs`) is deleted.
3. Voting: one vote per person.
4. Consent: one checkbox.
5. Pages must be fast: 1 second until a page is usable is the absolute maximum, logged in, and the target is clearly below that (caching, no remote calls per request, no piecemeal loading).
6. Pages scale with the screen (%, vw, fr, clamp) and must look right at 390, 1280 and 2560 px.

## Flow (mandatory order)

1. Clarify with the user. Do not interpret anything that is unclear or left open; ask until it is unambiguous, as many questions as it takes, one topic per question with your recommendation. Known open points: who may vote, how long a vote runs, Top 3 or not, retention period, roles and permissions (keep them few), whether website voting (addendum O11) or Discord poll plus YouTube comments (design v1) is final, auto collection scope. If the user does not answer within 30 minutes, continue with your best-effort recommendation and mark every such choice in the final report as your own choice.
2. Write a short lean plan (modules, data model, routes, what is reused from where, line budget per part, performance budget per page) into this task folder.
3. Pre-build critic: a fresh native subagent reviews the plan for over-engineering, missing spec points, performance and clean Rust architecture. Fix the plan, then build.
4. Build in your own worktrees (this one for Deadlock-Bots; create sibling worktrees under /home/nathanael/.worktrees/ for Deadlock-Twitch-Bot and the Website when needed). Remove the old CCS code in the same change. Migrations: never edit applied ones; add new ones, including a safe data carry-over or a deliberate drop agreed with the user.
5. Merge gate per repo: `gate-review --repo <worktree> --base origin/main`, fresh fixer per BLOCK round, round rules from ABLAUF.md. Check pages logged in with Moli at 390, 1280 and 2560 px and measure load time.
6. Merge, deploy via the repo's deploy path, live proof logged in, clean up worktrees, settle this thread.

## Worktree

- Deadlock-Bots: /home/nathanael/.worktrees/Deadlock-Bots-ccs-rebuild, branch feat/ccs-rebuild from origin/main. The thread starts in the project root; work only through absolute paths into the worktrees.
