CREATE TABLE community_clips.youtube_oauth_states (
 state_hash bytea PRIMARY KEY CHECK(length(state_hash)=32),
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 session_binding bytea NOT NULL CHECK(length(session_binding)=32),
 discord_id text NOT NULL CHECK(discord_id ~ '^[1-9][0-9]{0,19}$'),
 key_version integer NOT NULL CHECK(key_version>0),
 verifier_enc bytea NOT NULL CHECK(length(verifier_enc) BETWEEN 29 AND 512),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 expires_at timestamptz NOT NULL,
 CHECK(expires_at>created_at)
);
CREATE INDEX youtube_oauth_states_expiry ON community_clips.youtube_oauth_states(expires_at);
CREATE TABLE community_clips.youtube_connections (
 connection_id uuid PRIMARY KEY,
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 channel_id text NOT NULL CHECK(channel_id ~ '^UC[A-Za-z0-9_-]{22}$'),
 channel_title text NOT NULL CHECK(length(channel_title) BETWEEN 1 AND 200),
 key_version integer NOT NULL CHECK(key_version>0),
 access_token_enc bytea CHECK(length(access_token_enc) BETWEEN 29 AND 8192),
 refresh_token_enc bytea CHECK(length(refresh_token_enc) BETWEEN 29 AND 8192),
 expires_at timestamptz,
 scopes text[] NOT NULL CHECK(cardinality(scopes)>0),
 connected_by text CHECK(connected_by ~ '^[1-9][0-9]{0,19}$'),
 connected_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 disconnected_at timestamptz,
 disconnected_by text CHECK(disconnected_by ~ '^[1-9][0-9]{0,19}$'),
 disconnect_reason text CHECK(disconnect_reason IN ('owner','replaced','revoked')),
 CHECK((disconnected_at IS NULL)=(disconnect_reason IS NULL)),
 CHECK(disconnected_at IS NOT NULL OR (access_token_enc IS NOT NULL AND refresh_token_enc IS NOT NULL AND expires_at IS NOT NULL)),
 CHECK(disconnected_at IS NULL OR (access_token_enc IS NULL AND refresh_token_enc IS NULL AND expires_at IS NULL)),
 CHECK(disconnected_by IS NULL OR disconnected_at IS NOT NULL)
);
CREATE UNIQUE INDEX youtube_connections_active ON community_clips.youtube_connections(guild_id) WHERE disconnected_at IS NULL;
CREATE FUNCTION community_clips.scrub_erased_youtube_actors() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $erase$
BEGIN
 UPDATE community_clips.youtube_connections SET connected_by=NULL
 WHERE connected_by IS NOT NULL AND community_clips.subject_hash('discord:'||connected_by)=NEW.subject_hash;
 UPDATE community_clips.youtube_connections SET disconnected_by=NULL
 WHERE disconnected_by IS NOT NULL AND community_clips.subject_hash('discord:'||disconnected_by)=NEW.subject_hash;
 DELETE FROM community_clips.youtube_oauth_states
 WHERE community_clips.subject_hash('discord:'||discord_id)=NEW.subject_hash;
 RETURN NULL;
END $erase$;
CREATE TRIGGER scrub_erased_youtube_actors AFTER INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.scrub_erased_youtube_actors();
REVOKE ALL ON community_clips.youtube_oauth_states,community_clips.youtube_connections FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.scrub_erased_youtube_actors() FROM PUBLIC;
DO $$ BEGIN IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
 GRANT SELECT,INSERT,DELETE ON community_clips.youtube_oauth_states TO deadlock;
 GRANT SELECT,INSERT,UPDATE ON community_clips.youtube_connections TO deadlock;
END IF; END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community_clips','youtube_oauth_states','discord_id','user_id','expire_with_domain','delete_row_on_user_delete','dl-community-clips','Actor who started a YouTube connect; state rows expire after ten minutes'),
 ('community_clips','youtube_connections','connected_by','user_id','retain_audit','redact_on_user_delete','dl-community-clips','Actor who connected the guild YouTube channel'),
 ('community_clips','youtube_connections','disconnected_by','user_id','retain_audit','redact_on_user_delete','dl-community-clips','Actor who disconnected the guild YouTube channel'),
 ('community_clips','youtube_connections','channel_title','display_name','retain_operational','retain_non_personal','dl-community-clips','Public title of the guild owned YouTube channel used as publish target');
