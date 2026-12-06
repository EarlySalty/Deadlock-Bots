-- Additive WEB contest storage. No automatic activation or backfill of native polls.
CREATE TABLE community_clips.web_vote_policies (
 guild_id text NOT NULL REFERENCES community_clips.guild_settings(guild_id),
 version bigint NOT NULL CHECK(version>0),
 max_choices smallint NOT NULL CHECK(max_choices BETWEEN 1 AND 100),
 duration_seconds integer NOT NULL CHECK(duration_seconds BETWEEN 60 AND 2678400),
 eligibility text NOT NULL CHECK(eligibility='current_member'),
 tie_rule text NOT NULL CHECK(tie_rule IN ('shared_rank','publication_position')),
 approved_at timestamptz NOT NULL,
 PRIMARY KEY(guild_id,version)
);
CREATE TRIGGER immutable_web_vote_policy BEFORE UPDATE OR DELETE ON community_clips.web_vote_policies
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
CREATE TABLE community_clips.web_vote_contests (
 guild_id text NOT NULL,
 contest_id uuid NOT NULL,
 publication_id uuid NOT NULL,
 generation bigint NOT NULL CHECK(generation>=0),
 confirmation_event uuid NOT NULL,
 manifest_hash text NOT NULL CHECK(manifest_hash ~ '^[0-9a-f]{64}$'),
 policy_version bigint NOT NULL,
 voter_key_version integer NOT NULL CHECK(voter_key_version>0),
 opens_at timestamptz NOT NULL,
 closes_at timestamptz NOT NULL CHECK(closes_at>opens_at),
 state text NOT NULL DEFAULT 'open' CHECK(state IN ('open','cancelled','finalized')),
 revision bigint NOT NULL DEFAULT 0 CHECK(revision>=0),
 tally_redacted boolean NOT NULL DEFAULT false,
 PRIMARY KEY(guild_id,contest_id),
 UNIQUE(guild_id,publication_id,generation),
 UNIQUE(guild_id,confirmation_event),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications(guild_id,publication_id),
 FOREIGN KEY(guild_id,policy_version) REFERENCES community_clips.web_vote_policies(guild_id,version)
);
CREATE TABLE community_clips.web_vote_candidates (
 guild_id text NOT NULL,
 contest_id uuid NOT NULL,
 clip_id uuid NOT NULL,
 position integer NOT NULL CHECK(position>0),
 PRIMARY KEY(guild_id,contest_id,clip_id),
 UNIQUE(guild_id,contest_id,position),
 FOREIGN KEY(guild_id,contest_id) REFERENCES community_clips.web_vote_contests(guild_id,contest_id)
);
CREATE TABLE community_clips.web_vote_ballots (
 guild_id text NOT NULL,
 contest_id uuid NOT NULL,
 voter_key bytea NOT NULL CHECK(octet_length(voter_key)=32),
 operation_id uuid NOT NULL,
 choices uuid[] NOT NULL CHECK(cardinality(choices) BETWEEN 1 AND 100),
 PRIMARY KEY(guild_id,contest_id,voter_key),
 UNIQUE(guild_id,contest_id,operation_id),
 FOREIGN KEY(guild_id,contest_id) REFERENCES community_clips.web_vote_contests(guild_id,contest_id)
);
CREATE TABLE community_clips.web_vote_tallies (
 guild_id text NOT NULL,
 contest_id uuid NOT NULL,
 result jsonb NOT NULL CHECK(jsonb_typeof(result)='array'),
 finalized_at timestamptz NOT NULL DEFAULT clock_timestamp(),
 PRIMARY KEY(guild_id,contest_id),
 FOREIGN KEY(guild_id,contest_id) REFERENCES community_clips.web_vote_contests(guild_id,contest_id)
);
CREATE TRIGGER immutable_web_vote_tally BEFORE UPDATE OR DELETE ON community_clips.web_vote_tallies
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.web_vote_policies,community_clips.web_vote_contests,
 community_clips.web_vote_candidates,community_clips.web_vote_ballots,community_clips.web_vote_tallies FROM PUBLIC;
