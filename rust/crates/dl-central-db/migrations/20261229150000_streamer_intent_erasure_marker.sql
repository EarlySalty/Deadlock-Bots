SET LOCAL lock_timeout TO '5s';

CREATE OR REPLACE FUNCTION bot.raise_streamer_intent_marker(until_epoch BIGINT)
RETURNS VOID
LANGUAGE sql
AS $$
    INSERT INTO bot.kv_store AS marker (ns, k, v)
    VALUES ('streamer_intent', 'unattributable_until', until_epoch::TEXT)
    ON CONFLICT (ns, k) DO UPDATE
    SET v = CASE
        WHEN marker.v !~ '^[0-9]{1,18}$' THEN EXCLUDED.v
        WHEN marker.v::BIGINT < EXCLUDED.v::BIGINT THEN EXCLUDED.v
        ELSE marker.v
    END;
$$;

CREATE OR REPLACE FUNCTION bot.mark_deleted_streamer_intent()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM bot.raise_streamer_intent_marker(ceil(extract(epoch FROM OLD.expires_at))::BIGINT);
    RETURN NULL;
END;
$$;

DROP TRIGGER IF EXISTS streamer_intent_erasure_marker ON bot.streamer_link_intents;

CREATE TRIGGER streamer_intent_erasure_marker
    AFTER DELETE ON bot.streamer_link_intents
    FOR EACH ROW
    WHEN (OLD.status IN ('pending', 'expired') AND isfinite(OLD.expires_at))
    EXECUTE FUNCTION bot.mark_deleted_streamer_intent();
