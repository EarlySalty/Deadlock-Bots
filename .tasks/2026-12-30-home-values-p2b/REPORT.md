# Home values, part B

Branch `feat/multi-server-home-values`. Nothing in the running bot calls seed or comparison yet.

## Public surface (crate `dl-guild-settings`)

- `home_catalog`: `Catalog::load`, `settings`, `code_settings`, `Class`, `Legacy`
- `home_legacy`: `LegacySource`, `NoConstants`, `OldWay::new(pool, &BotConfig, &dyn LegacySource)`, `home_guild_id`
- `home_seed`: `seed(catalog, old, refresh_unedited) -> SeedReport{changed, unresolved}`
- `home_compare`: `compare(catalog, old, build_commit) -> CompareReport`
- Command: `dl-guild-admin home-settings seed [--refresh-unedited]`, `home-settings compare --build-commit SHA`
- NOTIFY: unchanged from part A. The seed writes through `store` and `basics`, so their payloads apply.

## Open: the constants file in `rust/bin/dl-bot` (locked until P3 is merged)

- It implements `LegacySource::value(setting)` and must answer every name of `Catalog::code_settings()`.
- `Some(value)` in the shape of the stored field, `Some(Null)` when home has none, `None` when unresolved.
- Where `legacy_source` in `home_catalog.tsv` reads `code:<file>#<item>`, that is the constant; private items need wider visibility. Where it reads only `code` (switches, numbers, texts, lists), no location is recorded and the author has to find the value.
- It must also call `seed` and `compare` from inside `dl-bot`. `dl-guild-admin` runs with `NoConstants`, so every code value stays unresolved there. That includes every `.enabled` switch except `survey_pulse.enabled` with the config value set. The live comparison (DAT-7) cannot pass through `dl-guild-admin`.
- `compare` takes the build commit as a parameter. No build commit mechanism exists in the workspace yet.

## Not covered by the catalog

Store fields without a clear home source, so nothing seeds or compares them:

- `voice_lanes.panel_channel_id`, `beginner_lanes.beginner_role_id`
- `steam_link.panel_channel_id`, `steam_link.verified_role_id`
- `feedback.target_channel_id`, `survey_pulse.result_channel_id`, `miss_you.target_channel_id`, `invite_tracking.log_channel_id`
- `scrims.signup_channel_id`, `scrims.publication_channel_id`
- `tournaments.announcement_channel_id`, `tournaments.lobby_category_id`, `pugs.lobby_category_id`
- every field of `basics` except `mod_role_ids`
- `clip_studio` and `patch_notes`: the old way reads the same rows as the new one

The table `voice.tempvoice_staging_channels` has no runtime reader and is not a source.

## Choices made in this package

| Choice | Value |
|---|---|
| Catalog keys for constants | code location, not the id itself |
| Secret field | a config or kv path containing token, secret, password, api_key, dsn, webhook or credential; loading the catalog fails |
| Equal | old value equals the stored value and the effective value |
| Seed target | unset values without a change log entry; with `--refresh-unedited` also values last written by the seed |
| Feature row for home | created only when `enabled` resolves; other resolved values of that feature are listed as unresolved |
| Empty build commit | rejected |

## Columns written, edge values and readers

| Column | Empty, null, zero, unknown, missing | Reader |
|---|---|---|
| `owner_change_log.guild_id` | null = global switch | privacy export and deletion |
| `owner_change_log.actor_id` | null = no actor; 0 rejected by the check | privacy export and deletion |
| `owner_change_log.old_value`, `new_value`, `setting`, `source` | written only for a changed value; `source` is `owner_overview` or `admin_tool` | no code reader yet |
| `activity_stats.recording_started_at` | null = never switched on; set only on off to on, also by the seed | no reader yet |
| `home_compare_runs.build_commit` | empty rejected; unknown text stored as given | operator, SQL |
| `home_compare_runs.catalog_sha256`, counts | always set; `compared` = equal + different | operator, SQL |
| `home_compare_items.legacy_value` | SQL null = old value unresolved; text `null` = home has none; texts stored as length and hash | operator, SQL |
| `home_compare_items.stored_value` | SQL null = no row; text `null` = stored null | operator, SQL |
| typed setting columns written by the seed | null = home has none; an unresolved value is not written | `store::load` |
| `change_log` rows of the seed | `source = home_seed`, no actor | seed (`--refresh-unedited`) |

## Proof

- DAT-8, DAT-10: `tests/home_seed.rs`, `a_second_seed_changes_nothing_and_the_comparison_finds_each_change`
- DAT-9: three temporary constants in `src/lib.rs` (plain, underscores, string) made `every_id_in_the_code_is_in_the_catalog` fail and name all three; removed afterwards
- DAT-7: open, needs the `dl-bot` file and the live bot
- No secret field in the catalog: `Catalog::load` refuses one, test `a_secret_field_is_refused`
