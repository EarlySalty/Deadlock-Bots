# Server column for the coaching, scrim and turnier tables (package P1c, block 5)

## Goal

All 99 tables of the schemas `coaching` (19), `scrim` (39) and `turnier` (41) carry `guild_id bigint NOT NULL DEFAULT core.home_guild_id()`. Four person tables stay without one: `turnier.rank_cache`, `sessions`, `user_consents`, `user_profiles`. Behaviour on the home server stays unchanged and every running program keeps working. The counts are asserted by `jede_modultabelle_traegt_den_server`.

Commits read for the claims below: Deadlock-Bots `8eae8758f` (`B`), Deadlock-Turniere `76c9e95` (`T`), Website `6bc27a5` (`W`, paths below `builds/backend-rust/src`), Steam bot `6259769`, Twitch bot `a037e589c`. Migrations and tests are those of `rust/crates/dl-central-db`; the tests named without a file are in `tests/fresh_migrations_schema/guild_modules.rs`.

## Boundaries

`rust/crates/dl-central-db/**`, the column lists in `rust/crates/dl-community/src/privacy.rs` and `rust/bin/dl-guild-admin/src/test_home.rs`, because the seeded rows of these tables have to follow the home server. No writers or readers, no deploy, no migration on the live database.

## Acceptance

| Condition | Test |
|---|---|
| the migrations run on an empty database | `jede_modultabelle_traegt_den_server` |
| they run on the previous schema with a row in every changed table, no row is rewritten | `bestandszeilen_bekommen_den_heimserver_ohne_update` |
| every rollback runs twice and leaves the 99 columns and the 99 changed rows of `core.guild_table_registry` behind, nothing else | `rueckweg_laesst_nur_serverspalten_und_registerzeilen_stehen` |
| the next migrator run applies nothing | `rueckwege_laufen_zweimal_und_der_migrator_wendet_nichts_erneut_an` in `guild_rollbacks.rs` |
| a child row of another server is refused, inserts without a server are accepted | `kind_eines_anderen_servers_wird_abgelehnt` |
| after `dl-guild-admin test-home` every seeded row belongs to the new home server, a second run works, inserts with a seeded preset are accepted | `takes_the_seeded_rows_along_and_can_run_again` in `test_home.rs` |

## Migrations

- `20261231090000` to `090200`: the column, one migration per schema, parents first.
- `20261231090300`: 18 per-server unique indexes beside the old ones (list `MODULE_INDEXES`).
- `20261231090400`: `core.refuse_foreign_guild_parent()`.
- `20261231090500` to `090700`: 174 insert triggers (21, 81, 72; `MODULE_EDGES`) `guild_parent_<link>`, one per link from a child to a parent.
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

The function runs with the rights of the inserting role. A role that may insert into a child table also needs `USAGE` on the schema of each checked parent and `SELECT` on its key and `guild_id`; without them the insert fails with `permission denied`. `SECURITY DEFINER` was not chosen: the function builds its query from trigger arguments and would then read every table with the rights of its owner. The requirement is stored as the comment of the function. `wer_kinder_schreibt_darf_die_eltern_lesen` lists roles that lack the right and proves that the two columns are enough. Live today: `SELECT count(*) FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname IN ('coaching', 'scrim', 'turnier') AND c.relacl IS NOT NULL` gives 0 and every relation there belongs to `deadlock`.

Links to a coach use `coaching.coaches.id`:

| Column | Values today | Check |
|---|---|---|
| `goals.coach_id`, `session_notes.coach_id`, `appointments.coach_id` | `coaches.id`, W `routes/platform.rs:497`, `677`, `958` (`author_coach_id`); live 6 of 6 goals and 2 of 2 notes match, no appointments | yes |
| `coach_reviews.coach_id` | `coaches.id`, W `routes/coaching.rs:651`; if no coach matches the session, its raw value (`653`), which may be a Discord id; no rows live | yes, a Discord id finds no parent and is accepted |
| `requests.preferred_coach_id` | `coaches.id`, W `routes/coaching.rs:543`, passed on by B `dl-community/src/coaching_requests.rs:2131`; live 3 of 3 match | yes |
| `sessions.coach_id` | both forms; live 82 of 123 match `coaches.id`, the others hold a Discord id (B `dl-community/src/coaching_requests/claim.rs:219`) | yes, a Discord id finds no parent and is accepted |
| `requests.assigned_coach_id`, `coach_rotation.coach_id` | Discord ids; live 0 of 33 and 0 of 9 match `coaches.id` | no |

A Discord id names a person, not a coach row of one server: the same person may coach on two servers, so it cannot decide the server. The live counts come from a left join of each table with `coaching.coaches` on `id`.

Not covered:

