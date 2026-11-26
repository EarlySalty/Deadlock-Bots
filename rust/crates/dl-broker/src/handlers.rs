//! Die Broker-Routen — Reihenfolge der Checks und alle Fehlertexte
//! exakt wie master_broker.py.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::{json, Map, Value};

use crate::payload::{self};
use crate::port::{ChannelReply, DmPurpose, MemberPresence, PortError, RichMessage};
use crate::{
    authorize, error_body, payload_hash, request_id, require_loopback, respond, run_idempotent,
    success_body, SharedBroker, IDEMPOTENCY_HEADER,
};

type Peer = ConnectInfo<SocketAddr>;

fn bad_request(rid: &str, message: &str) -> Response {
    respond(400, error_body(rid, None, "bad_request", message))
}

fn insert_dm_purpose(op: &mut Map<String, Value>, purpose: DmPurpose) {
    if purpose != DmPurpose::Proactive {
        op.insert("dm_purpose".into(), json!(purpose.as_str()));
    }
}

fn dm_opted_out_response(rid: &str, idem: &str, user_id: u64) -> (u16, Value) {
    tracing::info!(user_id, "Broker-DM unterdrueckt: globaler Opt-out");
    (
        403,
        error_body(
            rid,
            Some(idem),
            "dm_opted_out",
            &format!("user {user_id} opted out of bot DMs"),
        ),
    )
}

/// Body als JSON-Objekt; alles andere → "invalid JSON payload".
fn json_object(body: &[u8]) -> Result<Map<String, Value>, ()> {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or(())
}

fn allowlist_check(
    rid: &str,
    idem: Option<&str>,
    scope: &str,
    value: u64,
    allowlist: &crate::Allowlist,
) -> Result<(), Response> {
    if allowlist.permits(value) {
        Ok(())
    } else {
        Err(respond(
            403,
            error_body(
                rid,
                idem,
                "forbidden",
                &format!("{scope}_id {value} is not permitted"),
            ),
        ))
    }
}

// ── GET /health ────────────────────────────────────────────────────────────

pub async fn health(State(state): State<SharedBroker>, peer: Peer, headers: HeaderMap) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    let result = json!({
        "status": "ok",
        "bot_ready": state.port.is_ready().await,
        "runtime_role": "master",
        "config_fingerprint": dl_core::config::process_bot_config().ok().map(|config| config.fingerprint()),
        "process_id": std::process::id(),
    });
    respond(200, success_body(&rid, None, result))
}

// ── Diagnose (loopback-only, ohne Token) ───────────────────────────────────

