#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceGuild {
    Home,
    Own,
}

#[derive(Debug)]
pub struct Pair {
    pub old: &'static str,
    pub new: &'static str,
    pub guild: SourceGuild,
    pub keys: &'static [&'static str],
    pub values: &'static [&'static str],
    pub not_copied: &'static [&'static str],
    pub gate: Option<&'static str>,
}

impl Pair {
    const fn home(
        old: &'static str,
        new: &'static str,
        keys: &'static [&'static str],
        values: &'static [&'static str],
    ) -> Self {
        Self {
            old,
            new,
            guild: SourceGuild::Home,
            keys,
            values,
            not_copied: &[],
            gate: None,
        }
    }

    const fn own(
        old: &'static str,
        new: &'static str,
        keys: &'static [&'static str],
        values: &'static [&'static str],
    ) -> Self {
        Self {
            guild: SourceGuild::Own,
            ..Self::home(old, new, keys, values)
        }
    }

    pub fn copied(&self) -> impl Iterator<Item = &'static str> {
        self.keys.iter().chain(self.values).copied()
    }
}

#[derive(Debug)]
pub struct Fill {
    pub table: &'static str,
    pub parent: Option<Parent>,
}

#[derive(Debug)]
pub struct Parent {
    pub table: &'static str,
    pub child_column: &'static str,
    pub parent_column: &'static str,
}

const fn child(
    table: &'static str,
    child_column: &'static str,
    parent: &'static str,
    parent_column: &'static str,
) -> Fill {
    Fill {
        table,
        parent: Some(Parent {
            table: parent,
            child_column,
            parent_column,
        }),
    }
}

const fn orphan(table: &'static str) -> Fill {
    Fill {
        table,
        parent: None,
    }
}

pub const CASES: &str = "moderation.ai_moderation_cases";

pub const LATER: [&str; 3] = [
    "activity.guild_retention_tracking",
    "bot.guild_concierge_profiles",
    "steam.guild_nudge_state",
];

pub const FILLS: [Fill; 9] = [
    child(
        "activity.voice_feedback_responses",
        "request_id",
        "activity.voice_feedback_requests",
        "id",
    ),
    child(
        "activity.voice_mate_ratings",
        "channel_id",
        "voice.tempvoice_lanes",
        "channel_id",
    ),
    orphan("bot.survey_waves"),
    child("bot.survey_responses", "wave_id", "bot.survey_waves", "id"),
    orphan("bot.claimed_threads"),
    orphan("bot.notification_log"),
    child(
        "bot.faq_chat_messages",
        "session_id",
        "bot.faq_chat_sessions",
        "session_id",
    ),
    child(
        "voice.rename_requests",
        "channel_id",
        "voice.tempvoice_lanes",
        "channel_id",
    ),
    child(
        "voice.tempvoice_lane_tag_filter",
        "channel_id",
        "voice.tempvoice_lanes",
        "channel_id",
    ),
];

pub const PAIRS: [Pair; 20] = [
    Pair::home(
        "voice.voice_stats",
        "voice.guild_voice_stats",
        &["user_id"],
        &["total_seconds", "last_update", "total_points"],
    ),
    Pair::home(
        "activity.text_stats",
        "activity.guild_text_stats",
        &["user_id"],
        &["total_messages", "total_points", "last_update"],
    ),
    Pair::home(
        "activity.user_activity_patterns",
        "activity.guild_activity_patterns",
        &["user_id"],
        &[
            "typical_hours",
            "typical_days",
            "activity_score_2w",
            "sessions_count_2w",
            "total_minutes_2w",
            "last_active_at",
            "last_analyzed_at",
            "last_pinged_at",
            "ping_count_30d",
        ],
    ),
    Pair::home(
        "activity.user_co_players",
        "activity.guild_co_players",
        &["user_id", "co_player_id"],
        &[
            "sessions_together",
            "total_minutes_together",
            "last_played_together",
            "user_display_name",
            "co_player_display_name",
        ],
    ),
    Pair {
        gate: Some("router_automove_feedback_privacy_gate"),
        ..Pair::own(
            "voice.router_automove_feedback",
            "voice.guild_router_feedback",
            &["user_id"],
            &[
                "lane_id",
                "mode",
                "move_reason",
                "status",
                "dm_channel_id",
                "dm_message_id",
                "moved_at",
                "sent_at",
                "responded_at",
                "answer_lobby",
                "answer_mates",
                "answer_community",
                "answer_improve",
            ],
        )
    },
    Pair::home(
        "voice.router_user_prefs",
        "voice.guild_router_prefs",
        &["user_id"],
        &["mode", "auto_join", "updated_at"],
    ),
    Pair::home(
        "voice.router_intro_dm",
        "voice.guild_router_intro",
        &["user_id"],
        &["sent_at"],
    ),
    Pair::home(
        "voice.tempvoice_bans",
        "voice.guild_lane_bans",
        &["owner_id", "banned_id"],
        &["created_at"],
    ),
    Pair::home(
        "voice.tempvoice_owner_prefs",
        "voice.guild_lane_owner_prefs",
        &["owner_id"],
        &["region", "updated_at"],
    ),
    Pair::home(
        "voice.tempvoice_rank_pref",
        "voice.guild_lane_rank_prefs",
        &["user_id"],
        &["rank", "subrank", "updated_at"],
    ),
    Pair::home(
        "voice.tempvoice_presets",
        "voice.guild_lane_presets",
        &["user_id", "category_id", "name"],
        &[
            "base_name",
            "member_limit",
            "min_rank",
            "region",
            "created_at",
            "updated_at",
            "mode",
        ],
    ),
    Pair::home(
        "core.user_tags",
        "core.guild_user_tags",
        &["user_id", "tag_key"],
        &["tag_value", "set_at"],
    ),
    Pair::home(
        "core.user_mod_tags",
        "core.guild_user_mod_tags",
        &["user_id", "mod_tag"],
        &["set_by", "reason", "set_at", "expires_at"],
    ),
    Pair::own(
        "steam.beta_invite_tickets",
        "steam.guild_beta_invite_tickets",
        &["discord_id"],
        &[
            "channel_id",
            "status",
            "created_at",
            "updated_at",
            "closed_at",
        ],
    ),
    Pair::own(
        "steam.beta_invite_friendship_auto_poll",
        "steam.guild_beta_invite_poll",
        &["discord_id"],
        &[
            "invite_record_id",
            "channel_id",
            "steam_id64",
            "active",
            "started_at",
            "next_check_at",
            "attempts_completed",
            "max_attempts",
            "last_checked_at",
            "finished_at",
            "last_error",
        ],
    ),
    Pair::home(
        "bot.dm_response_tracking",
        "bot.guild_dm_response_tracking",
        &["user_id"],
        &["last_dm_sent", "response_count", "last_response", "status"],
    ),
    Pair::home(
        "bot.onboarding_pending_verify",
        "bot.guild_pending_verify",
        &["user_id"],
        &["channel_id", "updated_at"],
    ),
    Pair::home(
        "bot.brain_daily_usage",
        "bot.guild_brain_daily_usage",
        &["scope", "subject_id", "day"],
        &["used"],
    ),
    Pair {
        not_copied: &["id"],
        ..Pair::home(
            "voice.rename_global_state",
            "voice.guild_rename_state",
            &[],
            &["last_rename_timestamp", "next_worker_id"],
        )
    },
    Pair::own(
        "voice.deadlock_voice_watch",
        "voice.guild_voice_watch",
        &["steam_id"],
        &["channel_id", "updated_at"],
    ),
];
