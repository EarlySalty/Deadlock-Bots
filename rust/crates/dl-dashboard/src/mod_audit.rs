use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::authority::Moderation;
use crate::error_page::ErrorPage;
use crate::web::{
    login_href, misconfigured_page, redirect, session_check_failed_page, DashboardApp,
};
use dl_webcore::agent_access;

pub(crate) const PAGE_PATH: &str = "/admin/mod-audit/";

const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";

pub(crate) async fn add_slash() -> Response {
    redirect(PAGE_PATH, None)
}

pub(crate) async fn page(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    serve(&app, &headers, "index.html", HTML).await
}

pub(crate) async fn script(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    serve(&app, &headers, "app.js", JAVASCRIPT).await
}

pub(crate) async fn report(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    serve(&app, &headers, "report.js", JAVASCRIPT).await
}

async fn serve(
    app: &DashboardApp,
    headers: &HeaderMap,
    file: &'static str,
    content_type: &'static str,
) -> Response {
    if let Err(refusal) = admit(app, headers).await {
        return refusal;
    }
    let Some(dir) = app.cfg().mod_audit_dir.as_deref() else {
        return unavailable();
    };
    match tokio::fs::read(dir.join(file)).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
                (HeaderName::from_static("x-robots-tag"), "noindex"),
            ],
            bytes,
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, file, "Mod-Audit-Datei nicht lesbar");
            unavailable()
        }
    }
}

async fn admit(app: &DashboardApp, headers: &HeaderMap) -> Result<(), Response> {
    if agent_access::current().is_some() {
        return Err(refused());
    }
    if app.cfg().auth_misconfigured() {
        return Err(misconfigured_page(PAGE_PATH));
    }
    if !app.cfg().auth_enforced() {
        return Err(refused());
    }
    let Ok(session) = app.session_from_headers(headers).await else {
        return Err(session_check_failed_page(PAGE_PATH));
    };
    let Some(session) = session else {
        return Err(redirect(&login_href(app.cfg(), PAGE_PATH), None));
    };
    match app.moderation(session.user_id).await {
        Moderation::Granted => Ok(()),
        Moderation::Refused => {
            tracing::warn!(user_id = session.user_id, "AUDIT mod audit access denied");
            Err(refused())
        }
        Moderation::Unknown => Err(unchecked()),
    }
}

fn refused() -> Response {
    ErrorPage {
        status: 403,
        heading: "Nur für die Moderation",
        message: "Diese Seite ist nur für den Betreiber, Server-Admins und Moderatoren.",
        way_label: "Zum Dashboard",
        way_href: "/admin",
    }
    .into_response()
}

fn unchecked() -> Response {
    ErrorPage {
        status: 503,
        heading: "Rolle nicht prüfbar",
        message: "Deine Rolle konnte gerade nicht geprüft werden. \
                  Bitte versuche es in ein paar Minuten erneut.",
        way_label: "Erneut versuchen",
        way_href: PAGE_PATH,
    }
    .into_response()
}

fn unavailable() -> Response {
    ErrorPage {
        status: 404,
        heading: "Bericht nicht verfügbar",
        message: "Der Bericht ist gerade nicht abrufbar.",
        way_label: "Zum Dashboard",
        way_href: "/admin",
    }
    .into_response()
}
