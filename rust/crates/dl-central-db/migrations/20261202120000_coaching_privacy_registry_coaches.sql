INSERT INTO core.privacy_field_registry(
    schema_name,
    table_name,
    column_name,
    data_category,
    retention_action,
    erasure_action,
    owner_service,
    reason
)
VALUES
    ('coaching', 'requests', 'assigned_coach_id', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Discord user id of the coach who claimed the request; nulled on coach erasure, the player request stays'),
    ('coaching', 'requests', 'preferred_coach_id', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Wish coach of the request, a website coach id or a Discord user id; a matching Discord id is nulled on coach erasure'),
    ('coaching', 'sessions', 'coach_id', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Discord user id of the coach of a session; nulled on coach erasure, the player session stays'),
    ('coaching', 'launch_steps', 'step', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Launch step markers; collected_dm:<Discord user id> rows are exported and deleted on coach erasure'),
    ('scrim', 'teams', 'coach_discord_id', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Discord user id of the team coach; nulled on coach erasure, the team stays'),
    ('scrim', 'matches', 'coach_spectator_discord_id', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Discord user id of the coach spectating a match; nulled on coach erasure, the match stays')
ON CONFLICT (schema_name, table_name, column_name) DO UPDATE SET
    data_category = EXCLUDED.data_category,
    retention_action = EXCLUDED.retention_action,
    erasure_action = EXCLUDED.erasure_action,
    owner_service = EXCLUDED.owner_service,
    reason = EXCLUDED.reason;
