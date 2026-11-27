-- DELTA-MEDIA expand. Existing immutable intent and asset proofs remain unchanged.
-- All non-private visibility changes require a fresh, explicit post-staging approval.
-- No backfill grants approval to old intents. Drain old publisher before migration.
CREATE TABLE community_clips.publication_schedules (
 guild_id text NOT NULL, publication_id uuid NOT NULL,
 revision bigint NOT NULL CHECK(revision>0),
 approved_generation bigint NOT NULL CHECK(approved_generation>=0),
 settings_revision bigint NOT NULL CHECK(settings_revision>=0),
 binding bytea NOT NULL CHECK(octet_length(binding)=32),
 due_at timestamptz NOT NULL, timezone text NOT NULL CHECK(length(timezone) BETWEEN 1 AND 128),
 approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 cancelled_at timestamptz,
 PRIMARY KEY(guild_id,publication_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publication_intents
);
-- Durable immutable approval history; contains no raw actor IDs. Existing
-- protected editorial audit is written in the same transaction by the caller.
CREATE TABLE community_clips.publication_schedule_events (
 guild_id text NOT NULL, publication_id uuid NOT NULL, revision bigint NOT NULL CHECK(revision>0),
 generation bigint NOT NULL CHECK(generation>=0),
 action text NOT NULL CHECK(action IN ('approve','reschedule','cancel')),
 binding bytea NOT NULL CHECK(octet_length(binding)=32),
 due_at timestamptz NOT NULL, timezone text NOT NULL,
 occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,publication_id,revision),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publication_intents
);
CREATE FUNCTION community_clips.delta_media_schedule_binding(g text,p uuid) RETURNS bytea
LANGUAGE sql STABLE AS $$
 SELECT sha256(convert_to(jsonb_build_object(
 'guild',x.guild_id,'publication',x.publication_id,'project',x.project_id,
 'manifest',x.manifest_hash,'target',x.target_channel_ref,'video',x.video_id,
 'visibility',i.requested_visibility,'content',encode(i.content_identity,'hex'),
 'final',jsonb_build_array(u.upload_id,u.asset_ref,u.sha256,u.bytes),
 'thumbnail',CASE WHEN t.upload_id IS NULL THEN NULL ELSE jsonb_build_array(t.upload_id,t.asset_ref,t.sha256,t.bytes) END
 )::text,'UTF8'))
 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id)
 LEFT JOIN community_clips.verified_uploads t ON (t.guild_id,t.upload_id)=(i.guild_id,i.thumbnail_upload_id)
 WHERE x.guild_id=g AND x.publication_id=p AND x.video_id IS NOT NULL
$$;
-- claim: current generation is approval generation; effect: exact next generation.
-- recovery: a previously approved visibility effect may be confirmed, not reissued.
CREATE FUNCTION community_clips.delta_media_schedule_gate(g text,p uuid,mode text) RETURNS boolean
LANGUAGE sql AS $$
 SELECT EXISTS(
 SELECT 1 FROM community_clips.publication_schedules s
 JOIN community_clips.publications x USING(guild_id,publication_id)
 JOIN community_clips.guild_settings c USING(guild_id)
 JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 WHERE s.guild_id=g AND s.publication_id=p AND s.cancelled_at IS NULL
 AND c.enabled AND c.revision=s.settings_revision
 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash('discord:'||c.owner_id))
 AND s.binding=community_clips.delta_media_schedule_binding(g,p)
 AND s.due_at<=clock_timestamp()
 AND i.requested_visibility IN ('public','unlisted')
 AND ((mode='claim' AND x.state='ready_to_publish' AND x.lease_generation=s.approved_generation)
 OR (mode='effect' AND x.state='ready_to_publish' AND x.lease_generation=s.approved_generation+1 AND i.phase='publish')
 OR (mode='recovery' AND EXISTS(SELECT 1 FROM community_clips.publication_lease_history h
 WHERE h.guild_id=g AND h.publication_id=p AND h.generation=s.approved_generation+1 AND h.phase='publish' AND h.effect_started)))
 )
$$;
-- Enforce at the durable effect marker too, including old application binaries.
-- Existing uncertain observations remain evidence; no historical effect is rewritten.
CREATE FUNCTION community_clips.delta_media_visibility_effect_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.phase='publish' AND NEW.effect_started AND
 NOT community_clips.delta_media_schedule_gate(NEW.guild_id,NEW.publication_id,'effect')
 THEN RAISE EXCEPTION 'publication approval unavailable' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER delta_media_visibility_effect_guard BEFORE UPDATE OF effect_started ON community_clips.publication_lease_history
 FOR EACH ROW EXECUTE FUNCTION community_clips.delta_media_visibility_effect_guard();
REVOKE ALL ON community_clips.publication_schedules,community_clips.publication_schedule_events FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.delta_media_schedule_binding(text,uuid),community_clips.delta_media_schedule_gate(text,uuid,text),community_clips.delta_media_visibility_effect_guard() FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT,UPDATE ON community_clips.publication_schedules TO deadlock;
 GRANT SELECT,INSERT ON community_clips.publication_schedule_events TO deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_schedule_binding(text,uuid),community_clips.delta_media_schedule_gate(text,uuid,text),community_clips.delta_media_visibility_effect_guard() TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','publication_schedules','binding','content_hash','retain_audit','retain_hash_only','dl-community-clips','opaque frozen publication approval binding'),
('community_clips','publication_schedule_events','binding','content_hash','retain_audit','retain_hash_only','dl-community-clips','opaque approval history binding');
