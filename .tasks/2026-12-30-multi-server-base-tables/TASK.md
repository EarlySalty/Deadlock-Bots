# Base tables for several servers (package P1a)

## Goal

Additive tables and columns that later packages need. Behaviour on the home server stays unchanged.

## Boundaries

Only `rust/crates/dl-central-db/**` and `rust/crates/dl-community/src/privacy.rs`. No deploy, no migration on the live database.

## Acceptance

All migrations run on an empty database, every rollback script runs twice and the next migrator run applies nothing, every base table has a registry row.

## Built

- Migrations `20261230130000` to `20261230130500` and `20261230130900` in `rust/crates/dl-central-db/migrations`, each with `SET LOCAL lock_timeout`.
- One rollback script per migration in `rust/crates/dl-central-db/rollbacks`. The scripts for `20261230130000` and `20261230130300` only raise a notice: the home server guard, the view, its index and the `llm_usage` CHECKs stay. Before rolling forward again, a new migration must recreate what a script dropped, because sqlx counts the migrations as applied.
- Test `guild_scope_queries.rs` (rule in `guild_scope_queries/restriction.rs` and `blocks.rs`, exceptions and baseline). It reads the per-server tables from every migration that writes the registry and fails without a database when a table created after `20261229180000` has no registry row.
- DB tests `fresh_migrations_schema/guild_registry.rs` and `guild_rollbacks.rs`, part of the target `fresh_migrations_schema` that `rust/scripts/central_fresh_schema.sh` runs. The registry test also compares the parsed per-server list with the database.
- `portal.login_states` stores the code verifier encrypted (`key_version`, `verifier_enc`, rule in `docs/token-storage-db.md`). No code writes this table yet.
- Privacy entries for new tables that hold a person.

## Counts

| Number | Command (in `rust/crates/dl-central-db`) |
|---|---|
| 505 registry rows | `grep -cE "^\s+\('[a-z_]+', '[a-z_0-9]+'" migrations/20261230130900_guild_table_registry.sql` |
| 901 baseline lines, 43 exception lines | `wc -l tests/guild_scope_baseline.txt tests/guild_scope_exceptions.txt` |
| 44 feature keys | `sed -n 8,60p migrations/20261230130100_guild_config.sql \| grep -c "^            '"` |

## Not in this package

Person tables (spec 3.3), coaching, scrim and tournament tables (3.5), clip studio tables, member sessions and the remaining tables that later packages bring.

## Deviations

- The patchnotes sender lock is seeded from every existing settings row instead of from literal server ids, because ids of other servers must not be committed.
- The live PostgreSQL version (16.14) and the `public.llm_usage` size were read with `psql -d deadlock -Atw`, read-only; no dedicated helper exists for this.
- Default rows for the feature switches are not seeded here.

## For the deploy

- Directly before the migration, `patchnotes.guild_settings` holds exactly the two expected servers (`SELECT guild_id FROM patchnotes.guild_settings`). Afterwards, `patchnotes.sender_locks` holds the same two.
- `20261230130300` adds two CHECKs and a non-concurrent index on `public.llm_usage` (96696 rows, 32 MB on 2026-12-30). The Twitch and patchnotes bots write to that table and wait for the lock during the migration.
- A query on a per-server table without a guild restriction turns `guild_scope_queries` red. Fix the query, or add the line the test prints to `tests/guild_scope_baseline.txt` with the package that owns it. Merging `main` on 2026-12-30 added 51 lines and removed 35, all in `coaching_requests` files (P10). A second merge the same day brought `20261230120000_coaching_cancel_followup_markers.sql`, so the migrations of this package moved above it, and changed 4 added and 3 removed baseline lines in `coaching_requests.rs`.

## What the query guard counts

- Every reference to a per-server table needs its own restriction in its own query block. Subqueries, CTE bodies and each `UNION`, `INTERSECT` or `EXCEPT` branch are separate blocks, as is the `SELECT` of an `INSERT ... SELECT`.
- A restriction is `=`, `IN`, `= ANY` or `IS NOT DISTINCT FROM` on `guild_id` (also row tuples) in `WHERE`, `ON` or `HAVING` against a value, or equality with the `guild_id` of a reference that is already restricted. A qualified column resolves in its own block first, then in the enclosing ones.
- An unqualified `guild_id` counts only when its block reads exactly one relation and that is a per-server table. `guild_id` of a table outside the per-server list never counts.
- The `ON` of a `LEFT` join restricts only the joined side, that of a `RIGHT` join only the side before it, that of a `FULL` join nothing.
- An `INSERT` target is restricted only by naming `guild_id` in its column list.
- Under `OR` every branch must restrict. So `($1 IS NULL OR guild_id = $1)` and `guild_id = $1 OR guild_id IS NULL` do not count and sit in the baseline; the second one is a choice made here.
- A call, `CASE`, array or subquery result built from a `guild_id` column is not a value, so `guild_id = COALESCE($1, guild_id)` does not count.
- A literal that only names a per-server table inside a SQL string keeps the whole-statement rule.
- `config_snapshot ->> 'guild_id' = $1` does not count, only the column does.
- No per-server table lives in schema `public` (its three registry rows have scope `product`), so unschemed names need no rule.
- The guard knows neither columns nor views. An unqualified `guild_id` in a subquery on a per-server table without that column would count although it binds to the outer query (no accepted statement does this today), and a read through a view such as `activity.at_risk_members` is not checked.

