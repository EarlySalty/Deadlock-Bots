# Server column for the clip studio tables (package P1d, block 6)

## Goal

Every table of `clip_studio` carries its server. The present clip studio behaves exactly as before, and every running program keeps working. A second, separate commit gives coaching its own channel for claimed threads.

Commits read for the claims below: Deadlock-Bots `f7687abe1`, Deadlock-Turniere `07c4596`, Website `9d6de1b`, Steam bot `6259769`, Twitch bot `70d1ad9fa`. Tests named without a file are in `rust/crates/dl-central-db/tests/fresh_migrations_schema/guild_clips.rs`.

## Boundaries

`dl-central-db`, the column lists of `dl-clip-studio/src/privacy.rs`, the test server constant in `dl-clip-studio/tests/contracts.rs` and `dl-bot/src/clip_studio/preview.rs`, `dl-guild-settings` for the coaching column. No change to a query of the clip studio, no deploy, no write to the live database.

Changed outside that list because it was necessary:

- `rust/bin/dl-guild-admin/src/test_home.rs`: `test-home` moves rows to another home server. Foreign keys that contain `guild_id` refuse this row by row, so the command makes these keys deferrable for its own transaction, moves the rows, checks and restores the keys. Proof: `takes_a_filled_clip_studio_along`, which compares every constraint before and after.
- `rust/crates/dl-community/src/privacy.rs`: one line in the test list of columns that another package erases (`clip_studio.person_requests.discord_id`).

## Acceptance

| Condition | Test |
|---|---|
| every table has the column, registry rows and purge order are as planned | `jede_cliptabelle_traegt_den_server_und_eine_loeschstufe` |
| existing rows get the home server without a rewrite; prepared statements on open connections keep working | `cliptabellen_behalten_bestandszeilen_und_offene_verbindungen` |
| rollbacks run twice; the catalog afterwards equals the one before, except for what is named under Rollback; the new tables match a written list | `cliprueckweg_laesst_nur_spalten_tabellen_und_registerzeilen_stehen` |
| a child row of another server is refused, one test case per new key | `clipkind_eines_anderen_servers_wird_abgelehnt` |
| a deleted project leaves its publications with their server and an empty project | `geloeschtes_projekt_laesst_die_veroeffentlichung_mit_server_stehen` |
| the clean-up in the retention code does the same through its real path | `cleanup_keeps_the_server_of_a_publication_without_a_project_contract` in `dl-clip-studio/tests/contracts.rs` |
| two sessions with today's statements never collide on a second index | `neue_clipindizes_aendern_heutige_schreibwege_nicht` |
| the index that was left out would break today's statement | `zweiter_index_auf_importsperren_wuerde_den_heutigen_schreibweg_brechen` |
| a person request keeps the person until it is confirmed | `personenanfragen_halten_die_person_bis_zur_bestaetigung` |
| insert, erase and retention paths work against the new schema | all contract tests of `dl-clip-studio`, ignored ones included |

## Migrations

- `20261231120000`: `guild_config.coaching.thread_channel_id` (own commit).
- `20261231120100`: `guild_id bigint NOT NULL DEFAULT core.home_guild_id()` on ten tables; `language`, `rights_holder`, `rights_contact`, `monetisation_allowed` on `license_versions`, all nullable.
- `20261231120200`: seven per-server unique indexes beside the old ones.
- `20261231120300`: nine foreign keys that contain the server, beside the old ones. `publications` uses `ON DELETE SET NULL (project_id)`, so `guild_id` stays. Every new key has the same delete action as its old twin, checked against the live catalog.
- `20261231120400`: two insert triggers on `publication_items` for `clip_id` and `consent_id`. These two have no foreign key today, because the evidence outlives the clip and the consent.
- `20261231120500`: tables `twitch_state` and `person_requests`, their registry and privacy rows, privacy rows for the two licence contact columns.
- `20261231120600`: registry rows of the thirteen existing tables set to delete by `guild_id`, orders 10 to 130. The new tables have 140 and 150.

## Decisions

Own choices, not given by the task:

- No second index on `import_blocks`. Today's `ON CONFLICT (subject_tag, kind)` guards only the old index, and a race would raise a unique violation on the new one. It comes together with the new conflict target.
- The second index on `license_versions` is safe: the only insert outside tests is the seed in migration `20261209120000`. The foreign keys need it.
- `outbox` stays unique on `(kind, ref_id)`. `outbox.ref_id` and `audit.target` get no parent check, because they point to different tables depending on the kind.
- The old single-column keys stay. Dropping them belongs to the package that moves the writers.
- `rights_holder` and `rights_contact` are registered as free text with manual review, because a server may enter the name of a person and the text is evidence of a grant. `channel_name` is a public channel name of a server, treated like `community_points.twitch_streamer_daily.streamer_login`.

## Edge values

| Column | Cases | Reader |
|---|---|---|
| `guild_id` on the ten tables | null refused; left out = home server; old rows = home server; zero or negative not refused | parent keys, purge by registry |
| the four new `license_versions` columns | null = version from before this package; empty text refused | none yet |
| `publications.project_id` | null after the project is deleted | retention code of the clip studio |
| `twitch_state.presence` | `present`, `missing`, `unknown` (default) | none yet |
| `twitch_state.youtube_state` | `connected`, `reconnect`, `not_connected`, `unknown` (default) | none yet |
| `twitch_state.channel_name`, `checked_at` | null = never checked; empty name refused | none yet |
| `person_requests.scope`, `guild_id` | `guild` needs a server, `all` must not have one | purge deletes only rows with a server |
| `person_requests.discord_id`, `twitch_ids` | null and empty exactly when `confirmed_at` is set; a null element is refused | none yet |
| `guild_config.coaching.thread_channel_id` | null = not set; `request_channel_id` keeps the channel of the request cards | `dl-guild-settings`; the bot keeps its constants |

