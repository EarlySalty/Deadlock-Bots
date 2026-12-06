-- Additive, inactive until explicitly configured. No legacy clip migration.
CREATE SCHEMA community_clips;
CREATE TABLE community_clips.guild_settings (
 guild_id text PRIMARY KEY CHECK (guild_id ~ '^[1-9][0-9]{0,19}$'),
 enabled boolean NOT NULL DEFAULT false,
 owner_id text NOT NULL, moderator_role_id text, cutter_role_id text,
 current_license_version text, target_channels text[] NOT NULL DEFAULT '{}',
 revision bigint NOT NULL DEFAULT 1 CHECK (revision >= 0)
);
CREATE TABLE community_clips.license_versions (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 version text NOT NULL, wording text NOT NULL CHECK (length(wording)>0),
 wording_hash bytea NOT NULL CHECK (wording_hash=sha256(convert_to(wording,'UTF8'))),
 approved_at timestamptz, PRIMARY KEY (guild_id,version)
);
ALTER TABLE community_clips.guild_settings ADD FOREIGN KEY (guild_id,current_license_version)
 REFERENCES community_clips.license_versions(guild_id,version);
CREATE TABLE community_clips.grant_events (
 guild_id text NOT NULL, event_id uuid NOT NULL, grant_id uuid NOT NULL,
 kind text NOT NULL CHECK(kind IN ('grant','revoke')),
 creator_id text NOT NULL, actor_id text NOT NULL,
 mode text NOT NULL CHECK(mode IN ('manual','auto')), license_version text NOT NULL,
 effective_from timestamptz NOT NULL, history_from timestamptz,
 occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 revision bigint NOT NULL CHECK ((kind='grant' AND revision=1) OR (kind='revoke' AND revision=2)),
 idempotency_key text NOT NULL, scope_source_id text, PRIMARY KEY(guild_id,event_id),
 UNIQUE(guild_id,grant_id,revision), UNIQUE(guild_id,actor_id,idempotency_key),
 FOREIGN KEY(guild_id,license_version) REFERENCES community_clips.license_versions,
 CHECK(history_from IS NULL OR history_from<=effective_from)
);
CREATE TABLE community_clips.effective_grants (
 guild_id text NOT NULL, grant_id uuid NOT NULL, creator_id text NOT NULL,
 mode text NOT NULL CHECK(mode IN ('manual','auto')), license_version text NOT NULL,
 effective_from timestamptz NOT NULL, history_from timestamptz,
 status text NOT NULL CHECK(status IN ('active','revoked')), revision bigint NOT NULL, scope_source_id text,
 PRIMARY KEY(guild_id,grant_id),
 FOREIGN KEY(guild_id,grant_id,revision) REFERENCES community_clips.grant_events(guild_id,grant_id,revision)
);
CREATE UNIQUE INDEX community_clip_active_grant ON community_clips.effective_grants(guild_id,creator_id,mode) WHERE status='active' AND scope_source_id IS NULL;
CREATE FUNCTION community_clips.immutable() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'immutable community clip evidence' USING ERRCODE='23514'; END $$;
CREATE TRIGGER immutable_license BEFORE UPDATE OR DELETE ON community_clips.license_versions
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_grant BEFORE UPDATE OR DELETE ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
-- Sources tenant scoped intentionally: no cross-guild metadata leakage.
CREATE TABLE community_clips.sources (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 provider text NOT NULL, source_id text NOT NULL, broadcaster_id text,
 game_id text, created_at timestamptz NOT NULL, title text NOT NULL,
 source_uri text, width integer CHECK(width>0), height integer CHECK(height>0),
 duration_ms bigint CHECK(duration_ms>0), checksum text, blob_ref text,
 PRIMARY KEY(guild_id,provider,source_id)
);
CREATE TABLE community_clips.guild_clips (
 guild_id text NOT NULL, clip_id uuid NOT NULL, provider text NOT NULL, source_id text NOT NULL,
 grant_id uuid NOT NULL, credit_snapshot jsonb NOT NULL, submission jsonb,
 rights text NOT NULL CHECK(rights IN ('pending','active','revoked','blocked')),
 editorial text NOT NULL CHECK(editorial IN ('inbox','saved','selected','rejected','used')),
 asset text NOT NULL CHECK(asset IN ('metadata','fetching','ready','failed','archived','deleted')),
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>=0),
 PRIMARY KEY(guild_id,clip_id), UNIQUE(guild_id,provider,source_id), UNIQUE(guild_id,clip_id,grant_id),
 FOREIGN KEY(guild_id,provider,source_id) REFERENCES community_clips.sources,
 FOREIGN KEY(guild_id,grant_id) REFERENCES community_clips.effective_grants
);
CREATE TABLE community_clips.projects (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, project_id uuid NOT NULL,
 title text NOT NULL, state text NOT NULL CHECK(state IN ('draft','preparing','editing','review','ready','publishing','published','blocked')),
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>=0), PRIMARY KEY(guild_id,project_id)
);
CREATE TABLE community_clips.project_items (
 guild_id text NOT NULL, item_id uuid NOT NULL, project_id uuid NOT NULL, clip_id uuid NOT NULL,
 position integer NOT NULL CHECK(position>0), note text NOT NULL DEFAULT '', included boolean NOT NULL DEFAULT true,
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>=0), PRIMARY KEY(guild_id,item_id),
 UNIQUE(guild_id,project_id,position) DEFERRABLE INITIALLY IMMEDIATE,
 FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects,
 FOREIGN KEY(guild_id,clip_id) REFERENCES community_clips.guild_clips
);
CREATE TABLE community_clips.exports (
 guild_id text NOT NULL, export_id uuid NOT NULL, project_id uuid NOT NULL,
 manifest_hash text NOT NULL CHECK(manifest_hash ~ '^[0-9a-f]{64}$'),
 revision bigint NOT NULL CHECK(revision>=0), expires_at timestamptz NOT NULL,
 blocked boolean NOT NULL DEFAULT false, PRIMARY KEY(guild_id,export_id),
 FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects
);
CREATE TABLE community_clips.publications (
 guild_id text NOT NULL, publication_id uuid NOT NULL, project_id uuid NOT NULL,
 manifest_hash text NOT NULL CHECK(manifest_hash ~ '^[0-9a-f]{64}$'),
 target_channel_ref text NOT NULL, platform text NOT NULL DEFAULT 'youtube',
 state text NOT NULL CHECK(state IN ('queued','uploading','processing','private','ready_to_publish','public','failed','uncertain','cancelled')),
 video_id text, public_url text, privacy text NOT NULL DEFAULT 'private',
 idempotency_key text NOT NULL, lease_generation bigint NOT NULL DEFAULT 0,
 PRIMARY KEY(guild_id,publication_id), UNIQUE(guild_id,idempotency_key),
 UNIQUE(platform,target_channel_ref,video_id), FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects
);
CREATE TABLE community_clips.publication_items (
 guild_id text NOT NULL, publication_id uuid NOT NULL, clip_id uuid NOT NULL, grant_id uuid NOT NULL,
 position integer NOT NULL CHECK(position>0), credit_snapshot jsonb NOT NULL,
 grant_revision bigint NOT NULL, PRIMARY KEY(guild_id,publication_id,position),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 FOREIGN KEY(guild_id,clip_id,grant_id) REFERENCES community_clips.guild_clips(guild_id,clip_id,grant_id),
 FOREIGN KEY(guild_id,grant_id,grant_revision) REFERENCES community_clips.grant_events(guild_id,grant_id,revision)
);
CREATE TRIGGER immutable_publication_items BEFORE UPDATE OR DELETE ON community_clips.publication_items
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TABLE community_clips.outbox (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, event_id uuid NOT NULL,
 request_id text NOT NULL, event_type text NOT NULL, payload jsonb NOT NULL,
 occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(), not_before timestamptz NOT NULL DEFAULT now(),
 attempts integer NOT NULL DEFAULT 0, lease_generation bigint NOT NULL DEFAULT 0,
 lease_until timestamptz, delivered_at timestamptz, dead_letter boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,event_id)
);
CREATE INDEX community_clip_outbox_pending ON community_clips.outbox(guild_id,not_before) WHERE delivered_at IS NULL AND NOT dead_letter;
CREATE TABLE community_clips.delivery_log (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, event_id uuid NOT NULL,
 consumer text NOT NULL, received_at timestamptz NOT NULL DEFAULT now(),
 PRIMARY KEY(guild_id,event_id,consumer)
);
CREATE TABLE community_clips.command_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, actor_id text NOT NULL,
 idempotency_key text NOT NULL, operation text NOT NULL, subject_id uuid NOT NULL,
 expected_revision bigint NOT NULL, result_revision bigint NOT NULL,
 PRIMARY KEY(guild_id,actor_id,idempotency_key)
);
CREATE TABLE community_clips.audit (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings, audit_id uuid NOT NULL,
 actor_id text NOT NULL, action text NOT NULL, subject_id uuid NOT NULL,
 occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(), PRIMARY KEY(guild_id,audit_id)
);
CREATE TRIGGER immutable_audit BEFORE UPDATE OR DELETE ON community_clips.audit
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TABLE community_clips.rights_incidents (
 guild_id text NOT NULL, incident_id uuid NOT NULL, publication_id uuid NOT NULL,
 reason_code text NOT NULL, resolved_at timestamptz, PRIMARY KEY(guild_id,incident_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications
);
-- All rights-changing writes and gates must acquire the same guild row first.
-- Append and projection are in one transaction; a revoke invalidates unpublished use.
CREATE FUNCTION community_clips.apply_grant_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE g community_clips.effective_grants%ROWTYPE;
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id FOR UPDATE;
 IF NEW.kind='grant' THEN
   IF NOT EXISTS (SELECT 1 FROM community_clips.guild_settings s JOIN community_clips.license_versions l
     ON (l.guild_id,l.version)=(s.guild_id,s.current_license_version)
     WHERE s.guild_id=NEW.guild_id AND s.enabled AND l.approved_at IS NOT NULL AND l.version=NEW.license_version)
   THEN RAISE EXCEPTION 'license not approved/current' USING ERRCODE='23514'; END IF;
   INSERT INTO community_clips.effective_grants(guild_id,grant_id,creator_id,mode,license_version,effective_from,history_from,status,revision,scope_source_id) VALUES (NEW.guild_id,NEW.grant_id,NEW.creator_id,NEW.mode,
     NEW.license_version,NEW.effective_from,NEW.history_from,'active',1,NEW.scope_source_id);
 ELSE
   SELECT * INTO g FROM community_clips.effective_grants WHERE guild_id=NEW.guild_id AND grant_id=NEW.grant_id;
   IF NOT FOUND OR g.status<>'active' OR (g.creator_id,g.mode,g.license_version,g.effective_from,g.history_from,g.scope_source_id)
     IS DISTINCT FROM (NEW.creator_id,NEW.mode,NEW.license_version,NEW.effective_from,NEW.history_from,NEW.scope_source_id)
   THEN RAISE EXCEPTION 'invalid revoke' USING ERRCODE='23514'; END IF;
   UPDATE community_clips.effective_grants SET status='revoked',revision=2 WHERE guild_id=NEW.guild_id AND grant_id=NEW.grant_id;
   UPDATE community_clips.guild_clips SET rights='revoked',revision=revision+1
     WHERE guild_id=NEW.guild_id AND grant_id=NEW.grant_id AND rights IN ('active','pending');
   UPDATE community_clips.projects p SET state='blocked',revision=revision+1
     WHERE p.guild_id=NEW.guild_id AND p.state NOT IN ('published','blocked') AND EXISTS
     (SELECT 1 FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id)
      WHERE i.guild_id=p.guild_id AND i.project_id=p.project_id AND i.included AND c.grant_id=NEW.grant_id);
   -- Conservatively invalidate every outstanding export in this guild: snapshot items may have since changed.
   UPDATE community_clips.exports SET blocked=true WHERE guild_id=NEW.guild_id AND NOT blocked;
   UPDATE community_clips.publications p SET state=CASE WHEN state IN ('uploading','processing','ready_to_publish','uncertain') THEN 'uncertain' ELSE 'cancelled' END,
     lease_generation=lease_generation+1
     WHERE p.guild_id=NEW.guild_id AND p.state NOT IN ('public','failed','cancelled') AND EXISTS
     (SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=p.guild_id AND i.publication_id=p.publication_id AND i.grant_id=NEW.grant_id);
   INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code)
     SELECT p.guild_id,gen_random_uuid(),p.publication_id,'grant_revoked_in_flight' FROM community_clips.publications p
     WHERE p.guild_id=NEW.guild_id AND p.state='uncertain' AND EXISTS
     (SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=p.guild_id AND i.publication_id=p.publication_id AND i.grant_id=NEW.grant_id);
   INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
     SELECT NEW.guild_id,gen_random_uuid(),NEW.event_id::text,'clip.blocked',
      jsonb_build_object('clip_id',clip_id,'reason_code','grant_revoked','revision',revision)
     FROM community_clips.guild_clips WHERE guild_id=NEW.guild_id AND grant_id=NEW.grant_id;
 END IF;
 INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
 VALUES(NEW.guild_id,NEW.event_id,NEW.event_id::text,'grant.changed',
 jsonb_build_object('grant_id',NEW.grant_id,'mode',NEW.mode,'status',CASE WHEN NEW.kind='grant' THEN 'active' ELSE 'revoked' END,'revision',NEW.revision));
 INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id)
 VALUES(NEW.guild_id,NEW.event_id,NEW.actor_id,NEW.kind,NEW.grant_id);
 RETURN NEW;
