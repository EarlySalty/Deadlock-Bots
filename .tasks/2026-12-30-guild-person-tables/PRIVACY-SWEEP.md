# Privacy sweep of the self-service export

Source of truth: `EXPORT_PRIVACY` and `SPECIAL_EXPORT_KEYS` in `rust/crates/dl-community/src/privacy.rs`. The test `every_export_column_of_another_person_is_classified` fails when an exported relation with another person's column has an unclassified or stale column; `export_never_returns_another_persons_data` seeds a second person and asserts that nothing of them appears; it fails when a relation that needs classification has no seed.

Own values are compared with the requester's Discord id (as text); JSON and free text also keep the requester's steam ids. Null stays null. A rule whose owner column is missing from a row treats the row as foreign.

On top of the relation rules, every exported row masks foreign mentions and ids in the caller-built key columns of `MASKED_KEY_COLUMNS`: `block_key`, `correlation_id`, `idempotency_key`, `operation_id`, `request_id`, `source_event_id`, `workflow_key`.

## Relations with a rule

| Relation | Export keys | Rule |
|---|---|---|
| activity.journey_events | journey_events.user_id | recursive JSON redaction: metadata |
| activity.journey_user_state | journey_user_state.user_id | recursive JSON redaction: metadata |
| activity.member_events | member_events.user_id | recursive JSON redaction: metadata |
| activity.text_conversation_log | text_conversation_log.user_id | lists, keep own entries only: co_participant_ids |
| activity.voice_feedback_requests | voice_feedback_requests.user_id | lists, keep own entries only: co_player_names; mask foreign mentions and ids in text: error_message |
| activity.voice_mate_ratings | voice_mate_ratings.rater_user_id, voice_mate_ratings_as_mate.mate_user_id | unless requester = `rater_user_id`: redact rater_user_id, comment; unless requester = `mate_user_id`: redact mate_user_id |
| activity.voice_session_log | voice_session_log.user_id | cleared: co_player_ids |
| bot.action_outbox | action_outbox.payload.requester_id, action_outbox.user_id | unless requester = `user_id`: redact user_id; recursive JSON redaction: payload; mask foreign mentions and ids in text: anchor, error |
| bot.ai_decision_ledger | ai_decision_ledger.subject_user_id | recursive JSON redaction: payload; mask foreign mentions and ids in text: input_summary, reason, action_taken, outcome |
| bot.claimed_threads | claimed_threads.assigned_user_id | unless requester = `assigned_user_id`: redact assigned_user_id; unless requester = `claimed_by_id`: redact claimed_by_id |
| bot.concierge_pate_requests | concierge_pate_requests_pate.pate_id, concierge_pate_requests_user.user_id | unless requester = `user_id`: redact user_id; unless requester = `pate_id`: redact pate_id |
| bot.concierge_patenschaften | concierge_patenschaften_pate.pate_id, concierge_patenschaften_user.user_id | unless requester = `user_id`: redact user_id; unless requester = `pate_id`: redact pate_id |
| bot.server_faq_logs | server_faq_logs.user_id | recursive JSON redaction: metadata |
| coaching.bans | coaching_bans.discord_user_id | mask foreign mentions and ids in text: reason |
| coaching.coach_applications | coaching_coach_applications.discord_user_id | unless requester = `reviewed_by`: redact reviewed_by |
| coaching.coachees | coaching_coachees.discord_user_id | mask foreign mentions and ids in text: notes, current_focus |
| coaching.requests | coaching_requests.assigned_coach_id, coaching_requests.discord_user_id, coaching_requests.preferred_coach_id | unless requester = `discord_user_id`: redact discord_user_id, discord_username, coachee_id, rank, subrank, hero, games_played, hours_played, availability, current_problems, ai_summary, ai_insights_json, scheduled_slot, experience_key, time_keys; unless requester = `assigned_coach_id`: redact assigned_coach_id, assigned_coach_username; unless requester = `preferred_coach_id`: redact preferred_coach_id |
| coaching.sessions | coaching_sessions.coach_id, coaching_sessions.user_id | unless requester = `discord_user_id`: redact discord_user_id, discord_username, coachee_id; unless requester = `coach_id`: redact coach_id |
| community.team_applications | community_team_applications.applicant_user_id, community_team_applications.reviewer_user_id | unless requester = `applicant_user_id`: redact applicant_user_id, applicant_name, answers; unless requester = `reviewer_user_id`: redact reviewer_user_id; mask foreign mentions and ids in text: status_note (unless requester = `reviewer_user_id`) |
| community_points.ledger | community_points_ledger.user_id | recursive JSON redaction: meta |
| core.dev_access_grants | dev_access_grants.target_user_id | unless requester = `target_user_id`: redact target_user_id, github_login, github_user_id |
| core.dev_access_requests | dev_access_requests.requested_by, dev_access_requests.target_user_id | unless requester = `requested_by`: redact requested_by; unless requester = `target_user_id`: redact target_user_id, github_login, github_user_id |
| core.guild_installs | guild_installs.deletion_requested_by, guild_installs.installed_by, guild_installs.owner_id | unless requester = `owner_id`: redact owner_id; unless requester = `installed_by`: redact installed_by; unless requester = `deletion_requested_by`: redact deletion_requested_by; mask foreign mentions and ids in text: owner_pause_reason, owner_stop_reason |
| core.guild_user_mod_tags | guild_user_mod_tags.set_by, guild_user_mod_tags.user_id | unless requester = `user_id`: redact user_id, reason; unless requester = `set_by`: redact set_by; mask foreign mentions and ids in text: reason (unless requester = `set_by`) |
| core.user_mod_tags | user_mod_tags.user_id | unless requester = `user_id`: redact user_id, reason; unless requester = `set_by`: redact set_by; mask foreign mentions and ids in text: reason (unless requester = `set_by`) |
| guild_config.change_log | guild_config_change_log.actor_id | setting values: old_value, new_value |
| guild_config.owner_change_log | guild_config_owner_change_log.actor_id | setting values: old_value, new_value |
| moderation.ai_moderation_cases | ai_moderation_cases.user_id | unless requester = `mod_id`: redact mod_id; recursive JSON redaction: ai_raw; mask foreign mentions and ids in text: mod_deny_reason (unless requester = `mod_id`), ai_reason, messages_fact, ban_fact, timeout_fact |
| moderation.security_guard_incidents | security_guard_incidents.user_id | mask foreign mentions and ids in text: reason |
| scrim.match_request_reminders | scrim_match_request_reminders.approved_by_user_id.redacted | lists, keep own entries only: target_discord_user_ids, target_participant_ids; mask foreign mentions and ids in text: last_error |
| scrim.match_result_refs | scrim_match_result_refs.clarification_payload (projected), scrim_match_result_refs.normalized_result_json (projected), scrim_match_result_refs.raw_result_json (projected), scrim_match_result_refs.selected_by_user_id.redacted, scrim_match_result_refs.source_user_id.redacted | unless requester = `source_user_id`: redact source_user_id, source_display_name; unless requester = `selected_by_user_id`: redact selected_by_user_id, selection_reason, void_reason |
| scrim.matches | scrim_matches.coach_spectator_discord_id, scrim_matches.lobby_code_corrections (projected), scrim_matches.lobby_code_source_user_id.redacted, scrim_matches.result_json (projected) | unless requester = `lobby_code_source_user_id`: redact lobby_code_source_user_id, lobby_code_source_display_name, lobby_code_corrections; unless requester = `coach_spectator_discord_id`: redact coach_spectator_discord_id; lists, keep own entries only: when_text, result_json; recursive JSON redaction: lobby_code_corrections |
| scrim.participants | scrim_participants.discord_id | mask foreign mentions and ids in text: notes |
| scrim.replacement_needs | scrim_replacement_needs.created_by_user_id.redacted, scrim_replacement_needs.participant_id | unless requester = `created_by_user_id`: redact created_by_user_id, created_by_display_name; mask foreign mentions and ids in text: reason (unless requester = `created_by_user_id`) |
| steam.beta_invite_audit | beta_invite_audit.discord_id, beta_invite_audit:steam_id64 | unless requester = `discord_id`: redact discord_id, discord_name |
| steam.bot_event_log | bot_event_log.discord_id, bot_event_log:steam_id | unless requester = `discord_id`: redact discord_id; recursive JSON redaction: detail; mask foreign mentions and ids in text: reason |
| steam.invite_requests | invite_requests:steam_id64, invite_requests_target.target_discord_id | unless requester = `admin_id`: redact admin_id; unless requester = `target_discord_id`: redact target_discord_id |
| steam.steam_beta_invites | steam_beta_invites.discord_id, steam_beta_invites:steam_id64 | unless requester = `discord_id`: redact discord_id |
| steam.steam_friendship_miss_tracker | steam_friendship_miss_tracker.user_id, steam_friendship_miss_tracker:steam_id | unless requester = `user_id`: redact user_id |
| turnier.audit_log | turnier_audit_log.user_id | recursive JSON redaction: details |
| turnier.captain_pick_pool | turnier_captain_pick_pool.discord_id, turnier_captain_pick_pool.picked_by | unless requester = `discord_id`: redact discord_id, signup_id, score, signup_order; unless requester = `picked_by`: redact picked_by |
| turnier.match_casters | turnier_match_casters.discord_id | unless requester = `discord_id`: redact discord_id; unless requester = `assigned_by`: redact assigned_by |
| turnier.pug_requests | turnier_pug_requests.decided_by, turnier_pug_requests.requested_by | unless requester = `requested_by`: redact requested_by, requested_name; unless requester = `decided_by`: redact decided_by; mask foreign mentions and ids in text: decline_reason (unless requester = `decided_by`) |
| turnier.tournament_casters | turnier_tournament_casters.discord_id | unless requester = `discord_id`: redact discord_id; unless requester = `assigned_by`: redact assigned_by |
| voice.guild_lane_bans | guild_lane_bans.banned_id, guild_lane_bans.owner_id | unless requester = `owner_id`: redact owner_id; unless requester = `banned_id`: redact banned_id |
| voice.tempvoice_bans | tempvoice_bans.banned_id, tempvoice_bans.owner_id | unless requester = `owner_id`: redact owner_id; unless requester = `banned_id`: redact banned_id |
| voice.tempvoice_lanes | tempvoice_lanes.owner_id | unless requester = `owner_id`: redact owner_id; unless requester = `initial_owner_id`: redact initial_owner_id |

