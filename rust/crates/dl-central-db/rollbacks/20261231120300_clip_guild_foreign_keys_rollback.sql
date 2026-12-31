BEGIN;

SET LOCAL lock_timeout TO '5s';

ALTER TABLE clip_studio.settings DROP CONSTRAINT IF EXISTS settings_guild_license_fkey;
ALTER TABLE clip_studio.consents DROP CONSTRAINT IF EXISTS consents_guild_license_fkey;
ALTER TABLE clip_studio.publication_items DROP CONSTRAINT IF EXISTS publication_items_guild_license_fkey;
ALTER TABLE clip_studio.clips DROP CONSTRAINT IF EXISTS clips_guild_consent_fkey;
ALTER TABLE clip_studio.project_items DROP CONSTRAINT IF EXISTS project_items_guild_project_fkey;
ALTER TABLE clip_studio.project_items DROP CONSTRAINT IF EXISTS project_items_guild_clip_fkey;
ALTER TABLE clip_studio.publications DROP CONSTRAINT IF EXISTS publications_guild_project_fkey;
ALTER TABLE clip_studio.publication_items DROP CONSTRAINT IF EXISTS publication_items_guild_publication_fkey;
ALTER TABLE clip_studio.ballots DROP CONSTRAINT IF EXISTS ballots_guild_publication_fkey;

COMMIT;
