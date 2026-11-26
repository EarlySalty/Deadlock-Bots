use super::access::{
    effective_permissions, fetch_member, guild_source, member_access, parse_roles, Access,
    GuildRoles, MemberLookup, ADMIN,
};
use super::{bearer_matches, discord_call_within, discord_status, json_response, McpState};
use anyhow::{Context, Result};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    AccessRequest, AccessResponse, ActionClass, AuthorizeProposal, AuthorizeRequest,
    AuthorizeResponse, MemberStatus, OutcomeRequest, OutcomeResponse, Reason, ReceiptRequest,
};
use dl_core::runtime_config::StartOptions;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

mod bits;
mod decide;
mod delegation;
pub use delegation::{
    delegated_authorize_post, delegated_delivery_post, delegated_receipt_post,
    delegated_recovery_post,
};
mod browser;
mod fence;
mod policy;
mod profiles;
pub use browser::browser_runtime_authorize_post;
mod provider;
mod record;
pub use provider::{provider_dispatch_post, provider_receipt_post};
mod runtime;
pub use runtime::{human_runtime_authorize_post, runtime_authorize_post};
mod resource;
pub use resource::{resource_authorize_post, resource_recheck_post};

const CACHE_LIMIT: usize = 4096;

pub struct GateSettings {
    pub access_file: PathBuf,
    pub owner_id: Option<u64>,
    pub pool: Option<sqlx::PgPool>,
    pub resource_fence_pool: Option<sqlx::PgPool>,
    pub ttl: Duration,
    pub lookup_timeout: Duration,
    pub decision_timeout: Duration,
    pub reload_interval: Duration,
}

impl GateSettings {
    pub fn from_options(
        access_file: PathBuf,
        owner_id: Option<u64>,
        pool: Option<sqlx::PgPool>,
        options: &StartOptions,
    ) -> Result<Option<Self>> {
        let Some(timings) = options.access_gate_timings()? else {
            tracing::warn!("access gate keys in runtime.start are incomplete, gate stays off");
            return Ok(None);
        };
        Ok(Some(Self {
            access_file,
            owner_id,
            pool,
            resource_fence_pool: None,
            ttl: Duration::from_millis(timings.cache_ttl_ms),
            lookup_timeout: Duration::from_millis(timings.lookup_timeout_ms),
            decision_timeout: Duration::from_millis(timings.decision_timeout_ms),
            reload_interval: Duration::from_millis(timings.reload_ms),
        }))
    }
}

pub fn spawn_retention_purge(pool: sqlx::PgPool, options: &StartOptions) -> Result<()> {
    let Some(retention) = options.access_gate_retention()? else {
        tracing::warn!(
            "access gate retention keys in runtime.start are missing, decision purge is off"
        );
        return Ok(());
    };
    let days =
        i32::try_from(retention.retention_days).context("access gate retention days do not fit")?;
    tokio::spawn(record::purge_loop(
        pool,
        record::Retention {
            purge_every: Duration::from_secs(retention.purge_every_secs),
            days,
        },
    ));
    Ok(())
}

type Stamped<T> = (Instant, T);

pub struct GateState {
    owner_id: Option<u64>,
    policy: Arc<policy::PolicyStore>,
    recorder: Option<record::Recorder>,
    ttl: Duration,
    lookup_timeout: Duration,
    decision_timeout: Duration,
    roles: Mutex<Option<Stamped<Arc<GuildRoles>>>>,
    members: Mutex<HashMap<u64, Stamped<Option<Arc<Access>>>>>,
    channels: Mutex<HashMap<u64, Stamped<Arc<Value>>>>,
    resource_fence: Option<Arc<fence::FencePublisher>>,
    resource_permits: Mutex<HashMap<String, resource::IssuedPermit>>,
    resource_seen: Mutex<(String, std::collections::HashSet<String>)>,
}

struct Verdict {
    reason: Reason,
    confirm_required: bool,
    shadow: bool,
    place_ok: bool,
}

