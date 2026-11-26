-- Proposed additive A migration (coordinate version 20261125135500 with A).
-- Intent refers to stable verified-upload rows; do not mutate their identities.
CREATE FUNCTION community_clips.immutable_verified_upload_identity() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
 IF (NEW.guild_id,NEW.upload_id,NEW.project_id,NEW.project_revision,NEW.kind,NEW.asset_ref,NEW.sha256,NEW.bytes)
 IS DISTINCT FROM
 (OLD.guild_id,OLD.upload_id,OLD.project_id,OLD.project_revision,OLD.kind,OLD.asset_ref,OLD.sha256,OLD.bytes)
 THEN RAISE EXCEPTION 'immutable verified upload identity' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER immutable_verified_upload_identity BEFORE UPDATE ON community_clips.verified_uploads
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable_verified_upload_identity();
