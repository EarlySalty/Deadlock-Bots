# Sweep members, gate round 1

One line per pattern hit on a Result in the production code of the branch (`line function: verdict`). Option fallbacks on in-memory values are counted in SWEEP-voice-panel-split.md and are not listed here.

## bot/main.rs (19)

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
- 2144 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2205 `main`: exempt: startup step that warns and is retried, or environment parsing
- 2396 `main`: exempt: startup step that warns and is retried, or environment parsing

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
- 1911 `smart_route`: exempt: voice move, fire and forget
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
- 2010 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2015 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2039 `toggle_lurker`: fixed: failed read or write is reported; name and limit reads are Discord cache
- 2112 `cleanup_lurker_on_leave`: fixed: stops when the delete fails
- 2362 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2371 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2378 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2380 `switch_lane_mode`: fixed: failed writes answer with an error sentence; the user limit is Discord only
- 2441 `refresh_name`: exempt: unknown creation time counts as old, no rename
- 2595 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2611 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2642 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2649 `apply_owner_default_preset`: fixed: failed reads and writes return or warn
- 2676 `claimed_owner_lane_base`: fixed: rank read error is returned
- 2726 `spawn_tag_listener`: exempt: a filter read error proceeds to apply_tag_filter, which reads again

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
