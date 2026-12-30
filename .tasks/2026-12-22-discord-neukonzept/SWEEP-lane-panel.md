# Sweep: package 3 (router open panel and lane panel) on top of main

Scope: added production lines of `git diff origin/main...discord-neukonzept/lane-panel-main -- rust`
(both branches together) plus the changed readers of changed writers and every new config value.
Base: origin/main 02deff8a. Test code is not counted.

## 1. Failed read or write shown as "nothing there" or "saved" (14 pattern hits)

| # | Where | What happens on failure | State |
|---|---|---|---|
| 1 | `main.rs` `voice_lane_panel_enabled.unwrap_or(false)` | missing key means off | intended default |
| 2 | `serversync.rs` stored manage-channel id `parse().ok()` | a garbled stored id drops out of the leftover list | accepted: only a warning is lost, nothing is deleted or written |
| 3 | `router/open_panel.rs` stored id `parse().ok()` | garbled id counts as none stored; adoption or post still requires a readable history | accepted, no duplicate without history |
| 4 | `router/open_panel.rs` adoptable `unwrap_or_default()` | only for an unreadable history; a warning is added and the post is refused | fixed earlier (test `open_panel_is_not_posted_without_a_readable_history`) |
| 5 | `router/open_panel.rs` surplus report `unwrap_or_default()` | same case, warning already present | covered by 4 |
| 6 | `engine.rs` `let _ = new_lanes.set` | second registration ignored; one caller | accepted |
| 7 | `engine.rs` `let _ = sender.send` | receiver is gone only when the service is gone | accepted |
| 8 | `lane_clicks.rs` task local `unwrap_or(false)` | not set means the click did not come from a lane panel | intended |
| 9 | `lane_panel.rs` lane id `parse().ok()` | unknown custom id is not handled as a lane action | intended |
| 10 | `lane_panel/service.rs` `lock().ok()` in `start` | poisoned lock means the service does not start twice | accepted, no panic path holds this lock |
| 11 | `lane_panel/service.rs` `claim_ready(..).is_ok()` | grey claim button until the next 3s sync | cache state, heals itself |
| 12 | `lane_panel/service.rs` owner name `"Unbekannt"` | cache miss only | heals on next sync |
| 13 | `lane_panel/service.rs` category `unwrap_or(category_id)` | cache miss falls back to the stored category | accepted |
| 14 | `voice_surfaces.rs` unknown channel `unwrap_or(LaneChats)` | unknown ids are treated as lane chats | intended |

Writes: a failed store of a panel row (`remember`) returns `Failed` and the history check adopts the
message on the next attempt. A failed `forget` logs a warning; the next start edits, sees the missing
message and forgets again. A failed edit keeps `shown = None` and is retried after 60s. Panel read
failures of the open panel stop the publish and write nothing. Lane click writers answer only with
the result of the committed writer; the rename goes through `TempVoiceEngine::rename_lane`
(fixed in this integration: the branch called the port directly and skipped the write gate).

State: 14 of 14 classified, no open member.

## 2. Retry, spawned task, late event (5 members)

