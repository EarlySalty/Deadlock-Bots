use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use dl_webcore::dashboard::{
    attempt_cookie_name, generate_browser_token, is_attempt_cookie_name, is_browser_token,
    ConsumeError, MAX_BROWSER_TOKENS,
};
use dl_webcore::redirect::sanitize_local_redirect;
use serde_json::{json, Value};

use crate::{
    cookie_pairs, SharedApp, DEFAULT_REDIRECT, PRE_AUTH_COOKIE, PRE_AUTH_TTL, SESSION_COOKIE,
    SESSION_TTL,
};

type Params = Query<HashMap<String, String>>;

const LOGIN_PAGE_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct AttemptCookie {
    cookie_name: String,
    state_id: String,
    browser_token: String,
    redirect: String,
    iat: i64,
}

fn sanitize_redirect(value: Option<&str>) -> String {
    sanitize_local_redirect(value, DEFAULT_REDIRECT)
}

fn set_cookie(value: String) -> HeaderValue {
    HeaderValue::from_str(&value).unwrap_or_else(|_| HeaderValue::from_static(""))
}

fn cookie_header(app: &SharedApp, name: &str, value: &str, max_age: i64) -> HeaderValue {
    let secure = if app.cookie_secure { "; Secure" } else { "" };
    set_cookie(format!(
        "{name}={value}; Max-Age={max_age}; HttpOnly; Path=/; SameSite=Lax{secure}"
    ))
}

fn delete_cookie_header(app: &SharedApp, name: &str) -> HeaderValue {
    cookie_header(app, name, "", 0)
}

fn redirect_to(location: &str) -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, location.to_string())],
    )
        .into_response()
}

fn verified_attempts(app: &SharedApp, headers: &HeaderMap, now: i64) -> Vec<AttemptCookie> {
    let mut attempts = Vec::new();
    for (cookie_name, raw_value) in cookie_pairs(headers) {
        if !is_attempt_cookie_name(&cookie_name, PRE_AUTH_COOKIE) {
            continue;
        }
        let Some(claims) = app.codec.verify(&raw_value, now) else {
            continue;
        };
        let Some(browser_token) = claims
            .get("browser_token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| is_browser_token(value))
            .map(str::to_string)
        else {
            continue;
        };
        let Some(state_id) = claims
            .get("state_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
        else {
            continue;
        };
        if attempt_cookie_name(PRE_AUTH_COOKIE, &state_id) != cookie_name {
            continue;
        }
        let redirect = sanitize_redirect(claims.get("redirect").and_then(Value::as_str));
        let iat = claims.get("iat").and_then(Value::as_i64).unwrap_or(0);
        attempts.push(AttemptCookie {
            cookie_name,
            state_id,
            browser_token,
            redirect,
            iat,
        });
    }
    attempts.sort_by(|a, b| {
        b.iat
            .cmp(&a.iat)
            .then_with(|| a.cookie_name.cmp(&b.cookie_name))
    });
    attempts
}

fn collect_browser_tokens(attempts: &[AttemptCookie]) -> Vec<String> {
    let mut tokens = Vec::new();
    for attempt in attempts {
        if !tokens
            .iter()
            .any(|existing| existing == &attempt.browser_token)
        {
            tokens.push(attempt.browser_token.clone());
        }
    }
    tokens
}

fn attempt_redirect(attempts: &[AttemptCookie], origin_state_id: Option<&str>) -> String {
    origin_state_id
        .and_then(|origin| attempts.iter().find(|entry| entry.state_id == origin))
        .map(|entry| entry.redirect.clone())
        .unwrap_or_else(|| DEFAULT_REDIRECT.to_string())
}

fn clear_origin_cookie(
    app: &SharedApp,
    mut response: Response,
    origin_state_id: Option<&str>,
) -> Response {
    if let Some(origin) = origin_state_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let name = attempt_cookie_name(PRE_AUTH_COOKIE, origin);
        response
            .headers_mut()
            .append(header::SET_COOKIE, delete_cookie_header(app, &name));
    }
    response
}

fn attempt_cookie_names(headers: &HeaderMap) -> Vec<String> {
    let mut names = Vec::new();
    for (name, _) in cookie_pairs(headers) {
        if is_attempt_cookie_name(&name, PRE_AUTH_COOKIE)
            && !names.iter().any(|existing| existing == &name)
        {
            names.push(name);
        }
    }
    names
}

fn login_base_path(callback_url: &str) -> String {
    let raw_path = if let Some((_, rest)) = callback_url.split_once("://") {
        rest.find('/').map(|idx| &rest[idx..]).unwrap_or("")
    } else {
        callback_url
    };
    let clean = raw_path.split(['?', '#']).next().unwrap_or("").trim();
    if let Some(prefix) = clean.strip_suffix("/auth/discord/complete") {
        let candidate = format!("{prefix}/auth/discord/login");
        if candidate.starts_with('/') && !candidate.starts_with("//") {
            return candidate;
        }
    }
    "/aktivitaet/auth/discord/login".to_string()
}

fn login_retry_href(app: &SharedApp, redirect_path: &str) -> String {
    let base = login_base_path(&app.callback_url);
    let encoded = encode_query_component(redirect_path);
    format!("{base}?redirect={encoded}")
}

fn encode_query_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'A' + (nibble - 10)) as char,
    }
}

