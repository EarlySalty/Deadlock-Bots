-- Private operational state; only new/reopened episodes enqueue an alert.
ALTER TABLE community_clips.team_alerts DROP CONSTRAINT team_alerts_kind_check;
ALTER TABLE community_clips.team_alerts ADD CONSTRAINT team_alerts_kind_check
 CHECK(kind IN ('grant.revoked','clip.blocked','project.blocked','publication.failed','publication.uncertain','rights.incident','operations.alert'));
CREATE TABLE community_clips.health_episodes (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 code text NOT NULL CHECK(code IN ('dead_letters','rights_incidents','uncertain','rights_gate','visibility','storage_budget','storage_unavailable','scan_unavailable','unscanned_media','quarantined_media')),
 episode_id uuid NOT NULL,
 active boolean NOT NULL,
 changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,code)
);
CREATE FUNCTION community_clips.health_episode(g text,c text,problem boolean) RETURNS void LANGUAGE plpgsql AS $episode$
DECLARE id uuid;
BEGIN
 INSERT INTO community_clips.health_episodes(guild_id,code,episode_id,active)
 VALUES(g,c,gen_random_uuid(),problem)
 ON CONFLICT(guild_id,code) DO UPDATE SET active=EXCLUDED.active,
 episode_id=CASE WHEN EXCLUDED.active THEN gen_random_uuid() ELSE health_episodes.episode_id END,
 changed_at=clock_timestamp()
 WHERE health_episodes.active IS DISTINCT FROM EXCLUDED.active
 RETURNING episode_id INTO id;
 IF id IS NOT NULL AND problem THEN
 INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id) VALUES(g,'operations.alert',id) ON CONFLICT DO NOTHING;
 END IF;
END $episode$;
-- Observed visibility is evidence, not a live provider assertion. A mismatch
-- may be a legitimate transient processing observation; it warrants review,
-- never an automatic workflow transition.
CREATE FUNCTION community_clips.operational_health(g text) RETURNS jsonb LANGUAGE sql STABLE AS $health$
 SELECT jsonb_build_object(
 'queue_pending',(SELECT count(*) FROM community_clips.outbox WHERE guild_id=g AND delivered_at IS NULL AND NOT dead_letter),
 'dead_letters',(SELECT count(*) FROM community_clips.outbox WHERE guild_id=g AND delivered_at IS NULL AND dead_letter),
 'rights_incidents',(SELECT count(*) FROM community_clips.rights_incidents WHERE guild_id=g AND resolved_at IS NULL),
 'uncertain',(SELECT count(*) FROM community_clips.publications WHERE guild_id=g AND state='uncertain'),
 'rights_gate',(SELECT count(*) FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
   JOIN community_clips.guild_settings s USING(guild_id)
   WHERE p.guild_id=g AND p.state IN ('queued','uploading','processing','ready_to_publish') AND
    (NOT s.enabled OR NOT (p.target_channel_ref=ANY(s.target_channels)) OR community_clips.project_content_identity(g,p.project_id) IS NULL
     OR (i.content_identity IS NOT NULL AND i.content_identity IS DISTINCT FROM community_clips.project_content_identity(g,p.project_id))
     OR EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=g AND q.publication_id=p.publication_id AND q.released_at IS NULL))),
 'visibility',(SELECT count(*) FROM community_clips.publications p JOIN LATERAL
   (SELECT observed_visibility FROM community_clips.publication_evidence e WHERE e.guild_id=g AND e.publication_id=p.publication_id AND e.observed_visibility IS NOT NULL ORDER BY received_at DESC,event_id DESC LIMIT 1) o ON true
   WHERE p.guild_id=g AND p.state IN ('public','private','uncertain') AND p.privacy IS DISTINCT FROM o.observed_visibility),
 'visibility_observed_at',(SELECT max(received_at) FROM community_clips.publication_evidence WHERE guild_id=g AND observed_visibility IS NOT NULL),
 'visibility_counts',coalesce((SELECT jsonb_object_agg(privacy,n) FROM (SELECT privacy,count(*) n FROM community_clips.publications WHERE guild_id=g GROUP BY privacy)v),'{}'::jsonb),
 'unacknowledged',(SELECT count(*) FROM community_clips.team_alerts WHERE guild_id=g AND acknowledged_at IS NULL))
$health$;
REVOKE ALL ON community_clips.health_episodes FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.health_episode(text,text,boolean),community_clips.operational_health(text) FROM PUBLIC;
DO $grant$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT,UPDATE ON community_clips.health_episodes TO deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.health_episode(text,text,boolean),community_clips.operational_health(text) TO deadlock;
 END IF;
END $grant$;
