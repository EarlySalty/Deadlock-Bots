-- A review may name an exact provider ID or a historical generation whose
-- encrypted F checkpoint can be inspected without another mutation.
ALTER TABLE community_clips.publication_reviews ALTER COLUMN video_id DROP NOT NULL;
ALTER TABLE community_clips.publication_reviews ADD COLUMN source_generation bigint;
ALTER TABLE community_clips.publication_reviews ADD COLUMN observed_video_id text CHECK(observed_video_id ~ '^[A-Za-z0-9_-]{11}$');
ALTER TABLE community_clips.publication_reviews ADD CHECK(video_id IS NOT NULL OR source_generation IS NOT NULL);
ALTER TABLE community_clips.publication_reviews ADD CHECK(source_generation IS NULL OR (source_generation>0 AND source_generation<=generation));
UPDATE community_clips.publication_reviews SET observed_video_id=video_id WHERE observed_at IS NOT NULL;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
 VALUES('community_clips','publication_reviews','observed_video_id','domain_id','retain_audit','manual_review','dl-community-clips','read-only recovered provider identity; policy pending');
-- Rights-loss paths predate the publication ledger and do not otherwise emit
-- a publication incident event. No notification is sent to creators here.
CREATE FUNCTION community_clips.emit_publication_rights_incident() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.reason_code IN ('grant_revoked_in_flight','clip_withdrawn_in_flight','publication_disabled') THEN
   INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
   VALUES(NEW.guild_id,gen_random_uuid(),NEW.incident_id::text,'publication.uncertain',
     jsonb_build_object('publication_id',NEW.publication_id,'incident_id',NEW.incident_id,'processing_status','unknown','reason_code',NEW.reason_code));
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER emit_publication_rights_incident AFTER INSERT ON community_clips.rights_incidents FOR EACH ROW EXECUTE FUNCTION community_clips.emit_publication_rights_incident();
REVOKE EXECUTE ON FUNCTION community_clips.emit_publication_rights_incident() FROM PUBLIC;
DO $$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.emit_publication_rights_incident() TO deadlock;
 END IF;
END $$;
