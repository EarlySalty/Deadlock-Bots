CREATE OR REPLACE FUNCTION community_clips.delta_media_schedule_gate(g text,p uuid,mode text) RETURNS boolean
LANGUAGE sql AS $$
 SELECT EXISTS(
 SELECT 1 FROM community_clips.publication_schedules s
 JOIN community_clips.publications x USING(guild_id,publication_id)
 JOIN community_clips.guild_settings c USING(guild_id)
 JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 WHERE s.guild_id=g AND s.publication_id=p AND s.cancelled_at IS NULL
 AND c.enabled AND c.revision=s.settings_revision
 AND s.permission_revision=coalesce((SELECT revision FROM community_clips.web_permission_policy w WHERE w.guild_id=g),0)
 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash('discord:'||c.owner_id))
 AND s.binding=community_clips.delta_media_schedule_binding(g,p)
 AND (s.due_at IS NULL OR s.due_at<=clock_timestamp())
 AND i.requested_visibility IN ('public','unlisted')
 AND ((mode='claim' AND x.state='ready_to_publish' AND x.lease_generation=s.approved_generation)
 OR (mode='effect' AND x.state='ready_to_publish' AND x.lease_generation=s.approved_generation+1 AND i.phase='publish')
 OR (mode='recovery' AND EXISTS(SELECT 1 FROM community_clips.publication_lease_history h
 WHERE h.guild_id=g AND h.publication_id=p AND h.generation=s.approved_generation+1 AND h.phase='publish' AND h.effect_started)))
 )
$$;
