-- No arbitrary redirect URI: bind an enumerated local destination to the one-time OAuth nonce.
ALTER TABLE community_clips.admin_oauth ADD COLUMN return_key text NOT NULL DEFAULT 'self'
 CHECK(return_key IN ('self','studio','submit','vote','privacy'));
