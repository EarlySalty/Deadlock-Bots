# Report: `reliable-lanes` integration (package 2 of 3 of PR #494)

## Result

`origin/main` with package 1 is merged into `discord-neukonzept/reliable-lanes` (merge commit a55fcf47), conflicts resolved by meaning, branch pushed. Main moved afterwards to 12a92c8a (coaching only, no `dl-voice` files); that was merged cleanly as well. No gate run, no merge into main, no deploy.

## Proof

| Check | Result |
|---|---|
| clippy `dl-voice`, `dl-bot`, `dl-central-db`, all targets, `-D warnings` | exit 0, also on the state with the coaching merge (only the existing manifest `[lints]` notices) |
| DB tests `dl-voice` (a55fcf47) | 540 passed, 0 failed, 2 ignored |
| DB tests `dl-bot` (a55fcf47) | 668 passed, 0 failed, 11 ignored |
| rustfmt per touched file, `git diff --check` | clean |
| gitleaks on the resolved files | no leaks |
| Test inventory against base, branch and main | 541 expected, 542 present, none missing |
| Diff `origin/main...HEAD -- rust config assets` | 127754 bytes, below 150000, so no cut analysis |

The first `dl-voice` run got no test database slot and was started again. The `dl-bot` run on the final state with the coaching merge is recorded at the end of this file.

## Changes beyond conflict resolution

- Router: an unreadable preset no longer costs the member the lane (join and auto move now build a neutral lane with a `warn`). New test `router_join_mit_unlesbarer_voreinstellung_baut_trotzdem_eine_lane`.
- Restored package 2's four lurker texts that the resolution had dropped. No new visible text.

## Removed tests

None. `unfinished_lurker_leave_is_finished_by_a_later_tick` keeps its name and was rewritten to drive `retry_lurker_cleanups`, because `retry_lurker_leaves` no longer exists.

## Own decisions

- Kept package 2's lurker parking in Postgres and dropped main's in-memory `pending_lurker_leaves` retry and its toggle refusal while a leave is pending.
- Lurker seat writes run under the lane write gate; the raise re-reads the limit inside it.
- Dropped main's "mode name not saved" text; `ModeSwitch::Partial` covers the case.
- The neutral lane on an unreadable preset uses the built-in preset of the router fallback mode: no intro DM, nothing saved.

## `dl-core`

`rust/crates/dl-voice/Cargo.toml` has no `dl-core` dependency, neither on the branch nor on main, and `dl-voice` does not use it. Nothing removed, `Cargo.lock` unchanged. Note for package 3.

## Open points

- A pending lurker seat release lives in memory only. A restart in that window leaves the lane limit one too high until the lane is deleted, although the reply promised to release the seat.
- Gate, merge into main and deploy belong to the integrator.

Sweep: `SWEEP-reliable-lanes.md`.

## Against the user's words

- This package covers only the dependability of the voice lanes. The design wishes (embeds, onboarding, start channel, links, logos, website, coaching panel, panel preview) are not part of it and were not touched.
- Ranked gate stays disabled (`RANK_GATE_ENABLED` is false) and the code stays. No new DMs.
- The image of 2026-12-22 11:23 UTC (26781.webp) was not forwarded and not seen; this package did not need it.
- Own limits or numbers added: none. The 3 read attempts and 3 s budget come from package 1.