## Relations without a rule

| Relation | Export keys | Why none is needed |
|---|---|---|
| activity.guild_activity_patterns | guild_activity_patterns.user_id | only the requester: own identity, own content or system data |
| activity.guild_co_players | guild_co_players | redact_co_players (existing) |
| activity.guild_member_directory | guild_member_directory.user_id | only the requester: own identity, own content or system data |
| activity.guild_retention_tracking | guild_retention_tracking.user_id | only the requester: own identity, own content or system data |
| activity.guild_text_stats | guild_text_stats.user_id | only the requester: own identity, own content or system data |
| activity.interaction_events | interaction_events.user_id | only the requester: own identity, own content or system data |
| activity.lfg_watches | lfg_watches.user_id | only the requester: own identity, own content or system data |
| activity.live_player_state | live_player_state:steam_id | only the requester: own identity, own content or system data |
| activity.member_leave_surveys | member_leave_surveys.user_id | only the requester: own identity, own content or system data |
| activity.message_activity | message_activity.user_id | only the requester: own identity, own content or system data |
| activity.message_archive | message_archive.user_id | only the requester: own identity, own content or system data |
| activity.message_metadata_events | message_metadata_events.user_id | only the requester: own identity, own content or system data |
| activity.presence_daily_seen | presence_daily_seen.user_id | only the requester: own identity, own content or system data |
| activity.text_stats | text_stats.user_id | only the requester: own identity, own content or system data |
| activity.user_activity_patterns | user_activity_patterns.user_id | only the requester: own identity, own content or system data |
| activity.user_co_players | user_co_players | redact_co_players (existing) |
| activity.user_retention_messages | user_retention_messages.user_id | only the requester: own identity, own content or system data |
| activity.user_retention_tracking | user_retention_tracking.user_id | only the requester: own identity, own content or system data |
| activity.voice_feedback_responses | voice_feedback_responses.user_id | only the requester: own identity, own content or system data |
| activity.voice_metadata_events | voice_metadata_events.user_id | only the requester: own identity, own content or system data |
| activity.voice_open_sessions | voice_open_sessions.user_id | only the requester: own identity, own content or system data |
| bot.brain_build_receipt_followup | brain_build_receipt_followup.author_id | only the requester: own identity, own content or system data |
| bot.brain_daily_usage | brain_daily_usage.subject_id | only the requester: own identity, own content or system data |
| bot.brain_dm_origin | brain_dm_origin.user_id | only the requester: own identity, own content or system data |
| bot.concierge_conversations | concierge_conversations.user_id | only the requester: own identity, own content or system data |
| bot.concierge_profiles | concierge_profiles.user_id | only the requester: own identity, own content or system data |
| bot.customgames_tournament_signups | customgames_tournament_signups.user_id | only the requester: own identity, own content or system data |
| bot.dm_response_tracking | dm_response_tracking.user_id | only the requester: own identity, own content or system data |
| bot.faq_chat_messages | faq_chat_messages.session_id | only the requester: own identity, own content or system data |
| bot.faq_chat_sessions | faq_chat_sessions.user_id | only the requester: own identity, own content or system data |
| bot.guild_brain_daily_usage | guild_brain_daily_usage.subject_id | only the requester: own identity, own content or system data |
| bot.guild_concierge_profiles | guild_concierge_profiles.user_id | only the requester: own identity, own content or system data |
| bot.guild_dm_response_tracking | guild_dm_response_tracking.user_id | only the requester: own identity, own content or system data |
| bot.guild_pending_verify | guild_pending_verify.user_id | only the requester: own identity, own content or system data |
| bot.issue_reports | issue_reports.user_id | only the requester: own identity, own content or system data |
| bot.notification_log | notification_log.user_id | only the requester: own identity, own content or system data |
| bot.notification_queue | notification_queue.user_id | only the requester: own identity, own content or system data |
| bot.onboarding_pending_verify | onboarding_pending_verify.user_id | only the requester: own identity, own content or system data |
| bot.persistent_views | persistent_views.user_id | only the requester: own identity, own content or system data |
| bot.reaction_role_dm_log | reaction_role_dm_log.user_id | only the requester: own identity, own content or system data |
| bot.streamer_link_intents | streamer_link_intents.discord_id | only the requester: own identity, own content or system data |
| bot.streamer_link_state | streamer_link_state.record | projected SQL: subject never gets `by`, actor never gets the subject |
| bot.survey_responses | survey_responses.user_id | only the requester: own identity, own content or system data |
| bot.turnier_auth_tokens | turnier_auth_tokens.user_id | only the requester: own identity, own content or system data |
| bot.twitch_link_clicks | twitch_link_clicks.discord_user_id | only the requester: own identity, own content or system data |
| bot.twitch_streamers | twitch_streamers.discord_user_id | only the requester: own identity, own content or system data |
| coaching.coach_onboarding | coaching_coach_onboarding.coach_discord_id | only the requester: own identity, own content or system data |
| coaching.coaches | coaching_coaches.discord_user_id | only the requester: own identity, own content or system data |
| coaching.launch_steps | coaching_launch_steps.step | only the requester: own identity, own content or system data |
| coaching.request_opt_outs | coaching_request_opt_outs.coach_discord_id | only the requester: own identity, own content or system data |
| coaching.sessions_legacy | coaching_sessions_legacy.user_id | only the requester: own identity, own content or system data |
| coaching.suggestion_log | coaching_suggestion_log.coach_discord_id | only the requester: own identity, own content or system data |
| community.scout_privacy_epochs | scout_privacy_epochs.subject_hash | only the requester: own identity, own content or system data |
| community.scout_privacy_outbox | scout_privacy_outbox.discord_id | only the requester: own identity, own content or system data |
| community.streamer_suggestions | community_streamer_suggestions.discord_id | requester's own suggestion; the login and id name a public channel |
| community_points.twitch_streamer_daily | community_points_twitch_streamer_daily.user_id | requester's own streamer aggregates |
| community_points.twitch_viewer_activity_state | community_points_twitch_viewer_activity_state.subject_hash | only the requester: own identity, own content or system data |
| community_points.twitch_viewer_consents | community_points_twitch_viewer_consents.discord_id | only the requester: own identity, own content or system data |
| community_points.twitch_viewer_daily | community_points_twitch_viewer_daily.twitch_user_id | channel id is the public streamer channel |
| core.ai_price_table | ai_price_table.updated_by | only the requester: own identity, own content or system data |
| core.discord_platform_connections | discord_platform_connections.user_id | only the requester: own identity, own content or system data |
| core.discord_role_connection_sync_state | discord_role_connection_sync_state.user_id | only the requester: own identity, own content or system data |
| core.discord_role_connection_sync_state_rollback_backup | discord_role_connection_sync_state_rollback_backup.user_id | only the requester: own identity, own content or system data |
| core.discord_role_connection_tokens | discord_role_connection_tokens.user_id | only the requester: own identity, own content or system data |
| core.discord_role_connection_tokens_rollback_backup | discord_role_connection_tokens_rollback_backup.user_id | only the requester: own identity, own content or system data |
| core.foreign_brain_budget | foreign_brain_budget.updated_by | only the requester: own identity, own content or system data |
| core.guild_created_objects | guild_created_objects.created_by | only the requester: own identity, own content or system data |
| core.guild_settings | guild_settings.updated_by | only the requester: own identity, own content or system data |
| core.guild_user_tags | guild_user_tags.user_id | only the requester: own identity, own content or system data |
| core.steam_links | steam_links.user_id | only the requester: own identity, own content or system data |
| core.supporter_sources | supporter_sources.discord_id | only the requester: own identity, own content or system data |
| core.supporter_welcome_dms | supporter_welcome_dms.user_id | only the requester: own identity, own content or system data |
| core.user_data | user_data.user_id | only the requester: own identity, own content or system data |
| core.user_tags | user_tags.user_id | only the requester: own identity, own content or system data |
| core.users | core_users.discord_id | only the requester: own identity, own content or system data |
| guild_config.feature | guild_config_feature.updated_by | only the requester: own identity, own content or system data |
| guild_config.multi_server | guild_config_multi_server.updated_by | only the requester: own identity, own content or system data |
| moderation.ai_moderation_ragebait_hits | ai_moderation_ragebait_hits.user_id | only the requester: own identity, own content or system data |
| moderation.guild_scam_hash_exceptions | guild_scam_hash_exceptions.created_by | only the requester: own identity, own content or system data |
| portal.guild_visits | portal_guild_visits.user_id | only the requester: own identity, own content or system data |
| portal.legal_approvals | portal_legal_approvals.approved_by | only the requester: own identity, own content or system data |
| portal.provision_plans | portal_provision_plans.created_by | only the requester: own identity, own content or system data |
| portal.sessions | portal_sessions.user_id | only the requester: own identity, own content or system data |
| scrim.ai_runs | scrim_ai_runs.subject_id (projected) | subject projection on the row; idempotency_key through the key mask |
| scrim.announcement_approvals | scrim_announcement_approvals.decided_by_user_id.redacted | only the requester's own decisions; decision_data hashed |
| scrim.announcement_drafts | scrim_announcement_drafts.approved_by_user_id.redacted, scrim_announcement_drafts.created_by_user_id.redacted | projected SQL redacts the other actor, title, body and payload; block_key and idempotency_key through the key mask |
| scrim.audit_actor_pseudonyms | scrim_audit_actor_pseudonyms.actor_ref | requester's own pseudonym mapping |
| scrim.command_receipts | scrim_command_receipts.payload (projected), scrim_command_receipts.result_payload (projected) | only the requester: own identity, own content or system data |
| scrim.effect_receipts | scrim_effect_receipts.receipt_payload (projected) | only the requester: own identity, own content or system data |
| scrim.inbox_events | scrim_inbox_events.payload (projected) | only the requester: own identity, own content or system data |
| scrim.lagebild_corrections | scrim_lagebild_corrections.author_user_id.redacted | requester's own message and name |
| scrim.match_lineup_snapshots | scrim_match_lineup_snapshots.created_by_user_id.redacted, scrim_match_lineup_snapshots.lineup_payload (projected) | lineup_payload goes through the subject projection |
| scrim.match_request_batches | scrim_match_request_batches.created_by_user_id.redacted | requester's own template and name |
| scrim.match_request_responses | scrim_match_request_responses.discord_user_id | only the requester: own identity, own content or system data |
| scrim.match_requests | scrim_match_requests.released_by_user_id.redacted | projected SQL: own release only, free text redacted or hashed |
| scrim.match_result_clarifications | scrim_match_result_clarifications.request_payload (projected), scrim_match_result_clarifications.requested_by_user_id.redacted, scrim_match_result_clarifications.response_payload (projected) | projected: requester's own rows, payload columns hashed or projected |
| scrim.match_result_selection_events | scrim_match_result_selection_events.actor_pseudonym | projected pseudonymous events |
| scrim.match_result_selections | scrim_match_result_selections.selected_by_user_id.redacted | only rows the requester selected (own name and reason) |
| scrim.outbox_effects | scrim_outbox_effects.payload (projected) | only the requester: own identity, own content or system data |
| scrim.replacement_candidates | scrim_replacement_candidates.candidate_data (projected), scrim_replacement_candidates.score_data (projected), scrim_replacement_candidates.user_identity | subject projection on candidate and score data |
| scrim.replacement_requests | scrim_replacement_requests.request_payload (projected), scrim_replacement_requests.requested_by_user_id.redacted, scrim_replacement_requests.user_identity | projected SQL and subject projection |
| scrim.slot_presets | scrim_slot_presets.created_by_user_id.redacted | only the requester: own identity, own content or system data |
| scrim.status_publication_approvals | scrim_status_publication_approvals.decided_by_user_id.redacted | projected SQL redacts foreign target_id, hashes payload and decision_data |
| scrim.teams | scrim_teams.coach_discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_auto_failure_alerts | beta_invite_auto_failure_alerts.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_friendship_auto_poll | beta_invite_friendship_auto_poll.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_intent | beta_invite_intent.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_panel_clicks | beta_invite_panel_clicks.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_pending_payments | beta_invite_pending_payments.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_supporter_role_grants | beta_invite_supporter_role_grants.discord_id | only the requester: own identity, own content or system data |
| steam.beta_invite_tickets | beta_invite_tickets.discord_id | only the requester: own identity, own content or system data |
| steam.guild_beta_invite_poll | guild_beta_invite_poll.discord_id | only the requester: own identity, own content or system data |
| steam.guild_beta_invite_tickets | guild_beta_invite_tickets.discord_id | only the requester: own identity, own content or system data |
| steam.guild_nudge_state | guild_nudge_state.user_id | only the requester: own identity, own content or system data |
| steam.plus_priority_slots | plus_priority_slots.discord_id | only the requester: own identity, own content or system data |
| steam.plus_subscriptions | plus_subscriptions.discord_id | only the requester: own identity, own content or system data |
| steam.rank_history_visibility | rank_history_visibility.user_id | only the requester: own identity, own content or system data |
| steam.steam_cleanup_poll_state | steam_cleanup_poll_state.user_id | only the requester: own identity, own content or system data |
| steam.steam_friend_requests | steam_friend_requests:steam_id | only the requester: own identity, own content or system data |
| steam.steam_launch_tokens | steam_launch_tokens.user_id | only the requester: own identity, own content or system data |
| steam.steam_links_archive | steam_links_archive.user_id | only the requester: own identity, own content or system data |
| steam.steam_links_leave_archive | steam_links_leave_archive.user_id | only the requester: own identity, own content or system data |
| steam.steam_nudge_state | steam_nudge_state.user_id | only the requester: own identity, own content or system data |
| steam.steam_presence_watchlist | steam_presence_watchlist:steam_id | only the requester: own identity, own content or system data |
| steam.steam_quick_invites | steam_quick_invites.reserved_by | only the requester: own identity, own content or system data |
| steam.steam_rank_assignments | steam_rank_assignments.user_id | only the requester: own identity, own content or system data |
| steam.steam_rank_history | steam_rank_history.user_id | only the requester: own identity, own content or system data |
| steam.steam_rich_presence | steam_rich_presence:steam_id | only the requester: own identity, own content or system data |
| steam.steam_role_cleanup_pending | steam_role_cleanup_pending.user_id | only the requester: own identity, own content or system data |
| steam.v1_deliveries | steam_v1_deliveries.payload (projected) | only the requester: own identity, own content or system data |
| steam.v1_operation_events | steam_v1_operation_events.payload (projected) | only the requester: own identity, own content or system data |
| steam.v1_operation_results | steam_v1_operation_results.result_payload (projected) | only the requester: own identity, own content or system data |
| steam.v1_operations | steam_v1_operations.aggregate_id (projected), steam_v1_operations.payload (projected), steam_v1_operations.result_payload (projected), steam_v1_operations.subject_id (projected) | subject projection on the row and JSON; workflow_key and idempotency_key through the key mask |
| steam.v1_workflows | steam_v1_workflows.aggregate_id (projected), steam_v1_workflows.payload (projected), steam_v1_workflows.subject_id (projected) | subject projection on the row and JSON; workflow_key through the key mask |
| tierlist.meta_tier_lists | tierlist_meta_tier_lists.owner_id | only the requester: own identity, own content or system data |
| tierlist.meta_votes | tierlist_meta_votes.user_id | only the requester: own identity, own content or system data |
| turnier.checkins | turnier_checkins.discord_id | only the requester: own identity, own content or system data |
| turnier.player_points | turnier_player_points.discord_id | only the requester: own identity, own content or system data |
| turnier.rank_cache | turnier_rank_cache.discord_id | only the requester: own identity, own content or system data |
| turnier.sessions | turnier_sessions.discord_id | only the requester: own identity, own content or system data |
| turnier.solo_balance_waitlist | turnier_solo_balance_waitlist.discord_id | only the requester: own identity, own content or system data |
| turnier.team_applications | turnier_team_applications.discord_id | only the requester: own identity, own content or system data |
| turnier.team_invitations | turnier_team_invitations.discord_id | only the requester: own identity, own content or system data |
| turnier.team_members | turnier_team_members.discord_id | only the requester: own identity, own content or system data |
| turnier.tournament_checkins | turnier_tournament_checkins.discord_id | only the requester: own identity, own content or system data |
| turnier.tournament_dm_optout | turnier_tournament_dm_optout.discord_id | only the requester: own identity, own content or system data |
| turnier.tournament_signups | turnier_tournament_signups.discord_id | only the requester: own identity, own content or system data |
| turnier.user_consents | turnier_user_consents.discord_id | only the requester: own identity, own content or system data |
| turnier.user_profiles | turnier_user_profiles.discord_id | only the requester: own identity, own content or system data |
| voice.deadlock_voice_watch | deadlock_voice_watch:steam_id | only the requester: own identity, own content or system data |
| voice.guild_lane_owner_prefs | guild_lane_owner_prefs.owner_id | only the requester: own identity, own content or system data |
| voice.guild_lane_presets | guild_lane_presets.user_id | only the requester: own identity, own content or system data |
| voice.guild_lane_rank_prefs | guild_lane_rank_prefs.user_id | only the requester: own identity, own content or system data |
| voice.guild_router_feedback | guild_router_feedback.user_id | only the requester: own identity, own content or system data |
| voice.guild_router_intro | guild_router_intro.user_id | only the requester: own identity, own content or system data |
| voice.guild_router_prefs | guild_router_prefs.user_id | only the requester: own identity, own content or system data |
| voice.guild_voice_stats | guild_voice_stats.user_id | only the requester: own identity, own content or system data |
| voice.guild_voice_watch | guild_voice_watch:steam_id | only the requester: own identity, own content or system data |
| voice.lfg_posts | lfg_posts.owner_id | only the requester: own identity, own content or system data |
| voice.router_automove_feedback | router_automove_feedback.user_id | only the requester: own identity, own content or system data |
| voice.router_intro_dm | router_intro_dm.user_id | only the requester: own identity, own content or system data |
| voice.router_user_prefs | router_user_prefs.user_id | only the requester: own identity, own content or system data |
| voice.tempvoice_lurkers | tempvoice_lurkers.user_id | only the requester: own identity, own content or system data |
| voice.tempvoice_owner_prefs | tempvoice_owner_prefs.owner_id | only the requester: own identity, own content or system data |
| voice.tempvoice_presets | tempvoice_presets.user_id | only the requester: own identity, own content or system data |
| voice.tempvoice_rank_pref | tempvoice_rank_pref.user_id | only the requester: own identity, own content or system data |
| voice.voice_channel_anchors | voice_channel_anchors.user_id | only the requester: own identity, own content or system data |
| voice.voice_pair_guard_locks | voice_pair_guard_locks.blocked_user_id | only the requester: own identity, own content or system data |
| voice.voice_stats | voice_stats.user_id | only the requester: own identity, own content or system data |

