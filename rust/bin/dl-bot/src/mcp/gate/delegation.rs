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
        DelegatedRequest, ResourceDecision, AUTHORITY_VERSION, DELEGATED_SERVICE, MAX_PERMIT_MS,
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
    match tokio::time::timeout(gate.decision_timeout, resolve(&st, gate, proof)).await {
        Ok(Some(decision)) => answer(&decision),
        _ => deny(),
    }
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
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(&request).ok()?));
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
    if raw_channel["id"].as_str() != Some(proof.channel_id.as_str())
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
    if raw_message["id"].as_str() != Some(proof.message_id.as_str())
        || raw_message["channel_id"].as_str() != Some(proof.channel_id.as_str())
        || raw_message["author"]["id"].as_str() != request.delegated_user_id.as_deref()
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
    if !gate.recorder.as_ref()?.record_issued(&audit).await {
        return None;
    }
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
    Some(ResourceDecision {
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
    })
}
