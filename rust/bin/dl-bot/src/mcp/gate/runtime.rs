use super::{answer, delegation, profiles, record, snowflake_id, unauthorized, GateState};
use crate::mcp::{bearer_matches, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        RuntimeDecision, RuntimeHumanProof, RuntimeOperation, RuntimeRequest, AUTHORITY_VERSION,
        MAX_PERMIT_MS,
    },
    ActionClass, AuthorizeRequest, Origin,
};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

fn deny() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        serde_json::json!({"error":"runtime_authorization_refused"}),
    )
}

pub async fn runtime_authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if headers
        .get_all(axum::http::header::AUTHORIZATION)
        .iter()
        .count()
        != 1
    {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return unauthorized();
    };
    if body.len() > 2 * 1024 * 1024 {
        return deny();
    }
    let Ok(request) = serde_json::from_str::<RuntimeRequest>(&body) else {
        return deny();
    };
    if !bearer_matches(
        &headers,
        st.runtime_gate_tokens
            .get(&request.binding.service)
            .map(String::as_str),
    ) {
        return unauthorized();
    }
    match tokio::time::timeout(gate.decision_timeout, decide(gate, request)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => deny(),
    }
}

async fn decide(gate: &GateState, request: RuntimeRequest) -> Option<RuntimeDecision> {
    // Authentication was performed against the fixed scope, not an asserted user.
    if !request.service_ingress() {
        return None;
    }
    let service = request.binding.operation.service()?;
    let subject = profiles::Subject::service(service);
    let fence = gate.resource_fence.as_ref()?;
    let (policy, digest) = fence.sync().await?;
    let approved = |p: &super::policy::Policy| {
        p.strict_import
            .as_ref()
            .is_some_and(|r| r.approves_runtime(&request, &subject))
    };
    if !approved(&policy) {
        return None;
    }
    let wire = serde_json::to_string(&request).ok()?;
    let hash = hex::encode(Sha256::digest(wire.as_bytes()));
    let id = hex::encode(rand::random::<[u8; 16]>());
    let (capability, class) = match request.binding.operation {
        RuntimeOperation::NativeSource => ("company.brain.native_source", ActionClass::Read),
        RuntimeOperation::Snapshot => ("company.brain.snapshot", ActionClass::Write),
        RuntimeOperation::Operator => ("company.brain.operator", ActionClass::Read),
        RuntimeOperation::Review => ("company.brain.review", ActionClass::Write),
        RuntimeOperation::Publisher => ("company.brain.publisher", ActionClass::Write),
        RuntimeOperation::PublicRoute => ("company.brain.public_route", ActionClass::Read),
        RuntimeOperation::PublicPublish => ("company.brain.public_publish", ActionClass::Write),
        RuntimeOperation::Withdraw => ("company.brain.withdraw", ActionClass::Destructive),
        RuntimeOperation::Delete => ("company.brain.delete", ActionClass::Destructive),
        RuntimeOperation::Invalidate => ("company.brain.invalidate", ActionClass::Write),
        RuntimeOperation::Restore => ("company.brain.restore", ActionClass::Write),
        RuntimeOperation::Dashboard | RuntimeOperation::ProviderEgress => return None,
    };
    let audit = record::Decision {
        decision_id: id.clone(),
        request: AuthorizeRequest {
            caller: service.into(),
            origin: Origin::None,
            user_id: None,
            channel_id: None,
            dm: false,
            capability: capability.into(),
            class,
            internal: true,
            target_user_id: None,
            target_role_id: None,
            args_hash: hash,
            args_redacted: None,
        },
        user_id: None,
        channel_id: None,
        target_user_id: None,
        target_role_id: None,
        allowed: true,
        reason: "allowed",
        shadow: false,
        confirm_required: false,
        place_ok: false,
    };
    if !gate.recorder.as_ref()?.record_issued(&audit).await {
        return None;
    }
    let (current, current_digest) = fence.sync().await?;
    if !Arc::ptr_eq(&current, &policy) || current_digest != digest || !approved(&current) {
        return None;
    }
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()?;
    let decision = RuntimeDecision {
        schema_version: AUTHORITY_VERSION,
        decision_id: id,
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest,
        request,
        issued_at_ms: now,
        expires_at_ms: now.checked_add(MAX_PERMIT_MS)?,
    };
    fence
        .issue_runtime(&decision, &wire)
        .await
        .then_some(decision)
}

