-- No arbitrary redirect URI: bind an enumerated local destination to the one-time OAuth nonce.
ALTER TABLE community_clips.admin_oauth ADD COLUMN return_key text NOT NULL DEFAULT 'self'
 CHECK(return_key IN ('self','studio','submit','vote','privacy'));

-- Restricted prospective-upload session. Ordinary sessions retain NULL;
-- no old session is upgraded after erasure. Runtime scopes every route.
ALTER TABLE community_clips.admin_sessions ADD COLUMN reimport_generation uuid
 CHECK(reimport_generation IS NULL OR reimport_generation<>'00000000-0000-0000-0000-000000000000');
