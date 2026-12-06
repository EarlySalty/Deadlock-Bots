-- Concurrent read snapshots share the exact existing erasure fence.
CREATE FUNCTION community_clips.lock_privacy_read_fence() RETURNS void
LANGUAGE sql SET search_path=pg_catalog,pg_temp AS $fence$
 SELECT pg_advisory_xact_lock_shared(hashtextextended('community-clips:privacy-fence:v1',0))
$fence$;
REVOKE EXECUTE ON FUNCTION community_clips.lock_privacy_read_fence() FROM PUBLIC;
DO $grant$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.lock_privacy_read_fence() TO deadlock;
 END IF;
END $grant$;

-- Existing sessions cannot reconstruct the new origin-bound CSRF token.
-- Expire them, hash their former secret, retain ordinary expiry/erasure handling.
UPDATE community_clips.admin_sessions
 SET csrf_token='sha256:'||encode(sha256(convert_to(csrf_token,'UTF8')),'hex'),
     expires_at=least(expires_at,clock_timestamp());
ALTER TABLE community_clips.admin_sessions ADD CONSTRAINT admin_sessions_csrf_hash_format
 CHECK(csrf_token ~ '^sha256:[0-9a-f]{64}$');
UPDATE core.privacy_field_registry SET data_category='content_hash',
 erasure_action='retain_hash_only',reason='SHA-256 of origin/session-bound CSRF; session row expires or is deleted on identity erasure'
 WHERE schema_name='community_clips' AND table_name='admin_sessions' AND column_name='csrf_token';
