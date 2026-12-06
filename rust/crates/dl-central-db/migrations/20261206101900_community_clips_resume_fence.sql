-- Review-based resumption never re-issues an upload. A waits for F to archive
-- its historical checkpoint before authorizing a new generation of the same video.
ALTER TABLE community_clips.publication_quarantines ADD COLUMN released_at timestamptz;
CREATE TABLE community_clips.publication_resume_requests (
 guild_id text NOT NULL, publication_id uuid NOT NULL, review_id uuid NOT NULL,
 generation bigint NOT NULL, source_generation bigint NOT NULL CHECK(source_generation>0),
 video_id text NOT NULL CHECK(video_id ~ '^[A-Za-z0-9_-]{11}$'),
 next_state text NOT NULL CHECK(next_state IN ('processing','ready_to_publish')),
 project_revision bigint NOT NULL,
 requested_at timestamptz NOT NULL DEFAULT clock_timestamp(), acknowledged_at timestamptz,
 PRIMARY KEY(guild_id,publication_id,generation),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 FOREIGN KEY(guild_id,review_id) REFERENCES community_clips.publication_reviews,
 FOREIGN KEY(guild_id,publication_id,source_generation) REFERENCES community_clips.publication_lease_history
);
CREATE OR REPLACE FUNCTION community_clips.publication_use_gate_pre_recovery(g text,p uuid) RETURNS boolean
LANGUAGE plpgsql AS $$
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 RETURN EXISTS (SELECT 1 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 JOIN community_clips.projects pr USING(guild_id,project_id) JOIN community_clips.guild_settings s USING(guild_id)
 WHERE x.guild_id=g AND x.publication_id=p AND x.state IN ('queued','uploading','processing','private','ready_to_publish')
 AND x.target_channel_ref=ANY(s.target_channels) AND pr.revision=coalesce((SELECT max(r.project_revision) FROM community_clips.publication_resume_requests r WHERE r.guild_id=g AND r.publication_id=p AND r.acknowledged_at IS NOT NULL),i.project_revision) AND pr.state='publishing'
 AND x.manifest_hash=encode(sha256(convert_to(i.manifest::text,'UTF8')),'hex'))
 AND EXISTS(SELECT 1 FROM community_clips.publication_items WHERE guild_id=g AND publication_id=p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items i
 JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.publication_id=p AND
 (c.rights<>'active' OR c.asset<>'ready' OR a.status<>'active' OR a.revision<>i.grant_revision
 OR s.game_id IS DISTINCT FROM '2132205352' OR s.width IS NULL OR s.height IS NULL
 OR least(s.width,s.height)<720 OR greatest(s.width,s.height)<1280 OR s.blob_ref IS NULL OR s.checksum IS NULL
 OR NOT EXISTS(SELECT 1 FROM community_clips.publication_intents pi CROSS JOIN LATERAL jsonb_array_elements(pi.manifest->'items') m
 WHERE pi.guild_id=g AND pi.publication_id=p AND m->>'clip_id'=c.clip_id::text
 AND m->>'asset_ref'=s.blob_ref AND m->>'checksum'=s.checksum)));
END $$;

CREATE OR REPLACE FUNCTION community_clips.publication_use_gate(g text,p uuid) RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 RETURN community_clips.publication_use_gate_pre_recovery(g,p)
  AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=g AND q.publication_id=p AND q.released_at IS NULL);
END $$;
REVOKE ALL ON community_clips.publication_resume_requests FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT,UPDATE(acknowledged_at,review_id,next_state,requested_at) ON community_clips.publication_resume_requests TO deadlock;
 GRANT UPDATE(generation,released_at) ON community_clips.publication_quarantines TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES('community_clips','publication_resume_requests','video_id','domain_id','retain_audit','manual_review','dl-community-clips','same-object generation recovery proof');
CREATE OR REPLACE FUNCTION community_clips.publication_terminal_recovery_gate(g text,p uuid) RETURNS boolean LANGUAGE sql AS $$
 SELECT EXISTS (
 SELECT 1 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 JOIN community_clips.projects pr USING(guild_id,project_id)
 JOIN community_clips.guild_settings s USING(guild_id)
 JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id)
 WHERE x.guild_id=g AND x.publication_id=p AND x.state='uncertain' AND s.enabled
 AND pr.state='blocked' AND pr.revision=coalesce((SELECT max(r.project_revision) FROM community_clips.publication_resume_requests r WHERE r.guild_id=g AND r.publication_id=p AND r.acknowledged_at IS NOT NULL),i.project_revision)+1
 AND x.target_channel_ref=ANY(s.target_channels)
 AND x.manifest_hash=encode(sha256(convert_to(i.manifest::text,'UTF8')),'hex')
 AND u.project_id=x.project_id AND u.kind='final_video' AND u.project_revision IN (i.project_revision,i.project_revision-1)
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=g AND r.asset_ref=u.asset_ref)
 AND (i.thumbnail_upload_id IS NULL OR EXISTS(SELECT 1 FROM community_clips.verified_uploads t WHERE t.guild_id=g AND t.upload_id=i.thumbnail_upload_id AND t.project_id=x.project_id AND t.kind='thumbnail' AND t.project_revision IN (i.project_revision,i.project_revision-1) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=g AND r.asset_ref=t.asset_ref)))
 AND (i.scheduled_at IS NULL OR i.scheduled_at<=clock_timestamp())
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=g AND d.publication_id=p AND d.consumer='publisher')
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_takedowns t WHERE t.guild_id=g AND t.publication_id=p AND t.reason_code NOT IN ('recovered_remote_review','late_effect_review'))
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_policy_requests r WHERE r.guild_id=g AND r.publication_id=p AND r.action IN ('erase','compensate'))
 AND NOT EXISTS(SELECT 1 FROM community_clips.rights_incidents r WHERE r.guild_id=g AND r.publication_id=p AND r.reason_code IN ('grant_revoked_in_flight','clip_withdrawn_in_flight','publication_disabled','remote_identity_conflict'))
 )
 AND EXISTS(SELECT 1 FROM community_clips.publication_items WHERE guild_id=g AND publication_id=p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items i
 JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.publication_id=p AND
 (c.rights<>'active' OR c.asset<>'ready' OR a.status<>'active' OR a.revision<>i.grant_revision
 OR s.game_id IS DISTINCT FROM '2132205352' OR s.width IS NULL OR s.height IS NULL
 OR least(s.width,s.height)<720 OR greatest(s.width,s.height)<1280 OR s.blob_ref IS NULL OR s.checksum IS NULL
 OR NOT EXISTS(SELECT 1 FROM community_clips.publication_intents pi CROSS JOIN LATERAL jsonb_array_elements(pi.manifest->'items') m
 WHERE pi.guild_id=g AND pi.publication_id=p AND m->>'clip_id'=c.clip_id::text
 AND m->>'asset_ref'=s.blob_ref AND m->>'checksum'=s.checksum)));
$$;
