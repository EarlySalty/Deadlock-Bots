BEGIN;
-- v9: native OAuth browser proof bound to the existing central session row.
-- No alternate session register or ACL, no grants to runtime consumers.
ALTER TABLE brain_authority.permit ADD COLUMN browser_proof_hash text
 CHECK(browser_proof_hash IS NULL OR browser_proof_hash ~ '^[0-9a-f]{64}$');
ALTER TABLE brain_authority.permit ADD CONSTRAINT browser_permit_separation CHECK (
 (browser_proof_hash IS NOT NULL) = coalesce(runtime_wire::jsonb->'binding'->>'service' IN
 ('company-brain-dashboard-browser','company-brain-operator-browser','company-brain-review-browser'),false));

-- The caller still must verify the signed OAuth attestation cryptographically.
-- This helper locks the actual session row; it does not trust imported sessions
-- or the dashboard process's in-memory cache.
CREATE FUNCTION brain_authority.browser_session(p_session text,p_csrf text)
RETURNS TABLE(user_id bigint,attestation text,proof_hash text)
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE raw text;
DECLARE s jsonb;
BEGIN
 IF p_session IS NULL OR p_session !~ '^[A-Za-z0-9_-]{43}$' OR p_csrf IS NULL OR p_csrf !~ '^[A-Za-z0-9_-]{43}$' THEN RETURN; END IF;
 SELECT v INTO raw FROM bot.kv_store WHERE ns='dl_dashboard_admin_session' AND k=p_session FOR SHARE;
 IF NOT FOUND OR octet_length(raw)>8192 THEN RETURN; END IF;
 s:=raw::jsonb;
 IF s->>'access_level' IS DISTINCT FROM 'full'
 OR s->>'csrf_token' IS DISTINCT FROM p_csrf
 OR jsonb_typeof(s->'expires_at') IS DISTINCT FROM 'number'
 OR (s->>'expires_at')::numeric<=extract(epoch FROM clock_timestamp())
 OR s->>'user_id' IS NULL OR s->>'user_id' !~ '^[1-9][0-9]{0,18}$'
 OR s->>'oauth_attestation' IS NULL OR length(s->>'oauth_attestation') NOT BETWEEN 1 AND 4096 THEN RETURN; END IF;
 user_id:=(s->>'user_id')::bigint;
 attestation:=s->>'oauth_attestation';
 proof_hash:=encode(sha256(convert_to(jsonb_build_array(p_session,p_csrf,user_id,attestation)::text,'UTF8')),'hex');
 RETURN NEXT;
END; $$;

