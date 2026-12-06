CREATE TABLE community_clips.web_permission_policy (
    guild_id text PRIMARY KEY REFERENCES community_clips.guild_settings(guild_id),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0)
);
CREATE TABLE community_clips.web_role_permissions (
    guild_id text NOT NULL REFERENCES community_clips.web_permission_policy(guild_id),
    role_id text NOT NULL CHECK (role_id ~ '^[1-9][0-9]{0,19}$' AND role_id <> guild_id),
    action text NOT NULL CHECK (action IN ('read','edit','review','export','upload','approve','schedule','publish','vote.manage','incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack')),
    PRIMARY KEY (guild_id,role_id,action)
);
CREATE TABLE community_clips.web_permission_audit (
    guild_id text NOT NULL REFERENCES community_clips.web_permission_policy(guild_id),
    revision bigint NOT NULL CHECK (revision > 0),
    previous_mapping jsonb NOT NULL CHECK (jsonb_typeof(previous_mapping)='array'),
    current_mapping jsonb NOT NULL CHECK (jsonb_typeof(current_mapping)='array'),
    changed_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    actor_kind text NOT NULL DEFAULT 'configured_owner' CHECK (actor_kind='configured_owner'),
    PRIMARY KEY (guild_id,revision)
);
REVOKE ALL ON community_clips.web_permission_policy, community_clips.web_role_permissions, community_clips.web_permission_audit FROM PUBLIC;
CREATE FUNCTION community_clips.web_permission_revision(g text, subject text, roles text[], act text)
RETURNS bigint LANGUAGE sql STABLE SECURITY INVOKER AS $$
 SELECT coalesce(p.revision,0) FROM community_clips.guild_settings s
 LEFT JOIN community_clips.web_permission_policy p USING(guild_id)
 WHERE s.guild_id=g
 AND act IN ('read','edit','review','export','upload','approve','schedule','publish','vote.manage','incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack','configure','roles.manage','targets.manage')
 AND (s.enabled OR act IN ('incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack','roles.manage'))
 AND (community_clips.privacy_restore_ready() OR act IN ('incident','operator.inspect','operator.resolve','operator.retry','team.read','team.ack','roles.manage'))
 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects e WHERE e.subject_hash=community_clips.subject_hash('discord:'||subject))
 AND (s.owner_id=subject OR (act NOT IN ('configure','roles.manage','targets.manage')
  AND EXISTS(SELECT 1 FROM community_clips.web_role_permissions r
   WHERE r.guild_id=s.guild_id AND r.role_id<>s.guild_id AND r.role_id=ANY(roles) AND r.action=act)));
$$;
REVOKE ALL ON FUNCTION community_clips.web_permission_revision(text,text,text[],text) FROM PUBLIC;
DO $$ BEGIN
 IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
  GRANT SELECT,INSERT,UPDATE(revision) ON community_clips.web_permission_policy TO deadlock;
  GRANT SELECT,INSERT,DELETE ON community_clips.web_role_permissions TO deadlock;
  GRANT SELECT,INSERT ON community_clips.web_permission_audit TO deadlock;
  GRANT EXECUTE ON FUNCTION community_clips.web_permission_revision(text,text,text[],text) TO deadlock;
 END IF;
END $$;
