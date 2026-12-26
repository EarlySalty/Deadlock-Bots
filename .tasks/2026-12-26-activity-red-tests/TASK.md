# Eight red dl-activity tests

Goal: each of the eight has a proven cause; `dl-activity` is green because the cause is fixed.
Boundaries: no change to what members see, whom the bot messages or what is stored. No deploy, no merge.
Acceptance: `test-db-run deadlock_test -- cargo-slot test -p dl-activity --features testing --no-fail-fast -- --include-ignored` reports 143 passed, 0 failed.

## Mechanism (reproduced on ee3de6b0d: 135 passed, 8 failed)

| Cause | Tests | Proof |
|---|---|---|
| Test never loads DM suppression keys, the gate fails closed | outbox dispatcher, survey outbox dispatch | `drain/first: DM suppression authority unavailable`; dl-bot loads the keys at startup (70da10e7a) |
| `match_and_enqueue` reads the wall clock, fixtures are fixed at 2026-07-13, candidates turn inactive after 14 days | three lfg_freetext tests | invited `[]` instead of `[1, 2]` |
| Monthly budget only counts inside the 30 day window since 8dc7d2671 | survey wave | invited 2 instead of 1; the seed has a counter without `last_pinged_at` |
| Twitch attribution requires a mapping with owner id and channel since 100b8d891 | analyzer member writer | bucket `personal` instead of `twitch` |
| Opted-out members leave only a hashed marker since ca3d6b3d4 | analyzer opt-out leave | `RowNotFound` in `activity.twitch_invite_members` |

## Why it was possible

The eight tests sit behind `--features testing` (most also `#[ignore]`). Behaviour commits changed gates and schema without running them.

## Why nobody noticed

`cargo test -p dl-activity` runs 55 of 143 tests and reports green. `rust/scripts/check.sh` and CODE-REVIEW.md section 12 use neither the feature nor `--include-ignored`.

## Where else

The same blind spot covers every crate with a `testing` feature or ignored DB tests. That is outside this branch and reported to the orchestrator as an open cause.

Seen on the way, not changed: `load_lookups` swallows query errors with `unwrap_or_default`; production has 103 streamer invite codes without owner id or channel (0 joins since 2026-09-30 affected).
