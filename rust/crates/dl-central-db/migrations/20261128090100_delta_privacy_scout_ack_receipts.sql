-- Additive A expand, reserved slot 20261128090100 (QA local-ref preflight PASS).
-- No productive execution or cutover without migration/role/recovery acceptance.
-- Never backfill receipts for operations without proof. Existing pending rows remain.
SET LOCAL lock_timeout = '5s';
ALTER TABLE community.scout_privacy_outbox
    ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 30),
    ADD COLUMN next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT '-infinity';
CREATE TABLE community.scout_privacy_ack_receipts (
    operation_id TEXT PRIMARY KEY CHECK (operation_id::uuid IS NOT NULL),
    consumer TEXT NOT NULL CHECK (consumer = 'twitch-scout'),
    tenant TEXT NOT NULL CHECK (tenant = 'global'),
    epoch BIGINT NOT NULL CHECK (epoch > 0),
    action TEXT NOT NULL CHECK (action IN ('erase', 'consent')),
    activity_since TIMESTAMPTZ,
    status TEXT NOT NULL CHECK (status IN ('applied', 'replayed')),
    key_version INTEGER NOT NULL CHECK (key_version > 0),
    subject_tag BYTEA NOT NULL CHECK (octet_length(subject_tag) = 32),
    acked_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK ((action = 'consent') = (activity_since IS NOT NULL))
);
REVOKE ALL ON community.scout_privacy_ack_receipts FROM PUBLIC;
DO $roles$
BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  GRANT SELECT, INSERT ON community.scout_privacy_ack_receipts TO deadlock;
  GRANT UPDATE(attempts,next_attempt_at) ON community.scout_privacy_outbox TO deadlock;
 END IF;
END
$roles$;
-- Keep the existing registry's manual_review classification until the
-- domain action/coverage and cutover checks have actually been accepted.
INSERT INTO core.privacy_field_registry
 (schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community','scout_privacy_ack_receipts','subject_tag','pseudonym','manual_review','retain_hash_only','dl-community',
  'Operation-bound keyed pseudonym; legal retention and key recovery required before cutover'),
 ('community','scout_privacy_ack_receipts','operation_id','domain_id','manual_review','manual_review','dl-community',
  'Bound deletion/consent receipt; retention subject to approved policy');

CREATE TABLE community.scout_privacy_ack_policy (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 require_bound_ack boolean NOT NULL DEFAULT false
);
INSERT INTO community.scout_privacy_ack_policy DEFAULT VALUES;
REVOKE ALL ON community.scout_privacy_ack_policy FROM PUBLIC;
CREATE FUNCTION community.scout_pending_delete_guard() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $guard$
BEGIN
 IF COALESCE((SELECT require_bound_ack FROM community.scout_privacy_ack_policy WHERE singleton FOR SHARE),true)
 AND NOT EXISTS (
 SELECT 1 FROM community.scout_privacy_ack_receipts r
 WHERE r.operation_id=OLD.operation_id AND r.consumer='twitch-scout' AND r.tenant='global'
 AND r.epoch=OLD.epoch AND r.action=OLD.action AND r.activity_since IS NOT DISTINCT FROM OLD.activity_since
 AND r.status IN ('applied','replayed')
 ) THEN RAISE EXCEPTION 'pending scout operation requires bound ACK' USING ERRCODE='23514'; END IF;
 RETURN OLD;
END $guard$;
CREATE TRIGGER scout_pending_delete_guard BEFORE DELETE ON community.scout_privacy_outbox
FOR EACH ROW EXECUTE FUNCTION community.scout_pending_delete_guard();
REVOKE ALL ON FUNCTION community.scout_pending_delete_guard() FROM PUBLIC;
-- The trusted worker verifies subject HMAC before DELETE. The SQL guard
-- adds an independent exact operation/epoch/action/interval fence; it does
-- not assert that an arbitrary receipt inserted by a privileged actor is valid.
-- Cutover policy remains migration-owner writable, never a runtime option.
