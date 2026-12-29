# Session register

| Package | Thread | Started by | Harness, model | Branch | State |
|---|---|---|---|---|---|
| Clip submissions and admin dashboard | mcp:launch:0260aa489544b7b0d05d38ac60759cbdb79eea4568470c0dc11793a3a0719637 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Opus 5.6 medium | clips/admin-review | finished and live 2026-12-23; one question to the owner stays in that thread |
| Account linking without a friend request (Deadlock-Steam-Bot) | mcp:launch:ebc6a711e86994ae7af29ccd35e90e75c06cbf7b1f78cd3d801d7464f7f92a3c | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Opus 5.6 medium | account-link/no-friend-request | finished, settled; branch pushed @ 77209b8be, not merged: needs current main, link-origin marker, privacy sentence |
| Account linking, second round: current main, link-origin marker, privacy sentence (Deadlock-Steam-Bot) | mcp:launch:12ddfea458fea386305c3f94af9be08f23c103f2c4f3fda3d964e6f5b7745aea | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | account-link/no-friend-request-2 | running since 2026-12-28 |
| Voice panel in the channel chat, first start | thread:delegated-task:...:discord-neukonzept-voice-panel-1 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | none | stopped 2026-12-28 before any edit: `delegate_task` made its worktree in Deadlock-Brain; do not resume |
| Voice panel in the channel chat, second start | mcp:launch:6d9577dbb5afff5878f4a5de296655717cca4e844ef20c77df29741e4a3a909d | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/voice-panel | finished, settled 2026-12-28 @ d9aa93244; integration by the main session |
| Fixes for gate round 1 of package 1 | native subagent `coder` | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/umbau | finished 2026-12-28 @ 0d3e73f9b |
| 3a: onboarding and server guide | mcp:launch:b23d4b712ba7d21bdbc3e655ae685de4f1ccfe2196e61f8736618cf22792c1e3 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/onboarding | running since 2026-12-28 |
| 3b: account linking texts, FAQ, support, coaching, tickets | mcp:launch:8827e5524e9c9dccb206537c50fed947dbcc68600898909667a4b97d105cd600 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/account-link | running since 2026-12-28 |

## Package 1 live (2026-12-28 18:18:46)

Release `6148f1c7b` replaced `412102941` (rollback: `install.sh rollback` plus restart). dl-bot PID 680574, start log without new errors.
The voice panel 1523272810825252944 has the new banner and no rank gate button.
Compass dry run without warnings; draft in the internal log channel, message 1587158255245721842. Waiting for the owner's yes:
1. publish the compass and delete the four old compass messages 1522493015132995594, 1522493017980665996, 1522493020694384661, 1522493032270925875
2. publish the support panel again with the new banner (text and buttons identical). Until then the monthly goal bar does not update, because its refresh compares banner bytes. The cause is fixed on the category banner branch: the refresh now compares only the published text (`support_v2_text_hash`), a changed banner no longer stops it. The key is written by the first support-apply after the deploy, so that apply is part of this deploy; the owner approved the new banners in the existing messages on 2026-12-29.

## Compass and lighter banners live (2026-12-28 19:48:18)

