-- WEB I2 operation metadata. Additive, no automatic enablement or policy rows.
-- No FK to MEDIA's later migration slot; QA validates cross-ledger joins.
CREATE TABLE community_clips.web_submission_intents (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings(guild_id),
 operation_id uuid NOT NULL,
 actor_id text NOT NULL CHECK(actor_id ~ '^discord:[1-9][0-9]{0,19}$'),
 actor_key_version integer NOT NULL CHECK(actor_key_version>0),
 actor_binding text NOT NULL CHECK(actor_binding ~ '^[0-9a-f]{64}$'),
 rights_binding text NOT NULL CHECK(rights_binding ~ '^[0-9a-f]{64}$'),
 fingerprint text NOT NULL CHECK(fingerprint ~ '^[0-9a-f]{64}$'),
 revision bigint NOT NULL DEFAULT 1 CHECK(revision=1),
 expires_epoch bigint NOT NULL CHECK(expires_epoch>0),
 license_version text NOT NULL,
 policy_revision bigint NOT NULL CHECK(policy_revision>0),
 wording_hash text NOT NULL CHECK(wording_hash ~ '^[0-9a-f]{64}$'),
 attestation jsonb NOT NULL CHECK(jsonb_typeof(attestation)='object'),
 credit jsonb NOT NULL CHECK(jsonb_typeof(credit)='object'),
 source jsonb NOT NULL CHECK(jsonb_typeof(source)='object'),
 upload_id uuid,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,operation_id),
 FOREIGN KEY(guild_id,license_version) REFERENCES community_clips.license_versions(guild_id,version)
);
CREATE INDEX web_submission_intents_actor ON community_clips.web_submission_intents(guild_id,actor_id);
CREATE FUNCTION community_clips.web_submission_immutable_intent() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (to_jsonb(NEW)-'upload_id') IS DISTINCT FROM (to_jsonb(OLD)-'upload_id')
 OR (OLD.upload_id IS NOT NULL AND NEW.upload_id IS DISTINCT FROM OLD.upload_id)
 THEN RAISE EXCEPTION 'immutable web submission intent' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER immutable_web_submission_intent BEFORE UPDATE ON community_clips.web_submission_intents
 FOR EACH ROW EXECUTE FUNCTION community_clips.web_submission_immutable_intent();
-- Existing erasure code inserts a durable subject tombstone under the privacy
-- fence. Remove pending identity/credit metadata atomically, not the MEDIA
-- receipt or physical asset; those have their own retention/ACK authority.
CREATE FUNCTION community_clips.web_submission_erase_intents() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM community_clips.web_submission_intents i
 WHERE community_clips.subject_hash(i.actor_id)=NEW.subject_hash;
 RETURN NEW;
END $$;
CREATE TRIGGER web_submission_erase_intents AFTER INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.web_submission_erase_intents();
REVOKE ALL ON community_clips.web_submission_intents FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.web_submission_immutable_intent(),community_clips.web_submission_erase_intents() FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT,DELETE,UPDATE(upload_id) ON community_clips.web_submission_intents TO deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.web_submission_immutable_intent(),community_clips.web_submission_erase_intents() TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason) VALUES
('community_clips','web_submission_intents','actor_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Pending verified creator for current membership and erasure; no public projection'),
('community_clips','web_submission_intents','actor_binding','pseudonym','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Protected per-operation binding'),
('community_clips','web_submission_intents','credit','json_payload','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Pending user credit'),
('community_clips','web_submission_intents','source','json_payload','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Pending canonical source or original digest'),
('community_clips','web_submission_intents','fingerprint','content_hash','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Idempotent operation request hash'),
('community_clips','web_submission_intents','rights_binding','content_hash','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Exact intent and attestation binding');