## Rollback

`rollbacks/README.md` describes them. The rollbacks remove the indexes, keys and triggers of this package. Columns, the two new tables and the registry rows stay, because they may hold data and an older program ignores them. Rolling forward again needs a new migration.

## Deploy

- Run the migrations before a new `dl-guild-admin` or any program with the new `dl-guild-settings`: the coaching row is read with its new column.
- No service has to restart for the clip studio tables. No other repository names the schema, and no star query reads a table that gained a column. Search: `git grep -nPi '(SELECT|RETURNING|,)\s+(\w+\.)?\*|to_jsonb?\(|row_to_json\(|ROWTYPE' -- rust/crates/dl-clip-studio rust/bin/dl-bot/src/clip_studio rust/crates/dl-dashboard/src/clips.rs`. Its only query is `RETURNING *` on `settings` (`store/settings.rs:57`), a table without a new column. The star queries of `dl-community/src/privacy.rs` leave the schema to the export of `dl-clip-studio`, which names its columns. The live catalog has no view and no function that names the schema. The settings write and the consent insert were also run as prepared statements on a connection that stayed open across the migrations.
- `guild_config.coaching` is read with named columns only (`dl-guild-settings/src/features.rs`), so an older binary keeps working.
- Child rows take the server from the default. The server the bot is configured for must therefore equal `core.home_guild_id()`. Live, the one settings row does (checked read only).
- Each file gives up after waiting five seconds for a lock, without changes, and can be started again.
- Other branches hold unmerged migrations with lower numbers (`20261231100000`, `20261231100100`, `20261230173700`). The integrator has to settle the order before the live run.

## Open for later packages

- The writers have to set `guild_id` themselves; then the `import_blocks` index and the new conflict targets follow, and the old keys go.
- Nothing writes `twitch_state` and `person_requests` yet. The package that does must erase and confirm the person fields, and validate the server.
- A purge of one server deletes its unconfirmed `person_requests` at step 140. If those must survive a removal, that package has to change the order or the scope.
- `clip_studio.publications_video_idx` is unchanged and spans all servers.

## Measured

`measure.rs` in this folder: copy it to `tests/fresh_migrations_schema/`, add `#[path = "fresh_migrations_schema/measure.rs"] mod measure;` to `tests/fresh_migrations_schema.rs` and run it with `test-db-run`, `--include-ignored --nocapture`.

Throwaway database with 100,000 rows each in clips, project items, publication items, ballots and outbox, 200,000 audit rows, 20,000 consents, 5,000 projects and publications, one run:

| Migration | Time | Table locks held until commit |
|---|---|---|
| `120100` columns | 20 ms | 10 access exclusive |
| `120200` indexes | 366 ms | 5 share |
| `120300` foreign keys | 316 ms | 9 share row exclusive |
| `120400` triggers | 3 ms | 1 share row exclusive |
| `120500` new tables | 16 ms | 2 access exclusive, both new |
| `120600` registry | 5 ms | none on these tables |

20,000 publication items took 0.67 to 0.93 s before and 9.06 to 9.46 s after, about 0.42 ms more per row. One video has few items, so this does not matter in use; a bulk import would notice it.

## Checks

All on the final tree, unless a line says otherwise.

- `cargo fmt --check` for the six touched crates: clean.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: exit 0. The same for `dl-central-db` and `dl-guild-admin` with `dl-central-db/testing`: exit 0.
- Known red, not caused here: clippy with `dl-community/testing` and all targets stops at `dl-community/src/coaching_requests.rs:5873` (`type_complexity`); the file is the same as on main.
- DB tests through `test-db-run`, `--include-ignored`: `dl-central-db`, `dl-guild-settings`, `dl-guild-admin`, `dl-clip-studio` 211 passed, 0 failed. `dl-community`, `dl-bot`, `dl-dashboard`, `dl-central-migrate` 1683 passed, 0 failed.
- The remaining programs and crates that depend on `dl-central-db`: 1638 passed, 1 failed. The failure is `six_live_questions_against_approved_snapshot` in `dl-knowledge`, an ignored test that reads the live document snapshot, which does not exist on the build machine; it does not use the database.
- An earlier run had five red targets. Three were real and are fixed (baseline, privacy guard, order of steps in the new contract test). `dl_central_migrate_builds_contract_schema_and_is_idempotent` failed because the copied files had old timestamps and the build kept its previous migration list. `laufender_schreibzugriff_serialisiert_runtime_umschaltung` ran into its two second limit, probably because of load; its code is unchanged. Both are green in the final run.
- `check_names.py` in this folder searches every new index, key, trigger and table name in all other migrations: 22 names, 0 hits.
- `guild_scope_baseline.txt` gained three queries of `dl-clip-studio/src/store/settings.rs`, because `license_versions` now counts as a server table. The package that moves the clip studio queries has to clear them.