pub async fn list_roles(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    match state.port.list_roles(guild_id).await {
        Ok(info) => respond(
            200,
            json!({
                "ok": true,
                "guild_id": info.guild_id.to_string(),
                "chunked": info.chunked,
                "roles": info.roles.iter().map(|r| json!({
                    "id": r.id.to_string(),
                    "name": r.name,
                    "position": r.position,
                    "member_count": r.member_count,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(_) => respond(404, error_body(&rid, None, "not_found", "guild not found")),
    }
}

pub async fn role_members(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    let role_id = params
        .get("role_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let live = params.get("live").is_some_and(|value| value == "true");
    let result = if live {
        let Some(guild_id) = guild_id.filter(|_| role_id > 0) else {
            return bad_request(&rid, "live role lookup requires guild_id and role_id");
        };
        state.port.live_role_members(guild_id, role_id).await
    } else {
        state.port.role_members(guild_id, role_id).await
    };
    match result {
        Ok(info) => respond(
            200,
            json!({
                "ok": true,
                "complete": live,
                "guild_id": guild_id.map(|id| id.to_string()),
                "role_id": info.role_id.to_string(),
                "name": info.name,
                "members": info.members.iter().map(|m| json!({
                    "id": m.user_id.to_string(),
                    "display_name": m.display_name,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(error) if live => {
            tracing::warn!(%error, ?guild_id, role_id, "Live-Rollenabruf unvollständig");
            respond(
                503,
                error_body(&rid, None, "unavailable", "live role members unavailable"),
            )
        }
        Err(PortError::GuildNotFound) => {
            respond(404, error_body(&rid, None, "not_found", "guild not found"))
        }
        Err(_) => respond(
            404,
            error_body(
                &rid,
                None,
                "not_found",
                &format!("role {role_id} not found"),
            ),
        ),
    }
}

pub async fn channel_info(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    let channel_id = params
        .get("channel_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    match state.channel_info.channel_info(guild_id, channel_id).await {
        Ok(info) => respond(
            200,
            json!({
                "ok": true,
                "channel_id": info.channel_id.to_string(),
                "name": info.name,
                "parent_id": info.parent_id.map(|value| value.to_string()),
                "last_message_id": info.last_message_id.map(|value| value.to_string()),
            }),
        ),
        Err(PortError::GuildNotFound) => {
            respond(404, error_body(&rid, None, "not_found", "guild not found"))
        }
        Err(PortError::ChannelNotFound) => respond(
            404,
            error_body(
                &rid,
                None,
                "not_found",
                &format!("channel {channel_id} not found"),
            ),
        ),
        Err(err) => {
            tracing::error!(%err, channel_id, "channel_info fehlgeschlagen");
            respond(
                502,
                error_body(&rid, None, "discord_error", "failed to read channel info"),
            )
        }
    }
}

pub async fn message_reactions(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    let params: Map<String, Value> = params
        .into_iter()
        .map(|(key, value)| (key, Value::String(value)))
        .collect();
    let channel_id = match payload::positive_int(&params, "channel_id") {
        Ok(value) => value,
        Err(message) => return bad_request(&rid, &message),
    };
    let message_id = match payload::positive_int(&params, "message_id") {
        Ok(value) => value,
        Err(message) => return bad_request(&rid, &message),
    };
    match state
        .port
        .fetch_message_reactions(channel_id, message_id)
        .await
    {
        Ok(reactions) => respond(200, json!({ "found": true, "reactions": reactions })),
        Err(PortError::MessageNotFound) => respond(200, json!({ "found": false, "reactions": [] })),
        Err(err) => {
            tracing::error!(%err, channel_id, message_id, "message_reactions fehlgeschlagen");
            respond(502, json!({ "error": "Discord request failed" }))
        }
    }
}

/// Zugriffsstatus eines Mitglieds (Admin + Rollen) für den Dashboard-Login.
/// Loopback-only, ohne Token — wie die übrigen Diagnose-Routen.
pub async fn member_access(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    let user_id = params
        .get("user_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if user_id == 0 {
        return bad_request(&rid, "user_id must be a positive integer");
    }
    match state.port.member_access(guild_id, user_id).await {
        Ok(access) => respond(
            200,
            json!({
                "ok": true,
                "found": access.found,
                "user_id": access.user_id.to_string(),
                "display_name": access.display_name,
                "is_administrator": access.is_administrator,
                "role_ids": access.role_ids.iter().map(u64::to_string).collect::<Vec<_>>(),
            }),
        ),
        Err(err) => {
            tracing::error!(%err, ?guild_id, user_id, "member_access failed");
            respond(
                503,
                error_body(&rid, None, "unavailable", "member access unavailable"),
            )
        }
    }
}

/// Live-Mitgliedschaftsprüfung (`?guild_id=&user_id=`) für den Steam-Bot
/// Leave-Reconcile. Loopback-only, ohne Token — wie die übrigen Diagnose-Routen.
/// Antwortet tri-state: `present` | `absent` | `unknown`.
pub async fn member_present(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let user_id = params
        .get("user_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    if guild_id == 0 {
        return bad_request(&rid, "guild_id must be a positive integer");
    }
    if user_id == 0 {
        return bad_request(&rid, "user_id must be a positive integer");
    }
    // Tri-state nie als Fehler: selbst ein interner Port-Fehler wird zu
    // "unknown", damit der Reconcile niemals fälschlich Cleanup auslöst.
    let status = match state.port.member_present(guild_id, user_id).await {
        Ok(MemberPresence::Present) => "present",
        Ok(MemberPresence::Absent) => "absent",
        Ok(MemberPresence::Unknown) | Err(_) => "unknown",
    };
    respond(
        200,
        json!({
            "ok": true,
            "status": status,
            "guild_id": guild_id.to_string(),
            "user_id": user_id.to_string(),
        }),
    )
}

/// Anzeigenamen zu mehreren User-IDs (`?user_ids=1,2,3`). Loopback-only,
/// ohne Token — für die Dashboard-Analytics-Namensauflösung.
pub async fn resolve_names(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let user_ids: Vec<u64> = params
        .get("user_ids")
        .map(|raw| {
            raw.split(',')
                .filter_map(|s| s.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
                .collect()
        })
        .unwrap_or_default();
    match state.port.resolve_names(&user_ids).await {
        Ok(members) => {
            let names: serde_json::Map<String, serde_json::Value> = members
                .into_iter()
                .map(|m| (m.user_id.to_string(), json!(m.display_name)))
                .collect();
            respond(200, json!({ "ok": true, "names": names }))
        }
        Err(_) => respond(200, json!({ "ok": true, "names": {} })),
    }
}

/// Alle nicht-Bot-Mitglieder der Default-Gilde (`GET .../discord/members`).
/// Loopback-only, ohne Token (wie `_handle_list_members`). Antwort
/// `{ok, members:[{id,name,global_name,nick}]}`; wird vom Twitch-Bot-Relay
/// (`list_members`) konsumiert.
pub async fn members(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    match state.port.list_members().await {
        Ok(list) => {
            let members: Vec<serde_json::Value> = list
                .into_iter()
                .map(|m| {
                    json!({
                        "id": m.user_id.to_string(),
                        "name": m.name,
                        "global_name": m.global_name,
                        "nick": m.nick,
                    })
                })
                .collect();
            respond(200, json!({ "ok": true, "members": members }))
        }
        Err(_) => respond(404, error_body(&rid, None, "not_found", "guild not found")),
    }
}

/// Twitch-Verknuepfungen der Mitglieder (`GET .../discord/twitch-links`).
/// Loopback-only, ohne Token (Muster `members`). Antwort
/// `{ok, links:[{discord_id, twitch_user_id, twitch_login, verified,
/// updated_at}]}`; Quelle ist `core.discord_platform_connections`
/// (Plattform `twitch`). Der Twitch-Bot nutzt sie als hartes Signal.
pub async fn twitch_links(
    State(source): State<Arc<dyn crate::TwitchLinkSource>>,
    peer: Peer,
    headers: HeaderMap,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    match source.twitch_links().await {
        Ok(list) => {
            let links: Vec<serde_json::Value> = list
                .into_iter()
                .map(|link| {
                    json!({
                        "discord_id": link.discord_id.to_string(),
                        "twitch_user_id": link.twitch_user_id,
                        "twitch_login": link.twitch_login,
                        "verified": link.verified,
                        "updated_at": link
                            .updated_at
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    })
                })
                .collect();
            respond(200, json!({ "ok": true, "links": links }))
        }
        Err(err) => {
            tracing::error!(%err, "twitch_links fehlgeschlagen");
            respond(
                503,
                error_body(&rid, None, "unavailable", "twitch links unavailable"),
            )
        }
    }
}

/// Einen einzelnen Discord-User auflösen (`POST .../discord/resolve-user`).
/// Token-authentifiziert (Body `{user_id}`); antwortet immer 200 mit
/// `{ok, result:{found,...}}` (nicht gefunden → `found:false`), wie
/// `_handle_resolve_user`. Wird vom Twitch-Bot-Relay konsumiert.
pub async fn resolve_user(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    let Ok(payload) = json_object(&body) else {
        return bad_request(&rid, "invalid JSON payload");
    };
    let user_id = match payload::positive_int(&payload, "user_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    match state.port.resolve_user(user_id).await {
        Ok(Some(u)) => respond(
            200,
            json!({
                "ok": true,
                "result": {
                    "found": true,
                    "user_id": u.user_id.to_string(),
                    "name": u.name,
                    "global_name": u.global_name,
                    "display_name": u.display_name,
                }
            }),
        ),
        Ok(None) | Err(_) => respond(200, json!({ "ok": true, "result": { "found": false } })),
    }
}

/// Live-Kennzahlen einer Gilde (`?guild_id=` optional). Loopback-only, ohne
/// Token — für die öffentliche Server-Statistik des Dashboards.
pub async fn guild_stats(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = require_loopback(&peer, &rid) {
        return resp;
    }
    let guild_id = params
        .get("guild_id")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    match state.port.guild_stats(guild_id).await {
        Ok(s) => respond(
            200,
            json!({
                "ok": true,
                "found": s.found,
                "guild_id": s.guild_id.to_string(),
                "name": s.name,
                "member_count": s.member_count,
                "online_count": s.online_count,
                "voice_count": s.voice_count,
                "vanity_url_code": s.vanity_url_code,
            }),
        ),
        Err(_) => respond(404, error_body(&rid, None, "not_found", "guild not found")),
    }
}

// ── Aktionen (Token + Idempotenz) ──────────────────────────────────────────

/// Gemeinsamer Einstieg: Auth + JSON-Objekt + Idempotency-Key.
fn begin_action(
    state: &SharedBroker,
    peer: &Peer,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(String, Map<String, Value>, String), Response> {
    let rid = request_id(headers);
    authorize(state, peer, headers, &rid)?;
    let Ok(payload) = json_object(body) else {
        return Err(bad_request(&rid, "invalid JSON payload"));
    };
    let header_key = headers
        .get(IDEMPOTENCY_HEADER)
        .and_then(|v| v.to_str().ok());
    let idem =
        payload::idempotency_key(header_key, &payload).map_err(|msg| bad_request(&rid, &msg))?;
    Ok((rid, payload, idem))
}

fn channel_reply(payload: &Map<String, Value>) -> Result<Option<ChannelReply>, String> {
    let allowed_user_ids = payload::id_list(payload, "allowed_user_ids")?;
    if payload
        .get("reply_to_message_id")
        .is_none_or(Value::is_null)
    {
        if !allowed_user_ids.is_empty() {
            return Err("allowed_user_ids requires reply_to_message_id".to_string());
        }
        return Ok(None);
    }
    let message_id = payload::positive_int(payload, "reply_to_message_id")?;
    Ok(Some(ChannelReply {
        message_id,
        allowed_user_ids,
    }))
}

/// Restricted operational receipt for the simple channel-message consumer.
    /// Reuses the existing transport/recipient check; never reads message bodies
    /// or exposes message IDs, DMs, other actions or a list of operations.
pub async fn send_message_receipt(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid,payload,idem) = match begin_action(&state,&peer,&headers,&body) {
        Ok(v) => v, Err(resp) => return resp,
    };
    if payload.keys().any(|key| !matches!(key.as_str(),"channel_id"|"content"|"idempotency_key")) {
        return bad_request(&rid,"simple channel receipt required");
    }
    let content=match payload::required_content(&payload) { Ok(v)=>v,Err(e)=>return bad_request(&rid,&e) };
    let channel=match payload::positive_int(&payload,"channel_id") { Ok(v)=>v,Err(e)=>return bad_request(&rid,&e) };
    if let Err(resp)=allowlist_check(&rid,Some(&idem),"channel",channel,&state.channel_allowlist) {
        return resp;
    }
    let op=simple_channel_message_operation(channel,&content);
    let Some(journal)=&state.effect_journal else {
        return respond(503,error_body(&rid,Some(&idem),"effect_journal_unavailable","receipt unavailable"));
    };
    match journal.message_receipt(&idem,&payload_hash(&op)).await {
        Ok(status)=>respond(200,success_body(&rid,Some(&idem),json!({"receipt_status":status}))),
        Err(_)=>respond(503,error_body(&rid,Some(&idem),"effect_journal_unavailable","receipt unavailable")),
    }
}

fn simple_channel_message_operation(channel: u64, content: &str) -> Map<String,Value> {
    Map::from_iter([("channel_id".into(),json!(channel)),("content".into(),json!(content))])
}

pub async fn send_message(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let dm_purpose = match payload::dm_purpose(&payload) {
        Ok(purpose) => purpose,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let reply = match channel_reply(&payload) {
        Ok(reply) => reply,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let parsed = (|| -> Result<(String, Option<u64>, Option<u64>), String> {
        let content = payload::required_content(&payload)?;
        let has_channel = payload
            .get("channel_id")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        let has_user = payload
            .get("user_id")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        if !has_channel && !has_user {
            return Err("channel_id or user_id is required".to_string());
        }
        if has_channel && has_user {
            return Err("channel_id and user_id are mutually exclusive".to_string());
        }
        if reply.is_some() && !has_channel {
            return Err("reply_to_message_id requires channel_id".to_string());
        }
        let channel_id = if has_channel {
            Some(payload::positive_int(&payload, "channel_id")?)
        } else {
            None
        };
        let user_id = if has_user {
            Some(payload::positive_int(&payload, "user_id")?)
        } else {
            None
        };
        Ok((content, channel_id, user_id))
    })();
    let (content, channel_id, user_id) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Some(channel_id) = channel_id {
        if let Err(resp) = allowlist_check(
            &rid,
            Some(&idem),
            "channel",
            channel_id,
            &state.channel_allowlist,
        ) {
            return resp;
        }
    }

    let mut op = if let Some(c) = channel_id {
        simple_channel_message_operation(c,&content)
    } else {
        Map::from_iter([("content".into(),json!(content))])
    };
    if let Some(u) = user_id {
        op.insert("user_id".into(), json!(u));
    }
    insert_dm_purpose(&mut op, dm_purpose);
    if let Some(reply) = &reply {
        op.insert("reply_to_message_id".into(), json!(reply.message_id));
        op.insert("allowed_user_ids".into(), json!(reply.allowed_user_ids));
    }
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.send_message",
        &idem,
        &hash,
        || async {
            if let Some(channel_id) = channel_id {
                let sent = match &reply {
                    Some(reply) => {
                        state
                            .port
                            .send_channel_reply(channel_id, reply, &content)
                            .await
                    }
                    None => state.port.send_channel_message(channel_id, &content).await,
                };
                match sent {
                    Ok(message_id) => (
                        200,
                        success_body(
                            &rid,
                            Some(&idem),
                            json!({
                                "channel_id": channel_id,
                                "user_id": null,
                                "message_id": message_id,
                            }),
                        ),
                    ),
                    Err(PortError::ChannelNotFound) => (
                        404,
                        error_body(
                            &rid,
                            Some(&idem),
                            "not_found",
                            &format!("channel {channel_id} not found"),
                        ),
                    ),
                    Err(err) => {
                        tracing::error!(%err, channel_id, "send_message fehlgeschlagen");
                        (
                            502,
                            error_body(
                                &rid,
                                Some(&idem),
                                "discord_error",
                                "failed to send message",
                            ),
                        )
                    }
                }
            } else {
                let Some(user_id) = user_id else {
                    return (
                        400,
                        error_body(
                            &rid,
                            Some(&idem),
                            "bad_request",
                            "channel_id or user_id is required",
                        ),
                    );
                };
                match state.port.send_dm(user_id, &content, dm_purpose).await {
                    Ok((dm_channel_id, message_id)) => (
                        200,
                        success_body(
                            &rid,
                            Some(&idem),
                            json!({
                                "channel_id": dm_channel_id,
                                "user_id": user_id,
                                "message_id": message_id,
                            }),
                        ),
                    ),
                    Err(PortError::DmOptedOut) => dm_opted_out_response(&rid, &idem, user_id),
                    Err(PortError::UserNotFound) => (
                        404,
                        error_body(
                            &rid,
                            Some(&idem),
                            "not_found",
                            &format!("user {user_id} not found"),
                        ),
                    ),
                    Err(PortError::DmOpenFailed) => (
                        502,
                        error_body(
                            &rid,
                            Some(&idem),
                            "discord_error",
                            "failed to open DM channel",
                        ),
                    ),
                    Err(err) => {
                        tracing::error!(%err, user_id, "send_message(DM) fehlgeschlagen");
                        (
                            502,
                            error_body(
                                &rid,
                                Some(&idem),
                                "discord_error",
                                "failed to send message",
                            ),
                        )
                    }
                }
            }
        },
    )
    .await
}

async fn validate_voice_replay(
    state: &SharedBroker,
    rid: &str,
    idem: &str,
    guild_id: u64,
    streamer_id: u64,
    response: Response,
) -> Response {
    if !response.status().is_success() {
        return response;
    }
    let (parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, 16_384).await else {
        return respond(
            503,
            error_body(
                rid,
                Some(idem),
                "unavailable",
                "Discord voice invitation unavailable",
            ),
        );
    };
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
        return respond(
            503,
            error_body(
                rid,
                Some(idem),
                "unavailable",
                "Discord voice invitation unavailable",
            ),
        );
    };
    if data.get("cached") != Some(&Value::Bool(true)) || data["result"]["available"] != true {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let channel_id = data["result"]["channel_id"]
        .as_str()
        .and_then(|id| id.parse::<u64>().ok());
    let invite_url = data["result"]["invite_url"].as_str();
    let (Some(channel_id), Some(invite_url)) = (channel_id, invite_url) else {
        return respond(
            503,
            error_body(
                rid,
                Some(idem),
                "unavailable",
                "Discord voice invitation unavailable",
            ),
        );
    };
    if !state.guild_allowlist.permits(guild_id) || !state.channel_allowlist.permits(channel_id) {
        return respond(
            200,
            success_body(rid, Some(idem), json!({"available": false})),
        );
    }
    if !state.port.is_ready().await {
        return respond(
            503,
            error_body(
                rid,
                Some(idem),
                "unavailable",
                "Discord gateway unavailable",
            ),
        );
    }
    let still_valid = if data["result"]["kind"] == "community" {
        state
            .port
            .community_voice_invite_valid(guild_id, channel_id, invite_url)
            .await
    } else {
        state
            .port
            .streamer_voice_invite_valid(guild_id, streamer_id, channel_id, invite_url)
            .await
    };
    match still_valid {
        Ok(true) => Response::from_parts(parts, Body::from(bytes)),
        Ok(false) => respond(
            200,
            success_body(rid, Some(idem), json!({"available": false})),
        ),
        Err(_) => respond(
            503,
            error_body(
                rid,
                Some(idem),
                "unavailable",
                "Discord voice invitation unavailable",
            ),
        ),
    }
}

pub async fn create_channel(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(String, u64, Option<String>), String> {
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            return Err("name is required".to_string());
        }
        if name.chars().count() > 100 {
            return Err("name exceeds Discord limit (100)".to_string());
        }
        let category_id = payload::positive_int(&payload, "category_id")?;
        let topic = payload
            .get("topic")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Ok((name, category_id, topic))
    })();
    let (name, category_id, topic) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    let mut op = Map::new();
    op.insert("name".into(), json!(name));
    op.insert("category_id".into(), json!(category_id));
    op.insert("topic".into(), json!(topic));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.create_channel",
        &idem,
        &hash,
        || async {
            match state
                .port
                .create_text_channel(category_id, &name, topic.as_deref())
                .await
            {
                Ok(channel_id) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "channel_id": channel_id,
                            "category_id": category_id,
                            "name": name,
                        }),
                    ),
                ),
                Err(PortError::CategoryNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("category {category_id} not found"),
                    ),
                ),
                Err(PortError::GuildUnavailable) => (
                    502,
                    error_body(
                        &rid,
                        Some(&idem),
                        "discord_error",
                        "guild unavailable for channel creation",
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, category_id, "create_channel fehlgeschlagen");
                    (
                        502,
                        error_body(
                            &rid,
                            Some(&idem),
                            "discord_error",
                            "failed to create channel",
                        ),
                    )
                }
            }
        },
    )
    .await
}

pub async fn delete_channel(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let channel_id = match payload::positive_int(&payload, "channel_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let mut op = Map::new();
    op.insert("channel_id".into(), json!(channel_id));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.delete_channel",
        &idem,
        &hash,
        || async {
            match state.port.delete_channel(channel_id).await {
                Ok(()) => (
                    200,
                    success_body(&rid, Some(&idem), json!({ "channel_id": channel_id })),
                ),
                Err(PortError::ChannelNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("channel {channel_id} not found"),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, channel_id, "delete_channel fehlgeschlagen");
                    (
                        502,
                        error_body(
                            &rid,
                            Some(&idem),
                            "discord_error",
                            "failed to delete channel",
                        ),
                    )
                }
            }
        },
    )
    .await
}

pub async fn delete_message(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(u64, u64, String), String> {
        let channel_id = payload::positive_int(&payload, "channel_id")?;
        let message_id = payload::positive_int(&payload, "message_id")?;
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .ok_or_else(|| "reason is required".to_string())?
            .to_string();
        Ok((channel_id, message_id, reason))
    })();
    let (channel_id, message_id, reason) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Err(resp) = allowlist_check(
        &rid,
        Some(&idem),
        "channel",
        channel_id,
        &state.channel_allowlist,
    ) {
        return resp;
    }

    let mut op = Map::new();
    op.insert("channel_id".into(), json!(channel_id));
    op.insert("message_id".into(), json!(message_id));
    op.insert("reason".into(), json!(reason));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.delete_message",
        &idem,
        &hash,
        || async {
            match state
                .port
                .delete_message(channel_id, message_id, &reason)
                .await
            {
                Ok(()) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "channel_id": channel_id,
                            "message_id": message_id,
                            "already_absent": false,
                        }),
                    ),
                ),
                Err(PortError::MessageNotFound | PortError::ChannelNotFound) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "channel_id": channel_id,
                            "message_id": message_id,
                            "already_absent": true,
                        }),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, channel_id, message_id, "delete_message fehlgeschlagen");
                    (
                        502,
                        error_body(
                            &rid,
                            Some(&idem),
                            "discord_error",
                            "failed to delete message",
                        ),
                    )
                }
            }
        },
    )
    .await
}

