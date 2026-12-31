# Sweep over the five review findings (reviewed state `8eae8758f`)

All five were checked against the code and are right; none is refuted. Paths without a prefix are in `rust/crates/dl-central-db`.

## 1. Seeded rows keep the old server after `dl-guild-admin test-home`

Pattern: a migration writes rows into a table with a server column, and the home server changes afterwards. Search: a fresh database, `test-home`, then every table with `guild_id` counted for rows of another server (`rows_on_another_server` in `rust/bin/dl-guild-admin/src/test_home.rs`). Red before the fix with exactly these members.

| Member (4) | Rows | Result |
|---|---|---|
| `turnier.tournament_presets` (`20261202170000:122`) | 4 | fixed |
| `scrim.slot_presets` (`2026072420:13`) | 1 | fixed |
| `scrim.runtime_control_history` (`2026072408:452`) | 1 | fixed, its triggers are off during the update because the journal refuses updates |
| `scrim.audit_actor_pseudonyms` (written by the call at `2026072408:470`) | 1 | fixed |

Fixed in one place: `move_home_rows` walks every server column, so later seeds are covered too. Tests: `takes_the_seeded_rows_along_and_can_run_again`, `the_owner_needs_no_superuser_and_every_trigger_is_on_again`.

## 2. The parent check needs rights the inserting role may not have

Pattern: a trigger function with invoker rights reads a table the writer may not read. Search: `WRITERS_WITHOUT_PARENT` in `tests/fresh_migrations_schema/guild_modules.rs`, all 174 triggers against all roles.

| Member (1) | Result |
|---|---|
| `core.refuse_foreign_guild_parent()`, used by all 174 triggers | fixed: requirement written on the function and in `TASK.md`, guarded by `wer_kinder_schreibt_darf_die_eltern_lesen` |

No role is affected today: the live catalog has no grants on relations of the three schemas and `deadlock` owns them all (query in `TASK.md`). `SECURITY DEFINER` is refused on purpose, reason in `TASK.md`.

## 3. Coach links without a parent check

Pattern: a column that holds `coaching.coaches.id` but has no trigger. Search: every column of the three schemas with `coach` in its name, compared with its writers and with the live match counts.

| Member (9) | Result |
|---|---|
| `coaching.goals.coach_id` | fixed |
| `coaching.session_notes.coach_id` | fixed |
| `coaching.appointments.coach_id` | fixed |
| `coaching.coach_reviews.coach_id` | fixed for coach ids; the fallback may store a Discord id, which is accepted |
| `coaching.sessions.coach_id` | fixed for coach ids; a Discord id finds no parent and is accepted |
| `coaching.requests.preferred_coach_id` | fixed |
| `coaching.requests.assigned_coach_id` | exempt: Discord ids only, 0 of 33 live match |
| `coaching.coach_rotation.coach_id` | exempt: Discord ids only, 0 of 9 live match |
| `coaching.coaches.website_coach_id` | exempt: id of another system |

No links to `coaches.id`, so not members: `coach_discord_id` in `coaching.request_opt_outs`, `coaching.suggestion_log`, `coaching.coach_onboarding` and `scrim.teams`, and `scrim.matches.coach_spectator_discord_id`, name a person by Discord id; `scrim.teams.coach`, `coaching.requests.assigned_coach_username` and `coaching.coaches.coach_experience` are text.

## 4. Rollbacks leave more than the notes said

Pattern: a rollback of this branch that leaves something behind. Search: the nine rollback files, those that only raise a notice.

| Member (4) | Leaves | Result |
|---|---|---|
| `20261231090000`, `090100`, `090200` | the 99 columns | already named and tested |
| `20261231090800` | the 99 changed registry rows | fixed: named in `TASK.md`, asserted by `rueckweg_laesst_nur_serverspalten_und_registerzeilen_stehen` |

`rollbacks/README.md` already described the registry rows correctly.

## 5. Claims in the notes without a source

Pattern: a number, or a sentence with none, only or searched, in `TASK.md` without the command, test or file and line behind it. Search: every sentence of `TASK.md` read against this rule.

| Member (14) | Result |
|---|---|
| table, index and trigger counts | fixed, test or list named |
| acceptance conditions | fixed, test named for each |
| rights and coach link counts | fixed, query or file and line named |
| lobby written before its member | fixed |
| writers of the nine tables without `ON CONFLICT` | fixed, command and table |
| no writes by the Steam bot and the Twitch bot | fixed, command |
| whole rows stored as JSON | fixed |
| lock timeout in every migration | fixed |
| star queries, who needs a restart | fixed, command and files |
| functions that write the home server | fixed |
| opt-out count over all servers | fixed |
| ids computed as highest value plus one | fixed |
| start check of the website backend | fixed; it said "certain" migrations, it is five |
| new names not used before, measurements | fixed, `check_names.py` and `measure.rs` committed, numbers measured again |
