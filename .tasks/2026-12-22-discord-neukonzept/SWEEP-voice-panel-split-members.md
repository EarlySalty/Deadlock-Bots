# Sweep members, gate round 1

One line per pattern hit on a Result in the production code of the branch (`line function: verdict`). Option fallbacks on in-memory values are counted in SWEEP-voice-panel-split.md and are not listed here.

## bot/main.rs (20)

- 152 `env_u64_default`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 186 `lfg_channel_id_from_value`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 203 `env_i64_default`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 209 `env_f64_default`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 241 `build_dev_access`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 254 `build_dev_access`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 379 `matcher_provider_choice`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 553 `twitch_links`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 766 `main`: exempt: startup step that warns and is retried, or environment parsing
- 782 `main`: exempt: startup step that warns and is retried, or environment parsing
- 788 `main`: exempt: startup step that warns and is retried, or environment parsing
- 798 `main`: exempt: startup step that warns and is retried, or environment parsing
- 919 `main`: exempt: startup step that warns and is retried, or environment parsing
- 995 `main`: exempt: startup step that warns and is retried, or environment parsing
- 1510 `main`: exempt: startup step that warns and is retried, or environment parsing
- 1572 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2002 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2150 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2211 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2402 `main`: exempt: startup step that warns and is retried, or environment parsing

## bot/serversync.rs (29)

- 1033 `static_v2_message_index`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1043 `parse_stored_discord_id`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1177 `note_bot_owned_manage_channel`: exempt: database error is returned, only a stored value that is no number counts as none
- 1217 `apply_voice_ux_forum_post`: exempt: failed store deletes the new thread and returns the error
- 1240 `delete_new_voice_ux_forum_thread_best_effort`: exempt: cleanup after an already reported failure, logs
- 1312 `fetch_native_onboarding_config`: exempt: body text of an error message only
- 1340 `put_native_onboarding_config`: exempt: body text of an error message only
- 2185 `support_funding_refresh`: exempt: lock already held, the call is skipped
- 3524 `onboarding_apply`: exempt: error branch is reported to the caller
- 3691 `serverguide_apply`: exempt: error branch is reported to the caller
- 4023 `support_apply`: exempt: lock already held, reported as running
- 4920 `fetch_voice_ux_legacy_cleanup_candidates`: fixed: the two KV reads return errors; the remaining arms parse the stored id
- 4938 `fetch_voice_ux_legacy_cleanup_candidates`: fixed: the two KV reads return errors; the remaining arms parse the stored id
- 5790 `retry_after_from_body`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 5794 `retry_after_from_body`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 5801 `retry_after_from_header`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 5803 `retry_after_from_header`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 5822 `server_guide_response_json`: exempt: body text of an error message only
- 6095 `validate_server_guide_config`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6115 `validate_server_guide_config`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6291 `is_default_channel_target`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6600 `sanitize_carried_over_channel_ids`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6617 `option_points_to_unverified_rank_role`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6690 `validate_default_channels_7_5`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6754 `validate_role_ids_present`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 6769 `validate_channel_ids_present`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 7879 `command_regelwerk_publish`: exempt: missing command option means not confirmed
- 8076 `option_i64`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 8199 `authorize`: exempt: request header, a missing token is rejected

## bot/supporter/roles.rs (1)

- 109 `apply_roles`: exempt: timeout is counted as an error

## dl-community/src/tags.rs (5)

- 189 `get_user_tags`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 269 `has_user_tag`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 279 `has_user_tag`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 414 `has_active_mod_tag`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 439 `cleanup_expired`: fixed: read error warns

## dl-community/src/tags_ui.rs (4)

- 188 `handle`: fixed: failed reads and writes answer with an error sentence; remaining patterns are validators and missing options
- 316 `handle`: fixed: failed reads and writes answer with an error sentence; remaining patterns are validators and missing options
- 330 `handle`: fixed: failed reads and writes answer with an error sentence; remaining patterns are validators and missing options
- 336 `handle`: fixed: failed reads and writes answer with an error sentence; remaining patterns are validators and missing options

## dl-core/src/runtime_config.rs (7)

- 164 `log_filter_valid`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 944 `validate`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 980 `validate_url`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1141 `secret_value`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1154 `lookup`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1162 `parse_brain_daily_role_limit`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1163 `parse_brain_daily_role_limit`: exempt: parser or validator of input or stored text, no database or Discord result is dropped