/// Rich-Payload parsen + Allowlists (Channel + Rollen) prüfen.
fn parse_rich(
    state: &SharedBroker,
    rid: &str,
    idem: &str,
    payload: &Map<String, Value>,
) -> Result<(RichMessage, Map<String, Value>), Response> {
    let parsed = (|| -> Result<RichMessage, String> {
        let channel_id = payload::positive_int(payload, "channel_id")?;
        let content = payload::optional_content(payload, "content")?;
        let embed = payload::embed_dict(payload)?;
        let components = payload::components(payload)?;
        let allowed_user_ids = payload::id_list(payload, "allowed_user_ids")?;
        let allowed_role_ids = payload::id_list(payload, "allowed_role_ids")?;
        let view_spec = payload::view_spec(payload)?;
        if content.is_none() && embed.is_empty() && components.is_none() {
            return Err("content or embed is required".to_string());
        }
        Ok(RichMessage {
            channel_id,
            content,
            embed: Value::Object(embed),
            components,
            allowed_user_ids,
            allowed_role_ids,
            view_spec,
        })
    })();
    let rich = parsed.map_err(|msg| bad_request(rid, &msg))?;

    allowlist_check(
        rid,
        Some(idem),
        "channel",
        rich.channel_id,
        &state.channel_allowlist,
    )?;
    for role_id in &rich.allowed_role_ids {
        allowlist_check(rid, Some(idem), "role", *role_id, &state.role_allowlist)?;
    }

    let mut op = Map::new();
    op.insert("channel_id".into(), json!(rich.channel_id));
    op.insert("content".into(), json!(rich.content));
    op.insert("embed".into(), rich.embed.clone());
    if let Some(components) = &rich.components {
        op.insert("components".into(), components.clone());
    }
    op.insert("allowed_user_ids".into(), json!(rich.allowed_user_ids));
    op.insert("allowed_role_ids".into(), json!(rich.allowed_role_ids));
    op.insert(
        "view_spec".into(),
        match &rich.view_spec {
            None => Value::Null,
            Some(crate::port::ViewSpec::LinkButton { label, url }) => {
                json!({"type": "link_button", "label": label, "url": url})
            }
            Some(crate::port::ViewSpec::TwitchLiveTracking {
                streamer_login,
                referral_url,
                tracking_token,
                button_label,
            }) => json!({
                "type": "twitch_live_tracking",
                "streamer_login": streamer_login,
                "referral_url": referral_url,
                "tracking_token": tracking_token,
                "button_label": button_label,
            }),
            Some(crate::port::ViewSpec::ScamRevoke {
                verdict_id,
                channel_login,
                chatter_login,
                action_taken,
            }) => json!({
                "type": "scam_revoke",
                "verdict_id": verdict_id,
                "channel_login": channel_login,
                "chatter_login": chatter_login,
                "action_taken": action_taken,
            }),
        },
    );
    Ok((rich, op))
}

pub async fn send_rich_message(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let (rich, op) = match parse_rich(&state, &rid, &idem, &payload) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let hash = payload_hash(&op);

    run_idempotent(&state, &rid, "discord.send_rich_message", &idem, &hash, || async {
        match state.port.send_rich_message(&rich).await {
            Ok(message_id) => (
                200,
                success_body(&rid, Some(&idem), json!({
                    "channel_id": rich.channel_id,
                    // Discord-Snowflake als String (wie das alte Python-master_broker
                    // via str(message_id) und wie die Discord-API selbst) — eine rohe
                    // u64-Zahl sprengt JS-Zahlen und brach das String-Decoding der
                    // Consumer (Twitch-Bot Live-Pings → Doppel-Postings).
                    "message_id": message_id.to_string(),
                })),
            ),
            Err(PortError::ChannelNotFound) => (
                404,
                error_body(&rid, Some(&idem), "not_found",
                    &format!("channel {} not found", rich.channel_id)),
            ),
            Err(err) => {
                tracing::error!(%err, channel_id = rich.channel_id, "send_rich_message fehlgeschlagen");
                (502, error_body(&rid, Some(&idem), "discord_error", "failed to send message"))
            }
        }
    })
    .await
}

pub async fn edit_rich_message(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let message_id = match payload::positive_int(&payload, "message_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let (rich, mut op) = match parse_rich(&state, &rid, &idem, &payload) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    op.insert("message_id".into(), json!(message_id));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.edit_rich_message",
        &idem,
        &hash,
        || async {
            match state.port.edit_rich_message(message_id, &rich).await {
                Ok(()) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "channel_id": rich.channel_id,
                            "message_id": message_id,
                        }),
                    ),
                ),
                Err(PortError::ChannelNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("channel {} not found", rich.channel_id),
                    ),
                ),
                Err(PortError::MessageNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("message {message_id} not found"),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, message_id, "edit_rich_message fehlgeschlagen");
                    (
                        502,
                        error_body(&rid, Some(&idem), "discord_error", "failed to edit message"),
                    )
                }
            }
        },
    )
    .await
}

/// add-role / remove-role teilen sich Parsing + Ablauf.
async fn role_action(
    state: SharedBroker,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
    add: bool,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let default_reason = if add {
        "master-broker:add-role"
    } else {
        "master-broker:remove-role"
    };
    let parsed = (|| -> Result<(u64, u64, u64, String), String> {
        let guild_id = payload::positive_int(&payload, "guild_id")?;
        let user_id = payload::positive_int(&payload, "user_id")?;
        let role_id = payload::positive_int(&payload, "role_id")?;
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_reason)
            .to_string();
        Ok((guild_id, user_id, role_id, reason))
    })();
    let (guild_id, user_id, role_id, reason) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Err(resp) = allowlist_check(&rid, Some(&idem), "guild", guild_id, &state.guild_allowlist)
    {
        return resp;
    }
    if let Err(resp) = allowlist_check(&rid, Some(&idem), "role", role_id, &state.role_allowlist) {
        return resp;
    }

    let mut op = Map::new();
    op.insert("guild_id".into(), json!(guild_id));
    op.insert("user_id".into(), json!(user_id));
    op.insert("role_id".into(), json!(role_id));
    op.insert("reason".into(), json!(reason));
    let hash = payload_hash(&op);
    let action = if add {
        "discord.add_role"
    } else {
        "discord.remove_role"
    };
    let fail_message = if add {
        "failed to add role"
    } else {
        "failed to remove role"
    };

    let operation = || async {
        let result = if add {
            state
                .port
                .add_role(guild_id, user_id, role_id, &reason)
                .await
        } else {
            state
                .port
                .remove_role(guild_id, user_id, role_id, &reason)
                .await
        };
        match result {
            Ok(()) => (
                200,
                success_body(
                    &rid,
                    Some(&idem),
                    json!({
                        "guild_id": guild_id,
                        "user_id": user_id,
                        "role_id": role_id,
                    }),
                ),
            ),
            Err(PortError::GuildNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("guild {guild_id} not found"),
                ),
            ),
            Err(PortError::RoleNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("role {role_id} not found"),
                ),
            ),
            Err(PortError::MemberNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("member {user_id} not found"),
                ),
            ),
            Err(err) => {
                tracing::error!(%err, guild_id, user_id, role_id, "role_action fehlgeschlagen");
                (
                    502,
                    error_body(&rid, Some(&idem), "discord_error", fail_message),
                )
            }
        }
    };
    if let Some(journal)=&state.effect_journal {
        use crate::role_effect::{self as role,Admission,Target};
        let target=Target{guild:guild_id,user:user_id,role:role_id};
        // A F20 operation cannot be reinterpreted by the generic route.
        if idem.starts_with("f20-") { return bad_request(&rid,"exact role operation required"); }
        let permit=match role::begin(&journal.pool,&idem,&hash,if add {"add"} else {"remove"},target).await {
            Ok(Admission::Execute(p))=>p,
            Ok(_)=>return respond(409,error_body(&rid,Some(&idem),"role_effect_fenced","prior or competing role effect")),
            Err(_)=>return respond(503,error_body(&rid,Some(&idem),"effect_journal_unavailable","role writer fence unavailable")),
        };
        let (status,body)=operation().await;
        let result=if status==200 && body["ok"].as_bool()==Some(true) {"confirmed"} else {"unknown"};
        if !matches!(role::settle(&journal.pool,permit,result).await,Ok(true)) {
            return respond(503,error_body(&rid,Some(&idem),"idempotency_outcome_unknown","role receipt unavailable"));
        }
        respond(status,body)
    } else {
        run_idempotent(&state,&rid,action,&idem,&hash,operation).await
    }
}

/// New F20 wire contract. Positive explicit existing allowlists are required,
/// not inferred from a payload or an absent allowlist. Same parser for reads.
async fn exact_role_action(state:SharedBroker,peer:Peer,headers:HeaderMap,body:axum::body::Bytes,recover:bool)->Response {
    use crate::role_effect::{self as role,Admission,Target};
    let (rid,payload,idem)=match begin_action(&state,&peer,&headers,&body) { Ok(v)=>v,Err(resp)=>return resp };
    const REASON:&str="Streamer als Partner deaktiviert";
    if !idem.starts_with("f20-") || idem.len()!=40
        || !idem[4..].bytes().all(|b| b.is_ascii_hexdigit() || b==b'-')
        || payload.keys().any(|k| !matches!(k.as_str(),"guild_id"|"user_id"|"role_id"|"reason"))
        || payload.get("reason").and_then(Value::as_str)!=Some(REASON) {
        return bad_request(&rid,"invalid exact role operation");
    }
    let parse=|| -> Result<Target,String> { Ok(Target{
        guild:payload::positive_int(&payload,"guild_id")?,
        user:payload::positive_int(&payload,"user_id")?,
        role:payload::positive_int(&payload,"role_id")?,
    }) };
    let target=match parse() { Ok(t) if t.guild!=t.role=>t, _=>return bad_request(&rid,"invalid exact role target") };
    if !state.guild_allowlist.enabled || !state.role_allowlist.enabled
        || !state.guild_allowlist.permits(target.guild) || !state.role_allowlist.permits(target.role)
        || state.f20_exclusive_target!=Some((target.guild,target.role)) {
        return respond(403,error_body(&rid,Some(&idem),"forbidden","exact role target not admitted"));
    }
    let Some(journal)=&state.effect_journal else {
        return respond(503,error_body(&rid,Some(&idem),"effect_journal_unavailable","role receipt unavailable"));
    };
    let op=Map::from_iter([("guild_id".into(),json!(target.guild)),("user_id".into(),json!(target.user)),
        ("role_id".into(),json!(target.role)),("reason".into(),json!(REASON))]);
    let hash=payload_hash(&op);
    let unavailable=||respond(503,error_body(&rid,Some(&idem),"effect_journal_unavailable","role receipt unavailable"));
    let status=if recover {
        match role::receipt(&journal.pool,&idem,&hash,target).await {
            Ok(s)=>role::public_status(&s),Err(_)=>return unavailable(),
        }
    } else {
        match role::begin(&journal.pool,&idem,&hash,role::EXACT_ACTION,target).await {
            Ok(Admission::Execute(permit))=>{
                let s=role::perform(state.port.as_ref(),target,REASON).await;
                if !matches!(role::settle(&journal.pool,permit,s).await,Ok(true)) {return unavailable();}
                s
            }
            Ok(Admission::Existing(s))=>role::public_status(&s),
            Ok(Admission::Conflict|Admission::Blocked)=>return respond(409,error_body(&rid,Some(&idem),"role_effect_fenced","role operation conflict")),
            Err(_)=>return unavailable(),
        }
    };
    respond(200,success_body(&rid,Some(&idem),json!({"receipt_status":status,"guild_id":target.guild,
        "user_id":target.user,"role_id":target.role,"action":"remove","reason":REASON})))
}

pub async fn remove_role_exact(State(state):State<SharedBroker>,peer:Peer,headers:HeaderMap,body:axum::body::Bytes)->Response {
    exact_role_action(state,peer,headers,body,false).await
}
pub async fn remove_role_exact_receipt(State(state):State<SharedBroker>,peer:Peer,headers:HeaderMap,body:axum::body::Bytes)->Response {
    exact_role_action(state,peer,headers,body,true).await
}

pub async fn add_role(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    role_action(state, peer, headers, body, true).await
}

pub async fn remove_role(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    role_action(state, peer, headers, body, false).await
}

