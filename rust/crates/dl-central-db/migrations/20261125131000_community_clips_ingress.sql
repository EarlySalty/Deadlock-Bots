-- v1 additive ingress proof, central eligibility latch, durable receipts.
-- An old auto grant can retain rights for existing clips after disconnect;
-- only the explicit new opt-in is current for future ingestion.
ALTER TABLE community_clips.effective_grants ADD COLUMN ingest_current boolean NOT NULL DEFAULT true;
DROP INDEX community_clips.community_clip_active_grant;
CREATE UNIQUE INDEX community_clip_active_grant ON community_clips.effective_grants(guild_id,creator_id,mode) WHERE status='active' AND ingest_current AND scope_source_id IS NULL;
CREATE TABLE community_clips.creator_eligibility (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 creator_id text NOT NULL, eligible boolean NOT NULL DEFAULT false,
 auto_eligible boolean NOT NULL DEFAULT false,
 observed_at timestamptz NOT NULL, PRIMARY KEY(guild_id,creator_id),
 CHECK(NOT auto_eligible OR eligible)
);
CREATE TABLE community_clips.ingress_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 event_id uuid NOT NULL, payload_hash bytea NOT NULL, clip_id uuid NOT NULL,
 received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,event_id), FOREIGN KEY(guild_id,clip_id) REFERENCES community_clips.guild_clips
);
CREATE TABLE community_clips.erased_subjects (
 subject_hash bytea PRIMARY KEY, created_at timestamptz NOT NULL DEFAULT now()
);
-- Lock order: global privacy fence, then guild row(s), then domain rows.
CREATE FUNCTION community_clips.lock_privacy_fence() RETURNS void LANGUAGE sql AS $$
 SELECT pg_advisory_xact_lock(hashtextextended('community-clips:privacy-fence:v1',0))
$$;
CREATE TABLE community_clips.erasure_blocks (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 subject_hash bytea NOT NULL, created_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(guild_id,subject_hash)
);
CREATE FUNCTION community_clips.subject_hash(s text) RETURNS bytea
 LANGUAGE sql IMMUTABLE STRICT AS $$ SELECT sha256(convert_to('community-clips:erasure:v1:'||s,'UTF8')) $$;
-- The trusted membership feed is ordered by observation time. Rejoin never
-- restores auto eligibility; only a new explicit grant can set the latch.
CREATE FUNCTION community_clips.observe_eligibility(g text,c text,e boolean,observed timestamptz)
RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR observed>clock_timestamp() OR c !~ '^twitch:[1-9][0-9]{0,19}$'
 OR EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(c))
 THEN RETURN false; END IF;
 INSERT INTO community_clips.creator_eligibility(guild_id,creator_id,eligible,observed_at)
 VALUES(g,c,e,observed)
 ON CONFLICT(guild_id,creator_id) DO UPDATE SET eligible=excluded.eligible,
 auto_eligible=community_clips.creator_eligibility.auto_eligible AND excluded.eligible,
 observed_at=excluded.observed_at
 WHERE community_clips.creator_eligibility.observed_at<excluded.observed_at;
 RETURN FOUND;
END $$;
-- DB guard on grants from Twitch; revocations must remain possible after disconnect.
CREATE FUNCTION community_clips.guard_twitch_grant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id FOR UPDATE;
 IF NEW.kind='grant' THEN
   IF EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash IN
     (community_clips.subject_hash(NEW.creator_id),community_clips.subject_hash(NEW.actor_id)))
   THEN RAISE EXCEPTION 'erased subject' USING ERRCODE='23514'; END IF;
   IF NEW.creator_id LIKE 'twitch:%' AND NEW.scope_source_id IS NULL THEN
     IF NOT EXISTS(SELECT 1 FROM community_clips.creator_eligibility
      WHERE guild_id=NEW.guild_id AND creator_id=NEW.creator_id AND eligible AND observed_at>clock_timestamp()-interval '5 minutes')
     THEN RAISE EXCEPTION 'not eligible' USING ERRCODE='23514'; END IF;
     IF NEW.mode='auto' THEN
       UPDATE community_clips.effective_grants SET ingest_current=false WHERE guild_id=NEW.guild_id AND creator_id=NEW.creator_id AND mode='auto' AND status='active' AND ingest_current
       AND NOT EXISTS(SELECT 1 FROM community_clips.creator_eligibility WHERE guild_id=NEW.guild_id AND creator_id=NEW.creator_id AND auto_eligible);
       UPDATE community_clips.creator_eligibility SET auto_eligible=true WHERE guild_id=NEW.guild_id AND creator_id=NEW.creator_id;
     END IF;
   END IF;
 ELSIF NEW.mode='auto' AND EXISTS(SELECT 1 FROM community_clips.effective_grants WHERE guild_id=NEW.guild_id AND grant_id=NEW.grant_id AND ingest_current) THEN
   UPDATE community_clips.creator_eligibility SET auto_eligible=false WHERE guild_id=NEW.guild_id AND creator_id=NEW.creator_id;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER guard_twitch_grant BEFORE INSERT ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_twitch_grant();
-- Raw B metadata never certifies an asset. The native probe in package E must
-- independently populate the media reference and asset=ready.
CREATE FUNCTION community_clips.ingest_twitch(g text, eid uuid, req text, grant_ref uuid, grant_rev bigint,
 src jsonb, manual boolean, fingerprint bytea)