| Member | Bound | Can it overwrite a newer choice | State |
|---|---|---|---|
| lane service loop (`start`) | one task, ends when the sender is gone | edits render current engine state | ok |
| waiting for the owner to arrive | 10 ticks of 3s | no write | ok |
| repeated panel post | 3 attempts, history read before each | adopts instead of posting again (main's rule for unclear sends) | ok |
| failed edit retry | every 60s while the lane exists | renders fresh state each time | ok |
| new lane announcements | unbounded channel, one entry per lane creation | no | ok |

The open panel is applied once per start and by `router-apply`; it has no retry loop.

State: 5 of 5 ok.

## 3. Lock taken twice or held across slow I/O (2 members)

| Member | Finding | State |
|---|---|---|
| `LanePanels.panels` (tokio mutex) | held across post, history read and edit of one lane, on purpose: it keeps the loop and "Mein Kanal" from posting twice. Every Discord call under it is time bounded (`send_raw_bounded`, `adapter.rest`, history client timeout). `sync` releases it between lanes. A slow call delays other panels; the interaction bridge defers a slow "Mein Kanal" reply after 2s | accepted |
| `LanePanels.new_lanes` (std mutex) | only to take the receiver once | ok |

The new writers take no lock of their own; configuration writes go through the committed writers,
which take `write_gates` before state. No member takes a lock twice.

## 4. State only in memory, lost by restart (5 members)

| Member | Effect of a restart | State |
|---|---|---|
| `tracked` | rebuilt from the database on the first sync | harmless |
| `unconfirmed` (the marker named by the gate manager) | only lets a retry skip the arrival check. No duplicate can come from losing it, because every post reads the lane chat first (`find_posted_panel`), with or without the marker | harmless for duplicates |
| `waiting` | a lane created seconds before the restart gets no automatic panel | open point: "Mein Kanal" posts or adopts it |
| `shown`, `retry_at` | one extra edit after start | harmless |
| `new_lanes` queue | same as `waiting` | open point, see above |

Remaining duplicate risk, with or without restart: the panel is in the lane chat, its row is not
stored and more than 50 bot messages follow before "Mein Kanal" is pressed, or Discord lists an
unclear post only after the next history read.

## 5. Text promising more than the code did

| Text | Finding | State |
|---|---|---|
| rename from a lane panel | "Name wird geändert ... kann ein paar Minuten dauern", goes through the queued writer | ok (test `rename_replies_do_not_claim_the_name_has_changed`) |
| "Mein Kanal" replies | "posted" and "exists" only with a stored row and message link | ok |
| open panel guide | names the owner rules of automatic succession only in the switch-on text | ok |
| "Dein Gesuch landet in 🔎mitspieler-suche" | shown with a greyed button when the forum is not configured | open point, only with the switch on and no forum id |
| main's global interface text about "Owner Claim" | restored verbatim from main, partly outdated against automatic succession | open point, unchanged by these branches |
| four-hash headings in lane panel replies and body | Discord renders only up to three hashes, so the hashes showed as text; main had dropped them | fixed (638adde9), no four-hash string left in user-facing code |

## 6. Unchanged readers of changed writers

| Writer changed | Reader | State |
|---|---|---|
| static router panel writer removed, open panel only with the switch on | `router-apply`, start-up `ensure_panel` | off: writes nothing |
| lane rows written by `LanePanels` | main's `rehydrate_lane_interfaces` | removed; no code on main writes rows with a lane id. With the switch off legacy rows are neither edited nor removed |
| `channel_id` reuse in interface rows | static panel lookup (rows without lane id) | unaffected, the service only reads rows with a lane id |
| `custom_ids` added to the panel message type | history adoption | used only by the two adoption paths |

## 7. Edge values

| Value | empty / missing | zero | unknown / garbled | State |
|---|---|---|---|---|
| `runtime.community.voice_lane_panel_enabled` | off | n/a | config parse rejects a non-boolean | ok |
| lane id in `tv_lane:<id>:<action>` | rejected | rejected | rejected | ok |
| action part of the custom id | rejected | n/a | reply without effect | ok |
| stored open panel id | none stored | treated as an id, edit answers not found, history path follows | ignored | ok |
| LFG forum id | greyed button | n/a | publish answers with an error | see 5 |
| lane member list | no panel | n/a | n/a | ok |
| `guild_id` of a panel row | from the stored row | n/a | n/a | ok |

No new table and no new database column; the multi-server contract tests
(`guild_scope_queries`, `jede_tabelle_steht_in_der_registry`) run in the suites below.

## Recheck after merging main (2026-12-30)

Rechecked against main up to b9a2a939 (main side of `serversync.rs`, `lfg_panel.rs`, `tempvoice/engine.rs`):
the changes move rank names, tiers and rank role ids to the shared ladder in `dl_core::ranks`. Package code
carries no rank name, rank list or rank role id, so nothing to adapt. The switch-off table still holds.
`RANK_GATE_ENABLED` and `voice_lane_panel_enabled` are `false` at the 3b head.

## Gate round 1 on 3b (2026-12-30): readers of raw custom ids

Class: a wrapped custom id (`tv_lane:<lane>:<action>`) or a new id bypasses a list keyed on the plain action.
Pattern: `custom_id ==`, `contains(&custom_id)`, `custom_id.starts_with`, `Matcher::`, `sanitize_interaction_route`.

| Reader | State |
|---|---|
| `component_immediate_defer` (dl-discord `interactions.rs`) | fixed: unwraps the lane prefix, lists `tv_lane_rename_modal` and `tv_panel_post` |
| `modal_immediate_defer` (`dispatch.rs`) | fixed through the same function; its DM special case concerns `tv_prefs_name_limit_modal` only, never lane bound |
| modal openers `tv_rename_btn`, `tv_limit_btn` and the mode button | stay undeferred on purpose, same as the plain ids, covered by the test |
| `InteractionRouter` matcher | exempt: prefix route `tv_lane:` is registered |
| `sanitize_interaction_route` (journey) | exempt: masks the lane id, keeps the action |
| history adoption in `LanePanels` | exempt: parses with the same `parse_lane_action` |

`parse_lane_action` moved to dl-discord, so prefix and parser exist once. Also removed: the unused
`TempVoiceInterface::new` and the `unconfirmed` entry left after the last failed post.
The off-topic refusal without `requires_presence` stays as noted by the gate (low).