impl GateState {
    pub fn start(settings: GateSettings) -> Self {
        let store = Arc::new(policy::PolicyStore::new(settings.access_file));
        store.reload();
        let resource_fence = settings.resource_fence_pool.map(|pool| {
            fence::FencePublisher::start(
                pool,
                store.clone(),
                settings.reload_interval,
                settings.decision_timeout,
            )
        });
        policy::spawn_reload(store.clone(), settings.reload_interval);
        Self {
            owner_id: settings.owner_id,
            policy: store,
            recorder: settings.pool.map(record::Recorder::start),
            ttl: settings.ttl,
            lookup_timeout: settings.lookup_timeout,
            decision_timeout: settings.decision_timeout,
            roles: Mutex::new(None),
            members: Mutex::new(HashMap::new()),
            channels: Mutex::new(HashMap::new()),
            resource_fence,
            resource_permits: Mutex::new(HashMap::new()),
            resource_seen: Mutex::new((String::new(), std::collections::HashSet::new())),
        }
    }

    fn is_owner(&self, user: u64) -> bool {
        crate::master::is_owner(user, self.owner_id)
    }

    fn fresh(&self, stamp: Instant) -> bool {
        super::fresh(stamp, self.ttl)
    }

    async fn bounded<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::time::timeout(self.lookup_timeout, work)
            .await
            .context("Discord lookup timed out")?
    }

    async fn roles(&self, st: &McpState) -> Result<Stamped<Arc<GuildRoles>>> {
        if let Some((stamp, roles)) = self.roles.lock().await.as_ref() {
            if self.fresh(*stamp) {
                return Ok((*stamp, roles.clone()));
            }
        }
        let stamp = Instant::now();
        let (guild, verified) = guild_source(st)?;
        let raw = self
            .bounded(discord_call_within(
                st,
                Some(self.lookup_timeout),
                "GET",
                &format!("/guilds/{guild}/roles"),
                &[],
                None,
                None,
            ))
            .await?;
        let roles = Arc::new(parse_roles(guild, verified, &raw)?);
        *self.roles.lock().await = Some((stamp, roles.clone()));
        Ok((stamp, roles))
    }

    async fn fresh_member(&self, st: &McpState, user: u64) -> Result<Option<Arc<Access>>> {
        let (guild, verified) = guild_source(st)?;
        let lookup = self
            .bounded(fetch_member(st, guild, user, Some(self.lookup_timeout)))
            .await?;
        let MemberLookup::Found(raw) = lookup else {
            return Ok(None);
        };
        let raw_roles = self
            .bounded(discord_call_within(
                st,
                Some(self.lookup_timeout),
                "GET",
                &format!("/guilds/{guild}/roles"),
                &[],
                None,
                None,
            ))
            .await?;
        let roles = parse_roles(guild, verified, &raw_roles)?;
        Ok(Some(Arc::new(member_access(
            &roles,
            Some(user),
            Some(&raw),
        )?)))
    }

    async fn member(&self, st: &McpState, user: u64) -> Result<Option<Arc<Access>>> {
        if let Some((stamp, member)) = self.members.lock().await.get(&user) {
            if self.fresh(*stamp) {
                return Ok(member.clone());
            }
        }
        let stamp = Instant::now();
        let (guild, _) = guild_source(st)?;
        let lookup = self
            .bounded(fetch_member(st, guild, user, Some(self.lookup_timeout)))
            .await?;
        let (roles_stamp, roles) = self.roles(st).await?;
        let member = match lookup {
            MemberLookup::Missing => None,
            MemberLookup::Found(raw) => match member_access(&roles, Some(user), Some(&raw)) {
                Ok(access) => Some(Arc::new(access)),
                Err(error) => {
                    *self.roles.lock().await = None;
                    return Err(error);
                }
            },
        };
        let mut members = self.members.lock().await;
        if members.len() >= CACHE_LIMIT {
            members.retain(|_, (stamp, _)| self.fresh(*stamp));
            if members.len() >= CACHE_LIMIT {
                members.clear();
            }
        }
        members.insert(user, (stamp.min(roles_stamp), member.clone()));
        Ok(member)
    }

    async fn channel(&self, st: &McpState, id: u64) -> Result<Arc<Value>> {
        if let Some((stamp, channel)) = self.channels.lock().await.get(&id) {
            if self.fresh(*stamp) {
                return Ok(channel.clone());
            }
        }
        let stamp = Instant::now();
        let channel = Arc::new(
            self.bounded(discord_call_within(
                st,
                Some(self.lookup_timeout),
                "GET",
                &format!("/channels/{id}"),
                &[],
                None,
                None,
            ))
            .await?,
        );
        let mut channels = self.channels.lock().await;
        if channels.len() >= CACHE_LIMIT {
            channels.clear();
        }
        channels.insert(id, (stamp, channel.clone()));
        Ok(channel)
    }
}

