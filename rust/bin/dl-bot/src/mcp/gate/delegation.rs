use super::{answer, decide, profiles, record, snowflake_id, unauthorized, GateState};
use crate::mcp::access::guild_source;
use crate::mcp::{bearer_matches, discord_call_within, json_response, McpState};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use dl_access_gate::{
    resource::{
        lower_hex, DelegatedRequest, DeliveryReceipt, DeliveryReceiptRequest, DeliveryRecovery,
        Operation, ResourceDecision, Stage, AUTHORITY_VERSION, DELEGATED_SERVICE, MAX_PERMIT_MS,
        SYNTHETIC_DELIVERY_CONTENT,
    },
    ActionClass, AuthorizeRequest, Origin,
};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

fn now_ms() -> Option<u64> {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()
}

fn deny() -> Response {
    json_response(
        StatusCode::FORBIDDEN,
        serde_json::json!({"error":"delegated_authorization_refused"}),
    )
}

pub async fn delegated_authorize_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !bearer_matches(&headers, st.delegated_gate_token.as_deref()) {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return unauthorized();
    };
    if body.len() > 2 * 1024 * 1024 {
        return deny();
    }
    let Ok(proof) = serde_json::from_str::<DelegatedRequest>(&body) else {
        return deny();
    };
    if proof.request.projected_read() && proof.request.stage == Stage::Deliver {
        return deny();
    }
    match tokio::time::timeout(gate.decision_timeout, resolve(&st, gate, proof)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => deny(),
    }
}

pub async fn delegated_delivery_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !bearer_matches(&headers, st.delegated_gate_token.as_deref()) {
        return unauthorized();
    }
    let Some(gate) = st.gate.as_ref() else {
        return unauthorized();
    };
    let Ok(proof) = serde_json::from_str::<DelegatedRequest>(&body) else {
        return deny();
    };
    match tokio::time::timeout(gate.decision_timeout, deliver(&st, gate, proof)).await {
        Ok(Some(receipt)) => answer(&receipt),
        _ => deny(),
    }
}

pub async fn delegated_receipt_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !bearer_matches(&headers, st.delegated_gate_token.as_deref()) {
        return unauthorized();
    }
    let Some(fence) = st.gate.as_ref().and_then(|g| g.resource_fence.as_ref()) else {
        return deny();
    };
    let Ok(receipt) = serde_json::from_str::<DeliveryReceiptRequest>(&body) else {
        return deny();
    };
    if !lower_hex(&receipt.decision_id, 32) || !lower_hex(&receipt.request_hash, 64) {
        return deny();
    }
    let state = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fence.delivery_receipt(&receipt.decision_id, &receipt.request_hash),
    )
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| "unknown".into());
    answer(&DeliveryReceipt {
        decision_id: receipt.decision_id,
        request_hash: receipt.request_hash,
        state,
    })
}

pub async fn delegated_recovery_post(
    State(st): State<Arc<McpState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if !bearer_matches(&headers, st.delegated_gate_token.as_deref()) {
        return unauthorized();
    }
    let Some(fence) = st.gate.as_ref().and_then(|g| g.resource_fence.as_ref()) else {
        return deny();
    };
    let Ok(proof) = serde_json::from_str::<DelegatedRequest>(&body) else {
        return deny();
    };
    if !proof.request.valid_delegated()
        || !proof.request.projected_read()
        || proof.request.stage != Stage::Deliver
        || snowflake_id(&proof.message_id).is_none()
        || snowflake_id(&proof.channel_id).is_none()
        || proof.request.session_id != format!("discord.{}", proof.channel_id)
    {
        return deny();
    }
    let Ok(wire) = serde_json::to_vec(&proof.request) else {
        return deny();
    };
    let hash = hex::encode(Sha256::digest(wire));
    let key = hex::encode(Sha256::digest(proof.message_id.as_bytes()));
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        fence.lookup_delivery(&key, &hash),
    )
    .await
    .ok()
    .flatten();
    let (decision_id, state) =
        result.map_or((None, "unknown".into()), |(id, state)| (Some(id), state));
    answer(&DeliveryRecovery {
        decision_id,
        request_hash: hash,
        state,
    })
}

