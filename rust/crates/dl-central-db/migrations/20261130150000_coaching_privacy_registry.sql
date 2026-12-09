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
    ('coaching', 'suggestion_log', 'coach_discord_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Discord user id of the coach who received a suggestion, assignment or handoff and how they reacted; the row is deleted on coach erasure'),
    ('coaching', 'coach_onboarding', 'coach_discord_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Discord user id of a coach with welcome and reminder timestamps; the row is deleted on coach erasure')
ON CONFLICT (schema_name, table_name, column_name) DO UPDATE SET
    data_category = EXCLUDED.data_category,
    retention_action = EXCLUDED.retention_action,
    erasure_action = EXCLUDED.erasure_action,
    owner_service = EXCLUDED.owner_service,
    reason = EXCLUDED.reason;
