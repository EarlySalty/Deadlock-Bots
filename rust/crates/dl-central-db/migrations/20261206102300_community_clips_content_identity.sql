-- Separate immutable media identity from the editorial CAS revision.
ALTER TABLE community_clips.projects ADD COLUMN content_epoch bigint NOT NULL DEFAULT 0 CHECK(content_epoch>=0);
ALTER TABLE community_clips.verified_uploads ADD COLUMN content_identity bytea CHECK(octet_length(content_identity)=32);
ALTER TABLE community_clips.publication_intents ADD COLUMN content_identity bytea CHECK(octet_length(content_identity)=32);
CREATE TABLE community_clips.upload_revision_proofs (
 guild_id text NOT NULL, project_id uuid NOT NULL, revision bigint NOT NULL,
 content_identity bytea NOT NULL CHECK(octet_length(content_identity)=32),
 PRIMARY KEY(guild_id,project_id,revision),
 FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects
);
CREATE FUNCTION community_clips.advance_content_epoch() RETURNS trigger LANGUAGE plpgsql AS $epoch$
BEGIN
 IF TG_OP='UPDATE' THEN
  IF (NEW.guild_id,NEW.project_id,NEW.item_id,NEW.clip_id,NEW.position,NEW.included)
    IS NOT DISTINCT FROM (OLD.guild_id,OLD.project_id,OLD.item_id,OLD.clip_id,OLD.position,OLD.included)
  THEN RETURN NEW; END IF;
  IF (NEW.guild_id,NEW.project_id) IS DISTINCT FROM (OLD.guild_id,OLD.project_id) THEN
   RAISE EXCEPTION 'project item identity cannot move' USING ERRCODE='23514';
  END IF;
 END IF;
 IF TG_OP='DELETE' THEN
  UPDATE community_clips.projects SET content_epoch=content_epoch+1 WHERE guild_id=OLD.guild_id AND project_id=OLD.project_id;
  RETURN OLD;
 END IF;
 UPDATE community_clips.projects SET content_epoch=content_epoch+1 WHERE guild_id=NEW.guild_id AND project_id=NEW.project_id;
 RETURN NEW;
END $epoch$;
CREATE TRIGGER advance_content_epoch AFTER INSERT OR UPDATE OR DELETE ON community_clips.project_items
 FOR EACH ROW EXECUTE FUNCTION community_clips.advance_content_epoch();

