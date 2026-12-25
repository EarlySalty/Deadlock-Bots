SET LOCAL lock_timeout TO '2s';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_attribute
        WHERE attrelid = 'core.steam_links'::regclass
          AND attname = 'deadlock_rank_match_id'
          AND NOT attisdropped
    ) THEN
        ALTER TABLE core.steam_links ADD COLUMN deadlock_rank_match_id BIGINT;
    END IF;
END
$$;
