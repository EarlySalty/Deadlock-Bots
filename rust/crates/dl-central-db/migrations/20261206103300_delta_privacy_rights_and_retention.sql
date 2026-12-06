-- No approval or feature activation is manufactured by this migration.
CREATE TABLE community_clips.grant_attestation_policies (
 guild_id text NOT NULL,
 license_version text NOT NULL,
 revision bigint NOT NULL CHECK(revision>0),
 wording_hash bytea NOT NULL CHECK(octet_length(wording_hash)=32),
 approved_at timestamptz,
 revoked_at timestamptz,
 active boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,license_version,revision),
 FOREIGN KEY(guild_id,license_version) REFERENCES community_clips.license_versions(guild_id,version),
 CHECK(NOT active OR (approved_at IS NOT NULL AND revoked_at IS NULL))
);
CREATE UNIQUE INDEX grant_one_active_attestation_policy ON community_clips.grant_attestation_policies(guild_id) WHERE active;
CREATE TABLE community_clips.grant_attestations (
 guild_id text NOT NULL, event_id uuid NOT NULL,
 license_version text NOT NULL, policy_revision bigint NOT NULL,
 wording_hash bytea NOT NULL CHECK(octet_length(wording_hash)=32),
 adult_confirmed boolean NOT NULL CHECK(adult_confirmed),
 rights_confirmed boolean NOT NULL CHECK(rights_confirmed),
 third_party_cleared boolean NOT NULL CHECK(third_party_cleared),
 music_cleared boolean NOT NULL CHECK(music_cleared),
 scope_confirmed boolean NOT NULL CHECK(scope_confirmed),
 accepted_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 fingerprint bytea NOT NULL CHECK(octet_length(fingerprint)=32),
 PRIMARY KEY(guild_id,event_id),
 FOREIGN KEY(guild_id,event_id) REFERENCES community_clips.grant_events(guild_id,event_id),
 FOREIGN KEY(guild_id,license_version,policy_revision)
 REFERENCES community_clips.grant_attestation_policies(guild_id,license_version,revision)
);
CREATE TRIGGER immutable_grant_attestation BEFORE UPDATE OR DELETE ON community_clips.grant_attestations
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();

-- Restore remains blocked until the independently verified recovery barrier
-- has been opened by an authorized migrator/operator, never by ordinary UI.
CREATE TABLE community_clips.privacy_restore_fence (
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 restore_id uuid NOT NULL DEFAULT gen_random_uuid(),
 blocked boolean NOT NULL DEFAULT true,
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>0),
 required_through bigint NOT NULL DEFAULT 0 CHECK(required_through>=0),
 verified_through bigint NOT NULL DEFAULT 0 CHECK(verified_through>=0),
 verified_at timestamptz,
 CHECK(blocked OR (verified_at IS NOT NULL AND verified_through>=required_through))
);
INSERT INTO community_clips.privacy_restore_fence DEFAULT VALUES;
CREATE FUNCTION community_clips.privacy_restore_ready() RETURNS boolean
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $$
 SELECT COALESCE((SELECT NOT blocked AND verified_at IS NOT NULL AND verified_through>=required_through
 FROM community_clips.privacy_restore_fence WHERE singleton),false)
$$;

-- Only new grants are constrained. Existing events are not rewritten or
-- retroactively attested. Old binaries cannot create unattested new grants;
-- revoke/erasure are intentionally exempt during coordinated expand.
CREATE FUNCTION community_clips.require_new_grant_attestation() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $$
BEGIN
 IF NEW.kind='grant' AND (NOT community_clips.privacy_restore_ready() OR NOT EXISTS(
   SELECT 1 FROM community_clips.grant_attestations a
   JOIN community_clips.grant_attestation_policies p ON
    (p.guild_id,p.license_version,p.revision)=(a.guild_id,a.license_version,a.policy_revision)
   JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(p.guild_id,p.license_version)
   WHERE (a.guild_id,a.event_id)=(NEW.guild_id,NEW.event_id)
    AND a.license_version=NEW.license_version AND a.wording_hash=p.wording_hash
    AND a.wording_hash=l.wording_hash AND l.approved_at IS NOT NULL
    AND p.active AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL
    AND EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence x WHERE (x.guild_id,x.event_id)=(a.guild_id,a.event_id))
    AND EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence x WHERE (x.guild_id,x.event_id)=(a.guild_id,a.event_id))
 )) THEN RAISE EXCEPTION 'approved grant evidence required' USING ERRCODE='23514'; END IF;
 RETURN NULL;
END
$$;
CREATE CONSTRAINT TRIGGER grant_attestation_required AFTER INSERT ON community_clips.grant_events
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION community_clips.require_new_grant_attestation();

CREATE FUNCTION community_clips.grant_attestation_ok(g text,gr uuid) RETURNS boolean
 LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 SELECT community_clips.privacy_restore_ready() AND EXISTS(
 SELECT 1 FROM community_clips.effective_grants x
 JOIN community_clips.grant_events e ON (e.guild_id,e.grant_id)=(x.guild_id,x.grant_id) AND e.kind='grant'
 JOIN community_clips.grant_attestations a ON (a.guild_id,a.event_id)=(e.guild_id,e.event_id)
 JOIN community_clips.grant_attestation_policies p ON (p.guild_id,p.license_version,p.revision)=(a.guild_id,a.license_version,a.policy_revision)
 JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(p.guild_id,p.license_version)
 WHERE x.guild_id=g AND x.grant_id=gr AND x.status='active' AND x.license_version=a.license_version
 AND p.approved_at IS NOT NULL AND p.revoked_at IS NULL AND l.approved_at IS NOT NULL
 AND a.wording_hash=p.wording_hash AND p.wording_hash=l.wording_hash
 AND EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence y WHERE (y.guild_id,y.event_id)=(e.guild_id,e.event_id))
 AND EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence y WHERE (y.guild_id,y.event_id)=(e.guild_id,e.event_id))
 )
$$;

-- O4 values are fixed in the policy evaluator; start points, project review
-- period and Legal hold approval are not silently assumed.
CREATE TABLE community_clips.retention_policies (
 revision bigint PRIMARY KEY CHECK(revision>0),
 approved_at timestamptz,
 active boolean NOT NULL DEFAULT false,
 unpublished_from_submission boolean NOT NULL DEFAULT false,
 export_from_creation boolean NOT NULL DEFAULT false,
final_from_public boolean NOT NULL DEFAULT false,
 project_from_completion boolean NOT NULL DEFAULT false,
 backup_from_creation boolean NOT NULL DEFAULT false,
 receipt_from_full_ack boolean NOT NULL DEFAULT false,
 project_review_days integer CHECK(project_review_days BETWEEN 1 AND 90),
 CHECK(NOT active OR (approved_at IS NOT NULL AND project_review_days IS NOT NULL
 AND unpublished_from_submission AND export_from_creation AND final_from_public
 AND project_from_completion AND backup_from_creation AND receipt_from_full_ack))
);
CREATE UNIQUE INDEX retention_one_active ON community_clips.retention_policies(active) WHERE active;
CREATE TABLE community_clips.retention_holds (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 object_kind text NOT NULL CHECK(object_kind IN ('original','zip','final','project','backup','actor_evidence','creator_evidence','deletion_receipt')),
 object_ref text NOT NULL CHECK(length(object_ref) BETWEEN 1 AND 200),
 revision bigint NOT NULL CHECK(revision>0),
 reason_code text NOT NULL CHECK(reason_code IN ('legal_claim','regulatory_hold','incident_evidence')),
 approved_at timestamptz NOT NULL, review_at timestamptz NOT NULL, expires_at timestamptz NOT NULL,
 PRIMARY KEY(guild_id,object_kind,object_ref),
 CHECK(approved_at<review_at AND review_at<=expires_at)
);

REVOKE ALL ON community_clips.grant_attestation_policies,community_clips.grant_attestations,
 community_clips.privacy_restore_fence,community_clips.retention_policies,community_clips.retention_holds FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.privacy_restore_ready(),
 community_clips.require_new_grant_attestation(),community_clips.grant_attestation_ok(text,uuid) FROM PUBLIC;
DO $roles$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.grant_attestation_policies,community_clips.retention_policies,
   community_clips.retention_holds TO deadlock;
  GRANT SELECT,INSERT ON community_clips.grant_attestations TO deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.privacy_restore_ready(),
   community_clips.grant_attestation_ok(text,uuid) TO deadlock;
 END IF;
END
$roles$;

-- Erasing the submitting actor alone must not manufacture a creator revocation.
-- Existing source/broadcaster and creator safety fences remain in place.
CREATE OR REPLACE FUNCTION community_clips.erase_identity_v1(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE g text; a community_clips.effective_grants%ROWTYPE; digest bytea; cnt bigint:=0;
BEGIN
 IF subject !~ '^(discord|twitch):[1-9][0-9]{0,19}$' THEN RAISE EXCEPTION 'invalid erasure identity' USING ERRCODE='22023'; END IF;
 PERFORM community_clips.lock_privacy_fence();
 digest:=community_clips.subject_hash(subject);
 INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(digest) ON CONFLICT DO NOTHING;
 -- Deterministic lock order across tenants; same transaction as existing
 -- account erasure, before linked Twitch identity is removed.
 FOR g IN SELECT guild_id FROM community_clips.guild_settings ORDER BY guild_id FOR UPDATE LOOP
   INSERT INTO community_clips.erasure_blocks(guild_id,subject_hash) VALUES(g,digest) ON CONFLICT DO NOTHING;
   IF EXISTS(SELECT 1 FROM community_clips.grant_events WHERE guild_id=g AND (creator_id=subject OR actor_id=subject))
   OR EXISTS(SELECT 1 FROM community_clips.audit WHERE guild_id=g AND actor_id=subject)
   OR EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=g AND 'discord:'||owner_id=subject)
   THEN
     INSERT INTO community_clips.erasure_review(guild_id,subject_hash) VALUES(g,digest) ON CONFLICT DO NOTHING;
   END IF;
   FOR a IN SELECT x.* FROM community_clips.effective_grants x WHERE x.guild_id=g AND x.status='active'
    AND x.creator_id=subject LOOP
     INSERT INTO community_clips.grant_events(guild_id,event_id,grant_id,kind,creator_id,actor_id,mode,license_version,effective_from,history_from,revision,idempotency_key,scope_source_id)
     VALUES(g,gen_random_uuid(),a.grant_id,'revoke',a.creator_id,'system:privacy',a.mode,a.license_version,a.effective_from,a.history_from,2,'erasure:'||a.grant_id::text,a.scope_source_id);
     cnt:=cnt+1;
   END LOOP;
   -- Stop access even for a previously revoked source. No raw original blob
   -- deletion here: E must check shared refs and leases.
   UPDATE community_clips.guild_clips c SET credit_snapshot=jsonb_build_object('name','[redacted]','platform',c.provider,'profile_url',NULL),
     submission=NULL,revision=c.revision+1
   FROM community_clips.effective_grants x WHERE c.guild_id=g AND (c.guild_id,c.grant_id)=(x.guild_id,x.grant_id) AND x.creator_id=subject;
   UPDATE community_clips.sources s SET broadcaster_id=NULL,title='[redacted]',source_uri=NULL
   WHERE s.guild_id=g AND subject='twitch:'||s.broadcaster_id;
   UPDATE community_clips.outbox o SET payload='{}'::jsonb,dead_letter=true,lease_generation=lease_generation+1,lease_until=NULL
   WHERE o.guild_id=g AND (o.payload->>'creator_id'=subject OR (o.event_type='source.upserted' AND 'twitch:'||(o.payload->>'broadcaster_id')=subject));
   -- Any current export potentially included the affected evidence, hence
   -- conservative invalidation. Do not remove immutable public evidence.
   UPDATE community_clips.exports x SET manifest=NULL,blocked=true
   WHERE x.guild_id=g AND x.manifest IS NOT NULL AND EXISTS(SELECT 1 FROM jsonb_array_elements(x.manifest->'items') i
     JOIN community_clips.effective_grants a2 ON a2.guild_id=g AND a2.grant_id::text=i->>'grant_id' WHERE a2.creator_id=subject);
   DELETE FROM community_clips.editorial_receipts r WHERE r.guild_id=g AND (r.actor_id=subject OR EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a2 USING(guild_id,grant_id)
     WHERE c.guild_id=g AND a2.creator_id=subject AND r.result::text LIKE '%'||c.clip_id::text||'%'));
   DELETE FROM community_clips.command_receipts WHERE guild_id=g AND actor_id=subject;
   UPDATE community_clips.submission_intents SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp() WHERE guild_id=g AND (actor_id=subject OR creator_id=subject) AND consumed_at IS NULL AND cancelled_at IS NULL;
   DELETE FROM community_clips.creator_eligibility WHERE guild_id=g AND creator_id=subject;
   UPDATE community_clips.effective_grants SET creator_id='erased:'||encode(digest,'hex') WHERE guild_id=g AND creator_id=subject AND status='revoked';
   UPDATE community_clips.guild_settings SET enabled=false,owner_id='0',revision=revision+1 WHERE guild_id=g AND 'discord:'||owner_id=subject;
 END LOOP;
 RETURN cnt;
