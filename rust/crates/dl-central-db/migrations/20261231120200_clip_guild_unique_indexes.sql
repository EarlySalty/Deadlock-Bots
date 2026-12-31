SET LOCAL lock_timeout TO '5s';

CREATE UNIQUE INDEX license_versions_guild_version_uidx
    ON clip_studio.license_versions (guild_id, version);

CREATE UNIQUE INDEX consents_guild_id_uidx
    ON clip_studio.consents (guild_id, id);

CREATE UNIQUE INDEX clips_guild_id_uidx
    ON clip_studio.clips (guild_id, id);

CREATE UNIQUE INDEX projects_guild_id_uidx
    ON clip_studio.projects (guild_id, id);

CREATE UNIQUE INDEX publications_guild_id_uidx
    ON clip_studio.publications (guild_id, id);

CREATE UNIQUE INDEX consents_guild_one_active_uidx
    ON clip_studio.consents (guild_id, subject_kind, subject_id, mode)
    WHERE revoked_at IS NULL;

CREATE UNIQUE INDEX clips_guild_live_source_uidx
    ON clip_studio.clips (guild_id, source_kind, external_id)
    WHERE external_id IS NOT NULL AND state NOT IN ('blocked', 'withdrawn', 'erased');
