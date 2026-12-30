SET LOCAL lock_timeout TO '5s';

CREATE TABLE IF NOT EXISTS portal.member_sessions (
    session_hash bytea PRIMARY KEY CHECK (octet_length(session_hash) = 32),
    user_id bigint NOT NULL CHECK (user_id > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS portal_member_sessions_user_idx ON portal.member_sessions (user_id);
CREATE INDEX IF NOT EXISTS portal_member_sessions_expires_idx ON portal.member_sessions (expires_at);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('portal', 'member_sessions', 'user_id', 'user_id', 'expire_with_domain',
     'delete_row_on_user_delete', 'dl-web', 'Member session of the clip page; deleted on erasure')
ON CONFLICT DO NOTHING;

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('portal', 'member_sessions', 'person', 'keep', NULL, NULL, 'dl-web', 'Member session, bound to a person and not to a server')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON portal.member_sessions TO deadlock;
    END IF;
END
$roles$;
