use serde::{Deserialize, Serialize};

use dl_core::feature_key::FeatureKey;

use crate::rows::{FaqEntry, LfgForumTag, ModerationRule, RankRole, StagingChannel};
use crate::table::Table;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceLanes {
    pub panel_channel_id: Option<i64>,
    pub router_channel_id: Option<i64>,
    pub router_panel_channel_id: Option<i64>,
    pub router_info_channel_id: Option<i64>,
    pub excluded_channel_ids: Option<Vec<i64>>,
    pub empty_lane_grace_seconds: Option<i32>,
    pub verified_role_id: Option<i64>,
    pub english_role_id: Option<i64>,
    pub lurker_role_id: Option<i64>,
    pub staging: Vec<StagingChannel>,
}

pub(crate) const VOICE_LANES: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, router_channel_id, router_panel_channel_id, router_info_channel_id, excluded_channel_ids, empty_lane_grace_seconds, verified_role_id, english_role_id, lurker_role_id FROM guild_config.voice_lanes \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.voice_lanes (guild_id, panel_channel_id, router_channel_id, router_panel_channel_id, router_info_channel_id, excluded_channel_ids, empty_lane_grace_seconds, verified_role_id, english_role_id, lurker_role_id) \
             SELECT $1, r.panel_channel_id, r.router_channel_id, r.router_panel_channel_id, r.router_info_channel_id, r.excluded_channel_ids, r.empty_lane_grace_seconds, r.verified_role_id, r.english_role_id, r.lurker_role_id FROM jsonb_to_record($2) AS r(panel_channel_id bigint, router_channel_id bigint, router_panel_channel_id bigint, router_info_channel_id bigint, excluded_channel_ids bigint[], empty_lane_grace_seconds integer, verified_role_id bigint, english_role_id bigint, lurker_role_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, router_channel_id = EXCLUDED.router_channel_id, router_panel_channel_id = EXCLUDED.router_panel_channel_id, router_info_channel_id = EXCLUDED.router_info_channel_id, excluded_channel_ids = EXCLUDED.excluded_channel_ids, empty_lane_grace_seconds = EXCLUDED.empty_lane_grace_seconds, verified_role_id = EXCLUDED.verified_role_id, english_role_id = EXCLUDED.english_role_id, lurker_role_id = EXCLUDED.lurker_role_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RankVoice {
    pub category_ids: Option<Vec<i64>>,
    pub excluded_channel_ids: Option<Vec<i64>>,
}

pub(crate) const RANK_VOICE: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT category_ids, excluded_channel_ids FROM guild_config.rank_voice \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.rank_voice (guild_id, category_ids, excluded_channel_ids) \
             SELECT $1, r.category_ids, r.excluded_channel_ids FROM jsonb_to_record($2) AS r(category_ids bigint[], excluded_channel_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET category_ids = EXCLUDED.category_ids, excluded_channel_ids = EXCLUDED.excluded_channel_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct BeginnerLanes {
    pub beginner_role_id: Option<i64>,
    pub staging: Vec<StagingChannel>,
}

pub(crate) const BEGINNER_LANES: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT beginner_role_id FROM guild_config.beginner_lanes \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.beginner_lanes (guild_id, beginner_role_id) \
             SELECT $1, r.beginner_role_id FROM jsonb_to_record($2) AS r(beginner_role_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET beginner_role_id = EXCLUDED.beginner_role_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceStatus {
    pub category_ids: Option<Vec<i64>>,
    pub excluded_channel_ids: Option<Vec<i64>>,
}

pub(crate) const VOICE_STATUS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT category_ids, excluded_channel_ids FROM guild_config.voice_status \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.voice_status (guild_id, category_ids, excluded_channel_ids) \
             SELECT $1, r.category_ids, r.excluded_channel_ids FROM jsonb_to_record($2) AS r(category_ids bigint[], excluded_channel_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET category_ids = EXCLUDED.category_ids, excluded_channel_ids = EXCLUDED.excluded_channel_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LiveDot {
    pub role_id: Option<i64>,
}

pub(crate) const LIVE_DOT: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT role_id FROM guild_config.live_dot \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.live_dot (guild_id, role_id) \
             SELECT $1, r.role_id FROM jsonb_to_record($2) AS r(role_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET role_id = EXCLUDED.role_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SteamLink {
    pub panel_channel_id: Option<i64>,
    pub verified_role_id: Option<i64>,
}

pub(crate) const STEAM_LINK: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, verified_role_id FROM guild_config.steam_link \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.steam_link (guild_id, panel_channel_id, verified_role_id) \
             SELECT $1, r.panel_channel_id, r.verified_role_id FROM jsonb_to_record($2) AS r(panel_channel_id bigint, verified_role_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, verified_role_id = EXCLUDED.verified_role_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Lfg {
    pub panel_channel_id: Option<i64>,
    pub forum_channel_id: Option<i64>,
    pub freetext_channel_id: Option<i64>,
    pub forum_tags: Vec<LfgForumTag>,
}

pub(crate) const LFG: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, forum_channel_id, freetext_channel_id FROM guild_config.lfg \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.lfg (guild_id, panel_channel_id, forum_channel_id, freetext_channel_id) \
             SELECT $1, r.panel_channel_id, r.forum_channel_id, r.freetext_channel_id FROM jsonb_to_record($2) AS r(panel_channel_id bigint, forum_channel_id bigint, freetext_channel_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, forum_channel_id = EXCLUDED.forum_channel_id, freetext_channel_id = EXCLUDED.freetext_channel_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PlaytestInvites {
    pub request_channel_id: Option<i64>,
}

pub(crate) const PLAYTEST_INVITES: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT request_channel_id FROM guild_config.playtest_invites \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.playtest_invites (guild_id, request_channel_id) \
             SELECT $1, r.request_channel_id FROM jsonb_to_record($2) AS r(request_channel_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET request_channel_id = EXCLUDED.request_channel_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Moderation {
    pub mod_channel_id: Option<i64>,
    pub scan_channel_ids: Option<Vec<i64>>,
    pub ignored_role_ids: Option<Vec<i64>>,
    pub invite_allowlist: Option<Vec<String>>,
    pub timeout_minutes: Option<i32>,
    pub rules: Vec<ModerationRule>,
}

pub(crate) const MODERATION: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT mod_channel_id, scan_channel_ids, ignored_role_ids, invite_allowlist, timeout_minutes FROM guild_config.moderation \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.moderation (guild_id, mod_channel_id, scan_channel_ids, ignored_role_ids, invite_allowlist, timeout_minutes) \
             SELECT $1, r.mod_channel_id, r.scan_channel_ids, r.ignored_role_ids, r.invite_allowlist, r.timeout_minutes FROM jsonb_to_record($2) AS r(mod_channel_id bigint, scan_channel_ids bigint[], ignored_role_ids bigint[], invite_allowlist text[], timeout_minutes integer) \
             ON CONFLICT (guild_id) DO UPDATE SET mod_channel_id = EXCLUDED.mod_channel_id, scan_channel_ids = EXCLUDED.scan_channel_ids, ignored_role_ids = EXCLUDED.ignored_role_ids, invite_allowlist = EXCLUDED.invite_allowlist, timeout_minutes = EXCLUDED.timeout_minutes",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Brain {
    pub readable_channel_ids: Option<Vec<i64>>,
    pub daily_limit_per_user: Option<i32>,
}

pub(crate) const BRAIN: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT readable_channel_ids, daily_limit_per_user FROM guild_config.brain \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.brain (guild_id, readable_channel_ids, daily_limit_per_user) \
             SELECT $1, r.readable_channel_ids, r.daily_limit_per_user FROM jsonb_to_record($2) AS r(readable_channel_ids bigint[], daily_limit_per_user integer) \
             ON CONFLICT (guild_id) DO UPDATE SET readable_channel_ids = EXCLUDED.readable_channel_ids, daily_limit_per_user = EXCLUDED.daily_limit_per_user",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PassiveHelp {
    pub channel_ids: Option<Vec<i64>>,
}

pub(crate) const PASSIVE_HELP: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT channel_ids FROM guild_config.passive_help \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.passive_help (guild_id, channel_ids) \
             SELECT $1, r.channel_ids FROM jsonb_to_record($2) AS r(channel_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET channel_ids = EXCLUDED.channel_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Faq {
    pub panel_channel_id: Option<i64>,
    pub category_id: Option<i64>,
    pub team_role_ids: Option<Vec<i64>>,
    pub log_channel_id: Option<i64>,
    pub entries: Vec<FaqEntry>,
}

pub(crate) const FAQ: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, category_id, team_role_ids, log_channel_id FROM guild_config.faq \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.faq (guild_id, panel_channel_id, category_id, team_role_ids, log_channel_id) \
             SELECT $1, r.panel_channel_id, r.category_id, r.team_role_ids, r.log_channel_id FROM jsonb_to_record($2) AS r(panel_channel_id bigint, category_id bigint, team_role_ids bigint[], log_channel_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, category_id = EXCLUDED.category_id, team_role_ids = EXCLUDED.team_role_ids, log_channel_id = EXCLUDED.log_channel_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Tickets {
    pub category_id: Option<i64>,
    pub team_role_ids: Option<Vec<i64>>,
}

pub(crate) const TICKETS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT category_id, team_role_ids FROM guild_config.tickets \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.tickets (guild_id, category_id, team_role_ids) \
             SELECT $1, r.category_id, r.team_role_ids FROM jsonb_to_record($2) AS r(category_id bigint, team_role_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET category_id = EXCLUDED.category_id, team_role_ids = EXCLUDED.team_role_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Welcome {
    pub channel_id: Option<i64>,
    pub text: Option<String>,
}

pub(crate) const WELCOME: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT channel_id, text FROM guild_config.welcome \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.welcome (guild_id, channel_id, text) \
             SELECT $1, r.channel_id, r.text FROM jsonb_to_record($2) AS r(channel_id bigint, text text) \
             ON CONFLICT (guild_id) DO UPDATE SET channel_id = EXCLUDED.channel_id, text = EXCLUDED.text",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Rules {
    pub channel_id: Option<i64>,
    pub text: Option<String>,
}

pub(crate) const RULES: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT channel_id, text FROM guild_config.rules \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.rules (guild_id, channel_id, text) \
             SELECT $1, r.channel_id, r.text FROM jsonb_to_record($2) AS r(channel_id bigint, text text) \
             ON CONFLICT (guild_id) DO UPDATE SET channel_id = EXCLUDED.channel_id, text = EXCLUDED.text",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ActivityStats {
    pub count_voice: Option<bool>,
    pub count_messages: Option<bool>,
    pub ignored_channel_ids: Option<Vec<i64>>,
    pub min_users: Option<i32>,
    pub leaderboards_public: Option<bool>,
    pub grace_period_seconds: Option<i32>,
    pub session_timeout_seconds: Option<i32>,
    pub afk_timeout_seconds: Option<i32>,
    pub special_role_id: Option<i64>,
    pub max_sessions_per_user: Option<i32>,
}

pub(crate) const ACTIVITY_STATS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT count_voice, count_messages, ignored_channel_ids, min_users, leaderboards_public, grace_period_seconds, session_timeout_seconds, afk_timeout_seconds, special_role_id, max_sessions_per_user FROM guild_config.activity_stats \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.activity_stats (guild_id, count_voice, count_messages, ignored_channel_ids, min_users, leaderboards_public, grace_period_seconds, session_timeout_seconds, afk_timeout_seconds, special_role_id, max_sessions_per_user) \
             SELECT $1, r.count_voice, r.count_messages, r.ignored_channel_ids, r.min_users, r.leaderboards_public, r.grace_period_seconds, r.session_timeout_seconds, r.afk_timeout_seconds, r.special_role_id, r.max_sessions_per_user FROM jsonb_to_record($2) AS r(count_voice boolean, count_messages boolean, ignored_channel_ids bigint[], min_users integer, leaderboards_public boolean, grace_period_seconds integer, session_timeout_seconds integer, afk_timeout_seconds integer, special_role_id bigint, max_sessions_per_user integer) \
             ON CONFLICT (guild_id) DO UPDATE SET count_voice = EXCLUDED.count_voice, count_messages = EXCLUDED.count_messages, ignored_channel_ids = EXCLUDED.ignored_channel_ids, min_users = EXCLUDED.min_users, leaderboards_public = EXCLUDED.leaderboards_public, grace_period_seconds = EXCLUDED.grace_period_seconds, session_timeout_seconds = EXCLUDED.session_timeout_seconds, afk_timeout_seconds = EXCLUDED.afk_timeout_seconds, special_role_id = EXCLUDED.special_role_id, max_sessions_per_user = EXCLUDED.max_sessions_per_user",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Feedback {
    pub panel_channel_id: Option<i64>,
    pub target_channel_id: Option<i64>,
}

pub(crate) const FEEDBACK: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, target_channel_id FROM guild_config.feedback \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.feedback (guild_id, panel_channel_id, target_channel_id) \
             SELECT $1, r.panel_channel_id, r.target_channel_id FROM jsonb_to_record($2) AS r(panel_channel_id bigint, target_channel_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, target_channel_id = EXCLUDED.target_channel_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SurveyPulse {
    pub result_channel_id: Option<i64>,
    pub interval_days: Option<i32>,
    pub text_override: Option<String>,
}

pub(crate) const SURVEY_PULSE: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT result_channel_id, interval_days, text_override FROM guild_config.survey_pulse \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.survey_pulse (guild_id, result_channel_id, interval_days, text_override) \
             SELECT $1, r.result_channel_id, r.interval_days, r.text_override FROM jsonb_to_record($2) AS r(result_channel_id bigint, interval_days integer, text_override text) \
             ON CONFLICT (guild_id) DO UPDATE SET result_channel_id = EXCLUDED.result_channel_id, interval_days = EXCLUDED.interval_days, text_override = EXCLUDED.text_override",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LeaveSurvey {
    pub result_channel_id: Option<i64>,
    pub text_override: Option<String>,
}

pub(crate) const LEAVE_SURVEY: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT result_channel_id, text_override FROM guild_config.leave_survey \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.leave_survey (guild_id, result_channel_id, text_override) \
             SELECT $1, r.result_channel_id, r.text_override FROM jsonb_to_record($2) AS r(result_channel_id bigint, text_override text) \
             ON CONFLICT (guild_id) DO UPDATE SET result_channel_id = EXCLUDED.result_channel_id, text_override = EXCLUDED.text_override",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MissYou {
    pub absence_days: Option<i32>,
    pub excluded_role_ids: Option<Vec<i64>>,
    pub target_channel_id: Option<i64>,
    pub text_override: Option<String>,
}

pub(crate) const MISS_YOU: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT absence_days, excluded_role_ids, target_channel_id, text_override FROM guild_config.miss_you \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.miss_you (guild_id, absence_days, excluded_role_ids, target_channel_id, text_override) \
             SELECT $1, r.absence_days, r.excluded_role_ids, r.target_channel_id, r.text_override FROM jsonb_to_record($2) AS r(absence_days integer, excluded_role_ids bigint[], target_channel_id bigint, text_override text) \
             ON CONFLICT (guild_id) DO UPDATE SET absence_days = EXCLUDED.absence_days, excluded_role_ids = EXCLUDED.excluded_role_ids, target_channel_id = EXCLUDED.target_channel_id, text_override = EXCLUDED.text_override",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct TeamApplications {
    pub panel_channel_id: Option<i64>,
    pub review_channel_id: Option<i64>,
    pub reviewer_role_ids: Option<Vec<i64>>,
    pub offered_kinds: Option<Vec<String>>,
}

pub(crate) const TEAM_APPLICATIONS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, review_channel_id, reviewer_role_ids, offered_kinds FROM guild_config.team_applications \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.team_applications (guild_id, panel_channel_id, review_channel_id, reviewer_role_ids, offered_kinds) \
             SELECT $1, r.panel_channel_id, r.review_channel_id, r.reviewer_role_ids, r.offered_kinds FROM jsonb_to_record($2) AS r(panel_channel_id bigint, review_channel_id bigint, reviewer_role_ids bigint[], offered_kinds text[]) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, review_channel_id = EXCLUDED.review_channel_id, reviewer_role_ids = EXCLUDED.reviewer_role_ids, offered_kinds = EXCLUDED.offered_kinds",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct InviteTracking {
    pub log_channel_id: Option<i64>,
    pub excluded_channel_ids: Option<Vec<i64>>,
}

pub(crate) const INVITE_TRACKING: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT log_channel_id, excluded_channel_ids FROM guild_config.invite_tracking \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.invite_tracking (guild_id, log_channel_id, excluded_channel_ids) \
             SELECT $1, r.log_channel_id, r.excluded_channel_ids FROM jsonb_to_record($2) AS r(log_channel_id bigint, excluded_channel_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET log_channel_id = EXCLUDED.log_channel_id, excluded_channel_ids = EXCLUDED.excluded_channel_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Coaching {
    pub panel_channel_id: Option<i64>,
    pub request_channel_id: Option<i64>,
    pub thread_channel_id: Option<i64>,
    pub coach_chat_channel_id: Option<i64>,
    pub feedback_channel_id: Option<i64>,
    pub voice_category_id: Option<i64>,
    pub coach_role_id: Option<i64>,
    pub active_role_id: Option<i64>,
    pub reward_role_id: Option<i64>,
    pub reward_days: Option<i32>,
}

pub(crate) const COACHING: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT panel_channel_id, request_channel_id, thread_channel_id, coach_chat_channel_id, feedback_channel_id, voice_category_id, coach_role_id, active_role_id, reward_role_id, reward_days FROM guild_config.coaching \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.coaching (guild_id, panel_channel_id, request_channel_id, thread_channel_id, coach_chat_channel_id, feedback_channel_id, voice_category_id, coach_role_id, active_role_id, reward_role_id, reward_days) \
             SELECT $1, r.panel_channel_id, r.request_channel_id, r.thread_channel_id, r.coach_chat_channel_id, r.feedback_channel_id, r.voice_category_id, r.coach_role_id, r.active_role_id, r.reward_role_id, r.reward_days FROM jsonb_to_record($2) AS r(panel_channel_id bigint, request_channel_id bigint, thread_channel_id bigint, coach_chat_channel_id bigint, feedback_channel_id bigint, voice_category_id bigint, coach_role_id bigint, active_role_id bigint, reward_role_id bigint, reward_days integer) \
             ON CONFLICT (guild_id) DO UPDATE SET panel_channel_id = EXCLUDED.panel_channel_id, request_channel_id = EXCLUDED.request_channel_id, thread_channel_id = EXCLUDED.thread_channel_id, coach_chat_channel_id = EXCLUDED.coach_chat_channel_id, feedback_channel_id = EXCLUDED.feedback_channel_id, voice_category_id = EXCLUDED.voice_category_id, coach_role_id = EXCLUDED.coach_role_id, active_role_id = EXCLUDED.active_role_id, reward_role_id = EXCLUDED.reward_role_id, reward_days = EXCLUDED.reward_days",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Scrims {
    pub signup_channel_id: Option<i64>,
    pub publication_channel_id: Option<i64>,
    pub log_channel_id: Option<i64>,
    pub category_id: Option<i64>,
    pub participant_role_id: Option<i64>,
    pub coach_role_id: Option<i64>,
}

pub(crate) const SCRIMS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT signup_channel_id, publication_channel_id, log_channel_id, category_id, participant_role_id, coach_role_id FROM guild_config.scrims \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.scrims (guild_id, signup_channel_id, publication_channel_id, log_channel_id, category_id, participant_role_id, coach_role_id) \
             SELECT $1, r.signup_channel_id, r.publication_channel_id, r.log_channel_id, r.category_id, r.participant_role_id, r.coach_role_id FROM jsonb_to_record($2) AS r(signup_channel_id bigint, publication_channel_id bigint, log_channel_id bigint, category_id bigint, participant_role_id bigint, coach_role_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET signup_channel_id = EXCLUDED.signup_channel_id, publication_channel_id = EXCLUDED.publication_channel_id, log_channel_id = EXCLUDED.log_channel_id, category_id = EXCLUDED.category_id, participant_role_id = EXCLUDED.participant_role_id, coach_role_id = EXCLUDED.coach_role_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Tournaments {
    pub proposal_channel_id: Option<i64>,
    pub announcement_channel_id: Option<i64>,
    pub lobby_category_id: Option<i64>,
    pub organiser_role_ids: Option<Vec<i64>>,
}

pub(crate) const TOURNAMENTS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT proposal_channel_id, announcement_channel_id, lobby_category_id, organiser_role_ids FROM guild_config.tournaments \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.tournaments (guild_id, proposal_channel_id, announcement_channel_id, lobby_category_id, organiser_role_ids) \
             SELECT $1, r.proposal_channel_id, r.announcement_channel_id, r.lobby_category_id, r.organiser_role_ids FROM jsonb_to_record($2) AS r(proposal_channel_id bigint, announcement_channel_id bigint, lobby_category_id bigint, organiser_role_ids bigint[]) \
             ON CONFLICT (guild_id) DO UPDATE SET proposal_channel_id = EXCLUDED.proposal_channel_id, announcement_channel_id = EXCLUDED.announcement_channel_id, lobby_category_id = EXCLUDED.lobby_category_id, organiser_role_ids = EXCLUDED.organiser_role_ids",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Pugs {
    pub display_channel_id: Option<i64>,
    pub lobby_category_id: Option<i64>,
}

pub(crate) const PUGS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT display_channel_id, lobby_category_id FROM guild_config.pugs \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.pugs (guild_id, display_channel_id, lobby_category_id) \
             SELECT $1, r.display_channel_id, r.lobby_category_id FROM jsonb_to_record($2) AS r(display_channel_id bigint, lobby_category_id bigint) \
             ON CONFLICT (guild_id) DO UPDATE SET display_channel_id = EXCLUDED.display_channel_id, lobby_category_id = EXCLUDED.lobby_category_id",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Mentors {
    pub category_id: Option<i64>,
    pub panel_channel_id: Option<i64>,
    pub request_channel_id: Option<i64>,
    pub help_channel_id: Option<i64>,
    pub mentor_role_id: Option<i64>,
    pub newcomer_role_id: Option<i64>,
    pub team_role_id: Option<i64>,
    pub greeting_text: Option<String>,
}

pub(crate) const MENTORS: Table = Table {
    select: "SELECT to_jsonb(r) FROM (SELECT category_id, panel_channel_id, request_channel_id, help_channel_id, mentor_role_id, newcomer_role_id, team_role_id, greeting_text FROM guild_config.mentors \
             WHERE guild_id = $1) AS r",
    write: "INSERT INTO guild_config.mentors (guild_id, category_id, panel_channel_id, request_channel_id, help_channel_id, mentor_role_id, newcomer_role_id, team_role_id, greeting_text) \
             SELECT $1, r.category_id, r.panel_channel_id, r.request_channel_id, r.help_channel_id, r.mentor_role_id, r.newcomer_role_id, r.team_role_id, r.greeting_text FROM jsonb_to_record($2) AS r(category_id bigint, panel_channel_id bigint, request_channel_id bigint, help_channel_id bigint, mentor_role_id bigint, newcomer_role_id bigint, team_role_id bigint, greeting_text text) \
             ON CONFLICT (guild_id) DO UPDATE SET category_id = EXCLUDED.category_id, panel_channel_id = EXCLUDED.panel_channel_id, request_channel_id = EXCLUDED.request_channel_id, help_channel_id = EXCLUDED.help_channel_id, mentor_role_id = EXCLUDED.mentor_role_id, newcomer_role_id = EXCLUDED.newcomer_role_id, team_role_id = EXCLUDED.team_role_id, greeting_text = EXCLUDED.greeting_text",
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DuoLanes {
    pub staging: Vec<StagingChannel>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct RankRoles {
    pub roles: Vec<RankRole>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum FeatureSettings {
    VoiceLanes(VoiceLanes),
    RankVoice(RankVoice),
    BeginnerLanes(BeginnerLanes),
    VoiceStatus(VoiceStatus),
    LiveDot(LiveDot),
    SteamLink(SteamLink),
    Lfg(Lfg),
    PlaytestInvites(PlaytestInvites),
    Moderation(Moderation),
    Brain(Brain),
    PassiveHelp(PassiveHelp),
    Faq(Faq),
    Tickets(Tickets),
    Welcome(Welcome),
    Rules(Rules),
    ActivityStats(ActivityStats),
    Feedback(Feedback),
    SurveyPulse(SurveyPulse),
    LeaveSurvey(LeaveSurvey),
    MissYou(MissYou),
    TeamApplications(TeamApplications),
    InviteTracking(InviteTracking),
    Coaching(Coaching),
    Scrims(Scrims),
    Tournaments(Tournaments),
    Pugs(Pugs),
    Mentors(Mentors),
    DuoLanes(DuoLanes),
    RankRoles(RankRoles),
    SwitchOnly,
}

impl FeatureSettings {
    pub(crate) fn from_json(
        feature: FeatureKey,
        value: serde_json::Value,
    ) -> Result<Self, serde_json::Error> {
        Ok(match feature {
            FeatureKey::VoiceLanes => Self::VoiceLanes(serde_json::from_value(value)?),
            FeatureKey::RankVoice => Self::RankVoice(serde_json::from_value(value)?),
            FeatureKey::BeginnerLanes => Self::BeginnerLanes(serde_json::from_value(value)?),
            FeatureKey::VoiceStatus => Self::VoiceStatus(serde_json::from_value(value)?),
            FeatureKey::LiveDot => Self::LiveDot(serde_json::from_value(value)?),
            FeatureKey::SteamLink => Self::SteamLink(serde_json::from_value(value)?),
            FeatureKey::Lfg => Self::Lfg(serde_json::from_value(value)?),
            FeatureKey::PlaytestInvites => Self::PlaytestInvites(serde_json::from_value(value)?),
            FeatureKey::Moderation => Self::Moderation(serde_json::from_value(value)?),
            FeatureKey::Brain => Self::Brain(serde_json::from_value(value)?),
            FeatureKey::PassiveHelp => Self::PassiveHelp(serde_json::from_value(value)?),
            FeatureKey::Faq => Self::Faq(serde_json::from_value(value)?),
            FeatureKey::Tickets => Self::Tickets(serde_json::from_value(value)?),
            FeatureKey::Welcome => Self::Welcome(serde_json::from_value(value)?),
            FeatureKey::Rules => Self::Rules(serde_json::from_value(value)?),
            FeatureKey::ActivityStats => Self::ActivityStats(serde_json::from_value(value)?),
            FeatureKey::Feedback => Self::Feedback(serde_json::from_value(value)?),
            FeatureKey::SurveyPulse => Self::SurveyPulse(serde_json::from_value(value)?),
            FeatureKey::LeaveSurvey => Self::LeaveSurvey(serde_json::from_value(value)?),
            FeatureKey::MissYou => Self::MissYou(serde_json::from_value(value)?),
            FeatureKey::TeamApplications => Self::TeamApplications(serde_json::from_value(value)?),
            FeatureKey::InviteTracking => Self::InviteTracking(serde_json::from_value(value)?),
            FeatureKey::Coaching => Self::Coaching(serde_json::from_value(value)?),
            FeatureKey::Scrims => Self::Scrims(serde_json::from_value(value)?),
            FeatureKey::Tournaments => Self::Tournaments(serde_json::from_value(value)?),
            FeatureKey::Pugs => Self::Pugs(serde_json::from_value(value)?),
            FeatureKey::Mentors => Self::Mentors(serde_json::from_value(value)?),
            FeatureKey::DuoLanes => Self::DuoLanes(serde_json::from_value(value)?),
            FeatureKey::RankRoles => Self::RankRoles(serde_json::from_value(value)?),
            _ => {
                serde_json::from_value::<Empty>(value)?;
                Self::SwitchOnly
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

pub(crate) const fn table(feature: FeatureKey) -> Option<&'static Table> {
    match feature {
        FeatureKey::VoiceLanes => Some(&VOICE_LANES),
        FeatureKey::RankVoice => Some(&RANK_VOICE),
        FeatureKey::BeginnerLanes => Some(&BEGINNER_LANES),
        FeatureKey::VoiceStatus => Some(&VOICE_STATUS),
        FeatureKey::LiveDot => Some(&LIVE_DOT),
        FeatureKey::SteamLink => Some(&STEAM_LINK),
        FeatureKey::Lfg => Some(&LFG),
        FeatureKey::PlaytestInvites => Some(&PLAYTEST_INVITES),
        FeatureKey::Moderation => Some(&MODERATION),
        FeatureKey::Brain => Some(&BRAIN),
        FeatureKey::PassiveHelp => Some(&PASSIVE_HELP),
        FeatureKey::Faq => Some(&FAQ),
        FeatureKey::Tickets => Some(&TICKETS),
        FeatureKey::Welcome => Some(&WELCOME),
        FeatureKey::Rules => Some(&RULES),
        FeatureKey::ActivityStats => Some(&ACTIVITY_STATS),
        FeatureKey::Feedback => Some(&FEEDBACK),
        FeatureKey::SurveyPulse => Some(&SURVEY_PULSE),
        FeatureKey::LeaveSurvey => Some(&LEAVE_SURVEY),
        FeatureKey::MissYou => Some(&MISS_YOU),
        FeatureKey::TeamApplications => Some(&TEAM_APPLICATIONS),
        FeatureKey::InviteTracking => Some(&INVITE_TRACKING),
        FeatureKey::Coaching => Some(&COACHING),
        FeatureKey::Scrims => Some(&SCRIMS),
        FeatureKey::Tournaments => Some(&TOURNAMENTS),
        FeatureKey::Pugs => Some(&PUGS),
        FeatureKey::Mentors => Some(&MENTORS),
        _ => None,
    }
}
