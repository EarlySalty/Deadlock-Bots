use std::collections::BTreeMap;
use std::net::SocketAddr;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use super::event::{Event, Kind, ISSUER};
use super::rejections::RejectionRecord;
use super::store::{self, EndReason, Session};
use super::{Settings, TOKEN_PREFIX};
use crate::web::{guard_any, guard_twitch};
use crate::DashboardApp;

const MAX_STATUS_IDS: usize = 200;
const MAX_EVENTS: usize = 500;
const DEFAULT_PAGE: i64 = 50;
const MAX_PAGE: i64 = 200;
const MAX_ACTOR_CHARS: usize = 100;
const MAX_METHOD_CHARS: usize = 16;
const MAX_CATEGORY_CHARS: usize = 64;
const MAX_ROUTE_CHARS: usize = 200;

#[derive(Deserialize)]
struct Validate {
    token: String,
    client_ip: String,
    service: String,
}

#[derive(Deserialize)]
struct Status {
    session_ids: Vec<String>,
}

#[derive(Deserialize)]
struct Batch {
    service: String,
    events: Vec<Value>,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    before: Option<i64>,
    #[serde(default)]
    session_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Status,
    Disable,
    Enable,
}

#[derive(Deserialize)]
struct SwitchRequest {
    action: Action,
    #[serde(default)]
    actor: Option<String>,
}

pub(super) fn router() -> Router<DashboardApp> {
    Router::new()
        .route("/internal/agent/v1/validate", post(validate))
        .route("/internal/agent/v1/session-status", post(session_status))
        .route("/internal/agent/v1/events", post(events))
        .route("/internal/agent/v1/events/list", post(list_events))
        .route("/internal/agent/v1/switch", post(switch))
}

fn answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn ok(body: Value) -> Response {
    answer(StatusCode::OK, body)
}

fn bad_request() -> Response {
    answer(
        StatusCode::BAD_REQUEST,
        json!({ "error": "invalid_request", "message": "Die Anfrage ist ungültig." }),
    )
}

fn store_failed(error: sqlx::Error) -> Response {
    tracing::error!(%error, "agent access store failed");
    answer(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "agent_session_unavailable",
            "message": "Die Agenten-Sitzung kann gerade nicht geprüft werden."
        }),
    )
}

fn parse<T: DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|_| bad_request())
}

async fn validate(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = guard_any(&app, &peer, &headers) {
        return response;
    }
    let request: Validate = match parse(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let Some(settings) = app.cfg().agent_access.as_ref() else {
        return ok(json!({ "active": false, "reason": "disabled" }));
    };
    check_session(&app, settings, &request)
        .await
        .unwrap_or_else(store_failed)
}

async fn check_session(
    app: &DashboardApp,
    settings: &Settings,
    request: &Validate,
) -> Result<Response, sqlx::Error> {
    let session = if request.token.starts_with(TOKEN_PREFIX) {
        store::find_by_token(app.pool(), &super::lookup_hash(&request.token)).await?
    } else {
        None
    };
    let Some(session) = session else {
        return rejected(app, request, None, "unknown").await;
    };
    let enabled = store::switch(app.pool()).await?.enabled;
    match rejection(settings, &session, enabled, request) {
        Some(reason) => rejected(app, request, Some(&session), reason).await,
        None => Ok(ok(json!({
            "active": true,
            "session_id": session.session_id,
            "label": session.label,
            "issued_at": session.redeemed_at,
            "expires_at": session.expires_at,
            "identity": settings.identity,
        }))),
    }
}

fn rejection(
    settings: &Settings,
    session: &Session,
    enabled: bool,
    request: &Validate,
) -> Option<&'static str> {
    if !enabled {
        return Some("killed");
    }
    match session.end_reason(Utc::now()) {
        Some(EndReason::Killed) => return Some("killed"),
        Some(EndReason::Expired) => return Some("expired"),
        Some(EndReason::Finished) => return Some("ended"),
        None => {}
    }
    if !super::parse_ip(&request.client_ip).is_some_and(|ip| settings.allows(ip)) {
        return Some("wrong_ip");
    }
    if !settings.service_enabled(&request.service) {
        return Some("service_not_enabled");
    }
    None
}

async fn rejected(
    app: &DashboardApp,
    request: &Validate,
    session: Option<&Session>,
    reason: &'static str,
) -> Result<Response, sqlx::Error> {
    let now = Utc::now();
    let service = super::known_service(&request.service).unwrap_or(ISSUER);
    app.agent_rejections()
        .record(
            app.pool(),
            RejectionRecord {
                event_id: None,
                kind: Kind::ValidateRejected,
                service,
                method: None,
                route: None,
                reason: reason.to_string(),
                session_id: session.map(|session| session.session_id.clone()),
                agent_label: session.map(|session| session.label.clone()),
                occurrences: 1,
                at: now,
            },
            now,
        )
        .await?;
    Ok(ok(json!({ "active": false, "reason": reason })))
}

