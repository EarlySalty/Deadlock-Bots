# Split PR #494 into three stacked packages

## Why
The Gate-Manager stopped `discord-neukonzept/voice-panel-split` and ordered a split
(`GATE-voice-panel-split-manager-stop.txt`). About 600 KB of diff was too large to review whole.
Rounds 1 to 4 had verdicts (all BLOCK). The run on `c84969f67` started no reviewer: the round cap
fired first, so the round 4 fixes in `4a1ebda7a` are still unreviewed.
The history looks reset to the manager because the old worktree `discord-neukonzept-voic-00ca826356f36adb`
disappeared and the same branch was checked out in `discord-neukonzept-acco-6458848b32e057e6`.
Nobody reset a counter; the rounds are in the `GATE-voice-panel-split-*` files here.

## Goal
Three branches, each compiling and tested alone, stacked in this order:

| Branch | Base | Content |
|---|---|---|
| `discord-neukonzept/reliable-reads-stats` | `origin/main` | Error handling in `tracker`, `stats`, `status`, `rank`, `dl-community/tags*`, and what they need in `glue`, `store`, `main.rs` |
| `discord-neukonzept/reliable-lanes` | the first | Error handling and lurker rework in `tempvoice/engine`, `reconcile`, `store`, existing parts of `interface`, `lfg_panel`, `router`, `glue` |
| `discord-neukonzept/lane-panel` | the second | Lane panel, `lane_clicks`, `open_panel`, `my_lane`, `voice_surfaces`, the switch, serversync and `mcp/public` parts |

Reason for the order: the panel uses the `Result` reads of the rework. Porting it back to the old
signatures would bring back the defect class that blocked four rounds.

## Acceptance
1. `git diff <lane-panel> c84969f67 -- rust config assets` shows only the removed comment in `engine.rs:2014`.
   This is a cut, not a rewrite. No behaviour, text or name changes against `c84969f67`.
2. Packages one and two mention no `lane_panel`, `lane_clicks`, `open_panel`, `my_lane` and no switch.
   Where the old commit replaced a static panel by the lane panel, they keep the behaviour of `origin/main`.
3. No transitional code that exists only for the split, unless it cannot be avoided; list each case.
4. Tests sit in the package whose code they check. No test is lost.
5. Code diff per package well under 150 KB where a sensible cut allows it; report the sizes. If package
   two is far above, propose a further cut instead of doing it.
6. Per branch: `rustfmt` check, clippy `-D warnings`, tests of the touched crates, `git diff --check`, gitleaks.

## Never
Merge, run the gate, deploy, push to `main`, touch the branches `voice-panel-split` or `account-link`,
force push, or start further agents.

## How
Work only in `/home/nathanael/.t3/worktrees/Deadlock-Bots/discord-neukonzept-acco-6458848b32e057e6`,
one branch after the other, small commits, push each branch once it is verified.
Start from the final state of each file and take out what belongs to a later package;
do not replay the old commits, they mix both topics.
Commands (own Bash call, literal `cd` into the worktree's `rust`, no /tmp path in it):
`export PATH=$HOME/.cargo/bin:$HOME/.local/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`, then
`cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings`.
`dl-community`: clippy `--lib --no-deps`, tests with `--features dl-community/testing`.
rustfmt: `rustfmt --edition 2021 --check --config skip_children=true <file>`.
DB tests only: `/tmp/claude-1000/-home-nathanael-repos-Deadlock-Brain/04a438f5-6742-4279-9717-69c6ec10c69a/scratchpad/dbtest-long.sh <worktree> <logfile> -p <crate> --no-fail-fast`
in the background with timeout 7200000 ms. Commit trailer: `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>` only if you are that model, else your own.

## Report
`.tasks/2026-12-22-discord-neukonzept/REPORT-three-way-split.md` on the last branch: per branch head SHA, size,
file list, check results with numbers, transitional code, open points. Reply with result, proof, open points, path.
