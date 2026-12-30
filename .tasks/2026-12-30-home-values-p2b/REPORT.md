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
- Where `legacy_source` in `home_catalog.tsv` reads `code:<file>#<item>`, that is the constant; private items need wider visibility. Where it reads only `code`, no location is recorded and the author has to find the live value.
- A `|code` tail is asked only when every earlier source is unset; the answer is what the live reader uses then.
- `lfg.freetext_channel_id`: the configured channel (`runtime.community.lfg_freetext_channel_id`) counts only while the `lfg_freetext` flag is on (`crates/dl-activity/src/lfg_freetext.rs`); the file applies the flag and answers `Some(Null)` while it is off.
- `brain.readable_channel_ids`: `runtime.ai.brain_channels` has no live reader (`main.rs` passes `channel_allowlist: None`), so the value comes from the file alone.

Supplied by the file alone (`code`):

`lfg.freetext_channel_id`, `moderation.ignored_role_ids`, `moderation.rules`, `brain.readable_channel_ids`, `faq.team_role_ids`, `faq.entries`, `tickets.team_role_ids`, `welcome.text`, `rules.text`, `activity_stats.count_voice`, `activity_stats.count_messages`, `activity_stats.ignored_channel_ids`, `activity_stats.leaderboards_public`, `survey_pulse.text_override`, `leave_survey.text_override`, `miss_you.absence_days`, `miss_you.text_override`, `team_applications.reviewer_role_ids`, `team_applications.offered_kinds`, `coaching.reward_days`, `mentors.greeting_text`, `moderation.enabled`, `coaching.enabled`, `scrims.enabled`, `tournaments.enabled`, `pugs.enabled`, `leave_survey.enabled`, `miss_you.enabled`, `dm_router_intro.enabled`, `dm_router_feedback.enabled`, `dm_voice_feedback.enabled`, `dm_reaction_roles.enabled`, `dm_moderation_notice.enabled`, `dm_lfg_watch.enabled`, `dm_coaching_followup.enabled`, `dm_clip_creators.enabled`, `voice_lanes.enabled`, `beginner_lanes.enabled`, `duo_lanes.enabled`, `rank_voice.enabled`, `voice_status.enabled`, `live_dot.enabled`, `steam_link.enabled`, `rank_roles.enabled`, `lfg.enabled`, `playtest_invites.enabled`, `passive_help.enabled`, `faq.enabled`, `tickets.enabled`, `welcome.enabled`, `rules.enabled`, `activity_stats.enabled`, `reaction_roles.enabled`, `tags.enabled`, `feedback.enabled`, `team_applications.enabled`, `invite_tracking.enabled`

Supplied by the file as `|code` tail:

- `basics.mod_role_ids` after `config:runtime.dashboard.moderator_role_id` (constant `config.rs#DEFAULT_MODERATOR_ROLE_ID`)
- `rank_roles.roles` after `table:voice.deadlock_subrank_roles` (constant `ranks.rs#LADDER`)
- `lfg.panel_channel_id` after `config:runtime.community.lfg_panel_channel_id`
- `lfg.forum_channel_id` after `config:runtime.community.lfg_forum_channel_id`
- `moderation.mod_channel_id` after `config:runtime.moderation.channel_id` (constant `moderation_channel.rs#DEFAULT_MODERATION_CHANNEL_ID + lib.rs#MOD_REVIEW_CHANNEL_ID`)
- `moderation.scan_channel_ids` after `config:runtime.moderation.scan_channel_ids` (constant `moderation_channel.rs#DEFAULT_SCAN_CHANNEL_IDS + lib.rs#SCAN_CHANNEL_IDS`)
- `moderation.timeout_minutes` after `config:runtime.moderation.timeout_minutes`
- `brain.daily_limit_per_user` after `config:runtime.ai.brain_daily_user_limit`
- `passive_help.channel_ids` after `config:runtime.community.brain_help_channel_id`
- `activity_stats.min_users` after `kv:voice_cfg#min_users_for_tracking`
- `activity_stats.grace_period_seconds` after `kv:voice_cfg#grace_period_duration`
- `activity_stats.session_timeout_seconds` after `kv:voice_cfg#session_timeout`
- `activity_stats.afk_timeout_seconds` after `kv:voice_cfg#afk_timeout`
- `activity_stats.special_role_id` after `kv:voice_cfg#special_role_id` (constant `tracker.rs#default`)
- `activity_stats.max_sessions_per_user` after `kv:voice_cfg#max_sessions_per_user`
- `survey_pulse.interval_days` after `config:runtime.community.survey_interval_days`
- `scrims.category_id` after `config:runtime.community.scrim_category_id`
- `mentors.category_id` after `config:runtime.community.concierge_pate_category_id` (constant `concierge.rs#DEFAULT_PATE_CATEGORY_ID`)
- `mentors.request_channel_id` after `config:runtime.community.concierge_pate_channel_id` (constant `concierge.rs#PATE_REQUEST_CHANNEL_ID`)
- `mentors.help_channel_id` after `config:runtime.community.concierge_pate_help_channel_id` (constant `concierge.rs#FRAG_DIE_COMMUNITY_CHANNEL_ID`)
- `mentors.team_role_id` after `config:runtime.community.concierge_mod_role_id`
- `moderation_ai.enabled` after `config:runtime.moderation.ai_moderator`
- `brain.enabled` after `config:runtime.ai.brain_command_enabled`
- `mentors.enabled` after `config:runtime.community.concierge_enabled`
- `survey_pulse.enabled` after `config:runtime.community.survey_pulse`
- `dm_mentors.enabled` after `config:runtime.community.concierge_proactive`
- `dm_steam_nudge.enabled` after `config:runtime.community.steam_voice_nudge`

