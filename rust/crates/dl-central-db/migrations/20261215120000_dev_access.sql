SET LOCAL lock_timeout TO '5s';
CREATE TABLE core.dev_access_requests (
    id BIGSERIAL PRIMARY KEY,
    action TEXT NOT NULL CHECK (action IN ('grant', 'revoke')),
    guild_id BIGINT NOT NULL,
    channel_id BIGINT NOT NULL,
    source_message_id BIGINT NOT NULL,
    prompt_message_id BIGINT,
    requested_by BIGINT,
    target_user_id BIGINT NOT NULL,
    github_login TEXT,
    github_user_id BIGINT,
    status TEXT NOT NULL CHECK (status IN ('pending', 'running', 'done', 'partial', 'expired', 'cancelled')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    confirmed_at TIMESTAMPTZ,
    claimed_at TIMESTAMPTZ,
    claim_seq BIGINT NOT NULL DEFAULT 0,
    finished_at TIMESTAMPTZ
);
CREATE INDEX dev_access_requests_target_idx ON core.dev_access_requests (target_user_id, created_at DESC);
CREATE UNIQUE INDEX dev_access_requests_one_running_idx ON core.dev_access_requests (target_user_id) WHERE status = 'running';
CREATE TABLE core.dev_access_steps (
    request_id BIGINT NOT NULL REFERENCES core.dev_access_requests (id) ON DELETE CASCADE,
    step_key TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('ok', 'manual', 'failed')),
    external_id TEXT,
    detail TEXT NOT NULL DEFAULT '',
    attempts INTEGER NOT NULL DEFAULT 1,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (request_id, step_key)
);
CREATE TABLE core.dev_access_grants (
    target_user_id BIGINT NOT NULL,
    resource TEXT NOT NULL,
    github_login TEXT,
    github_user_id BIGINT,
    external_id TEXT,
    link_sent_at TIMESTAMPTZ,
    prior_share_unknown BOOLEAN NOT NULL DEFAULT false,
    granted_request_id BIGINT NOT NULL REFERENCES core.dev_access_requests (id),
    granted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_request_id BIGINT REFERENCES core.dev_access_requests (id),
    revoked_at TIMESTAMPTZ,
    PRIMARY KEY (target_user_id, resource)
);
CREATE TABLE core.dev_access_reminders (
    reminder_key TEXT PRIMARY KEY,
    sent_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
INSERT INTO core.privacy_field_registry
(schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('core', 'dev_access_requests', 'requested_by', 'user_id', 'retain_audit', 'redact_on_user_delete', 'dl-bot', 'Discord id of the moderator who asked for the change'),
    ('core', 'dev_access_requests', 'target_user_id', 'user_id', 'retain_audit', 'delete_row_on_user_delete', 'dl-bot', 'Discord id of the person whose dev access changes'),
    ('core', 'dev_access_requests', 'github_login', 'pseudonym', 'retain_audit', 'delete_row_on_user_delete', 'dl-bot', 'GitHub login named in the request'),
    ('core', 'dev_access_grants', 'target_user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Discord id of the person holding the access'),
    ('core', 'dev_access_grants', 'github_login', 'pseudonym', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'GitHub login that was granted access'),
    ('core', 'dev_access_requests', 'github_user_id', 'free_text', 'retain_audit', 'delete_row_on_user_delete', 'dl-bot', 'Verified GitHub account id of the login'),
    ('core', 'dev_access_steps', 'external_id', 'free_text', 'retain_audit', 'delete_row_on_user_delete', 'dl-bot', 'GitHub invitation or Tailscale device invite id, never the invite link'),
    ('core', 'dev_access_steps', 'detail', 'free_text', 'retain_audit', 'delete_row_on_user_delete', 'dl-bot', 'Bot-written step result text'),
    ('core', 'dev_access_grants', 'github_user_id', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Verified GitHub account id of the granted login'),
    ('core', 'dev_access_grants', 'external_id', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'GitHub invitation or Tailscale device invite id, never the invite link');
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE ON core.dev_access_requests, core.dev_access_steps, core.dev_access_grants, core.dev_access_reminders TO deadlock;
        GRANT DELETE ON core.dev_access_requests, core.dev_access_grants TO deadlock;
        GRANT USAGE, SELECT ON SEQUENCE core.dev_access_requests_id_seq TO deadlock;
    END IF;
END $$;