END $$;
CREATE TRIGGER grant_projection AFTER INSERT ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.apply_grant_event();
-- Durable per-clip withdrawal uses the same guild lock as grant revoke and gates.
-- The application verifies creator ownership / incident role before invoking.
CREATE FUNCTION community_clips.withdraw_clip(g text,c uuid,expected bigint,actor text,req text,blocked boolean)
RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE next_rev bigint; target_rights text;
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 target_rights := CASE WHEN blocked THEN 'blocked' ELSE 'revoked' END;
 UPDATE community_clips.guild_clips SET rights=target_rights, revision=revision+1
 WHERE guild_id=g AND clip_id=c AND revision=expected AND rights IN ('active','pending')
 RETURNING revision INTO next_rev;
 IF NOT FOUND THEN RETURN NULL; END IF;
 UPDATE community_clips.projects p SET state='blocked',revision=revision+1 WHERE p.guild_id=g AND p.state NOT IN ('published','blocked')
 AND EXISTS (SELECT 1 FROM community_clips.project_items i WHERE i.guild_id=g AND i.project_id=p.project_id AND i.clip_id=c AND i.included);
 UPDATE community_clips.exports SET blocked=true WHERE guild_id=g AND NOT community_clips.exports.blocked;
 UPDATE community_clips.publications p SET state=CASE WHEN state IN ('uploading','processing','ready_to_publish','uncertain') THEN 'uncertain' ELSE 'cancelled' END,lease_generation=lease_generation+1
 WHERE p.guild_id=g AND p.state NOT IN ('public','failed','cancelled')
 AND EXISTS (SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=g AND i.publication_id=p.publication_id AND i.clip_id=c);
 INSERT INTO community_clips.rights_incidents(guild_id,incident_id,publication_id,reason_code)
 SELECT g,gen_random_uuid(),p.publication_id,'clip_withdrawn_in_flight' FROM community_clips.publications p
 WHERE p.guild_id=g AND p.state='uncertain'
 AND EXISTS (SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=g AND i.publication_id=p.publication_id AND i.clip_id=c);
 INSERT INTO community_clips.outbox(guild_id,event_id,request_id,event_type,payload)
 VALUES(g,gen_random_uuid(),req,'clip.blocked',jsonb_build_object('clip_id',c,'reason_code',target_rights,'revision',next_rev));
 INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id)
 VALUES(g,gen_random_uuid(),actor,target_rights,c);
 RETURN next_rev;