## What the query guard treats as test code

The attribute decides, not the file name (`tests/guild_scope_queries/source.rs`). Each line has at least one case in `GATES` or `externe_testdateien`.

| Point | Rule |
|---|---|
| Gate spellings | `#[cfg(P)]` where `P` cannot be true without `test` (`test`, nested `all`, `any`, `not`), `#[test]`, any attribute path ending in `test`, inner `#![cfg(test)]` |
| Not a gate | `any(test, feature = "x")`, `not(test)`, a feature alone, `cfg_attr`, `cfg!(test)`, attribute text in a string or comment |
| Gated places | struct field, enum variant, match arm, `let`, statement, block, `if`/`else`, loop, macro call, expression, argument, parameter, `use`, `const`, `static`, `type`, `mod x {}`, fn, impl, struct, trait, `macro_rules!`, stacked attributes |
| External files | a file is test code only if every `mod`, `#[path]` or `include!("..")` that loads it sits in test code; a file nothing loads counts as production |

After gate round 2 the guard reported 42 new production queries (all `coaching_requests.rs`, P10) and 380 stale lines that were test code (230 baseline, 150 exceptions), so the baseline went from 1076 to 888 and the exceptions from 193 to 43 (`wc -l`, guard: `cargo-slot test -p dl-central-db --test guild_scope_queries`). Checked against the source: the 380 removed statements were searched in their files with the top-level test modules cut out; the single hit, `mark_dm_logged` in `reaction_roles.rs`, carries its own test gate. `dl-central-db/src/testing.rs` now counts as production and has no query on a per-server table.

## Not proven

- The running binaries (Discord bot, patchnotes bot, Twitch bot) were not started against the new schema. Their statements on changed tables were read: explicit column lists.

## New and changed columns, edge values and readers

Only the privacy export and erasure reads the new tables today (`grep -rlE "guild_config\.|core\.guild_|portal\." rust/crates rust/bin`). All person columns listed there are nullable, so erasure can clear them.

| Column | NULL or missing | Reader today |
|---|---|---|
| `patchnotes.guild_settings.sender` | default `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `patchnotes.guild_settings.revision` | default 0; the trigger raises it by 1 for an update that changes more than `updated_by_user_id`, `updated_at` and `revision`, else keeps it | none |
| `patchnotes.guild_dispatch.sender` | trigger copies the setting, fallback `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `core.guild_installs.previous_status` | only `pending_setup` or `active`; required while `status = 'removed'`; NULL on the home row | privacy export returns the whole row |
| `public.llm_usage.question_id` | NULL means not attributed; our id of one Brain question, many calls share it; `request_id` stays the id of the provider | none, no writer yet |
| `public.llm_usage.guild_id`, `origin` | NULL means not attributed | view `core.foreign_ai_usage` only counts `*_guild_` purposes; a writer must set both |
| `public.llm_usage.cache_read_tokens`, `cache_write_tokens` | NULL counts as 0 in the view | writer contract: `tokens_in` includes cache tokens |
| `moderation.scam_image_hashes.case_id` | now nullable, no writer stores NULL | `load_active_scam_image_hashes` (`dl-moderation/src/store.rs`) drops rows with NULL; must change before anything writes NULL |
| `moderation.scam_image_hashes.origin_guild_id`, `disputed_at` | NULL means unknown or not disputed | none |
| `moderation.ai_moderation_cases` new columns | NULL on old and home rows | `dl-moderation` selects explicit columns |

## Cost view

- `calls_without_price` counts calls with no matching price row, also those that cost 0.
- A call without tokens costs 0 when `error_code` is `billing`, `rate_limited`, `busy` or `invalid_request`. Every other one, unfinished ones too, takes the month average of its slot, or 0 while there is none. Without a price row its cost is unknown.
- A group with one call of unknown cost has `cost_micro_usd` NULL.
- A row with only one of `tokens_in` and `tokens_out` counts as a call without tokens and does not enter the average.

## Open

