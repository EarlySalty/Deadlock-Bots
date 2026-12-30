# Brief: bring package 2 (`reliable-lanes`) onto main

You are a leaf worker. Repo Deadlock-Bots. Do the work yourself, start no agents. No gate run, no merge to main, no deploy.

## Goal

`discord-neukonzept/reliable-lanes` contains current `origin/main` (package 1, PR #496, is merged there), compiles, all checks are green, and no guarantee of package 1 is lost. Afterwards the branch is ready for its own merge gate.

## Background

PR #494 (voice rework) was cut into three packages: 1 `reliable-reads-stats` (honest reads, repairs; on main), 2 `reliable-lanes` (this one: lane creation, router and LFG rework), 3 `lane-panel` (later). Package 2 was cut from the state before package 1 went through four gate rounds. Package 1 since changed the same functions. Both sides are intentional:

- Package 2's side: what the rework does (new lane flow, router and LFG behaviour).
- Package 1's side: how reads, writes and repeats behave on failure. These rules win over package 2 wherever they meet.

Read first, in `.tasks/2026-12-22-discord-neukonzept/` on main: `REPORT-reliable-reads-stats-fix-1.md`, `-fix-2.md`, `-fix-3.md`, `SWEEP-reliable-reads-stats.md`; on `origin/discord-neukonzept/lane-panel`: `REPORT-three-way-split.md`. Then ABLAUF.md "What the fixer must know".

## Must keep working (from package 1)

1. Lane creation never fails because rank or preset is unreadable: bounded reads (3 attempts, 3 s), then a neutral lane plus `warn`. Package 2's creation path still aborts there: port the rule.
2. A deny set by a failed read is lifted by the 60 s tick; owner bans win; presence is re-read right before lifting.
3. Failed owner transfer, category change and owner bans are queued in `repairs` and repeated.
4. A repair never overwrites a newer choice: `LaneState.revision`, per-lane `write_gates`, lock order gate then state, every configuration writer goes through `put_*`/`committed`. Every NEW writer of lane configuration in package 2 must do the same.
5. A category event whose category is already stored is ignored.
6. `status_base_name` is gone; delete package 2's copy and its test.
7. `RANK_GATE_ENABLED` stays false. No new visible text, DM, config or migration.

## Steps

1. Your worktree must be on branch `discord-neukonzept/reliable-lanes` (it is checked out nowhere else). Keep the branch name.
2. Merge `origin/main` into it as its own command. Expect about 43 hunks in `tempvoice/engine.rs` and 4 in `interface.rs`. Resolve by meaning, not by taking a side. Known trap: a leftover second `let mode_name = ...` block in `switch_lane_mode`.
3. Each test on either side must still exist or be replaced by an equal one; list every removed test with the reason.
4. Sweep the whole branch diff (`git diff origin/main...HEAD`, not only your edits) for these classes and record pattern, member count and state per member in `SWEEP-reliable-lanes.md`:
   - a failed read shown as "nothing there" or "saved" (`.ok()`, `unwrap_or*`, `if let Ok`, `Err(_)`, `let _ =`), including `router.rs` (preferred mode write), `lfg_panel.rs`, `store.rs`
   - an abort that costs the member the lane or leaves a state nobody repeats
   - a repeat, spawned retry or late event that overwrites a newer choice
   - a lock taken twice or held across slow I/O
   - a text that promises more than the code did
   - edge values for every new or changed field, parameter or column (empty, null, zero, unknown variant, missing) and what each reader does with them
5. Check whether the `dl-core` dependency added in `rust/crates/dl-voice/Cargo.toml` is used in this package; if not, remove it and note it for package 3.
6. Measure `git diff origin/main...HEAD -- rust config assets | wc -c`. Above 150,000: report the size and whether a clean cut into engine/store/logic/reconcile first and interface/lfg_panel/router/glue second would compile on its own. Do not cut it yourself.

## Checks (Rust never compiles directly on this host)

In `rust/`, with `export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`:

- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`
- DB tests: `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test -p dl-voice --no-fail-fast`, the same for `-p dl-bot`; in the background, timeout 7200000 ms. "timed out waiting for a free test-db slot" means start again.
- `$HOME/.cargo/bin/rustfmt --edition 2021 --check --config skip_children=true <file>` per touched file, `git diff --check`, gitleaks.

## Rules that bite here

No code comments, no `.unwrap()` in production code. One git step per shell call; stage own files by name; no force push, no bare stash. Commit messages in English with trailer `Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`. Push the branch after each verified commit. Commit this brief, the sweep and the report into the task folder.

## Report

`REPORT-reliable-lanes-integration.md` in the task folder: result, proof (numbers), own decisions, removed tests, open points. Final message: result, proof, open points, path, at most 15 lines.
