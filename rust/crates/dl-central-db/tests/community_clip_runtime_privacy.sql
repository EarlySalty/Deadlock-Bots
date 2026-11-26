-- Execute as non-owner deadlock on a private fully migrated DB.
BEGIN;
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('100','42'),('200','99');
INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token) VALUES('100',decode('01','hex'),'42','fixture'),('200',decode('02','hex'),'99','foreign');
INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id) VALUES('100',gen_random_uuid(),'discord:42','fixture',gen_random_uuid()),('200',gen_random_uuid(),'discord:99','other',gen_random_uuid());
INSERT INTO community_clips.command_receipts VALUES('100','discord:42','fixture','fixture',gen_random_uuid(),1,2);
INSERT INTO community_clips.media_submission_receipts(guild_id,operation_id,operation_key,actor_hash,channel_id,attachment_id,expected_bytes,expires_at)
 VALUES('100','11111111-1111-4111-8111-111111111111','raw-attachment-fixture',community_clips.subject_hash('discord:42'),'300','1234567890',10,now()+interval '1 hour'),
 ('200','22222222-2222-4222-8222-222222222222','foreign-attachment',community_clips.subject_hash('discord:99'),'301','9999999999',10,now()+interval '1 hour');
INSERT INTO community_clips.pending_submissions(guild_id,operation_id,actor_id,input,channel_id)
 VALUES('100','11111111-1111-4111-8111-111111111111','discord:42','{}','300');
INSERT INTO community_clips.discord_effects(guild_id,operation,target,fingerprint,expected_body,state,lease_until,config_revision,message_id)
 VALUES('100','dm:fixture:discord:42','42',decode('01','hex'),'{"recipient":"42"}','sent',now(),1,'123'),
 ('100','dm:uncertain:twitch:123','42',decode('02','hex'),'{"recipient":"42"}','sending',now(),1,NULL),
 ('200','dm:foreign:discord:99','99',decode('03','hex'),'{"recipient":"99"}','sent',now(),1,'999');
DO $test$
BEGIN
 IF current_user <> 'deadlock' OR EXISTS(SELECT 1 FROM pg_roles WHERE rolname=current_user AND rolsuper) THEN RAISE EXCEPTION 'not runtime role'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.audit WHERE actor_id='discord:42') THEN RAISE EXCEPTION 'pre-export projection missing'; END IF;
END $test$;
SELECT community_clips.erase_identity('discord:42');
SELECT community_clips.erase_identity('discord:42');
SELECT community_clips.erase_identity('discord:777');
DO $test$
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.admin_sessions WHERE discord_id='42') OR EXISTS(SELECT 1 FROM community_clips.command_receipts WHERE actor_id='discord:42') OR EXISTS(SELECT 1 FROM community_clips.pending_submissions WHERE actor_id='discord:42') THEN RAISE EXCEPTION 'operational row survived'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts WHERE guild_id='100' AND attachment_id='[erased]' AND operation_key='erased:'||operation_id::text) THEN RAISE EXCEPTION 'attachment not scrubbed'; END IF;
 IF (SELECT count(*) FROM community_clips.discord_effects WHERE guild_id='100' AND target='[erased]' AND operation LIKE 'erased-dm:%' AND expected_body='{}')<>2 THEN RAISE EXCEPTION 'DM not scrubbed'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id='100' AND state='sent' AND message_id='123') OR NOT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id='100' AND state='uncertain') THEN RAISE EXCEPTION 'effect facts lost'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.media_submission_receipts WHERE guild_id='200' AND attachment_id='9999999999') OR NOT EXISTS(SELECT 1 FROM community_clips.discord_effects WHERE guild_id='200' AND target='99') THEN RAISE EXCEPTION 'foreign subject lost'; END IF;
 IF EXISTS(SELECT 1 FROM community_clips.audit WHERE actor_id='discord:42') THEN RAISE EXCEPTION 'raw audit id'; END IF;
 IF community_clips.discord_gate('100','dm:fixture:discord:42','42',NULL,NULL,1,NULL) THEN RAISE EXCEPTION 'stale DM permitted'; END IF;
 BEGIN UPDATE community_clips.guild_settings SET owner_id='42' WHERE guild_id='100'; RAISE EXCEPTION 'stale owner accepted'; EXCEPTION WHEN check_violation THEN NULL; END;
END $test$;
ROLLBACK;
