BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP INDEX IF EXISTS coaching.bans_guild_person_uidx;
DROP INDEX IF EXISTS coaching.coach_rotation_guild_coach_uidx;
DROP INDEX IF EXISTS coaching.sessions_legacy_guild_person_uidx;
DROP INDEX IF EXISTS scrim.runtime_control_history_guild_epoch_uidx;
DROP INDEX IF EXISTS scrim.audit_actor_pseudonyms_guild_actor_uidx;
DROP INDEX IF EXISTS scrim.command_receipts_guild_idempotency_generation_uidx;
DROP INDEX IF EXISTS scrim.command_receipts_guild_active_idempotency_uidx;
DROP INDEX IF EXISTS scrim.inbox_events_guild_idempotency_generation_uidx;
DROP INDEX IF EXISTS scrim.inbox_events_guild_active_idempotency_uidx;
DROP INDEX IF EXISTS scrim.inbox_events_guild_source_event_uidx;
DROP INDEX IF EXISTS scrim.ai_runs_guild_idempotency_generation_uidx;
DROP INDEX IF EXISTS scrim.ai_runs_guild_active_idempotency_uidx;
DROP INDEX IF EXISTS scrim.announcement_drafts_guild_idempotency_generation_uidx;
DROP INDEX IF EXISTS scrim.announcement_drafts_guild_active_idempotency_uidx;
DROP INDEX IF EXISTS scrim.outbox_effects_guild_idempotency_generation_uidx;
DROP INDEX IF EXISTS scrim.outbox_effects_guild_active_idempotency_uidx;
DROP INDEX IF EXISTS turnier.player_points_guild_person_uidx;
DROP INDEX IF EXISTS turnier.tournament_presets_guild_preset_key_uidx;

COMMIT;
