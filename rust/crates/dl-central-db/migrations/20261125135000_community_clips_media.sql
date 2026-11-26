-- E additive, default-off through A settings. Apply after A and C migrations.
CREATE TABLE community_clips.media_import_leases (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 clip_id uuid NOT NULL, revision bigint NOT NULL, generation bigint NOT NULL DEFAULT 1,
 token_hash bytea NOT NULL, expires_at timestamptz NOT NULL,
 PRIMARY KEY(guild_id,clip_id), FOREIGN KEY(guild_id,clip_id) REFERENCES community_clips.guild_clips
);
CREATE TABLE community_clips.media_submission_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL, operation_key text NOT NULL, actor_hash bytea NOT NULL,
 channel_id text NOT NULL, attachment_id text NOT NULL, expected_bytes bigint NOT NULL CHECK(expected_bytes>0),
 expires_at timestamptz NOT NULL, asset_ref uuid, checksum text, duration_ms bigint,
 review_at timestamptz, reviewer_hash bytea, consumed boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,operation_id), UNIQUE(guild_id,asset_ref), UNIQUE(guild_id,operation_key)
);
CREATE TABLE community_clips.media_retired (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, asset_ref text NOT NULL,
 retired_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY(guild_id,asset_ref)
);
-- Capture only A's confirmed public event, in its own ledger transaction.
-- Retention remains durable even after the generic outbox is compacted.
CREATE TABLE community_clips.media_public_refs (
 guild_id text NOT NULL, publication_id uuid NOT NULL, asset_ref text NOT NULL,
 confirmed_at timestamptz NOT NULL,
 PRIMARY KEY(guild_id,publication_id,asset_ref)
);
CREATE FUNCTION community_clips.media_capture_public() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.event_type<>'publication.public' THEN RETURN NEW; END IF;
 INSERT INTO community_clips.media_public_refs(guild_id,publication_id,asset_ref,confirmed_at)
 SELECT p.guild_id,p.publication_id,a.asset_ref,NEW.occurred_at
 FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 CROSS JOIN LATERAL (
   SELECT m->>'asset_ref' AS asset_ref FROM jsonb_array_elements(i.manifest->'items') m
   UNION SELECT u.asset_ref FROM community_clips.verified_uploads u
    WHERE u.guild_id=i.guild_id AND (u.upload_id=i.upload_id OR u.upload_id=i.thumbnail_upload_id)
 ) a
 WHERE p.guild_id=NEW.guild_id AND p.publication_id::text=NEW.payload->>'publication_id'
 AND p.state='public' AND p.privacy='public' AND p.video_id IS NOT NULL AND p.public_url IS NOT NULL
 AND a.asset_ref IS NOT NULL
 ON CONFLICT DO NOTHING;
 RETURN NEW;
END $$;
CREATE TRIGGER media_capture_public AFTER INSERT ON community_clips.outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.media_capture_public();
-- Existing confirmed publications, if E is installed after A.
INSERT INTO community_clips.media_public_refs(guild_id,publication_id,asset_ref,confirmed_at)
SELECT p.guild_id,p.publication_id,a.asset_ref,max(o.occurred_at)
FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
JOIN community_clips.outbox o ON o.guild_id=p.guild_id AND o.payload->>'publication_id'=p.publication_id::text
CROSS JOIN LATERAL (
 SELECT m->>'asset_ref' AS asset_ref FROM jsonb_array_elements(i.manifest->'items') m
 UNION SELECT u.asset_ref FROM community_clips.verified_uploads u WHERE u.guild_id=i.guild_id AND (u.upload_id=i.upload_id OR u.upload_id=i.thumbnail_upload_id)
) a
WHERE o.event_type='publication.public' AND p.state='public' AND p.privacy='public' AND p.video_id IS NOT NULL AND p.public_url IS NOT NULL AND a.asset_ref IS NOT NULL
GROUP BY p.guild_id,p.publication_id,a.asset_ref ON CONFLICT DO NOTHING;
-- Immutable asset references in a retired state may never become ready again via stale attestation.
CREATE FUNCTION community_clips.media_no_reimport() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=NEW.guild_id AND r.asset_ref=NEW.blob_ref)
 THEN RAISE EXCEPTION 'retired asset' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER media_no_reimport BEFORE INSERT OR UPDATE OF blob_ref ON community_clips.sources
 FOR EACH ROW EXECUTE FUNCTION community_clips.media_no_reimport();
CREATE FUNCTION community_clips.media_no_retired_upload() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.media_retired r WHERE r.guild_id=NEW.guild_id AND r.asset_ref=NEW.asset_ref)
 THEN RAISE EXCEPTION 'retired asset' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER media_no_retired_upload BEFORE INSERT OR UPDATE OF asset_ref ON community_clips.verified_uploads
 FOR EACH ROW EXECUTE FUNCTION community_clips.media_no_retired_upload();
-- C receipt consumption in same transaction as A's grant + source + clip.
-- Existing C channel gate and A's explicit consent remain mandatory.
CREATE FUNCTION community_clips.media_consume_submission() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE r community_clips.media_submission_receipts%ROWTYPE;
BEGIN
 IF NEW.provider<>'upload' THEN RETURN NEW; END IF;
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
CREATE TRIGGER media_consume_submission BEFORE INSERT ON community_clips.guild_clips
 FOR EACH ROW EXECUTE FUNCTION community_clips.media_consume_submission();
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','media_submission_receipts','actor_hash','pseudonym','expire_with_domain','retain_hash_only','dl-community-clips','operation binding'),
('community_clips','media_submission_receipts','reviewer_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','positive provenance review'),
('community_clips','media_submission_receipts','operation_key','content_hash','expire_with_domain','manual_review','dl-community-clips','operation idempotency'),
('community_clips','media_submission_receipts','attachment_id','user_id','expire_with_domain','manual_review','dl-community-clips','Discord resolved attachment'),
('community_clips','media_import_leases','token_hash','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','media lease fence');
