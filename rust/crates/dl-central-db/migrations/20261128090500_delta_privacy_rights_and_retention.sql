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
   PERFORM community_clips.retire_web_intents_for_subject(g,subject);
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


CREATE OR REPLACE FUNCTION community_clips.observe_eligibility(g text,c text,e boolean,observed timestamptz)
RETURNS boolean LANGUAGE plpgsql AS $observe$
DECLARE accepted boolean;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=g FOR UPDATE;
 IF NOT FOUND OR e IS NULL OR observed IS NULL OR observed>clock_timestamp()
 OR c !~ '^twitch:[1-9][0-9]{0,19}$'
 OR EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(c))
 THEN RETURN false; END IF;
 INSERT INTO community_clips.creator_eligibility(guild_id,creator_id,eligible,observed_at)
 VALUES(g,c,e,observed)
 ON CONFLICT(guild_id,creator_id) DO UPDATE SET eligible=excluded.eligible,
 auto_eligible=community_clips.creator_eligibility.auto_eligible AND excluded.eligible,
 observed_at=excluded.observed_at
 WHERE community_clips.creator_eligibility.observed_at<excluded.observed_at;
 accepted:=FOUND;
 IF accepted AND NOT e THEN
   UPDATE community_clips.effective_grants SET ingest_current=false
    WHERE guild_id=g AND creator_id=c AND status='active' AND ingest_current AND scope_source_id IS NULL;
   UPDATE community_clips.web_submission_intents SET cancelled_at=clock_timestamp()
    WHERE guild_id=g AND creator_id=c AND consumed_at IS NULL AND cancelled_at IS NULL;
 END IF;
 RETURN accepted;
END $observe$;

