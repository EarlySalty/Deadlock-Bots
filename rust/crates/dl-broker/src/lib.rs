//! Master-Broker — localhost-IPC für Discord-Aktionen.
//!
//! API-kompatibel zu `service/master_broker.py` (`/internal/master/v1/*`):
//! gleiche Routen, gleicher Antwort-Envelope
//! `{ok, request_id, idempotency_key, cached, result, error}`, gleiche
//! Fehlertexte, gleiche Idempotenz-Semantik. Konsumenten (Twitch-Bot u. a.)
//! merken beim Cutover nichts.

// Handler geben frühe HTTP-Fehlerantworten als Err(Response) zurück — axum-idiomatisch.
#![allow(clippy::result_large_err)]

pub mod clips;
mod handlers;
mod effect_journal;
mod role_effect;
mod idempotency;
pub mod payload;
pub mod port;
pub mod twitch_invites;

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Map, Value};

pub use idempotency::{IdempotencyConfig, IdempotencyStore};
pub use port::{ChannelInfoPort, DiscordPort, PortError};

pub const TOKEN_HEADER: &str = "X-Internal-Token";
pub const IDEMPOTENCY_HEADER: &str = "X-Idempotency-Key";
pub const REQUEST_ID_HEADER: &str = "X-Request-Id";

// Process configuration is immutable. F20 stays disabled until the actual
// runtime has installed the same exclusive target for its direct writers.
static F20_DIRECT_WRITER_TARGET: std::sync::OnceLock<Option<(u64, u64)>> = std::sync::OnceLock::new();

fn parse_f20_target(value: Option<String>) -> Option<(u64, u64)> {
    let value = value?;
    let (guild, role) = value.split_once(':')?;
    let (guild, role) = (guild.parse::<u64>().ok()?, role.parse::<u64>().ok()?);
    (guild > 0 && role > 0 && guild != role).then_some((guild, role))
}

pub fn initialize_f20_direct_writer_fence(value: Option<String>) -> Result<(), String> {
    let target = parse_f20_target(value);
    if F20_DIRECT_WRITER_TARGET.get_or_init(|| target) != &target {
        return Err("F20 direct writer target cannot change in-process".into());
    }
    Ok(())
}

pub fn direct_role_write_allowed(guild: u64, role: u64) -> bool {
    F20_DIRECT_WRITER_TARGET.get().copied().flatten() != Some((guild, role))
}

/// Allowlist (Channel/Guild/Role) — ENV-Namen wie das Original.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    pub enabled: bool,
    pub ids: HashSet<u64>,
}

impl Allowlist {
    fn from_env(lookup: &impl Fn(&str) -> Option<String>, names: &[&str]) -> Self {
        for name in names {
            if let Some(raw) = lookup(name) {
                let ids: HashSet<u64> = raw
                    .split([',', ';', ' '])
                    .filter_map(|t| t.trim().parse::<u64>().ok())
                    .filter(|v| *v > 0)
                    .collect();
                // Gesetzt (auch leer) → Allowlist aktiv, wie im Original.
                return Self { enabled: true, ids };
            }
        }
        Self::default()
    }

    pub fn permits(&self, value: u64) -> bool {
        !self.enabled || self.ids.contains(&value)
    }
}

pub struct BrokerState {
    pub port: Arc<dyn DiscordPort>,
    pub channel_info: Arc<dyn ChannelInfoPort>,
    pub token: String,
    pub store: IdempotencyStore,
    // Mandatory for production mutations. The memory-only constructor remains
    // for legacy unit tests, never a runtime fallback.
    effect_journal: Option<effect_journal::EffectJournal>,
    pub channel_allowlist: Allowlist,
    pub guild_allowlist: Allowlist,
    pub role_allowlist: Allowlist,
    // An explicit, coordinated ownership cutover for one F20 target. This
    // does not grant an actor permission; it is an additional deny fence.
    f20_exclusive_target: Option<(u64,u64)>,
    pub coaching_wake: Arc<tokio::sync::Notify>,
}

pub type SharedBroker = Arc<BrokerState>;

