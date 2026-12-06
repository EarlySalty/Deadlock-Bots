-- MEDIA 92200 integration fixture. Run only in the authorized QA namespace,
-- as the synthetic DB owner, with explicit -v ccs_qa_isolated=1. All data
-- changes and temporary fixture state roll back; no live database accepted.
\set ON_ERROR_STOP on
\if :{?ccs_qa_isolated}
\else
  \echo 'missing isolated fixture authorization'
  \quit 2
\endif
\if :ccs_qa_isolated
\else
  \quit 2
\endif
BEGIN;
DO $test$
BEGIN
 IF current_user <> 'postgres' OR current_database()<>'central_fixture'
 OR current_setting('listen_addresses')<>'' OR inet_server_addr() IS NOT NULL THEN
   RAISE EXCEPTION 'isolated private SQL fixture required';
 END IF;
 IF has_table_privilege('deadlock','community_clips.privacy_restore_fence','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')
 OR has_function_privilege('ccs_unprivileged','community_clips.privacy_restore_ready()','EXECUTE')
 OR NOT has_function_privilege('deadlock','community_clips.privacy_restore_ready()','EXECUTE')
 OR has_table_privilege('deadlock','community_clips.media_retired','DELETE')
 OR has_column_privilege('deadlock','community_clips.media_retired','receipt_pruned_at','UPDATE')
 OR has_column_privilege('deadlock','community_clips.media_retired','receipt_pruned_at','INSERT')
 OR has_column_privilege('deadlock','community_clips.media_deletion_receipts','acknowledged_at','INSERT')
 OR has_table_privilege('deadlock','community_clips.media_deletion_receipts','DELETE,UPDATE,TRUNCATE')
 OR has_table_privilege('deadlock','community_clips.media_retention_parameters','INSERT,UPDATE,DELETE')
 OR has_function_privilege('ccs_unprivileged','community_clips.delta_media_lock_retention_policy()','EXECUTE')
 OR has_function_privilege('ccs_unprivileged','community_clips.prune_media_deletion_receipts(text,integer)','EXECUTE')
 THEN RAISE EXCEPTION 'retirement ACL boundary'; END IF;
 IF NOT has_column_privilege('deadlock','community_clips.media_retired','decision_revision','UPDATE')
 OR NOT has_column_privilege('deadlock','community_clips.media_deletion_receipts','physical_removed','INSERT')
 THEN RAISE EXCEPTION 'runtime receipt permissions missing'; END IF;
END $test$;
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('99001','99002'),('99003','99004');
INSERT INTO community_clips.retention_policies
 (revision,approved_at,active,unpublished_from_submission,export_from_creation,final_from_public,project_from_completion,backup_from_creation,receipt_from_full_ack,project_review_days)
 VALUES(99001,now()-interval '5 years',true,true,true,true,true,true,true,30),
       (99002,now()-interval '5 years',false,true,true,true,true,true,true,30);
INSERT INTO community_clips.media_retention_parameters(policy_revision,approved_at,unaccepted_grace_seconds,thumbnail_from_public)
 VALUES(99001,now()-interval '5 years',3600,true);
-- Only the isolated owner simulates a verified restore; runtime must not do this.
UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_through=required_through,verified_at=clock_timestamp() WHERE singleton;
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF NOT community_clips.privacy_restore_ready() THEN RAISE EXCEPTION 'authorized readiness projection unavailable'; END IF;
 BEGIN
  PERFORM restore_id FROM community_clips.privacy_restore_fence;
  RAISE EXCEPTION 'runtime raw restore read allowed';
 EXCEPTION WHEN insufficient_privilege THEN NULL; END;
 BEGIN
  UPDATE community_clips.privacy_restore_fence SET blocked=true WHERE singleton;
  RAISE EXCEPTION 'runtime restore mutation allowed';
 EXCEPTION WHEN insufficient_privilege THEN NULL; END;
END $test$;
SELECT community_clips.delta_media_lock_retention_policy();
INSERT INTO community_clips.media_retired(guild_id,asset_ref,decision_revision,decision_due_epoch,decision_resource,decision_kind,decision_created_epoch)
 VALUES('99001','00000000-0000-4000-8000-000000099001',99001,extract(epoch from now()-interval '4 years')::bigint,'00000000-0000-4000-8000-000000099011','original',extract(epoch from now()-interval '5 years')::bigint),
       ('99001','00000000-0000-4000-8000-000000099002',99001,extract(epoch from now()+interval '1 day')::bigint,'00000000-0000-4000-8000-000000099012','thumbnail',extract(epoch from now()-interval '1 day')::bigint),
       ('99003','00000000-0000-4000-8000-000000099001',99001,extract(epoch from now()-interval '4 years')::bigint,'00000000-0000-4000-8000-000000099013','final_video',extract(epoch from now()-interval '5 years')::bigint);
