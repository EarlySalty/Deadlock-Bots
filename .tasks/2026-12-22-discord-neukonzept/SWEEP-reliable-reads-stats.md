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
