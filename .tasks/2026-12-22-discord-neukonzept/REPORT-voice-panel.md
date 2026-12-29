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
