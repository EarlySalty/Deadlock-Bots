# Server column for the coaching, scrim and turnier tables (package P1c, block 5)

## Goal

All 99 tables of the schemas `coaching` (19), `scrim` (39) and `turnier` (41) carry `guild_id bigint NOT NULL DEFAULT core.home_guild_id()`. Four person tables stay without one: `turnier.rank_cache`, `sessions`, `user_consents`, `user_profiles`. Behaviour on the home server stays unchanged and every running program keeps working.

## Boundaries

`rust/crates/dl-central-db/**` and the column lists in `rust/crates/dl-community/src/privacy.rs`. No writers or readers, no deploy, no migration on the live database.

## Acceptance

The migrations run on an empty database and on the previous schema with a row in every changed table, no row is rewritten, every rollback runs twice and leaves only the 99 columns behind, the next migrator run applies nothing, a child row of another server is refused, today's inserts are accepted.

## Migrations

- `20261231090000` to `090200`: the column, one migration per schema, parents first.
- `20261231090300`: 18 per-server unique indexes beside the old ones.
- `20261231090400`: `core.refuse_foreign_guild_parent()`.
- `20261231090500` to `090700`: 168 insert triggers `guild_parent_<link>`, one per link from a child to a parent.
- `20261231090800`: registry rows of the 99 tables set to delete by `guild_id`, children before parents.

## Parent check

One generic function; each trigger names schema, table, key and link column, so the triggers are the explicit parent list.

| Case | Behaviour |
|---|---|
| link is null | trigger does not run |
| parent row missing | accepted, because old rows and today's writers refer to deleted parents |
| several parents | one trigger per link, each one must match |
| row points to its own table | same check, also inside one statement |
| parent on another server | refused with 23514 and the trigger name as constraint; the text names only the two tables |
| `ON CONFLICT DO NOTHING` or `DO UPDATE` without a new row | trigger does not run |

Not covered:

- Later updates of a link column. The task asks for an insert check.
- Coach columns, because they hold two forms of ids.
- `scrim.match_request_reminders.target_participant_ids` and `turnier.captain_pick_sessions.team_order`, which are lists.
- Audit rows of the kinds announcement, status publication, result selection, runtime control and person, the replacement kind of status approvals, and person subjects of AI runs. They have no single parent row.
- `turnier.comp_lobbies.host_member_id`, because lobby and member refer to each other.
- Parent names inside `turnier.tournament_proposals.config_json`.
- Text ids with more than 18 digits.

## Edge values

| Column | Cases | Reader |
|---|---|---|
| `guild_id` on the 99 tables | null refused; column left out = home server; rows from before the migration = home server | parent check, purge by registry, privacy export |
| `guild_id`, zero or negative | not refused by these tables; no writer sets the column yet | the package that moves the writers has to validate it |

## Second unique indexes left out

Two sessions running today's statement at once would raise a unique violation on the new index, because `ON CONFLICT` guards only the named one. The test `weggelassene_indizes_wuerden_heutige_schreibwege_brechen` forces that window for each of them. They have to come together with the new conflict targets:

`coaching.coaches`, `coaching.coachees`, `coaching.coach_onboarding`, `coaching.effect_attempts`, `coaching.launch_steps`, `scrim.match_result_refs`, `turnier.tournament_dm_optout`, `turnier.pug_requests`.

## Deploy

- Restart `deadlock-turniere.service` and `deadlock-website-backend.service` after the migration: a prepared `SELECT *` on an open connection fails with `cached plan must not change result type`.
- Coaching answers of the website backend that are built from whole rows gain the field `guild_id`.
- The bot, the web service, the draft tool, the Steam bot and the Twitch bot do not need a restart for these columns.
- Every migration gives up after waiting five seconds for a lock.

## Open for later packages

- Database functions that write rows themselves use the default, so they always write the home server: `record_match_result_selection_event`, `audit_runtime_control_history_insert`, `transition_runtime_control`, `audit_actor_pseudonym`. They need the server before a second one uses them.
- `core.dm_optout_active_source` counts tournament opt-outs for all servers.
- The protected journals refuse deletes, so a purge of one server needs its own path there.
- Ids computed as highest value plus one must stay counted over all servers.
- Not caused here: the privacy lists do not name `coach_rotation.coach_id`, `effect_attempts.subject`, `teams.captain_discord_id` and the caster ids of proposal votes and feedback.
- A branch with a new coaching table fails the catalog test until that table has the column.

## Checks

- `cargo fmt --check` for `dl-central-db` and `dl-community`: clean.
- DB tests through `test-db-run`, `--include-ignored`: `dl-central-db` 133 passed, `dl-community` 867 passed, `dl-bot` 692 passed in its main target, `dl-squads`, `dl-dashboard`, `dl-discord`, `dl-server-as-code`, `dl-clip-studio` green, 0 failed everywhere.
- The two race tests failed in their first run because of errors in the test helper, not in the migrations; green after the fix.
- `cargo-slot clippy` on both crates with `dl-community/testing` and `-D warnings` fails in one place, `dl-community/src/coaching_requests.rs:5873` (`type_complexity`). This branch does not change that file; the same failure is noted in the task before this one.
- The guild scope baseline is unchanged: the 99 tables already counted as server tables in the registry, so their queries were listed before.

## Measured

Throwaway database with 121,000 evidence rows and 11,000 rows each in snapshots, AI runs and decision links, one run, no other load:

| Migration | Time | Table locks held until commit |
|---|---|---|
| `090000` coaching columns | 20 ms | 19 access exclusive |
| `090100` scrim columns | 44 ms | 39 access exclusive |
| `090200` turnier columns | 37 ms | 41 access exclusive |
| `090300` indexes | 54 ms | 12 share |
| `090400` function | 2 ms | none |
| `090500` to `090700` triggers | 8, 33, 31 ms | 10, 30, 35 share row exclusive |
| `090800` registry | 8 ms | none on these tables |

The trigger costs about 0.12 ms per evidence row (20,000 rows: 3.0 to 3.3 s with it, 0.5 to 0.7 s without) and about 0.2 ms per AI decision link. Acceptable for snapshots of a few hundred rows; a bulk import of 100,000 rows would take about 12 s longer.
