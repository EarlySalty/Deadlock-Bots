-- Durable, private team inbox, independent of the publication/outbox worker.
-- Only opaque event/object IDs and fixed categories; no creator or provider metadata.
CREATE TABLE community_clips.team_alerts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 kind text NOT NULL CHECK(kind IN ('grant.revoked','clip.blocked','project.blocked','publication.failed','publication.uncertain','rights.incident')),
 subject_id uuid NOT NULL,
 revision bigint NOT NULL DEFAULT 0,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,kind,subject_id,revision)
);
CREATE INDEX team_alerts_recent ON community_clips.team_alerts(guild_id,created_at DESC);
CREATE FUNCTION community_clips.capture_team_event() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $capture$
DECLARE k text;
BEGIN
 k:=CASE WHEN NEW.event_type='grant.changed' AND NEW.payload->>'status'='revoked' THEN 'grant.revoked'
 WHEN NEW.event_type IN ('clip.blocked','publication.failed','publication.uncertain') THEN NEW.event_type END;
 IF k IS NOT NULL THEN
  INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id,created_at)
  VALUES(NEW.guild_id,k,NEW.event_id,NEW.occurred_at) ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $capture$;
CREATE TRIGGER capture_team_event AFTER INSERT ON community_clips.outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.capture_team_event();
CREATE FUNCTION community_clips.capture_team_project() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $capture$
BEGIN
 IF NEW.state='blocked' AND OLD.state IS DISTINCT FROM NEW.state THEN
  INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id,revision)
  VALUES(NEW.guild_id,'project.blocked',NEW.project_id,NEW.revision) ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $capture$;
CREATE TRIGGER capture_team_project AFTER UPDATE OF state ON community_clips.projects
 FOR EACH ROW EXECUTE FUNCTION community_clips.capture_team_project();
CREATE FUNCTION community_clips.capture_team_incident() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $capture$
BEGIN
 INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id)
 VALUES(NEW.guild_id,'rights.incident',NEW.incident_id) ON CONFLICT DO NOTHING;
 RETURN NEW;
END $capture$;
CREATE TRIGGER capture_team_incident AFTER INSERT ON community_clips.rights_incidents
 FOR EACH ROW EXECUTE FUNCTION community_clips.capture_team_incident();
INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id,created_at)
 SELECT guild_id,CASE WHEN event_type='grant.changed' THEN 'grant.revoked' ELSE event_type END,event_id,occurred_at
 FROM community_clips.outbox WHERE event_type IN ('clip.blocked','publication.failed','publication.uncertain')
 OR (event_type='grant.changed' AND payload->>'status'='revoked') ON CONFLICT DO NOTHING;
INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id,revision)
 SELECT guild_id,'project.blocked',project_id,revision FROM community_clips.projects WHERE state='blocked' ON CONFLICT DO NOTHING;
INSERT INTO community_clips.team_alerts(guild_id,kind,subject_id)
 SELECT guild_id,'rights.incident',incident_id FROM community_clips.rights_incidents WHERE resolved_at IS NULL ON CONFLICT DO NOTHING;
REVOKE ALL ON community_clips.team_alerts FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.capture_team_event(), community_clips.capture_team_project(), community_clips.capture_team_incident() FROM PUBLIC;
DO $grants$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT,INSERT ON community_clips.team_alerts TO deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.capture_team_event(), community_clips.capture_team_project(), community_clips.capture_team_incident() TO deadlock;
 END IF;
END $grants$;
