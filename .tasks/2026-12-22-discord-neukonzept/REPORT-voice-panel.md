# Report: package 2, voice panel in the channel chat

Branch `discord-neukonzept/voice-panel`, code commits `6a63fa717` and `5db484225`, base `9a9ba0c03`.

## Result

Implemented and pushed, behind `runtime.community.voice_lane_panel_enabled = false`. Nothing was merged or deployed. Discord, live services and live databases were not touched.

- Each new TempVoice channel gets one panel in its own chat once the owner has arrived. It is edited in place, never reposted after a failed or missing edit, and its row is dropped when the message or the channel is gone.
- Panel clicks, including modals and select menus, act on the panel's channel and are refused for anyone not in it.
- `sprachkanal-verwalten` is reduced to the "Sprachkanal öffnen" panel with an added "Mein Kanal" button.
- No schema change, no new migration. The existing interface store is reused and the old lane panel code is removed.
- With the switch off the central panel payload is unchanged (builder identical to base, same SHA-256) and nothing is posted. One difference remains: startup no longer runs `rehydrate_lane_interfaces`, which had no rows to work on because nothing created them.

### Creation paths found

| Path | Goes through | Panel |
|---|---|---|
| Router entry: `router.rs` `create_router_lane` calls (buttons, DM choice, `spawn_fallback`, `lfg:open_lane` via `RouterLfgLaneSpawner`) and `create_router_lane_for_group` | `create_router_lane_inner` | hook |
| `apply_mode_to_current_lane` in `tempvoice/interface.rs`, when the clicker sits in the router or a staging channel | `create_router_lane_inner` | hook |
| Staging channel (`on_join`, `create_lane`, `create_lane_from`) | `create_lane_inner` | hook |
| Owner backfill in `on_join`, outage recovery | `upsert_lane` only | none |
| `create_restricted_voice_channel`, only caller `bin/dl-bot/src/scrimglue.rs` (scrim team channels) | not a TempVoice lane | none |

## Proof

All cargo runs used `CARGO_REMOTE_JOBSERVER=0`, because the make on `ddl-rust-builder-n2-12` rejects the fifo jobserver (`libopus_sys` build fails).

| Command (in `rust/`) | Exit |
|---|---|
| `SQLX_OFFLINE=true cargo-slot clippy --workspace --all-targets -- -D warnings` | 101, `result_large_err` in `dl-discord/src/gateway.rs:1014`, file unchanged |
| `SQLX_OFFLINE=true cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-core --all-targets -- --no-deps -D warnings -A clippy::result_large_err -A clippy::needless_range_loop` | 0 |
| `test-db-run deadlock_test -- cargo-slot test --no-fail-fast -p dl-voice -p dl-bot -p dl-core` | 0: dl-bot 633 passed, dl-voice 504 passed, dl-core and the remaining targets passed |
| `rustfmt --edition 2021 --check` on the changed Rust files | 0 |
| `git diff --check 9a9ba0c03 HEAD` | 0 |
| `gitleaks git --staged --redact` | 0, no leaks |

The two lint allowances cover findings in code this package did not write: `result_large_err` (`gateway.rs`, four older functions in `tempvoice/interface.rs`) and `needless_range_loop` (`dl-bot/src/serversync/rang_guide_publish.rs:1255`).

## Own decisions

- One serial sync loop every 3 seconds instead of change events from the engine. It bundles quick changes, covers every kind of change and keeps edits in order. The engine only announces new channels. Cost: two small database reads per open panel per tick.
- Panel buttons carry `tv_lane:{channel}:{action}`; a task-local keeps the target fixed if the clicker moves while the handler runs.
- Only LFG drafts started from a channel panel require the author to still be in the channel.
- The throttle sentence appears only when a pending rename row shows HTTP 429. The bot's own 360 second queue answers "Name geändert".
- "Mein Kanal" means the channel the clicker is in now.
- A failed first post is retried, three attempts in total, three seconds apart. Before each retry the last 50 bot messages of the channel chat are checked, so a post Discord accepted despite a local timeout is taken over instead of repeated. A second panel is still possible if Discord lists the message only after that check, if more than 50 bot messages follow before a later "Mein Kanal" click, or if the bot restarts in between. A channel that is gone leaves the waiting list.
- In `sprachkanal-verwalten` the stored panel message is edited first, even outside the recent history. Only a message with a `router_spawn_` button is taken over. Surplus messages are only reported.
- Publish text: "Dein Gesuch landet in <#forum>."

## Open points