- Later updates of a link column. The task asks for an insert check.
- `requests.assigned_coach_id`, `coach_rotation.coach_id` and the Discord ids in `sessions.coach_id` and `coach_reviews.coach_id`, see above. `coaches.website_coach_id` is not a link to a row here.
- `scrim.match_request_reminders.target_participant_ids` and `turnier.captain_pick_sessions.team_order`, which are lists.
- Audit rows of the kinds announcement, status publication, result selection, runtime control and person, the replacement kind of status approvals, and person subjects of AI runs. They have no single parent row.
- `turnier.comp_lobbies.host_member_id`, because lobby and member refer to each other and the lobby is written first (T `turnier-draft/src/comp/repo.rs:57`, `81`).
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

## Second unique indexes kept

`neue_indizes_aendern_heutige_schreibwege_nicht` covers `command_receipts`, `inbox_events` and `audit_actor_pseudonyms`: two sessions get the same result with and without the new indexes. The other nine tables have no `ON CONFLICT` writer. Search, run at each of the five commits above, test code left out of the table:

```
git grep -nE "INSERT INTO (coaching\.(bans|coach_rotation|sessions_legacy)|turnier\.(player_points|tournament_presets)|scrim\.(runtime_control_history|ai_runs|announcement_drafts|outbox_effects))\b" <commit> -- '*.rs' '*.sql' '*.py'
```

| Table | Writers today |
|---|---|
| `coaching.bans` | tests only: B `dl-community/src/coaching_requests.rs:6628`, `dl-dashboard/src/web.rs:4737`, `4781` |
| `coaching.coach_rotation`, `coaching.sessions_legacy` | no hit |
| `turnier.player_points` | T `turnier-engine/src/persist/points.rs:346`, plain insert after a full delete (`341`) under an advisory lock |
| `turnier.tournament_presets` | T `turnier-automatik/src/presets.rs:149`, plain insert without `preset_key`, so outside the index; seeds in migration `20261202170000:122` |
| `scrim.runtime_control_history` | migration `2026072408:560`, function `transition_runtime_control` under an advisory lock; seed at `452` |
| `scrim.ai_runs` | B `dl-squads/src/lagebild.rs:1813`, plain insert |
| `scrim.announcement_drafts` | T `turnier-scrim/src/repository.rs:685`, plain insert |
| `scrim.outbox_effects` | B `dl-bot/src/scrimglue.rs:1541`, `1981`; T `turnier-api/src/internal_scrims.rs:923`, `1770`, `turnier-scrim/src/repository.rs:2090`, plain inserts |

The Steam bot and the Twitch bot do not write to the three schemas: `git grep -lE 'INTO\s+(coaching|scrim|turnier)\.' <commit> -- '*.rs'` finds no file in either.

A plain insert that collides fails today as well, and still on the old index name.

## Stored data that changes

`record_match_result_selection_event` and `audit_runtime_control_history_insert` store whole rows as JSON (migrations `2026072411:337`, `371` and `2026072408:438`). Their before and after values contain the key `guild_id` from now on; older entries do not.

## Deploy

- Each column migration holds every table of its schema exclusively until it commits. If another transaction holds one of them, that schema is blocked for up to five seconds (`SET LOCAL lock_timeout` at the head of all nine files), then the migration fails without changes and has to be started again.
- Restart `deadlock-turniere.service` and `deadlock-website-backend.service` after the migration: a prepared `SELECT *` on an open connection fails with `cached plan must not change result type` (`offene_verbindungen_mit_sternabfrage_brauchen_einen_neustart`). Such queries: T `turnier-automatik/src/proposals.rs:226`, `turnier-draft/src/repo.rs:1092`; W `routes/platform.rs:411`, `routes/coaching.rs:646` and others.
- Coaching answers of the website backend that are built from whole rows gain the field `guild_id`: `row_json` (W `rows.rs:154`) returns every column.
- The bot, the web service, the draft tool, the Steam bot and the Twitch bot do not need a restart for these columns. Search for star queries on the three schemas, `git grep -nPi -A4 '(SELECT|RETURNING|,)\s+(\w+\.)?\*' <commit> -- '*.rs'`: no hit in the Steam bot and the Twitch bot. In B outside tests the hits are in `dl-community/src/privacy.rs` (`2917`, `3493`, `3770`, `3963` and the same pattern beside them), where the outer query returns one JSON value, so its type stays the same. The draft tool (T `rust/crates/draftwerk`) has no database access: `git grep -cE "sqlx|PgPool" 76c9e95 -- rust/crates/draftwerk` finds nothing there.
- After `dl-guild-admin test-home` nothing else is needed on a test instance. The command moves the seeded rows itself. `scrim.runtime_control_history` refuses updates by trigger, so the command switches the triggers of each table off and on again inside its transaction. The owner of the tables may do that; a superuser is not needed (`the_owner_needs_no_superuser_and_every_trigger_is_on_again`). The live database is refused as before.
- Every migration gives up after waiting five seconds for a lock.

