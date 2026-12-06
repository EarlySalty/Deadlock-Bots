-- Additive A expand, reserved slot 20261206102900 (QA local-ref preflight PASS).
-- No productive execution or cutover without migration/role/recovery acceptance.
-- Never backfill receipts for operations without proof. Existing pending rows remain.
SET LOCAL lock_timeout = '5s';
ALTER TABLE community.scout_privacy_outbox
    ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 30),
    ADD COLUMN next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT '-infinity',
    ADD COLUMN ack_key_version integer CHECK(ack_key_version>0),
    ADD COLUMN ack_subject_tag bytea CHECK(octet_length(ack_subject_tag)=32),
    ADD CONSTRAINT scout_pending_proof_pair CHECK((ack_key_version IS NULL)=(ack_subject_tag IS NULL));
CREATE TABLE community.scout_privacy_ack_receipts (
    operation_id TEXT PRIMARY KEY CHECK (operation_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' AND operation_id <> '00000000-0000-0000-0000-000000000000'),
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
  GRANT UPDATE(attempts,next_attempt_at,ack_key_version,ack_subject_tag) ON community.scout_privacy_outbox TO deadlock;
 END IF;
END
$roles$;
-- Enforce the new deferred erasure action. The protected runtime computes
-- and verifies the HMAC; this trigger additionally prevents a raw SQL
-- deletion without a matching durable receipt and the same proof.
CREATE FUNCTION community.guard_scout_pending_ack() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $guard$
BEGIN
 IF NOT EXISTS(
    SELECT 1 FROM community.scout_privacy_ack_receipts r
     WHERE r.operation_id=OLD.operation_id AND r.consumer='twitch-scout'
       AND r.tenant='global' AND r.epoch=OLD.epoch AND r.action=OLD.action
       AND r.activity_since IS NOT DISTINCT FROM OLD.activity_since
       AND r.status IN ('applied','replayed') AND r.key_version=OLD.ack_key_version
       AND r.subject_tag=OLD.ack_subject_tag)
 THEN RAISE EXCEPTION 'matching durable Scout receipt required' USING ERRCODE='23514'; END IF;
 RETURN OLD;
END $guard$;
CREATE TRIGGER scout_pending_delete_requires_ack BEFORE DELETE ON community.scout_privacy_outbox
 FOR EACH ROW EXECUTE FUNCTION community.guard_scout_pending_ack();
REVOKE ALL ON FUNCTION community.guard_scout_pending_ack() FROM PUBLIC;

-- Add a real domain action rather than mislabeling deferred deletion as
-- immediate deletion or non-personal retention.
ALTER TABLE core.privacy_field_registry DROP CONSTRAINT privacy_field_registry_erasure_action_check;
ALTER TABLE core.privacy_field_registry ADD CONSTRAINT privacy_field_registry_erasure_action_check
 CHECK(erasure_action IN ('redact_on_user_delete','delete_row_on_user_delete','retain_hash_only','retain_non_personal','manual_review','delete_after_bound_ack'));
UPDATE core.privacy_field_registry SET erasure_action='delete_after_bound_ack',
 reason='Raw delivery identity retained only until HMAC-verified exact remote ACK and atomic receipt-backed deletion; pending never expires'
 WHERE schema_name='community' AND table_name='scout_privacy_outbox' AND column_name='discord_id';

INSERT INTO core.privacy_field_registry
 (schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community','scout_privacy_outbox','ack_subject_tag','pseudonym','retain_operational','delete_after_bound_ack','dl-community','Temporary authenticated pending receipt binding; removed atomically with pending row'),
 ('community','scout_privacy_ack_receipts','subject_tag','pseudonym','manual_review','retain_hash_only','dl-community',
  'Operation-bound keyed pseudonym; legal retention and key recovery required before cutover'),
 ('community','scout_privacy_ack_receipts','operation_id','domain_id','retain_audit','retain_hash_only','dl-community',
  'Random operation reference only; raw subject excluded, receipt expiry under approved O4 policy');

CREATE TABLE community.scout_privacy_ack_policy (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 require_bound_ack boolean NOT NULL DEFAULT true
);
INSERT INTO community.scout_privacy_ack_policy DEFAULT VALUES;
REVOKE ALL ON community.scout_privacy_ack_policy FROM PUBLIC;
-- The owner-controlled cutover bit is readiness metadata, never a bypass of
-- the mandatory marker/receipt guard. A false or missing policy cannot authorize
-- deletion without an authenticated receipt; old binaries fail closed.
