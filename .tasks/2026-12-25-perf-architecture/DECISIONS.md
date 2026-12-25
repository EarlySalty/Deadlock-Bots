# Decisions

## D1: Remote build route
- Question: how to run non-database clippy, check and test jobs without compiling on v50671.
- Finding: the installed `cargo-slot` falls back to a local slot when ionos is busy (76) or declines (75). A second job from the same worktree triggers that fallback.
- Choice: non-database jobs call the `cargo-remote` binary next to the installed `cargo-slot`, without `--try`, with the same `verify` profile arguments. It waits for a remote slot and exits 75 instead of compiling locally. Database tests keep `test-db-run ... -- cargo-slot test`, which never falls back.
- Deviation: the brief names `cargo-slot` only. The host rule against local compilation takes precedence.
- Revert: none needed, no repository code is affected.

## D2: Verification and commits
- Choice: implementers edit disjoint files in one worktree and do not compile or commit. The orchestrator verifies each wave and commits per package.
- Reason: `cargo-remote` allows one job per workspace, and the synced tree contains every package's edits.

## D3: Workspace formatting
- Finding: `cargo fmt --all -- --check` is red on `origin/main` in 21 files.
- Choice: one mechanical `cargo fmt --all` commit before the waves, separate from every behaviour-relevant commit.
- Reason: the final proof requires a green format check, and later diffs stay free of formatting noise.
- Revert: `git revert` of that commit.