END $$;
-- Lease a single pending event per transaction. Expired leases may be reclaimed;
-- generation fences stale acknowledgements. Consumer receipt + effect must commit together.
CREATE FUNCTION community_clips.claim_outbox(g text,lease_seconds integer)
RETURNS SETOF community_clips.outbox LANGUAGE sql AS $$
 UPDATE community_clips.outbox o SET lease_generation=o.lease_generation+1,
 lease_until=clock_timestamp()+make_interval(secs=>lease_seconds),attempts=o.attempts+1
 WHERE (o.guild_id,o.event_id) IN (
 SELECT x.guild_id,x.event_id FROM community_clips.outbox x
 WHERE x.guild_id=g AND x.delivered_at IS NULL AND NOT x.dead_letter AND x.not_before<=clock_timestamp()
 AND EXISTS(SELECT 1 FROM community_clips.guild_settings s WHERE s.guild_id=g AND s.enabled)
 AND (x.lease_until IS NULL OR x.lease_until<=clock_timestamp()) AND lease_seconds BETWEEN 1 AND 300
 ORDER BY x.not_before,x.event_id FOR UPDATE SKIP LOCKED LIMIT 1)
 RETURNING o.*;
$$;
CREATE FUNCTION community_clips.ack_outbox(g text,e uuid,generation bigint)
RETURNS boolean LANGUAGE sql AS $$
 WITH done AS (UPDATE community_clips.outbox SET delivered_at=clock_timestamp(),lease_until=NULL
 WHERE guild_id=g AND event_id=e AND lease_generation=generation AND lease_until>clock_timestamp()
 AND delivered_at IS NULL AND NOT dead_letter RETURNING 1)
 SELECT EXISTS(SELECT 1 FROM done);
