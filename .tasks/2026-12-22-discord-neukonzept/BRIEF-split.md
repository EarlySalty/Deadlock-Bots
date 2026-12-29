# Brief: split `discord-neukonzept/umbau` into two branches

Role: leaf worker. You run in your own T3 worktree. The Gate-Manager ordered this split after gate round 4. Source commit: `359e4e72d`, base: `origin/main`. Never touch the worktree `/home/nathanael/repos/Deadlock-Bots/.claude/worktrees/discord-neukonzept`; another worker edits it. Do not run the gate, do not merge to main, do not deploy.

Build both from `origin/main` as content patches. Do not split by whole commits: `37824d453` and `7e4e1002c` touch both areas.

## Package A, branch `discord-neukonzept/onboarding-split`

- `rust/bin/dl-bot/src/serversync/onboarding_build.rs`, `serverguide_build.rs`, and in `serversync.rs` only the onboarding and server guide hunks with their tests.
- Docs: `BRIEF-onboarding.md`, `CONFIG-onboarding-guide.json`, `REPORT-onboarding.md` in the task folder, and `WORKFLOW.md` (replace the commit hash in the two notes by plain words, the hash will not be on main).
- New: the FAQ answer F15 no longer repeats the guide steps. In `assets/faq_texts.toml` and `FAQ_ANSWER_F15` in `faq_publish.rs` replace the first two sentences after the heading ("Folg einfach ... ohne Zeitdruck.") by exactly: `Folg einfach dem Server-Guide oben im Kanalbaum, Schritt für Schritt und ohne Zeitdruck.` Leave the rest as it is.

## Package B, branch `discord-neukonzept/voice-panel-split`

Everything else: all of `rust/crates/dl-voice`, `config/bot.toml`, `rust/Cargo.lock`, `rust/bin/dl-bot/src/main.rs`, `supporter/roles.rs`, `voice_ux_publish.rs`, `dl-core`, the `voice_lane_panel_enabled` hunks of `serversync.rs` with their tests, and the remaining docs of the task folder.

Shared helpers or test fixtures in `serversync.rs` go to the branch that needs them. If both need one, say so in the report.

## Acceptance

1. A's diff against `origin/main` has no hit for `voice_lane_panel`, `voice_surfaces` or a path below `rust/crates/dl-voice/`.
2. Merging A and B onto `origin/main` in a throwaway branch gives the same tree as `359e4e72d`, except F15 and the two `WORKFLOW.md` notes. Show the remaining `git diff --stat`. Delete the throwaway branch.
3. Each branch alone: `cargo-slot clippy` for `dl-bot` (B also `dl-voice`) with the flags from `REGISTER.md`, and `test-db-run deadlock_test -- cargo-slot test -p dl-bot`. B's `dl-voice` tests are run later by another worker.
4. `rustfmt --check` on changed files and `git diff --check`.

Push both branches. Leave your worktree on `discord-neukonzept/onboarding-split`, clean. Report: result, proof, open points, both SHAs, worktree path.