Release `5a53d4243` replaced `14bd25621`, dl-bot PID 2179875 to 2510215. Gate: BLOCK, then ALLOW (0 high, 0 medium).
Compass message 1522493009747382324 edited, the four old messages deleted (owner's yes of 2026-12-28), owner's own Twitch button gone.
Support panel published again with the lighter banner; a dry run afterwards is a no-op. Live images equal the repo files; 19 channel links and 4 web links work.

## Banner test in the Deadlock art style (2026-12-28)

Three choices shown to the owner: current direction, test 1 (gold frame with a painted city), test 2 (slim art deco frame). Nothing replaced; waiting for the choice.
The Codex image tool answers 403 for every prompt since 2026-12-28, so Gemini painted the plates.

## Finding 2026-12-28: two ping roles without a sender

The onboarding options "Streams" (role 1522384962207088773) and "Spielersuche" (role 1411798947936342097) promise a ping. Checked live: neither role is mentioned in the newest 100 messages of deadlock-streamer (1304169815505637458) or of the two mitspieler-suche text channels (1376335502919335936, 1563950781441384458). Control: the role "Patchnotes" shows 17 mentions in patchnotes (1326973956825284628). Both roles are not mentionable. The gap already exists with the current onboarding. Not checked: forum posts (LFG forum) and older messages.

Open decision for the owner, to be asked with the onboarding preview: send the pings, or change the wording. Sending pings reaches real members, so it is not decided here.

## Integration state 2026-12-28, 22:40

| Package | Branch and head | State |
|---|---|---|
| 2 voice panel | `discord-neukonzept/voice-panel` d9aa93244 | merged into umbau, switch stays off, thread settled |
| 3a onboarding and server guide | `discord-neukonzept/onboarding` d53527528 | merged into umbau, thread settled |
| 3b account link panels | `discord-neukonzept/account-link` | worker running, resumed after the usage limit |
| Steam bot | `account-link/no-friend-request-2` | worker running |

Checks on 2d3c995bb: `test-db-run` for dl-voice, dl-bot, dl-core: 634 and 507 passed, 0 failed, all other targets passed. Clippy on the three crates: 0, with the two older lints allowed as in the voice panel report. Nothing of the two packages is visible in Discord before the owner approves the previews: the panel switch is off, onboarding and server guide are written only by their apply endpoints.

## 2026-12-28 24:00, gate round 2 preparation

- Fixer (Sonnet 5.6, high) closed the round 1 findings: `37824d453`, `7e4e1002c`; member lists in `SWEEP-gate-2.md`.
- Integrator sweep over `origin/main...HEAD` with the same search patterns: no further member. "Custom Games" was marked by the fixer and unmarked after a live check: the role is mentionable and was pinged by members, newest 2026-12-12.
- Migration `20261229120000_steam_links_link_origin.sql` comes from the Steam branch `account-link/no-friend-request-2` (f6385e0) and has to be applied before that bot is deployed. Nullable column, no reader in this repository.
- Package 3b finished, branch `discord-neukonzept/account-link` 6ef2ee353, one conflict in `lfg_panel.rs`; merged after this gate.

## 2026-12-29 00:30, gate round 2 start

- Merged origin/main `4cd54c1db` (32 commits, no conflict, no new migration). Main brought its own client timeout for the history request, so the duplicate in `glue.rs` was removed (`b24ed14b3`).
- Tests on `b24ed14b3`: dl-central-db, dl-voice, dl-bot, 1223 passed, 0 failed, 47 ignored. Clippy on the same crates exit 0 with four exceptions (`double_must_use`, `items_after_test_module`, `result_large_err`, `needless_range_loop`); the four `result_large_err` functions in `tempvoice/interface.rs` have the same signatures on main.
- Steam branch: gate round 1 BLOCK (9 blocking). Fresh fixer (Sonnet 5.6, high) runs on `BRIEF-gate-fix-1.md` in the Steam worktree.

## 2026-12-29 00:33, gate round 2: BLOCK

- Six medium findings, two of them the same line, no high. Causes: instance 2, untested 3. Brief for the fresh fixer: `BRIEF-gate-fix-3.md`.

## 2026-12-29 03:10, gate round 3: BLOCK, one rebuild round permitted

- Two medium findings, no high. Causes: instance 2. Brief for the fresh fixer: `BRIEF-gate-fix-4.md`. A further BLOCK splits the voice panel into its own branch.

## 2026-12-29, rebuild for gate round 4

- Fresh fixer (Sonnet 5.6, high) rebuilt surface ownership and the lane permission rules, member lists in `SWEEP-gate-4.md`; thread settled.
- Integrator commit `a583d8145`: with the switch off only serversync writes the central panel.
- Merged origin/main (docs sync, migration `20261229120000`, already applied live).
- Checks on the merged state: `test-db-run` for dl-voice, dl-bot, dl-central-db 1230 passed, 0 failed, 47 ignored; clippy with the four older exceptions exit 0; `git diff --check` and rustfmt on the changed files clean.
- Steam rank fix (`account-link/rank-endpoint`): gate ALLOW in round 2, live as Steam release `7b4cc94` since 04:31, branch removed.

## Split after gate round 4 (2026-12-29)

Round 4 (manager round 1 of 1): BLOCK, 8 distinct findings, all medium (critic-miss 2, instance 6). The Gate-Manager ordered a split:

| Package | Branch | Content | Merge |
|---|---|---|---|
| A | `discord-neukonzept/onboarding-split` | onboarding, server guide, FAQ F15 | after ALLOW, held until the owner has answered the preview, because the FAQ click answer ships with the binary |
| B | `discord-neukonzept/voice-panel-split` | voice panel behind the switch, failed reads fixed as a class | after ALLOW, switch stays off |

`discord-neukonzept/umbau` stays only as the source until both are proven complete.

Lint call used for all packages (in `rust/`, with `PATH=$HOME/.cargo/bin:$PATH SQLX_OFFLINE=true CARGO_REMOTE_JOBSERVER=0`):
`cargo-slot clippy --keep-going -p dl-voice -p dl-bot -p dl-central-db --all-targets --no-deps -- -D warnings -A clippy::double_must_use -A clippy::items_after_test_module -A clippy::result_large_err -A clippy::needless_range_loop`
Test runner: `/home/nathanael/Documents/claude-config/tools/test-db/test-db-run`.
