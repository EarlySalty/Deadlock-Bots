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

use super::event::{Kind, ISSUER};
use super::rejections::RejectionRecord;
use super::{store, Settings, COOKIE_DOMAIN, COOKIE_NAME, SESSION_SECONDS, TOKEN_PREFIX};
use crate::{token, DashboardApp};

const LOGIN_HTML: &str = include_str!("login.html");
const LOGIN_JS: &str = include_str!("login.js");
const LOGIN_CSS: &str = include_str!("login.css");
pub(super) const LOGIN_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
                         connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const REDEEM_ROUTE: &str = "/agent-login/redeem";
const FINISH_ROUTE: &str = "/agent-login/finish";

const LINK_INVALID: &str =
    "Dieser Anmeldelink ist ungültig, abgelaufen oder schon benutzt. Fordere einen neuen Link an.";
const ADDRESS_NOT_ALLOWED_REDEEM: &str =
    "Diese Adresse ist für den Agentenzugang nicht freigegeben. Der Anmeldelink wurde nicht \
     verbraucht; ein neuer Link hilft hier nicht.";
const ADDRESS_NOT_ALLOWED_FINISH: &str =
    "Das Sitzungs-Cookie wurde in diesem Browser entfernt, aber von dieser Adresse kann die \
     Sitzung auf dem Server nicht beendet werden. Sie endet dort nach höchstens 45 Minuten \
     automatisch.";
const ADDRESS_NOT_ALLOWED_FINISH_NO_COOKIE: &str =
    "Diese Adresse ist für den Agentenzugang nicht freigegeben.";
const ORIGIN_NOT_ALLOWED_REDEEM: &str =
    "Die Anmeldung muss direkt über diese Anmeldeseite gestartet werden.";
const ORIGIN_NOT_ALLOWED_FINISH: &str =
    "Diese Anfrage stammt nicht von dieser Seite und wurde abgelehnt.";
const ACCESS_OFF: &str =
    "Der Agentenzugang ist auf diesem Server nicht eingerichtet. Falls in diesem Browser noch \
     eine Agenten-Sitzung aktiv ist, kannst du sie hier beenden.";
const UNAVAILABLE: &str = "Die Agenten-Sitzung kann gerade nicht geprüft werden.";
const SESSION_ENDED: &str = "In diesem Browser läuft jetzt keine Agenten-Sitzung mehr.";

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
        .route(FINISH_ROUTE, post(finish))
}

async fn page(State(app): State<DashboardApp>) -> Response {
    let body = if app.cfg().agent_access.is_some() {
        LOGIN_HTML.to_string()
    } else {
        LOGIN_HTML.replace("data-agent-access=\"on\"", "data-agent-access=\"off\"")
    };
    asset("text/html; charset=utf-8", body)
}

async fn script() -> Response {
    asset("text/javascript; charset=utf-8", LOGIN_JS)
}

async fn style() -> Response {
    asset("text/css; charset=utf-8", LOGIN_CSS)
}

fn asset(content_type: &'static str, body: impl IntoResponse) -> Response {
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

fn check_redeem<'a>(
    app: &'a DashboardApp,
    peer: &SocketAddr,
    headers: &HeaderMap,
) -> Result<&'a Settings, RedeemCheckError> {
    if !peer.ip().to_canonical().is_loopback() {
        return Err(RedeemCheckError::Rejected(Rejection::Peer));
    }
    let Some(settings) = app.cfg().agent_access.as_ref() else {
        return Err(RedeemCheckError::FeatureOff);
    };
    if !super::client_ip(headers).is_some_and(|ip| settings.allows(ip)) {
        return Err(RedeemCheckError::Rejected(Rejection::ClientIp));
    }
    if !same_origin(headers) {
        return Err(RedeemCheckError::Rejected(Rejection::Origin));
    }
    Ok(settings)
}

enum RedeemCheckError {
    FeatureOff,
    Rejected(Rejection),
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

fn unavailable() -> Response {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "agent_session_unavailable",
        UNAVAILABLE,
    )
}

