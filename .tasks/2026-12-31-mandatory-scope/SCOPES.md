# Scope of every entry point

Checked by `python3 check_scopes.py` (next to this file). Section numbers refer to the entry point list of the specification.
`DM` marks subscribers that also receive events without a server.

| File | Function | Call | Id, prefix or event | Scope | DM | Spec | Note |
|---|---|---|---|---|---|---|---|
| `bin/dl-bot/src/clip_studio/membership.rs` | `spawn` | `subscribe_members` | `members` | `Feature(ClipStudio)` | no | 6.4 |  |
| `bin/dl-bot/src/coaching_seam.rs` | `spawn_coach_role_hook` | `subscribe_roles` | `roles` | `Feature(Coaching)` | no | 6.4 |  |
| `bin/dl-bot/src/dev_access.rs` | `register` | `on_prefix` | `CUSTOM_ID_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/journeyglue.rs` | `spawn_native_onboarding_completed_with_lookup` | `subscribe_members` | `members` | `HomeOnly` | no | 6.4 |  |
| `bin/dl-bot/src/journeyglue.rs` | `spawn_role_events` | `subscribe_roles` | `roles` | `HomeOnly` | no | 6.4 |  |
| `bin/dl-bot/src/master.rs` | `spawn_control` | `subscribe_messages` | `messages` | `BotOwner` | yes | 6.4, 6.2 | owner control with !master, also by private message |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_custom_id` | `"rp:panel:start"` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_custom_id` | `"steam:next"` | `Feature(SteamLink)` | no | 6.3 |  |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_custom_id` | `STEAM_LINK_CUSTOM_ID` | `Feature(SteamLink)` | no | 6.3 | value steam:openid, follows the steam link feature |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_prefix` | `"aiob:"` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_prefix` | `"dma:"` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_prefix` | `"ob:"` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/onboardglue.rs` | `register` | `on_prefix` | `"wdm:"` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/pugglue/mod.rs` | `register` | `on_command_with_defer` | `COMMAND` | `Feature(Pugs)` | no | 6.1, 6.3 |  |
| `bin/dl-bot/src/pugglue/mod.rs` | `register` | `on_prefix` | `PREFIX` | `Feature(Pugs)` | no | 6.1, 6.3 |  |
| `bin/dl-bot/src/retired_buttons.rs` | `register` | `on_custom_id` | `*custom_id` | `HomeOnly` | no | 6.3 | legacy private message opt-out ids (LEGACY_OPTOUT_IDS), they run the opt-out handler |
| `bin/dl-bot/src/retired_buttons.rs` | `register` | `on_custom_id` | `*custom_id` | `HomeOnly` | no | 6.3 | retired buttons (RETIRED_CUSTOM_IDS) |
| `bin/dl-bot/src/retired_buttons.rs` | `register` | `on_prefix` | `*prefix` | `HomeOnly` | no | 6.3 | legacy private message opt-out prefix (LEGACY_OPTOUT_PREFIXES) |
| `bin/dl-bot/src/retired_buttons.rs` | `register` | `on_prefix` | `*prefix` | `HomeOnly` | no | 6.3 | retired buttons (RETIRED_PREFIXES) |
| `bin/dl-bot/src/scrimglue.rs` | `register` | `on_prefix` | `MATCH_REQUEST_RESPONSE_PREFIX` | `Feature(Scrims)` | no | 6.3 |  |
| `bin/dl-bot/src/scrimglue.rs` | `register` | `on_prefix` | `SCRIM_LOBBY_PREFIX` | `Feature(Scrims)` | no | 6.3 |  |
| `bin/dl-bot/src/scrimglue.rs` | `register` | `on_prefix` | `scrim_adapter::SCRIMREPL_PREFIX` | `Feature(Scrims)` | no | 6.3 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync apply"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync archive-disable"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync archive-enable"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync diff"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync onboarding-apply"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync onboarding-preview"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync regelwerk-publish"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync restore"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync rollback-export"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync serverguide-apply"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync serverguide-preview"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync.rs` | `register_commands` | `on_command_with_defer` | `"serversync snapshot"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/serversync/faq_publish.rs` | `register_components` | `on_custom_id` | `FAQ_SELECT_CUSTOM_ID` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/serversync/regelwerk_publish.rs` | `register_components` | `on_prefix` | `REGELWERK_SHOW_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/serversync/twitch_link.rs` | `register` | `on_custom_id` | `TWITCH_LINK_OPEN_CUSTOM_ID` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/serversync/welcome_team.rs` | `register_components` | `on_custom_id` | `WELCOME_TEAM_CUSTOM_ID` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/supporter/links.rs` | `register` | `on_custom_id` | `custom_id` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/supporter/links.rs` | `register` | `on_prefix` | `SUPPORT_TIER_BUTTON_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `bin/dl-bot/src/turnierglue.rs` | `register` | `on_prefix` | `PREFIX` | `Feature(Tournaments)` | no | 6.3 |  |
| `bin/dl-bot/src/turnierlobby.rs` | `register` | `on_prefix` | `PREFIX` | `Feature(Tournaments)` | no | 6.3 |  |
| `bin/dl-bot/src/vanity.rs` | `spawn_member_directory_sweep` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 |  |
| `bin/dl-bot/src/vanity.rs` | `spawn_vanity_snapshots` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 |  |
| `bin/dl-bot/src/wiring/brain/handler.rs` | `spawn_brain_command_with_replies` | `subscribe_messages` | `messages` | `Feature(Brain)` | yes | 6.4 | !brain and follow-ups, also by private message |
| `bin/dl-bot/src/wiring/brain/mod.rs` | `register_command` | `on_command_with_defer` | `"brain"` | `Feature(Brain)` | no | 6.1 |  |
| `bin/dl-bot/src/wiring/mod.rs` | `register_home_commands` | `on_command_with_defer` | `"changelog post"` | `HomeOnly` | no | 6.1 |  |
| `bin/dl-bot/src/wiring/moderation.rs` | `register_aimod` | `on_prefix` | `"aimod:"` | `Feature(Moderation)` | no | 6.3 |  |
| `bin/dl-bot/src/wiring/voice.rs` | `start_panel_refresh` | `subscribe_gateway` | `gateway` | `Feature(VoiceLanes)` | no | 6.4 |  |
| `crates/dl-activity/src/analyzer.rs` | `spawn_member_events` | `subscribe_members` | `members` | `Feature(ActivityStats)` | no | 6.4 |  |
| `crates/dl-activity/src/analyzer.rs` | `spawn_message_activity` | `subscribe_messages` | `messages` | `Feature(ActivityStats)` | no | 6.4 |  |
| `crates/dl-activity/src/journey.rs` | `spawn_ingestion` | `subscribe_interactions` | `interactions` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/journey.rs` | `spawn_ingestion` | `subscribe_members` | `members` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/journey.rs` | `spawn_ingestion` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/journey.rs` | `spawn_ingestion` | `subscribe_presence` | `presence` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/journey.rs` | `spawn_ingestion` | `subscribe_voice` | `voice` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/lfg.rs` | `spawn_responder` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.4, 6.2 |  |
| `crates/dl-activity/src/lfg_freetext.rs` | `spawn` | `subscribe_messages` | `messages` | `Feature(Lfg)` | no | 6.4 |  |
| `crates/dl-activity/src/message_archive/live.rs` | `spawn_live` | `subscribe_message_deletes` | `message_deletes` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/message_archive/live.rs` | `spawn_live` | `subscribe_message_revisions` | `message_revisions` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/message_archive/live.rs` | `spawn_live` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-activity/src/stats_cmd.rs` | `spawn_command` | `subscribe_messages` | `messages` | `Feature(ActivityStats)` | no | 6.2, 6.4 |  |
| `crates/dl-activity/src/survey_pulse.rs` | `register` | `on_prefix` | `"survey_pulse:"` | `Feature(SurveyPulse)` | no | 6.3, 6.4 |  |
| `crates/dl-activity/src/text_stats.rs` | `spawn_text_stats` | `subscribe_messages` | `messages` | `Feature(ActivityStats)` | no | 6.4 |  |
| `crates/dl-bridges/src/matcher.rs` | `register` | `on_prefix` | `REVIEW_PREFIX` | `HomeOnly` | no | 6.2, 6.3, 6.4 |  |
| `crates/dl-bridges/src/matcher.rs` | `spawn_command_listener` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.2, 6.3, 6.4 |  |
| `crates/dl-bridges/src/scam_revoke.rs` | `register` | `on_prefix` | `SCAM_REVOKE_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"account_verknüpfen"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"checkrank"` | `Feature(RankRoles)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"invite"` | `Feature(PlaytestInvites)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"publish_steam_panel"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"steam links"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"steam setprimary"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"steam unlink"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"steam whoami"` | `Feature(SteamLink)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `"steam_rank"` | `Feature(RankRoles)` | no | 6.1 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_command_with_defer` | `name` | `HomeOnly` | no | 6.1 | steam_rank_sync, subrank_sync, sync_steam_friends |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_custom_id` | `FRIEND_CODE_MODAL_CUSTOM_ID` | `Feature(SteamLink)` | no | 6.3 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_custom_id` | `id` | `Feature(SteamLink)` | no | 6.3 |  |
| `crates/dl-bridges/src/steam.rs` | `register_inner` | `on_prefix` | `PLUS_CUSTOM_ID_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-bridges/src/steam.rs` | `spawn_admin_command_listener` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.2 | six !steam_ admin commands |
| `crates/dl-bridges/src/steam.rs` | `spawn_member_remove_listener` | `subscribe_members` | `members` | `Feature(SteamLink)` | no | 6.4 |  |
| `crates/dl-bridges/src/streamer_intent.rs` | `register` | `on_command_with_defer` | `"streamer"` | `HomeOnly` | no | 6.1 |  |
| `crates/dl-bridges/src/twitch.rs` | `register` | `on_prefix` | `TRACKING_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-bridges/src/twitch.rs` | `register_crew_ban` | `on_prefix` | `CREW_BAN_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-bridges/src/twitch.rs` | `register_spam_learning` | `on_prefix` | `SPAM_LEARNING_PREFIX` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-community/src/coaching.rs` | `spawn` | `subscribe_roles` | `roles` | `Feature(Coaching)` | no | 6.4 |  |
| `crates/dl-community/src/coaching_requests.rs` | `register` | `on_command` | `"coaching-anfrage"` | `Feature(Coaching)` | no | 6.1, 6.3, 6.4 |  |
| `crates/dl-community/src/coaching_requests.rs` | `register` | `on_command` | `"coaching-status"` | `Feature(Coaching)` | no | 6.1, 6.3, 6.4 |  |
| `crates/dl-community/src/coaching_requests.rs` | `register_component_routes` | `on_prefix` | `*prefix` | `Feature(Coaching)` | no | 6.1, 6.3, 6.4 |  |
| `crates/dl-community/src/coaching_requests.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(Coaching)` | no | 6.1, 6.3, 6.4 |  |
| `crates/dl-community/src/concierge.rs` | `register` | `on_custom_id` | `id` | `Feature(Mentors)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/concierge.rs` | `register` | `on_prefix` | `"concierge:pate:claim:"` | `Feature(Mentors)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/concierge.rs` | `spawn_with_message_loop` | `subscribe_members` | `members` | `Feature(Mentors)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/concierge.rs` | `spawn_with_message_loop` | `subscribe_messages` | `messages` | `Feature(Mentors)` | yes | 6.4 | conversation also by private message |
| `crates/dl-community/src/concierge.rs` | `spawn_with_message_loop` | `subscribe_voice` | `voice` | `Feature(Mentors)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/faq.rs` | `register` | `on_command_with_defer` | `"faq"` | `Feature(Faq)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/faq.rs` | `register` | `on_command_with_defer` | `"faqpanel"` | `Feature(Faq)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/faq.rs` | `register` | `on_custom_id` | `"faq_chat:start"` | `Feature(Faq)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/faq.rs` | `register` | `on_prefix` | `"faq_chat:close"` | `Feature(Faq)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/faq.rs` | `spawn` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.4 | one loop serves faq and tickets, two features; home only until it is split |
| `crates/dl-community/src/feedback_hub.rs` | `register` | `on_custom_id` | `"feedback_hub:submit"` | `Feature(Feedback)` | no | 6.3 |  |
| `crates/dl-community/src/feedback_hub.rs` | `register` | `on_custom_id` | `PANEL_BUTTON_ID` | `Feature(Feedback)` | no | 6.3 |  |
| `crates/dl-community/src/feedback_hub.rs` | `spawn` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.2 | !fhub |
| `crates/dl-community/src/invite_lounge.rs` | `spawn` | `subscribe_messages` | `messages` | `Feature(PlaytestInvites)` | no | 6.4 |  |
| `crates/dl-community/src/leave_survey.rs` | `register` | `on_prefix` | `"leave_survey:modal:"` | `Feature(LeaveSurvey)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/leave_survey.rs` | `register` | `on_prefix` | `"leave_survey:reason:"` | `Feature(LeaveSurvey)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/leave_survey.rs` | `spawn` | `subscribe_members` | `members` | `Feature(LeaveSurvey)` | no | 6.3, 6.4 |  |
| `crates/dl-community/src/passive_help.rs` | `spawn` | `subscribe_messages` | `messages` | `Feature(PassiveHelp)` | no | 6.4 |  |
| `crates/dl-community/src/privacy_ui.rs` | `register_with_scout_receipts` | `on_command` | `"datenschutz"` | `AlwaysOn` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/privacy_ui.rs` | `register_with_scout_receipts` | `on_command_with_defer` | `"datenschutz-optin"` | `AlwaysOn` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/privacy_ui.rs` | `register_with_scout_receipts` | `on_custom_id` | `"privacy:confirm"` | `AlwaysOn` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/privacy_ui.rs` | `register_with_scout_receipts` | `on_custom_id` | `"privacy:export"` | `AlwaysOn` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/retention.rs` | `register` | `on_command` | `"retention-optin"` | `Feature(MissYou)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/retention.rs` | `register` | `on_command` | `"retention-optout"` | `Feature(MissYou)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/retention.rs` | `register` | `on_prefix` | `FEEDBACK_BTN_PREFIX` | `Feature(MissYou)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/retention.rs` | `register` | `on_prefix` | `FEEDBACK_MODAL_PREFIX` | `Feature(MissYou)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/retention.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(ActivityStats)` | no | 6.4 | records only; the sending loop is not a subscriber |
| `crates/dl-community/src/scrim_signup.rs` | `register` | `on_command` | `SCRIM_SIGNUP_COMMAND` | `Feature(Scrims)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/scrim_signup.rs` | `register` | `on_custom_id` | `SCRIM_SIGNUP_MODAL_CUSTOM_ID` | `Feature(Scrims)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/scrim_signup.rs` | `register` | `on_custom_id` | `SCRIM_SIGNUP_OPEN_CUSTOM_ID` | `Feature(Scrims)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/streamer_suggest.rs` | `register` | `on_custom_id` | `MODAL_CUSTOM_ID` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-community/src/streamer_suggest.rs` | `register` | `on_custom_id` | `OPEN_CUSTOM_ID` | `HomeOnly` | no | 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_command` | `"meine-tags"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_command` | `"mod-tag list"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_command` | `"mod-tag remove"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_command` | `"mod-tag set"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_custom_id` | `"tags:age"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_custom_id` | `"tags:reset"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/tags_ui.rs` | `register` | `on_custom_id` | `"tags:tone"` | `Feature(Tags)` | no | 6.1, 6.3 |  |
| `crates/dl-community/src/team_applications.rs` | `register` | `on_prefix` | `"team_apply:"` | `Feature(TeamApplications)` | no | 6.3 |  |
| `crates/dl-community/src/voice_change_hint.rs` | `spawn` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-discord/src/dm_gate.rs` | `register` | `on_custom_id` | `DM_OPTIN_CUSTOM_ID` | `AlwaysOn` | no | 6.3 |  |
| `crates/dl-discord/src/dm_gate.rs` | `register` | `on_custom_id` | `DM_OPTOUT_CUSTOM_ID` | `AlwaysOn` | no | 6.3 |  |
| `crates/dl-discord/src/dm_gate.rs` | `register` | `on_prefix` | `"dm_optout:undo:"` | `AlwaysOn` | no | 6.3 |  |
| `crates/dl-moderation/src/moderation_system.rs` | `spawn` | `subscribe_message_edits` | `message_edits` | `Feature(Moderation)` | no | 6.4 |  |
| `crates/dl-moderation/src/moderation_system.rs` | `spawn` | `subscribe_messages` | `messages` | `Feature(Moderation)` | no | 6.4 |  |
| `crates/dl-voice/src/adaptive.rs` | `spawn` | `subscribe_channels` | `channels` | `HomeOnly` | no | 6.4 | one loop serves beginner and duo lanes, two features; home only until it is split |
| `crates/dl-voice/src/adaptive.rs` | `spawn` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 | one loop serves beginner and duo lanes, two features; home only until it is split |
| `crates/dl-voice/src/adaptive.rs` | `spawn` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 | one loop serves beginner and duo lanes, two features; home only until it is split |
| `crates/dl-voice/src/adaptive.rs` | `spawn` | `subscribe_voice` | `voice` | `HomeOnly` | no | 6.4 | one loop serves beginner and duo lanes, two features; home only until it is split |
| `crates/dl-voice/src/feedback.rs` | `register` | `on_custom_id` | `START_CUSTOM_ID` | `Feature(DmVoiceFeedback)` | no | 6.3 |  |
| `crates/dl-voice/src/feedback.rs` | `register` | `on_prefix` | `format!("{MODAL_CUSTOM_ID}:")` | `Feature(DmVoiceFeedback)` | no | 6.3 |  |
| `crates/dl-voice/src/feedback.rs` | `spawn_dm_responses` | `subscribe_messages` | `messages` | `Feature(DmVoiceFeedback)` | yes | 6.4 | answers by private message |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_RANK_FROM_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_RANK_TO_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_SLOTS_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WATCH_ACTIVATE_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WATCH_RANK_FROM_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WATCH_RANK_TO_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WATCH_START_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WATCH_WINDOW_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_custom_id` | `LFG_WHEN_SELECT_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_prefix` | `"lfg:create:"` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_prefix` | `LFG_JOIN_PREFIX` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_prefix` | `LFG_OPEN_LANE_PREFIX` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_prefix` | `LFG_POST_PREFIX` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `register` | `on_prefix` | `LFG_WATCH_MODE_PREFIX` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/lfg_panel.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(Lfg)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/live_dot.rs` | `spawn` | `subscribe_gateway` | `gateway` | `Feature(LiveDot)` | no | 6.4 |  |
| `crates/dl-voice/src/live_dot.rs` | `spawn` | `subscribe_roles` | `roles` | `Feature(LiveDot)` | no | 6.4 |  |
| `crates/dl-voice/src/live_dot.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(LiveDot)` | no | 6.4 |  |
| `crates/dl-voice/src/nudge.rs` | `register` | `on_custom_id` | `CLOSE_CUSTOM_ID` | `Feature(DmSteamNudge)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/nudge.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(DmSteamNudge)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/nudge.rs` | `spawn_command` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.2 | !nudgesend, !t30 |
| `crates/dl-voice/src/rank.rs` | `spawn` | `subscribe_gateway` | `gateway` | `Feature(RankVoice)` | no | 6.4, 6.2 |  |
| `crates/dl-voice/src/rank.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(RankVoice)` | no | 6.4, 6.2 |  |
| `crates/dl-voice/src/rank.rs` | `spawn_command` | `subscribe_messages` | `messages` | `Feature(RankVoice)` | no | 6.4, 6.2 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `"router_autojoin_toggle"` | `Feature(VoiceLanes)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `"router_dm_done"` | `Feature(DmRouterIntro)` | no | 6.3 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `"voice:guide:detail"` | `Feature(VoiceLanes)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `ROUTER_FEEDBACK_MODAL_CUSTOM_ID` | `Feature(DmRouterFeedback)` | no | 6.3 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID` | `Feature(DmRouterFeedback)` | no | 6.3 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_custom_id` | `ROUTER_FEEDBACK_START_CUSTOM_ID` | `Feature(DmRouterFeedback)` | no | 6.3 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_prefix` | `"router_mode_"` | `Feature(VoiceLanes)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/router.rs` | `register` | `on_prefix` | `"router_spawn_"` | `Feature(VoiceLanes)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/router.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(VoiceLanes)` | no | 6.3, 6.4 |  |
| `crates/dl-voice/src/router.rs` | `spawn_outage_recovery` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-voice/src/scrim_record.rs` | `register_record_commands` | `on_command_with_defer` | `"record start"` | `HomeOnly` | no | 6.1 |  |
| `crates/dl-voice/src/scrim_record.rs` | `register_record_commands` | `on_command_with_defer` | `"record stop"` | `HomeOnly` | no | 6.1 |  |
| `crates/dl-voice/src/scrim_record/service.rs` | `spawn` | `subscribe_voice` | `voice` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-voice/src/stats.rs` | `spawn_command` | `subscribe_messages` | `messages` | `HomeOnly` | no | 6.2 | serves activity_stats commands and home only commands (!lb, !punkte, !streamerlb, !vtest, !vf1, !vf4) in one loop; home only until it is split |
| `crates/dl-voice/src/status.rs` | `spawn_command` | `subscribe_messages` | `messages` | `Feature(VoiceStatus)` | no | 6.2, 6.4 |  |
| `crates/dl-voice/src/status.rs` | `spawn_routing` | `subscribe_channels` | `channels` | `Feature(VoiceStatus)` | no | 6.2, 6.4 |  |
| `crates/dl-voice/src/status.rs` | `spawn_routing` | `subscribe_voice` | `voice` | `Feature(VoiceStatus)` | no | 6.2, 6.4 |  |
| `crates/dl-voice/src/tempvoice/engine.rs` | `spawn` | `subscribe_channels` | `channels` | `Feature(VoiceLanes)` | no | 6.4 |  |
| `crates/dl-voice/src/tempvoice/engine.rs` | `spawn` | `subscribe_gateway` | `gateway` | `Feature(VoiceLanes)` | no | 6.4 |  |
| `crates/dl-voice/src/tempvoice/engine.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(VoiceLanes)` | no | 6.4 |  |
| `crates/dl-voice/src/tempvoice/interface.rs` | `register` | `on_custom_id` | `crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID` | `Feature(Lfg)` | no | 6.3 |  |
| `crates/dl-voice/src/tempvoice/interface.rs` | `register` | `on_custom_id` | `custom_id` | `Feature(VoiceLanes)` | no | 6.2, 6.3 |  |
| `crates/dl-voice/src/tempvoice/interface.rs` | `register` | `on_prefix` | `LANE_ACTION_PREFIX` | `Feature(VoiceLanes)` | no | 6.2, 6.3 |  |
| `crates/dl-voice/src/tempvoice/interface.rs` | `register` | `on_prefix` | `MODERATION_PREFIX` | `Feature(VoiceLanes)` | no | 6.2, 6.3 |  |
| `crates/dl-voice/src/tempvoice/interface.rs` | `spawn_command` | `subscribe_messages` | `messages` | `Feature(VoiceLanes)` | no | 6.2, 6.3 |  |
| `crates/dl-voice/src/tempvoice/lane_panel/my_lane.rs` | `register` | `on_custom_id` | `MY_LANE_CUSTOM_ID` | `Feature(VoiceLanes)` | no | 6.3 |  |
| `crates/dl-voice/src/tracker.rs` | `spawn` | `subscribe_voice` | `voice` | `Feature(ActivityStats)` | no | 6.4 |  |
| `crates/dl-voice/src/voice_pair_guard.rs` | `spawn` | `subscribe_gateway` | `gateway` | `HomeOnly` | no | 6.4 |  |
| `crates/dl-voice/src/voice_pair_guard.rs` | `spawn` | `subscribe_voice` | `voice` | `HomeOnly` | no | 6.4 |  |

