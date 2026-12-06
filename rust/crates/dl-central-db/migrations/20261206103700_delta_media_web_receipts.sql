-- Additive I2 ledger. Privacy owns intent authorization and atomic Grant/Clip
-- creation. E records only locally scanned/probed media, never browser claims.
CREATE TABLE community_clips.web_media_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL, intent_revision bigint NOT NULL CHECK(intent_revision>0),
 actor_key_version integer NOT NULL CHECK(actor_key_version>0),
 actor_binding text NOT NULL CHECK(actor_binding~'^[0-9a-f]{64}$'),
 rights_binding text NOT NULL CHECK(rights_binding~'^[0-9a-f]{64}$'),
 provenance text NOT NULL CHECK(provenance~'^[0-9a-f]{64}$'),
 provider text NOT NULL CHECK(provider IN ('upload','twitch','youtube','medal')),
 scan_policy text NOT NULL CHECK(scan_policy='reputation_required' OR (scan_policy='verified_direct' AND provider IN ('twitch','youtube'))),
 source_id text NOT NULL CHECK(length(source_id) BETWEEN 1 AND 256),
 asset_ref uuid NOT NULL, digest text NOT NULL CHECK(digest~'^[0-9a-f]{64}$'),
 bytes bigint NOT NULL CHECK(bytes>0), duration_ms bigint NOT NULL CHECK(duration_ms>0),
 width integer NOT NULL CHECK(width>0), height integer NOT NULL CHECK(height>0),
 CHECK(least(width,height)>=720 AND greatest(width,height)>=1280),
 source_created_at text CHECK(length(source_created_at) BETWEEN 20 AND 40),
 CHECK((provider='upload')=(source_created_at IS NULL)),
 expires_epoch bigint NOT NULL CHECK(expires_epoch>0),
 verified_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 reviewed_at timestamptz, reviewer_key_version integer CHECK(reviewer_key_version>0),
 reviewer_binding text CHECK(reviewer_binding~'^[0-9a-f]{64}$'),
 consumed_at timestamptz, consumed_clip uuid, consumed_grant uuid,
 PRIMARY KEY(guild_id,operation_id), UNIQUE(guild_id,asset_ref),
 UNIQUE(guild_id,consumed_clip), UNIQUE(guild_id,consumed_grant),
 CHECK((reviewed_at IS NULL AND reviewer_key_version IS NULL AND reviewer_binding IS NULL)
 OR (reviewed_at IS NOT NULL AND reviewer_key_version IS NOT NULL AND reviewer_binding IS NOT NULL)),
 CHECK((consumed_at IS NULL AND consumed_clip IS NULL AND consumed_grant IS NULL)
 OR (consumed_at IS NOT NULL AND consumed_clip IS NOT NULL AND consumed_grant IS NOT NULL AND reviewed_at IS NOT NULL)),
 CHECK(provider<>'upload' OR source_id=asset_ref::text)
);
-- Reject updates to the verified identity and changes to an already
-- consumed tuple. Review is performed by the authorized review port.
CREATE FUNCTION community_clips.delta_media_immutable_receipt() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.guild_id,NEW.operation_id,NEW.intent_revision,NEW.actor_key_version,NEW.actor_binding,NEW.rights_binding,NEW.provenance,
 NEW.provider,NEW.source_id,NEW.asset_ref,NEW.digest,NEW.bytes,NEW.duration_ms,NEW.width,NEW.height,NEW.source_created_at,NEW.expires_epoch,NEW.verified_at,NEW.scan_policy)
 IS DISTINCT FROM (OLD.guild_id,OLD.operation_id,OLD.intent_revision,OLD.actor_key_version,OLD.actor_binding,OLD.rights_binding,OLD.provenance,
 OLD.provider,OLD.source_id,OLD.asset_ref,OLD.digest,OLD.bytes,OLD.duration_ms,OLD.width,OLD.height,OLD.source_created_at,OLD.expires_epoch,OLD.verified_at,OLD.scan_policy)
 OR (OLD.reviewed_at IS NOT NULL AND (NEW.reviewed_at,NEW.reviewer_key_version,NEW.reviewer_binding) IS DISTINCT FROM (OLD.reviewed_at,OLD.reviewer_key_version,OLD.reviewer_binding))
 OR (OLD.consumed_at IS NOT NULL AND (NEW.consumed_at,NEW.consumed_clip,NEW.consumed_grant) IS DISTINCT FROM (OLD.consumed_at,OLD.consumed_clip,OLD.consumed_grant))
 THEN RAISE EXCEPTION 'immutable media receipt' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER delta_media_immutable_receipt BEFORE UPDATE ON community_clips.web_media_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.delta_media_immutable_receipt();
