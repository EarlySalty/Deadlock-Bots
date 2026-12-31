BEGIN;

SET LOCAL lock_timeout TO '5s';

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM core.guild_user_tags WHERE set_at IS NULL) THEN
        RAISE NOTICE 'guild_user_tags.set_at stays nullable: rows without a time exist';
    ELSE
        ALTER TABLE core.guild_user_tags ALTER COLUMN set_at SET NOT NULL;
    END IF;
    IF EXISTS (SELECT 1 FROM core.guild_user_mod_tags WHERE set_at IS NULL) THEN
        RAISE NOTICE 'guild_user_mod_tags.set_at stays nullable: rows without a time exist';
    ELSE
        ALTER TABLE core.guild_user_mod_tags ALTER COLUMN set_at SET NOT NULL;
    END IF;
END
$$;

COMMIT;
