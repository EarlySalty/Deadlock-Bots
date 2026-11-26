-- Publication evidence is separate from workflow authorization. Never store raw lease tokens.
CREATE TABLE community_clips.publication_lease_history (
 guild_id text NOT NULL, publication_id uuid NOT NULL, generation bigint NOT NULL CHECK(generation>0),
 token_hash bytea NOT NULL CHECK(octet_length(token_hash)=32),
 phase text NOT NULL CHECK(phase IN ('upload','poll','publish')),
 effect_started boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,publication_id,generation),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
-- Old leases have no effect marker; conservatively treat them as possibly started.
INSERT INTO community_clips.publication_lease_history(guild_id,publication_id,generation,token_hash,phase,effect_started)
 SELECT p.guild_id,p.publication_id,p.lease_generation,i.lease_token_hash,i.phase,true
 FROM community_clips.publications p JOIN community_clips.publication_intents i USING(guild_id,publication_id)
 WHERE p.lease_generation>0 AND octet_length(i.lease_token_hash)=32 AND i.phase IN ('upload','poll','publish');
-- Capture every issued proof atomically with the lease, including callers of the
-- existing lease API. Reusing a generation with a different proof is forbidden.
CREATE FUNCTION community_clips.remember_publication_lease() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE n bigint;
BEGIN
 IF NEW.lease_token_hash IS NOT NULL AND NEW.phase IN ('upload','poll','publish') THEN
   SELECT lease_generation INTO STRICT n FROM community_clips.publications
     WHERE guild_id=NEW.guild_id AND publication_id=NEW.publication_id;
   INSERT INTO community_clips.publication_lease_history(guild_id,publication_id,generation,token_hash,phase)
     VALUES(NEW.guild_id,NEW.publication_id,n,NEW.lease_token_hash,NEW.phase) ON CONFLICT DO NOTHING;
   IF NOT EXISTS(SELECT 1 FROM community_clips.publication_lease_history
     WHERE guild_id=NEW.guild_id AND publication_id=NEW.publication_id AND generation=n
       AND token_hash=NEW.lease_token_hash AND phase=NEW.phase) THEN
     RAISE EXCEPTION 'publication lease proof conflict' USING ERRCODE='23514';
   END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER remember_publication_lease AFTER INSERT OR UPDATE OF lease_token_hash,phase ON community_clips.publication_intents
 FOR EACH ROW EXECUTE FUNCTION community_clips.remember_publication_lease();
ALTER TABLE community_clips.publication_intents ADD COLUMN retry_not_before timestamptz NOT NULL DEFAULT '-infinity';
CREATE TABLE community_clips.publication_evidence (
 guild_id text NOT NULL, publication_id uuid NOT NULL, event_id uuid NOT NULL,
 generation bigint NOT NULL, video_id text CHECK(video_id ~ '^[A-Za-z0-9_-]{11}$'),
 observed_visibility text CHECK(observed_visibility IN ('private','unlisted','public')),
 status text NOT NULL CHECK(status IN ('failed','unknown','processing','succeeded','quota_wait')),
 reason_code text CHECK(reason_code ~ '^[a-z0-9_]{1,100}$'),
 evidence_only boolean NOT NULL, retry_safe boolean NOT NULL DEFAULT false,
 received_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,event_id),
 FOREIGN KEY(guild_id,publication_id,generation) REFERENCES community_clips.publication_lease_history
);
CREATE TABLE community_clips.publication_quarantines (
 guild_id text NOT NULL,publication_id uuid NOT NULL,generation bigint NOT NULL,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,publication_id),
 FOREIGN KEY(guild_id,publication_id,generation) REFERENCES community_clips.publication_lease_history
);
CREATE TABLE community_clips.publication_takedowns (
 guild_id text NOT NULL, publication_id uuid NOT NULL,
 video_id text NOT NULL CHECK(video_id ~ '^[A-Za-z0-9_-]{11}$'),
 reason_code text NOT NULL CHECK(reason_code ~ '^[a-z0-9_]{1,100}$'),
 visibility text CHECK(visibility IN ('private','unlisted','public')),
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,publication_id,video_id,reason_code),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
-- Apply the quarantine fence to every consumer of the shared DB gate.
ALTER FUNCTION community_clips.publication_use_gate(text,uuid) RENAME TO publication_use_gate_pre_recovery;
CREATE FUNCTION community_clips.publication_use_gate(g text,p uuid) RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 RETURN community_clips.publication_use_gate_pre_recovery(g,p)
  AND NOT EXISTS(SELECT 1 FROM community_clips.publication_quarantines q WHERE q.guild_id=g AND q.publication_id=p);
END $$;
REVOKE EXECUTE ON FUNCTION community_clips.publication_use_gate(text,uuid) FROM PUBLIC;
DO $$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
   GRANT EXECUTE ON FUNCTION community_clips.publication_use_gate(text,uuid) TO deadlock;
 END IF;
