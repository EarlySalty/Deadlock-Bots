ALTER TABLE community_clips.media_retired
 ADD CONSTRAINT media_retired_decision_resource_shape
 CHECK (decision_resource IS NULL OR decision_resource::text ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$');
ALTER TABLE community_clips.web_media_receipts
 ADD CONSTRAINT web_media_receipts_source_id_shape
 CHECK (source_id ~ '^[[:graph:]]{1,256}$');
