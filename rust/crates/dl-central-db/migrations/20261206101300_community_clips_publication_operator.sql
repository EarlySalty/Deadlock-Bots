-- Operator requests are durable, generation-bound, and separate from effect leases.
CREATE TABLE community_clips.publication_reviews (
 guild_id text NOT NULL, publication_id uuid NOT NULL, review_id uuid NOT NULL,
 generation bigint NOT NULL CHECK(generation>=0),
 video_id text NOT NULL CHECK(video_id ~ '^[A-Za-z0-9_-]{11}$'),
 requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 observed_at timestamptz,
 visibility text CHECK(visibility IN ('private','unlisted','public')),
 processing text CHECK(processing IN ('processing','succeeded','failed','unknown')),
 PRIMARY KEY(guild_id,review_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 CHECK((observed_at IS NULL AND visibility IS NULL AND processing IS NULL)
    OR (observed_at IS NOT NULL AND processing IS NOT NULL))
);
CREATE UNIQUE INDEX publication_review_pending ON community_clips.publication_reviews(guild_id,publication_id,generation) WHERE observed_at IS NULL;
CREATE TABLE community_clips.publication_policy_requests (
 guild_id text NOT NULL, publication_id uuid NOT NULL, generation bigint NOT NULL,
 action text NOT NULL CHECK(action IN ('erase','compensate','escalate')),
 requested_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,publication_id,generation,action),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
-- An open incident of the same reason is one work item, even if multiple
-- triggers detect it. Keep resolved historical rows and distinct reasons.
CREATE FUNCTION community_clips.deduplicate_publication_incident() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id FOR UPDATE;
 IF EXISTS(SELECT 1 FROM community_clips.rights_incidents WHERE guild_id=NEW.guild_id AND publication_id=NEW.publication_id AND reason_code=NEW.reason_code AND resolved_at IS NULL) THEN RETURN NULL; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER deduplicate_publication_incident BEFORE INSERT ON community_clips.rights_incidents FOR EACH ROW EXECUTE FUNCTION community_clips.deduplicate_publication_incident();
-- Final private/unlisted publications are historical successes, not active
-- staging. Rights-loss still creates a takedown task via the clip trigger.
-- Never let a cancelled/no-effect project remain permanently publishing.
CREATE FUNCTION community_clips.publication_project_terminal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.state IN ('cancelled','uncertain','failed') AND NEW.state IS DISTINCT FROM OLD.state THEN
  UPDATE community_clips.projects SET state='blocked',revision=revision+1
    WHERE guild_id=NEW.guild_id AND project_id=NEW.project_id AND state='publishing'
    AND (NEW.state='cancelled' OR NEW.state='uncertain' OR NEW.video_id IS NOT NULL OR EXISTS(
      SELECT 1 FROM community_clips.publication_lease_history h WHERE h.guild_id=NEW.guild_id AND h.publication_id=NEW.publication_id AND h.effect_started));
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER publication_project_terminal AFTER UPDATE OF state ON community_clips.publications FOR EACH ROW EXECUTE FUNCTION community_clips.publication_project_terminal();
REVOKE ALL ON community_clips.publication_reviews,community_clips.publication_policy_requests FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.deduplicate_publication_incident(),community_clips.publication_project_terminal() FROM PUBLIC;
DO $$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT,INSERT,UPDATE ON community_clips.publication_reviews TO deadlock;
  GRANT SELECT,INSERT ON community_clips.publication_policy_requests TO deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.deduplicate_publication_incident(),community_clips.publication_project_terminal() TO deadlock;
 END IF;
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
 VALUES('community_clips','publication_reviews','video_id','domain_id','retain_audit','manual_review','dl-community-clips','read-only provider observation pending legal retention policy');