-- Voter keys are per-contest, purpose-bound protected pseudonyms. No raw Discord ID.
-- QA/PRIVACY: registry, erasure-before-release, key custody/rotation and retention
-- must be completed before enabling the voter identity port. No default policy row.
DO $$ BEGIN
 IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
  GRANT SELECT ON community_clips.web_vote_policies TO deadlock;
  GRANT SELECT,INSERT,UPDATE(state,revision,tally_redacted) ON community_clips.web_vote_contests TO deadlock;
  GRANT SELECT,INSERT ON community_clips.web_vote_candidates,community_clips.web_vote_ballots,community_clips.web_vote_tallies TO deadlock;
  GRANT DELETE ON community_clips.web_vote_ballots TO deadlock;
 END IF;
END $$;
INSERT INTO core.privacy_field_registry(schema_name,table_name,column_name,data_category,retention_action,erasure_action,owner_service,reason)
VALUES ('community_clips','web_vote_ballots','voter_key','pseudonym','expire_with_domain','manual_review','dl-community-clips','Purpose-bound per-contest protected voter identity; activation requires Privacy erasure and retention integration');

-- Approved, evidence-bound release cutover. No runtime grants to insert or
-- update readiness. A per-publication dispatch mode is pinned before a
-- Discord side effect so lost ACKs and restarts cannot switch message bodies.
CREATE TABLE community_clips.web_vote_cutovers (
 guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings,
 policy_version bigint NOT NULL,
 approved_at timestamptz NOT NULL,
 verified_release text NOT NULL CHECK(verified_release~'^[0-9a-f]{40}$'),
 evidence_sha256 text NOT NULL CHECK(evidence_sha256~'^[0-9a-f]{64}$'),
 FOREIGN KEY(guild_id,policy_version) REFERENCES community_clips.web_vote_policies
);
-- Approved evidence is immutable. The insertion takes the same fence as
-- fanout, allowing the service's read-only role to read without FOR SHARE.
CREATE FUNCTION community_clips.guard_web_vote_cutover() RETURNS trigger
 LANGUAGE plpgsql SET search_path=pg_catalog,pg_temp AS $cutover$
BEGIN
 PERFORM community_clips.lock_privacy_fence();
 PERFORM 1 FROM community_clips.guild_settings WHERE guild_id=NEW.guild_id FOR UPDATE;
 IF NOT FOUND OR NEW.approved_at>clock_timestamp() THEN
  RAISE EXCEPTION 'invalid voting cutover evidence' USING ERRCODE='23514';
 END IF;
 RETURN NEW;
END
$cutover$;
CREATE TRIGGER guard_web_vote_cutover BEFORE INSERT ON community_clips.web_vote_cutovers
 FOR EACH ROW EXECUTE FUNCTION community_clips.guard_web_vote_cutover();
CREATE TRIGGER immutable_web_vote_cutover BEFORE UPDATE OR DELETE ON community_clips.web_vote_cutovers
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON FUNCTION community_clips.guard_web_vote_cutover() FROM PUBLIC;
CREATE TABLE community_clips.web_vote_dispatch_modes (
 guild_id text NOT NULL,
 publication_id uuid NOT NULL,
 announcement_event uuid NOT NULL,
 mode text NOT NULL CHECK(mode IN ('native','web')),
 policy_version bigint,
 confirmation_event uuid,
 PRIMARY KEY(guild_id,publication_id),
 UNIQUE(guild_id,announcement_event),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 FOREIGN KEY(guild_id,policy_version) REFERENCES community_clips.web_vote_policies,
 CHECK((mode='native' AND policy_version IS NULL AND confirmation_event IS NULL)
 OR (mode='web' AND policy_version IS NOT NULL AND confirmation_event IS NOT NULL))
);
CREATE TRIGGER immutable_web_vote_dispatch BEFORE UPDATE OR DELETE ON community_clips.web_vote_dispatch_modes
 FOR EACH ROW EXECUTE FUNCTION community_clips.immutable();
REVOKE ALL ON community_clips.web_vote_cutovers,community_clips.web_vote_dispatch_modes FROM PUBLIC;
DO $$ BEGIN IF EXISTS(SELECT 1 FROM pg_roles WHERE rolname='deadlock') THEN
 GRANT SELECT ON community_clips.web_vote_cutovers TO deadlock;
 GRANT SELECT,INSERT ON community_clips.web_vote_dispatch_modes TO deadlock;
END IF; END $$;
