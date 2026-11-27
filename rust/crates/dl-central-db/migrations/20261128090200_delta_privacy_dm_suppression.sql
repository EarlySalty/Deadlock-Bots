-- Expand: raw legacy fences remain authoritative until an approved, verified
-- cutover. No secret material or implicit opt-in is persisted here.
-- Reuse the raw expand row as the durable backfill work item. No second raw-ID queue.
ALTER TABLE core.dm_optout ADD COLUMN protected_version integer CHECK(protected_version>0), ADD COLUMN consent_generation uuid NOT NULL DEFAULT gen_random_uuid();
CREATE INDEX dm_optout_protected_version_idx ON core.dm_optout(protected_version,user_id);
CREATE TABLE core.dm_suppression_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    active_version integer CHECK(active_version > 0),
    lookup_versions integer[] NOT NULL DEFAULT '{}',
    raw_compaction_approved boolean NOT NULL DEFAULT false,
    CHECK(active_version IS NULL OR active_version = ANY(lookup_versions))
);
INSERT INTO core.dm_suppression_policy DEFAULT VALUES;
CREATE TABLE core.dm_suppression (
    key_version integer NOT NULL CHECK(key_version > 0),
    subject_tag bytea NOT NULL CHECK(octet_length(subject_tag) = 32),
    consent_generation uuid NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY(key_version,subject_tag)
);
REVOKE ALL ON core.dm_suppression,core.dm_suppression_policy FROM PUBLIC;

CREATE FUNCTION core.dm_suppression_lock(target bigint) RETURNS void
LANGUAGE sql SET search_path=pg_catalog,pg_temp AS $$
 SELECT pg_advisory_xact_lock(22061128,hashtext(target::text))
$$;

-- Validate the supplied key ring against the authorized policy and all stored
-- versions. NULL/missing policy or missing historical keys cannot authorize DM.
CREATE FUNCTION core.dm_suppression_keys_valid(versions integer[], tags bytea[])
RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
 SELECT COALESCE((
   SELECT active_version IS NOT NULL
      AND cardinality(versions)>0
      AND cardinality(versions)=cardinality(tags)
      AND cardinality(versions)=(SELECT count(DISTINCT v) FROM unnest(versions) AS t(v))
      AND lookup_versions <@ versions AND versions <@ lookup_versions
      AND NOT EXISTS(SELECT 1 FROM unnest(versions,tags) AS t(v,tag)
           WHERE v IS NULL OR v<=0 OR tag IS NULL OR octet_length(tag)<>32)
      AND NOT EXISTS(SELECT 1 FROM core.dm_suppression s WHERE NOT(s.key_version=ANY(versions)))
   FROM core.dm_suppression_policy WHERE singleton
 ),false)
$$;

CREATE FUNCTION core.dm_suppression_lookup(target bigint, versions integer[], tags bytea[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags) THEN
   RAISE EXCEPTION 'DM suppression policy unavailable' USING ERRCODE='55000';
 END IF;
 RETURN EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL))
    OR EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=target)
    OR core.dm_optout_active_source(target) IS NOT NULL
    OR EXISTS(SELECT 1 FROM core.dm_suppression s
       JOIN unnest(versions,tags) AS t(v,tag) ON (s.key_version,s.subject_tag)=(t.v,t.tag));
END
$$;

-- Legacy callers continue to write their original tables during expand.
-- Removing a legacy row (including during erasure) is NOT explicit DM consent.
CREATE OR REPLACE FUNCTION core.refresh_dm_optout(target_user_id bigint)
RETURNS void LANGUAGE plpgsql AS $$
DECLARE active text;
BEGIN
 IF target_user_id IS NULL OR target_user_id<=0 THEN RETURN; END IF;
 PERFORM core.dm_suppression_lock(target_user_id);
 active := core.dm_optout_active_source(target_user_id);
 IF active IS NOT NULL THEN
   INSERT INTO core.dm_optout AS current(user_id,source) VALUES(target_user_id,active)
   ON CONFLICT(user_id) DO UPDATE SET source=CASE WHEN current.source='dm_optout_button' THEN current.source ELSE EXCLUDED.source END, consent_generation=gen_random_uuid(), protected_version=NULL;
 END IF;
END
$$;
CREATE OR REPLACE FUNCTION core.set_dm_optout(target_user_id bigint,optout_source text)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 IF target_user_id IS NULL OR target_user_id<=0 THEN RETURN; END IF;
 PERFORM core.dm_suppression_lock(target_user_id);
 INSERT INTO core.dm_optout AS current(user_id,source) VALUES(target_user_id,optout_source)
 ON CONFLICT(user_id) DO UPDATE SET source=CASE WHEN current.source='dm_optout_button' THEN current.source ELSE EXCLUDED.source END, consent_generation=gen_random_uuid(), protected_version=NULL;
END
$$;

