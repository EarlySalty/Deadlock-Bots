# Twin sweep after gate round 1 (at 6f713c5c)

Catalog: `rust/crates/dl-guild-settings/home_catalog.tsv`, 132 setting rows.

## A: config-backed setting marked `code`

Pattern: `awk -F'\t' '$3=="setting" && $2=="code"'` (59 rows: 22 values, 37 switches), checked against the config paths of `dl-core` `settings_catalog.tsv` that no catalog row used and their readers in `bin/dl-bot/src`.

Fixed: empty_lane_grace_seconds, invite_allowlist, timeout_minutes, daily_limit_per_user, and the switches moderation_ai, brain, dm_steam_nudge, mentors.

Exempt, stays `code`:

- `lfg.freetext_channel_id`: counts only while the `lfg_freetext` flag is on; one config path cannot express that.
- `scrims.category_id`, `dm_mentors.enabled`: conditional config values, see class D.
- `brain.readable_channel_ids`: `runtime.ai.brain_channels` has no live reader.
- `dm_coaching_followup.enabled`: `coaching_takeaway_reminder_enabled` gates only one of the messages this switch covers.
- `moderation.enabled`: `moderation.enforce` is shadow mode, not the switch; it has no target column.
- `router_auto_move`, `router_lobby_fill`, `voice_lane_panel_enabled`: behaviour and text flags, no message switch.
- `voice_hint`, `player_finder`: no setting in the catalog.
- The other rows: no config path for them.

## B: config row without a fallback the live reader has

Pattern: config rows without `|code` (4 of 21).

- `mentors.help_channel_id`: fixed, now has the code tail.
- `voice_lanes.empty_lane_grace_seconds`: exempt, the loaded `BotConfig` always carries a value.
- `moderation.invite_allowlist`: exempt, unset means empty live.
- `invite_tracking.excluded_channel_ids`: exempt, the column holds the additional channels; staging and AFK are added at runtime (`bin/dl-bot/src/twitch_invites.rs`).
- `mentors.panel_channel_id`: exempt, the reader has no fallback.

## C: unset or unreadable input read differently from the live reader

Pattern: list values from config, plus `voice_cfg` fields (5).

- `moderation.scan_channel_ids`: fixed, empty falls through to the code value.
- `voice_cfg`: fixed, matches `TrackerConfig::from_json`.
- `moderation.invite_allowlist`: handled, plain codes only, anything else unresolved.
- `invite_tracking.excluded_channel_ids`: exempt, empty is empty live.
- Optional scalar ids from config: exempt, the config loader refuses 0.

## Open points from this sweep

- A seeded `brain` with no readable channels: the live `!brain` handler has no allowlist and `all_guild_channels: false` (`bin/dl-bot/src/main.rs:1415`). The new reader must decide what an empty list means before it is used.
- `moderation.enforce` has no target column.

## D: config or table value honoured only under a condition

Pattern: every setting row with a `config:`, `table:` or `kv:` source, plus the rows that lost one here. A value that counts only under a condition is `code`. Paths without a crate prefix are in `bin/dl-bot/src` or `crates/`.

| Setting | Reader | Condition, filter or fallback | Result |
|---|---|---|---|
| `mentors.request_channel_id` | `dl-community/src/concierge.rs:6891` | honoured only when equal to `PATE_REQUEST_CHANNEL_ID` | fixed, `code` |
| `scrims.category_id` | `main.rs:1895`, `scrimglue.rs:101` | new channels only while `scrim_visible_vcs` is on | fixed, `code` |
| `dm_mentors.enabled` | `dl-community/src/concierge.rs:251`, `:4375`, `:5806` | needs `concierge_enabled` and `concierge_proactive` | fixed, `code` |
| `lfg.freetext_channel_id` | `dl-activity/src/lfg_freetext.rs:312` | needs the `lfg_freetext` flag | already `code` |
| `rank_roles.roles` | Steam bot `steam-persistence/src/rank.rs:41` | rows with `role_id > 0` | fixed, same filter |
| `basics.mod_role_ids` | `dl-dashboard/src/config.rs:154` | unset falls back to the constant | exempt, `code` tail |
| `voice_lanes.empty_lane_grace_seconds` | `main.rs:1154` | none | exempt |
| `lfg.panel_channel_id` | `main.rs:1162` | none | exempt |
| `lfg.forum_channel_id` | `main.rs:1163`, `:1245` | `lfg_forum_cutover` filters only the lane panels (`:1172`); the LFG panel gets it unfiltered | exempt |
| `moderation.mod_channel_id` | `dl-moderation/src/moderation_channel.rs:28` | unset falls back to the constant | exempt, `code` tail |
| `moderation.scan_channel_ids` | `dl-moderation/src/moderation_channel.rs:34` | unset or empty falls back to the constant | handled, both fall through |
| `moderation.invite_allowlist` | `main.rs:1354`, `modglue.rs:3917` | none; own guild invites are added at runtime | exempt |
| `moderation.timeout_minutes` | `main.rs:1700` | unset falls back to 1440; zero and negative are refused by the config loader | exempt, `code` tail |
| `brain.daily_limit_per_user` | `dl-community/src/brain_daily_limit.rs:80` | unset falls back to the default | exempt, `code` tail |
| `passive_help.channel_ids` | `main.rs:1533` | zero is ignored and refused by the config loader | exempt, `code` tail |
| `activity_stats.min_users` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `activity_stats.grace_period_seconds` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `activity_stats.session_timeout_seconds` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `activity_stats.afk_timeout_seconds` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `activity_stats.special_role_id` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `activity_stats.max_sessions_per_user` | `dl-voice/src/tracker.rs:229` | missing row or key falls back to the default | exempt, `code` tail |
| `survey_pulse.interval_days` | `dl-activity/src/survey_pulse.rs:36` | unset falls back to 75; zero and negative are refused by the config loader | exempt, `code` tail |
| `invite_tracking.excluded_channel_ids` | `twitch_invites.rs:91` | none; staging and AFK are added at runtime | exempt |
| `mentors.category_id` | `dl-community/src/concierge.rs:242`, `:7394` | mentors switch only; unset falls back to the constant | exempt, `code` tail |
| `mentors.panel_channel_id` | `dl-community/src/concierge.rs:6038` | mentors switch only | exempt |
| `mentors.help_channel_id` | `dl-community/src/concierge.rs:255` | mentors switch only; unset falls back to the constant | exempt, `code` tail |
| `mentors.team_role_id` | `dl-community/src/concierge.rs:6777` | mentors switch only | exempt, `code` tail |
| `mentors.enabled` | `dl-community/src/concierge.rs:229`, `:267` | a test user allowlist narrows who is served, the switch stays on | exempt |
| `moderation_ai.enabled` | `main.rs:2173` | the moderator exists only with its AI provider keys (`:1659`); a deployment secret, not a config value | exempt, config value kept |
| `brain.enabled` | `main.rs:1414` | on without endpoint or token fails the start (`?` at `:1423`), so it is never silently ignored | exempt |
| `survey_pulse.enabled` | `dl-activity/src/survey_pulse.rs:30`, `main.rs:1298` | none | exempt |
| `dm_steam_nudge.enabled` | `main.rs:1053`, `:2060` | none | exempt |
