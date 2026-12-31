BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP INDEX IF EXISTS clip_studio.license_versions_guild_version_uidx;
DROP INDEX IF EXISTS clip_studio.consents_guild_id_uidx;
DROP INDEX IF EXISTS clip_studio.clips_guild_id_uidx;
DROP INDEX IF EXISTS clip_studio.projects_guild_id_uidx;
DROP INDEX IF EXISTS clip_studio.publications_guild_id_uidx;
DROP INDEX IF EXISTS clip_studio.consents_guild_one_active_uidx;
DROP INDEX IF EXISTS clip_studio.clips_guild_live_source_uidx;

COMMIT;