CREATE FUNCTION core.dm_suppression_put(target bigint, versions integer[], tags bytea[], active integer)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 PERFORM core.dm_suppression_lock(target);
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags)
    OR NOT EXISTS(SELECT 1 FROM core.dm_suppression_policy WHERE singleton AND active_version=active)
    OR NOT EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=target) THEN RETURN false; END IF;
 -- Sync every already stored version to the current generation before
 -- compacting the raw row. Repeated opt-out is a new generation, while
 -- re-HMAC of the same raw deny preserves it.
 INSERT INTO core.dm_suppression(key_version,subject_tag,consent_generation)
 SELECT v,tag,r.consent_generation FROM unnest(versions,tags) AS t(v,tag)
 CROSS JOIN core.dm_optout r WHERE v=active AND r.user_id=target
 ON CONFLICT(key_version,subject_tag) DO UPDATE SET consent_generation=EXCLUDED.consent_generation;
 UPDATE core.dm_suppression s SET consent_generation=r.consent_generation
 FROM unnest(versions,tags) AS t(v,tag),core.dm_optout r
 WHERE (s.key_version,s.subject_tag)=(t.v,t.tag) AND r.user_id=target;
 UPDATE core.dm_optout SET protected_version=active WHERE user_id=target;
 RETURN true;
END
$$;

-- Only the authorized explicit consent caller may invoke this operation.
-- An independent still-active legacy preference blocks clearing all fences.
CREATE FUNCTION core.dm_suppression_clear(target bigint, versions integer[], tags bytea[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 PERFORM core.dm_suppression_lock(target);
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags)
    OR core.dm_optout_active_source(target) IS NOT NULL THEN RETURN false; END IF;
 DELETE FROM core.dm_suppression s USING unnest(versions,tags) AS t(v,tag)
  WHERE (s.key_version,s.subject_tag)=(t.v,t.tag);
 DELETE FROM core.dm_optout WHERE user_id=target;
 RETURN true;
END
$$;
REVOKE ALL ON FUNCTION core.dm_suppression_keys_valid(integer[],bytea[]),
 core.dm_suppression_lookup(bigint,integer[],bytea[]),
 core.dm_suppression_put(bigint,integer[],bytea[],integer),
 core.dm_suppression_clear(bigint,integer[],bytea[]) FROM PUBLIC;
-- Legacy trigger roles need the lock; it exposes no data.
DO $roles$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION core.dm_suppression_lookup(bigint,integer[],bytea[]),
   core.dm_suppression_put(bigint,integer[],bytea[],integer) TO deadlock;
 END IF;
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='twitchbot') THEN
  GRANT EXECUTE ON FUNCTION core.dm_suppression_lookup(bigint,integer[],bytea[]) TO twitchbot;
 END IF;
END
$roles$;

INSERT INTO core.privacy_field_registry
(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('core','dm_suppression','subject_tag','pseudonym','retain_operational','retain_hash_only','dl-discord',
 'Dedicated versioned keyed suppression; persists until authorized purpose-specific consent');
-- Raw field remains manual_review until dual readers, backfill and cutover are proven.

-- Generation-bound explicit consent. The generation changes at every new
-- explicit deny or active legacy refresh, including repeated opt-out.
-- Old buttons/requests cannot clear a newer suppression.
CREATE TABLE core.dm_suppression_consent_receipts(
 operation_id uuid PRIMARY KEY,
 generation uuid NOT NULL,
 key_version integer NOT NULL CHECK(key_version>0),
 subject_tag bytea NOT NULL CHECK(octet_length(subject_tag)=32),
 confirmed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
REVOKE ALL ON core.dm_suppression_consent_receipts FROM PUBLIC;
CREATE FUNCTION core.dm_suppression_consent_generation(target bigint,versions integer[],tags bytea[])
RETURNS text LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $gen$
BEGIN
 PERFORM core.dm_suppression_lock(target);
 IF NOT core.dm_suppression_lookup(target,versions,tags)
 OR core.dm_optout_active_source(target) IS NOT NULL
 OR EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL))
 THEN RETURN NULL; END IF;
 -- An unprojected newer legacy deny always wins over old protected
 -- generations. After approved compaction, all matching versions must
 -- agree before an opt-in token can be displayed.
 IF EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=target) THEN
   RETURN (SELECT consent_generation::text FROM core.dm_optout WHERE user_id=target);
 END IF;
 RETURN (SELECT CASE WHEN count(DISTINCT s.consent_generation)=1
    THEN min(s.consent_generation::text) ELSE NULL END
    FROM core.dm_suppression s JOIN unnest(versions,tags) AS t(v,tag)
    ON (s.key_version,s.subject_tag)=(t.v,t.tag));
