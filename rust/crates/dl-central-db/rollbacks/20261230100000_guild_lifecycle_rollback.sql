BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS guild_installs_protect_home_trg ON core.guild_installs;
DROP FUNCTION IF EXISTS core.protect_home_install();

COMMIT;