fn feature_off() -> Response {
    failure(
        StatusCode::SERVICE_UNAVAILABLE,
        "agent_access_off",
        ACCESS_OFF,
    )
}

fn redeem_failure(rejection: Rejection) -> Response {
    match rejection {
        Rejection::Peer | Rejection::ClientIp => failure(
            StatusCode::FORBIDDEN,
            "agent_address_not_allowed",
            ADDRESS_NOT_ALLOWED_REDEEM,
        ),
        Rejection::Origin => failure(
            StatusCode::FORBIDDEN,
            "agent_origin_not_allowed",
            ORIGIN_NOT_ALLOWED_REDEEM,
        ),
        Rejection::Code => failure(
            StatusCode::UNAUTHORIZED,
            "agent_session_invalid",
            LINK_INVALID,
        ),
    }
}

async fn record_http_rejection(
    app: &DashboardApp,
    route: &'static str,
    rejection: Rejection,
) -> Result<(), sqlx::Error> {
    if app.cfg().agent_access.is_none() {
        return Ok(());
    }
    let now = Utc::now();
    app.agent_rejections()
        .record(
            app.pool(),
            RejectionRecord {
                event_id: None,
                kind: Kind::RedeemRejected,
                service: ISSUER,
                method: Some("POST".to_string()),
                route: Some(route.to_string()),
                reason: rejection.category().to_string(),
                session_id: None,
                agent_label: None,
                occurrences: 1,
                at: now,
            },
            now,
        )
        .await
}

async fn reject_redeem(app: &DashboardApp, rejection: Rejection) -> Response {
    if let Err(error) = record_http_rejection(app, REDEEM_ROUTE, rejection).await {
        tracing::error!(%error, "agent access rejection not logged");
        return unavailable();
    }
    redeem_failure(rejection)
}

async fn redeem(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match check_redeem(&app, &peer, &headers) {
        Ok(_settings) => {}
        Err(RedeemCheckError::FeatureOff) => return feature_off(),
        Err(RedeemCheckError::Rejected(rejection)) => {
            return reject_redeem(&app, rejection).await;
        }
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

fn clear_cookie(response: &mut Response) {
    if let Some((name, value)) = cookie("", 0) {
        response.headers_mut().insert(name, value);
    }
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
    if !same_origin(&headers) {
        if let Err(error) = record_http_rejection(&app, FINISH_ROUTE, Rejection::Origin).await {
            tracing::error!(%error, "agent access finish rejection not logged");
        }
        return failure(
            StatusCode::FORBIDDEN,
            "agent_origin_not_allowed",
            ORIGIN_NOT_ALLOWED_FINISH,
        );
    }

    let address_rejection = if !peer.ip().to_canonical().is_loopback() {
        Some(Rejection::Peer)
    } else if let Some(settings) = app.cfg().agent_access.as_ref() {
        (!super::client_ip(&headers).is_some_and(|ip| settings.allows(ip)))
            .then_some(Rejection::ClientIp)
    } else {
        None
    };

    if let Some(rejection) = address_rejection {
        if let Err(error) = record_http_rejection(&app, FINISH_ROUTE, rejection).await {
            tracing::error!(%error, "agent access finish rejection not logged");
        }
        let cookies = super::agent_cookies(&headers);
        let has_agent_cookie = cookies.iter().any(|value| !value.is_empty());
        let message = if has_agent_cookie {
            ADDRESS_NOT_ALLOWED_FINISH
        } else {
            ADDRESS_NOT_ALLOWED_FINISH_NO_COOKIE
        };
        let mut response = failure(StatusCode::FORBIDDEN, "agent_address_not_allowed", message);
        if !cookies.is_empty() {
            clear_cookie(&mut response);
        }
        return response;
    }

    if let Err(error) = end_cookie_sessions(&app, &headers).await {
        tracing::error!(%error, "agent session not ended");
        return unavailable();
    }
    let mut response = (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({ "ok": true, "message": SESSION_ENDED })),
    )
        .into_response();
    clear_cookie(&mut response);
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
