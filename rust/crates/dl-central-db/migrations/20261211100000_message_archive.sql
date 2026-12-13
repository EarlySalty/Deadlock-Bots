SET lock_timeout TO '2s';

CREATE TABLE activity.message_archive (
    guild_id BIGINT NOT NULL,
    message_id BIGINT NOT NULL,
    channel_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    deleted_at TIMESTAMPTZ,
    source TEXT NOT NULL CHECK (source IN ('live', 'backfill', 'edit')),
    archived_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, message_id)
);

CREATE INDEX message_archive_user_idx ON activity.message_archive (user_id);
CREATE INDEX message_archive_channel_created_idx ON activity.message_archive (channel_id, created_at);

CREATE TABLE activity.message_archive_versions (
    guild_id BIGINT NOT NULL,
    message_id BIGINT NOT NULL,
    version INTEGER NOT NULL CHECK (version >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('original', 'edit', 'snapshot')),
    recorded_at TIMESTAMPTZ NOT NULL,
    key_id TEXT NOT NULL CHECK (key_id <> ''),
    nonce BYTEA NOT NULL CHECK (octet_length(nonce) = 24),
    ciphertext BYTEA NOT NULL CHECK (octet_length(ciphertext) >= 16),
    PRIMARY KEY (guild_id, message_id, version),
    FOREIGN KEY (guild_id, message_id)
        REFERENCES activity.message_archive (guild_id, message_id) ON DELETE CASCADE
);

CREATE TABLE activity.message_archive_backfill (
    channel_id BIGINT PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    parent_id BIGINT,
    before_message_id BIGINT,
    newest_message_id BIGINT,
    messages_seen BIGINT NOT NULL DEFAULT 0,
    completed_at TIMESTAMPTZ,
    last_error TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('activity','message_archive','user_id','user_id','retain_audit','delete_row_on_user_delete','dl-bot','Author of an archived Discord message kept for moderation history; privacy::erase deletes the row and its versions'),
 ('activity','message_archive_versions','ciphertext','encrypted_payload','retain_audit','delete_row_on_user_delete','dl-bot','Encrypted message content and attachment metadata per version; removed by cascade when the author row is erased');

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON activity.message_archive TO deadlock';
        EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON activity.message_archive_versions TO deadlock';
        EXECUTE 'GRANT SELECT, INSERT, UPDATE, DELETE ON activity.message_archive_backfill TO deadlock';
    END IF;
END
$roles$;
