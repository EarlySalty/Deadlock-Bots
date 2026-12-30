BEGIN;

SET LOCAL lock_timeout TO '5s';

ALTER TABLE moderation.scam_image_hashes
    DROP CONSTRAINT IF EXISTS scam_image_hashes_origin_guild_check;

ALTER TABLE moderation.ai_moderation_cases
    DROP CONSTRAINT IF EXISTS ai_moderation_cases_review_post_check;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM moderation.scam_image_hashes WHERE case_id IS NULL) THEN
        RAISE NOTICE 'case_id stays nullable: rows without a case exist';
    ELSE
        ALTER TABLE moderation.scam_image_hashes ALTER COLUMN case_id SET NOT NULL;
    END IF;
END
$$;

COMMIT;