## dl-voice/src/glue.rs (7)

- 294 `raw_bot_messages_from_value`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 301 `raw_bot_messages_from_value`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 565 `bitrate_limit_from_error`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 2239 `send_feedback_dm`: exempt: delivery error is classified and recorded
- 2256 `delete_feedback_prompt`: exempt: cleanup of an ephemeral prompt
- 2334 `category_lane_snapshots`: exempt: unknown member means no connect, nothing stored
- 2723 `lane_occupancy`: exempt: parser or validator of input or stored text, no database or Discord result is dropped

## dl-voice/src/lfg_panel.rs (18)

- 717 `ensure_panel`: exempt: error is logged, the next start applies again
- 921 `panel_message_id`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 927 `panel_payload_format`: exempt: informational format marker, a failure only republishes
- 1303 `lfg_rank_label_from_index`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1413 `parse_requested_slots`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1443 `lfg_rank_value_index`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1831 `parse_i64_suffix`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 2062 `load_user_preset_draft`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 2207 `handle_post_draft`: exempt: error and missing lane answer with the same failure reply, nothing posted
- 2420 `create_lfg_post_from_values`: exempt: error is logged and answered as failure
- 2432 `create_lfg_post_from_values`: exempt: error is logged and answered as failure
- 2741 `start_lane_publish`: exempt: error and missing lane answer with the same failure reply, nothing posted
- 2877 `cleanup_created_lane`: exempt: cleanup after a failure, logs
- 2914 `handle_join`: fixed: failed close warns, reconcile retries
- 3052 `edit_worker`: exempt: throttle timestamp only
- 3156 `on_lane_deleted`: exempt: warns, reconcile retries
- 3194 `reconcile_once`: exempt: warns, next reconcile retries
- 3216 `reconcile_once`: exempt: warns, next reconcile retries

## dl-voice/src/rank.rs (20)

- 118 `parse_subrank_role`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 318 `load_anchors`: exempt: a stored row outside the id range is skipped
- 322 `load_anchors`: exempt: a stored row outside the id range is skipped
- 509 `rehydrate`: fixed: read error warns, anchors stay unloaded
- 542 `reconcile_or_warn`: fixed: read and write errors reach this warning, nothing is changed after them
- 727 `reconcile_channel`: exempt: Discord rename at the end, fire and forget, repeated on the next voice event
- 774 `disable_channel`: fixed: memory anchor removed only after the delete succeeded, the error is returned
- 1029 `toggle`: exempt: display name fallback
- 1094 `anchors_overview`: fixed: read error answers with an error sentence
- 1162 `vcstatus`: fixed: read errors show as not readable; names are display fallbacks
- 1168 `vcstatus`: fixed: read errors show as not readable; names are display fallbacks
- 1198 `vcstatus`: fixed: read errors show as not readable; names are display fallbacks
- 1214 `vcstatus`: fixed: read errors show as not readable; names are display fallbacks
- 1224 `vcstatus`: fixed: read errors show as not readable; names are display fallbacks
- 1324 `force_update`: fixed: failure answers with an error sentence; name is a display fallback
- 1328 `force_update`: fixed: failure answers with an error sentence; name is a display fallback
- 1478 `parse_mention`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1484 `parse_channel`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1486 `parse_channel`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1536 `spawn_command`: exempt: channel send to a dropped receiver

## dl-voice/src/router.rs (13)

- 517 `voice_guide_detail_reply_for`: exempt: optional banner file
- 629 `ensure_panel`: exempt: error is logged, the next start applies again
- 637 `panel_payload_format`: exempt: informational format marker
- 1530 `maybe_send_intro_dm_with_placement`: exempt: on a failed transaction the DM is not sent
- 1581 `maybe_send_intro_dm_with_placement`: exempt: on a failed transaction the DM is not sent
- 1610 `maybe_send_intro_dm_with_placement`: exempt: on a failed transaction the DM is not sent
- 1654 `reconcile_intro_marker`: exempt: error is logged, retried on the next join
- 1671 `reconcile_intro_marker`: exempt: error is logged, retried on the next join
- 1690 `discard_intro_dm`: exempt: error is logged
- 1711 `persist_intro_uncertain`: exempt: error is logged, the claim stays
- 1741 `persist_intro_uncertain`: exempt: error is logged, the claim stays
- 1911 `smart_route`: fixed: the reply depends on whether a lane exists or the move worked
- 2330 `spawn`: exempt: schema check warns

