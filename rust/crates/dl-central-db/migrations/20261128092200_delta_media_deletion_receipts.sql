-- A retirement tombstone denies access before E may unlink. This ledger
-- acknowledges the local logical ref deletion and separately records whether
-- physical bytes were removed (shared content may remain for another ref).
ALTER TABLE community_clips.media_retired ADD COLUMN decision_revision bigint CHECK(decision_revision>0);
ALTER TABLE community_clips.media_retired ADD COLUMN decision_due_epoch bigint CHECK(decision_due_epoch>0);
ALTER TABLE community_clips.media_retired ADD CHECK((decision_revision IS NULL)=(decision_due_epoch IS NULL));
-- Typed non-secret facts are necessary to re-evaluate a retirement after
-- a restart, including a crash after removing the local logical ref.
ALTER TABLE community_clips.media_retired ADD COLUMN decision_resource uuid;
ALTER TABLE community_clips.media_retired ADD COLUMN decision_kind text CHECK(decision_kind IN ('original','final_video','thumbnail'));
ALTER TABLE community_clips.media_retired ADD COLUMN decision_created_epoch bigint CHECK(decision_created_epoch>0);
ALTER TABLE community_clips.media_retired ADD CHECK(
 (decision_revision IS NULL AND decision_resource IS NULL AND decision_kind IS NULL AND decision_created_epoch IS NULL)
 OR (decision_revision IS NOT NULL AND decision_resource IS NOT NULL AND decision_kind IS NOT NULL AND decision_created_epoch IS NOT NULL));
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
 GRANT UPDATE(decision_revision,decision_due_epoch) ON community_clips.media_retired TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','media_deletion_receipts','asset_ref','domain_id','retain_audit','manual_review','dl-community-clips','opaque retired local reference; completion evidence, not proof all shared bytes were removed'),
 ('community_clips','media_retired','decision_resource','domain_id','retain_audit','manual_review','dl-community-clips','opaque resource for current retirement re-evaluation');
-- A current retirement decision is required even when the logical tombstone
-- already exists. Unknown historic decisions require review, not a TTL guess.
-- A tenant-wide outstanding privacy delivery is a conservative temporary hold
-- where the old schema does not have a complete asset-to-delivery relation.
CREATE FUNCTION community_clips.delta_media_retirement_current(g text,a text) RETURNS boolean
LANGUAGE sql AS $$
 SELECT community_clips.privacy_restore_ready() AND EXISTS(
 SELECT 1 FROM community_clips.media_retired t
 JOIN community_clips.retention_policies p ON p.revision=t.decision_revision
 WHERE t.guild_id=g AND t.asset_ref=a AND t.decision_resource IS NOT NULL AND t.decision_kind IS NOT NULL AND t.decision_created_epoch IS NOT NULL AND p.active AND p.approved_at IS NOT NULL
 AND t.decision_due_epoch<=floor(extract(epoch FROM clock_timestamp()))::bigint
 AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds h
 WHERE h.guild_id=g AND h.object_kind IN ('original','final','zip') AND h.object_ref=a AND h.expires_at>clock_timestamp())
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=g AND d.acked_at IS NULL)
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts r WHERE r.guild_id=g AND r.asset_ref::text=a AND NOT r.consumed AND r.expires_at>clock_timestamp())
 AND NOT EXISTS(SELECT 1 FROM community_clips.web_media_receipts r WHERE r.guild_id=g AND r.asset_ref::text=a AND r.consumed_at IS NULL AND r.expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint)
 )
$$;
REVOKE EXECUTE ON FUNCTION community_clips.delta_media_retirement_current(text,text) FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_retirement_current(text,text) TO deadlock;
END IF; END $$;
