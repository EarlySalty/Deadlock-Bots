# Per-server person tables and rest of the additive schema (package P1b)

## Goal

Additive tables and columns that later packages need. Behaviour on the home server stays unchanged, and every running program keeps working.

## Boundaries

`rust/crates/dl-central-db/**`, `rust/crates/dl-community/src/privacy.rs`, `rust/crates/dl-clip-studio/src/privacy.rs` (column lists only). No writers or readers, no data copy, no deploy, no migration on the live database.

## Acceptance

All migrations run on an empty database and on the previous schema with rows in every changed table, every rollback script runs twice and the next migrator run applies nothing, every base table has a registry row.

## Block 1

- `20261230173000`: 23 per-server person tables.
- `20261230173100`: nullable `guild_id` on nine row-id tables, `guild_config.activity_stats.recording_started_at`, `patchnotes.guild_settings.enabled_at` with its trigger.
- `20261230173200`: `guild_config.panel`, `core.guild_job_runs`, `guild_config.home_compare_runs`, `guild_config.home_compare_items`, `guild_config.owner_change_log`.
- `20261230173300`: one owner label per table, purge rules for the tables that now carry a server column.
- `guild_get_kv`, `guild_set_kv`, `guild_delete_kv` with key `g:<guild_id>:<key>`.
- Privacy export and erasure cover the new person columns.
- Left over from the P1a review: owner labels, rows kept although the table has a server column, the upgrade test, and the restriction rule for columns such as `origin_guild_id`.

## Edge values

No program writes any new column yet, so each rule below is what the later writer and reader have to follow.

| Column | Empty, null, zero | Reader |
|---|---|---|
| `guild_id` on new per-server tables | not null, zero and negative rejected | purge by registry, privacy by person |
| `guild_id` on the nine row-id tables | null = written without a server, today always the home server | a purge of another server never matches null |
| `recording_started_at` | null = unknown | none yet |
| `enabled_at` | null = unknown (rows enabled before the migration); insert with `enabled = false` stays null; switching off keeps the old time | none yet |
| `panel.message_id` | null = not posted yet | none yet |
| `guild_job_runs.last_run_on` | not null; no row = never ran | none yet |
| `home_compare_items.legacy_value`, `stored_value` | null = value absent on that side | none yet |
| `owner_change_log.guild_id` | null = global setting or purged server | none yet |
| `owner_change_log.old_value`, `new_value` | null = setting unset | none yet |
| `owner_change_log.actor_id` | null = erased person | privacy export and erasure |
| `guild_user_mod_tags.set_by` | null = erased person | privacy export and erasure |

## `SELECT *` on changed tables

Probe on one open connection (throwaway database, not committed): a prepared `SELECT *` fails after `ADD COLUMN` with `cached plan must not change result type`, three times in a row; a prepared column list keeps working; a new connection sees both columns.

Search for `SELECT *`, `RETURNING *`, `to_jsonb` and `row_to_json` on the eleven changed tables in this repository, Deadlock-Turniere, Website, the Steam bot, the Twitch bot, the patchnotes bot, Deadlock-Brain, server-dashboard and uplink: no `SELECT *` and no `RETURNING *` on them. The privacy export builds JSON from whole rows, so the new columns appear in the export; its result type does not change. The two format-built `SELECT *` statements in `dl-community/src/privacy.rs` are wrapped in `row_to_json(...)::text`, so their result type stays `text`.

No service has to restart because of these columns.

## Own decisions

- `core.guild_user_mod_tags.set_by` is nullable, unlike the old column, so erasure can clear it.
- Steam ids in the privacy registry use `user_id`; `domain_id` requires a database constraint on the column.
- `core.ai_price_table`, `core.foreign_brain_budget` and `moderation.guild_scam_hash_exceptions` name `dl-bot`, the running service.

## Checks on block 1

- `cargo fmt --check` for `dl-central-db` and `dl-community`: clean.
- `cargo-slot clippy --workspace --all-targets -- -D warnings`: exit 0.
- DB tests through `test-db-run`, `--include-ignored`: `dl-central-db` green after fixing the four findings of the first run, `dl-community` 842 passed, `dl-moderation` 145 passed, `dl-activity` 145 passed, `dl-voice` 527 passed (`testing` features). `dl-activity` and `dl-voice` ran with `--test-threads=4`; with full parallelism the throwaway server ran out of lock slots while migrating.
- The upgrade test from the previous schema with rows and the rollback-twice test are part of `dl-central-db`.

## Fix-up before the merge of block 1

