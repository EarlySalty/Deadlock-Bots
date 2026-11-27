-- Expand: raw legacy fences remain authoritative until an approved, verified
-- cutover. No secret material or implicit opt-in is persisted here.
-- Reuse the raw expand row as the durable backfill work item. No second raw-ID queue.
ALTER TABLE core.dm_optout ADD COLUMN protected_version integer CHECK(protected_version>0);
CREATE INDEX dm_optout_protected_version_idx ON core.dm_optout(protected_version,user_id);
CREATE TABLE core.dm_suppression_policy (
    singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
    active_version integer CHECK(active_version > 0),
    lookup_versions integer[] NOT NULL DEFAULT '{}',
    CHECK(active_version IS NULL OR active_version = ANY(lookup_versions))
);
INSERT INTO core.dm_suppression_policy DEFAULT VALUES;
CREATE TABLE core.dm_suppression (
    key_version integer NOT NULL CHECK(key_version > 0),
    subject_tag bytea NOT NULL CHECK(octet_length(subject_tag) = 32),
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
 RETURN EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=target)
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
   ON CONFLICT(user_id) DO UPDATE SET source=EXCLUDED.source
   WHERE current.source<>'dm_optout_button' AND current.source<>EXCLUDED.source;
 END IF;
END
$$;
CREATE OR REPLACE FUNCTION core.set_dm_optout(target_user_id bigint,optout_source text)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
 IF target_user_id IS NULL OR target_user_id<=0 THEN RETURN; END IF;
 PERFORM core.dm_suppression_lock(target_user_id);
 INSERT INTO core.dm_optout(user_id,source) VALUES(target_user_id,optout_source)
 ON CONFLICT(user_id) DO UPDATE SET source=EXCLUDED.source
 WHERE EXCLUDED.source='dm_optout_button';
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
 INSERT INTO core.dm_suppression(key_version,subject_tag)
 SELECT v,tag FROM unnest(versions,tags) AS t(v,tag) WHERE v=active
 ON CONFLICT DO NOTHING;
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
   core.dm_suppression_put(bigint,integer[],bytea[],integer),
   core.dm_suppression_clear(bigint,integer[],bytea[]) TO deadlock;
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