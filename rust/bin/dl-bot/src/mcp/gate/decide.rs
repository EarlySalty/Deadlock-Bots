use super::policy::Capability;
use crate::mcp::access::Access;
use dl_access_gate::{ActionClass, Reason};
use serde_json::Value;

pub fn holds(capability: &Capability, roles: &[String], bits: u64) -> bool {
    !capability.owner_only
        && ((capability.mask != 0 && bits & capability.mask == capability.mask)
            || roles.iter().any(|role| capability.roles.contains(role)))
}

pub fn grant(capability: Option<&Capability>, class: ActionClass, access: &Access) -> Reason {
    if access.timed_out && class != ActionClass::Read {
        return Reason::TimedOut;
    }
    if capability.is_some_and(|capability| capability.owner_only) {
        return Reason::OwnerOnly;
    }
    let Some(capability) = capability else {
        return Reason::Unmapped;
    };
    if capability.public || holds(capability, &access.roles, access.base) {
        Reason::Allowed
    } else {
        Reason::MissingRight
    }
}

pub fn outranks(asker: &Access, target_rank: i64) -> bool {
    asker.top_position > target_rank
}

pub fn dm_with(channel: &Value, user: u64) -> bool {
    channel["type"].as_u64() == Some(1)
        && channel["recipients"].as_array().is_some_and(|recipients| {
            recipients.len() == 1 && recipients[0]["id"].as_str() == Some(user.to_string().as_str())
        })
}
