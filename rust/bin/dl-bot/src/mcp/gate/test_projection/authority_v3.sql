BEGIN;
-- Synthetic integration only. Apply to empty, isolated projection schema.
DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM brain_knowledge.releases) THEN
   RAISE EXCEPTION 'authority migration requires empty projection';
 END IF;
END; $$;
CREATE TABLE brain_authority.projection_receipt (
    decision_id text PRIMARY KEY,
    request_hash text NOT NULL,
    manifest_hash text NOT NULL,
    epoch text NOT NULL,
    digest text NOT NULL,
    release_id text NOT NULL UNIQUE,
    manifest jsonb NOT NULL,
    expected_active text,
    generation bigint NOT NULL UNIQUE,
    xid xid8 NOT NULL UNIQUE,
    recorded_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON brain_authority.projection_receipt FROM PUBLIC;
-- Derived immutable pins, never an independent grant or receipt. Populate
-- once from the exact bound wire manifest to avoid O(N^2) JSON expansion
-- in the per-row triggers. Only SECURITY DEFINER functions can access them.
CREATE TABLE brain_authority.projection_entry (
    decision_id text NOT NULL REFERENCES brain_authority.projection_receipt(decision_id),
    resource_id text NOT NULL,
    public_id text,
    entry jsonb NOT NULL,
    PRIMARY KEY(decision_id,resource_id),
    UNIQUE(decision_id,public_id),
    CHECK (resource_id=entry->>'resource_id'),
    CHECK (public_id IS NOT DISTINCT FROM entry->>'public_id'),
    CHECK (entry->>'classification' IS NOT NULL AND entry->>'classification' IN ('public','internal','confidential')),
    CHECK (entry->>'content_sha256' IS NOT NULL AND entry->>'content_sha256' ~ '^[0-9a-f]{64}$'),
    CHECK (entry->>'profile' IS NOT NULL AND entry->>'profile' ~ '^[a-z0-9._-]{1,128}$'),
    CHECK ((entry->>'classification'='public')=(public_id IS NOT NULL))
);
REVOKE ALL ON brain_authority.projection_entry FROM PUBLIC;

CREATE FUNCTION brain_authority.bind_projection(p_id text,p_manifest_wire text,p_expected_active text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE p brain_authority.permit%ROWTYPE;
DECLARE m jsonb;
DECLARE active text;
DECLARE g bigint;
BEGIN
 SELECT * INTO p FROM brain_authority.permit WHERE id=p_id AND consumed_xid=pg_current_xact_id_if_assigned();
 IF NOT FOUND OR NOT brain_authority.effect_bound(p.release_id,p.manifest_hash)
    OR p_manifest_wire IS NULL OR octet_length(p_manifest_wire)>2097152
    OR encode(sha256(convert_to(p_manifest_wire,'UTF8')),'hex')<>p.manifest_hash THEN RETURN false; END IF;
 m:=p_manifest_wire::jsonb;
 IF m->>'release_id' IS DISTINCT FROM p.release_id OR jsonb_typeof(m->'entries') IS DISTINCT FROM 'array'
    OR jsonb_array_length(m->'entries') NOT BETWEEN 1 AND 4096 THEN RETURN false; END IF;
 IF EXISTS(SELECT 1 FROM jsonb_array_elements(m->'entries') AS e
   WHERE e->>'resource_id' IS NULL OR e->>'resource_id' NOT LIKE 'deadlock.synthetic.%'
     OR e->>'classification' NOT IN ('public','internal','confidential')
     OR jsonb_typeof(e->'provenance') IS DISTINCT FROM 'array'
     OR jsonb_array_length(e->'provenance')=0
     OR EXISTS(SELECT 1 FROM jsonb_array_elements(e->'provenance') AS v WHERE v->>'source_repo' IS DISTINCT FROM 'Synthetic'))
 THEN RETURN false; END IF;
 PERFORM pg_advisory_xact_lock(hashtext('brain.knowledge.projection.v1')::bigint);
 SELECT release_id INTO active FROM brain_knowledge.active_release WHERE singleton;
 IF active IS DISTINCT FROM p_expected_active THEN RETURN false; END IF;
 IF EXISTS(SELECT 1 FROM brain_knowledge.registry old
   WHERE old.release_id=active
     AND NOT EXISTS(SELECT 1 FROM brain_knowledge.tombstones t WHERE t.resource_id=old.resource_id)
     AND NOT EXISTS(SELECT 1 FROM jsonb_array_elements(m->'entries') e
         WHERE e->>'resource_id'=old.resource_id AND e->>'classification'=old.classification
           AND e->>'public_id' IS NOT DISTINCT FROM old.public_id)) THEN RETURN false; END IF;
 SELECT generation+1 INTO STRICT g FROM brain_knowledge.projection_generation WHERE singleton;
 INSERT INTO brain_authority.projection_receipt(decision_id,request_hash,manifest_hash,epoch,digest,release_id,manifest,expected_active,generation,xid)
 VALUES(p.id,p.request_hash,p.manifest_hash,p.epoch,p.digest,p.release_id,m,p_expected_active,g,pg_current_xact_id());
 INSERT INTO brain_authority.projection_entry(decision_id,resource_id,public_id,entry)
 SELECT p.id,e->>'resource_id',e->>'public_id',e FROM jsonb_array_elements(m->'entries') e;
 RETURN true;
END; $$;

CREATE FUNCTION brain_authority.guard_projection()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
DECLARE r brain_authority.projection_receipt%ROWTYPE;
DECLARE e jsonb;
DECLARE v jsonb;
BEGIN
 IF TG_OP='DELETE' OR TG_OP='TRUNCATE' THEN RAISE EXCEPTION 'projection withdrawal authority unavailable' USING ERRCODE='42501'; END IF;
 SELECT * INTO r FROM brain_authority.projection_receipt WHERE xid=pg_current_xact_id_if_assigned();
 IF NOT FOUND OR NOT brain_authority.effect_bound(r.release_id,r.manifest_hash) THEN
   RAISE EXCEPTION 'projection transaction not authorized' USING ERRCODE='42501';
 END IF;
 v:=to_jsonb(NEW);
 IF TG_TABLE_NAME='projection_generation' THEN
    IF TG_OP='UPDATE' AND NEW.singleton AND NEW.generation=r.generation AND OLD.generation+1=NEW.generation THEN RETURN NEW; END IF;
 ELSIF v->>'release_id'=r.release_id THEN
   IF TG_TABLE_NAME='releases' AND TG_OP='INSERT' THEN
     IF NEW.manifest_json=r.manifest AND NEW.commit_id=r.manifest->>'commit'
       AND NEW.policy_revision=r.manifest->>'policy_revision' THEN RETURN NEW; END IF;
   ELSIF TG_TABLE_NAME='registry' AND TG_OP='INSERT' THEN
     SELECT entry INTO e FROM brain_authority.projection_entry WHERE decision_id=r.decision_id AND resource_id=NEW.resource_id;
     IF FOUND AND NEW.classification=e->>'classification' AND NEW.public_id IS NOT DISTINCT FROM e->>'public_id'
       AND NOT EXISTS(SELECT 1 FROM brain_knowledge.tombstones t WHERE t.resource_id=NEW.resource_id)
       AND NOT EXISTS(SELECT 1 FROM brain_knowledge.registry t WHERE t.public_id=NEW.public_id AND t.resource_id<>NEW.resource_id)
       AND NEW.revision=(SELECT coalesce(max(t.revision),0)+1 FROM brain_knowledge.registry t WHERE t.resource_id=NEW.resource_id)
       THEN RETURN NEW; END IF;
   ELSIF TG_TABLE_NAME='public_documents' AND TG_OP='INSERT' THEN
     SELECT entry INTO e FROM brain_authority.projection_entry WHERE decision_id=r.decision_id AND public_id=NEW.public_id AND entry->>'classification'='public';
     IF FOUND AND NEW.content_sha256=e->>'content_sha256'
       AND encode(sha256(convert_to(NEW.body,'UTF8')),'hex')=NEW.content_sha256 THEN RETURN NEW; END IF;
   ELSIF TG_TABLE_NAME='protected_documents' AND TG_OP='INSERT' THEN
     SELECT entry INTO e FROM brain_authority.projection_entry WHERE decision_id=r.decision_id AND resource_id=NEW.resource_id;
     IF FOUND AND e->>'classification' IN ('internal','confidential')
       AND NEW.record_json->>'source_id'='brain-knowledge-v1'
       AND NEW.record_json->>'logical_id'=NEW.resource_id
       AND NEW.record_json->>'revision'=NEW.revision::text
       AND NEW.record_json->>'tombstone'='false'
       AND NEW.record_json->>'visibility'=(CASE WHEN e->>'classification'='internal' THEN 'internal' ELSE 'private' END)
       AND NEW.record_json->>'content_hash'=e->>'content_sha256'
       AND NEW.record_json->'metadata'->>'brain.knowledge.profile'=e->>'profile'
       AND encode(sha256(convert_to(NEW.record_json->>'content','UTF8')),'hex')=e->>'content_sha256'
       THEN RETURN NEW; END IF;
   ELSIF TG_TABLE_NAME='active_release' AND TG_OP IN ('INSERT','UPDATE') THEN
     IF NEW.singleton THEN RETURN NEW; END IF;
   ELSIF TG_TABLE_NAME='invalidations' AND TG_OP='INSERT' THEN
     IF NEW.kind='activation' AND NEW.resource_id IS NULL AND NEW.generation=r.generation THEN RETURN NEW; END IF;
   END IF;
 END IF;
 RAISE EXCEPTION 'projection effect outside authorized binding' USING ERRCODE='42501';
END; $$;

DO $$ DECLARE t text; BEGIN
 FOREACH t IN ARRAY ARRAY['releases','registry','public_documents','protected_documents','active_release','projection_generation','invalidations','tombstones'] LOOP
  EXECUTE format('CREATE TRIGGER authority_write BEFORE INSERT OR UPDATE OR DELETE ON brain_knowledge.%I FOR EACH ROW EXECUTE FUNCTION brain_authority.guard_projection()',t);
  EXECUTE format('CREATE TRIGGER authority_truncate BEFORE TRUNCATE ON brain_knowledge.%I FOR EACH STATEMENT EXECUTE FUNCTION brain_authority.guard_projection()',t);
 END LOOP;
END; $$;

CREATE FUNCTION brain_authority.verify_projection_commit()
RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$
BEGIN
 IF NOT brain_authority.effect_bound(NEW.release_id,NEW.manifest_hash)
   OR NOT EXISTS(SELECT 1 FROM brain_knowledge.active_release WHERE singleton AND release_id=NEW.release_id)
   OR NOT EXISTS(SELECT 1 FROM brain_knowledge.projection_generation WHERE singleton AND generation=NEW.generation)
   OR NOT EXISTS(SELECT 1 FROM brain_knowledge.invalidations WHERE generation=NEW.generation AND release_id=NEW.release_id AND kind='activation')
   OR (SELECT count(*) FROM brain_knowledge.registry WHERE release_id=NEW.release_id)<>jsonb_array_length(NEW.manifest->'entries')
   OR (SELECT count(*) FROM brain_authority.projection_entry WHERE decision_id=NEW.decision_id)<>jsonb_array_length(NEW.manifest->'entries')
   OR EXISTS(SELECT 1 FROM brain_authority.projection_entry e
       WHERE e.decision_id=NEW.decision_id AND (
         NOT EXISTS(SELECT 1 FROM brain_knowledge.registry t WHERE t.release_id=NEW.release_id AND t.resource_id=e.resource_id)
         OR (e.entry->>'classification'='public' AND NOT EXISTS(SELECT 1 FROM brain_knowledge.public_documents d WHERE d.release_id=NEW.release_id AND d.public_id=e.public_id))
         OR (e.entry->>'classification' IN ('internal','confidential') AND NOT EXISTS(SELECT 1 FROM brain_knowledge.protected_documents d WHERE d.release_id=NEW.release_id AND d.resource_id=e.resource_id))))
 THEN RAISE EXCEPTION 'incomplete authorized projection' USING ERRCODE='42501'; END IF;
 RETURN NULL;
END; $$;
CREATE CONSTRAINT TRIGGER verify_projection_commit AFTER INSERT ON brain_authority.projection_receipt
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION brain_authority.verify_projection_commit();

CREATE FUNCTION brain_authority.projection_committed(p_id text,p_request_hash text,p_manifest_hash text,p_release text)
RETURNS boolean LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog AS $$
 SELECT EXISTS(SELECT 1 FROM brain_authority.projection_receipt
 WHERE decision_id=p_id AND request_hash=p_request_hash AND manifest_hash=p_manifest_hash AND release_id=p_release)
$$;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA brain_authority FROM PUBLIC;
COMMIT;
