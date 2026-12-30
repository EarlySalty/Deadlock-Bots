use std::collections::{BTreeMap, HashMap};

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

use crate::{
    cookie_value, SharedApp, DEFAULT_REDIRECT, PRE_AUTH_COOKIE, PRE_AUTH_TTL, SESSION_COOKIE,
    SESSION_TTL,
};

type Params = Query<HashMap<String, String>>;

fn sanitize_redirect(value: Option<&str>) -> String {
    let raw = value.unwrap_or("").trim();
    if raw.is_empty()
        || !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.contains(['\r', '\n', '\0'])
    {
        return DEFAULT_REDIRECT.to_string();
    }
    raw.to_string()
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

fn delete_cookie_header(name: &str) -> HeaderValue {
    set_cookie(format!("{name}=; Max-Age=0; Path=/"))
}

fn redirect_to(location: &str) -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, location.to_string())],
    )
        .into_response()
}

pub async fn handle_login(State(app): State<SharedApp>, Query(params): Params) -> Response {
    let redirect_path = sanitize_redirect(params.get("redirect").map(String::as_str));

    let Some(initiate) = app
        .dashboard
        .discord_initiate(&app.callback_url, "activity")
        .await
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Auth-Service nicht erreichbar.",
        )
            .into_response();
    };
    if initiate.authorize_url.is_empty() || initiate.state_id.is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Auth-Service Antwort ungültig.",
        )
            .into_response();
    }

    let ttl_seconds = initiate
        .state_ttl_seconds
        .unwrap_or_default()
        .max(PRE_AUTH_TTL);
    let exp = chrono::Utc::now().timestamp() + ttl_seconds;
    let payload: BTreeMap<String, Value> = BTreeMap::from([
        ("state_id".to_string(), json!(initiate.state_id)),
        ("redirect".to_string(), json!(redirect_path)),
        ("exp".to_string(), json!(exp)),
    ]);
    let Some(pre_auth) = app.codec.sign(&payload) else {
        tracing::warn!("Kein Session-Secret konfiguriert — Login nicht möglich");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Auth-Service nicht erreichbar.",
        )
            .into_response();
    };

    let mut response = redirect_to(&initiate.authorize_url);
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(&app, PRE_AUTH_COOKIE, &pre_auth, ttl_seconds),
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

    let pre_auth = cookie_value(&headers, PRE_AUTH_COOKIE)
        .and_then(|cookie| app.codec.verify(&cookie, chrono::Utc::now().timestamp()));
    let redirect_path = sanitize_redirect(
        pre_auth
            .as_ref()
            .and_then(|claims| claims.get("redirect"))
            .and_then(Value::as_str),
    );
    let browser_state = pre_auth
        .as_ref()
        .and_then(|claims| claims.get("state_id"))
        .and_then(Value::as_str);

    let mut response = redirect_to(&redirect_path);

    if state_id.is_empty() {
        tracing::warn!("discord_complete: kein state_id → kein Login");
        return response;
    }
    let Some(browser_state) = browser_state else {
        tracing::warn!("discord_complete: kein Anmelde-Cookie in diesem Browser → kein Login");
        return response;
    };
    let Some(consume) = app.dashboard.discord_consume(&state_id).await else {
        tracing::warn!("discord_complete: kein discord_id in consume-result → kein Login");
        return response;
    };
    if consume.origin_state_id.as_deref().unwrap_or(&state_id) != browser_state {
        tracing::warn!("discord_complete: Anmeldung gehört nicht zu diesem Browser → kein Login");
        return response;
    }
    response
        .headers_mut()
        .append(header::SET_COOKIE, delete_cookie_header(PRE_AUTH_COOKIE));

    let now = chrono::Utc::now().timestamp();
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
    if let Some(session) = app.codec.sign(&payload) {
        response.headers_mut().append(
            header::SET_COOKIE,
            cookie_header(&app, SESSION_COOKIE, &session, SESSION_TTL),
        );
    }
    response
}