struct MissingChannelInfoPort;

#[async_trait::async_trait]
impl ChannelInfoPort for MissingChannelInfoPort {
    async fn channel_info(
        &self,
        _guild_id: Option<u64>,
        _channel_id: u64,
    ) -> Result<port::ChannelInfo, PortError> {
        Err(PortError::ChannelNotFound)
    }
}

impl BrokerState {
    /// `token` ist Pflicht (wie im Original: leerer Token = Konstruktionsfehler).
    pub fn new(
        port: Arc<dyn DiscordPort>,
        token: String,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<SharedBroker, String> {
        Self::new_with_channel_info(port, Arc::new(MissingChannelInfoPort), token, lookup)
    }

    /// Wie [`Self::new`], aber mit separatem Read-Port fuer Channel-Metadaten.
    pub fn new_with_channel_info(
        port: Arc<dyn DiscordPort>,
        channel_info: Arc<dyn ChannelInfoPort>,
        token: String,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<SharedBroker, String> {
        Self::new_inner(port, channel_info, token, lookup, None)
    }

    pub fn new_durable_with_channel_info(
        port: Arc<dyn DiscordPort>,
        channel_info: Arc<dyn ChannelInfoPort>,
        token: String,
        lookup: impl Fn(&str) -> Option<String>,
        pool: sqlx::PgPool,
    ) -> Result<SharedBroker, String> {
        Self::new_inner(port, channel_info, token, lookup, Some(effect_journal::EffectJournal::new(pool)))
    }

    fn new_inner(
        port: Arc<dyn DiscordPort>,
        channel_info: Arc<dyn ChannelInfoPort>,
        token: String,
        lookup: impl Fn(&str) -> Option<String>,
        effect_journal: Option<effect_journal::EffectJournal>,
    ) -> Result<SharedBroker, String> {
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err("master broker token must not be empty".to_string());
        }
        Ok(Arc::new(Self {
            port,
            channel_info,
            token,
            store: IdempotencyStore::new(IdempotencyConfig::from_env(&lookup)),
            effect_journal,
            f20_exclusive_target: parse_f20_target(lookup("MASTER_BROKER_F20_EXCLUSIVE_TARGET"))
                .filter(|target| cfg!(test) || F20_DIRECT_WRITER_TARGET.get() == Some(&Some(*target))),
            coaching_wake: Arc::new(tokio::sync::Notify::new()),
            channel_allowlist: Allowlist::from_env(
                &lookup,
                &[
                    "MASTER_BROKER_ALLOWED_CHANNEL_IDS",
                    "MASTER_BROKER_ALLOW_CHANNEL_IDS",
                    "MASTER_BROKER_CHANNEL_ALLOWLIST_IDS",
                ],
            ),
            guild_allowlist: Allowlist::from_env(
                &lookup,
                &[
                    "MASTER_BROKER_ALLOWED_GUILD_IDS",
                    "MASTER_BROKER_ALLOW_GUILD_IDS",
                    "MASTER_BROKER_GUILD_ALLOWLIST_IDS",
                ],
            ),
            role_allowlist: Allowlist::from_env(
                &lookup,
                &[
                    "MASTER_BROKER_ALLOWED_ROLE_IDS",
                    "MASTER_BROKER_ALLOW_ROLE_IDS",
                    "MASTER_BROKER_ROLE_ALLOWLIST_IDS",
                ],
            ),
        }))
    }
}

pub fn router(state: SharedBroker) -> Router {
    Router::new()
        .route("/internal/master/v1/health", get(handlers::health))
        .route(
            "/internal/master/v1/discord/roles",
            get(handlers::list_roles),
        )
        .route(
            "/internal/master/v1/discord/role-members",
            get(handlers::role_members),
        )
        .route(
            "/internal/master/v1/discord/channel-info",
            get(handlers::channel_info),
        )
        .route(
            "/internal/master/v1/discord/message-reactions",
            get(handlers::message_reactions),
        )
        .route(
            "/internal/master/v1/discord/member-access",
            get(handlers::member_access),
        )
        .route(
            "/internal/master/v1/discord/member-present",
            get(handlers::member_present),
        )
        .route(
            "/internal/master/v1/discord/resolve-names",
            get(handlers::resolve_names),
        )
        .route(
            "/internal/master/v1/discord/resolve-user",
            post(handlers::resolve_user),
        )
        .route(
            "/internal/master/v1/discord/members",
            get(handlers::members),
        )
        .route(
            "/internal/master/v1/discord/guild-stats",
            get(handlers::guild_stats),
        )
        .route(
            "/internal/master/v1/discord/send-message",
            post(handlers::send_message),
        )
        .route(
            "/internal/master/v1/discord/send-message/receipt",
            post(handlers::send_message_receipt),
        )
        .route(
            "/internal/master/v1/discord/create-channel",
            post(handlers::create_channel),
        )
        .route(
            "/internal/master/v1/discord/delete-channel",
            post(handlers::delete_channel),
        )
        .route(
            "/internal/master/v1/discord/delete-message",
            post(handlers::delete_message),
        )
        .route(
            "/internal/master/v1/discord/send-rich-message",
            post(handlers::send_rich_message),
        )
        .route(
            "/internal/master/v1/discord/edit-rich-message",
            post(handlers::edit_rich_message),
        )
        .route(
            "/internal/master/v1/discord/member/add-role",
            post(handlers::add_role),
        )
        .route(
            "/internal/master/v1/discord/member/remove-role",
            post(handlers::remove_role),
        )
        .route(
            "/internal/master/v1/discord/member/remove-role/exact-v1",
            post(handlers::remove_role_exact),
        )
        .route(
            "/internal/master/v1/discord/member/remove-role/exact-v1/receipt",
            post(handlers::remove_role_exact_receipt),
        )
        .route(
            "/internal/master/v1/discord/role/create",
            post(handlers::create_role),
        )
        .route(
            "/internal/master/v1/discord/member/move-voice",
            post(handlers::move_voice),
        )
        .route(
            "/internal/master/v1/discord/community-lobbies",
            post(handlers::community_lobbies),
        )
        .route(
            "/internal/master/v1/discord/streamer-voice-invite",
            post(handlers::streamer_voice_invite),
        )
        .route(
            "/internal/master/v1/discord/voice-channel/members",
            post(handlers::voice_members),
        )
        .route(
            "/internal/master/v1/discord/create-invite",
            post(handlers::create_invite),
        )
        .route(
            "/internal/master/v1/discord/send-dm",
            post(handlers::send_dm),
        )
        .route(
            "/internal/master/v1/discord/add-reaction",
            post(handlers::add_reaction),
        )
        .route(
            "/internal/master/v1/coaching/notifications-nudge",
            post(handlers::coaching_notifications_nudge),
        )
        .with_state(state)
}

// ── Twitch-Verknuepfungen (core.discord_platform_connections) ─────────────

/// Eine gespeicherte Twitch-Verknuepfung, wie `twitch-links` sie ausliefert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TwitchLinkEntry {
    pub discord_id: u64,
    pub twitch_user_id: String,
    pub twitch_login: String,
    pub verified: bool,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

/// Lesequelle fuer `GET /internal/master/v1/discord/twitch-links`. Der Broker
/// selbst hat keine Datenbank; dl-bot reicht die zentrale DB herein.
#[async_trait::async_trait]
pub trait TwitchLinkSource: Send + Sync {
    async fn twitch_links(&self) -> Result<Vec<TwitchLinkEntry>, String>;
}

/// Router fuer `GET /internal/master/v1/discord/twitch-links`: loopback-only,
/// ohne Token wie `members`; Antwort `{ok, links:[{discord_id, twitch_user_id,
/// twitch_login, verified, updated_at}]}`, nur Plattform `twitch`.
pub fn twitch_links_router(source: Arc<dyn TwitchLinkSource>) -> Router {
    Router::new()
        .route(
            "/internal/master/v1/discord/twitch-links",
            get(handlers::twitch_links),
        )
        .with_state(source)
}

// ── Envelope + Auth ────────────────────────────────────────────────────────

pub(crate) fn random_request_id() -> String {
    hex::encode(rand::random::<[u8; 8]>())
}

pub(crate) fn request_id(headers: &HeaderMap) -> String {
    let candidate = headers
        .get(REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .trim();
    if !candidate.is_empty() && !candidate.contains(['\r', '\n']) {
        candidate.chars().take(128).collect()
    } else {
        random_request_id()
    }
}

pub(crate) fn error_body(
    request_id: &str,
    idempotency_key: Option<&str>,
    code: &str,
    message: &str,
) -> Value {
    json!({
        "ok": false,
        "request_id": request_id,
        "idempotency_key": idempotency_key,
        "cached": false,
        "result": null,
        "error": {"code": code, "message": message},
    })
}

pub(crate) fn success_body(
    request_id: &str,
    idempotency_key: Option<&str>,
    result: Value,
) -> Value {
    json!({
        "ok": true,
        "request_id": request_id,
        "idempotency_key": idempotency_key,
        "cached": false,
        "result": result,
        "error": null,
    })
}

pub(crate) fn respond(status: u16, body: Value) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(body),
    )
        .into_response()
}