fn html_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn login_error_page(
    app: &SharedApp,
    status: StatusCode,
    heading: &str,
    message: &str,
    redirect_path: &str,
) -> Response {
    let safe_redirect = sanitize_redirect(Some(redirect_path));
    let retry_href = html_escape(&login_retry_href(app, &safe_redirect));
    let back_href = html_escape(&safe_redirect);
    let heading = html_escape(heading);
    let message = html_escape(message);
    let html = format!(
        "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex, nofollow\">\
         <title>{heading} | Deutsche Deadlock Community</title><style>\
         *{{box-sizing:border-box}}\
         html{{background:#0e0d0b}}\
         body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;\
         padding:24px 16px;background:#0e0d0b;color:#ece6da;line-height:1.55;\
         font-family:'Manrope','Segoe UI',system-ui,sans-serif}}\
         main{{width:100%;max-width:480px;background:#1a1815;border:1px solid rgba(205,168,92,.34);\
         border-radius:14px;padding:28px 24px;overflow-wrap:anywhere}}\
         .brand{{margin:0 0 14px;font-size:12px;font-weight:700;letter-spacing:.12em;\
         text-transform:uppercase;color:#cfa85c}}\
         h1{{margin:0 0 10px;font-size:24px;line-height:1.25;font-weight:800}}\
         p{{margin:0;font-size:15px}}\
         .actions{{display:flex;flex-wrap:wrap;gap:12px;margin-top:22px}}\
         .btn{{display:inline-flex;align-items:center;justify-content:center;min-height:44px;\
         padding:10px 20px;border-radius:10px;font-size:14px;font-weight:700;text-decoration:none}}\
         .btn.primary{{background:#cfa85c;color:#0e0d0b}}\
         .btn.secondary{{border:1px solid rgba(205,168,92,.4);color:#ece6da;background:transparent}}\
         .btn:focus-visible{{outline:2px solid #e0bc73;outline-offset:2px}}\
         @media(max-width:480px){{main{{padding:22px 18px}}.actions{{flex-direction:column}}.btn{{width:100%}}}}\
         </style></head><body><main>\
         <p class=\"brand\">Deutsche Deadlock Community</p>\
         <h1>{heading}</h1><p>{message}</p>\
         <div class=\"actions\">\
         <a class=\"btn primary\" href=\"{retry_href}\">Erneut anmelden</a>\
         <a class=\"btn secondary\" href=\"{back_href}\">Zur Aktivitätsseite</a>\
         </div></main></body></html>"
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CONTENT_SECURITY_POLICY, LOGIN_PAGE_CSP),
            (HeaderName::from_static("x-robots-tag"), "noindex, nofollow"),
        ],
        html,
    )
        .into_response()
}