fn snowflake_id(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.starts_with('0') || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u64>()
        .ok()
        .filter(|id| i64::try_from(*id).is_ok())
}

fn snowflake(raw: Option<&str>) -> Result<Option<u64>, ()> {
    raw.map_or(Ok(None), |raw| snowflake_id(raw).map(Some).ok_or(()))
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= dl_access_gate::MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

fn gate_for(st: &McpState, headers: &HeaderMap) -> Option<Arc<GateState>> {
    let gate = st.gate.as_ref()?;
    bearer_matches(headers, st.gate_token.as_deref()).then(|| gate.clone())
}

fn unauthorized() -> Response {
    json_response(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}))
}

fn invalid() -> Response {
    json_response(StatusCode::BAD_REQUEST, json!({"error":"invalid_request"}))
}

fn answer<T: serde::Serialize>(body: &T) -> Response {
    match serde_json::to_value(body) {
        Ok(value) => json_response(StatusCode::OK, value),
        Err(_) => json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"internal"}),
        ),
    }
}

fn permission_names(mask: u64) -> Vec<String> {
    if mask & ADMIN != 0 {
        bits::names(bits::all_known())
    } else {
        bits::names(mask)
    }
}

pub async fn access_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = gate_for(&st, &headers) else {
        return unauthorized();
    };
    let Ok(request) = serde_json::from_str::<AccessRequest>(&body) else {
        return invalid();
    };
    let (Ok(Some(user)), Ok(channel)) = (
        snowflake(Some(&request.user_id)),
        snowflake(request.channel_id.as_deref()),
    ) else {
        return invalid();
    };
    let answer_in_time = tokio::time::timeout(
        gate.decision_timeout,
        access_answer(&st, &gate, user, channel),
    )
    .await;
    answer(&answer_in_time.unwrap_or_else(|_| {
        tracing::warn!("access gate access answer ran over the decision timeout");
        AccessResponse {
            owner: gate.is_owner(user),
            ..AccessResponse::no_rights(MemberStatus::LookupFailed)
        }
    }))
}

async fn access_answer(
    st: &McpState,
    gate: &GateState,
    user: u64,
    channel: Option<u64>,
) -> AccessResponse {
    let owner = gate.is_owner(user);
    let member = match gate.member(st, user).await {
        Ok(Some(member)) => member,
        Ok(None) => {
            return AccessResponse {
                owner,
                ..AccessResponse::no_rights(MemberStatus::NotMember)
            }
        }
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "access gate member lookup failed");
            return AccessResponse {
                owner,
                ..AccessResponse::no_rights(MemberStatus::LookupFailed)
            };
        }
    };
    let channel_permissions = match channel {
        Some(channel) => match channel_permissions(st, gate, channel, &member).await {
            Ok(names) => names,
            Err(error) => {
                tracing::warn!(error = %format!("{error:#}"), "access gate channel lookup failed");
                return AccessResponse {
                    owner,
                    ..AccessResponse::no_rights(MemberStatus::LookupFailed)
                };
            }
        },
        None => None,
    };
    AccessResponse {
        status: MemberStatus::Member,
        member: true,
        owner,
        timed_out: member.timed_out,
        permissions: permission_names(member.base),
        channel_permissions,
        role_ids: member.roles.clone(),
        top_role_position: member.top_position,
    }
}

