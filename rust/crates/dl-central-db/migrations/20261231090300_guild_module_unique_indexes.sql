SET LOCAL lock_timeout TO '5s';

CREATE UNIQUE INDEX bans_guild_person_uidx
    ON coaching.bans (guild_id, discord_user_id);

CREATE UNIQUE INDEX coach_rotation_guild_coach_uidx
    ON coaching.coach_rotation (guild_id, coach_id);

CREATE UNIQUE INDEX sessions_legacy_guild_person_uidx
    ON coaching.sessions_legacy (guild_id, user_id);

CREATE UNIQUE INDEX runtime_control_history_guild_epoch_uidx
    ON scrim.runtime_control_history (guild_id, control_key, epoch);

CREATE UNIQUE INDEX audit_actor_pseudonyms_guild_actor_uidx
    ON scrim.audit_actor_pseudonyms (guild_id, actor_type, actor_ref);

CREATE UNIQUE INDEX command_receipts_guild_idempotency_generation_uidx
    ON scrim.command_receipts (guild_id, command_scope, idempotency_key, idempotency_generation);

CREATE UNIQUE INDEX command_receipts_guild_active_idempotency_uidx
    ON scrim.command_receipts (guild_id, command_scope, idempotency_key)
    WHERE state IN ('received', 'processing', 'retry');

CREATE UNIQUE INDEX inbox_events_guild_idempotency_generation_uidx
    ON scrim.inbox_events (guild_id, event_source, idempotency_key, idempotency_generation);

CREATE UNIQUE INDEX inbox_events_guild_active_idempotency_uidx
    ON scrim.inbox_events (guild_id, event_source, idempotency_key)
    WHERE state IN ('received', 'processing', 'retry');

CREATE UNIQUE INDEX inbox_events_guild_source_event_uidx
    ON scrim.inbox_events (guild_id, event_source, source_event_id)
    WHERE source_event_id IS NOT NULL;

CREATE UNIQUE INDEX ai_runs_guild_idempotency_generation_uidx
    ON scrim.ai_runs (guild_id, run_kind, idempotency_key, idempotency_generation);

CREATE UNIQUE INDEX ai_runs_guild_active_idempotency_uidx
    ON scrim.ai_runs (guild_id, run_kind, idempotency_key)
    WHERE state IN ('queued', 'running', 'retry');

CREATE UNIQUE INDEX announcement_drafts_guild_idempotency_generation_uidx
    ON scrim.announcement_drafts (guild_id, idempotency_key, idempotency_generation);

CREATE UNIQUE INDEX announcement_drafts_guild_active_idempotency_uidx
    ON scrim.announcement_drafts (guild_id, idempotency_key)
    WHERE status IN ('draft', 'pending_approval', 'approved', 'publishing');

CREATE UNIQUE INDEX outbox_effects_guild_idempotency_generation_uidx
    ON scrim.outbox_effects (guild_id, effect_type, idempotency_key, idempotency_generation);

CREATE UNIQUE INDEX outbox_effects_guild_active_idempotency_uidx
    ON scrim.outbox_effects (guild_id, effect_type, idempotency_key)
    WHERE state IN ('pending', 'leased', 'retry');

CREATE UNIQUE INDEX player_points_guild_person_uidx
    ON turnier.player_points (guild_id, discord_id);

CREATE UNIQUE INDEX tournament_presets_guild_preset_key_uidx
    ON turnier.tournament_presets (guild_id, preset_key)
    WHERE preset_key IS NOT NULL;
