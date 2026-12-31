# Server column for the clip studio tables (package P1d, block 6)

## Goal

Every table of `clip_studio` carries its server. The present clip studio behaves exactly as before, and every running program keeps working. Separate commits give coaching its own channel for claimed threads and let the per-server tag tables keep an empty time.

Commits read for the claims below: Deadlock-Bots `f7687abe1`, then everything up to `1def4485f`, Deadlock-Turniere `07c4596`, Website `9d6de1b`, Steam bot `6259769`, Twitch bot `70d1ad9fa`. Tests named without a file are in `rust/crates/dl-central-db/tests/fresh_migrations_schema/guild_clips.rs`.

## Boundaries

`dl-central-db`, the column lists of `dl-clip-studio/src/privacy.rs`, the test server constant in `dl-clip-studio/tests/contracts.rs` and `dl-bot/src/clip_studio/preview.rs`, `dl-guild-settings` for the coaching column. No change to a query of the clip studio, no deploy, no write to the live database.

Changed outside that list because it was necessary:

- `rust/bin/dl-guild-admin/src/test_home.rs`: `test-home` moves rows to another home server. Foreign keys that contain `guild_id` refuse this row by row, so the command makes these keys deferrable for its own transaction before the first server id changes, moves the rows, checks and restores the keys. Proof: `takes_a_filled_clip_studio_along`, which compares every constraint before and after, and `takes_the_features_of_the_home_server_along` for the one key to `core.guild_installs`.
- `rust/crates/dl-community/src/privacy.rs`, tests only: the guard no longer calls `clip_studio.person_requests.discord_id` handled. It accepts the column as open, by name, through `PERSONAL_COLUMNS_WITHOUT_WRITER` of `dl-clip-studio`.
- `core.guild_user_tags` and `core.guild_user_mod_tags`: `set_at` may be empty (own commit).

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
| a person column without export and erasure is reported as open and stays without a writer | `personal_columns_without_writer_have_none` in `dl-clip-studio/tests/person_columns.rs`, `spalten_ohne_schreiber_gelten_nicht_als_behandelt` in `dl-community/src/privacy.rs` |
| tags without a time are copied unchanged; the rollback demands the time only where no row lacks it | `tags_ohne_zeit_werden_unveraendert_kopiert`, `tagrueckweg_verlangt_die_zeit_nur_ohne_leere_zeilen` in `guild_tags.rs` |
| insert, erase and retention paths work against the new schema | all contract tests of `dl-clip-studio`, ignored ones included |

## Migrations

- `20261231120000`: `guild_config.coaching.thread_channel_id` (own commit).
- `20261231120100`: `guild_id bigint NOT NULL DEFAULT core.home_guild_id()` on ten tables; `language`, `rights_holder`, `rights_contact`, `monetisation_allowed` on `license_versions`, all nullable.
- `20261231120200`: seven per-server unique indexes beside the old ones.
- `20261231120300`: nine foreign keys that contain the server, beside the old ones. `publications` uses `ON DELETE SET NULL (project_id)`, so `guild_id` stays. Every new key has the same delete action as its old twin, checked against the live catalog.
- `20261231120400`: two insert triggers on `publication_items` for `clip_id` and `consent_id`. These two have no foreign key today, because the evidence outlives the clip and the consent.
- `20261231120500`: tables `twitch_state` and `person_requests`, their registry and privacy rows, privacy rows for the two licence contact columns.
- `20261231120600`: registry rows of the thirteen existing tables set to delete by `guild_id`, orders 10 to 130. The new tables have 140 and 150.
- `20261231120700`: drops `NOT NULL` from `set_at` in `core.guild_user_tags` and `core.guild_user_mod_tags` (own commit). The old tables allow an empty time and hold two such rows live, and values are copied, not invented. The default `now()` stays. Nothing relies on the value: both tables are empty live and no view or function names them. The only code that names them is the privacy export and erasure in `dl-community/src/privacy.rs`; it selects by `user_id` and exports whole rows, where an empty time is a null.

## Decisions

Own choices, not given by the task:

- No second index on `import_blocks`. Today's `ON CONFLICT (subject_tag, kind)` guards only the old index, and a race would raise a unique violation on the new one. It comes together with the new conflict target.
- The second index on `license_versions` is safe: the only insert outside tests is the seed in migration `20261209120000`. The foreign keys need it.
- `outbox` stays unique on `(kind, ref_id)`. `outbox.ref_id` and `audit.target` get no parent check, because they point to different tables depending on the kind.
- The old single-column keys stay. Dropping them belongs to the package that moves the writers.
- The four person columns `person_requests.discord_id`, `person_requests.twitch_ids`, `license_versions.rights_holder` and `license_versions.rights_contact` are neither exported nor erased today, and nothing writes them. They get no export or erase code now: a row of `person_requests` is itself the open deletion order and is cleared by its confirmation, and that step does not exist yet. The list `PERSONAL_COLUMNS_WITHOUT_WRITER` says so, and a source search fails with the first writer. SWEEP.md has the class.
- `coaching.discord_erasure_queue`, new on main with migration `20261231100000`, needs no migration here. It already has `guild_id bigint NOT NULL DEFAULT core.home_guild_id()` and a registry row (delete by `guild_id`, order 100). It gets no parent check, because it holds only Discord channel and message ids and no key of a parent row, like the other coaching tables without a parent key. It is the only table created on main since `f7687abe1`.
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
| `person_requests.discord_id`, `twitch_ids` | null and empty exactly when `confirmed_at` is set; a null element and an empty text are refused | none yet |
| `guild_config.coaching.thread_channel_id` | null = not set; `request_channel_id` keeps the channel of the request cards | `dl-guild-settings`; the bot keeps its constants |

