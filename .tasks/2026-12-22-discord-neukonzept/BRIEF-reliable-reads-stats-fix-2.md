# Fix brief: package 1 (PR #496), gate round 2

Worktree: this checkout, branch `discord-neukonzept/reliable-reads-stats`, head `920f1027`. Findings in full: `GATE-reliable-reads-stats-round-2.txt`. Round 1 brief, report and sweep are next to it.

## Why the code looks like this

Before this branch a failed database read looked like "nothing stored". Fix round 1 replaced that by returning the error. In two places it went too far: an optional read now blocks something the member needs, and nothing repeats the attempt.

Round 1 rejected these, so do not go back to them:
- `get_default_preset(..).ok().flatten()` without a log line (saved name and limit silently lost).
- A failed `rank_pref` read replaced by the rank from the member's roles, stored as base name (wrong rank label).

## Class

"A fix for an honest read now aborts something essential, or leaves a state nobody repeats."

## Finding 1: lane creation (`create_lane_inner`, `create_router_lane_inner`)

Rank and preset only decide name, limit and minimum rank. The member must get a lane.
- Repeat these reads briefly inside one small total time budget (a few seconds, `tokio::time::timeout`, because the pool wait alone can be long). Bounded attempts.
- Still unreadable: create the lane with a neutral mode or prefix name without any rank label, and the normal limit. Log a `warn` that names the user id and what was left out.
- For `RouterLaneEntry::Group` the preset is never used: do not read it.
- `switch_lane_mode`, rename and the panel keep returning the error: the member gets an honest reply there and can press again.
- A failed `upsert_lane` keeps removing the new channel: an unsaved lane would be orphaned after a restart. Do not change it.

## Finding 2: tag block after leave

- On the existing 60 s tick (next to `retry_lurker_leaves`) lift the blocks in `tag_blocked` whose member is not in that channel, through `set_tag_block(.., false)`. That is the rule the leave path already follows, so no second pending list is needed. Members still in the channel keep their block. Owner bans keep precedence. Entries of lanes that no longer exist must disappear, not be retried for ever.

## Sweep the class

Go through every new early return in `git diff 450410c8..HEAD -- rust` (owner transfer on leave, `restore_stored_lane` / `backfill_owner`, `handle_category_changed`, `apply_owner_settings`, `apply_owner_default_preset`, `apply_category_source`, `refresh_name`, tracker). For each, write into `SWEEP-reliable-reads-stats.md` what the member loses and which event or tick repeats it. Where the answer is "nothing" and it hurts a member, fix it in the smallest way. Check in particular that an unreadable value in `apply_owner_settings` or the default preset does not skip the owner bans, and that a failed owner transfer does not leave a lane without a present owner and without a repeat.

## Must keep working

No false "nothing stored" or "saved"; round 1 tests; no new visible texts, DMs, panels, config or migrations; `RANK_GATE_ENABLED` stays false; no comments; no `.unwrap()` in production. Smallest change, aim under 150 lines outside tests. Leave the branch on its current base (no main brought in). Do not edit `router.rs`.

## Tests

One per finding, plus one per twin you fix: preset and rank table unreadable during creation gives a lane without rank label; ban read fails on leave, recovers, the tick lifts the deny; an owner-banned member stays denied.

## Checks and handover

`export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`. Compile only through `cargo-slot`. DB tests: `bash /tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest-long.sh <worktree> <logfile> -p <crate> --no-fail-fast` in the background with timeout 7200000. Run dl-voice and dl-bot on the final code, clippy `--keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`, rustfmt check on touched files, `git diff --check`.

Follow the skill `gate-learning`: one ledger line per finding; both are `regression`. Commit this brief and the gate file too. Push the branch as its own command. No gate run, no integration into main, no deploy.

Write `REPORT-reliable-reads-stats-fix-2.md`. Final answer: result, proof, open points, path.
