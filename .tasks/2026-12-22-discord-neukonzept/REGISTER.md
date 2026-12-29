# Session register

| Package | Thread | Started by | Harness, model | Branch | State |
|---|---|---|---|---|---|
| Clip submissions and admin dashboard | mcp:launch:0260aa489544b7b0d05d38ac60759cbdb79eea4568470c0dc11793a3a0719637 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Opus 5.6 medium | clips/admin-review | finished and live 2026-12-23; one question to the owner stays in that thread |
| Account linking without a friend request (Deadlock-Steam-Bot) | mcp:launch:ebc6a711e86994ae7af29ccd35e90e75c06cbf7b1f78cd3d801d7464f7f92a3c | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Opus 5.6 medium | account-link/no-friend-request | finished, settled; branch pushed @ 77209b8be, not merged: needs current main, link-origin marker, privacy sentence |
| Account linking, second round: current main, link-origin marker, privacy sentence (Deadlock-Steam-Bot) | mcp:launch:12ddfea458fea386305c3f94af9be08f23c103f2c4f3fda3d964e6f5b7745aea | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | account-link/no-friend-request-2 | running since 2026-12-28 |
| Voice panel in the channel chat, first start | thread:delegated-task:...:discord-neukonzept-voice-panel-1 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | none | stopped 2026-12-28 before any edit: `delegate_task` made its worktree in Deadlock-Brain; do not resume |
| Voice panel in the channel chat, second start | mcp:launch:6d9577dbb5afff5878f4a5de296655717cca4e844ef20c77df29741e4a3a909d | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/voice-panel | running since 2026-12-28, based on 9a9ba0c03 |
| Fixes for gate round 1 of package 1 | native subagent `coder` | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/umbau | finished 2026-12-28 @ 0d3e73f9b |
| 3a: onboarding and server guide | mcp:launch:b23d4b712ba7d21bdbc3e655ae685de4f1ccfe2196e61f8736618cf22792c1e3 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/onboarding | running since 2026-12-28 |
| 3b: account linking texts, FAQ, support, coaching, tickets | mcp:launch:8827e5524e9c9dccb206537c50fed947dbcc68600898909667a4b97d105cd600 | d9337aa7-6049-4e40-96af-51cf1c38814a | claudeAgent, Sonnet 5.6 high | discord-neukonzept/account-link | running since 2026-12-28 |

## Package 1 live (2026-12-28 18:18:46)

Release `6148f1c7b` replaced `412102941` (rollback: `install.sh rollback` plus restart). dl-bot PID 680574, start log without new errors.
The voice panel 1523272810825252944 has the new banner and no rank gate button.
Compass dry run without warnings; draft in the internal log channel, message 1587158255245721842. Waiting for the owner's yes:
1. publish the compass and delete the four old compass messages 1522493015132995594, 1522493017980665996, 1522493020694384661, 1522493032270925875
2. publish the support panel again with the new banner (text and buttons identical). Until then the monthly goal bar does not update, because its refresh compares banner bytes. The cause is fixed on the category banner branch: the refresh now compares only the published text (`support_v2_text_hash`), a changed banner no longer stops it. The key is written by the first support-apply after the deploy, so that apply is part of this deploy; the owner approved the new banners in the existing messages on 2026-12-29.
