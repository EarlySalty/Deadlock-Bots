-- Additive isolated WEB migration. QA must verify release/ledger before applying.
-- Additive; no backfill of implicit moderator/cutter/dashboard-read privileges.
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
-- QA: grant SELECT on policy/mapping to the least-privileged authoritative readers,
-- restrict policy and mapping writes to management role; audit INSERT-only.
-- P3 owner evidence reference via protected actor-evidence port; no raw identity in audit.
