-- Additive host sessions and durable cross-service erasure handoff.
CREATE TABLE community_clips.admin_oauth (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 nonce_hash bytea NOT NULL, state_hash bytea NOT NULL,
 expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '10 minutes',
 PRIMARY KEY(guild_id,nonce_hash)
);
CREATE TABLE community_clips.admin_sessions (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 session_hash bytea NOT NULL, discord_id text NOT NULL,
 csrf_token text NOT NULL, expires_at timestamptz NOT NULL DEFAULT clock_timestamp()+interval '8 hours',
 PRIMARY KEY(guild_id,session_hash)
);
CREATE TABLE community_clips.privacy_deliveries (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 event_id uuid NOT NULL DEFAULT gen_random_uuid(),
 consumer text NOT NULL CHECK(consumer IN ('twitch','publisher')),
 subject_hash bytea NOT NULL REFERENCES community_clips.erased_subjects,
 subject_id text, publication_id uuid, fence_generation bigint,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(), acked_at timestamptz,
 PRIMARY KEY(guild_id,event_id),
 CHECK((consumer='twitch' AND publication_id IS NULL AND fence_generation IS NULL)
 OR (consumer='publisher' AND publication_id IS NOT NULL AND fence_generation IS NOT NULL AND subject_id IS NULL))
);
CREATE UNIQUE INDEX privacy_twitch_once ON community_clips.privacy_deliveries(guild_id,subject_hash) WHERE consumer='twitch';
CREATE UNIQUE INDEX privacy_publisher_once ON community_clips.privacy_deliveries(guild_id,subject_hash,publication_id) WHERE consumer='publisher';
-- Preserve the original migration and its checksum; extend the actual erasure entry point.
ALTER FUNCTION community_clips.erase_identity(text) RENAME TO erase_identity_v1;
CREATE FUNCTION community_clips.erase_identity(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE digest bytea; g text; affected_clip record; cnt bigint;
BEGIN
 IF subject !~ '^(discord|twitch):[1-9][0-9]{0,19}$' THEN RAISE EXCEPTION 'invalid erasure identity' USING ERRCODE='22023'; END IF;
 PERFORM community_clips.lock_privacy_fence();
 digest:=community_clips.subject_hash(subject);
 INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(digest) ON CONFLICT DO NOTHING;
 FOR g IN SELECT guild_id FROM community_clips.guild_settings ORDER BY guild_id FOR UPDATE LOOP
   IF subject LIKE 'twitch:%' THEN
    INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,subject_id)
      VALUES(g,'twitch',digest,subject) ON CONFLICT DO NOTHING;
   END IF;
   INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,publication_id,fence_generation)
    SELECT DISTINCT g,'publisher',digest,p.publication_id,p.lease_generation FROM community_clips.publications p
      JOIN community_clips.publication_items i USING(guild_id,publication_id)
      JOIN community_clips.effective_grants a USING(guild_id,grant_id)
      JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
      JOIN community_clips.sources s USING(guild_id,provider,source_id)
      WHERE p.guild_id=g AND (a.creator_id=subject OR a.creator_id='erased:'||encode(digest,'hex') OR 'twitch:'||s.broadcaster_id=subject
      OR EXISTS(SELECT 1 FROM community_clips.grant_events ge WHERE ge.guild_id=g AND ge.grant_id=a.grant_id AND ge.actor_id=subject))
      ON CONFLICT DO NOTHING;
   DELETE FROM community_clips.admin_sessions WHERE guild_id=g AND 'discord:'||discord_id=subject;
   -- Third-party submitted material of an erased broadcaster is not usable either.
   FOR affected_clip IN SELECT x.clip_id,x.revision FROM community_clips.guild_clips x JOIN community_clips.sources s USING(guild_id,provider,source_id)
    JOIN community_clips.effective_grants a USING(guild_id,grant_id)
    WHERE x.guild_id=g AND x.rights IN ('active','pending') AND 'twitch:'||s.broadcaster_id=subject AND a.creator_id<>subject LOOP
    PERFORM community_clips.withdraw_clip(g,affected_clip.clip_id,affected_clip.revision,'system:privacy','erasure:'||affected_clip.clip_id::text,true);
   END LOOP;
   UPDATE community_clips.project_items i SET note='',revision=i.revision+1 WHERE i.guild_id=g AND i.note<>'' AND EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id)
       JOIN community_clips.sources s USING(guild_id,provider,source_id)
       WHERE c.guild_id=g AND c.clip_id=i.clip_id AND (a.creator_id=subject OR 'twitch:'||s.broadcaster_id=subject));
   UPDATE community_clips.sources s SET title='[redacted]',source_uri=NULL WHERE s.guild_id=g AND EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id)
       WHERE c.guild_id=s.guild_id AND c.provider=s.provider AND c.source_id=s.source_id AND a.creator_id=subject);
   -- Fence unresolved recipient effects. Keep evidence for restricted legal review; never compensate blindly.
   UPDATE community_clips.discord_effects d SET state=CASE WHEN d.state='sending' OR d.state='uncertain' THEN 'uncertain' ELSE 'skipped' END,
     generation=d.generation+1,lease_until=clock_timestamp(),updated_at=clock_timestamp()
     WHERE d.guild_id=g AND d.state NOT IN ('sent','skipped') AND
       (d.operation LIKE 'dm:%:'||subject OR ('discord:'||d.target=subject AND d.operation LIKE 'dm:%'));
 END LOOP;
 cnt:=community_clips.erase_identity_v1(subject);
 RETURN cnt;
