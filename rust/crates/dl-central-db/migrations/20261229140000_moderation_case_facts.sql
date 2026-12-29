SET LOCAL lock_timeout TO '2s';

ALTER TABLE moderation.ai_moderation_cases
    ADD COLUMN IF NOT EXISTS messages_fact TEXT,
    ADD COLUMN IF NOT EXISTS ban_fact TEXT,
    ADD COLUMN IF NOT EXISTS timeout_fact TEXT;

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'moderation.ai_moderation_cases'::regclass
          AND conname = 'ai_moderation_cases_messages_fact_check'
    ) THEN
        ALTER TABLE moderation.ai_moderation_cases
            ADD CONSTRAINT ai_moderation_cases_messages_fact_check
            CHECK (messages_fact IN ('none', 'attempted', 'uncertain', 'done', 'lifted'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'moderation.ai_moderation_cases'::regclass
          AND conname = 'ai_moderation_cases_ban_fact_check'
    ) THEN
        ALTER TABLE moderation.ai_moderation_cases
            ADD CONSTRAINT ai_moderation_cases_ban_fact_check
            CHECK (ban_fact IN ('none', 'attempted', 'uncertain', 'done', 'lifted'));
    END IF;

    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conrelid = 'moderation.ai_moderation_cases'::regclass
          AND conname = 'ai_moderation_cases_timeout_fact_check'
    ) THEN
        ALTER TABLE moderation.ai_moderation_cases
            ADD CONSTRAINT ai_moderation_cases_timeout_fact_check
            CHECK (timeout_fact IN ('none', 'attempted', 'uncertain', 'done', 'lifted'));
    END IF;
END
$$;