$$;
CREATE FUNCTION community_clips.retry_outbox(g text,e uuid,generation bigint)
RETURNS boolean LANGUAGE sql AS $$
 WITH done AS (UPDATE community_clips.outbox SET lease_until=NULL,
 not_before=clock_timestamp()+make_interval(secs=>least(3600, power(2,least(attempts,11))::integer)+floor(random()*10)::integer),
 dead_letter=(attempts>=10)
 WHERE guild_id=g AND event_id=e AND lease_generation=generation AND lease_until>clock_timestamp()
 AND delivered_at IS NULL AND NOT dead_letter RETURNING 1)
 SELECT EXISTS(SELECT 1 FROM done);
$$;
-- A transaction must retain this lock through intent persistence, never through external HTTP.
CREATE FUNCTION community_clips.project_use_gate(g text,p uuid,expected bigint) RETURNS boolean LANGUAGE plpgsql AS $$
BEGIN
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 RETURN EXISTS (SELECT 1 FROM community_clips.projects WHERE guild_id=g AND project_id=p AND revision=expected AND state NOT IN ('blocked','published'))
 AND EXISTS (SELECT 1 FROM community_clips.project_items WHERE guild_id=g AND project_id=p AND included)
 AND NOT EXISTS (
 SELECT 1 FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id)
 JOIN community_clips.effective_grants a USING(guild_id,grant_id)
 JOIN community_clips.sources s USING(guild_id,provider,source_id)
 WHERE i.guild_id=g AND i.project_id=p AND i.included AND
 (c.rights<>'active' OR c.asset<>'ready' OR a.status<>'active' OR s.game_id IS DISTINCT FROM '2132205352'
 OR s.width IS NULL OR s.height IS NULL OR least(s.width,s.height)<720 OR greatest(s.width,s.height)<1280));
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
SELECT 'community_clips',t,c,k,r,e,'dl-community-clips','Community clip rights and editorial data; review legal retention before launch'
FROM (VALUES
 ('guild_settings','owner_id','user_id','retain_operational','manual_review'),
 ('grant_events','creator_id','user_id','retain_audit','manual_review'),
 ('grant_events','actor_id','user_id','retain_audit','manual_review'),
 ('effective_grants','creator_id','user_id','retain_operational','manual_review'),
 ('sources','broadcaster_id','user_id','expire_with_domain','manual_review'),
 ('sources','title','free_text','expire_with_domain','manual_review'),
 ('sources','source_uri','free_text','expire_with_domain','manual_review'),
 ('guild_clips','credit_snapshot','json_payload','expire_with_domain','manual_review'),
 ('guild_clips','submission','json_payload','expire_with_domain','manual_review'),
 ('projects','title','free_text','expire_with_domain','manual_review'),
 ('project_items','note','free_text','expire_with_domain','manual_review'),
 ('publication_items','credit_snapshot','json_payload','retain_audit','manual_review'),
 ('outbox','payload','json_payload','expire_with_domain','manual_review'),
 ('audit','actor_id','user_id','retain_audit','manual_review'),
 ('command_receipts','actor_id','user_id','expire_with_domain','manual_review')
) AS fields(t,c,k,r,e);
