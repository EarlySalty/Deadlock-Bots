# Twin sweep after gate round 1 (at 6f713c5c)

Catalog: `rust/crates/dl-guild-settings/home_catalog.tsv`, 132 setting rows.

## A: config-backed setting marked `code`

Pattern: `awk -F'\t' '$3=="setting" && $2=="code"'` (57 rows: 21 values, 36 switches), checked against the config paths of `dl-core` `settings_catalog.tsv` that no catalog row used and their readers in `bin/dl-bot/src`.

Fixed: empty_lane_grace_seconds, invite_allowlist, timeout_minutes, daily_limit_per_user, and the switches moderation_ai, brain, dm_steam_nudge, mentors, dm_mentors.

Exempt, stays `code`:

- `lfg.freetext_channel_id`: counts only while the `lfg_freetext` flag is on; one config path cannot express that.
- `brain.readable_channel_ids`: `runtime.ai.brain_channels` has no live reader.
- `dm_coaching_followup.enabled`: `coaching_takeaway_reminder_enabled` gates only one of the messages this switch covers.
- `moderation.enabled`: `moderation.enforce` is shadow mode, not the switch; it has no target column.
- `router_auto_move`, `router_lobby_fill`, `voice_lane_panel_enabled`: behaviour and text flags, no message switch.
- `voice_hint`, `player_finder`: no setting in the catalog.
- The other rows: no config path for them.

## B: config row without a fallback the live reader has

Pattern: config rows without `|code` (4 of 24).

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
- `dm_mentors` live needs `concierge_enabled` and `concierge_proactive`; the seed copies only the second, `mentors` carries the first.
- `moderation.enforce` has no target column.
