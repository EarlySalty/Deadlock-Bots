CREATE TABLE IF NOT EXISTS coaching.discord_erasure_queue (
    kind TEXT NOT NULL CHECK (kind IN ('message', 'thread')),
    channel_id BIGINT NOT NULL CHECK (channel_id > 0),
    message_id BIGINT NOT NULL DEFAULT 0 CHECK (message_id >= 0),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, channel_id, message_id),
    CHECK ((kind = 'message') = (message_id > 0))
);

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('coaching', 'discord_erasure_queue', 'guild', 'keep', NULL, NULL, 'dl-coaching', 'HOME data only; the server column comes with the coaching, scrim and tournament package');
