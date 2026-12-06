-- Non-owner role, synthetic data, rollback. Tests DB-side invariants only.
BEGIN;
INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('83001','83002'),('83003','83004');
INSERT INTO community_clips.license_versions VALUES('83001','v1','fixture',sha256(convert_to('fixture','UTF8')),now());
UPDATE community_clips.guild_settings SET enabled=true,current_license_version='v1',target_channels=ARRAY['fixture'] WHERE guild_id='83001';
SELECT community_clips.observe_eligibility('83001','twitch:83005',true,now());
INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,revision,idempotency_key)
 VALUES('83001',gen_random_uuid(),'00000000-0000-4000-8000-000000000001','grant','twitch:83005','twitch:83005','manual','v1',now(),1,'fixture');
INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,created_at,title,game_id,width,height,checksum,blob_ref)
 VALUES('83001','twitch','fixture','83005',now(),'fixture','2132205352',1920,1080,repeat('a',64),'fixture');
INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset)
 VALUES('83001','00000000-0000-4000-8000-000000000002','twitch','fixture','00000000-0000-4000-8000-000000000001','{}','active','selected','ready');
INSERT INTO community_clips.projects(guild_id,project_id,title,state) VALUES('83001','00000000-0000-4000-8000-000000000003','fixture','publishing');
INSERT INTO community_clips.verified_uploads(guild_id,upload_id,project_id,project_revision,kind,asset_ref,sha256,bytes)
 VALUES('83001','00000000-0000-4000-8000-000000000004','00000000-0000-4000-8000-000000000003',1,'final_video','fixture',repeat('a',64),1);
INSERT INTO community_clips.publications(guild_id,publication_id,project_id,manifest_hash,target_channel_ref,state,idempotency_key,lease_generation,video_id)
 VALUES('83001','00000000-0000-4000-8000-000000000005','00000000-0000-4000-8000-000000000003',repeat('a',64),'fixture','private','private',1,'fixtureABC1'),
 ('83001','00000000-0000-4000-8000-000000000006','00000000-0000-4000-8000-000000000003',repeat('a',64),'fixture','public','public',1,'fixtureABC2');
INSERT INTO community_clips.publication_items(guild_id,publication_id,clip_id,grant_id,position,credit_snapshot,grant_revision)
 SELECT '83001',publication_id,'00000000-0000-4000-8000-000000000002','00000000-0000-4000-8000-000000000001',1,'{}',1 FROM community_clips.publications WHERE guild_id='83001';
INSERT INTO community_clips.publication_intents(guild_id,publication_id,project_revision,upload_id,manifest,metadata,requested_visibility,phase,lease_token_hash,lease_until)
 VALUES('83001','00000000-0000-4000-8000-000000000005',1,'00000000-0000-4000-8000-000000000004','{}','{}','public','upload',decode(repeat('01',32),'hex'),now()+interval '5 minutes');
UPDATE community_clips.publication_lease_history SET effect_started=true WHERE guild_id='83001';
DO $$ BEGIN
 IF current_user<>'deadlock' THEN RAISE EXCEPTION 'wrong role'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history WHERE guild_id='83001' AND generation=1 AND effect_started) THEN RAISE EXCEPTION 'no proof history'; END IF;
 BEGIN
 UPDATE community_clips.publication_intents SET lease_token_hash=decode(repeat('02',32),'hex') WHERE guild_id='83001';
 RAISE EXCEPTION 'conflicting proof accepted';
 EXCEPTION WHEN check_violation THEN NULL; END;
END $$;
UPDATE community_clips.guild_settings SET enabled=false WHERE guild_id='83001';
DO $$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM community_clips.publications WHERE guild_id='83001' AND idempotency_key='private' AND state='uncertain' AND lease_generation=2) THEN RAISE EXCEPTION 'disable failed'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history WHERE guild_id='83001' AND generation=1 AND token_hash=decode(repeat('01',32),'hex')) THEN RAISE EXCEPTION 'lost proof after disable'; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.publication_takedowns WHERE guild_id='83001' AND video_id='fixtureABC1') THEN RAISE EXCEPTION 'missing private task'; END IF;
END $$;
UPDATE community_clips.guild_clips SET rights='revoked' WHERE guild_id='83001';
DO $$ BEGIN
 IF NOT EXISTS(SELECT 1 FROM community_clips.publication_takedowns WHERE guild_id='83001' AND video_id='fixtureABC2' AND reason_code='clip_rights_lost') THEN RAISE EXCEPTION 'missing public task'; END IF;
 IF EXISTS(SELECT 1 FROM community_clips.publication_takedowns WHERE guild_id='83003') THEN RAISE EXCEPTION 'foreign task'; END IF;
END $$;
ROLLBACK;