-- No locks taken here: callers hold the privacy/guild fence, or a shared read snapshot.
-- Opaque digest, not a new copy of creator/credit information. NULL means denied.
CREATE FUNCTION community_clips.project_content_identity(g text,p uuid) RETURNS bytea LANGUAGE sql STABLE AS $identity$
 SELECT CASE WHEN count(*)>0 AND bool_and((
   c.rights='active' AND c.asset='ready' AND a.status='active'
   AND s.game_id='2132205352' AND least(s.width,s.height)>=720 AND greatest(s.width,s.height)>=1280
   AND s.width IS NOT NULL AND s.height IS NOT NULL
   AND s.blob_ref IS NOT NULL AND s.checksum ~ '^[0-9a-f]{64}$'
   AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=g AND r.asset_ref=s.blob_ref)
 ) IS TRUE) THEN sha256(convert_to(jsonb_build_object(
   'guild',g,'project',p,'epoch',pr.content_epoch,'items',
   jsonb_agg(jsonb_build_object('item',i.item_id,'clip',c.clip_id,'position',i.position,
     'grant',a.grant_id,'grant_revision',a.revision,'license',a.license_version,
     'credit',c.credit_snapshot,'asset',s.blob_ref,'sha',s.checksum,'width',s.width,'height',s.height)
     ORDER BY i.position,i.item_id))::text,'UTF8')) ELSE NULL END
 FROM community_clips.projects pr JOIN community_clips.project_items i USING(guild_id,project_id)
 JOIN community_clips.guild_clips c USING(guild_id,clip_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE pr.guild_id=g AND pr.project_id=p AND i.included GROUP BY pr.content_epoch
$identity$;
CREATE FUNCTION community_clips.upload_revision_valid(g text,p uuid,r bigint) RETURNS boolean LANGUAGE sql STABLE AS $valid$
 SELECT EXISTS(SELECT 1 FROM community_clips.upload_revision_proofs b WHERE b.guild_id=g AND b.project_id=p AND b.revision=r
 AND b.content_identity=community_clips.project_content_identity(g,p))
$valid$;
-- Historical uploads without evidence retain the original exact-revision rule.
CREATE FUNCTION community_clips.upload_current(g text,p uuid,r bigint,u uuid) RETURNS boolean LANGUAGE sql STABLE AS $current$
 SELECT EXISTS(SELECT 1 FROM community_clips.verified_uploads v WHERE v.guild_id=g AND v.project_id=p AND v.upload_id=u
 AND ((v.content_identity IS NULL AND v.project_revision=r) OR
      v.content_identity=community_clips.project_content_identity(g,p))
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=g AND t.asset_ref=v.asset_ref))
$current$;
CREATE FUNCTION community_clips.frozen_upload_matches(g text,p uuid,u uuid,b bytea,r bigint) RETURNS boolean LANGUAGE sql STABLE AS $frozen$
 SELECT EXISTS(SELECT 1 FROM community_clips.verified_uploads v WHERE v.guild_id=g AND v.project_id=p AND v.upload_id=u
 AND ((b IS NULL AND v.content_identity IS NULL AND v.project_revision=r) OR
      (b IS NOT NULL AND v.content_identity=b AND b=community_clips.project_content_identity(g,p)))
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=g AND t.asset_ref=v.asset_ref))
$frozen$;
CREATE OR REPLACE FUNCTION community_clips.immutable_verified_upload_identity() RETURNS trigger LANGUAGE plpgsql AS $immutable$
BEGIN
 IF (NEW.guild_id,NEW.upload_id,NEW.project_id,NEW.project_revision,NEW.kind,NEW.asset_ref,NEW.sha256,NEW.bytes,NEW.content_identity)
 IS DISTINCT FROM (OLD.guild_id,OLD.upload_id,OLD.project_id,OLD.project_revision,OLD.kind,OLD.asset_ref,OLD.sha256,OLD.bytes,OLD.content_identity)
 THEN RAISE EXCEPTION 'immutable verified upload identity' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $immutable$;
CREATE OR REPLACE FUNCTION community_clips.immutable_intent_snapshot() RETURNS trigger LANGUAGE plpgsql AS $immutable$
BEGIN
 IF (NEW.guild_id,NEW.publication_id,NEW.project_revision,NEW.upload_id,NEW.thumbnail_upload_id,NEW.manifest,NEW.metadata,NEW.requested_visibility,NEW.scheduled_at,NEW.content_identity)
 IS DISTINCT FROM (OLD.guild_id,OLD.publication_id,OLD.project_revision,OLD.upload_id,OLD.thumbnail_upload_id,OLD.manifest,OLD.metadata,OLD.requested_visibility,OLD.scheduled_at,OLD.content_identity)
 THEN RAISE EXCEPTION 'immutable publication intent' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $immutable$;
CREATE OR REPLACE FUNCTION community_clips.publication_use_gate(g text,p uuid) RETURNS boolean LANGUAGE plpgsql AS $gate$
BEGIN
 RETURN community_clips.publication_use_gate_pre_recovery(g,p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=g AND q.publication_id=p AND q.released_at IS NULL)
 AND EXISTS(SELECT 1 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 WHERE x.guild_id=g AND x.publication_id=p AND
 (i.content_identity IS NULL OR (community_clips.frozen_upload_matches(g,x.project_id,i.upload_id,i.content_identity,(i.manifest->>'revision')::bigint)
 AND (i.thumbnail_upload_id IS NULL OR community_clips.frozen_upload_matches(g,x.project_id,i.thumbnail_upload_id,i.content_identity,(i.manifest->>'revision')::bigint)))));
END $gate$;
REVOKE ALL ON community_clips.upload_revision_proofs FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.advance_content_epoch(),community_clips.project_content_identity(text,uuid),community_clips.upload_revision_valid(text,uuid,bigint),community_clips.upload_current(text,uuid,bigint,uuid),community_clips.frozen_upload_matches(text,uuid,uuid,bytea,bigint) FROM PUBLIC;
DO $grants$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT ON community_clips.upload_revision_proofs TO deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.advance_content_epoch(),community_clips.project_content_identity(text,uuid),community_clips.upload_revision_valid(text,uuid,bigint),community_clips.upload_current(text,uuid,bigint,uuid),community_clips.frozen_upload_matches(text,uuid,uuid,bytea,bigint) TO deadlock;
 END IF;
