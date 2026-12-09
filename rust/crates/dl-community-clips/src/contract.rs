use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Snowflake(String);
impl TryFrom<String> for Snowflake {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        if s.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == s) {
            Ok(Self(s))
        } else {
            Err("invalid decimal ID")
        }
    }
}
impl From<Snowflake> for String {
    fn from(s: Snowflake) -> Self {
        s.0
    }
}
impl Snowflake {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CreatorId(String);
impl TryFrom<String> for CreatorId {
    type Error = &'static str;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        let (provider, id) = s.split_once(':').ok_or("missing provider")?;
        if !provider.is_empty()
            && provider
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'_')
            && !id.is_empty()
            && id.len() <= 128
            && id.bytes().all(|b| b.is_ascii_graphic() && b != b':')
        {
            Ok(Self(s))
        } else {
            Err("invalid creator ID")
        }
    }
}
impl From<CreatorId> for String {
    fn from(s: CreatorId) -> Self {
        s.0
    }
}
impl CreatorId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
macro_rules! states {
    ($name:ident {$($variant:ident),+}) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum $name { $($variant),+ }
    };
}
states!(Mode { Manual, Auto });
impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}
states!(Rights {
    Pending,
    Active,
    Revoked,
    Blocked
});
states!(Editorial {
    Inbox,
    Saved,
    Selected,
    Rejected,
    Used
});
states!(Asset {
    Metadata,
    Fetching,
    Ready,
    Failed,
    Archived,
    Deleted
});
states!(ProjectState {
    Draft,
    Preparing,
    Editing,
    Review,
    Ready,
    Publishing,
    Published,
    Blocked
});
states!(PublicationState {
    Queued,
    Uploading,
    Processing,
    Private,
    ReadyToPublish,
    Public,
    Failed,
    Uncertain,
    Cancelled
});
states!(GrantStatus { Active, Revoked });
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    pub grant_id: Uuid,
    pub guild_id: Snowflake,
    pub creator_id: CreatorId,
    pub mode: Mode,
    pub license_version: String,
    pub effective_from: DateTime<Utc>,
    pub history_from: Option<DateTime<Utc>>,
    pub status: GrantStatus,
    pub revision: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantCommand {
    pub mode: Mode,
    pub license_version: String,
    pub history_from: Option<DateTime<Utc>>,
    pub accept: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub provider: String,
    pub source_id: String,
    pub broadcaster_id: Snowflake,
    pub game_id: String,
    pub created_at: DateTime<Utc>,
    pub title: String,
    pub duration_ms: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub source_uri: String,
    pub media_ref: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "CreditRecord")]
