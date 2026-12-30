# Class sweep, package 2 `reliable-lanes` (after merging origin/main 00d321da)

Scope: added non-test lines of `git diff origin/main...HEAD -- rust`. Method: pattern search over those lines, then reading every hit and the engine, router and lurker paths around it. Member count = rows of the class table.

## Class 1: a failed read shown as "nothing there" or "saved"

Pattern: `.ok()`, `is_ok()`, `unwrap_or*`, `if let Ok`, `let Ok(Some`, `Err(_)`, `let _ =`, warn-only writes; in the touched files also every `kv::get`, `kv::set`, `kv::delete`. Members: 20.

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
| `engine.rs` cached limit fallback in raise_lurker_seat | fixed (gate round 1): fresh REST read, a failed read refuses the lurker add |
| `engine.rs` REST timeouts in the lurker paths | ok: logged and repeated by the tick |
| `interface.rs` user preset draft | ok: `TV_PRESET_UNREADABLE` |
| `router.rs` panel_message_id `.ok().flatten()` | fixed (gate round 1): a failed read is an error, nothing is posted |
| `router.rs` panel id write only warned | fixed: error, also after a post |
| `router.rs` edit of the stored panel checked with `is_ok()` | fixed: only a 404 continues, everything else is an error |
| `router.rs` legacy panel ids unreadable | fixed: warning in the apply output, cleanup of the other keys goes on |
| `router.rs` and `lfg_panel.rs` payload format read | fixed: warning in the apply output (the write stays warn-only, nothing reads it for a decision) |
| `lfg_panel.rs` `lane_owner_and_mode` failed read merged with not-a-lane (entry and submit) | fixed: separate texts, retry hint only for the failed read |
| `lfg_panel.rs` save_user_preset warn-only | exempt: remembers the last draft values, no reply promises it |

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

Pattern: in-memory collections and `tracing::warn!` paths without a later caller. Members: 5.

| Member | State |
|---|---|
| Lurker leave that fails | ok: parked row in Postgres, retried by `retry_lurker_cleanups` |
| Pending lurker seat release | fixed (gate round 1): seat flag and lane record in Postgres, the tick reconciles every record to an absolute target, `pending_seats` is gone |
| Seat record that can never be reconciled | ok: dropped when the lane answers 404 or the limit lies outside the values the bot set |
| LFG close_post failure | ok: logged, retried on the next join |
| LFG render hash | ok: cleared before the edit so a partial edit repeats |

## Class 4: a repeat or late event overwriting a newer choice

Pattern: every call of `set_user_limit`, `write_user_limit`, `put_limit`, `limit_locked`, `rename_channel`, `set_channel_category` and every spawned or ticked retry. Members: 6.

| Member | State |
|---|---|
| Lurker seat raise, release, tick | fixed: absolute target (owner limit plus held seats, at most 99) from a fresh read, under the lane write gate |
| Limit modal, Duo/Trio, mode switch, preset load | fixed: all go through `limit_locked`, which notes the chosen limit before the call and drops the seat record after it |
| Preset save while a lurker is present | fixed: stores the owner limit without lurker seats |
| `dl-discord/src/streamer_voice.rs` raises a full lane by one | not in this branch: counts as an outside change when it leaves the recorded range |
| Retried lurker cleanup after the member lurks again | ok: serialized by `lurker_operations`, row re-read, active lurkers skipped |
| `switch_lane_mode` category and name | ok: under the gate (package 1) |
| `refresh_name` rename without gate | not changed by this branch, identical on main; derives the name from current state |

## Class 5: a lock taken twice or held across slow I/O

Pattern: `write_gate`, `lurker_operations` and `state.lock()` with the awaits inside their scope. Members: 4.

| Member | State |
|---|---|
| raise_lurker_seat then abort_lurker | ok: gate is dropped before the abort |
| finish_lurker | ok: never called with the gate held |
| Gate held across REST in the seat paths | ok: read and write bounded by `CLEANUP_TIMEOUT`, no database transaction open across them |
| put_limit under the gate in the raise path | ok: same as main |

