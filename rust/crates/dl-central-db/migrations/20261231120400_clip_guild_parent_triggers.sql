SET LOCAL lock_timeout TO '5s';

CREATE TRIGGER guild_parent_clip_id
    AFTER INSERT ON clip_studio.publication_items
    FOR EACH ROW WHEN (NEW.clip_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('clip_studio', 'clips', 'id', 'clip_id');

CREATE TRIGGER guild_parent_consent_id
    AFTER INSERT ON clip_studio.publication_items
    FOR EACH ROW WHEN (NEW.consent_id IS NOT NULL)
    EXECUTE FUNCTION core.refuse_foreign_guild_parent('clip_studio', 'consents', 'id', 'consent_id');