pub async fn handle_login(State(app): State<SharedApp>, Query(params): Params) -> Response {
    let redirect_path = sanitize_redirect(params.get("redirect").map(String::as_str));
    let now = chrono::Utc::now().timestamp();
    let browser_token = generate_browser_token();

    let Some(initiate) = app
        .dashboard
        .discord_initiate_for_browser(
            &app.callback_url,
            "activity",
            &browser_token,
            Some(json!({ "redirect": redirect_path })),
        )
        .await
    else {
        return login_error_page(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "Anmeldung gerade nicht erreichbar",
            "Der Anmeldedienst ist kurzzeitig nicht erreichbar. Bitte versuche es gleich noch einmal.",
            &redirect_path,
        );
    };
    if initiate.authorize_url.is_empty() || initiate.state_id.is_empty() {
        return login_error_page(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "Anmeldung fehlgeschlagen",
            "Der Anmeldedienst hat eine ungültige Antwort geliefert. Bitte versuche es erneut.",
            &redirect_path,
        );
    }

    let ttl_seconds = initiate
        .state_ttl_seconds
        .filter(|&ttl| ttl > 0)
        .unwrap_or(PRE_AUTH_TTL);
    let exp = now + ttl_seconds;
    let payload: BTreeMap<String, Value> = BTreeMap::from([
        ("browser_token".to_string(), json!(browser_token)),
        ("state_id".to_string(), json!(initiate.state_id)),
        ("redirect".to_string(), json!(redirect_path)),
        ("iat".to_string(), json!(now)),
        ("exp".to_string(), json!(exp)),
    ]);
    let Some(pre_auth) = app.codec.sign(&payload) else {
        tracing::warn!("Kein Session-Secret konfiguriert — Login nicht möglich");
        return login_error_page(
            &app,
            StatusCode::SERVICE_UNAVAILABLE,
            "Anmeldung nicht eingerichtet",
            "Die Anmeldung ist gerade nicht vollständig eingerichtet. Bitte versuche es später erneut.",
            &redirect_path,
        );
    };

    let cookie_name = attempt_cookie_name(PRE_AUTH_COOKIE, &initiate.state_id);
    let mut response = redirect_to(&initiate.authorize_url);
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(&app, &cookie_name, &pre_auth, ttl_seconds),
    );
    response
}

pub async fn handle_complete(
    State(app): State<SharedApp>,
    headers: HeaderMap,
    Query(params): Params,
) -> Response {
    let state_id = params
        .get("state_id")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    let now = chrono::Utc::now().timestamp();
    let attempts = verified_attempts(&app, &headers, now);
    let browser_tokens = collect_browser_tokens(&attempts);

    if state_id.is_empty() {
        tracing::warn!("discord_complete: kein state_id → kein Login");
        return login_error_page(
            &app,
            StatusCode::BAD_REQUEST,
            "Anmeldung abgelaufen",
            "Der Anmeldelink ist unvollständig oder ungültig. Bitte starte die Anmeldung neu.",
            DEFAULT_REDIRECT,
        );
    }
    if browser_tokens.is_empty() {
        tracing::warn!("discord_complete: kein Anmelde-Cookie in diesem Browser → kein Login");
        return login_error_page(
            &app,
            StatusCode::BAD_REQUEST,
            "Anmeldung nicht abgeschlossen",
            "Dein Browser hat kein gültiges Anmelde-Cookie mitgeschickt. Das passiert, wenn der Link in einem anderen Browser geöffnet wurde, Cookies blockiert sind oder die Anmeldung abgelaufen ist. Bitte starte die Anmeldung hier neu.",
            DEFAULT_REDIRECT,
        );
    }
    if browser_tokens.len() > MAX_BROWSER_TOKENS {
        tracing::warn!(
            count = browser_tokens.len(),
            "discord_complete: zu viele offene Anmelde-Cookies → kein Login"
        );
        return login_error_page(
            &app,
            StatusCode::BAD_REQUEST,
            "Zu viele offene Anmeldeversuche",
            "In diesem Browser sind zu viele offene Anmelde-Cookies gespeichert. Bitte melde dich einmal ab oder lösche die Cookies für diese Seite und starte die Anmeldung neu.",
            DEFAULT_REDIRECT,
        );
    }

    let consume = match app
        .dashboard
        .discord_consume_for_browser(&state_id, "activity", &browser_tokens)
        .await
    {
        Ok(result) => result,
        Err(ConsumeError::BrowserMismatch) => {
            tracing::warn!(
                "discord_complete: Anmeldung gehört nicht zu diesem Browser → kein Login"
            );
            return login_error_page(
                &app,
                StatusCode::BAD_REQUEST,
                "Anmeldung aus anderem Browser",
                "Diese Anmeldung wurde nicht in diesem Browser gestartet. Zu deiner Sicherheit wurde niemand angemeldet. Bitte starte die Anmeldung hier neu.",
                DEFAULT_REDIRECT,
            );
        }
        Err(ConsumeError::TooManyAttempts) => {
            return login_error_page(
                &app,
                StatusCode::BAD_REQUEST,
                "Zu viele offene Anmeldeversuche",
                "In diesem Browser sind zu viele offene Anmelde-Cookies gespeichert. Bitte melde dich einmal ab oder lösche die Cookies für diese Seite und starte die Anmeldung neu.",
                DEFAULT_REDIRECT,
            );
        }
        Err(ConsumeError::Cancelled { origin_state_id }) => {
            let redirect_path = attempt_redirect(&attempts, origin_state_id.as_deref());
            return clear_origin_cookie(
                &app,
                login_error_page(
                    &app,
                    StatusCode::BAD_REQUEST,
                    "Anmeldung abgebrochen",
                    "Du hast die Anmeldung über Discord abgebrochen. Du bist nicht angemeldet.",
                    &redirect_path,
                ),
                origin_state_id.as_deref(),
            );
        }
        Err(ConsumeError::ExpiredOrUsed) => {
            return login_error_page(
                &app,
                StatusCode::BAD_REQUEST,
                "Anmeldung abgelaufen",
                "Dieser Anmeldelink ist abgelaufen oder wurde bereits verwendet. Bitte starte die Anmeldung neu.",
                DEFAULT_REDIRECT,
            );
        }
        Err(ConsumeError::OAuthFailed { origin_state_id }) => {
            let redirect_path = attempt_redirect(&attempts, origin_state_id.as_deref());
            return clear_origin_cookie(
                &app,
                login_error_page(
                    &app,
                    StatusCode::BAD_GATEWAY,
                    "Anmeldung fehlgeschlagen",
                    "Die Anmeldung über Discord hat nicht geklappt. Bitte versuche es erneut.",
                    &redirect_path,
                ),
                origin_state_id.as_deref(),
            );
        }
        Err(ConsumeError::ServiceUnavailable) => {
            return login_error_page(
                &app,
                StatusCode::SERVICE_UNAVAILABLE,
                "Anmeldung gerade nicht erreichbar",
                "Der Anmeldedienst ist kurzzeitig nicht erreichbar. Bitte versuche es gleich noch einmal.",
                DEFAULT_REDIRECT,
            );
        }
    };

    let origin_state_id = consume.origin_state_id.as_deref();
    let fallback_redirect = attempt_redirect(&attempts, origin_state_id);
    let final_redirect = consume
        .service_metadata
        .get("redirect")
        .and_then(Value::as_str)
        .map(|value| sanitize_redirect(Some(value)))
        .unwrap_or(fallback_redirect);

    let payload: BTreeMap<String, Value> = BTreeMap::from([
        ("user_id".to_string(), json!(consume.discord_id)),
        ("name".to_string(), json!(consume.discord_name)),
        (
            "avatar".to_string(),
            consume
                .discord_avatar
                .map(Value::String)
                .unwrap_or(Value::Null),
        ),
        ("iat".to_string(), json!(now)),
        ("exp".to_string(), json!(now + SESSION_TTL)),
    ]);
    let Some(session) = app.codec.sign(&payload) else {
        tracing::warn!("discord_complete: Session-Cookie konnte nicht signiert werden");
        return clear_origin_cookie(
            &app,
            login_error_page(
                &app,
                StatusCode::SERVICE_UNAVAILABLE,
                "Anmeldung fehlgeschlagen",
                "Deine Sitzung konnte gerade nicht erstellt werden. Bitte versuche es erneut.",
                &final_redirect,
            ),
            origin_state_id,
        );
    };

    let mut response = redirect_to(&final_redirect);
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(&app, SESSION_COOKIE, &session, SESSION_TTL),
    );
    clear_origin_cookie(&app, response, origin_state_id)
}