END $$;
-- Task creation is not a deletion or a legal decision. Never automatically delete
-- an external video, including a video currently reported as private.
CREATE FUNCTION community_clips.publication_fence_task() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.lease_generation>OLD.lease_generation AND NEW.state IN ('cancelled','uncertain') THEN
   IF NEW.video_id IS NOT NULL AND (
       NOT EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id AND enabled)
       OR EXISTS(SELECT 1 FROM community_clips.publication_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
         JOIN community_clips.effective_grants a USING(guild_id,grant_id)
         WHERE i.guild_id=NEW.guild_id AND i.publication_id=NEW.publication_id AND (c.rights<>'active' OR a.status<>'active'))
       OR EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.guild_id=NEW.guild_id AND d.publication_id=NEW.publication_id AND d.consumer='publisher')
     ) THEN
     INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility)
       VALUES(NEW.guild_id,NEW.publication_id,NEW.video_id,'publication_fenced',NULL) ON CONFLICT DO NOTHING;
   END IF;
   IF OLD.state NOT IN ('cancelled','uncertain') THEN
     INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code)
       VALUES(NEW.guild_id,gen_random_uuid(),NEW.publication_id,'publication_fenced');
   END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER publication_fence_task AFTER UPDATE ON community_clips.publications
 FOR EACH ROW EXECUTE FUNCTION community_clips.publication_fence_task();
-- A staged video with a known identity is not a confirmed cancellation.
CREATE FUNCTION community_clips.publication_fence_state() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.state='cancelled' AND OLD.state<>'cancelled' AND NEW.video_id IS NOT NULL THEN NEW.state:='uncertain'; END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER publication_fence_state BEFORE UPDATE ON community_clips.publications
 FOR EACH ROW EXECUTE FUNCTION community_clips.publication_fence_state();
-- Includes already-public publications, which the original revocation trigger
-- intentionally leaves in their historical state.
CREATE FUNCTION community_clips.publication_clip_takedown() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF OLD.rights IN ('active','pending') AND NEW.rights NOT IN ('active','pending') THEN
   INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility)
   SELECT p.guild_id,p.publication_id,p.video_id,'clip_rights_lost',
     CASE WHEN p.state IN ('public','private') THEN p.privacy ELSE NULL END
   FROM community_clips.publications p JOIN community_clips.publication_items i USING(guild_id,publication_id)
   WHERE p.guild_id=NEW.guild_id AND i.clip_id=NEW.clip_id AND p.video_id IS NOT NULL
   ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER publication_clip_takedown AFTER UPDATE OF rights ON community_clips.guild_clips
 FOR EACH ROW EXECUTE FUNCTION community_clips.publication_clip_takedown();
CREATE FUNCTION community_clips.publication_erasure_takedown() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 IF NEW.consumer='publisher' THEN
   INSERT INTO community_clips.publication_takedowns(guild_id,publication_id,video_id,reason_code,visibility)
   SELECT p.guild_id,p.publication_id,p.video_id,'erasure_requested',
     CASE WHEN p.state IN ('private','public') THEN p.privacy ELSE NULL END
   FROM community_clips.publications p
   WHERE p.guild_id=NEW.guild_id AND p.publication_id=NEW.publication_id AND p.video_id IS NOT NULL
   ON CONFLICT DO NOTHING;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER publication_erasure_takedown AFTER INSERT ON community_clips.privacy_deliveries
 FOR EACH ROW EXECUTE FUNCTION community_clips.publication_erasure_takedown();
-- Registry: video references can identify a creator indirectly; policy remains open.
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community_clips','publication_lease_history','token_hash','content_hash','retain_audit','retain_hash_only','dl-community-clips','generation-bound evidence proof; never raw token'),
 ('community_clips','publication_evidence','video_id','domain_id','retain_audit','manual_review','dl-community-clips','remote effect evidence pending incident and retention policy'),
 ('community_clips','publication_takedowns','video_id','domain_id','retain_audit','manual_review','dl-community-clips','remote removal task pending legal policy');
REVOKE ALL ON community_clips.publication_lease_history,community_clips.publication_evidence,community_clips.publication_quarantines,community_clips.publication_takedowns FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.remember_publication_lease(),community_clips.publication_fence_task(),community_clips.publication_fence_state(),community_clips.publication_clip_takedown(),community_clips.publication_erasure_takedown() FROM PUBLIC;
DO $$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
   GRANT SELECT,INSERT,UPDATE ON community_clips.publication_lease_history TO deadlock;
   GRANT SELECT,INSERT ON community_clips.publication_evidence,community_clips.publication_quarantines,community_clips.publication_takedowns TO deadlock;
   GRANT EXECUTE ON FUNCTION community_clips.remember_publication_lease(),community_clips.publication_fence_task(),community_clips.publication_fence_state(),community_clips.publication_clip_takedown(),community_clips.publication_erasure_takedown() TO deadlock;
 END IF;
END $$;