Id-like columns that stay visible:

- `core.dev_access_grants.external_id`: the row is selected by `target_user_id` only, so it is the requester's own access.
- `scrim.status_publication_approvals.target_id`: `target_kind` names a match, match request, team or replacement, never a person.
- `match_id`, `team_id`, `need_id`, `candidate_id`, `request_id` numbers and other row ids are internal ids, not person identifiers. `participant_id` of another person is redacted by the projected replacement queries.
- Twitch streamer ids and logins name public channels.

Other key-like columns outside the key mask:

- `result_ref_id`, `old_result_ref_id`, `new_result_ref_id`, `superseded_by_ref_id`, `decision_ref_id`, `decision_ref_kind`: internal row references.
- `external_result_ref`: reference of the external match result.
- `core.steam_links.legacy_ref`, `core.supporter_sources.source_ref`: origin marker of the requester's own link or support (payment reference, fixed words, public channel login).
- `slot_key`, `tag_key`: configuration keys.
- `actor_ref`: the requester's own pseudonym mapping.
- `request_uid`, `ack_key_version`: internal counters and ids of the requester's own rows.
- `time_keys`, `experience_key`: form choices of the coachee, redacted for everybody else by the coaching rule.

Other export sections: `invite_privacy.*` and `clip_studio.*` come from their own modules, which already strip foreign ids. `kv` holds the requester's own entries; concierge claims keep their existing redaction. `steam_ids` and `user_privacy` are own data. Erasure is unchanged.

