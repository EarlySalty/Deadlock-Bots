-- YouTube video IDs identify one external object across channel references.
-- Fail migration on pre-existing contradictory assignments; never choose a winner.
CREATE UNIQUE INDEX publication_remote_identity_global ON community_clips.publications(platform,video_id) WHERE video_id IS NOT NULL;
-- Distinct rights incidents remain separate; do not create a generic duplicate
-- when the explicit revoke/withdraw or lease-expiry path records its own reason.
CREATE OR REPLACE FUNCTION community_clips.publication_fence_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.lease_generation>OLD.lease_generation AND NEW.state IN ('cancelled','uncertain') THEN
   IF NEW.video_id IS NOT NULL AND (
       NOT EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id AND enabled)
       OR EXISTS(SELECT 1 FROM community_clips.publication_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
         JOIN community_clips.effective_grants a USING(guild_id,grant_id)
         WHERE i.guild_id=NEW.guild_id AND i.publication_id=NEW.publication_id AND (c.rights<>'active' OR a.status<>'active'))
       OR EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=NEW.guild_id AND d.publication_id=NEW.publication_id AND d.consumer='publisher')
     ) THEN
     INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility)
       VALUES(NEW.guild_id,NEW.publication_id,NEW.video_id,'publication_fenced',NULL) ON CONFLICT DO NOTHING;
   END IF;
   IF NEW.state='uncertain' AND OLD.state NOT IN ('cancelled','uncertain')
      AND NOT EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id AND enabled) THEN
     INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code)
       VALUES(NEW.guild_id,gen_random_uuid(),NEW.publication_id,'publication_disabled');
   END IF;
 END IF;
 RETURN NEW;
END $$;