async fn deliver(
    st: &McpState,
    gate: &GateState,
    proof: DelegatedRequest,
) -> Option<DeliveryReceipt> {
    let expected = hex::encode(Sha256::digest(SYNTHETIC_DELIVERY_CONTENT.as_bytes()));
    let r = &proof.request;
    if r.stage != Stage::Deliver
        || r.operation != Operation::Read
        || r.resources.len() != 1
        || (!r.projected_read()
            && (r.resources[0].resource_id != "fixture.a"
                || r.resources[0].revision_sha256 != expected))
    {
        return None;
    }
    let channel = snowflake_id(&proof.channel_id)?;
    let key = hex::encode(Sha256::digest(proof.message_id.as_bytes()));
    let decision = resolve(st, gate, proof).await?;
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&decision.request).ok()?));
    let fence = gate.resource_fence.as_ref()?;
    let decision_ref = &decision;
    let hash_ref = &hash;
    let state = fence
        .deliver_once(&decision, &key, &hash, move |body| async move {
            let decision = decision_ref;
            let hash = hash_ref;
            let content = body.as_deref().unwrap_or(SYNTHETIC_DELIVERY_CONTENT);
            if content.is_empty() || content.encode_utf16().count() > 2000 {
                return None;
            }
            let (guild, verified) = guild_source(st).ok()?;
            let user = snowflake_id(decision.request.delegated_user_id.as_deref()?)?;
            let member = gate.fresh_member(st, user).await.ok()??;
            let subject = profiles::Subject::verified(DELEGATED_SERVICE, &member, guild, verified)?;
            let policy = gate.policy.current()?;
            if policy.epoch != decision.policy_epoch
                || !policy
                    .strict_import
                    .as_ref()?
                    .approves_delegated(&decision.request, &subject)
            {
                return None;
            }
            let raw = gate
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
                .ok()?;
            if raw["id"].as_str() != Some(channel.to_string().as_str())
                || !decide::dm_with(&raw, user)
            {
                return None;
            }
            let remaining = decision.expires_at_ms.checked_sub(now_ms()?)?;
            if remaining == 0 {
                return None;
            }
            let http = st.http.as_ref()?;
            let url = format!("{}/channels/{channel}/messages", st.discord_api);
            let response = http
                .client
                .post(url)
                .timeout(std::time::Duration::from_millis(remaining))
                .header("Authorization", format!("Bot {}", st.bot_token))
                .json(
                    &serde_json::json!({"content":content,"nonce":&hash[..24],"enforce_nonce":true,
                "allowed_mentions":{"parse":[]}}),
                )
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let value: serde_json::Value = response.json().await.ok()?;
            if value["channel_id"].as_str() != Some(channel.to_string().as_str()) {
                return None;
            }
            let id = value["id"].as_str()?;
            snowflake_id(id)?;
            Some(hex::encode(Sha256::digest(id.as_bytes())))
        })
        .await
        .unwrap_or_else(|| "unknown".into());
    Some(DeliveryReceipt {
        decision_id: decision.decision_id,
        request_hash: hash,
        state,
    })
}

