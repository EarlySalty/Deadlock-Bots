CREATE OR REPLACE FUNCTION community_clips.project_use_gate_pre_privacy(g text,p uuid,expected bigint) RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 IF current_setting('transaction_read_only')='on' THEN
  PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled;
 ELSE
  PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 END IF;
 IF NOT FOUND THEN RETURN false; END IF;
 RETURN EXISTS (SELECT 1 FROM community_clips.projects WHERE guild_id=g AND project_id=p AND revision=expected AND state NOT IN ('blocked','published'))
 AND EXISTS (SELECT 1 FROM community_clips.project_items WHERE guild_id=g AND project_id=p AND included)
 AND NOT EXISTS (
 SELECT 1 FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.project_id=p AND i.included AND
 (c.rights<>'active' OR c.asset<>'ready' OR a.status<>'active' OR s.game_id IS DISTINCT FROM '2132205352'
 OR s.width IS NULL OR s.height IS NULL OR least(s.width,s.height)<720 OR greatest(s.width,s.height)<1280));
END $$;
CREATE OR REPLACE FUNCTION community_clips.publication_use_gate_pre_recovery(g text,p uuid) RETURNS boolean
LANGUAGE plpgsql AS $$
BEGIN
 IF current_setting('transaction_read_only')='on' THEN
  PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled;
 ELSE
  PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 END IF;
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
