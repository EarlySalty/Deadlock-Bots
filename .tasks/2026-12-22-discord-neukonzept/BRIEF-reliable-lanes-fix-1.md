# Fix brief: package 2 `reliable-lanes`, gate round 1

Worktree `/home/nathanael/repos/Deadlock-Bots/.claude/worktrees/discord-neukonzept`, branch `discord-neukonzept/reliable-lanes`. Verdict: `GATE-reliable-lanes-round-1.txt` (13 medium findings, 6 causes). Do not merge main in. You are the only writer in this checkout.

## Purpose and history

The branch makes voice lanes keep their state when Discord or Postgres fails for a moment: honest replies, repeats, no lost lane. Read `REPORT-reliable-lanes-integration.md` and `SWEEP-reliable-lanes.md` first, then `git log -L` on each place you change. The integrator had accepted the in-memory seat release as a known gap; that acceptance is withdrawn.

## Causes and the class to fix

**A. The extra lurker seat has no durable truth (findings 4, 5, 7, 8, 12, 13).** The code derives the target from whatever limit is current and keeps the open release in `pending_seats`. Replace this with durable state and an absolute target:

- New migration in `dl-central-db` (check the newest number on `origin/main` first; never edit an applied one): per lurker row a flag that this lurker holds an extra seat, and per lane a record with the owner's limit without lurker seats plus the highest limit the bot may have set.
- Target = owner's limit + number of lurker rows of that lane holding a seat, at most 99. Never `current - 1`. An owner limit of 0 stays unlimited and gets no seat; a bounded owner limit never becomes 0.
- Every limit the owner or the bot sets on purpose (limit modal, Duo/Trio template, mode switch, preset, every other caller of the limit write) wins: record and seat flags of the lane are cleared, later leaves subtract nothing.
- A limit read from Discord that lies outside the values the bot may have set is an outside change: it wins as well.
- The lane record is removed only after Discord confirmed the final limit or the lane is gone. The minute tick works from the database, so a restart at any point (also between parking and the REST call) finishes the release.
- `pending_seats` and `PendingSeat` disappear.
- Rows written before the migration hold no seat.

**B. `RouterInterface` kept the pattern fixed in `LfgPanelInterface` (1, 2, 10, 11).** Unreadable stored panel id, unsaved panel id and a non-404 edit error must end in an error, never in a second panel. Same rules as the LFG twin; share the helper if that is smaller than a copy. Cover the legacy panel ids, the payload format and the startup caller `ensure_panel` too. Search: every `.ok()`, `is_ok()` and warn-only KV write around `kv::` in the touched files.

**C. `handle_publish_lane_start` merges "read failed" with "not a lane" (3).** Not a TempVoice lane or no mode: natural German text that says what is needed, without a retry hint. Failed read keeps the retry text. Check the other callers of `lane_of` that lost an ownership check.

**D. A reply asks for a retry that undoes the result (9).** When the exit is parked, say that the status ends as soon as Discord answers; no call to click again. A click while parked must not make the member a lurker again. Check each lurker reply against what the tick does afterwards. If parking itself failed, a retry hint is right.

**E. `####` in the rename reply (6).** Use a heading level Discord renders.

The LOW items 14 to 16 only if the change is a few safe lines.

## Must keep working

- Join, switch, leave, lane creation, mode switch, claim and owner transfer; two lurkers in one lane, in both leave orders; the same member lurking in a second lane while a row is parked.
- The lane write gate order: never take the gate or `lurker_operations` twice, no database transaction open across a Discord call, REST calls bounded by `CLEANUP_TIMEOUT`.
- A stale cached limit right after a change must not lead to a wrong target.
- Nickname and role restore as they are.
- No new DM, no new panel, no new channel.

## Tests

Guard A with tests against the database: restart between parking and lowering, timeout that Discord applied anyway, owner sets Duo or 1 while a lurker is present, unlimited lane, two lurkers. Guard B, C and D with one test each per behaviour. Do not weaken existing tests; name each changed expectation and why.

## Checks

Per CLAUDE.md through `cargo-slot`: rustfmt on touched files, clippy for `dl-voice`, `dl-bot`, `dl-central-db` (`--all-targets --no-deps -- -D warnings`), then the DB tests for `dl-voice`, `dl-bot` and `dl-central-db`, one call per crate:
`bash /tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest-long.sh <worktree> <logfile> -p <crate> --no-fail-fast` (background, timeout 7200000 ms). Also `git diff --check` and gitleaks.

Before handing back, read your whole diff against the gate-learning section "What fixes break most".

## Hand over

Commit only your files and push the feature branch. Do not run the gate, merge, deploy or apply the migration. Update `SWEEP-reliable-lanes.md` (classes 3, 4, 6 and the router members) and write `REPORT-reliable-lanes-fix-1.md`: result, proof, own decisions, open points.
