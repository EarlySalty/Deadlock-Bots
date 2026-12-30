# Fix brief: package 1 (`reliable-reads-stats`, PR #496), gate round 1 BLOCK

Worktree: `/home/nathanael/.t3/worktrees/Deadlock-Bots/discord-neukonzept-acco-6458848b32e057e6`, branch `discord-neukonzept/reliable-reads-stats`, code head `450410c8`. Verdict: `GATE-reliable-reads-stats-round-1.txt` in this folder.

## Background

- Purpose of the package: a failed database read or write must never look like "nothing stored" or "saved" (statistics, ranks, tags, status, tracker, voice lanes).
- PR #494 was too large. The Gate-Manager ordered a split into three stacked branches: 1 `reliable-reads-stats`, 2 `reliable-lanes`, 3 `lane-panel` (switch off).
- The split left the read fixes for `tempvoice/engine.rs` and `tempvoice/interface.rs` in package 2. They exist there, written and tested. Package 1 touches both files, so the reviewer rightly blocks on the unfixed twins. This fix moves those fixes forward. It does not invent new ones.

## Task

1. Findings 1 to 23 and 25 to 29: port the matching read handling from `origin/discord-neukonzept/reliable-lanes` (`git show` / `git diff HEAD...origin/discord-neukonzept/reliable-lanes`), including the store functions it needs (`try_lane_tag_filter`, `get_lurker` returning a result, in `store.rs`), the German error texts and the tests that guard these reads. Keep the code as close to package 2 as possible, so that merging package 1 into package 2 stays simple.
2. Take only read and write honesty. Leave package 2's lane rework there (new lane application flow, router, LFG panel, publishing). If a fix depends on the rework, write the smallest equivalent and name it in the report.
3. Finding 24, `dl-voice/src/tracker.rs` (`update_channel`, `opted_out_among`): today an unreadable config or opt-out drops the join event and nothing starts the session later. Before package 1, main went on with the default config and treated a failed opt-out read as not opted out; the second is a privacy problem and must not come back. Required end state: nobody is tracked while the opt-out is unknown, a running session is not dropped, and the channel is processed again by itself once reads work, without a new voice event. Look for an existing periodic or wake mechanism in the tracker first. A retry needs a bound or a natural exit, must survive repeated failure without piling up tasks, and must not start a session for someone who has left meanwhile. The log text must match what the code does. Decide and state from which moment the time counts (the confirmed observation time already exists in the snapshot).
4. LOW 32: log the `delete_anchor` error in `rank.rs`. LOW 31/34/35: remove `status_base_name` and the unread `StatusGlue.tempvoice` field only if packages 2 and 3 do not use them; otherwise leave them. Leave LOW 30 and 33.
5. Class sweep over all files of the package and `store.rs`: every `.ok()`, `unwrap_or*`, `if let Ok`, `let Ok … else`, `Err(_)` on the result of a database read or write, and every store function that swallows the error itself. Record each member as fixed or exempt with a reason in `SWEEP-reliable-reads-stats.md` in this folder. The listed line numbers are examples, not the scope.

## Must keep working

Lane creation, claim and transfer still finish when an optional read fails, unless package 2 decided otherwise. Existing overwrites and bans stay untouched when their source is unreadable. A lane or saved setting is never overwritten with defaults after a failed read. `RANK_GATE_ENABLED` stays false. No new visible texts beyond those in package 2; no config, migration or panel change.

## Checks

From the worktree's `rust` directory, `export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`:

- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`
- `$HOME/.cargo/bin/rustfmt --edition 2021 --check --config skip_children=true <changed files>`, `git diff --check`, gitleaks
- database tests: `bash /tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest-long.sh <worktree> <logfile> -p <crate> --no-fail-fast` for dl-voice and dl-bot in parallel, background, timeout 7200000 ms; dl-community with `--features dl-community/testing` only if that crate changed.

Finally read the whole new diff once against the findings.

## Handover

Commit and push to this branch (add this folder's files explicitly). No merge, no gate run, no deploy, no further agents, no edits on packages 2 or 3. Report: result, proof, open points, path to `REPORT-reliable-reads-stats-fix-1.md` in this folder. Name your own decisions there.
