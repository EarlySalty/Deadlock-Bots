SET LOCAL lock_timeout TO '5s';

CREATE TABLE voice.guild_voice_stats (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    total_seconds bigint NOT NULL DEFAULT 0,
    last_update timestamptz DEFAULT now(),
    total_points bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_voice_stats_points_idx ON voice.guild_voice_stats (guild_id, total_points DESC);
CREATE INDEX guild_voice_stats_seconds_idx ON voice.guild_voice_stats (guild_id, total_seconds DESC);

CREATE TABLE activity.guild_text_stats (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    total_messages bigint NOT NULL DEFAULT 0,
    total_points bigint NOT NULL DEFAULT 0,
    last_update timestamptz,
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE activity.guild_activity_patterns (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    typical_hours jsonb,
    typical_days jsonb,
    activity_score_2w integer,
    sessions_count_2w integer,
    total_minutes_2w integer,
    last_active_at timestamptz,
    last_analyzed_at timestamptz,
    last_pinged_at timestamptz,
    ping_count_30d integer,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_activity_patterns_last_active_idx ON activity.guild_activity_patterns (guild_id, last_active_at DESC);

CREATE TABLE activity.guild_co_players (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    co_player_id bigint NOT NULL,
    sessions_together integer,
    total_minutes_together integer,
    last_played_together timestamptz,
    user_display_name text,
    co_player_display_name text,
    PRIMARY KEY (guild_id, user_id, co_player_id)
);
CREATE INDEX guild_co_players_co_player_idx ON activity.guild_co_players (guild_id, co_player_id);
CREATE INDEX guild_co_players_last_played_idx ON activity.guild_co_players (guild_id, last_played_together DESC);

CREATE TABLE activity.guild_retention_tracking (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    first_seen_at timestamptz NOT NULL,
    last_active_at timestamptz NOT NULL,
    total_active_days integer NOT NULL DEFAULT 0,
    avg_weekly_sessions double precision,
    last_miss_you_sent_at timestamptz,
    miss_you_count integer NOT NULL DEFAULT 0,
    opted_out boolean NOT NULL DEFAULT false,
    updated_at timestamptz NOT NULL,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_retention_tracking_active_idx ON activity.guild_retention_tracking (guild_id, last_active_at DESC);

CREATE TABLE bot.guild_concierge_profiles (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    intent text CHECK (intent IS NULL OR intent IN ('improve', 'mates', 'learn', 'casual')),
    rank_snapshot text,
    play_times text,
    funnel_status text NOT NULL DEFAULT 'new',
    steckbrief_posted boolean NOT NULL DEFAULT false,
    tour_done boolean NOT NULL DEFAULT false,
    pate_offered boolean NOT NULL DEFAULT false,
    pate_requested boolean NOT NULL DEFAULT false,
    opted_out boolean NOT NULL DEFAULT false,
    forgot_at timestamptz,
    unsolicited_contact_count integer NOT NULL DEFAULT 0 CHECK (unsolicited_contact_count BETWEEN 0 AND 3),
    t0_sent_at timestamptz,
    t2_sent_at timestamptz,
    t7_sent_at timestamptz,
    congrats_sent_at timestamptz,
    first_message_at timestamptz,
    first_voice_at timestamptz,
    fallback_channel_id bigint,
    pending_steckbrief_text text,
    pending_steckbrief_channel_id bigint,
    pending_steckbrief_approved boolean NOT NULL DEFAULT false,
    pending_steckbrief_requested_at timestamptz,
    last_interaction_at timestamptz NOT NULL DEFAULT now(),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    pate_request_uncertain boolean NOT NULL DEFAULT false,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_concierge_profiles_fallback_channel_idx ON bot.guild_concierge_profiles (guild_id, fallback_channel_id) WHERE fallback_channel_id IS NOT NULL;
CREATE INDEX guild_concierge_profiles_updated_idx ON bot.guild_concierge_profiles (guild_id, updated_at DESC);
CREATE INDEX guild_concierge_profiles_steckbrief_idx ON bot.guild_concierge_profiles (guild_id, pending_steckbrief_requested_at) WHERE pending_steckbrief_text IS NOT NULL AND pending_steckbrief_approved = true;

CREATE TABLE voice.guild_router_feedback (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    lane_id bigint NOT NULL CHECK (lane_id > 0),
    mode text NOT NULL CHECK (mode IN ('casual', 'ranked', 'street_brawl')),
    move_reason text NOT NULL CHECK (move_reason IN ('affinity', 'fill')),
    status text NOT NULL CHECK (status IN ('claimed', 'sent', 'uncertain', 'responded')),
    dm_channel_id bigint CHECK (dm_channel_id IS NULL OR dm_channel_id > 0),
    dm_message_id bigint CHECK (dm_message_id IS NULL OR dm_message_id > 0),
    moved_at timestamptz NOT NULL,
    sent_at timestamptz NOT NULL DEFAULT now(),
    responded_at timestamptz,
    answer_lobby text CHECK (answer_lobby IS NULL OR char_length(answer_lobby) <= 1000),
    answer_mates text CHECK (answer_mates IS NULL OR char_length(answer_mates) <= 1000),
    answer_community text CHECK (answer_community IS NULL OR char_length(answer_community) <= 1000),
    answer_improve text CHECK (answer_improve IS NULL OR char_length(answer_improve) <= 1000),
    PRIMARY KEY (guild_id, user_id)
);
CREATE TRIGGER router_automove_feedback_privacy_gate
    BEFORE INSERT OR UPDATE ON voice.guild_router_feedback
    FOR EACH ROW EXECUTE FUNCTION voice.router_automove_feedback_privacy_gate();

CREATE TABLE voice.guild_router_prefs (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    mode text NOT NULL CHECK (mode IN ('ranked', 'casual', 'street_brawl')),
    auto_join boolean NOT NULL DEFAULT false,
    updated_at timestamptz DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_router_prefs_mode_idx ON voice.guild_router_prefs (guild_id, mode);

CREATE TABLE voice.guild_router_intro (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    sent_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE voice.guild_lane_bans (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    owner_id bigint NOT NULL,
    banned_id bigint NOT NULL,
    created_at timestamptz DEFAULT now(),
    PRIMARY KEY (guild_id, owner_id, banned_id)
);
CREATE INDEX guild_lane_bans_banned_idx ON voice.guild_lane_bans (guild_id, banned_id);

CREATE TABLE voice.guild_lane_owner_prefs (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    owner_id bigint NOT NULL,
    region text NOT NULL CHECK (region IN ('DE', 'EU')),
    updated_at timestamptz DEFAULT now(),
    PRIMARY KEY (guild_id, owner_id)
);

CREATE TABLE voice.guild_lane_rank_prefs (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    rank text NOT NULL DEFAULT 'unknown',
    subrank integer NOT NULL DEFAULT 0,
    updated_at timestamptz DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE voice.guild_lane_presets (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    category_id bigint NOT NULL,
    name text NOT NULL,
    base_name text NOT NULL,
    member_limit integer NOT NULL,
    min_rank text NOT NULL DEFAULT 'unknown',
    region text NOT NULL DEFAULT 'EU' CHECK (region IN ('DE', 'EU')),
    created_at timestamptz DEFAULT now(),
    updated_at timestamptz DEFAULT now(),
    mode text NOT NULL DEFAULT 'casual' CHECK (mode IN ('casual', 'ranked', 'street_brawl')),
    PRIMARY KEY (guild_id, user_id, category_id, name)
);
CREATE INDEX guild_lane_presets_category_idx ON voice.guild_lane_presets (guild_id, category_id);
CREATE INDEX guild_lane_presets_standard_idx ON voice.guild_lane_presets (guild_id, user_id) WHERE category_id = 0 AND name = 'standard';

CREATE TABLE core.guild_user_tags (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    tag_key text NOT NULL,
    tag_value text NOT NULL,
    set_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (guild_id, user_id, tag_key)
);
CREATE INDEX guild_user_tags_key_value_idx ON core.guild_user_tags (guild_id, tag_key, tag_value);

CREATE TABLE core.guild_user_mod_tags (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    mod_tag text NOT NULL,
    set_by bigint,
    reason text,
    set_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz,
    PRIMARY KEY (guild_id, user_id, mod_tag)
);
CREATE INDEX guild_user_mod_tags_set_by_idx ON core.guild_user_mod_tags (set_by);
CREATE INDEX guild_user_mod_tags_expires_at_idx ON core.guild_user_mod_tags (expires_at) WHERE expires_at IS NOT NULL;

CREATE TABLE steam.guild_nudge_state (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    notified_at timestamptz,
    opt_out boolean DEFAULT false,
    first_seen timestamptz DEFAULT now(),
    message_id bigint,
    channel_id bigint,
    view_version integer DEFAULT 0,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_nudge_state_opt_out_idx ON steam.guild_nudge_state (guild_id, opt_out);

CREATE TABLE steam.guild_beta_invite_tickets (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    discord_id bigint NOT NULL,
    channel_id bigint NOT NULL,
    status text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    closed_at timestamptz,
    PRIMARY KEY (guild_id, discord_id)
);
CREATE INDEX guild_beta_invite_tickets_channel_idx ON steam.guild_beta_invite_tickets (guild_id, channel_id);

CREATE TABLE steam.guild_beta_invite_poll (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    discord_id bigint NOT NULL,
    invite_record_id bigint NOT NULL,
    channel_id bigint NOT NULL,
    steam_id64 bigint NOT NULL,
    active boolean NOT NULL DEFAULT true,
    started_at timestamptz NOT NULL,
    next_check_at timestamptz NOT NULL,
    attempts_completed integer NOT NULL DEFAULT 0,
    max_attempts integer NOT NULL DEFAULT 5,
    last_checked_at timestamptz,
    finished_at timestamptz,
    last_error text,
    PRIMARY KEY (guild_id, discord_id)
);
CREATE INDEX guild_beta_invite_poll_due_idx ON steam.guild_beta_invite_poll (active, next_check_at);
CREATE INDEX guild_beta_invite_poll_channel_idx ON steam.guild_beta_invite_poll (guild_id, channel_id);

CREATE TABLE bot.guild_dm_response_tracking (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    last_dm_sent timestamptz NOT NULL,
    response_count integer DEFAULT 0,
    last_response timestamptz,
    status text DEFAULT 'pending',
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE bot.guild_pending_verify (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    user_id bigint NOT NULL,
    channel_id bigint NOT NULL,
    updated_at timestamptz DEFAULT now(),
    PRIMARY KEY (guild_id, user_id)
);

CREATE TABLE bot.guild_brain_daily_usage (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    scope text NOT NULL CHECK (scope = 'discord_user'),
    subject_id bigint NOT NULL CHECK (subject_id > 0),
    day date NOT NULL,
    used bigint NOT NULL CHECK (used > 0),
    PRIMARY KEY (guild_id, scope, subject_id, day)
);
CREATE INDEX guild_brain_daily_usage_day_idx ON bot.guild_brain_daily_usage (day);

CREATE TABLE voice.guild_rename_state (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    last_rename_timestamp timestamptz DEFAULT (now() - INTERVAL '5 minutes'),
    next_worker_id integer DEFAULT 1,
    PRIMARY KEY (guild_id)
);

CREATE TABLE voice.guild_voice_watch (
    guild_id bigint NOT NULL CHECK (guild_id > 0),
    steam_id text NOT NULL,
    channel_id bigint,
    updated_at timestamptz NOT NULL,
    PRIMARY KEY (guild_id, steam_id)
);
CREATE INDEX guild_voice_watch_channel_idx ON voice.guild_voice_watch (guild_id, channel_id);

DO $roles$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'deadlock') THEN
        GRANT SELECT, INSERT, UPDATE, DELETE ON
            voice.guild_voice_stats,
            activity.guild_text_stats,
            activity.guild_activity_patterns,
            activity.guild_co_players,
            activity.guild_retention_tracking,
            bot.guild_concierge_profiles,
            voice.guild_router_feedback,
            voice.guild_router_prefs,
            voice.guild_router_intro,
            voice.guild_lane_bans,
            voice.guild_lane_owner_prefs,
            voice.guild_lane_rank_prefs,
            voice.guild_lane_presets,
            core.guild_user_tags,
            core.guild_user_mod_tags,
            steam.guild_nudge_state,
            steam.guild_beta_invite_tickets,
            steam.guild_beta_invite_poll,
            bot.guild_dm_response_tracking,
            bot.guild_pending_verify,
            bot.guild_brain_daily_usage,
            voice.guild_rename_state,
            voice.guild_voice_watch
        TO deadlock;
    END IF;
END
$roles$;

INSERT INTO core.privacy_field_registry
    (schema_name, table_name, column_name, data_category, retention_action, erasure_action, owner_service, reason)
VALUES
    ('voice', 'guild_voice_stats', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_text_stats', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_activity_patterns', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_co_players', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_co_players', 'co_player_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_co_players', 'user_display_name', 'display_name', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_co_players', 'co_player_display_name', 'display_name', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('activity', 'guild_retention_tracking', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_concierge_profiles', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_concierge_profiles', 'play_times', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_concierge_profiles', 'pending_steckbrief_text', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_feedback', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_feedback', 'answer_lobby', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_feedback', 'answer_mates', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_feedback', 'answer_community', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_feedback', 'answer_improve', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_prefs', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_router_intro', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_bans', 'owner_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_bans', 'banned_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_owner_prefs', 'owner_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_rank_prefs', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_presets', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_presets', 'name', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_lane_presets', 'base_name', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('core', 'guild_user_tags', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('core', 'guild_user_mod_tags', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('core', 'guild_user_mod_tags', 'set_by', 'user_id', 'retain_operational', 'redact_on_user_delete', 'dl-bot', 'Who set the tag; cleared on erasure'),
    ('core', 'guild_user_mod_tags', 'reason', 'free_text', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('steam', 'guild_nudge_state', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('steam', 'guild_beta_invite_tickets', 'discord_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-steam', 'Per-server copy of a person table; removed on user erasure'),
    ('steam', 'guild_beta_invite_poll', 'discord_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-steam', 'Per-server copy of a person table; removed on user erasure'),
    ('steam', 'guild_beta_invite_poll', 'steam_id64', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-steam', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_dm_response_tracking', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_pending_verify', 'user_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('bot', 'guild_brain_daily_usage', 'subject_id', 'user_id', 'expire_with_domain', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure'),
    ('voice', 'guild_voice_watch', 'steam_id', 'user_id', 'retain_operational', 'delete_row_on_user_delete', 'dl-bot', 'Per-server copy of a person table; removed on user erasure');

INSERT INTO core.guild_table_registry
    (schema_name, table_name, scope, purge_action, guild_path, purge_order, owner_service, reason)
VALUES
    ('voice', 'guild_voice_stats', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('activity', 'guild_text_stats', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('activity', 'guild_activity_patterns', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('activity', 'guild_co_players', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('activity', 'guild_retention_tracking', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('bot', 'guild_concierge_profiles', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_router_feedback', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_router_prefs', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_router_intro', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_lane_bans', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_lane_owner_prefs', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_lane_rank_prefs', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_lane_presets', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('core', 'guild_user_tags', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('core', 'guild_user_mod_tags', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('steam', 'guild_nudge_state', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('steam', 'guild_beta_invite_tickets', 'guild', 'delete', 'guild_id', 100, 'dl-steam', NULL),
    ('steam', 'guild_beta_invite_poll', 'guild', 'delete', 'guild_id', 100, 'dl-steam', NULL),
    ('bot', 'guild_dm_response_tracking', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('bot', 'guild_pending_verify', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('bot', 'guild_brain_daily_usage', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_rename_state', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL),
    ('voice', 'guild_voice_watch', 'guild', 'delete', 'guild_id', 100, 'dl-bot', NULL);