RETURNS jsonb LANGUAGE plpgsql AS $$
DECLARE a community_clips.effective_grants%ROWTYPE; c community_clips.guild_clips%ROWTYPE;
 previous bytea; previous_clip uuid; creator text; w integer; h integer; created timestamptz; duration bigint;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 IF NOT FOUND THEN RAISE EXCEPTION 'guild disabled' USING ERRCODE='23514'; END IF;
 creator:='twitch:'||(src->>'broadcaster_id');
 SELECT * INTO a FROM community_clips.effective_grants WHERE guild_id=g AND grant_id=grant_ref;
 IF NOT FOUND OR a.status<>'active' OR NOT a.ingest_current OR a.scope_source_id IS NOT NULL OR a.revision<>grant_rev OR a.creator_id IS DISTINCT FROM creator
 OR a.mode<>(CASE WHEN manual THEN 'manual' ELSE 'auto' END)
 OR NOT EXISTS(SELECT 1 FROM community_clips.creator_eligibility e WHERE e.guild_id=g AND e.creator_id=creator AND e.eligible AND e.observed_at>clock_timestamp()-interval '5 minutes' AND (manual OR e.auto_eligible))
 OR EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(creator))
 THEN RAISE EXCEPTION 'invalid grant or eligibility' USING ERRCODE='23514'; END IF;
 created:=(src->>'created_at')::timestamptz;
 duration:=(src->>'duration_ms')::bigint;
 w:=(src->>'width')::integer; h:=(src->>'height')::integer;
 IF (src->>'provider') IS DISTINCT FROM 'twitch' OR (src->>'game_id') IS DISTINCT FROM '2132205352'
 OR coalesce(length(src->>'source_id'),0) NOT BETWEEN 1 AND 256 OR coalesce(src->>'source_id','') !~ '^[A-Za-z0-9_-]+$'
 OR (src->>'source_uri') IS DISTINCT FROM ('https://clips.twitch.tv/'||(src->>'source_id'))
 OR coalesce(length(src->>'title'),0)>500 OR src->>'title' IS NULL
 OR created IS NULL OR created>clock_timestamp() OR duration IS NULL OR duration<=0
 OR (NOT manual AND created<coalesce(a.history_from,a.effective_from))
 OR (manual AND a.history_from IS NOT NULL AND created<a.history_from)
 OR (w IS NULL)<>(h IS NULL) OR (w IS NOT NULL AND (w<=0 OR h<720))
 OR src->>'media_ref' IS NOT NULL
 OR (src->>'broadcaster_login' IS NOT NULL AND src->>'broadcaster_login' !~ '^[a-z0-9_]{1,25}$')
 THEN RAISE EXCEPTION 'invalid source' USING ERRCODE='22023'; END IF;
 SELECT payload_hash,clip_id INTO previous,previous_clip FROM community_clips.ingress_receipts WHERE guild_id=g AND event_id=eid;
 IF FOUND THEN
   IF previous<>fingerprint THEN RAISE EXCEPTION 'event collision' USING ERRCODE='23514'; END IF;
   IF NOT EXISTS(SELECT 1 FROM community_clips.guild_clips c2 WHERE c2.guild_id=g AND c2.clip_id=previous_clip AND c2.rights IN ('active','pending')) THEN RAISE EXCEPTION 'withdrawn source' USING ERRCODE='23514'; END IF;
   RETURN jsonb_build_object('accepted',true,'duplicate',true,'clip_id',previous_clip);
 END IF;
 INSERT INTO community_clips.sources(guild_id,provider,source_id,broadcaster_id,game_id,created_at,title,source_uri,width,height,duration_ms)
 VALUES(g,'twitch',src->>'source_id',src->>'broadcaster_id','2132205352',created,src->>'title',src->>'source_uri',w,h,duration)
 ON CONFLICT(guild_id,provider,source_id) DO NOTHING;
 IF NOT EXISTS(SELECT 1 FROM community_clips.sources s WHERE s.guild_id=g AND s.provider='twitch'
 AND s.source_id=src->>'source_id' AND s.broadcaster_id=src->>'broadcaster_id' AND s.created_at=created)
 THEN RAISE EXCEPTION 'source identity conflict' USING ERRCODE='23514'; END IF;
 INSERT INTO community_clips.guild_clips(guild_id,clip_id,provider,source_id,grant_id,credit_snapshot,rights,editorial,asset)
 VALUES(g,gen_random_uuid(),'twitch',src->>'source_id',grant_ref,
 jsonb_build_object('name',coalesce(src->>'broadcaster_login',creator),'platform','twitch','profile_url',CASE WHEN src->>'broadcaster_login' IS NOT NULL THEN 'https://www.twitch.tv/'||(src->>'broadcaster_login') ELSE NULL END),'active','inbox','metadata')
 ON CONFLICT(guild_id,provider,source_id) DO NOTHING;
 SELECT * INTO c FROM community_clips.guild_clips WHERE guild_id=g AND provider='twitch' AND source_id=src->>'source_id';
 IF c.rights NOT IN ('active','pending') THEN RAISE EXCEPTION 'withdrawn source' USING ERRCODE='23514'; END IF;
 INSERT INTO community_clips.ingress_receipts(guild_id,event_id,payload_hash,clip_id) VALUES(g,eid,fingerprint,c.clip_id);
 INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
 VALUES(g,eid,req,'source.upserted',src);
 RETURN jsonb_build_object('accepted',true,'duplicate',false,'clip_id',c.clip_id);
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','creator_eligibility','creator_id','user_id','retain_operational','delete_row_on_user_delete','dl-community-clips','central eligibility latch'),
 ('community_clips','erasure_blocks','subject_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','prevent reimport'),
 ('community_clips','ingress_receipts','payload_hash','content_hash','retain_operational','retain_hash_only','dl-community-clips','replay hash');
