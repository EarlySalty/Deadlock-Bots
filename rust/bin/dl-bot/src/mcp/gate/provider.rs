//! Provider effects are owned by the central Gate, not by a permit consumer.
use super::{answer, record, unauthorized, GateState};
use crate::mcp::{bearer_matches, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        canonical_name, lower_hex, ProviderDispatch, ProviderEffectState, ProviderReceipt,
        ProviderReceiptQuery, RuntimeDecision, AUTHORITY_VERSION, MAX_PERMIT_MS, PROVIDER_SERVICE,
    },
    ActionClass, AuthorizeRequest, Origin,
};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn denied() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        serde_json::json!({"error":"provider_egress_refused"}),
    )
}

fn authenticated(st: &McpState, headers: &HeaderMap) -> bool {
    bearer_matches(
        headers,
        st.runtime_gate_tokens
            .get(PROVIDER_SERVICE)
            .map(String::as_str),
    )
}

pub async fn provider_dispatch_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !authenticated(&st, &headers) {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return denied();
    };
    if body.len() > 65536 {
        return denied();
    }
    let Ok(dispatch) = serde_json::from_str::<ProviderDispatch>(&body) else {
        return denied();
    };
    match tokio::time::timeout(gate.decision_timeout, dispatch_once(gate, dispatch)).await {
        Ok(Some(receipt)) => answer(&receipt),
        _ => denied(),
    }
}

pub async fn provider_receipt_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !authenticated(&st, &headers) {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return denied();
    };
    let Some(fence) = gate.resource_fence.as_ref() else {
        return denied();
    };
    if body.len() > 1024 {
        return denied();
    }
    let Ok(query) = serde_json::from_str::<ProviderReceiptQuery>(&body) else {
        return denied();
    };
    if !canonical_name(&query.request_id) || !lower_hex(&query.request_sha256, 64) {
        return denied();
    }
    match tokio::time::timeout(gate.decision_timeout, fence.provider_receipt(&query)).await {
        Ok(receipt) => answer(&receipt),
        _ => denied(),
    }
}

fn now_ms() -> Option<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()
}

async fn refused(
    fence: &super::fence::FencePublisher,
    query: ProviderReceiptQuery,
) -> Option<ProviderReceipt> {
    fence
        .provider_unclaimed(&query)
        .await
        .then_some(ProviderReceipt {
            request_id: query.request_id,
            request_sha256: query.request_sha256,
            state: ProviderEffectState::Denied,
            response_sha256: None,
        })
}

async fn dispatch_once(gate: &GateState, dispatch: ProviderDispatch) -> Option<ProviderReceipt> {
    if !dispatch.valid() {
        return None;
    }
    let fence = gate.resource_fence.as_ref()?;
    let (policy, digest) = fence.sync().await?;
    let wire = serde_json::to_string(&dispatch.request).ok()?;
    let hash = hex::encode(Sha256::digest(wire.as_bytes()));
    let query = ProviderReceiptQuery {
        request_id: dispatch.request.request_id.clone(),
        request_sha256: hash.clone(),
    };
    let Some(endpoint) = policy.strict_import.as_ref()?.provider_endpoint(&dispatch) else {
        return refused(fence, query).await;
    };
    let endpoint_hash = hex::encode(Sha256::digest(endpoint.as_str()));
    let payload = dispatch.payload().ok()?;
    // Construct the single permitted transport before claiming. No proxies,
    // redirects, automatic retries, request-supplied URL or fallback.
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let http = client
        .post(endpoint.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .build()
        .ok()?;
    let id = hex::encode(rand::random::<[u8; 16]>());
    let audit = record::Decision {
        decision_id: id.clone(),
        request: AuthorizeRequest {
            caller: PROVIDER_SERVICE.into(),
            origin: Origin::None,
            user_id: None,
            channel_id: None,
            dm: false,
            capability: "company.brain.provider_egress".into(),
            class: ActionClass::Write,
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
    let now = now_ms()?;
    let decision = RuntimeDecision {
        schema_version: AUTHORITY_VERSION,
        decision_id: id,
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest.clone(),
        request: dispatch.request.clone(),
        issued_at_ms: now,
        expires_at_ms: now.checked_add(MAX_PERMIT_MS)?,
    };
    if !fence.claim_provider(&decision, &wire, &endpoint_hash).await {
        // A conflicting or ambiguously committed claim never starts a new effect.
        return Some(fence.provider_receipt(&query).await);
    }
    // Re-read the authoritative policy after the durable claim, immediately
    // before acquiring the shared epoch/resource fence for the actual send.
    let (current, current_digest) = fence.sync().await?;
    if !Arc::ptr_eq(&policy, &current)
        || digest != current_digest
        || current
            .strict_import
            .as_ref()?
            .provider_endpoint(&dispatch)?
            != endpoint
    {
        return Some(fence.provider_receipt(&query).await);
    }
    let payload_hash = dispatch.request.payload_sha256.clone();
    let _ = fence
        .provider_effect(&decision, &wire, &endpoint_hash, &query, async move {
            send_exact(client, http, &payload_hash).await
        })
        .await;
    Some(fence.provider_receipt(&query).await)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiverAck {
    payload_sha256: String,
    receipt_id: String,
}

async fn send_exact(
    client: reqwest::Client,
    request: reqwest::Request,
    payload_hash: &str,
) -> Option<String> {
    let mut response = client.execute(request).await.ok()?;
    if response.status() != reqwest::StatusCode::OK {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len().checked_add(chunk.len())? > 4096 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let ack: ReceiverAck = serde_json::from_slice(&bytes).ok()?;
    if ack.payload_sha256 != payload_hash || !lower_hex(&ack.receipt_id, 32) {
        return None;
    }
    Some(hex::encode(Sha256::digest(&bytes)))
}
