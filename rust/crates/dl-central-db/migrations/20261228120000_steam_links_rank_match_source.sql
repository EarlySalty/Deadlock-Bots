SET LOCAL lock_timeout TO '2s';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_attribute
        WHERE attrelid = 'core.steam_links'::regclass
          AND attname = 'deadlock_rank_match_started_at'
          AND NOT attisdropped
    ) THEN
        ALTER TABLE core.steam_links ADD COLUMN deadlock_rank_match_started_at TIMESTAMPTZ;
    END IF;
    IF NOT EXISTS (
        SELECT 1
        FROM pg_attribute
        WHERE attrelid = 'core.steam_links'::regclass
          AND attname = 'deadlock_rank_reused'
          AND NOT attisdropped
    ) THEN
        ALTER TABLE core.steam_links ADD COLUMN deadlock_rank_reused BOOLEAN NOT NULL DEFAULT false;
    END IF;
END
$$;
