# Report: `reliable-lanes` integration (package 2 of 3 of PR #494)

## Result

Package 1 from `origin/main` is now in `discord-neukonzept/reliable-lanes` (commit a55fcf47), conflicts resolved by meaning. Main then moved to 12a92c8a (coaching only, no `dl-voice` files); I brought that in too as a second step of my own. Last code commit e9ec23bb, pushed. No PR exists for this branch (#494 has the head `voice-panel-split`). No gate run, nothing sent to main, no deploy.

MERGEPROTOKOLL[MS-1]: 2 Git-Schritte einzeln (origin/main zweimal in den Branch geholt) | Anläufe: 1 | Gate: not run (brief)

## Proof

| Check | State | Result |
|---|---|---|
| clippy `dl-voice`, `dl-bot`, `dl-central-db`, all targets, `-D warnings` | e9ec23bb | exit 0 (only the existing manifest `[lints]` notices) |
| DB tests `dl-voice` | e9ec23bb | 541 passed, 0 failed, 2 ignored |
| DB tests `dl-bot` | e9ec23bb | 668 passed, 0 failed, 11 ignored |
| rustfmt per touched file, `git diff --check` | e9ec23bb | clean |
| gitleaks | conflict files and router fix | no leaks |
| Test inventory against base, branch and main | a55fcf47 | 541 expected, 542 present, none missing; the retry test came afterwards |
| Diff `origin/main...HEAD -- rust config assets` | e9ec23bb | 129466 bytes, below 150000, so no cut analysis |

## Changes beyond conflict resolution

- Router: an unreadable preset no longer costs the member the lane. Join and auto move read it through `bounded_default_preset` (3 attempts, 3 s, as lane creation already did) and then continue with a neutral lane and a `warn`. New tests `router_join_mit_unlesbarer_voreinstellung_baut_trotzdem_eine_lane` and `router_join_wiederholt_eine_einmal_gescheiterte_voreinstellung`.
- Restored package 2's four lurker texts that the resolution had dropped. No new visible text.

## Removed tests

None. `unfinished_lurker_leave_is_finished_by_a_later_tick` keeps its name and was rewritten to drive `retry_lurker_cleanups`, because `retry_lurker_leaves` no longer exists.

## Own decisions

- Kept package 2's lurker parking in Postgres and dropped main's in-memory `pending_lurker_leaves` retry and its button refusal while a leave is pending (mapping below).
- Lurker seat writes run under the lane write gate; the raise re-reads the limit inside it.
- Dropped main's "mode name not saved" text; `ModeSwitch::Partial` covers the case.
- The neutral lane on an unreadable preset uses the built-in preset of the router fallback mode: no intro DM, nothing saved.

## Package 1 lurker guarantees and where they live now

Package 1 had added its own small lurker retry (fix-1, decision 1) as a stand-in for package 2's seat parking; gate round 1 findings 22 and 23 were the failed lurker reads behind it.

| Guarantee on main | Package 2 mechanism | Test |
|---|---|---|
| A failed read is not treated as "not a lurker" on the button (finding 22) | `toggle_lurker` answers `LURKER_UNREADABLE_REPLY` when `guild_lurkers` fails | `unreadable_lurker_state_is_not_reported_as_toggled` |
| A failed read on leave is not lost (finding 23) | the row stays in Postgres, `retry_lurker_cleanups` handles every inactive row, also after a restart | `tick_finishes_a_leftover_lurker_of_a_deleted_lane`, `tick_leaves_an_active_lurker_alone` |
| An unfinished leave is repeated | parked row plus the 60 s tick | `unfinished_lurker_leave_is_finished_by_a_later_tick` |
| The button does not start a second lurk while a cleanup is pending | the button finishes the parked row instead of adding a new one (no refusal text any more) | `original_nick_survives_a_new_lurk_over_a_leftover`, `new_lurker_during_a_pending_release_gets_exactly_one_seat` |
| A repair does not undo the extra seat | the seat is raised through `put_limit` and lowered with `committed`, both under the lane gate | `lurker_seat_is_lowered_once_across_retries`, `seat_retry_leaves_a_limit_the_owner_changed_alone` |

## `dl-core`

`rust/crates/dl-voice/Cargo.toml` has no `dl-core` dependency, neither on the branch nor on main, and `dl-voice` does not use it. Nothing removed, `Cargo.lock` unchanged. Note for package 3.

## Open points

- A pending lurker seat release lives in memory only. A restart in that window leaves the lane limit one too high until the lane is deleted, although the reply promised to release the seat.
- Gate, integration into main and deploy belong to the integrator.

Sweep: `SWEEP-reliable-lanes.md`.

## Against the user's words

- This package covers only the dependability of the voice lanes. The design wishes (embeds, onboarding, start channel, links, logos, website, coaching panel, panel preview) are not part of it and were not touched.
- Ranked gate stays disabled (`RANK_GATE_ENABLED` is false) and the code stays. No new DMs.
- The image of 2026-12-22 11:23 UTC (26781.webp) was not forwarded and not seen; this package did not need it.
- Own limits or numbers added: none. The 3 read attempts and 3 s budget come from package 1.