## Class 6: text promising more than the code did

Pattern: new or changed reply constants and their send sites. Members: 6.

| Member | State |
|---|---|
| `LURKER_SEAT_PENDING` | fixed: the release is durable now |
| Role removal fails on lurker end said "try again" | fixed: `LURKER_END_DEFERRED_REPLY`, a second click adds nothing |
| `LURKER_END_FAILED_REPLY` and `LURKER_ADD_FAILED_REPLY` | ok: retry hint, the row is still there or nothing was added |
| "Mitspieler suchen" outside a lane and after a mode change | fixed: text without retry hint |
| `####` heading in the rename reply | fixed: `###`; the only other hit is a deliberate test string in `dl-bot` |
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
| owner limit 0, 1, 99 | 0 gets no seat and no record; 1 never becomes 0; target capped at 99 |
| lurker rows from before the migration | hold no seat, their limit is left alone |
| stored panel id that does not parse | treated as absent, as in the LFG twin and on main |
| `ModeSwitch` variants | all handled |

## Integrator pass before gate round 2

Run over `git diff origin/main -- rust` after merging main (69faac86).

- Class 1: 10 remaining pattern hits in added lines, all read: two unparsable ids (table row above), the bounded router fallback, the default highlighted button, REST timeouts mapped to a repeatable failure, `settle_lane_seats` (logged, tick repeats), one test helper.
- Class 3: no in-memory pending state is left; every seat record is listed by `seat_lanes` and visited by the tick.
- Class 4: the only callers of the Discord limit write are `put_limit` (reached through `limit_locked` alone) and `write_seat_limit`, both under the lane write gate.
- New contract from main: every table needs a registry row and every query on a server table names the server. `voice.tempvoice_lane_seats` now carries `guild_id`, is registered as `guild` / `delete`, and all seven new statements restrict on it, including those on `voice.tempvoice_lurkers`. No baseline or exception line added.
- Lurker tests seeded guild 1 while the tick reads the configured guild; all lurker tests now use the configured guild. Production has one guild per engine, so no code change followed.
- The static check then named three unscoped statements added by this branch (`lane_search_conflict`, `set_render_hash`, `park_lurker` with its DELETE). All restrict on `guild_id` now; one baseline line whose query no longer exists is removed, none added.

## After gate round 2 (BLOCK, 0 high, one medium reported three times)

- Class: a periodic write that recognises its own earlier value by a range instead of by the value it wrote. `highest_limit` is replaced by `confirmed_limit` (last value the bot saw or had confirmed) and `pending_limit` (value noted before the Discord write). Any other value counts as an outside change and ends the seat record.
- Members of the class in this branch: seat raise, seat settle, both through `claim_seat` / `note_seat_limits` before the write and `write_seat_limit` after it. The owner path (`limit_locked`) notes `set_limit` first and stays as it was.
- Edges: write rejected (current equals confirmed, pending cleared), write applied without a reply (current equals pending, becomes confirmed), confirmation not stored (same path on the next tick), restart between the steps (all in Postgres).
- Accepted: a write that times out and lands only after a later read counts as an outside change and stays.
- LOW findings 4 to 10 left as they are; none has a new failing scenario beyond the ones listed in the round 1 report.
- Checks: dl-central-db incl. ignored and dl-bot green. Two dl-voice runs failed only with Postgres `53200` (lock memory) while the test setup ran the migrations; no assertion failed. Every run has its own database container, so other suites are not the cause. Suspected: the container keeps the default `max_locks_per_transaction` while many tests of one run migrate at once. A full run at `--test-threads=4` is green, which fits that suspicion but does not prove it.
- Final code: clippy clean with `-A clippy::double_must_use` (the unpinned toolchain now flags code generated by `async_trait` 143 times, also outside this diff; follow-up: pin the toolchain or raise `async-trait`).
