use super::{answer, policy, record, unauthorized, GateState};
use crate::mcp::{bearer_matches, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        RecheckRequest, ResourceDecision, ResourceRequest, Stage, AUTHORITY_VERSION,
        INGEST_SERVICE, MAX_PERMIT_MS,
    },
    ActionClass, AuthorizeRequest, Origin,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_OUTSTANDING: usize = 16;
const MAX_SEEN: usize = 4096;

pub(super) struct IssuedPermit {
    decision: ResourceDecision,
    deadline: Instant,
}

fn refused() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        json!({"error":"resource_authorization_refused"}),
    )
}

fn authenticated(st: &McpState, headers: &HeaderMap) -> Option<Arc<GateState>> {
    if headers
        .get_all(axum::http::header::AUTHORIZATION)
        .iter()
        .count()
        != 1
    {
        return None;
    }
    bearer_matches(headers, st.resource_gate_token.as_deref())
        .then(|| st.gate.clone())
        .flatten()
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

async fn fresh_snapshot(gate: &GateState) -> Option<(Arc<policy::Policy>, String)> {
    gate.resource_fence.as_ref()?.sync().await
}

fn is_approved(policy: &policy::Policy, request: &ResourceRequest) -> bool {
    policy
        .strict_import
        .as_ref()
        .is_some_and(|p| p.approves(request))
}

pub async fn resource_authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = authenticated(&st, &headers) else {
        return unauthorized();
    };
    if body.len() > MAX_BODY {
        return refused();
    }
    let Ok(request) = serde_json::from_str::<ResourceRequest>(&body) else {
        return refused();
    };
    if request.stage != Stage::PreIngest {
        return refused();
    }
    decide_with_deadline(&gate, request, None).await
}

pub async fn resource_recheck_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let Some(gate) = authenticated(&st, &headers) else {
        return unauthorized();
    };
    if body.len() > MAX_BODY {
        return refused();
    }
    let Ok(recheck) = serde_json::from_str::<RecheckRequest>(&body) else {
        return refused();
    };
    if !matches!(recheck.request.stage, Stage::PreStore | Stage::PreActivate) {
        return refused();
    }
    let request = recheck.request.clone();
    decide_with_deadline(&gate, request, Some(recheck)).await
}

async fn decide_with_deadline(
    gate: &GateState,
    request: ResourceRequest,
    recheck: Option<RecheckRequest>,
) -> Response {
    match tokio::time::timeout(gate.decision_timeout, decide(gate, request, recheck)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => refused(),
    }
}

fn register_request(
    seen: &mut (String, std::collections::HashSet<String>),
    epoch: &str,
    id: &str,
) -> bool {
    if seen.0 != epoch {
        *seen = (epoch.into(), std::collections::HashSet::new());
    }
    seen.1.len() < MAX_SEEN && seen.1.insert(id.into())
}

#[cfg(test)]
mod capacity_tests {
    use super::*;
    #[test]
    fn replay_capacity_refuses_new_ids_and_old_ids_without_eviction() {
        let mut seen = (String::new(), std::collections::HashSet::new());
        for i in 0..MAX_SEEN {
            assert!(register_request(&mut seen, "epoch-a", &format!("req-{i}")));
        }
        assert_eq!(seen.1.len(), MAX_SEEN);
        assert!(!register_request(&mut seen, "epoch-a", "overflow"));
        assert!(!register_request(&mut seen, "epoch-a", "req-0"));
        assert_eq!(seen.1.len(), MAX_SEEN);
        assert!(register_request(&mut seen, "epoch-b", "overflow"));
        assert_eq!(seen.1.len(), 1);
    }
}

async fn decide(
    gate: &GateState,
    request: ResourceRequest,
    recheck: Option<RecheckRequest>,
) -> Option<ResourceDecision> {
    if !request.valid_import() {
        return None;
    }
    let (policy, digest) = fresh_snapshot(gate).await?;
    if !is_approved(&policy, &request) {
        return None;
    }
    let recorder = gate.recorder.as_ref()?;
    if let Some(old) = recheck {
        if old.policy_epoch != policy.epoch || old.policy_digest != digest {
            return None;
        }
        let mut permits = gate.resource_permits.lock().await;
        let previous = permits.remove(&old.previous_decision_id)?;
        if previous.deadline <= Instant::now()
            || previous.decision.policy_epoch != policy.epoch
            || previous.decision.policy_digest != digest
            || !request.follows(&previous.decision.request)
            || !previous
                .decision
                .matches_at(&previous.decision.request, now_ms()?)
        {
            return None;
        }
    } else {
        if request.stage != Stage::PreIngest {
            return None;
        }
        let mut seen = gate.resource_seen.lock().await;
        if !gate
            .policy
            .current()
            .is_some_and(|latest| Arc::ptr_eq(&policy, &latest))
        {
            return None;
        }
        if !register_request(&mut seen, &policy.epoch, &request.request_id) {
            return None;
        }
    }

    let decision_id = hex::encode(rand::random::<[u8; 16]>());
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&request).ok()?));
    let audit = record::Decision {
        decision_id: decision_id.clone(),
        request: AuthorizeRequest {
            caller: INGEST_SERVICE.into(),
            origin: Origin::None,
            user_id: None,
            channel_id: None,
            dm: false,
            capability: "company.brain.import".into(),
            class: ActionClass::Write,
            internal: true,
            target_user_id: None,
            target_role_id: None,
            args_hash: hash.clone(),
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
    if !recorder.record_issued(&audit).await {
        return None;
    }
    let (current, current_digest) = fresh_snapshot(gate).await?;
    if !Arc::ptr_eq(&policy, &current)
        || current_digest != digest
        || !is_approved(&current, &request)
    {
        return None;
    }

    let now = now_ms()?;
    let decision = ResourceDecision {
        schema_version: AUTHORITY_VERSION,
        allowed: true,
        reason: "allowed".into(),
        service: INGEST_SERVICE.into(),
        decision_id: decision_id.clone(),
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest,
        request,
        issued_at_ms: now,
        expires_at_ms: now.checked_add(MAX_PERMIT_MS)?,
    };
    if !gate.resource_fence.as_ref()?.issue(&decision, &hash).await {
        return None;
    }
    let mut permits = gate.resource_permits.lock().await;
    let stamp = Instant::now();
    permits
        .retain(|_, entry| entry.deadline > stamp && entry.decision.policy_epoch == policy.epoch);
    if permits.len() >= MAX_OUTSTANDING || permits.contains_key(&decision_id) {
        return None;
    }
    if !gate
        .policy
        .current()
        .is_some_and(|latest| Arc::ptr_eq(&policy, &latest))
    {
        return None;
    }
    if decision.request.stage != Stage::PreActivate {
        permits.insert(
            decision_id,
            IssuedPermit {
                decision: decision.clone(),
                deadline: stamp + Duration::from_millis(MAX_PERMIT_MS),
            },
        );
    }
    Some(decision)
}
