-- Forward-only repair: retain established immutable grant evidence pending
-- explicit Legal approval; operational erasure is independent of feature flags.
ALTER FUNCTION community_clips.erase_identity(text) RENAME TO erase_identity_v4;
CREATE FUNCTION community_clips.erase_identity(subject text) RETURNS bigint
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $privacy$
DECLARE n bigint; digest bytea;
BEGIN
 n:=community_clips.erase_identity_v4(subject);
 digest:=community_clips.subject_hash(subject);
 -- Keep receipt identity/fences, not the original attachment or interaction key.
 UPDATE community_clips.media_submission_receipts
 SET attachment_id='[erased]',operation_key='erased:'||operation_id::text
 WHERE actor_hash=digest AND (attachment_id<>'[erased]' OR operation_key<>'erased:'||operation_id::text);
 DELETE FROM community_clips.pending_submissions WHERE actor_id=subject;
 -- A DM target is a Discord user; channel destinations are not. Scrub all
 -- recipient states, including sent, while retaining delivery facts. Unknown
 -- external effects remain uncertain and cannot be re-sent or reconciled blindly.
 UPDATE community_clips.discord_effects
 SET target='[erased]',expected_body='{}'::jsonb,
     operation='erased-dm:'||encode(sha256(convert_to(operation,'UTF8')),'hex'),
     state=CASE WHEN state IN ('sent','skipped','uncertain') THEN state
                WHEN state='sending' THEN 'uncertain' ELSE 'skipped' END,
     generation=generation+1,lease_until=clock_timestamp(),updated_at=clock_timestamp()
 WHERE operation LIKE 'dm:%' AND
       (right(operation,length(subject)+1)=':'||subject OR 'discord:'||target=subject);
 RETURN n;
END $privacy$;

-- Repair already-erased media receipts and known DM recipients using tombstones;
-- no raw licence events are deleted, rewritten or reclassified as non-personal.
UPDATE community_clips.media_submission_receipts r
SET attachment_id='[erased]',operation_key='erased:'||operation_id::text
WHERE EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=r.actor_hash)
 AND (attachment_id<>'[erased]' OR operation_key<>'erased:'||operation_id::text);
DELETE FROM community_clips.pending_submissions p
WHERE EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash(p.actor_id));
UPDATE community_clips.discord_effects d
SET target='[erased]',expected_body='{}'::jsonb,
    operation='erased-dm:'||encode(sha256(convert_to(operation,'UTF8')),'hex'),
    state=CASE WHEN state IN ('sent','skipped','uncertain') THEN state
               WHEN state='sending' THEN 'uncertain' ELSE 'skipped' END,
    generation=generation+1,lease_until=clock_timestamp(),updated_at=clock_timestamp()
WHERE operation LIKE 'dm:%' AND EXISTS(
 SELECT 1 FROM community_clips.erased_subjects e
 WHERE e.subject_hash=community_clips.subject_hash('discord:'||d.target)
 OR e.subject_hash=community_clips.subject_hash(substring(d.operation from '((discord|twitch):[0-9]+)$'))
);

CREATE OR REPLACE FUNCTION community_clips.discord_gate(g text,k text,t text,e uuid,gen bigint,rev bigint,owner_actor text)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE s community_clips.guild_settings%ROWTYPE; cfg community_clips.discord_config%ROWTYPE;
 o community_clips.outbox%ROWTYPE; pub community_clips.publications%ROWTYPE; pid uuid;
