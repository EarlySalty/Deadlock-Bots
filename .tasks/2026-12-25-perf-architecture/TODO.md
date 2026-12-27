# Open work

State: all waves done and pushed. Every point of W4-FINAL is done except the merge gate. Results are in `TASK.md`, section "Wave status". No merge, no deploy.

## Blocked on a maintainer decision
The merge gate needs a preview of the clip studio pages and builds `dl-bot` locally for it. That does not fit into its 600 s and breaks the rule against local Rust builds until 2027-01-04. Do not start `gate-review` before one of these is chosen:
1. Build the preview on the remote build host (recommended, a change to the shared gate tool on its own branch).
2. Allow one local build.
3. Wait until 2027-01-05.

## How to continue
1. Merge `origin/main` if it has moved, then repeat the remote checks for the merged state.
2. Act on the decision, then run `gate-review --repo <worktree> --base origin/main`.
3. On BLOCK use `gate-learning` with a fresh fixer. On ALLOW report "verified and ready, deploy pending".

## Follow-ups outside this branch
- `dl-central-db`: four privacy registry rows without CHECK or FK support, needs a migration.
- Two load-dependent tests in `dl-squads` and `dl-central-db`, see `TASK.md`.
- `clippy -D warnings` is red on `main` (`double_must_use`, `result_large_err`).
- `StatusPort::resolved_base_name`, its implementation and `status_base_name` have no production caller.
- `bin/seed_scrim.rs` and `dl-reconciliation-candidates.rs` still use `connect_pool`.
- Repeated timeout constants in `dl-ai`, `dl-brain`, `dl-verbinder` and `dl-voice/src/glue.rs`.
- `.sqlx/query-13acbf8a04149d86eb6c04aa3328c0de691ba0dc35dc8fc43e7b222d571d9363.json` is orphaned.
- No test for the cached MCP role path and none for `post_card_for` with a single connection.
