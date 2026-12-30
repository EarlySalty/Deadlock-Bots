# Class sweep: reliable-reads-stats, gate round 1

Class: a failed database read or write must never look like "nothing stored" or "saved".

## Search

Over every Rust file changed against the merge base with `origin/main`, plus `tempvoice/store.rs`, test modules excluded:

`\.ok\(\)|unwrap_or|if let Ok|let Ok\(|Err\(_\)|let _ =` (256 hits)

Plus every `pub async fn` in `store.rs` without `Result` in its signature: none left after removing `lane_tag_filter` and changing `get_lurker`.

## Fixed

| Place | Members |
|---|---|
| `tempvoice/engine.rs` | rank preference reads (`owner_rank_anchor`, mode name, lane name, status base name, router and direct lane creation), default preset read, lane state restore before owner backfill, lane persist after creation, owner transfer and claim, category change, base name, tag filter read, tag block set and release, owner ban read and write (retried, at most 3 attempts), source persist on rehydrate, lurker read, write, removal and leave cleanup |
| `tempvoice/interface.rs` | global panel record read, rank gate default, preset open, preset read before every mode button, name/limit and rank write, pending default rank, claim, unban list, rank preference read and write, tag filter read, rename persist |
| `tempvoice/store.rs` | `get_lurker` returns the read error, `lane_tag_filter` removed |
| `tracker.rs` | config read and opt-out read keep the channel pending and are retried every 60 s |
| `rank.rs` | anchor delete error is logged when the rights removal also fails |

## Exempt

| Members | Reason |
|---|---|
| `dl-bot/src/main.rs` (43) | runtime options, environment and config defaults, no database result |
| `dl-community/src/tags.rs` `let _ = events.send` | in-process broadcast, no database |
| `tags.rs` `unwrap_or_default` on `user_tags`, `unwrap_or` on expiry | in-memory cache filled by reads that return errors |
| `tags.rs` cleanup of expired tags | logs the failed read, the next run repeats it |
| `tags_ui.rs` | UI defaults and input validation |
| `glue.rs` (31), `status.rs` `let _ = write!` and `unwrap_or*` | Discord cache, Discord HTTP, JSON and string handling; database reads there return errors before the default applies |
| `stats.rs`, `rank.rs` `unwrap_or*` after `?` | default for "no row", the error leaves through `?` |
| `rank.rs` `is_enabled(..).ok()` and anchor read | logged and shown as "Gerade nicht lesbar" |
| `store.rs` `unwrap_or*` for tag filter, region, rank preference | default for "no row" behind `?` |
| `engine.rs` remaining `let _ =` | Discord writes (nick, limit, role, channel), not database results |
| `engine.rs` remaining `unwrap_or*` | in-memory lane state, config rules, Discord values |
| `engine/reconcile.rs` `Err(_)` | timeouts, each logged and retried by the next cycle |
| `interface.rs` remaining hits | in-memory pending dialog state, input parsing, `owned_lane_of` permission check |

## Integrator sweep before gate round 2

Own run over the whole branch diff (`origin/main...HEAD`), not from the fixer's list: `.ok()`, `if let Ok`, `let Ok(`, `Err(_)`, `let _ =` and `unwrap_or*` on awaited results in every changed Rust file outside test modules, multi-line chains opened by hand, plus every `Err(err) =>` arm in `tempvoice/engine.rs` and the full fix diff of `tracker.rs` and `engine.rs`.

| Members | State |
|---|---|
| Awaited database results in `engine.rs`, `interface.rs`, `tracker.rs`, `store.rs`, `stats.rs`, `status.rs`, `tags.rs` | all handled: error returned, or logged with unchanged state and a retry or an honest reply |
| `rank.rs` `is_enabled(..).ok()` | exempt: logged, shown as "Gerade nicht lesbar" |
| `stats.rs` leaderboard, `u64_to_i64(..).ok()` | exempt: number conversion, the read error has its own reply |
| `glue.rs` `get_member(..).ok()`, `open_dm_channel` | exempt: Discord HTTP, no database |
| `reconcile.rs` `Err(_)` | exempt: timeouts, logged, next cycle repeats |