BEGIN
 -- Match the erasure lock order; an erased recipient cannot be replayed.
 PERFORM community_clips.lock_privacy_fence();
 IF k LIKE 'dm:%' AND EXISTS(SELECT 1 FROM community_clips.erased_subjects x WHERE x.subject_hash=community_clips.subject_hash('discord:'||t) OR x.subject_hash=community_clips.subject_hash(substring(k from '((discord|twitch):[0-9]+)$'))) THEN RETURN false; END IF;
 SELECT * INTO s FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR NOT s.enabled OR s.revision<>rev THEN RETURN false; END IF;
 SELECT * INTO cfg FROM community_clips.discord_config WHERE guild_id=g;
 IF NOT FOUND THEN RETURN false; END IF;
 IF e IS NULL THEN
  RETURN owner_actor IS NOT NULL AND owner_actor=s.owner_id AND k='panel:'||rev::text
   AND t=cfg.submit_channel_id AND cfg.readonly_verified
   AND EXISTS(SELECT 1 FROM community_clips.license_versions l WHERE l.guild_id=g AND l.version=s.current_license_version AND l.approved_at IS NOT NULL)
   AND NOT EXISTS(SELECT 1 FROM community_clips.discord_panels p WHERE p.guild_id=g AND p.channel_id<>t);
 END IF;
 IF NOT community_clips.discord_event_valid(g,e,gen) THEN RETURN false; END IF;
 SELECT * INTO o FROM community_clips.outbox WHERE guild_id=g AND event_id=e;
 pid:=(o.payload->>'publication_id')::uuid;
 SELECT * INTO pub FROM community_clips.publications WHERE guild_id=g AND publication_id=pid;
 IF NOT FOUND OR pub.state<>'public' OR pub.privacy<>'public' OR pub.video_id IS NULL OR pub.public_url IS NULL
   OR pub.public_url IS DISTINCT FROM o.payload->>'public_url' THEN RETURN false; END IF;
 IF o.event_type='discord.announce' THEN
  RETURN t=cfg.announce_channel_id AND k IN ('announce:'||pid::text,'poll:'||pid::text);
 END IF;
 RETURN k='dm:'||pid::text||':'||(o.payload->>'creator_id') AND t ~ '^[1-9][0-9]{0,19}$'
 AND EXISTS(SELECT 1 FROM community_clips.publication_items i JOIN community_clips.effective_grants a USING(guild_id,grant_id)
  WHERE i.guild_id=g AND i.publication_id=pid AND a.creator_id=o.payload->>'creator_id');
END $$;

-- Actual automated handling, not a blanket exception. Raw grant evidence
-- remains manual_review (legal decision outstanding); delivery subject_id
-- is retained strictly until the durable consumer ACK.
UPDATE core.privacy_field_registry r
SET erasure_action=v.action,reason=v.reason
FROM (VALUES
 ('admin_sessions','discord_id','delete_row_on_user_delete','Session deleted by erase_identity before unlink'),
 ('command_receipts','actor_id','delete_row_on_user_delete','Actor-scoped command receipts deleted by erase_identity_v1'),
 ('discord_effects','target','redact_on_user_delete','DM recipient replaced by non-routable sentinel, channel targets retained'),
 ('discord_effects','operation','redact_on_user_delete','DM operation key replaced by hash on recipient erasure'),
 ('discord_effects','expected_body','redact_on_user_delete','DM body cleared on recipient erasure'),
 ('effective_grants','creator_id','redact_on_user_delete','Revoked projection pseudonymized by erase_identity_v1'),
 ('media_submission_receipts','attachment_id','redact_on_user_delete','Attachment identifier scrubbed in erasure transaction; actor-hash tombstone fences replay'),
 ('pending_submissions','actor_id','delete_row_on_user_delete','Pending submission removed by erasure tombstone trigger and wrapper'),
 ('pending_submissions','input','delete_row_on_user_delete','Pending submission removed with actor consent row'),
 ('privacy_deliveries','subject_id','redact_on_user_delete','Deferred redaction only on durable consumer ACK; raw ID needed to perform local erasure'),
 ('sources','broadcaster_id','redact_on_user_delete','Broadcaster identity cleared by erase_identity_v1')
) AS v(t,c,action,reason)
WHERE r.schema_name='community_clips' AND (r.table_name,r.column_name)=(v.t,v.c);
UPDATE core.privacy_field_registry
SET retention_action='manual_review',reason='Raw immutable licence evidence; unresolved Legal retention/disposition decision; not an approved exception or unlimited retention'
WHERE schema_name='community_clips' AND table_name='grant_events' AND column_name IN ('creator_id','actor_id');

-- Central runtime is the single CCS application role; no DDL, owner transfer,
-- TRUNCATE or grant option. Existing immutable/rights triggers remain intact.
REVOKE ALL ON SCHEMA community_clips FROM PUBLIC;
REVOKE ALL ON ALL TABLES IN SCHEMA community_clips FROM PUBLIC;
REVOKE EXECUTE ON ALL FUNCTIONS IN SCHEMA community_clips FROM PUBLIC;
DO $roles$
BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT USAGE ON SCHEMA community_clips TO deadlock;
  GRANT SELECT,INSERT,UPDATE,DELETE ON ALL TABLES IN SCHEMA community_clips TO deadlock;
  GRANT USAGE,SELECT ON ALL SEQUENCES IN SCHEMA community_clips TO deadlock;
  GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA community_clips TO deadlock;
 END IF;
END $roles$;