## Open for later packages

- Database functions that write rows themselves use the default, so they always write the home server: `record_match_result_selection_event` (migration `2026072411:307`), `audit_runtime_control_history_insert`, `transition_runtime_control`, `audit_actor_pseudonym` (`2026072408:399`, `503`, `117`). They need the server before a second one uses them.
- `core.dm_optout_active_source` counts tournament opt-outs for all servers (migration `20261230173400:7`).
- The protected journals (`PROTECTED_JOURNALS`) refuse deletes, so a purge of one server needs its own path there.
- Ids computed as highest value plus one must stay counted over all servers, for example `bot_request_id` in B `dl-community/src/coaching_requests.rs:2066`, `2122`.
- Not caused here: the privacy lists do not name `coach_rotation.coach_id`, `effect_attempts.subject`, `teams.captain_discord_id` and the caster ids of proposal votes and feedback.
- A branch with a new coaching table fails `jede_modultabelle_traegt_den_server` until that table has the column.

## Checks

- `cargo fmt --check` for `dl-central-db`, `dl-community` and `dl-guild-admin`: clean.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: exit 0. The same for `dl-central-db` and `dl-guild-admin` with their `testing` features: exit 0.
- Red: clippy with `dl-community/testing` and all targets fails in one place, `dl-community/src/coaching_requests.rs:5873` (`type_complexity`, clippy 1.100.0). The file is identical to the main branch and outside this package; the task before this one notes the same failure.
- DB tests through `test-db-run`, `--include-ignored`, after the review fixes: `dl-central-db`, `dl-guild-admin` and `dl-guild-settings` 175 passed (`dl-guild-admin` run again after its last change), `dl-community` 867, `dl-bot` 693, `dl-dashboard`, `dl-squads`, `dl-discord`, `dl-server-as-code` and `dl-clip-studio` 498; 0 failed.
- Before the fix `takes_the_seeded_rows_along_and_can_run_again` failed with the four seeded tables listed in `SWEEP.md`.
- The two race tests failed in their first run because of errors in the test helper, not in the migrations; green after the fix.
- Unchanged Turniere program (76c9e95) against this schema: 801 passed, 2 failed, measured before the review fixes, which change no trigger or column of `scrim` and `turnier`. The six new triggers are on `coaching` tables that Turniere does not insert into: `git grep -nE "INTO\s+coaching\." 76c9e95 -- '*.rs'` finds only two tests that insert into `coaching.coaches`. Unchanged website backend (6bc27a5): 253 passed, 1 failed, measured again after them. No failure comes from the new column, an index, a trigger or a cached plan. Two are the ignored contract tests for a prepared database: the website one found no migration table in the empty base database, the Turniere one could not open its connection setup (file not found). The third, `child_fifo_contract` in `turnier-config`, is a child process that another test starts; run directly it finds no secrets pipe. Both ran from an export with include paths of two data files adjusted.
- The start check of the website backend requires five older migrations by number (W `db.rs:4`), so newer ones do not stop it.
- `python3 .tasks/2026-12-31-guild-module-tables/check_names.py` searches the names of every new index, function and trigger in all older migrations: 106 names, 0 hits.
- `tests/guild_scope_queries.rs` is green and its baseline is unchanged: the 99 tables already counted as server tables in the registry, so their queries were listed before.

## Measured

`measure.rs` in this folder: copy it to `tests/fresh_migrations_schema/measure.rs`, add `#[path = "fresh_migrations_schema/measure.rs"] mod measure;` to `tests/fresh_migrations_schema.rs` and run `test-db-run dlcentral_test_measure -- cargo-slot test -p dl-central-db --features testing --test fresh_migrations_schema -- --include-ignored --nocapture`.

Throwaway database with 121,000 evidence rows and 11,000 rows each in snapshots, AI runs and decision links, one run, the other tests of the file running beside it:

| Migration | Time | Table locks held until commit |
|---|---|---|
| `090000` coaching columns | 17 ms | 19 access exclusive |
| `090100` scrim columns | 30 ms | 39 access exclusive |
| `090200` turnier columns | 24 ms | 41 access exclusive |
| `090300` indexes | 33 ms | 12 share |
| `090400` function | 2 ms | none |
| `090500` to `090700` triggers | 7, 20, 18 ms | 10, 30, 35 share row exclusive |
| `090800` registry | 6 ms | none on these tables |

20,000 evidence rows take 2.70 to 2.73 s with the trigger and 0.45 to 0.46 s without, about 0.11 ms per row. 5,000 AI decision links take 2.49 to 2.60 s and 1.57 to 1.68 s, about 0.19 ms per row. A bulk import of 100,000 evidence rows would take about 11 s longer.