Missed members: none.

# Class sweep: gate round 2

Class: a fix for an honest read now aborts something essential, or leaves a state nobody repeats.

Search: every added `return`, `?` and `Err` arm in `git diff 450410c8..HEAD -- rust`.

| Member | What a member loses on failure | What repeats it | State |
|---|---|---|---|
| lane creation: rank, preset, mode name | the lane | nothing | fixed: up to 3 reads inside 3 s, then a lane without rank label and preset; a group lane does not read the preset |
| tag deny lifted on leave (`set_tag_block`) | stays locked out of the lane | nothing | fixed: 60 s tick lifts denies of members who are not in the channel; entries of vanished channels are dropped |
| owner transfer on leave | lane without a present owner | nothing | fixed: kept in `repairs`, the tick repeats it while the old owner is still owner and absent |
| `handle_category_changed` | limit, name and min-rank rules of the new category | nothing | fixed: kept in `repairs`, the tick repeats it with the current category |
| owner bans after the 3 attempts | new owner's banned people can join, or old owner's bans stay | nothing | fixed: kept in `repairs`, the tick repeats it; `try_owner_bans` drops stale steps |
| `apply_owner_settings`, region unreadable | English-only filter not updated | panel region button | exempt: no return, bans and tag filter still run |
| `apply_owner_default_preset` | automatic preset or claim name | panel preset and mode buttons | exempt: `claim_owner` still runs `apply_owner_settings`, so bans are not skipped; `adopt_unknown_lane` ran them in `backfill_owner` |
| `restore_stored_lane`, `backfill_owner` | owner of an unknown lane not set yet | next join, claim button | exempt |
| `apply_category_source` from `switch_lane_mode` | mode not stored | honest reply, press again; category event | exempt |
| `refresh_name` | rank in the lane name stays old | only reached through `set_min_rank`, off while `RANK_GATE_ENABLED` is false | exempt |
| `status_base_name` | none | no production caller | exempt |
| `apply_tag_filter`, filter unreadable | filter not applied to a joiner | next join; denies of absent members are lifted by the tick | exempt |
| `claim_owner`, `toggle_lurker`, `switch_lane_mode`, rename, panel | the action | honest reply, press again | exempt |
| `route_new_player`, exclusions unreadable | no beginner rerouting | own lane is created instead | exempt |
| failed `upsert_lane` on creation | the new lane | member joins again | exempt: kept on purpose, an unsaved lane would be orphaned |
| tracker config and opt-out read | session start delayed | 60 s grace loop | exempt |
| lurker leave | seat and nickname cleanup | 60 s tick | exempt |

## Integrator sweep before gate round 3

Read: the whole code diff `920f1027..d6947660`, plus the functions it calls (`try_owner_bans`, `set_tag_block`, `apply_tag_filter`, `on_leave`, `cleanup_lane`).
Question per new path: what does the member lose, who repeats it, and can the repeat act on stale state.

| Path | Check | Result |
|---|---|---|
| `Repair::OwnerTransfer` | same lock as `on_leave`; skipped when the owner changed or is back in the lane | ok |
| `Repair::OwnerBans` | `try_owner_bans` compares step and current owner under its own lock, a removed lane returns `Ok` | ok, exit is success, owner change or lane end |
| `Repair::Category` | reads the current category, not the stored one; unknown lane or foreign category ends it | ok |
| `lift_left_tag_blocks` | same effect as the lift on leave; owner bans win; a failed ban read keeps the entry for the next tick | ok |
| `naming_read` | both reads share one deadline; every failure path returns `None` and warns | ok |
| `lifecycle` | `repairs` is memory only, like `tag_blocked`; lost on restart | accepted limit |

Missed members: none.

## Gate round 3: a repair replays an old event over a newer choice

Class: a repair replays an old event instead of bringing the lane to the state that is valid now.

Search: every `Repair` variant and every deferred or repeated write (`repairs`, `lift_left_tag_blocks`, spawned retry), checked against every writer of lane configuration.

### Repair kinds

