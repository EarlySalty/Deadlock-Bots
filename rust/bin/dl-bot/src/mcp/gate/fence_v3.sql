BEGIN;
CREATE TABLE brain_authority.delivery_attempt (
 request_hash text PRIMARY KEY CHECK(request_hash ~ '^[0-9a-f]{64}$'),
 decision_id text NOT NULL UNIQUE CHECK(decision_id ~ '^[0-9a-f]{32}$'),
 message_key text NOT NULL UNIQUE CHECK(message_key ~ '^[0-9a-f]{64}$'),
 epoch text NOT NULL CHECK(epoch ~ '^[0-9a-f]{32}$'),
 digest text NOT NULL CHECK(digest ~ '^[0-9a-f]{64}$'),
 expires_at timestamptz NOT NULL,
 state text NOT NULL DEFAULT 'attempted' CHECK(state IN ('attempted','accepted','unknown')),
 response_hash text CHECK(response_hash ~ '^[0-9a-f]{64}$'),
 CHECK((state='accepted')=(response_hash IS NOT NULL))
);
REVOKE ALL ON brain_authority.delivery_attempt FROM PUBLIC;
CREATE FUNCTION brain_authority.claim_delivery(p_id text,p_key text,p_hash text,p_epoch text,p_digest text,p_expires bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE expiry timestamptz;
BEGIN
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 IF NOT EXISTS(SELECT 1 FROM brain_authority.delegated_challenge WHERE message_key=p_key AND request_hash=p_hash AND epoch=p_epoch AND expires_at>=expiry) THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.delivery.v1')::bigint);
 IF (SELECT count(*) FROM brain_authority.delivery_attempt)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.delivery_attempt(request_hash,decision_id,message_key,epoch,digest,expires_at) VALUES(p_hash,p_id,p_key,p_epoch,p_digest,expiry) ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;
CREATE FUNCTION brain_authority.delivery_current(p_id text,p_hash text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
BEGIN
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 RETURN FOUND AND e.enabled AND EXISTS(SELECT 1 FROM brain_authority.delivery_attempt d WHERE d.decision_id=p_id AND d.request_hash=p_hash AND d.epoch=e.epoch AND d.digest=e.digest AND d.state='attempted' AND d.expires_at>clock_timestamp());
END; $$;
CREATE FUNCTION brain_authority.finish_delivery(p_id text,p_hash text,p_state text,p_response text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
 IF p_state NOT IN ('accepted','unknown') OR (p_state='accepted') IS DISTINCT FROM (p_response IS NOT NULL) THEN RETURN false; END IF;
 UPDATE brain_authority.delivery_attempt SET state=p_state,response_hash=p_response WHERE decision_id=p_id AND request_hash=p_hash AND (state='attempted' OR (state=p_state AND response_hash IS NOT DISTINCT FROM p_response));
 RETURN FOUND;
END; $$;
CREATE FUNCTION brain_authority.delivery_receipt(p_id text,p_hash text)
RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT state FROM brain_authority.delivery_attempt WHERE decision_id=p_id AND request_hash=p_hash
$$;
REVOKE ALL ON FUNCTION brain_authority.claim_delivery(text,text,text,text,text,bigint), brain_authority.delivery_current(text,text), brain_authority.finish_delivery(text,text,text,text), brain_authority.delivery_receipt(text,text) FROM PUBLIC;
COMMIT;