async fn resolve(
    st: &McpState,
    gate: &GateState,
    proof: DelegatedRequest,
) -> Option<ResourceDecision> {
    let request = proof.request;
    if !request.valid_delegated() {
        return None;
    }
    let (guild, verified) = guild_source(st).ok()?;
    let user = snowflake_id(request.delegated_user_id.as_deref()?)?;
    let channel = snowflake_id(&proof.channel_id)?;
    let message = snowflake_id(&proof.message_id)?;
    if request.guild_id.as_deref() != Some(guild.to_string().as_str())
        || request.session_id != format!("discord.{channel}")
    {
        return None;
    }
    let fence = gate.resource_fence.as_ref()?;
    let (policy, digest) = fence.sync().await?;
    if !fence.legacy_current(&request).await {
        return None;
    }
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&request).ok()?));
    let (member, stamp) = verify_discord_human(st, gate, user, channel, message, &hash).await?;
    let subject = profiles::Subject::verified(DELEGATED_SERVICE, &member, guild, verified)?;
    if !policy
        .strict_import
        .as_ref()?
        .approves_delegated(&request, &subject)
    {
        return None;
    }
    let decision_id = hex::encode(rand::random::<[u8; 16]>());
    let audit = record::Decision {
        decision_id: decision_id.clone(),
        request: AuthorizeRequest {
            caller: DELEGATED_SERVICE.into(),
            origin: Origin::DiscordMessage,
            user_id: Some(user.to_string()),
            channel_id: Some(channel.to_string()),
            dm: true,
            capability: "company.brain.delegated".into(),
            class: ActionClass::Read,
            internal: true,
            target_user_id: None,
            target_role_id: None,
            args_hash: hash.clone(),
            args_redacted: None,
        },
        user_id: Some(i64::try_from(user).ok()?),
        channel_id: Some(i64::try_from(channel).ok()?),
        target_user_id: None,
        target_role_id: None,
        allowed: true,
        reason: "allowed",
        shadow: true,
        confirm_required: false,
        place_ok: true,
    };
    let key = hex::encode(Sha256::digest(proof.message_id.as_bytes()));
    let expiry = stamp.checked_add(30_000)?;
    if !fence
        .claim_challenge(
            &policy.epoch,
            &digest,
            &key,
            &hash,
            i64::try_from(expiry).ok()?,
        )
        .await
    {
        return None;
    }
    let issued_at_ms = now_ms()?;
    let expires_at_ms = issued_at_ms.checked_add(MAX_PERMIT_MS)?.min(expiry);
    if expires_at_ms <= issued_at_ms {
        return None;
    }
    let decision = ResourceDecision {
        schema_version: AUTHORITY_VERSION,
        allowed: true,
        reason: "allowed".into(),
        service: DELEGATED_SERVICE.into(),
        decision_id,
        policy_epoch: policy.epoch.clone(),
        policy_digest: digest,
        request,
        issued_at_ms,
        expires_at_ms,
    };
    if !gate.recorder.as_ref()?.record_issued(&audit).await {
        return None;
    }
    if !fence.legacy_current(&decision.request).await {
        return None;
    }
    if decision.request.projected_read() && !fence.claim_projected_read(&decision, &key).await {
        return None;
    }
    Some(decision)
}

/// Resolve the challenge from the authenticated Discord API, never the caller's body.
/// A fresh member lookup is mandatory, not the positive role cache.
pub(super) async fn verify_discord_human(
    st: &McpState,
    gate: &GateState,
    user: u64,
    channel: u64,
    message: u64,
    hash: &str,
) -> Option<(Arc<crate::mcp::access::Access>, u64)> {
    let raw_channel = gate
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
        .ok()?;
    if raw_channel["id"].as_str() != Some(channel.to_string().as_str())
        || !decide::dm_with(&raw_channel, user)
    {
        return None;
    }
    let raw_message = gate
        .bounded(discord_call_within(
            st,
            Some(gate.lookup_timeout),
            "GET",
            &format!("/channels/{channel}/messages/{message}"),
            &[],
            None,
            None,
        ))
        .await
        .ok()?;
    if raw_message["id"].as_str() != Some(message.to_string().as_str())
        || raw_message["channel_id"].as_str() != Some(channel.to_string().as_str())
        || raw_message["author"]["id"].as_str() != Some(user.to_string().as_str())
        || raw_message["author"]
            .get("bot")
            .is_some_and(|v| v.as_bool() != Some(false))
        || raw_message["author"]
            .get("system")
            .is_some_and(|v| v.as_bool() != Some(false))
        || !raw_message["webhook_id"].is_null()
        || !raw_message["edited_timestamp"].is_null()
        || raw_message["type"].as_u64() != Some(0)
        || raw_message["content"].as_str() != Some(format!("!brain-authorize {hash}").as_str())
    {
        return None;
    }
    let timestamp =
        chrono::DateTime::parse_from_rfc3339(raw_message["timestamp"].as_str()?).ok()?;
    let stamp = u64::try_from(timestamp.timestamp_millis()).ok()?;
    let now = now_ms()?;
    let snowflake_stamp = (message >> 22).checked_add(1420070400000)?;
    if stamp.abs_diff(snowflake_stamp) > 1000 || stamp > now || now - stamp >= 30_000 {
        return None;
    }
    let member = gate.fresh_member(st, user).await.ok()??;
    if member.user_id != Some(user) {
        return None;
    }
    Some((member, stamp))
}
