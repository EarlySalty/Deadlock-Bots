-- Transactional, guild-only invalidations for the existing studio SSE route.
-- PostgreSQL collapses identical channel/payload notifications in a transaction.
-- No row payload, actor, source, remote ID, revision or receipt leaves the DB.
CREATE FUNCTION community_clips.notify_studio_change() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $notify$
BEGIN
 IF TG_OP='DELETE' THEN
  PERFORM pg_notify('community_clips_studio',OLD.guild_id);
 ELSIF TG_OP='UPDATE' THEN
  PERFORM pg_notify('community_clips_studio',NEW.guild_id);
  IF OLD.guild_id IS DISTINCT FROM NEW.guild_id THEN
   PERFORM pg_notify('community_clips_studio',OLD.guild_id);
  END IF;
 ELSE
  PERFORM pg_notify('community_clips_studio',NEW.guild_id);
 END IF;
 RETURN NULL;
END $notify$;
DO $triggers$
DECLARE t text;
BEGIN
 FOREACH t IN ARRAY ARRAY['guild_settings','effective_grants','sources','guild_clips',
  'projects','project_items','exports','verified_uploads','publications','publication_items',
  'vote_results','editorial_receipts','command_receipts','admin_sessions']
 LOOP
  EXECUTE format('CREATE TRIGGER studio_invalidation AFTER INSERT OR UPDATE OR DELETE ON community_clips.%I FOR EACH ROW EXECUTE FUNCTION community_clips.notify_studio_change()',t);
 END LOOP;
END $triggers$;
REVOKE EXECUTE ON FUNCTION community_clips.notify_studio_change() FROM PUBLIC;
DO $grants$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.notify_studio_change() TO deadlock;
 END IF;
END $grants$;