Sources that are only `code:<file>#<item>` are listed in `home_catalog.tsv`.

- It must also call `seed` and `compare` from inside `dl-bot`. `dl-guild-admin` runs with `NoConstants`, so every code value stays unresolved there. That includes every `.enabled` switch without a config source. `moderation_ai.enabled`, `brain.enabled`, `dm_steam_nudge.enabled`, `mentors.enabled`, `dm_mentors.enabled` and `survey_pulse.enabled` resolve there only when their config value is set; unset they are unresolved, never off. The live comparison (DAT-7) cannot pass through `dl-guild-admin`.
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

## How single rows read the old value

| Setting | Rule |
|---|---|
| `voice_lanes.empty_lane_grace_seconds` | `tempvoice.empty_lane_grace_seconds`; always set through the config default |
| `moderation.invite_allowlist` | `runtime.moderation.invite_allowlist` only. Unset or empty = empty list. If every entry is a plain invite code (ASCII letters, digits, `-`, at most 64), the list without duplicates; otherwise unresolved until the config holds plain codes |
| `moderation.scan_channel_ids` | an empty configured list counts as unset and falls through to the file |
| `mentors.help_channel_id` | `runtime.community.concierge_pate_help_channel_id`, else the constant in the file |
| `invite_tracking.excluded_channel_ids` | config only; the column holds additionally excluded channels, staging and AFK are derived at runtime |
| `activity_stats.*` with `kv:voice_cfg` | as `TrackerConfig::from_json`: missing row or key falls through; unreadable or non-object JSON, or a value that is neither integer nor numeric string (also `null`), is an error |

## Choices made in this package

| Choice | Value |
|---|---|
| Catalog keys for constants | code location, not the id itself |
| Secret field | a config or kv path containing token, secret, password, api_key, dsn, webhook or credential; loading the catalog fails |
| Equal | old value equals the stored value and the effective value |
| Seed target | unset values without a change log entry; with `--refresh-unedited` also values last written by the seed |
| Switch created by the seed | logged in `change_log` also when off, so a later plain seed does not flip it |
| `runtime.ai.brain_channels`, `runtime.community.lfg_freetext_channel_id` | own `home_only` rows, because every channel field of the config has to appear in the catalog |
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
| `change_log` row `enabled` on creating a feature row | old `false`, new `false` or `true` | seed |

## Proof

- DAT-8, DAT-10: `tests/home_seed.rs`, `a_second_seed_changes_nothing_and_the_comparison_finds_each_change`
- DAT-9: three temporary constants in `src/lib.rs` (plain, underscores, string) made `every_id_in_the_code_is_in_the_catalog` fail and name all three; removed afterwards
- Config switch unset without constants stays unresolved: `an_unset_config_switch_without_constants_stays_unresolved`
- Switch seeded as off is kept by a plain seed: `a_switch_seeded_as_off_is_not_flipped_by_a_later_seed`
- DAT-7: open, needs the `dl-bot` file and the live bot
- No secret field in the catalog: `Catalog::load` refuses one, test `a_secret_field_is_refused`