-- Preserve historical Discord receipt consumption. New Web receipts are
-- consumed by the explicit Privacy transaction before inserting the clip.
-- Do not derive actor/creator identity from raw fields in new receipts.
CREATE OR REPLACE FUNCTION community_clips.media_consume_submission() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE r community_clips.media_submission_receipts%ROWTYPE;
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.web_media_receipts w
 JOIN community_clips.submission_intents i USING(guild_id,operation_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 JOIN community_clips.effective_grants g ON (g.guild_id,g.grant_id)=(w.guild_id,w.consumed_grant)
 WHERE w.guild_id=NEW.guild_id AND w.consumed_clip=NEW.clip_id AND w.consumed_grant=NEW.grant_id
 AND w.provider=NEW.provider AND w.source_id=NEW.source_id AND w.reviewed_at IS NOT NULL
 AND w.consumed_at IS NOT NULL AND w.expires_epoch>floor(extract(epoch from clock_timestamp()))::bigint
 AND i.consumed_clip=NEW.clip_id AND i.consumed_grant=NEW.grant_id AND i.consumed_at IS NOT NULL
 AND i.cancelled_at IS NULL AND i.actor_binding=w.actor_binding AND i.rights_binding=w.rights_binding
 AND i.revision=w.intent_revision AND i.actor_key_version=w.actor_key_version AND i.expires_epoch=w.expires_epoch
 AND NEW.submission->>'operation_id'=w.operation_id::text AND NEW.asset='ready' AND NEW.rights='active'
 AND s.blob_ref=w.asset_ref::text AND s.checksum=w.digest AND s.duration_ms=w.duration_ms
 AND s.width=w.width AND s.height=w.height AND s.game_id='2132205352'
 AND (w.provider='upload' OR s.created_at=(w.source_created_at::timestamptz))
 AND i.creator_id IS NULL AND i.actor_id IS NULL AND g.status='active'
 AND g.scope_source_id=w.source_id
 AND (w.provider='twitch' AND g.creator_id='twitch:'||s.broadcaster_id OR w.provider='upload' AND g.creator_id LIKE 'discord:%')
 AND community_clips.grant_attestation_ok(w.guild_id,w.consumed_grant)
 AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=w.guild_id AND t.asset_ref=w.asset_ref::text)
 ) THEN RETURN NEW; END IF;
 IF NEW.provider<>'upload' THEN
   -- Auto-capture has its own authoritative Grant path; manual website
   -- provider links may not bypass receipt consumption.
   IF NEW.provider IN ('twitch','youtube','medal') AND EXISTS(
      SELECT 1 FROM community_clips.grant_events e WHERE e.guild_id=NEW.guild_id AND e.grant_id=NEW.grant_id
      AND e.kind='grant' AND e.idempotency_key LIKE 'submission:%')
   THEN RAISE EXCEPTION 'unverified web media receipt' USING ERRCODE='23514'; END IF;
   RETURN NEW;
 END IF;
 SELECT * INTO r FROM community_clips.media_submission_receipts
 WHERE guild_id=NEW.guild_id AND asset_ref::text=NEW.source_id FOR UPDATE;
 IF NOT FOUND OR r.review_at IS NULL OR r.consumed OR r.actor_hash IS DISTINCT FROM community_clips.subject_hash(NEW.submission->>'actor_id')
 OR NOT EXISTS(SELECT 1 FROM community_clips.grant_events e WHERE e.guild_id=NEW.guild_id AND e.grant_id=NEW.grant_id
 AND e.idempotency_key='submission:'||r.operation_key AND e.kind='grant')
 OR EXISTS(SELECT 1 FROM community_clips.erased_subjects s WHERE s.subject_hash=r.actor_hash)
 OR EXISTS(SELECT 1 FROM community_clips.media_retired t WHERE t.guild_id=NEW.guild_id AND t.asset_ref=NEW.source_id)
 THEN RAISE EXCEPTION 'unverified media receipt' USING ERRCODE='23514'; END IF;
 UPDATE community_clips.media_submission_receipts SET consumed=true WHERE guild_id=r.guild_id AND operation_id=r.operation_id;
 RETURN NEW;
END $$;
REVOKE ALL ON community_clips.web_media_receipts FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.delta_media_immutable_receipt() FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT,INSERT,UPDATE(reviewed_at,reviewer_key_version,reviewer_binding,consumed_at,consumed_clip,consumed_grant) ON community_clips.web_media_receipts TO deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.delta_media_immutable_receipt() TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','web_media_receipts','actor_binding','pseudonym','expire_with_domain','retain_hash_only','dl-community-clips','versioned Privacy operation binding'),
('community_clips','web_media_receipts','reviewer_binding','pseudonym','retain_audit','retain_hash_only','dl-community-clips','versioned Privacy positive review evidence'),
('community_clips','web_media_receipts','rights_binding','content_hash','retain_audit','retain_hash_only','dl-community-clips','opaque current rights binding'),
('community_clips','web_media_receipts','provenance','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','opaque source and creator binding'),
('community_clips','web_media_receipts','digest','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','verified media digest'),
('community_clips','web_media_receipts','source_id','domain_id','expire_with_domain','manual_review','dl-community-clips','canonical source identifier; Privacy retention and erasure integration required');