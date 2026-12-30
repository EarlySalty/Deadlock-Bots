BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS patchnotes_guild_settings_enabled_at_trg ON patchnotes.guild_settings;
DROP FUNCTION IF EXISTS patchnotes.stamp_settings_enabled_at();

COMMIT;
