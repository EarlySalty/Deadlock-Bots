use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

macro_rules! feature_keys {
    ($($variant:ident => $key:literal,)+) => {
        #[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum FeatureKey {
            $(#[serde(rename = $key)] $variant,)+
        }

        impl FeatureKey {
            pub const ALL: &'static [FeatureKey] = &[$(FeatureKey::$variant,)+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(FeatureKey::$variant => $key,)+
                }
            }
        }
    };
}

feature_keys! {
    Moderation => "moderation",
    ModerationAi => "moderation_ai",
    Brain => "brain",
    Coaching => "coaching",
    Scrims => "scrims",
    Tournaments => "tournaments",
    Pugs => "pugs",
    Mentors => "mentors",
    ClipStudio => "clip_studio",
    LeaveSurvey => "leave_survey",
    MissYou => "miss_you",
    SurveyPulse => "survey_pulse",
    DmMentors => "dm_mentors",
    DmRouterIntro => "dm_router_intro",
    DmRouterFeedback => "dm_router_feedback",
    DmVoiceFeedback => "dm_voice_feedback",
    DmSteamNudge => "dm_steam_nudge",
    DmReactionRoles => "dm_reaction_roles",
    DmModerationNotice => "dm_moderation_notice",
    DmLfgWatch => "dm_lfg_watch",
    DmCoachingFollowup => "dm_coaching_followup",
    DmClipCreators => "dm_clip_creators",
    VoiceLanes => "voice_lanes",
    BeginnerLanes => "beginner_lanes",
    DuoLanes => "duo_lanes",
    RankVoice => "rank_voice",
    VoiceStatus => "voice_status",
    LiveDot => "live_dot",
    SteamLink => "steam_link",
    RankRoles => "rank_roles",
    Lfg => "lfg",
    PlaytestInvites => "playtest_invites",
    PatchNotes => "patch_notes",
    PassiveHelp => "passive_help",
    Faq => "faq",
    Tickets => "tickets",
    Welcome => "welcome",
    Rules => "rules",
    ActivityStats => "activity_stats",
    ReactionRoles => "reaction_roles",
    Tags => "tags",
    Feedback => "feedback",
    TeamApplications => "team_applications",
    InviteTracking => "invite_tracking",
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("unknown feature key")]
pub struct UnknownFeatureKey;

impl FromStr for FeatureKey {
    type Err = UnknownFeatureKey;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|key| key.as_str() == value)
            .ok_or(UnknownFeatureKey)
    }
}

impl fmt::Display for FeatureKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FeatureKey {
    pub const fn enabled_after_setup(self) -> bool {
        matches!(self, Self::Moderation | Self::ModerationAi)
    }

    pub const fn has_feature_row(self) -> bool {
        !matches!(self, Self::ClipStudio | Self::PatchNotes)
    }
}
