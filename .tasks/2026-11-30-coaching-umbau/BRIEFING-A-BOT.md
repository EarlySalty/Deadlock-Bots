# Briefing A: Coaching rework, Bot area (sub-orchestrator)

Role: sub-orchestrator (rolle-teil-orchestrator) for area A. You may start native Claude Code subagents with separate write
scopes (models: worker_gross claude-opus-5-5 medium, worker_klein claude-haiku-5-5, fixer claude-opus-5-5 with the stored
fixer effort; never Sonnet, never the worker_mittel row). No extra T3 threads. Main orchestrator (your direct client):
T3 thread `mcp:launch:ccee5c0e6e0fa0a78d4baa92cff6810a5eaf24968f1ec265536d6fb5dbf7088e`, session c2df3731-11c7-4780-89fb-6aa1908b7524.

Read first, in this folder (`~/.worktrees/coaching-umbau-bot/.tasks/2026-11-30-coaching-umbau/`):
`AUFTRAG.md` (rules, launch sequence, test setup), `CONTRACT.md` (binding schema and routes), `SPEC.md` (33 ACs), `HANDOVER.md` (verified code facts).

Worktree `~/.worktrees/coaching-umbau-bot`, branch `feat/coaching-umbau` (off origin/main 862b5c98). Push to that branch only.
Do NOT merge to main and do NOT deploy: the main orchestrator integrates at launch.

Scope: every bot-side part of spec sections 3, 4 (onboarding, vacation honouring), 6, 7 and 8, ACs 1 to 19 bot side, 24 (DM part),
29 (bot links), 30, 31, 33. Concretely:
1. Package A1 first (critical path for area B): the migration per CONTRACT.md 2, pushed early.
2. Card only in `🎓coaching-anfragen` 1576601921542688828; stored card channel/message is the edit source; nonce plus enforce_nonce.
3. Suggestion DMs with matching (spec 9), reason, pre-check numbers from the Website internal endpoint (CONTRACT 5; tolerate absence),
   wish-coach DM, closed-DM fallback mention in 🏴‍☠️coach-chat, opt-out bypass only for suggestion, assignment and collected DMs,
   first-click-wins with DB-level atomicity, "bereits vergeben" for later clicks incl. old DMs.
4. Claim: card deleted, public thread in 💬coaching-chat with panel (Coaching abgeschlossen, Freigeben, Abbrechen), mentions.
   `CoachingPort` gains thread create, lock/archive, message delete.
5. Freigeben before and after claim (session ends as released, card returns, coach in Keine Zeit, thread reused, deadlines restart).
6. Deadline jobs: day 7 assignment chain (fewest running coachings, random tie, skip vacation and Keine Zeit, 24 h each, owner last),
   day 14 reminder, day 21 handoff, day 30 silent close; open requests never expire. Only rows with deadline_start_at.
7. Active role from creation until completion or close (drop the 168 h expiry for it); completion after 10 min separation; lock and
   archive thread; reward role and survey as today; takeaway link DM to coach, dashboard link DM plus thread message to player;
   one takeaway reminder after 3 days.
8. Onboarding on Coach role gain after launch: welcome DM (or coach-chat mention on opt-out/closed DMs), one reminder after 7 days
   if the profile is incomplete; vacation blocks suggestions and assignments.
9. Launch commands (explicit, idempotent, predicate based, shadow mode that prints what it would do and touches nothing):
   close request 76, cards for status `analyzed`, one collected DM per coach, threads for `matched` with active session and no
   voice_started_at, role back, delete old cards in 💬coaching-chat, deadline_start_at = launch time, is_legacy = true;
   `welcome_existing_coaches`. Texts: put the three German texts (collected DM, welcome DM, legacy thread message) in one file
   `LAUNCH-TEXTE.md` early; the main orchestrator has drafts in that file and gets the user's approval. Use the approved wording.
10. AC 33 rollback rehearsal on the test setup.

Rules: AUFTRAG.md "Grenzen und Übergabe" apply in full, plus ABLAUF "Schlank arbeiten" step rules (read each file once, batch edits,
parallel independent calls, one chained check command, no sleep polling). Use `code-suche`/Graphify before grep. Cargo only via
`cargo-slot` (RUST-BUILDS.md). Export `PATH=$HOME/.local/bin:$HOME/.cargo/bin:$PATH`. Keep `PROOF.md` (AC, how, where) in this folder.
Gate: `gate-review --repo ~/.worktrees/coaching-umbau-bot --base origin/main` with gate-learning, fresh fixer per round, round
rules of ABLAUF. Pre-launch live Discord proofs only with the owner allowlist; never contact the 9 coaches before launch.

Hand over to the main orchestrator (t3-thread send is done by the main orchestrator reading your thread; end your turn with):
`[Bereich A] branch, SHA, gate verdict, PROOF.md path, open contract points, needed decisions`.
Contract questions as `FRAGE AN ORCHESTRATOR:` at the end of a turn, then continue with everything not blocked.
