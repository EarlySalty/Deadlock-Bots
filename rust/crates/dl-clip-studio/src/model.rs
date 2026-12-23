use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Role {
    Owner,
    Cutter,
    Mod,
    Member,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Submit,
    Vote,
    ViewPool,
    Moderate,
    BuildProject,
    Export,
    Publish,
    Configure,
}

impl Role {
    pub fn resolve(
        user_id: u64,
        guild_owner_id: u64,
        member_roles: &[u64],
        settings: &Settings,
    ) -> Self {
        let has = |role: Option<i64>| {
            role.and_then(|id| u64::try_from(id).ok())
                .is_some_and(|id| member_roles.contains(&id))
        };
        if user_id == guild_owner_id {
            Self::Owner
        } else if has(settings.cutter_role_id) {
            Self::Cutter
        } else if has(settings.mod_role_id) {
            Self::Mod
        } else {
            Self::Member
        }
    }

    pub fn can(self, action: Action) -> bool {
        match self {
            Self::Owner => true,
            Self::Cutter => action != Action::Configure,
            Self::Mod => matches!(
                action,
                Action::Submit | Action::Vote | Action::ViewPool | Action::Moderate
            ),
            Self::Member => matches!(action, Action::Submit | Action::Vote),
        }
    }
}

macro_rules! text_enum {
    ($name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($text => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

text_enum!(SourceKind { File => "file", Twitch => "twitch", Medal => "medal", Youtube => "youtube" });
text_enum!(ClipState {
    Processing => "processing",
    Quarantine => "quarantine",
    Ready => "ready",
    Blocked => "blocked",
    Withdrawn => "withdrawn",
    Published => "published",
    Erased => "erased",
});
text_enum!(ProjectState { Open => "open", Completed => "completed", Published => "published" });
text_enum!(PublicationState {
    Uploading => "uploading",
    Private => "private",
    Scheduled => "scheduled",
    GoingPublic => "going_public",
    Public => "public",
    Failed => "failed",
    Cleaned => "cleaned",
});
text_enum!(SubjectKind { Discord => "discord", Twitch => "twitch" });
text_enum!(ConsentMode { Manual => "manual", Auto => "auto" });
text_enum!(Lane { Fast => "fast", Media => "media" });
text_enum!(EndReason {
    Revoked => "revoked",
    Superseded => "superseded",
    Left => "left",
    OptedOut => "opted_out",
});

pub mod failure_code {
    pub const POST_STALE: &str = "post_stale";
    pub const JOB_TOO_OLD: &str = "job_too_old";
    pub const TOO_MANY_ATTEMPTS: &str = "too_many_attempts";
    pub const DISCARDED: &str = "discarded";
}

pub mod outbox_kind {
    use super::Lane;

    pub const ANNOUNCE: &str = "announce";
    pub const VOTE_CLOSE: &str = "vote_close";
    pub const CREATOR_NOTIFY: &str = "creator_notify";
    pub const MEDIA_PROCESS: &str = "media_process";
    pub const MEDIA_PURGE: &str = "media_purge";
    pub const PUBLISH_UPLOAD: &str = "publish_upload";
    pub const PUBLISH_CLEANUP: &str = "publish_cleanup";
    pub const PUBLISH_VISIBILITY: &str = "publish_visibility";
    pub const TEAM_NOTIFY: &str = "team_notify";
    pub const SUBMIT_PANEL: &str = "submit_panel";

    pub fn lane_for(kind: &str) -> Lane {
        match kind {
            MEDIA_PROCESS | PUBLISH_UPLOAD => Lane::Media,
            _ => Lane::Fast,
        }
    }

    pub fn is_discord_post(kind: &str) -> bool {
        matches!(kind, ANNOUNCE | VOTE_CLOSE | CREATOR_NOTIFY | TEAM_NOTIFY)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Settings {
    pub guild_id: i64,
    pub cutter_role_id: Option<i64>,
    pub mod_role_id: Option<i64>,
    pub submit_channel_id: Option<i64>,
    pub announce_channel_id: Option<i64>,
    pub team_channel_id: Option<i64>,
    pub community_name: Option<String>,
    pub pitch: Option<String>,
    pub invite_url: Option<String>,
    pub hashtags: Vec<String>,
    pub license_version: Option<String>,
    pub license_text: Option<String>,
    pub license_checkbox: Option<String>,
    pub enabled: bool,
    pub revision: i64,
}

#[derive(Debug, Clone, Default)]
pub struct SettingsPatch {
    pub cutter_role_id: Option<i64>,
    pub mod_role_id: Option<i64>,
    pub submit_channel_id: Option<i64>,
    pub announce_channel_id: Option<i64>,
    pub team_channel_id: Option<i64>,
    pub community_name: Option<String>,
    pub pitch: Option<String>,
    pub invite_url: Option<String>,
    pub hashtags: Vec<String>,
    pub license_version: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Clip {
    pub id: i64,
    pub guild_id: i64,
    pub source_kind: String,
    pub source_url: Option<String>,
    pub external_id: Option<String>,
    pub creator_discord_id: Option<i64>,
    pub broadcaster_id: Option<String>,
    pub title: Option<String>,
    pub credit_name: String,
    pub credit_hidden: bool,
    pub profile_url: Option<String>,
    pub consent_id: Option<i64>,
    pub state: String,
    pub width: Option<i32>,
    pub height: Option<i32>,
    pub duration_ms: Option<i32>,
    pub media_path: Option<String>,
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub submitted_at: DateTime<Utc>,
    pub media_delete_after: Option<DateTime<Utc>>,
    pub revision: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClipCursor {
    pub created_at: DateTime<Utc>,
    pub id: i64,
}

impl ClipCursor {
    pub fn encode(&self) -> String {
        format!("{}_{}", self.created_at.timestamp_micros(), self.id)
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let (micros, id) = raw.split_once('_')?;
        Some(Self {
            created_at: DateTime::from_timestamp_micros(micros.parse().ok()?)?,
            id: id.parse().ok()?,
        })
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ClipUsage {
    #[serde(skip)]
    pub clip_id: i64,
    pub publication_id: i64,
    pub title: Option<String>,
    pub state: String,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BroadcasterClip {
    pub id: i64,
    pub source_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub imported_at: DateTime<Utc>,
    pub state: String,
    pub state_reason: Option<String>,
    #[sqlx(skip)]
    pub usages: Vec<ClipUsage>,
}

#[derive(Debug, Clone)]
pub struct BroadcasterPage {
    pub clips: Vec<BroadcasterClip>,
    pub next: Option<ClipCursor>,
}

#[derive(Debug, Clone)]
pub struct NewClip {
    pub guild_id: i64,
    pub source_kind: SourceKind,
    pub source_url: Option<String>,
    pub external_id: Option<String>,
    pub creator_discord_id: Option<i64>,
    pub broadcaster_id: Option<String>,
    pub credit_name: String,
    pub credit_hidden: bool,
    pub profile_url: Option<String>,
    pub consent_id: i64,
    pub source_created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct MediaFacts {
    pub width: i32,
    pub height: i32,
    pub duration_ms: i32,
    pub sha256: [u8; 32],
    pub media_path: String,
}

#[derive(Debug, Clone, Default)]
pub struct PoolFilter {
    pub state: Option<ClipState>,
    pub hide_waiting: bool,
    pub source_kind: Option<SourceKind>,
    pub before_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, sqlx::FromRow)]
pub struct PoolCounts {
    pub total: i64,
    pub waiting: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    Automatic(String),
    Team(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct Page<T> {
    pub rows: Vec<T>,
    pub next_before_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Project {
    pub id: i64,
    pub guild_id: i64,
    pub title: String,
    pub intro: Option<String>,
    pub state: String,
    pub assignee_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub revision: i64,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct ProjectItem {
    pub position: i32,
    pub clip_id: i64,
    pub credit_name: String,
    pub credit_hidden: bool,
    pub state: String,
    pub duration_ms: Option<i32>,
    pub note: Option<String>,
    pub consent_active: bool,
    pub usable: bool,
    pub has_media: bool,
}

impl ProjectItem {
    pub fn shown_name(&self) -> &str {
        shown_credit_name(&self.credit_name, self.credit_hidden)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Publication {
    pub id: i64,
    pub project_id: Option<i64>,
    pub video_id: Option<String>,
    pub state: String,
    pub publish_at: Option<DateTime<Utc>>,
    pub public_at: Option<DateTime<Utc>>,
    pub final_path: Option<String>,
    pub final_delete_after: Option<DateTime<Utc>>,
    pub vote_closes_at: Option<DateTime<Utc>>,
    pub vote_result_posted_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub revision: i64,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct PublicationItem {
    pub position: i32,
    pub clip_id: i64,
    pub creator_discord_id: Option<i64>,
    pub broadcaster_id: Option<String>,
    pub credit_name: String,
    pub credit_hidden: bool,
    pub profile_url: Option<String>,
}

impl PublicationItem {
    pub fn public_name(&self) -> String {
        public_credit_name(&self.credit_name, self.credit_hidden)
            .map_or_else(|| format!("Clip {}", self.position), str::to_string)
    }

    pub fn public_credit(&self) -> Option<&str> {
        public_credit_name(&self.credit_name, self.credit_hidden)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Consent {
    pub id: i64,
    pub subject_kind: String,
    pub subject_id: String,
    pub mode: String,
    pub license_version: String,
    pub range_from: Option<DateTime<Utc>>,
    pub range_to: Option<DateTime<Utc>>,
    pub granted_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct OutboxJob {
    pub id: i64,
    pub kind: String,
    pub ref_id: i64,
    pub attempts: i32,
    pub first_due_at: DateTime<Utc>,
    pub scheduled_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct FailedJob {
    pub id: i64,
    pub kind: String,
    pub ref_id: i64,
    pub attempts: i32,
    pub last_error: Option<String>,
    pub failed_at: DateTime<Utc>,
}

pub const HIDDEN_CREDIT: &str = "Ohne Namensnennung";

pub fn public_credit_name(name: &str, hidden: bool) -> Option<&str> {
    let name = name.trim();
    (!hidden && !name.is_empty()).then_some(name)
}

pub fn shown_credit_name(name: &str, hidden: bool) -> &str {
    public_credit_name(name, hidden).unwrap_or(HIDDEN_CREDIT)
}

pub fn subject_key(kind: SubjectKind, id: &str) -> String {
    format!("{}:{id}", kind.as_str())
}
