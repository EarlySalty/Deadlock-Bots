SET LOCAL lock_timeout TO '5s';

CREATE SCHEMA IF NOT EXISTS guild_config;

CREATE TABLE IF NOT EXISTS guild_config.feature (
    guild_id bigint NOT NULL
        REFERENCES core.guild_installs (guild_id) ON DELETE RESTRICT,
    feature text NOT NULL
        CONSTRAINT feature_key_known CHECK (feature IN (
            'moderation',
            'moderation_ai',
            'brain',
            'coaching',
            'scrims',
            'tournaments',
            'pugs',
            'mentors',
            'clip_studio',
            'leave_survey',
            'miss_you',
            'survey_pulse',
            'dm_mentors',
            'dm_router_intro',
            'dm_router_feedback',
            'dm_voice_feedback',
            'dm_steam_nudge',
            'dm_reaction_roles',
            'dm_moderation_notice',
            'dm_lfg_watch',
            'dm_coaching_followup',
            'dm_clip_creators',
            'voice_lanes',
            'beginner_lanes',
            'duo_lanes',
            'rank_voice',
            'voice_status',
            'live_dot',
            'steam_link',
            'rank_roles',
            'lfg',
            'playtest_invites',
            'patch_notes',
            'passive_help',
            'faq',
            'tickets',
            'welcome',
            'rules',
            'activity_stats',
            'reaction_roles',
            'tags',
            'feedback',
            'team_applications',
            'invite_tracking'
        )),
    enabled boolean NOT NULL,
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_by bigint CHECK (updated_by > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, feature)
);

