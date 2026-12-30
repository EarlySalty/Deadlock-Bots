# Fix round 3: reliable-reads-stats (PR #496)

## Result

A repair no longer overwrites a newer choice of the lane owner. No new visible text, DM, panel, config or migration. `RANK_GATE_ENABLED` stays false. `router.rs` untouched. Base unchanged.

1. Each lane has a revision counter. Every configuration write moves it. A category repair carries the revision seen before the failed write and runs only while it is unchanged, otherwise it is dropped with a log line. A second failure keeps the first revision.
2. A category event whose category is already stored is ignored, so the event from the bot's own move cannot undo a saved mode switch.
3. Owner transfer stays queued while the lane is empty. The tag lift re-reads presence right before lifting. A removed lane drops its repairs and write gate. Owner bans already work from the current owner and bans (unchanged).
4. Removed: `status_base_name` (no production caller) and the leftover code comment in `engine.rs`.

Writer list and per-kind answers: `SWEEP-reliable-reads-stats.md`, section "Gate round 3".

## Lock choice

A new per-lane write gate (`write_gates`), held from the revision check to the last write of the repair and by every writer, so check and replay have no gap. Lock order is gate, then state; unknown lanes get no registered gate. The existing `moderation_operations` lock cannot cover this: `claim_owner` holds it while calling writers, so the writers would deadlock on it. The panel rename now goes through the engine (`rename_lane`) instead of the port.

## Proof

- `cargo-slot test -p dl-voice -p dl-bot` on the final code: dl-voice 525 passed, 0 failed, 2 ignored; dl-bot 643 passed, 0 failed, 11 ignored.
- clippy `-p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`: passed.
- rustfmt check on touched files, `git diff --check`, gitleaks on the staged diff: clean.
- New tests: a category repair keeps a later mode switch, limit or name; it stays dropped after a second failure; a category event after a saved switch leaves the switch; a removed lane keeps no repair; a returned member keeps the tag deny; a writer waits on the gate with the state lock free and an unknown lane gets no gate. The existing repair test now also asserts limit and name.

## LOW findings

| Finding | State |
|---|---|
| `status_base_name` unused | deleted with its assert. The stacked branch `reliable-lanes` still has it and a test for it: merge note for the integrator. |
| lock across I/O in `dl-community/src/tags.rs` (`rehydrate`) | still present, added by this branch. My reading: it keeps a concurrent tag write from being overwritten by a stale snapshot. Not changed. |
| dropped `delete_anchor` error in `rank.rs` | no longer dropped: the result is returned and handled by the callers. |
| `apply_rank_gate` partial effect | unchanged: if saving the anchor fails after the overwrites, the error is returned and the overwrites stay. The path is off while `RANK_GATE_ENABLED` is false. |
| code comment in `engine.rs` | removed. |

## Own decisions and limits

1. Ignoring a category event whose category is already stored also applies to live events, not only to repairs.
2. A dropped category repair leaves the stored category behind the real one; the new category's rules are then not applied to this lane.
3. A live category event that waits behind an owner write is dropped the same way.
4. Lurker join/leave, minimum rank, claim and owner transfer also move the revision, so any of them drops a pending category repair.
5. Owner transfer is kept while the lane has no members; category repairs run first in a tick so a transfer does not drop them.
6. The gate is per lane and held across the Discord writes of that lane.
7. Repairs, revisions and gates live in memory and are lost on restart.
8. A category repair whose channel category cannot be read is dropped (behaviour from round 2).
9. 111 net production lines (engine.rs 101, reconcile.rs 11, interface.rs -1); the brief aimed under 100.
10. One concurrency test checks that a writer waits on the gate without holding the state lock. No test interleaves a running repair with an owner write; the other tests check the revision rule with sequential calls.

## Compared with the user's words

This package covers only the dependability part of voice. It does not cover the server concept, UI redesign, logo and style, brain knowledge of the server, account linking, promo links, FAQ bot, coaching panel, website design or the ranked gate switch-off. No new DMs and no new panel. The image of 2026-12-22 11:23 UTC (ref c7500d33-4fe9-4be3-b2ff-7b1c9caec9da) was not forwarded and not seen.

## Gate learning

Round 3: regression 1. Ledger line written.

## Open

- Limit 2 above (stored category stays behind after a dropped repair).
- Not verified: a live category event from the bot's own move that arrives before the switch has stored its mode.
- No gate run, integration into main or deploy (excluded by the brief). Nothing is live. A further BLOCK takes the repair queue out of the branch.