-- Website intake: the only raw identity retained here is needed to recheck
-- current membership/creator binding for the pending operation. Erasure
-- removes the complete row; it never changes the original grant evidence.
CREATE TABLE community_clips.web_intent_policies (
 guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings,
 revision bigint NOT NULL CHECK(revision>0),
 file_enabled boolean NOT NULL DEFAULT false,
 twitch_enabled boolean NOT NULL DEFAULT false,
 max_bytes bigint NOT NULL CHECK(max_bytes>0),
 ttl_seconds integer NOT NULL CHECK(ttl_seconds BETWEEN 60 AND 86400),
 approved_at timestamptz,
 CHECK(approved_at IS NOT NULL OR (NOT file_enabled AND NOT twitch_enabled))
);
CREATE TABLE community_clips.web_submission_intents (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings,
 operation_id uuid NOT NULL,
 revision bigint NOT NULL DEFAULT 1 CHECK(revision>0),
 policy_revision bigint NOT NULL CHECK(policy_revision>0),
 actor_id text CHECK(actor_id ~ '^discord:[1-9][0-9]{0,19}$'),
 creator_id text CHECK(creator_id ~ '^(discord|twitch):[1-9][0-9]{0,19}$'),
 actor_key_version integer NOT NULL CHECK(actor_key_version>0),
 actor_binding text NOT NULL CHECK(actor_binding ~ '^[0-9a-f]{64}$'),
 rights_binding text NOT NULL CHECK(rights_binding ~ '^[0-9a-f]{64}$'),
 source jsonb,
 credit jsonb,
 attestation jsonb,
 redacted_at timestamptz,
 created_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 expires_epoch bigint NOT NULL CHECK(expires_epoch>0),
 upload_id uuid,
 cancelled_at timestamptz,
 consumed_at timestamptz, consumed_clip uuid, consumed_grant uuid,
 PRIMARY KEY(guild_id,operation_id),
 CHECK((consumed_at IS NULL AND consumed_clip IS NULL AND consumed_grant IS NULL)
 OR (consumed_at IS NOT NULL AND consumed_clip IS NOT NULL AND consumed_grant IS NOT NULL)),
 CHECK(cancelled_at IS NULL OR consumed_at IS NULL),
 CHECK((redacted_at IS NULL AND actor_id IS NOT NULL AND creator_id IS NOT NULL AND source IS NOT NULL
  AND credit IS NOT NULL AND attestation IS NOT NULL)
 OR (redacted_at IS NOT NULL AND actor_id IS NULL AND creator_id IS NULL AND source IS NULL
  AND credit IS NULL AND attestation IS NULL AND (cancelled_at IS NOT NULL OR consumed_at IS NOT NULL)))
);
CREATE INDEX web_submission_intents_actor ON community_clips.web_submission_intents(actor_id);
CREATE INDEX web_submission_intents_creator ON community_clips.web_submission_intents(creator_id);
CREATE FUNCTION community_clips.web_intent_immutable() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $intent$
BEGIN
 IF TG_OP='DELETE' THEN RAISE EXCEPTION 'web operation tombstone must not be deleted' USING ERRCODE='23514'; END IF;
 IF (NEW.guild_id,NEW.operation_id,NEW.revision,NEW.policy_revision,
 NEW.actor_key_version,NEW.actor_binding,NEW.rights_binding,NEW.created_at,NEW.expires_epoch)
 IS DISTINCT FROM (OLD.guild_id,OLD.operation_id,OLD.revision,OLD.policy_revision,
 OLD.actor_key_version,OLD.actor_binding,OLD.rights_binding,OLD.created_at,OLD.expires_epoch)
 OR (OLD.upload_id IS NOT NULL AND NEW.upload_id IS DISTINCT FROM OLD.upload_id)
 OR (OLD.cancelled_at IS NOT NULL AND NEW.cancelled_at IS DISTINCT FROM OLD.cancelled_at)
 OR (OLD.consumed_at IS NOT NULL AND (NEW.consumed_at,NEW.consumed_clip,NEW.consumed_grant) IS DISTINCT FROM
 (OLD.consumed_at,OLD.consumed_clip,OLD.consumed_grant))
 OR (OLD.redacted_at IS NOT NULL AND NEW IS DISTINCT FROM OLD)
 THEN RAISE EXCEPTION 'immutable submission intent' USING ERRCODE='23514'; END IF;
 -- A cancellation retires the raw input automatically; a subject erasure
 -- may also scrub an already-consumed intent without destroying its tuple.
 IF NEW.cancelled_at IS NOT NULL OR NEW.redacted_at IS NOT NULL THEN
   NEW.redacted_at:=coalesce(OLD.redacted_at,clock_timestamp());
   NEW.actor_id:=NULL;NEW.creator_id:=NULL;NEW.source:=NULL;NEW.credit:=NULL;NEW.attestation:=NULL;
 ELSIF (NEW.actor_id,NEW.creator_id,NEW.source,NEW.credit,NEW.attestation) IS DISTINCT FROM
 (OLD.actor_id,OLD.creator_id,OLD.source,OLD.credit,OLD.attestation)
 THEN RAISE EXCEPTION 'immutable submission declarations' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $intent$;
CREATE TRIGGER web_submission_intent_immutable BEFORE UPDATE OR DELETE ON community_clips.web_submission_intents
 FOR EACH ROW EXECUTE FUNCTION community_clips.web_intent_immutable();
REVOKE ALL ON community_clips.web_intent_policies,community_clips.web_submission_intents FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.web_intent_immutable() FROM PUBLIC;
DO $intents$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.web_intent_policies TO deadlock;
  GRANT SELECT,INSERT,UPDATE(upload_id,cancelled_at,consumed_at,consumed_clip,consumed_grant)
   ON community_clips.web_submission_intents TO deadlock;
 END IF;