END $$;

CREATE OR REPLACE FUNCTION community_clips.erase_identity_v2(subject text) RETURNS bigint LANGUAGE plpgsql AS $$
DECLARE digest bytea; g text; affected_clip record; cnt bigint;
BEGIN
 IF subject !~ '^(discord|twitch):[1-9][0-9]{0,19}$' THEN RAISE EXCEPTION 'invalid erasure identity' USING ERRCODE='22023'; END IF;
 PERFORM community_clips.lock_privacy_fence();
 digest:=community_clips.subject_hash(subject);
 INSERT INTO community_clips.erased_subjects(subject_hash) VALUES(digest) ON CONFLICT DO NOTHING;
 FOR g IN SELECT guild_id FROM community_clips.guild_settings ORDER BY guild_id FOR UPDATE LOOP
   IF subject LIKE 'twitch:%' THEN
    INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,subject_id)
      VALUES(g,'twitch',digest,subject) ON CONFLICT DO NOTHING;
   END IF;
INSERT INTO community_clips.privacy_deliveries(guild_id,consumer,subject_hash,publication_id,fence_generation)
    SELECT DISTINCT g,'publisher',digest,p.publication_id,p.lease_generation FROM community_clips.publications p
      JOIN community_clips.publication_items i USING(guild_id,publication_id)
      JOIN community_clips.effective_grants a USING(guild_id,grant_id)
      JOIN community_clips.guild_clips c USING(guild_id,clip_id,grant_id)
      JOIN community_clips.sources s USING(guild_id,provider,source_id)
      WHERE p.guild_id=g AND (a.creator_id=subject OR a.creator_id='erased:'||encode(digest,'hex') OR 'twitch:'||s.broadcaster_id=subject)
      ON CONFLICT DO NOTHING;
   DELETE FROM community_clips.admin_sessions WHERE guild_id=g AND 'discord:'||discord_id=subject;
   -- Third-party submitted material of an erased broadcaster is not usable either.
   FOR affected_clip IN SELECT x.clip_id,x.revision FROM community_clips.guild_clips x JOIN community_clips.sources s USING(guild_id,provider,source_id)
    JOIN community_clips.effective_grants a USING(guild_id,grant_id)
    WHERE x.guild_id=g AND x.rights IN ('active','pending') AND 'twitch:'||s.broadcaster_id=subject AND a.creator_id<>subject LOOP
    PERFORM community_clips.withdraw_clip(g,affected_clip.clip_id,affected_clip.revision,'system:privacy','erasure:'||affected_clip.clip_id::text,true);
   END LOOP;
   UPDATE community_clips.project_items i SET note='',revision=i.revision+1 WHERE i.guild_id=g AND i.note<>'' AND EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id)
       JOIN community_clips.sources s USING(guild_id,provider,source_id)
       WHERE c.guild_id=g AND c.clip_id=i.clip_id AND (a.creator_id=subject OR 'twitch:'||s.broadcaster_id=subject));
   UPDATE community_clips.sources s SET title='[redacted]',source_uri=NULL WHERE s.guild_id=g AND EXISTS(
     SELECT 1 FROM community_clips.guild_clips c JOIN community_clips.effective_grants a USING(guild_id,grant_id)
       WHERE c.guild_id=s.guild_id AND c.provider=s.provider AND c.source_id=s.source_id AND a.creator_id=subject);
   -- Fence unresolved recipient effects. Keep evidence for restricted legal review; never compensate blindly.
   UPDATE community_clips.discord_effects d SET state=CASE WHEN d.state='sending' OR d.state='uncertain' THEN 'uncertain' ELSE 'skipped' END,
     generation=d.generation+1,lease_until=clock_timestamp(),updated_at=clock_timestamp()
     WHERE d.guild_id=g AND d.state NOT IN ('sent','skipped') AND
       (d.operation LIKE 'dm:%:'||subject OR ('discord:'||d.target=subject AND d.operation LIKE 'dm:%'));
 END LOOP;
 cnt:=community_clips.erase_identity_v1(subject);
 RETURN cnt;
END $$;

-- Preserve current content/recovery checks; add attestation and restore fencing
-- at the DB authorization boundary (not only at the HTTP handler).
ALTER FUNCTION community_clips.project_use_gate(text,uuid,bigint) RENAME TO project_use_gate_pre_privacy;
CREATE FUNCTION community_clips.project_use_gate(g text,p uuid,expected bigint) RETURNS boolean
LANGUAGE plpgsql AS $$
BEGIN
 RETURN community_clips.privacy_restore_ready()
 AND community_clips.project_use_gate_pre_privacy(g,p,expected)
 AND NOT EXISTS(SELECT 1 FROM community_clips.project_items i
 JOIN community_clips.guild_clips c USING(guild_id,clip_id)
 WHERE i.guild_id=g AND i.project_id=p AND i.included
 AND NOT community_clips.grant_attestation_ok(g,c.grant_id));
END $$;
ALTER FUNCTION community_clips.publication_use_gate(text,uuid) RENAME TO publication_use_gate_pre_privacy;
CREATE FUNCTION community_clips.publication_use_gate(g text,p uuid) RETURNS boolean
LANGUAGE plpgsql AS $$
BEGIN
 RETURN community_clips.privacy_restore_ready()
 AND community_clips.publication_use_gate_pre_privacy(g,p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=g AND i.publication_id=p
 AND NOT community_clips.grant_attestation_ok(g,i.grant_id));
END $$;
ALTER FUNCTION community_clips.publication_terminal_recovery_gate(text,uuid) RENAME TO publication_terminal_recovery_gate_pre_privacy;
CREATE FUNCTION community_clips.publication_terminal_recovery_gate(g text,p uuid) RETURNS boolean
LANGUAGE sql AS $$
 SELECT community_clips.privacy_restore_ready()
 AND community_clips.publication_terminal_recovery_gate_pre_privacy(g,p)
 AND NOT EXISTS(SELECT 1 FROM community_clips.publication_items i WHERE i.guild_id=g AND i.publication_id=p
 AND NOT community_clips.grant_attestation_ok(g,i.grant_id))
$$;
REVOKE ALL ON FUNCTION community_clips.project_use_gate(text,uuid,bigint),
 community_clips.publication_use_gate(text,uuid),community_clips.publication_terminal_recovery_gate(text,uuid) FROM PUBLIC;
DO $g$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.project_use_gate(text,uuid,bigint),
 community_clips.publication_use_gate(text,uuid),community_clips.publication_terminal_recovery_gate(text,uuid) TO deadlock;
 END IF;
END $g$;
-- Anchors must be actual observations. Do not assign migration time to
-- historic rows whose submission/completion/deletion time is unknown.
ALTER TABLE community_clips.guild_clips ADD COLUMN submitted_at timestamptz;
ALTER TABLE community_clips.guild_clips ALTER COLUMN submitted_at SET DEFAULT clock_timestamp();
CREATE TABLE community_clips.retention_project_need (
 guild_id text NOT NULL, project_id uuid NOT NULL, clip_id uuid NOT NULL,
 project_revision bigint NOT NULL CHECK(project_revision>0),
 reviewed_at timestamptz NOT NULL, review_until timestamptz NOT NULL,
 PRIMARY KEY(guild_id,project_id,clip_id),
 FOREIGN KEY(guild_id,project_id) REFERENCES community_clips.projects,
 FOREIGN KEY(guild_id,clip_id) REFERENCES community_clips.guild_clips,
 CHECK(review_until>reviewed_at)
);
CREATE TABLE community_clips.retention_observations (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 object_kind text NOT NULL CHECK(object_kind IN ('publication_ended','clip_deleted','project_completed','backup_created','deletion_complete')),
 object_ref text NOT NULL CHECK(length(object_ref) BETWEEN 1 AND 200),
 event_id uuid NOT NULL,
 observed_at timestamptz NOT NULL,
 revision bigint NOT NULL CHECK(revision>0),
 PRIMARY KEY(guild_id,object_kind,object_ref,event_id),
 UNIQUE(guild_id,object_kind,object_ref,revision)
);
REVOKE ALL ON community_clips.retention_project_need,community_clips.retention_observations FROM PUBLIC;
DO $r$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.retention_project_need,community_clips.retention_observations TO deadlock;
 END IF;
END $r$;
-- Only the approved review/observation authority may persist these facts;
-- ordinary editors cannot manufacture the legal anchor or active-project hold.

