CREATE OR REPLACE FUNCTION community_clips.claim_outbox_mode(g text,lease_seconds integer,active boolean)
RETURNS SETOF community_clips.outbox LANGUAGE sql AS $claim$
 UPDATE community_clips.outbox o SET lease_generation=o.lease_generation+1,
 lease_until=clock_timestamp()+make_interval(secs=>lease_seconds),attempts=o.attempts+1
 WHERE (o.guild_id,o.event_id) IN (
 SELECT x.guild_id,x.event_id FROM community_clips.outbox x
 JOIN community_clips.guild_settings s USING(guild_id)
 WHERE x.guild_id=g AND x.delivered_at IS NULL AND NOT x.dead_letter AND x.not_before<=clock_timestamp()
 AND active AND s.enabled
 AND (x.event_type<>'team.alert' OR EXISTS(SELECT 1 FROM community_clips.discord_config c WHERE c.guild_id=g AND c.team_channel_id IS NOT NULL))
 AND (x.lease_until IS NULL OR x.lease_until<=clock_timestamp()) AND lease_seconds BETWEEN 1 AND 900
 ORDER BY x.not_before,x.event_id FOR UPDATE OF x SKIP LOCKED LIMIT 1)
 RETURNING o.*;
$claim$;
CREATE OR REPLACE FUNCTION community_clips.discord_event_valid(g text,e uuid,gen bigint)
RETURNS boolean LANGUAGE sql AS $event$
 SELECT EXISTS(SELECT 1 FROM community_clips.outbox o JOIN community_clips.guild_settings s USING(guild_id)
 WHERE o.guild_id=g AND o.event_id=e AND o.lease_generation=gen
 AND o.lease_until>clock_timestamp() AND o.delivered_at IS NULL AND NOT o.dead_letter
 AND s.enabled AND o.event_type IN ('team.alert','discord.announce','creator.notify'));
$event$;
REVOKE EXECUTE ON FUNCTION community_clips.claim_outbox(text,integer) FROM PUBLIC;
DO $legacy_claim$ BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  REVOKE EXECUTE ON FUNCTION community_clips.claim_outbox(text,integer) FROM deadlock;
 END IF;
END $legacy_claim$;
CREATE FUNCTION community_clips.privacy_restore_fenced() RETURNS boolean
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $fenced$
 SELECT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence WHERE singleton AND blocked)
$fenced$;
REVOKE ALL ON FUNCTION community_clips.privacy_restore_fenced() FROM PUBLIC;
DO $fenced_acl$
DECLARE r text;
BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.privacy_restore_fenced() TO deadlock;
 END IF;
 FOREACH r IN ARRAY ARRAY['twitchbot','ccs_privacy_restore'] LOOP
  IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname=r) THEN
   EXECUTE format('GRANT EXECUTE ON FUNCTION community_clips.privacy_restore_fenced() TO %I',r);
  END IF;
 END LOOP;
END $fenced_acl$;
CREATE OR REPLACE FUNCTION community_clips.guard_scout_recovery_write() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $scout_recovery$
BEGIN
 IF current_user='ccs_privacy_restore' THEN
  IF NOT community_clips.privacy_restore_fenced() THEN
   RAISE EXCEPTION 'Scout recovery is not fenced' USING ERRCODE='23514';
  END IF;
 END IF;
 IF TG_OP='DELETE' THEN RETURN OLD; END IF;
 RETURN NEW;
END $scout_recovery$;