END $intents$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES
 ('community_clips','web_submission_intents','actor_id','user_id','expire_with_domain','redact_on_user_delete','dl-community-clips','Raw identity scrubbed by creator or actor erasure; operation tombstone persists'),
 ('community_clips','web_submission_intents','creator_id','user_id','expire_with_domain','redact_on_user_delete','dl-community-clips','Raw identity scrubbed by creator or actor erasure; operation tombstone persists'),
 ('community_clips','web_submission_intents','source','json_payload','expire_with_domain','redact_on_user_delete','dl-community-clips','Source intent scrubbed on cancellation or subject erasure'),
 ('community_clips','web_submission_intents','credit','json_payload','expire_with_domain','redact_on_user_delete','dl-community-clips','Credit intent scrubbed on cancellation or subject erasure'),
 ('community_clips','web_submission_intents','attestation','json_payload','expire_with_domain','redact_on_user_delete','dl-community-clips','Raw consent payload scrubbed; immutable grant evidence separate'),
 ('community_clips','web_submission_intents','actor_binding','pseudonym','expire_with_domain','retain_hash_only','dl-community-clips','Purpose-bound HMAC retained in irreversible operation tombstone'),
 ('community_clips','web_submission_intents','rights_binding','content_hash','expire_with_domain','retain_hash_only','dl-community-clips','Authenticated intent binding retained in irreversible operation tombstone');

CREATE FUNCTION community_clips.retire_web_intents_for_subject(g text,subject text) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $retire$
DECLARE n bigint;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(subject))
 THEN RAISE EXCEPTION 'subject erasure fence required' USING ERRCODE='23514'; END IF;
 UPDATE community_clips.web_submission_intents SET redacted_at=clock_timestamp(),
 cancelled_at=CASE WHEN consumed_at IS NULL THEN coalesce(cancelled_at,clock_timestamp()) ELSE NULL END
 WHERE guild_id=g AND redacted_at IS NULL AND (actor_id=subject OR creator_id=subject);
 GET DIAGNOSTICS n=ROW_COUNT;
 RETURN n;
END $retire$;
CREATE FUNCTION community_clips.expire_web_intents(max_rows integer) RETURNS bigint
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $expire$
DECLARE n bigint;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 WITH due AS (
  SELECT guild_id,operation_id FROM community_clips.web_submission_intents
  WHERE consumed_at IS NULL AND cancelled_at IS NULL AND redacted_at IS NULL
  AND expires_epoch<=floor(extract(epoch FROM clock_timestamp()))::bigint
  ORDER BY expires_epoch,guild_id,operation_id LIMIT greatest(1,least(coalesce(max_rows,1),500))
  FOR UPDATE
 )
 UPDATE community_clips.web_submission_intents i SET cancelled_at=clock_timestamp()
 FROM due WHERE (i.guild_id,i.operation_id)=(due.guild_id,due.operation_id);
 GET DIAGNOSTICS n=ROW_COUNT;
 RETURN n;
END $expire$;
REVOKE ALL ON FUNCTION community_clips.retire_web_intents_for_subject(text,text),
 community_clips.expire_web_intents(integer) FROM PUBLIC;
DO $intent_cleanup$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  REVOKE DELETE,TRUNCATE ON community_clips.web_submission_intents FROM deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.retire_web_intents_for_subject(text,text),
   community_clips.expire_web_intents(integer) TO deadlock;
 END IF;
END $intent_cleanup$;

-- Historical ZIP creation dates are unknown unless independently established.
ALTER TABLE community_clips.exports ADD COLUMN retention_created_at timestamptz;
ALTER TABLE community_clips.exports ALTER COLUMN retention_created_at SET DEFAULT clock_timestamp();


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
BEGIN
 IF NOT EXISTS(SELECT 1 FROM community_clips.privacy_restore_fence f
 JOIN community_clips.privacy_replay_batches b ON b.restore_id=f.restore_id
 WHERE f.singleton AND f.blocked AND b.restore_id=NEW.restore_id AND b.stream=NEW.stream
 AND NEW.sequence>b.start_sequence AND NEW.sequence<=b.end_sequence)
 THEN RAISE EXCEPTION 'replay receipt outside bound restore range' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END
$replay$;
CREATE TRIGGER privacy_replay_receipt_range BEFORE INSERT ON community_clips.privacy_replay_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_privacy_replay_receipt();
CREATE TRIGGER immutable_privacy_replay_receipt BEFORE UPDATE OR DELETE ON community_clips.privacy_replay_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TRIGGER immutable_privacy_replay_batch BEFORE UPDATE OR DELETE ON community_clips.privacy_replay_batches
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.privacy_replay_batches,community_clips.privacy_replay_receipts FROM PUBLIC;
REVOKE ALL ON FUNCTION community_clips.guard_privacy_replay_receipt() FROM PUBLIC;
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


