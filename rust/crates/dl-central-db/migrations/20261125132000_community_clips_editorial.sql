-- Additive editorial command receipts and immutable manifest snapshots.
ALTER TABLE community_clips.guild_settings ADD COLUMN community_name text;
ALTER TABLE community_clips.guild_settings ADD COLUMN community_pitch text;
ALTER TABLE community_clips.guild_settings ADD COLUMN invite_url text;
ALTER TABLE community_clips.guild_settings ADD COLUMN standard_hashtags text[] NOT NULL DEFAULT '{}';
CREATE TABLE community_clips.editorial_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 actor_id text NOT NULL, idempotency_key text NOT NULL, fingerprint bytea NOT NULL,
 result jsonb NOT NULL, PRIMARY KEY(guild_id,actor_id,idempotency_key)
);
ALTER TABLE community_clips.exports ADD COLUMN manifest jsonb;
ALTER TABLE community_clips.exports ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
-- E attests the completed and checked upload under the same tenant/project/revision.
-- No client endpoint may directly write verified_uploads.
CREATE TABLE community_clips.verified_uploads (
 guild_id text NOT NULL, upload_id uuid NOT NULL, project_id uuid NOT NULL,
 project_revision bigint NOT NULL, kind text NOT NULL CHECK(kind IN ('final_video','thumbnail')),
 asset_ref text NOT NULL, sha256 text NOT NULL CHECK(sha256~'^[0-9a-f]{64}$'),
 bytes bigint NOT NULL CHECK(bytes>0), verified_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(guild_id,upload_id), FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects
);
CREATE TABLE community_clips.publication_intents (
 guild_id text NOT NULL, publication_id uuid NOT NULL, project_revision bigint NOT NULL,
 upload_id uuid NOT NULL, thumbnail_upload_id uuid, manifest jsonb NOT NULL,
 metadata jsonb NOT NULL, requested_visibility text NOT NULL CHECK(requested_visibility IN ('private','unlisted','public')),
 scheduled_at timestamptz, lease_until timestamptz, lease_token_hash bytea,
 phase text CHECK(phase IN ('upload','poll','publish','reconcile')),
 PRIMARY KEY(guild_id,publication_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 FOREIGN KEY(guild_id,upload_id) REFERENCES community_clips.verified_uploads,
 FOREIGN KEY(guild_id,thumbnail_upload_id) REFERENCES community_clips.verified_uploads
);
CREATE TABLE community_clips.publish_result_receipts (
 guild_id text NOT NULL, event_id uuid NOT NULL, payload_hash bytea NOT NULL,
 received_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(guild_id,event_id),
 FOREIGN KEY(guild_id) REFERENCES community_clips.guild_settings
);
CREATE TABLE community_clips.vote_results (
 guild_id text NOT NULL, publication_id uuid NOT NULL, revision bigint NOT NULL DEFAULT 1,
 places jsonb NOT NULL, note text, PRIMARY KEY(guild_id,publication_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
-- The caller holds the guild lock and authorizes the current actor. Returns
-- an exact snapshot of included items, license evidence and probed assets.
CREATE FUNCTION community_clips.project_manifest(g text,p uuid,rev bigint) RETURNS jsonb
LANGUAGE plpgsql AS $$
DECLARE manifest jsonb;
BEGIN
 IF NOT community_clips.project_use_gate(g,p,rev) THEN RETURN NULL; END IF;
 SELECT jsonb_build_object('guild_id',g,'project_id',p,'revision',rev,'items',jsonb_agg(
 jsonb_build_object('item_id',i.item_id,'clip_id',c.clip_id,'position',i.position,'note',i.note,
 'grant_id',a.grant_id,'grant_revision',a.revision,'license_version',a.license_version,
 'credit',c.credit_snapshot,'asset_ref',s.blob_ref,'checksum',s.checksum)
 ORDER BY i.position)) INTO manifest
 FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.project_id=p AND i.included;
 -- E must have attested the native file, not just metadata dimensions.
 IF EXISTS(SELECT 1 FROM jsonb_array_elements(manifest->'items') it
 WHERE it->>'asset_ref' IS NULL OR it->>'checksum' IS NULL OR it->>'checksum' !~ '^[0-9a-f]{64}$')
 THEN RETURN NULL; END IF;
 RETURN manifest;
END $$;
-- Publication checks immutable items, not an editor's current project item list.
-- A revision change blocks an unpublished intent; no reusing stale video bytes.
CREATE FUNCTION community_clips.publication_use_gate(g text,p uuid) RETURNS boolean
LANGUAGE plpgsql AS $$
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 RETURN EXISTS (SELECT 1 FROM community_clips.publications x JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 JOIN community_clips.projects pr USING(guild_id,project_id) JOIN community_clips.guild_settings s USING(guild_id)
 WHERE x.guild_id=g AND x.publication_id=p AND x.state IN ('queued','uploading','processing','private','ready_to_publish')
 AND x.target_channel_ref=ANY(s.target_channels) AND pr.revision=i.project_revision AND pr.state='publishing'
 AND x.manifest_hash=encode(sha256(convert_to(i.manifest::text,'UTF8')),'hex'))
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
END $$;
-- Immutable snapshot columns are never updated during worker lease changes.
CREATE FUNCTION community_clips.immutable_intent_snapshot() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.guild_id,NEW.publication_id,NEW.project_revision,NEW.upload_id,NEW.thumbnail_upload_id,
 NEW.manifest,NEW.metadata,NEW.requested_visibility,NEW.scheduled_at)
 IS DISTINCT FROM (OLD.guild_id,OLD.publication_id,OLD.project_revision,OLD.upload_id,OLD.thumbnail_upload_id,
 OLD.manifest,OLD.metadata,OLD.requested_visibility,OLD.scheduled_at)
 THEN RAISE EXCEPTION 'immutable publication intent' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER immutable_intent BEFORE UPDATE ON community_clips.publication_intents
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable_intent_snapshot();
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','editorial_receipts','actor_id','user_id','expire_with_domain','manual_review','dl-community-clips','command idempotency actor'),
 ('community_clips','editorial_receipts','result','json_payload','expire_with_domain','manual_review','dl-community-clips','immutable response snapshot until expiry/erasure'),
 ('community_clips','exports','manifest','json_payload','expire_with_domain','manual_review','dl-community-clips','ordered rights and credit snapshot'),
 ('community_clips','publication_intents','manifest','json_payload','retain_audit','manual_review','dl-community-clips','publication rights evidence'),
 ('community_clips','publication_intents','metadata','json_payload','retain_audit','manual_review','dl-community-clips','publication metadata'),
 ('community_clips','publication_intents','lease_token_hash','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','lease fence hash'),
 ('community_clips','vote_results','note','free_text','expire_with_domain','manual_review','dl-community-clips','editorial vote note');
