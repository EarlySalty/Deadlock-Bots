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

## D4: Discord HTTP clients are built in `dl-bot`
- Finding: `dl-discord` has `reqwest` only as a dev dependency, and manifests stay untouched.
- Choice: `dl-bot/src/discord_http.rs` builds the timed clients and passes `Http` into `DiscordAdapter::with_clients`, `build_client` and `build_voice_worker_client`.
- Public file uploads use a second client without a total timeout, because clips and recordings can take longer than 60 s. It keeps the 5 s connect timeout. This adds one separate rate limiter for that route.
- Revert: `git revert` of the package commit.

## D5: `deadlock-brain-api-ingest` pool
- Finding: `dl-brain` does not depend on `dl-central-db`, and manifests stay untouched.
- Choice: the binary sets the values of plan section 2.1 directly through sqlx. The unused `BRAIN_API_INGEST` constant is removed, so 14 constants remain.

## D6: Batched ingest needs a database test
- Finding: `dl-brain` has no database test harness.
- Choice: `ingest_payloads` is public, and `dl-community/tests/brain_api_ingest_db.rs` proves counts, snapshot links and catalog rows.

## D7: Image preparation limit
- Choice: `dl-brain` prepares images for at most four turns at once. Before, the admission permit gave the same limit; the preparation now runs before that permit.

## D8: Merge of `origin/main` moves the Discord client factory into `dl-discord` (2026-12-28, supersedes D4)
- Finding: `main` made `reqwest` a normal dependency of `dl-discord` and added its own factory there.
- Choice: one factory in `dl-discord/src/adapter.rs` with the limits of this branch (60 s total, 5 s connect, 90 s pool idle) plus a second client without a total limit for uploads. `dl-bot/src/discord_http.rs` is removed. The upload client also gets the application id, which file followups need.

## D9: Clip erasure statements are not cached (2026-12-28)
- Finding: the clip test `replayed_erasure_removes_a_restored_reason_contract` failed with `08P01`. `REMOVE_REASONS` is one SQL text in both `ERASE_STEPS` (3 binds) and `REPLAY_STEPS` (4 binds). sqlx caches prepared statements by SQL text per connection, so whichever ran second on a connection failed. The code is identical on `origin/main`; it stayed unnoticed because it depends on connection reuse. The other step lists of the workspace have no shared statement.
- Choice: both step loops run with `persistent(false)`.
