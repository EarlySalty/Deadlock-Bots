SET LOCAL lock_timeout TO '5s';

CREATE UNIQUE INDEX IF NOT EXISTS lfg_posts_guild_owner_active_uidx
    ON voice.lfg_posts (guild_id, owner_id)
    WHERE status IN ('creating', 'open');

CREATE UNIQUE INDEX IF NOT EXISTS concierge_pate_requests_one_open_per_guild_user
    ON bot.concierge_pate_requests (guild_id, user_id)
    WHERE status = 'open';
