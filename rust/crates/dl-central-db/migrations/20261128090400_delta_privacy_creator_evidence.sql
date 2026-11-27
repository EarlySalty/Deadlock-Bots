-- Separate creator evidence projection. Raw immutable licence events remain
-- available during expand; no Legal-dependent identity minimization here.
CREATE TABLE community_clips.grant_creator_evidence (
 guild_id text NOT NULL,
 event_id uuid NOT NULL,
 key_version integer NOT NULL CHECK(key_version>0),
 identity_kind text NOT NULL CHECK(identity_kind IN ('person','system','absent')),
 subject_tag bytea CHECK(octet_length(subject_tag)=32),
 event_tag bytea NOT NULL CHECK(octet_length(event_tag)=32),
 facts_hash bytea NOT NULL CHECK(octet_length(facts_hash)=32),
 projected_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 erasure_requested_at timestamptz,
 PRIMARY KEY(guild_id,event_id,key_version),
 FOREIGN KEY(guild_id,event_id) REFERENCES community_clips.grant_events(guild_id,event_id),
 CHECK((identity_kind='person')=(subject_tag IS NOT NULL))
);
CREATE INDEX grant_creator_evidence_lookup ON community_clips.grant_creator_evidence(guild_id,key_version,subject_tag)
 WHERE subject_tag IS NOT NULL;
REVOKE ALL ON community_clips.grant_creator_evidence FROM PUBLIC;
DO $roles$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT,INSERT ON community_clips.grant_creator_evidence TO deadlock;
  GRANT UPDATE(erasure_requested_at) ON community_clips.grant_creator_evidence TO deadlock;
 END IF;
END
$roles$;
INSERT INTO core.privacy_field_registry
(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','grant_creator_evidence','subject_tag','pseudonym','manual_review','retain_hash_only','dl-community-clips',
 'Versioned creator-only evidence; retention and mapping disposition requires approved Legal policy'),
 ('community_clips','grant_creator_evidence','event_tag','pseudonym','manual_review','retain_hash_only','dl-community-clips',
 'Event-bound creator evidence authentication; no raw identifier');
