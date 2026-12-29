SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS streamer_intent_erasure_marker ON bot.streamer_link_intents;
CREATE TRIGGER streamer_intent_erasure_marker
    AFTER DELETE ON bot.streamer_link_intents
    FOR EACH ROW
    WHEN (OLD.status IN ('pending', 'expired') AND isfinite(OLD.expires_at))
    EXECUTE FUNCTION bot.mark_deleted_streamer_intent();
