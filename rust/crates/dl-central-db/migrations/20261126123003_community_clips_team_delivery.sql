-- Team inbox has stable IDs and explicit ACK; reuse the existing outbox and Discord effect journal.
ALTER TABLE community_clips.team_alerts ADD COLUMN alert_id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE community_clips.team_alerts ADD COLUMN acknowledged_at timestamptz;
ALTER TABLE community_clips.team_alerts ADD CONSTRAINT team_alert_identity UNIQUE(guild_id,alert_id);
ALTER TABLE community_clips.discord_config ADD COLUMN team_channel_id text
 CHECK(team_channel_id ~ '^[1-9][0-9]{0,19}$' AND team_channel_id<>submit_channel_id AND team_channel_id<>announce_channel_id);
CREATE FUNCTION community_clips.enqueue_team_alert() RETURNS trigger LANGUAGE plpgsql AS $team$
BEGIN
 INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
 VALUES(NEW.guild_id,NEW.alert_id,NEW.alert_id::text,'team.alert',jsonb_build_object('alert_id',NEW.alert_id))
 ON CONFLICT DO NOTHING;
 RETURN NEW;
END $team$;
CREATE TRIGGER enqueue_team_alert AFTER INSERT ON community_clips.team_alerts
 FOR EACH ROW EXECUTE FUNCTION community_clips.enqueue_team_alert();
INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
 SELECT guild_id,alert_id,alert_id::text,'team.alert',jsonb_build_object('alert_id',alert_id) FROM community_clips.team_alerts
 ON CONFLICT DO NOTHING;

-- Safety alerts are independent of capture activation; no public announcement/DM
-- is claimed while off. Do not claim alerts until an explicit private channel exists.
CREATE FUNCTION community_clips.claim_outbox_mode(g text,lease_seconds integer,active boolean)
RETURNS SETOF community_clips.outbox LANGUAGE sql AS $claim$
 UPDATE community_clips.outbox o SET lease_generation=o.lease_generation+1,
 lease_until=clock_timestamp()+make_interval(secs=>lease_seconds),attempts=o.attempts+1
 WHERE (o.guild_id,o.event_id) IN (
 SELECT x.guild_id,x.event_id FROM community_clips.outbox x
 JOIN community_clips.guild_settings s USING(guild_id)
 WHERE x.guild_id=g AND x.delivered_at IS NULL AND NOT x.dead_letter AND x.not_before<=clock_timestamp()
 AND ((x.event_type='team.alert' AND EXISTS(SELECT 1 FROM community_clips.discord_config c WHERE c.guild_id=g AND c.team_channel_id IS NOT NULL))
 OR (active AND s.enabled AND x.event_type<>'team.alert'))
 AND (x.lease_until IS NULL OR x.lease_until<=clock_timestamp()) AND lease_seconds BETWEEN 1 AND 300
 ORDER BY x.not_before,x.event_id FOR UPDATE OF x SKIP LOCKED LIMIT 1)
 RETURNING o.*;
$claim$;
CREATE OR REPLACE FUNCTION community_clips.discord_event_valid(g text,e uuid,gen bigint)
RETURNS boolean LANGUAGE sql AS $event$
 SELECT EXISTS(SELECT 1 FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id)
 WHERE o.guild_id=g AND o.event_id=e AND o.lease_generation=gen
 AND o.lease_until>clock_timestamp() AND o.delivered_at IS NULL AND NOT o.dead_letter
 AND (o.event_type='team.alert' OR (s.enabled AND o.event_type IN ('discord.announce','creator.notify'))));
$event$;

-- Persist the off-policy cancellation, never pretend an unknown send did not occur.
CREATE FUNCTION community_clips.cancel_off_discord(g text,active boolean) RETURNS bigint
LANGUAGE plpgsql AS $off$
DECLARE n bigint; on_flag boolean;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 SELECT enabled INTO on_flag FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR (active AND on_flag) THEN RETURN 0; END IF;
 UPDATE community_clips.discord_effects d SET state=CASE WHEN d.state='sending' THEN 'uncertain' ELSE 'skipped' END,
 generation=d.generation+1,lease_until=clock_timestamp(),updated_at=clock_timestamp()
 WHERE d.guild_id=g AND d.state IN ('sending','claimed','retry')
 AND EXISTS(SELECT 1 FROM community_clips.outbox o WHERE o.guild_id=g AND o.event_id=d.event_id
 AND o.event_type IN ('discord.announce','creator.notify') AND o.delivered_at IS NULL);
 WITH cancelled AS (
 UPDATE community_clips.outbox o SET delivered_at=clock_timestamp(),lease_generation=lease_generation+1,lease_until=NULL
 WHERE o.guild_id=g AND o.event_type IN ('discord.announce','creator.notify') AND o.delivered_at IS NULL
 RETURNING o.guild_id,o.event_id)
 INSERT INTO community_clips.delivery_log(guild_id,event_id,consumer)
 SELECT c.guild_id,c.event_id,CASE WHEN EXISTS(SELECT 1 FROM community_clips.discord_effects d WHERE d.guild_id=c.guild_id AND d.event_id=c.event_id AND d.state='uncertain')
 THEN 'community-clips-off-uncertain' ELSE 'community-clips-off-cancelled' END FROM cancelled c ON CONFLICT DO NOTHING;
 GET DIAGNOSTICS n=ROW_COUNT;
 RETURN n;
END $off$;
REVOKE EXECUTE ON FUNCTION community_clips.enqueue_team_alert(),community_clips.claim_outbox_mode(text,integer,boolean),community_clips.cancel_off_discord(text,boolean) FROM PUBLIC;
DO $grants$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT UPDATE(acknowledged_at) ON community_clips.team_alerts TO deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.enqueue_team_alert(),community_clips.claim_outbox_mode(text,integer,boolean),community_clips.cancel_off_discord(text,boolean) TO deadlock;
 END IF;
END $grants$;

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
   AND EXISTS(SELECT 1 FROM community_clips.outbox o JOIN community_clips.team_alerts a ON (a.guild_id,a.alert_id)=(o.guild_id,o.event_id)
      WHERE o.guild_id=g AND o.event_id=e AND o.event_type='team.alert' AND o.payload=jsonb_build_object('alert_id',a.alert_id));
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

