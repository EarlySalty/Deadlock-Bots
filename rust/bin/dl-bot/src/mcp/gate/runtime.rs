use super::{answer, profiles, record, unauthorized, GateState};
use crate::mcp::{bearer_matches, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        RuntimeDecision, RuntimeOperation, RuntimeRequest, AUTHORITY_VERSION, MAX_PERMIT_MS,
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