async fn channel_permissions(
    st: &McpState,
    gate: &GateState,
    channel: u64,
    member: &Access,
) -> Result<Option<Vec<String>>> {
    let raw = match gate.channel(st, channel).await {
        Ok(raw) => raw,
        Err(error) if matches!(discord_status(&error), Some(403 | 404)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if raw["guild_id"].as_str() != Some(member.guild.as_str()) {
        return Ok(None);
    }
    let mask =
        effective_permissions(&raw, member).context("Discord channel permissions malformed")?;
    Ok(Some(permission_names(mask)))
}

struct Ids {
    user: Option<u64>,
    channel: Option<u64>,
    target_user: Option<u64>,
    target_role: Option<u64>,
}

fn validate(request: &AuthorizeRequest) -> Option<Ids> {
    if !name_ok(&request.caller)
        || !name_ok(&request.capability)
        || !lower_hex(&request.args_hash, 64)
    {
        return None;
    }
    Some(Ids {
        user: snowflake(request.user_id.as_deref()).ok()?,
        channel: snowflake(request.channel_id.as_deref()).ok()?,
        target_user: snowflake(request.target_user_id.as_deref()).ok()?,
        target_role: snowflake(request.target_role_id.as_deref()).ok()?,
    })
}

pub async fn authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = gate_for(&st, &headers) else {
        return unauthorized();
    };
    let Ok(request) = serde_json::from_str::<AuthorizeRequest>(&body) else {
        return invalid();
    };
    let Some(ids) = validate(&request) else {
        return invalid();
    };
    let epoch = gate.policy.current().map(|p| p.receipt_epoch.clone());
    let deadline = tokio::time::Instant::now() + gate.decision_timeout;
    let verdict = match tokio::time::timeout_at(deadline, decide(&st, &gate, &request, &ids)).await
    {
        Ok(verdict) => verdict,
        Err(_) => Verdict {
            reason: Reason::LookupFailed,
            confirm_required: true,
            shadow: true,
            place_ok: false,
        },
    };
    answer(&settle(&gate, request, &ids, verdict, deadline, epoch).await)
}

fn as_db(id: Option<u64>) -> Option<i64> {
    id.and_then(|id| i64::try_from(id).ok())
}

async fn settle(
    gate: &GateState,
    request: AuthorizeRequest,
    ids: &Ids,
    verdict: Verdict,
    deadline: tokio::time::Instant,
    epoch: Option<String>,
) -> AuthorizeProposal {
    let decision_id = hex::encode(rand::random::<[u8; 16]>());
    let allowed = verdict.reason == Reason::Allowed;
    let decision = record::Decision {
        decision_id: decision_id.clone(),
        request,
        user_id: as_db(ids.user),
        channel_id: as_db(ids.channel),
        target_user_id: as_db(ids.target_user),
        target_role_id: as_db(ids.target_role),
        allowed,
        reason: verdict.reason.as_str(),
        shadow: verdict.shadow,
        confirm_required: verdict.confirm_required,
        place_ok: verdict.place_ok,
    };
    let mut receipt_required = false;
    let reason = match (&gate.recorder, allowed) {
        (Some(recorder), true) => {
            if let Some(epoch) = epoch.filter(|epoch| {
                gate.policy
                    .current()
                    .is_some_and(|p| p.receipt_epoch == *epoch)
            }) {
                receipt_required = recorder.prepare(decision, epoch, deadline).await;
            }
            Reason::RecordUnavailable
        }
        (None, true) => {
            tracing::warn!("access gate allow not recorded, no database");
            Reason::RecordUnavailable
        }
        (Some(recorder), false) => {
            recorder.refusal(decision);
            verdict.reason
        }
        (None, false) => {
            tracing::warn!("access gate refusal not recorded, no database");
            verdict.reason
        }
    };
    let allowed = reason == Reason::Allowed;
    AuthorizeProposal {
        decision: AuthorizeResponse {
            decision_id,
            allowed,
            reason,
            confirm_required: verdict.confirm_required,
            shadow: verdict.shadow,
            place_ok: allowed && verdict.place_ok,
        },
        receipt_required,
    }
}

pub async fn receipt_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = gate_for(&st, &headers) else {
        return unauthorized();
    };
    let Ok(receipt) = serde_json::from_str::<ReceiptRequest>(&body) else {
        return invalid();
    };
    let Some(ids) = validate(&receipt.request) else {
        return invalid();
    };
    if !lower_hex(&receipt.decision_id, 32) {
        return invalid();
    }
    let Some(recorder) = gate.recorder.as_ref() else {
        return json_response(StatusCode::FORBIDDEN, json!({"error":"receipt_refused"}));
    };
    let result = tokio::time::timeout(gate.decision_timeout, async {
        if let Some(policy) = gate.policy.current() {
            let verdict = decide(&st, &gate, &receipt.request, &ids).await;
            if verdict.reason != Reason::Allowed {
                return recorder.pending_refusal(&receipt, verdict.reason).await;
            }
            if gate
                .policy
                .current()
                .is_some_and(|p| p.receipt_epoch == policy.receipt_epoch)
            {
                if let Some(result) = recorder
                    .acknowledge(&receipt, &policy.receipt_epoch, &verdict)
                    .await
                {
                    if gate
                        .policy
                        .current()
                        .is_some_and(|p| p.receipt_epoch == policy.receipt_epoch)
                    {
                        return Some(result);
                    }
                }
            }
        }
        let reason = if gate.policy.current().is_none() {
            Reason::AccessFileUnavailable
        } else {
            Reason::RecordUnavailable
        };
        recorder.pending_refusal(&receipt, reason).await
    })
    .await;
    match result {
        Ok(Some(result)) => answer(&result),
        _ => json_response(StatusCode::FORBIDDEN, json!({"error":"receipt_refused"})),
    }
}

