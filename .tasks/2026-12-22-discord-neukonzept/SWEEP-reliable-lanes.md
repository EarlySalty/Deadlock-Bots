# Class sweep, package 2 `reliable-lanes` (after merging origin/main 00d321da)

Scope: added non-test lines of `git diff origin/main...HEAD -- rust`. Method: pattern search over those lines, then reading every hit and the engine, router and lurker paths around it. Member count = rows of the class table.

## Class 1: a failed read shown as "nothing there" or "saved"

Pattern: `.ok()`, `unwrap_or*`, `if let Ok`, `Err(_)`, `let _ =`. Members: 13.

| Member | State |
|---|---|
| `router.rs` route_router_entry, unreadable preset | fixed: bounded read, then neutral lane (see class 2) |
| `router.rs` run_auto_move, unreadable preset | fixed: bounded read, then fallback mode (see class 2) |
| `router.rs` preferred mode write and label fallback | ok: write failures are answered honestly, the label fallback is cosmetic |
| `lfg_panel.rs` stored message id that does not parse | unchanged from main |
| `lfg_panel.rs` `let Ok(Some)` on panel lookup | ok: generic error reply |
| `lfg_panel.rs` handle_join / open_lane unreadable post | ok: `LFG_ERR_GESUCH_NICHT_LESBAR` |
| `lfg_panel.rs` lane_search_refusal error | ok: error text |
| `lfg_panel.rs` user_owns_tempvoice_lane | ok: returns `None` on an unreadable managed lane |
| `store.rs` user_pref, set_user_pref, default_preset, panel_message_id, delete_panel_message_id | ok: return `Result` |
| `engine.rs` cached limit fallback in raise_lurker_seat | ok: fallback is the value seen just before, under the lane gate |
| `engine.rs` REST timeouts in the lurker paths | ok: logged and repeated by the tick |
| `interface.rs` user preset draft | ok: `TV_PRESET_UNREADABLE` |

## Class 2: an abort that costs the member the lane

Pattern: `return`, `?` and `Err` arms between a join or button and lane creation. Members: 5.

| Member | State |
|---|---|
| Router join with unreadable preset created no lane | fixed: neutral lane, `warn`, no intro DM, no preset save |
| Router auto move with unreadable preset was skipped | fixed: fallback mode, `warn` |
| "Fertig" button with unreadable preset | accepted: visible retry hint, repeatable |
| Router mode button with unreadable preferences | accepted: retry text instead of overwriting auto_join |
| smart_route failure | ok: honest reply |

Both router reads go through `bounded_default_preset` (3 attempts, 3 s), as the lane creation itself already did. Tests: `router_join_mit_unlesbarer_voreinstellung_baut_trotzdem_eine_lane` (permanent failure), `router_join_wiederholt_eine_einmal_gescheiterte_voreinstellung` (one failed read keeps the saved mode).

## Class 3: a state nobody repeats

Pattern: in-memory collections and `tracing::warn!` paths without a later caller. Members: 4.

| Member | State |
|---|---|
| Lurker leave that fails | ok: parked row in Postgres, retried by `retry_lurker_cleanups` |
| Pending lurker seat release | **open**: `pending_seats` is in memory only; a restart while a release is pending leaves the lane limit one too high until the lane is deleted |
| LFG close_post failure | ok: logged, retried on the next join |
| LFG render hash | ok: cleared before the edit so a partial edit repeats |

## Class 4: a repeat or late event overwriting a newer choice

Pattern: every call of `set_user_limit`, `lower_user_limit`, `rename_channel`, `set_channel_category` and every spawned or ticked retry. Members: 5.

| Member | State |
|---|---|
| Lurker seat raise, lower, retry | ok: all under the lane write gate, `committed` after a lowered limit |
| Owner changes the limit while a release is pending | ok: `seat_base` keeps the owner value, `set_limit` clears the pending seat |
| Retried lurker cleanup after the member lurks again | ok: serialized by `lurker_operations`, row re-read, active lurkers skipped |
| `switch_lane_mode` category and name | ok: under the gate (package 1) |
| `refresh_name` rename without gate | not changed by this branch, identical on main; derives the name from current state |

## Class 5: a lock taken twice or held across slow I/O

Pattern: `write_gate`, `lurker_operations`, `pending_seats.lock()` and `state.lock()` with the awaits inside their scope. Members: 4.

| Member | State |
|---|---|
| raise_lurker_seat then abort_lurker | ok: gate is dropped before the abort |
| finish_lurker | ok: never called with the gate held |
| Gate held across REST in the lower path | ok: bounded by `CLEANUP_TIMEOUT` |
| put_limit under the gate in the raise path | ok: same as main |

## Class 6: text promising more than the code did

Pattern: new or changed reply constants and their send sites. Members: 2.

| Member | State |
|---|---|
| `LURKER_SEAT_PENDING` | **open**: the promise is lost if the bot restarts before the retry (same cause as class 3) |
| Limit and rename replies | ok: wording matches what happened, a queued rename says so |

## Class 7: edge values

Pattern: every new or changed field, parameter and column. Members: 6.

| Value | Behaviour |
|---|---|
| channel limit unreadable | lurker add is refused |
| limit 0 (unlimited) | neither raised nor lowered |
| parked channel id 0 | never treated as a real channel |
| original nick empty | nick is restored to none |
| negative ids in the database | error, unreadable reply |
| `ModeSwitch` variants | all handled |
