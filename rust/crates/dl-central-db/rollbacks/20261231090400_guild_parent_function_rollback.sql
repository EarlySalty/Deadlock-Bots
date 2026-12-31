BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP FUNCTION IF EXISTS core.refuse_foreign_guild_parent();

COMMIT;
