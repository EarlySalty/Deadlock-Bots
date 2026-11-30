# Auftrag: Coaching-Umbau

status: aktiv (2026-11-30)

## Nutzerziel und Fertig-Kriterium

Every coaching request is reliably taken by a coach; coaches are actively addressed, players are not; the website
is structured so players and coaches understand it without explanation. Done = all 33 acceptance criteria of
`SPEC.md` proven live or on the agreed test setup, both repos merged, deployed and running, legacy requests migrated
after the user's go, German final report to the user. Section 9 of the spec counts as decided.

## Stufe und Aufbau

riesig: three repos, shared schema, one launch. Main orchestrator = intent thread (this order). Two sub-orchestrators
(Claude Code main sessions, T3): A Bot (Deadlock-Bots), B Website (Website + Deadlock-Docs page). Discord channel and
permission changes, approval texts and the launch sequence stay with the main orchestrator. Integrator: main
orchestrator; A and B hand over gated branch SHAs and do not merge to main.

## Bestand und Verträge

- Binding contract: `CONTRACT.md` (schema, value domains, payload, pre-check source, routes, launch switch).
- Spec `SPEC.md`, interview `INTERVIEW.md`, handover facts `HANDOVER.md`.
- Migrator: separate binary `dl-central-migrate` (sqlx, `ignore_missing=false`); no service migrates at startup, so an
  older bot or website binary runs against the newer schema (rollback ok, only an old migrator binary would refuse).
- "Coaching Zugriff" (`1371929762913587292`, spec name „Coaching aktiv“) has guild permissions 0 and appears only in
  💬coaching-chat as allow SEND_MESSAGES. Keeping it open-ended unlocks nothing else (checked 2026-11-30).
- The bot role is Administrator; it needs no channel overwrites.

## Pakete und Eigentum

| Paket | Owner | Write scope |
|---|---|---|
| A Bot | sub-orchestrator A | Deadlock-Bots `feat/coaching-umbau`, worktree `~/.worktrees/coaching-umbau-bot`: migration, `dl-community` coaching code, `modglue.rs` coaching glue and `CoachingPort`, launch commands (legacy migration with shadow mode, collected DM, welcome existing coaches), rollback rehearsal |
| B Website | sub-orchestrator B | Website `feat/coaching-umbau`, worktree `~/.worktrees/coaching-umbau-web`: `dl-coaching` SPA, `builds/backend-rust` routes incl. pre-check and payload; Deadlock-Docs `feat/coaching-so-laeufts`, worktree `~/.worktrees/coaching-umbau-docs`: page `public/discord-server/` „So läuft's“ (update existing `coaching.html` or add a page, B decides) |
| L Launch | main orchestrator | Discord permissions, Coach-FAQ channel, approval texts, launch sequence |

A writes the migration first and pushes it to its branch within its first package; B reads it from `origin/feat/coaching-umbau`
of Deadlock-Bots and tests against a throwaway DB. Only one writer at a time on `coaching_requests.rs`.

Area A also fixes OFFENE-URSACHEN row 2026-11-15 for coaching cards (nonce plus enforce_nonce, upload client with its own limit)
because AC 1 and 31 depend on it, and checks row 2026-11-12 (`dl-community/src/coaching.rs:114` token chain) only if the
supporter branch is merged; otherwise leave it.

## Arbeitsstand

Worktrees above, all off origin/main of 2026-11-30 (bot 862b5c98, web 8ed7f87, docs ade8e90). Commit and push to the feature
branches freely. No merge to main, no deploy, no Discord write on the live guild except owner-only proofs.

## Berichtswege

Main orchestrator: this intent thread. Sub-orchestrators report only area handover (branch, SHA, gate verdict, AC proof list,
open contract points) and `FRAGE AN ORCHESTRATOR:` for product or contract decisions. Contract change requests go to the main
orchestrator; the bot owns the migration file but not the column contract.

## Abnahme und Deploy

- Proof per AC: each area keeps `PROOF.md` in its task folder (AC number, how proven, where). Test setup: throwaway Postgres
  (`cargo-test-db`) plus injected clock for deadline ACs (5, 12, 13, 14, 15, 17, 19, 31); live guild proofs only with the owner
  allowlist; AC 33 rollback rehearsal = old release binary of `deadlock-bot-rust` against a throwaway DB with the new migration,
  in a non-gateway or test-token mode.
- Frontend: Moli, each role (visitor, player, coach, owner), 390 and 1440 px, menu and mobile menu.
- Each area runs one independent critic plus `gate-review --repo <worktree> --base origin/main` until ALLOW on its branch.
- Launch sequence (main orchestrator, after both ALLOWs and the user's go on texts and permission diff):
  1. run `dl-central-migrate` with the new migration
  2. set Discord permissions, create Coach-FAQ channel
  3. merge A and B to main, deploy bot and website via the deploy wrappers, restart, live check
  4. legacy migration shadow run, review output, real run (close no. 76, cards, collected DM, threads, role back, delete old cards)
  5. welcome DM to the existing coaches
  6. live proofs of the remaining ACs, docs page merged and deployed

## Grenzen und Übergabe

- Models only from the pyramid, read fresh before each start: delegator and worker_gross (claude-opus-5-5, medium),
  worker_klein (claude-haiku-5-5), fixer (claude-opus-5-5, effort as stored: low), review rows claude-opus-5-5 medium.
  Never Sonnet: the `worker_mittel` row resolves to Sonnet and must not be used. Fable only as ask_for_help.
- At most four parallel native agents per sub-orchestrator, one release build on the host, `cargo-slot` for cargo.
- T3 sessions lack `~/.local/bin` and `~/.cargo/bin` on PATH; export them.
- No code comments, no `.unwrap()` in production paths, Rust only for production code, user-facing German with real umlauts and ß, no em dashes.
- Secrets only via the Infisical loader, never printed.
- Bug fixes in the package (spec 5, last block) follow ABLAUF "Ursache statt Symptom" with the `Ursache:` block in the commit.
- On quota end: wip commit, push, state in this folder.

Write own texts and agent briefings in English; product texts for end users in natural German with real umlauts. Apply humanizer and no-em-dashes, no dashes as sentence breaks.