- Not checked in a real Discord client; the switch is off and live Discord was off limits.
- Workspace clippy is red on the builder toolchain for the older code named above.
- The surplus second message in `sprachkanal-verwalten` needs the owner's yes before deletion.
- The old panel message in the chat of "➕Sprachkanal erstellen" stays.
- The guide detail text still says Router and Lane.
- "Dieser Kanal ist frei" is practically only reachable after a restart or outage, because `on_leave` transfers ownership automatically.
- `discord-neukonzept/umbau` moved on after the base; a trial merge (`git merge-tree`) had no conflicts.
- Outside this package: the user asked in this thread for a lighter banner background (middle variant) and a test draft in Deadlock art style. Both were passed to thread `d9337aa7`; no banner file changed here.

## Samples

### Open panel in sprachkanal-verwalten

```json
{
 "allowed_mentions": {
  "parse": []
 },
 "attachments": [],
 "components": [
  {
   "accent_color": 13150315,
   "components": [
    {
     "content": "### Sprachkanal öffnen\nGeh in <#1513468587195633674>. Sitzt du schon in Voice, reicht ein Klick.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "router_spawn_casual",
       "emoji": {
        "id": "1522518264088100995",
        "name": "dl_casual"
       },
       "label": "Casual",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "router_spawn_ranked",
       "emoji": {
        "id": "1522518271306366996",
        "name": "dl_ranked"
       },
       "label": "Ranked",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "router_spawn_street_brawl",
       "emoji": {
        "id": "1522518262708174928",
        "name": "dl_brawl"
       },
       "label": "Street Brawl",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    },
    {
     "divider": true,
     "spacing": 1,
     "type": 14
    },
    {
     "components": [
      {
       "custom_id": "tv_prefs_open",
       "label": "Voreinstellungen",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "voice:guide:detail",
       "label": "Anleitung",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "tv_panel_post",
       "label": "Mein Kanal",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    }
   ],
   "type": 17
  }
 ],
 "flags": 32768
}
```

### Channel panel with owner

```json
{
 "allowed_mentions": {
  "parse": []
 },
 "components": [
  {
   "accent_color": 13150315,
   "components": [
    {
     "content": "### Chill Lane 1",
     "type": 10
    },
    {
     "content": "<:dl_crown:1522518265421631538> Mo\\_\\*  ·  <:dl_limit:1522518268345192588> 4 von 6  ·  <:dl_casual:1522518264088100995> Casual",
     "type": 10
    }
   ],
   "type": 17
  },
  {
   "accent_color": 13150315,
   "components": [
    {
     "content": "### Kanal verwalten\n-# Für den Owner. Ausgegraute Buttons passen gerade nicht.",
     "type": 10
    },
    {
     "divider": true,
     "spacing": 1,
     "type": 14
    },
    {
     "content": "#### Kanal\nName, Plätze und Modus ändern.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "tv_lane:77:tv_rename_btn",
       "emoji": {
        "id": "1522518272497418250",
        "name": "dl_rename"
       },
       "label": "Umbenennen",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "tv_lane:77:tv_limit_btn",
       "emoji": {
        "id": "1522518268345192588",
        "name": "dl_limit"
       },
       "label": "Limit",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "tv_lane:77:tv_mode_switch_btn",
       "emoji": {
        "id": "1522518269456547962",
        "name": "dl_mode"
       },
       "label": "Modus",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    },
    {
     "content": "#### Owner\nGeht der Owner, übernimmt automatisch, wer am längsten im Kanal ist.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "tv_lane:77:tv_owner_claim",
       "disabled": true,
       "emoji": {
        "id": "1522518265421631538",
        "name": "dl_crown"
       },
       "label": "Übernehmen",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    },
    {
     "content": "#### Moderation\nSpieler rauswerfen oder sperren. Eine Sperre gilt für alle Kanäle des Owners, bis sie aufgehoben wird.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "tv_lane:77:tv_kick",
       "emoji": {
        "id": "1522518266298368073",
        "name": "dl_kick"
       },
       "label": "Kick",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "tv_lane:77:tv_ban",
       "emoji": {
        "id": "1522518261290369034",
        "name": "dl_ban"
       },
       "label": "Ban",
       "style": 2,
       "type": 2
      },
      {
       "custom_id": "tv_lane:77:tv_unban",
       "emoji": {
        "id": "1522518273827143751",
        "name": "dl_unban"
       },
       "label": "Entbannen",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    },
    {
     "divider": true,
     "spacing": 1,
     "type": 14
    },
    {
     "content": "#### Mitspieler gesucht?\nDein Gesuch landet in <#900>.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "tv_lane:77:lfg:publish_lane",
       "emoji": {
        "id": "1522801046509064263",
        "name": "dl_lfg_sucht"
       },
       "label": "Gesuch posten",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    }
   ],
   "type": 17
  }
 ],
 "flags": 36864
}
```

