SET LOCAL lock_timeout TO '5s';

ALTER TABLE core.guild_user_tags ALTER COLUMN set_at DROP NOT NULL;

ALTER TABLE core.guild_user_mod_tags ALTER COLUMN set_at DROP NOT NULL;
