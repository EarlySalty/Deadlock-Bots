BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP VIEW IF EXISTS core.foreign_ai_usage;
DROP INDEX IF EXISTS public.llm_usage_guild_finished_idx;

ALTER TABLE public.llm_usage
    DROP CONSTRAINT IF EXISTS llm_usage_guild_id_check,
    DROP CONSTRAINT IF EXISTS llm_usage_origin_check;

COMMIT;
