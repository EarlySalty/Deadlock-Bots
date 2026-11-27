//! Explicit per-tenant role/action allowlist. Caller obtains the current
//! authoritative membership, not a role claim from a browser, and holds the
//! tenant/privacy lock through the protected DB operation. External effects
//! must re-enter this check with a fresh membership before their effect.
use crate::{
    contract::Error,
    rights::{Actor, Operation},
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[serde(rename = "read")]
    Read,
    #[serde(rename = "edit")]
    Edit,
    #[serde(rename = "review")]
    Review,
    #[serde(rename = "export")]
    Export,
    #[serde(rename = "upload")]
    Upload,
    #[serde(rename = "approve")]
    Approve,
    #[serde(rename = "schedule")]
    Schedule,
    #[serde(rename = "publish")]
    Publish,
    #[serde(rename = "vote.manage")]
    VoteManage,
    #[serde(rename = "incident")]
    Incident,
    #[serde(rename = "operator.inspect")]
    OperatorInspect,
    #[serde(rename = "operator.resolve")]
    OperatorResolve,
    #[serde(rename = "operator.retry")]
    OperatorRetry,
    #[serde(rename = "team.read")]
    TeamRead,
    #[serde(rename = "team.ack")]
    TeamAck,
    #[serde(rename = "configure")]
    Configure,
    #[serde(rename = "roles.manage")]
    RolesManage,
    #[serde(rename = "targets.manage")]
    TargetsManage,
}
impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Review => "review",
            Self::Export => "export",
            Self::Upload => "upload",
            Self::Approve => "approve",
            Self::Schedule => "schedule",
            Self::Publish => "publish",
            Self::VoteManage => "vote.manage",
            Self::Incident => "incident",
            Self::OperatorInspect => "operator.inspect",
            Self::OperatorResolve => "operator.resolve",
            Self::OperatorRetry => "operator.retry",
            Self::TeamRead => "team.read",
            Self::TeamAck => "team.ack",
            Self::Configure => "configure",
            Self::RolesManage => "roles.manage",
            Self::TargetsManage => "targets.manage",
        }
    }
    pub fn owner_only(self) -> bool {
        matches!(
            self,
            Self::Configure | Self::RolesManage | Self::TargetsManage
        )
    }
    pub fn safety(self) -> bool {
        matches!(
            self,
            Self::Incident
                | Self::OperatorInspect
                | Self::OperatorResolve
                | Self::OperatorRetry
                | Self::TeamRead
                | Self::TeamAck
                | Self::RolesManage
        )
    }
    pub fn from_operation(op: Operation) -> Result<Self, Error> {
        Ok(match op {
            Operation::Read => Self::Read,
            Operation::Edit => Self::Edit,
            Operation::Download => Self::Export,
            Operation::Publish => Self::Publish,
            Operation::Vote => Self::VoteManage,
            Operation::Configure => Self::Configure,
            Operation::Incident => Self::Incident,
            // SelfGrant belongs to the creator audience/Privacy authority.
            Operation::SelfGrant => return Err(Error::Forbidden),
        })
    }
}
fn canonical_id(id: &str) -> bool {
    id.parse::<u64>()
        .is_ok_and(|n| n > 0 && n.to_string() == id)
}
/// Returns the policy revision used for the authorization. No row or role
/// grants means default deny, not a fallback to moderator/cutter/Admin.
pub async fn check_subject(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    subject: &str,
    roles: &[String],
    action: Action,
) -> Result<i64, Error> {
    if !canonical_id(guild) || !canonical_id(subject) || roles.iter().any(|r| !canonical_id(r)) {
        return Err(Error::Forbidden);
    }
    let row: Option<(bool, bool, bool, i64, bool)> = sqlx::query_as(
        "SELECT s.enabled,s.owner_id=$2,NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2)),coalesce(p.revision,0),EXISTS(SELECT 1 FROM community_clips.web_role_permissions r WHERE r.guild_id=s.guild_id AND r.role_id<>s.guild_id AND r.role_id=ANY($3) AND r.action=$4) FROM community_clips.guild_settings s LEFT JOIN community_clips.web_permission_policy p USING(guild_id) WHERE s.guild_id=$1")
        .bind(guild).bind(subject).bind(roles).bind(action.as_str())
        .fetch_optional(&mut **tx).await.map_err(super::db)?;
    let (enabled, owner, unerased, revision, granted) = row.ok_or(Error::NotFound)?;
    if !unerased || (!enabled && !action.safety()) || (!owner && (action.owner_only() || !granted))
    {
        return Err(Error::Forbidden);
    }
    Ok(revision)
}
pub async fn check_actor(
    tx: &mut Transaction<'_, Postgres>,
    guild: &str,
    actor: &Actor,
    action: Action,
) -> Result<i64, Error> {
    if actor.guild_id.as_str() != guild {
        return Err(Error::NotFound);
    }
    let id = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Unauthenticated)?
        .as_str();
    if !actor.member || actor.actor_id.as_str() != format!("discord:{id}") {
        return Err(Error::Forbidden);
    }
    let roles: Vec<String> = actor.roles.iter().map(|r| r.as_str().to_owned()).collect();
    check_subject(tx, guild, id, &roles, action).await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owner_and_safety_actions_are_explicit() {
        assert!(Action::RolesManage.owner_only());
        assert!(Action::TargetsManage.owner_only());
        assert!(!Action::Publish.owner_only());
        assert!(!Action::Publish.safety());
        assert!(Action::TeamAck.safety());
        assert!(Action::from_operation(Operation::SelfGrant).is_err());
        assert!(serde_json::from_str::<Action>("\"admin\"").is_err());
    }
}
