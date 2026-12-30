# Fix round 1: reliable-reads-stats (PR #496)

## Result

Base head 450410c8. Findings 1-23, 25-29 (read/write honesty ported from `reliable-lanes`), 24 (tracker) and 32 (log in `rank.rs`) are fixed. Lane rework, router, LFG panel and publishing are untouched. `RANK_GATE_ENABLED` stays false. No config, migration or panel change. No user-visible text that is not already in package 2 or `main` (only log lines are new).

## Proof

- `cargo-slot test -p dl-voice` on the final code: 513 passed, 0 failed, 2 ignored.
- `cargo-slot test -p dl-bot`: 643 passed, 0 failed, 11 ignored. It ran before the final order-only moves and one test line in `dl-voice`.
- `cargo-slot clippy -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings` on the final code: passed.
- rustfmt check, `git diff --check`, gitleaks: clean.
- Class sweep: `SWEEP-reliable-reads-stats.md`.
- First `dl-voice` run had one failure: `owner_ban_batch_kann_paralleles_unban_nicht_ueberschreiben` needed a registered lane, as in package 2. Owner bans now act only on a registered lane with the matching owner; all production callers register the lane first.

## Own decisions and limits

1. Lurker leave: smallest equivalent instead of package 2's seat parking. Unfinished leaves are kept in memory and retried on the existing 60 s tick. Lost on restart. The lurker toggle is refused for that user while their cleanup is pending.
2. Mode switch keeps `Option<String>` (`router.rs` not edited). A failed Discord limit or rename is not reported as a partial switch; that comes with package 2.
3. No `kept_staging_id`, no `LaneApply` or `changed` success texts from package 2.
4. Tracker: retried every 60 s by the existing grace loop, one entry per channel and no extra tasks. No attempt count; the exit is natural: a successful pass, or nobody being in the channel any more (checked before any database read). A permanently broken config therefore warns every minute for each occupied channel. A missing voice snapshot also keeps the channel queued until the cache is back. The per-user opt-out fallback is removed. Session time counts from the first successful pass; the outage gap is not credited. Pending entries are lost on restart.
5. LOW 30 and 33 left as briefed. LOW 31, 34, 35 left: `status_base_name` is used by the engine and by tests of packages 2 and 3, `StatusGlue.tempvoice` is still constructed there.

## Merging package 1 into package 2

`git merge-tree` against `origin/discord-neukonzept/reliable-lanes` reports conflicts in `engine.rs` (19 hunks) and `interface.rs` (4 hunks). Take package 2's side in every hunk. `interface.rs` then equals package 2. In `engine.rs` one auto-merged leftover remains outside the markers and has to be deleted: in `switch_lane_mode`, the second `let mode_name = ...` block (the one returning `Some(MODE_SWITCH_FAILED.to_string())`); it does not compile there.

This was checked on the text level only; the resolved tree was not compiled.

## Compared with the user's words

This package covers only the dependability part of voice (no false "nothing stored" or "saved"). It does not cover the server concept, UI redesign, logo and style, brain knowledge of the server, account linking, promo links, FAQ bot, coaching panel, website design or the ranked gate switch-off (the constant is only left as it is). No new DMs and no new panel.

The user's image of 2026-12-22 11:23 UTC (`26781.webp`, a screenshot of another Discord server, ref c7500d33-4fe9-4be3-b2ff-7b1c9caec9da) was not forwarded to this worker and was not seen.

## Gate learning

Round 1: instance 28, regression 1. Class: a failed database read shown as "nothing stored"; when a branch is split, the read handling of one class moves as a whole. Ledger lines are written.

## Open

No merge, gate run or deploy (excluded by the brief). Nothing is live.
