SET LOCAL lock_timeout TO '5s';

CREATE TABLE clip_studio.twitch_state (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    presence text NOT NULL DEFAULT 'unknown' CHECK (presence IN ('present', 'missing', 'unknown')),
    youtube_state text NOT NULL DEFAULT 'unknown' CHECK (youtube_state IN ('connected', 'reconnect', 'not_connected', 'unknown')),
    channel_name text CHECK (channel_name <> ''),
    checked_at timestamptz
);

CREATE TABLE clip_studio.person_requests (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    scope text NOT NULL CHECK (scope IN ('guild', 'all')),
    guild_id bigint CHECK (guild_id > 0),
    discord_id bigint CHECK (discord_id > 0),
    twitch_ids text[] NOT NULL DEFAULT '{}'
        CHECK (array_position(twitch_ids, NULL) IS NULL AND array_position(twitch_ids, '') IS NULL),
    requested_at timestamptz NOT NULL DEFAULT now(),
    last_attempt_at timestamptz,
    attempts integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    confirmed_at timestamptz,
    CHECK ((scope = 'guild') = (guild_id IS NOT NULL)),
    CHECK ((confirmed_at IS NOT NULL) = (discord_id IS NULL AND twitch_ids = '{}'))
);

CREATE INDEX person_requests_guild_idx
    ON clip_studio.person_requests (guild_id) WHERE guild_id IS NOT NULL;
CREATE INDEX person_requests_open_idx
    ON clip_studio.person_requests (requested_at) WHERE confirmed_at IS NULL;

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('clip_studio', 'person_requests', 'guild', 'delete', 'guild_id', 140, 'dl-clip-studio', 'Rows without a server cover all servers and stay until they are confirmed'),
    ('clip_studio', 'twitch_state', 'guild', 'delete', 'guild_id', 150, 'dl-clip-studio', NULL);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('clip_studio', 'person_requests', 'discord_id', 'user_id', 'expire_with_domain', 'delete_after_bound_ack',
     'dl-clip-studio', 'Person whose deletion is not confirmed yet; whoever writes it must export it and clear it with the confirmation'),
    ('clip_studio', 'person_requests', 'twitch_ids', 'user_id', 'expire_with_domain', 'delete_after_bound_ack',
     'dl-clip-studio', 'Twitch accounts of that person; whoever writes it must export it and clear it with the confirmation'),
    ('clip_studio', 'twitch_state', 'channel_name', 'display_name', 'expire_with_domain', 'retain_non_personal',
     'dl-clip-studio', 'Public name of the channel a server connected; leaves with the server'),
    ('clip_studio', 'license_versions', 'rights_holder', 'free_text', 'retain_audit', 'manual_review',
     'dl-clip-studio', 'Holder named in an accepted licence; may be a person, evidence of the grant'),
    ('clip_studio', 'license_versions', 'rights_contact', 'free_text', 'retain_audit', 'manual_review',
     'dl-clip-studio', 'Contact named in an accepted licence; may be a person, evidence of the grant');

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE
            ON clip_studio.person_requests, clip_studio.twitch_state TO deadlock;
        GRANT USAGE, SELECT ON SEQUENCE clip_studio.person_requests_id_seq TO deadlock;
    END IF;
END
$roles$;