async fn decide(st: &McpState, gate: &GateState, request: &AuthorizeRequest, ids: &Ids) -> Verdict {
    let confirm_default = request.class != ActionClass::Read;
    let refused = |reason, shadow| Verdict {
        reason,
        confirm_required: confirm_default,
        shadow,
        place_ok: false,
    };
    let Some(policy) = gate.policy.current() else {
        return refused(Reason::AccessFileUnavailable, true);
    };
    let Some(connector) = policy.connectors.get(&request.caller) else {
        return refused(Reason::UnknownCaller, true);
    };
    if !connector.enabled {
        return refused(Reason::ConnectorDisabled, connector.shadow);
    }
    let capability = policy.capabilities.get(&request.capability);
    if request.capability.starts_with("company.") || capability.is_none() {
        return refused(Reason::Unmapped, true);
    }
    let shadow = connector.shadow
        || capability.is_none_or(|capability| capability.shadow || !capability.public);
    let confirm_required = capability
        .and_then(|capability| capability.confirm)
        .unwrap_or(confirm_default);
    let verdict = |reason, place_ok| Verdict {
        reason,
        confirm_required,
        shadow,
        place_ok,
    };
    if capability.is_some_and(|capability| !capability.enabled) {
        return verdict(Reason::CapabilityDisabled, false);
    }
    let user = ids.user.filter(|_| request.origin.is_discord());
    let reason = match (capability.is_some_and(|c| c.public), user) {
        (true, _) => Reason::Allowed,
        (false, None) => Reason::NoIdentity,
        (false, Some(user)) => member_reason(st, gate, request, ids, capability, user).await,
    };
    if reason != Reason::Allowed {
        return verdict(reason, false);
    }
    let place_ok = place(st, gate, request, ids.channel, user).await;
    verdict(Reason::Allowed, place_ok)
}

