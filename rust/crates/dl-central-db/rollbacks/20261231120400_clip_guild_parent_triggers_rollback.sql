BEGIN;

SET LOCAL lock_timeout TO '5s';

DROP TRIGGER IF EXISTS guild_parent_clip_id ON clip_studio.publication_items;
DROP TRIGGER IF EXISTS guild_parent_consent_id ON clip_studio.publication_items;

COMMIT;