/// Konstante-Zeit-Vergleich (wie secrets.compare_digest; Längen-Leak ok).
fn constant_time_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Loopback + Token — exakt wie `_authorize` (403 forbidden / 401 unauthorized).
pub(crate) fn authorize(
    state: &BrokerState,
    peer: &ConnectInfo<std::net::SocketAddr>,
    headers: &HeaderMap,
    rid: &str,
) -> Result<(), Response> {
    if !peer.0.ip().is_loopback() {
        tracing::warn!(peer = %peer.0, "Broker: Nicht-Loopback-Anfrage abgelehnt");
        return Err(respond(
            403,
            error_body(rid, None, "forbidden", "loopback requests only"),
        ));
    }
    let presented = headers
        .get(TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .trim();
    if presented.is_empty() || !constant_time_eq(presented, &state.token) {
        tracing::warn!(peer = %peer.0, "Broker: ungültiger Token abgelehnt");
        return Err(respond(
            401,
            error_body(
                rid,
                None,
                "unauthorized",
                &format!("missing or invalid {TOKEN_HEADER}"),
            ),
        ));
    }
    Ok(())
}

/// Nur-Loopback-Check für die Diagnose-Routen (kein Token).
pub(crate) fn require_loopback(
    peer: &ConnectInfo<std::net::SocketAddr>,
    rid: &str,
) -> Result<(), Response> {
    if peer.0.ip().is_loopback() {
        Ok(())
    } else {
        Err(respond(
            403,
            error_body(rid, None, "forbidden", "loopback requests only"),
        ))
    }
}

/// Kanonischer Payload-Hash. Nur prozess-intern relevant (Konflikt-Erkennung
/// bei Key-Wiederverwendung) — muss NICHT byte-gleich zu Pythons
/// `json.dumps(ensure_ascii=True, …)` sein.
pub(crate) fn payload_hash(payload: &Map<String, Value>) -> String {
    use sha2::Digest;
    let sorted: std::collections::BTreeMap<&String, &Value> = payload.iter().collect();
    let encoded = serde_json::to_string(&sorted).unwrap_or_default();
    hex::encode(sha2::Sha256::digest(encoded.as_bytes()))
}

/// Runtime durable path. Never persist or replay raw results (some contain
/// bearer invites); caller must reconcile confirmed/unknown outcomes using the
/// original operation identity, not create another key.
async fn run_durable_effect<F, Fut>(
    journal: &effect_journal::EffectJournal,
    rid: &str,
    action: &str,
    idem_key: &str,
    hash: &str,
    operation: F,
) -> Response
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = (u16, Value)>,
{
    use effect_journal::Admission;
    let permit = match journal.begin(action, idem_key, hash).await {
        Ok(Admission::Execute(permit)) => permit,
        Ok(Admission::Confirmed) => return respond(409, error_body(rid, Some(idem_key), "idempotency_effect_confirmed", "effect already recorded; reconcile the original operation")),
        Ok(Admission::Unknown) => return respond(409, error_body(rid, Some(idem_key), "idempotency_outcome_unknown", "prior execution may have taken effect; reconciliation required")),
        Ok(Admission::Conflict) => return respond(409, error_body(rid, Some(idem_key), "idempotency_conflict", "idempotency key already used with different payload")),
        Err(_) => return respond(503, error_body(rid, Some(idem_key), "effect_journal_unavailable", "cannot establish durable effect admission")),
    };
    let (status, body) = operation().await;
    // Do not confirm or expose a result until its receipt has been committed.
    if !matches!(journal.settle(permit, status, &body).await, Ok(true)) {
        return respond(503, error_body(rid, Some(idem_key), "idempotency_outcome_unknown", "effect receipt could not be confirmed; reconcile the original operation"));
    }
    if action == "discord.send_message" && (200..300).contains(&status)
        && (body["ok"].as_bool() != Some(true) || body.pointer("/result/message_id").and_then(Value::as_i64).is_none_or(|id| id <= 0)) {
        return respond(503,error_body(rid,Some(idem_key),"idempotency_outcome_unknown","message receipt not confirmed"));
    }
    respond(status, body)
}

/// Idempotenz-Rahmen wie `_run_idempotent_action`.
pub(crate) async fn run_idempotent<F, Fut>(
    state: &BrokerState,
    rid: &str,
    action: &str,
    idem_key: &str,
    hash: &str,
    operation: F,
) -> Response
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = (u16, Value)>,
{
    if let Some(journal) = &state.effect_journal {
        return run_durable_effect(journal, rid, action, idem_key, hash, operation).await;
    }
    // Production must not run a mutation on a process-local journal.
    if !cfg!(test) {
        return respond(503, error_body(rid, Some(idem_key), "effect_journal_unavailable", "durable effect admission is required"));
    }
    use idempotency::Decision;

    let decision = match state.store.begin(action, idem_key, hash).await {
        Ok(d) => d,
        Err(message) => {
            return respond(
                409,
                error_body(rid, Some(idem_key), "idempotency_conflict", &message),
            );
        }
    };

    match decision {
        Decision::Uncertain => respond(
            409,
            error_body(rid, Some(idem_key), "idempotency_outcome_unknown", "prior execution may have taken effect; reconciliation required"),
        ),
        Decision::Capacity => respond(
            503,
            error_body(rid, Some(idem_key), "idempotency_capacity", "cannot safely retain another execution"),
        ),
        Decision::Cached(status, mut body) => {
            if let Some(obj) = body.as_object_mut() {
                obj.insert("cached".to_string(), json!(true));
            }
            respond(status, body)
        }
        Decision::Pending(mut rx) => {
            let waited = tokio::time::timeout(state.store.waiter_timeout(), async {
                loop {
                    if let Some(result) = rx.borrow().clone() {
                        return result;
                    }
                    if rx.changed().await.is_err() {
                        return (
                            500,
                            error_body(
                                rid,
                                Some(idem_key),
                                "internal_error",
                                "failed to await idempotent result",
                            ),
                        );
                    }
                }
            })
            .await;
            match waited {
                Ok((status, mut body)) => {
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("cached".to_string(), json!(true));
                    }
                    respond(status, body)
                }
                Err(_) => respond(
                    504,
                    error_body(
                        rid,
                        Some(idem_key),
                        "idempotency_wait_timeout",
                        "idempotent operation is still pending; retry later",
                    ),
                ),
            }
        }
        Decision::Execute(permit) => {
            let (status, body) = operation().await;
            let cache = body.get("ok").and_then(Value::as_bool).unwrap_or(false)
                && (200..300).contains(&status);
            if !state.store.settle(permit, status, &body, cache).await {
                return respond(
                    500,
                    error_body(
                        rid,
                        Some(idem_key),
                        "idempotency_expired",
                        "execution generation expired; external outcome may require reconciliation",
                    ),
                );
            }
            respond(status, body)
        }
    }
}
