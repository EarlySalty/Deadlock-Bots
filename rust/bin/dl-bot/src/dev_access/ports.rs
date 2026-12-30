use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Rejected(u16),
    NotFound,
    Refused(String),
    Failed(String),
    InviteUnknown,
}

impl ApiError {
    pub fn german(&self) -> String {
        match self {
            Self::Rejected(code) => format!(
                "Zugang abgelehnt (HTTP {code}), Token abgelaufen oder ohne passende Rechte, bitte den Token prüfen"
            ),
            Self::NotFound => {
                "nicht gefunden, bitte Namen und Rechte des Tokens prüfen".into()
            }
            Self::Refused(reason) | Self::Failed(reason) => reason.clone(),
            Self::InviteUnknown => {
                "unklar, ob die Einladung erstellt wurde, bitte in Tailscale prüfen, eine neue Einladung dort löschen und die Anfrage dann neu schreiben".into()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubUser {
    pub id: u64,
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubInvite {
    Invited(u64),
    AlreadyCollaborator,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TailscaleInvite {
    pub id: String,
    pub url: String,
    pub accepted: bool,
}

impl std::fmt::Debug for TailscaleInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TailscaleInvite")
            .field("id", &self.id)
            .field("accepted", &self.accepted)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscordError {
    MemberGone,
    Forbidden,
    DmClosed,
    DmOptedOut,
    Refused(u16),
    Temporary,
    Uncertain,
}

#[async_trait::async_trait]
pub trait GithubPort: Send + Sync {
    async fn user(&self, login: &str) -> Result<Option<GithubUser>, ApiError>;
    async fn login_by_id(&self, user_id: u64) -> Result<Option<String>, ApiError>;
    async fn invite(&self, repo: &str, login: &str) -> Result<GithubInvite, ApiError>;
    async fn remove_collaborator(&self, repo: &str, login: &str) -> Result<(), ApiError>;
    async fn pending_invitations(&self, repo: &str, login: &str) -> Result<Vec<u64>, ApiError>;
    async fn delete_invitation(&self, repo: &str, invitation_id: u64) -> Result<(), ApiError>;
    async fn account_on_repo(&self, repo: &str, user_id: u64) -> Result<bool, ApiError>;
}

#[async_trait::async_trait]
pub trait TailscalePort: Send + Sync {
    async fn device_id(&self, machine: &str) -> Result<String, ApiError>;
    async fn create_invite(&self, device_id: &str) -> Result<TailscaleInvite, ApiError>;
    async fn invite(&self, invite_id: &str) -> Result<Option<TailscaleInvite>, ApiError>;
    async fn delete_invite(&self, invite_id: &str) -> Result<(), ApiError>;
    async fn device_invites(&self, device_id: &str) -> Result<Vec<TailscaleInvite>, ApiError>;
    async fn token_expiry(&self) -> Result<Option<i64>, ApiError>;
}

#[async_trait::async_trait]
pub trait ReminderMailer: Send + Sync {
    async fn send(&self, recipient: &str, subject: &str, body: &str) -> Result<(), String>;
}

#[async_trait::async_trait]
pub trait DiscordAccessPort: Send + Sync {
    async fn member_roles(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Result<Option<Vec<u64>>, DiscordError>;
    async fn add_role(&self, guild_id: u64, user_id: u64, role_id: u64)
        -> Result<(), DiscordError>;
    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<(), DiscordError>;
    async fn send_dm(&self, user_id: u64, text: &str) -> Result<(), DiscordError>;
    async fn reply(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
    ) -> Result<u64, String>;
    async fn edit(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
    ) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Grant,
    Revoke,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Revoke => "revoke",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "grant" => Some(Self::Grant),
            "revoke" => Some(Self::Revoke),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedIntent {
    pub action: Option<Action>,
    pub github_login: Option<String>,
}

#[async_trait::async_trait]
pub trait IntentExtractor: Send + Sync {
    async fn extract(&self, text: &str) -> Option<ExtractedIntent>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRequest {
    pub action: Action,
    pub guild_id: u64,
    pub channel_id: u64,
    pub source_message_id: u64,
    pub requested_by: u64,
    pub target_user_id: u64,
    pub github_login: Option<String>,
    pub github_user_id: Option<u64>,
    pub ttl_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub id: i64,
    pub action: Action,
    pub guild_id: u64,
    pub channel_id: u64,
    pub prompt_message_id: Option<u64>,
    pub requested_by: u64,
    pub target_user_id: u64,
    pub github_login: Option<String>,
    pub github_user_id: Option<u64>,
    pub claim: i64,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    Claimed(Request),
    Expired,
    Busy,
    TargetBusy,
    Superseded,
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Ok,
    Manual,
    Failed,
}

impl StepState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Manual => "manual",
            Self::Failed => "failed",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "ok" => Self::Ok,
            "manual" => Self::Manual,
            _ => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRecord {
    pub key: String,
    pub state: StepState,
    pub external_id: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkDelivery {
    Pending,
    Uncertain { request_id: i64 },
    Sent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub resource: String,
    pub github_login: Option<String>,
    pub github_user_id: Option<u64>,
    pub external_id: Option<String>,
    pub link_delivery: LinkDelivery,
    pub prior_share_unknown: bool,
}

#[async_trait::async_trait]
pub trait DevAccessStore: Send + Sync {
    async fn create(&self, request: &NewRequest) -> Result<i64, String>;
    async fn set_prompt(&self, id: i64, message_id: u64) -> Result<(), String>;
    async fn get(&self, id: i64) -> Result<Option<Request>, String>;
    async fn claim(&self, id: i64, clicker: u64) -> Result<Claim, String>;
    async fn cancel(&self, id: i64, clicker: u64) -> Result<bool, String>;
    async fn steps(&self, id: i64) -> Result<Vec<StepRecord>, String>;
    async fn record_step(&self, id: i64, step: &StepRecord) -> Result<(), String>;
    async fn hold(&self, id: i64, claim: i64) -> Result<bool, String>;
    async fn finish(&self, id: i64, claim: i64, complete: bool) -> Result<bool, String>;
    async fn release_running(
        &self,
        older_than: std::time::Duration,
        target_user_id: Option<u64>,
    ) -> Result<Vec<Request>, String>;
    async fn mark_link_sent(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
    ) -> Result<(), String>;
    async fn mark_link_uncertain(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String>;
    async fn clear_link_uncertain(
        &self,
        target_user_id: u64,
        resource: &str,
        external_id: &str,
        request_id: i64,
    ) -> Result<(), String>;
    async fn active_grants(&self, target_user_id: u64) -> Result<Vec<Grant>, String>;
    async fn record_grant(
        &self,
        target_user_id: u64,
        request_id: i64,
        grant: &Grant,
    ) -> Result<(), String>;
    async fn revoke_grant(
        &self,
        target_user_id: u64,
        request_id: i64,
        resource: &str,
    ) -> Result<(), String>;
    async fn account_holder(
        &self,
        github_user_id: u64,
        except_target: u64,
    ) -> Result<Option<u64>, String>;
    async fn reminder_sent(&self, key: &str) -> Result<bool, String>;
    async fn mark_reminder(&self, key: &str) -> Result<(), String>;
}
