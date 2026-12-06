-- G-12: operational receipts deleted, owner authority retired, audit facts
-- preserved but their erased actor attribution removed. No new legal TTL.
CREATE FUNCTION community_clips.audit_privacy_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF TG_OP='INSERT' THEN
   IF EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(NEW.actor_id)) THEN
     NEW.actor_id:='system:erased';
   END IF;
   RETURN NEW;
 END IF;
 IF TG_OP='UPDATE' THEN
   IF NEW.actor_id='system:erased' AND OLD.actor_id<>'system:erased'
      AND (to_jsonb(NEW)-'actor_id')=(to_jsonb(OLD)-'actor_id')
      AND EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(OLD.actor_id))
   THEN RETURN NEW; END IF;
 END IF;
 RAISE EXCEPTION 'immutable audit facts' USING ERRCODE='23514';
END $$;
DROP TRIGGER immutable_audit ON community_clips.audit;
CREATE TRIGGER immutable_audit BEFORE INSERT OR UPDATE OR DELETE ON community_clips.audit
 FOR EACH ROW EXECUTE FUNCTION community_clips.audit_privacy_guard();
-- Repair already erased subjects without exposing raw identifiers.
UPDATE community_clips.audit a SET actor_id='system:erased'
 WHERE actor_id<>'system:erased' AND EXISTS(SELECT 1 FROM community_clips.erased_subjects t WHERE t.subject_hash=community_clips.subject_hash(a.actor_id));
DELETE FROM community_clips.editorial_receipts r WHERE EXISTS(SELECT 1 FROM community_clips.erased_subjects t WHERE t.subject_hash=community_clips.subject_hash(r.actor_id));
UPDATE community_clips.guild_settings s SET enabled=false,owner_id='0',revision=revision+1
 WHERE owner_id<>'0' AND EXISTS(SELECT 1 FROM community_clips.erased_subjects t WHERE t.subject_hash=community_clips.subject_hash('discord:'||s.owner_id));
ALTER FUNCTION community_clips.erase_identity(text) RENAME TO erase_identity_v2;
CREATE FUNCTION community_clips.erase_identity(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE n bigint;
BEGIN
 n:=community_clips.erase_identity_v2(subject);
 UPDATE community_clips.audit SET actor_id='system:erased' WHERE actor_id=subject;
 RETURN n;
END $$;
UPDATE core.privacy_field_registry SET retention_action='manual_review',erasure_action='redact_on_user_delete',
 reason='Retain minimal audit facts without erased actor attribution; evidence retention duration requires legal approval'
 WHERE schema_name='community_clips' AND table_name='audit' AND column_name='actor_id';
UPDATE core.privacy_field_registry SET erasure_action='delete_row_on_user_delete',
 reason='Operational idempotency receipt; delete on erasure, global tombstone prevents replay'
 WHERE schema_name='community_clips' AND table_name='editorial_receipts' AND column_name IN ('actor_id','result');
UPDATE core.privacy_field_registry SET erasure_action='redact_on_user_delete',
 reason='Erase owner ID to non-authorizing sentinel and disable guild; explicit owner replacement required'
 WHERE schema_name='community_clips' AND table_name='guild_settings' AND column_name='owner_id';
-- Owner or receipt must never be resurrected by stale configuration/command.
CREATE FUNCTION community_clips.guard_erased_actor() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE subject text;
BEGIN
 IF TG_TABLE_NAME='guild_settings' THEN
    IF NEW.owner_id='0' THEN
      IF NEW.enabled THEN RAISE EXCEPTION 'missing owner' USING ERRCODE='23514'; END IF;
      RETURN NEW;
    END IF;
    subject:='discord:'||NEW.owner_id;
 ELSE subject:=NEW.actor_id;
 END IF;
 IF EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(subject))
 THEN RAISE EXCEPTION 'erased actor' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER guard_erased_owner BEFORE INSERT OR UPDATE OF owner_id,enabled ON community_clips.guild_settings
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_erased_actor();
CREATE TRIGGER guard_erased_editorial_actor BEFORE INSERT OR UPDATE OF actor_id ON community_clips.editorial_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_erased_actor();
