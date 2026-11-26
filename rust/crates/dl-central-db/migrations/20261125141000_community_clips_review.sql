CREATE TABLE community_clips.pending_submissions (
 guild_id text NOT NULL, operation_id uuid NOT NULL, actor_id text NOT NULL,
 input jsonb NOT NULL, channel_id text NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 clip_id uuid,
 PRIMARY KEY(guild_id,operation_id),
 FOREIGN KEY(guild_id,operation_id) REFERENCES community_clips.media_submission_receipts,
 FOREIGN KEY(guild_id,clip_id) REFERENCES community_clips.guild_clips
);
CREATE FUNCTION community_clips.scrub_pending_submission() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 DELETE FROM community_clips.pending_submissions WHERE community_clips.subject_hash(actor_id)=NEW.subject_hash;
 RETURN NEW;
END $$;
CREATE TRIGGER scrub_pending_submission AFTER INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.scrub_pending_submission();
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','pending_submissions','actor_id','user_id','expire_with_domain','manual_review','dl-community-clips','operation-bound consent'),
('community_clips','pending_submissions','input','json_payload','expire_with_domain','manual_review','dl-community-clips','unreviewed source consent');
