SET lock_timeout TO '5s';

ALTER TABLE core.dm_optout
    ADD CONSTRAINT dm_optout_source_code_check CHECK (source ~ '^[a-z0-9_.]{1,64}$');

ALTER TABLE clip_studio.clips
    ADD CONSTRAINT clips_external_id_format_check CHECK (external_id ~ '^[A-Za-z0-9_-]{1,128}$'),
    ADD CONSTRAINT clips_media_path_format_check CHECK (media_path ~ '^([a-z]+/)?[0-9]+\.[A-Za-z0-9]{1,16}$');

ALTER TABLE bot.twitch_streamer_invites
    ADD CONSTRAINT twitch_streamer_invites_user_id_format_check CHECK (twitch_user_id ~ '^[0-9]{1,32}$');
