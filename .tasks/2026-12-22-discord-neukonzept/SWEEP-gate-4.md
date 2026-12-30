# Member list, gate round 3 rebuild

Scope searched: `git diff origin/main...HEAD` and the files it touches. Brief: `BRIEF-gate-fix-4.md`.

## A. Ownership of a Voice-UX surface written in more than one place

The declaration is `dl-voice/src/voice_surfaces.rs`.

**Closed by the integrator after the rebuild:** with the switch off the bot used to edit the serversync panel in the manage channel at every start (`RouterInterface::ensure_panel`, live: KV id and `voice_ux_message_id_..._1` named the same message). `ensure_panel` now returns unless the declaration names `BotOpenPanel`; the old bot-owned body, its adoption, its legacy cleanup and their tests are removed. Test: `switch_off_leaves_the_central_panel_to_serversync`. The serversync legacy cleanup never deleted that live panel: `is_voice_ux_legacy_cleanup_candidate` accepts only the two fixed old message ids, everything else only loses its KV key.

Consequence: the text of the central panel changes only through `router-apply`. Turning the switch off again after it was on needs one `router-apply`, otherwise the open panel stays; its "Mein Kanal" button then answers that there is no panel.

| Surface | Switch off | Switch on |
|---|---|---|
| manage channel (`ROUTER_TEXT_CHANNEL_ID`) | serversync | bot, open panel |
| chat of `ROUTER_VC_ID` | serversync | serversync |
| lane chats | nobody | bot, lane panels |

Search: `VOICE_UX_TARGET_CHANNEL_IDS`, `voice_lane_panel_enabled`, `owns_open_panel`, `ROUTER_TEXT_CHANNEL_ID`, `ROUTER_VC_ID`, `targets.clear`, `ensure_panel`, `cleanup_`, `kv::delete`.

| Member | Result |
|---|---|
| `router_apply` target list | fixed, `serversync_channel_ids(switch)`, no `targets.clear()` |
| forum relink, forum no-op settling | fixed, both loop over the derived targets, so the router voice chat is relinked with the switch on |
| operator warning | fixed, names the bot-owned channel and says the router voice chat is still published here |
| `cleanup_voice_ux_legacy_messages` | skipped when the bot owns the manage channel. Every candidate is a manage channel message, so with the switch on the declaration marks nothing as legacy. The two fixed old panel ids stay; if present they are reported as surplus by the open panel |
| stored serversync messages left in the manage channel after switching on | reported with their ids, never deleted |
| `build_voice_ux_publish_output` order and last target | fixed, `last_target` follows the list length |
| `RouterInterface::ensure_panel`, `LanePanels` creation in `main.rs`, guide variant, "already own lane" reply | fixed, ask the declaration |
| `apply_open_panel` adoption | fixed: stored id is edited first, also outside the last 15 messages; another message is adopted only with `router_spawn_`; a `tv_` button alone never |
| load of stored ids, formats and hashes in serversync (both channels) | exempt, reads only |
| `mcp/public.rs` `static_sources` | exempt, read allow list |
| `lfg_panel_apply` | exempt, blocked, writes nothing |
| `tempvoice/interface.rs` panel refresh | exempt, edits stored ids only |
| `RouterInterface::ensure_panel` with the switch off | fixed, writes nothing |
| `VOICE_UX_TARGET_CHANNEL_IDS` in serversync and publish tests | the switch-off list of the declaration is asserted equal to it |

### Panel in the router voice chat with the switch on

| Button | Answer |
|---|---|
| `router_spawn_*` | creates the lane as before; "already own lane" names the labels of the lane panel |
| `tv_prefs_open` | preset editor, no lane needed |
| `voice:guide:detail` | guide without the lane panel wording, because the click came from a serversync surface; it describes this panel |
| `tv_owner_claim`, `tv_rename_btn`, `tv_limit_btn`, `tv_mode_switch_btn`, `tv_presets`, `tv_kick`, `tv_ban`, `tv_unban` | act on the lane the member sits in, otherwise "not in a lane" |

The text of this panel does not change with the switch.

## B. One lane action with two permission rules

Search: every arm of `parse_lane_action` / `lane_clicks.rs`, `can_manage_lane`, `owned_lane_of`, `lane_of`, `author_can_manage_channels`, `voice.lfg_posts`.

