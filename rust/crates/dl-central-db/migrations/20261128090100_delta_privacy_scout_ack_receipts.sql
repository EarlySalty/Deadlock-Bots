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
