use crate::contract::*;
#[path = "delta_privacy_attestation.rs"]
pub mod attestation;
#[path = "delta_privacy_evidence.rs"]
pub mod evidence;
#[path = "delta_privacy_restore.rs"]
pub mod restore;
#[path = "delta_privacy_retention.rs"]
pub mod retention;
// Single I2 ledger/API, also exported at the old initialization path.
pub use crate::submission::intent as web_intent;
use chrono::{DateTime, Utc};
#[derive(Debug, Clone)]
pub struct Actor {
    // Construct only from verified server-side identity/role lookup.
    pub guild_id: Snowflake,
    pub actor_id: CreatorId,
    pub discord_user_id: Option<Snowflake>,
    pub creator_id: Option<CreatorId>,
    pub roles: Vec<Snowflake>,
    pub member: bool,
    pub dashboard_read: bool,
    pub auto_eligible: bool,
}
#[derive(Debug, Clone)]
pub struct Policy {
    pub guild_id: Snowflake,
    pub enabled: bool,
    pub owner: Snowflake,
    pub moderator: Option<Snowflake>,
    pub cutter: Option<Snowflake>,
}
#[derive(Debug, Clone, Copy)]
pub enum Operation {
    Read,
    Edit,
    Download,
    Publish,
    Vote,
    Configure,
    Incident,
    SelfGrant,
}
pub fn authorize(policy: &Policy, actor: &Actor, operation: Operation) -> Result<(), Error> {
    if policy.guild_id != actor.guild_id {
        return Err(Error::NotFound);
    }
    if !policy.enabled && !matches!(operation, Operation::Incident) {
        return Err(Error::Forbidden);
    }
    let owner = actor.discord_user_id.as_ref() == Some(&policy.owner) && actor.member;
    let moderator = actor.member
        && policy
            .moderator
            .as_ref()
            .is_some_and(|r| actor.roles.contains(r));
    let cutter = actor.member
        && policy
            .cutter
            .as_ref()
            .is_some_and(|r| actor.roles.contains(r));
    let editorial = owner || moderator || cutter;
    let allowed = match operation {
        Operation::Configure => owner,
        Operation::Incident => owner || moderator,
        Operation::Read => editorial || (actor.member && actor.dashboard_read),
        Operation::SelfGrant => actor.creator_id.is_some(),
        _ => editorial,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}
pub fn validate_grant(
    cmd: &GrantCommand,
    current_terms: &str,
    now: DateTime<Utc>,
) -> Result<(), Error> {
    if !cmd.accept || cmd.history_from.is_some_and(|d| d > now) {
        return Err(Error::Invalid);
    }
    if current_terms.is_empty() || cmd.license_version != current_terms {
        return Err(Error::Rights);
    }
    Ok(())
}
pub const DEADLOCK_GAME_ID: &str = "2132205352";
/// For source ingestion, not for reuse of previously licensed clips after membership loss.
pub fn permits_source(
    grant: &Grant,
    actor: &Actor,
    source: &Source,
    manual: bool,
    now: DateTime<Utc>,
) -> Result<(), Error> {
    if grant.guild_id != actor.guild_id {
        return Err(Error::NotFound);
    }
    let creator = format!("twitch:{}", source.broadcaster_id.as_str());
    if grant.status != GrantStatus::Active
        || actor.creator_id.as_ref() != Some(&grant.creator_id)
        || grant.creator_id.as_str() != creator
        || source.provider != "twitch"
        || grant.mode != if manual { Mode::Manual } else { Mode::Auto }
        || (!manual && !actor.auto_eligible)
        || source.game_id != DEADLOCK_GAME_ID
        || source.created_at > now
        || grant.effective_from > now
        || (!manual && source.created_at < grant.history_from.unwrap_or(grant.effective_from))
        || (manual
            && grant
                .history_from
                .is_some_and(|from| source.created_at < from))
    {
        return Err(Error::Rights);
    }
    Ok(())
}
pub fn valid_native_media(width: Option<u32>, height: Option<u32>) -> bool {
    matches!((width,height),(Some(w),Some(h)) if w.min(h)>=720 && w.max(h)>=1280)
}
pub fn use_gate(
    rights: Rights,
    asset: Asset,
    active_grant: bool,
    allowed_source: bool,
) -> Result<(), Error> {
    if rights == Rights::Active && asset == Asset::Ready && active_grant && allowed_source {
        Ok(())
    } else {
        Err(Error::Rights)
    }
}
