-- Additive catalog metadata, independent of immutable publication evidence.
ALTER TABLE community_clips.guild_clips ADD COLUMN tags text[] NOT NULL DEFAULT '{}',
 ADD COLUMN clip_note text NOT NULL DEFAULT '' CHECK(length(clip_note)<=4000),
 ADD COLUMN annotation_actor_hash bytea CHECK(octet_length(annotation_actor_hash)=32),
 ADD CHECK(cardinality(tags)<=20);
ALTER TABLE community_clips.projects ADD COLUMN responsible_id text CHECK(responsible_id ~ '^[1-9][0-9]{0,19}$');
CREATE FUNCTION community_clips.scrub_clip_annotation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.rights<>'active' THEN
   NEW.tags:='{}'; NEW.clip_note:=''; NEW.annotation_actor_hash:=NULL;
 END IF;
 IF NEW.annotation_actor_hash IS NOT NULL AND EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=NEW.annotation_actor_hash)
 THEN RAISE EXCEPTION 'erased annotation actor' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER scrub_clip_annotation BEFORE INSERT OR UPDATE OF rights,tags,clip_note,annotation_actor_hash
 ON community_clips.guild_clips FOR EACH ROW EXECUTE FUNCTION community_clips.scrub_clip_annotation();
CREATE FUNCTION community_clips.guard_project_responsible() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.responsible_id IS NOT NULL AND EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||NEW.responsible_id))
 THEN RAISE EXCEPTION 'erased responsible identity' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER guard_project_responsible BEFORE INSERT OR UPDATE OF responsible_id ON community_clips.projects
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_project_responsible();
ALTER FUNCTION community_clips.erase_identity(text) RENAME TO erase_identity_v3;
CREATE FUNCTION community_clips.erase_identity(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE n bigint;
BEGIN
 n:=community_clips.erase_identity_v3(subject);
 UPDATE community_clips.guild_clips SET tags='{}',clip_note='',annotation_actor_hash=NULL,revision=revision+1 WHERE annotation_actor_hash=community_clips.subject_hash(subject);
 UPDATE community_clips.projects SET responsible_id=NULL,revision=revision+1 WHERE 'discord:'||responsible_id=subject;
 -- New editorial receipts retain only opaque result references for these
 -- projections; current rights and annotations are re-read on replay.
 RETURN n;
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','guild_clips','tags','free_text','expire_with_domain','redact_on_user_delete','dl-community-clips','bounded editorial annotations; scrub on revoke or author erasure'),
('community_clips','guild_clips','clip_note','free_text','expire_with_domain','redact_on_user_delete','dl-community-clips','bounded editorial annotation; scrub on revoke or author erasure'),
('community_clips','guild_clips','annotation_actor_hash','pseudonym','expire_with_domain','redact_on_user_delete','dl-community-clips','author erasure binding only'),
('community_clips','projects','responsible_id','user_id','expire_with_domain','redact_on_user_delete','dl-community-clips','optional assigned editor; no authority grant');
