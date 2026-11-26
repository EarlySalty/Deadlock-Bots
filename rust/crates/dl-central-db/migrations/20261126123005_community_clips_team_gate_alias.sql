-- Disambiguate the SQL relation from the PL/pgSQL outbox row variable.
CREATE OR REPLACE FUNCTION community_clips.discord_gate(g text,k text,t text,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE s community_clips.guild_settings%ROWTYPE; cfg community_clips.discord_config%ROWTYPE;
 o community_clips.outbox%ROWTYPE; pub community_clips.publications%ROWTYPE; pid uuid;
BEGIN
 -- Match the erasure lock order; an erased recipient cannot be replayed.
 PERFORM community_clips.lock_privacy_fence();
 IF k LIKE 'dm:%' AND EXISTS(SELECT 1 FROM community_clips.erased_subjects x WHERE x.subject_hash=community_clips.subject_hash('discord:'||t) OR x.subject_hash=community_clips.subject_hash(substring(k from '((discord|twitch):[0-9]+)$'))) THEN RETURN false; END IF;
 SELECT * INTO s FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR s.revision<>rev THEN RETURN false; END IF;
 SELECT * INTO cfg FROM community_clips.discord_config WHERE guild_id=g;
 IF NOT FOUND THEN RETURN false; END IF;
 IF e IS NOT NULL AND k='team:'||e::text THEN
  RETURN cfg.team_channel_id=t AND community_clips.discord_event_valid(g,e,gen)
   AND EXISTS(SELECT 1 FROM community_clips.outbox AS ob JOIN community_clips.team_alerts a ON (a.guild_id,a.alert_id)=(ob.guild_id,ob.event_id)
      WHERE ob.guild_id=g AND ob.event_id=e AND ob.event_type='team.alert' AND ob.payload=jsonb_build_object('alert_id',a.alert_id));
 END IF;
 IF NOT s.enabled THEN RETURN false; END IF;
 IF e IS NULL THEN
  RETURN owner_actor IS NOT NULL AND owner_actor=s.owner_id AND k='panel:'||rev::text
   AND t=cfg.submit_channel_id AND cfg.readonly_verified
   AND EXISTS(SELECT 1 FROM community_clips.license_versions l WHERE l.guild_id=g AND l.version=s.current_license_version AND l.approved_at IS NOT NULL)
   AND NOT EXISTS(SELECT 1 FROM community_clips.discord_panels p WHERE p.guild_id=g AND p.channel_id<>t);
 END IF;
 IF NOT community_clips.discord_event_valid(g,e,gen) THEN RETURN false; END IF;
 SELECT * INTO o FROM community_clips.outbox WHERE guild_id=g AND event_id=e;
 pid:=(o.payload->>'publication_id')::uuid;
 SELECT * INTO pub FROM community_clips.publications WHERE guild_id=g AND publication_id=pid;
 IF NOT FOUND OR pub.state<>'public' OR pub.privacy<>'public' OR pub.video_id IS NULL OR pub.public_url IS NULL
   OR pub.public_url IS DISTINCT FROM o.payload->>'public_url' THEN RETURN false; END IF;
 IF o.event_type='discord.announce' THEN
  RETURN t=cfg.announce_channel_id AND k IN ('announce:'||pid::text,'poll:'||pid::text);
 END IF;
 RETURN k='dm:'||pid::text||':'||(o.payload->>'creator_id') AND t ~ '^[1-9][0-9]{0,19}$'
 AND EXISTS(SELECT 1 FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id)
  WHERE i.guild_id=g AND i.publication_id=pid AND a.creator_id=o.payload->>'creator_id');
END $$;