INSERT INTO community_clips.media_retired(guild_id,asset_ref) VALUES('99001','legacy-untyped');
DO $test$
BEGIN
 IF NOT community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001')
 OR community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099002')
 OR community_clips.delta_media_retirement_current('99001','legacy-untyped')
 OR community_clips.delta_media_retirement_current('99003','00000000-0000-4000-8000-000000099002')
 THEN RAISE EXCEPTION 'typed/due/tenant gate'; END IF;
 BEGIN
  INSERT INTO community_clips.media_retired(guild_id,asset_ref,decision_revision,decision_due_epoch)
  VALUES('99001','partial-decision',99001,1);
  RAISE EXCEPTION 'partial tombstone accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
 BEGIN
  DELETE FROM community_clips.media_retired WHERE guild_id='99001' AND asset_ref='legacy-untyped';
  RAISE EXCEPTION 'runtime deleted tombstone';
 EXCEPTION WHEN insufficient_privilege THEN NULL; END;
 BEGIN
  UPDATE community_clips.media_retired SET receipt_pruned_at=now() WHERE guild_id='99001' AND asset_ref='legacy-untyped';
  RAISE EXCEPTION 'runtime forged prune marker';
 EXCEPTION WHEN insufficient_privilege THEN NULL; END;
 BEGIN
  INSERT INTO community_clips.media_deletion_receipts(guild_id,asset_ref,completed_epoch,physical_removed)
  VALUES('99001','no-tombstone',1,true);
  RAISE EXCEPTION 'orphan deletion receipt';
 EXCEPTION WHEN foreign_key_violation THEN NULL; END;
END $test$;
RESET ROLE;
INSERT INTO community_clips.retention_holds(guild_id,object_kind,object_ref,revision,reason_code,approved_at,review_at,expires_at)
 VALUES('99001','original','00000000-0000-4000-8000-000000099001',1,'legal_claim',now()-interval '1 day',now()+interval '1 day',now()+interval '2 days');
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001')
 OR NOT community_clips.delta_media_retirement_current('99003','00000000-0000-4000-8000-000000099001')
 THEN RAISE EXCEPTION 'late hold or tenant bleed'; END IF;
END $test$;
RESET ROLE;
DELETE FROM community_clips.retention_holds WHERE guild_id='99001';
UPDATE community_clips.retention_policies SET active=false WHERE revision=99001;
UPDATE community_clips.retention_policies SET active=true WHERE revision=99002;
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'stale policy accepted'; END IF;
END $test$;
UPDATE community_clips.media_retired SET decision_revision=99002 WHERE guild_id='99001' AND asset_ref='00000000-0000-4000-8000-000000099001';
DO $test$
BEGIN
 IF NOT community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'fresh revision denied'; END IF;
END $test$;
RESET ROLE;
UPDATE community_clips.privacy_restore_fence SET blocked=true WHERE singleton;
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF community_clips.privacy_restore_ready()
 OR community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'restore fence ignored'; END IF;
END $test$;
RESET ROLE;
UPDATE community_clips.privacy_restore_fence SET blocked=false,verified_through=required_through,verified_at=now() WHERE singleton;
-- Pending submission receipts pin the exact asset, regardless of a due
-- tombstone. Expiry is not fabricated by a client-side timestamp.
INSERT INTO community_clips.media_submission_receipts(guild_id,operation_id,operation_key,actor_hash,channel_id,attachment_id,expected_bytes,expires_at,asset_ref,checksum,duration_ms)
 VALUES('99001',gen_random_uuid(),'fixture-retention-pending',community_clips.subject_hash('discord:99002'),'99005','99006',10,now()+interval '1 hour','00000000-0000-4000-8000-000000099001',repeat('a',64),1000);
SET LOCAL ROLE deadlock;
DO $test$ BEGIN
 IF community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'live native receipt ignored'; END IF;
END $test$;
RESET ROLE;
UPDATE community_clips.media_submission_receipts SET expires_at=now()-interval '1 hour' WHERE guild_id='99001';
INSERT INTO community_clips.web_media_receipts(guild_id,operation_id,intent_revision,actor_key_version,actor_binding,rights_binding,provenance,provider,scan_policy,source_id,asset_ref,digest,bytes,duration_ms,width,height,expires_epoch)
 VALUES('99001','00000000-0000-4000-8000-000000099021',1,1,repeat('a',64),repeat('b',64),repeat('c',64),'upload','reputation_required','00000000-0000-4000-8000-000000099001','00000000-0000-4000-8000-000000099001',repeat('d',64),10,1000,1280,720,extract(epoch from now()+interval '1 hour')::bigint);
SET LOCAL ROLE deadlock;
DO $test$ BEGIN
 IF community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'live WEB receipt ignored'; END IF;
 BEGIN
  UPDATE community_clips.web_media_receipts SET digest=repeat('e',64) WHERE guild_id='99001';
  RAISE EXCEPTION 'WEB digest changed';
 EXCEPTION WHEN insufficient_privilege OR check_violation THEN NULL; END;
 BEGIN
  UPDATE community_clips.web_media_receipts SET consumed_at=now(),consumed_clip=gen_random_uuid(),consumed_grant=gen_random_uuid() WHERE guild_id='99001';
  RAISE EXCEPTION 'unreviewed WEB receipt consumed';
 EXCEPTION WHEN check_violation THEN NULL; END;
