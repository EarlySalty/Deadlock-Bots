BEGIN;
SET LOCAL lock_timeout TO '5s';

DROP INDEX IF EXISTS voice.lfg_posts_guild_owner_active_uidx;
DROP INDEX IF EXISTS bot.concierge_pate_requests_one_open_per_guild_user;

COMMIT;