### Channel panel without owner

While nobody can claim yet, "Übernehmen" is grey and a line below it says: "Übernehmen wird frei, sobald eine der 3 Personen, die am längsten hier sind, 20 Minuten im Kanal ist."

```json
{
 "allowed_mentions": {
  "parse": []
 },
 "components": [
  {
   "accent_color": 13150315,
   "components": [
    {
     "content": "### Chill Lane 1",
     "type": 10
    },
    {
     "content": "#### Dieser Kanal ist frei\nDer Owner ist weg und niemand ist automatisch nachgerückt. Wer übernimmt, kann den Kanal verwalten.",
     "type": 10
    },
    {
     "components": [
      {
       "custom_id": "tv_lane:77:tv_owner_claim",
       "emoji": {
        "id": "1522518265421631538",
        "name": "dl_crown"
       },
       "label": "Übernehmen",
       "style": 2,
       "type": 2
      }
     ],
     "type": 1
    }
   ],
   "type": 17
  }
 ],
 "flags": 36864
}
```

## Failed reads

Commits `6d1f433d8`, `baf38521b`, `5302af075`. 522 tests passed, 0 failed, 2 ignored (`cargo-slot test -p dl-voice` against a throwaway database on ionos); clippy with `-D warnings` for `dl-voice`, `dl-bot`, `dl-central-db`, `rustfmt --check` and `git diff --check` are clean.

### Fixed

| Member | What happens now when the read fails |
|---|---|
| `engine.rs` `apply_owner_bans` / `clear_owner_bans` | 3 attempts, then one error log with channel and owner; `clear` keeps denies of the new owner and the tag filter |
| `engine.rs` `set_tag_block` | connect deny and tag-block memory stay, a later release is possible |
| `engine.rs` `apply_tag_filter`, `spawn_tag_listener` | nothing changes |
| `engine.rs` `apply_owner_settings` | region overwrite stays as it is |
| `engine.rs` `apply_owner_default_preset`, `create_router_lane_inner` | no rename or write; a new lane still gets channel defaults |
| `engine.rs` `on_join` backfill | no new owner; a stored lane is restored instead of claimed |
| `engine.rs` `toggle_lurker`, `cleanup_lurker_on_leave` | retry sentence or no change |
| `engine.rs` `rank_gate_active`, `reconcile.rs` `lift_rank_gates` | no change |
| `interface.rs` `prefs_open_reply`, `current_or_new_default` and 5 callers | retry sentence, stored preset untouched |
| `interface.rs` rank preference, tag filter, rank gate, global panel record | retry sentence, no write, no second panel |
| `router.rs` `user_pref`, `default_preset`, `ensure_default_mode_if_missing`, `user_owns_tempvoice_lane`, `router_dm_done` | retry sentence or in-memory fallback, nothing saved |
| `lfg_panel.rs` `panel_message_id`, preset draft, open lane, join | retry sentence, nothing posted or saved |
| `rank.rs` `is_enabled`, `load_anchors`; `tracker.rs` `config` | no rename; `config` returns the read error, nothing is written or cached, admin voice commands refuse |
| `store.rs` `get_lurker`, `lane_tag_filter` | returns the error; the swallowing wrapper is removed |

Low findings from round 4: duplicate emoji constant removed; router and staging channels now answer "Für diesen Kanal gibt es kein Panel."; off-topic state follows the current Discord category. `lfg_panel.rs` old button left as ordered.

### Own decisions

- A disabled tag filter also releases members that the lane remembers as tag blocked.
- A mode button does not switch the lane when the preset cannot be read.
- A claim with an unreadable preset keeps the lane name.
- A router entry with an unreadable preset gets a casual lane without the intro DM.
- The LFG draft does not open when the LFG preset cannot be read.
- Fixed beyond the four state types: LFG post read replies, tracker config, rank system switch and anchors.
- New German sentences for lurker state, tag filter, rank choice and LFG search; retry pause 2 s (100 ms in tests).
- The existing test `owner_ban_batch_kann_paralleles_unban_nicht_ueberschreiben` now inserts the lane first, because the retry checks that it exists.

### Open

