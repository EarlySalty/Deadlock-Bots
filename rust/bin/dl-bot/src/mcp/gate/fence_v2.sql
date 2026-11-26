BEGIN;
CREATE TABLE brain_authority.delegated_challenge (
 message_key text PRIMARY KEY CHECK(message_key ~ '^[0-9a-f]{64}$'),
 request_hash text NOT NULL CHECK(request_hash ~ '^[0-9a-f]{64}$'),
 epoch text NOT NULL CHECK(epoch ~ '^[0-9a-f]{32}$'),
 expires_at timestamptz NOT NULL
);
REVOKE ALL ON brain_authority.delegated_challenge FROM PUBLIC;
CREATE FUNCTION brain_authority.claim_challenge(p_key text,p_hash text,p_epoch text,p_digest text,p_expires bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE expiry timestamptz;
BEGIN
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '30 seconds' THEN RETURN false; END IF;
 -- Serialize admissions across all processes; no eviction of live challenges.
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.delegated.challenge')::bigint);
 DELETE FROM brain_authority.delegated_challenge WHERE expires_at<=clock_timestamp();
 IF (SELECT count(*) FROM brain_authority.delegated_challenge)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.delegated_challenge VALUES(p_key,p_hash,p_epoch,expiry) ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;
REVOKE ALL ON FUNCTION brain_authority.claim_challenge(text,text,text,text,bigint) FROM PUBLIC;
COMMIT;
