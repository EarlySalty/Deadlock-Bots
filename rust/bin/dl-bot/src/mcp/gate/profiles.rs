use dl_access_gate::resource::{
    canonical_name, Operation, ResourceRequest, RuntimeBinding, Stage, INGEST_SERVICE,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    enabled: bool,
    #[serde(default)]
    parents: BTreeSet<String>,
    allow: Vec<Selector>,
    #[serde(default)]
    deny: Vec<Selector>,
    operations: Vec<Operation>,
    #[serde(default)]
    runtime_bindings: Vec<RuntimeBinding>,
    #[serde(default)]
    projected_read_stages: Vec<Stage>,
    purposes: BTreeSet<String>,
    destinations: BTreeSet<String>,
    providers: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Selector {
    Service { id: String },
    Role { id: String },
    User { id: String },
}

pub(super) struct Subject<'a> {
    service: &'a str,
    member: Option<&'a crate::mcp::access::Access>,
}

impl<'a> Subject<'a> {
    pub(super) fn service(service: &'a str) -> Self {
        Self {
            service,
            member: None,
        }
    }

    pub(super) fn import() -> Self {
        Self {
            service: INGEST_SERVICE,
            member: None,
        }
    }

    pub(super) fn verified(
        service: &'a str,
        member: &'a crate::mcp::access::Access,
        guild: u64,
        verified: u64,
    ) -> Option<Self> {
        (member.user_id.is_some()
            && member.guild == guild.to_string()
            && member.roles.contains(&verified.to_string())
            && !member.timed_out)
            .then_some(Self {
                service,
                member: Some(member),
            })
    }
}

impl Selector {
    fn valid(&self) -> bool {
        match self {
            Self::Service { id } => canonical_name(id),
            Self::Role { id } | Self::User { id } => super::snowflake_id(id).is_some(),
        }
    }

    fn matches(&self, subject: &Subject<'_>) -> bool {
        match self {
            Self::Service { id } => subject.member.is_none() && id == subject.service,
            Self::Role { id } => subject
                .member
                .is_some_and(|member| member.roles.contains(id)),
            Self::User { id } => subject
                .member
                .and_then(|member| member.user_id)
                .is_some_and(|user| user.to_string() == *id),
        }
    }
}

fn names_valid(names: &BTreeSet<String>) -> bool {
    !names.is_empty() && names.len() <= 64 && names.iter().all(|name| canonical_name(name))
}

impl Profile {
    fn valid(&self) -> bool {
        !self.allow.is_empty()
            && self.allow.len() <= 64
            && self.deny.len() <= 64
            && self.allow.iter().chain(&self.deny).all(Selector::valid)
            && (!self.operations.is_empty() || !self.runtime_bindings.is_empty())
            && self.operations.len() <= 14
            && self
                .operations
                .iter()
                .enumerate()
                .all(|(i, op)| !self.operations[..i].contains(op))
            && self.runtime_bindings.len() <= 64
            && self
                .runtime_bindings
                .iter()
                .enumerate()
                .all(|(i, b)| b.valid() && !self.runtime_bindings[..i].contains(b))
            && self.projected_read_stages.len() <= 3
            && self
                .projected_read_stages
                .iter()
                .enumerate()
                .all(|(i, stage)| {
                    matches!(
                        stage,
                        Stage::Prefilter | Stage::Materialize | Stage::Deliver
                    ) && !self.projected_read_stages[..i].contains(stage)
                })
            && names_valid(&self.purposes)
            && names_valid(&self.destinations)
            && names_valid(&self.providers)
            && self.parents.len() <= 64
    }

    fn allows_runtime(&self, binding: &RuntimeBinding, subject: &Subject<'_>) -> bool {
        self.enabled
            && binding.service == subject.service
            && self.runtime_bindings.contains(binding)
            && self.purposes.contains(&binding.purpose)
            && self.destinations.contains(&binding.destination)
            && self.providers.contains(&binding.provider)
            && !self.deny.iter().any(|s| match s {
                Selector::Service { id } => id == subject.service,
                other => other.matches(subject),
            })
            && self.allow.iter().any(|s| s.matches(subject))
    }

    fn allows(&self, request: &ResourceRequest, subject: &Subject<'_>) -> bool {
        self.enabled
            && self.operations.contains(&request.operation)
            && (!request.projected_read() || self.projected_read_stages.contains(&request.stage))
            && self.purposes.contains(&request.purpose)
            && self.destinations.contains(&request.destination)
            && self.providers.contains(&request.provider)
            && !self.deny.iter().any(|selector| match selector {
                Selector::Service { id } => id == subject.service,
                other => other.matches(subject),
            })
            && self.allow.iter().any(|selector| selector.matches(subject))
    }
}

pub(super) fn valid(profiles: &BTreeMap<String, Profile>) -> bool {
    if profiles.is_empty()
        || profiles.len() > 4096
        || !profiles.iter().all(|(id, profile)| {
            canonical_name(id)
                && profile.valid()
                && profile.parents.iter().all(|p| profiles.contains_key(p))
        })
    {
        return false;
    }
    let mut complete = BTreeSet::new();
    for _ in 0..=16 {
        let next: Vec<_> = profiles
            .iter()
            .filter(|(id, profile)| !complete.contains(*id) && profile.parents.is_subset(&complete))
            .map(|(id, _)| id.clone())
            .collect();
        if next.is_empty() {
            break;
        }
        complete.extend(next);
        if complete.len() == profiles.len() {
            return true;
        }
    }
    false
}

pub(super) fn allows(
    profiles: &BTreeMap<String, Profile>,
    id: &str,
    request: &ResourceRequest,
    subject: &Subject<'_>,
) -> bool {
    let mut visited = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(profile) = profiles.get(id) else {
            return false;
        };
        if !profile.allows(request, subject) {
            return false;
        }
        pending.extend(profile.parents.iter().map(String::as_str));
    }
    true
}
pub(super) fn allows_runtime(
    profiles: &BTreeMap<String, Profile>,
    id: &str,
    binding: &RuntimeBinding,
    subject: &Subject<'_>,
) -> bool {
    let mut visited = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(profile) = profiles.get(id) else {
            return false;
        };
        if !profile.allows_runtime(binding, subject) {
            return false;
        }
        pending.extend(profile.parents.iter().map(String::as_str));
    }
    true
}