## dl-voice/src/router/open_panel.rs (1)

- 93 `stored_open_panel_id`: exempt: parser or validator of input or stored text, no database or Discord result is dropped

## dl-voice/src/status.rs (6)

- 121 `parse_localized_minutes`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 493 `steam_ids_for`: fixed: read error is returned; a stored id outside the range is skipped
- 1073 `apply`: exempt: unused values, no result involved
- 1161 `reply_for`: exempt: command parsing
- 1227 `parse_channel_id`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1246 `spawn_command`: exempt: channel send, logs

## dl-voice/src/tempvoice/engine.rs (23)

- 652 `tempvoice_mode_name`: fixed: rank read error is returned; fallback only for no chosen rank
- 656 `tempvoice_mode_name`: fixed: rank read error is returned; fallback only for no chosen rank
- 745 `initial_owner_blocking`: exempt: in-memory value or lock, no database or Discord read
- 989 `on_leave`: fixed: owner is stored before memory changes
- 1264 `create_router_lane_inner`: exempt: Discord rank gate failure is logged, nothing is reported as set
- 1621 `lane_owner_or_actor`: exempt: in-memory value or lock, no database or Discord read
- 1742 `status_base_name`: fixed: read error is returned; role fallback only for no chosen rank
- 1789 `handle_category_changed`: fixed: returns on a failed write and warns
- 2009 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2014 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2038 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2111 `cleanup_lurker_on_leave`: fixed: stops when the delete fails
- 2361 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2370 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2377 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2379 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2440 `refresh_name`: exempt: unknown creation time counts as old, no rename
- 2594 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2610 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2641 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2648 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2675 `claimed_owner_lane_base`: fixed: rank read error is returned
- 2725 `spawn_tag_listener`: exempt: a filter read error proceeds to apply_tag_filter, which reads again

## dl-voice/src/tempvoice/engine/reconcile.rs (7)

- 29 `cleanup_snapshot`: exempt: timeout warns, the next cycle retries
- 54 `reconcile_history`: exempt: timeout warns, the next cycle retries
- 72 `reconcile_history`: exempt: timeout warns, the next cycle retries
- 166 `lift_rank_gates`: exempt: timeout warns, the next cycle retries
- 367 `cleanup_lane`: exempt: timeout warns, the next cycle retries
- 378 `cleanup_lane`: exempt: timeout warns, the next cycle retries
- 390 `cleanup_lane`: exempt: timeout warns, the next cycle retries

## dl-voice/src/tempvoice/interface.rs (28)

- 297 `refresh_all_interfaces`: exempt: schema check warns
- 670 `parse`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 671 `parse`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 801 `moderation_context`: exempt: in-memory value or lock, no database or Discord read
- 872 `rank_parts_from_label`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 894 `rank_gate_default`: fixed: rank read error is returned
- 953 `member_select`: exempt: display name fallback
- 977 `selected_user`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 1120 `prefs_open_reply`: exempt: owner check, a failure hides the lane buttons
- 1144 `current_or_new_default`: exempt: read error is returned, the default is for no stored row
- 1266 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1286 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1296 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1318 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1400 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1655 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1685 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1722 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1818 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1879 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1908 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 1968 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 2114 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 2125 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 2225 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 2277 `handle`: exempt: error is returned as reply, or in-memory pending gate and user input parsing
- 2622 `tempvoice_announcement_target`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 2683 `spawn_command`: exempt: channel send to a dropped receiver

## dl-voice/src/tempvoice/interface/lane_clicks.rs (1)

- 43 `handle_lane_click`: exempt: click outside a panel has no fixed lane

## dl-voice/src/tempvoice/lane_panel.rs (1)

- 58 `parse_lane_action`: exempt: parser or validator of input or stored text, no database or Discord result is dropped

## dl-voice/src/tempvoice/lane_panel/service.rs (5)

- 91 `start`: exempt: in-memory value or lock, no database or Discord read
- 305 `remember`: fixed: failed write returns false
- 430 `claim_ready`: exempt: claim check reads no database
- 451 `owned_view`: exempt: display fallback, category the engine knows
- 461 `owned_view`: exempt: display fallback, category the engine knows

## dl-voice/src/tempvoice/logic.rs (2)

- 67 `rank_score`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 192 `next_name`: exempt: parser or validator of input or stored text, no database or Discord result is dropped