pub enum Credit {
    Named {
        name: String,
        platform: String,
        profile_url: Option<String>,
    },
    OptedOut,
}
#[derive(Deserialize)]
struct CreditRecord {
    name: Option<String>,
    platform: Option<String>,
    #[serde(default)]
    profile_url: Option<String>,
    #[serde(default)]
    opt_out: bool,
}
#[derive(Serialize)]
struct NamedCredit<'a> {
    name: &'a str,
    platform: &'a str,
    profile_url: &'a Option<String>,
}
#[derive(Serialize)]
struct OptedOutCredit {
    opt_out: bool,
}
impl TryFrom<CreditRecord> for Credit {
    type Error = &'static str;
    fn try_from(r: CreditRecord) -> Result<Self, Self::Error> {
        let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
        if r.opt_out {
            if !blank(&r.name) || !blank(&r.platform) || r.profile_url.is_some() {
                return Err("opted-out credit carries a name");
            }
            return Ok(Self::OptedOut);
        }
        Ok(Self::Named {
            name: r.name.ok_or("credit name missing")?,
            platform: r.platform.ok_or("credit platform missing")?,
            profile_url: r.profile_url,
        })
    }
}
impl Serialize for Credit {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Named {
                name,
                platform,
                profile_url,
            } => NamedCredit {
                name,
                platform,
                profile_url,
            }
            .serialize(s),
            Self::OptedOut => OptedOutCredit { opt_out: true }.serialize(s),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildClip {
    pub clip_id: Uuid,
    pub guild_id: Snowflake,
    pub source_id: String,
    pub grant_id: Uuid,
    pub credit: Credit,
    pub rights: Rights,
    pub editorial: Editorial,
    pub asset: Asset,
    pub revision: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectItem {
    pub item_id: Uuid,
    pub clip_id: Uuid,
    pub position: u32,
    pub included: bool,
    pub note: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub project_id: Uuid,
    pub guild_id: Snowflake,
    pub title: String,
    pub state: ProjectState,
    pub revision: u64,
    pub items: Vec<ProjectItem>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Publication {
    pub publication_id: Uuid,
    pub guild_id: Snowflake,
    pub project_id: Uuid,
    pub manifest_hash: String,
    pub target_channel_ref: String,
    pub state: PublicationState,
    pub video_id: Option<String>,
    pub public_url: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub version: u32,
    pub event_id: Uuid,
    pub request_id: String,
    pub guild_id: Snowflake,
    pub occurred_at: DateTime<Utc>,
    pub payload: T,
}
impl<T> Envelope<T> {
    pub fn validate(&self, tenant: &Snowflake) -> Result<(), Error> {
        if &self.guild_id != tenant {
            return Err(Error::NotFound);
        }
        if self.version != 1
            || self.request_id.is_empty()
            || self.request_id.len() > 128
            || self.event_id.is_nil()
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response<T> {
    pub data: T,
    pub request_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<u64>,
}
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("authentication required")]
    Unauthenticated,
    #[error("permission denied")]
    Forbidden,
    #[error("not found")]
    NotFound,
    #[error("revision conflict")]
    Conflict(u64),
    #[error("rights or operation conflict")]
    Rights,
    #[error("source already submitted")]
    DuplicateSource,
    #[error("invalid request")]
    Invalid,
    #[error("invalid media")]
    Media,
    #[error("rate limited")]
    RateLimited,
    #[error("storage unavailable")]
    Storage,
}
impl Error {
    pub fn status(&self) -> u16 {
        match self {
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict(_) | Self::Rights | Self::DuplicateSource => 409,
            Self::Invalid | Self::Media => 422,
            Self::RateLimited => 429,
            Self::Storage => 503,
        }
    }
    pub fn body(&self, request_id: String) -> ErrorBody {
        let code = match self {
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Rights => "rights_conflict",
            Self::DuplicateSource => "duplicate_source",
            Self::Invalid => "invalid_request",
            Self::Media => "invalid_media",
            Self::RateLimited => "rate_limited",
            Self::Storage => "unavailable",
        };
        ErrorBody {
            code: code.into(),
            message: self.to_string(),
            request_id,
            current_revision: if let Self::Conflict(n) = self {
                Some(*n)
            } else {
                None
            },
        }
    }
}
pub fn cas(expected: u64, current: u64) -> Result<u64, Error> {
    if expected != current {
        Err(Error::Conflict(current))
    } else {
        current.checked_add(1).ok_or(Error::Invalid)
    }
}
pub const INTERNAL_PREFIX: &str = "/internal/master/v1/community-clips";
pub const EXTERNAL_PREFIX: &str = "/api/community-clips/v1/guilds/{guild_id}";
pub type Event = Envelope<Value>;
#[async_trait::async_trait]
pub trait AdapterPort: Send + Sync {
    async fn source_events(&self, event: Event) -> Result<Value, Error>;
    async fn publish_results(&self, event: Event) -> Result<Value, Error>;
    async fn sources(&self, guild: Snowflake) -> Result<Value, Error>;
    async fn publish_jobs(&self, guild: Snowflake) -> Result<Value, Error>;
}
#[cfg(test)]
mod credit_tests {
    use super::Credit;
    use serde_json::json;
    #[test]
    fn credit_json_contract() -> Result<(), serde_json::Error> {
        let stored = r#"{"name":"Nani","platform":"twitch","profile_url":null}"#;
        let named: Credit = serde_json::from_str(stored)?;
        assert_eq!(serde_json::to_string(&named)?, stored);
        let explicit: Credit = serde_json::from_value(
            json!({"name":"Nani","platform":"twitch","profile_url":null,"opt_out":false}),
        )?;
        assert_eq!(explicit, named);
        let out: Credit = serde_json::from_value(json!({"opt_out": true, "name": " "}))?;
        assert_eq!(out, Credit::OptedOut);
        assert_eq!(serde_json::to_value(&out)?, json!({"opt_out": true}));
        for bad in [
            json!({"opt_out": true, "name": "Nani"}),
            json!({"opt_out": true, "platform": "twitch"}),
            json!({"opt_out": true, "profile_url": "https://x"}),
            json!({"name": "Nani"}),
            json!({}),
        ] {
            assert!(serde_json::from_value::<Credit>(bad).is_err());
        }
        Ok(())
    }
}
