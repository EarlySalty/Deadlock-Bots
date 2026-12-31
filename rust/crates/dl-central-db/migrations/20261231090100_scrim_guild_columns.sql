SET LOCAL lock_timeout TO '5s';

ALTER TABLE scrim.announcement_drafts
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.audit_actor_pseudonyms
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.command_receipts
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.inbox_events
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_request_batches
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.participants
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.runtime_control_history
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.slot_presets
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.teams
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.announcement_approvals
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.lagebild_snapshots
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_requests
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.matches
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.outbox_effects
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.team_members
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.effect_receipts
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.lagebild_corrections
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.lagebild_evidences
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_lineup_snapshots
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_request_reminders
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_request_responses
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_result_refs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.replacement_needs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.status_publication_approvals
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.voice_channels
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_request_reminder_effects
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_result_clarifications
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_result_selection_events
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.match_result_selections
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.replacement_candidates
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.status_publication_effects
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.ai_runs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.replacement_requests
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.ai_decision_refs
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.observer_sessions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.replacement_request_effects
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.audit_events
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.observer_commands
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE scrim.observer_decisions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
