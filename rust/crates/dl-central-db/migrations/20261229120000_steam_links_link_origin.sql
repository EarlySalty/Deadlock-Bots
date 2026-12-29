SET LOCAL lock_timeout TO '2s';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1
        FROM pg_attribute
        WHERE attrelid = 'core.steam_links'::regclass
          AND attname = 'link_origin'
          AND NOT attisdropped
    ) THEN
        ALTER TABLE core.steam_links ADD COLUMN link_origin TEXT;
    END IF;
END
$$;
