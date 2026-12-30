# Base tables for several servers (package P1a)

## Goal

Additive tables and columns that later packages need. Behaviour on the home server stays unchanged.

## Boundaries

Only `rust/crates/dl-central-db/**` and `rust/crates/dl-community/src/privacy.rs`. No deploy, no migration on the live database.

## Acceptance

All migrations run on an empty database, every rollback script runs twice and the next migrator run applies nothing, every base table has a registry row.

## Built

- Migrations `20261230100000` to `20261230100500` and `20261230100900` in `rust/crates/dl-central-db/migrations`, each with `SET LOCAL lock_timeout`.
- One rollback script per migration in `rust/crates/dl-central-db/rollbacks`.
- Tests `guild_table_registry.rs`, `guild_scope_queries.rs` (with exceptions and baseline) and `guild_scope_rollbacks.rs`.
- Privacy entries for new tables that hold a person.

## Counts

| Number | Command (in `rust/crates/dl-central-db`) |
|---|---|
| 505 registry rows | `grep -cE "^\s+\('[a-z_]+', '[a-z_0-9]+'" migrations/20261230100900_guild_table_registry.sql` |
| 985 baseline lines, 192 exception lines | `wc -l tests/guild_scope_baseline.txt tests/guild_scope_exceptions.txt` |
| 44 feature keys | `sed -n 8,60p migrations/20261230100100_guild_config.sql \| grep -c "^            '"` |

## Not in this package

Person tables (spec 3.3), coaching, scrim and tournament tables (3.5), clip studio tables, member sessions and the remaining tables that later packages bring.

## Deviations

- The patchnotes sender lock is seeded from every existing settings row instead of from literal server ids, because ids of other servers must not be committed.
- The live PostgreSQL version (16.14) and the `public.llm_usage` size were read with `psql -d deadlock -Atw`, read-only; no dedicated helper exists for this.
- Default rows for the feature switches are not seeded here.

## For the deploy

- `20261230100300` adds two CHECKs and a non-concurrent index on `public.llm_usage` (96696 rows, 32 MB on 2026-12-30). The Twitch and patchnotes bots write to that table and wait for the lock during the migration.
- After the migrations, a query on a per-server table without `guild_id` turns `guild_scope_queries` red. Fix the query, or add the line the test prints to `tests/guild_scope_baseline.txt` with the package that owns it.

## Not proven

- The running binaries (Discord bot, patchnotes bot, Twitch bot) were not started against the new schema. Their statements on changed tables were read: explicit column lists.

## New and changed columns, edge values and readers

Only the privacy export and erasure reads the new tables today (`grep -rlE "guild_config\.|core\.guild_|portal\." rust/crates rust/bin`). All person columns listed there are nullable, so erasure can clear them.

| Column | NULL or missing | Reader today |
|---|---|---|
| `patchnotes.guild_settings.sender` | default `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `patchnotes.guild_settings.revision` | default 0, trigger counts updates | none |
| `patchnotes.guild_dispatch.sender` | trigger copies the setting, fallback `patchnotes_bot` | patchnotes bot uses explicit column lists |
| `public.llm_usage.guild_id`, `origin` | NULL means not attributed | view `core.foreign_ai_usage` only counts `*_guild_` purposes; a writer must set both |
| `public.llm_usage.cache_read_tokens`, `cache_write_tokens` | NULL counts as 0 in the view | writer contract: `tokens_in` includes cache tokens |
| `moderation.scam_image_hashes.case_id` | now nullable, no writer stores NULL | `load_active_scam_image_hashes` (`dl-moderation/src/store.rs`) drops rows with NULL; must change before anything writes NULL |
| `moderation.scam_image_hashes.origin_guild_id`, `disputed_at` | NULL means unknown or not disputed | none |
| `moderation.ai_moderation_cases` new columns | NULL on old and home rows | `dl-moderation` selects explicit columns |

## Open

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
