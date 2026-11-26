BEGIN;
-- Same central epoch and permit ledger; no runtime row is an import permit.
ALTER TABLE brain_authority.permit
 ADD COLUMN runtime_wire text,
 ADD COLUMN runtime_consumed_xid xid8,
 ADD CONSTRAINT runtime_separation CHECK
 (runtime_wire IS NULL AND runtime_consumed_xid IS NULL
  OR runtime_wire IS NOT NULL AND consumed_xid IS NULL);
CREATE UNIQUE INDEX runtime_request_once ON brain_authority.permit
 ((runtime_wire::jsonb->>'session_id'),(runtime_wire::jsonb->>'request_id'),
  (runtime_wire::jsonb->'binding'->>'operation'),(runtime_wire::jsonb->'binding'->>'stage'))
 WHERE runtime_wire IS NOT NULL;

-- Authority invalidation metadata only, not a projection or an ACL.
CREATE TABLE brain_authority.resource_lifecycle (
 resource_id text PRIMARY KEY CHECK(resource_id ~ '^[a-z0-9._-]{1,128}$'),
 generation bigint NOT NULL CHECK(generation>0),
 terminal boolean NOT NULL,
 decision_id text NOT NULL CHECK(decision_id ~ '^[0-9a-f]{32}$')
);
REVOKE ALL ON brain_authority.resource_lifecycle FROM PUBLIC;

CREATE FUNCTION brain_authority.runtime_resources_current(r jsonb)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT COALESCE(jsonb_typeof(r->'resources')='array'
 AND jsonb_array_length(r->'resources') BETWEEN 1 AND 4096
 AND NOT EXISTS(
 SELECT 1 FROM jsonb_array_elements(r->'resources') b
 LEFT JOIN brain_authority.resource_lifecycle l ON l.resource_id=b->'resource'->>'resource_id'
 WHERE b->'resource'->>'resource_id' IS NULL
 OR b->>'generation' IS DISTINCT FROM coalesce(l.generation,0)::text
 OR coalesce(l.terminal,false)),false)
$$;