| Member | Newer choice it could overwrite | Check at execution time | State |
|---|---|---|---|
| `Repair::Category` | mode, limit, name, min rank set after the failed write | lane revision equals the one seen before the failed write | fixed: dropped with a log line otherwise; a second failure keeps the first revision |
| `Repair::Category` / live category event, own move after a saved switch | the switch itself | stored category already equals the event's category | fixed: the event is ignored |
| `Repair::OwnerTransfer` | new owner, owner back, lane empty or gone | owner still the old one, not in the lane, lane has members | fixed: empty lane keeps the entry, removed lane drops it |
| `Repair::OwnerBans` | newer ban added or lifted, newer owner | `try_owner_bans` reads current owner and current bans | ok, unchanged; removed lane ends the entry |
| `lift_left_tag_blocks` | member is back in the lane | presence re-read under the pair lock right before the lift | fixed |
| every repair of a removed lane | writes to a dead channel | `cleanup_lane` drops repairs and write gate; `queue_repair` refuses unknown lanes | fixed |

### Writers that move the revision

| Writer | Callers | Path |
|---|---|---|
| `set_limit` | panel limit, `switch_lane_mode`, router through `switch_lane_mode` | `put_limit` |
| `set_base_name` | `switch_lane_mode` | `put_base` |
| `set_lane_template` | category change, panel presets, owner default preset | `put_base`, `put_limit`, `put_name` |
| `rename_lane` | panel rename, `switch_lane_mode`, claim name | `put_name` |
| `apply_category_source` | category change, `switch_lane_mode` off-topic | own bump under the gate |
| mode source write in `switch_lane_mode` | panel and router mode switch | own bump under the gate |
| `set_min_rank` | panel rank buttons | `committed` |
| `transfer_ownership`, `claim_owner` | leave, claim | `put_owner` |
| `change_limit` | lurker join and leave (extra seat) | `put_limit`, so a replay does not undo the seat |

Do not move it: tag filter, region, owner bans, `apply_rank_gate` (the category repair does not write them); `adaptive.rs` renames through its own port; rehydrate and lane creation write new or unknown lanes, which have no pending repair; `refresh_name` renames outside the gate, derives the name from the current lane state and is only reached through `set_min_rank`.

### Lock

A per-lane write gate (`write_gates`), held from the revision check to the last write of the repair and by every writer above. Lock order is gate, then state. Unknown lanes get no registered gate. `moderation_operations` was not used: `claim_owner` holds it while calling writers, so covering them with it deadlocks.

## Integrator sweep before gate round 4

Read: the full code diff `31967f5b..ebfebbde` plus `switch_lane_mode`, `retry_repairs`, `on_leave`, `rename_queue.rs` and the event loops. Question per repeat: what may the owner have set between failure and repeat.

| Class | Search | Result |
|---|---|---|
| replay over a newer choice | every `Repair` variant, every caller of `handle_category_changed` | category: revision and stored category checked under the gate; transfer: owner re-read under `moderation_operations`; bans: read the current owner and bans; tag lift: presence re-read under the pair lock. None left. |
| own move in `switch_lane_mode`, event first | event stores defaults before the switch stores its mode | the switch takes the gate afterwards and writes mode, limit and name last; a queued repair of that event is dropped by the moved revision |
| own move, event second | event waits on the gate or arrives later | dropped by revision or by the equal stored category |
| own move, switch save fails | member is told `MODE_NOT_SAVED` | the event or its repair stores the real category |
| gate taken twice in one call chain | all 10 `write_gate` callers | none; `*_locked` and `put_*` never take it, `set_min_rank` drops it before `refresh_name` |
| lock order | gate and state | state is released before waiting on a gate; gate then state everywhere |
| gate held across a slow call | `put_name`, `put_limit`, role batch | renames only write the queue row (`rename_queue::enqueue_or_direct`), so the Discord rename throttle is not under the gate; limit and role writes are bounded HTTP calls |

Accepted limits: a category repair dropped by a newer write leaves the stored category behind the real one until the next category or mode change (before this branch every failed write was lost that way); a live category event that waits behind an owner write is dropped the same way; queue, revisions and gates are lost on restart.

Missed members: none.