END $test$;
RESET ROLE;
-- Rollback-only synthetic owner cleanup, not an application retention path.
DELETE FROM community_clips.web_media_receipts WHERE guild_id='99001';
INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(community_clips.subject_hash('twitch:99007'));
INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,subject_id)
 VALUES('99001','twitch',community_clips.subject_hash('twitch:99007'),'twitch:99007');
SET LOCAL ROLE deadlock;
DO $test$ BEGIN
 IF community_clips.delta_media_retirement_current('99001','00000000-0000-4000-8000-000000099001') THEN RAISE EXCEPTION 'pending privacy ACK ignored'; END IF;
END $test$;
RESET ROLE;
DELETE FROM community_clips.privacy_deliveries WHERE guild_id='99001';
-- Historical ACK timestamps are synthetic OWNER fixtures, never runtime input.
INSERT INTO community_clips.media_deletion_receipts(guild_id,asset_ref,completed_epoch,physical_removed,acknowledged_at)
 VALUES('99001','00000000-0000-4000-8000-000000099001',extract(epoch from now()-interval '4 years')::bigint,false,now()-interval '4 years'),
       ('99003','00000000-0000-4000-8000-000000099001',extract(epoch from now()-interval '4 years')::bigint,true,now()-interval '4 years');
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF community_clips.prune_media_deletion_receipts('99001',100)<>0 THEN RAISE EXCEPTION 'no full ACK anchor'; END IF;
 BEGIN
  PERFORM community_clips.prune_media_deletion_receipts('99001',101);
  RAISE EXCEPTION 'unbounded prune accepted';
 EXCEPTION WHEN invalid_parameter_value THEN NULL; END;
END $test$;
RESET ROLE;
INSERT INTO community_clips.retention_observations(guild_id,object_kind,object_ref,event_id,observed_at,revision)
 VALUES('99001','deletion_complete','00000000-0000-4000-8000-000000099001',gen_random_uuid(),now()-interval '2 years',1);
SET LOCAL ROLE deadlock;
DO $test$ BEGIN
 IF community_clips.prune_media_deletion_receipts('99001',100)<>0 THEN RAISE EXCEPTION 'pruned before three years'; END IF;
END $test$;
RESET ROLE;
DELETE FROM community_clips.retention_observations WHERE guild_id='99001';
INSERT INTO community_clips.retention_observations(guild_id,object_kind,object_ref,event_id,observed_at,revision)
 VALUES('99001','deletion_complete','00000000-0000-4000-8000-000000099001',gen_random_uuid(),now()-interval '3 years 1 day',2);
INSERT INTO community_clips.retention_holds(guild_id,object_kind,object_ref,revision,reason_code,approved_at,review_at,expires_at)
 VALUES('99001','deletion_receipt','00000000-0000-4000-8000-000000099001',1,'legal_claim',now()-interval '1 day',now()+interval '1 day',now()+interval '2 days');
SET LOCAL ROLE deadlock;
DO $test$ BEGIN
 IF community_clips.prune_media_deletion_receipts('99001',100)<>0 THEN RAISE EXCEPTION 'receipt hold ignored'; END IF;
END $test$;
RESET ROLE;
DELETE FROM community_clips.retention_holds WHERE guild_id='99001';
SET LOCAL ROLE deadlock;
DO $test$
BEGIN
 IF community_clips.prune_media_deletion_receipts('99001',100)<>1 THEN RAISE EXCEPTION 'valid full-ACK retention not pruned'; END IF;
 IF community_clips.prune_media_deletion_receipts('99001',100)<>0 THEN RAISE EXCEPTION 'prune replay not idempotent'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id='99001' AND asset_ref='00000000-0000-4000-8000-000000099001' AND receipt_pruned_at IS NOT NULL)
 OR NOT EXISTS(SELECT 1 FROM community_clips.media_deletion_receipts WHERE guild_id='99003' AND asset_ref='00000000-0000-4000-8000-000000099001' AND physical_removed)
 THEN RAISE EXCEPTION 'tombstone or other tenant lost'; END IF;
 BEGIN
  INSERT INTO community_clips.media_deletion_receipts(guild_id,asset_ref,completed_epoch,physical_removed)
  VALUES('99001','00000000-0000-4000-8000-000000099001',1,false);
  RAISE EXCEPTION 'pruned evidence resurrected';
 EXCEPTION WHEN check_violation THEN NULL; END;
END $test$;
RESET ROLE;
ROLLBACK;
SELECT 'MEDIA 92200 SQL retention and receipt fixture PASS (development only)';