-- Leaving stops *all* new collection. Prior licensed uses remain valid.
-- Rejoin observations never restore ingest_current. Only a fresh, explicit
-- grant event can do so; duplicate operation keys return the retired grant.
CREATE OR REPLACE FUNCTION community_clips.observe_eligibility(g text,c text,e boolean,observed timestamptz)
RETURNS boolean LANGUAGE plpgsql AS $$
DECLARE changed boolean;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR e IS NULL OR observed IS NULL OR c IS NULL OR observed>clock_timestamp() OR c !~ '^twitch:[1-9][0-9]{0,19}$'
 OR EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(c))
 THEN RETURN false; END IF;
 INSERT INTO community_clips.creator_eligibility(guild_id,creator_id,eligible,observed_at)
 VALUES(g,c,e,observed)
 ON CONFLICT(guild_id,creator_id) DO UPDATE SET eligible=excluded.eligible,
 auto_eligible=community_clips.creator_eligibility.auto_eligible AND excluded.eligible,
 observed_at=excluded.observed_at
 WHERE community_clips.creator_eligibility.observed_at<excluded.observed_at
    OR (community_clips.creator_eligibility.observed_at=excluded.observed_at AND NOT excluded.eligible AND community_clips.creator_eligibility.eligible);
 changed:=FOUND;
 IF changed AND NOT e THEN
   UPDATE community_clips.effective_grants SET ingest_current=false
   WHERE guild_id=g AND creator_id=c AND status='active' AND scope_source_id IS NULL AND ingest_current;
   UPDATE community_clips.submission_intents SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp()
    WHERE guild_id=g AND creator_id=c AND consumed_at IS NULL AND cancelled_at IS NULL;
 END IF;
 RETURN changed;
END $$;

-- A direct SQL ingress caller is subject to the same new rights/restore gate
-- as the service adapter. Keep all existing ingress validation and replay rules.
ALTER FUNCTION community_clips.ingest_twitch(text,uuid,text,uuid,bigint,jsonb,boolean,bytea)
 RENAME TO ingest_twitch_pre_privacy;
CREATE FUNCTION community_clips.ingest_twitch(g text,eid uuid,req text,grant_ref uuid,grant_rev bigint,
 src jsonb,manual boolean,fingerprint bytea) RETURNS jsonb LANGUAGE plpgsql AS $$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled FOR UPDATE;
 IF NOT FOUND OR NOT community_clips.grant_attestation_ok(g,grant_ref)
 THEN RAISE EXCEPTION 'current attested grant required' USING ERRCODE='23514'; END IF;
 RETURN community_clips.ingest_twitch_pre_privacy(g,eid,req,grant_ref,grant_rev,src,manual,fingerprint);
END $$;
-- Keep the delegated original callable only through the checked entry point.
ALTER FUNCTION community_clips.ingest_twitch(text,uuid,text,uuid,bigint,jsonb,boolean,bytea)
 SECURITY DEFINER SET search_path=pg_catalog,pg_temp;
REVOKE ALL ON FUNCTION community_clips.ingest_twitch(text,uuid,text,uuid,bigint,jsonb,boolean,bytea),
 community_clips.ingest_twitch_pre_privacy(text,uuid,text,uuid,bigint,jsonb,boolean,bytea) FROM PUBLIC;
DO $ingress$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 REVOKE ALL ON FUNCTION community_clips.ingest_twitch_pre_privacy(text,uuid,text,uuid,bigint,jsonb,boolean,bytea) FROM deadlock;
 GRANT EXECUTE ON FUNCTION community_clips.ingest_twitch(text,uuid,text,uuid,bigint,jsonb,boolean,bytea) TO deadlock;
 END IF;
END
$ingress$;

-- Cross-service evidence descriptor. B receives a checked event reference,
-- not raw subject identifiers or their keyed lookup tags. No legacy grant is
-- silently upgraded into an attested one.
CREATE FUNCTION community_clips.grant_evidence_descriptor(g text,gr uuid) RETURNS jsonb
 LANGUAGE sql STABLE SET search_path=pg_catalog,pg_temp AS $$
 SELECT jsonb_build_object('version',1,'event_id',e.event_id,
 'policy_revision',a.policy_revision,'wording_hash',encode(a.wording_hash,'hex'),
 'actor_key_version',(SELECT max(x.key_version) FROM community_clips.grant_actor_evidence x WHERE (x.guild_id,x.event_id)=(e.guild_id,e.event_id)),
 'creator_key_version',(SELECT max(x.key_version) FROM community_clips.grant_creator_evidence x WHERE (x.guild_id,x.event_id)=(e.guild_id,e.event_id)))
 FROM community_clips.grant_events e
 JOIN community_clips.grant_attestations a USING(guild_id,event_id)
 WHERE e.guild_id=g AND e.grant_id=gr AND e.kind='grant' AND community_clips.grant_attestation_ok(g,gr)
$$;
REVOKE ALL ON FUNCTION community_clips.grant_evidence_descriptor(text,uuid) FROM PUBLIC;
DO $descriptor$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.grant_evidence_descriptor(text,uuid) TO deadlock;
 END IF;
END
$descriptor$;

-- I2: durable operation intent, independent of E's verified byte receipt.
-- No default provider enablement, size, expiration or license approval.
CREATE TABLE community_clips.submission_intent_policies (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 revision bigint NOT NULL CHECK(revision>0),
 approved_at timestamptz,
 active boolean NOT NULL DEFAULT false,
 max_upload_bytes bigint NOT NULL CHECK(max_upload_bytes>0),
 intent_ttl_seconds integer NOT NULL CHECK(intent_ttl_seconds BETWEEN 60 AND 604800),
allow_upload boolean NOT NULL DEFAULT false,
 allow_twitch boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,revision),
 CHECK(NOT active OR approved_at IS NOT NULL)
);
CREATE UNIQUE INDEX submission_intent_one_active ON community_clips.submission_intent_policies(guild_id) WHERE active;
CREATE TABLE community_clips.submission_intents (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL,
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>0),
 policy_revision bigint NOT NULL,
 expires_epoch bigint NOT NULL CHECK(expires_epoch>0),
 actor_key_version integer NOT NULL CHECK(actor_key_version>0),
 actor_binding text NOT NULL CHECK(actor_binding~'^[0-9a-f]{64}$'),
 creator_key_version integer NOT NULL CHECK(creator_key_version>0),
 creator_binding text NOT NULL CHECK(creator_binding~'^[0-9a-f]{64}$'),
 rights_binding text NOT NULL CHECK(rights_binding~'^[0-9a-f]{64}$'),
 -- Raw identities and declarations are operational only while pending.
 -- They are removed in the grant/receipt commit or on erasure.
 actor_id text, creator_id text, input jsonb,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 consumed_at timestamptz, consumed_grant uuid, consumed_clip uuid, cancelled_at timestamptz, upload_id uuid,
 PRIMARY KEY(guild_id,operation_id),
 FOREIGN KEY(guild_id,policy_revision) REFERENCES community_clips.submission_intent_policies(guild_id,revision),
 CHECK((cancelled_at IS NULL AND consumed_at IS NULL AND consumed_grant IS NULL AND consumed_clip IS NULL
    AND actor_id IS NOT NULL AND creator_id IS NOT NULL AND input IS NOT NULL AND jsonb_typeof(input)='object')
 OR (cancelled_at IS NULL AND consumed_at IS NOT NULL AND consumed_grant IS NOT NULL AND consumed_clip IS NOT NULL
    AND actor_id IS NULL AND creator_id IS NULL AND input IS NULL)
 OR (cancelled_at IS NOT NULL AND consumed_at IS NULL AND consumed_grant IS NULL AND consumed_clip IS NULL
    AND actor_id IS NULL AND creator_id IS NULL AND input IS NULL))
);
CREATE INDEX submission_intents_actor_pending ON community_clips.submission_intents(actor_id) WHERE consumed_at IS NULL;
CREATE INDEX submission_intents_creator_pending ON community_clips.submission_intents(creator_id) WHERE consumed_at IS NULL;
CREATE INDEX submission_intents_expiry ON community_clips.submission_intents(expires_epoch) WHERE consumed_at IS NULL AND cancelled_at IS NULL;
CREATE FUNCTION community_clips.guard_submission_intent() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF TG_OP='DELETE' THEN RAISE EXCEPTION 'submission operation tombstone must not be deleted' USING ERRCODE='23514'; END IF;
 IF TG_OP='INSERT' AND (NEW.cancelled_at IS NOT NULL OR NEW.consumed_at IS NOT NULL OR NEW.operation_id='00000000-0000-0000-0000-000000000000') THEN RAISE EXCEPTION 'submission must begin pending' USING ERRCODE='23514'; END IF;
 IF TG_OP='UPDATE' AND (
  (NEW.guild_id,NEW.operation_id,NEW.revision,NEW.policy_revision,NEW.expires_epoch,
   NEW.actor_key_version,NEW.actor_binding,NEW.creator_key_version,NEW.creator_binding,NEW.rights_binding,NEW.created_at,NEW.reimport_generation)
   IS DISTINCT FROM
  (OLD.guild_id,OLD.operation_id,OLD.revision,OLD.policy_revision,OLD.expires_epoch,
   OLD.actor_key_version,OLD.actor_binding,OLD.creator_key_version,OLD.creator_binding,OLD.rights_binding,OLD.created_at,OLD.reimport_generation)
  OR OLD.consumed_at IS NOT NULL OR OLD.cancelled_at IS NOT NULL
  OR (OLD.upload_id IS NOT NULL AND NEW.upload_id IS DISTINCT FROM OLD.upload_id)
  OR (NEW.upload_id IS NOT NULL AND NEW.upload_id='00000000-0000-0000-0000-000000000000')
  OR (NEW.consumed_at IS NULL AND NEW.cancelled_at IS NULL AND (NEW.actor_id,NEW.creator_id,NEW.input) IS DISTINCT FROM (OLD.actor_id,OLD.creator_id,OLD.input)))
 THEN RAISE EXCEPTION 'immutable submission intent' USING ERRCODE='23514'; END IF;
 IF TG_OP='UPDATE' AND NEW.consumed_at IS NOT NULL AND OLD.reimport_generation IS NOT NULL
 AND NOT community_clips.reimport_intent_allowed(OLD.guild_id,OLD.actor_id,OLD.creator_id,OLD.reimport_generation,OLD.created_at,OLD.input)
 THEN RAISE EXCEPTION 'prospective upload consent not current' USING ERRCODE='23514'; END IF;
 IF NEW.consumed_at IS NULL AND NEW.cancelled_at IS NULL THEN
  IF NEW.reimport_generation IS NOT NULL THEN
   IF NOT community_clips.reimport_intent_allowed(NEW.guild_id,NEW.actor_id,NEW.creator_id,NEW.reimport_generation,NEW.created_at,NEW.input)
   THEN RAISE EXCEPTION 'prospective upload consent not current' USING ERRCODE='23514'; END IF;
  ELSIF EXISTS(SELECT 1 FROM community_clips.erased_subjects e
    WHERE e.subject_hash IN (community_clips.subject_hash(NEW.actor_id),community_clips.subject_hash(NEW.creator_id)))
   THEN RAISE EXCEPTION 'erased submission subject' USING ERRCODE='23514'; END IF;
 END IF;
 RETURN NEW;
END $$;
CREATE TRIGGER submission_intent_guard BEFORE INSERT OR UPDATE OR DELETE ON community_clips.submission_intents
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_submission_intent();
CREATE FUNCTION community_clips.erase_pending_submission_intents() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE community_clips.submission_intents i SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp()
 WHERE i.consumed_at IS NULL AND i.cancelled_at IS NULL
 AND NEW.subject_hash IN (community_clips.subject_hash(i.actor_id),community_clips.subject_hash(i.creator_id));
 RETURN NEW;
