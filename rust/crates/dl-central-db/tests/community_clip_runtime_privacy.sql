-- Execute as non-owner deadlock on a private fully migrated DB.
BEGIN;
\if :{?ccs_qa_isolated}
\if :ccs_qa_isolated
DO $fixture_guard$
BEGIN
 IF session_user <> 'postgres' OR current_database() <> 'central_fixture' OR inet_server_addr() IS NOT NULL THEN
  RAISE EXCEPTION 'isolated fixture owner connection required';
 END IF;
END $fixture_guard$;
SET LOCAL ROLE deadlock;
\else
\quit 3
\endif
\endif
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('100','42'),('200','99');
INSERT INTO community_clips.admin_sessions(guild_id,session_hash,discord_id,csrf_token) VALUES('100',decode('01','hex'),'42','sha256:'||repeat('a',64)),('200',decode('02','hex'),'99','sha256:'||repeat('b',64));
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
-- A second, enabled tenant exercises revocation and raw Twitch ID minimization.
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('300','88');
INSERT INTO community_clips.license_versions(guild_id,version,wording,wording_hash,approved_at)
 VALUES('300','fixture-v1','fixture only',sha256(convert_to('fixture only','UTF8')),now());
UPDATE community_clips.guild_settings SET enabled=true,current_license_version='fixture-v1' WHERE guild_id='300';
SELECT community_clips.observe_eligibility('300','twitch:9876543210',true,now());
INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
 VALUES('300',gen_random_uuid(),'33333333-3333-4333-8333-333333333333','grant','twitch:9876543210','twitch:9876543210','auto','fixture-v1',now(),1,'fixture-grant');
INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,created_at,title,source_uri)
 VALUES('300','twitch','fixture-source','9876543210',now(),'fixture','https://example.invalid/fixture'),
 ('200','twitch','foreign-source','1234567891',now(),'foreign','https://example.invalid/foreign');
SELECT community_clips.erase_identity('twitch:9876543210');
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
DO $test$
DECLARE r record; hits bigint;
BEGIN
 IF NOT EXISTS(SELECT 1 FROM community_clips.effective_grants WHERE guild_id='300' AND grant_id='33333333-3333-4333-8333-333333333333' AND status='revoked' AND creator_id='erased:'||encode(community_clips.subject_hash('twitch:9876543210'),'hex')) THEN RAISE EXCEPTION 'effective grant not minimized'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.sources WHERE guild_id='300' AND source_id='fixture-source' AND broadcaster_id IS NULL AND source_uri IS NULL AND title='[redacted]') THEN RAISE EXCEPTION 'raw broadcaster survived'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.sources WHERE guild_id='200' AND source_id='foreign-source' AND broadcaster_id='1234567891') THEN RAISE EXCEPTION 'foreign broadcaster lost'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.erasure_review WHERE guild_id='300' AND subject_hash=community_clips.subject_hash('twitch:9876543210')) THEN RAISE EXCEPTION 'legal review evidence missing'; END IF;
 IF (SELECT count(*) FROM community_clips.grant_events WHERE guild_id='300' AND creator_id='twitch:9876543210')<>2 THEN RAISE EXCEPTION 'immutable evidence lost'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id='300' AND consumer='twitch' AND subject_id='twitch:9876543210' AND acked_at IS NULL) THEN RAISE EXCEPTION 'pending delivery missing'; END IF;
 IF community_clips.observe_eligibility('300','twitch:9876543210',true,now()) THEN RAISE EXCEPTION 'erased identity re-eligible'; END IF;
 BEGIN
  INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
   VALUES('300',gen_random_uuid(),gen_random_uuid(),'grant','twitch:9876543210','twitch:9876543210','auto','fixture-v1',now(),1,'fixture-replay');
  RAISE EXCEPTION 'erased grant replay accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
END $test$;
\if :{?ccs_qa_isolated}
-- Test-only owner scan of every CCS table, after the actual runtime operations.
-- No table grants or raw-ID scan exemptions are introduced.
RESET ROLE;
\endif
DO $test$
DECLARE r record; hits bigint;
BEGIN
 -- Raw fixture ID scan over actual CCS tables. Only documented immutable
 -- evidence and not-yet-acknowledged deliveries may still contain it.
 FOR r IN SELECT tablename FROM pg_catalog.pg_tables WHERE schemaname='community_clips' AND tablename NOT IN ('grant_events','privacy_deliveries') LOOP
  EXECUTE format('SELECT count(*) FROM community_clips.%I t WHERE to_jsonb(t)::text LIKE $1',r.tablename) INTO hits USING '%9876543210%';
  IF hits<>0 THEN RAISE EXCEPTION 'raw Twitch ID in % (% rows)',r.tablename,hits; END IF;
 END LOOP;
END $test$;
ROLLBACK;