-- Conditional, independently approved minimization of immutable grant
-- identity fields. Neither Legal approval nor cutover is fabricated.
-- The event's non-identity facts and separate keyed projections survive.
CREATE TABLE community_clips.grant_minimization_policy (
 role text PRIMARY KEY CHECK(role IN ('actor','creator')),
 revision bigint NOT NULL CHECK(revision>0),
 enabled boolean NOT NULL DEFAULT false,
 approved_at timestamptz,
 CHECK(NOT enabled OR approved_at IS NOT NULL)
);
INSERT INTO community_clips.grant_minimization_policy(role,revision) VALUES('actor',1),('creator',1);
CREATE TABLE community_clips.grant_minimization_receipts (
 guild_id text NOT NULL,event_id uuid NOT NULL,role text NOT NULL CHECK(role IN ('actor','creator')),
 policy_revision bigint NOT NULL CHECK(policy_revision>0),
 key_version integer NOT NULL CHECK(key_version>0),
 subject_tag bytea NOT NULL CHECK(octet_length(subject_tag)=32),
 event_tag bytea NOT NULL CHECK(octet_length(event_tag)=32),
 proof bytea NOT NULL CHECK(octet_length(proof)=32),
 minimized_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,event_id,role),
 FOREIGN KEY(guild_id,event_id) REFERENCES community_clips.grant_events(guild_id,event_id)
);
REVOKE ALL ON community_clips.grant_minimization_policy,community_clips.grant_minimization_receipts FROM PUBLIC;
CREATE TRIGGER immutable_grant_minimization_receipts BEFORE UPDATE OR DELETE ON community_clips.grant_minimization_receipts
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE FUNCTION community_clips.grant_identity_minimization_guard() RETURNS trigger
LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $guard$
BEGIN
 IF TG_OP='DELETE' OR (to_jsonb(NEW)-'actor_id'-'creator_id') IS DISTINCT FROM (to_jsonb(OLD)-'actor_id'-'creator_id')
 OR (NEW.actor_id IS NOT DISTINCT FROM OLD.actor_id AND NEW.creator_id IS NOT DISTINCT FROM OLD.creator_id)
 THEN RAISE EXCEPTION 'immutable community clip evidence' USING ERRCODE='23514'; END IF;
 IF NEW.actor_id IS DISTINCT FROM OLD.actor_id AND (
 NEW.actor_id<>'erased:actor:'||OLD.event_id::text OR OLD.actor_id !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
 OR NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts r
  JOIN community_clips.grant_minimization_policy p USING(role)
  WHERE (r.guild_id,r.event_id)=(OLD.guild_id,OLD.event_id) AND r.role='actor'
  AND p.enabled AND p.approved_at IS NOT NULL AND p.revision=r.policy_revision)
 OR NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash(OLD.actor_id)))
 THEN RAISE EXCEPTION 'actor identity minimization not authorized' USING ERRCODE='23514'; END IF;
 IF NEW.creator_id IS DISTINCT FROM OLD.creator_id AND (
 NEW.creator_id<>'erased:creator:'||OLD.event_id::text OR OLD.creator_id !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
 OR NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_receipts r
  JOIN community_clips.grant_minimization_policy p USING(role)
  WHERE (r.guild_id,r.event_id)=(OLD.guild_id,OLD.event_id) AND r.role='creator'
  AND p.enabled AND p.approved_at IS NOT NULL AND p.revision=r.policy_revision)
 OR NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash(OLD.creator_id))
 OR EXISTS(SELECT 1 FROM community_clips.effective_grants g WHERE (g.guild_id,g.grant_id)=(OLD.guild_id,OLD.grant_id) AND g.status='active'))
 THEN RAISE EXCEPTION 'creator identity minimization not authorized' USING ERRCODE='23514'; END IF;
 RETURN NEW;
