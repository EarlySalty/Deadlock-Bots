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

## Choices made in this package

| Choice | Value |
|---|---|
| Lane kinds in `voice_staging` | `beginner` and `duo` belong to their features, every other kind to `voice_lanes` |
| Return after the 720 hours while still `removed` | not restored, the row stays for the purge |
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
