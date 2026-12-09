CREATE FUNCTION core.dm_suppression_register_keys(active integer, versions integer[])
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER
SET search_path=pg_catalog,pg_temp AS $register$
DECLARE wanted integer[];
BEGIN
 IF active IS NULL OR active<=0 OR versions IS NULL OR cardinality(versions)=0
    OR EXISTS(SELECT 1 FROM unnest(versions) AS t(v) WHERE v IS NULL OR v<=0)
    OR NOT (active=ANY(versions)) THEN
  RETURN false;
 END IF;
 SELECT array_agg(DISTINCT v ORDER BY v) INTO wanted FROM unnest(versions) AS t(v);
 IF EXISTS(SELECT 1 FROM core.dm_suppression_policy WHERE singleton
           AND active_version=active AND lookup_versions <@ wanted AND wanted <@ lookup_versions) THEN
  RETURN true;
 END IF;
 IF EXISTS(SELECT 1 FROM core.dm_suppression s WHERE NOT (s.key_version=ANY(wanted))) THEN
  RETURN false;
 END IF;
 UPDATE core.dm_suppression_policy SET active_version=active, lookup_versions=wanted WHERE singleton;
 RETURN FOUND;
END
$register$;
REVOKE ALL ON FUNCTION core.dm_suppression_register_keys(integer,integer[]) FROM PUBLIC;
DO $register_acl$ BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  GRANT EXECUTE ON FUNCTION core.dm_suppression_register_keys(integer,integer[]) TO deadlock;
 END IF;
END $register_acl$;