END $$;
CREATE TRIGGER erase_pending_submission_intents AFTER INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.erase_pending_submission_intents();
REVOKE ALL ON community_clips.submission_intent_policies,community_clips.submission_intents FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_submission_intent(),community_clips.erase_pending_submission_intents() FROM PUBLIC;
DO $intent$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  REVOKE DELETE,TRUNCATE ON community_clips.submission_intents FROM deadlock;
  GRANT SELECT ON community_clips.submission_intent_policies TO deadlock;
  GRANT SELECT,INSERT,UPDATE(actor_id,creator_id,input,consumed_at,consumed_grant,consumed_clip,cancelled_at,upload_id) ON community_clips.submission_intents TO deadlock;
 END IF;
END
$intent$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community_clips','submission_intents','actor_id','user_id','expire_with_domain','redact_on_user_delete','dl-community-clips','Pending authenticated actor; scrub on consumption, expiry or erasure'),
 ('community_clips','submission_intents','creator_id','user_id','expire_with_domain','redact_on_user_delete','dl-community-clips','Pending verified creator; scrub on consumption, expiry or erasure'),
 ('community_clips','submission_intents','input','json_payload','expire_with_domain','redact_on_user_delete','dl-community-clips','Pending typed declaration and source, scrub on consumption, expiry or erasure'),
 ('community_clips','submission_intents','actor_binding','pseudonym','expire_with_domain','retain_hash_only','dl-community-clips','Operation-bound keyed actor binding, no raw subject after commit'),
 ('community_clips','submission_intents','creator_binding','pseudonym','expire_with_domain','retain_hash_only','dl-community-clips','Operation-bound keyed creator binding, no raw subject after commit'),
 ('community_clips','submission_intents','rights_binding','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','Keyed exact declaration binding for reviewed media receipt');

-- Restore archive binding and receipts are not a restore authorization.
-- The external archive/decryption authority and domain replay consumers
-- must be deployed and verified before the restore fence can be opened.
CREATE TABLE community_clips.privacy_replay_batches (
 restore_id uuid NOT NULL,
 stream text NOT NULL CHECK(stream IN ('central','twitch')),
 backup_id uuid NOT NULL,
 start_sequence bigint NOT NULL CHECK(start_sequence>=0),
 start_tail bytea NOT NULL CHECK(octet_length(start_tail)=32),
 end_sequence bigint NOT NULL CHECK(end_sequence>=start_sequence),
 end_tail bytea NOT NULL CHECK(octet_length(end_tail)=32),
 PRIMARY KEY(restore_id,stream)
);
CREATE TABLE community_clips.privacy_replay_receipts (
 restore_id uuid NOT NULL,
 stream text NOT NULL CHECK(stream IN ('central','twitch')),
 sequence bigint NOT NULL CHECK(sequence>0),
 event_id uuid NOT NULL,
 digest bytea NOT NULL CHECK(octet_length(digest)=32),
kind text NOT NULL CHECK(kind IN ('erase','ack','suppress','consent','revoke','grant')),
 tenant text NOT NULL CHECK(length(tenant) BETWEEN 1 AND 128),
 applied_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(restore_id,stream,sequence),
 UNIQUE(restore_id,stream,event_id),
 FOREIGN KEY(restore_id,stream) REFERENCES community_clips.privacy_replay_batches(restore_id,stream)
);
CREATE FUNCTION community_clips.guard_privacy_replay_receipt() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $replay$
DECLARE first_seq bigint; last_seq bigint;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 SELECT b.start_sequence,b.end_sequence INTO first_seq,last_seq
 FROM community_clips.privacy_restore_fence f
 JOIN community_clips.privacy_replay_batches b ON b.restore_id=f.restore_id
 WHERE f.singleton AND f.blocked AND b.restore_id=NEW.restore_id AND b.stream=NEW.stream;
 IF NOT FOUND OR NEW.event_id='00000000-0000-0000-0000-000000000000'::uuid
 OR NEW.sequence<=first_seq OR NEW.sequence>last_seq
 OR NEW.sequence-1<>COALESCE((SELECT max(r.sequence)
   FROM community_clips.privacy_replay_receipts r
   WHERE r.restore_id=NEW.restore_id AND r.stream=NEW.stream),first_seq)
 THEN RAISE EXCEPTION 'replay receipt outside contiguous bound restore range' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END
$replay$;
CREATE TRIGGER privacy_replay_receipt_range BEFORE INSERT ON community_clips.privacy_replay_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_replay_receipt();
CREATE FUNCTION community_clips.guard_privacy_replay_batch() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $batch$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF NEW.backup_id='00000000-0000-0000-0000-000000000000'::uuid
 OR NEW.restore_id='00000000-0000-0000-0000-000000000000'::uuid
 OR (NEW.start_sequence=0 AND NEW.start_tail<>decode(repeat('00',32),'hex'))
 OR (NEW.start_sequence=NEW.end_sequence AND NEW.start_tail<>NEW.end_tail)
 OR NOT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f
   JOIN community_clips.privacy_restore_requirements r USING(restore_id)
   WHERE f.singleton AND f.blocked AND f.restore_id=NEW.restore_id AND r.stream=NEW.stream
   AND (r.backup_id,r.start_sequence,r.start_tail,r.end_sequence,r.end_tail) IS NOT DISTINCT FROM
       (NEW.backup_id,NEW.start_sequence,NEW.start_tail,NEW.end_sequence,NEW.end_tail))
 THEN RAISE EXCEPTION 'replay batch outside bound restore' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $batch$;
CREATE TRIGGER privacy_replay_batch_bound BEFORE INSERT ON community_clips.privacy_replay_batches
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_replay_batch();
CREATE TRIGGER immutable_privacy_replay_receipt BEFORE UPDATE OR DELETE ON community_clips.privacy_replay_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_privacy_replay_batch BEFORE UPDATE OR DELETE ON community_clips.privacy_replay_batches
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_privacy_replay_receipt_truncate BEFORE TRUNCATE ON community_clips.privacy_replay_receipts
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_privacy_replay_batch_truncate BEFORE TRUNCATE ON community_clips.privacy_replay_batches
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.privacy_replay_batches,community_clips.privacy_replay_receipts FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_privacy_replay_receipt(),community_clips.guard_privacy_replay_batch() FROM PUBLIC;
-- Proposed separate recovery principal. Never create or assign production
-- roles from this migration; absence of a provisioned role is fail-closed.
DO $restore_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_restore') THEN
 GRANT USAGE ON SCHEMA community_clips TO ccs_privacy_restore;
 GRANT SELECT ON community_clips.privacy_restore_fence TO ccs_privacy_restore;
 GRANT SELECT,INSERT ON community_clips.privacy_replay_batches,community_clips.privacy_replay_receipts TO ccs_privacy_restore;
 GRANT EXECUTE ON FUNCTION community_clips.lock_privacy_fence(),community_clips.guard_privacy_replay_receipt() TO ccs_privacy_restore;
 END IF;
END
$restore_acl$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','privacy_replay_receipts','digest','content_hash','retain_audit','retain_hash_only','dl-community-clips','Authenticated sealed original event replay proof, no raw replay payload'),
 ('community_clips','privacy_replay_batches','start_tail','content_hash','retain_audit','retain_hash_only','dl-community-clips','Authenticated archive checkpoint'),
 ('community_clips','privacy_replay_batches','end_tail','content_hash','retain_audit','retain_hash_only','dl-community-clips','Authenticated independent terminal checkpoint');

-- Never infer historical ZIP age from migration time.
ALTER TABLE community_clips.exports ADD COLUMN retention_created_at timestamptz;
ALTER TABLE community_clips.exports ALTER COLUMN retention_created_at SET DEFAULT clock_timestamp();

-- The readiness evidence is supplied only after full integrated website
-- acceptance. No row means native intake remains available with all existing
-- consent/scan/review gates. No ordinary runtime can create a cutover.
CREATE TABLE community_clips.submission_cutovers(
 guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings,
 website_ready_at timestamptz NOT NULL,
 verified_release text NOT NULL CHECK(verified_release~'^[0-9a-f]{40}$'),
 evidence_sha256 text NOT NULL CHECK(evidence_sha256~'^[0-9a-f]{64}$')
);
CREATE FUNCTION community_clips.native_intake_available(g text) RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $native$
 SELECT community_clips.privacy_restore_ready()
 AND EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled)
 AND NOT EXISTS(SELECT 1 FROM community_clips.submission_cutovers WHERE guild_id=g)
$native$;
REVOKE ALL ON community_clips.submission_cutovers FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.native_intake_available(text) FROM PUBLIC;
DO $native_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.native_intake_available(text) TO deadlock;
 REVOKE INSERT,UPDATE,DELETE,TRUNCATE ON community_clips.submission_cutovers FROM deadlock;
 END IF;
END
$native_acl$;

CREATE TABLE community_clips.grant_minimization_policies(
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 role text NOT NULL CHECK(role IN ('actor','creator')),
 revision bigint NOT NULL CHECK(revision>0),
 approved_at timestamptz NOT NULL,
 evidence_sha256 text NOT NULL CHECK(evidence_sha256~'^[0-9a-f]{64}$'),
 active boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,role,revision)
);
CREATE UNIQUE INDEX grant_minimization_one_active ON community_clips.grant_minimization_policies(guild_id,role) WHERE active;
CREATE TABLE community_clips.grant_minimization_receipts(
 guild_id text NOT NULL,
 event_id uuid NOT NULL,
 role text NOT NULL CHECK(role IN ('actor','creator')),
 policy_revision bigint NOT NULL,
 key_version integer NOT NULL CHECK(key_version>0),
 minimized_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,event_id,role),
 FOREIGN KEY(guild_id,event_id) REFERENCES community_clips.grant_events,
 FOREIGN KEY(guild_id,role,policy_revision) REFERENCES community_clips.grant_minimization_policies(guild_id,role,revision)
);
CREATE TRIGGER immutable_grant_minimization_receipt BEFORE UPDATE OR DELETE ON community_clips.grant_minimization_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE FUNCTION community_clips.guard_minimized_grant() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $min_guard$
BEGIN
 IF TG_OP<>'UPDATE' THEN RAISE EXCEPTION 'immutable community clip evidence' USING ERRCODE='23514'; END IF;
 IF (to_jsonb(NEW)-'actor_id'-'creator_id') IS DISTINCT FROM (to_jsonb(OLD)-'actor_id'-'creator_id')
 OR (NEW.actor_id IS NOT DISTINCT FROM OLD.actor_id AND NEW.creator_id IS NOT DISTINCT FROM OLD.creator_id)
 OR (NEW.actor_id IS DISTINCT FROM OLD.actor_id AND NEW.creator_id IS DISTINCT FROM OLD.creator_id)
 THEN RAISE EXCEPTION 'immutable community clip evidence' USING ERRCODE='23514'; END IF;
 IF NEW.actor_id IS DISTINCT FROM OLD.actor_id THEN
  IF OLD.actor_id !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
   OR NEW.actor_id<>'erased:actor:'||OLD.event_id::text
   OR NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts WHERE guild_id=OLD.guild_id AND event_id=OLD.event_id AND role='actor')
  THEN RAISE EXCEPTION 'actor minimization receipt required' USING ERRCODE='23514'; END IF;
 ELSE
  IF OLD.creator_id !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
   OR NEW.creator_id<>'erased:creator:'||OLD.event_id::text
   OR NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts WHERE guild_id=OLD.guild_id AND event_id=OLD.event_id AND role='creator')
  THEN RAISE EXCEPTION 'creator minimization receipt required' USING ERRCODE='23514'; END IF;
 END IF;
 RETURN NEW;
