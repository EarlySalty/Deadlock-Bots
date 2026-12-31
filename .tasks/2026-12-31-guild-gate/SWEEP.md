# Review findings, class sweep

## 1. A person id stored without the privacy check

Pattern: a write of a person id into a column that `core.privacy_field_registry` marks `redact_on_user_delete`, without `lock_user_privacy_and_is_opted_out` in the same transaction. Search: registry rows of `core.guild_installs`, `core.guild_settings` and `guild_config.*` against their INSERT and UPDATE statements.

Fix: `dl-guild-settings/src/person.rs` (`storable`), taken as the first statement of the transaction. The erasure holds its locks in the order person, then rows, so no write here takes a row first.

| Column | Writer | State |
|---|---|---|
| `core.guild_installs.owner_id` | `installs.rs` `arrive` (insert and update) | fixed; a hidden new owner also clears an older value |
| `core.guild_installs.installed_by` | `installs.rs` `arrive` (insert, restore, update) | fixed |
| `core.guild_installs.deletion_requested_by` | `installs.rs` `request_deletion` | fixed; the request itself still counts |
| `core.guild_settings.updated_by` | `installs.rs` `setup_complete`, `basics.rs` `update` | fixed |
| `guild_config.feature.updated_by` | `store.rs` `write` | fixed |
| `guild_config.change_log.actor_id` | `change_log.rs` `record`, fed by `store.rs` and `basics.rs` | fixed through the editor |
| `guild_config.multi_server.updated_by` | `multi_server.rs` `update` | fixed |
| `guild_config.owner_change_log.actor_id` | `multi_server.rs` `record` | fixed through `update` |

Accepted anew: a hidden person still installs, sets up, edits and asks for deletion; only the reference is NULL. Edges tested: erased, opted out only, visible, no id, erasure followed by the next arrival, return after removal, ownership passing to a hidden person.

Other registry columns outside these tables (usage, portal, person copies) have their writers elsewhere and are not part of this package.

## 2. A switch without a notice answered from the snapshot

Pattern: a table read by `gate_state::load` whose writers send no `guild_settings_changed`.

| Table | Writers | State |
|---|---|---|
| `core.guild_installs`, `core.guild_settings`, `guild_config.feature` | `dl-guild-settings`, all send a notice | fine |
| `guild_config.multi_server` | `multi_server::update` sends; a manual SQL change is seen by the 60 second load | fine |
| `clip_studio.settings` | `dl-clip-studio`, `dl-dashboard`, no notice | answer is `provisional`, `check_current` reads again |
| `patchnotes.guild_settings` | patch notes bot, privacy cleanup, no notice | same |

The settings cache does not keep these two switches as fresh either; `SettingsCache::settings` refuses the two keys.

Refused anew: `check_current` answers `StoreUnavailable` when the read fails, takes too long or the home check fails, and never falls back to the snapshot. Accepted as before: `check` and `guilds_with` still answer from the snapshot, now marked. A server that switched one of the two on is missing from the snapshot for up to 60 seconds. Edges tested: off without a notice, on again, sender changed, unknown server, `HomeOnly`, another home, lost database for home and for another server.

## 3. A removal changing a setting it cannot give back

Pattern: an UPDATE made by `observe_removed` without a counterpart in `arrive`.

| Statement | Kind | State |
|---|---|---|
| `core.guild_installs` status, removal times | state | restored by `arrive` from `previous_status` |
| `core.guild_installs.unavailable_since` cleared | state | correct on return, the server is present |
| `patchnotes.guild_settings.enabled = FALSE` | setting | removed; the gate's `Removed` stops the feature |
| `bot.action_outbox` pending to suppressed | job | stays closed, not sent later |

Accepted anew: the patch notes row stays `enabled` while the server is removed, so any reader that does not ask the gate sees it as on. No master bot sender exists yet; `store::switch` has no caller outside tests. Edges tested: on, removed, returned, on for tickets and patch notes, denied by `check`, `check_current` and `guilds_with` while removed.
