# Open work

State: all waves done and pushed, every point of W4-FINAL done, merge gate ALLOW. Results are in `TASK.md`. Verified and ready, deploy pending. No merge, no deploy.

## Left for the maintainer
1. Merge the pull request. If `origin/main` has moved, merge it first and repeat the remote checks and the gate for the merged state.
2. Deploy with the collected deploy after 2027-01-04 and check the services live. The result has not been checked against the live runtime.

## Follow-ups outside this branch
- `dl-central-db`: four privacy registry rows without CHECK or FK support, needs a migration.
- Two load-dependent tests in `dl-squads` and `dl-central-db`, see `TASK.md`.
- `clippy -D warnings` is red on `main` (`double_must_use`, `result_large_err`).
- `StatusPort::resolved_base_name`, its implementation and `status_base_name` have no production caller.
- `bin/seed_scrim.rs` and `dl-reconciliation-candidates.rs` still use `connect_pool`.
- Repeated timeout constants in `dl-ai`, `dl-brain`, `dl-verbinder` and `dl-voice/src/glue.rs`.
- `.sqlx/query-13acbf8a04149d86eb6c04aa3328c0de691ba0dc35dc8fc43e7b222d571d9363.json` is orphaned.
- No test for the cached MCP role path and none for `post_card_for` with a single connection.
- `mcp/public.rs`: parallel misses of the facts cache each compute the facts. Results stay correct, only extra Discord load.

Branch clean-up 2026-12-28: local branch `chore/discord-pr-493-open-items` (`bb0e2a586`) deleted. It was the start branch of the integrator worktree, had no remote and is an ancestor of `perf/discord-bot-optimization`.
