SET LOCAL lock_timeout TO '2s';

CREATE TABLE bot.brain_build_receipt_followup (
    guild_id BIGINT NOT NULL CHECK (guild_id > 0),
    channel_id BIGINT NOT NULL CHECK (channel_id > 0),
    original_message_id BIGINT NOT NULL CHECK (original_message_id > 0),
    author_id BIGINT NOT NULL CHECK (author_id > 0),
    reply_message_id BIGINT NOT NULL CHECK (reply_message_id > 0 AND reply_message_id <> original_message_id),
    origin_sha256 BYTEA NOT NULL CHECK (octet_length(origin_sha256) = 32),
    english BOOLEAN NOT NULL,
    next_check_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expires_at TIMESTAMPTZ NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
    PRIMARY KEY (guild_id, channel_id, original_message_id)
);

CREATE INDEX brain_build_receipt_followup_due_idx
    ON bot.brain_build_receipt_followup (next_check_at);
CREATE INDEX brain_build_receipt_followup_expiry_idx
    ON bot.brain_build_receipt_followup (expires_at);

ALTER TABLE bot.brain_build_receipt_followup ENABLE ROW LEVEL SECURITY;
REVOKE ALL ON bot.brain_build_receipt_followup FROM PUBLIC;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON bot.brain_build_receipt_followup TO deadlock;
        CREATE POLICY brain_build_receipt_followup_bot ON bot.brain_build_receipt_followup
            FOR ALL TO deadlock USING (true) WITH CHECK (true);
    END IF;
END
$roles$;

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('bot', 'brain_build_receipt_followup', 'author_id', 'user_id', 'expire_with_domain',
     'delete_row_on_user_delete', 'dl-bot', 'Only update the original author-bound build acknowledgement until the short receipt expires; delete on erasure');