END $$;
-- A disabled tenant must never resume an old publication or media lease on reactivation.
CREATE FUNCTION community_clips.fence_on_disable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.enabled AND NOT NEW.enabled THEN
   UPDATE community_clips.publications SET state=CASE WHEN state='queued' THEN 'cancelled' ELSE 'uncertain' END,
     lease_generation=lease_generation+1 WHERE guild_id=NEW.guild_id AND state IN ('queued','uploading','processing','private','ready_to_publish');
   UPDATE community_clips.publication_intents SET lease_until=NULL,lease_token_hash=NULL WHERE guild_id=NEW.guild_id AND lease_token_hash IS NOT NULL;
   UPDATE community_clips.media_import_leases SET expires_at=clock_timestamp(),generation=generation+1 WHERE guild_id=NEW.guild_id;
   UPDATE community_clips.outbox SET lease_generation=lease_generation+1,lease_until=NULL WHERE guild_id=NEW.guild_id AND delivered_at IS NULL AND lease_until IS NOT NULL;
   UPDATE community_clips.discord_effects SET state=CASE WHEN state='sending' THEN 'uncertain' ELSE 'retry' END,generation=generation+1,lease_until=clock_timestamp()
     WHERE guild_id=NEW.guild_id AND state IN ('claimed','sending');
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER fence_on_disable AFTER UPDATE OF enabled ON community_clips.guild_settings FOR EACH ROW EXECUTE FUNCTION community_clips.fence_on_disable();
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','admin_oauth','nonce_hash','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','one-time OAuth flow'),
('community_clips','admin_oauth','state_hash','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','OAuth state binding'),
('community_clips','admin_sessions','session_hash','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','opaque session'),
('community_clips','admin_sessions','discord_id','user_id','expire_with_domain','manual_review','dl-community-clips','session revoked in erasure'),
('community_clips','admin_sessions','csrf_token','content_hash','expire_with_domain','manual_review','dl-community-clips','session-bound CSRF'),
('community_clips','privacy_deliveries','subject_id','user_id','expire_with_domain','manual_review','dl-community-clips','clear on durable recipient acknowledgement'),
('community_clips','privacy_deliveries','subject_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','subject-bound erasure receipt');