END $grants$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','upload_revision_proofs','content_identity','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','opaque media identity; no raw item or credit data'),
('community_clips','verified_uploads','content_identity','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','immutable verified upload binding'),
('community_clips','publication_intents','content_identity','content_hash','retain_audit','retain_hash_only','dl-community-clips','immutable publication binding');

-- A contradictory authenticated observation cannot be resolved as a success.
CREATE OR REPLACE FUNCTION community_clips.publication_terminal_recovery_gate(g text,p uuid) RETURNS boolean LANGUAGE sql AS $$
 SELECT EXISTS (
 SELECT 1 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 JOIN community_clips.projects pr USING(guild_id,project_id)
 JOIN community_clips.guild_settings s USING(guild_id)
 JOIN community_clips.verified_uploads u ON (u.guild_id,u.upload_id)=(i.guild_id,i.upload_id)
 WHERE x.guild_id=g AND x.publication_id=p AND x.state='uncertain' AND s.enabled
 AND pr.state='blocked' AND pr.revision=coalesce((SELECT max(r.project_revision) FROM community_clips.publication_resume_requests r WHERE r.guild_id=g AND r.publication_id=p AND r.acknowledged_at IS NOT NULL),i.project_revision)+1
 AND x.target_channel_ref=ANY(s.target_channels)
 AND x.manifest_hash=encode(sha256(convert_to(i.manifest::text,'UTF8')),'hex')
 AND u.project_id=x.project_id AND u.kind='final_video' AND ((i.content_identity IS NULL AND u.content_identity IS NULL AND u.project_revision IN (i.project_revision,i.project_revision-1)) OR (i.content_identity IS NOT NULL AND community_clips.frozen_upload_matches(g,x.project_id,u.upload_id,i.content_identity,(i.manifest->>'revision')::bigint)))
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=g AND r.asset_ref=u.asset_ref)
 AND (i.thumbnail_upload_id IS NULL OR EXISTS(SELECT 1 FROM community_clips.verified_uploads t WHERE t.guild_id=g AND t.upload_id=i.thumbnail_upload_id AND t.project_id=x.project_id AND t.kind='thumbnail' AND ((i.content_identity IS NULL AND t.content_identity IS NULL AND t.project_revision IN (i.project_revision,i.project_revision-1)) OR (i.content_identity IS NOT NULL AND community_clips.frozen_upload_matches(g,x.project_id,t.upload_id,i.content_identity,(i.manifest->>'revision')::bigint))) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=g AND r.asset_ref=t.asset_ref)))
 AND (i.scheduled_at IS NULL OR i.scheduled_at<=clock_timestamp())
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=g AND d.publication_id=p AND d.consumer='publisher')
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_takedowns t WHERE t.guild_id=g AND t.publication_id=p AND t.reason_code NOT IN ('recovered_remote_review','late_effect_review'))
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_policy_requests r WHERE r.guild_id=g AND r.publication_id=p AND r.action IN ('erase','compensate'))
 AND NOT EXISTS(SELECT 1 FROM community_clips.rights_incidents r WHERE r.guild_id=g AND r.publication_id=p AND r.reason_code IN ('grant_revoked_in_flight','clip_withdrawn_in_flight','publication_disabled','remote_identity_conflict','review_observation_conflict','result_event_conflict'))
 )
 AND EXISTS(SELECT 1 FROM community_clips.publication_items WHERE guild_id=g AND publication_id=p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items i
 JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.publication_id=p AND
 (c.rights<>'active' OR c.asset<>'ready' OR a.status<>'active' OR a.revision<>i.grant_revision
 OR s.game_id IS DISTINCT FROM '2132205352' OR s.width IS NULL OR s.height IS NULL
 OR least(s.width,s.height)<720 OR greatest(s.width,s.height)<1280 OR s.blob_ref IS NULL OR s.checksum IS NULL
 OR NOT EXISTS(SELECT 1 FROM community_clips.publication_intents pi CROSS JOIN LATERAL jsonb_array_elements(pi.manifest->'items') m
 WHERE pi.guild_id=g AND pi.publication_id=p AND m->>'clip_id'=c.clip_id::text
 AND m->>'asset_ref'=s.blob_ref AND m->>'checksum'=s.checksum)));
$$;

