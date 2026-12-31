SET LOCAL lock_timeout TO '5s';

ALTER TABLE clip_studio.settings
    ADD CONSTRAINT settings_guild_license_fkey FOREIGN KEY (guild_id, license_version)
    REFERENCES clip_studio.license_versions (guild_id, version);

ALTER TABLE clip_studio.consents
    ADD CONSTRAINT consents_guild_license_fkey FOREIGN KEY (guild_id, license_version)
    REFERENCES clip_studio.license_versions (guild_id, version);

ALTER TABLE clip_studio.publication_items
    ADD CONSTRAINT publication_items_guild_license_fkey FOREIGN KEY (guild_id, license_version)
    REFERENCES clip_studio.license_versions (guild_id, version);

ALTER TABLE clip_studio.clips
    ADD CONSTRAINT clips_guild_consent_fkey FOREIGN KEY (guild_id, consent_id)
    REFERENCES clip_studio.consents (guild_id, id);

ALTER TABLE clip_studio.project_items
    ADD CONSTRAINT project_items_guild_project_fkey FOREIGN KEY (guild_id, project_id)
    REFERENCES clip_studio.projects (guild_id, id) ON DELETE CASCADE;

ALTER TABLE clip_studio.project_items
    ADD CONSTRAINT project_items_guild_clip_fkey FOREIGN KEY (guild_id, clip_id)
    REFERENCES clip_studio.clips (guild_id, id) ON DELETE CASCADE;

ALTER TABLE clip_studio.publications
    ADD CONSTRAINT publications_guild_project_fkey FOREIGN KEY (guild_id, project_id)
    REFERENCES clip_studio.projects (guild_id, id) ON DELETE SET NULL (project_id);

ALTER TABLE clip_studio.publication_items
    ADD CONSTRAINT publication_items_guild_publication_fkey FOREIGN KEY (guild_id, publication_id)
    REFERENCES clip_studio.publications (guild_id, id) ON DELETE CASCADE;

ALTER TABLE clip_studio.ballots
    ADD CONSTRAINT ballots_guild_publication_fkey FOREIGN KEY (guild_id, publication_id)
    REFERENCES clip_studio.publications (guild_id, id) ON DELETE CASCADE;