END $min_guard$;
DROP TRIGGER immutable_grant ON community_clips.grant_events;
CREATE TRIGGER immutable_grant BEFORE UPDATE OR DELETE ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_minimized_grant();

CREATE FUNCTION community_clips.minimize_grant_identity(g text,e uuid,r text,v integer,stag bytea,etag bytea,facts bytea)
 RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $minimize$
DECLARE ev community_clips.grant_events%ROWTYPE; raw_subject text; p bigint; proof boolean;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF NOT community_clips.privacy_restore_ready() OR r NOT IN ('actor','creator') OR v IS NULL
 OR octet_length(stag) IS DISTINCT FROM 32 OR octet_length(etag) IS DISTINCT FROM 32 OR octet_length(facts) IS DISTINCT FROM 32
 THEN RETURN false; END IF;
 SELECT revision INTO p FROM community_clips.grant_minimization_policies
 WHERE guild_id=g AND role=r AND active FOR SHARE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT * INTO ev FROM community_clips.grant_events WHERE guild_id=g AND event_id=e FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 raw_subject:=CASE WHEN r='actor' THEN ev.actor_id ELSE ev.creator_id END;
 IF raw_subject !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
 OR NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(raw_subject))
 OR EXISTS(SELECT 1 FROM community_clips.privacy_deliveries WHERE guild_id=g AND subject_hash=community_clips.subject_hash(raw_subject) AND acked_at IS NULL)
 OR EXISTS(SELECT 1 FROM community_clips.retention_holds WHERE guild_id=g AND object_kind=r||'_evidence' AND expires_at>clock_timestamp())
 THEN RETURN false; END IF;
 -- Creator rights must already have been revoked; actor erasure alone
 -- does not revoke a different creator's authorization.
 IF r='creator' AND EXISTS(SELECT 1 FROM community_clips.effective_grants WHERE guild_id=g AND grant_id=ev.grant_id AND status<>'revoked')
 THEN RETURN false; END IF;
 IF r='actor' THEN
  SELECT EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence WHERE guild_id=g AND event_id=e AND key_version=v
   AND identity_kind='person' AND subject_tag=stag AND event_tag=etag AND facts_hash=facts AND erasure_requested_at IS NOT NULL) INTO proof;
 ELSE
  SELECT EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence WHERE guild_id=g AND event_id=e AND key_version=v
   AND identity_kind='person' AND subject_tag=stag AND event_tag=etag AND facts_hash=facts AND erasure_requested_at IS NOT NULL) INTO proof;
 END IF;
 IF NOT proof THEN RETURN false; END IF;
 INSERT INTO community_clips.grant_minimization_receipts(guild_id,event_id,role,policy_revision,key_version) VALUES(g,e,r,p,v);
 IF r='actor' THEN
  UPDATE community_clips.grant_events SET actor_id='erased:actor:'||e::text WHERE guild_id=g AND event_id=e;
 ELSE
  UPDATE community_clips.grant_events SET creator_id='erased:creator:'||e::text WHERE guild_id=g AND event_id=e;
 END IF;
 RETURN true;
END $minimize$;
REVOKE ALL ON community_clips.grant_minimization_policies,community_clips.grant_minimization_receipts FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_minimized_grant(),community_clips.minimize_grant_identity(text,uuid,text,integer,bytea,bytea,bytea) FROM PUBLIC;
DO $min_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.grant_minimization_receipts TO deadlock;
  REVOKE INSERT,UPDATE,DELETE,TRUNCATE ON community_clips.grant_minimization_receipts,community_clips.grant_minimization_policies FROM deadlock;
 END IF;
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_minimizer') THEN
  GRANT USAGE ON SCHEMA community_clips TO ccs_privacy_minimizer;
  GRANT SELECT ON community_clips.grant_minimization_policies,community_clips.grant_minimization_receipts,community_clips.grant_events,
    community_clips.license_versions,community_clips.grant_actor_evidence,community_clips.grant_creator_evidence,community_clips.erased_subjects,community_clips.privacy_deliveries,community_clips.retention_holds,community_clips.effective_grants TO ccs_privacy_minimizer;
  GRANT EXECUTE ON FUNCTION community_clips.lock_privacy_fence(),community_clips.minimize_grant_identity(text,uuid,text,integer,bytea,bytea,bytea) TO ccs_privacy_minimizer;
 END IF;
END $min_acl$;
ALTER TABLE core.privacy_field_registry DROP CONSTRAINT privacy_field_registry_erasure_action_check;
ALTER TABLE core.privacy_field_registry ADD CONSTRAINT privacy_field_registry_erasure_action_check
 CHECK(erasure_action IN ('redact_on_user_delete','delete_row_on_user_delete','retain_hash_only','retain_non_personal','manual_review','delete_after_bound_ack','project_and_delete_after_verified_cutover','minimize_after_verified_cutover'));
UPDATE core.privacy_field_registry SET erasure_action='minimize_after_verified_cutover',
 reason='Separate authenticated actor/creator projection, erased-subject fence, pending ACK and legal hold checks; identity-only minimization after approved role-specific cutover, immutable event facts retained'
 WHERE schema_name='community_clips' AND table_name='grant_events' AND column_name IN ('actor_id','creator_id');

CREATE FUNCTION community_clips.website_submission_ready(g text) RETURNS boolean
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $web_ready$
 SELECT EXISTS(SELECT 1 FROM community_clips.submission_cutovers WHERE guild_id=g)
$web_ready$;
REVOKE ALL ON FUNCTION community_clips.website_submission_ready(text) FROM PUBLIC;
DO $web_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT EXECUTE ON FUNCTION community_clips.website_submission_ready(text) TO deadlock;
 END IF;
END $web_acl$;

-- Retired operation cannot authorize a new grant after actor minimization.
CREATE FUNCTION community_clips.reject_minimized_grant_operation_reuse() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $reuse$
BEGIN
 IF EXISTS(SELECT 1 FROM community_clips.grant_events e WHERE e.guild_id=NEW.guild_id
 AND e.idempotency_key=NEW.idempotency_key AND e.actor_id LIKE 'erased:actor:%')
 THEN RAISE EXCEPTION 'retired grant operation' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $reuse$;
CREATE TRIGGER reject_minimized_grant_operation_reuse BEFORE INSERT ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.reject_minimized_grant_operation_reuse();
REVOKE ALL ON FUNCTION community_clips.reject_minimized_grant_operation_reuse() FROM PUBLIC;

-- One transactional central journal sequence. This first writer covers
-- Scout request and bound ACK only; other domains must use this same ledger.
-- NULL ciphertext is a permanent evidence gap, not an archive event.
CREATE TABLE community_clips.privacy_journal_outbox (
 sequence bigint PRIMARY KEY CHECK(sequence>0),
 event_id uuid NOT NULL UNIQUE CHECK(event_id<>'00000000-0000-0000-0000-000000000000'::uuid),
 operation_id uuid NOT NULL CHECK(operation_id<>'00000000-0000-0000-0000-000000000000'::uuid),
 kind text NOT NULL CHECK(kind IN ('erase','consent','ack','revoke')),
 domain text NOT NULL DEFAULT 'scout' CHECK(domain IN ('scout','reimport_upload')),
 tenant text NOT NULL DEFAULT 'global',
 journal_key_version integer CHECK(journal_key_version>0),
 sealed_payload bytea,
 payload_sha256 bytea,
 recorded_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 UNIQUE(domain,tenant,operation_id,kind),
 CHECK((domain='scout' AND tenant='global' AND kind IN ('erase','consent','ack') AND ((kind='ack')=(event_id<>operation_id)))
 OR (domain='reimport_upload' AND tenant~'^[1-9][0-9]{0,19}$' AND kind IN ('consent','revoke') AND event_id<>operation_id)),
 CHECK((sealed_payload IS NULL AND journal_key_version IS NULL AND payload_sha256 IS NULL)
 OR (sealed_payload IS NOT NULL AND journal_key_version IS NOT NULL AND payload_sha256 IS NOT NULL
 AND octet_length(sealed_payload) BETWEEN 33 AND 1048576
 AND octet_length(payload_sha256)=32 AND sha256(sealed_payload)=payload_sha256))
);
CREATE FUNCTION community_clips.guard_privacy_journal_append() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $journal$
BEGIN
 PERFORM pg_advisory_xact_lock(hashtextextended('ccs:restore:central-journal:v1',0));
 IF NEW.sequence-1<>COALESCE((SELECT max(sequence) FROM community_clips.privacy_journal_outbox),0)
 THEN RAISE EXCEPTION 'noncontiguous privacy journal append' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $journal$;
CREATE TRIGGER privacy_journal_append BEFORE INSERT ON community_clips.privacy_journal_outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_journal_append();
CREATE TRIGGER privacy_journal_immutable BEFORE UPDATE OR DELETE ON community_clips.privacy_journal_outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER privacy_journal_no_truncate BEFORE TRUNCATE ON community_clips.privacy_journal_outbox
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.privacy_journal_outbox FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_privacy_journal_append() FROM PUBLIC;
DO $journal_acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
   GRANT SELECT(sequence) ON community_clips.privacy_journal_outbox TO deadlock;
   GRANT INSERT(sequence,event_id,operation_id,kind,journal_key_version,sealed_payload,payload_sha256,domain,tenant) ON community_clips.privacy_journal_outbox TO deadlock;
   REVOKE UPDATE,DELETE,TRUNCATE ON community_clips.privacy_journal_outbox FROM deadlock;
 END IF;
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_archiver') THEN
   GRANT USAGE ON SCHEMA community_clips TO ccs_privacy_archiver;
   GRANT SELECT ON community_clips.privacy_journal_outbox TO ccs_privacy_archiver;
 END IF;
END $journal_acl$;
-- Ciphertext is still sensitive personal evidence, not a hash or anonymous
-- data. Until independent backup expiry is implemented, retain for review.
ALTER TABLE core.privacy_field_registry DROP CONSTRAINT privacy_field_registry_data_category_check;
ALTER TABLE core.privacy_field_registry ADD CONSTRAINT privacy_field_registry_data_category_check
 CHECK(data_category IN ('user_id','display_name','json_payload','free_text','domain_id','machine_code','machine_timestamp','content_hash','pseudonym','encrypted_payload'));
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
 VALUES ('community_clips','privacy_journal_outbox','sealed_payload','encrypted_payload','manual_review','manual_review','dl-community-clips',
 'Restricted AEAD-sealed recovery evidence; independent archive coverage and approved backup expiry required before payload disposal'),
 ('community_clips','privacy_journal_outbox','payload_sha256','content_hash','retain_audit','retain_hash_only','dl-community-clips','Ciphertext integrity digest, not a raw identity');

