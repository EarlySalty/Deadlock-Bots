SET LOCAL lock_timeout TO '5s';

ALTER TABLE voice.tempvoice_lurkers
    ADD COLUMN holds_seat BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE voice.tempvoice_lane_seats (
    channel_id BIGINT PRIMARY KEY,
    owner_limit BIGINT NOT NULL CHECK (owner_limit BETWEEN 1 AND 99),
    highest_limit BIGINT NOT NULL CHECK (highest_limit BETWEEN owner_limit AND 99),
    set_limit BIGINT
);

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON voice.tempvoice_lane_seats TO deadlock;
    END IF;
END
$roles$;
