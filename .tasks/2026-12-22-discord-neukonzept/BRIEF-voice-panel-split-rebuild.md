# Rebuild brief: voice-panel-split after gate round 3 (BLOCK, one rebuild round permitted)

Role: fresh fixer, leaf worker. Worktree `/home/nathanael/.t3/worktrees/Deadlock-Bots/discord-neukonzept-voic-00ca826356f36adb`, branch `discord-neukonzept/voice-panel-split`. Work only there. Start no subagents. New commits, no amend, no force push, push the branch. The integrator runs the gate, merge and deploy.

This is the only permitted round. If it blocks again the branch is split. Rebuild the two mechanisms; do not add another guard around them. Read `GATE-voice-panel-split-round3.txt` in this folder first (full findings and the Gate-Manager's reasoning).

## Background
The branch adds the lane panel "Mein Kanal" for temporary Discord voice lanes behind `voice_lane_panel_enabled` (off at deploy). It also made reads honest: a failed read must never count as "nothing stored". Two earlier fix rounds closed reported sites one by one. Round 3 found a config getter that still cannot say "read failed", and a cleanup that keeps a row "for a retry" nobody performs, and whose first failure skips the other steps.

A lurker is a voice member who joined a full lane as a spectator: the bot gives a role, raises the lane limit by one seat and renames the member to a "Lurker" nickname. Ending it takes back all three and deletes the row holding the original nickname.

## Rebuild 1: lurker cleanup
Places: `rust/crates/dl-voice/src/tempvoice/engine.rs` (`cleanup_lurker_on_leave` about 2274-2297, `member_nick` about 2108, end branch of `toggle_lurker`), `reconcile.rs`.
- Role removal, seat release (limit) and nickname restore are attempted independently. Failures are collected and logged; one failure never skips another step.
- Permanent errors (member gone, role or channel gone) count as done. Classify by structured error, not by text.
- Delete the row only when every step succeeded or is moot.
- Seat release must happen at most once per lurker across retries: a retry must not lower the limit again.
- `reconcile.rs` gets a real retry that reads leftover lurker rows, including rows whose channel no longer exists, and finishes role and nickname. It must not touch a member who is still an active lurker in that lane. It runs on the existing tick, no hot loop.
- `member_nick` must never store a "Lurker" nickname as the original while a leftover row exists; use that row's original.
- `toggle_lurker` ending uses the same single function.

## Rebuild 2: tracker config
Places: `tracker.rs` `config()` (about 221), `stats.rs` 368-395, `status.rs` about 576.
- `config()` returns a `Result`. Defaults only when the key is proven absent.
- The admin command path aborts on a read error with a natural German message and neither writes nor caches.
- Read-only callers decide explicitly and never persist or cache a fallback.
- `party_rows_for_steam_ids` and `party_rows_for_party_ids` belong to the same class.

Class sweep: every read in the files of `git diff --name-only origin/main...HEAD` whose failure becomes a default or empty value and can reach a write, a cache or a Discord change. Patterns: `unwrap_or`, `unwrap_or_default`, `.ok()`, `Err(_)`, `if let Ok`, `let Ok(`, `_ =>` on a `Result`, and functions returning `bool`, `Option`, `Vec` or a struct whose body swallows an error. Follow each reader to all callers. Second class: every early `return` or `?` between independent cleanup steps, and every "row stays for a retry": name the code that performs it.

## Cheap fixes
- remove the unused `dl-core` dependency in `rust/crates/dl-voice/Cargo.toml:17` (and the lock entry)
- remove the uncalled `StatusGlue::resolved_base_name` (`glue.rs` about 1866)
- correct `SWEEP-voice-panel-split.md:163`, `REPORT-voice-panel.md:379` and `:633` to the rebuilt behaviour

Leave as is (own backlog): `tags.rs:124`, `tags.rs:141`, `lane_panel/service.rs:305-309`.

## Must keep working
- Switch off: behaviour as on main except the deviations listed in `DECISIONS.md` and `REPORT-voice-panel.md`.
- Successful lurker flow: role, nickname, limit exactly as at the merge base. Without the extra seat nobody becomes a lurker.
- Existing German texts stay. New ones are natural German with real umlauts, no dashes as sentence breaks.
- No new migration (if the row truly cannot carry the needed state without one, stop and report). No code comments, no `.unwrap()` in production paths.

## Tests and proof
Tests for: role removal fails but nickname and seat are still done; retry on the tick finishes a leftover row, also with the channel gone; the seat is released once across two attempts; the original nickname survives a rejoin; the admin command with a failing config read writes nothing.
Checks (nothing compiles on this host): `export PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`. `cd` literally into the worktree's `rust` and do not mention `/tmp` in a cargo command.
- `rustfmt --edition 2021 --check --config skip_children=true <changed files>`
- `cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings -A clippy::double_must_use -A clippy::items_after_test_module -A clippy::result_large_err -A clippy::needless_range_loop`; if dl-community changed, also `-p dl-community --lib --no-deps`
- DB tests: `bash /tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest-long.sh <worktree> <logfile> -p dl-voice --no-fail-fast`, and the same for `dl-bot` (and `dl-community` with `--features dl-community/testing` if touched)

Read your full diff once more against both classes before handing over.

## Report
Update `SWEEP-voice-panel-split.md` with a section "Round 3 rebuild": per class the pattern, member count, each member fixed or exempt with a concrete reason, new German texts. Commit this brief and the gate text with it. Final message: result, proof, open points, path.
