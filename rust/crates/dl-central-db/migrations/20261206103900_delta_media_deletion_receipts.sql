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
-- Additional media categories must be explicitly approved by the Privacy/
-- operations authority. Neither the local orphan TTL nor final-video policy
-- alone is permission to delete an unaccepted original or a thumbnail.
CREATE TABLE community_clips.media_retention_parameters (
 policy_revision bigint PRIMARY KEY REFERENCES community_clips.retention_policies(revision),
 approved_at timestamptz NOT NULL,
 unaccepted_grace_seconds bigint CHECK(unaccepted_grace_seconds BETWEEN 60 AND 7776000),
 thumbnail_from_public boolean NOT NULL DEFAULT false
);
REVOKE ALL ON community_clips.media_retention_parameters FROM PUBLIC;
DO $media_retention_acl$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT ON community_clips.media_retention_parameters TO deadlock;
END IF; END $media_retention_acl$;
ALTER TABLE community_clips.media_retired ADD COLUMN receipt_pruned_at timestamptz;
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
 -- The historical runtime role had table-wide UPDATE/DELETE/INSERT on
 -- media_retired. Narrow it explicitly; a column GRANT alone does not
 -- revoke those older privileges. Only the SECURITY DEFINER pruner may
 -- set receipt_pruned_at, and no runtime path may remove a tombstone.
 REVOKE INSERT,UPDATE,DELETE,TRUNCATE ON community_clips.media_retired FROM deadlock;
 GRANT SELECT ON community_clips.media_retired TO deadlock;
 GRANT INSERT(guild_id,asset_ref,decision_revision,decision_due_epoch,decision_resource,decision_kind,decision_created_epoch) ON community_clips.media_retired TO deadlock;
 GRANT UPDATE(decision_revision,decision_due_epoch) ON community_clips.media_retired TO deadlock;
 GRANT SELECT ON community_clips.media_deletion_receipts TO deadlock;
 GRANT INSERT(guild_id,asset_ref,completed_epoch,physical_removed) ON community_clips.media_deletion_receipts TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','media_deletion_receipts','asset_ref','domain_id','retain_audit','manual_review','dl-community-clips','opaque retired local reference; completion evidence, not proof all shared bytes were removed'),
 ('community_clips','media_retired','decision_resource','domain_id','retain_audit','manual_review','dl-community-clips','opaque resource for current retirement re-evaluation');
-- Owner/Legal policy maintenance may write directly under a separate role.
-- Protect the current decision even if such a writer has not yet acquired the
-- common advisory fence. NOWAIT makes a competing writer a retryable denial,
-- not an unbounded wait while E holds its local filesystem lock.
CREATE FUNCTION community_clips.delta_media_lock_retention_policy()
RETURNS void LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $policy_lock$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 LOCK TABLE community_clips.privacy_restore_fence,
  community_clips.retention_policies,community_clips.retention_holds,
  community_clips.retention_project_need,community_clips.retention_observations,
  community_clips.media_retention_parameters IN SHARE MODE NOWAIT;
END $policy_lock$;
REVOKE ALL ON FUNCTION community_clips.delta_media_lock_retention_policy() FROM PUBLIC;
DO $policy_acl$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_lock_retention_policy() TO deadlock;
END IF; END $policy_acl$;
-- A current retirement decision is required even when the logical tombstone
-- already exists. Unknown historic decisions require review, not a TTL guess.
-- A tenant-wide outstanding privacy delivery is a conservative temporary hold
-- where the old schema does not have a complete asset-to-delivery relation.
CREATE FUNCTION community_clips.delta_media_retirement_current(g text,a text) RETURNS boolean
LANGUAGE sql AS $$
 SELECT community_clips.privacy_restore_ready() AND EXISTS(
 SELECT 1 FROM community_clips.media_retired t
 JOIN community_clips.retention_policies p ON p.revision=t.decision_revision
 WHERE t.guild_id=g AND t.asset_ref=a AND t.decision_resource IS NOT NULL AND t.decision_kind IS NOT NULL AND t.decision_created_epoch IS NOT NULL AND p.active AND p.approved_at<=clock_timestamp()
 AND t.decision_due_epoch<=floor(extract(epoch FROM clock_timestamp()))::bigint
 AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds h
 WHERE h.guild_id=g AND h.expires_at>clock_timestamp()
 AND (h.object_ref IN (a,t.decision_resource::text)
 OR EXISTS(SELECT 1 FROM community_clips.verified_uploads u
 WHERE u.guild_id=g AND u.asset_ref=a AND h.object_ref IN (u.upload_id::text,u.project_id::text))))
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=g AND d.acked_at IS NULL)
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts r WHERE r.guild_id=g AND r.asset_ref::text=a AND NOT r.consumed AND r.expires_at>clock_timestamp())
 AND NOT EXISTS(SELECT 1 FROM community_clips.web_media_receipts r WHERE r.guild_id=g AND r.asset_ref::text=a AND r.consumed_at IS NULL AND r.expires_epoch>floor(extract(epoch FROM clock_timestamp()))::bigint)
 )