| Action | Enabled state (lane panel) | Entry check | Final check | Result |
|---|---|---|---|---|
| Umbenennen | always | `can_manage_lane` | `can_manage_lane` | equal |
| Limit | always | `owned_lane_of` | `owned_lane_of` | equal |
| Modus | always | was `lane_of` on the old panels | `owned_lane_of` | fixed, entry uses `owned_lane_of` |
| Übernehmen | `evaluate_claim` over all members, disabled in the owner view | `lane_of` | `evaluate_claim` | equal, hint added for the grey button |
| Kick | other members present | `owned_lane_of` | `owned_lane_of` with context | equal |
| Ban | always | `ban_context_lane` picks lane list or own list | `ban_action_lane` | equal |
| Entbannen | always | `ban_context_lane` picks lane list or own list, an empty list gets its own answer | `ban_action_lane` | fixed, was enabled by the owner's list only; a failed read of the list now gets its own answer instead of "empty" |
| Gesuch posten | lane never published, owner without open search, category takes searches, forum configured | `lane_search_refusal` | `handle_post_draft` | fixed: `may_post_lane_search`, `lane_search_conflict` and `category_takes_searches` are shared |

| Member | Result |
|---|---|
| `lane_clicks.rs` `lane_publish` | own check removed, the LFG handler decides |
| old central publish button | fixed, a streamer guest no longer gets the form |
| `LFG_ERR_OPEN_NICHT_DEIN_POST` | kept only for opening a lane for a post; publish has `LFG_ERR_PUBLISH_LANE_NUR_OWNER` |
| `NOT_OWNER` | unchanged, true for the actions that still send it |
| off-topic refusal | only on the lane panel path, so the old panel behaves as before with the switch off. Checked before owner and mode are looked up, at entry and at submit, because an off-topic lane may have no mode |

## Failed reads of the ban list

| Member | Result |
|---|---|
| `tv_unban` entry (`interface.rs`) | fixed, short reply that the list could not be loaded |
| `tv_unban_sel` | already answers the error of `remove_owner_ban` |
| `apply_owner_bans`, `clear_owner_bans` (`engine.rs`) | open, outside the panel: a failed read skips the overwrite silently, unchanged from `origin/main` |

## Required tests

| Brief item | Test |
|---|---|
| one maintainer per surface, both states | `every_surface_has_the_declared_maintainer_in_both_states` |
| switch on: `router_apply` relinks the voice chat panel, open panel untouched | `service_voice_ux_apply_with_open_panel_maintains_only_the_router_voice_chat` |
| stored id outside the history wins | `open_panel_edits_the_stored_message_even_outside_the_history` |
| announcement not adopted | `open_panel_never_adopts_an_announcement_with_only_a_guide_button` |
| streamer guest (not owner, no `manage_channels`) refused at entry with the reason | `lane_publish_refuses_a_guest_at_entry_and_accepts_the_server_team` |
| `manage_channels` accepted at entry and submit | same test |
| retry after a failed post | `a_failed_post_is_retried_until_the_lane_has_its_panel` |

## Alongside

| Item | Result |
|---|---|
| `post_waiting` | lane stays in the list until the post worked, three attempts, a vanished lane is dropped |
| post accepted by Discord after the local timeout | before a repeat the lane chat (50 messages) is searched for the lane's own panel. A second panel stays possible if the message shows up later than the retry, if more than 50 messages follow, or after a restart |
| "Modus" label, off-topic constant, "Übernehmen" hint, doc drift | fixed. The test cited twice in `WORKFLOW.md` no longer exists and is marked so |

## Integrator sweep before gate round 4

Range `git diff origin/main...HEAD` after merging main `40805c00c`, `a0fc14d8a`. Same patterns as above plus every added `unwrap_or`, `.ok()`, `Err(_)`, `let _ =` in Rust files.

| Pattern | Members | Result |
|---|---|---|
| surface ownership (section A) | `main.rs`, `serversync.rs`, `router.rs`, `voice_surfaces.rs` | every write path asks the declaration, no further member |
| lane permission (section B) | all `owned_lane_of`, `can_manage_lane`, `may_post_lane_search` calls | entry and final check use the same function, no further member |
| swallowed values in added production lines | 13 | 9 parse, config default or channel send. Exempt with reason: `serverguide_build.rs` turns the failed parse into a blocker; a stored panel id that is no number counts as missing, then the history search adopts the panel before anything is posted; an unreadable history stops a post, after an edit of the stored panel it only leaves out the surplus report |
