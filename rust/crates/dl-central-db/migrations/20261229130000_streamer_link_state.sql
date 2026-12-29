SET LOCAL lock_timeout TO '5s';

CREATE TABLE bot.streamer_link_state (
    bucket TEXT NOT NULL CHECK (bucket IN ('processed', 'pending', 'manual_pending', 'legacy_import')),
    key TEXT NOT NULL CHECK (key <> ''),
    record JSONB NOT NULL CHECK (jsonb_typeof(record) = 'object'),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (bucket, key)
);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('bot', 'streamer_link_state', 'record', 'json_payload', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Remembers which Twitch streamers the link matcher already handled; Discord member references are removed by privacy::erase while the Twitch login stays handled');

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON bot.streamer_link_state TO deadlock;
    END IF;
END
$roles$;
