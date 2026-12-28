# Member lists for gate round 2

Scope searched: `git diff origin/main...HEAD` and the files it touches. Brief: `BRIEF-gate-fix-2.md`.

## A. An onboarding answer promises a ping nothing sends

Search: every `description` in `INTENT_ANSWERS` and `INTEREST_ANSWERS` that starts with `Ping`. 4 members.

| Answer | Sender | Result |
|---|---|---|
| Spielersuche | none found in code; REGISTER 2026-12-28: no mention in the newest 100 messages of the two search channels | marked, blocks the apply |
| Patchnotes | REGISTER 2026-12-28: 17 mentions in the patchnotes channel, sent by the patchnotes bot | not marked |
| Streams | none found in code; REGISTER 2026-12-28: no mention in the newest 100 messages of the streamer channel | marked, blocks the apply |
| Custom Games | members ping the mentionable role by hand: 2 mentions in the newest 100 messages of `custom-games-chat` 1412411665713987635, newest 2026-12-12 (measured 2026-12-29) | not marked |

`CUSTOM_GAME_PING_EXCEPTION_ROLE_IDS` in `dl-server-as-code/src/rules.rs` is a channel permission exception, not a sender.

The mark is the field `ping_without_sender` in the answer table. The builder adds one blocker per marked answer, the preview still renders all answers, and `onboarding_apply` checks the same rule again for a stored preview, before any Discord request (test `onboarding_apply_refuses_a_ping_nothing_sends`). No text changed and no sender built.

Silent drop of extra roles and channels (`Answer::covers`): the builder now adds a warning that names the dropped role and channel IDs, like the other drop warnings. Ranks are not affected, the rank question is copied unchanged.

## B. A reply claims success for queued work

Search: every caller of `rename_channel`, `enqueue_or_direct` and `set_lane_template`, plus the reply text next to it.

| Member | Result |
|---|---|
| `lane_clicks.rs` lane rename | fixed, "Name wird geändert" |
| `interface.rs` `tv_rename_modal` | fixed, same reply |
| `interface.rs` 4 preset replies after `set_lane_template` | fixed, they no longer name the channel name: `set_lane_template` skips the rename for a lane with a live status suffix |
| `interface.rs` limit change through `set_lane_template` | exempt, the limit is set at once and the reply names only the limit |
| `engine.rs` template, mode, refresh and claim renames | exempt, background work without a user text of their own |
| `glue.rs` port implementations of `rename_channel` | exempt, no user text |
| `adaptive.rs` renames | exempt, background work, file not changed by the branch |

`is_throttled` and `RENAME_THROTTLED` are removed. `rename_queue.rs` is equal to `origin/main` again.

## C. Panel text contradicts the real rule

Search: texts in the lane panel, `lane_clicks.rs`, `voice_ux_publish.rs` and the router guide with `sperr`, `Bann`, `rauswerfen`, `Limit`, `Owner`, `übernehmen`.

| Member | Result |
|---|---|
| lane panel, moderation section | fixed, the wording from the brief |
| lane panel, owner section | fixed, ownership passes automatically to the longest connected member |
| router guide, owner sentence | fixed, same rule |
| router guide, buttons sentence | fixed, a ban counts for all lanes of the owner; the dashes in that constant are replaced. The guide is only sent as an ephemeral reply |
| lane panel footer "Für den Owner", free view, button labels | exempt, true |
| `interface.rs` not-owner reply and ban dialog | exempt, true |
| router guide "Nur der Owner kann" and "Owner übernehmen" sentences | exempt, they leave out moderators and the claim conditions but state nothing wrong |
| `ROUTER_PANEL_MANAGE_INTRO` in `router.rs`, also used by `voice_ux_publish.rs` | open, see below |

Open: `ROUTER_PANEL_MANAGE_INTRO` says an absent owner is replaced through the button "Owner übernehmen", while the engine also hands ownership over automatically. It feeds the central panel that is live today, so a change would edit that panel at the next start although the lane panel switch is off.

## D. A Discord request without a total timeout under a shared lock

Members of the port (`TempVoiceInterfacePort` in `glue.rs`):

| Request | Result |
|---|---|
| `post_rich` | fixed, `send_raw_bounded` |
| `edit_rich` | fixed, `adapter.rest` |
| `recent_bot_messages`: current user | fixed, `adapter.rest` |
| `recent_bot_messages`: history request | fixed, request timeout of the shared runtime config |
| permission check of a member | exempt, cache only |

Awaits while the `panels` guard is alive (`lane_panel/service.rs`):

| Await | Result |
|---|---|
| `post_rich`, `edit_rich` | bounded, see above |
| channel name, members, category, limit, display name, join order | exempt, cache and engine state only |
| `lane_interface_messages`, `record_interface_message`, `remove_lane_interface_record`, `list_bans`, open search query | exempt from the Discord class: database calls with the pool's acquire timeout of 10 s. A running statement has no client time limit, which is the same everywhere in this repository |

A timed-out post: the lane leaves the waiting list before the post, so the tick does not post it again. A timed-out edit frees the lock and waits for the existing retry delay. "Mein Kanal" works in both cases.

Open: if a timed-out post did arrive at Discord, "Mein Kanal" can create a second panel in that lane, and the first one stays until the lane is deleted.

Related lows: `post_waiting` leaves waiting lanes alone until the restore succeeded ("Mein Kanal" posts through `post`, which already refuses without a restore); a failed read of open searches is logged with the lane ID.

## E. A test that asserts nothing

Search: `println!` in tests the branch adds. 2 members, both removed (`print_panel_samples` in `lane_panel/tests.rs`, one line in a router test). The other `println!` in `router.rs` is older than the branch.
