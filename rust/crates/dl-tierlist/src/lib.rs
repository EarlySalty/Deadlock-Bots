//! Öffentliche Tierlist — Rust-Port von `service/tierlist_public.py`.
//!
//! Vertrag: feldgenau identische JSON-Antworten; das externe SPA-Frontend
//! (Website/dl-tierlist, via Caddy unter /builds/ → strip_prefix → :8771)
//! bleibt unverändert. Admin-Auth über den Dashboard-Session-Cookie,
//! validiert per interner Dashboard-API.

mod admin;
mod agent_rules;
mod data;
mod error;
mod heroes;
mod overview;
mod refresh;
mod settings;
mod util;
mod votes;
mod week;

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{middleware, Json, Router};
use dl_webcore::agent_access::{AgentGuard, Service};
use dl_webcore::envelope::error_message;
use dl_webcore::DashboardClient;
use sqlx::PgPool;

pub use refresh::refresh_loop;
pub use settings::SESSION_COOKIE;

pub const DEADLOCK_API_BASE: &str = "http://127.0.0.1:8794/dl-web";

pub struct TierlistApp {
    pub pool: PgPool,
    pub dashboard: DashboardClient,
    /// HTTP-Client für api.deadlock-api.com (30-s-Timeout wie das Original).
    pub api: reqwest::Client,
    pub api_base: String,
    pub votes: std::sync::Mutex<votes::VoteRateLimiter>,
    pub refresh_lock: tokio::sync::Mutex<()>,
    week_cache: week::WeekCache,
    skipped_posts: tokio::sync::RwLock<Option<Vec<refresh::SkippedPost>>>,
}

pub use agent_rules::AGENT_RULES;

pub type SharedApp = Arc<TierlistApp>;

impl TierlistApp {
    pub fn new(pool: PgPool, dashboard: DashboardClient, api_base: impl Into<String>) -> SharedApp {
        let api = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("reqwest-Client bauen");
        Arc::new(Self {
            pool,
            dashboard,
            api,
            api_base: api_base.into().trim_end_matches('/').to_string(),
            votes: std::sync::Mutex::new(votes::VoteRateLimiter::default()),
            refresh_lock: tokio::sync::Mutex::new(()),
            week_cache: week::WeekCache::default(),
            skipped_posts: tokio::sync::RwLock::new(None),
        })
    }
}

pub fn router(app: SharedApp) -> Router {
    let guard = AgentGuard::new(app.dashboard.agent_issuer(), Service::Tierlist, AGENT_RULES);
    let router = Router::new()
        .route("/auth/discord/login", get(handle_login))
        .route("/api/heroes", get(handle_heroes))
        .route("/api/tierlist", get(handle_tierlist))
        .route("/api/tierlist/history", get(handle_tierlist_history))
        .route(
            "/api/builds/{build_id}/vote",
            post(votes::handle_build_vote),
        )
        .route("/api/admin/me", get(admin::handle_admin_me))
        .route("/api/admin/overview", get(admin::handle_admin_overview))
        .route(
            "/api/admin/hero/{hero_id}",
            get(admin::handle_admin_hero_get).put(admin::handle_admin_hero_put),
        )
        .route(
            "/api/admin/settings",
            get(admin::handle_admin_settings_get).put(admin::handle_admin_settings_put),
        )
        .route("/api/admin/refresh", post(admin::handle_admin_refresh))
        .with_state(app);
    guard
        .protect(router)
        .layer(middleware::from_fn(security_headers))
}

/// Security-Header auf jeder Antwort — exakt wie _security_headers_mw.
async fn security_headers(request: axum::extract::Request, next: middleware::Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        "Permissions-Policy",
        HeaderValue::from_static("geolocation=(), microphone=(), camera=()"),
    );
    response
}

/// `None` = unbekannter Bucket (Antwort: 400 invalid_bucket).
fn parse_bucket(params: &std::collections::HashMap<String, String>) -> Option<String> {
    let bucket = params.get("bucket").map(String::as_str).unwrap_or("all");
    settings::BUCKETS
        .iter()
        .any(|(name, _, _)| *name == bucket)
        .then(|| bucket.to_string())
}

fn invalid_bucket() -> Response {
    error_message(
        StatusCode::BAD_REQUEST,
        "invalid_bucket",
        "Ungültiger Bucket.",
    )
}

fn internal(err: impl std::fmt::Display) -> Response {
    tracing::error!(%err, "Tierlist: interner Fehler");
    error_message(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Interner Serverfehler.",
    )
}

async fn handle_login() -> Response {
    let target = format!(
        "{}/auth/discord/login?next=%2Fbuilds%2Fadmin%2F",
        dl_webcore::ADMIN_ORIGIN
    );
    (StatusCode::FOUND, [(header::LOCATION, target)]).into_response()
}

async fn handle_heroes(State(app): State<SharedApp>) -> Response {
    match data::heroes_payload(&app.pool).await {
        Ok(payload) => Json(payload).into_response(),
        Err(err) => internal(err),
    }
}

async fn handle_tierlist(
    State(app): State<SharedApp>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(bucket) = parse_bucket(&params) else {
        return invalid_bucket();
    };
    let settings = match settings::read_settings(&app.pool).await {
        Ok(s) => s,
        Err(err) => return internal(err),
    };
    match data::tierlist_payload(&app.pool, &bucket, &settings).await {
        Ok(payload) => Json(payload).into_response(),
        Err(err) => internal(err),
    }
}

async fn handle_tierlist_history(
    State(app): State<SharedApp>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let Some(bucket) = parse_bucket(&params) else {
        return invalid_bucket();
    };
    let settings = match settings::read_settings(&app.pool).await {
        Ok(s) => s,
        Err(err) => return internal(err),
    };
    match data::history_payload(&app.pool, &bucket, &settings).await {
        Ok(payload) => Json(payload).into_response(),
        Err(err) => internal(err),
    }
}