END $guard$;
DROP TRIGGER immutable_grant ON community_clips.grant_events;
CREATE TRIGGER immutable_grant BEFORE UPDATE OR DELETE ON community_clips.grant_events
 FOR EACH ROW EXECUTE FUNCTION community_clips.grant_identity_minimization_guard();
CREATE FUNCTION community_clips.minimize_grant_identity(g text,e uuid,which text,expected text,rev bigint,
 v integer,subject_proof bytea,event_proof bytea,mac bytea) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,pg_temp AS $min$
DECLARE actual text;
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 IF which NOT IN ('actor','creator') OR octet_length(mac)<>32
 OR expected !~ '^(discord|twitch):[1-9][0-9]{0,19}$'
 OR NOT EXISTS(SELECT 1 FROM community_clips.grant_minimization_policy WHERE role=which
 AND enabled AND approved_at IS NOT NULL AND revision=rev)
 OR NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash(expected))
 THEN RETURN false; END IF;
 SELECT CASE WHEN which='actor' THEN actor_id ELSE creator_id END INTO actual
 FROM community_clips.grant_events WHERE guild_id=g AND event_id=e FOR UPDATE;
 IF NOT FOUND OR actual IS DISTINCT FROM expected THEN RETURN false; END IF;
 IF which='actor' THEN
  IF NOT EXISTS(SELECT 1 FROM community_clips.grant_actor_evidence WHERE guild_id=g AND event_id=e
   AND key_version=v AND subject_tag=subject_proof AND event_tag=event_proof AND identity_kind='person' AND erasure_requested_at IS NOT NULL)
  THEN RETURN false; END IF;
 ELSE
  IF NOT EXISTS(SELECT 1 FROM community_clips.grant_creator_evidence WHERE guild_id=g AND event_id=e
   AND key_version=v AND subject_tag=subject_proof AND event_tag=event_proof AND identity_kind='person' AND erasure_requested_at IS NOT NULL)
  THEN RETURN false; END IF;
 END IF;
 INSERT INTO community_clips.grant_minimization_receipts(guild_id,event_id,role,policy_revision,key_version,subject_tag,event_tag,proof)
 VALUES(g,e,which,rev,v,subject_proof,event_proof,mac);
 IF which='actor' THEN
  UPDATE community_clips.grant_events SET actor_id='erased:actor:'||e::text WHERE guild_id=g AND event_id=e;
 ELSE
  UPDATE community_clips.grant_events SET creator_id='erased:creator:'||e::text WHERE guild_id=g AND event_id=e;
 END IF;
 RETURN true;
END $min$;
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
REVOKE ALL ON FUNCTION community_clips.minimize_grant_identity(text,uuid,text,text,bigint,integer,bytea,bytea,bytea),
 community_clips.grant_identity_minimization_guard(),community_clips.reject_minimized_grant_operation_reuse() FROM PUBLIC;
DO $min_acl$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.grant_minimization_policy,community_clips.grant_minimization_receipts TO deadlock;
 END IF;
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='ccs_privacy_minimizer') THEN
  GRANT USAGE ON SCHEMA community_clips TO ccs_privacy_minimizer;
  GRANT SELECT ON community_clips.grant_minimization_policy,community_clips.grant_minimization_receipts,
   community_clips.grant_events,community_clips.grant_actor_evidence,community_clips.grant_creator_evidence,
   community_clips.license_versions,community_clips.erased_subjects,community_clips.effective_grants TO ccs_privacy_minimizer;
  GRANT EXECUTE ON FUNCTION community_clips.minimize_grant_identity(text,uuid,text,text,bigint,integer,bytea,bytea,bytea),
   community_clips.lock_privacy_fence() TO ccs_privacy_minimizer;
 END IF;
END $min_acl$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','grant_minimization_receipts','subject_tag','pseudonym','retain_audit','retain_hash_only','dl-community-clips','Role-specific protected identity minimization proof'),
 ('community_clips','grant_minimization_receipts','event_tag','pseudonym','retain_audit','retain_hash_only','dl-community-clips','Bound immutable event tag'),
 ('community_clips','grant_minimization_receipts','proof','content_hash','retain_audit','retain_hash_only','dl-community-clips','Authenticated minimization receipt');
