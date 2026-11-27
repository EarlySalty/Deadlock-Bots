-- A retirement tombstone denies access before E may unlink. This ledger
-- acknowledges the local logical ref deletion and separately records whether
-- physical bytes were removed (shared content may remain for another ref).
ALTER TABLE community_clips.media_retired ADD COLUMN decision_revision bigint CHECK(decision_revision>0);
ALTER TABLE community_clips.media_retired ADD COLUMN decision_due_epoch bigint CHECK(decision_due_epoch>0);
ALTER TABLE community_clips.media_retired ADD CHECK((decision_revision IS NULL)=(decision_due_epoch IS NULL));
CREATE TABLE community_clips.media_deletion_receipts (
 guild_id text NOT NULL, asset_ref text NOT NULL,
 completed_epoch bigint NOT NULL CHECK(completed_epoch>0),
 physical_removed boolean NOT NULL,
 acknowledged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,asset_ref),
 FOREIGN KEY(guild_id,asset_ref) REFERENCES community_clips.media_retired
);
REVOKE ALL ON community_clips.media_deletion_receipts FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT ON community_clips.media_deletion_receipts TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','media_deletion_receipts','asset_ref','domain_id','retain_audit','manual_review','dl-community-clips','opaque retired local reference; completion evidence, not proof all shared bytes were removed');
