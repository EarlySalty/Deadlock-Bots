BEGIN;
SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS dm_optout_sync ON activity.guild_retention_tracking;
DROP INDEX IF EXISTS activity.guild_retention_tracking_opted_out_idx;
DROP TRIGGER IF EXISTS dm_optout_sync ON bot.guild_concierge_profiles;
DROP INDEX IF EXISTS bot.guild_concierge_profiles_opted_out_idx;
DROP TRIGGER IF EXISTS dm_optout_sync ON steam.guild_nudge_state;
DROP INDEX IF EXISTS steam.guild_nudge_state_opted_out_idx;

CREATE OR REPLACE FUNCTION core.dm_optout_active_source(target_user_id BIGINT)
RETURNS TEXT
LANGUAGE sql
STABLE
AS $$
    SELECT source
      FROM (
            SELECT ns AS source, 1 AS rank
              FROM bot.kv_store
             WHERE ns IN ('solo_lfg_never_ask', 'voice_mate_survey_never', 'voice_pair_never')
               AND k = target_user_id::TEXT
               AND v = 'true'
            UNION ALL
            SELECT 'turnier.tournament_dm_optout', 2
              FROM turnier.tournament_dm_optout
             WHERE discord_id = target_user_id
            UNION ALL
            SELECT 'turnier.user_profiles', 3
              FROM turnier.user_profiles
             WHERE discord_id = target_user_id
               AND notify_discord_dm IS FALSE
            UNION ALL
            SELECT 'activity.user_retention_tracking', 4
              FROM activity.user_retention_tracking
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'bot.concierge_profiles', 5
              FROM bot.concierge_profiles
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'steam.steam_nudge_state', 6
              FROM steam.steam_nudge_state
             WHERE user_id = target_user_id
               AND opt_out
           ) AS sources
     ORDER BY rank
     LIMIT 1;
$$;

COMMIT;
