-- DELTA-MEDIA expand. Existing immutable intent and asset proofs remain unchanged.
-- All non-private visibility changes require a fresh, explicit post-staging approval.
-- No backfill grants approval to old intents. Drain old publisher before migration.
CREATE TABLE community_clips.publication_schedules (
 guild_id text NOT NULL, publication_id uuid NOT NULL,
 revision bigint NOT NULL CHECK(revision>0),
 approved_generation bigint NOT NULL CHECK(approved_generation>=0),
 settings_revision bigint NOT NULL CHECK(settings_revision>=0),
 permission_revision bigint NOT NULL CHECK(permission_revision>=0),
 binding bytea NOT NULL CHECK(octet_length(binding)=32),
 due_at timestamptz, timezone text CHECK(length(timezone) BETWEEN 1 AND 128),
 CHECK((due_at IS NULL)=(timezone IS NULL)),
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
 action text NOT NULL CHECK(action IN ('approve','schedule','reschedule','cancel')),
 binding bytea NOT NULL CHECK(octet_length(binding)=32),
 due_at timestamptz, timezone text,
 operation_id uuid NOT NULL, command_hash bytea NOT NULL CHECK(octet_length(command_hash)=32), result jsonb NOT NULL,
 UNIQUE(guild_id,operation_id), CHECK((due_at IS NULL)=(timezone IS NULL)),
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
 WHERE x.guild_id=g AND x.publication_id=p AND x.video_id IS NOT NULL AND i.content_identity IS NOT NULL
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
 AND s.permission_revision=coalesce((SELECT revision FROM community_clips.web_permission_policy w WHERE w.guild_id=g),0)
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
-- Automatic requests are separate from manual operator compensation. No
-- app role may approve, and old requests do not become automatic.
ALTER TABLE community_clips.publication_policy_requests ADD COLUMN automatic_failure_event uuid;
ALTER TABLE community_clips.publication_policy_requests ADD FOREIGN KEY(guild_id,automatic_failure_event) REFERENCES community_clips.publication_evidence(guild_id,event_id);
ALTER TABLE community_clips.publication_policy_requests ADD CHECK(automatic_failure_event IS NULL OR (action='compensate' AND generation=source_generation AND video_id IS NOT NULL));
CREATE FUNCTION community_clips.delta_media_failed_compensation_eligible(g text,p uuid,n bigint,e uuid) RETURNS boolean
LANGUAGE sql AS $$
 SELECT EXISTS(
 SELECT 1 FROM community_clips.publications x
 JOIN community_clips.guild_settings c USING(guild_id)
 JOIN community_clips.publication_evidence f ON (f.guild_id,f.publication_id,f.generation,f.event_id)=(x.guild_id,x.publication_id,x.lease_generation,e)
 JOIN community_clips.publication_lease_history h ON (h.guild_id,h.publication_id,h.generation)=(f.guild_id,f.publication_id,f.generation)
 WHERE x.guild_id=g AND x.publication_id=p AND x.lease_generation=n
 AND x.state='failed' AND x.privacy='private' AND x.public_url IS NULL AND x.video_id=f.video_id
 AND c.enabled AND x.target_channel_ref=ANY(c.target_channels)
 AND f.status='failed' AND f.observed_visibility='private' AND NOT f.evidence_only AND f.reason_code IS NULL
 AND h.phase IN ('upload','poll')
 AND EXISTS(SELECT 1 FROM community_clips.publication_evidence o
 JOIN community_clips.publication_lease_history l USING(guild_id,publication_id,generation)
 WHERE o.guild_id=g AND o.publication_id=p AND o.generation<=n AND o.video_id=x.video_id
 AND o.observed_visibility='private' AND o.status IN ('processing','failed') AND NOT o.evidence_only AND l.phase='upload' AND l.effect_started)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_evidence a WHERE a.guild_id=g AND a.publication_id=p
 AND (a.status IN ('unknown','succeeded') OR a.evidence_only OR a.observed_visibility IN ('public','unlisted') OR (a.video_id IS NOT NULL AND a.video_id<>x.video_id)))
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history a WHERE a.guild_id=g AND a.publication_id=p AND a.phase='publish')
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_schedules a WHERE a.guild_id=g AND a.publication_id=p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_reviews a WHERE a.guild_id=g AND a.publication_id=p AND a.observed_at IS NOT NULL
 AND (a.visibility IS DISTINCT FROM 'private' OR a.processing IS DISTINCT FROM 'failed' OR a.observed_video_id IS DISTINCT FROM x.video_id))
 AND NOT EXISTS(SELECT 1 FROM community_clips.rights_incidents a WHERE a.guild_id=g AND a.publication_id=p AND a.resolved_at IS NULL)
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries a WHERE a.guild_id=g AND a.publication_id=p AND a.consumer='publisher')
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items a JOIN community_clips.guild_clips k USING(guild_id,clip_id,grant_id)
 JOIN community_clips.effective_grants z USING(guild_id,grant_id) WHERE a.guild_id=g AND a.publication_id=p AND (k.rights<>'active' OR z.status<>'active'))
 )
$$;
REVOKE EXECUTE ON FUNCTION community_clips.delta_media_failed_compensation_eligible(text,uuid,bigint,uuid) FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_failed_compensation_eligible(text,uuid,bigint,uuid) TO deadlock;
END IF; END $$;
-- Durable I4 PublicConfirmed identity. Existing historical public objects are
-- not backfilled with synthetic observations or fanout events.
CREATE TABLE community_clips.publication_public_confirmations (
 guild_id text NOT NULL, publication_id uuid NOT NULL, event_id uuid NOT NULL,
 observation_id uuid NOT NULL, video_id text NOT NULL,
 generation bigint NOT NULL CHECK(generation>0), content_identity bytea NOT NULL CHECK(octet_length(content_identity)=32),
 public_at timestamptz NOT NULL,
 PRIMARY KEY(guild_id,publication_id), UNIQUE(guild_id,event_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
REVOKE ALL ON community_clips.publication_public_confirmations FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT ON community_clips.publication_public_confirmations TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','publication_public_confirmations','content_identity','content_hash','retain_audit','retain_hash_only','dl-community-clips','opaque frozen publication confirmation');
