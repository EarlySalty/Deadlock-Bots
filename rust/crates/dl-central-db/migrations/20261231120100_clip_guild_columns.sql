SET LOCAL lock_timeout TO '5s';

ALTER TABLE clip_studio.license_versions
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.consents
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.publications
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.publication_items
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.project_items
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.ballots
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.outbox
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.erasures
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.import_blocks
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.audit
    ADD COLUMN guild_id bigint NOT NULL DEFAULT core.home_guild_id();
ALTER TABLE clip_studio.license_versions
    ADD COLUMN language text CHECK (language <> ''),
    ADD COLUMN rights_holder text CHECK (rights_holder <> ''),
    ADD COLUMN rights_contact text CHECK (rights_contact <> ''),
    ADD COLUMN monetisation_allowed boolean;
