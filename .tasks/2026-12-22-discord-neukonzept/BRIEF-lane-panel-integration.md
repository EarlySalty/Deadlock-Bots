# Brief: bring package 3 (lane panel) onto main, cut into two branches

You are a leaf worker. Repo Deadlock-Bots. Do the work yourself, start no agents. No gate run, no merge to main, no deploy, no Discord call.

## Goal

Two pushed branches, each compiling and green on its own, ready for its own merge gate:

- 3a `discord-neukonzept/router-open-panel`, on current `origin/main`: the router open panel (`router.rs`, `router/open_panel.rs`) with the serversync parts it needs.
- 3b `discord-neukonzept/lane-panel-main`, on 3a: the lane panel, lane clicks, "Mein Kanal", voice surfaces, MCP parts and the switch.

Together they carry everything `origin/discord-neukonzept/lane-panel` adds. Target per package: clearly under 150,000 bytes for `git diff <base>...HEAD -- rust config assets | wc -c`. If this cut does not compile cleanly, choose a better one and say why. Do not push to or rewrite the existing `lane-panel` branch; it stays as the source.

## Background

PR #494 (voice rework) was cut into three packages. 1 `reliable-reads-stats` and 2 `reliable-lanes` are on main (PRs #496, #497). Both changed in their gate rounds after the cut: honest reads, repairs, lane revisions, durable lurker seats. Package 3 still builds on the state before. A trial merge conflicts in `lfg_panel.rs`, `router.rs` and `tempvoice/engine.rs`; the clean hunks need the same care, since main's rules may be missing in them.

Main's rules win wherever they meet package 3's code. Read first, in `.tasks/2026-12-22-discord-neukonzept/` on main: `REPORT-reliable-reads-stats-fix-1.md` to `-fix-3.md`, `REPORT-reliable-lanes-integration.md`, `REPORT-reliable-lanes-fix-1.md`, `SWEEP-reliable-lanes.md`. On `origin/discord-neukonzept/lane-panel`: `REPORT-three-way-split.md`, `REPORT-voice-panel.md`, `SWEEP-voice-panel-split.md`, the `GATE-voice-panel-split-*.txt` files (findings that must stay fixed). Then ABLAUF.md "What the fixer must know".

## Must keep working

1. `voice_lane_panel_enabled = false` in `config/bot.toml`. With the switch off, a deploy of either branch changes nothing members see: no new message, no edit of an existing message or button, no changed reply. Prove this per visible surface (static panels, router panel, LFG, serversync publishers, start-up tasks) in the report. A text that would change on its own at start goes behind the switch or is listed as an open point.
2. All guarantees of packages 1 and 2 for every new caller: bounded reads with a neutral fallback; no failed read shown as "nothing there" or "saved"; configuration writes only through the committed writers with `LaneState.revision` and `write_gates` (gate before state); an owner limit goes through `note_set_limit` before the Discord call; seat writes only through the seat functions; an outside limit is never overwritten.
3. `RANK_GATE_ENABLED` stays false and lane presets offer no rank.
4. Multi-server contract: every query on a server table restricts on `guild_id`, every new table has a row in `core.guild_table_registry`. The tests `guild_scope_queries` and `jede_tabelle_steht_in_der_registry` decide; do not extend baseline or exception files to get green without a written reason.
5. A click on a panel acts on that panel's channel. Clicks need the member's rights re-checked at entry and at submit.

## Steps

1. You start in a fresh worktree at `origin/main`. Create 3a there. Bring the content over by merge or by path, resolve by meaning.
2. Every test on either side still exists or is replaced by an equal one; list each removed test with its reason.
3. Sweep both whole branch diffs, not only your edits, and record pattern, member count and state per member in `SWEEP-lane-panel.md`:
   - failed read shown as "nothing there" or "saved" (`.ok()`, `unwrap_or*`, `if let Ok`, `Err(_)`, `let _ =`)
   - retry, spawned task or late event that overwrites a newer choice, or a retry without an end
   - lock taken twice or held across slow I/O
   - state only in memory that a restart loses (known: the marker in `tempvoice/lane_panel/service.rs`): make it durable or prove the restart harmless
   - text that promises more than the code did
   - unchanged readers of a changed writer
   - edge values of every new or changed field, parameter, config key (empty, null, zero, unknown, missing) and what each reader does
4. `dl-voice` has no `dl-core` dependency on main. Add it only if used.

## Checks (Rust never compiles directly on this host)

In `rust/`, with `export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`, for each branch:

- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-core -p dl-central-db --all-targets --no-deps -- -D warnings -A clippy::double_must_use` (the `-A` only on the command line; one builder has a stricter toolchain)
- DB tests: `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run deadlock_test -- cargo-slot test -p dl-voice --no-fail-fast -- --test-threads=4` (more threads fail with Postgres 53200); the same without the thread limit for `-p dl-bot` and `-p dl-core`; for `-p dl-central-db` with `-- --include-ignored`. Background, timeout 7200000 ms. "timed out waiting for a free test-db slot" means start again. Check the exit code, never through a pipe to `tail`.
- `$HOME/.cargo/bin/rustfmt --edition 2021 --check --config skip_children=true <file>` per touched file, `git diff --check`, gitleaks.

## Rules that bite here

No code comments, no `.unwrap()` in production code. One git step per shell call; stage own files by name; no force push, no bare stash. Commit messages in English with trailer `Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>`. Push each branch after a verified commit. Commit this brief, the sweep, the report and the package 3 documents from the old branch into the task folder.

## Report

`REPORT-lane-panel-integration.md` in the task folder: result, proof (numbers), own decisions, removed tests, visible changes with the switch off (expected: none), open points. Final message: result, proof, open points, path, at most 15 lines.