CREATE TABLE IF NOT EXISTS guild_config.change_log (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    feature text,
    setting text,
    old_value jsonb,
    new_value jsonb,
    actor_id bigint CHECK (actor_id > 0),
    source text NOT NULL
        CHECK (source IN ('dashboard', 'admin_form', 'command', 'setup', 'home_seed')),
    revision bigint CHECK (revision >= 0),
    changed_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS change_log_guild_time_idx
    ON guild_config.change_log (guild_id, changed_at);

CREATE TABLE IF NOT EXISTS core.guild_settings (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_by bigint CHECK (updated_by > 0),
    updated_at timestamptz NOT NULL DEFAULT now(),
    language text CHECK (language IN ('de', 'en')),
    language_confirmed_at timestamptz,
    time_zone text CHECK (time_zone <> ''),
    community_name text,
    invite_url text,
    admin_channel_id bigint CHECK (admin_channel_id > 0),
    mod_role_ids bigint[] CHECK (array_position(mod_role_ids, NULL) IS NULL AND 0 < ALL (mod_role_ids)),
    setup_completed_at timestamptz
);

CREATE TABLE IF NOT EXISTS guild_config.multi_server (
    id smallint PRIMARY KEY DEFAULT 1 CHECK (id = 1),
    foreign_enabled boolean NOT NULL DEFAULT false,
    stopped_features text[] NOT NULL DEFAULT '{}'
        CHECK (array_position(stopped_features, NULL) IS NULL),
    revision bigint NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_by bigint CHECK (updated_by > 0),
    updated_at timestamptz NOT NULL DEFAULT now()
);

INSERT INTO guild_config.multi_server (id) VALUES (1) ON CONFLICT (id) DO NOTHING;

CREATE TABLE IF NOT EXISTS guild_config.voice_lanes (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    router_channel_id bigint CHECK (router_channel_id > 0),
    router_panel_channel_id bigint CHECK (router_panel_channel_id > 0),
    router_info_channel_id bigint CHECK (router_info_channel_id > 0),
    excluded_channel_ids bigint[] CHECK (array_position(excluded_channel_ids, NULL) IS NULL AND 0 < ALL (excluded_channel_ids)),
    empty_lane_grace_seconds integer CHECK (empty_lane_grace_seconds >= 0),
    verified_role_id bigint CHECK (verified_role_id > 0),
    english_role_id bigint CHECK (english_role_id > 0),
    lurker_role_id bigint CHECK (lurker_role_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.voice_staging (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    channel_id bigint NOT NULL CHECK (channel_id > 0),
    lane_kind text NOT NULL CHECK (lane_kind <> ''),
    target_category_id bigint CHECK (target_category_id > 0),
    max_members integer CHECK (max_members BETWEEN 0 AND 99),
    min_rank integer CHECK (min_rank >= 0),
    position integer NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, channel_id)
);

CREATE TABLE IF NOT EXISTS guild_config.rank_voice (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    category_ids bigint[] CHECK (array_position(category_ids, NULL) IS NULL AND 0 < ALL (category_ids)),
    excluded_channel_ids bigint[] CHECK (array_position(excluded_channel_ids, NULL) IS NULL AND 0 < ALL (excluded_channel_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.beginner_lanes (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    beginner_role_id bigint CHECK (beginner_role_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.voice_status (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    category_ids bigint[] CHECK (array_position(category_ids, NULL) IS NULL AND 0 < ALL (category_ids)),
    excluded_channel_ids bigint[] CHECK (array_position(excluded_channel_ids, NULL) IS NULL AND 0 < ALL (excluded_channel_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.live_dot (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    role_id bigint CHECK (role_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.steam_link (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    verified_role_id bigint CHECK (verified_role_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.rank_role (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    rank_value integer NOT NULL,
    subrank integer NOT NULL,
    role_id bigint NOT NULL CHECK (role_id > 0),
    PRIMARY KEY (guild_id, rank_value, subrank)
);

CREATE TABLE IF NOT EXISTS guild_config.lfg (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    forum_channel_id bigint CHECK (forum_channel_id > 0),
    freetext_channel_id bigint CHECK (freetext_channel_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.lfg_forum_tag (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    purpose text NOT NULL CHECK (purpose IN ('casual', 'ranked', 'street_brawl', 'beginner', 'advanced', 'experienced', 'elite', 'any', 'active', 'looking')),
    tag_id bigint NOT NULL CHECK (tag_id > 0),
    PRIMARY KEY (guild_id, purpose)
);

CREATE TABLE IF NOT EXISTS guild_config.playtest_invites (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    request_channel_id bigint CHECK (request_channel_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.moderation (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    mod_channel_id bigint CHECK (mod_channel_id > 0),
    scan_channel_ids bigint[] CHECK (array_position(scan_channel_ids, NULL) IS NULL AND 0 < ALL (scan_channel_ids)),
    ignored_role_ids bigint[] CHECK (array_position(ignored_role_ids, NULL) IS NULL AND 0 < ALL (ignored_role_ids)),
    invite_allowlist text[] CHECK (array_position(invite_allowlist, NULL) IS NULL),
    timeout_minutes integer CHECK (timeout_minutes >= 0)
);

CREATE TABLE IF NOT EXISTS guild_config.moderation_rule (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    violation text NOT NULL CHECK (violation <> ''),
    action text NOT NULL CHECK (action <> ''),
    PRIMARY KEY (guild_id, violation)
);

CREATE TABLE IF NOT EXISTS guild_config.brain (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    readable_channel_ids bigint[] CHECK (array_position(readable_channel_ids, NULL) IS NULL AND 0 < ALL (readable_channel_ids)),
    daily_limit_per_user integer CHECK (daily_limit_per_user >= 0)
);

CREATE TABLE IF NOT EXISTS guild_config.passive_help (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    channel_ids bigint[] CHECK (array_position(channel_ids, NULL) IS NULL AND 0 < ALL (channel_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.faq (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    category_id bigint CHECK (category_id > 0),
    team_role_ids bigint[] CHECK (array_position(team_role_ids, NULL) IS NULL AND 0 < ALL (team_role_ids)),
    log_channel_id bigint CHECK (log_channel_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.faq_entry (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    entry_id bigint GENERATED BY DEFAULT AS IDENTITY,
    position integer NOT NULL DEFAULT 0,
    language text NOT NULL CHECK (language IN ('de', 'en')),
    question text NOT NULL CHECK (question <> ''),
    answer text NOT NULL CHECK (answer <> ''),
    PRIMARY KEY (guild_id, entry_id)
);

CREATE TABLE IF NOT EXISTS guild_config.tickets (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    category_id bigint CHECK (category_id > 0),
    team_role_ids bigint[] CHECK (array_position(team_role_ids, NULL) IS NULL AND 0 < ALL (team_role_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.welcome (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    channel_id bigint CHECK (channel_id > 0),
    text text
);

CREATE TABLE IF NOT EXISTS guild_config.rules (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    channel_id bigint CHECK (channel_id > 0),
    text text
);

CREATE TABLE IF NOT EXISTS guild_config.activity_stats (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    count_voice boolean,
    count_messages boolean,
    ignored_channel_ids bigint[] CHECK (array_position(ignored_channel_ids, NULL) IS NULL AND 0 < ALL (ignored_channel_ids)),
    min_users integer CHECK (min_users >= 1),
    leaderboards_public boolean,
    grace_period_seconds integer CHECK (grace_period_seconds >= 0),
    session_timeout_seconds integer CHECK (session_timeout_seconds >= 0),
    afk_timeout_seconds integer CHECK (afk_timeout_seconds >= 0),
    special_role_id bigint CHECK (special_role_id > 0),
    max_sessions_per_user integer CHECK (max_sessions_per_user >= 0)
);

CREATE TABLE IF NOT EXISTS guild_config.feedback (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    target_channel_id bigint CHECK (target_channel_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.survey_pulse (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    result_channel_id bigint CHECK (result_channel_id > 0),
    interval_days integer CHECK (interval_days >= 1),
    text_override text
);

CREATE TABLE IF NOT EXISTS guild_config.leave_survey (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    result_channel_id bigint CHECK (result_channel_id > 0),
    text_override text
);

CREATE TABLE IF NOT EXISTS guild_config.miss_you (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    absence_days integer CHECK (absence_days >= 1),
    excluded_role_ids bigint[] CHECK (array_position(excluded_role_ids, NULL) IS NULL AND 0 < ALL (excluded_role_ids)),
    target_channel_id bigint CHECK (target_channel_id > 0),
    text_override text
);

CREATE TABLE IF NOT EXISTS guild_config.team_applications (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    review_channel_id bigint CHECK (review_channel_id > 0),
    reviewer_role_ids bigint[] CHECK (array_position(reviewer_role_ids, NULL) IS NULL AND 0 < ALL (reviewer_role_ids)),
    offered_kinds text[] CHECK (array_position(offered_kinds, NULL) IS NULL)
);

CREATE TABLE IF NOT EXISTS guild_config.invite_tracking (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    log_channel_id bigint CHECK (log_channel_id > 0),
    excluded_channel_ids bigint[] CHECK (array_position(excluded_channel_ids, NULL) IS NULL AND 0 < ALL (excluded_channel_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.coaching (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    request_channel_id bigint CHECK (request_channel_id > 0),
    coach_chat_channel_id bigint CHECK (coach_chat_channel_id > 0),
    feedback_channel_id bigint CHECK (feedback_channel_id > 0),
    voice_category_id bigint CHECK (voice_category_id > 0),
    coach_role_id bigint CHECK (coach_role_id > 0),
    active_role_id bigint CHECK (active_role_id > 0),
    reward_role_id bigint CHECK (reward_role_id > 0),
    reward_days integer CHECK (reward_days >= 1)
);

CREATE TABLE IF NOT EXISTS guild_config.scrims (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    signup_channel_id bigint CHECK (signup_channel_id > 0),
    publication_channel_id bigint CHECK (publication_channel_id > 0),
    log_channel_id bigint CHECK (log_channel_id > 0),
    category_id bigint CHECK (category_id > 0),
    participant_role_id bigint CHECK (participant_role_id > 0),
    coach_role_id bigint CHECK (coach_role_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.tournaments (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    proposal_channel_id bigint CHECK (proposal_channel_id > 0),
    announcement_channel_id bigint CHECK (announcement_channel_id > 0),
    lobby_category_id bigint CHECK (lobby_category_id > 0),
    organiser_role_ids bigint[] CHECK (array_position(organiser_role_ids, NULL) IS NULL AND 0 < ALL (organiser_role_ids))
);

CREATE TABLE IF NOT EXISTS guild_config.pugs (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    display_channel_id bigint CHECK (display_channel_id > 0),
    lobby_category_id bigint CHECK (lobby_category_id > 0)
);

CREATE TABLE IF NOT EXISTS guild_config.mentors (
    guild_id bigint PRIMARY KEY CHECK (guild_id > 0),
    category_id bigint CHECK (category_id > 0),
    panel_channel_id bigint CHECK (panel_channel_id > 0),
    request_channel_id bigint CHECK (request_channel_id > 0),
    help_channel_id bigint CHECK (help_channel_id > 0),
    mentor_role_id bigint CHECK (mentor_role_id > 0),
    newcomer_role_id bigint CHECK (newcomer_role_id > 0),
    team_role_id bigint CHECK (team_role_id > 0),
    greeting_text text
);

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('guild_config', 'feature', 'updated_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who last changed a server setting; cleared on erasure'),
    ('guild_config', 'change_log', 'actor_id', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who changed a server setting; cleared on erasure'),
    ('core', 'guild_settings', 'updated_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who last changed a server setting; cleared on erasure'),
    ('guild_config', 'multi_server', 'updated_by', 'user_id', 'retain_operational',
     'redact_on_user_delete', 'dl-bot', 'Who last changed the operator switch; cleared on erasure')
ON CONFLICT DO NOTHING;

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT USAGE ON SCHEMA guild_config TO deadlock;
        GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA guild_config TO deadlock;
        GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA guild_config TO deadlock;
        GRANT SELECT, INSERT, UPDATE, DELETE ON core.guild_settings TO deadlock;
    END IF;
END
$roles$;
