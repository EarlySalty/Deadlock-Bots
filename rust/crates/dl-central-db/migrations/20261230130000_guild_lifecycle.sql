SET LOCAL lock_timeout TO '5s';

CREATE OR REPLACE FUNCTION core.home_guild_id()
RETURNS bigint
LANGUAGE sql
IMMUTABLE
PARALLEL SAFE
AS $$ SELECT 1289721245281292288::bigint $$;

CREATE TABLE IF NOT EXISTS core.guild_installs (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    is_home boolean NOT NULL DEFAULT false,
    status text NOT NULL DEFAULT 'pending_setup'
        CHECK (status IN ('pending_setup', 'active', 'removed', 'deleting')),
    previous_status text
        CHECK (previous_status IN ('pending_setup', 'active')),
    name text,
    member_count integer CHECK (member_count >= 0),
    owner_id bigint CHECK (owner_id > 0),
    locale text,
    installed_by bigint CHECK (installed_by > 0),
    first_installed_at timestamptz NOT NULL DEFAULT now(),
    last_joined_at timestamptz,
    unavailable_since timestamptz,
    removed_at timestamptz,
    delete_after timestamptz,
    deletion_requested_by bigint CHECK (deletion_requested_by > 0),
    deletion_requested_at timestamptz,
    owner_paused_at timestamptz,
    owner_pause_reason text,
    owner_stopped_at timestamptz,
    owner_stop_reason text,
    CONSTRAINT guild_installs_home_is_never_deleted CHECK (
        NOT is_home OR (
            removed_at IS NULL
            AND delete_after IS NULL
            AND deletion_requested_at IS NULL
            AND status IN ('pending_setup', 'active')
        )
    ),
    CONSTRAINT guild_installs_removed_has_time
        CHECK ((status IN ('removed', 'deleting')) = (removed_at IS NOT NULL)),
    CONSTRAINT guild_installs_removed_has_previous_status
        CHECK (status <> 'removed' OR previous_status IS NOT NULL),
    CONSTRAINT guild_installs_delete_after_pair
        CHECK ((removed_at IS NULL) = (delete_after IS NULL)),
    CONSTRAINT guild_installs_delete_after_720_hours
        CHECK (delete_after = removed_at + interval '720 hours')
);

CREATE UNIQUE INDEX IF NOT EXISTS guild_installs_one_home_idx
    ON core.guild_installs (is_home) WHERE is_home;

CREATE OR REPLACE FUNCTION core.protect_home_install()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        IF OLD.is_home THEN
            RAISE EXCEPTION 'the home server row cannot be deleted' USING ERRCODE = '23514';
        END IF;
        RETURN OLD;
    END IF;
    IF OLD.is_home AND NOT NEW.is_home THEN
        RAISE EXCEPTION 'the home server cannot lose its home flag' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END
$$;

DROP TRIGGER IF EXISTS guild_installs_protect_home_trg ON core.guild_installs;
CREATE TRIGGER guild_installs_protect_home_trg
    BEFORE UPDATE OR DELETE ON core.guild_installs
    FOR EACH ROW EXECUTE FUNCTION core.protect_home_install();

INSERT INTO core.guild_installs (guild_id, is_home, status)
VALUES (core.home_guild_id(), true, 'active')
ON CONFLICT (guild_id) DO NOTHING;

CREATE TABLE IF NOT EXISTS core.guild_write_fences (
    guild_id bigint PRIMARY KEY
        CHECK (guild_id > 0 AND guild_id <> core.home_guild_id()),
    created_at timestamptz NOT NULL DEFAULT now(),
    deletion_id uuid NOT NULL
);

CREATE TABLE IF NOT EXISTS core.guild_deletions (
    deletion_id uuid PRIMARY KEY,
    guild_id bigint CHECK (guild_id > 0),
    reason text NOT NULL CHECK (reason IN ('retention', 'admin_request')),
    removed_at timestamptz,
    requested_at timestamptz,
    started_at timestamptz,
    finished_at timestamptz,
    rows_by_table jsonb,
    verified_at timestamptz,
    verification jsonb,
    backup_expected_clear_at timestamptz,
    backup_cleared_at timestamptz,
    last_error text
);

CREATE TABLE IF NOT EXISTS core.guild_permission_state (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    bot_role_id bigint CHECK (bot_role_id > 0),
    bot_top_position integer NOT NULL,
    permissions numeric(20, 0) NOT NULL CHECK (permissions >= 0),
    is_administrator boolean NOT NULL,
    hidden_channels integer NOT NULL CHECK (hidden_channels >= 0),
    mfa_level smallint NOT NULL,
    checked_at timestamptz NOT NULL
);

CREATE TABLE IF NOT EXISTS core.guild_health_findings (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    feature_key text NOT NULL,
    code text NOT NULL,
    target_kind text NOT NULL CHECK (target_kind IN ('guild', 'channel', 'role')),
    target_id bigint NOT NULL CHECK (target_id > 0),
    missing_permissions numeric(20, 0) CHECK (missing_permissions >= 0),
    blocking boolean NOT NULL,
    first_seen_at timestamptz NOT NULL,
    last_seen_at timestamptz NOT NULL,
    PRIMARY KEY (guild_id, feature_key, code, target_kind, target_id)
);

CREATE TABLE IF NOT EXISTS core.guild_created_objects (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    object_id bigint NOT NULL CHECK (object_id > 0),
    kind text NOT NULL,
    slot_key text,
    created_by bigint CHECK (created_by > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    removed_at timestamptz,
    PRIMARY KEY (guild_id, object_id)
);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('core', 'guild_installs', 'owner_id', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who owns, added or asked to delete a server; the reference is cleared on erasure, the server row stays'),
    ('core', 'guild_installs', 'installed_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who owns, added or asked to delete a server; the reference is cleared on erasure, the server row stays'),
    ('core', 'guild_installs', 'deletion_requested_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who owns, added or asked to delete a server; the reference is cleared on erasure, the server row stays'),
    ('core', 'guild_created_objects', 'created_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who had a channel or role created; cleared on erasure')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            core.guild_installs,
            core.guild_write_fences,
            core.guild_deletions,
            core.guild_permission_state,
            core.guild_health_findings,
            core.guild_created_objects
        TO deadlock;
    END IF;
END
$roles$;