CREATE FUNCTION brain_authority.browser_current(r jsonb,p_hash text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE token text;
DECLARE csrf text;
DECLARE a record;
DECLARE session_hash text;
BEGIN
 session_hash:=substr(r->>'session_id',11);
 IF r->>'session_id' IS NULL OR r->>'session_id' !~ '^dashboard\.[0-9a-f]{64}$' OR p_hash IS NULL THEN RETURN false; END IF;
 SELECT k,v::jsonb->>'csrf_token' INTO token,csrf FROM bot.kv_store
 WHERE ns='dl_dashboard_admin_session' AND encode(sha256(convert_to(k,'UTF8')),'hex')=session_hash
 FOR SHARE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT * INTO a FROM brain_authority.browser_session(token,csrf);
 RETURN FOUND AND a.proof_hash=p_hash AND r->>'human_actor_sha256'=
 encode(sha256(convert_to('company-brain-browser-v1:'||session_hash||':'||a.user_id::text,'UTF8')),'hex');
END; $$;

CREATE FUNCTION brain_authority.issue_browser_runtime_permit(p_id text,p_epoch text,p_digest text,p_wire text,p_expires_ms bigint,p_session text,p_csrf text,p_proof_hash text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
DECLARE expiry timestamptz;
DECLARE a record;
DECLARE op text;
DECLARE stage text;
DECLARE session_hash text;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb; op:=r->'binding'->>'operation'; stage:=r->'binding'->>'stage';
 IF r->>'schema_version' IS DISTINCT FROM '2'
 OR NOT coalesce((op='dashboard' AND stage IN ('prefilter','materialize','deliver') AND r->'binding'->>'service'='company-brain-dashboard-browser')
 OR (op='operator' AND stage IN ('prefilter','materialize','deliver') AND r->'binding'->>'service'='company-brain-operator-browser')
 OR (op='review' AND stage='effect' AND r->'binding'->>'service'='company-brain-review-browser'),false)
 OR r->'binding'->>'recipient' IS DISTINCT FROM 'human-actor'
 OR r->'binding'->>'provider' IS DISTINCT FROM 'local-only' OR r->'binding'->>'model' IS NOT NULL
 OR r->>'payload_sha256' IS NULL OR r->>'payload_sha256' !~ '^[0-9a-f]{64}$'
 OR r->>'request_id' IS NULL THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.runtime_resources_current(r) THEN RETURN false; END IF;
 SELECT * INTO a FROM brain_authority.browser_session(p_session,p_csrf);
 IF NOT FOUND OR a.proof_hash IS DISTINCT FROM p_proof_hash THEN RETURN false; END IF;
 session_hash:=encode(sha256(convert_to(p_session,'UTF8')),'hex');
 IF r->>'session_id' IS DISTINCT FROM 'dashboard.'||session_hash
 OR r->>'human_actor_sha256' IS DISTINCT FROM encode(sha256(convert_to('company-brain-browser-v1:'||session_hash||':'||a.user_id::text,'UTF8')),'hex') THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires_ms/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.runtime.v1')::bigint);
 IF (SELECT count(*) FROM brain_authority.permit WHERE runtime_wire IS NOT NULL)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.permit(id,epoch,digest,request_hash,manifest_hash,release_id,expires_at,runtime_wire,browser_proof_hash)
 VALUES(p_id,p_epoch,p_digest,encode(sha256(convert_to(p_wire,'UTF8')),'hex'),r->>'manifest_sha256',r->>'release_id',expiry,p_wire,p_proof_hash)
 ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;

CREATE OR REPLACE FUNCTION brain_authority.consume_runtime(p_id text,p_epoch text,p_digest text,p_wire text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb;
 IF r->'binding'->>'operation' IN ('withdraw','delete','invalidate') THEN
  SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR UPDATE;
 ELSE
  SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 END IF;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.runtime_resources_current(r) THEN RETURN false; END IF;
 UPDATE brain_authority.permit SET runtime_consumed_xid=pg_current_xact_id()
 WHERE id=p_id AND epoch=p_epoch AND digest=p_digest AND runtime_wire=p_wire
 AND runtime_consumed_xid IS NULL AND expires_at>clock_timestamp()
 AND (browser_proof_hash IS NULL OR brain_authority.browser_current(r,browser_proof_hash));
 RETURN FOUND;
END; $$;

CREATE OR REPLACE FUNCTION brain_authority.runtime_bound(p_id text,p_wire text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT EXISTS(SELECT 1 FROM brain_authority.permit p JOIN brain_authority.epoch e ON e.singleton
 WHERE p.id=p_id AND p.runtime_wire=p_wire AND p.runtime_consumed_xid=pg_current_xact_id_if_assigned()
 AND p.epoch=e.epoch AND p.digest=e.digest AND e.enabled AND p.expires_at>clock_timestamp()
 AND brain_authority.runtime_resources_current(p.runtime_wire::jsonb)
 AND (p.browser_proof_hash IS NULL OR brain_authority.browser_current(p.runtime_wire::jsonb,p.browser_proof_hash)))
$$;


CREATE OR REPLACE FUNCTION brain_authority.check_runtime_expiry()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
 IF NEW.runtime_consumed_xid IS NOT NULL AND (NEW.expires_at<=clock_timestamp()
 OR (NEW.browser_proof_hash IS NOT NULL AND NOT brain_authority.browser_current(NEW.runtime_wire::jsonb,NEW.browser_proof_hash))) THEN
  RAISE EXCEPTION 'runtime authority expired before commit' USING ERRCODE='42501';
 END IF;
 RETURN NULL;
END; $$;
REVOKE ALL ON FUNCTION brain_authority.browser_session(text,text),
 brain_authority.browser_current(jsonb,text),
 brain_authority.issue_browser_runtime_permit(text,text,text,text,bigint,text,text,text) FROM PUBLIC;
COMMIT;
