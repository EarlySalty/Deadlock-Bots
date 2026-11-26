//! Native dashboard browser session authorization, separate from Discord DM proof.
use super::{answer, profiles, record, unauthorized, GateState};
use crate::mcp::{bearer_matches, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        RuntimeBrowserProof, RuntimeDecision, RuntimeOperation, AUTHORITY_VERSION, MAX_PERMIT_MS,
    },
    ActionClass, AuthorizeRequest, Origin,
};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn deny() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        serde_json::json!({"error":"browser_authority_refused"}),
    )
}

pub async fn browser_runtime_authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = st.gate.as_ref() else {
        return unauthorized();
    };
    if body.len() > 2 * 1024 * 1024 {
        return deny();
    }
    let Ok(proof) = serde_json::from_str::<RuntimeBrowserProof>(&body) else {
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
    match tokio::time::timeout(gate.decision_timeout, decide(&st, gate, proof)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => deny(),
    }
}

async fn decide(
    st: &McpState,
    gate: &GateState,
    proof: RuntimeBrowserProof,
) -> Option<RuntimeDecision> {
    if !proof.valid() {
        return None;
    }
    let request = &proof.request;
    let service = request.binding.operation.browser_service()?;
    let codec =
        dl_webcore::session::SessionCodec::new(Some(st.browser_attest_key.as_ref()?.clone()));
    let fence = gate.resource_fence.as_ref()?;
    let (policy, digest) = fence.sync().await?;
    let (user_id, attestation, proof_hash) = fence.browser_session(&proof).await?;
    let user = u64::try_from(user_id).ok().filter(|u| *u > 0)?;
    let session_hash = hex::encode(Sha256::digest(&proof.session_token));
    let csrf_hash = hex::encode(Sha256::digest(&proof.csrf_token));
    let actor_hash = hex::encode(Sha256::digest(format!(
        "company-brain-browser-v1:{session_hash}:{user}"
    )));
    if request.session_id != format!("dashboard.{session_hash}")
        || request.human_actor_sha256.as_deref() != Some(actor_hash.as_str())
    {
        return None;
    }
    // The database row alone is not sufficient. A native OAuth callback signed
    // the exact cookie, CSRF and actor, with a fixed non-sliding lifetime.
    let signed = codec.verify(&attestation, chrono::Utc::now().timestamp())?;
    if signed.len() != 5
        || signed.get("kind")?.as_str() != Some("company-brain-browser-v1")
        || signed.get("user_id")?.as_str() != Some(user.to_string().as_str())
        || signed.get("session_sha256")?.as_str() != Some(session_hash.as_str())
        || signed.get("csrf_sha256")?.as_str() != Some(csrf_hash.as_str())
    {
        return None;
    }
    let signed_expiry = u64::try_from(signed.get("exp")?.as_i64()?)
        .ok()?
        .checked_mul(1000)?;
    let (guild, verified) = crate::mcp::access::guild_source(st).ok()?;
    let member = gate.fresh_member(st, user).await.ok()??;
    let subject = profiles::Subject::verified(service, &member, guild, verified)?;
    if member.user_id != Some(user)
        || !policy
            .strict_import
            .as_ref()?
            .approves_runtime(request, &subject)
    {
        return None;
    }
    let wire = serde_json::to_string(request).ok()?;
    let hash = hex::encode(Sha256::digest(wire.as_bytes()));
    let id = hex::encode(rand::random::<[u8; 16]>());
    let (capability, class) = match request.binding.operation {
        RuntimeOperation::Dashboard => ("company.brain.dashboard.browser", ActionClass::Read),
        RuntimeOperation::Operator => ("company.brain.operator.browser", ActionClass::Read),
        RuntimeOperation::Review => ("company.brain.review.browser", ActionClass::Write),
        _ => return None,
    };
    let audit = record::Decision {
        decision_id: id.clone(),
        request: AuthorizeRequest {
            caller: service.into(),
            origin: Origin::None,
            user_id: Some(user.to_string()),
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
        user_id: Some(user_id),
        channel_id: None,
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
    let member = gate.fresh_member(st, user).await.ok()??;
    let subject = profiles::Subject::verified(service, &member, guild, verified)?;
    let (current, current_digest) = fence.sync().await?;
    if member.user_id != Some(user)
        || !Arc::ptr_eq(&policy, &current)
        || current_digest != digest
        || !current
            .strict_import
            .as_ref()?
            .approves_runtime(request, &subject)
    {
        return None;
    }
    let now = u64::try_from(chrono::Utc::now().timestamp_millis()).ok()?;
    let expiry = now.checked_add(MAX_PERMIT_MS)?.min(signed_expiry);
    if expiry <= now {
        return None;
    }
    let decision = RuntimeDecision {
        schema_version: AUTHORITY_VERSION,
        decision_id: id,
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest,
        request: request.clone(),
        issued_at_ms: now,
        expires_at_ms: expiry,
    };
    // The SQL issuer revalidates the exact signed row hash, token, CSRF and
    // live expiry in the same transaction. Consume re-locks that row.
    fence
        .issue_browser_runtime(&decision, &wire, &proof, &proof_hash)
        .await
        .then_some(decision)
}
