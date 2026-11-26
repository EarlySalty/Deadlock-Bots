BEGIN;
-- Supersedes only the issue function; preserves v5 immutable migration.
CREATE OR REPLACE FUNCTION brain_authority.issue_runtime_permit(p_id text,p_epoch text,p_digest text,p_wire text,p_expires_ms bigint)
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
 OR NOT coalesce((op='native_source' AND stage IN ('prefilter','materialize') AND r->'binding'->>'service'='company-brain-native')
 OR (op='snapshot' AND stage='pre_store' AND r->'binding'->>'service'='company-brain-native')
 OR (op='operator' AND stage IN ('prefilter','materialize','deliver') AND r->'binding'->>'service'='company-brain-operator')
 OR (op='review' AND stage='effect' AND r->'binding'->>'service'='company-brain-review')
 OR (op IN ('publisher','public_publish') AND stage='effect' AND r->'binding'->>'service'='company-brain-publisher')
 OR (op='public_route' AND stage IN ('prefilter','deliver') AND r->'binding'->>'service'='company-brain-public-route')
 OR (op='restore' AND stage='effect' AND r->'binding'->>'service'='company-brain-restore')
 OR (op IN ('invalidate','withdraw','delete') AND stage='effect' AND r->'binding'->>'service'='company-brain-lifecycle' AND jsonb_array_length(r->'resources')=1),false)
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


-- Legacy requests have no durable resource-generation field. Once a resource
-- was invalidated, old wire protocols must refuse it rather than guess.
CREATE FUNCTION brain_authority.legacy_resources_current(p_wire text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT COALESCE(jsonb_typeof(p_wire::jsonb->'resources')='array'
 AND jsonb_array_length(p_wire::jsonb->'resources') BETWEEN 1 AND 4096
 AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(p_wire::jsonb->'resources') b
 LEFT JOIN brain_authority.resource_lifecycle l ON l.resource_id=b->>'resource_id'
 WHERE b->>'resource_id' IS NULL OR l.resource_id IS NOT NULL),false)
$$;
-- Only this exact-wire overload is for the updated Gate; do not grant the
-- legacy seven-argument issue function to a runtime Gate role.
CREATE FUNCTION brain_authority.issue_permit(p_id text,p_epoch text,p_digest text,p_request_hash text,
 p_manifest_hash text,p_release_id text,p_expires_ms bigint,p_wire text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb;
 IF r->>'operation' IS DISTINCT FROM 'import' OR r->>'stage' IS DISTINCT FROM 'pre_activate'
 OR r->>'release_id' IS DISTINCT FROM p_release_id OR r->>'manifest_sha256' IS DISTINCT FROM p_manifest_hash
 OR encode(sha256(convert_to(p_wire,'UTF8')),'hex') IS DISTINCT FROM p_request_hash THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.legacy_resources_current(p_wire) THEN RETURN false; END IF;
 RETURN brain_authority.issue_permit(p_id,p_epoch,p_digest,p_request_hash,p_manifest_hash,p_release_id,p_expires_ms);
END; $$;
-- A legacy permit doesn't store resource ids: conservatively invalidate all
-- outstanding import permits when a resource generation changes.
CREATE OR REPLACE FUNCTION brain_authority.retire_runtime(p_id text,p_wire text)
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
 IF NOT FOUND THEN RETURN false; END IF;
 DELETE FROM brain_authority.permit WHERE runtime_wire IS NULL;
 RETURN true;
END; $$;
REVOKE ALL ON FUNCTION brain_authority.legacy_resources_current(text),
 brain_authority.issue_permit(text,text,text,text,text,text,bigint,text) FROM PUBLIC;
-- If the existing projected-read contract is present, fence its current pin too.
-- In the combined deployment, v6 must follow the v4 projected-read migration.
DO $migration$ BEGIN
 IF to_regprocedure('brain_authority.projected_pin(jsonb)') IS NOT NULL THEN
 EXECUTE $sql$
CREATE OR REPLACE FUNCTION brain_authority.projected_pin(r jsonb)
RETURNS bigint LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT g.generation
 FROM brain_knowledge.active_release a
 JOIN brain_knowledge.projection_generation g ON g.singleton
 JOIN brain_authority.projection_receipt p ON p.release_id=a.release_id
 JOIN brain_knowledge.registry k ON k.release_id=a.release_id
 CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'entries') e
 WHERE brain_authority.legacy_resources_current(r::text) AND a.singleton AND a.release_id=r->>'release_id'
 AND p.manifest_hash=r->>'manifest_sha256' AND p.generation=g.generation
 AND k.resource_id=r->'resources'->0->>'resource_id'
 AND k.resource_id=e->>'resource_id' AND k.resource_id LIKE 'deadlock.synthetic.%'
 AND k.classification=e->>'classification' AND k.classification IN ('internal','confidential')
 AND e->>'profile'=r->'resources'->0->>'profile_id'
 AND e->>'content_sha256'=r->'resources'->0->>'revision_sha256'
 AND jsonb_typeof(e->'provenance')='array' AND jsonb_array_length(e->'provenance')>0
 AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(e->'provenance') v WHERE v->>'source_repo' IS DISTINCT FROM 'Synthetic')
 AND NOT EXISTS(SELECT 1 FROM brain_knowledge.tombstones t WHERE t.resource_id=k.resource_id)
$$;


$sql$;
 END IF;
END; $migration$;
COMMIT;
