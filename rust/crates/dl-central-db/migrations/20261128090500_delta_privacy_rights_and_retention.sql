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
