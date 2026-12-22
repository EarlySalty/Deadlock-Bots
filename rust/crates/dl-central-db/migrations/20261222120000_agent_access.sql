SET LOCAL lock_timeout TO '5s';
CREATE TABLE core.agent_access_switch (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    enabled BOOLEAN NOT NULL,
    changed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    changed_by TEXT NOT NULL
);
INSERT INTO core.agent_access_switch (enabled, changed_by) VALUES (true, 'migration');
CREATE TABLE core.agent_access_sessions (
    session_id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    target TEXT NOT NULL,
    code_hash TEXT NOT NULL UNIQUE CHECK (code_hash ~ '^[0-9a-f]{64}$'),
    token_hash TEXT UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    created_at TIMESTAMPTZ NOT NULL,
    code_expires_at TIMESTAMPTZ NOT NULL,
    redeemed_at TIMESTAMPTZ,
    expires_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ,
    end_reason TEXT CHECK (end_reason IN ('finished', 'killed', 'expired')),
    CHECK ((redeemed_at IS NULL) = (token_hash IS NULL)),
    CHECK ((redeemed_at IS NULL) = (expires_at IS NULL)),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
);
CREATE INDEX agent_access_sessions_open_idx ON core.agent_access_sessions (created_at) WHERE ended_at IS NULL;
CREATE TABLE core.agent_access_events (
    seq BIGSERIAL PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    session_id TEXT,
    agent_label TEXT,
    service TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('issue', 'redeem', 'redeem_rejected', 'validate_rejected', 'finish', 'expire', 'kill', 'switch_on', 'write', 'reject', 'reset')),
    at TIMESTAMPTZ NOT NULL,
    method TEXT,
    route TEXT,
    target TEXT,
    setting TEXT,
    old_value TEXT,
    new_value TEXT,
    result TEXT,
    category TEXT,
    entry_id TEXT,
    occurrences INTEGER NOT NULL DEFAULT 1 CHECK (occurrences >= 1)
);
CREATE INDEX agent_access_events_session_idx ON core.agent_access_events (session_id, seq);
CREATE INDEX agent_access_events_rejections_at_idx ON core.agent_access_events (at) WHERE kind IN ('redeem_rejected', 'validate_rejected', 'reject');
INSERT INTO core.privacy_field_registry
(schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('core', 'agent_access_switch', 'changed_by', 'pseudonym', 'retain_audit', 'manual_review', 'dl-web', 'Name of the admin actor who last changed the agent access switch'),
    ('core', 'agent_access_sessions', 'label', 'free_text', 'retain_audit', 'retain_non_personal', 'dl-web', 'Self-declared name of the signing-in agent'),
    ('core', 'agent_access_events', 'agent_label', 'free_text', 'retain_audit', 'retain_non_personal', 'dl-web', 'Self-declared name of the signing-in agent'),
    ('core', 'agent_access_events', 'target', 'free_text', 'retain_audit', 'manual_review', 'dl-web', 'Object an agent action referred to'),
    ('core', 'agent_access_events', 'old_value', 'free_text', 'retain_audit', 'manual_review', 'dl-web', 'Value of an own setting before an agent change'),
    ('core', 'agent_access_events', 'new_value', 'free_text', 'retain_audit', 'manual_review', 'dl-web', 'Value of an own setting written by an agent');
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, UPDATE ON core.agent_access_switch TO deadlock;
        GRANT SELECT, INSERT, UPDATE ON core.agent_access_sessions TO deadlock;
        GRANT SELECT, INSERT, DELETE ON core.agent_access_events TO deadlock;
        GRANT USAGE, SELECT ON SEQUENCE core.agent_access_events_seq_seq TO deadlock;
    END IF;
END $$;