## Rollback

`rollbacks/README.md` describes them. The rollbacks remove the indexes, keys and triggers of this package. Columns, the two new tables and the registry rows stay, because they may hold data and an older program ignores them. Rolling forward again needs a new migration.

## Deploy

- Run the migrations before a new `dl-guild-admin` or any program with the new `dl-guild-settings`: the coaching row is read with its new column.
- No service has to restart for the clip studio tables. No other repository names the schema, and no star query reads a table that gained a column. Search: `git grep -nPi '(SELECT|RETURNING|,)\s+(\w+\.)?\*|to_jsonb?\(|row_to_json\(|ROWTYPE' -- rust/crates/dl-clip-studio rust/bin/dl-bot/src/clip_studio rust/crates/dl-dashboard/src/clips.rs`. Its only query is `RETURNING *` on `settings` (`store/settings.rs:57`), a table without a new column. The star queries of `dl-community/src/privacy.rs` leave the schema to the export of `dl-clip-studio`, which names its columns. The live catalog has no view and no function that names the schema. The settings write and the consent insert were also run as prepared statements on a connection that stayed open across the migrations.
- `guild_config.coaching` is read with named columns only (`dl-guild-settings/src/features.rs`), so an older binary keeps working.
- Child rows take the server from the default. The server the bot is configured for must therefore equal `core.home_guild_id()`. Live, the one settings row does (checked read only).
- Each file gives up after waiting five seconds for a lock, without changes, and can be started again.
- The newest migration on main and live is `20261231100200`, so all numbers of this package are higher. `20261230173700` was renumbered by its owner and exists on no branch.

## Open for later packages

- The writers have to set `guild_id` themselves; then the `import_blocks` index and the new conflict targets follow, and the old keys go.
- Nothing writes `twitch_state` and `person_requests` yet. The package that does owes the export and the erasure of the person fields, has to clear them with the confirmation and validate the server. The same goes for the two licence contact columns.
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

On `416f82306` (main `1def4485f` merged, all migrations of this package), unless a line says otherwise. DB tests through `test-db-run` with `--include-ignored`.

- `cargo fmt --check` for `dl-central-db`, `dl-clip-studio`, `dl-community`, `dl-guild-admin`, `dl-guild-settings`, `dl-bot`: clean.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: exit 0.
- Red on main too: the same with `dl-community/testing` stops at `dl-community/src/coaching_requests.rs:5876` (`type_complexity`). Main `1def4485f` gives the same single error, and this branch does not change the file. With only that lint allowed, `dl-community`, `dl-central-db`, `dl-guild-admin` and `dl-clip-studio` exit 0.
- `dl-central-db` with `testing`: all targets green, among them 33 tests of `fresh_migrations_schema` and 3 of `guild_scope_queries`.
- `dl-guild-settings`, `dl-clip-studio`, `dl-guild-admin`, `dl-central-migrate`, `dl-dashboard`: 180 passed, 0 failed. `dl-community` with `testing`: 875 passed, 0 failed. `dl-bot`: 714 passed, 0 failed.
- `dl-bot` with `ccs-preview`, clip studio tests: 24 passed, 0 failed. These run the code that is new on main (disk waiting, reservations, abandoned files) against the new schema; the plain run leaves them out.
- All other crates of the workspace: 1963 passed, 1 failed. `six_live_questions_against_approved_snapshot` in `dl-knowledge` reads the live document snapshot, which the build machine does not have. It fails on main with the same message.
- Counter-check of the privacy guards: with a planted `INSERT` into `person_requests` the source search fails and names the file; with `discord_id` taken off the list the guard in `dl-community` fails and names the column. Both were taken back.
- `guild_scope_baseline.txt`: the entry of `scrimglue.rs` was outdated on main and is regenerated here. The file also has three queries of `dl-clip-studio/src/store/settings.rs`, because `license_versions` now counts as a server table. The package that moves the clip studio queries has to clear them.
- `check_names.py` in this folder: 22 names, 0 hits.
- Main then moved by one tier list commit (`2f6da2abd`, no migration). After merging it: `dl-central-db`, `dl-dashboard`, `dl-tierlist`, `dl-webcore`, `dl-clip-studio` 320 passed, 0 failed, and workspace clippy exit 0.
- After the review of `bbd4a5906` (three findings, all confirmed and fixed, SWEEP.md 5 to 7) and the merge of main `71c229e5e`: `dl-central-db` with `testing` 145 passed, `dl-guild-admin`, `dl-clip-studio`, `dl-tierlist`, `dl-dashboard`, `dl-guild-settings` 189 passed, the privacy tests of `dl-community` 136 passed, 0 failed, workspace clippy exit 0. Migration `20261231120500` was changed in place; the newest one live is `20261231100200`.
