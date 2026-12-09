# Briefing B: Coaching rework, Website area (sub-orchestrator)

Role: sub-orchestrator (rolle-teil-orchestrator) for area B. You may start native Claude Code subagents with separate write
scopes (models: worker_gross claude-opus-5-5 medium, worker_klein claude-haiku-5-5, fixer claude-opus-5-5 with the stored
fixer effort; never Sonnet, never the worker_mittel row). No extra T3 threads. Main orchestrator (your direct client):
T3 thread `mcp:launch:ccee5c0e6e0fa0a78d4baa92cff6810a5eaf24968f1ec265536d6fb5dbf7088e`, session c2df3731-11c7-4780-89fb-6aa1908b7524.

Read first, in `~/.worktrees/coaching-umbau-bot/.tasks/2026-11-30-coaching-umbau/` (Deadlock-Bots worktree of area A, read only):
`AUFTRAG.md`, `CONTRACT.md` (binding schema, value domains, payload, pre-check, routes), `SPEC.md` (33 ACs), `HANDOVER.md`.
The migration comes from area A on `origin/feat/coaching-umbau` of Deadlock-Bots; read it from there (`git fetch`), test against a
throwaway DB. Start right away with what does not need it: menu, role gating, routes and redirects, the four bugs.

Worktrees: Website `~/.worktrees/coaching-umbau-web` branch `feat/coaching-umbau` (off 8ed7f87); Deadlock-Docs
`~/.worktrees/coaching-umbau-docs` branch `feat/coaching-so-laeufts` (off ade8e90). Keep your task notes and `PROOF.md` in
`~/.worktrees/coaching-umbau-web/.tasks/2026-11-30-coaching-umbau/`. Push only to these branches; no merge to main, no deploy.

Scope: spec section 5 completely, section 4 website parts (profile with heroes, rank range, experience, times, vacation; onboarding
checklist; Coach-Hilfe page content), ACs 10 (web part), 20 to 29 web side, and the public docs page „So läuft's“ (AC 28; the Brain
serves only Deadlock-Docs `public/`). Concretely:
1. Fixed left menu with the groups of spec 5, mobile behind a button, each page starting with one purpose sentence, role gating
   enforced in the backend too (a player gets 403/redirect on coach and owner pages and APIs, AC 22).
2. Form with fixed choices (CONTRACT 3), optional wish coach, Steam optional; payload per CONTRACT 4.
3. Coach area: Übersicht with own numbers, Meine Coachings (own players only, per coaching page with takeaways, goals, milestones,
   pre-check, thread link), Offene Anfragen (read only, Keine Zeit names, Discord card link, pre-check), Termine, Mein Profil with
   vacation, Coach-Hilfe. No way to claim (AC 25; `match_coach_to_request` stays bot-token only).
4. Pre-check per CONTRACT 5, live from deadlock-api, nothing stored (prove with a DB check after a call), no AI.
5. Leitung/Gesamtübersicht: four head numbers and per-coach 30-day table from `suggestion_log` (CONTRACT 7); legacy excluded from median.
6. Bugs with ABLAUF "Ursache statt Symptom" (Ursache: block in commit): session count from completed sessions, recent sessions
   ordered by creation, coach name and German status in Mein Coaching, coach filter on coachees.
7. Old paths redirect (CONTRACT 6), no admin host anywhere (AC 29).

Rules: AUFTRAG.md "Grenzen und Übergabe" apply in full, plus ABLAUF "Schlank arbeiten" step rules. `code-suche`/Graphify before
grep. Cargo via `cargo-slot`. Export `PATH=$HOME/.local/bin:$HOME/.cargo/bin:$PATH`. Frontend checks with Moli only (read
`~/Documents/claude-config/wissen/agent-browser.md`), skills `ui-ux-design` and `rolle-sicht-pruefer`; screenshots 390 and 1440 for
visitor, player, coach, owner. German UI text natural, real umlauts and ß, no em dashes.
Gate: `gate-review --repo ~/.worktrees/coaching-umbau-web --base origin/main` (and for the docs worktree) with gate-learning, fresh
fixer per round, round rules of ABLAUF.

End your turn on handover with `[Bereich B] branches, SHAs, gate verdicts, PROOF.md path, open contract points, needed decisions`.
Contract questions as `FRAGE AN ORCHESTRATOR:` at the end of a turn, then continue with everything not blocked.