pub async fn create_role(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(u64, String, bool, String), String> {
        let guild_id = payload::positive_int(&payload, "guild_id")?;
        let name = payload
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            return Err("name is required".to_string());
        }
        if name.chars().count() > 100 {
            return Err("name exceeds Discord limit (100)".to_string());
        }
        let mentionable = payload
            .get("mentionable")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let reason = payload
            .get("reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("master-broker:create-role")
            .to_string();
        Ok((guild_id, name, mentionable, reason))
    })();
    let (guild_id, name, mentionable, reason) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Err(resp) = allowlist_check(&rid, Some(&idem), "guild", guild_id, &state.guild_allowlist)
    {
        return resp;
    }

    let mut op = Map::new();
    op.insert("guild_id".into(), json!(guild_id));
    op.insert("name".into(), json!(name));
    op.insert("mentionable".into(), json!(mentionable));
    op.insert("reason".into(), json!(reason));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.create_role",
        &idem,
        &hash,
        || async {
            match state
                .port
                .create_role(guild_id, &name, mentionable, &reason)
                .await
            {
                Ok(role_id) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "guild_id": guild_id.to_string(),
                            "role_id": role_id,
                            "name": name,
                        }),
                    ),
                ),
                Err(PortError::GuildNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("guild {guild_id} not found"),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, guild_id, "create_role fehlgeschlagen");
                    (
                        502,
                        error_body(&rid, Some(&idem), "discord_error", &err.to_string()),
                    )
                }
            }
        },
    )
    .await
}

pub async fn move_voice(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(u64, u64, Option<u64>), String> {
        let guild_id = payload::positive_int(&payload, "guild_id")?;
        let user_id = payload::positive_int(&payload, "user_id")?;
        let channel_id = if payload
            .get("channel_id")
            .map(|v| !v.is_null())
            .unwrap_or(false)
        {
            Some(payload::positive_int(&payload, "channel_id")?)
        } else {
            None
        };
        Ok((guild_id, user_id, channel_id))
    })();
    let (guild_id, user_id, channel_id) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Err(resp) = allowlist_check(&rid, Some(&idem), "guild", guild_id, &state.guild_allowlist)
    {
        return resp;
    }
    if let Some(channel_id) = channel_id {
        if let Err(resp) = allowlist_check(
            &rid,
            Some(&idem),
            "channel",
            channel_id,
            &state.channel_allowlist,
        ) {
            return resp;
        }
    }

    let mut op = Map::new();
    op.insert("guild_id".into(), json!(guild_id));
    op.insert("user_id".into(), json!(user_id));
    op.insert("channel_id".into(), json!(channel_id));
    let hash = payload_hash(&op);

    run_idempotent(&state, &rid, "discord.move_voice", &idem, &hash, || async {
        match state.port.move_voice(guild_id, user_id, channel_id).await {
            Ok(()) => (
                200,
                success_body(
                    &rid,
                    Some(&idem),
                    json!({
                        "guild_id": guild_id,
                        "user_id": user_id,
                        "channel_id": channel_id,
                    }),
                ),
            ),
            Err(PortError::GuildNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("guild {guild_id} not found"),
                ),
            ),
            Err(PortError::MemberNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("member {user_id} not found"),
                ),
            ),
            Err(PortError::ChannelNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("channel {} not found", channel_id.unwrap_or(0)),
                ),
            ),
            Err(err) => {
                tracing::error!(%err, guild_id, user_id, "move_voice fehlgeschlagen");
                (
                    502,
                    error_body(&rid, Some(&idem), "discord_error", "failed to move member"),
                )
            }
        }
    })
    .await
}

/// voice-channel/members: Token-Auth, KEINE Idempotenz (reine Abfrage).
pub async fn voice_members(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    let Ok(payload) = json_object(&body) else {
        return bad_request(&rid, "invalid JSON payload");
    };
    let channel_id = match payload::positive_int(&payload, "channel_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    if let Err(resp) = allowlist_check(&rid, None, "channel", channel_id, &state.channel_allowlist)
    {
        return resp;
    }
    match state.port.voice_members(channel_id).await {
        Ok(members) => respond(
            200,
            success_body(
                &rid,
                None,
                json!({
                    "channel_id": channel_id,
                    "members": members.iter().map(|m| json!({
                        "user_id": m.user_id,
                        "display_name": m.display_name,
                    })).collect::<Vec<_>>(),
                }),
            ),
        ),
        Err(PortError::ChannelNotFound) => respond(
            404,
            error_body(
                &rid,
                None,
                "not_found",
                &format!("channel {channel_id} not found"),
            ),
        ),
        Err(PortError::NoVoiceMembers) => respond(
            400,
            error_body(
                &rid,
                None,
                "bad_request",
                &format!("channel {channel_id} does not expose voice members"),
            ),
        ),
        Err(err) => {
            tracing::error!(%err, channel_id, "voice_members fehlgeschlagen");
            respond(
                502,
                error_body(&rid, None, "discord_error", "failed to list voice members"),
            )
        }
    }
}

/// Resolve the voice from the connected gateway, never from a caller-provided
/// channel. Both allowlists are checked before the adapter may mutate Discord.
pub async fn streamer_voice_invite(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let guild_id = match payload::positive_int(&payload, "guild_id") {
        Ok(value) => value,
        Err(message) => return bad_request(&rid, &message),
    };
    let streamer_id = match payload::positive_int(&payload, "streamer_id") {
        Ok(value) => value,
        Err(message) => return bad_request(&rid, &message),
    };
    let allow_community = match payload.get("allow_community") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return bad_request(&rid, "allow_community must be a boolean"),
    };
    let mut operation = Map::new();
    operation.insert("guild_id".into(), json!(guild_id));
    operation.insert("streamer_id".into(), json!(streamer_id));
    if allow_community {
        operation.insert("allow_community".into(), json!(true));
    }
    let hash = payload_hash(&operation);
    let response = run_idempotent(
        &state,
        &rid,
        "discord.streamer_voice_invite",
        &idem,
        &hash,
        || async {
            if guild_id != 1289721245281292288 {
                return (
                    400,
                    error_body(&rid, Some(&idem), "bad_request", "unsupported community"),
                );
            }
            if !state.guild_allowlist.permits(guild_id) {
                return (
                    403,
                    error_body(
                        &rid,
                        Some(&idem),
                        "forbidden",
                        &format!("guild_id {guild_id} is not permitted"),
                    ),
                );
            }
            if !state.port.is_ready().await {
                return (
                    503,
                    error_body(
                        &rid,
                        Some(&idem),
                        "unavailable",
                        "Discord gateway unavailable",
                    ),
                );
            }
            let channel_id = match state.port.community_lobbies(guild_id, streamer_id).await {
                Ok(lobbies) => lobbies
                    .into_iter()
                    .find(|lobby| lobby.requester_present)
                    .and_then(|lobby| lobby.channel_id.parse::<u64>().ok()),
                Err(PortError::MemberNotFound) => None,
                Err(_) => {
                    return (
                        503,
                        error_body(
                            &rid,
                            Some(&idem),
                            "unavailable",
                            "Discord voice unavailable",
                        ),
                    );
                }
            };
            let Some(channel_id) = channel_id else {
                if !allow_community {
                    return (
                        200,
                        success_body(&rid, Some(&idem), json!({"available": false})),
                    );
                }
                return community_voice_fallback(&state, &rid, &idem, guild_id).await;
            };
            if !state.channel_allowlist.permits(channel_id) {
                return (
                    403,
                    error_body(
                        &rid,
                        Some(&idem),
                        "forbidden",
                        &format!("channel_id {channel_id} is not permitted"),
                    ),
                );
            }
            match state
                .port
                .streamer_voice_invite(guild_id, streamer_id, channel_id)
                .await
            {
                Ok(Some(invite)) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "available": true,
                            "kind": "streamer",
                            "invite_url": invite.invite_url,
                            "channel_id": invite.channel_id,
                            "slot_added": invite.slot_added,
                        }),
                    ),
                ),
                Ok(None) => (
                    200,
                    success_body(&rid, Some(&idem), json!({"available": false})),
                ),
                Err(_) => (
                    503,
                    error_body(
                        &rid,
                        Some(&idem),
                        "unavailable",
                        "Discord voice invitation unavailable",
                    ),
                ),
            }
        },
    )
    .await;
    validate_voice_replay(&state, &rid, &idem, guild_id, streamer_id, response).await
}

async fn community_voice_fallback(
    state: &SharedBroker,
    rid: &str,
    idem: &str,
    guild_id: u64,
) -> (u16, Value) {
    let unavailable = || {
        (
            503,
            error_body(rid, Some(idem), "unavailable", "Discord voice unavailable"),
        )
    };
    let candidates = match state.port.community_voice_candidates(guild_id).await {
        Ok(candidates) => candidates,
        Err(error) => {
            tracing::warn!(%error, guild_id, "Community-Voice-Räume nicht lesbar");
            return unavailable();
        }
    };
    let mut failed = false;
    for channel_id in candidates
        .into_iter()
        .filter(|id| state.channel_allowlist.permits(*id))
    {
        match state
            .port
            .community_voice_invite(guild_id, channel_id)
            .await
        {
            Ok(Some(invite)) => {
                return (
                    200,
                    success_body(
                        rid,
                        Some(idem),
                        json!({
                            "available": true,
                            "kind": "community",
                            "invite_url": invite.invite_url,
                            "channel_id": invite.channel_id,
                            "slot_added": false,
                        }),
                    ),
                );
            }
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(%error, guild_id, channel_id, "Community-Voice-Raum übersprungen");
                failed = true;
            }
        }
    }
    if failed {
        return unavailable();
    }
    (
        200,
        success_body(rid, Some(idem), json!({"available": false})),
    )
}

pub async fn create_invite(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let channel_id = match payload::positive_int(&payload, "channel_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let reason = payload
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(512).collect::<String>())
        .unwrap_or_else(|| "master-broker:create-invite".to_string());

    if let Err(resp) = allowlist_check(
        &rid,
        Some(&idem),
        "channel",
        channel_id,
        &state.channel_allowlist,
    ) {
        return resp;
    }

    let mut op = Map::new();
    op.insert("channel_id".into(), json!(channel_id));
    op.insert("reason".into(), json!(reason));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.create_invite",
        &idem,
        &hash,
        || async {
            match state.port.create_invite(channel_id, &reason).await {
                Ok(invite) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "invite_url": invite.invite_url,
                            "code": invite.code,
                            "channel_id": channel_id,
                            "guild_id": invite.guild_id,
                        }),
                    ),
                ),
                Err(PortError::ChannelNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("channel {channel_id} not found or does not support invites"),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, channel_id, "create_invite fehlgeschlagen");
                    (
                        502,
                        error_body(
                            &rid,
                            Some(&idem),
                            "discord_error",
                            "failed to create invite",
                        ),
                    )
                }
            }
        },
    )
    .await
}

pub async fn send_dm(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(u64, String, DmPurpose), String> {
        let user_id = payload::positive_int(&payload, "user_id")?;
        let content = payload::required_content(&payload)?;
        let purpose = payload::dm_purpose(&payload)?;
        Ok((user_id, content, purpose))
    })();
    let (user_id, content, dm_purpose) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    let mut op = Map::new();
    op.insert("user_id".into(), json!(user_id));
    op.insert("content".into(), json!(content));
    insert_dm_purpose(&mut op, dm_purpose);
    let hash = payload_hash(&op);

    run_idempotent(&state, &rid, "discord.send_dm", &idem, &hash, || async {
        match state.port.send_dm(user_id, &content, dm_purpose).await {
            Ok((dm_channel_id, message_id)) => (
                200,
                success_body(
                    &rid,
                    Some(&idem),
                    json!({
                        "user_id": user_id,
                        "channel_id": dm_channel_id,
                        "message_id": message_id,
                    }),
                ),
            ),
            Err(PortError::DmOptedOut) => dm_opted_out_response(&rid, &idem, user_id),
            Err(PortError::UserNotFound) => (
                404,
                error_body(
                    &rid,
                    Some(&idem),
                    "not_found",
                    &format!("user {user_id} not found"),
                ),
            ),
            Err(PortError::DmOpenFailed) => (
                502,
                error_body(
                    &rid,
                    Some(&idem),
                    "discord_error",
                    "failed to open DM channel",
                ),
            ),
            Err(err) => {
                tracing::error!(%err, user_id, "send_dm fehlgeschlagen");
                (
                    502,
                    error_body(&rid, Some(&idem), "discord_error", "failed to send DM"),
                )
            }
        }
    })
    .await
}