$$;
REVOKE EXECUTE ON FUNCTION community_clips.delta_media_retirement_current(text,text) FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_retirement_current(text,text) TO deadlock;
END IF; END $$;
-- Only the explicit full-ACK observation may anchor the three-year evidence
-- retention period. A local unlink or a lost ACK is not the legal anchor.
-- Keep the permanent media_retired denial tombstone after pruning evidence.
CREATE FUNCTION community_clips.prune_media_deletion_receipts(g text,batch_size integer)
RETURNS bigint LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $prune$
DECLARE n bigint;
BEGIN
 IF batch_size IS NULL OR batch_size NOT BETWEEN 1 AND 100 THEN
   RAISE EXCEPTION 'invalid deletion receipt batch' USING ERRCODE='22023';
 END IF;
 PERFORM community_clips.delta_media_lock_retention_policy();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR NOT community_clips.privacy_restore_ready()
 OR EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=g AND acked_at IS NULL)
 OR NOT EXISTS(SELECT 1 FROM community_clips.retention_policies WHERE active AND approved_at<=clock_timestamp() AND receipt_from_full_ack)
 THEN RETURN 0; END IF;
 WITH due AS (
   SELECT r.guild_id,r.asset_ref FROM community_clips.media_deletion_receipts r
   JOIN LATERAL (SELECT max(o.observed_at) AS full_ack_at
     FROM community_clips.retention_observations o
     WHERE o.guild_id=r.guild_id AND o.object_kind='deletion_complete' AND o.object_ref=r.asset_ref
   ) a ON a.full_ack_at IS NOT NULL
   WHERE r.guild_id=g AND a.full_ack_at>=r.acknowledged_at
     AND a.full_ack_at+interval '3 years'<=clock_timestamp()
     AND NOT EXISTS(SELECT 1 FROM community_clips.retention_holds h WHERE h.guild_id=g AND h.object_ref=r.asset_ref AND h.expires_at>clock_timestamp())
     AND NOT EXISTS(SELECT 1 FROM community_clips.sources s WHERE s.guild_id=g AND s.blob_ref=r.asset_ref)
   ORDER BY r.acknowledged_at,r.asset_ref LIMIT batch_size FOR UPDATE OF r
 ), marked AS (
   UPDATE community_clips.media_retired t SET receipt_pruned_at=clock_timestamp()
   FROM due WHERE (t.guild_id,t.asset_ref)=(due.guild_id,due.asset_ref)
     AND t.receipt_pruned_at IS NULL
   RETURNING t.guild_id,t.asset_ref
 ) DELETE FROM community_clips.media_deletion_receipts r USING marked
   WHERE (r.guild_id,r.asset_ref)=(marked.guild_id,marked.asset_ref);
 GET DIAGNOSTICS n=ROW_COUNT;
 RETURN n;
END $prune$;
-- A stale local replay must never resurrect pruned evidence.
CREATE FUNCTION community_clips.media_no_pruned_receipt() RETURNS trigger LANGUAGE plpgsql AS $no_pruned_receipt$
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=NEW.guild_id
 AND t.asset_ref=NEW.asset_ref AND t.receipt_pruned_at IS NOT NULL) THEN
   RAISE EXCEPTION 'retired deletion evidence' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END $no_pruned_receipt$;
CREATE TRIGGER media_no_pruned_receipt BEFORE INSERT ON community_clips.media_deletion_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.media_no_pruned_receipt();
REVOKE ALL ON FUNCTION community_clips.prune_media_deletion_receipts(text,integer) FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.prune_media_deletion_receipts(text,integer) TO deadlock;
END IF; END $$;