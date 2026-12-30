# Rebuild brief: package 1 (PR #496), repair queue after gate round 3

Worktree: this checkout, branch `discord-neukonzept/reliable-reads-stats`, head `31967f5b`. The finding and the Gate-Manager's instruction in full: `GATE-reliable-reads-stats-round-3.txt` (read it first). Earlier briefs, reports and the sweep are next to it.

This is the only round the manager permits. A BLOCK after it takes the repair queue out of this branch.

## Why the code looks like this

- Before this branch a failed database read looked like "nothing stored". Round 1 made reads honest by returning errors. Round 2 found that two of those errors left a member stuck. The round 2 fix (`d6947660`) added `Repair` / `repairs` / `retry_repairs` / `lift_left_tag_blocks`.
- Round 3: `Repair::Category` replays `handle_category_changed` up to 60 s later. If the owner has successfully set a mode, limit or name meanwhile, the replay turns the lane back into a casual lane with limit 8 and another name, without a word. The gate manager did not read the code; confirm the mechanism yourself first.

## Class

"A repair replays an old event instead of bringing the lane to the state that is valid now."

## Rebuild

1. Per lane revision counter in memory. Every successful configuration write moves it: `set_limit`, `set_base_name`, `apply_category_source`, the mode write inside `switch_lane_mode`, owner transfer, claim, preset apply. Bump it in the lowest shared function so that no caller can forget it. List all writers in the sweep, including the ones in `interface.rs`, `adaptive.rs` and `router.rs` that go through the engine. Decide for the direct `port.set_user_limit` calls of the lurker paths too: a replay must not undo the extra seat.
2. `Repair::Category` carries the revision and runs only while it is unchanged; otherwise it is dropped with a log line.
   - Take the revision at the start of `handle_category_changed`, before the failing write. Taking it at enqueue would miss a choice that was saved while the write was failing.
   - Check and replay must not leave a gap in which an owner's choice can land between them. Use an existing lock if one covers all writers without a deadlock; otherwise make the check part of the write. State in the report which one and why.
   - A category event can come from the bot's own move in `switch_lane_mode`. Check the order "switch saved, then its category event fails": the repair must not undo that switch.
   - A repeated failure is queued again with the original revision, never with a fresh one.
3. Go through the other kinds with the same question and write the answer into the sweep:
   - `OwnerTransfer`: owner changed, owner back in the lane, lane empty or gone.
   - `OwnerBans`: `try_owner_bans` already works from the current owner and current bans; check that this holds for Apply and Clear and that a removed lane ends the entry.
   - `lift_left_tag_blocks`: the member may have rejoined between the snapshot and the lift. Re-check presence right before lifting. Owner bans keep precedence.
   - No repair for a lane that no longer exists stays in the list. `cleanup_lane` must drop that lane's repairs.
4. LOW findings named by the manager (`status_base_name` unused, lock across I/O in `dl-community/src/tags.rs`, dropped `delete_anchor` error in `rank.rs`, `apply_rank_gate` partial effect): confirm the state of each in the report. Fix one only if it is a few lines and lies in a function this branch already changed. No other cleanup.

Prefer deleting code over adding it. Aim under 100 net lines outside tests.

## Must keep working

Rounds 1 and 2: failed reads never count as empty; failed writes are never reported as saved; a lane is created even when rank or preset is unreadable; a tag deny is lifted later; a failed owner transfer, category change and owner bans are finished by a later tick when nothing changed meanwhile. No new visible text, DM, panel, config or migration. `RANK_GATE_ENABLED` stays false. No comments, no `.unwrap()` in production. Do not edit `router.rs`. Leave the branch on its base (no main brought in). Stay close to the current structure: package 2 (`reliable-lanes`) is stacked on it.

## Tests

- Category write fails, owner then switches to Ranked successfully, tick runs: mode source, limit and name stay the owner's.
- The same with `set_limit`, and with a rename, in that window.
- Nothing changed meanwhile: the repair runs (existing test, now also assert limit and name).
- A second failure followed by an owner's choice: still dropped.
- Lane removed: no repair left.
- Member back in the channel before the lift: the deny stays.

## Checks and handover

Same commands as in `BRIEF-reliable-reads-stats-fix-2.md`, section "Checks and handover": dl-voice and dl-bot tests on the final code, clippy, rustfmt on touched files, `git diff --check`. If you touch dl-community, test it too.

Skill `gate-learning`: one ledger line, cause `regression`, round 3. Add a section "gate round 3" to `SWEEP-reliable-reads-stats.md`. Commit this brief and the gate file too. Push the branch as its own command. No gate run, no integration into main, no deploy.

Write `REPORT-reliable-reads-stats-fix-3.md`. Final answer: result, proof, open points, path.
