BEGIN;
CREATE TABLE brain_authority.projected_read_stage (
 chain_hash text NOT NULL CHECK(chain_hash ~ '^[0-9a-f]{64}$'),
 stage text NOT NULL CHECK(stage IN ('prefilter','materialize','deliver')),
 request_hash text NOT NULL UNIQUE CHECK(request_hash ~ '^[0-9a-f]{64}$'),
 decision_id text NOT NULL UNIQUE CHECK(decision_id ~ '^[0-9a-f]{32}$'),
 message_key text NOT NULL UNIQUE CHECK(message_key ~ '^[0-9a-f]{64}$'),
 epoch text NOT NULL CHECK(epoch ~ '^[0-9a-f]{32}$'),
 digest text NOT NULL CHECK(digest ~ '^[0-9a-f]{64}$'),
 generation bigint NOT NULL,
 expires_at timestamptz NOT NULL,
 chain_until timestamptz NOT NULL,
 PRIMARY KEY(chain_hash,stage)
);
REVOKE ALL ON brain_authority.projected_read_stage FROM PUBLIC;

CREATE FUNCTION brain_authority.projected_pin(r jsonb)
RETURNS bigint LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT g.generation
 FROM brain_knowledge.active_release a
 JOIN brain_knowledge.projection_generation g ON g.singleton
 JOIN brain_authority.projection_receipt p ON p.release_id=a.release_id
 JOIN brain_knowledge.registry k ON k.release_id=a.release_id
 CROSS JOIN LATERAL jsonb_array_elements(p.manifest->'entries') e
 WHERE a.singleton AND a.release_id=r->>'release_id'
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

CREATE FUNCTION brain_authority.projected_verified_body(r jsonb)
RETURNS text LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT d.record_json->>'content'
 FROM brain_knowledge.registry k JOIN brain_knowledge.protected_documents d
 ON d.release_id=k.release_id AND d.resource_id=k.resource_id AND d.revision=k.revision
 WHERE brain_authority.projected_pin(r) IS NOT NULL
 AND k.release_id=r->>'release_id' AND k.resource_id=r->'resources'->0->>'resource_id'
 AND d.record_json->>'source_id'='brain-knowledge-v1'
 AND d.record_json->>'logical_id'=k.resource_id AND d.record_json->>'revision'=k.revision::text
 AND d.record_json->>'tombstone'='false'
 AND d.record_json->>'visibility'=CASE WHEN k.classification='internal' THEN 'internal' ELSE 'private' END
 AND d.record_json->'metadata'->>'brain.knowledge.profile'=r->'resources'->0->>'profile_id'
 AND d.record_json->>'content_hash'=r->'resources'->0->>'revision_sha256'
 AND encode(sha256(convert_to(d.record_json->>'content','UTF8')),'hex')=r->'resources'->0->>'revision_sha256'
$$;

