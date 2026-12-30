SET LOCAL lock_timeout TO '5s';

CREATE TABLE guild_config.panel (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    panel text NOT NULL CHECK (char_length(panel) BETWEEN 1 AND 64),
    channel_id bigint NOT NULL CHECK (channel_id > 0),
    message_id bigint CHECK (message_id > 0),
    PRIMARY KEY (guild_id, panel)
);

CREATE TABLE core.guild_job_runs (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    job text NOT NULL CHECK (char_length(job) BETWEEN 1 AND 64),
    last_run_on date NOT NULL,
    PRIMARY KEY (guild_id, job)
);

CREATE TABLE guild_config.home_compare_runs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    ran_at timestamptz NOT NULL DEFAULT now(),
    build_commit text NOT NULL,
    catalog_sha256 text NOT NULL CHECK (catalog_sha256 ~ '^[0-9a-f]{64}$'),
    compared integer NOT NULL CHECK (compared >= 0),
    equal integer NOT NULL CHECK (equal >= 0),
    different integer NOT NULL CHECK (different >= 0),
    missing integer NOT NULL CHECK (missing >= 0)
);

CREATE TABLE guild_config.home_compare_items (
    run_id bigint NOT NULL REFERENCES guild_config.home_compare_runs (id) ON DELETE CASCADE,
    setting text NOT NULL CHECK (char_length(setting) >= 1),
    result text NOT NULL CHECK (result IN ('equal', 'different', 'missing')),
    legacy_value text,
    stored_value text,
    PRIMARY KEY (run_id, setting)
);

CREATE TABLE guild_config.owner_change_log (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id bigint CHECK (guild_id > 0),
    setting text NOT NULL CHECK (char_length(setting) >= 1),
    old_value jsonb,
    new_value jsonb,
    actor_id bigint CHECK (actor_id > 0),
    source text NOT NULL CHECK (source IN ('owner_overview', 'admin_tool')),
    changed_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX owner_change_log_guild_idx ON guild_config.owner_change_log (guild_id, changed_at DESC);

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            guild_config.panel,
            core.guild_job_runs,
            guild_config.home_compare_runs,
            guild_config.home_compare_items,
            guild_config.owner_change_log
        TO deadlock;
    END IF;
END
$roles$;

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('guild_config', 'owner_change_log', 'actor_id', 'user_id', 'retain_audit',
     'redact_on_user_delete', 'dl-bot', 'Who changed an owner setting; cleared on erasure');

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('guild_config', 'panel', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('core', 'guild_job_runs', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('guild_config', 'home_compare_runs', 'product', 'keep', NULL, NULL, 'dl-bot', 'comparison of the home settings; no person'),
    ('guild_config', 'home_compare_items', 'product', 'keep', NULL, NULL, 'dl-bot', 'comparison of the home settings; no person'),
    ('guild_config', 'owner_change_log', 'product', 'null_reference', 'guild_id', 100, 'dl-bot', 'operator audit stays; only the server id is cleared on a purge');