-- The dedicated recovery principal may replay the original Scout domain
-- transaction while recovery is blocked, never modify general consent.
CREATE FUNCTION community_clips.guard_scout_recovery_write() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $scout_recovery$
BEGIN
 IF current_user='ccs_privacy_restore' AND NOT EXISTS(
    SELECT 1 FROM community_clips.privacy_restore_fence WHERE singleton AND blocked)
 THEN RAISE EXCEPTION 'Scout recovery is not fenced' USING ERRCODE='23514'; END IF;
 IF TG_OP='DELETE' THEN RETURN OLD; END IF;
 RETURN NEW;
END $scout_recovery$;
CREATE TRIGGER privacy_journal_recovery_bound BEFORE INSERT ON community_clips.privacy_journal_outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
CREATE TRIGGER scout_recovery_epoch BEFORE INSERT OR UPDATE ON community.scout_privacy_epochs
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
CREATE TRIGGER scout_recovery_pending BEFORE INSERT OR UPDATE OR DELETE ON community.scout_privacy_outbox
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
CREATE TRIGGER scout_recovery_ack BEFORE INSERT ON community.scout_privacy_ack_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
REVOKE ALL ON FUNCTION community_clips.guard_scout_recovery_write() FROM PUBLIC;
DO $scout_recovery_acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_restore') THEN
   GRANT USAGE ON SCHEMA core,community TO ccs_privacy_restore;
   GRANT SELECT(user_id,opted_out,deleted_at) ON core.user_privacy TO ccs_privacy_restore;
   GRANT SELECT,INSERT ON community.scout_privacy_epochs TO ccs_privacy_restore;
   GRANT UPDATE(epoch,action,activity_since) ON community.scout_privacy_epochs TO ccs_privacy_restore;
   GRANT SELECT,INSERT,DELETE ON community.scout_privacy_outbox TO ccs_privacy_restore;
   GRANT UPDATE(ack_key_version,ack_subject_tag) ON community.scout_privacy_outbox TO ccs_privacy_restore;
   GRANT SELECT,INSERT ON community.scout_privacy_ack_receipts TO ccs_privacy_restore;
   GRANT SELECT,INSERT ON community_clips.privacy_journal_outbox TO ccs_privacy_restore;
 END IF;
END $scout_recovery_acl$;

-- A recovery run is bound by the independent backup authority before
-- replaying any event. A valid older archive cannot select its own target.
CREATE TABLE community_clips.privacy_restore_requirements (
 restore_id uuid NOT NULL,
 stream text NOT NULL CHECK(stream IN ('central','twitch')),
 backup_id uuid NOT NULL CHECK(backup_id<>'00000000-0000-0000-0000-000000000000'::uuid),
 start_sequence bigint NOT NULL CHECK(start_sequence>=0),
 start_tail bytea NOT NULL CHECK(octet_length(start_tail)=32),
 end_sequence bigint NOT NULL CHECK(end_sequence>=start_sequence),
 end_tail bytea NOT NULL CHECK(octet_length(end_tail)=32),
 coverage_manifest_sha256 bytea NOT NULL CHECK(octet_length(coverage_manifest_sha256)=32),
 PRIMARY KEY(restore_id,stream)
);
CREATE FUNCTION community_clips.guard_privacy_restore_requirement() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $req$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF NOT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f WHERE f.singleton AND f.blocked AND f.restore_id=NEW.restore_id)
 OR (NEW.start_sequence=0 AND NEW.start_tail<>decode(repeat('00',32),'hex'))
 OR (NEW.start_sequence=NEW.end_sequence AND NEW.start_tail<>NEW.end_tail)
 THEN RAISE EXCEPTION 'restore requirement not bound' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $req$;
CREATE TRIGGER privacy_restore_requirement_bound BEFORE INSERT ON community_clips.privacy_restore_requirements FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_restore_requirement();
CREATE TRIGGER privacy_restore_requirement_immutable BEFORE UPDATE OR DELETE ON community_clips.privacy_restore_requirements FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER privacy_restore_requirement_no_truncate BEFORE TRUNCATE ON community_clips.privacy_restore_requirements FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.privacy_restore_requirements FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_privacy_restore_requirement() FROM PUBLIC;
DO $acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_restore') THEN
   GRANT SELECT ON community_clips.privacy_restore_requirements TO ccs_privacy_restore;
 END IF;
END $acl$;
-- No complete domain release proof is implemented yet. Once a real restore
-- has a bound requirement, it cannot be unblocked by a mere row update or
-- Scout-only proof. Fresh-install handling remains unchanged.
CREATE FUNCTION community_clips.guard_privacy_restore_release() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $release$
BEGIN
 IF (EXISTS(SELECT 1 FROM community_clips.privacy_restore_requirements r WHERE r.restore_id=OLD.restore_id)
     AND NEW.restore_id<>OLD.restore_id)
 OR (NOT NEW.blocked AND (OLD.required_through>0 OR NEW.required_through>0 OR EXISTS(
     SELECT 1 FROM community_clips.privacy_restore_requirements r WHERE r.restore_id IN (OLD.restore_id,NEW.restore_id))))
 THEN RAISE EXCEPTION 'complete independently verified domain restore proof unavailable' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $release$;
CREATE TRIGGER privacy_restore_release_guard BEFORE UPDATE ON community_clips.privacy_restore_fence FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_restore_release();
CREATE TRIGGER privacy_restore_fence_no_delete BEFORE DELETE ON community_clips.privacy_restore_fence FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER privacy_restore_fence_no_truncate BEFORE TRUNCATE ON community_clips.privacy_restore_fence FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON FUNCTION community_clips.guard_privacy_restore_release() FROM PUBLIC;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
 VALUES ('community_clips','privacy_restore_requirements','start_tail','content_hash','retain_audit','retain_hash_only','dl-community-clips','Independent backup anchor'),
 ('community_clips','privacy_restore_requirements','end_tail','content_hash','retain_audit','retain_hash_only','dl-community-clips','Independent terminal recovery anchor'),
 ('community_clips','privacy_restore_requirements','coverage_manifest_sha256','content_hash','retain_audit','retain_hash_only','dl-community-clips','Independent required recovery coverage manifest digest');

-- O4.10: add a generation to the EXISTING global erasure tombstone. A new
-- prospective manual-upload consent is not a deletion of the tombstone, not
-- a generic account opt-in, and not a grant/receipt/submission authority.
-- Deployment and consumer cutover remain separately approved, default-off.
ALTER TABLE community_clips.erasure_blocks ADD COLUMN reimport_generation uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE community_clips.erased_subjects ADD COLUMN last_erased_at timestamptz;
UPDATE community_clips.erased_subjects SET last_erased_at=created_at;
ALTER TABLE community_clips.erased_subjects ALTER COLUMN last_erased_at SET NOT NULL;
ALTER TABLE community_clips.erased_subjects ALTER COLUMN last_erased_at SET DEFAULT clock_timestamp();
ALTER TABLE community_clips.submission_intents ADD COLUMN reimport_generation uuid;
ALTER TABLE community_clips.submission_intent_policies ADD COLUMN allow_reimport_upload boolean NOT NULL DEFAULT false;
ALTER TABLE community_clips.submission_intent_policies ADD CONSTRAINT reimport_requires_upload CHECK(NOT allow_reimport_upload OR allow_upload);
CREATE FUNCTION community_clips.rotate_erasure_generation() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $rotate$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 -- Existing erase_identity_v1/v2 deliberately use ON CONFLICT DO NOTHING.
 -- A repeated erasure must invalidate every preceding prospective consent,
 -- even where the immutable global tombstone already exists.
 UPDATE community_clips.erased_subjects SET last_erased_at=GREATEST(last_erased_at,clock_timestamp()) WHERE subject_hash=NEW.subject_hash;
 IF FOUND THEN
  UPDATE community_clips.erasure_blocks SET reimport_generation=gen_random_uuid() WHERE subject_hash=NEW.subject_hash;
  -- BEFORE INSERT returns NULL on a repeated tombstone. The original
  -- AFTER INSERT cancellation therefore cannot run on this path.
  UPDATE community_clips.submission_intents i
    SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp()
    WHERE i.consumed_at IS NULL AND i.cancelled_at IS NULL
    AND NEW.subject_hash IN (community_clips.subject_hash(i.actor_id),community_clips.subject_hash(i.creator_id));
  RETURN NULL;
 END IF;
 NEW.last_erased_at:=clock_timestamp();
 RETURN NEW;
END $rotate$;
CREATE TRIGGER rotate_erasure_generation BEFORE INSERT ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.rotate_erasure_generation();
-- Bind the effective generation to the canonical restore epoch. Restoring
-- an earlier backup must install a fresh restore_id before reopening the
-- existing fence; old consent, pending intents and sessions then stay denied.
CREATE FUNCTION community_clips.reimport_current_generation(g text,subject text)
RETURNS uuid LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $generation$
 SELECT substring(encode(sha256(convert_to('ccs:reimport:restore:v1:'||b.reimport_generation::text||':'||f.restore_id::text,'UTF8')),'hex') from 1 for 32)::uuid
 FROM community_clips.erasure_blocks b CROSS JOIN community_clips.privacy_restore_fence f
 WHERE b.guild_id=g AND b.subject_hash=community_clips.subject_hash(subject) AND f.singleton
$generation$;
REVOKE ALL ON FUNCTION community_clips.reimport_current_generation(text,text) FROM PUBLIC;
DO $generation_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.reimport_current_generation(text,text) TO deadlock;
 END IF;
END $generation_acl$;
CREATE TABLE community_clips.reimport_consent_receipts (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL CHECK(operation_id<>'00000000-0000-0000-0000-000000000000'),
 subject_hash bytea NOT NULL REFERENCES community_clips.erased_subjects,
 generation uuid NOT NULL CHECK(generation<>'00000000-0000-0000-0000-000000000000'),
 purpose text NOT NULL CHECK(purpose='web_manual_upload'),
 policy_revision bigint NOT NULL,
 license_version text NOT NULL,
 license_policy_revision bigint NOT NULL,
 wording_hash bytea NOT NULL CHECK(octet_length(wording_hash)=32),
 key_version integer NOT NULL CHECK(key_version>0),
 consent_binding text NOT NULL CHECK(consent_binding~'^[0-9a-f]{64}$'),
 consented_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,operation_id),
 UNIQUE(guild_id,subject_hash,generation,purpose),
 FOREIGN KEY(guild_id,policy_revision) REFERENCES community_clips.submission_intent_policies(guild_id,revision),
 FOREIGN KEY(guild_id,license_version,license_policy_revision)
 REFERENCES community_clips.grant_attestation_policies(guild_id,license_version,revision)
);
CREATE TRIGGER immutable_reimport_consent BEFORE UPDATE OR DELETE ON community_clips.reimport_consent_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_reimport_consent_truncate BEFORE TRUNCATE ON community_clips.reimport_consent_receipts
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();

