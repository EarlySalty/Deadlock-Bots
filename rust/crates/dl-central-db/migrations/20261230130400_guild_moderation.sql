SET LOCAL lock_timeout TO '5s';

CREATE TABLE IF NOT EXISTS moderation.guild_scam_hash_exceptions (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    hash_id bigint NOT NULL CHECK (hash_id > 0),
    created_by bigint CHECK (created_by > 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, hash_id)
);

CREATE TABLE IF NOT EXISTS moderation.guild_scam_image_hashes (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    hash_version smallint NOT NULL DEFAULT 1,
    sha256 text NOT NULL CHECK (sha256 <> ''),
    phash bigint NOT NULL,
    dhash bigint NOT NULL,
    category text NOT NULL DEFAULT 'scam',
    case_id text NOT NULL,
    source text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, hash_version, sha256)
);

ALTER TABLE moderation.scam_image_hashes
    ADD COLUMN IF NOT EXISTS origin_guild_id bigint,
    ADD COLUMN IF NOT EXISTS taught_abroad boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS disputed_at timestamptz,
    ALTER COLUMN case_id DROP NOT NULL;

ALTER TABLE moderation.scam_image_hashes
    DROP CONSTRAINT IF EXISTS scam_image_hashes_origin_guild_check,
    ADD CONSTRAINT scam_image_hashes_origin_guild_check CHECK (origin_guild_id > 0);

ALTER TABLE moderation.ai_moderation_cases
    ADD COLUMN IF NOT EXISTS review_post text,
    ADD COLUMN IF NOT EXISTS review_channel_id bigint,
    ADD COLUMN IF NOT EXISTS settings_revision bigint,
    ADD COLUMN IF NOT EXISTS applied_rule text;

ALTER TABLE moderation.ai_moderation_cases
    DROP CONSTRAINT IF EXISTS ai_moderation_cases_review_post_check,
    ADD CONSTRAINT ai_moderation_cases_review_post_check
        CHECK (review_post IN ('waiting', 'posted', 'uncertain', 'not_needed'));

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('moderation', 'guild_scam_hash_exceptions', 'created_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Moderator who added a picture exception; cleared on erasure')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            moderation.guild_scam_hash_exceptions,
            moderation.guild_scam_image_hashes
        TO deadlock;
    END IF;
END
$roles$;