## Own choices (not requested explicitly)

- `voice_mate_ratings.rating` stays visible to the rated member; the rater id and comment do not.
- `preferred_coach_id` and `banned_id` are redacted although the requester chose that person, for consistency.
- Public streamer channel ids and logins stay.
- `user_mod_tags.reason` and `guild_user_mod_tags.reason` stay hidden from the setter (existing behaviour and test).
- `pug_requests.decline_reason` and `team_applications.status_note` stay with their author and are mention-masked for the subject.
- Masking id runs in the key columns and in `anchor` also removes message ids from the requester's own rows (for example `lfg:{message_id}:…`).
- In `scrim.match_lineup_snapshots` the existing row projection also redacts the requester's own display name when the lineup names other people. Unchanged from main.
- A new free-text column about others in a relation with only one person column is not detected by the classification check.

## Gate ledger lines (not written to the ledger: outside the fixer's files)

```json
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: user_mod_tags.set_by","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: voice_mate_ratings_as_mate","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: voice_mate_ratings","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: concierge_pate_requests_user","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: concierge_pate_requests_pate","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: pug_requests both keys","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: team_applications both keys","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: user_mod_tags.set_by (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: concierge user (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"instance","class":"self-service export returns another person's id, name or text: concierge pate (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: team_applications applicant (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: team_applications reviewer","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: coaching_requests.assigned_coach_id","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: coaching_requests.preferred_coach_id","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: coaching_sessions.coach_id","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: pug decided_by","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: pug requested_by","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: captain_pick_pool.discord_id","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: captain_pick_pool.picked_by","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: voice_mate_ratings rater (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: voice_mate_ratings mate (duplicate)","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: dev_access_requests target","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"untested","class":"self-service export returns another person's id, name or text: dev_access_requests requester","lesson":"declare the redaction per exported relation and fail a test on unclassified person columns"}
{"date":"2026-12-30","repo":"Deadlock-Bots","branch":"feat/multi-server-person-tables","round":1,"cause":"spec","class":"dm_optout sync trigger missing on per-server opt-out tables (LOW)","lesson":"open: needs a migration outside the fixer's files, no writer exists today"}
```
