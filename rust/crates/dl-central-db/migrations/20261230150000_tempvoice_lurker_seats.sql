SET LOCAL lock_timeout TO '5s';

ALTER TABLE voice.tempvoice_lurkers
    ADD COLUMN holds_seat BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE voice.tempvoice_lane_seats (
    channel_id BIGINT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    owner_limit BIGINT NOT NULL CHECK (owner_limit BETWEEN 1 AND 99),
    highest_limit BIGINT NOT NULL CHECK (highest_limit BETWEEN owner_limit AND 99),
    set_limit BIGINT
);

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('voice', 'tempvoice_lane_seats', 'guild', 'delete', 'guild_id', 100, 'dl-voice', NULL);

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON voice.tempvoice_lane_seats TO deadlock;
    END IF;
END
$roles$;
