SET LOCAL lock_timeout TO '5s';

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 100, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('coaching', 'bans'),
           ('coaching', 'coach_applications'),
           ('coaching', 'coach_onboarding'),
           ('coaching', 'coach_rotation'),
           ('coaching', 'coachees'),
           ('coaching', 'coaches'),
           ('coaching', 'effect_attempts'),
           ('coaching', 'launch_steps'),
           ('coaching', 'sessions_legacy'),
           ('scrim', 'announcement_drafts'),
           ('scrim', 'audit_actor_pseudonyms'),
           ('scrim', 'command_receipts'),
           ('scrim', 'inbox_events'),
           ('scrim', 'match_request_batches'),
           ('scrim', 'participants'),
           ('scrim', 'runtime_control_history'),
           ('scrim', 'slot_presets'),
           ('scrim', 'teams'),
           ('turnier', 'audit_log'),
           ('turnier', 'comp_lobbies'),
           ('turnier', 'discord_tasks'),
           ('turnier', 'player_points'),
           ('turnier', 'tournament_dm_optout'),
           ('turnier', 'tournament_presets')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 90, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('coaching', 'appointments'),
           ('coaching', 'requests'),
           ('scrim', 'announcement_approvals'),
           ('scrim', 'lagebild_snapshots'),
           ('scrim', 'match_requests'),
           ('scrim', 'matches'),
           ('scrim', 'outbox_effects'),
           ('scrim', 'team_members'),
           ('turnier', 'comp_members'),
           ('turnier', 'tournaments')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 80, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('coaching', 'request_opt_outs'),
           ('coaching', 'sessions'),
           ('coaching', 'suggestion_log'),
           ('scrim', 'effect_receipts'),
           ('scrim', 'lagebild_corrections'),
           ('scrim', 'lagebild_evidences'),
           ('scrim', 'match_lineup_snapshots'),
           ('scrim', 'match_request_reminders'),
           ('scrim', 'match_request_responses'),
           ('scrim', 'match_result_refs'),
           ('scrim', 'replacement_needs'),
           ('scrim', 'status_publication_approvals'),
           ('scrim', 'voice_channels'),
           ('turnier', 'bracket_mini_groups'),
           ('turnier', 'captain_pick_sessions'),
           ('turnier', 'groups'),
           ('turnier', 'pug_requests'),
           ('turnier', 'sent_start_reminders'),
           ('turnier', 'sent_tournament_reminders'),
           ('turnier', 'solo_balance_runs'),
           ('turnier', 'teams'),
           ('turnier', 'tournament_casters'),
           ('turnier', 'tournament_checkins'),
           ('turnier', 'tournament_proposals'),
           ('turnier', 'tournament_signals')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 70, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('coaching', 'coach_reviews'),
           ('coaching', 'goals'),
           ('coaching', 'session_notes'),
           ('coaching', 'surveys'),
           ('scrim', 'match_request_reminder_effects'),
           ('scrim', 'match_result_clarifications'),
           ('scrim', 'match_result_selection_events'),
           ('scrim', 'match_result_selections'),
           ('scrim', 'replacement_candidates'),
           ('scrim', 'status_publication_effects'),
           ('turnier', 'bracket_matches'),
           ('turnier', 'discord_message_anchors'),
           ('turnier', 'group_matches'),
           ('turnier', 'group_teams'),
           ('turnier', 'team_applications'),
           ('turnier', 'team_members'),
           ('turnier', 'tournament_proposal_feedback'),
           ('turnier', 'tournament_proposal_votes'),
           ('turnier', 'tournament_signups')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 60, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('coaching', 'milestones'),
           ('scrim', 'ai_runs'),
           ('scrim', 'replacement_requests'),
           ('turnier', 'bracket_mini_group_teams'),
           ('turnier', 'captain_pick_pool'),
           ('turnier', 'checkins'),
           ('turnier', 'draft_sessions'),
           ('turnier', 'match_casters'),
           ('turnier', 'match_games'),
           ('turnier', 'match_result_reports'),
           ('turnier', 'match_results'),
           ('turnier', 'sent_match_reminders'),
           ('turnier', 'solo_balance_waitlist'),
           ('turnier', 'team_invitations')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 50, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('scrim', 'ai_decision_refs'),
           ('scrim', 'observer_sessions'),
           ('scrim', 'replacement_request_effects'),
           ('turnier', 'draft_actions')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 40, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('scrim', 'audit_events'),
           ('scrim', 'observer_commands')
       );

UPDATE core.guild_table_registry
   SET purge_action = 'delete', guild_path = 'guild_id', purge_order = 30, reason = NULL
 WHERE (schema_name, table_name) IN (
           ('scrim', 'observer_decisions')
       );