-- Called only for the fresh authenticated Discord identity, not a browser
-- supplied user ID. Local CCS erasure remains distinct from global account
-- privacy. Neither a rejoin nor a generic global opt-in creates a receipt.
CREATE FUNCTION community_clips.reimport_upload_offer(g text,uid bigint)
RETURNS TABLE(generation uuid,policy_revision bigint,license_version text,license_policy_revision bigint,wording_hash text)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $offer$
 SELECT community_clips.reimport_current_generation(g,'discord:'||uid::text),p.revision,l.version,a.revision,encode(a.wording_hash,'hex')
 FROM community_clips.erased_subjects e
 JOIN community_clips.erasure_blocks b ON b.subject_hash=e.subject_hash AND b.guild_id=g
 JOIN community_clips.guild_settings s ON s.guild_id=b.guild_id
 JOIN community_clips.submission_intent_policies p ON p.guild_id=s.guild_id AND p.active
 JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(s.guild_id,s.current_license_version)
 JOIN community_clips.grant_attestation_policies a ON (a.guild_id,a.license_version)=(l.guild_id,l.version) AND a.active
 WHERE uid>0 AND e.subject_hash=community_clips.subject_hash('discord:'||uid::text)
 AND s.enabled AND p.allow_upload AND p.allow_reimport_upload AND p.approved_at<=clock_timestamp()
 AND a.approved_at<=clock_timestamp() AND a.revoked_at IS NULL
 AND l.approved_at<=clock_timestamp() AND a.wording_hash=l.wording_hash
 AND community_clips.privacy_restore_ready()
 AND NOT EXISTS(SELECT 1 FROM core.user_privacy u WHERE u.user_id=uid AND (u.opted_out OR u.deleted_at IS NOT NULL))
 AND NOT EXISTS(SELECT 1 FROM community_clips.privacy_deliveries d WHERE d.acked_at IS NULL
   AND (d.subject_hash=e.subject_hash OR EXISTS(
    SELECT 1 FROM core.discord_platform_connections x WHERE x.discord_id=uid AND x.platform='twitch' AND x.verified
    AND d.subject_hash=community_clips.subject_hash('twitch:'||x.platform_user_id)))
 )
$offer$;


CREATE TABLE community_clips.reimport_consent_revocations (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL CHECK(operation_id<>'00000000-0000-0000-0000-000000000000'),
 consent_operation_id uuid NOT NULL,
 revoked_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,operation_id),
 UNIQUE(guild_id,consent_operation_id),
 FOREIGN KEY(guild_id,consent_operation_id) REFERENCES community_clips.reimport_consent_receipts(guild_id,operation_id)
);
CREATE TRIGGER immutable_reimport_revocation BEFORE UPDATE OR DELETE ON community_clips.reimport_consent_revocations
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_reimport_revocation_truncate BEFORE TRUNCATE ON community_clips.reimport_consent_revocations
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();

CREATE FUNCTION community_clips.reimport_upload_receipt(g text,uid bigint)
RETURNS TABLE(generation uuid,operation_id uuid,policy_revision bigint,license_version text,license_policy_revision bigint,wording_hash text,key_version integer,consent_binding text,consented_at timestamptz)
LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $receipt$
 SELECT r.generation,r.operation_id,r.policy_revision,r.license_version,r.license_policy_revision,encode(r.wording_hash,'hex'),r.key_version,r.consent_binding,r.consented_at
 FROM community_clips.reimport_upload_offer(g,uid) o
 JOIN community_clips.reimport_consent_receipts r
 ON (r.generation,r.policy_revision,r.license_version,r.license_policy_revision)=(o.generation,o.policy_revision,o.license_version,o.license_policy_revision)
 AND encode(r.wording_hash,'hex')=o.wording_hash
 WHERE r.guild_id=g AND r.subject_hash=community_clips.subject_hash('discord:'||uid::text)
 AND r.purpose='web_manual_upload'
 AND EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=r.subject_hash AND r.consented_at>e.last_erased_at)
 AND NOT EXISTS(SELECT 1 FROM community_clips.reimport_consent_revocations v WHERE v.guild_id=r.guild_id AND v.consent_operation_id=r.operation_id)
$receipt$;

CREATE FUNCTION community_clips.confirm_reimport_upload(g text,uid bigint,gen uuid,op uuid,policy bigint,lic text,lic_policy bigint,wording text,kv integer,binding text)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $confirm$
DECLARE o record;
BEGIN
 IF gen IS NULL OR gen='00000000-0000-0000-0000-000000000000' OR op IS NULL OR op='00000000-0000-0000-0000-000000000000'
 OR kv IS NULL OR kv<=0 OR binding IS NULL OR binding!~'^[0-9a-f]{64}$' OR wording IS NULL OR wording!~'^[0-9a-f]{64}$'
 THEN RETURN false; END IF;
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 SELECT * INTO o FROM community_clips.reimport_upload_offer(g,uid);
 IF NOT FOUND OR (o.generation,o.policy_revision,o.license_version,o.license_policy_revision,o.wording_hash)
 IS DISTINCT FROM (gen,policy,lic,lic_policy,wording) THEN RETURN false; END IF;
 INSERT INTO community_clips.reimport_consent_receipts(guild_id,operation_id,subject_hash,generation,purpose,policy_revision,license_version,license_policy_revision,wording_hash,key_version,consent_binding)
 VALUES(g,op,community_clips.subject_hash('discord:'||uid::text),gen,'web_manual_upload',policy,lic,lic_policy,decode(wording,'hex'),kv,binding)
 ON CONFLICT DO NOTHING;
 RETURN EXISTS(SELECT 1 FROM community_clips.reimport_upload_receipt(g,uid) r
   WHERE r.generation=gen AND r.operation_id=op AND r.key_version=kv AND r.consent_binding=binding);
END $confirm$;

REVOKE ALL ON community_clips.reimport_consent_receipts FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.rotate_erasure_generation(),
 community_clips.reimport_upload_offer(text,bigint),community_clips.reimport_upload_receipt(text,bigint),
 community_clips.confirm_reimport_upload(text,bigint,uuid,uuid,bigint,text,bigint,text,integer,text) FROM PUBLIC;
DO $reimport_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  -- Erasure only via append/repeat. A service may never clear the historical
  -- fence or directly mutate the approved prospective consent evidence.
  REVOKE UPDATE,DELETE,TRUNCATE ON community_clips.erased_subjects,community_clips.erasure_blocks FROM deadlock;
  REVOKE ALL ON community_clips.reimport_consent_receipts FROM deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.reimport_upload_offer(text,bigint),
   community_clips.reimport_upload_receipt(text,bigint),
   community_clips.confirm_reimport_upload(text,bigint,uuid,uuid,bigint,text,bigint,text,integer,text) TO deadlock;
 END IF;
END $reimport_acl$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','reimport_consent_receipts','subject_hash','pseudonym','retain_audit','retain_hash_only','dl-community-clips','Existing tombstone reference; immutable purpose-specific prospective consent, invalidated on erasure generation change'),
('community_clips','reimport_consent_receipts','consent_binding','content_hash','retain_audit','retain_hash_only','dl-community-clips','Keyed tenant/subject/purpose/operation/generation/approved-policy receipt, no raw identity');

-- Only the canonical NEW, file-only intent may cross the erasure generation.
-- Keep all non-I2 checks (native, DM, owner, auto capture, voting) untouched.
CREATE FUNCTION community_clips.reimport_intent_allowed(g text,actor text,creator text,gen uuid,created timestamptz,input jsonb)
RETURNS boolean LANGUAGE plpgsql STABLE SET search_path=pg_catalog,pg_temp AS $gate$
BEGIN
 IF actor IS NULL OR actor!~'^discord:[1-9][0-9]{0,18}$' OR actor IS DISTINCT FROM creator
 OR gen IS NULL OR created IS NULL OR input#>>'{source,kind}' IS DISTINCT FROM 'upload'
 THEN RETURN false; END IF;
 RETURN EXISTS(SELECT 1 FROM community_clips.reimport_upload_receipt(g,substring(actor from 9)::bigint) r
   WHERE r.generation=gen AND created>r.consented_at AND created<=clock_timestamp()
   AND r.license_version=input#>>'{attestation,license_version}'
   AND r.license_policy_revision::text=input#>>'{attestation,policy_revision}'
   AND r.wording_hash=input#>>'{attestation,wording_hash}');
END $gate$;

-- This helper is resolved when a post-expand grant is inserted (MEDIA
-- migration 92000 then exists). A receipt-only or legacy grant cannot pass.
CREATE FUNCTION community_clips.reimport_grant_allowed(g text,actor text,creator text,idem text,source text)
RETURNS boolean LANGUAGE plpgsql STABLE SET search_path=pg_catalog,pg_temp AS $grant_gate$
BEGIN
 IF actor IS NULL OR actor IS DISTINCT FROM creator OR source IS NULL OR idem IS NULL
 OR to_regclass('community_clips.web_media_receipts') IS NULL THEN RETURN false; END IF;
 RETURN EXISTS(SELECT 1 FROM community_clips.submission_intents i
  JOIN community_clips.web_media_receipts w USING(guild_id,operation_id)
  WHERE i.guild_id=g AND 'submission:'||i.operation_id::text=idem AND i.actor_id=actor AND i.creator_id=creator
  AND i.reimport_generation IS NOT NULL AND i.upload_id IS NOT NULL AND i.consumed_at IS NULL AND i.cancelled_at IS NULL
  AND community_clips.reimport_intent_allowed(g,actor,creator,i.reimport_generation,i.created_at,i.input)
  AND i.expires_epoch>floor(extract(epoch from clock_timestamp()))::bigint
  AND w.asset_ref::text=source AND w.source_id=source AND w.provider='upload'
  AND w.scan_policy='reputation_required' AND w.reviewed_at IS NOT NULL AND w.consumed_at IS NULL
  AND w.actor_key_version=i.actor_key_version AND w.actor_binding=i.actor_binding
  AND w.rights_binding=i.rights_binding AND w.intent_revision=i.revision AND w.expires_epoch=i.expires_epoch);
END $grant_gate$;

CREATE OR REPLACE FUNCTION community_clips.guard_twitch_grant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id FOR UPDATE;
 IF NEW.kind='grant' THEN
   IF EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash IN
     (community_clips.subject_hash(NEW.creator_id),community_clips.subject_hash(NEW.actor_id)))
   AND NOT (NEW.mode='manual' AND community_clips.reimport_grant_allowed(NEW.guild_id,NEW.actor_id,NEW.creator_id,NEW.idempotency_key,NEW.scope_source_id))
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

