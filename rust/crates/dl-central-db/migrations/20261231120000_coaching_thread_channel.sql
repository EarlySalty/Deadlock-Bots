SET LOCAL lock_timeout TO '5s';

ALTER TABLE guild_config.coaching
    ADD COLUMN thread_channel_id bigint CHECK (thread_channel_id > 0);
