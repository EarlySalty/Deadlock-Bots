CREATE FUNCTION core.dm_optout_lookup(target bigint, versions integer[], tags bytea[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
DECLARE contracted boolean;
BEGIN
 SELECT contract_ready INTO contracted FROM core.dm_suppression_policy WHERE singleton FOR SHARE;
 IF target IS NULL OR target<=0 OR NOT core.dm_suppression_keys_valid(versions,tags) THEN
   RAISE EXCEPTION 'DM suppression policy unavailable' USING ERRCODE='55000';
 END IF;
 RETURN (contracted AND EXISTS(SELECT 1 FROM core.dm_optout))
    OR core.dm_optout_active_source(target) IS NOT NULL
    OR (NOT contracted AND EXISTS(SELECT 1 FROM core.dm_optout WHERE user_id=target))
    OR EXISTS(SELECT 1 FROM core.dm_suppression s
       JOIN unnest(versions,tags) AS t(v,tag) ON (s.key_version,s.subject_tag)=(t.v,t.tag));
END
$$;

CREATE OR REPLACE FUNCTION core.dm_suppression_lookup(target bigint, versions integer[], tags bytea[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $$
DECLARE optout boolean;
BEGIN
 optout := core.dm_optout_lookup(target,versions,tags);
 RETURN optout
    OR EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id=target AND (opted_out OR deleted_at IS NOT NULL));
END
$$;

REVOKE ALL ON FUNCTION core.dm_optout_lookup(bigint,integer[],bytea[]) FROM PUBLIC;
DO $optout_lookup_acl$
BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  GRANT EXECUTE ON FUNCTION core.dm_optout_lookup(bigint,integer[],bytea[]) TO deadlock;
 END IF;
END
$optout_lookup_acl$;