- The main branch gained a settings store that expects a field for every table column. `guild_config.activity_stats.recording_started_at` is set by the program, not by a settings form, so the store test exempts exactly that pair and asserts that a normal save leaves a set value unchanged. Switching the feature from off to on must set it in a later package.
- The privacy export of per-server mod tags blanks the other member's id and reason when the requester only set the tag.
- Two samples cover the guard rule for columns such as `origin_guild_id`.
- The migration versions moved to `20261230173000` to `20261230173300`, above the newest version on the main branch.
- DB tests on the merged and renumbered state (`dl-central-db`, `dl-guild-settings`, `dl-guild-admin`, `dl-community` with `testing`): 41 targets, 999 passed, 0 failed. Two tests that need the live system were skipped by name.
- `cargo-slot clippy --workspace --all-targets -- -D warnings` on that state: exit 0 on the GCP builder (rustc 1.100.0, clippy 0.1.100).
- Red runs before the last merge of the main branch: the same workspace command on the ionos builder (rustc 1.99.0, clippy 0.1.99) fails in `dl-changelog` and `dl-broker`; clippy on the touched crates with `dl-community/testing` on the GCP builder fails only in `dl-community/src/coaching_requests.rs:5865`. This branch changes none of those files.
- One run of one migration test failed with a full disk on a build host; the rerun was green.

## Left open from the review of block 1

- The registry reason of `bot.kv_store` still says that per-server keys come later, although the helpers exist.
- Erasure does not know keys of the form `g:<guild_id>:<user_id>`. The first writer of such a key has to add that.
- Not every new table has its own export and erasure test; lane bans and mod tags have one.

## Unproven

- No program uses the new tables or columns yet; writers and readers come in a later package.
- Nothing ran against the live database.

## Block 2: opt-out

- `20261230173400`: trigger `dm_optout_sync` on `activity.guild_retention_tracking`, `bot.guild_concierge_profiles` and `steam.guild_nudge_state`, one partial index each, `core.dm_optout_active_source` extended by the three tables.
- `core.dm_optout_row_user` is unchanged: its fallback branch already reads `user_id`. The test shows that an opt-out in each of the three tables reaches `core.dm_optout`.

| Value | Cases | Reader |
|---|---|---|
| `opted_out`, `opt_out` | false = no entry; true = entry; row deleted = entry stays | direct message block |
| `core.dm_optout.source` | three new table names, 33 characters at most (limit 64) | SQL functions compare only with `dm_optout_button`; Rust reads `user_id`; no reader found in Website or Turniere |

For the package that moves the writers: the old tables keep `opted_out = true` afterwards, so lifting a block has to clear both sides.

## Block 3: second unique indexes

- `20261230173500`: per-server unique index on `voice.lfg_posts` and on `bot.concierge_pate_requests`.
- **Left out:** the one on `bot.concierge_patenschaften`. With both indexes, two sessions running today's `ON CONFLICT (user_id) WHERE released_at IS NULL DO NOTHING` at once raise a unique violation on the new index. It has to come together with the new conflict target.
- The test `alte_schreibwege_treffen_den_zweiten_index_nicht` forces that window with a slow index and two sessions. The two kept indexes leave today's statements as they are: a plain insert still fails on the old index name.

## Block 4: member sessions

- `20261230173600`: `portal.member_sessions` with the token hash, the person and three times. A person table, deleted on erasure and part of the export like `portal.sessions`.
- There is no column for a request forgery token. The package that writes sessions derives it from the cookie token or adds a column.

| Value | Cases |
|---|---|
| `session_hash` | 32 bytes, anything else refused |
| `user_id` | not null, zero and negative refused |
| `expires_at` | not null |

## Review of blocks 2 to 4, round 1

Two findings, one cause: the opt-out index for `steam.guild_nudge_state` reused a name that block 1 had given to another index, so it was skipped and the rollback dropped the older one.

Sweep: every index name of `20261230173400` to `20261230173600` searched over all migrations; one reused name before the fix, none after. Table names created by this branch: none reused. The new indexes now fail loudly on a taken name, and the rollback test compares the index catalog.

## Checks on blocks 2 to 4

- `cargo fmt --all -- --check`: clean.
- `cargo-slot clippy -p dl-central-db -p dl-community --features dl-community/testing --all-targets`: only finding `dl-community/src/coaching_requests.rs:5844`, a file these blocks did not change. Not rerun after the later merges of the main branch.
- DB tests through `test-db-run`: `dl-central-db` and `dl-community` with `testing`, 36 targets, 991 passed, 0 failed, before the last merge of the main branch. After that merge: the privacy tests (131) and the schema tests (14). `dl-voice` with `testing` on the merged head: 585 passed, 0 failed.
- Merge review: round 1 found the reused index name, round 2 passed.

## Unproven and open for blocks 2 to 4

- Nothing ran against the live database.
- The old index on open LFG posts gives the error name only because it is checked before the new one.
- The mentoring assertion in the two-session test runs without a second index; the failing run that led to leaving it out is described above and not kept as a test.
- `core.dm_optout_active_source` changed. Nothing in this repository computes the suppression contract digest from the database; if the live contract is marked ready, whoever attested it should know.
- The search for readers of `core.dm_optout.source` covered this repository, Website and Turniere, not the other bots.

