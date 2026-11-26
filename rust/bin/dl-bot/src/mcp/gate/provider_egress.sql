BEGIN;
-- v8 after v7. Gate-only functions; no production grants. No payload or raw metadata retained.
CREATE TABLE brain_authority.provider_attempt (
 request_id text PRIMARY KEY CHECK(request_id ~ '^[a-z0-9._-]{1,128}$'),
 logical_key text NOT NULL UNIQUE CHECK(logical_key ~ '^[0-9a-f]{64}$'),
 request_hash text NOT NULL CHECK(request_hash ~ '^[0-9a-f]{64}$'),
 decision_id text NOT NULL UNIQUE CHECK(decision_id ~ '^[0-9a-f]{32}$'),
 epoch text NOT NULL CHECK(epoch ~ '^[0-9a-f]{32}$'),
 digest text NOT NULL CHECK(digest ~ '^[0-9a-f]{64}$'),
 endpoint_hash text NOT NULL CHECK(endpoint_hash ~ '^[0-9a-f]{64}$'),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 expires_at timestamptz NOT NULL,
 state text NOT NULL DEFAULT 'attempted' CHECK(state IN ('attempted','accepted','unknown')),
 dispatch_xid xid8,
 response_hash text CHECK(response_hash ~ '^[0-9a-f]{64}$'),
 CHECK((state='accepted')=(response_hash IS NOT NULL))
);
REVOKE ALL ON brain_authority.provider_attempt FROM PUBLIC;

-- Dedup across new session/request ids, provider/model/recipient and authority
-- rotations for the same purpose, exact resource revisions and minimized payload.
CREATE FUNCTION brain_authority.provider_logical_key(r jsonb)
RETURNS text LANGUAGE sql IMMUTABLE SET search_path=pg_catalog AS $$
 SELECT encode(sha256(convert_to(jsonb_build_array(r->'binding'->>'purpose',
 (SELECT jsonb_agg(jsonb_build_array(b->'resource'->>'resource_id', b->'resource'->>'revision_sha256')
 ORDER BY b->'resource'->>'resource_id') FROM jsonb_array_elements(r->'resources') b),
 r->>'payload_sha256')::text,'UTF8')),'hex')
$$;

CREATE FUNCTION brain_authority.claim_provider(p_id text,p_epoch text,p_digest text,p_wire text,p_endpoint text,p_expires_ms bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
DECLARE expiry timestamptz;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>65536 OR p_endpoint IS NULL OR p_endpoint !~ '^[0-9a-f]{64}$' THEN RETURN false; END IF;
 r:=p_wire::jsonb;
 IF r->>'schema_version' IS DISTINCT FROM '2'
 OR r->'binding'->>'operation' IS DISTINCT FROM 'provider_egress'
 OR r->'binding'->>'stage' IS DISTINCT FROM 'provider_egress'
 OR r->'binding'->>'service' IS DISTINCT FROM 'company-brain-provider-egress'
 OR r->>'human_actor_sha256' IS NOT NULL
 OR r->'binding'->>'provider' IS NULL OR r->'binding'->>'provider'='local-only'
 OR r->'binding'->>'model' IS NULL OR r->'binding'->>'recipient' IS NULL
 OR r->'binding'->>'purpose' IS NULL OR r->'binding'->>'destination' IS NULL
 OR r->>'payload_sha256' IS NULL OR r->>'payload_sha256' !~ '^[0-9a-f]{64}$'
 OR jsonb_typeof(r->'resources') IS DISTINCT FROM 'array'
 OR jsonb_array_length(r->'resources') NOT BETWEEN 1 AND 64 THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.runtime_resources_current(r) THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires_ms/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.provider.v1')::bigint);
 IF (SELECT count(*) FROM brain_authority.provider_attempt)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.provider_attempt(request_id,logical_key,request_hash,decision_id,epoch,digest,endpoint_hash,expires_at)
 VALUES(r->>'request_id',brain_authority.provider_logical_key(r),encode(sha256(convert_to(p_wire,'UTF8')),'hex'),p_id,p_epoch,p_digest,p_endpoint,expiry)
 ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;

-- Call only after a positively acknowledged durable claim in the same Gate
-- invocation. Hold epoch and attempt locks through the actual HTTP request.
CREATE FUNCTION brain_authority.provider_dispatch_current(p_id text,p_wire text,p_endpoint text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>65536 THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR NOT brain_authority.runtime_resources_current(p_wire::jsonb) THEN RETURN false; END IF;
 UPDATE brain_authority.provider_attempt SET dispatch_xid=pg_current_xact_id()
 WHERE decision_id=p_id AND request_hash=encode(sha256(convert_to(p_wire,'UTF8')),'hex')
 AND endpoint_hash=p_endpoint AND epoch=e.epoch AND digest=e.digest
 AND state='attempted' AND dispatch_xid IS NULL AND expires_at>clock_timestamp();
 RETURN FOUND;
END; $$;

CREATE FUNCTION brain_authority.finish_provider(p_id text,p_hash text,p_state text,p_response text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
 IF p_state IS NULL OR p_state NOT IN ('accepted','unknown') OR (p_state='accepted') IS DISTINCT FROM (p_response IS NOT NULL) THEN RETURN false; END IF;
 UPDATE brain_authority.provider_attempt SET state=p_state,response_hash=p_response
 WHERE decision_id=p_id AND request_hash=p_hash AND state='attempted'
 AND dispatch_xid=pg_current_xact_id_if_assigned();
 RETURN FOUND;
END; $$;

CREATE FUNCTION brain_authority.provider_receipt(p_request_id text,p_hash text)
RETURNS TABLE(state text,response_hash text) LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT CASE WHEN a.state='accepted' THEN 'accepted' ELSE 'unknown' END,
 CASE WHEN a.state='accepted' THEN a.response_hash ELSE NULL END
 FROM brain_authority.provider_attempt a WHERE a.request_id=p_request_id AND a.request_hash=p_hash
$$;
REVOKE ALL ON FUNCTION brain_authority.provider_logical_key(jsonb),
 brain_authority.claim_provider(text,text,text,text,text,bigint),
 brain_authority.provider_dispatch_current(text,text,text),
 brain_authority.finish_provider(text,text,text,text),
 brain_authority.provider_receipt(text,text) FROM PUBLIC;
COMMIT;
