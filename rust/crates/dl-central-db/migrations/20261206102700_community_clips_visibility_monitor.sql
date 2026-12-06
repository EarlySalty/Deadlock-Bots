-- Active read-only provider checks are separate from publication evidence,
-- operator reviews and mutation leases. Store no duplicate remote IDs or secrets.
CREATE TABLE community_clips.publication_visibility_checks (
 guild_id text NOT NULL, publication_id uuid NOT NULL,
 task_id uuid NOT NULL, claim_binding bytea NOT NULL CHECK(octet_length(claim_binding)=32),
 claimed_at timestamptz NOT NULL, claimed_until timestamptz, next_check timestamptz NOT NULL,
 observed_binding bytea CHECK(octet_length(observed_binding)=32),
 observed_at timestamptz,
 outcome text CHECK(outcome IN ('observed','unknown','unavailable','quota','denied')),
 visibility text CHECK(visibility IN ('private','unlisted','public')),
 processing text CHECK(processing IN ('processing','succeeded','failed')),
 PRIMARY KEY(guild_id,publication_id), UNIQUE(guild_id,task_id),
 FOREIGN KEY(guild_id,publication_id) REFERENCES community_clips.publications,
 CHECK((observed_at IS NULL AND observed_binding IS NULL AND outcome IS NULL)
    OR (observed_at IS NOT NULL AND observed_binding IS NOT NULL AND outcome IS NOT NULL)),
 CHECK((outcome='observed' AND visibility IS NOT NULL AND processing IS NOT NULL)
    OR (outcome IS DISTINCT FROM 'observed' AND visibility IS NULL AND processing IS NULL))
);
-- Never issue checks for erased subjects, unknown IDs, disabled guilds or
-- non-YouTube objects. Target removal is reported as unverified, not probed.
CREATE VIEW community_clips.visibility_monitor_subjects AS
 SELECT p.guild_id,p.publication_id,p.lease_generation,p.video_id,p.target_channel_ref,p.privacy,
        p.target_channel_ref=ANY(s.target_channels) AS allowed,
        sha256(convert_to(jsonb_build_array(p.lease_generation,p.state,p.privacy,p.target_channel_ref,p.video_id)::text,'UTF8')) AS binding
 FROM community_clips.publications p JOIN community_clips.guild_settings s USING(guild_id)
 WHERE s.enabled AND p.platform='youtube' AND p.video_id ~ '^[A-Za-z0-9_-]{11}$'
   AND p.state IN ('private','public','uncertain','cancelled','failed')
   AND NOT EXISTS (SELECT 1 FROM community_clips.privacy_deliveries d
      WHERE d.guild_id=p.guild_id AND d.publication_id=p.publication_id AND d.consumer='publisher');
-- Invalidate in-flight claims even if a target or feature flag is changed
-- and then restored before the old claim expires. Preserve the old evidence.
CREATE FUNCTION community_clips.invalidate_visibility_claims() RETURNS trigger LANGUAGE plpgsql AS $fence$
BEGIN
 IF OLD.enabled IS DISTINCT FROM NEW.enabled OR OLD.target_channels IS DISTINCT FROM NEW.target_channels THEN
   UPDATE community_clips.publication_visibility_checks
      SET claimed_until=clock_timestamp()-interval '1 second',next_check=clock_timestamp()
    WHERE guild_id=NEW.guild_id AND claimed_until IS NOT NULL;
 END IF;
 RETURN NEW;
END
$fence$;
CREATE TRIGGER invalidate_visibility_claims AFTER UPDATE OF enabled,target_channels
 ON community_clips.guild_settings FOR EACH ROW EXECUTE FUNCTION community_clips.invalidate_visibility_claims();
REVOKE EXECUTE ON FUNCTION community_clips.invalidate_visibility_claims() FROM PUBLIC;
-- Retain the legacy health fields for diagnosis. Active observations have their
-- own timestamps and must never be mistaken for old upload receipts.
ALTER FUNCTION community_clips.operational_health(text) RENAME TO operational_health_before_visibility_monitor;
CREATE FUNCTION community_clips.operational_health(g text) RETURNS jsonb LANGUAGE sql STABLE AS $health$
 WITH legacy AS (SELECT community_clips.operational_health_before_visibility_monitor(g) AS h),
 stats AS (
  SELECT count(*) FILTER(WHERE current_observation AND (visibility IS DISTINCT FROM privacy OR processing IS DISTINCT FROM 'succeeded')) AS mismatches,
         count(*) FILTER(WHERE NOT current_observation) AS unverified,
         max(observed_at) FILTER(WHERE current_observation) AS last_observed
  FROM (
   SELECT p.privacy,c.visibility,c.processing,c.observed_at,
    coalesce(p.allowed AND c.observed_binding=p.binding AND c.outcome='observed'
             AND c.observed_at>=statement_timestamp()-interval '30 minutes',false) AS current_observation
   FROM community_clips.visibility_monitor_subjects p LEFT JOIN community_clips.publication_visibility_checks c USING(guild_id,publication_id)
   WHERE p.guild_id=g
  ) q
 )
 , legacy_unmonitored AS (
 SELECT count(*) AS n FROM community_clips.publications p JOIN LATERAL
   (SELECT observed_visibility FROM community_clips.publication_evidence e
    WHERE e.guild_id=g AND e.publication_id=p.publication_id AND e.observed_visibility IS NOT NULL
    ORDER BY received_at DESC,event_id DESC LIMIT 1) o ON true
 WHERE p.guild_id=g AND p.state IN ('public','private','uncertain')
   AND p.privacy IS DISTINCT FROM o.observed_visibility
   AND NOT EXISTS (SELECT 1 FROM community_clips.visibility_monitor_subjects m
                    WHERE m.guild_id=p.guild_id AND m.publication_id=p.publication_id)
 )
 SELECT h || jsonb_build_object(
  'visibility_legacy_evidence',h->'visibility',
  'visibility_legacy_unmonitored',n,
  'visibility_active_mismatches',mismatches,'visibility_active_unverified',unverified,
  'visibility_active_observed_at',last_observed,
  'visibility',CASE WHEN EXISTS(SELECT 1 FROM community_clips.guild_settings WHERE guild_id=g AND enabled)
       THEN mismatches+unverified+n ELSE coalesce((h->>'visibility')::bigint,0) END)
 FROM legacy,stats,legacy_unmonitored
$health$;
REVOKE ALL ON community_clips.publication_visibility_checks,community_clips.visibility_monitor_subjects FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION community_clips.operational_health(text) FROM PUBLIC;
DO $grant$ BEGIN
 IF EXISTS(SELECT FROM pg_roles WHERE rolname='deadlock') THEN
   GRANT SELECT,INSERT,UPDATE ON community_clips.publication_visibility_checks TO deadlock;
   GRANT SELECT ON community_clips.visibility_monitor_subjects TO deadlock;
   GRANT EXECUTE ON FUNCTION community_clips.operational_health(text),community_clips.invalidate_visibility_claims() TO deadlock;
 END IF;
END $grant$;
