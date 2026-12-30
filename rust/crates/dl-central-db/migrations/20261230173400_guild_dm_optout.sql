SET LOCAL lock_timeout TO '5s';

CREATE INDEX IF NOT EXISTS guild_retention_tracking_opted_out_idx ON activity.guild_retention_tracking (user_id) WHERE opted_out;
CREATE INDEX IF NOT EXISTS guild_concierge_profiles_opted_out_idx ON bot.guild_concierge_profiles (user_id) WHERE opted_out;
CREATE INDEX IF NOT EXISTS guild_nudge_state_opt_out_idx ON steam.guild_nudge_state (user_id) WHERE opt_out;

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
            UNION ALL
            SELECT 'activity.guild_retention_tracking', 7
              FROM activity.guild_retention_tracking
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'bot.guild_concierge_profiles', 8
              FROM bot.guild_concierge_profiles
             WHERE user_id = target_user_id
               AND opted_out
            UNION ALL
            SELECT 'steam.guild_nudge_state', 9
              FROM steam.guild_nudge_state
             WHERE user_id = target_user_id
               AND opt_out
           ) AS sources
     ORDER BY rank
     LIMIT 1;
$$;

DROP TRIGGER IF EXISTS dm_optout_sync ON activity.guild_retention_tracking;
CREATE TRIGGER dm_optout_sync
    AFTER INSERT OR DELETE OR UPDATE OF user_id, opted_out ON activity.guild_retention_tracking
    FOR EACH ROW
    EXECUTE FUNCTION core.dm_optout_sync();

DROP TRIGGER IF EXISTS dm_optout_sync ON bot.guild_concierge_profiles;
CREATE TRIGGER dm_optout_sync
    AFTER INSERT OR DELETE OR UPDATE OF user_id, opted_out ON bot.guild_concierge_profiles
    FOR EACH ROW
    EXECUTE FUNCTION core.dm_optout_sync();

DROP TRIGGER IF EXISTS dm_optout_sync ON steam.guild_nudge_state;
CREATE TRIGGER dm_optout_sync
    AFTER INSERT OR DELETE OR UPDATE OF user_id, opt_out ON steam.guild_nudge_state
    FOR EACH ROW
    EXECUTE FUNCTION core.dm_optout_sync();