CREATE FUNCTION brain_authority.claim_projected_read(p_id text,p_key text,p_wire text,p_epoch text,p_digest text,p_expires bigint)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r jsonb;
DECLARE e brain_authority.epoch%ROWTYPE;
DECLARE h text;
DECLARE c text;
DECLARE s text;
DECLARE g bigint;
DECLARE expiry timestamptz;
DECLARE chain_end timestamptz;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN false; END IF;
 r:=p_wire::jsonb; s:=r->>'stage';
 IF r->>'schema_version' IS DISTINCT FROM '2' OR r->>'operation' IS DISTINCT FROM 'read'
 OR r->>'destination' IS DISTINCT FROM 'synthetic-projection-dm' OR r->>'provider' IS DISTINCT FROM 'local-only'
 OR s IS NULL OR s NOT IN ('prefilter','materialize','deliver')
 OR r->>'delegated_user_id' IS NULL OR r->>'recipient_id' IS DISTINCT FROM r->>'delegated_user_id'
 OR jsonb_typeof(r->'resources') IS DISTINCT FROM 'array' OR jsonb_array_length(r->'resources')<>1
 THEN RETURN false; END IF;
 h:=encode(sha256(convert_to(p_wire,'UTF8')),'hex');
 c:=encode(sha256(convert_to((r-'stage')::text,'UTF8')),'hex');
 PERFORM pg_advisory_xact_lock_shared(hashtext('brain.knowledge.projection.v1')::bigint);
 SELECT * INTO e FROM brain_authority.epoch WHERE singleton FOR SHARE;
 IF NOT FOUND OR NOT e.enabled OR e.epoch IS DISTINCT FROM p_epoch OR e.digest IS DISTINCT FROM p_digest THEN RETURN false; END IF;
 expiry:=to_timestamp(p_expires/1000.0);
 IF expiry IS NULL OR expiry<=clock_timestamp() OR expiry>clock_timestamp()+interval '5 seconds' THEN RETURN false; END IF;
 IF NOT EXISTS(SELECT 1 FROM brain_authority.delegated_challenge WHERE message_key=p_key AND request_hash=h AND epoch=p_epoch AND expires_at>=expiry) THEN RETURN false; END IF;
 g:=brain_authority.projected_pin(r);
 IF g IS NULL THEN RETURN false; END IF;
 IF s<>'prefilter' AND brain_authority.projected_verified_body(r) IS NULL THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.authority.projected_read.v1')::bigint);
 DELETE FROM brain_authority.projected_read_stage WHERE chain_until<=clock_timestamp();
 IF (SELECT count(*) FROM brain_authority.projected_read_stage)>=4096 THEN RETURN false; END IF;
 IF s='prefilter' THEN chain_end:=clock_timestamp()+interval '30 seconds';
 ELSE
 SELECT chain_until INTO chain_end FROM brain_authority.projected_read_stage
 WHERE chain_hash=c AND stage=CASE WHEN s='materialize' THEN 'prefilter' ELSE 'materialize' END
 AND epoch=p_epoch AND digest=p_digest AND generation=g AND chain_until>clock_timestamp();
 IF NOT FOUND THEN RETURN false; END IF;
 END IF;
 IF expiry>chain_end THEN RETURN false; END IF;
 INSERT INTO brain_authority.projected_read_stage VALUES(c,s,h,p_id,p_key,p_epoch,p_digest,g,expiry,chain_end)
 ON CONFLICT DO NOTHING;
 RETURN FOUND;
END; $$;

CREATE FUNCTION brain_authority.projected_delivery_body(p_id text,p_wire text)
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r jsonb;
DECLARE h text;
DECLARE g bigint;
BEGIN
 IF p_wire IS NULL OR octet_length(p_wire)>2097152 THEN RETURN NULL; END IF;
 r:=p_wire::jsonb; h:=encode(sha256(convert_to(p_wire,'UTF8')),'hex');
 PERFORM pg_advisory_xact_lock_shared(hashtext('brain.knowledge.projection.v1')::bigint);
 IF NOT brain_authority.delivery_current(p_id,h) THEN RETURN NULL; END IF;
 g:=brain_authority.projected_pin(r);
 IF g IS NULL OR NOT EXISTS(SELECT 1 FROM brain_authority.projected_read_stage s JOIN brain_authority.epoch e ON e.singleton
 WHERE s.decision_id=p_id AND s.request_hash=h AND s.stage='deliver' AND s.generation=g
 AND s.epoch=e.epoch AND s.digest=e.digest AND s.expires_at>clock_timestamp() AND s.chain_until>clock_timestamp())
 THEN RETURN NULL; END IF;
 RETURN brain_authority.projected_verified_body(r);
END; $$;

CREATE FUNCTION brain_authority.delivery_lookup(p_key text,p_hash text)
RETURNS TABLE(decision_id text,state text) LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT d.decision_id,CASE WHEN d.state='accepted' THEN 'accepted' ELSE 'unknown' END
 FROM brain_authority.delivery_attempt d WHERE d.message_key=p_key AND d.request_hash=p_hash
$$;
REVOKE ALL ON FUNCTION brain_authority.projected_pin(jsonb),brain_authority.projected_verified_body(jsonb),
 brain_authority.claim_projected_read(text,text,text,text,text,bigint),brain_authority.projected_delivery_body(text,text),
 brain_authority.delivery_lookup(text,text) FROM PUBLIC;
COMMIT;