## dl-voice/src/tracker.rs (11)

- 63 `from_json`: exempt: parser or validator of input or stored text, no database or Discord result is dropped
- 227 `config`: fixed: failed default write warns and is not cached
- 292 `is_opted_out`: fixed: returns the read error
- 311 `opted_out_among`: fixed: a read error counts as opted out for this run
- 322 `opted_out_among`: fixed: a read error counts as opted out for this run
- 325 `opted_out_among`: fixed: a read error counts as opted out for this run
- 330 `opted_out_among`: fixed: a read error counts as opted out for this run
- 392 `visible_co_players`: fixed: read error is returned, the arms convert ids
- 398 `visible_co_players`: fixed: read error is returned, the arms convert ids
- 418 `update_channel`: exempt: reconcile error is logged and retried; name is a display fallback
- 435 `update_channel`: exempt: reconcile error is logged and retried; name is a display fallback

## Statements `let _ =` and `if let Err(` not listed above (95)

- bot/serversync.rs 2134 `write_static_v2_messages`: fixed: the error is logged, returned or answered
- bot/serversync.rs 6045 `build_server_guide_config`: exempt: the validation error is returned
- bot/serversync.rs 6143 `build_welle2b_onboarding_config`: exempt: the validation error is returned
- bot/serversync.rs 6220 `build_welle2b_onboarding_config`: exempt: the validation error is returned
- bot/serversync.rs 8227 `http_snapshot`: exempt: the request is rejected
- bot/serversync.rs 8241 `http_rollback_export`: exempt: the request is rejected
- bot/serversync.rs 8265 `http_diff`: exempt: the request is rejected
- bot/serversync.rs 8285 `http_restore`: exempt: the request is rejected
- bot/serversync.rs 8307 `http_onboarding_preview`: exempt: the request is rejected
- bot/serversync.rs 8321 `http_serverguide_preview`: exempt: the request is rejected
- bot/serversync.rs 8335 `http_archive_enable`: exempt: the request is rejected
- bot/serversync.rs 8349 `http_archive_disable`: exempt: the request is rejected
- bot/serversync.rs 8370 `http_regelwerk_publish`: exempt: the request is rejected
- bot/serversync.rs 8393 `http_regelwerk_apply`: exempt: the request is rejected
- bot/serversync.rs 8416 `http_support_apply`: exempt: the request is rejected
- bot/serversync.rs 8439 `http_faq_apply`: exempt: the request is rejected
- bot/serversync.rs 8461 `http_welcome_preview`: exempt: the request is rejected
- bot/serversync.rs 8476 `http_welcome_apply`: exempt: the request is rejected
- bot/serversync.rs 8499 `http_rang_guide_apply`: exempt: the request is rejected
- bot/serversync.rs 8522 `http_router_apply`: exempt: the request is rejected
- bot/serversync.rs 8545 `http_lfg_panel_apply`: exempt: the request is rejected
- bot/serversync.rs 8568 `http_onboarding_apply`: exempt: the request is rejected
- bot/serversync.rs 8591 `http_serverguide_apply`: exempt: the request is rejected
- bot/serversync.rs 8622 `http_apply`: exempt: the request is rejected
- dl-community/src/tags.rs 221 `set_user_tag`: exempt: channel send or once cell, no database or Discord result
- dl-community/src/tags.rs 258 `clear_user_tag`: exempt: channel send or once cell, no database or Discord result
- dl-community/src/tags.rs 326 `add_mod_tag`: exempt: channel send or once cell, no database or Discord result
- dl-community/src/tags.rs 368 `remove_mod_tag`: exempt: channel send or once cell, no database or Discord result
- dl-community/src/tags.rs 448 `cleanup_expired`: fixed: failed delete returns, cache and events stay unchanged
- dl-community/src/tags.rs 470 `cleanup_expired`: exempt: channel send or once cell, no database or Discord result
- dl-voice/src/glue.rs 1688 `send_log`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/glue.rs 1703 `delete_message`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/glue.rs 2246 `forward_to_owner`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/glue.rs 2263 `delete_feedback_prompt`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/glue.rs 2427 `send_dm`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/lfg_panel.rs 940 `store_panel_metadata`: exempt: format marker only, a failure republishes the panel
- dl-voice/src/lfg_panel.rs 1912 `ranked_allowed`: exempt: unused value, no result involved
- dl-voice/src/lfg_panel.rs 2022 `handle_watch_activate`: fixed: failed write answers with a failure
- dl-voice/src/lfg_panel.rs 2082 `save_user_preset`: exempt: silent memory of the last draft, warns, no reply claims it was saved
- dl-voice/src/lfg_panel.rs 2510 `delete_lfg_reservation`: exempt: logs, the reconcile removes the stale reservation
- dl-voice/src/lfg_panel.rs 2828 `handle_open_lane`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/lfg_panel.rs 2929 `handle_join`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/lfg_panel.rs 3111 `close_post`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/lfg_panel.rs 3169 `reconcile_once`: exempt: warns, the next reconcile retries
- dl-voice/src/rank.rs 657 `reconcile_channel`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/rank.rs 705 `reconcile_channel`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/rank.rs 816 `clear_rank_overwrites`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/router.rs 644 `store_panel_metadata`: exempt: format marker only, a failure republishes the panel
- dl-voice/src/router.rs 1592 `maybe_send_intro_dm_with_placement`: fixed: transaction abandoned, the DM is taken back or marked uncertain
- dl-voice/src/router.rs 1731 `persist_intro_uncertain`: exempt: logs and returns
- dl-voice/src/router.rs 1790 `spawn_lane_from_current_voice_with_role_ids`: exempt: unused value, no result involved
- dl-voice/src/router.rs 2253 `handle`: fixed: failed write answers with an error sentence
- dl-voice/src/router.rs 2282 `handle`: fixed: failed write answers with an error sentence
- dl-voice/src/status.rs 698 `persist_voice_watch`: fixed: the error is logged, returned or answered
- dl-voice/src/status.rs 1177 `trace_reply`: exempt: unused value, no result involved
- dl-voice/src/status.rs 1187 `snapshot_reply`: exempt: unused value, no result involved
- dl-voice/src/tempvoice/engine.rs 434 `announce_new_lanes_to`: exempt: channel send or once cell, no database or Discord result
- dl-voice/src/tempvoice/engine.rs 439 `announce_new_lane`: exempt: channel send or once cell, no database or Discord result
- dl-voice/src/tempvoice/engine.rs 726 `rehydrate`: exempt: warns, the next start writes the source again
- dl-voice/src/tempvoice/engine.rs 838 `backfill_owner`: fixed: returns before memory changes
- dl-voice/src/tempvoice/engine.rs 1054 `create_lane_from`: fixed: the error is logged, returned or answered
- dl-voice/src/tempvoice/engine.rs 1226 `create_router_lane_inner`: fixed: lane is removed and the error returned
- dl-voice/src/tempvoice/engine.rs 1252 `create_router_lane_inner`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 1375 `create_lane_inner`: fixed: lane is removed and the error returned
- dl-voice/src/tempvoice/engine.rs 1405 `create_lane_inner`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 1905 `apply_tag_filter`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 1927 `set_tag_block`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2025 `toggle_lurker`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2042 `toggle_lurker`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2052 `toggle_lurker`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2061 `toggle_lurker`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2069 `toggle_lurker`: fixed: role is taken back and the failure answered
- dl-voice/src/tempvoice/engine.rs 2075 `toggle_lurker`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2089 `toggle_lurker`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2094 `toggle_lurker`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2115 `cleanup_lurker_on_leave`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2119 `cleanup_lurker_on_leave`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2130 `cleanup_lurker_on_leave`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2326 `switch_lane_mode`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2341 `switch_lane_mode`: fixed: failed write answers with an error sentence
- dl-voice/src/tempvoice/engine.rs 2383 `switch_lane_mode`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2454 `refresh_name`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2548 `apply_owner_settings`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/engine.rs 2627 `apply_owner_default_preset`: exempt: Discord write only, fire and forget, no database write or read result is dropped
- dl-voice/src/tempvoice/interface.rs 286 `remove_interface_message`: exempt: orphaned panel record, the next refresh tries again
- dl-voice/src/tempvoice/interface.rs 322 `refresh_global_interface_messages`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/interface.rs 352 `global_panel_body_for_cutover`: exempt: unused value, no result involved
- dl-voice/src/tempvoice/interface.rs 1574 `handle`: fixed: the error is logged, returned or answered
- dl-voice/src/tempvoice/interface.rs 1591 `handle`: fixed: the error is logged, returned or answered
- dl-voice/src/tempvoice/interface.rs 1619 `handle`: fixed: the error is logged, returned or answered
- dl-voice/src/tempvoice/interface.rs 1826 `handle`: exempt: Discord write only, the failure is logged, returned or answered, no database write or read result is dropped
- dl-voice/src/tempvoice/interface.rs 2139 `handle`: fixed: the error is logged, returned or answered
- dl-voice/src/tempvoice/interface.rs 2183 `handle`: fixed: failed write answers with an error sentence
- dl-voice/src/tempvoice/lane_panel/service.rs 373 `forget`: exempt: warns, the record stays and is read again on the next start
- dl-voice/src/tracker.rs 611 `finalize`: fixed: the error is logged, returned or answered