END $gen$;
CREATE FUNCTION core.dm_suppression_confirm(target bigint,versions integer[],tags bytea[],proofs bytea[],active integer,expected text,operation text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $confirm$
DECLARE receipt core.dm_suppression_consent_receipts%ROWTYPE;
BEGIN
 PERFORM core.dm_suppression_lock(target);
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags)
 OR expected IS NULL OR operation IS NULL OR expected::uuid::text<>expected OR operation::uuid::text<>operation
 OR proofs IS NULL OR cardinality(proofs)<>cardinality(versions)
 OR EXISTS(SELECT 1 FROM unnest(proofs) AS p(tag) WHERE tag IS NULL OR octet_length(tag)<>32)
 OR NOT EXISTS(SELECT 1 FROM core.dm_suppression_policy WHERE singleton AND active_version=active)
 THEN RETURN false; END IF;
 SELECT * INTO receipt FROM core.dm_suppression_consent_receipts WHERE operation_id=operation::uuid;
 IF FOUND THEN
  RETURN receipt.generation=expected::uuid
   AND EXISTS(SELECT 1 FROM unnest(versions,proofs) AS p(v,tag) WHERE (p.v,p.tag)=(receipt.key_version,receipt.subject_tag))
   AND NOT core.dm_suppression_lookup(target,versions,tags);
 END IF;
 IF core.dm_suppression_consent_generation(target,versions,tags) IS DISTINCT FROM expected
 OR core.dm_optout_active_source(target) IS NOT NULL
 OR EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL))
 THEN RETURN false; END IF;
 INSERT INTO core.dm_suppression_consent_receipts(operation_id,generation,key_version,subject_tag)
 SELECT operation::uuid,expected::uuid,v,tag FROM unnest(versions,proofs) AS p(v,tag) WHERE v=active;
 IF NOT core.dm_suppression_clear(target,versions,tags) THEN
  RAISE EXCEPTION 'suppression changed before consent' USING ERRCODE='40001';
 END IF;
 RETURN true;
END $confirm$;
REVOKE ALL ON FUNCTION core.dm_suppression_consent_generation(bigint,integer[],bytea[]),
 core.dm_suppression_confirm(bigint,integer[],bytea[],bytea[],integer,text,text) FROM PUBLIC;
DO $consent_roles$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  REVOKE DELETE,TRUNCATE ON core.dm_optout FROM deadlock;
  REVOKE EXECUTE ON FUNCTION core.dm_suppression_clear(bigint,integer[],bytea[]) FROM deadlock;
  GRANT EXECUTE ON FUNCTION core.dm_suppression_consent_generation(bigint,integer[],bytea[]),
   core.dm_suppression_confirm(bigint,integer[],bytea[],bytea[],integer,text,text) TO deadlock;
 END IF;
END $consent_roles$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('core','dm_suppression_consent_receipts','subject_tag','pseudonym','retain_operational','retain_hash_only','dl-discord','Operation and generation bound explicit DM consent; no raw identity');


-- The protected generation makes an already-compacted deny independently
-- usable. Only a separately approved operator policy may remove legacy raw
-- rows; old binaries/roles must be drained before that flag can be set.
CREATE FUNCTION core.dm_suppression_compact(target bigint,versions integer[],tags bytea[],active integer)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $compact$
DECLARE generation uuid;
BEGIN
 PERFORM core.dm_suppression_lock(target);
 PERFORM 1 FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF NOT EXISTS(SELECT 1 FROM core.dm_suppression_policy WHERE singleton AND raw_compaction_approved AND active_version=active)
 OR NOT core.dm_suppression_keys_valid(versions,tags) THEN RETURN false; END IF;
 SELECT consent_generation INTO generation FROM core.dm_optout WHERE user_id=target FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 IF NOT core.dm_suppression_put(target,versions,tags,active)
 OR NOT EXISTS(SELECT 1 FROM core.dm_suppression s JOIN unnest(versions,tags) AS t(v,tag)
 ON (s.key_version,s.subject_tag)=(t.v,t.tag)
 WHERE s.key_version=active AND s.consent_generation=generation)
 THEN RAISE EXCEPTION 'protected suppression projection incomplete' USING ERRCODE='55000'; END IF;
 DELETE FROM core.dm_optout WHERE user_id=target AND consent_generation=generation;
 RETURN FOUND;
END $compact$;
REVOKE ALL ON FUNCTION core.dm_suppression_compact(bigint,integer[],bytea[],integer) FROM PUBLIC;
DO $compact_roles$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION core.dm_suppression_compact(bigint,integer[],bytea[],integer) TO deadlock;
 END IF;
END $compact_roles$;


-- Runtime housekeeping obtains only a bounded batch when an independent
-- operator has approved raw compaction. The ordinary bot cannot set policy.
CREATE FUNCTION core.dm_suppression_compaction_batch(active integer,max_rows integer)
RETURNS SETOF bigint LANGUAGE sql STABLE SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $batch$
 SELECT r.user_id FROM core.dm_optout r
 WHERE EXISTS(SELECT 1 FROM core.dm_suppression_policy p
  WHERE p.singleton AND p.raw_compaction_approved AND p.active_version=active)
 ORDER BY r.user_id LIMIT greatest(1,least(coalesce(max_rows,1),500))
$batch$;
REVOKE ALL ON FUNCTION core.dm_suppression_compaction_batch(integer,integer) FROM PUBLIC;
DO $batch_acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION core.dm_suppression_compaction_batch(integer,integer) TO deadlock;
 END IF;
END $batch_acl$;