CREATE FUNCTION community_clips.reimport_editorial_receipt_allowed(g text,actor text,idem text,result jsonb)
RETURNS boolean LANGUAGE plpgsql STABLE SET search_path=pg_catalog,pg_temp AS $editorial_gate$
BEGIN
 IF actor IS NULL OR actor!~'^discord:[1-9][0-9]{0,18}$' THEN RETURN false; END IF;
 RETURN EXISTS(SELECT 1 FROM community_clips.submission_intents i
  JOIN community_clips.reimport_upload_receipt(g,substring(actor from 9)::bigint) r ON r.generation=i.reimport_generation
  JOIN community_clips.effective_grants a ON (a.guild_id,a.grant_id)=(i.guild_id,i.consumed_grant)
  WHERE i.guild_id=g AND i.operation_id::text=idem AND i.consumed_at IS NOT NULL AND i.cancelled_at IS NULL
  AND i.created_at>r.consented_at AND a.creator_id=actor AND a.status='active'
  AND i.consumed_grant::text=result->>'grant_id' AND i.consumed_clip::text=result->>'clip_id');
END $editorial_gate$;

CREATE OR REPLACE FUNCTION community_clips.guard_erased_actor() RETURNS trigger LANGUAGE plpgsql AS $$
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
 THEN
  IF TG_TABLE_NAME='editorial_receipts' THEN
   IF community_clips.reimport_editorial_receipt_allowed(NEW.guild_id,subject,NEW.idempotency_key,NEW.result)
   THEN RETURN NEW; END IF;
  END IF;
  RAISE EXCEPTION 'erased actor' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END $$;

REVOKE ALL ON FUNCTION community_clips.reimport_intent_allowed(text,text,text,uuid,timestamptz,jsonb),
 community_clips.reimport_grant_allowed(text,text,text,text,text),
 community_clips.reimport_editorial_receipt_allowed(text,text,text,jsonb) FROM PUBLIC;
DO $consumer_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.reimport_intent_allowed(text,text,text,uuid,timestamptz,jsonb),
   community_clips.reimport_grant_allowed(text,text,text,text,text),
   community_clips.reimport_editorial_receipt_allowed(text,text,text,jsonb) TO deadlock;
 END IF;
END $consumer_acl$;

-- An approved reimport policy may be retired but never silently reopened.
CREATE FUNCTION community_clips.guard_reimport_policy() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $policy$
BEGIN
 IF OLD.approved_at IS NOT NULL AND (OLD.allow_reimport_upload OR NEW.allow_reimport_upload) AND
  ((to_jsonb(NEW)-'active') IS DISTINCT FROM (to_jsonb(OLD)-'active')
   OR (NOT OLD.active AND NEW.active))
 THEN RAISE EXCEPTION 'new approved reimport policy revision required' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $policy$;
CREATE TRIGGER guard_reimport_policy BEFORE UPDATE ON community_clips.submission_intent_policies
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_reimport_policy();
REVOKE ALL ON FUNCTION community_clips.guard_reimport_policy() FROM PUBLIC;

-- Withdraw only this tenant's future purpose. Never restore an old grant,
-- erase the global tombstone or affect a different tenant's consent.
CREATE FUNCTION community_clips.revoke_reimport_upload(g text,uid bigint,gen uuid,op uuid)
RETURNS boolean LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $withdraw$
DECLARE prior uuid; digest bytea;
BEGIN
 IF uid IS NULL OR uid<=0 OR gen IS NULL OR op IS NULL OR op='00000000-0000-0000-0000-000000000000' THEN RETURN false; END IF;
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND THEN RETURN false; END IF;
 digest:=community_clips.subject_hash('discord:'||uid::text);
 SELECT r.operation_id INTO prior FROM community_clips.reimport_consent_receipts r
 WHERE r.guild_id=g AND r.subject_hash=digest AND r.generation=gen AND r.purpose='web_manual_upload';
 IF NOT FOUND THEN RETURN false; END IF;
 IF EXISTS(SELECT 1 FROM community_clips.reimport_consent_revocations r
  WHERE r.guild_id=g AND r.operation_id=op AND r.consent_operation_id=prior) THEN RETURN true; END IF;
 IF NOT EXISTS(SELECT 1 FROM community_clips.erasure_blocks b
   WHERE b.guild_id=g AND b.subject_hash=digest AND community_clips.reimport_current_generation(g,'discord:'||uid::text)=gen) THEN RETURN false; END IF;
 INSERT INTO community_clips.reimport_consent_revocations(guild_id,operation_id,consent_operation_id)
 VALUES(g,op,prior) ON CONFLICT DO NOTHING;
 IF NOT FOUND THEN RETURN false; END IF;
 UPDATE community_clips.erasure_blocks SET reimport_generation=gen_random_uuid()
 WHERE guild_id=g AND subject_hash=digest AND community_clips.reimport_current_generation(g,'discord:'||uid::text)=gen;
 IF NOT FOUND THEN RAISE EXCEPTION 'reimport generation changed' USING ERRCODE='23514'; END IF;
 UPDATE community_clips.submission_intents SET actor_id=NULL,creator_id=NULL,input=NULL,cancelled_at=clock_timestamp()
 WHERE guild_id=g AND reimport_generation=gen AND actor_id='discord:'||uid::text AND consumed_at IS NULL AND cancelled_at IS NULL;
 RETURN true;
END $withdraw$;
REVOKE ALL ON community_clips.reimport_consent_revocations FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.revoke_reimport_upload(text,bigint,uuid,uuid) FROM PUBLIC;
DO $withdraw_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  REVOKE ALL ON community_clips.reimport_consent_revocations FROM deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.revoke_reimport_upload(text,bigint,uuid,uuid) TO deadlock;
 END IF;
END $withdraw_acl$;


-- Safety-only discovery, independent of whether the positive policy is still active.
CREATE FUNCTION community_clips.reimport_upload_revocable(g text,uid bigint,gen uuid)
RETURNS boolean LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $revocable$
 SELECT EXISTS(SELECT 1 FROM community_clips.reimport_consent_receipts r
 JOIN community_clips.erasure_blocks b ON (b.guild_id,b.subject_hash)=(r.guild_id,r.subject_hash)
 WHERE r.guild_id=g AND r.subject_hash=community_clips.subject_hash('discord:'||uid::text)
 AND r.generation=gen AND community_clips.reimport_current_generation(g,'discord:'||uid::text)=gen AND r.purpose='web_manual_upload'
 AND NOT EXISTS(SELECT 1 FROM community_clips.reimport_consent_revocations v WHERE (v.guild_id,v.consent_operation_id)=(r.guild_id,r.operation_id)))
$revocable$;
REVOKE ALL ON FUNCTION community_clips.reimport_upload_revocable(text,bigint,uuid) FROM PUBLIC;
DO $safety_acl$
BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT EXECUTE ON FUNCTION community_clips.reimport_upload_revocable(text,bigint,uuid) TO deadlock;
 END IF;
END $safety_acl$;

CREATE FUNCTION community_clips.guard_erasure_tombstone() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $f$
BEGIN
 IF TG_OP<>'UPDATE' THEN
   RAISE EXCEPTION 'global erasure tombstone is permanent' USING ERRCODE='23514';
 END IF;
 IF (NEW.subject_hash,NEW.created_at) IS DISTINCT FROM (OLD.subject_hash,OLD.created_at)
 OR NEW.last_erased_at<OLD.last_erased_at THEN
   RAISE EXCEPTION 'erasure tombstone regression' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END $f$;
CREATE TRIGGER erasure_tombstone_guard BEFORE UPDATE OR DELETE ON community_clips.erased_subjects
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_erasure_tombstone();
CREATE TRIGGER erasure_tombstone_no_truncate BEFORE TRUNCATE ON community_clips.erased_subjects
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER erasure_blocks_no_delete BEFORE DELETE ON community_clips.erasure_blocks
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER erasure_blocks_no_truncate BEFORE TRUNCATE ON community_clips.erasure_blocks
 FOR EACH STATEMENT EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON FUNCTION community_clips.guard_erasure_tombstone() FROM PUBLIC;

-- The live revoke port returns only the bound historical receipt metadata
-- for its authenticated subject. The receipt is immutable even after a
-- newer generation has been established.
CREATE FUNCTION community_clips.reimport_revocation_journal(g text,uid bigint,gen uuid,op uuid)
 RETURNS TABLE(consent_operation_id uuid,revoked_at timestamptz,source_restore_id uuid)
 LANGUAGE sql STABLE SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $f$
 SELECT v.consent_operation_id,v.revoked_at,f.restore_id
 FROM community_clips.reimport_consent_revocations v
 JOIN community_clips.reimport_consent_receipts c ON (c.guild_id,c.operation_id)=(v.guild_id,v.consent_operation_id)
 CROSS JOIN community_clips.privacy_restore_fence f
 WHERE v.guild_id=g AND v.operation_id=op AND c.subject_hash=community_clips.subject_hash('discord:'||uid::text)
 AND c.generation=gen AND c.purpose='web_manual_upload' AND f.singleton
 $f$;
REVOKE ALL ON FUNCTION community_clips.reimport_revocation_journal(text,bigint,uuid,uuid) FROM PUBLIC;
-- A new positive consent requires the sealed transactional producer.
-- Negative revocations may persist a detectable gap when keys are absent.
CREATE FUNCTION community_clips.require_reimport_journal() RETURNS trigger
 LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $f$
DECLARE event_kind text;
BEGIN
 event_kind:=CASE TG_TABLE_NAME WHEN 'reimport_consent_receipts' THEN 'consent' ELSE 'revoke' END;
 IF NOT EXISTS(SELECT 1 FROM community_clips.privacy_journal_outbox j
 WHERE j.domain='reimport_upload' AND j.tenant=NEW.guild_id AND j.operation_id=NEW.operation_id
 AND j.kind=event_kind AND (event_kind='revoke' OR j.sealed_payload IS NOT NULL))
 THEN RAISE EXCEPTION 'missing transactional reimport journal event' USING ERRCODE='23514'; END IF;
 RETURN NULL;
END $f$;
CREATE CONSTRAINT TRIGGER reimport_consent_journal AFTER INSERT ON community_clips.reimport_consent_receipts
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION community_clips.require_reimport_journal();
CREATE CONSTRAINT TRIGGER reimport_revocation_journal AFTER INSERT ON community_clips.reimport_consent_revocations
 DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION community_clips.require_reimport_journal();
REVOKE ALL ON FUNCTION community_clips.require_reimport_journal() FROM PUBLIC;
DO $acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
   GRANT EXECUTE ON FUNCTION community_clips.reimport_revocation_journal(text,bigint,uuid,uuid) TO deadlock;
 END IF;
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_restore') THEN
   GRANT SELECT,INSERT ON community_clips.reimport_consent_receipts,community_clips.reimport_consent_revocations TO ccs_privacy_restore;
   GRANT SELECT ON community_clips.submission_intents TO ccs_privacy_restore;
   GRANT UPDATE(actor_id,creator_id,input,cancelled_at) ON community_clips.submission_intents TO ccs_privacy_restore;
   GRANT EXECUTE ON FUNCTION community_clips.reimport_current_generation(text,text),community_clips.reimport_intent_allowed(text,text,text,uuid,timestamptz,jsonb) TO ccs_privacy_restore;
 END IF;
END $acl$;
CREATE TRIGGER reimport_consent_recovery_bound BEFORE INSERT ON community_clips.reimport_consent_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
CREATE TRIGGER reimport_revocation_recovery_bound BEFORE INSERT ON community_clips.reimport_consent_revocations
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_scout_recovery_write();