- `tracker.rs` `is_opted_out`: exempt after a check by the integrator. The read only decides about dropping runtime state early; every session write checks the opt-out again under `lock_user_privacy_and_is_opted_out` in its transaction and fails with it.
- `feedback.rs` purge and `nudge.rs` DM reads swallow errors (unchanged from main).
- `rank.rs` `subrank_from_db`: a failed read counts as subrank 3 in a rank channel anchor (unchanged from main).
- Fixed by the integrator afterwards: `TagService::rehydrate` returns the read error and keeps its cache; `load_until_ready` retries every 5 s and the tag filter only starts once the tags are loaded, so an unread tag table never blocks or releases a member.
- Fixed by the integrator afterwards: `tv_rank_pref_sel` and `set_user_pref` answer with the save-failed sentence; a failed tag-deny write is forgotten, so the next run tries again (test `failed_tag_deny_is_tried_again_by_the_next_run`).
- After a failed startup rehydrate, panels say "not in a lane" until a join restores it; if the leave cleanup cannot read the lurker row, the 60 s engine tick finishes it later.
- The brief covers only failed reads. The user's message of 2026-12-22 11:23 UTC carries an image that was not forwarded (`26781.webp`); it concerns the server design, not this part.

### Every remaining pattern hit

390 hits in 232 members: 15 members fixed, 208 exempt, 9 open ("open" is a third status of this report beside the fixed or exempt of the brief). Line numbers as of `5302af075`, relative to `rust/crates/dl-voice/src`. Members that no longer match any pattern are only in the table above.

