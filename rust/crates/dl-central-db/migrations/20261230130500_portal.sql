SET LOCAL lock_timeout TO '5s';

CREATE SCHEMA IF NOT EXISTS portal;

CREATE TABLE IF NOT EXISTS portal.login_states (
    state_hash bytea PRIMARY KEY CHECK (octet_length(state_hash) = 32),
    context_hash bytea NOT NULL CHECK (octet_length(context_hash) = 32),
    flow text NOT NULL CHECK (flow <> ''),
    guild_id bigint CHECK (guild_id > 0),
    key_version integer NOT NULL CHECK (key_version > 0),
    verifier_enc bytea NOT NULL CHECK (length(verifier_enc) BETWEEN 29 AND 512),
    lang text NOT NULL CHECK (lang IN ('de', 'en')),
    return_path text NOT NULL CHECK (return_path <> ''),
    feature_key text,
    requested_permissions numeric(20, 0) CHECK (requested_permissions >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

CREATE TABLE IF NOT EXISTS portal.sessions (
    session_hash bytea PRIMARY KEY CHECK (octet_length(session_hash) = 32),
    user_id bigint NOT NULL CHECK (user_id > 0),
    display_name text,
    avatar_hash text,
    csrf_hash bytea NOT NULL CHECK (octet_length(csrf_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS portal_sessions_user_idx ON portal.sessions (user_id);
CREATE INDEX IF NOT EXISTS portal_sessions_expires_idx ON portal.sessions (expires_at);

CREATE TABLE IF NOT EXISTS portal.session_guilds (
    session_hash bytea NOT NULL REFERENCES portal.sessions (session_hash) ON DELETE CASCADE,
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    source text NOT NULL CHECK (source IN ('connect', 'login')),
    PRIMARY KEY (session_hash, guild_id)
);

CREATE TABLE IF NOT EXISTS portal.removed_guild_grants (
    session_hash bytea NOT NULL REFERENCES portal.sessions (session_hash) ON DELETE CASCADE,
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    expires_at timestamptz NOT NULL,
    PRIMARY KEY (session_hash, guild_id)
);

CREATE TABLE IF NOT EXISTS portal.guild_visits (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL CHECK (user_id > 0),
    first_at timestamptz NOT NULL DEFAULT now(),
    last_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE IF NOT EXISTS portal.provision_plans (
    plan_id uuid PRIMARY KEY,
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    created_by bigint CHECK (created_by > 0),
    settings_revision bigint NOT NULL CHECK (settings_revision >= 0),
    plan_hash bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    state text NOT NULL CHECK (state IN ('previewed', 'running', 'finished'))
);

CREATE TABLE IF NOT EXISTS portal.provision_items (
    plan_id uuid NOT NULL REFERENCES portal.provision_plans (plan_id) ON DELETE CASCADE,
    item_key text NOT NULL CHECK (item_key <> ''),
    kind text NOT NULL,
    slot_key text,
    name text NOT NULL,
    parent_ref text,
    payload jsonb NOT NULL,
    state text NOT NULL
        CHECK (state IN ('previewed', 'skipped', 'running', 'created', 'failed', 'uncertain')),
    object_id bigint CHECK (object_id > 0),
    error_code text,
    PRIMARY KEY (plan_id, item_key)
);

CREATE TABLE IF NOT EXISTS portal.legal_approvals (
    page text NOT NULL CHECK (page <> ''),
    lang text NOT NULL CHECK (lang IN ('de', 'en')),
    content_sha256 text NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    approved_at timestamptz NOT NULL DEFAULT now(),
    approved_by bigint CHECK (approved_by > 0),
    PRIMARY KEY (page, lang, content_sha256)
);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('portal', 'sessions', 'user_id', 'user_id', 'expire_with_domain',
     'delete_row_on_user_delete', 'dl-web', 'Web session of a signed in person; deleted on erasure'),
    ('portal', 'guild_visits', 'user_id', 'user_id', 'expire_with_domain',
     'delete_row_on_user_delete', 'dl-web', 'Who opened the settings of a server, shown to its admins; deleted on erasure'),
    ('portal', 'provision_plans', 'created_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-web', 'Who started a setup plan; cleared on erasure'),
    ('portal', 'legal_approvals', 'approved_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-web', 'Operator who approved a legal page; cleared on erasure')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT USAGE ON SCHEMA portal TO deadlock;
        GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA portal TO deadlock;
    END IF;
END
$roles$;