pub async fn add_reaction(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let (rid, payload, idem) = match begin_action(&state, &peer, &headers, &body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let parsed = (|| -> Result<(u64, u64, String), String> {
        let channel_id = payload::positive_int(&payload, "channel_id")?;
        let message_id = payload::positive_int(&payload, "message_id")?;
        let emoji = payload::optional_content(&payload, "emoji")?
            .ok_or_else(|| "emoji is required".to_string())?;
        Ok((channel_id, message_id, emoji))
    })();
    let (channel_id, message_id, emoji) = match parsed {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };

    if let Err(resp) = allowlist_check(
        &rid,
        Some(&idem),
        "channel",
        channel_id,
        &state.channel_allowlist,
    ) {
        return resp;
    }

    let mut op = Map::new();
    op.insert("channel_id".into(), json!(channel_id));
    op.insert("message_id".into(), json!(message_id));
    op.insert("emoji".into(), json!(emoji));
    let hash = payload_hash(&op);

    run_idempotent(
        &state,
        &rid,
        "discord.add_reaction",
        &idem,
        &hash,
        || async {
            match state
                .port
                .add_reaction(channel_id, message_id, &emoji)
                .await
            {
                Ok(()) => (
                    200,
                    success_body(
                        &rid,
                        Some(&idem),
                        json!({
                            "channel_id": channel_id,
                            "message_id": message_id,
                            "emoji": emoji,
                        }),
                    ),
                ),
                Err(PortError::MessageNotFound) => (
                    404,
                    error_body(
                        &rid,
                        Some(&idem),
                        "not_found",
                        &format!("message {message_id} not found"),
                    ),
                ),
                Err(err) => {
                    tracing::error!(%err, channel_id, message_id, "add_reaction fehlgeschlagen");
                    (
                        502,
                        error_body(&rid, Some(&idem), "discord_error", "failed to add reaction"),
                    )
                }
            }
        },
    )
    .await
}

pub async fn coaching_notifications_nudge(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    state.coaching_wake.notify_one();
    respond(200, json!({ "ok": true }))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    use crate::port::{
        ChannelInfo, ChannelInfoPort, DiscordPort, GuildMemberInfo, GuildRoles, GuildStats,
        InviteInfo, MemberAccess, MemberInfo, MemberPresence, MessageReaction, ResolvedUser,
        RichMessage, RoleMembers,
    };

    struct UnusedDiscordPort {
        message_reactions: Result<Vec<MessageReaction>, PortError>,
        add_reaction_calls: Mutex<Vec<(u64, u64, String)>>,
        delete_message_calls: Mutex<Vec<(u64, u64, String)>>,
        delete_message_result: Result<(), PortError>,
        voice_invite_calls: Mutex<Vec<(u64, u64, u64)>>,
        voice_channel: Mutex<Option<u64>>,
        voice_invite_public: Mutex<bool>,
        community_broken: Mutex<Vec<u64>>,
        channel_reply_calls: Mutex<Vec<(u64, ChannelReply, String)>>,
        role_fixture: Mutex<Option<(bool,bool,usize)>>,
    }

    #[async_trait::async_trait]
    impl DiscordPort for UnusedDiscordPort {
        async fn streamer_voice_invite_valid(
            &self,
            _guild: u64,
            streamer: u64,
            channel: u64,
            invite_url: &str,
        ) -> Result<bool, PortError> {
            Ok(streamer == 7
                && *self.voice_channel.lock().expect("voice channel") == Some(channel)
                && *self.voice_invite_public.lock().expect("voice public")
                && invite_url == "https://discord.gg/voiceTest")
        }

        async fn streamer_voice_invite(
            &self,
            guild: u64,
            streamer: u64,
            channel: u64,
        ) -> Result<Option<crate::port::StreamerVoiceInvite>, PortError> {
            self.voice_invite_calls
                .lock()
                .expect("voice calls")
                .push((guild, streamer, channel));
            Ok(Some(crate::port::StreamerVoiceInvite {
                invite_url: "https://discord.gg/voiceTest".into(),
                channel_id: channel.to_string(),
                slot_added: true,
            }))
        }
        async fn community_voice_candidates(&self, _guild: u64) -> Result<Vec<u64>, PortError> {
            Ok(vec![44, 43])
        }

        async fn community_voice_invite(
            &self,
            guild: u64,
            channel: u64,
        ) -> Result<Option<crate::port::StreamerVoiceInvite>, PortError> {
            if self
                .community_broken
                .lock()
                .expect("broken")
                .contains(&channel)
            {
                return Err(PortError::GuildUnavailable);
            }
            self.voice_invite_calls
                .lock()
                .expect("voice calls")
                .push((guild, 0, channel));
            Ok(Some(crate::port::StreamerVoiceInvite {
                invite_url: "https://discord.gg/communityTest".into(),
                channel_id: channel.to_string(),
                slot_added: false,
            }))
        }

        async fn community_voice_invite_valid(
            &self,
            _guild: u64,
            channel: u64,
            invite_url: &str,
        ) -> Result<bool, PortError> {
            Ok(channel == 43
                && *self.voice_invite_public.lock().expect("voice public")
                && invite_url == "https://discord.gg/communityTest")
        }

        async fn community_lobbies(
            &self,
            _guild_id: u64,
            user_id: u64,
        ) -> Result<Vec<crate::port::CommunityLobby>, PortError> {
            if user_id == 99 {
                return Err(PortError::MemberNotFound);
            }
            let active_channel = *self.voice_channel.lock().expect("voice channel");
            Ok([42_u64, 43]
                .into_iter()
                .map(|id| crate::port::CommunityLobby {
                    channel_id: id.to_string(),
                    name: "Visible voice".into(),
                    member_count: 2,
                    user_limit: Some(6),
                    mode: Some("normal".into()),
                    intent: None,
                    rank_average: None,
                    rank_samples: 0,
                    requester_present: user_id == 7 && active_channel == Some(id),
                    is_streamer_vc: false,
                })
                .collect())
        }

        async fn is_ready(&self) -> bool {
            true
        }

        async fn send_channel_message(
            &self,
            _channel_id: u64,
            _content: &str,
        ) -> Result<u64, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn send_channel_reply(
            &self,
            channel_id: u64,
            reply: &ChannelReply,
            content: &str,
        ) -> Result<u64, PortError> {
            let mut calls = self
                .channel_reply_calls
                .lock()
                .map_err(|_| PortError::Discord("poisoned".to_string()))?;
            calls.push((channel_id, reply.clone(), content.to_string()));
            Ok(900 + calls.len() as u64)
        }

        async fn send_dm(
            &self,
            _user_id: u64,
            _content: &str,
            _purpose: DmPurpose,
        ) -> Result<(Option<u64>, u64), PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn create_text_channel(
            &self,
            _category_id: u64,
            _name: &str,
            _topic: Option<&str>,
        ) -> Result<u64, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn delete_channel(&self, _channel_id: u64) -> Result<(), PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn delete_message(
            &self,
            channel_id: u64,
            message_id: u64,
            reason: &str,
        ) -> Result<(), PortError> {
            self.delete_message_calls
                .lock()
                .expect("delete message calls")
                .push((channel_id, message_id, reason.to_string()));
            self.delete_message_result.clone()
        }

        async fn fetch_message_reactions(
            &self,
            _channel_id: u64,
            _message_id: u64,
        ) -> Result<Vec<MessageReaction>, PortError> {
            self.message_reactions.clone()
        }

        async fn add_reaction(
            &self,
            channel_id: u64,
            message_id: u64,
            emoji: &str,
        ) -> Result<(), PortError> {
            self.add_reaction_calls
                .lock()
                .expect("reaction calls")
                .push((channel_id, message_id, emoji.to_string()));
            Ok(())
        }

        async fn send_rich_message(&self, _message: &RichMessage) -> Result<u64, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn edit_rich_message(
            &self,
            _message_id: u64,
            _message: &RichMessage,
        ) -> Result<(), PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn add_role(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _role_id: u64,
            _reason: &str,
        ) -> Result<(), PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn create_role(
            &self,
            _guild_id: u64,
            _name: &str,
            _mentionable: bool,
            _reason: &str,
        ) -> Result<u64, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn remove_role(
            &self,
            guild_id: u64,
            user_id: u64,
            role_id: u64,
            reason: &str,
        ) -> Result<(), PortError> {
            let mut fixture=self.role_fixture.lock().unwrap();
            let Some((present,fail,calls))=fixture.as_mut() else {return Err(PortError::Discord("unused".into()));};
            assert_eq!((guild_id,user_id,role_id),(1,2,3));
            assert_eq!(reason,"Streamer als Partner deaktiviert");
            *calls+=1;
            if *fail {return Err(PortError::Discord("synthetic".into()));}
            *present=false;
            Ok(())
        }

        async fn live_role_members(&self,guild_id:u64,role_id:u64)->Result<RoleMembers,PortError> {
            let fixture=self.role_fixture.lock().unwrap();
            let Some((present,_,_))=*fixture else {return Err(PortError::GuildUnavailable);};
            assert_eq!((guild_id,role_id),(1,3));
            Ok(RoleMembers{role_id,name:"synthetic".into(),members:if present {
                vec![MemberInfo{user_id:2,display_name:"synthetic".into()}]
            } else {vec![]}})
        }

        async fn move_voice(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _channel_id: Option<u64>,
        ) -> Result<(), PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn voice_members(&self, _channel_id: u64) -> Result<Vec<MemberInfo>, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn create_invite(
            &self,
            _channel_id: u64,
            _reason: &str,
        ) -> Result<InviteInfo, PortError> {
            Err(PortError::Discord("unused".to_string()))
        }

        async fn list_roles(&self, _guild_id: Option<u64>) -> Result<GuildRoles, PortError> {
            Err(PortError::GuildNotFound)
        }

        async fn role_members(
            &self,
            _guild_id: Option<u64>,
            _role_id: u64,
        ) -> Result<RoleMembers, PortError> {
            Err(PortError::GuildNotFound)
        }

        async fn member_access(
            &self,
            _guild_id: Option<u64>,
            _user_id: u64,
        ) -> Result<MemberAccess, PortError> {
            Err(PortError::GuildNotFound)
        }

        async fn member_present(
            &self,
            _guild_id: u64,
            _user_id: u64,
        ) -> Result<MemberPresence, PortError> {
            Err(PortError::GuildNotFound)
        }

        async fn resolve_names(&self, _user_ids: &[u64]) -> Result<Vec<MemberInfo>, PortError> {
            Ok(Vec::new())
        }

        async fn resolve_user(&self, _user_id: u64) -> Result<Option<ResolvedUser>, PortError> {
            Ok(None)
        }

        async fn list_members(&self) -> Result<Vec<GuildMemberInfo>, PortError> {
            Ok(Vec::new())
        }

        async fn guild_stats(&self, _guild_id: Option<u64>) -> Result<GuildStats, PortError> {
            Err(PortError::GuildNotFound)
        }
    }

    struct MockChannelInfoPort;

    #[async_trait::async_trait]
    impl ChannelInfoPort for MockChannelInfoPort {
        async fn channel_info(
            &self,
            guild_id: Option<u64>,
            channel_id: u64,
        ) -> Result<ChannelInfo, PortError> {
            if guild_id == Some(99) {
                return Err(PortError::GuildNotFound);
            }
            if channel_id != 42 {
                return Err(PortError::ChannelNotFound);
            }
            Ok(ChannelInfo {
                channel_id,
                name: "builds".to_string(),
                parent_id: Some(7),
                last_message_id: Some(700),
            })
        }
    }

    #[tokio::test]
    async fn community_directory_requires_token_and_confirmed_membership() {
        let state = test_state().unwrap();
        let peer = ConnectInfo("127.0.0.1:12345".parse::<SocketAddr>().unwrap());
        let body = axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","user_id":"99"}"#);
        let missing =
            community_lobbies(State(state.clone()), peer, HeaderMap::new(), body.clone()).await;
        assert_eq!(missing.status(), 401);
        let mut headers = HeaderMap::new();
        headers.insert("X-Internal-Token", "secret".parse().unwrap());
        let response = community_lobbies(State(state), peer, headers, body).await;
        assert_eq!(response.status(), 403);
    }

    #[tokio::test]
    async fn community_directory_respects_channel_allowlist_and_omits_member_identities() {
        let (state, _) = reaction_test_state("42").unwrap();
        let peer = ConnectInfo("127.0.0.1:12345".parse::<SocketAddr>().unwrap());
        let mut headers = HeaderMap::new();
        headers.insert("X-Internal-Token", "secret".parse().unwrap());
        let body = axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","user_id":"123"}"#);
        let response = community_lobbies(State(state), peer, headers, body).await;
        assert_eq!(response.status(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 10000)
            .await
            .unwrap();
        let data: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(data["result"]["lobbies"].as_array().unwrap().len(), 1);
        assert_eq!(data["result"]["lobbies"][0]["channel_id"], "42");
        assert!(data["result"]["captured_at"].as_u64().unwrap() > 0);
        assert!(!String::from_utf8(bytes.to_vec())
            .unwrap()
            .contains("user_id"));
    }

    #[tokio::test]
    async fn send_message_reply_tags_only_allowed_users_and_keeps_idempotency() {
        let (state, port) = reaction_test_state("42").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        let send = |key: &str, body: &'static str| {
            send_message(
                State(state.clone()),
                peer,
                action_headers(key).expect("headers"),
                axum::body::Bytes::from(body),
            )
        };
        let reply = r#"{"channel_id":42,"content":"<@7> Einladung ist raus.","reply_to_message_id":"55","allowed_user_ids":[7]}"#;
        for _ in 0..2 {
            let response = send("invite-lounge:55:invite", reply).await;
            assert_eq!(response.status(), 200);
            let bytes = axum::body::to_bytes(response.into_body(), 10000)
                .await
                .expect("body");
            let data: Value = serde_json::from_slice(&bytes).expect("json");
            assert_eq!(data["result"]["message_id"], 901);
        }
        let changed = r#"{"channel_id":42,"content":"<@7> Anders formuliert.","reply_to_message_id":55,"allowed_user_ids":[7]}"#;
        assert_eq!(send("invite-lounge:55:invite", changed).await.status(), 409);
        let without_channel = r#"{"user_id":7,"content":"x","reply_to_message_id":55}"#;
        assert_eq!(send("reply-dm", without_channel).await.status(), 400);
        let stray_mentions = r#"{"channel_id":42,"content":"x","allowed_user_ids":[7]}"#;
        assert_eq!(send("stray", stray_mentions).await.status(), 400);
        let denied = r#"{"channel_id":43,"content":"x","reply_to_message_id":55}"#;
        assert_eq!(send("denied", denied).await.status(), 403);
        assert_eq!(
            *port.channel_reply_calls.lock().expect("calls"),
            vec![(
                42,
                ChannelReply {
                    message_id: 55,
                    allowed_user_ids: vec![7],
                },
                "<@7> Einladung ist raus.".to_string(),
            )]
        );
    }

    #[tokio::test]
    async fn voice_invite_auth_and_allowlists_precede_mutation() {
        let (state, port) = reaction_test_state("42").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        let body =
            axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","streamer_id":"7"}"#);
        assert_eq!(
            streamer_voice_invite(State(state.clone()), peer, HeaderMap::new(), body.clone())
                .await
                .status(),
            401
        );
        let mut token_only = HeaderMap::new();
        token_only.insert(crate::TOKEN_HEADER, "secret".parse().expect("header"));
        assert_eq!(
            streamer_voice_invite(State(state.clone()), peer, token_only, body.clone())
                .await
                .status(),
            400
        );
        assert!(port.voice_invite_calls.lock().expect("calls").is_empty());
        let (denied, port) = reaction_test_state("43").expect("state");
        assert_eq!(
            streamer_voice_invite(
                State(denied),
                peer,
                action_headers("voice-denied").expect("headers"),
                body
            )
            .await
            .status(),
            403
        );
        assert!(port.voice_invite_calls.lock().expect("calls").is_empty());
    }

    #[tokio::test]
    async fn absent_streamer_gets_allowlisted_community_call_and_safe_replay() {
        let (state, port) = reaction_test_state("43").expect("state");
        *port.voice_channel.lock().expect("voice channel") = None;
        let peer = peer("127.0.0.1:12345").expect("peer");
        let body = axum::body::Bytes::from(
            r#"{"guild_id":"1289721245281292288","streamer_id":"7","allow_community":true}"#,
        );
        let call = || {
            streamer_voice_invite(
                State(state.clone()),
                peer,
                action_headers("voice-community").expect("headers"),
                body.clone(),
            )
        };
        for _ in 0..2 {
            let response = call().await;
            assert_eq!(response.status(), 200);
            let bytes = axum::body::to_bytes(response.into_body(), 10000)
                .await
                .expect("body");
            let data: Value = serde_json::from_slice(&bytes).expect("json");
            assert_eq!(data["result"]["available"], true);
            assert_eq!(data["result"]["kind"], "community");
            assert_eq!(data["result"]["channel_id"], "43");
            assert_eq!(data["result"]["slot_added"], false);
        }
        assert_eq!(
            *port.voice_invite_calls.lock().expect("calls"),
            vec![(1289721245281292288, 0, 43)]
        );
        *port.voice_invite_public.lock().expect("voice public") = false;
        let bytes = axum::body::to_bytes(call().await.into_body(), 10000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(data["result"]["available"], false);
    }

    async fn community_call(state: &SharedBroker, key: &str, body: &str) -> (u16, Value) {
        let response = streamer_voice_invite(
            State(state.clone()),
            peer("127.0.0.1:12345").expect("peer"),
            action_headers(key).expect("headers"),
            axum::body::Bytes::from(body.to_string()),
        )
        .await;
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 10000)
            .await
            .expect("body");
        (status, serde_json::from_slice(&bytes).expect("json"))
    }

    #[tokio::test]
    async fn community_fallback_skips_a_broken_room_and_reports_only_total_failure() {
        let body = r#"{"guild_id":"1289721245281292288","streamer_id":"7","allow_community":true}"#;
        let (state, port) = reaction_test_state("43,44").expect("state");
        *port.voice_channel.lock().expect("voice channel") = None;
        port.community_broken.lock().expect("broken").push(44);
        let (status, data) = community_call(&state, "voice-broken-one", body).await;
        assert_eq!(status, 200);
        assert_eq!(data["result"]["channel_id"], "43");
        port.community_broken.lock().expect("broken").push(43);
        let (status, _) = community_call(&state, "voice-broken-all", body).await;
        assert_eq!(status, 503);
        let (state, port) = reaction_test_state("42").expect("state");
        *port.voice_channel.lock().expect("voice channel") = None;
        let (status, data) = community_call(&state, "voice-none-allowed", body).await;
        assert_eq!(status, 200);
        assert_eq!(data["result"], json!({"available": false}));
        let bad = r#"{"guild_id":"1289721245281292288","streamer_id":"7","allow_community":"yes"}"#;
        let (status, _) = community_call(&state, "voice-bad-flag", bad).await;
        assert_eq!(status, 400);
        assert!(port.voice_invite_calls.lock().expect("calls").is_empty());
    }

    #[tokio::test]
    async fn voice_invite_resolves_current_channel_and_deduplicates_writes() {
        let (state, port) = reaction_test_state("42").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        // A caller-provided channel must not select a different room.
        let body = axum::body::Bytes::from(
            r#"{"guild_id":"1289721245281292288","streamer_id":"7","channel_id":"999"}"#,
        );
        for _ in 0..2 {
            let response = streamer_voice_invite(
                State(state.clone()),
                peer,
                action_headers("voice-same-message").expect("headers"),
                body.clone(),
            )
            .await;
            assert_eq!(response.status(), 200);
            let bytes = axum::body::to_bytes(response.into_body(), 10000)
                .await
                .expect("body");
            let data: Value = serde_json::from_slice(&bytes).expect("json");
            assert_eq!(data["result"]["channel_id"], "42");
            assert_eq!(data["result"]["available"], true);
        }
        assert_eq!(
            *port.voice_invite_calls.lock().expect("calls"),
            vec![(1289721245281292288, 7, 42)]
        );
    }

    #[tokio::test]
    async fn voice_invite_without_streamer_in_voice_never_mutates_without_community_opt_in() {
        let (state, port) = reaction_test_state("42,43,44").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        for user in [99, 123] {
            let body = axum::body::Bytes::from(
                json!({"guild_id": "1289721245281292288", "streamer_id": user}).to_string(),
            );
            let response = streamer_voice_invite(
                State(state.clone()),
                peer,
                action_headers(&format!("voice-absent-{user}")).expect("headers"),
                body,
            )
            .await;
            assert_eq!(response.status(), 200);
            let bytes = axum::body::to_bytes(response.into_body(), 10000)
                .await
                .expect("body");
            let data: Value = serde_json::from_slice(&bytes).expect("json");
            assert_eq!(data["result"], json!({"available": false}));
        }
        assert!(port.voice_invite_calls.lock().expect("calls").is_empty());
    }

    #[tokio::test]
    async fn voice_invite_retry_after_channel_move_hides_stale_invite() {
        let (state, port) = reaction_test_state("42,43").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        let body =
            axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","streamer_id":"7"}"#);
        let first = streamer_voice_invite(
            State(state.clone()),
            peer,
            action_headers("voice-move").expect("headers"),
            body.clone(),
        )
        .await;
        assert_eq!(first.status(), 200);
        *port.voice_channel.lock().expect("channel") = Some(43);
        let retry = streamer_voice_invite(
            State(state),
            peer,
            action_headers("voice-move").expect("headers"),
            body,
        )
        .await;
        assert_eq!(retry.status(), 200);
        let bytes = axum::body::to_bytes(retry.into_body(), 10000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(data["result"], json!({"available": false}));
        assert_eq!(
            *port.voice_invite_calls.lock().expect("calls"),
            vec![(1289721245281292288, 7, 42)]
        );
    }

    #[tokio::test]
    async fn voice_invite_retry_replays_absent_result_without_mutation() {
        let (state, port) = reaction_test_state("42,43,44").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        let body =
            axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","streamer_id":"7"}"#);
        *port.voice_channel.lock().expect("channel") = None;
        let first = streamer_voice_invite(
            State(state.clone()),
            peer,
            action_headers("voice-absent-retry").expect("headers"),
            body.clone(),
        )
        .await;
        assert_eq!(first.status(), 200);
        *port.voice_channel.lock().expect("channel") = Some(42);
        let retry = streamer_voice_invite(
            State(state),
            peer,
            action_headers("voice-absent-retry").expect("headers"),
            body,
        )
        .await;
        assert_eq!(retry.status(), 200);
        let bytes = axum::body::to_bytes(retry.into_body(), 10000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(data["result"], json!({"available": false}));
        assert_eq!(data["cached"], true);
        assert!(port.voice_invite_calls.lock().expect("calls").is_empty());
    }

    #[tokio::test]
    async fn voice_invite_retry_after_room_lock_hides_stale_invite() {
        let (state, port) = reaction_test_state("42").expect("state");
        let peer = peer("127.0.0.1:12345").expect("peer");
        let body =
            axum::body::Bytes::from(r#"{"guild_id":"1289721245281292288","streamer_id":"7"}"#);
        let first = streamer_voice_invite(
            State(state.clone()),
            peer,
            action_headers("voice-locked").expect("headers"),
            body.clone(),
        )
        .await;
        assert_eq!(first.status(), 200);
        *port.voice_invite_public.lock().expect("public") = false;
        let retry = streamer_voice_invite(
            State(state),
            peer,
            action_headers("voice-locked").expect("headers"),
            body,
        )
        .await;
        assert_eq!(retry.status(), 200);
        let bytes = axum::body::to_bytes(retry.into_body(), 10000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(data["result"], json!({"available": false}));
        assert_eq!(
            *port.voice_invite_calls.lock().expect("calls"),
            vec![(1289721245281292288, 7, 42)]
        );
    }

    #[tokio::test]
    async fn coaching_nudge_requires_token_and_notifies_wake() {
        let state = test_state().expect("Broker-Testzustand");
        let peer = ConnectInfo(
            "127.0.0.1:12345"
                .parse::<SocketAddr>()
                .expect("Lokale Testadresse"),
        );
        let missing =
            coaching_notifications_nudge(State(state.clone()), peer, HeaderMap::new()).await;
        assert_eq!(missing.status(), 401);
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Internal-Token",
            "wrong".parse().expect("Abgelehnter Testtoken"),
        );
        let rejected = coaching_notifications_nudge(State(state.clone()), peer, headers).await;
        assert_eq!(rejected.status(), 401);
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(20),
            state.coaching_wake.notified()
        )
        .await
        .is_err());
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Internal-Token",
            "secret".parse().expect("Gültiger Testtoken"),
        );
        let response = coaching_notifications_nudge(State(state.clone()), peer, headers).await;
        assert_eq!(response.status(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 10000)
            .await
            .expect("Broker-Antwort lesen");
        let data: Value = serde_json::from_slice(&bytes).expect("Broker-Antwort als JSON");
        assert_eq!(data, json!({ "ok": true }));
        tokio::time::timeout(
            std::time::Duration::from_millis(1000),
            state.coaching_wake.notified(),
        )
        .await
        .expect("Nudge weckt den Benachrichtigungslauf");
    }

    #[test]
    #[ignore = "Echter Coaching-Aufruf über den vorhandenen privaten Launcher"]
    fn coaching_nudge_live_ueber_privaten_launcher() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::time::Duration;

        dl_core::token_snapshot::load(std::path::Path::new(
            "/home/nathanael/.config/deadlock-bots/bot.toml",
        ))
        .expect("Privater Betriebs-Snapshot");
        let token = [
            "MASTER_BROKER_TOKEN",
            "MAIN_BOT_INTERNAL_TOKEN",
            "TWITCH_INTERNAL_API_TOKEN",
        ]
        .into_iter()
        .find_map(dl_core::token_snapshot::value)
        .expect("Vorhandener Broker-Token");
        assert!(!token.contains(['\r', '\n']), "Gültiger Broker-Header");
        for authorized in [false, true] {
            let mut stream = TcpStream::connect_timeout(
                &"127.0.0.1:8770".parse().expect("Lokaler Broker"),
                Duration::from_secs(5),
            )
            .expect("Laufenden Broker verbinden");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("Antwortfrist setzen");
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .expect("Anfragefrist setzen");
            let authorization = if authorized {
                format!("X-Internal-Token: {token}\r\n")
            } else {
                String::new()
            };
            let request = format!(
                "POST /internal/master/v1/coaching/notifications-nudge HTTP/1.0\r\nHost: 127.0.0.1:8770\r\n{authorization}Content-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream
                .write_all(request.as_bytes())
                .expect("Broker aufrufen");
            let mut bytes = Vec::new();
            stream
                .take(65536)
                .read_to_end(&mut bytes)
                .expect("Antwort lesen");
            let response = std::str::from_utf8(&bytes).expect("HTTP-Antwort");
            let (headers, body) = response.split_once("\r\n\r\n").expect("HTTP-Grenze");
            let status = headers.lines().next().expect("HTTP-Status");
            assert!(status.contains(if authorized { " 200 " } else { " 401 " }));
            if authorized {
                let data: Value = serde_json::from_str(body).expect("Nudge-Antwort");
                assert_eq!(data, json!({ "ok": true }));
            }
        }
    }

    pub(crate) fn test_state() -> Result<SharedBroker, String> {
        test_state_with_reactions(Err(PortError::Discord("unused".to_string())))
    }

    fn test_state_with_reactions(
        message_reactions: Result<Vec<MessageReaction>, PortError>,
    ) -> Result<SharedBroker, String> {
        crate::BrokerState::new_with_channel_info(
            Arc::new(UnusedDiscordPort {
                message_reactions,
                add_reaction_calls: Mutex::new(Vec::new()),
                delete_message_calls: Mutex::new(Vec::new()),
                voice_invite_calls: Mutex::new(Vec::new()),
                voice_channel: Mutex::new(Some(42)),
                voice_invite_public: Mutex::new(true),
                community_broken: Mutex::new(Vec::new()),
                delete_message_result: Err(PortError::Discord("unused".to_string())),
                channel_reply_calls: Mutex::new(Vec::new()),
                role_fixture: Mutex::new(None),
            }),
            Arc::new(MockChannelInfoPort),
            "secret".to_string(),
            |_| None,
        )
    }

    fn reaction_test_state(
        allowed_channel_ids: &str,
    ) -> Result<(SharedBroker, Arc<UnusedDiscordPort>), String> {
        let port = Arc::new(UnusedDiscordPort {
            message_reactions: Err(PortError::Discord("unused".to_string())),
            add_reaction_calls: Mutex::new(Vec::new()),
            delete_message_calls: Mutex::new(Vec::new()),
            voice_invite_calls: Mutex::new(Vec::new()),
            voice_channel: Mutex::new(Some(42)),
            voice_invite_public: Mutex::new(true),
            community_broken: Mutex::new(Vec::new()),
            delete_message_result: Err(PortError::Discord("unused".to_string())),
            channel_reply_calls: Mutex::new(Vec::new()),
            role_fixture: Mutex::new(None),
        });
        let allowed_channel_ids = allowed_channel_ids.to_string();
        let state = crate::BrokerState::new_with_channel_info(
            port.clone(),
            Arc::new(MockChannelInfoPort),
            "secret".to_string(),
            move |key| {
                (key == "MASTER_BROKER_ALLOWED_CHANNEL_IDS").then(|| allowed_channel_ids.clone())
            },
        )?;
        Ok((state, port))
    }

    fn delete_message_test_state(
        result: Result<(), PortError>,
    ) -> Result<(SharedBroker, Arc<UnusedDiscordPort>), String> {
        let port = Arc::new(UnusedDiscordPort {
            message_reactions: Err(PortError::Discord("unused".to_string())),
            add_reaction_calls: Mutex::new(Vec::new()),
            delete_message_calls: Mutex::new(Vec::new()),
            voice_invite_calls: Mutex::new(Vec::new()),
            voice_channel: Mutex::new(Some(42)),
            voice_invite_public: Mutex::new(true),
            community_broken: Mutex::new(Vec::new()),
            delete_message_result: result,
            channel_reply_calls: Mutex::new(Vec::new()),
            role_fixture: Mutex::new(None),
        });
        let state = crate::BrokerState::new_with_channel_info(
            port.clone(),
            Arc::new(MockChannelInfoPort),
            "secret".to_string(),
            |key| (key == "MASTER_BROKER_ALLOWED_CHANNEL_IDS").then(|| "42".to_string()),
        )?;
        Ok((state, port))
    }

    fn action_headers(idempotency_key: &str) -> Result<HeaderMap, axum::http::Error> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        headers.insert(IDEMPOTENCY_HEADER, idempotency_key.parse()?);
        Ok(headers)
    }

    fn peer(addr: &str) -> Result<Peer, std::net::AddrParseError> {
        Ok(ConnectInfo(addr.parse()?))
    }

    #[tokio::test]
    async fn agent18_f20_exact_handler_observes_one_remove_and_recovers() {
        let db=dl_central_db::testing::test_pool().await.unwrap();
        let (_,port)=reaction_test_state("42").unwrap();
        let build=||crate::BrokerState::new_durable_with_channel_info(
            port.clone(),Arc::new(MockChannelInfoPort),"secret".into(),
            |key|match key {
                "MASTER_BROKER_ALLOWED_GUILD_IDS"=>Some("1".into()),
                "MASTER_BROKER_ALLOWED_ROLE_IDS"=>Some("3".into()),
                "MASTER_BROKER_F20_EXCLUSIVE_TARGET"=>Some("1:3".into()),
                _=>None,
            },db.pool().clone()).unwrap();
        let state=build();
        let key="f20-00000000-0000-4000-8000-000000000001";
        let body=axum::body::Bytes::from_static(br#"{"guild_id":1,"user_id":2,"role_id":3,"reason":"Streamer als Partner deaktiviert"}"#);
        let addr=peer("127.0.0.1:12345").unwrap();
        *port.role_fixture.lock().unwrap()=Some((true,false,0));
        assert_eq!(remove_role_exact(State(state.clone()),addr,HeaderMap::new(),body.clone()).await.status(),401);
        let (status,first)=response_json(remove_role_exact(State(state.clone()),addr,action_headers(key).unwrap(),body.clone()).await).await.unwrap();
        assert_eq!(status,200);
        assert_eq!(first["result"]["receipt_status"],"revoked");
        assert_eq!(port.role_fixture.lock().unwrap().unwrap(),(false,false,1));
        // A new process/state can recover the historical receipt without a
        // Discord read or write. A changed payload never recovers success.
        *port.role_fixture.lock().unwrap()=Some((true,false,1));
        let restarted=build();
        let (_,recovered)=response_json(remove_role_exact_receipt(State(restarted.clone()),addr,action_headers(key).unwrap(),body.clone()).await).await.unwrap();
        assert_eq!(recovered["result"]["receipt_status"],"revoked");
        let changed=axum::body::Bytes::from_static(br#"{"guild_id":1,"user_id":9,"role_id":3,"reason":"Streamer als Partner deaktiviert"}"#);
        let (_,wrong)=response_json(remove_role_exact_receipt(State(restarted.clone()),addr,action_headers(key).unwrap(),changed).await).await.unwrap();
        assert_eq!(wrong["result"]["receipt_status"],"unknown");
        assert_eq!(port.role_fixture.lock().unwrap().unwrap(),(true,false,1));
        let absent="f20-00000000-0000-4000-8000-000000000002";
        *port.role_fixture.lock().unwrap()=Some((false,false,1));
        let (_,result)=response_json(remove_role_exact(State(restarted.clone()),addr,action_headers(absent).unwrap(),body.clone()).await).await.unwrap();
        assert_eq!(result["result"]["receipt_status"],"already_absent");
        assert_eq!(port.role_fixture.lock().unwrap().unwrap(),(false,false,1));
        let unknown="f20-00000000-0000-4000-8000-000000000003";
        *port.role_fixture.lock().unwrap()=Some((true,true,1));
        let (_,result)=response_json(remove_role_exact(State(restarted.clone()),addr,action_headers(unknown).unwrap(),body.clone()).await).await.unwrap();
        assert_eq!(result["result"]["receipt_status"],"unknown");
        assert_eq!(port.role_fixture.lock().unwrap().unwrap(),(true,true,2));
        let blocked="f20-00000000-0000-4000-8000-000000000004";
        let (_,result)=response_json(remove_role_exact(State(restarted.clone()),addr,action_headers(blocked).unwrap(),body.clone()).await).await.unwrap();
        assert_eq!(result["result"]["receipt_status"],"denied");
        assert_eq!(add_role(State(restarted),addr,action_headers("competing").unwrap(),body).await.status(),409);
        assert_eq!(port.role_fixture.lock().unwrap().unwrap(),(true,true,2));
    }

    #[tokio::test]
    async fn agent18_f16_receipt_handler_is_bound_to_channel_payload_and_token() {
        let db=dl_central_db::testing::test_pool().await.unwrap();
        let (_,port)=reaction_test_state("42").unwrap();
        let state=crate::BrokerState::new_durable_with_channel_info(
            port.clone(),Arc::new(MockChannelInfoPort),"secret".into(),
            |key| (key=="MASTER_BROKER_ALLOWED_CHANNEL_IDS").then(||"42".into()),
            db.pool().clone()).unwrap();
        let journal=state.effect_journal.as_ref().unwrap();
        let hash=payload_hash(&simple_channel_message_operation(42,"fixed"));
        let crate::effect_journal::Admission::Execute(permit)=journal.begin("discord.send_message","stable",&hash).await.unwrap() else {panic!("admit")};
        assert!(journal.settle(permit,200,&json!({"ok":true,"result":{"message_id":123,"channel_id":42}})).await.unwrap());
        let body=axum::body::Bytes::from_static(br#"{"channel_id":42,"content":"fixed"}"#);
        let addr=peer("127.0.0.1:12345").unwrap();
        assert_eq!(send_message_receipt(State(state.clone()),addr,HeaderMap::new(),body.clone()).await.status(),401);
        let response=send_message_receipt(State(state.clone()),addr,action_headers("stable").unwrap(),body).await;
        assert_eq!(response.status(),200);
        let raw=to_bytes(response.into_body(),4096).await.unwrap();
        let parsed:Value=serde_json::from_slice(&raw).unwrap();
        assert_eq!(parsed["result"],json!({"receipt_status":"confirmed"}));
        let changed=axum::body::Bytes::from_static(br#"{"channel_id":42,"content":"changed"}"#);
        let response=send_message_receipt(State(state.clone()),addr,action_headers("stable").unwrap(),changed).await;
        let raw=to_bytes(response.into_body(),4096).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap()["result"],json!({"receipt_status":"not_confirmed"}));
        let foreign=axum::body::Bytes::from_static(br#"{"channel_id":43,"content":"fixed"}"#);
        assert_eq!(send_message_receipt(State(state),addr,action_headers("stable").unwrap(),foreign).await.status(),403);
        assert!(port.channel_reply_calls.lock().unwrap().is_empty());
    }

    #[test]
    fn parse_rich_akzeptiert_components_ohne_content_oder_embed() -> Result<(), String> {
        let state = test_state()?;
        let components = json!([{
            "type": 17,
            "accent_color": 0xC8A86B,
            "components": [
                {"type": 10, "content": "LIVE"},
                {"type": 12, "items": [{
                    "media": {"url": "https://example.test/preview.jpg"},
                }]},
            ],
        }]);
        let payload = json!({
            "channel_id": 123,
            "embed": {},
            "components": components.clone(),
        })
        .as_object()
        .expect("payload object")
        .clone();

        let parsed = parse_rich(&state, "rid", "idem", &payload);
        assert!(parsed.is_ok());
        let (rich, op) = parsed.expect("parsed rich payload");

        assert_eq!(rich.content, None);
        assert_eq!(rich.embed, json!({}));
        assert_eq!(rich.components.as_ref(), Some(&components));
        assert_eq!(op.get("components"), Some(&components));
        Ok(())
    }

    async fn response_json(response: Response) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), 4096).await?;
        let value = serde_json::from_slice(&bytes)?;
        Ok((status, value))
    }

    #[tokio::test]
    async fn channel_info_returns_loopback_metadata_without_token(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut params = HashMap::new();
        params.insert("channel_id".to_string(), "42".to_string());
        let response = channel_info(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            HeaderMap::new(),
            Query(params),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(
            body,
            json!({
                "ok": true,
                "channel_id": "42",
                "name": "builds",
                "parent_id": "7",
                "last_message_id": "700",
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn channel_info_keeps_python_not_found_errors() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut channel_params = HashMap::new();
        channel_params.insert("channel_id".to_string(), "404".to_string());
        let channel_response = channel_info(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            HeaderMap::new(),
            Query(channel_params),
        )
        .await;
        let (channel_status, channel_body) = response_json(channel_response).await?;
        assert_eq!(channel_status, 404);
        assert_eq!(channel_body["error"]["message"], "channel 404 not found");

        let mut guild_params = HashMap::new();
        guild_params.insert("guild_id".to_string(), "99".to_string());
        guild_params.insert("channel_id".to_string(), "42".to_string());
        let guild_response = channel_info(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            HeaderMap::new(),
            Query(guild_params),
        )
        .await;
        let (guild_status, guild_body) = response_json(guild_response).await?;
        assert_eq!(guild_status, 404);
        assert_eq!(guild_body["error"]["message"], "guild not found");

        Ok(())
    }

    #[tokio::test]
    async fn channel_info_rejects_non_loopback_without_token_check(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let response = channel_info(
            State(test_state()?),
            peer("10.0.0.5:3456")?,
            HeaderMap::new(),
            Query(HashMap::new()),
        )
        .await;
        let (status, body) = response_json(response).await?;
        assert_eq!(status, 403);
        assert_eq!(body["error"]["code"], "forbidden");
        Ok(())
    }

    #[tokio::test]
    async fn resolve_user_is_authorized_read_without_idempotency(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        let response = resolve_user(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            headers,
            axum::body::Bytes::from_static(br#"{"user_id":42}"#),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["result"]["found"], false);
        Ok(())
    }

    fn reaction_params(channel_id: &str, message_id: &str) -> HashMap<String, String> {
        HashMap::from([
            ("channel_id".to_string(), channel_id.to_string()),
            ("message_id".to_string(), message_id.to_string()),
        ])
    }

    #[tokio::test]
    async fn message_reactions_requires_auth() -> Result<(), Box<dyn std::error::Error>> {
        let response = message_reactions(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            HeaderMap::new(),
            Query(reaction_params("42", "700")),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 401);
        assert_eq!(body["error"]["code"], "unauthorized");
        Ok(())
    }

    #[tokio::test]
    async fn message_reactions_rejects_invalid_query_params(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        let missing_response = message_reactions(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            headers.clone(),
            Query(HashMap::new()),
        )
        .await;
        let (missing_status, missing_body) = response_json(missing_response).await?;
        assert_eq!(missing_status, 400);
        assert_eq!(missing_body["error"]["code"], "bad_request");
        assert_eq!(
            missing_body["error"]["message"],
            "channel_id must be a positive integer"
        );

        let response = message_reactions(
            State(test_state()?),
            peer("127.0.0.1:3456")?,
            headers,
            Query(reaction_params("broken", "700")),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 400);
        assert_eq!(body["error"]["code"], "bad_request");
        assert_eq!(
            body["error"]["message"],
            "channel_id must be a positive integer"
        );
        Ok(())
    }

    #[tokio::test]
    async fn message_reactions_maps_not_found_to_empty_result(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        let response = message_reactions(
            State(test_state_with_reactions(Err(PortError::MessageNotFound))?),
            peer("127.0.0.1:3456")?,
            headers,
            Query(reaction_params("42", "700")),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body, json!({"found": false, "reactions": []}));
        Ok(())
    }

    #[tokio::test]
    async fn message_reactions_returns_unicode_and_custom_emoji(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        let response = message_reactions(
            State(test_state_with_reactions(Ok(vec![
                MessageReaction {
                    emoji: "👍".to_string(),
                    count: 2,
                },
                MessageReaction {
                    emoji: "party:123".to_string(),
                    count: 5,
                },
            ]))?),
            peer("127.0.0.1:3456")?,
            headers,
            Query(reaction_params("42", "700")),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(
            body,
            json!({
                "found": true,
                "reactions": [
                    {"emoji": "👍", "count": 2},
                    {"emoji": "party:123", "count": 5},
                ],
            })
        );
        Ok(())
    }

    #[tokio::test]
    async fn message_reactions_maps_discord_errors_to_bad_gateway(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(crate::TOKEN_HEADER, "secret".parse()?);
        let response = message_reactions(
            State(test_state_with_reactions(Err(PortError::Discord(
                "timeout".to_string(),
            )))?),
            peer("127.0.0.1:3456")?,
            headers,
            Query(reaction_params("42", "700")),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 502);
        assert_eq!(body, json!({"error": "Discord request failed"}));
        Ok(())
    }

    #[tokio::test]
    async fn add_reaction_calls_port_with_valid_payload() -> Result<(), Box<dyn std::error::Error>>
    {
        let (state, port) = reaction_test_state("42")?;
        let response = add_reaction(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("reaction-happy")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":42,"message_id":700,"emoji":"\u2705"}"#,
            ),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(
            *port.add_reaction_calls.lock().expect("reaction calls"),
            vec![(42, 700, "✅".to_string())]
        );
        Ok(())
    }

    #[tokio::test]
    async fn add_reaction_rejects_channel_outside_allowlist_without_calling_port(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, port) = reaction_test_state("41")?;
        let response = add_reaction(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("reaction-forbidden")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":42,"message_id":700,"emoji":"\u2705"}"#,
            ),
        )
        .await;

        let (status, _) = response_json(response).await?;
        assert_eq!(status, 403);
        assert!(port
            .add_reaction_calls
            .lock()
            .expect("reaction calls")
            .is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn add_reaction_rejects_missing_or_invalid_fields(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, port) = reaction_test_state("42")?;
        for (key, body) in [
            (
                "reaction-missing",
                br#"{"channel_id":42,"message_id":700}"#.as_slice(),
            ),
            (
                "reaction-invalid",
                br#"{"channel_id":42,"message_id":0,"emoji":"\u2705"}"#.as_slice(),
            ),
        ] {
            let response = add_reaction(
                State(state.clone()),
                peer("127.0.0.1:3456")?,
                action_headers(key)?,
                axum::body::Bytes::copy_from_slice(body),
            )
            .await;
            let (status, _) = response_json(response).await?;
            assert_eq!(status, 400);
        }
        assert!(port
            .add_reaction_calls
            .lock()
            .expect("reaction calls")
            .is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn add_reaction_is_idempotent() -> Result<(), Box<dyn std::error::Error>> {
        let (state, port) = reaction_test_state("42")?;
        let body = axum::body::Bytes::from_static(
            br#"{"channel_id":42,"message_id":700,"emoji":"\u2705"}"#,
        );

        for _ in 0..2 {
            let response = add_reaction(
                State(state.clone()),
                peer("127.0.0.1:3456")?,
                action_headers("reaction-idempotent")?,
                body.clone(),
            )
            .await;
            let (status, _) = response_json(response).await?;
            assert_eq!(status, 200);
        }
        assert_eq!(
            port.add_reaction_calls
                .lock()
                .expect("reaction calls")
                .len(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_message_ruft_port_mit_channel_message_und_reason(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, port) = delete_message_test_state(Ok(()))?;
        let response = delete_message(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("delete-message-happy")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":"42","message_id":"700","reason":"review retention"}"#,
            ),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body["result"]["already_absent"], false);
        assert_eq!(
            *port
                .delete_message_calls
                .lock()
                .expect("delete message calls"),
            vec![(42, 700, "review retention".to_string())]
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_message_ist_bei_fehlender_nachricht_idempotent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, port) = delete_message_test_state(Err(PortError::MessageNotFound))?;
        let response = delete_message(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("delete-message-absent")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":"42","message_id":"700","reason":"review retention"}"#,
            ),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body["result"]["already_absent"], true);
        assert_eq!(
            port.delete_message_calls
                .lock()
                .expect("delete message calls")
                .len(),
            1
        );
        Ok(())
    }

    #[tokio::test]
    async fn delete_message_ist_bei_fehlendem_kanal_idempotent(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (state, _) = delete_message_test_state(Err(PortError::ChannelNotFound))?;
        let response = delete_message(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("delete-message-channel-absent")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":"42","message_id":"700","reason":"review retention"}"#,
            ),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 200);
        assert_eq!(body["result"]["already_absent"], true);
        Ok(())
    }

    #[tokio::test]
    async fn delete_message_verdeckt_interne_discord_fehler(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const SENTINEL: &str = "INTERNAL_DELETE_SENTINEL";
        let (state, _) = delete_message_test_state(Err(PortError::Discord(SENTINEL.to_string())))?;
        let response = delete_message(
            State(state),
            peer("127.0.0.1:3456")?,
            action_headers("delete-message-discord-error")?,
            axum::body::Bytes::from_static(
                br#"{"channel_id":"42","message_id":"700","reason":"review retention"}"#,
            ),
        )
        .await;

        let (status, body) = response_json(response).await?;
        assert_eq!(status, 502);
        assert!(!body.to_string().contains(SENTINEL));
        Ok(())
    }

    struct FixedTwitchLinks(Result<Vec<crate::TwitchLinkEntry>, String>);

    #[async_trait::async_trait]
    impl crate::TwitchLinkSource for FixedTwitchLinks {
        async fn twitch_links(&self) -> Result<Vec<crate::TwitchLinkEntry>, String> {
            self.0.clone()
        }
    }

    fn twitch_link_source(
        result: Result<Vec<crate::TwitchLinkEntry>, String>,
    ) -> Arc<dyn crate::TwitchLinkSource> {
        Arc::new(FixedTwitchLinks(result))
    }

    #[tokio::test]
    async fn twitch_links_liefert_liste_nur_ueber_loopback() {
        use chrono::TimeZone;
        let updated_at = chrono::Utc
            .with_ymd_and_hms(2026, 10, 1, 20, 0, 0)
            .single()
            .expect("time");
        let source = twitch_link_source(Ok(vec![crate::TwitchLinkEntry {
            discord_id: 662995601738170389,
            twitch_user_id: "123456".to_string(),
            twitch_login: "streamer".to_string(),
            verified: true,
            updated_at,
        }]));

        let remote = peer("10.0.0.5:4000").expect("peer");
        let denied = twitch_links(State(source.clone()), remote, HeaderMap::new()).await;
        assert_eq!(denied.status(), 403);

        // Kein Token noetig (Muster `members`).
        let local = peer("127.0.0.1:4000").expect("peer");
        let response = twitch_links(State(source), local, HeaderMap::new()).await;
        assert_eq!(response.status(), 200);
        let bytes = axum::body::to_bytes(response.into_body(), 10_000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(
            data,
            json!({
                "ok": true,
                "links": [{
                    "discord_id": "662995601738170389",
                    "twitch_user_id": "123456",
                    "twitch_login": "streamer",
                    "verified": true,
                    "updated_at": "2026-10-01T20:00:00.000Z",
                }]
            })
        );
    }

    #[tokio::test]
    async fn twitch_links_leer_und_fehlerfall() {
        let local = peer("127.0.0.1:4000").expect("peer");
        let empty = twitch_links(
            State(twitch_link_source(Ok(vec![]))),
            local,
            HeaderMap::new(),
        )
        .await;
        assert_eq!(empty.status(), 200);
        let bytes = axum::body::to_bytes(empty.into_body(), 10_000)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(data, json!({ "ok": true, "links": [] }));

        let failed = twitch_links(
            State(twitch_link_source(Err("db down".to_string()))),
            local,
            HeaderMap::new(),
        )
        .await;
        assert_eq!(failed.status(), 503);
        let bytes = axum::body::to_bytes(failed.into_body(), 10_000)
            .await
            .expect("body");
        assert!(!String::from_utf8_lossy(&bytes).contains("db down"));
    }
}

/// Authenticated, aggregate-only, member-scoped community directory.
pub async fn community_lobbies(
    State(state): State<SharedBroker>,
    peer: Peer,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let rid = request_id(&headers);
    if let Err(resp) = authorize(&state, &peer, &headers, &rid) {
        return resp;
    }
    let Ok(payload) = json_object(&body) else {
        return bad_request(&rid, "invalid JSON payload");
    };
    let guild_id = match payload::positive_int(&payload, "guild_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    let user_id = match payload::positive_int(&payload, "user_id") {
        Ok(v) => v,
        Err(msg) => return bad_request(&rid, &msg),
    };
    if guild_id != 1289721245281292288 {
        return bad_request(&rid, "unsupported community");
    }
    if let Err(resp) = allowlist_check(&rid, None, "guild", guild_id, &state.guild_allowlist) {
        return resp;
    }
    if !state.port.is_ready().await {
        return respond(
            503,
            error_body(&rid, None, "unavailable", "Discord gateway unavailable"),
        );
    }
    match state.port.community_lobbies(guild_id, user_id).await {
        Ok(mut lobbies) => {
            lobbies.retain(|lobby| {
                lobby.channel_id.parse::<u64>().is_ok_and(|id| {
                    allowlist_check(&rid, None, "channel", id, &state.channel_allowlist).is_ok()
                })
            });
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            respond(
                200,
                success_body(&rid, None, json!({"captured_at": now, "lobbies": lobbies})),
            )
        }
        Err(PortError::MemberNotFound) => respond(
            403,
            error_body(
                &rid,
                None,
                "member_required",
                "Discord membership could not be confirmed",
            ),
        ),
        Err(err) => {
            tracing::warn!(%err, "Community lobby directory unavailable");
            respond(
                503,
                error_body(
                    &rid,
                    None,
                    "unavailable",
                    "Discord lobby directory unavailable",
                ),
            )
        }
    }
}