pub async fn handle_logout() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .append(header::SET_COOKIE, delete_cookie_header(SESSION_COOKIE));
    response
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Arc;
    use std::time::Duration;

    use axum::extract::{Query, State};
    use axum::http::{header, HeaderMap, HeaderValue};
    use axum::response::Response;
    use axum::routing::post;
    use axum::{Json, Router};
    use dl_webcore::{DashboardClient, SessionCodec};
    use serde_json::{json, Value};

    use super::{handle_complete, handle_login, sanitize_redirect};
    use crate::{SharedApp, StatsApp, PRE_AUTH_COOKIE, SESSION_COOKIE};

    async fn broker(state_ttl_seconds: Option<i64>) -> String {
        let router = Router::new()
            .route(
                "/internal/v1/discord/initiate",
                post(move || async move {
                    let mut result = json!({
                        "authorize_url": "https://discord.com/oauth2/authorize",
                        "state_id": "browser-state"
                    });
                    if let Some(ttl) = state_ttl_seconds {
                        result["state_ttl_seconds"] = json!(ttl);
                    }
                    Json(result)
                }),
            )
            .route(
                "/internal/v1/discord/consume-result",
                post(|Json(body): Json<Value>| async move {
                    let mut result = json!({ "discord_id": "4242", "discord_name": "tester" });
                    if body["state_id"] == "result-state" {
                        result["origin_state_id"] = json!("browser-state");
                    }
                    Json(result)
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

    async fn app(state_ttl_seconds: Option<i64>) -> SharedApp {
        Arc::new(StatsApp {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused@127.0.0.1:1/unused")
                .expect("lazy pool"),
            codec: SessionCodec::new(Some("test-secret".to_string())),
            dashboard: DashboardClient::new(
                broker(state_ttl_seconds).await,
                Some("relay".to_string()),
                None,
                Duration::from_secs(5),
            ),
            cookie_secure: true,
            cors_origins: Default::default(),
            callback_url: "https://example.invalid/auth/complete".to_string(),
            static_dir: Default::default(),
        })
    }

    fn pre_auth(app: &SharedApp, state_id: &str) -> String {
        let payload: BTreeMap<String, Value> = BTreeMap::from([
            ("state_id".to_string(), json!(state_id)),
            ("redirect".to_string(), json!("/aktivitaet/")),
            (
                "exp".to_string(),
                json!(chrono::Utc::now().timestamp() + 60),
            ),
        ]);
        let signed = app.codec.sign(&payload).expect("signed pre auth");
        format!("{PRE_AUTH_COOKIE}={signed}")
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

    #[tokio::test]
    async fn anmeldung_gilt_nur_im_browser_der_sie_begonnen_hat() {
        let app = app(None).await;
        let own = pre_auth(&app, "browser-state");
        let foreign = pre_auth(&app, "foreign-state");
        let session_prefix = format!("{SESSION_COOKIE}=");

        for (state_id, cookie, signed_in) in [
            ("result-state", None, false),
            ("result-state", Some(&foreign), false),
            ("foreign-state", Some(&own), false),
            ("result-state", Some(&own), true),
            ("browser-state", Some(&own), true),
        ] {
            let response = complete(&app, state_id, cookie.map(String::as_str)).await;
            let has_session = cookies(&response)
                .iter()
                .any(|value| value.starts_with(&session_prefix));
            assert_eq!(has_session, signed_in, "{state_id} {cookie:?}");
        }
    }

    #[tokio::test]
    async fn anmelde_cookie_lebt_so_lange_wie_der_broker_state() {
        for (broker_ttl, expected) in [(None, 21_600), (Some(600), 21_600), (Some(43_200), 43_200)]
        {
            let app = app(broker_ttl).await;
            let response = handle_login(State(app.clone()), Query(HashMap::new())).await;
            let cookie = cookies(&response)
                .into_iter()
                .find(|value| value.starts_with(&format!("{PRE_AUTH_COOKIE}=")))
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

    #[test]
    fn redirect_sanitisierung() {
        assert_eq!(sanitize_redirect(None), "/aktivitaet/");
        assert_eq!(sanitize_redirect(Some("")), "/aktivitaet/");
        assert_eq!(sanitize_redirect(Some("/stats")), "/stats");
        assert_eq!(sanitize_redirect(Some("//evil.example")), "/aktivitaet/");
        assert_eq!(
            sanitize_redirect(Some("https://evil.example")),
            "/aktivitaet/"
        );
        assert_eq!(
            sanitize_redirect(Some("/x\r\nSet-Cookie: a=b")),
            "/aktivitaet/"
        );
        assert_eq!(sanitize_redirect(Some("relativ")), "/aktivitaet/");
    }
}
