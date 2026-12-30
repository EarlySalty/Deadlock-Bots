BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS patchnotes_guild_settings_sender_trg ON patchnotes.guild_settings;
DROP TRIGGER IF EXISTS patchnotes_guild_dispatch_sender_trg ON patchnotes.guild_dispatch;
DROP FUNCTION IF EXISTS patchnotes.guard_settings_sender();
DROP FUNCTION IF EXISTS patchnotes.copy_dispatch_sender();

ALTER TABLE patchnotes.guild_settings
    DROP CONSTRAINT IF EXISTS patchnotes_guild_settings_sender_check,
    DROP CONSTRAINT IF EXISTS patchnotes_guild_settings_home_sender_check;

ALTER TABLE patchnotes.guild_dispatch
    DROP CONSTRAINT IF EXISTS patchnotes_guild_dispatch_sender_check;

COMMIT;