async fn member_reason(
    st: &McpState,
    gate: &GateState,
    request: &AuthorizeRequest,
    ids: &Ids,
    capability: Option<&policy::Capability>,
    user: u64,
) -> Reason {
    let asker = match gate.fresh_member(st, user).await {
        Ok(Some(asker)) => asker,
        Ok(None) => return Reason::NotMember,
        Err(error) => {
            tracing::warn!(error = %format!("{error:#}"), "access gate member lookup failed");
            return Reason::LookupFailed;
        }
    };
    let (guild, verified) = match guild_source(st) {
        Ok(source) => source,
        Err(_) => return Reason::LookupFailed,
    };
    if profiles::Subject::verified(&request.caller, &asker, guild, verified).is_none() {
        return Reason::MissingRight;
    }
    if capability.is_some_and(|cap| cap.owner_only) {
        return if gate.is_owner(user) && !asker.timed_out {
            hierarchy(st, gate, &asker, ids).await
        } else {
            Reason::OwnerOnly
        };
    }
    match decide::grant(capability, request.class, &asker) {
        Reason::Allowed => hierarchy(st, gate, &asker, ids).await,
        refused => refused,
    }
}

async fn hierarchy(st: &McpState, gate: &GateState, asker: &Access, ids: &Ids) -> Reason {
    if ids.target_user.is_none() && ids.target_role.is_none() {
        return Reason::Allowed;
    }
    let Ok((_, roles)) = gate.roles(st).await else {
        return Reason::TargetLookupFailed;
    };
    if let Some(target) = ids.target_user {
        if gate.is_owner(target) {
            return Reason::Hierarchy;
        }
        match gate.fresh_member(st, target).await {
            Ok(Some(member)) if !decide::outranks(asker, roles.target_rank(&member.roles)) => {
                return Reason::Hierarchy
            }
            Ok(_) => {}
            Err(_) => return Reason::TargetLookupFailed,
        }
    }
    if let Some(role) = ids.target_role {
        let Some(info) = roles.roles.get(&role.to_string()) else {
            return Reason::TargetLookupFailed;
        };
        if !decide::outranks(asker, info.position.unwrap_or(i64::MAX)) {
            return Reason::Hierarchy;
        }
    }
    Reason::Allowed
}

async fn place(
    st: &McpState,
    gate: &GateState,
    request: &AuthorizeRequest,
    channel: Option<u64>,
    user: Option<u64>,
) -> bool {
    if !request.internal {
        return true;
    }
    if !request.dm {
        return false;
    }
    let (Some(channel), Some(user)) = (channel, user) else {
        return false;
    };
    let Ok(raw) = gate
        .bounded(discord_call_within(
            st,
            Some(gate.lookup_timeout),
            "GET",
            &format!("/channels/{channel}"),
            &[],
            None,
            None,
        ))
        .await
    else {
        return false;
    };
    raw["id"].as_str() == Some(channel.to_string().as_str()) && decide::dm_with(&raw, user)
}

pub async fn outcome_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = gate_for(&st, &headers) else {
        return unauthorized();
    };
    let Ok(request) = serde_json::from_str::<OutcomeRequest>(&body) else {
        return invalid();
    };
    if !lower_hex(&request.decision_id, 32)
        || !name_ok(&request.caller)
        || matches!(
            request.caller.as_str(),
            dl_access_gate::resource::INGEST_SERVICE | dl_access_gate::resource::DELEGATED_SERVICE
        )
    {
        return invalid();
    }
    let queued = match gate.recorder.as_ref() {
        Some(recorder) => tokio::time::timeout(gate.decision_timeout, recorder.outcome(request))
            .await
            .unwrap_or(false),
        None => false,
    };
    answer(&OutcomeResponse { queued })
}

#[cfg(test)]
mod tests;