/// A separate human proof route; the scoped token authenticates only the caller.
pub async fn human_runtime_authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if headers
        .get_all(axum::http::header::AUTHORIZATION)
        .iter()
        .count()
        != 1
    {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return unauthorized();
    };
    if body.len() > 2 * 1024 * 1024 {
        return deny();
    }
    let Ok(proof) = serde_json::from_str::<RuntimeHumanProof>(&body) else {
        return deny();
    };
    if !bearer_matches(
        &headers,
        st.runtime_gate_tokens
            .get(&proof.request.binding.service)
            .map(String::as_str),
    ) {
        return unauthorized();
    }
    match tokio::time::timeout(gate.decision_timeout, decide_human(&st, gate, proof)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => deny(),
    }
}

async fn decide_human(
    st: &McpState,
    gate: &GateState,
    proof: RuntimeHumanProof,
) -> Option<RuntimeDecision> {
    let request = proof.request;
    if !request.human_ingress() {
        return None;
    }
    let service = request.binding.operation.human_service()?;
    let (guild, verified) = crate::mcp::access::guild_source(st).ok()?;
    let user = snowflake_id(&proof.user_id)?;
    let channel = snowflake_id(&proof.channel_id)?;
    let message = snowflake_id(&proof.message_id)?;
    if proof.guild_id != guild.to_string() {
        return None;
    }
    let actor = hex::encode(Sha256::digest(format!(
        "company-brain-human-v1:{guild}:{user}:{channel}"
    )));
    if request.human_actor_sha256.as_deref() != Some(&actor) {
        return None;
    }
    let fence = gate.resource_fence.as_ref()?;
    let (policy, digest) = fence.sync().await?;
    let wire = serde_json::to_string(&request).ok()?;
    let hash = hex::encode(Sha256::digest(wire.as_bytes()));
    let (member, stamp) =
        delegation::verify_discord_human(st, gate, user, channel, message, &hash).await?;
    let subject = profiles::Subject::verified(service, &member, guild, verified)?;
    if !policy
        .strict_import
        .as_ref()?
        .approves_runtime(&request, &subject)
    {
        return None;
    }
    let challenge = hex::encode(Sha256::digest(proof.message_id.as_bytes()));
    let proof_expiry = stamp.checked_add(30_000)?;
    if !fence
        .claim_challenge(
            &policy.epoch,
            &digest,
            &challenge,
            &hash,
            i64::try_from(proof_expiry).ok()?,
        )
        .await
    {
        return None;
    }
    let (capability, class) = match request.binding.operation {
        RuntimeOperation::Dashboard => ("company.brain.dashboard.human", ActionClass::Read),
        RuntimeOperation::Operator => ("company.brain.operator.human", ActionClass::Read),
        RuntimeOperation::Review => ("company.brain.review.human", ActionClass::Write),
        _ => return None,
    };
    let id = hex::encode(rand::random::<[u8; 16]>());
    let audit = record::Decision {
        decision_id: id.clone(),
        request: AuthorizeRequest {
            caller: service.into(),
            origin: Origin::DiscordMessage,
            user_id: Some(user.to_string()),
            channel_id: Some(channel.to_string()),
            dm: true,
            capability: capability.into(),
            class,
            internal: true,
            target_user_id: None,
            target_role_id: None,
            args_hash: hash,
            args_redacted: None,
        },
        user_id: Some(i64::try_from(user).ok()?),
        channel_id: Some(i64::try_from(channel).ok()?),
        target_user_id: None,
        target_role_id: None,
        allowed: true,
        reason: "allowed",
        shadow: false,
        confirm_required: false,
        place_ok: true,
    };
    if !gate.recorder.as_ref()?.record_issued(&audit).await {
        return None;
    }
    // The role lookup is not cached and is repeated after durable audit.
    let member = gate.fresh_member(st, user).await.ok()??;
    let subject = profiles::Subject::verified(service, &member, guild, verified)?;
    let (current, current_digest) = fence.sync().await?;
    if member.user_id != Some(user)
        || !Arc::ptr_eq(&policy, &current)
        || current_digest != digest
        || !current
            .strict_import
            .as_ref()?
            .approves_runtime(&request, &subject)
    {
        return None;
    }
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()?;
    let expiry = now.checked_add(MAX_PERMIT_MS)?.min(proof_expiry);
    if expiry <= now {
        return None;
    }
    let decision = RuntimeDecision {
        schema_version: AUTHORITY_VERSION,
        decision_id: id,
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest,
        request,
        issued_at_ms: now,
        expires_at_ms: expiry,
    };
    fence
        .issue_human_runtime(&decision, &wire, &challenge)
        .await
        .then_some(decision)
}