## Gateway handler checks

These are not subscriptions or routes, so the script does not read this table. All of them are in `rust/crates/dl-discord/src/gateway.rs`. "Served" means home, or a server the gate reports as active (`Dispatcher::serves`). Home is answered without the gate.

| Handler | Check | What stays behind it |
|---|---|---|
| ready, resume | served | voice cache health, member chunk requests, the CacheReady list, home first |
| guild_create, guild_delete | install and outage handling for every server that is not home, then served | member chunk requests, voice cache, invite snapshot health, CacheReady and GuildReloaded |
| cache_ready | served | voice cache, CacheReady, invite snapshot priming |
| interaction_create | served for the user record and the interaction event; dispatch always runs and checks the scope of the route | user record, InteractionEvent |
| reaction_add, reaction_remove | `Feature(ReactionRoles)` on other servers | reaction roles |
| message, message_update | served (no server counts as served, as before) | user record, message events |
| guild_member_addition, guild_member_update | served | user record, invite attribution, member and role events, supporter welcome (home only as before) |
| invite_create, invite_delete | served | invite snapshots |
| voice_state_update | served | voice cache health, voice events |
| member removal, bans, presence, message delete, channel updates | none in the handler | they only publish, and the dispatcher drops servers that are not served |

## Resolved ids

