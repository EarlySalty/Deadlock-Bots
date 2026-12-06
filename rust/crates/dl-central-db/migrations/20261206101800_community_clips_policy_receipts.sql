-- Requesting a policy action is distinct from approving it. No application role
-- may approve. No production F adapter can execute destructive policy work.
ALTER TABLE community_clips.publication_policy_requests ADD COLUMN request_id uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE community_clips.publication_policy_requests ADD UNIQUE(guild_id,request_id);
ALTER TABLE community_clips.publication_policy_requests ADD COLUMN source_generation bigint CHECK(source_generation>0);
ALTER TABLE community_clips.publication_policy_requests ADD COLUMN video_id text CHECK(video_id ~ '^[A-Za-z0-9_-]{11}$');
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES('community_clips','publication_policy_requests','video_id','domain_id','retain_audit','manual_review','dl-community-clips','policy request immutable remote evidence');
CREATE TABLE community_clips.publication_policy_approvals (
 guild_id text NOT NULL, request_id uuid NOT NULL,
 approved_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 cutoff timestamptz NOT NULL,
 PRIMARY KEY(guild_id,request_id),
 FOREIGN KEY(guild_id,request_id) REFERENCES community_clips.publication_policy_requests(guild_id,request_id)
);
CREATE TABLE community_clips.publication_policy_receipts (
 guild_id text NOT NULL, request_id uuid NOT NULL,
 result text NOT NULL CHECK(result IN ('erased','compensated','unknown')),
 acknowledged_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,request_id),
 FOREIGN KEY(guild_id,request_id) REFERENCES community_clips.publication_policy_approvals
);
REVOKE ALL ON community_clips.publication_policy_approvals,community_clips.publication_policy_receipts FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT ON community_clips.publication_policy_approvals TO deadlock;
 GRANT UPDATE(action) ON community_clips.publication_policy_requests TO deadlock;
 GRANT SELECT,INSERT ON community_clips.publication_policy_receipts TO deadlock;
END IF; END $$;