| File | Member | Lines | Status | Reason |
|---|---|---|---|---|
| `adaptive.rs` | `parse_lane_index` | 103 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `plan_lanes` | 167 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `parse_rank_label` | 212 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `sort_snapshot_from_name` | 310 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `route_new_player` | 427 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `sync_managed` | 486, 501, 510, 518, 526, 534 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `sort_comp_ranked_lanes` | 584 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `adaptive.rs` | `create_voice_channel` | 777 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; ignored results are Discord sorting and naming calls |
| `community_points.rs` | `period_label` | 73 | exempt | statistics, logs or decoration only |
| `community_points.rs` | `community_board_embed` | 145 | exempt | statistics, logs or decoration only |
| `feedback.rs` | `had_request` | 187, 205 | exempt | feedback DM decision, not one of the four state types; unchanged from main |
| `feedback.rs` | `distinct_voice_days` | 209, 222 | exempt | statistics |
| `feedback.rs` | `send_request` | 288, 291 | exempt | ignored write, not a read |
| `feedback.rs` | `visible_users` | 309, 315 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `feedback.rs` | `purge_feedback_requests` | 392 | open | privacy erasure: a failed id read deletes the rows and leaves the DM prompts; unchanged from main |
| `feedback.rs` | `prompt_message_ids` | 418 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `feedback.rs` | `handle_dm_message` | 459, 468 | exempt | feedback only: a failed read drops the reply, nothing written |
| `feedback.rs` | `handle "None"` | 790, 791, 800, 843 | exempt | feedback only: defaults for the request context |
| `feedback.rs` | `spawn_dm_responses` | 909 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `glue.rs` | `raw_bot_messages_from_value` | 294, 301, 306, 311 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `send_dm_body` | 414 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `bitrate_limit_from_error` | 565 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `create_voice_channel` | 847, 2851 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `create_restricted_voice_channel` | 883 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `channel_user_limit` | 1347 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `guild_role_names` | 1460 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `member_can_manage_guild` | 1602 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `send_log` | 1688 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `delete_message` | 1703 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `monitored_channels` | 1772, 1785 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `guild_roles` | 2006 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `current_role_overwrites` | 2026 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `apply_overwrites` | 2052 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `channel_member_count` | 2126, 2129 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `member_roles` | 2153 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `role_member_count` | 2187 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `category_voice_channels` | 2209 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `send_feedback_dm` | 2235 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `delete_feedback_prompt` | 2252, 2259 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `category_lane_snapshots` | 2330 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `lane_occupancy` | 2719, 2720 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `glue.rs` | `member_role_pairs` | 2786 | exempt | Discord cache or gateway value, not a query, store or KV read |
| `lfg_panel.rs` | `apply_panel` | 810, 818 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `panel_message_id` | 919 | fixed | returns Result, a failed read no longer posts a second panel |
| `lfg_panel.rs` | `panel_payload_format` | 925, 926 | exempt | output report of the panel format only |
| `lfg_panel.rs` | `lfg_rank_label_from_index` | 1301 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `parse_requested_slots` | 1411 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `lfg_rank_value_index` | 1441 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `parse_i64_suffix` | 1829 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `lfg_edit_delay_from_last` | 1839 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `ranked_allowed` | 1910 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `lfg_panel.rs` | `load_user_preset_draft` | 2060 | fixed | returns None on a failed read, nothing saved |
| `lfg_panel.rs` | `handle_post_draft` | 2205 | exempt | read failure already takes the safe path: "Erstellung fehlgeschlagen", nothing written |
| `lfg_panel.rs` | `start_lane_publish` | 2739 | exempt | read failure already takes the safe path: "Erstellung fehlgeschlagen", nothing written |
| `lfg_panel.rs` | `handle_join` | 2912 | exempt | ignored write or send, not a read |
| `lfg_panel.rs` | `edit_worker` | 3048, 3049 | exempt | edit throttle timestamp |
| `lfg_watch.rs` | `rank_overlaps` | 185, 186, 187, 188 | exempt | statistics, logs or decoration only |
| `lfg_watch.rs` | `typical_active_hours` | 215 | exempt | statistics, logs or decoration only |
| `lfg_watch.rs` | `run_match_for_new_post` | 359 | exempt | statistics, logs or decoration only |
| `live_dot.rs` | `new` | 84, 86 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `live_dot.rs` | `voice_channel_ids` | 164 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `nudge.rs` | `kv` | 94, 95 | exempt | nudge config default, unchanged from main |
| `nudge.rs` | `is_opted_out` | 123 | open | nudge DM decision, unchanged from main |
| `nudge.rs` | `has_steam_link` | 130, 146 | open | failed read counts as "no link" for a nudge DM, unchanged from main |
| `nudge.rs` | `is_refriend_returner` | 150, 175 | open | nudge DM wording/decision, unchanged from main |
| `nudge.rs` | `has_active_nudge` | 194 | exempt | test-only function |
| `nudge.rs` | `load_nudge_state` | 355, 368, 369, 371, 374, 375, 377, 378, 379 | open | failed read counts as "never nudged", unchanged from main |
| `nudge.rs` | `load_all_nudge_states` | 393, 396, 401, 402, 404, 405, 406 | exempt | empty list only skips view restore |
| `nudge.rs` | `handle "None"` | 528, 529 | exempt | ignored write, not a read |
| `nudge.rs` | `nudgesend_reply` | 570, 571 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `nudge.rs` | `parse_mention` | 632 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `nudge.rs` | `spawn_command` | 662 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `rank.rs` | `parse_subrank_role` | 118 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `load_anchors` | 326, 330 | fixed | returns Result, nothing renamed or written without anchors |
| `rank.rs` | `is_enabled` | 362 | fixed | returns Result, the default is only for a missing row |
| `rank.rs` | `subrank_from_db` | 397, 414, 415, 416, 418 | open | a failed read counts as subrank 3, which goes into the rank anchor of a rank channel; unchanged from main |
| `rank.rs` | `handle_event` | 578 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `reconcile_channel` | 667, 728, 735 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `rank_relevant_members` | 860, 872, 879, 886 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `reply_for` | 955 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `vcstatus` | 1154 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `debug` | 1197, 1217 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `system_status` | 1370 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `rank_info` | 1390, 1401 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `parse_mention` | 1418 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `parse_channel` | 1424, 1426 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rank.rs` | `spawn_command` | 1476 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand; rank display and renames |
| `rename_queue.rs` | `init` | 42 | exempt | rename queue bookkeeping: writes and formatting, decoration |
| `rename_queue.rs` | `spawn_worker` | 286, 319, 329, 338, 348, 354, 357, 359 | exempt | rename queue bookkeeping: writes and formatting, decoration |
| `rename_queue.rs` | `claim_next` | 417 | exempt | rename queue bookkeeping: writes and formatting, decoration |
| `router/open_panel.rs` | `stored_open_panel_id` | 93 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router/open_panel.rs` | `apply_open_panel` | 121, 144 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `asset_root` | 253 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `release_root_of` | 265 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `mode_to_category` | 278 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `mode_to_staging` | 284 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `default_preset_for_mode` | 288 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `recovery_groups` | 382 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `voice_guide_detail_reply_for` | 517 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `panel_payload_format` | 637, 638 | exempt | output report of the panel format only |
| `router.rs` | `route_router_entry` | 854, 861, 930 | fixed | fallback preset lives in memory only, nothing saved |
| `router.rs` | `run_auto_move` | 1385, 1407 | fixed | a failed target read logs and moves nobody |
| `router.rs` | `maybe_send_intro_dm_with_placement` | 1540, 1580 | exempt | read failure already takes the safe path (no DM) |
| `router.rs` | `discard_intro_dm` | 1689 | exempt | timeout arm, logs |
| `router.rs` | `persist_intro_uncertain` | 1721 | exempt | write timeout and missing row |
| `router.rs` | `spawn_lane_from_current_voice_with_role_ids` | 1789 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `router_dm_stay_reply` | 2062 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router.rs` | `handle "None"` | 2177 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `router_feedback.rs` | `format_answer` | 186 | exempt | feedback form: statistics only |
| `router_feedback.rs` | `send_post_automove_feedback_dm` | 220, 223, 226, 318, 319, 331 | exempt | feedback form: statistics only |
| `router_feedback.rs` | `handle_feedback_start_button` | 425 | exempt | feedback form: statistics only |
| `router_feedback.rs` | `handle_feedback_modal_submit` | 458, 541, 542, 543, 546, 549 | exempt | feedback form: statistics only |
| `router_lobby_fill.rs` | `select_lobby_fill_target` | 136, 161 | exempt | lobby choice signals, a failed read creates an own lane or ignores affinity |
| `router_lobby_fill.rs` | `load_lobby_db_signals` | 308, 311, 314, 315, 318, 319 | exempt | lobby choice signals, a failed read creates an own lane or ignores affinity |
| `scrim_record/audio.rs` | `fail` | 149 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/audio.rs` | `health` | 178 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/audio.rs` | `start` | 354, 363, 367, 391, 394, 741, 783 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/audio.rs` | `handle_voice_tick` | 442, 459 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/audio.rs` | `stop` | 850 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/service.rs` | `run` | 254 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/service.rs` | `stop_for_channel_identity` | 1298 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record/service.rs` | `cap_sweep_at` | 1591 | exempt | recording pipeline, no ban, preset, lane or panel state |
| `scrim_record.rs` | `affected_team_voice_channels` | 121 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `stats.rs` | `parse_target` | 59, 61 | exempt | statistics, logs or decoration only |
| `stats.rs` | `check` | 109 | exempt | statistics, logs or decoration only |
| `stats.rs` | `totals` | 178, 191, 192, 194 | exempt | statistics, logs or decoration only |
| `stats.rs` | `top` | 219 | exempt | statistics, logs or decoration only |
| `stats.rs` | `rank` | 228, 239, 240, 253 | exempt | statistics, logs or decoration only |
| `stats.rs` | `voice_config` | 365 | exempt | statistics, logs or decoration only |
| `stats.rs` | `feedback_test` | 414 | exempt | statistics, logs or decoration only |
| `stats.rs` | `vstats` | 446 | exempt | statistics, logs or decoration only |
| `stats.rs` | `vleaderboard` | 497 | exempt | statistics, logs or decoration only |
| `stats.rs` | `community_leaderboard` | 554, 558 | exempt | statistics, logs or decoration only |
| `stats.rs` | `punkte` | 572, 607, 610 | exempt | statistics, logs or decoration only |
| `stats.rs` | `spawn_command` | 671 | exempt | statistics, logs or decoration only |
| `status.rs` | `parse_localized_minutes` | 119, 121 | exempt | statistics, logs or decoration only |
| `status.rs` | `evaluate_presence_row` | 163, 168 | exempt | statistics, logs or decoration only |
| `status.rs` | `select_best_presence` | 219 | exempt | statistics, logs or decoration only |
| `status.rs` | `select_channel_cohort` | 269, 276 | exempt | statistics, logs or decoration only |
| `status.rs` | `is_status_suffix` | 324 | exempt | statistics, logs or decoration only |
| `status.rs` | `select_best_party` | 451 | exempt | statistics, logs or decoration only |
| `status.rs` | `steam_ids_for` | 504 | exempt | statistics, logs or decoration only |
| `status.rs` | `presence_rows` | 549 | exempt | statistics, logs or decoration only |
| `status.rs` | `tick` | 872, 883 | exempt | statistics, logs or decoration only |
| `status.rs` | `process_channel` | 914, 927, 971 | exempt | statistics, logs or decoration only |
| `status.rs` | `effective_player_count` | 1033, 1054 | exempt | statistics, logs or decoration only |
| `status.rs` | `apply` | 1075 | exempt | statistics, logs or decoration only |
| `status.rs` | `reply_for` | 1163 | exempt | statistics, logs or decoration only |
| `status.rs` | `trace_reply` | 1179 | exempt | statistics, logs or decoration only |
| `status.rs` | `snapshot_reply` | 1189 | exempt | statistics, logs or decoration only |
| `status.rs` | `parse_channel_id` | 1229 | exempt | statistics, logs or decoration only |
| `tempvoice/engine/reconcile.rs` | `cleanup_snapshot` | 29 | exempt | timeouts and errors end the cleanup run with a log, the next cycle retries |
| `tempvoice/engine/reconcile.rs` | `reconcile_history` | 54, 72 | exempt | timeouts and errors end the cleanup run with a log, the next cycle retries |
| `tempvoice/engine/reconcile.rs` | `lift_rank_gates` | 166 | exempt | timeouts and errors end the cleanup run with a log, the next cycle retries |
| `tempvoice/engine/reconcile.rs` | `cleanup_lane` | 367, 378, 390 | exempt | timeouts and errors end the cleanup run with a log, the next cycle retries |
| `tempvoice/engine.rs` | `rules_for_staging` | 315 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `announce_new_lanes_to` | 434 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `announce_new_lane` | 439 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `rules_from_base` | 541, 545, 553 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `apply_category_source` | 579 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `owner_rank_anchor` | 607 | exempt | rank label in a channel name, falls back to the roles |
| `tempvoice/engine.rs` | `restore_lane` | 679 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `rehydrate` | 701 | exempt | ignored write or send, not a read |
| `tempvoice/engine.rs` | `initial_owner_blocking` | 717 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `on_join` | 801, 831 | exempt | channel name from Discord; the stored lane is read first and a failed read blocks the backfill |
| `tempvoice/engine.rs` | `on_leave` | 936, 953 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `create_router_lane_inner` | 1155 | fixed | lane is created with channel defaults, nothing saved |
| `tempvoice/engine.rs` | `create_lane_inner` | 1265, 1277, 1346 | exempt | rank label for the new name, decoration |
| `tempvoice/engine.rs` | `join_order` | 1391 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `evaluate_claim` | 1420, 1442 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `lane_snapshot` | 1541 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `lane_preset_snapshot` | 1572 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `lane_owner_or_actor` | 1579 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `set_base_name` | 1590 | exempt | ignored write or send, not a read |
| `tempvoice/engine.rs` | `reset_lane_template_base` | 1629, 1641 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `status_base_name` | 1693 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/engine.rs` | `handle_category_changed` | 1729 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `apply_tag_filter` | 1828 | fixed | see table above, remaining hit is a Discord write |
| `tempvoice/engine.rs` | `set_tag_block` | 1850 | fixed | see table above, remaining hit is a Discord write |
| `tempvoice/engine.rs` | `toggle_lurker` | 1933, 1961, 1971, 1976, 1995, 1999, 2004 | fixed | failed lurker read answers with a retry sentence; other hits are Discord values and writes |
| `tempvoice/engine.rs` | `cleanup_lurker_on_leave` | 2022, 2023, 2027, 2038 | fixed | failed lurker read changes nothing; other hits are writes |
| `tempvoice/engine.rs` | `set_min_rank` | 2069 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `switch_lane_mode` | 2246, 2258, 2267 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `desired_lane_name` | 2282, 2300 | exempt | rank label for the name, decoration |
| `tempvoice/engine.rs` | `refresh_name` | 2325, 2333 | exempt | Discord cache or gateway value, not a query, store or KV read, ignored write or value in hand |
| `tempvoice/engine.rs` | `apply_owner_settings` | 2427 | fixed | see table above, remaining hit is a Discord write |
| `tempvoice/engine.rs` | `apply_owner_default_preset` | 2470, 2490, 2493 | fixed | see table above, remaining hits are in-memory state, Discord values and writes |
| `tempvoice/engine.rs` | `spawn_tag_listener` | 2591 | fixed | an unreadable filter denies nobody new and releases nobody |
| `tempvoice/interface/lane_clicks.rs` | `leaves_clicked_lane` | 22 | exempt | task-local value, no query, store or KV read |
| `tempvoice/interface.rs` | `global_panel_body_for_cutover` | 350 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `parse` | 671, 672 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `moderation_context` | 802 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/interface.rs` | `rank_parts_from_label` | 873, 875 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `selected_user` | 977 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `prefs_reply` | 982 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `prefs_open_reply` | 1120 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/interface.rs` | `handle "tv_rank_gate_tolerance"` | 1283 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `handle "tv_prefs_name_limit_modal"` | 1397 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `handle "tv_prefs_rank_sub"` | 1484 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `handle "tv_limit_modal"` | 1677 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `handle "tv_rank_pref_sel"` | 2175 | fixed | save-failed sentence |
| `tempvoice/interface.rs` | `handle "tv_rename_modal"` | 2214 | exempt | in-memory lane state, no read that can fail |
| `tempvoice/interface.rs` | `handle "tv_minrank"` | 2372 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `handle "tv_subrank_perm"` | 2400 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `tempvoice_announcement_target` | 2611 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/interface.rs` | `spawn_command` | 2672 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/lane_panel/service.rs` | `start` | 91 | exempt | mutex, not a read |
| `tempvoice/lane_panel/service.rs` | `claim_ready` | 419 | exempt | read failure already takes the safe path |
| `tempvoice/lane_panel/service.rs` | `owned_view` | 450 | exempt | Discord category with the stored one as fallback |
| `tempvoice/lane_panel.rs` | `parse_lane_action` | 58 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/live_streamer.rs` | `allows` | 42, 46, 51, 52, 53 | exempt | optional live link, failure means "not live" |
| `tempvoice/live_streamer.rs` | `fresh_live_status` | 72 | exempt | optional live link, failure means "not live" |
| `tempvoice/logic.rs` | `rank_index` | 44 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/logic.rs` | `resolve_rank_part` | 56 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/logic.rs` | `rank_score` | 67 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/logic.rs` | `member_rank_index` | 91 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/logic.rs` | `next_name` | 190, 192 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tempvoice/store.rs` | `try_lane_tag_filter` | 249 | exempt | default for a missing row, errors propagate |
| `tracker/reconcile.rs` | `reconcile_snapshot` | 49, 68 | exempt | session statistics and logging |
| `tracker/reconcile.rs` | `reconcile_keepalive` | 114 | exempt | session statistics and logging |
| `tracker.rs` | `from_json` | 58, 63, 65 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tracker.rs` | `config` | 227 | fixed | a failed KV read no longer stores or caches the defaults |
| `tracker.rs` | `is_opted_out` | 289, 302, 303, 304 | fixed | returns the read error; `opted_out_among` treats it as opted out, `handle_event` warns and leaves the decision to `update_channel` |
| `tracker.rs` | `opted_out_among` | 310, 321, 324 | fixed | falls back to `is_opted_out` per user, a failed read counts as opted out; the session write checks again under the privacy lock |
| `tracker.rs` | `visible_co_players` | 382, 388 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tracker.rs` | `update_channel` | 486, 512, 547 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `tracker.rs` | `finalize` | 587, 597 | exempt | session statistics and feedback reads: a failed read skips the feedback prompt or leaves the co-player list empty |
| `tracker.rs` | `expire_grace_periods` | 638 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |
| `voice_pair_guard.rs` | `update_restore_connect` | 258 | exempt | the default stands for a missing entry, errors propagate with ? |
| `voice_pair_guard.rs` | `apply_lock` | 387 | exempt | the default stands for a missing entry, errors propagate with ? |
| `voice_pair_guard.rs` | `restore` | 428 | exempt | the default stands for a missing entry, errors propagate with ? |
| `voice_surfaces.rs` | `of_channel` | 43 | exempt | parsing, id conversion, formatting or an Option default on a value already in hand |

### Functions that swallow an error without a pattern hit

| File | Function | Status | Reason |
|---|---|---|---|
| `rank.rs` | `load_anchors_once`, `toggle` | fixed | a failed read changes nothing |
| `router.rs` | `ensure_default_mode_if_missing`, `user_owns_tempvoice_lane` | fixed | no save; unknown ownership creates and moves nothing |
| `tempvoice/engine.rs` | `restore_stored_lane` | fixed | a failed read blocks the backfill |
| `rank.rs` | `rank_tuple` | open | passes on the subrank default of `subrank_from_db` |
| `router.rs` | `reconcile_intro_marker` | exempt | unknown keeps the delivered DM |
| `status.rs` | `party_rows_for_steam_ids`, `party_rows_for_party_ids` | exempt | status display only |
| `tempvoice/interface.rs` | `save_default_and_show` | exempt | a failed write answers with a failure |
| `tempvoice/lane_panel/service.rs` | `restore`, `publish_blocked`, post and edit arms | exempt | restore runs again later, a failed search read blocks publishing, an unreadable history posts nothing |