- Install flow package: the privacy export of `core.guild_installs` returns the whole row, including the ids of other people (`owner_id`, `installed_by`, `deletion_requested_by`).
- The privacy export of `portal.sessions` would include `session_hash` and `csrf_hash` once something writes the table.
- `activity.user_activity_patterns`, `activity.user_co_players`, `activity.text_stats` and `voice.voice_stats` have no `guild_id` column, and the six tables purged via their parent have none either. A query on them leaves the baseline only with that column or as a reasoned exception.
- `community.team_application_discord_erasure_queue` counts as a per-server table without a server column until the applications package adds one; its statements sit in the baseline.
- Registry rows with scope `person` whose table shows no person column in the live catalog, left as they are: `core.dm_suppression_policy`, `steam.steam_lobbies`, `tierlist.tierlist_build_votes`; with only a key or JSON column that may hold a person: `bot.oauth_states`, `bot.streamer_link_state`, `steam.plus_billing_events`, `steam.steam_flow_throttle`.
- Whether a server purge also clears `public.llm_usage.question_id` is not decided; the registry reason names the server reference and the request id.
- `dl-verbinder` queries on activity tables stay in the baseline: outside the files of this package.
- `bin/dl-bot/src/twitch_invite_sync.rs` reads join events across all servers: home filter belongs to its own package.
- The source test cannot see table names built with `format!`.
- `review_channel_id` is not backfilled.
- `brain.patch_events` and `brain.patch_event_enrichments` come from migrations but do not exist in the live catalog.
- `clippy -D warnings` stops on dead code in `dl-discord/src/adapter.rs:142`, which this branch does not touch. `cargo-slot clippy -p dl-central-db -p dl-community --all-targets --no-deps -- -D warnings` passes.

## Test run

On `f415a8db`, through `test-db-run dlcentral_test_p1a -- cargo-slot test -p <crate> --no-fail-fast -- --include-ignored`, with the two tests that act on live systems skipped (`engen_discord_zugang_in_infisical_anlegen`, `coaching_nudge_live_ueber_privaten_launcher`).

Without the two registry rows for the `brain` tables, `jede_tabelle_steht_in_der_registry` failed with `Tabellen ohne Registry-Zeile: [brain.patch_event_enrichments, brain.patch_events]`.

Last lines:

```text
dl-central-db: 33 test targets ok, 0 failed
test quelltextsuche_erkennt_abfragen_und_laesst_tests_aus ... ok
test abfragen_auf_servertabellen_nennen_den_server ... ok
test jede_tabelle_steht_in_der_registry ... ok
test loeschreihenfolge_passt_zu_den_fremdschluesseln ... ok
test migrationen_laufen_auf_dem_heutigen_schema_mit_bestandsdaten ... ok
test rueckwege_laufen_zweimal_und_der_migrator_wendet_nichts_erneut_an ... ok
test scrim_db_foundation_contract_tables_constraints_and_legacy_id_safety ... ok
dl-community: test result: ok. 384 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 10.16s
test privacy::privacy_contract_tests::alle_migration_user_id_spalten_sind_im_privacy_vertrag ... ok
```

After the fix of gate round 1, same wrapper:

- `dl-central-db` with `--include-ignored`: 31 targets, 117 passed, 0 failed.
- `fresh_migrations_schema` with `--ignored`: 8 passed.
- `cargo-slot test -p dl-central-db` without a database: the three tests of `guild_scope_queries` pass, 8 other targets fail because they need a database; the branch does not change their files or `src`.
- With a temporary migration `CREATE TABLE core.guard_probe (id bigint);` the test without a database failed with `Neue Tabellen ohne Registry-Zeile: ["core.guard_probe"]`.

After the spec comparison fixes, same wrapper: `dl-central-db` with `--include-ignored` 31 targets, 117 passed, 0 failed; `fresh_migrations_schema` with `--ignored` 8 passed; `cargo-slot clippy -p dl-central-db --all-targets --no-deps -- -D warnings` passes.

After the fix of gate round 2, `test-db-run dlcentral_test_p1a -- cargo-slot test -p <crate> --no-fail-fast -- --include-ignored` for every crate that touches a changed table, 0 failed and 0 ignored everywhere:

| Crate | Passed |
|---|---|
| `dl-ai` | 242 |
| `dl-ai-gateway` | 17 |
| `dl-moderation` | 133 |
| `dl-central-db` | 118 |
| `dl-community` | 388 |

The two tests that act on live systems are not part of these five crates. `dl-ai` ran on `eed6d5c4`, the others on `5caf92c4`; the commit between them changes only the query guard. No file outside the query guard, its lists and `dl-ai/src/usage.rs` needed a fix. `cargo-slot clippy -p dl-central-db -p dl-ai --all-targets --no-deps -- -D warnings` and `cargo fmt --check` for both crates pass.

A temporary print in the guard listed every literal naming a per-server table: 1216 of 2674 are test code. Each of the 1052 test literals that sit outside skipped files was compared with the source text outside the column-0 test modules; the only one without a longer production literal is the insert in `mark_dm_logged`, which has its own test gate.

The `dl-community` and `dl-moderation` numbers above, and the earlier `dl-community` runs, did not enable the `testing` feature of those crates, so their tests behind `cfg(all(test, feature = "testing"))` did not run. On `97daa10f` (main `4898d37b` merged), with `--features testing` added to the same command and the two live tests skipped by name:

| Crate | Passed | Failed |
|---|---|---|
| `dl-community` | 842 + 1 | 0 |
| `dl-moderation` | 144 | 0 |

`dl-central-db` enables its feature for its own tests, and `dl-ai` and `dl-ai-gateway` have no tests of their own behind it. `dl-central-db` ran with 0 failures on `09f7bb3d`; the later commits change only its query guard, which passes on `97daa10f`.