pub async fn handle_logout(State(app): State<SharedApp>, headers: HeaderMap) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        delete_cookie_header(&app, SESSION_COOKIE),
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        delete_cookie_header(&app, PRE_AUTH_COOKIE),
    );
    for name in attempt_cookie_names(&headers) {
        response
            .headers_mut()
            .append(header::SET_COOKIE, delete_cookie_header(&app, &name));
    }
    response
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::body::to_bytes;
    use axum::extract::{Query, State};
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use dl_webcore::dashboard::{
        attempt_cookie_name, generate_browser_token, hash_browser_token, MAX_BROWSER_TOKENS,
    };
    use dl_webcore::{DashboardClient, SessionCodec};
    use serde_json::{json, Value};

    use super::{handle_complete, handle_login, handle_logout, login_base_path, sanitize_redirect};
    use crate::{SharedApp, StatsApp, PRE_AUTH_COOKIE, SESSION_COOKIE};

    #[derive(Clone)]
    struct StoredResult {
        origin_state_id: String,
        browser_token_hash: Option<String>,
        service: String,
        redirect: Option<String>,
        error: Option<String>,
        consumed: bool,
    }

    async fn mock_broker(
        state_ttl_seconds: Option<i64>,
        results: Arc<Mutex<HashMap<String, StoredResult>>>,
    ) -> String {
        let initiate_results = results.clone();
        let next_id = Arc::new(Mutex::new(0_u64));
        let router = Router::new()
            .route(
                "/internal/v1/discord/initiate",
                post(move |Json(body): Json<Value>| {
                    let results = initiate_results.clone();
                    let next_id = next_id.clone();
                    async move {
                        let id = {
                            let mut guard = next_id.lock().expect("id lock");
                            *guard += 1;
                            *guard
                        };
                        let state_id = format!("origin-{id}");
                        let result_id = format!("result-{id}");
                        let browser_token_hash = body
                            .get("browser_token")
                            .and_then(Value::as_str)
                            .map(hash_browser_token);
                        let redirect = body
                            .get("metadata")
                            .and_then(|m| m.get("redirect"))
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        let service = body
                            .get("requesting_service")
                            .and_then(Value::as_str)
                            .unwrap_or("activity")
                            .to_string();
                        results.lock().expect("results lock").insert(
                            result_id,
                            StoredResult {
                                origin_state_id: state_id.clone(),
                                browser_token_hash,
                                service,
                                redirect,
                                error: None,
                                consumed: false,
                            },
                        );
                        let mut result = json!({
                            "authorize_url": format!("https://discord.com/oauth2/authorize?state={state_id}"),
                            "state_id": state_id,
                        });
                        if let Some(ttl) = state_ttl_seconds {
                            result["state_ttl_seconds"] = json!(ttl);
                        }
                        Json(result)
                    }
                }),
            )
            .route(
                "/internal/v1/discord/consume-result",
                post(move |Json(body): Json<Value>| {
                    let results = results.clone();
                    async move {
                        let state_id = body
                            .get("state_id")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if state_id == "unbound-broker-reply" {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "discord_id": "4242",
                                    "discord_name": "tester",
                                    "browser_bound": false
                                })),
                            )
                                .into_response();
                        }
                        let mut guard = results.lock().expect("results lock");
                        let Some(entry) = guard.get_mut(state_id) else {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({ "error": "state_not_found_or_expired" })),
                            )
                                .into_response();
                        };
                        if entry.consumed {
                            return (
                                StatusCode::CONFLICT,
                                Json(json!({ "error": "state_already_consumed" })),
                            )
                                .into_response();
                        }
                        if let Some(service) =
                            body.get("requesting_service").and_then(Value::as_str)
                        {
                            if service != entry.service {
                                return (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "error": "service_mismatch" })),
                                )
                                    .into_response();
                            }
                        }
                        let raw_list = body.get("browser_tokens").and_then(Value::as_array);
                        if raw_list.is_some_and(|list| list.len() > MAX_BROWSER_TOKENS) {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "error": "too_many_browser_tokens" })),
                            )
                                .into_response();
                        }
                        let provided_hashes: Vec<String> = raw_list
                            .map(|list| {
                                list.iter()
                                    .filter_map(Value::as_str)
                                    .map(hash_browser_token)
                                    .collect()
                            })
                            .unwrap_or_default();
                        match entry.browser_token_hash.as_deref() {
                            Some(expected) if !provided_hashes.iter().any(|h| h == expected) => {
                                return (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "error": "browser_mismatch" })),
                                )
                                    .into_response();
                            }
                            None if !provided_hashes.is_empty() => {
                                return (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({ "error": "browser_mismatch" })),
                                )
                                    .into_response();
                            }
                            _ => {}
                        }
                        entry.consumed = true;
                        if let Some(error) = &entry.error {
                            return (
                                StatusCode::BAD_REQUEST,
                                Json(json!({
                                    "error": error,
                                    "origin_state_id": entry.origin_state_id,
                                })),
                            )
                                .into_response();
                        }
                        let mut service_metadata = serde_json::Map::new();
                        if let Some(redirect) = &entry.redirect {
                            service_metadata.insert("redirect".into(), json!(redirect));
                        }
                        (
                            StatusCode::OK,
                            Json(json!({
                                "discord_id": "4242",
                                "discord_name": "tester",
                                "origin_state_id": entry.origin_state_id,
                                "service_metadata": service_metadata,
                                "browser_bound": entry.browser_token_hash.is_some(),
                            })),
                        )
                            .into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind broker");
        let address = listener.local_addr().expect("broker address");
        tokio::spawn(async move {
            axum::serve(listener, router).await.expect("broker");
        });
        format!("http://{address}")
    }

    async fn app_with_store(
        state_ttl_seconds: Option<i64>,
    ) -> (SharedApp, Arc<Mutex<HashMap<String, StoredResult>>>) {
        let store = Arc::new(Mutex::new(HashMap::new()));
        let base = mock_broker(state_ttl_seconds, store.clone()).await;
        let app = Arc::new(StatsApp {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .expect("lazy pool"),
            codec: SessionCodec::new(Some("test-secret".to_string())),
            dashboard: DashboardClient::new(
                base,
                Some("relay".to_string()),
                None,
                Duration::from_secs(5),
            ),
            cookie_secure: true,
            cors_origins: Default::default(),
            callback_url: "https://deutsche-deadlock-community.de/aktivitaet/auth/discord/complete"
                .to_string(),
            static_dir: Default::default(),
        });
        (app, store)
    }

    async fn start_login(app: &SharedApp, redirect: Option<&str>) -> Response {
        let mut params = HashMap::new();
        if let Some(redirect) = redirect {
            params.insert("redirect".to_string(), redirect.to_string());
        }
        handle_login(State(app.clone()), Query(params)).await
    }

    async fn complete(app: &SharedApp, state_id: &str, cookie: Option<&str>) -> Response {
        let mut headers = HeaderMap::new();
        if let Some(cookie) = cookie {
            headers.insert(
                header::COOKIE,
                HeaderValue::from_str(cookie).expect("cookie header"),
            );
        }
        let params = HashMap::from([("state_id".to_string(), state_id.to_string())]);
        handle_complete(State(app.clone()), headers, Query(params)).await
    }

    fn cookies(response: &Response) -> Vec<String> {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect()
    }

    fn attempt_cookie_pair(response: &Response, state_id: &str) -> String {
        let name = attempt_cookie_name(PRE_AUTH_COOKIE, state_id);
        let prefix = format!("{name}=");
        cookies(response)
            .into_iter()
            .find(|value| value.starts_with(&prefix))
            .and_then(|value| value.split(';').next().map(str::to_string))
            .expect("attempt cookie pair")
    }

    async fn body_text(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), 1024 * 64)
            .await
            .expect("response body");
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }

    fn signed_attempt_cookie(
        app: &SharedApp,
        state_id: &str,
        browser_token: &str,
        redirect: &str,
    ) -> String {
        let name = attempt_cookie_name(PRE_AUTH_COOKIE, state_id);
        let now = chrono::Utc::now().timestamp();
        let payload: BTreeMap<String, Value> = BTreeMap::from([
            ("browser_token".to_string(), json!(browser_token)),
            ("state_id".to_string(), json!(state_id)),
            ("redirect".to_string(), json!(redirect)),
            ("iat".to_string(), json!(now)),
            ("exp".to_string(), json!(now + 60)),
        ]);
        let signed = app.codec.sign(&payload).expect("signed pre auth");
        format!("{name}={signed}")
    }

    #[tokio::test]
    async fn zwei_starts_ohne_cookie_schliessen_in_jeder_reihenfolge_ab_und_loeschen_nur_eigenes_cookie(
    ) {
        for reverse_order in [false, true] {
            let (app, _store) = app_with_store(None).await;
            let session_prefix = format!("{SESSION_COOKIE}=");

            let tab1 = start_login(&app, Some("/aktivitaet/?tab=1")).await;
            let tab2 = start_login(&app, Some("/aktivitaet/?tab=2")).await;
            assert_eq!(tab1.status(), StatusCode::FOUND);
            assert_eq!(tab2.status(), StatusCode::FOUND);

            let name1 = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-1");
            let name2 = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-2");
            assert_ne!(name1, name2);
            let cookie1 = attempt_cookie_pair(&tab1, "origin-1");
            let cookie2 = attempt_cookie_pair(&tab2, "origin-2");
            let jar = format!("{cookie1}; {cookie2}");

            let steps = if reverse_order {
                [
                    ("result-2", "/aktivitaet/?tab=2", &name2, &name1),
                    ("result-1", "/aktivitaet/?tab=1", &name1, &name2),
                ]
            } else {
                [
                    ("result-1", "/aktivitaet/?tab=1", &name1, &name2),
                    ("result-2", "/aktivitaet/?tab=2", &name2, &name1),
                ]
            };

            for (result_id, expected_target, cleared_name, kept_name) in steps {
                let response = complete(&app, result_id, Some(&jar)).await;
                assert_eq!(response.status(), StatusCode::FOUND);
                assert_eq!(
                    response
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|v| v.to_str().ok()),
                    Some(expected_target)
                );
                let set = cookies(&response);
                assert!(set.iter().any(|value| value.starts_with(&session_prefix)));
                assert!(
                    set.iter()
                        .any(|value| value.starts_with(&format!("{cleared_name}=;"))
                            && value.contains("Max-Age=0")
                            && value.contains("HttpOnly")
                            && value.contains("SameSite=Lax")
                            && value.contains("Secure")),
                    "{set:?}"
                );
                assert!(
                    !set.iter()
                        .any(|value| value.starts_with(&format!("{kept_name}="))),
                    "{set:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn fremder_browser_meldet_nicht_an_verbraucht_nichts_und_zeigt_deutsche_meldung() {
        let (app, _store) = app_with_store(None).await;
        let session_prefix = format!("{SESSION_COOKIE}=");

        let started = start_login(&app, Some("/aktivitaet/?tab=1")).await;
        let own = attempt_cookie_pair(&started, "origin-1");
        let foreign = signed_attempt_cookie(
            &app,
            "origin-other",
            &generate_browser_token(),
            "/aktivitaet/",
        );

        for cookie in [None, Some(foreign.as_str())] {
            let response = complete(&app, "result-1", cookie).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(cookies(&response).is_empty());
            let html = body_text(response).await;
            assert!(html.contains("Erneut anmelden"), "{html}");
            assert!(
                html.contains("/aktivitaet/auth/discord/login?redirect="),
                "{html}"
            );
        }

        let own_response = complete(&app, "result-1", Some(&own)).await;
        assert_eq!(own_response.status(), StatusCode::FOUND);
        assert!(cookies(&own_response)
            .iter()
            .any(|value| value.starts_with(&session_prefix)));
    }

    #[tokio::test]
    async fn fehlerfaelle_zeigen_deutsche_erklaerung_und_loeschen_abgeschlossenen_versuch() {
        let (app, store) = app_with_store(None).await;
        let token_cancel = generate_browser_token();
        let token_err = generate_browser_token();
        let cookie_cancel = signed_attempt_cookie(
            &app,
            "origin-cancel",
            &token_cancel,
            "/aktivitaet/?from=cancel",
        );
        let cookie_err =
            signed_attempt_cookie(&app, "origin-err", &token_err, "/aktivitaet/?from=err");
        let jar = format!("{cookie_cancel}; {cookie_err}");

        store.lock().expect("store").insert(
            "cancelled".to_string(),
            StoredResult {
                origin_state_id: "origin-cancel".to_string(),
                browser_token_hash: Some(hash_browser_token(&token_cancel)),
                service: "activity".to_string(),
                redirect: Some("/aktivitaet/?from=cancel".to_string()),
                error: Some("access_denied".to_string()),
                consumed: false,
            },
        );
        store.lock().expect("store").insert(
            "oauth-err".to_string(),
            StoredResult {
                origin_state_id: "origin-err".to_string(),
                browser_token_hash: Some(hash_browser_token(&token_err)),
                service: "activity".to_string(),
                redirect: Some("/aktivitaet/?from=err".to_string()),
                error: Some("token_exchange_failed".to_string()),
                consumed: false,
            },
        );

        let cancel_name = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-cancel");
        let err_name = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-err");

        for (state_id, expected_status, expected_text, expected_clear, kept_name) in [
            ("", StatusCode::BAD_REQUEST, "unvollständig", None, None),
            (
                "missing-state",
                StatusCode::BAD_REQUEST,
                "abgelaufen",
                None,
                None,
            ),
            (
                "cancelled",
                StatusCode::BAD_REQUEST,
                "abgebrochen",
                Some(cancel_name.as_str()),
                Some(err_name.as_str()),
            ),
            (
                "oauth-err",
                StatusCode::BAD_GATEWAY,
                "nicht geklappt",
                Some(err_name.as_str()),
                Some(cancel_name.as_str()),
            ),
            (
                "unbound-broker-reply",
                StatusCode::BAD_REQUEST,
                "nicht in diesem Browser",
                None,
                None,
            ),
        ] {
            let response = complete(&app, state_id, Some(&jar)).await;
            assert_eq!(response.status(), expected_status, "{state_id}");
            let set = cookies(&response);
            assert!(
                !set.iter()
                    .any(|value| value.starts_with(&format!("{SESSION_COOKIE}="))),
                "{state_id}"
            );
            if let Some(clear_name) = expected_clear {
                assert!(
                    set.iter().any(|v| v.starts_with(&format!("{clear_name}=;"))
                        && v.contains("Max-Age=0")
                        && v.contains("Secure")),
                    "{state_id}: {set:?}"
                );
            } else {
                assert!(set.is_empty(), "{state_id}: {set:?}");
            }
            if let Some(kept) = kept_name {
                assert!(
                    !set.iter().any(|v| v.starts_with(&format!("{kept}="))),
                    "{state_id}: {set:?}"
                );
            }
            let html = body_text(response).await;
            assert!(html.contains(expected_text), "{state_id}: {html}");
            assert!(html.contains("Erneut anmelden"), "{state_id}: {html}");
        }
    }

    #[tokio::test]
    async fn zu_viele_versuchs_cookies_zeigen_klare_fehlermeldung_statt_stiller_ablehnung() {
        let (app, _store) = app_with_store(None).await;
        let parts: Vec<String> = (0..=MAX_BROWSER_TOKENS)
            .map(|idx| {
                signed_attempt_cookie(
                    &app,
                    &format!("origin-many-{idx}"),
                    &generate_browser_token(),
                    "/aktivitaet/",
                )
            })
            .collect();
        let jar = parts.join("; ");
        let response = complete(&app, "result-1", Some(&jar)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(cookies(&response).is_empty());
        let html = body_text(response).await;
        assert!(html.contains("Zu viele offene Anmeldeversuche"), "{html}");
    }

    #[tokio::test]
    async fn anmelde_cookie_lebt_so_lange_wie_der_broker_state() {
        for (broker_ttl, expected) in [(None, 21_600), (Some(600), 600), (Some(43_200), 43_200)] {
            let (app, _store) = app_with_store(broker_ttl).await;
            let response = start_login(&app, None).await;
            let expected_name = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-1");
            let cookie = cookies(&response)
                .into_iter()
                .find(|value| value.starts_with(&format!("{expected_name}=")))
                .expect("pre auth cookie");
            assert!(
                cookie.contains(&format!("Max-Age={expected}")),
                "{broker_ttl:?}: {cookie}"
            );
            let signed = cookie
                .split(';')
                .next()
                .and_then(|pair| pair.split_once('='))
                .map(|(_, value)| value)
                .expect("signed value");
            let later = chrono::Utc::now().timestamp() + expected - 60;
            assert!(app.codec.verify(signed, later).is_some(), "{broker_ttl:?}");
        }
    }

    #[tokio::test]
    async fn logout_loescht_session_und_alle_anmelde_cookies() {
        let (app, _store) = app_with_store(None).await;
        let name1 = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-1");
        let name2 = attempt_cookie_name(PRE_AUTH_COOKIE, "origin-2");
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{name1}=v1; {name2}=v2; foreign_cookie=keep"))
                .expect("cookie header"),
        );
        let response = handle_logout(State(app), headers).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let set_cookies = cookies(&response);
        for name in [SESSION_COOKIE, PRE_AUTH_COOKIE, &name1, &name2] {
            assert!(
                set_cookies
                    .iter()
                    .any(|v| v.starts_with(&format!("{name}=;"))
                        && v.contains("Max-Age=0")
                        && v.contains("HttpOnly")
                        && v.contains("SameSite=Lax")
                        && v.contains("Secure")),
                "{name}: {set_cookies:?}"
            );
        }
        assert!(!set_cookies.iter().any(|v| v.starts_with("foreign_cookie=")));
    }

    #[test]
    fn login_pfad_folgt_callback_url() {
        assert_eq!(
            login_base_path(
                "https://deutsche-deadlock-community.de/aktivitaet/auth/discord/complete"
            ),
            "/aktivitaet/auth/discord/login"
        );
        assert_eq!(
            login_base_path("http://127.0.0.1:8768/auth/discord/complete"),
            "/auth/discord/login"
        );
        assert_eq!(
            login_base_path("https://example.invalid/other"),
            "/aktivitaet/auth/discord/login"
        );
    }

    #[test]
    fn redirect_sanitisierung() {
        assert_eq!(sanitize_redirect(None), "/aktivitaet/");
        assert_eq!(sanitize_redirect(Some("")), "/aktivitaet/");
        assert_eq!(sanitize_redirect(Some("/stats")), "/stats");
        assert_eq!(
            sanitize_redirect(Some("/aktivitaet/rang/verlauf?season=2&tab=voice")),
            "/aktivitaet/rang/verlauf?season=2&tab=voice"
        );
        for bad in [
            "//evil.example",
            "/\\evil.example",
            "/%5Cevil.example",
            "/\t/evil.example",
            "/%09/evil.example",
            "/%255Cevil.example",
            "/%252Fevil.example",
            "https://evil.example",
            "/x\r\nSet-Cookie: a=b",
            "relativ",
        ] {
            assert_eq!(sanitize_redirect(Some(bad)), "/aktivitaet/", "{bad:?}");
        }
    }
}