CREATE OR REPLACE FUNCTION brain_authority.consume_permit(p_id text, p_epoch text, p_digest text,
    p_request_hash text, p_manifest_hash text, p_release_id text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
DECLARE current_epoch brain_authority.epoch%ROWTYPE;
BEGIN
    SELECT * INTO current_epoch FROM brain_authority.epoch WHERE singleton FOR SHARE;
    IF NOT FOUND OR NOT current_epoch.enabled OR current_epoch.epoch IS DISTINCT FROM p_epoch
        OR current_epoch.digest IS DISTINCT FROM p_digest THEN RETURN false; END IF;
    UPDATE brain_authority.permit SET consumed_xid=pg_current_xact_id()
        WHERE id=p_id AND epoch=p_epoch AND digest=p_digest AND request_hash=p_request_hash
          AND manifest_hash=p_manifest_hash AND release_id=p_release_id
          AND runtime_wire IS NULL AND consumed_xid IS NULL AND expires_at > clock_timestamp();
    RETURN FOUND;
END;
$$;

-- Gate-only issuance. The request is already authenticated and checked against
-- the existing resource/profile graph, including exact runtime binding.
CREATE FUNCTION brain_authority.issue_runtime_permit(p_id text,p_epoch text,p_digest text,p_wire text,p_expires_ms bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
DECLARE expiry timestamptz;
DECLARE op text;
DECLARE stage text;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb;
 op:=r->'binding'->>'operation'; stage:=r->'binding'->>'stage';
 IF r->>'schema_version' IS DISTINCT FROM '2'
 OR NOT coalesce((op='native_source' AND stage IN ('prefilter','materialize'))
 OR (op='snapshot' AND stage='pre_store')
 OR (op IN ('invalidate','withdraw','delete') AND stage='effect'),false)
 OR r->'binding'->>'provider' IS DISTINCT FROM 'local-only'
 OR r->'binding'->>'model' IS NOT NULL
 OR r->>'payload_sha256' IS NULL OR r->>'payload_sha256' !~ '^[0-9a-f]{64}$'
 OR r->>'request_id' IS NULL OR r->>'session_id' IS NULL
 THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.runtime_resources_current(r) THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires_ms/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.runtime.v1')::bigint);
 IF (SELECT count(*) FROM brain_authority.permit WHERE runtime_wire IS NOT NULL)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.permit(id,epoch,digest,request_hash,manifest_hash,release_id,expires_at,runtime_wire)
 VALUES(p_id,p_epoch,p_digest,encode(sha256(convert_to(p_wire,'UTF8')),'hex'),r->>'manifest_sha256',r->>'release_id',expiry,p_wire)
 ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;

-- Call inside the actual effect transaction, never in a preliminary transaction.
CREATE FUNCTION brain_authority.consume_runtime(p_id text,p_epoch text,p_digest text,p_wire text)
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
 AND runtime_consumed_xid IS NULL AND expires_at>clock_timestamp();
 RETURN FOUND;
END; $$;

CREATE FUNCTION brain_authority.runtime_bound(p_id text,p_wire text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT EXISTS(SELECT 1 FROM brain_authority.permit p JOIN brain_authority.epoch e ON e.singleton
 WHERE p.id=p_id AND p.runtime_wire=p_wire AND p.runtime_consumed_xid=pg_current_xact_id_if_assigned()
 AND p.epoch=e.epoch AND p.digest=e.digest AND e.enabled AND p.expires_at>clock_timestamp()
 AND brain_authority.runtime_resources_current(p.runtime_wire::jsonb))
$$;

-- Invalidation primitive. The exclusive epoch lock is obtained at consume,
-- before checking generation. No old generation may become current again.
-- Terminal retirement cannot be undone by this interface.
CREATE FUNCTION brain_authority.retire_runtime(p_id text,p_wire text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r jsonb;
DECLARE b jsonb;
DECLARE op text;
BEGIN
 IF NOT brain_authority.runtime_bound(p_id,p_wire) THEN RETURN false; END IF;
 r:=p_wire::jsonb; op:=r->'binding'->>'operation';
 IF op IS NULL OR op NOT IN ('invalidate','withdraw','delete') OR jsonb_array_length(r->'resources')<>1 THEN RETURN false; END IF;
 b:=r->'resources'->0;
 INSERT INTO brain_authority.resource_lifecycle(resource_id,generation,terminal,decision_id)
 VALUES(b->'resource'->>'resource_id',(b->>'generation')::bigint+1,op<>'invalidate',p_id)
 ON CONFLICT(resource_id) DO UPDATE SET generation=EXCLUDED.generation,
 terminal=EXCLUDED.terminal,decision_id=EXCLUDED.decision_id
 WHERE NOT brain_authority.resource_lifecycle.terminal
 AND brain_authority.resource_lifecycle.generation=EXCLUDED.generation-1;
 RETURN FOUND;
END; $$;

CREATE FUNCTION brain_authority.check_runtime_expiry()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
 IF NEW.runtime_consumed_xid IS NOT NULL AND NEW.expires_at<=clock_timestamp() THEN
  RAISE EXCEPTION 'runtime authority expired before commit' USING ERRCODE='42501';
 END IF;
 RETURN NULL;
END; $$;
CREATE CONSTRAINT TRIGGER runtime_commit_expiry AFTER UPDATE ON brain_authority.permit
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION brain_authority.check_runtime_expiry();

REVOKE ALL ON FUNCTION brain_authority.runtime_resources_current(jsonb),
 brain_authority.issue_runtime_permit(text,text,text,text,bigint),
 brain_authority.consume_runtime(text,text,text,text),brain_authority.runtime_bound(text,text),
 brain_authority.retire_runtime(text,text),brain_authority.check_runtime_expiry() FROM PUBLIC;
COMMIT;
