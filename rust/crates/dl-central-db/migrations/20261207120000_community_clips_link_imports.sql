ALTER TABLE community_clips.web_media_receipts DROP CONSTRAINT web_media_receipts_source_id_shape;
ALTER TABLE community_clips.web_media_receipts ADD CONSTRAINT web_media_receipts_source_id_shape CHECK (length(source_id) BETWEEN 1 AND 256 AND source_id ~ '^[[:graph:]]+$');
ALTER TABLE community_clips.submission_intent_policies ADD COLUMN allow_link boolean NOT NULL DEFAULT false;
ALTER TABLE community_clips.submission_intent_policies ADD CONSTRAINT link_requires_upload CHECK(NOT allow_link OR allow_upload);
CREATE TABLE community_clips.link_imports (
 guild_id text NOT NULL,
 operation_id uuid NOT NULL,
 provider text NOT NULL CHECK(provider IN ('twitch','youtube','medal')),
 source_id text CHECK(length(source_id) BETWEEN 1 AND 256),
 canonical_uri text CHECK(canonical_uri ~ '^https://[a-z.]+/' AND length(canonical_uri)<=512),
 state text NOT NULL DEFAULT 'pending' CHECK(state IN ('pending','leased','delivered','failed')),
 attempts integer NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 100),
 lease_hash text CHECK(lease_hash~'^[0-9a-f]{64}$'),
 lease_until timestamptz,
 next_attempt_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 failure_code text CHECK(failure_code IN ('unavailable','too_large','too_long','unsupported','media_rejected','download_failed','expired')),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 updated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,operation_id),
 FOREIGN KEY(guild_id,operation_id) REFERENCES community_clips.submission_intents(guild_id,operation_id),
 CHECK((source_id IS NULL)=(canonical_uri IS NULL)),
 CHECK(source_id IS NOT NULL OR state IN ('delivered','failed')),
 CHECK((state='leased')=(lease_hash IS NOT NULL AND lease_until IS NOT NULL)),
 CHECK((state='failed')=(failure_code IS NOT NULL))
);
CREATE INDEX link_imports_due ON community_clips.link_imports(guild_id,next_attempt_at) WHERE state IN ('pending','leased');
CREATE UNIQUE INDEX link_imports_live_source ON community_clips.link_imports(guild_id,provider,source_id) WHERE state<>'failed';
CREATE FUNCTION community_clips.scrub_cancelled_link_import() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $scrub$
BEGIN
 UPDATE community_clips.link_imports SET source_id=NULL,canonical_uri=NULL,state='failed',
  failure_code=COALESCE(failure_code,'expired'),lease_hash=NULL,lease_until=NULL,updated_at=clock_timestamp()
 WHERE guild_id=NEW.guild_id AND operation_id=NEW.operation_id;
 RETURN NULL;
END $scrub$;
CREATE TRIGGER scrub_cancelled_link_import AFTER UPDATE OF cancelled_at ON community_clips.submission_intents
 FOR EACH ROW WHEN (NEW.cancelled_at IS NOT NULL AND OLD.cancelled_at IS NULL)
 EXECUTE FUNCTION community_clips.scrub_cancelled_link_import();
CREATE FUNCTION community_clips.scrub_erased_link_imports() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $erase$
BEGIN
 UPDATE community_clips.link_imports l SET source_id=NULL,canonical_uri=NULL,lease_hash=NULL,lease_until=NULL,
  state=CASE WHEN l.state='delivered' THEN 'delivered' ELSE 'failed' END,
  failure_code=CASE WHEN l.state IN ('delivered','failed') THEN l.failure_code ELSE 'expired' END,
  updated_at=clock_timestamp()
 FROM community_clips.submission_intents i
 JOIN community_clips.effective_grants g ON (g.guild_id,g.grant_id)=(i.guild_id,i.consumed_grant)
 WHERE (i.guild_id,i.operation_id)=(l.guild_id,l.operation_id) AND l.source_id IS NOT NULL
 AND community_clips.subject_hash(g.creator_id)=NEW.subject_hash;
 RETURN NULL;
END $erase$;
CREATE TRIGGER scrub_erased_link_imports AFTER INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.scrub_erased_link_imports();
REVOKE ALL ON community_clips.link_imports FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.scrub_cancelled_link_import(),community_clips.scrub_erased_link_imports() FROM PUBLIC;
DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
 GRANT SELECT,INSERT,UPDATE ON community_clips.link_imports TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community_clips','link_imports','source_id','domain_id','expire_with_domain','redact_on_user_delete','dl-community-clips','Submitted clip identity; scrubbed when the intent is cancelled, expired or the creator is erased'),
 ('community_clips','link_imports','canonical_uri','free_text','expire_with_domain','redact_on_user_delete','dl-community-clips','Submitted clip link; scrubbed when the intent is cancelled, expired or the creator is erased');
