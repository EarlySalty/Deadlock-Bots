SET LOCAL lock_timeout TO '5s';

CREATE FUNCTION core.refuse_foreign_guild_parent() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
DECLARE
    link_cast text := COALESCE('::' || TG_ARGV[4], '');
    parent_guild_id bigint;
BEGIN
    EXECUTE format(
        'SELECT parent.guild_id FROM %I.%I AS parent WHERE parent.%I = ($1).%I%s',
        TG_ARGV[0], TG_ARGV[1], TG_ARGV[2], TG_ARGV[3], link_cast
    ) INTO parent_guild_id USING NEW;

    IF parent_guild_id <> NEW.guild_id THEN
        RAISE EXCEPTION 'row in %.% belongs to another server than its parent in %.%',
            TG_TABLE_SCHEMA, TG_TABLE_NAME, TG_ARGV[0], TG_ARGV[1]
            USING ERRCODE = '23514', SCHEMA = TG_TABLE_SCHEMA, TABLE = TG_TABLE_NAME,
                  CONSTRAINT = TG_NAME;
    END IF;

    RETURN NULL;
END;
$$;

COMMENT ON FUNCTION core.refuse_foreign_guild_parent() IS
    'Runs with the rights of the inserting role. A role that may insert into a child table also needs USAGE on the schema of each checked parent and SELECT on its key and guild_id.';
