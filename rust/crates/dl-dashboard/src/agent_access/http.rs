use std::net::SocketAddr;

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use super::event::{Event, Kind};
use super::{store, Settings, COOKIE_DOMAIN, COOKIE_NAME, SESSION_SECONDS, TOKEN_PREFIX};
use crate::{token, DashboardApp};

const LOGIN_HTML: &str = include_str!("login.html");
const LOGIN_JS: &str = include_str!("login.js");
const LOGIN_CSS: &str = include_str!("login.css");
pub(super) const LOGIN_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
                         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const REDEEM_ROUTE: &str = "/agent-login/redeem";
const SESSION_INVALID: &str = "Die Agenten-Sitzung ist abgelaufen oder ungültig.";
const UNAVAILABLE: &str = "Die Agenten-Sitzung kann gerade nicht geprüft werden.";

#[derive(Debug, Clone, Copy)]
enum Rejection {
    Peer,
    ClientIp,
    Origin,
    Code,
}

impl Rejection {
    fn category(self) -> &'static str {
        match self {
            Self::Peer => "peer",
            Self::ClientIp => "client_ip",
            Self::Origin => "origin",
            Self::Code => "code",
        }
    }
}

#[derive(Deserialize)]
struct Redeem {
    code: String,
}

pub(super) fn router() -> Router<DashboardApp> {
    Router::new()
        .route("/agent-login", get(page))
        .route("/agent-login/app.js", get(script))
        .route("/agent-login/app.css", get(style))
        .route(REDEEM_ROUTE, post(redeem))
        .route("/agent-login/finish", post(finish))
}

async fn page(State(app): State<DashboardApp>) -> Response {
    asset(&app, "text/html; charset=utf-8", LOGIN_HTML)
}

async fn script(State(app): State<DashboardApp>) -> Response {
    asset(&app, "text/javascript; charset=utf-8", LOGIN_JS)
}

async fn style(State(app): State<DashboardApp>) -> Response {
    asset(&app, "text/css; charset=utf-8", LOGIN_CSS)
}

fn asset(app: &DashboardApp, content_type: &'static str, body: &'static str) -> Response {
    if app.cfg().agent_access.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, LOGIN_CSP),
            (header::REFERRER_POLICY, "same-origin"),
        ],
        body,
    )
        .into_response()
}

fn check_request<'a>(
    app: &'a DashboardApp,
    peer: &SocketAddr,
    headers: &HeaderMap,
) -> Result<&'a Settings, Rejection> {
    let settings = app.cfg().agent_access.as_ref();
    if !peer.ip().to_canonical().is_loopback() {
        return Err(Rejection::Peer);
    }
    let settings = settings
        .filter(|settings| super::client_ip(headers).is_some_and(|ip| settings.allows(ip)))
        .ok_or(Rejection::ClientIp)?;
    if !same_origin(headers) {
        return Err(Rejection::Origin);
    }
    Ok(settings)
}

fn same_origin(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::ORIGIN).iter();
    let origin = values.next().and_then(|value| value.to_str().ok());
    origin == Some(super::LOGIN_ORIGIN) && values.next().is_none()
}

fn failure(status: StatusCode, error: &str, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "error": error, "message": message, "detail": message })),
    )
        .into_response()
}

fn invalid() -> Response {
    failure(
        StatusCode::UNAUTHORIZED,
        "agent_session_invalid",
        SESSION_INVALID,
    )
}

fn unavailable() -> Response {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "agent_session_unavailable",
        UNAVAILABLE,
    )
}

async fn reject_redeem(app: &DashboardApp, rejection: Rejection) -> Response {
    if app.cfg().agent_access.is_none() {
        return invalid();
    }
    let mut event = Event::issuer(Kind::RedeemRejected, None, Utc::now());
    event.method = Some("POST".to_string());
    event.route = Some(REDEEM_ROUTE.to_string());
    event.category = Some(rejection.category().to_string());
    if let Err(error) = store::insert_event(app.pool(), &event).await {
        tracing::error!(%error, "agent access rejection not logged");
        return unavailable();
    }
    invalid()
}

async fn redeem(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(rejection) = check_request(&app, &peer, &headers) {
        return reject_redeem(&app, rejection).await;
    }
    let Ok(request) = serde_json::from_slice::<Redeem>(&body) else {
        return reject_redeem(&app, Rejection::Code).await;
    };
    let session_token = format!(
        "{TOKEN_PREFIX}{}",
        token::token_urlsafe(super::SECRET_BYTES)
    );
    let redeemed = store::redeem(
        app.pool(),
        &super::lookup_hash(&request.code),
        &super::lookup_hash(&session_token),
        Utc::now(),
    )
    .await;
    match redeemed {
        Ok(Some(session)) => signed_in(&session_token, &session.target),
        Ok(None) => reject_redeem(&app, Rejection::Code).await,
        Err(error) => {
            tracing::error!(%error, "agent access redemption failed");
            unavailable()
        }
    }
}

fn cookie(value: &str, max_age: i64) -> Option<(HeaderName, HeaderValue)> {
    let cookie = format!(
        "{COOKIE_NAME}={value}; Domain={COOKIE_DOMAIN}; Path=/; HttpOnly; Secure; \
         SameSite=Strict; Max-Age={max_age}"
    );
    HeaderValue::from_str(&cookie)
        .ok()
        .map(|value| (header::SET_COOKIE, value))
}

fn signed_in(session_token: &str, target: &str) -> Response {
    let (Some(cookie), Some(next)) = (
        cookie(session_token, SESSION_SECONDS),
        super::target_url(target),
    ) else {
        return unavailable();
    };
    (
        [cookie],
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "next": next })),
    )
        .into_response()
}

async fn finish(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if check_request(&app, &peer, &headers).is_err() {
        return invalid();
    }
    if let Err(error) = end_cookie_sessions(&app, &headers).await {
        tracing::error!(%error, "agent session not ended");
        return unavailable();
    }
    let mut response = (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true })),
    )
        .into_response();
    if let Some((name, value)) = cookie("", 0) {
        response.headers_mut().insert(name, value);
    }
    response
}

async fn end_cookie_sessions(app: &DashboardApp, headers: &HeaderMap) -> Result<(), sqlx::Error> {
    for value in super::agent_cookies(headers) {
        let hash = super::lookup_hash(&value);
        if let Some(session) = store::find_by_token(app.pool(), &hash).await? {
            store::finish(app.pool(), &session.session_id, Utc::now()).await?;
        }
    }
    Ok(())
}
