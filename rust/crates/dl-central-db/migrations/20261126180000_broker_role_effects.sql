-- F20 exact role receipt and cross-process role writer exclusion.
-- No raw reason, token, provider error, or automatic eviction.
CREATE TABLE bot.broker_role_effects (
    operation_key_hash TEXT PRIMARY KEY CHECK (operation_key_hash ~ '^[0-9a-f]{64}$'),
    payload_hash TEXT NOT NULL CHECK (payload_hash ~ '^[0-9a-f]{64}$'),
    action TEXT NOT NULL CHECK (action IN ('add','remove','remove_exact_v1')),
    guild_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    role_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('started','unknown','revoked','already_absent','denied','confirmed')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    settled_at TIMESTAMPTZ,
    CHECK ((state='started') = (settled_at IS NULL)),
    CHECK (state NOT IN ('revoked','already_absent') OR action='remove_exact_v1'),
    CHECK (state<>'confirmed' OR action<>'remove_exact_v1')
);
CREATE INDEX broker_role_effect_target ON bot.broker_role_effects(guild_id,user_id,role_id)
    WHERE state IN ('started','unknown');
REVOKE ALL ON bot.broker_role_effects FROM PUBLIC;
CREATE FUNCTION bot.broker_role_effect_immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF ROW(NEW.operation_key_hash,NEW.payload_hash,NEW.action,NEW.guild_id,NEW.user_id,NEW.role_id,NEW.created_at)
       IS DISTINCT FROM ROW(OLD.operation_key_hash,OLD.payload_hash,OLD.action,OLD.guild_id,OLD.user_id,OLD.role_id,OLD.created_at)
       OR OLD.state<>'started' OR NEW.state='started'
    THEN RAISE EXCEPTION 'immutable role effect binding or terminal receipt'; END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER broker_role_effect_immutable BEFORE UPDATE ON bot.broker_role_effects
FOR EACH ROW EXECUTE FUNCTION bot.broker_role_effect_immutable();
