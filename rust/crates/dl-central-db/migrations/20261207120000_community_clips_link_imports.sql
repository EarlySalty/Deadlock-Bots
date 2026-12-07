ALTER TABLE community_clips.submission_intent_policies ADD COLUMN allow_link boolean NOT NULL DEFAULT false;
ALTER TABLE community_clips.submission_intent_policies ADD CONSTRAINT link_requires_upload CHECK(NOT allow_link OR allow_upload);
CREATE TABLE community_clips.link_imports (
 guild_id text NOT NULL,
 operation_id uuid NOT NULL,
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
 CHECK((state='leased')=(lease_hash IS NOT NULL AND lease_until IS NOT NULL)),
 CHECK((state='failed')=(failure_code IS NOT NULL))
);
CREATE INDEX link_imports_due ON community_clips.link_imports(guild_id,next_attempt_at) WHERE state IN ('pending','leased');
REVOKE ALL ON community_clips.link_imports FROM PUBLIC;
DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
 GRANT SELECT,INSERT,UPDATE,DELETE ON community_clips.link_imports TO deadlock;
END IF; END $$;
