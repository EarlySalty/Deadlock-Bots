# Settings store, part A

Branch `feat/multi-server-settings-store`. Nothing in production reads the store yet.

## Public surface (crate `dl-guild-settings`)

- `store`: `load(pool, guild_id, feature)`, `effective(stored)`, `update(pool, guild_id, feature, expected_revision, Patch, Editor)`, `switch(pool, guild_id, feature)`
- `basics`: `load`, `update`, `Basics::effective_time_zone`
- `installs::InstallService`: `load`, `observe_present`, `complete_oauth`, `setup_complete`, `request_deletion`, `set_owner_paused`, `set_owner_stopped`, `mark_unavailable`, `clear_unavailable`, `observe_removed`
- `multi_server`: `row`, `current`, `update`, `MultiServer::allows`
- `cache::SettingsCache`: `new`, `spawn_listener`, `is_listening`, `settings`, `switch`, `install`, `multi_server`, `last_read_settings`, `last_read_switch`
- `rows`: `BEGINNER_LANE_KIND`, `DUO_LANE_KIND`
- Errors: `StoreError::{Conflict, Invalid, NotFound, HomeProtected, Database}`

## NOTIFY

Channel `guild_settings_changed`, JSON payload:

| Writer | Payload | Cache drops |
|---|---|---|
| `store::update` | `{"guild_id":N,"feature":"key","revision":R}` | settings and switch of that feature |
| `basics::update`, every `InstallService` call | `{"guild_id":N}` | everything of that server |
| `multi_server::update` | `{}` | everything |

An unreadable payload drops everything. A lost listener connection drops everything.

`clip_studio` and `patch_notes` switches are never cached, because their writers send no notification.

## For the gate (P4)

- The cache returns a database error when a value is not cached and cannot be read. `last_read_*` gives the last value this process read, for the home fallback.
- `multi_server` returns off when the row is missing, unreadable or holds an unknown entry.
- `setup_complete` on a `removed` or `deleting` server activates nothing and returns the row; the portal has to check its `status`.
- `basics::update` answers `NotFound` without an install row or while the server is `deleting`.

## For the gate and the purge (P4, P19)

- A `removed` server is restored whenever the bot sees it again, also after the 720 hours. `deleting` is never restored.
- After a finished purge nothing sends a new join event. The periodic membership check has to call `observe_present` for present servers without a row.

## Choices made in this package

| Choice | Value |
|---|---|
| Lane kinds in `voice_staging` | `beginner` and `duo` belong to their features, every other kind to `voice_lanes` |
| `installed_by` on a restore | set to the caller's user, empty when the join restores |
| `setup_complete` | also sets `core.guild_settings.setup_completed_at` |
| `language_confirmed_at` | set only when the caller passes `confirm_language` |
| Change log | every text is stored as length and SHA-256, except `language`, `time_zone`, `purpose` |
| `update` on a missing feature row | `NotFound`, no row is created |
| `effective` defaults | timeout 1440 min, brain limit 500, empty lane grace 300 s, activity `min_users` 2 |

## Columns written, edge values and readers

| Column | Empty, null, zero, unknown, missing | Reader |
|---|---|---|
| typed id columns | null = product default; 0 or negative rejected by the table check | `store::load` |
| typed array columns | null and empty stay two states; null or 0 elements rejected | `store::load` |
| typed integer columns | null = default; out of range rejected | `store::load`, `effective` |
| typed text columns | null = default; empty text stored as given; NUL rejected | `store::load` |
| row tables | no rows = none set; unknown purpose or language rejected | `store::load` |
| `guild_config.feature.enabled`, `revision` | missing row = not configured, never on | `load`, `switch`, cache |
| `guild_config.change_log` | `feature` null for server basics; `actor_id` null without a person | none yet |
| `core.guild_settings` | missing row = `None`; unknown time zone rejected | `basics::load` |
| `core.guild_installs` status fields | missing row = not installed | `InstallService::load`, cache |
| `guild_config.multi_server` | missing, unreadable, unknown entry = off | `multi_server::current`, cache |

## Left open

- Owner changes of `multi_server` are only logged: `guild_config.owner_change_log` is not on `main`. Part B.
- `activity_stats.recording_started_at` is not on `main`, so the store does not set it. Part B.
- No call writes `name`, `member_count` or `locale` of an install.
- No length limit for community name, invite link or texts in the store.

## Proof

DB command for every test below: `test-db-run dlcentral_test_gsstore -- cargo-slot test --no-fail-fast -p dl-guild-settings -p dl-guild-admin -p dl-central-db` (exit 0; 38 result lines, all ok).

| Claim | Test |
|---|---|
| Same revision: second writer gets `Conflict`, first value and first log entry stay | `tests/store.rs::second_writer_with_the_same_revision_loses_and_changes_nothing` |
| Texts are logged as length and SHA-256 | `tests/store.rs::texts_are_logged_as_length_and_hash_only` |
| NULL and empty list stay two states | `tests/store.rs::every_table_column_has_a_field_and_every_list_keeps_null_apart_from_empty`, `basics_keep_null_apart_from_empty_and_validate_the_time_zone` |
| Ids above the float range survive | `tests/store.rs::ids_above_the_float_range_survive_every_json_path` |
| Change reaches a second process via NOTIFY and after a lost listener | `tests/cache.rs::a_change_reaches_a_second_process_through_notify_and_after_a_lost_listener` |
| `multi_server` missing or unreadable = off | `tests/cache.rs::multi_server_reads_as_off_when_missing_or_unreadable` |
| Install calls in both orders, default rows once, removal, outage, home | `tests/installs.rs` |
| Return after the period restores, a running deletion is never undone | `tests/installs.rs::a_return_after_the_period_restores_as_long_as_no_deletion_started`, `a_running_deletion_is_never_undone_and_a_fresh_start_follows_it` |
| `test-home` moves home on a fresh database, refuses the live one and one with other servers | `bin/dl-guild-admin/src/test_home.rs` tests |
| Old `bot.toml` loads, new fields covered | `dl-core` `a_file_without_server_fields_keeps_the_start_values`, `cargo-slot test -p dl-core` (exit 0) |
| Port 8774 free | `ss -ltn` on v50671 shows no listener on 8774 |

`test-home` builds table names with `format!` on purpose: it walks every table with a `guild_id` column, so a fixed list would miss new ones.

## Compared with the user's words

- Settings per server, channels selectable: the store holds them; dashboard and drop-downs are other packages.
- Brain switch off at the start, AI switch on at the start: a new install gets its rows from `FeatureKey::enabled_after_setup`, which is on for `moderation` and `moderation_ai` only; the gate that applies the switches is P4.
- Keep 30 days, then delete: removal sets the date; the deletion itself is P19. Own choice confirmed by the orchestrator: a `removed` server is restored as long as no deletion has started.
- Patchnotes bot stays as it is: only its switch is read, nothing of it is written.
