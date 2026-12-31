SET LOCAL lock_timeout TO '5s';

CREATE TRIGGER guild_parent_draft_id
    AFTER INSERT ON scrim.announcement_approvals
    FOR EACH ROW WHEN (NEW.draft_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'announcement_drafts', 'id', 'draft_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.lagebild_snapshots
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_batch_id
    AFTER INSERT ON scrim.match_requests
    FOR EACH ROW WHEN (NEW.batch_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_request_batches', 'id', 'batch_id');

CREATE TRIGGER guild_parent_team_a_id
    AFTER INSERT ON scrim.match_requests
    FOR EACH ROW WHEN (NEW.team_a_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_a_id');

CREATE TRIGGER guild_parent_team_b_id
    AFTER INSERT ON scrim.match_requests
    FOR EACH ROW WHEN (NEW.team_b_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_b_id');

CREATE TRIGGER guild_parent_team_a_id
    AFTER INSERT ON scrim.matches
    FOR EACH ROW WHEN (NEW.team_a_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_a_id');

CREATE TRIGGER guild_parent_team_b_id
    AFTER INSERT ON scrim.matches
    FOR EACH ROW WHEN (NEW.team_b_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_b_id');

CREATE TRIGGER guild_parent_winner_team_id
    AFTER INSERT ON scrim.matches
    FOR EACH ROW WHEN (NEW.winner_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'winner_team_id');

CREATE TRIGGER guild_parent_command_receipt_id
    AFTER INSERT ON scrim.outbox_effects
    FOR EACH ROW WHEN (NEW.command_receipt_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'command_receipts', 'id', 'command_receipt_id');

CREATE TRIGGER guild_parent_inbox_event_id
    AFTER INSERT ON scrim.outbox_effects
    FOR EACH ROW WHEN (NEW.inbox_event_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'inbox_events', 'id', 'inbox_event_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.team_members
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_participant_id
    AFTER INSERT ON scrim.team_members
    FOR EACH ROW WHEN (NEW.participant_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'participants', 'id', 'participant_id');

CREATE TRIGGER guild_parent_outbox_effect_id
    AFTER INSERT ON scrim.effect_receipts
    FOR EACH ROW WHEN (NEW.outbox_effect_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'outbox_effects', 'id', 'outbox_effect_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.lagebild_corrections
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_snapshot_id
    AFTER INSERT ON scrim.lagebild_corrections
    FOR EACH ROW WHEN (NEW.snapshot_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'lagebild_snapshots', 'id', 'snapshot_id');

CREATE TRIGGER guild_parent_snapshot_id
    AFTER INSERT ON scrim.lagebild_evidences
    FOR EACH ROW WHEN (NEW.snapshot_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'lagebild_snapshots', 'id', 'snapshot_id');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.match_lineup_snapshots
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_request_id
    AFTER INSERT ON scrim.match_request_reminders
    FOR EACH ROW WHEN (NEW.request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'request_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.match_request_reminders
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_request_id
    AFTER INSERT ON scrim.match_request_responses
    FOR EACH ROW WHEN (NEW.request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'request_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.match_request_responses
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_participant_id
    AFTER INSERT ON scrim.match_request_responses
    FOR EACH ROW WHEN (NEW.participant_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'participants', 'id', 'participant_id');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.match_result_refs
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_superseded_by_ref_id
    AFTER INSERT ON scrim.match_result_refs
    FOR EACH ROW WHEN (NEW.superseded_by_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'superseded_by_ref_id');

CREATE TRIGGER guild_parent_winner_team_id
    AFTER INSERT ON scrim.match_result_refs
    FOR EACH ROW WHEN (NEW.winner_team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'winner_team_id');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.replacement_needs
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_match_request_id
    AFTER INSERT ON scrim.replacement_needs
    FOR EACH ROW WHEN (NEW.match_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'match_request_id');

CREATE TRIGGER guild_parent_participant_id
    AFTER INSERT ON scrim.replacement_needs
    FOR EACH ROW WHEN (NEW.participant_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'participants', 'id', 'participant_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.replacement_needs
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_target_id_match
    AFTER INSERT ON scrim.status_publication_approvals
    FOR EACH ROW WHEN (NEW.target_kind = 'match' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_target_id_match_request
    AFTER INSERT ON scrim.status_publication_approvals
    FOR EACH ROW WHEN (NEW.target_kind = 'match_request' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_target_id_team
    AFTER INSERT ON scrim.status_publication_approvals
    FOR EACH ROW WHEN (NEW.target_kind = 'team' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.voice_channels
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_team_id
    AFTER INSERT ON scrim.voice_channels
    FOR EACH ROW WHEN (NEW.team_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'team_id');

CREATE TRIGGER guild_parent_reminder_id
    AFTER INSERT ON scrim.match_request_reminder_effects
    FOR EACH ROW WHEN (NEW.reminder_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_request_reminders', 'id', 'reminder_id');

CREATE TRIGGER guild_parent_outbox_effect_id
    AFTER INSERT ON scrim.match_request_reminder_effects
    FOR EACH ROW WHEN (NEW.outbox_effect_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'outbox_effects', 'id', 'outbox_effect_id');

CREATE TRIGGER guild_parent_result_ref_id
    AFTER INSERT ON scrim.match_result_clarifications
    FOR EACH ROW WHEN (NEW.result_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'result_ref_id');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.match_result_selection_events
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_result_ref_id
    AFTER INSERT ON scrim.match_result_selection_events
    FOR EACH ROW WHEN (NEW.result_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'result_ref_id');

CREATE TRIGGER guild_parent_old_result_ref_id
    AFTER INSERT ON scrim.match_result_selection_events
    FOR EACH ROW WHEN (NEW.old_result_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'old_result_ref_id');

CREATE TRIGGER guild_parent_new_result_ref_id
    AFTER INSERT ON scrim.match_result_selection_events
    FOR EACH ROW WHEN (NEW.new_result_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'new_result_ref_id');

CREATE TRIGGER guild_parent_match_id
    AFTER INSERT ON scrim.match_result_selections
    FOR EACH ROW WHEN (NEW.match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'match_id');

CREATE TRIGGER guild_parent_result_ref_id
    AFTER INSERT ON scrim.match_result_selections
    FOR EACH ROW WHEN (NEW.result_ref_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'result_ref_id');

CREATE TRIGGER guild_parent_need_id
    AFTER INSERT ON scrim.replacement_candidates
    FOR EACH ROW WHEN (NEW.need_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_needs', 'id', 'need_id');

CREATE TRIGGER guild_parent_participant_id
    AFTER INSERT ON scrim.replacement_candidates
    FOR EACH ROW WHEN (NEW.participant_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'participants', 'id', 'participant_id');

CREATE TRIGGER guild_parent_status_publication_approval_id
    AFTER INSERT ON scrim.status_publication_effects
    FOR EACH ROW WHEN (NEW.status_publication_approval_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'status_publication_approvals', 'id', 'status_publication_approval_id');

CREATE TRIGGER guild_parent_outbox_effect_id
    AFTER INSERT ON scrim.status_publication_effects
    FOR EACH ROW WHEN (NEW.outbox_effect_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'outbox_effects', 'id', 'outbox_effect_id');

CREATE TRIGGER guild_parent_lagebild_snapshot_id
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.lagebild_snapshot_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'lagebild_snapshots', 'id', 'lagebild_snapshot_id');

CREATE TRIGGER guild_parent_subject_id_match
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.subject_kind = 'match' AND NEW.subject_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'subject_id', 'bigint');

CREATE TRIGGER guild_parent_subject_id_match_request
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.subject_kind = 'match_request' AND NEW.subject_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'subject_id', 'bigint');

CREATE TRIGGER guild_parent_subject_id_team
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.subject_kind = 'team' AND NEW.subject_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'subject_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_runtime_control_history
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'runtime_control_history' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'runtime_control_history', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_announcement_approval
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'announcement_approval' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'announcement_approvals', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_status_publication_approval
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'status_publication_approval' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'status_publication_approvals', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_match_lineup_snapshot
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'match_lineup_snapshot' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_lineup_snapshots', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_match_result_ref
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'match_result_ref' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_decision_ref_id_match_result_clarification
    AFTER INSERT ON scrim.ai_runs
    FOR EACH ROW WHEN (NEW.decision_ref_kind = 'match_result_clarification' AND NEW.decision_ref_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_clarifications', 'id', 'decision_ref_id', 'bigint');

CREATE TRIGGER guild_parent_need_id
    AFTER INSERT ON scrim.replacement_requests
    FOR EACH ROW WHEN (NEW.need_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_needs', 'id', 'need_id');

CREATE TRIGGER guild_parent_candidate_id
    AFTER INSERT ON scrim.replacement_requests
    FOR EACH ROW WHEN (NEW.candidate_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_candidates', 'id', 'candidate_id');

CREATE TRIGGER guild_parent_participant_id
    AFTER INSERT ON scrim.replacement_requests
    FOR EACH ROW WHEN (NEW.participant_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'participants', 'id', 'participant_id');

CREATE TRIGGER guild_parent_run_id
    AFTER INSERT ON scrim.ai_decision_refs
    FOR EACH ROW WHEN (NEW.run_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'ai_runs', 'id', 'run_id');

CREATE TRIGGER guild_parent_target_id_match
    AFTER INSERT ON scrim.ai_decision_refs
    FOR EACH ROW WHEN (NEW.target_kind = 'match' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_target_id_match_request
    AFTER INSERT ON scrim.ai_decision_refs
    FOR EACH ROW WHEN (NEW.target_kind = 'match_request' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_target_id_team
    AFTER INSERT ON scrim.ai_decision_refs
    FOR EACH ROW WHEN (NEW.target_kind = 'team' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_target_id_ai_run
    AFTER INSERT ON scrim.ai_decision_refs
    FOR EACH ROW WHEN (NEW.target_kind = 'ai_run' AND NEW.target_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'ai_runs', 'id', 'target_id', 'bigint');

CREATE TRIGGER guild_parent_scrim_match_id
    AFTER INSERT ON scrim.observer_sessions
    FOR EACH ROW WHEN (NEW.scrim_match_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'scrim_match_id');

CREATE TRIGGER guild_parent_draft_code
    AFTER INSERT ON scrim.observer_sessions
    FOR EACH ROW WHEN (NEW.draft_code IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('turnier', 'draft_sessions', 'code', 'draft_code');

CREATE TRIGGER guild_parent_replacement_request_id
    AFTER INSERT ON scrim.replacement_request_effects
    FOR EACH ROW WHEN (NEW.replacement_request_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_requests', 'id', 'replacement_request_id');

CREATE TRIGGER guild_parent_outbox_effect_id
    AFTER INSERT ON scrim.replacement_request_effects
    FOR EACH ROW WHEN (NEW.outbox_effect_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'outbox_effects', 'id', 'outbox_effect_id');

CREATE TRIGGER guild_parent_entity_id_match
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'match' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'matches', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_match_request
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'match_request' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_requests', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_team
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'team' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'teams', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_replacement_need
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'replacement_need' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_needs', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_replacement_candidate
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'replacement_candidate' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_candidates', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_replacement_request
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'replacement_request' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'replacement_requests', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_match_result_ref
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'match_result_ref' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'match_result_refs', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_ai_run
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'ai_run' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'ai_runs', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_entity_id_ai_decision_ref
    AFTER INSERT ON scrim.audit_events
    FOR EACH ROW WHEN (NEW.entity_type = 'ai_decision_ref' AND NEW.entity_id ~ '^[1-9][0-9]{0,17}$')
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'ai_decision_refs', 'id', 'entity_id', 'bigint');

CREATE TRIGGER guild_parent_observer_session_id
    AFTER INSERT ON scrim.observer_commands
    FOR EACH ROW WHEN (NEW.observer_session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'observer_sessions', 'id', 'observer_session_id');

CREATE TRIGGER guild_parent_observer_session_id
    AFTER INSERT ON scrim.observer_decisions
    FOR EACH ROW WHEN (NEW.observer_session_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'observer_sessions', 'id', 'observer_session_id');

CREATE TRIGGER guild_parent_command_id
    AFTER INSERT ON scrim.observer_decisions
    FOR EACH ROW WHEN (NEW.command_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('scrim', 'observer_commands', 'id', 'command_id');
