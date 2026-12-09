CREATE OR REPLACE VIEW core.verified_twitch_links
WITH (security_barrier = true) AS
SELECT c.discord_id,
       c.platform_user_id AS twitch_user_id,
       c.verified,
       c.updated_at
  FROM core.discord_platform_connections c
 WHERE c.platform = 'twitch'
   AND c.verified = TRUE
   AND NOT EXISTS (
       SELECT 1 FROM core.user_privacy p
        WHERE p.user_id = c.discord_id
          AND (p.opted_out = TRUE OR p.deleted_at IS NOT NULL)
   );

REVOKE ALL ON core.verified_twitch_links FROM PUBLIC;

DO $grant$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'twitchdash') THEN
        GRANT USAGE ON SCHEMA core TO twitchdash;
        GRANT SELECT ON core.verified_twitch_links TO twitchdash;
        REVOKE ALL ON core.discord_platform_connections FROM twitchdash;
    END IF;
END
$grant$;
