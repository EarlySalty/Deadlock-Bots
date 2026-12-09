# Briefing: Coaching rework (build order)

You are the main orchestrator (intent agent) for this order. Follow
`~/Documents/claude-config/orchestrierung/ABLAUF.md` and the skills `rolle-intent-agent` /
`rolle-orchestrator`. The interview and spec were done in another thread, which hands the order over
to you and does not stay on the path. Report only blockers and the final result to the user, in your
own thread.

## Order

The user (owner of the Deutsche Deadlock Community) said "Lasse das einbauen" on the finished spec.
Build and launch the whole coaching rework as ONE package (decision 27: no stages).

- Spec with 33 acceptance criteria (German, approved by the user):
  `/home/nathanael/Documents/.tasks/2026-11-30-coaching-umbau/SPEC.md`
- Interview state, decisions and code findings:
  `/home/nathanael/Documents/.tasks/2026-11-30-coaching-umbau/TODO.md`
- Full interview transcript if a decision is unclear:
  `/home/nathanael/.claude/projects/-home-nathanael-Documents/3b2920b8-14cd-4835-9759-f0d536c30987.jsonl`

Section 9 of the spec lists assumptions the user saw and did not object to. Treat them as decided.
Anything beyond spec and assumptions that is a real product decision goes to the user with a
recommendation; technical decisions are yours.

## Scope and repos

- Bot: Deadlock-Bots repo, crate `dl-community` (`rust/crates/dl-community/src/coaching_requests.rs`),
  glue `rust/bin/dl-bot/src/modglue.rs` (`CoachingReqGlue`, `CoachingPort`). Work from origin/main;
  the local checkout was 245 commits behind on 2026-11-29. Live unit: system unit `deadlock-bot-rust`
  from `/opt/deadlock/bots/releases/<sha>` (memory `dl-bot-build-und-deploy`).
- Website: `/home/nathanael/repos/Website`: SPA `dl-coaching` (React/TS/Vite/Tailwind, base
  `/coaching/`, shared `Layout.tsx` with scrims), backend `builds/backend-rust`
  (`src/routes/coaching.rs`, `src/routes/platform.rs`).
- Postgres schema `coaching.*` and `core.steam_links`. New migrations only, additive.
- Docs: public page "So läuft's" into Deadlock-Docs `public/discord-server/` (the Brain serves only
  public docs). Coach-only knowledge waits for the separate Company Brain task, which is out of scope.

Create the task folder with AUFTRAG.md and REGISTER.md in the domain repo and move or reference the
spec there. Own worktrees under `~/.worktrees/`, never the dirty local checkouts.

## Verified code facts (origin/main, 2026-11-29/30)

- Constants: `REQUEST_CHANNEL_ID = 1461682293105229979` (💬coaching-chat), new channel
  `🎓coaching-anfragen` = `1576601921542688828` (exists, empty, in category 1459526231686119600),
  `COACH_ROLE_ID = 1494372744286965941`, `COACHING_ACTIVE_ROLE_ID = 1371929762913587292`,
  `COACHING_VOICE_CATEGORY_ID = 1459526231686119600`, 🏴‍☠️coach-chat = `1500821907031724193`,
  guild `1289721245281292288`, `OWNER_EXCLUDE_ID = 662995601738170389`.
- Card edits use the `REQUEST_CHANNEL_ID` constant, not the stored `channel_id` (lines ~1358, 1736,
  1781, 2865). The stored channel must become the source.
- The active role is granted when the card is posted and removed 168 h later (`ROLE_EXPIRY_HOURS`,
  `expire_roles`). It must last until completion or close; check what else that role unlocks in
  Discord before making it open-ended.
- `process_survey_session` completes at the first moment coach and player are not in the same coaching
  voice channel after having been together; the spec wants 10 minutes of separation.
- `coaching.request_opt_outs` = (bot_request_id, coach_discord_id, created_at) only; `coaching.coach_rotation`
  unused; no code assigns a coach today; `total_sessions` is never incremented.
- `CoachingPort` has no thread functions; it needs thread create, lock/archive and message delete.
- `send_dm` goes through `DmIntent::Proactive("coaching_request")` and the central opt-out
  (`core.dm_optout`). Only suggestion, assignment and collected coach DMs may bypass it.
- Website: `platform.rs` `platform_overview` sorts recent sessions by `started_at` (line ~285);
  `list_coachees` has no coach filter; `MyCoachingPage.tsx:142` lacks the coach name and shows raw
  `SURVEY_COMPLETED`; `match_coach_to_request` is bot-token only and must stay so (no website claim).
- Bug fixes follow ABLAUF.md "Ursache statt Symptom" (four layers).

## Hard constraints

- Launch-day mass contact (collected DM, welcome DM to the 9 coaches, thread mentions for legacy
  requests) and the Discord permission changes: show the user the German texts and the planned
  permission diff first and get an explicit go (spec AC 32). Run the legacy migration in shadow mode
  before the real run. Everything else needs no approval.
- Legacy migration is idempotent and defined by predicate, not by count: open = status `analyzed`;
  hanging = `matched` with an active session and no `voice_started_at`. Close test request no. 76 by id.
- All user-facing links use `https://deutsche-deadlock-community.de/coaching/...`, never the admin host.
- User-facing text in natural German with real umlauts and ß, no em dashes. Rust for production code,
  no code comments, no `.unwrap()` in production paths, never edit applied migrations.
- Secrets only via the Infisical loader (central DSN secret name `DEADLOCK_CENTRAL_DSN`); never print them.
- Browser checks only with Moli. Frontend is checked functionally and visually (menu, mobile, each
  role: visitor, player, coach, owner).
- Models only from the pyramid (`python3 ~/Documents/tools/t3-thread.py pyramide <rolle>`), never
  Sonnet, no agent fan-out beyond what the cut needs. T3 sessions lack `~/.local/bin` and
  `~/.cargo/bin` on PATH.
- Merge only via local `gate-review --repo <worktree> --base origin/main` with ALLOW, then deploy via
  the deploy wrappers, restart, live proof. Rollback rehearsal on a test setup is AC 33.

## Done

All 33 acceptance criteria of the spec are proven live or on the agreed test setup, the package is
merged, deployed and running, legacy requests are migrated after the user's go, and the user gets a
German summary with proof and UI locations.
