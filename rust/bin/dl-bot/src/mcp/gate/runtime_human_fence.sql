BEGIN;
-- v7 follows v6, including v4 if projected routes are enabled. No role grants.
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
 OR r->>'human_actor_sha256' IS NOT NULL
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

CREATE FUNCTION brain_authority.issue_human_runtime_permit(p_id text,p_epoch text,p_digest text,p_wire text,p_expires_ms bigint,p_challenge text)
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
 OR NOT coalesce((op='dashboard' AND stage IN ('prefilter','materialize','deliver') AND r->'binding'->>'service'='company-brain-dashboard-human')
 OR (op='operator' AND stage IN ('prefilter','materialize','deliver') AND r->'binding'->>'service'='company-brain-operator-human')
 OR (op='review' AND stage='effect' AND r->'binding'->>'service'='company-brain-review-human'),false)
 OR r->'binding'->>'recipient' IS DISTINCT FROM 'human-actor'
 OR r->>'human_actor_sha256' IS NULL OR r->>'human_actor_sha256' !~ '^[0-9a-f]{64}$'
 OR r->>'session_id' IS DISTINCT FROM ('discord.'||(r->>'human_actor_sha256'))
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
 IF NOT EXISTS(SELECT 1 FROM brain_authority.delegated_challenge c
 WHERE c.message_key=p_challenge AND c.request_hash=encode(sha256(convert_to(p_wire,'UTF8')),'hex')
 AND c.epoch=p_epoch AND c.expires_at>=expiry AND c.expires_at>clock_timestamp()) THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.runtime.v1')::bigint);
 IF (SELECT count(*) FROM brain_authority.permit WHERE runtime_wire IS NOT NULL)>=4096 THEN RETURN false; END IF;
 INSERT INTO brain_authority.permit(id,epoch,digest,request_hash,manifest_hash,release_id,expires_at,runtime_wire)
 VALUES(p_id,p_epoch,p_digest,encode(sha256(convert_to(p_wire,'UTF8')),'hex'),r->>'manifest_sha256',r->>'release_id',expiry,p_wire)
 ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;

CREATE OR REPLACE FUNCTION brain_authority.issue_permit(p_id text,p_epoch text,p_digest text,p_request_hash text,
 p_manifest_hash text,p_release_id text,p_expires_ms bigint,p_wire text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE r jsonb;
DECLARE expiry timestamptz;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb;
 IF r->>'operation' IS DISTINCT FROM 'import' OR r->>'stage' IS DISTINCT FROM 'pre_activate'
 OR r->>'release_id' IS DISTINCT FROM p_release_id OR r->>'manifest_sha256' IS DISTINCT FROM p_manifest_hash
 OR encode(sha256(convert_to(p_wire,'UTF8')),'hex') IS DISTINCT FROM p_request_hash THEN RETURN false; END IF;
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest
 OR NOT brain_authority.legacy_resources_current(p_wire) THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires_ms/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 INSERT INTO brain_authority.permit(id,epoch,digest,request_hash,manifest_hash,release_id,expires_at)
 VALUES(p_id,p_epoch,p_digest,p_request_hash,p_manifest_hash,p_release_id,expiry)
 ON CONFLICT(id) DO NOTHING;
 RETURN FOUND;
END; $$;

-- Never issue a permit without the exact resource wire, even for a previously granted role.
CREATE OR REPLACE FUNCTION brain_authority.issue_permit(p_id text,p_epoch text,p_digest text,p_request_hash text,
 p_manifest_hash text,p_release_id text,p_expires_ms bigint)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$ SELECT false $$;
-- Outstanding legacy permits could have been issued by the obsolete overload.
DELETE FROM brain_authority.permit WHERE runtime_wire IS NULL;
REVOKE ALL ON FUNCTION brain_authority.issue_human_runtime_permit(text,text,text,text,bigint,text) FROM PUBLIC;
COMMIT;