## Round 2 (2026-12-29)

Replaces every earlier verdict in this file whose reason was "Discord only", "Discord write only" or "fire and forget". Line numbers are those of the Round 2 code.

| Call site | Verdict |
|---|---|
| `glue.rs` 1701 `send_log` | exempt: log channel post, no reply, state or panel mentions it |
| `glue.rs` 1716 `delete_message` | exempt: removes an old message, no reply claims the removal |
| `glue.rs` 2259 `forward_to_owner` | exempt: background notice from the feedback flow, logged, caller outside this branch |
| `glue.rs` 2276 `delete_feedback_prompt` | exempt: removes a prompt, no reply claims the removal |
| `glue.rs` 2440 `send_dm` | exempt: the port has no result, logged, no state is stored from it |
| `lfg_panel.rs` 2830 `handle_open_lane` tags | exempt: the reply names the lane, which exists; the queued render writes the tags again |
| `lfg_panel.rs` 2916, 2931 `handle_join` | checked: both failures are answered |
| `lfg_panel.rs` 3141 `close_post` tags | exempt: the post is closed in the database and archived, tags are decoration |
| `rank.rs` empty channel reset in `reconcile_channel` | fixed: failure keeps the anchor and returns partial |
| `rank.rs` overwrites in `reconcile_channel` | fixed: failure returns partial |
| `rank.rs` rename in `reconcile_channel` | fixed: failure is kept and retried, returns partial until it works; a cooldown skip is deferred and retried |
| `rank.rs` `clear_rank_overwrites` | fixed: returns whether the rights were removed |
| `engine.rs` 1274, 1423 lane row | checked: failure ends the creation |
| `engine.rs` 1300, 1453 member move | checked: failure is returned or cleans up the lane |
| `engine.rs` 1312 preset minimum rank on router lane | exempt: the reply names lane and mode, not the minimum rank; lane name and state stay without it |
| `engine.rs` 1975 `apply_tag_filter` | fixed: result reaches the reply |
| `engine.rs` 2002 `set_tag_block` | fixed: result reaches the reply |
| `engine.rs` 2109, 2117, 2127 `toggle_lurker` role, row, seat | fixed: failure is undone and answered |
| `engine.rs` 2133, 2158 undo of a failed lurker start | exempt: the reply already says it failed, logged |
| `engine.rs` 2141, 2210 lurker nickname | fixed: the reply says it |
| `engine.rs` 2189, 2202 lurker end | fixed: failure is answered, the row stays |
| `engine.rs` 2253 row restore | exempt: already in a failure path, logged, see "Not changed" |
| `engine.rs` 2274, 2282 `cleanup_lurker_on_leave` | fixed: failure keeps the row, gone targets count as done |
| `engine.rs` 2289 nickname after leave | exempt: background on leave, no reply; the row is already gone |
| `engine.rs` `switch_lane_mode` category, store, limit, name, rename | fixed: `ModeSwitch` names what failed |
| `engine.rs` 2633 `refresh_name` | exempt: no reply or panel states the channel name, the next refresh compares with the live name and renames again |
| `engine.rs` 2730 `apply_owner_settings` | exempt: background on lane creation and owner change, no reply names the language filter; the stored preference is unchanged and applied on the next owner change |
| `engine.rs` 2792 to 2833 `apply_owner_default_preset` | exempt: background after a claim or owner change, the claim reply states only the ownership |
| `interface.rs` 330 `refresh_global_interface_messages` | exempt: background refresh, failure is logged and the next refresh edits again |
| `interface.rs` 1886 ban disconnect | checked: the reply says the ban is set and the person may still be in the call |
| `router.rs` `smart_route` voice move | fixed: the reply claims the move only when it happened |

Count: 31 rows. 11 fixed, 4 checked as already answered, 16 exempt.