Every id, prefix and command name the router registers, with constants and loop lists resolved. `check_scopes.py` compares this list with the code and prints the rows with `--ids`. A registration whose id it cannot resolve fails the check.

| Kind | Id, prefix or command | Scope |
|---|---|---|
| `command` | `account_verknüpfen` | `Feature(SteamLink)` |
| `command` | `brain` | `Feature(Brain)` |
| `command` | `changelog post` | `HomeOnly` |
| `command` | `checkrank` | `Feature(RankRoles)` |
| `command` | `coaching-anfrage` | `Feature(Coaching)` |
| `command` | `coaching-status` | `Feature(Coaching)` |
| `command` | `datenschutz` | `AlwaysOn` |
| `command` | `datenschutz-optin` | `AlwaysOn` |
| `command` | `faq` | `Feature(Faq)` |
| `command` | `faqpanel` | `Feature(Faq)` |
| `command` | `invite` | `Feature(PlaytestInvites)` |
| `command` | `meine-tags` | `Feature(Tags)` |
| `command` | `mod-tag list` | `Feature(Tags)` |
| `command` | `mod-tag remove` | `Feature(Tags)` |
| `command` | `mod-tag set` | `Feature(Tags)` |
| `command` | `publish_steam_panel` | `Feature(SteamLink)` |
| `command` | `pug anfragen` | `Feature(Pugs)` |
| `command` | `record start` | `HomeOnly` |
| `command` | `record stop` | `HomeOnly` |
| `command` | `retention-optin` | `Feature(MissYou)` |
| `command` | `retention-optout` | `Feature(MissYou)` |
| `command` | `scrim-signup` | `Feature(Scrims)` |
| `command` | `serversync apply` | `HomeOnly` |
| `command` | `serversync archive-disable` | `HomeOnly` |
| `command` | `serversync archive-enable` | `HomeOnly` |
| `command` | `serversync diff` | `HomeOnly` |
| `command` | `serversync onboarding-apply` | `HomeOnly` |
| `command` | `serversync onboarding-preview` | `HomeOnly` |
| `command` | `serversync regelwerk-publish` | `HomeOnly` |
| `command` | `serversync restore` | `HomeOnly` |
| `command` | `serversync rollback-export` | `HomeOnly` |
| `command` | `serversync serverguide-apply` | `HomeOnly` |
| `command` | `serversync serverguide-preview` | `HomeOnly` |
| `command` | `serversync snapshot` | `HomeOnly` |
| `command` | `steam links` | `Feature(SteamLink)` |
| `command` | `steam setprimary` | `Feature(SteamLink)` |
| `command` | `steam unlink` | `Feature(SteamLink)` |
| `command` | `steam whoami` | `Feature(SteamLink)` |
| `command` | `steam_rank` | `Feature(RankRoles)` |
| `command` | `steam_rank_sync` | `HomeOnly` |
| `command` | `streamer` | `HomeOnly` |
| `command` | `subrank_sync` | `HomeOnly` |
| `command` | `sync_steam_friends` | `HomeOnly` |
| `custom_id` | `ccs:v1:submit` | `HomeOnly` |
| `custom_id` | `clip_perm_yes_v1` | `HomeOnly` |
| `custom_id` | `clip_submit_btn_v1` | `HomeOnly` |
| `custom_id` | `clip_submit_modal_v1` | `HomeOnly` |
| `custom_id` | `concierge:later` | `Feature(Mentors)` |
| `custom_id` | `concierge:pate:no` | `Feature(Mentors)` |
| `custom_id` | `concierge:pate:panel` | `Feature(Mentors)` |
| `custom_id` | `concierge:pate:withdraw` | `Feature(Mentors)` |
| `custom_id` | `concierge:pate:yes` | `Feature(Mentors)` |
| `custom_id` | `concierge:play` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:draft` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:edit` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:modal` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:no` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:post` | `Feature(Mentors)` |
| `custom_id` | `concierge:steckbrief:skip` | `Feature(Mentors)` |
| `custom_id` | `concierge:tour` | `Feature(Mentors)` |
| `custom_id` | `concierge:twitch:link` | `Feature(Mentors)` |
| `custom_id` | `dm_optout:global` | `AlwaysOn` |
| `custom_id` | `dm_optout:undo` | `AlwaysOn` |
| `custom_id` | `faq:show` | `HomeOnly` |
| `custom_id` | `faq_chat:start` | `Feature(Faq)` |
| `custom_id` | `feedback_hub:open_modal` | `Feature(Feedback)` |
| `custom_id` | `feedback_hub:submit` | `Feature(Feedback)` |
| `custom_id` | `lfg:publish_lane` | `Feature(Lfg)` |
| `custom_id` | `lfg:rank_bis` | `Feature(Lfg)` |
| `custom_id` | `lfg:rank_von` | `Feature(Lfg)` |
| `custom_id` | `lfg:slots` | `Feature(Lfg)` |
| `custom_id` | `lfg:watch:activate` | `Feature(Lfg)` |
| `custom_id` | `lfg:watch:rank_bis` | `Feature(Lfg)` |
| `custom_id` | `lfg:watch:rank_von` | `Feature(Lfg)` |
| `custom_id` | `lfg:watch:start` | `Feature(Lfg)` |
| `custom_id` | `lfg:watch:window` | `Feature(Lfg)` |
| `custom_id` | `lfg:when` | `Feature(Lfg)` |
| `custom_id` | `linkpanel_friend_code` | `Feature(SteamLink)` |
| `custom_id` | `linkpanel_rank_check` | `Feature(SteamLink)` |
| `custom_id` | `nudge_close` | `Feature(DmSteamNudge)` |
| `custom_id` | `privacy:confirm` | `AlwaysOn` |
| `custom_id` | `privacy:export` | `AlwaysOn` |
| `custom_id` | `router_autojoin_toggle` | `Feature(VoiceLanes)` |
| `custom_id` | `router_automove_feedback:dm_optout:global` | `Feature(DmRouterFeedback)` |
| `custom_id` | `router_automove_feedback:modal` | `Feature(DmRouterFeedback)` |
| `custom_id` | `router_automove_feedback:start` | `Feature(DmRouterFeedback)` |
| `custom_id` | `router_dm_done` | `Feature(DmRouterIntro)` |
| `custom_id` | `rp:panel:start` | `HomeOnly` |
| `custom_id` | `scrim_signup:open` | `Feature(Scrims)` |
| `custom_id` | `scrim_signup:submit` | `Feature(Scrims)` |
| `custom_id` | `steam:next` | `Feature(SteamLink)` |
| `custom_id` | `steam:openid` | `Feature(SteamLink)` |
| `custom_id` | `steam_bridge:friend_code_modal` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:friend_code` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:open` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:rankcheck` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:refriend` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:unlink` | `Feature(SteamLink)` |
| `custom_id` | `steam_link_panel:unlink:confirm` | `Feature(SteamLink)` |
| `custom_id` | `streamer_suggest_btn_v1` | `HomeOnly` |
| `custom_id` | `streamer_suggest_modal_v1` | `HomeOnly` |
| `custom_id` | `support:become` | `HomeOnly` |
| `custom_id` | `support:manage` | `HomeOnly` |
| `custom_id` | `support:tip` | `HomeOnly` |
| `custom_id` | `support:twitch` | `HomeOnly` |
| `custom_id` | `tags:age` | `Feature(Tags)` |
| `custom_id` | `tags:reset` | `Feature(Tags)` |
| `custom_id` | `tags:tone` | `Feature(Tags)` |
| `custom_id` | `tv_ban` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_ban_sel` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_guide` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_kick` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_kick_sel` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_limit_btn` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_limit_modal` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_lurker` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_minrank` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_minrank_sel` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_mode_switch_btn` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_mode_switch_select` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_owner_claim` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_panel_post` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_apply_lane` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_delete` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_mode_casual` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_mode_ranked` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_mode_street_brawl` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_name_limit` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_name_limit_modal` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_open` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_rank` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_rank_main` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_prefs_rank_sub` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_preset_load` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_preset_pick` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_preset_save` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_preset_save_modal` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_presets` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_gate` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_gate_confirm` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_gate_rank` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_gate_tolerance` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_pref` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rank_pref_sel` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_region_de` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_region_e` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rename_btn` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_rename_modal` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_subrank` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_subrank_perm` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tag_filter` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tagf_age` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tagf_rb` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tagf_tone` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tpl_duo` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tpl_reset` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_tpl_trio` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_unban` | `Feature(VoiceLanes)` |
| `custom_id` | `tv_unban_sel` | `Feature(VoiceLanes)` |
| `custom_id` | `twitch_link_panel:open` | `HomeOnly` |
| `custom_id` | `voice:guide:detail` | `Feature(VoiceLanes)` |
| `custom_id` | `voice_feedback:start` | `Feature(DmVoiceFeedback)` |
| `custom_id` | `voice_mate:never` | `HomeOnly` |
| `custom_id` | `voice_mate_comment` | `HomeOnly` |
| `custom_id` | `voice_pair:never` | `HomeOnly` |
| `custom_id` | `welcome:team` | `HomeOnly` |
| `prefix` | `aimod:` | `Feature(Moderation)` |
| `prefix` | `aiob:` | `HomeOnly` |
| `prefix` | `clip_vote_mine_v1:` | `HomeOnly` |
| `prefix` | `clip_vote_select_v1:` | `HomeOnly` |
| `prefix` | `coach_` | `Feature(Coaching)` |
| `prefix` | `coaching_` | `Feature(Coaching)` |
| `prefix` | `concierge:pate:claim:` | `Feature(Mentors)` |
| `prefix` | `crew_ban:` | `HomeOnly` |
| `prefix` | `devzugang:` | `HomeOnly` |
| `prefix` | `dm_optout:undo:` | `AlwaysOn` |
| `prefix` | `dma:` | `HomeOnly` |
| `prefix` | `faq_chat:close` | `Feature(Faq)` |
| `prefix` | `leave_survey:modal:` | `Feature(LeaveSurvey)` |
| `prefix` | `leave_survey:reason:` | `Feature(LeaveSurvey)` |
| `prefix` | `lfg:create:` | `Feature(Lfg)` |
| `prefix` | `lfg:join:` | `Feature(Lfg)` |
| `prefix` | `lfg:open_lane:` | `Feature(Lfg)` |
| `prefix` | `lfg:post:` | `Feature(Lfg)` |
| `prefix` | `lfg:watch:mode:` | `Feature(Lfg)` |
| `prefix` | `ob:` | `HomeOnly` |
| `prefix` | `pug:` | `Feature(Pugs)` |
| `prefix` | `regelwerk:show:` | `HomeOnly` |
| `prefix` | `retention_feedback:` | `Feature(MissYou)` |
| `prefix` | `retention_feedback_modal:` | `Feature(MissYou)` |
| `prefix` | `router_mode_` | `Feature(VoiceLanes)` |
| `prefix` | `router_spawn_` | `Feature(VoiceLanes)` |
| `prefix` | `scam-revoke:` | `HomeOnly` |
| `prefix` | `scrimlobby:v1:create:` | `Feature(Scrims)` |
| `prefix` | `scrimrepl:v1:` | `Feature(Scrims)` |
| `prefix` | `scrimreq:v1:` | `Feature(Scrims)` |
| `prefix` | `slm:` | `HomeOnly` |
| `prefix` | `solo_lfg:` | `HomeOnly` |
| `prefix` | `solo_lfg:never:` | `HomeOnly` |
| `prefix` | `spam-learning:` | `HomeOnly` |
| `prefix` | `steam_plus:` | `HomeOnly` |
| `prefix` | `support:tier:` | `HomeOnly` |
| `prefix` | `survey_pulse:` | `Feature(SurveyPulse)` |
| `prefix` | `team_apply:` | `Feature(TeamApplications)` |
| `prefix` | `turnier-lobby:create:` | `Feature(Tournaments)` |
| `prefix` | `turnier-proposal:` | `Feature(Tournaments)` |
| `prefix` | `tv_lane:` | `Feature(VoiceLanes)` |
| `prefix` | `tv_moderation:` | `Feature(VoiceLanes)` |
| `prefix` | `twitch-live:` | `HomeOnly` |
| `prefix` | `voice_feedback:modal:` | `Feature(DmVoiceFeedback)` |
| `prefix` | `voice_mate:` | `HomeOnly` |
| `prefix` | `voice_pair:` | `HomeOnly` |
| `prefix` | `wdm:` | `HomeOnly` |

## Allowed overlaps

A prefix of one scope that also matches an id or prefix of another scope fails the check unless it has a row here. There is none today.

| Prefix | Its scope | Also matches | Its scope |
|---|---|---|---|