async fn session_status(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = guard_any(&app, &peer, &headers) {
        return response;
    }
    let request: Status = match parse(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    if request.session_ids.len() > MAX_STATUS_IDS {
        return bad_request();
    }
    statuses(&app, &request.session_ids)
        .await
        .unwrap_or_else(store_failed)
}

async fn statuses(app: &DashboardApp, ids: &[String]) -> Result<Response, sqlx::Error> {
    let sessions = store::find_many(app.pool(), ids).await?;
    let enabled = app.cfg().agent_access.is_some() && store::switch(app.pool()).await?.enabled;
    let now = Utc::now();
    let statuses: Vec<Value> = ids
        .iter()
        .map(|id| {
            let session = sessions.iter().find(|session| &session.session_id == id);
            let end_reason = session.and_then(|session| session.end_reason(now));
            let active = enabled
                && end_reason.is_none()
                && session.is_some_and(|session| session.redeemed_at.is_some());
            json!({
                "session_id": id,
                "active": active,
                "expires_at": session.and_then(|session| session.expires_at),
                "end_reason": end_reason.map(EndReason::as_str),
            })
        })
        .collect();
    Ok(ok(json!({ "sessions": statuses })))
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}

fn bounded_field(value: Option<&str>, max_chars: usize, forbid_query: bool) -> bool {
    let Some(text) = value else {
        return true;
    };
    let len = text.chars().count();
    len <= max_chars
        && !text.chars().any(char::is_control)
        && (!forbid_query || !text.contains('?'))
}

fn service_event(mut raw: Value, service: &str) -> Option<Event> {
    raw.as_object_mut()?
        .insert("service".to_string(), Value::String(service.to_string()));
    let mut event: Event = serde_json::from_value(raw).ok()?;
    event.event_id = uuid::Uuid::parse_str(&event.event_id).ok()?.to_string();
    let session_id_valid = event.session_id.as_deref().is_some_and(is_uuid);
    let occurrences_valid =
        event.occurrences >= 1 && (event.kind == Kind::Reject || event.occurrences == 1);
    let reject_fields_valid = event.kind != Kind::Reject
        || (bounded_field(event.method.as_deref(), MAX_METHOD_CHARS, false)
            && bounded_field(event.category.as_deref(), MAX_CATEGORY_CHARS, false)
            && bounded_field(event.route.as_deref(), MAX_ROUTE_CHARS, true));
    (event.kind.sent_by_services() && session_id_valid && occurrences_valid && reject_fields_valid)
        .then_some(event)
}

async fn events(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = guard_any(&app, &peer, &headers) {
        return response;
    }
    let batch: Batch = match parse(&body) {
        Ok(batch) => batch,
        Err(response) => return response,
    };
    let Some(service) = super::known_service(&batch.service) else {
        return bad_request();
    };
    if batch.events.len() > MAX_EVENTS {
        return bad_request();
    }
    let events: Option<Vec<Event>> = batch
        .events
        .into_iter()
        .map(|raw| service_event(raw, service))
        .collect();
    let Some(events) = events else {
        return bad_request();
    };
    let total = events.len();
    let ids: Vec<String> = events
        .iter()
        .filter_map(|event| event.session_id.clone())
        .collect();
    let labels: BTreeMap<String, String> = match store::find_many(app.pool(), &ids).await {
        Ok(sessions) => sessions
            .into_iter()
            .map(|session| (session.session_id, session.label))
            .collect(),
        Err(error) => return store_failed(error),
    };
    let mut durable = Vec::new();
    let mut rejects = Vec::new();
    for event in events {
        if event.kind == Kind::Reject {
            let Some(session_id) = event.session_id.as_deref() else {
                return bad_request();
            };
            if !labels.contains_key(session_id) {
                return bad_request();
            }
            rejects.push(event);
        } else {
            durable.push(event);
        }
    }
    if !durable.is_empty() {
        if let Err(error) = store::insert_service_events(app.pool(), &durable, &labels).await {
            return store_failed(error);
        }
    }
    let now = Utc::now();
    for event in rejects {
        let label = event
            .session_id
            .as_ref()
            .and_then(|id| labels.get(id).cloned());
        let record = RejectionRecord {
            event_id: Some(event.event_id),
            kind: Kind::Reject,
            service,
            method: event
                .method
                .map(|method| method.trim().to_ascii_uppercase())
                .filter(|value| !value.is_empty()),
            route: event
                .route
                .map(|route| route.trim().to_string())
                .filter(|value| !value.is_empty()),
            reason: event
                .category
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_string(),
            session_id: event.session_id,
            agent_label: label,
            occurrences: event.occurrences,
            at: event.at,
        };
        if let Err(error) = app.agent_rejections().record(app.pool(), record, now).await {
            return store_failed(error);
        }
    }
    ok(json!({ "accepted": total }))
}

async fn list_events(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = guard_twitch(&app, &peer, &headers) {
        return response;
    }
    let page: Page = match parse(&body) {
        Ok(page) => page,
        Err(response) => return response,
    };
    let limit = page.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE);
    let listed = store::list_events(app.pool(), limit, page.before, page.session_id.as_deref());
    match listed.await {
        Ok((events, next_before)) => ok(json!({ "events": events, "next_before": next_before })),
        Err(error) => store_failed(error),
    }
}

async fn switch(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = guard_twitch(&app, &peer, &headers) {
        return response;
    }
    let request: SwitchRequest = match parse(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let enabled = match request.action {
        Action::Status => None,
        Action::Disable => Some(false),
        Action::Enable => Some(true),
    };
    let state = match enabled {
        None => store::switch(app.pool()).await,
        Some(enabled) => {
            let actor = request.actor.as_deref().map(str::trim).unwrap_or_default();
            if actor.is_empty() || actor.chars().count() > MAX_ACTOR_CHARS {
                return bad_request();
            }
            store::set_switch(app.pool(), enabled, actor, Utc::now()).await
        }
    };
    match state {
        Ok(state) => ok(json!(state)),
        Err(error) => store_failed(error),
    }
}
