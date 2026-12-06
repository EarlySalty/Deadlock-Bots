-- Central erasure: suppress reimport, revoke unpublished usage and purge
-- operational copies. Immutable license/publication evidence is retained in
-- a restricted review queue until the owner/legal retention decision.
CREATE TABLE community_clips.erasure_review (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 subject_hash bytea NOT NULL REFERENCES community_clips.erased_subjects,
 requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 completed_at timestamptz,
 PRIMARY KEY(guild_id,subject_hash)
);
CREATE FUNCTION community_clips.erase_identity(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE g text; a community_clips.effective_grants%ROWTYPE; digest bytea; cnt bigint:=0;
BEGIN
 IF subject !~ '^(discord|twitch):[1-9][0-9]{0,19}$' THEN RAISE EXCEPTION 'invalid erasure identity' USING ERRCODE='22023'; END IF;
 PERFORM community_clips.lock_privacy_fence();
 digest:=community_clips.subject_hash(subject);
 INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(digest) ON CONFLICT DO NOTHING;
 -- Deterministic lock order across tenants; same transaction as existing
 -- account erasure, before linked Twitch identity is removed.
 FOR g IN SELECT guild_id FROM community_clips.guild_settings ORDER BY guild_id FOR UPDATE LOOP
   INSERT INTO community_clips.erasure_blocks(guild_id,subject_hash) VALUES(g,digest) ON CONFLICT DO NOTHING;
   IF EXISTS(SELECT 1 FROM community_clips.grant_events WHERE guild_id=g AND (creator_id=subject OR actor_id=subject))
   OR EXISTS(SELECT 1 FROM community_clips.audit WHERE guild_id=g AND actor_id=subject)
   OR EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=g AND 'discord:'||owner_id=subject)
   THEN
     INSERT INTO community_clips.erasure_review(guild_id,subject_hash) VALUES(g,digest) ON CONFLICT DO NOTHING;
   END IF;
   FOR a IN SELECT x.* FROM community_clips.effective_grants x WHERE x.guild_id=g AND x.status='active'
    AND (x.creator_id=subject OR EXISTS(SELECT 1 FROM community_clips.grant_events ev WHERE ev.guild_id=g AND ev.grant_id=x.grant_id AND ev.actor_id=subject AND ev.kind='grant')) LOOP
     INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,history_from,revision,idempotency_key,scope_source_id)
     VALUES(g,gen_random_uuid(),a.grant_id,'revoke',a.creator_id,'system:privacy',a.mode,a.license_version,a.effective_from,a.history_from,2,'erasure:'||a.grant_id::text,a.scope_source_id);
     cnt:=cnt+1;
   END LOOP;
   -- Stop access even for a previously revoked source. No raw original blob
   -- deletion here: E must check shared refs and leases.
   UPDATE community_clips.guild_clips c SET credit_snapshot=jsonb_build_object('name','[redacted]','platform',c.provider,'profile_url',NULL),
     submission=NULL,revision=c.revision+1
   FROM community_clips.effective_grants x WHERE c.guild_id=g AND (c.guild_id,c.grant_id)=(x.guild_id,x.grant_id) AND x.creator_id=subject;
   UPDATE community_clips.sources s SET broadcaster_id=NULL,title='[redacted]',source_uri=NULL
   WHERE s.guild_id=g AND subject='twitch:'||s.broadcaster_id;
   UPDATE community_clips.outbox o SET payload='{}'::jsonb,dead_letter=true,lease_generation=lease_generation+1,lease_until=NULL
   WHERE o.guild_id=g AND (o.payload->>'creator_id'=subject OR (o.event_type='source.upserted' AND 'twitch:'||(o.payload->>'broadcaster_id')=subject));
   -- Any current export potentially included the affected evidence, hence
   -- conservative invalidation. Do not remove immutable public evidence.
   UPDATE community_clips.exports x SET manifest=NULL,blocked=true
   WHERE x.guild_id=g AND x.manifest IS NOT NULL AND EXISTS(SELECT 1 FROM jsonb_array_elements(x.manifest->'items') i
     JOIN community_clips.effective_grants a2 ON a2.guild_id=g AND a2.grant_id::text=i->>'grant_id' WHERE a2.creator_id=subject);
   DELETE FROM community_clips.editorial_receipts r WHERE r.guild_id=g AND (r.actor_id=subject OR EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a2 USING(guild_id,grant_id)
     WHERE c.guild_id=g AND a2.creator_id=subject AND r.result::text LIKE '%'||c.clip_id::text||'%'));
   DELETE FROM community_clips.command_receipts WHERE guild_id=g AND actor_id=subject;
   DELETE FROM community_clips.creator_eligibility WHERE guild_id=g AND creator_id=subject;
   UPDATE community_clips.effective_grants SET creator_id='erased:'||encode(digest,'hex') WHERE guild_id=g AND creator_id=subject AND status='revoked';
   UPDATE community_clips.guild_settings SET enabled=false,owner_id='0',revision=revision+1 WHERE guild_id=g AND 'discord:'||owner_id=subject;
 END LOOP;
 RETURN cnt;
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','erased_subjects','subject_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','prevent reimport including future guilds'),
 ('community_clips','erasure_review','subject_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','restricted legal evidence review');
