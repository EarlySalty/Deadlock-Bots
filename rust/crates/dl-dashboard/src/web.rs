//! HTTP-Schicht des Dashboards (:8766) — der Auth-Provider.
//!
//! Hier liegt der axum-Router mit den Login- und Delegations-Endpunkten.
//! Die eigentliche Sicherheits- und OAuth-Logik steckt in den getesteten
//! Bausteinen ([`crate::auth`], [`crate::authority`], [`crate::oauth`],
//! [`crate::oauth_state`], [`crate::session`]); die Handler bleiben dünn:
//! Request parsen → Baustein aufrufen → Antwort formen.
//!
//! WICHTIG: Der Server muss mit
//! `into_make_service_with_connect_info::<SocketAddr>()` gebunden werden —
//! die internen Routen sind loopback-only und brauchen die Peer-Adresse.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, MatchedPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dl_webcore::agent_access::{self, AgentGuard, AgentIssuer, AgentSession, Service};
use dl_webcore::dashboard::{
    attempt_cookie_name, hash_browser_token, is_attempt_cookie_name, is_browser_token,
    MAX_BROWSER_TOKENS,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::agent_rules::AGENT_RULES;
use crate::auth::{self, InternalReject};
use crate::authority::{
    decide_access, may_moderate, moderation, BrokerMemberLookup, MemberLookup, Moderation,
};
use crate::config::{AccessLevel, DashboardConfig};
use crate::db::DashboardDbError;
use crate::error_page::{ErrorPage, COMMUNITY_URL};
use crate::names::{BrokerNameResolver, NameResolver};
use crate::oauth::{
    extract_steam_connection_ids, extract_twitch_connection, DiscordUser, OAuthClient,
};
use crate::oauth_state::{NewOAuthState, OAuthState, OAuthStateStore};
use crate::operating_config::no_store;
use crate::page_data::{self, PageRights};
use crate::session::{NewSession, SessionStore};
use crate::{now_unix, now_unix_f64};

/// Name des Dashboard-Session-Cookies (opakes Token, serverseitig geprüft).
pub const SESSION_COOKIE: &str = "master_dash_session";
const LOGIN_COOKIE: &str = "master_dash_login";
const DEFAULT_SCOPE: &str = "identify guilds.members.read";
const OWN_LOGIN_STATE_TTL: f64 = 21_600.0; // 6 h, wie der OAuth-State
const ADMIN_LOGIN_URL: &str = "/auth/discord/login";
const ADMIN_STATE_PREFIX: &str = "admin.";
const TIERLIST_ADMIN_PATH: &str = "/builds/admin/";
const TIERLIST_ADMIN_URL: &str = "https://deutsche-deadlock-community.de/builds/admin/";
/// Scope des Twitch-Verknuepfungs-Flows (Button "Twitch verknüpfen").
pub const TWITCH_LINK_SCOPE: &str = "identify connections";
/// `requesting_service` und Flow-Typ des Twitch-Verknuepfungs-Flows.
pub const TWITCH_LINK_SERVICE: &str = "twitch-link";
pub const TWITCH_LINK_FLOW_TYPE: &str = "delegated:twitch-link";
/// Oeffentliche Abschlussseite nach dem Discord-Callback.
pub const TWITCH_LINK_DONE_PATH: &str = "/twitch-verknuepfen/fertig";
const TWITCH_LINK_DONE_ORIGIN: &str = "https://deutsche-deadlock-community.de";
const AUTH_MISCONFIGURED_MESSAGE: &str =
    "Die Anmeldung ist auf diesem Server gerade nicht eingerichtet.";

// ── App-Zustand ─────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct DashboardApp {
    inner: Arc<Inner>,
    agent_issuer: AgentIssuer,
}

struct Inner {
    cfg: DashboardConfig,
    pool: PgPool,
    data_dir: PathBuf,
    oauth: OAuthClient,
    states: OAuthStateStore,
    sessions: SessionStore,
    lookup: Arc<dyn MemberLookup>,
    names: Arc<dyn NameResolver>,
    ai: Option<Arc<dyn dl_ai::ChatProvider>>,
    lagebild_enabled: bool,
    /// In-Memory-States des Admin-Logins (≠ DB-gestützte delegierte States).
    login_states: Mutex<HashMap<String, LoginState>>,
    /// Per-IP-Zeitstempel für die Callback-Ratenbegrenzung.
    rate: Mutex<HashMap<String, Vec<f64>>>,
    broker_http: Option<reqwest::Client>,
    guild_stats_cache: Mutex<HashMap<Option<i64>, (Value, f64)>>,
    /// Laufstatus des asynchronen `dl-repostats`-Collectors.
    repo_refresh: Arc<tokio::sync::Mutex<crate::repo_activity::RepoRefreshState>>,
    agent_rejections: crate::agent_access::RejectionAggregator,
}

struct LoginState {
    next_path: String,
    retry_next: String,
    redirect_uri: String,
    browser_token_hash: String,
    created_at: f64,
}

fn build_scrim_lagebild_ai() -> Option<Arc<dyn dl_ai::ChatProvider>> {
    let cfg = match dl_ai::LlmProviderConfig::from_env(dl_core::runtime_config::lookup) {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(%err, "Scrim-Lagebild-AI-Konfiguration im Dashboard ungueltig");
            return None;
        }
    };
    match cfg.build_provider_for_env(
        dl_ai::LlmUseCase::ScrimLagebild,
        dl_core::runtime_config::lookup,
    ) {
        Ok(provider) => Some(provider),
        Err(err) => {
            tracing::warn!(%err, "Scrim-Lagebild-AI im Dashboard inaktiv");
            None
        }
    }
}

impl DashboardApp {
    /// Baut die App mit explizitem Mitglieds-Lookup und Namens-Resolver
    /// (für Tests).
    pub async fn new(
        cfg: DashboardConfig,
        pool: PgPool,
        lookup: Arc<dyn MemberLookup>,
        names: Arc<dyn NameResolver>,
    ) -> Result<Self, DashboardDbError> {
        Self::new_with_ai(cfg, pool, lookup, names, None).await
    }

    pub async fn new_with_ai(
        cfg: DashboardConfig,
        pool: PgPool,
        lookup: Arc<dyn MemberLookup>,
        names: Arc<dyn NameResolver>,
        ai: Option<Arc<dyn dl_ai::ChatProvider>>,
    ) -> Result<Self, DashboardDbError> {
        Self::build(cfg, pool, lookup, names, ai, true).await
    }

    async fn build(
        cfg: DashboardConfig,
        pool: PgPool,
        lookup: Arc<dyn MemberLookup>,
        names: Arc<dyn NameResolver>,
        ai: Option<Arc<dyn dl_ai::ChatProvider>>,
        lagebild_enabled: bool,
    ) -> Result<Self, DashboardDbError> {
        let oauth = OAuthClient::new(
            cfg.discord_client_id.clone(),
            cfg.discord_client_secret.clone(),
            cfg.discord_api_base.clone(),
        );
        let states = OAuthStateStore::new(pool.clone(), cfg.oauth_state_ttl_secs);
        let sessions =
            SessionStore::persistent(pool.clone(), cfg.session_ttl_secs, now_unix_f64()).await?;
        let data_dir = cfg.data_dir.clone();
        Ok(Self {
            agent_issuer: AgentIssuer::unconfigured(),
            inner: Arc::new(Inner {
                cfg,
                pool,
                data_dir,
                oauth,
                states,
                sessions,
                lookup,
                names,
                ai,
                lagebild_enabled,
                login_states: Mutex::new(HashMap::new()),
                rate: Mutex::new(HashMap::new()),
                broker_http: crate::public::broker_client(),
                guild_stats_cache: Mutex::new(HashMap::new()),
                repo_refresh: Arc::new(tokio::sync::Mutex::new(
                    crate::repo_activity::RepoRefreshState::default(),
                )),
                agent_rejections: crate::agent_access::RejectionAggregator::default(),
            }),
        })
    }

    /// Produktions-Konstruktor: Lookup und Namensauflösung gehen über den
    /// Master-Broker.
    pub async fn from_config(cfg: DashboardConfig, pool: PgPool) -> Result<Self, DashboardDbError> {
        let lookup = Arc::new(BrokerMemberLookup::new(cfg.broker_base.clone()));
        let names = Arc::new(BrokerNameResolver::new(cfg.broker_base.clone()));
        let lagebild_enabled = dl_squads::lagebild::enabled(dl_core::runtime_config::lookup);
        let ai = if lagebild_enabled {
            build_scrim_lagebild_ai()
        } else {
            None
        };
        Self::build(cfg, pool, lookup, names, ai, lagebild_enabled).await
    }

    #[must_use]
    pub fn with_agent_issuer(mut self, issuer: AgentIssuer) -> Self {
        self.agent_issuer = issuer;
        self
    }

    pub(crate) fn cfg(&self) -> &DashboardConfig {
        &self.inner.cfg
    }

    pub(crate) fn repo_refresh(
        &self,
    ) -> &Arc<tokio::sync::Mutex<crate::repo_activity::RepoRefreshState>> {
        &self.inner.repo_refresh
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.inner.pool
    }

    pub(crate) fn agent_rejections(&self) -> &crate::agent_access::RejectionAggregator {
        &self.inner.agent_rejections
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    pub(crate) fn repo_root(&self) -> Option<&Path> {
        self.data_dir().parent()
    }

    pub(crate) fn names(&self) -> &Arc<dyn NameResolver> {
        &self.inner.names
    }

    pub(crate) fn lagebild_enabled(&self) -> bool {
        self.inner.lagebild_enabled
    }

    pub(crate) fn ai_provider(&self) -> Option<Arc<dyn dl_ai::ChatProvider>> {
        self.inner.ai.clone()
    }

    pub(crate) fn audit_bot_user_id(&self) -> u64 {
        self.cfg().audit_bot_user_id
    }

    pub(crate) fn broker_base(&self) -> &str {
        &self.cfg().broker_base
    }

    pub(crate) fn broker_http(&self) -> Option<&reqwest::Client> {
        self.inner.broker_http.as_ref()
    }

    pub(crate) fn guild_stats_known(&self, guild: Option<i64>) -> Option<(Value, f64)> {
        self.inner
            .guild_stats_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&guild)
            .cloned()
    }

    pub(crate) fn set_guild_stats_cache(&self, guild: Option<i64>, value: Value, now: f64) {
        self.inner
            .guild_stats_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(guild, (value, now));
    }

    /// Auth-Gate für lesende `/api`-Routen: ohne erzwungene Auth offen, sonst
    /// gültige Session nötig (wie `_check_auth` ohne CSRF/Full-Access).
    pub(crate) async fn guard_read(&self, headers: &HeaderMap) -> Result<(), Response> {
        if agent_access::current().is_some() {
            return Ok(());
        }
        if self.cfg().auth_misconfigured() {
            return Err(auth_misconfigured_response());
        }
        if !self.cfg().auth_enforced() {
            return Ok(());
        }
        if self.session_from_headers(headers).await?.is_some() {
            Ok(())
        } else {
            Err(err_text(401, "Bitte melde dich mit Discord an."))
        }
    }

    /// Gate für Routen mit `required=True, require_full_access=True`: immer
    /// erzwungen, gültige Session mit Voll-Zugriff nötig (401/403 wie Original).
    pub(crate) async fn guard_full(&self, headers: &HeaderMap) -> Result<(), Response> {
        if agent_access::current().is_some() {
            return Ok(());
        }
        if self.cfg().auth_misconfigured() {
            return Err(auth_misconfigured_response());
        }
        match self.session_from_headers(headers).await? {
            Some(session) if session.has_full_access() => Ok(()),
            Some(_) => Err(err_text(403, "Dafür fehlt dir die Berechtigung.")),
            None => Err(err_text(401, "Bitte melde dich mit Discord an.")),
        }
    }

    /// Gate für mutierende Routen (POST/PUT/PATCH/DELETE): Session + Origin-
    /// Prüfung + CSRF-Token, dann ggf. Voll-Zugriff. Reihenfolge/Status wie
    /// `_check_auth` (401 Session, 403 Origin/CSRF/Full). Gibt die Session
    /// für das Audit-Log zurück.
    pub(crate) async fn guard_mutate(
        &self,
        headers: &HeaderMap,
        require_full: bool,
    ) -> Result<crate::session::Session, Response> {
        if self.cfg().auth_misconfigured() {
            return Err(auth_misconfigured_response());
        }
        let Some(session) = self.session_from_headers(headers).await? else {
            return Err(err_text(401, "Bitte melde dich mit Discord an."));
        };
        if !self.allowed_origin(headers) {
            return Err(err_text(
                403,
                "Die Anfrage kam von einer fremden Seite und wurde abgelehnt.",
            ));
        }
        if !check_csrf(headers, &session) {
            return Err(err_text(
                403,
                "Deine Sitzung ist abgelaufen. Bitte lade die Seite neu.",
            ));
        }
        if require_full && !session.has_full_access() {
            return Err(err_text(403, "Dafür fehlt dir die Berechtigung."));
        }
        Ok(session)
    }

    /// `_is_allowed_request_origin`: Origins werden aus Basis-URLs + Env
    /// geseedet; eine leere Liste ist Misconfig und schliesst ab.
    fn allowed_origin(&self, headers: &HeaderMap) -> bool {
        let allowed = &self.cfg().allowed_origins;
        if allowed.is_empty() {
            return false;
        }
        match request_origin(headers) {
            Some(origin) => allowed.iter().any(|a| a == &origin),
            None => false,
        }
    }

    fn login_states(&self) -> MutexGuard<'_, HashMap<String, LoginState>> {
        self.inner
            .login_states
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Ratenbegrenzung pro IP (gleitendes Fenster). `true` = erlaubt.
    fn rate_ok(&self, ip: &str, max: usize, window: f64, now: f64) -> bool {
        let mut map = self.inner.rate.lock().unwrap_or_else(|p| p.into_inner());
        let hits = map.entry(ip.to_string()).or_default();
        hits.retain(|t| now - *t < window);
        if hits.len() >= max {
            return false;
        }
        hits.push(now);
        true
    }

    pub(crate) async fn moderation(&self, user_id: u64) -> Moderation {
        moderation(self.inner.lookup.as_ref(), self.cfg(), user_id).await
    }

    /// Liest die aktuelle Session aus dem Cookie und verlängert sie gleitend.
    pub(crate) async fn session_from_headers(
        &self,
        headers: &HeaderMap,
    ) -> Result<Option<crate::session::Session>, Response> {
        let real_sessions_apply = agent_access::current().is_none()
            && !self.cfg().auth_misconfigured()
            && self.cfg().auth_enforced();
        if !real_sessions_apply {
            return Ok(None);
        }
        for session_id in read_cookies(headers, SESSION_COOKIE) {
            match self.inner.sessions.touch(&session_id, now_unix_f64()).await {
                Ok(Some(session)) => return Ok(Some(session)),
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(%error, "Admin-Session konnte nicht persistiert werden");
                    return Err(err_text(
                        500,
                        "Die Anmeldung konnte nicht gespeichert werden. Bitte versuche es erneut.",
                    ));
                }
            }
        }
        Ok(None)
    }
}

// ── Router ──────────────────────────────────────────────────────────────────

pub fn router(app: DashboardApp) -> Router {
    let guard = AgentGuard::new(app.agent_issuer.clone(), Service::DiscordAdmin, AGENT_RULES);
    let router = Router::new()
        .route(
            "/api/admin/betriebskonfiguration",
            get(crate::operating_config::get).patch(crate::operating_config::save),
        )
        .route(
            "/api/admin/steam-betriebskonfiguration",
            get(crate::operating_config::steam_get).patch(crate::operating_config::steam_save),
        )
        .route(
            "/api/admin/betriebskonfiguration.js",
            get(crate::operating_config::ui),
        )
        .route("/", get(index))
        .route("/admin", get(index))
        .route("/insights", get(insights_page))
        .route("/admin/mod-audit", get(crate::mod_audit::add_slash))
        .route("/admin/mod-audit/", get(crate::mod_audit::page))
        .route("/admin/mod-audit/app.js", get(crate::mod_audit::script))
        .route("/admin/mod-audit/report.js", get(crate::mod_audit::report))
        .route("/fonts/{name}", get(crate::fonts::serve))
        .route("/brand/{name}", get(crate::brand::serve))
        .route(
            "/assets/chart-4.4.6.umd.min.js",
            get(crate::vendor::chart_library),
        )
        .route("/api/auth/me", get(auth_me))
        .route("/auth/discord/login", get(login))
        .route("/auth/discord/callback", get(own_callback))
        .route("/callback/discord", get(callback))
        .route("/auth/logout", get(logout).post(logout))
        .route("/internal/v1/discord/initiate", post(initiate))
        .route("/internal/v1/discord/consume-result", post(consume_result))
        .route(
            "/internal/v1/discord/twitch-link/initiate",
            post(twitch_link_initiate),
        )
        .route(TWITCH_LINK_DONE_PATH, get(twitch_link_done))
        .route(
            "/internal/turnier/v1/discord/authorize-url",
            post(turnier_authorize_url),
        )
        .route(
            "/internal/turnier/v1/discord/session",
            post(turnier_session),
        )
        .route(
            "/internal/discord/v1/steam-link-session",
            post(steam_link_session),
        )
        .route(
            "/internal/twitch/v1/discord/authorize-url",
            post(twitch_authorize_url),
        )
        .route("/internal/twitch/v1/discord/session", post(twitch_session))
        .route(
            "/internal/twitch/v1/discord/validate-session",
            post(validate_session),
        )
        .route(
            "/internal/twitch/v1/discord/import-session",
            post(import_session),
        )
        .route(
            "/internal/twitch/v1/discord/revoke-session",
            post(revoke_session),
        )
        .route(
            "/internal/coaching/v1/no-show-ban",
            post(coaching_no_show_ban),
        )
        // Analytics-Reads (Phase 9b) — Session-gegatet, reine DB-Reads.
        .route("/api/server-stats", get(crate::server_stats::server_stats))
        .route("/api/member-events", get(crate::analytics::member_events))
        .route(
            "/api/message-activity",
            get(crate::analytics::message_activity),
        )
        .route("/api/voice-history", get(crate::analytics::voice_history))
        .route(
            "/api/repo-activity",
            get(crate::repo_activity::repo_activity),
        )
        .route(
            "/api/repo-activity/refresh",
            post(crate::repo_activity::repo_activity_refresh),
        )
        .route("/api/leave-surveys", get(crate::analytics::leave_surveys))
        .route("/api/leave-timing", get(crate::analytics::leave_timing))
        .route("/api/user-retention", get(crate::analytics::user_retention))
        .route("/api/voice-stats", get(crate::analytics::voice_stats))
        .route("/api/audit-log", get(crate::audit::audit_log))
        .route("/api/brain/overview", get(crate::brain::overview))
        .route("/api/brain/graph", get(crate::visual_brain::graph))
        .route(
            "/api/brain/retrieve",
            post(crate::visual_brain::retrieve)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/api/brain/graph-ui.js", get(crate::visual_brain::ui))
        .route(
            "/api/brain/knowledge-status",
            get(crate::visual_brain::knowledge_status),
        )
        .route(
            "/api/brain/graph-library.js",
            get(crate::visual_brain::library),
        )
        .route(
            "/api/co-player-network",
            get(crate::analytics::co_player_network),
        )
        .route(
            "/api/co-player-network/",
            get(crate::analytics::co_player_network),
        )
        .route("/api/insights/overview", get(crate::insights::overview))
        .route("/api/insights/growth", get(crate::insights::growth))
        .route("/api/insights/activation", get(crate::insights::activation))
        .route("/api/insights/retention", get(crate::insights::retention))
        .route("/api/insights/engagement", get(crate::insights::engagement))
        .route("/api/insights/audience", get(crate::insights::audience))
        .route(
            "/api/insights/top-invites",
            get(crate::insights::top_invites),
        )
        .route(
            "/api/insights/import",
            post(crate::insights::import)
                .layer(axum::extract::DefaultBodyLimit::max(30 * 1024 * 1024)),
        )
        // Deadlock-Konfiguration (Phase 9c) — Read-Seite, Full-Access.
        .route(
            "/api/deadlock/config",
            get(crate::deadlock::deadlock_config).post(crate::deadlock::deadlock_config_update),
        )
        .route(
            "/api/deadlock/heroes",
            get(crate::deadlock::deadlock_heroes).post(crate::deadlock::deadlock_upsert_hero),
        )
        .route(
            "/api/deadlock/heroes/{hero_id}",
            axum::routing::delete(crate::deadlock::deadlock_delete_hero),
        )
        .route("/api/clips/overview", get(crate::clips::overview))
        .route(
            "/api/reaction-roles",
            get(crate::reaction_roles::reaction_roles)
                .post(crate::reaction_roles::reaction_role_upsert),
        )
        .route(
            "/api/reaction-roles/{id}",
            axum::routing::delete(crate::reaction_roles::reaction_role_delete),
        )
        .route(
            "/api/scrim-runtime-control",
            get(crate::scrims::scrim_runtime_control)
                .post(crate::scrims::scrim_runtime_control_transition),
        )
        .merge(scrim_router(app.clone()))
        // Öffentlicher Austritts-Umfrage-Flow (Phase 9e) — token-basiert.
        // POST nimmt bis zu 5 Bilder (5 MiB) → Body-Limit hochsetzen.
        .route(
            "/api/leave-survey/{token}",
            get(crate::survey::leave_survey_get)
                .post(crate::survey::leave_survey_post)
                .layer(axum::extract::DefaultBodyLimit::max(30 * 1024 * 1024)),
        )
        // Admin-geschützter Abruf hochgeladener Umfrage-Bilder.
        .route(
            "/api/leave-surveys/image/{token}/{filename}",
            get(crate::survey::leave_survey_image),
        )
        // Öffentliche Endpunkte (Phase 9e) — kein Auth, CORS für die Website.
        .route(
            "/api/public/patch-notes",
            get(crate::public::patch_notes).options(crate::public::public_cors),
        )
        .route(
            "/api/public/guild-stats",
            get(crate::public::guild_stats).options(crate::public::public_cors),
        )
        .merge(crate::agent_access::router())
        .with_state(app);
    guard
        .protect(router)
        .layer(axum::middleware::from_fn(security_headers))
}

fn scrim_router(app: DashboardApp) -> Router<DashboardApp> {
    Router::new()
        .route("/api/scrims", get(crate::scrims::scrims_overview))
        .route(
            "/api/scrims/matches",
            post(crate::scrims::scrims_create_match),
        )
        .route(
            "/api/scrims/match-requests/defaults",
            get(crate::scrims::scrims_match_request_defaults),
        )
        .route(
            "/api/scrims/slot-presets",
            post(crate::scrims::scrims_create_slot_preset),
        )
        .route(
            "/api/scrims/slot-presets/{preset_id}",
            axum::routing::put(crate::scrims::scrims_update_slot_preset)
                .delete(crate::scrims::scrims_delete_slot_preset),
        )
        .route(
            "/api/scrims/match-requests",
            post(crate::scrims::scrims_create_match_request_batch),
        )
        .route(
            "/api/scrims/match-requests/{batch_id}/summary",
            get(crate::scrims::scrims_match_request_summary),
        )
        .route(
            "/api/scrims/match-requests/{request_id}/release",
            post(crate::scrims::scrims_release_match_request),
        )
        .route(
            "/api/scrims/match-requests/{request_id}/reminders",
            post(crate::scrims::scrims_create_match_request_reminder),
        )
        .route(
            "/api/scrims/matches/{match_id}/start",
            post(crate::scrims::scrims_start_match),
        )
        .route(
            "/api/scrims/matches/{match_id}/lobby-card",
            post(crate::scrims::scrims_post_lobby_card),
        )
        .route(
            "/api/scrims/matches/{match_id}/lobby-code",
            post(crate::scrims::scrims_set_lobby_code),
        )
        .route(
            "/api/scrims/matches/{match_id}/match-ids",
            post(crate::scrims::scrims_add_match_id),
        )
        .route(
            "/api/scrims/matches/{match_id}/result",
            post(crate::scrims::scrims_request_result),
        )
        .route(
            "/api/scrims/teams/{team_id}/lagebild/corrections",
            post(crate::scrims::scrims_create_lagebild_correction),
        )
        .route(
            "/api/scrims/participants/{participant_id}/notes",
            post(crate::scrims::scrims_update_participant_notes),
        )
        .layer(axum::middleware::from_fn_with_state(
            app,
            gate_scrim_mutation,
        ))
}

async fn gate_scrim_mutation(
    State(app): State<DashboardApp>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let method = request.method().clone();
    if ![Method::POST, Method::PUT, Method::PATCH, Method::DELETE].contains(&method) {
        return next.run(request).await;
    }
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or_else(|| request.uri().path())
        .to_string();
    if route == "/api/scrims/teams/{team_id}/lagebild/corrections" {
        return next.run(request).await;
    }
    // Dieser Check ist nur ein schneller Vorfilter; die Absicherung liegt in der Schreibtransaktion.
    if let Err(error) =
        dl_central_db::scrim_runtime::require_local_scrim_write(app.pool(), &route, method.as_str())
            .await
    {
        return crate::scrims::scrim_runtime_refusal(&error);
    }
    next.run(request).await
}

async fn security_headers(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if !headers.contains_key(header::X_FRAME_OPTIONS) {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    if !headers.contains_key(header::X_CONTENT_TYPE_OPTIONS) {
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
    }
    if !headers.contains_key("X-XSS-Protection") {
        headers.insert(
            "X-XSS-Protection",
            HeaderValue::from_static("1; mode=block"),
        );
    }
    if !headers.contains_key(header::REFERRER_POLICY) {
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("strict-origin-when-cross-origin"),
        );
    }
    if !headers.contains_key("Permissions-Policy") {
        headers.insert(
            "Permissions-Policy",
            HeaderValue::from_static("geolocation=(), microphone=(), camera=(), payment=()"),
        );
    }
    response
}

// ── Browser-Routen (Login/Callback/Logout) ──────────────────────────────────

/// Escaping wie Pythons `html.escape(quote=True)` — für in HTML eingesetzte
/// Werte (hier das Nutzer-Label, das aus der Session stammt).
pub(crate) fn html_escape_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

/// Lädt SPA-Dateien. Das zentrale Admin-Dashboard wird in die Binary eingebettet,
/// damit Frontend und Backend aus demselben Commit stammen. Andere Dateien bleiben
/// als Laufzeit-Fallback aus `service/static/` lesbar.
async fn load_static_html(app: &DashboardApp, name: &str) -> Option<String> {
    if name == "dashboard.html" {
        return Some(include_str!("../../../../service/static/dashboard.html").to_string());
    }

    let repo_root = app.repo_root()?;
    tokio::fs::read_to_string(repo_root.join("service/static").join(name))
        .await
        .ok()
}

enum Viewer {
    Agent(String),
    Member {
        name: String,
        full: bool,
        mod_audit: bool,
    },
    Anonymous,
}

impl Viewer {
    fn label(&self) -> String {
        match self {
            Self::Agent(name) => format!("Agenten-Sitzung: {}", known_name(name)),
            Self::Member { name, .. } => format!("Angemeldet: {}", known_name(name)),
            Self::Anonymous => "Nicht angemeldet".to_string(),
        }
    }

    fn rights(&self) -> PageRights {
        let full = match self {
            Self::Agent(_) => true,
            Self::Member { full, .. } => *full,
            Self::Anonymous => false,
        };
        PageRights { read: true, full }
    }

    fn mod_audit_display(&self) -> &'static str {
        match self {
            Self::Member {
                mod_audit: true, ..
            } => "inline-flex",
            _ => "none",
        }
    }

    fn link_display(&self) -> [&'static str; 3] {
        match self {
            Self::Anonymous => ["inline-flex", "none", "none"],
            Self::Member { .. } => ["none", "inline-flex", "none"],
            Self::Agent(_) => ["none", "none", "inline-flex"],
        }
    }
}

fn known_name(name: &str) -> &str {
    if name.is_empty() {
        "Unbekannt"
    } else {
        name
    }
}

fn fill_placeholders(template: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let found = values
            .iter()
            .find(|(placeholder, _)| rest[start..].starts_with(placeholder));
        let (end, skip, value) = match found {
            Some((placeholder, value)) => (start, placeholder.len(), *value),
            None => (start + 1, 0, ""),
        };
        filled.push_str(&rest[..end]);
        filled.push_str(value);
        rest = &rest[end + skip..];
    }
    filled.push_str(rest);
    filled
}

fn render_spa(template: &str, viewer: &Viewer, page_data: &Value) -> Response {
    let label = html_escape_attr(&viewer.label());
    let data = page_data::script_json(page_data);
    let [login, logout, agent_exit] = viewer.link_display();
    let rendered = fill_placeholders(
        template,
        &[
            ("{{AUTH_USER_LABEL}}", &label),
            ("{{DISCORD_LOGIN_URL}}", "/auth/discord/login?next=%2Fadmin"),
            ("{{AUTH_LOGOUT_URL}}", "/auth/logout"),
            ("{{AUTH_LOGIN_DISPLAY}}", login),
            ("{{AUTH_LOGOUT_DISPLAY}}", logout),
            ("{{AUTH_AGENT_EXIT_DISPLAY}}", agent_exit),
            ("{{MOD_AUDIT_DISPLAY}}", viewer.mod_audit_display()),
            ("{{PAGE_DATA}}", &data),
        ],
    );
    no_store(
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            rendered,
        )
            .into_response(),
    )
}

/// `/` und `/admin` — liefert die Dashboard-SPA mit Anmeldestand und Startdaten
/// (Port von `_handle_index`). Bei erzwungener Auth ohne Session → Discord-Login.
async fn index(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Some(agent) = agent_access::current() {
        return spa(&app, Viewer::Agent(agent.identity.display_name.clone())).await;
    }
    if app.cfg().auth_misconfigured() {
        return misconfigured_page("/admin");
    }
    let Ok(session) = app.session_from_headers(&headers).await else {
        return session_check_failed_page("/admin");
    };
    if app.cfg().auth_enforced() && session.is_none() {
        return redirect("/auth/discord/login?next=%2Fadmin", None);
    }
    let viewer = match session {
        Some(session) => Viewer::Member {
            full: session.has_full_access(),
            mod_audit: app.cfg().mod_audit_dir.is_some()
                && session.has_full_access()
                && may_moderate(&session.reason),
            name: session.display_name,
        },
        None => Viewer::Anonymous,
    };
    spa(&app, viewer).await
}

async fn spa(app: &DashboardApp, viewer: Viewer) -> Response {
    let Some(html) = load_static_html(app, "dashboard.html").await else {
        return ErrorPage {
            status: 500,
            heading: "Dashboard nicht geladen",
            message: "Das Dashboard konnte nicht geladen werden.",
            way_label: "Erneut versuchen",
            way_href: "/admin",
        }
        .into_response();
    };
    let data = page_data::load(app, viewer.rights()).await;
    render_spa(&html, &viewer, &data)
}

/// Alte Insights-Adresse: gleiche Auth wie bisher, anschließend gemeinsame Shell.
async fn insights_page(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if agent_access::current().is_some() {
        return redirect("/admin#insights", None);
    }
    if app.cfg().auth_misconfigured() {
        return misconfigured_page("/insights");
    }
    let Ok(session) = app.session_from_headers(&headers).await else {
        return session_check_failed_page("/insights");
    };
    if app.cfg().auth_enforced() && session.is_none() {
        return redirect("/auth/discord/login?next=%2Finsights", None);
    }
    redirect("/admin#insights", None)
}

async fn auth_me(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Some(agent) = agent_access::current() {
        return agent_me(&agent);
    }
    if app.cfg().auth_misconfigured() {
        return auth_misconfigured_response();
    }
    if !app.cfg().auth_enforced() {
        return ok_json(json!({
            "enabled": false,
            "authenticated": false,
            "mode": "none",
        }));
    }
    match app.session_from_headers(&headers).await {
        Ok(Some(session)) => ok_json(json!({
            "enabled": true,
            "authenticated": true,
            "mode": "discord",
            "user": {
                "id": session.user_id.to_string(),
                "display_name": session.display_name,
                "username": session.username,
            },
            "csrf_token": session.csrf_token,
        })),
        Ok(None) => err_text(401, "Bitte melde dich mit Discord an."),
        Err(resp) => resp,
    }
}

fn agent_me(agent: &AgentSession) -> Response {
    ok_json(json!({
        "enabled": true,
        "authenticated": true,
        "mode": "agent",
        "user": {
            "id": agent.discord_user_id().to_string(),
            "display_name": agent.identity.display_name,
            "username": agent.identity.twitch_login,
        },
    }))
}

async fn login(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let now = now_unix_f64();
    let requested_next = params.get("next").map(String::as_str).unwrap_or("");
    if !app.rate_ok(&peer.ip().to_string(), 10, 60.0, now) {
        return ErrorPage {
            status: 429,
            heading: "Kurz warten",
            message: "Zu viele Anmeldeversuche. Bitte versuche es in einer Minute erneut.",
            way_label: "Erneut anmelden",
            way_href: &login_href(app.cfg(), requested_next),
        }
        .into_response();
    }
    if app.cfg().auth_misconfigured() {
        return misconfigured_page(&login_href(app.cfg(), requested_next));
    }
    if !app.cfg().auth_enforced() {
        return redirect("/admin", None);
    }
    let next_path = login_next_path(app.cfg(), requested_next);
    let retry_next = retry_next(requested_next);
    let redirect_uri = app.cfg().discord_redirect_uri.clone();
    let state = format!("{ADMIN_STATE_PREFIX}{}", crate::token::session_token());
    let browser_token = crate::token::session_token();
    let browser_token_hash = hash_browser_token(&browser_token);
    {
        let mut states = app.login_states();
        prune_login_states(&mut states, now);
        states.insert(
            state.clone(),
            LoginState {
                next_path,
                retry_next,
                redirect_uri: redirect_uri.clone(),
                browser_token_hash,
                created_at: now,
            },
        );
    }
    let authorize_url = app
        .inner
        .oauth
        .authorize_url("identify", &redirect_uri, &state);
    let cookie_name = attempt_cookie_name(LOGIN_COOKIE, &state);
    let cookie = build_cookie(
        &cookie_name,
        &browser_token,
        OWN_LOGIN_STATE_TTL as i64,
        request_is_secure(&headers, app.cfg()),
        session_cookie_domain(&redirect_uri).as_deref(),
    );
    redirect(&authorize_url, Some(cookie))
}

/// `/callback/discord` — delegierter Flow ODER (Fallback) Admin-Login.
async fn callback(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let now_f = now_unix_f64();
    let state = params.get("state").map(|s| s.trim()).unwrap_or("");
    let admin = state.starts_with(ADMIN_STATE_PREFIX);
    if !app.rate_ok(&peer.ip().to_string(), 20, 60.0, now_f) {
        return callback_page(&app, admin, state, CallbackFailure::TooMany);
    }
    if !app.cfg().discord_oauth_configured() {
        return callback_page(&app, admin, state, CallbackFailure::Misconfigured);
    }
    if state.is_empty() {
        return callback_page(&app, admin, state, CallbackFailure::Expired);
    }
    let now = now_unix();
    let state_data = match app.inner.states.validate(state, now).await {
        Ok(Some(data)) => data,
        Ok(None) => {
            if admin || app.login_states().contains_key(state) {
                return own_login_complete(&app, state, &params, &headers).await;
            }
            return callback_page(&app, admin, state, CallbackFailure::Expired);
        }
        Err(error) => {
            tracing::error!(%error, "OAuth-State nicht lesbar");
            return callback_page(&app, admin, state, CallbackFailure::Store);
        }
    };
    if state_data.provider.trim().to_lowercase() != "discord" {
        return callback_page(&app, admin, state, CallbackFailure::Expired);
    }

    let is_delegated = state_data.flow_type.starts_with("delegated:");
    let is_result_state = state_data
        .metadata
        .as_ref()
        .is_some_and(|metadata| metadata.get(ORIGIN_STATE_KEY).is_some());
    if is_result_state {
        return callback_page(&app, admin, state, CallbackFailure::Expired);
    }
    match app.inner.states.consume(state, now).await {
        Ok(true) => {}
        _ => return callback_page(&app, admin, state, CallbackFailure::Expired),
    }

    let redirect_after = auth::safe_href(&state_data.redirect_after, "/admin");
    let (result_state, metadata) = if is_delegated {
        let Some(issued) = issue_result_state(&app, &state_data, now).await else {
            return callback_page(&app, admin, state, CallbackFailure::Store);
        };
        issued
    } else {
        let metadata = state_data.metadata.clone().unwrap_or(Value::Null);
        (state.to_string(), metadata)
    };
    let state = result_state.as_str();
    let completed_at = now;

    let error = params.get("error").map(|s| s.trim()).unwrap_or("");
    if !error.is_empty() {
        store_oauth_error(&app, state, &metadata, completed_at, error).await;
        return delegated_redirect(&redirect_after, is_delegated, state);
    }
    let code = params.get("code").map(|s| s.trim()).unwrap_or("");
    if code.is_empty() {
        store_oauth_error(&app, state, &metadata, completed_at, "missing_code").await;
        return delegated_redirect(&redirect_after, is_delegated, state);
    }
    let redirect_uri = metadata
        .get("redirect_uri")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| app.cfg().discord_redirect_uri.clone());

    let token = app.inner.oauth.exchange_code(code, &redirect_uri).await;
    let Some(token) = token.filter(|t| !t.access_token.trim().is_empty()) else {
        store_oauth_error(
            &app,
            state,
            &metadata,
            completed_at,
            "token_exchange_failed",
        )
        .await;
        return delegated_redirect(&redirect_after, is_delegated, state);
    };

    let user = app.inner.oauth.fetch_user(&token.access_token).await;
    if state_data.flow_type == TWITCH_LINK_FLOW_TYPE {
        // Twitch-Verknuepfung: sofort verarbeiten, das Token wird nie abgelegt.
        let result =
            twitch_link_callback_result(&app, &token.access_token, user, completed_at).await;
        store_oauth_result(&app, state, &metadata, result).await;
        return delegated_redirect(&redirect_after, is_delegated, state);
    }
    let mut result = Map::new();
    result.insert("provider".into(), json!("discord"));
    result.insert("status".into(), json!("success"));
    result.insert("completed_at".into(), json!(completed_at));
    result.insert(
        "token".into(),
        serde_json::to_value(&token).unwrap_or(Value::Null),
    );
    if let Some(user) = user {
        result.insert(
            "user".into(),
            serde_json::to_value(&user).unwrap_or(Value::Null),
        );
    }
    store_oauth_result(&app, state, &metadata, Value::Object(result)).await;
    delegated_redirect(&redirect_after, is_delegated, state)
}

/// `/auth/discord/callback` — reiner Admin-Login-Callback.
async fn own_callback(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let now = now_unix_f64();
    let state = params.get("state").map(|s| s.trim()).unwrap_or("");
    if !app.rate_ok(&peer.ip().to_string(), 20, 60.0, now) {
        return callback_page(&app, true, state, CallbackFailure::TooMany);
    }
    own_login_complete(&app, state, &params, &headers).await
}

/// Gemeinsamer Admin-Login-Abschluss (Code → Profil → Zugriffsentscheidung →
/// Session). Wird von beiden Callback-Routen genutzt.
async fn own_login_complete(
    app: &DashboardApp,
    state: &str,
    params: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Response {
    if app.cfg().auth_misconfigured() {
        return callback_page(app, true, state, CallbackFailure::Misconfigured);
    }
    if !app.cfg().auth_enforced() {
        return redirect("/admin", None);
    }
    let error = params.get("error").map(|s| s.trim()).unwrap_or("");
    let code = params.get("code").map(|s| s.trim()).unwrap_or("");
    if state.is_empty() {
        if !error.is_empty() {
            tracing::warn!(%error, "Discord OAuth abgelehnt");
            return sign_in_page(
                app.cfg(),
                "",
                401,
                "Anmeldung abgebrochen",
                "Die Anmeldung über Discord wurde abgebrochen oder ist fehlgeschlagen. \
                 Du bist nicht angemeldet.",
            );
        }
        return callback_page(app, true, state, CallbackFailure::Expired);
    }

    let now = now_unix_f64();
    let cookie_name = attempt_cookie_name(LOGIN_COOKIE, state);
    let browser_tokens = read_cookies(headers, &cookie_name);
    let had_attempt_cookie = !browser_tokens.is_empty();
    let secure = request_is_secure(headers, app.cfg());
    let domain = session_cookie_domain(&app.cfg().discord_redirect_uri);
    let clear_attempt = |mut response: Response| -> Response {
        if let Ok(value) =
            HeaderValue::from_str(&clear_cookie(&cookie_name, secure, domain.as_deref()))
        {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
        response
    };

    let mut rejected_next = String::new();
    let outcome = {
        let mut states = app.login_states();
        prune_login_states(&mut states, now);
        if let Some(pending) = states
            .get(state)
            .filter(|pending| !started_by(pending, &browser_tokens))
        {
            tracing::warn!("Admin-Login ohne Anmelde-Cookie dieses Browsers abgewiesen");
            rejected_next.clone_from(&pending.retry_next);
            Err(CallbackFailure::WrongBrowser)
        } else {
            states.remove(state).ok_or(CallbackFailure::Expired)
        }
    };
    let login_state = match outcome {
        Ok(login_state) => login_state,
        Err(CallbackFailure::WrongBrowser) => {
            let response = retry_page(app.cfg(), &rejected_next, CallbackFailure::WrongBrowser);
            return if had_attempt_cookie {
                clear_attempt(response)
            } else {
                response
            };
        }
        Err(failure) => {
            let response = if !error.is_empty() {
                tracing::warn!(%error, "Discord OAuth abgelehnt");
                sign_in_page(
                    app.cfg(),
                    "",
                    401,
                    "Anmeldung abgebrochen",
                    "Die Anmeldung über Discord wurde abgebrochen oder ist fehlgeschlagen. \
                     Du bist nicht angemeldet.",
                )
            } else {
                callback_page(app, true, state, failure)
            };
            return if had_attempt_cookie {
                clear_attempt(response)
            } else {
                response
            };
        }
    };

    if !error.is_empty() {
        tracing::warn!(%error, "Discord OAuth abgelehnt");
        return clear_attempt(sign_in_page(
            app.cfg(),
            &login_state.retry_next,
            401,
            "Anmeldung abgebrochen",
            "Die Anmeldung über Discord wurde abgebrochen oder ist fehlgeschlagen. \
             Du bist nicht angemeldet.",
        ));
    }
    if code.is_empty() {
        return clear_attempt(retry_page(
            app.cfg(),
            &login_state.retry_next,
            CallbackFailure::Expired,
        ));
    }

    let token = app
        .inner
        .oauth
        .exchange_code(code, &login_state.redirect_uri)
        .await;
    let Some(token) = token.filter(|t| !t.access_token.trim().is_empty()) else {
        return clear_attempt(sign_in_page(
            app.cfg(),
            &login_state.retry_next,
            401,
            "Anmeldung fehlgeschlagen",
            "Die Anmeldung über Discord hat nicht geklappt. Bitte versuche es erneut.",
        ));
    };
    let Some(user) = app.inner.oauth.fetch_user(&token.access_token).await else {
        return clear_attempt(profile_failed_page(app.cfg(), &login_state.retry_next));
    };
    let Some(user_id) = user.id_u64() else {
        return clear_attempt(profile_failed_page(app.cfg(), &login_state.retry_next));
    };

    let info = app
        .inner
        .lookup
        .member_access(Some(dl_squads::lagebild::MAIN_GUILD_ID), user_id)
        .await;
    let role_unknown = info.is_none();
    let outcome = decide_access(app.cfg(), user_id, &info.unwrap_or_default());
    let Some(level) = outcome.level else {
        if role_unknown {
            tracing::warn!(
                user_id,
                "dashboard login undecided, role lookup unavailable"
            );
            return clear_attempt(sign_in_page(
                app.cfg(),
                &login_state.retry_next,
                503,
                "Rolle nicht prüfbar",
                "Deine Rolle konnte gerade nicht geprüft werden. Bitte melde dich in ein paar \
                 Minuten erneut an.",
            ));
        }
        tracing::warn!(
            user_id,
            reason = outcome.reason,
            "AUDIT dashboard login denied"
        );
        return clear_attempt(sign_in_page(
            app.cfg(),
            &login_state.retry_next,
            403,
            "Kein Zugriff",
            "Kein Zugriff auf das Admin-Dashboard. Benötigt: Administrator-Recht, \
             Moderator-Rolle oder die Rolle „DC Admin Dashboard“.",
        ));
    };

    let session_id = match app
        .inner
        .sessions
        .create(
            NewSession {
                user_id,
                username: user.username.clone(),
                display_name: user.display_name(),
                reason: outcome.reason.to_string(),
                access_level: level,
            },
            now,
        )
        .await
    {
        Ok(session_id) => session_id,
        Err(error) => {
            tracing::error!(%error, "Admin-Session konnte nicht persistiert werden");
            return clear_attempt(retry_page(
                app.cfg(),
                &login_state.retry_next,
                CallbackFailure::Store,
            ));
        }
    };
    let cookie = build_session_cookie(
        &session_id,
        app.cfg().session_ttl_secs,
        secure,
        domain.as_deref(),
    );
    clear_attempt(redirect(
        &auth::safe_href(&login_state.next_path, "/admin"),
        Some(cookie),
    ))
}

async fn logout(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    for session_id in read_cookies(&headers, SESSION_COOKIE) {
        if let Err(error) = app.inner.sessions.remove(&session_id).await {
            tracing::error!(%error, "Persistierte Admin-Session konnte nicht gelöscht werden");
            return ErrorPage {
                status: 500,
                heading: "Abmelden hat nicht geklappt",
                message: "Du bist noch angemeldet. Bitte melde dich noch einmal ab. \
                          Auf einem gemeinsam genutzten Gerät schließe den Browser erst, \
                          wenn das geklappt hat.",
                way_label: "Erneut abmelden",
                way_href: "/auth/logout",
            }
            .into_response();
        }
    }
    let target = if app.cfg().auth_enforced() {
        ADMIN_LOGIN_URL
    } else {
        "/admin"
    };
    let secure = request_is_secure(&headers, app.cfg());
    let domain = session_cookie_domain(&app.cfg().discord_redirect_uri);
    let mut response = redirect(
        &auth::safe_href(target, "/admin"),
        Some(clear_session_cookie(secure, domain.as_deref())),
    );
    if let Ok(value) = HeaderValue::from_str(&clear_cookie(LOGIN_COOKIE, secure, domain.as_deref()))
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    for name in attempt_cookie_names(&headers, LOGIN_COOKIE) {
        if let Ok(value) = HeaderValue::from_str(&clear_cookie(&name, secure, domain.as_deref())) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
    response
}

// ── Interne Routen: delegierter Flow ────────────────────────────────────────

async fn initiate(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_any(&app, &peer, &headers) {
        return resp;
    }
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let payload = match parse_obj(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let scope = string_field(&payload, "scope").unwrap_or_else(|| DEFAULT_SCOPE.to_string());
    let redirect_after = string_field(&payload, "redirect_after").unwrap_or_default();
    let requesting_service = string_field(&payload, "requesting_service").unwrap_or_default();
    let service_metadata = payload
        .get("metadata")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    if redirect_after.is_empty() || !auth::is_allowed_redirect_after(&redirect_after) {
        return err_json(400, "invalid_redirect_after");
    }
    if requesting_service.is_empty() {
        return err_json(400, "missing_requesting_service");
    }

    let browser_token = match parse_optional_browser_token(&payload) {
        Ok(token) => token,
        Err(resp) => return resp,
    };

    let state = crate::token::session_token();
    let redirect_uri = app.cfg().discord_redirect_uri.clone();
    let mut metadata = Map::new();
    for (key, value) in service_metadata {
        if !is_reserved_metadata_key(&key) {
            metadata.insert(key, value);
        }
    }
    metadata.insert("redirect_uri".into(), json!(redirect_uri));
    metadata.insert("scope".into(), json!(scope));
    if let Some(browser_token) = browser_token {
        metadata.insert(
            BROWSER_TOKEN_HASH_KEY.into(),
            json!(hash_browser_token(&browser_token)),
        );
    }
    let metadata = Value::Object(metadata);

    let created = app
        .inner
        .states
        .create(
            NewOAuthState {
                state: &state,
                provider: "discord",
                flow_type: &format!("delegated:{requesting_service}"),
                redirect_after: &redirect_after,
                metadata: Some(&metadata),
                requesting_service: Some(&requesting_service),
            },
            now_unix(),
        )
        .await;
    if let Err(error) = created {
        tracing::error!(%error, "OAuth-State nicht anlegbar");
        return err_json(500, "state_create_failed");
    }

    let authorize_url = app.inner.oauth.authorize_url(&scope, &redirect_uri, &state);
    ok_json(json!({
        "authorize_url": authorize_url,
        "state_id": state,
        "state_ttl_seconds": app.cfg().oauth_state_ttl_secs,
    }))
}

async fn consume_result(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_any(&app, &peer, &headers) {
        return resp;
    }
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let payload = match parse_obj(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let state_id = string_field(&payload, "state_id").unwrap_or_default();
    if state_id.is_empty() {
        return err_json(400, "missing_state_id");
    }
    let now = now_unix();
    let state_data = match app.inner.states.validate(&state_id, now).await {
        Ok(Some(data)) => data,
        Ok(None) => return err_json(404, "state_not_found_or_expired"),
        Err(error) => {
            tracing::error!(%error, "OAuth-State nicht lesbar");
            return err_json(500, "state_lookup_failed");
        }
    };

    let metadata = state_data
        .metadata
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(requesting_service) = string_field(&payload, "requesting_service") {
        if state_data.requesting_service.as_deref() != Some(requesting_service.as_str()) {
            tracing::warn!(
                expected = ?state_data.requesting_service,
                got = %requesting_service,
                "Delegierter OAuth-Login für falschen Dienst abgewiesen"
            );
            return err_json(403, "service_mismatch");
        }
    }
    let expected_browser_hash = metadata.get(BROWSER_TOKEN_HASH_KEY).and_then(Value::as_str);
    let has_legacy_browser_token = metadata.get(BROWSER_TOKEN_KEY).is_some();
    let (browser_check_requested, provided_tokens) = match extract_browser_tokens(&payload) {
        Ok(parsed) => parsed,
        Err(resp) => return resp,
    };
    if has_legacy_browser_token && expected_browser_hash.is_none() {
        tracing::warn!("Vor-Deploy OAuth-State ohne Token-Hash abgewiesen");
        return err_json(403, "browser_mismatch");
    }
    match expected_browser_hash {
        Some(expected) if !token_matches_any_hash(expected, &provided_tokens) => {
            tracing::warn!("Delegierter OAuth-Login ohne passendes Browser-Token abgewiesen");
            return err_json(403, "browser_mismatch");
        }
        None if browser_check_requested => {
            tracing::warn!("Ungebundener OAuth-State für Browser-gebundenen Abruf abgewiesen");
            return err_json(403, "browser_mismatch");
        }
        _ => {}
    }
    let Some(oauth_result) = metadata.get("oauth_result").and_then(Value::as_object) else {
        return err_json(202, "oauth_not_completed");
    };
    match app.inner.states.consume(&state_id, now).await {
        Ok(true) => {}
        Ok(false) => return err_json(409, "state_already_consumed"),
        Err(error) => {
            tracing::error!(%error, "OAuth-State nicht verbrauchbar");
            return err_json(500, "state_consume_failed");
        }
    }
    let origin_state = metadata.get(ORIGIN_STATE_KEY).cloned();
    if oauth_result.get("status").and_then(Value::as_str) == Some("error") {
        let code = oauth_result
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("oauth_failed");
        let mut body = json!({ "error": code });
        if let Some(origin) = origin_state {
            body["origin_state_id"] = origin;
        }
        return (StatusCode::BAD_REQUEST, Json(body)).into_response();
    }

    let token_obj = oauth_result.get("token").and_then(Value::as_object);
    let access_token = token_obj
        .and_then(|t| t.get("access_token"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let user = oauth_result
        .get("user")
        .cloned()
        .and_then(|v| serde_json::from_value::<DiscordUser>(v).ok())
        .and_then(|user| user.id_u64().map(|user_id| (user, user_id)));
    let Some((user, user_id)) = user else {
        tracing::error!("Gespeichertes OAuth-Ergebnis ohne gültigen Discord-Nutzer");
        let mut body = json!({ "error": "invalid_discord_user" });
        if let Some(origin) = origin_state {
            body["origin_state_id"] = origin;
        }
        return (StatusCode::BAD_GATEWAY, Json(body)).into_response();
    };

    let guild_id = metadata.get("guild_id").and_then(coerce_u64);
    let discord_roles = lookup_role_strings(&app, guild_id, user_id).await;

    let service_metadata: Map<String, Value> = metadata
        .iter()
        .filter(|(k, _)| !is_reserved_metadata_key(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();

    let mut result = json!({
        "discord_id": user_id.to_string(),
        "discord_name": user.delegated_name(),
        "discord_avatar": user.avatar_url().unwrap_or_default(),
        "discord_roles_known": discord_roles.is_some(),
        "discord_roles": discord_roles.unwrap_or_default(),
        "service_metadata": service_metadata,
        "browser_bound": expected_browser_hash.is_some(),
    });
    if let Some(origin) = origin_state {
        result["origin_state_id"] = origin;
    }

    // Bereits im Callback verarbeitete Twitch-Verknuepfung (eigener Flow).
    if let Some(code) = oauth_result.get("twitch_link") {
        result["twitch_link"] = code.clone();
        result["twitch_connection"] = oauth_result
            .get("twitch_connection")
            .cloned()
            .unwrap_or(Value::Null);
    }
    let scope = metadata.get("scope").and_then(Value::as_str).unwrap_or("");
    if scope.contains("connections") && !access_token.is_empty() {
        let connections = app.inner.oauth.fetch_connections(&access_token).await;
        if let Some(connections) = &connections {
            result["steam_connection_ids"] = json!(extract_steam_connection_ids(connections));
        }
        let outcome = link_twitch(&app, user_id, connections.as_deref()).await;
        result["twitch_link"] = json!(outcome.code());
        result["twitch_connection"] = outcome.connection_json();
    }
    ok_json(result)
}

// ── Twitch-Verknuepfung (Button im Verify-Panel) ────────────────────────────

/// Ergebnis einer Twitch-Verknuepfung aus den Discord-Connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchLinkOutcome {
    Linked(dl_central_db::TwitchConnection),
    NoTwitchConnection,
    PrivacyOptedOut,
    ConnectionsUnavailable,
    StoreFailed,
}

impl TwitchLinkOutcome {
    pub fn code(&self) -> &'static str {
        match self {
            TwitchLinkOutcome::Linked(_) => "linked",
            TwitchLinkOutcome::NoTwitchConnection => "no_twitch_connection",
            TwitchLinkOutcome::PrivacyOptedOut => "privacy_opted_out",
            TwitchLinkOutcome::ConnectionsUnavailable => "connections_unavailable",
            TwitchLinkOutcome::StoreFailed => "store_failed",
        }
    }

    fn connection_json(&self) -> Value {
        match self {
            TwitchLinkOutcome::Linked(conn) => json!({
                "twitch_user_id": conn.twitch_user_id,
                "twitch_login": conn.twitch_login,
                "verified": conn.verified,
            }),
            _ => Value::Null,
        }
    }
}

/// Extrahiert die Twitch-Verbindung und speichert sie per Upsert
/// (`core.discord_platform_connections`). Ohne Twitch-Verbindung wird nichts
/// geschrieben. Logs tragen nur IDs, keine Logins.
async fn link_twitch(
    app: &DashboardApp,
    user_id: u64,
    connections: Option<&[Value]>,
) -> TwitchLinkOutcome {
    let Some(connections) = connections else {
        tracing::warn!(
            discord_id = user_id,
            "Twitch-Verknuepfung fehlgeschlagen: Discord-Verbindungen nicht abrufbar"
        );
        return TwitchLinkOutcome::ConnectionsUnavailable;
    };
    let Some(connection) = extract_twitch_connection(connections) else {
        tracing::info!(
            discord_id = user_id,
            "Twitch-Verknuepfung fehlgeschlagen: keine Twitch-Verbindung im Discord-Profil"
        );
        return TwitchLinkOutcome::NoTwitchConnection;
    };
    let Ok(discord_id) = i64::try_from(user_id) else {
        return TwitchLinkOutcome::StoreFailed;
    };
    match dl_central_db::upsert_twitch_connection(app.pool(), discord_id, &connection).await {
        Ok(dl_central_db::TwitchUpsertOutcome::Linked {
            replaced_discord_ids,
        }) => {
            tracing::info!(
                discord_id = user_id,
                twitch_user_id = %connection.twitch_user_id,
                verified = connection.verified,
                replaced_discord_ids = ?replaced_discord_ids,
                "Twitch-Verknuepfung gespeichert"
            );
            TwitchLinkOutcome::Linked(connection)
        }
        Ok(dl_central_db::TwitchUpsertOutcome::PrivacyOptedOut) => {
            tracing::info!(
                discord_id = user_id,
                "Twitch-Verknuepfung nicht gespeichert: Privacy-Widerspruch"
            );
            TwitchLinkOutcome::PrivacyOptedOut
        }
        Err(error) => {
            tracing::error!(
                discord_id = user_id,
                %error,
                "Twitch-Verknuepfung konnte nicht gespeichert werden"
            );
            TwitchLinkOutcome::StoreFailed
        }
    }
}

/// Steam-Stand eines Mitglieds beim Twitch-Flow. Die Steam-Verknüpfung selbst
/// bleibt beim Steam-Bot (OpenID plus Freundescode); hier wird nur gelesen, ob
/// sie schon besteht, und ob Discord ein Steam-Konto kennt, damit die
/// Abschlussseite den passenden nächsten Schritt nennt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteamHint {
    /// Mindestens eine bestätigte Verknüpfung in `core.steam_links`.
    Linked,
    /// Discord kennt ein Steam-Konto, bei uns ist aber keins bestätigt.
    InDiscordOnly,
    /// Weder noch, oder nicht feststellbar.
    None,
}

impl SteamHint {
    pub fn code(self) -> &'static str {
        match self {
            SteamHint::Linked => "linked",
            SteamHint::InDiscordOnly => "in_discord_only",
            SteamHint::None => "none",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code {
            "linked" => SteamHint::Linked,
            "in_discord_only" => SteamHint::InDiscordOnly,
            _ => SteamHint::None,
        }
    }

    fn decide(has_confirmed_link: bool, discord_steam_ids: &[String]) -> Self {
        if has_confirmed_link {
            SteamHint::Linked
        } else if discord_steam_ids.is_empty() {
            SteamHint::None
        } else {
            SteamHint::InDiscordOnly
        }
    }

    /// Zusatzsatz für die Abschlussseite (HTML-sicher, ohne Nutzerdaten).
    fn note(self) -> Option<&'static str> {
        match self {
            SteamHint::Linked => Some(
                "Dein Steam-Konto ist bei uns auch schon verknüpft, dein Rang wird weiter \
                 automatisch erkannt.",
            ),
            SteamHint::InDiscordOnly => Some(
                "In deinem Discord-Profil ist auch ein Steam-Konto hinterlegt, bei uns ist es \
                 aber noch nicht verknüpft. Drück im Server auf „Steam verknüpfen“, dann \
                 erkennt der Server deinen Rang automatisch.",
            ),
            SteamHint::None => None,
        }
    }
}

/// Liest den Steam-Stand nur lesend; ein DB-Fehler ergibt `None` statt eines
/// falschen Hinweises.
async fn steam_hint(app: &DashboardApp, user_id: u64, connections: Option<&[Value]>) -> SteamHint {
    let Ok(discord_id) = i64::try_from(user_id) else {
        return SteamHint::None;
    };
    let confirmed = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(
            SELECT 1
              FROM core.steam_links
             WHERE discord_id = $1
               AND verified = TRUE
        )
        "#,
    )
    .bind(discord_id)
    .fetch_one(app.pool())
    .await;
    let confirmed = match confirmed {
        Ok(value) => value,
        Err(error) => {
            tracing::warn!(discord_id = user_id, %error, "Steam-Stand nicht lesbar");
            return SteamHint::None;
        }
    };
    let discord_steam_ids = connections
        .map(extract_steam_connection_ids)
        .unwrap_or_default();
    SteamHint::decide(confirmed, &discord_steam_ids)
}

/// Callback-Ergebnis des Twitch-Flows: verarbeitet die Verbindungen sofort und
/// legt nur das Ergebnis ab, nie das Token.
async fn twitch_link_callback_result(
    app: &DashboardApp,
    access_token: &str,
    user: Option<DiscordUser>,
    completed_at: i64,
) -> Value {
    let Some((user, user_id)) = user.and_then(|u| u.id_u64().map(|id| (u, id))) else {
        return json!({
            "provider": "discord",
            "status": "error",
            "completed_at": completed_at,
            "error": "invalid_discord_user",
        });
    };
    let connections = app.inner.oauth.fetch_connections(access_token).await;
    let outcome = link_twitch(app, user_id, connections.as_deref()).await;
    let steam = if outcome == TwitchLinkOutcome::PrivacyOptedOut {
        SteamHint::None
    } else {
        steam_hint(app, user_id, connections.as_deref()).await
    };
    json!({
        "provider": "discord",
        "status": "success",
        "completed_at": completed_at,
        "user": serde_json::to_value(&user).unwrap_or(Value::Null),
        "twitch_link": outcome.code(),
        "twitch_connection": outcome.connection_json(),
        "steam_hint": steam.code(),
    })
}

fn twitch_link_done_url() -> Option<String> {
    let url = format!("{TWITCH_LINK_DONE_ORIGIN}{TWITCH_LINK_DONE_PATH}");
    auth::is_allowed_redirect_after(&url).then_some(url)
}

/// `POST /internal/v1/discord/twitch-link/initiate` — liefert dem Bot den
/// Discord-Link fuer den Button "Twitch verknüpfen" (Scope
/// `identify connections`, delegierter Flow, Callback `/callback/discord`).
async fn twitch_link_initiate(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = guard_any(&app, &peer, &headers) {
        return resp;
    }
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let Some(redirect_after) = twitch_link_done_url() else {
        tracing::error!("Ziel nach der Twitch-Verknüpfung ist nicht erlaubt");
        return err_json(503, "twitch_link_redirect_not_allowed");
    };
    let state = crate::token::session_token();
    let redirect_uri = app.cfg().discord_redirect_uri.clone();
    let metadata = json!({
        "redirect_uri": redirect_uri,
        "scope": TWITCH_LINK_SCOPE,
    });
    let created = app
        .inner
        .states
        .create(
            NewOAuthState {
                state: &state,
                provider: "discord",
                flow_type: TWITCH_LINK_FLOW_TYPE,
                redirect_after: &redirect_after,
                metadata: Some(&metadata),
                requesting_service: Some(TWITCH_LINK_SERVICE),
            },
            now_unix(),
        )
        .await;
    if let Err(error) = created {
        tracing::error!(%error, "OAuth-State nicht anlegbar");
        return err_json(500, "state_create_failed");
    }
    let authorize_url = app
        .inner
        .oauth
        .authorize_url(TWITCH_LINK_SCOPE, &redirect_uri, &state);
    ok_json(json!({
        "authorize_url": authorize_url,
        "expires_in_secs": app.cfg().oauth_state_ttl_secs,
    }))
}

/// Was die Abschlussseite dem Mitglied zeigt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchLinkPage {
    Linked(String),
    NoTwitchConnection,
    Cancelled,
    Expired,
    PrivacyOptedOut,
    Failed,
}

impl TwitchLinkPage {
    fn from_outcome_code(code: &str, login: Option<&str>) -> Self {
        match (code, login) {
            ("linked", Some(login)) if !login.trim().is_empty() => {
                TwitchLinkPage::Linked(login.trim().to_string())
            }
            ("no_twitch_connection", _) => TwitchLinkPage::NoTwitchConnection,
            ("privacy_opted_out", _) => TwitchLinkPage::PrivacyOptedOut,
            _ => TwitchLinkPage::Failed,
        }
    }

    fn status(&self) -> u16 {
        match self {
            TwitchLinkPage::Expired => 400,
            TwitchLinkPage::Failed => 502,
            _ => 200,
        }
    }

    /// (Titel, Text als HTML). Nutzersprache, keine Fachwoerter.
    fn texts(&self) -> (&'static str, String) {
        const AGAIN: &str = "drück im Server noch einmal auf „Twitch verknüpfen“";
        match self {
            TwitchLinkPage::Linked(login) => (
                "Twitch verknüpft",
                format!(
                    "Dein Twitch-Konto <strong>{}</strong> ist verknüpft. Ab jetzt erkennt \
                     dich der Bot, wenn du bei unseren Partnern auf Twitch zuschaust. Du kannst \
                     dieses Fenster schließen und zurück zu Discord gehen.",
                    html_escape_attr(login)
                ),
            ),
            TwitchLinkPage::NoTwitchConnection => (
                "Kein Twitch-Konto gefunden",
                format!(
                    "In deinem Discord-Profil ist noch kein Twitch-Konto hinterlegt. So fügst \
                     du es hinzu: Öffne in Discord deine Benutzereinstellungen, geh auf \
                     „Verbindungen“ und wähle Twitch aus. Danach {AGAIN}."
                ),
            ),
            TwitchLinkPage::Cancelled => (
                "Verknüpfung abgebrochen",
                format!(
                    "Du hast die Verknüpfung abgebrochen, es wurde nichts gespeichert. Wenn du \
                     es dir anders überlegst, {AGAIN}."
                ),
            ),
            TwitchLinkPage::Expired => (
                "Link abgelaufen",
                format!(
                    "Dieser Link ist abgelaufen oder wurde schon benutzt. Für einen neuen Link \
                     {AGAIN}."
                ),
            ),
            TwitchLinkPage::PrivacyOptedOut => (
                "Nichts gespeichert",
                "Du hast der Speicherung deiner Daten bei uns widersprochen. Deshalb speichern \
                 wir auch keine Twitch-Verknüpfung."
                    .to_string(),
            ),
            TwitchLinkPage::Failed => (
                "Hat nicht geklappt",
                format!(
                    "Das hat gerade leider nicht geklappt. Versuch es bitte in ein paar Minuten \
                     noch einmal: {AGAIN}."
                ),
            ),
        }
    }

    pub fn html(&self) -> String {
        self.html_with_steam(SteamHint::None)
    }

    /// Wie [`Self::html`], plus Steam-Zusatzsatz auf den Seiten, auf denen das
    /// Mitglied wirklich verbunden war (verknüpft oder ohne Twitch-Konto).
    pub fn html_with_steam(&self, steam: SteamHint) -> String {
        let (title, mut body) = self.texts();
        if matches!(
            self,
            TwitchLinkPage::Linked(_) | TwitchLinkPage::NoTwitchConnection
        ) {
            if let Some(note) = steam.note() {
                body.push_str("</p><p style=\"margin-top:12px\">");
                body.push_str(note);
            }
        }
        format!(
            "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <meta name=\"referrer\" content=\"no-referrer\">\
             <title>{title}</title><style>\
             body{{margin:0;font-family:system-ui,-apple-system,Segoe UI,Roboto,sans-serif;\
             background:#15131a;color:#ece8f4;display:flex;min-height:100vh;\
             align-items:center;justify-content:center;padding:16px;box-sizing:border-box}}\
             main{{max-width:480px;background:#211d29;border:1px solid #3a3346;\
             border-radius:12px;padding:24px 28px;line-height:1.55}}\
             h1{{font-size:1.3rem;margin:0 0 12px;color:#c8a86b}}p{{margin:0}}\
             </style></head><body><main><h1>{title}</h1><p>{body}</p></main></body></html>"
        )
    }
}

fn twitch_link_page_response(page: TwitchLinkPage) -> Response {
    twitch_link_page_response_with_steam(page, SteamHint::None)
}

fn twitch_link_page_response_with_steam(page: TwitchLinkPage, steam: SteamHint) -> Response {
    let status = StatusCode::from_u16(page.status()).unwrap_or(StatusCode::OK);
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        page.html_with_steam(steam),
    )
        .into_response()
}

/// `GET /twitch-verknuepfen/fertig?state_id=...` — Abschlussseite nach dem
/// Discord-Callback. Loest den State genau einmal ein und zeigt das Ergebnis.
async fn twitch_link_done(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if !app.rate_ok(&peer.ip().to_string(), 20, 60.0, now_unix_f64()) {
        tracing::error!("Twitch-Abschlussseite wegen zu vieler Aufrufe abgelehnt");
        return twitch_link_page_response(TwitchLinkPage::Failed);
    }
    let state_id = params.get("state_id").map(|s| s.trim()).unwrap_or("");
    if state_id.is_empty() {
        return twitch_link_page_response(TwitchLinkPage::Expired);
    }
    let now = now_unix();
    let state_data = match app.inner.states.validate(state_id, now).await {
        Ok(Some(data)) if data.flow_type == TWITCH_LINK_FLOW_TYPE => data,
        Ok(_) => return twitch_link_page_response(TwitchLinkPage::Expired),
        Err(error) => {
            tracing::error!(%error, "OAuth-State nicht lesbar");
            return twitch_link_page_response(TwitchLinkPage::Failed);
        }
    };
    let Some(oauth_result) = state_data
        .metadata
        .as_ref()
        .and_then(|m| m.get("oauth_result"))
        .and_then(Value::as_object)
        .cloned()
    else {
        return twitch_link_page_response(TwitchLinkPage::Expired);
    };
    match app.inner.states.consume(state_id, now).await {
        Ok(true) => {}
        Ok(false) => return twitch_link_page_response(TwitchLinkPage::Expired),
        Err(error) => {
            tracing::error!(%error, "OAuth-State nicht verbrauchbar");
            return twitch_link_page_response(TwitchLinkPage::Failed);
        }
    }
    let page = if oauth_result.get("status").and_then(Value::as_str) == Some("error") {
        if oauth_result.get("error").and_then(Value::as_str) == Some("access_denied") {
            TwitchLinkPage::Cancelled
        } else {
            TwitchLinkPage::Failed
        }
    } else {
        let code = oauth_result
            .get("twitch_link")
            .and_then(Value::as_str)
            .unwrap_or("");
        let login = oauth_result
            .get("twitch_connection")
            .and_then(|c| c.get("twitch_login"))
            .and_then(Value::as_str);
        TwitchLinkPage::from_outcome_code(code, login)
    };
    if page == TwitchLinkPage::Failed {
        let oauth_error = oauth_result.get("error").and_then(Value::as_str);
        let outcome = oauth_result.get("twitch_link").and_then(Value::as_str);
        tracing::error!(
            ?oauth_error,
            ?outcome,
            "Twitch-Verknüpfung ist fehlgeschlagen"
        );
    }
    let steam = oauth_result
        .get("steam_hint")
        .and_then(Value::as_str)
        .map(SteamHint::from_code)
        .unwrap_or(SteamHint::None);
    twitch_link_page_response_with_steam(page, steam)
}

// ── Interne Routen: authorize-url + session (turnier/twitch) ─────────────────

async fn turnier_authorize_url(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_turnier(&app, &peer, &headers) {
        return resp;
    }
    authorize_url_impl(&app, &body)
}

async fn twitch_authorize_url(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_twitch(&app, &peer, &headers) {
        return resp;
    }
    authorize_url_impl(&app, &body)
}

fn authorize_url_impl(app: &DashboardApp, body: &Bytes) -> Response {
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let payload = match parse_obj(body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let redirect_uri = string_field(&payload, "redirect_uri").unwrap_or_default();
    if redirect_uri.is_empty() {
        return err_json(400, "missing_redirect_uri");
    }
    let scope = string_field(&payload, "scope").unwrap_or_else(|| DEFAULT_SCOPE.to_string());
    let authorize_url = app
        .inner
        .oauth
        .authorize_url_no_state(&scope, &redirect_uri);
    ok_json(json!({ "authorize_url": authorize_url }))
}

async fn turnier_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_turnier(&app, &peer, &headers) {
        return resp;
    }
    discord_session_impl(&app, &body).await
}

async fn twitch_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_twitch(&app, &peer, &headers) {
        return resp;
    }
    discord_session_impl(&app, &body).await
}

async fn discord_session_impl(app: &DashboardApp, body: &Bytes) -> Response {
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let payload = match parse_obj(body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let code = string_field(&payload, "code").unwrap_or_default();
    let redirect_uri = string_field(&payload, "redirect_uri").unwrap_or_default();
    let guild_id = payload.get("guild_id").and_then(coerce_u64);
    if code.is_empty() || redirect_uri.is_empty() {
        return err_json(400, "missing_code_or_redirect_uri");
    }
    let token = app.inner.oauth.exchange_code(&code, &redirect_uri).await;
    let Some(token) = token.filter(|t| !t.access_token.trim().is_empty()) else {
        return err_json(502, "discord_code_exchange_failed");
    };
    let Some(user) = app.inner.oauth.fetch_user(&token.access_token).await else {
        return err_json(502, "discord_user_lookup_failed");
    };
    let Some(user_id) = user.id_u64() else {
        tracing::error!("Discord-Profil ohne gültige Nutzer-ID");
        return err_json(502, "invalid_discord_user_id");
    };
    let discord_roles = lookup_role_strings(app, guild_id, user_id).await;
    ok_json(json!({
        "discord_id": user_id.to_string(),
        "discord_name": user.delegated_name(),
        "discord_avatar": user.avatar_url().unwrap_or_default(),
        "discord_roles_known": discord_roles.is_some(),
        "discord_roles": discord_roles.unwrap_or_default(),
    }))
}

async fn steam_link_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_turnier(&app, &peer, &headers) {
        return resp;
    }
    if !app.cfg().discord_oauth_configured() {
        return oauth_not_configured();
    }
    let payload = match parse_obj(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let code = string_field(&payload, "code").unwrap_or_default();
    let redirect_uri = string_field(&payload, "redirect_uri").unwrap_or_default();
    if code.is_empty() || redirect_uri.is_empty() {
        return err_json(400, "missing_code_or_redirect_uri");
    }
    let token = app.inner.oauth.exchange_code(&code, &redirect_uri).await;
    let Some(token) = token.filter(|t| !t.access_token.trim().is_empty()) else {
        return err_json(502, "discord_code_exchange_failed");
    };
    let Some(user) = app.inner.oauth.fetch_user(&token.access_token).await else {
        return err_json(502, "discord_user_lookup_failed");
    };
    let Some(connections) = app.inner.oauth.fetch_connections(&token.access_token).await else {
        return err_json(502, "discord_connections_lookup_failed");
    };
    let Some(user_id) = user.id_u64() else {
        tracing::error!("Discord-Profil ohne gültige Nutzer-ID");
        return err_json(502, "invalid_discord_user_id");
    };
    ok_json(json!({
        "discord_id": user_id.to_string(),
        "discord_name": user.delegated_name(),
        "steam_connection_ids": extract_steam_connection_ids(&connections),
    }))
}

// ── Interne Routen: Session-Validierung/-Import (Twitch-SSO) ─────────────────

async fn validate_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_twitch(&app, &peer, &headers) {
        return resp;
    }
    let payload = match parse_value(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let session_id = string_field(&payload, "session_id").unwrap_or_default();
    if session_id.is_empty() {
        return err_json(400, "missing_session_id");
    }
    if !app.cfg().discord_oauth_configured() {
        return ok_json(json!({ "valid": false }));
    }
    match app.inner.sessions.touch(&session_id, now_unix_f64()).await {
        Ok(Some(session)) => ok_json(json!({
            "valid": true,
            "user_id": session.user_id.to_string(),
            "username": session.username,
            "display_name": session.display_name,
            "expires_at": session.expires_at,
        })),
        Ok(None) => ok_json(json!({ "valid": false })),
        Err(error) => {
            tracing::error!(%error, "Admin-Session konnte nicht persistiert werden");
            err_json(500, "session_persistence_failed")
        }
    }
}

async fn import_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_twitch(&app, &peer, &headers) {
        return resp;
    }
    let payload = match parse_value(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let session_id = string_field(&payload, "session_id").unwrap_or_default();
    let user_id = payload.get("user_id").and_then(coerce_u64);
    let username = string_field(&payload, "username").unwrap_or_default();
    let display_name = string_field(&payload, "display_name").unwrap_or_else(|| username.clone());
    let (Some(user_id), false) = (user_id, session_id.is_empty()) else {
        return err_json(400, "missing_session_id_or_user_id");
    };
    let now = now_unix_f64();
    let expires_at = payload
        .get("expires_at")
        .and_then(Value::as_f64)
        .filter(|v| *v > 0.0)
        .unwrap_or(now + app.cfg().session_ttl_secs as f64);
    match app
        .inner
        .sessions
        .import(
            &session_id,
            NewSession {
                user_id,
                username,
                display_name,
                reason: "twitch_dashboard_import".to_string(),
                access_level: AccessLevel::Full,
            },
            Some(expires_at),
            now,
        )
        .await
    {
        Ok(true) => ok_json(json!({ "ok": true })),
        Ok(false) => err_json(400, "missing_session_id_or_user_id"),
        Err(error) => {
            tracing::error!(%error, "Admin-Session konnte nicht persistiert werden");
            err_json(500, "session_persistence_failed")
        }
    }
}

async fn revoke_session(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_twitch(&app, &peer, &headers) {
        return resp;
    }
    let payload = match parse_value(&body) {
        Ok(value) => value,
        Err(resp) => return resp,
    };
    let session_id = string_field(&payload, "session_id").unwrap_or_default();
    if session_id.is_empty() {
        return err_json(400, "missing_session_id");
    }
    match app.inner.sessions.remove(&session_id).await {
        Ok(()) => ok_json(json!({ "ok": true })),
        Err(error) => {
            tracing::error!(%error, "Admin-Session konnte nicht widerrufen werden");
            err_json(500, "session_persistence_failed")
        }
    }
}

// ── Interne Routen: Coaching ────────────────────────────────────────────────

async fn coaching_no_show_ban(
    State(app): State<DashboardApp>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = guard_any(&app, &peer, &headers) {
        return resp;
    }
    let payload = match parse_obj(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Some(user_id) = payload.get("discord_user_id").and_then(coerce_u64) else {
        return err_json(400, "missing_discord_user_id");
    };
    let Ok(discord_user_id) = i64::try_from(user_id) else {
        return err_json(400, "invalid_discord_user_id");
    };
    let lookup = sqlx::query_as::<_, (chrono::DateTime<chrono::Utc>, Option<String>)>(
        r#"
        SELECT expires_at, reason
          FROM coaching.bans
         WHERE discord_user_id = $1 AND expires_at > now()
         ORDER BY expires_at DESC
         LIMIT 1
        "#,
    )
    .bind(discord_user_id)
    .fetch_optional(app.pool())
    .await;

    match lookup {
        Ok(Some((expires_at, reason))) => ok_json(json!({
            "banned": true,
            "expires_at": expires_at.timestamp(),
            "reason": reason,
        })),
        Ok(None) => ok_json(json!({ "banned": false })),
        Err(err) => {
            tracing::error!(%err, "Coaching No-Show-Ban-Lookup fehlgeschlagen");
            err_json(500, "ban_lookup_failed")
        }
    }
}

// ── Guards ──────────────────────────────────────────────────────────────────

pub(crate) fn guard_any(
    app: &DashboardApp,
    peer: &SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    auth::check_internal_any(
        peer.ip().is_loopback(),
        header_token(headers),
        &app.cfg().turnier_tokens,
        &app.cfg().twitch_tokens,
    )
    .map_err(reject)
}

fn guard_turnier(
    app: &DashboardApp,
    peer: &SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    auth::check_internal_specific(
        peer.ip().is_loopback(),
        header_token(headers),
        &app.cfg().turnier_tokens,
    )
    .map_err(reject)
}

pub(crate) fn guard_twitch(
    app: &DashboardApp,
    peer: &SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    auth::check_internal_specific(
        peer.ip().is_loopback(),
        header_token(headers),
        &app.cfg().twitch_tokens,
    )
    .map_err(reject)
}

fn reject(rejection: InternalReject) -> Response {
    if rejection.status() >= 500 {
        tracing::error!(cause = rejection.message(), "Interne Route abgelehnt");
    }
    err_text(rejection.status(), rejection.message())
}

fn oauth_not_configured() -> Response {
    tracing::error!("Discord-OAuth ist nicht eingerichtet");
    err_json(503, "discord_oauth_not_configured")
}

fn log_auth_misconfigured() {
    tracing::error!("Anmeldung ist erzwungen, aber nicht eingerichtet");
}

fn auth_misconfigured_response() -> Response {
    log_auth_misconfigured();
    err_text(503, AUTH_MISCONFIGURED_MESSAGE)
}

pub(crate) fn misconfigured_page(retry_href: &str) -> Response {
    log_auth_misconfigured();
    ErrorPage {
        status: 503,
        heading: "Anmeldung nicht eingerichtet",
        message: AUTH_MISCONFIGURED_MESSAGE,
        way_label: "Erneut versuchen",
        way_href: retry_href,
    }
    .into_response()
}

pub(crate) fn session_check_failed_page(retry_href: &str) -> Response {
    ErrorPage {
        status: 500,
        heading: "Anmeldung nicht geprüft",
        message: "Deine Anmeldung konnte gerade nicht geprüft werden.",
        way_label: "Erneut versuchen",
        way_href: retry_href,
    }
    .into_response()
}

pub(crate) fn login_href(cfg: &DashboardConfig, next: &str) -> String {
    let path = match dl_webcore::redirect::safe_local_redirect(next) {
        Some(clean) => {
            let encoded: String = url::form_urlencoded::byte_serialize(clean.as_bytes()).collect();
            format!("{ADMIN_LOGIN_URL}?next={encoded}")
        }
        None => ADMIN_LOGIN_URL.to_string(),
    };
    public_dashboard_redirect_url(cfg, &path)
}

fn sign_in_page(
    cfg: &DashboardConfig,
    next: &str,
    status: u16,
    heading: &str,
    message: &str,
) -> Response {
    ErrorPage {
        status,
        heading,
        message,
        way_label: "Erneut anmelden",
        way_href: &login_href(cfg, next),
    }
    .into_response()
}

fn profile_failed_page(cfg: &DashboardConfig, next: &str) -> Response {
    sign_in_page(
        cfg,
        next,
        401,
        "Anmeldung fehlgeschlagen",
        "Dein Discord-Profil konnte nicht geladen werden. Bitte melde dich erneut an.",
    )
}

#[derive(Clone, Copy)]
enum CallbackFailure {
    TooMany,
    Misconfigured,
    Expired,
    WrongBrowser,
    Store,
}

fn callback_failure_text(failure: CallbackFailure) -> (u16, &'static str, &'static str) {
    match failure {
        CallbackFailure::TooMany => (
            429,
            "Kurz warten",
            "Zu viele Anmeldeversuche. Bitte versuche es in einer Minute erneut.",
        ),
        CallbackFailure::Misconfigured => {
            log_auth_misconfigured();
            (
                503,
                "Anmeldung nicht eingerichtet",
                AUTH_MISCONFIGURED_MESSAGE,
            )
        }
        CallbackFailure::Expired => (
            400,
            "Anmeldung abgelaufen",
            "Die Anmeldung ist abgelaufen oder ungültig. Bitte starte sie neu.",
        ),
        CallbackFailure::WrongBrowser => (
            400,
            "Anmeldung aus anderem Browser",
            "Diese Anmeldung wurde nicht in diesem Browser gestartet oder das Anmelde-Cookie fehlt. Bitte starte die Anmeldung hier neu.",
        ),
        CallbackFailure::Store => (
            500,
            "Anmeldung fehlgeschlagen",
            "Die Anmeldung konnte nicht gespeichert werden. Bitte versuche es erneut.",
        ),
    }
}

fn retry_page(cfg: &DashboardConfig, next: &str, failure: CallbackFailure) -> Response {
    let (status, heading, message) = callback_failure_text(failure);
    sign_in_page(cfg, next, status, heading, message)
}

fn callback_page(
    app: &DashboardApp,
    admin: bool,
    state: &str,
    failure: CallbackFailure,
) -> Response {
    let pending_next = app
        .login_states()
        .get(state)
        .map(|pending| pending.retry_next.clone());
    if admin || pending_next.is_some() {
        return retry_page(app.cfg(), &pending_next.unwrap_or_default(), failure);
    }
    let (status, heading, message) = callback_failure_text(failure);
    ErrorPage {
        status,
        heading,
        message,
        way_label: "Zur Community-Seite",
        way_href: COMMUNITY_URL,
    }
    .into_response()
}

const ORIGIN_STATE_KEY: &str = "broker_origin_state";
const BROWSER_TOKEN_KEY: &str = "broker_browser_token";
const BROWSER_TOKEN_HASH_KEY: &str = "broker_browser_token_hash";

fn is_reserved_metadata_key(key: &str) -> bool {
    matches!(
        key,
        "redirect_uri"
            | "scope"
            | "oauth_result"
            | ORIGIN_STATE_KEY
            | BROWSER_TOKEN_KEY
            | BROWSER_TOKEN_HASH_KEY
    )
}

fn parse_optional_browser_token(payload: &Value) -> Result<Option<String>, Response> {
    let Some(raw) = payload.get("browser_token") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(token) = raw.as_str().map(str::trim) else {
        return Err(err_json(400, "invalid_browser_token"));
    };
    if !is_browser_token(token) {
        return Err(err_json(400, "invalid_browser_token"));
    }
    Ok(Some(token.to_string()))
}

fn extract_browser_tokens(payload: &Value) -> Result<(bool, Vec<String>), Response> {
    let requested = payload.get("browser_token").is_some_and(|v| !v.is_null())
        || payload.get("browser_tokens").is_some_and(|v| !v.is_null());
    let single_count = usize::from(payload.get("browser_token").is_some_and(|v| !v.is_null()));
    let array_count = payload
        .get("browser_tokens")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if single_count.saturating_add(array_count) > MAX_BROWSER_TOKENS {
        return Err(err_json(400, "too_many_browser_tokens"));
    }
    let mut tokens = Vec::new();
    if let Some(token) = payload
        .get("browser_token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| is_browser_token(value))
    {
        tokens.push(token.to_string());
    }
    if let Some(list) = payload.get("browser_tokens").and_then(Value::as_array) {
        for item in list {
            if let Some(token) = item
                .as_str()
                .map(str::trim)
                .filter(|value| is_browser_token(value))
            {
                if !tokens.iter().any(|existing| existing == token) {
                    tokens.push(token.to_string());
                }
            }
        }
    }
    Ok((requested, tokens))
}

fn token_matches_any_hash(expected_hash: &str, provided: &[String]) -> bool {
    provided.iter().any(|token| {
        let hashed = hash_browser_token(token);
        constant_time_eq(hashed.as_bytes(), expected_hash.as_bytes())
    })
}

async fn issue_result_state(
    app: &DashboardApp,
    origin: &OAuthState,
    now: i64,
) -> Option<(String, Value)> {
    let mut metadata = metadata_object(origin.metadata.as_ref().unwrap_or(&Value::Null));
    metadata.insert(ORIGIN_STATE_KEY.into(), json!(origin.state));
    let metadata = Value::Object(metadata);
    let result_state = crate::token::session_token();
    let created = app
        .inner
        .states
        .create(
            NewOAuthState {
                state: &result_state,
                provider: &origin.provider,
                flow_type: &origin.flow_type,
                redirect_after: &origin.redirect_after,
                metadata: Some(&metadata),
                requesting_service: origin.requesting_service.as_deref(),
            },
            now,
        )
        .await;
    match created {
        Ok(Some(_)) => Some((result_state, metadata)),
        Ok(None) => {
            tracing::error!("OAuth-Abhol-State ist direkt nach dem Anlegen ungültig");
            None
        }
        Err(error) => {
            tracing::error!(%error, "OAuth-Abhol-State nicht anlegbar");
            None
        }
    }
}

fn metadata_object(metadata: &Value) -> Map<String, Value> {
    match metadata {
        Value::Object(map) => map.clone(),
        Value::Null => Map::new(),
        other => {
            let mut m = Map::new();
            m.insert("initial_metadata".into(), other.clone());
            m
        }
    }
}

async fn store_oauth_result(app: &DashboardApp, state: &str, metadata: &Value, result: Value) {
    let mut payload = metadata_object(metadata);
    payload.insert("oauth_result".into(), result);
    if let Err(err) = app
        .inner
        .states
        .update_metadata(state, &Value::Object(payload))
        .await
    {
        tracing::warn!(%err, "OAuth-Ergebnis konnte nicht gespeichert werden");
    }
}

async fn store_oauth_error(
    app: &DashboardApp,
    state: &str,
    metadata: &Value,
    completed_at: i64,
    error: &str,
) {
    store_oauth_result(
        app,
        state,
        metadata,
        json!({
            "provider": "discord",
            "status": "error",
            "completed_at": completed_at,
            "error": error,
        }),
    )
    .await;
}

async fn lookup_role_strings(
    app: &DashboardApp,
    guild_id: Option<u64>,
    user_id: u64,
) -> Option<Vec<String>> {
    let guild_id = guild_id.unwrap_or(dl_squads::lagebild::MAIN_GUILD_ID);
    app.inner
        .lookup
        .member_access(Some(guild_id), user_id)
        .await
        .map(|info| info.role_ids.iter().map(u64::to_string).collect())
}

// ── kleine Helfer (Antworten, Parsing, Cookies) ─────────────────────────────

pub(crate) fn ok_json(value: Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

pub(crate) fn err_json(status: u16, code: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({ "error": code })),
    )
        .into_response()
}

pub(crate) fn invalid_input(detail: &str) -> Response {
    tracing::debug!(detail, "Eingabe abgelehnt");
    err_text(400, "Eine Eingabe ist ungültig. Bitte prüfe das Formular.")
}

pub(crate) fn err_text(status: u16, msg: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        msg.to_string(),
    )
        .into_response()
}

/// JSON-Body, der ein Objekt sein MUSS (invalid_json / invalid_payload).
fn parse_obj(body: &Bytes) -> Result<Value, Response> {
    match serde_json::from_slice::<Value>(body) {
        Ok(v) if v.is_object() => Ok(v),
        Ok(_) => Err(err_json(400, "invalid_payload")),
        Err(_) => Err(err_json(400, "invalid_json")),
    }
}

/// JSON-Body beliebigen Typs (nur invalid_json) — für validate/import, die
/// im Original keine Objekt-Prüfung machen.
fn parse_value(body: &Bytes) -> Result<Value, Response> {
    serde_json::from_slice::<Value>(body).map_err(|_| err_json(400, "invalid_json"))
}

fn string_field(payload: &Value, key: &str) -> Option<String> {
    payload
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Int-Coercion wie `_coerce_int`: akzeptiert Zahl ODER numerischen String.
fn coerce_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn header_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("X-Internal-Token")
        .and_then(|v| v.to_str().ok())
}

fn request_origin(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `X-CSRF-Token` == Session-CSRF-Token (konstante Zeit), wie `_check_csrf`.
fn check_csrf(headers: &HeaderMap, session: &crate::session::Session) -> bool {
    let provided = headers
        .get("X-CSRF-Token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match provided {
        Some(token) => constant_time_eq(token.as_bytes(), session.csrf_token.as_bytes()),
        None => false,
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_cookies(headers: &HeaderMap, name: &str) -> Vec<String> {
    let prefix = format!("{name}=");
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|raw| raw.split(';'))
        .map(str::trim)
        .filter_map(|part| part.strip_prefix(&prefix))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

fn session_cookie_domain(redirect_uri: &str) -> Option<String> {
    let url = url::Url::parse(redirect_uri.trim()).ok()?;
    let host = url.host_str()?.trim().to_ascii_lowercase();
    if host.is_empty() || matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") {
        return None;
    }
    Some(host)
}

fn attempt_cookie_names(headers: &HeaderMap, prefix: &str) -> Vec<String> {
    let mut names = Vec::new();
    for raw in headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for part in raw.split(';') {
            if let Some((name, _)) = part.trim().split_once('=') {
                let name = name.trim();
                if is_attempt_cookie_name(name, prefix)
                    && !names.iter().any(|existing| existing == name)
                {
                    names.push(name.to_string());
                }
            }
        }
    }
    names
}

fn login_next_path(cfg: &DashboardConfig, requested: &str) -> String {
    if retry_next(requested) == TIERLIST_ADMIN_PATH {
        return TIERLIST_ADMIN_URL.to_string();
    }
    public_dashboard_redirect_url(cfg, requested)
}

fn retry_next(requested: &str) -> String {
    dl_webcore::redirect::safe_local_redirect(requested).unwrap_or_default()
}

fn public_dashboard_redirect_url(cfg: &DashboardConfig, candidate: &str) -> String {
    let path = dl_webcore::redirect::sanitize_local_redirect(Some(candidate), "/admin");
    let base = cfg
        .public_base_url
        .as_deref()
        .and_then(|value| url::Url::parse(value.trim()).ok())
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
        .map(|url| url.as_str().trim_end_matches('/').to_string());
    match base {
        Some(base) => format!("{base}{path}"),
        None => path,
    }
}

fn started_by(pending: &LoginState, browser_tokens: &[String]) -> bool {
    token_matches_any_hash(&pending.browser_token_hash, browser_tokens)
}

fn build_session_cookie(value: &str, max_age: i64, secure: bool, domain: Option<&str>) -> String {
    build_cookie(SESSION_COOKIE, value, max_age, secure, domain)
}

fn build_cookie(
    name: &str,
    value: &str,
    max_age: i64,
    secure: bool,
    domain: Option<&str>,
) -> String {
    let mut cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}");
    if let Some(domain) = domain.filter(|value| !value.trim().is_empty()) {
        cookie.push_str("; Domain=");
        cookie.push_str(domain);
    }
    if secure {
        cookie.push_str("; Secure");
    }
    cookie
}

fn clear_session_cookie(secure: bool, domain: Option<&str>) -> String {
    clear_cookie(SESSION_COOKIE, secure, domain)
}

fn clear_cookie(name: &str, secure: bool, domain: Option<&str>) -> String {
    build_cookie(name, "", 0, secure, domain)
}

fn request_is_secure(headers: &HeaderMap, cfg: &DashboardConfig) -> bool {
    if let Some(proto) = headers
        .get("X-Forwarded-Proto")
        .and_then(|v| v.to_str().ok())
    {
        if proto.split(',').next().map(str::trim) == Some("https") {
            return true;
        }
    }
    cfg.public_base_url
        .as_deref()
        .map(|base| base.starts_with("https://"))
        .unwrap_or(false)
}

pub(crate) fn redirect(location: &str, set_cookie: Option<String>) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::FOUND)
        .header(header::LOCATION, location);
    if let Some(cookie) = set_cookie {
        builder = builder.header(header::SET_COOKIE, cookie);
    }
    builder.body(Body::empty()).unwrap_or_else(|error| {
        tracing::error!(%error, "Weiterleitung nicht baubar");
        ErrorPage {
            status: 500,
            heading: "Weiterleitung fehlgeschlagen",
            message: "Die Weiterleitung hat nicht geklappt. Bitte versuche es erneut.",
            way_label: "Zur Community-Seite",
            way_href: COMMUNITY_URL,
        }
        .into_response()
    })
}

/// Delegierte Flows hängen `?state_id=<state>` an, damit der aufrufende Dienst
/// das Ergebnis abholen kann; der Admin-Login leitet schlicht weiter.
fn delegated_redirect(redirect_after: &str, is_delegated: bool, state: &str) -> Response {
    if is_delegated {
        let sep = if redirect_after.contains('?') {
            '&'
        } else {
            '?'
        };
        redirect(&format!("{redirect_after}{sep}state_id={state}"), None)
    } else {
        redirect(redirect_after, None)
    }
}

fn prune_login_states(states: &mut HashMap<String, LoginState>, now: f64) {
    states.retain(|_, s| now - s.created_at < OWN_LOGIN_STATE_TTL);
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use tower::ServiceExt;

    struct NoMemberLookup;

    #[async_trait::async_trait]
    impl MemberLookup for NoMemberLookup {
        async fn member_access(
            &self,
            _guild_id: Option<u64>,
            _user_id: u64,
        ) -> Option<crate::authority::MemberAccessInfo> {
            None
        }
    }

    struct NoNameResolver;

    #[async_trait::async_trait]
    impl NameResolver for NoNameResolver {
        async fn resolve(&self, _user_ids: &[u64]) -> HashMap<u64, String> {
            HashMap::new()
        }
    }

    async fn test_app(
        cfg: DashboardConfig,
    ) -> (tempfile::TempDir, dl_central_db::TestDb, DashboardApp) {
        test_app_with_lookup(cfg, Arc::new(NoMemberLookup)).await
    }

    async fn test_app_with_lookup(
        cfg: DashboardConfig,
        lookup: Arc<dyn MemberLookup>,
    ) -> (tempfile::TempDir, dl_central_db::TestDb, DashboardApp) {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let mut cfg = cfg;
        cfg.data_dir = dir.path().to_path_buf();
        let app = DashboardApp::new(cfg, db.pool().clone(), lookup, Arc::new(NoNameResolver))
            .await
            .expect("app");
        (dir, db, app)
    }

    #[tokio::test]
    async fn agent_session_reads_the_admin_and_writes_nothing() {
        use crate::agent_rules::AGENT_RULES;
        use dl_webcore::agent_access::Access;
        use dl_webcore::agent_testing::{
            agent_request, assert_blocked_routes_reject, assert_every_route_classified, send,
            StubIssuer, STUB_DISCORD_USER_ID, VALID_TOKEN,
        };

        let stub = StubIssuer::start().await;
        let (_dir, _db, app) = test_app(DashboardConfig::from_lookup(|_| None)).await;
        let router = router(app.with_agent_issuer(stub.issuer()));
        assert_every_route_classified(&router, AGENT_RULES);
        let blocked = AGENT_RULES
            .iter()
            .filter(|(_, _, access)| *access != Access::Read)
            .count();
        assert_eq!(
            assert_blocked_routes_reject(&router, AGENT_RULES).await,
            blocked
        );

        let (refusal_status, refusal_headers, _) = send(
            &router,
            agent_request("POST", "/api/scrims/matches", VALID_TOKEN),
        )
        .await;
        assert_eq!(refusal_status, StatusCode::FORBIDDEN);
        assert_eq!(refusal_headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(refusal_headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(refusal_headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(
            refusal_headers[header::REFERRER_POLICY],
            "strict-origin-when-cross-origin"
        );

        let (status, _, body) =
            send(&router, agent_request("GET", "/api/auth/me", VALID_TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        let me: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(me["mode"], "agent");
        assert_eq!(me["user"]["id"], STUB_DISCORD_USER_ID.to_string());
        assert!(me.get("csrf_token").is_none());

        let (status, headers, html) =
            send(&router, agent_request("GET", "/admin", VALID_TOKEN)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers[header::CACHE_CONTROL]
            .to_str()
            .expect("header")
            .contains("no-store"));
        assert_eq!(part_names(&page_data_of(&html)), ALL_PARTS);
        assert!(html.contains("class=\"auth-user\">Agenten-Sitzung: "));
        for path in [
            "/api/server-stats",
            "/api/member-events",
            "/api/clips/overview",
            "/api/scrims",
            "/api/scrims/match-requests/defaults",
            "/api/scrim-runtime-control",
            "/api/brain/overview",
        ] {
            assert!(
                AGENT_RULES.contains(&("GET", path, Access::Read)),
                "{path} is delivered inside /admin"
            );
        }

        for path in [
            "/api/server-stats",
            "/api/member-events",
            "/api/message-activity",
            "/api/voice-history",
            "/api/voice-stats",
            "/api/user-retention",
            "/api/leave-timing",
            "/api/audit-log",
            "/api/co-player-network",
            "/api/insights/overview",
            "/api/deadlock/config",
            "/api/deadlock/heroes",
            "/api/clips/overview",
            "/api/reaction-roles",
            "/api/scrim-runtime-control",
            "/api/scrims",
            "/api/scrims/match-requests/defaults",
        ] {
            let (status, _, _) = send(&router, agent_request("GET", path, VALID_TOKEN)).await;
            assert!(
                status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
                "{path}: {status}"
            );
        }
    }

    async fn test_router(
        cfg: DashboardConfig,
    ) -> (tempfile::TempDir, dl_central_db::TestDb, Router) {
        let (dir, db, app) = test_app(cfg).await;
        (dir, db, router(app))
    }

    #[tokio::test]
    async fn patch_notes_fehler_bleibt_fest_und_ungecacht() {
        let cfg = DashboardConfig::from_lookup(|_| None);
        let (_dir, db, router) = test_router(cfg).await;
        db.pool().close().await;
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/public/patch-notes")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(response
            .headers()
            .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("body");
        assert_eq!(
            serde_json::from_slice::<Value>(&body).expect("json"),
            json!({ "error": "Die Patchnotes konnten nicht geladen werden." })
        );
    }

    fn headers_with(name: &str, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).expect("name"),
            value.parse().expect("value"),
        );
        h
    }

    fn internal_post(uri: &str, token: &str, body: Value) -> axum::http::Request<Body> {
        let mut request = axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("X-Internal-Token", token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45678))));
        request
    }

    async fn mock_discord(connections: Value) -> String {
        let app = Router::new()
            .route(
                "/oauth2/token",
                post(|| async {
                    Json(json!({
                        "access_token": "geheimes-test-token",
                        "token_type": "Bearer",
                        "scope": "identify connections",
                    }))
                }),
            )
            .route(
                "/users/@me",
                get(|| async { Json(json!({"id": "4242", "username": "tester"})) }),
            )
            .route(
                "/users/@me/connections",
                get(move || {
                    let connections = connections.clone();
                    async move { Json(connections) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[test]
    fn twitch_link_done_url_ist_nutzer_host() {
        assert_eq!(
            twitch_link_done_url().as_deref(),
            Some("https://deutsche-deadlock-community.de/twitch-verknuepfen/fertig")
        );
    }

    fn twitch_link_cfg(api_base: &str) -> DashboardConfig {
        let api_base = api_base.to_string();
        DashboardConfig::from_lookup(move |key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("client".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            "MASTER_BROKER_TOKEN" => Some("brk".to_string()),
            "DISCORD_API_BASE" => Some(api_base.clone()),
            _ => None,
        })
    }

    fn loopback_get(uri: &str) -> axum::http::Request<Body> {
        let mut request = axum::http::Request::builder()
            .uri(uri)
            .body(Body::empty())
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45679))));
        request
    }

    async fn body_string(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        String::from_utf8(bytes.to_vec()).expect("utf8")
    }

    fn query_param(url: &str, key: &str) -> String {
        let parsed = url::Url::parse(url).expect("url");
        parsed
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default()
    }

    /// initiate (Bot) → Discord-Callback → Location der Abschlussseite.
    async fn twitch_link_through_callback(app: &Router, callback_query: &str) -> (String, String) {
        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/twitch-link/initiate",
                "brk",
                json!({}),
            ))
            .await
            .expect("initiate");
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let authorize_url = data["authorize_url"].as_str().expect("url").to_string();
        let state = query_param(&authorize_url, "state");
        let response = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={state}&{callback_query}"
            )))
            .await
            .expect("callback");
        assert_eq!(response.status(), StatusCode::FOUND);
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("location")
            .to_string();
        (state, location)
    }

    fn result_state_id(response: &Response) -> String {
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("location");
        query_param(location, "state_id")
    }

    fn done_path(location: &str) -> String {
        let parsed = url::Url::parse(location).expect("location url");
        format!(
            "{}?{}",
            parsed.path(),
            parsed.query().expect("query with state_id")
        )
    }

    #[tokio::test]
    async fn twitch_link_initiate_braucht_token_und_liefert_discord_link() {
        let (_dir, db, app) = test_router(twitch_link_cfg("http://127.0.0.1:9")).await;

        let denied = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/twitch-link/initiate",
                "falsch",
                json!({}),
            ))
            .await
            .expect("response");
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/twitch-link/initiate",
                "brk",
                json!({}),
            ))
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let authorize_url = data["authorize_url"].as_str().expect("url");
        assert_eq!(query_param(authorize_url, "scope"), TWITCH_LINK_SCOPE);
        assert_eq!(
            query_param(authorize_url, "redirect_uri"),
            "https://deutsche-deadlock-community.de/callback/discord"
        );
        let state = query_param(authorize_url, "state");
        let stored = OAuthStateStore::new(db.pool().clone(), 3600)
            .validate(&state, now_unix())
            .await
            .expect("validate")
            .expect("state");
        assert_eq!(stored.flow_type, TWITCH_LINK_FLOW_TYPE);
        assert_eq!(
            stored.requesting_service.as_deref(),
            Some(TWITCH_LINK_SERVICE)
        );
        assert_eq!(
            stored.redirect_after,
            "https://deutsche-deadlock-community.de/twitch-verknuepfen/fertig"
        );
    }

    #[tokio::test]
    async fn twitch_link_flow_speichert_verknuepfung_ohne_token() {
        let api = mock_discord(json!([
            {"type": "steam", "id": "76561198000000001", "name": "steamer"},
            {"type": "twitch", "id": "987654", "name": "tw_<login>", "verified": true},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;

        let (state, location) = twitch_link_through_callback(&app, "code=abc").await;
        assert!(location.starts_with(
            "https://deutsche-deadlock-community.de/twitch-verknuepfen/fertig?state_id="
        ));
        let raw_metadata: Option<String> =
            sqlx::query_scalar("SELECT metadata::text FROM bot.oauth_states WHERE state = $1")
                .bind(query_param(&location, "state_id"))
                .fetch_one(db.pool())
                .await
                .expect("metadata");
        assert_ne!(query_param(&location, "state_id"), state);
        let raw_metadata = raw_metadata.unwrap_or_default();
        assert!(!raw_metadata.contains("geheimes-test-token"));
        assert!(!raw_metadata.contains("access_token"));

        let link = dl_central_db::twitch_link_for_discord(db.pool(), 4242)
            .await
            .expect("read")
            .expect("link");
        assert_eq!(link.twitch_user_id, "987654");
        assert_eq!(link.twitch_login, "tw_<login>");
        assert!(link.verified);
        let steam_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM core.steam_links")
            .fetch_one(db.pool())
            .await
            .expect("steam");
        assert_eq!(steam_rows, 0);

        let page = app
            .clone()
            .oneshot(loopback_get(&done_path(&location)))
            .await
            .expect("done");
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            page.headers()
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        let html = body_string(page).await;
        assert!(html.contains("Dein Twitch-Konto <strong>tw_&lt;login&gt;</strong> ist verknüpft"));
        // Discord kennt ein Steam-Konto, bei uns ist keins bestaetigt: Hinweis,
        // aber keine Steam-Verknuepfung durch diesen Flow.
        assert!(html.contains("bei uns ist es aber noch nicht verknüpft"));
        assert!(html.contains("„Steam verknüpfen“"));

        // Der State ist eingeloest: ein zweiter Aufruf zeigt "abgelaufen".
        let again = app
            .clone()
            .oneshot(loopback_get(&done_path(&location)))
            .await
            .expect("again");
        assert_eq!(again.status(), StatusCode::BAD_REQUEST);
        assert!(body_string(again).await.contains("Link abgelaufen"));
    }

    #[tokio::test]
    async fn twitch_link_mit_bestehender_steam_verknuepfung_laesst_steam_unveraendert() {
        let api = mock_discord(json!([
            {"type": "steam", "id": "76561198000000001", "name": "steamer"},
            {"type": "twitch", "id": "987654", "name": "twuser", "verified": true},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;
        sqlx::query("INSERT INTO core.users (discord_id) VALUES (4242) ON CONFLICT DO NOTHING")
            .execute(db.pool())
            .await
            .expect("user");
        sqlx::query(
            "INSERT INTO core.steam_links (discord_id, steam_id, verified, primary_account) \
             VALUES (4242, '76561198000000001', TRUE, TRUE)",
        )
        .execute(db.pool())
        .await
        .expect("steam link");
        let before: String = sqlx::query_scalar(
            "SELECT row_to_json(s)::text FROM core.steam_links s WHERE discord_id = 4242",
        )
        .fetch_one(db.pool())
        .await
        .expect("before");

        let (_state, location) = twitch_link_through_callback(&app, "code=abc").await;
        let page = app
            .clone()
            .oneshot(loopback_get(&done_path(&location)))
            .await
            .expect("done");
        let html = body_string(page).await;
        assert!(html.contains("Dein Twitch-Konto <strong>twuser</strong> ist verknüpft"));
        assert!(html.contains("Dein Steam-Konto ist bei uns auch schon verknüpft"));
        assert!(!html.contains("„Steam verknüpfen“"));

        let after: String = sqlx::query_scalar(
            "SELECT row_to_json(s)::text FROM core.steam_links s WHERE discord_id = 4242",
        )
        .fetch_one(db.pool())
        .await
        .expect("after");
        assert_eq!(before, after);
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM core.steam_links")
            .fetch_one(db.pool())
            .await
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn steam_hinweis_entscheidung_und_seiten() {
        let ids = vec!["765".to_string()];
        assert_eq!(SteamHint::decide(true, &ids), SteamHint::Linked);
        assert_eq!(SteamHint::decide(true, &[]), SteamHint::Linked);
        assert_eq!(SteamHint::decide(false, &ids), SteamHint::InDiscordOnly);
        assert_eq!(SteamHint::decide(false, &[]), SteamHint::None);
        for hint in [SteamHint::Linked, SteamHint::InDiscordOnly, SteamHint::None] {
            assert_eq!(SteamHint::from_code(hint.code()), hint);
        }
        assert_eq!(SteamHint::from_code("unbekannt"), SteamHint::None);
        // Fehler- und Abbruchseiten bekommen nie einen Steam-Satz.
        for page in [
            TwitchLinkPage::Failed,
            TwitchLinkPage::Expired,
            TwitchLinkPage::Cancelled,
            TwitchLinkPage::PrivacyOptedOut,
        ] {
            assert!(!page
                .html_with_steam(SteamHint::InDiscordOnly)
                .contains("Steam"));
        }
        let no_twitch =
            TwitchLinkPage::NoTwitchConnection.html_with_steam(SteamHint::InDiscordOnly);
        assert!(no_twitch.contains("„Steam verknüpfen“"));
        for hint in [SteamHint::Linked, SteamHint::InDiscordOnly] {
            let note = hint.note().expect("note");
            assert!(!note.contains('\u{2014}') && !note.contains('\u{2013}'));
        }
    }

    #[tokio::test]
    async fn twitch_link_ohne_twitch_verbindung_schreibt_nichts_und_erklaert() {
        let api = mock_discord(json!([
            {"type": "steam", "id": "76561198000000001", "name": "steamer"},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;

        let (_state, location) = twitch_link_through_callback(&app, "code=abc").await;
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM core.discord_platform_connections")
                .fetch_one(db.pool())
                .await
                .expect("count");
        assert_eq!(rows, 0);
        let page = app
            .clone()
            .oneshot(loopback_get(&done_path(&location)))
            .await
            .expect("done");
        assert_eq!(page.status(), StatusCode::OK);
        let html = body_string(page).await;
        assert!(html.contains("Kein Twitch-Konto gefunden"));
        assert!(html.contains("„Verbindungen“"));
    }

    #[tokio::test]
    async fn twitch_link_abbruch_bei_discord_zeigt_abbruchseite() {
        let (_dir, _db, app) = test_router(twitch_link_cfg("http://127.0.0.1:9")).await;
        let (_state, location) = twitch_link_through_callback(&app, "error=access_denied").await;
        let page = app
            .clone()
            .oneshot(loopback_get(&done_path(&location)))
            .await
            .expect("done");
        assert_eq!(page.status(), StatusCode::OK);
        assert!(body_string(page).await.contains("Verknüpfung abgebrochen"));
    }

    #[tokio::test]
    async fn twitch_link_abschlussseite_lehnt_fremde_states_ab() {
        let (_dir, db, app) = test_router(twitch_link_cfg("http://127.0.0.1:9")).await;
        OAuthStateStore::new(db.pool().clone(), 3600)
            .create(
                NewOAuthState {
                    state: "fremder-state",
                    provider: "discord",
                    flow_type: "delegated:turnier",
                    redirect_after: "https://deutsche-deadlock-community.de/x",
                    metadata: Some(&json!({"oauth_result": {"status": "success"}})),
                    requesting_service: Some("turnier"),
                },
                now_unix(),
            )
            .await
            .expect("create");
        let page = app
            .clone()
            .oneshot(loopback_get(
                "/twitch-verknuepfen/fertig?state_id=fremder-state",
            ))
            .await
            .expect("done");
        assert_eq!(page.status(), StatusCode::BAD_REQUEST);
        // Fremder State bleibt einloesbar.
        assert!(OAuthStateStore::new(db.pool().clone(), 3600)
            .validate("fremder-state", now_unix())
            .await
            .expect("validate")
            .is_some());
    }

    #[tokio::test]
    async fn consume_mit_connections_scope_liefert_steam_und_twitch() {
        let api = mock_discord(json!([
            {"type": "steam", "id": "76561198000000001", "name": "76561198000000001"},
            {"type": "twitch", "id": "555", "name": "zuschauer", "verified": false},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;

        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify connections",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "test",
                }),
            ))
            .await
            .expect("initiate");
        assert_eq!(response.status(), StatusCode::OK);
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let state_id = data["state_id"].as_str().expect("state").to_string();
        let callback = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={state_id}&code=abc"
            )))
            .await
            .expect("callback");
        assert_eq!(callback.status(), StatusCode::FOUND);
        let result_id = result_state_id(&callback);

        let consumed = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": result_id}),
            ))
            .await
            .expect("consume");
        assert_eq!(consumed.status(), StatusCode::OK);
        let result: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
        assert_eq!(result["discord_id"], "4242");
        assert_eq!(result["steam_connection_ids"], json!(["76561198000000001"]));
        assert_eq!(result["twitch_link"], "linked");
        assert_eq!(
            result["twitch_connection"],
            json!({"twitch_user_id": "555", "twitch_login": "zuschauer", "verified": false})
        );
        let link = dl_central_db::twitch_link_for_discord(db.pool(), 4242)
            .await
            .expect("read")
            .expect("link");
        assert_eq!(link.twitch_user_id, "555");
    }

    #[tokio::test]
    async fn consume_mit_connections_scope_ohne_twitch_meldet_das() {
        let api = mock_discord(json!([
            {"type": "steam", "id": "76561198000000001"},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;
        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify connections",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "test",
                }),
            ))
            .await
            .expect("initiate");
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let state_id = data["state_id"].as_str().expect("state").to_string();
        let callback = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={state_id}&code=abc"
            )))
            .await
            .expect("callback");
        let result_id = result_state_id(&callback);
        let consumed = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": result_id}),
            ))
            .await
            .expect("consume");
        let result: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
        assert_eq!(result["steam_connection_ids"], json!(["76561198000000001"]));
        assert_eq!(result["twitch_link"], "no_twitch_connection");
        assert_eq!(result["twitch_connection"], Value::Null);
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM core.discord_platform_connections")
                .fetch_one(db.pool())
                .await
                .expect("count");
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn delegiertes_ergebnis_haengt_an_einer_neuen_state_id() {
        let api = mock_discord(json!([])).await;
        let (_dir, _db, app) = test_router(twitch_link_cfg(&api)).await;
        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "test",
                }),
            ))
            .await
            .expect("initiate");
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let state_id = data["state_id"].as_str().expect("state").to_string();
        let callback_path = format!("/callback/discord?state={state_id}&code=abc");
        let callback = app
            .clone()
            .oneshot(loopback_get(&callback_path))
            .await
            .expect("callback");
        let result_id = result_state_id(&callback);
        assert_ne!(result_id, state_id);

        for path in [
            callback_path,
            format!("/callback/discord?state={result_id}&code=abc"),
        ] {
            let again = app
                .clone()
                .oneshot(loopback_get(&path))
                .await
                .expect("again");
            assert_ne!(again.status(), StatusCode::FOUND);
        }

        let initiator = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": state_id}),
            ))
            .await
            .expect("initiator");
        assert_eq!(initiator.status(), StatusCode::NOT_FOUND);

        let consumed = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": result_id}),
            ))
            .await
            .expect("consume");
        assert_eq!(consumed.status(), StatusCode::OK);
        let result: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
        assert_eq!(result["discord_id"], "4242");
        assert_eq!(result["origin_state_id"], json!(state_id));
        assert_eq!(result["service_metadata"], json!({}));
    }

    #[tokio::test]
    async fn consume_nur_identify_bleibt_unveraendert() {
        let api = mock_discord(json!([
            {"type": "twitch", "id": "555", "name": "zuschauer"},
        ]))
        .await;
        let (_dir, db, app) = test_router(twitch_link_cfg(&api)).await;
        let response = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "test",
                }),
            ))
            .await
            .expect("initiate");
        let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
        let state_id = data["state_id"].as_str().expect("state").to_string();
        let callback = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={state_id}&code=abc"
            )))
            .await
            .expect("callback");
        let result_id = result_state_id(&callback);
        let consumed = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": result_id}),
            ))
            .await
            .expect("consume");
        let result: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
        assert_eq!(result["discord_id"], "4242");
        assert!(result.get("twitch_link").is_none());
        assert!(result.get("steam_connection_ids").is_none());
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM core.discord_platform_connections")
                .fetch_one(db.pool())
                .await
                .expect("count");
        assert_eq!(rows, 0);
    }

    #[test]
    fn twitch_link_seiten_sind_nutzersprache_ohne_gedankenstriche() {
        for page in [
            TwitchLinkPage::Linked("<b>x</b>".to_string()),
            TwitchLinkPage::NoTwitchConnection,
            TwitchLinkPage::Cancelled,
            TwitchLinkPage::Expired,
            TwitchLinkPage::PrivacyOptedOut,
            TwitchLinkPage::Failed,
        ] {
            let html = page.html();
            assert!(!html.contains('—') && !html.contains('–'), "{html}");
            for word in ["OAuth", "Scope", "Connection", "Register", "Token"] {
                assert!(!html.contains(word), "{word} in {html}");
            }
        }
        let html = TwitchLinkPage::Linked("<b>x</b>".to_string()).html();
        assert!(html.contains("&lt;b&gt;x&lt;/b&gt;"));
        assert!(!html.contains("<b>x</b>"));
    }

    #[test]
    fn html_escape_attr_neutralisiert_xss() {
        assert_eq!(
            html_escape_attr(r#"<script>"a"&'b'"#),
            "&lt;script&gt;&quot;a&quot;&amp;&#x27;b&#x27;"
        );
        // Ampersand zuerst, damit Entities nicht doppelt escaped werden.
        assert_eq!(html_escape_attr("a&b"), "a&amp;b");
        assert_eq!(html_escape_attr("harmlos"), "harmlos");
    }

    #[tokio::test]
    async fn misconfigured_auth_liefert_503_statt_dashboard() {
        let cfg = DashboardConfig::from_lookup(|_| None);
        let (_dir, _db, app) = test_router(cfg).await;

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/admin")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let way = assert_error_page(response, StatusCode::SERVICE_UNAVAILABLE).await;
        assert!(way.0.contains(AUTH_MISCONFIGURED_MESSAGE));
        assert_eq!(way.1, "/admin");
    }

    async fn assert_error_page(response: Response, status: StatusCode) -> (String, String) {
        assert_eq!(response.status(), status);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        let html = body_string(response).await;
        assert!(html.starts_with("<!doctype html>"), "{html}");
        assert!(!html.contains("Discord-User"));
        let way = html
            .split("<a class=\"way\" href=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("way on")
            .to_string();
        (html, way)
    }

    async fn get_page(app: &Router, uri: &str) -> Response {
        app.clone()
            .oneshot(loopback_get(uri))
            .await
            .expect("response")
    }

    #[tokio::test]
    async fn browser_routes_answer_errors_with_a_designed_page() {
        let (_dir, _db, unconfigured) = test_router(DashboardConfig::from_lookup(|_| None)).await;
        for uri in [
            "/",
            "/admin",
            "/insights",
            "/auth/discord/login",
            "/auth/discord/callback?state=x&code=y",
            "/callback/discord?state=x&code=y",
        ] {
            assert_error_page(
                get_page(&unconfigured, uri).await,
                StatusCode::SERVICE_UNAVAILABLE,
            )
            .await;
        }

        let api = mock_discord(json!([])).await;
        let (_dir, _db, app) = test_router(twitch_link_cfg(&api)).await;
        for uri in [
            "/auth/discord/callback?error=access_denied&state=admin.x",
            "/callback/discord?state=admin.weg&code=y",
            "/auth/discord/callback?state=admin.weg&code=y",
        ] {
            let response = get_page(&app, uri).await;
            let status = response.status();
            assert!(status.is_client_error(), "{uri}: {status}");
            let (_, way) = assert_error_page(response, status).await;
            assert!(way.ends_with("/auth/discord/login"), "{uri}: {way}");
        }

        let (_, way) = assert_error_page(
            get_page(&app, "/callback/discord?state=fremd&code=y").await,
            StatusCode::BAD_REQUEST,
        )
        .await;
        assert_eq!(way, COMMUNITY_URL);

        let login = "/auth/discord/login?next=%2Fadmin%3Fa%3D%22%3E%3Cscript%3E";
        for _ in 0..10 {
            get_page(&app, login).await;
        }
        let (html, way) =
            assert_error_page(get_page(&app, login).await, StatusCode::TOO_MANY_REQUESTS).await;
        assert!(!html.contains("<script>"));
        assert!(
            way.contains("next=%2Fadmin%3Fa%3D%22%3E%3Cscript%3E"),
            "{way}"
        );
    }

    #[tokio::test]
    async fn logout_failure_says_the_person_is_still_signed_in() {
        let (_dir, db, app) = test_router(twitch_link_cfg("http://127.0.0.1:9")).await;
        db.pool().close().await;
        let mut request = loopback_get("/auth/logout");
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_static("master_dash_session=abc"),
        );
        let response = app.oneshot(request).await.expect("response");
        let (html, way) = assert_error_page(response, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert!(html.contains("Du bist noch angemeldet."));
        assert_eq!(way, "/auth/logout");
    }

    async fn mod_audit_get(
        app: &DashboardApp,
        path: &str,
        session_id: Option<&str>,
    ) -> (StatusCode, header::HeaderMap, String) {
        let mut request = loopback_get(path);
        if let Some(session_id) = session_id {
            request.headers_mut().insert(
                header::COOKIE,
                HeaderValue::from_str(&format!("{SESSION_COOKIE}={session_id}")).expect("cookie"),
            );
        }
        let response = router(app.clone())
            .oneshot(request)
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        (status, headers, body_string(response).await)
    }

    const GUILD_ADMIN: u64 = 101;
    const MODERATOR: u64 = 102;
    const ACCESS_ROLE_ONLY: u64 = 103;
    const NOT_A_MEMBER: u64 = 104;
    const LOOKUP_DOWN: u64 = 105;

    struct RoleLookup {
        moderator_role_id: u64,
        access_role_id: u64,
    }

    #[async_trait::async_trait]
    impl MemberLookup for RoleLookup {
        async fn member_access(
            &self,
            guild_id: Option<u64>,
            user_id: u64,
        ) -> Option<crate::authority::MemberAccessInfo> {
            if guild_id != Some(dl_squads::lagebild::MAIN_GUILD_ID) {
                return Some(crate::authority::MemberAccessInfo::default());
            }
            let role_ids = match user_id {
                LOOKUP_DOWN => return None,
                MODERATOR => vec![self.moderator_role_id],
                ACCESS_ROLE_ONLY => vec![self.access_role_id],
                _ => Vec::new(),
            };
            Some(crate::authority::MemberAccessInfo {
                found: user_id != NOT_A_MEMBER,
                display_name: None,
                is_administrator: user_id == GUILD_ADMIN,
                role_ids,
            })
        }
    }

    async fn mod_audit_app(
        cfg: DashboardConfig,
    ) -> (tempfile::TempDir, dl_central_db::TestDb, DashboardApp) {
        let lookup = RoleLookup {
            moderator_role_id: cfg.moderator_role_id,
            access_role_id: *cfg.access_role_ids.first().expect("access role"),
        };
        test_app_with_lookup(cfg, Arc::new(lookup)).await
    }

    async fn mod_audit_session(app: &DashboardApp, user_id: u64, reason: &str) -> String {
        app.inner
            .sessions
            .create(
                NewSession {
                    user_id,
                    username: "synthetic".to_string(),
                    display_name: "Synthetic".to_string(),
                    reason: reason.to_string(),
                    access_level: AccessLevel::Full,
                },
                now_unix_f64(),
            )
            .await
            .expect("session")
    }

    #[tokio::test]
    async fn mod_audit_is_served_to_moderators_only() {
        let folder = tempfile::tempdir().expect("tempdir");
        let files = [
            ("/admin/mod-audit/", "index.html", "text/html"),
            ("/admin/mod-audit/app.js", "app.js", "text/javascript"),
            ("/admin/mod-audit/report.js", "report.js", "text/javascript"),
        ];
        for (_, file, _) in files {
            std::fs::write(folder.path().join(file), format!("synthetic {file}")).expect("write");
        }
        let mut cfg = twitch_link_cfg("http://127.0.0.1:9");
        cfg.mod_audit_dir = Some(folder.path().to_path_buf());
        let owner = cfg.owner_user_id;
        let (_dir, _db, app) = mod_audit_app(cfg).await;

        for (path, _, _) in files {
            let (status, headers, body) = mod_audit_get(&app, path, None).await;
            assert_eq!(status, StatusCode::FOUND, "{path}");
            let location = headers[header::LOCATION].to_str().expect("location");
            assert!(
                location.ends_with("/auth/discord/login?next=%2Fadmin%2Fmod-audit%2F"),
                "{location}"
            );
            assert!(!body.contains("synthetic"), "{path}");
        }

        for (user_id, stored_reason, expected) in [
            (owner, "twitch_dashboard_import", StatusCode::OK),
            (GUILD_ADMIN, "guild_admin", StatusCode::OK),
            (MODERATOR, "moderator_role", StatusCode::OK),
            (MODERATOR, "twitch_dashboard_import", StatusCode::OK),
            (
                ACCESS_ROLE_ONLY,
                "dashboard_access_role",
                StatusCode::FORBIDDEN,
            ),
            (ACCESS_ROLE_ONLY, "moderator_role", StatusCode::FORBIDDEN),
            (
                NOT_A_MEMBER,
                "twitch_dashboard_import",
                StatusCode::FORBIDDEN,
            ),
            (
                LOOKUP_DOWN,
                "moderator_role",
                StatusCode::SERVICE_UNAVAILABLE,
            ),
        ] {
            let session_id = mod_audit_session(&app, user_id, stored_reason).await;
            for (path, file, content_type) in files {
                let (status, headers, body) = mod_audit_get(&app, path, Some(&session_id)).await;
                assert_eq!(status, expected, "{user_id} {path}");
                assert_eq!(
                    headers[header::CACHE_CONTROL],
                    "no-store",
                    "{user_id} {path}"
                );
                if expected == StatusCode::OK {
                    assert_eq!(body, format!("synthetic {file}"));
                    assert!(headers[header::CONTENT_TYPE]
                        .to_str()
                        .expect("content type")
                        .starts_with(content_type));
                } else {
                    assert!(!body.contains("synthetic"), "{user_id} {path}");
                }
            }
            let (_, _, dashboard) = mod_audit_get(&app, "/admin", Some(&session_id)).await;
            let shown = if stored_reason == "dashboard_access_role" {
                "none"
            } else {
                "inline-flex"
            };
            assert!(
                dashboard.contains(&format!(
                    "href=\"/admin/mod-audit/\" style=\"display:{shown}\""
                )),
                "{user_id}"
            );
        }
    }

    struct HomeGuildLookup(Option<Vec<u64>>);

    #[async_trait::async_trait]
    impl MemberLookup for HomeGuildLookup {
        async fn member_access(
            &self,
            guild_id: Option<u64>,
            _user_id: u64,
        ) -> Option<crate::authority::MemberAccessInfo> {
            let role_ids = self.0.clone()?;
            if guild_id != Some(dl_squads::lagebild::MAIN_GUILD_ID) {
                return Some(crate::authority::MemberAccessInfo::default());
            }
            Some(crate::authority::MemberAccessInfo {
                found: true,
                role_ids,
                ..Default::default()
            })
        }
    }

    #[tokio::test]
    async fn login_tells_an_unknown_role_apart_from_a_missing_one() {
        let api = mock_discord(json!([])).await;
        let moderator = twitch_link_cfg(&api).moderator_role_id;
        for (roles, owner, expected) in [
            (None, false, StatusCode::SERVICE_UNAVAILABLE),
            (Some(vec![]), false, StatusCode::FORBIDDEN),
            (Some(vec![moderator]), false, StatusCode::FOUND),
            (None, true, StatusCode::FOUND),
        ] {
            let mut cfg = twitch_link_cfg(&api);
            if owner {
                cfg.owner_user_id = 4242;
            }
            let lookup = Arc::new(HomeGuildLookup(roles));
            let (_dir, _db, app) = test_app_with_lookup(cfg, lookup).await;
            let app = router(app);
            let login = app
                .clone()
                .oneshot(loopback_get("/auth/discord/login"))
                .await
                .expect("login");
            let authorize_url = login
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .expect("authorize url")
                .to_string();
            let state = query_param(&authorize_url, "state");
            let cookie = cookie_pair(&login);
            let attempt_name = attempt_cookie_name(LOGIN_COOKIE, &state);
            assert!(cookie.starts_with(&format!("{attempt_name}=")), "{cookie}");
            let response = app
                .clone()
                .oneshot(with_cookie(
                    &format!("/auth/discord/callback?state={state}&code=abc"),
                    Some(&cookie),
                ))
                .await
                .expect("callback");
            assert_eq!(response.status(), expected);
            let set_cookies = set_cookie_headers(&response);
            let has_session = set_cookies.iter().any(|v| {
                v.starts_with(&format!("{SESSION_COOKIE}="))
                    && !v.starts_with(&format!("{SESSION_COOKIE}=;"))
            });
            assert_eq!(
                has_session,
                expected == StatusCode::FOUND,
                "{set_cookies:?}"
            );
            assert!(
                set_cookies
                    .iter()
                    .any(|v| v.starts_with(&format!("{attempt_name}=;"))
                        && v.contains("Max-Age=0")
                        && v.contains("HttpOnly")
                        && v.contains("SameSite=Lax")),
                "{set_cookies:?}"
            );
        }
    }

    const ADMIN_LOGIN: &str = "https://admin.deutsche-deadlock-community.de/auth/discord/login";
    const TIERLIST_NEXT: &str = "%2Fbuilds%2Fadmin%2F";

    fn owner_cfg(api_base: &str) -> DashboardConfig {
        let mut cfg = twitch_link_cfg(api_base);
        cfg.owner_user_id = 4242;
        cfg
    }

    async fn login_attempt(app: &Router, next: &str) -> (String, String) {
        let login = app
            .clone()
            .oneshot(loopback_get(&format!("/auth/discord/login?next={next}")))
            .await
            .expect("login");
        let authorize_url = login
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .expect("authorize url");
        (query_param(authorize_url, "state"), cookie_pair(&login))
    }

    async fn finish_login(
        app: &Router,
        state: &str,
        query: &str,
        cookie: Option<&str>,
    ) -> Response {
        app.clone()
            .oneshot(with_cookie(
                &format!("/auth/discord/callback?state={state}{query}"),
                cookie,
            ))
            .await
            .expect("callback")
    }

    #[tokio::test]
    async fn only_the_exact_tierlist_path_returns_to_the_user_host() {
        let api = mock_discord(json!([])).await;
        let admin = "https://admin.deutsche-deadlock-community.de";
        let (_dir, _db, app) = test_app(owner_cfg(&api)).await;
        let limits = app.clone();
        let app = router(app);
        for (next, expected) in [
            (TIERLIST_NEXT, TIERLIST_ADMIN_URL.to_string()),
            ("%20%2Fbuilds%2Fadmin%2F%20", TIERLIST_ADMIN_URL.to_string()),
            ("%2Fbuilds%2Fadmin", format!("{admin}/builds/admin")),
            ("%2Fbuilds%2Fadmin%2Fx", format!("{admin}/builds/admin/x")),
            ("%2F%2Fevil", format!("{admin}/admin")),
            (
                "https%3A%2F%2Fevil.example%2Fbuilds%2Fadmin%2F",
                format!("{admin}/admin"),
            ),
            ("", format!("{admin}/admin")),
        ] {
            limits.inner.rate.lock().expect("rate").clear();
            let (state, cookie) = login_attempt(&app, next).await;
            let response = finish_login(&app, &state, "&code=abc", Some(&cookie)).await;
            assert_eq!(response.status(), StatusCode::FOUND, "{next}");
            assert_eq!(response.headers()[header::LOCATION], expected, "{next}");
        }
    }

    #[tokio::test]
    async fn another_browser_is_rejected_and_the_retry_keeps_the_tierlist() {
        let api = mock_discord(json!([])).await;
        let (_dir, _db, app) = test_app(owner_cfg(&api)).await;
        let app = router(app);
        let tierlist = format!("{ADMIN_LOGIN}?next={TIERLIST_NEXT}");

        let (state, cookie) = login_attempt(&app, TIERLIST_NEXT).await;
        let (_, other_cookie) = login_attempt(&app, TIERLIST_NEXT).await;
        let other_browser = finish_login(&app, &state, "&code=abc", Some(&other_cookie)).await;
        let no_cookie = finish_login(&app, &state, "&code=abc", None).await;
        for rejected in [other_browser, no_cookie] {
            assert!(set_cookie_headers(&rejected)
                .iter()
                .all(|v| !v.starts_with(&format!("{SESSION_COOKIE}="))));
            let (_, way) = assert_error_page(rejected, StatusCode::BAD_REQUEST).await;
            assert_eq!(way, tierlist);
        }

        let accepted = app
            .clone()
            .oneshot(with_cookie(
                &format!("/callback/discord?state={state}&code=abc"),
                Some(&cookie),
            ))
            .await
            .expect("callback");
        assert_eq!(accepted.status(), StatusCode::FOUND);
        assert_eq!(accepted.headers()[header::LOCATION], TIERLIST_ADMIN_URL);
    }

    #[tokio::test]
    async fn retry_after_a_failed_sign_in_keeps_the_return_target() {
        let api = mock_discord(json!([])).await;
        let (_dir, db, app) = test_app(owner_cfg(&api)).await;
        let limits = app.clone();
        let app = router(app);
        let tierlist = format!("{ADMIN_LOGIN}?next={TIERLIST_NEXT}");

        for (query, status) in [
            ("&error=access_denied", StatusCode::UNAUTHORIZED),
            ("", StatusCode::BAD_REQUEST),
        ] {
            let (state, cookie) = login_attempt(&app, TIERLIST_NEXT).await;
            let failed = finish_login(&app, &state, query, Some(&cookie)).await;
            let (_, way) = assert_error_page(failed, status).await;
            assert_eq!(way, tierlist, "{query}");
        }

        let mut attempts = Vec::new();
        for (next, expected) in [
            (TIERLIST_NEXT, tierlist.as_str()),
            ("%2F%2Fevil", ADMIN_LOGIN),
            ("%2F%255Cevil", ADMIN_LOGIN),
            ("https%3A%2F%2Fevil.example%2F", ADMIN_LOGIN),
            ("", ADMIN_LOGIN),
        ] {
            attempts.push((next, expected, login_attempt(&app, next).await));
        }
        db.pool().close().await;
        for status in [
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            if status == StatusCode::TOO_MANY_REQUESTS {
                let now = now_unix_f64();
                while limits.rate_ok("127.0.0.1", 20, 60.0, now) {}
            }
            for (next, expected, (state, cookie)) in &attempts {
                let live = app
                    .clone()
                    .oneshot(with_cookie(
                        &format!("/callback/discord?state={state}&code=abc"),
                        Some(cookie),
                    ))
                    .await
                    .expect("callback");
                let (_, way) = assert_error_page(live, status).await;
                assert_eq!(way, *expected, "live route {status} {next}");
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                for (next, expected, (state, cookie)) in &attempts {
                    let own = finish_login(&app, state, "&code=abc", Some(cookie)).await;
                    let (_, way) = assert_error_page(own, status).await;
                    assert_eq!(way, *expected, "own route {status} {next}");
                }
            }
        }
        limits.inner.rate.lock().expect("rate").clear();
        for (next, expected, (state, cookie)) in attempts {
            let failed = finish_login(&app, &state, "&code=abc", Some(&cookie)).await;
            let (_, way) = assert_error_page(failed, StatusCode::INTERNAL_SERVER_ERROR).await;
            assert_eq!(way, expected, "{next}");
        }
    }

    fn set_cookie_headers(response: &Response) -> Vec<String> {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::to_string)
            .collect()
    }

    fn cookie_pair(response: &Response) -> String {
        response
            .headers()
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .expect("set cookie")
            .to_string()
    }

    fn with_cookie(uri: &str, cookie: Option<&str>) -> axum::http::Request<Body> {
        let mut request = loopback_get(uri);
        if let Some(cookie) = cookie {
            request.headers_mut().insert(
                header::COOKIE,
                axum::http::HeaderValue::from_str(cookie).expect("cookie header"),
            );
        }
        request
    }

    #[tokio::test]
    async fn admin_login_is_bound_to_the_browser_that_started_it() {
        let api = mock_discord(json!([])).await;
        let mut cfg = twitch_link_cfg(&api);
        cfg.owner_user_id = 4242;
        let lookup = Arc::new(HomeGuildLookup(Some(vec![])));
        let (_dir, _db, dashboard_app) = test_app_with_lookup(cfg, lookup).await;
        let app = router(dashboard_app.clone());

        for (callback_path, reverse_order) in [
            ("/auth/discord/callback", false),
            ("/callback/discord", true),
        ] {
            let tab1 = get_page(&app, "/auth/discord/login?next=%2Fadmin").await;
            let tab2 = get_page(&app, "/auth/discord/login?next=%2Finsights").await;
            let set1 = set_cookie_headers(&tab1)
                .into_iter()
                .next()
                .expect("tab1 cookie");
            for attribute in [
                "Domain=deutsche-deadlock-community.de",
                "Path=/",
                "HttpOnly",
                "SameSite=Lax",
                "Max-Age=21600",
                "Secure",
            ] {
                assert!(set1.contains(attribute), "{set1}");
            }
            let loc1 = tab1
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .expect("loc1");
            let loc2 = tab2
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .expect("loc2");
            let state1 = query_param(loc1, "state");
            let state2 = query_param(loc2, "state");
            let name1 = attempt_cookie_name(LOGIN_COOKIE, &state1);
            let name2 = attempt_cookie_name(LOGIN_COOKIE, &state2);
            assert_ne!(name1, name2);
            let pair1 = cookie_pair(&tab1);
            let pair2 = cookie_pair(&tab2);
            assert!(pair1.starts_with(&format!("{name1}=")), "{pair1}");
            assert!(pair2.starts_with(&format!("{name2}=")), "{pair2}");
            let raw_token1 = pair1.split_once('=').map(|(_, v)| v).expect("token1");
            {
                let states = dashboard_app.login_states();
                let stored = states.get(&state1).expect("stored state1");
                assert_ne!(stored.browser_token_hash, raw_token1);
                assert_eq!(stored.browser_token_hash, hash_browser_token(raw_token1));
            }

            let uri1 = format!("{callback_path}?state={state1}&code=abc");
            let uri2 = format!("{callback_path}?state={state2}&code=abc");
            let foreign_other_attempt = format!("{name2}={}", "f".repeat(43));

            for cookie in [None, Some(foreign_other_attempt.as_str())] {
                let response = app
                    .clone()
                    .oneshot(with_cookie(&uri1, cookie))
                    .await
                    .expect("callback");
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{callback_path}"
                );
                assert!(!response.headers().contains_key(header::SET_COOKIE));
                let html = body_string(response).await;
                assert!(html.contains("nicht in diesem Browser"), "{html}");
                assert!(html.contains("Erneut anmelden"), "{html}");
            }
            assert!(dashboard_app.login_states().contains_key(&state1));

            let combined_jar = format!("{pair1}; {pair2}");
            let order = if reverse_order {
                [
                    (&uri2, &name2, &name1, "/insights"),
                    (&uri1, &name1, &name2, "/admin"),
                ]
            } else {
                [
                    (&uri1, &name1, &name2, "/admin"),
                    (&uri2, &name2, &name1, "/insights"),
                ]
            };

            for (uri, cleared_name, kept_name, expected_suffix) in order {
                let response = app
                    .clone()
                    .oneshot(with_cookie(uri, Some(&combined_jar)))
                    .await
                    .expect("callback");
                assert_eq!(response.status(), StatusCode::FOUND, "{callback_path}");
                let target = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .expect("redirect target");
                assert!(target.ends_with(expected_suffix), "{target}");
                let cookies = set_cookie_headers(&response);
                assert!(
                    cookies
                        .iter()
                        .any(|v| v.starts_with(&format!("{SESSION_COOKIE}="))
                            && !v.starts_with(&format!("{SESSION_COOKIE}=;"))),
                    "{cookies:?}"
                );
                assert!(
                    cookies
                        .iter()
                        .any(|v| v.starts_with(&format!("{cleared_name}=;"))
                            && v.contains("Max-Age=0")
                            && v.contains("Secure")
                            && v.contains("HttpOnly")
                            && v.contains("SameSite=Lax")),
                    "{cookies:?}"
                );
                assert!(
                    !cookies
                        .iter()
                        .any(|v| v.starts_with(&format!("{kept_name}="))),
                    "{cookies:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn delegated_browser_binding_supports_multiple_tabs_and_blocks_foreign_browsers() {
        let api = mock_discord(json!([])).await;
        let (_dir, _db, dashboard_app) = test_app(twitch_link_cfg(&api)).await;
        let app = router(dashboard_app.clone());
        let token1 = crate::token::session_token();
        let token2 = crate::token::session_token();
        let foreign_token = crate::token::session_token();

        for bad in [
            json!(""),
            json!("short"),
            json!(123),
            json!("!@#$%^&*()_+-=[]{}|;':\",./<>?0123456789abc"),
        ] {
            let invalid = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/initiate",
                    "brk",
                    json!({
                        "scope": "identify",
                        "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                        "requesting_service": "builds",
                        "browser_token": bad,
                    }),
                ))
                .await
                .expect("invalid initiate");
            assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
        }

        let start = |next: &'static str, token: String| {
            let app = app.clone();
            async move {
                let response = app
                    .clone()
                    .oneshot(internal_post(
                        "/internal/v1/discord/initiate",
                        "brk",
                        json!({
                            "scope": "identify",
                            "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                            "requesting_service": "builds",
                            "browser_token": token,
                            "metadata": {
                                "next": next,
                                "broker_browser_token": "spoofed",
                                "broker_browser_token_hash": "spoofed",
                                "broker_origin_state": "spoofed",
                            },
                        }),
                    ))
                    .await
                    .expect("initiate");
                assert_eq!(response.status(), StatusCode::OK);
                let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
                let origin = data["state_id"].as_str().expect("state").to_string();
                let cb = app
                    .oneshot(loopback_get(&format!(
                        "/callback/discord?state={origin}&code=abc"
                    )))
                    .await
                    .expect("callback");
                assert_eq!(cb.status(), StatusCode::FOUND);
                (origin, result_state_id(&cb))
            }
        };

        let (origin1, result_tab1) = start("/coaching/", token1.clone()).await;
        let (origin2, result_tab2) = start("/wrapped", token2.clone()).await;

        let stored_row = dashboard_app
            .inner
            .states
            .validate(&result_tab1, now_unix())
            .await
            .expect("validate")
            .expect("row");
        let stored_meta = stored_row.metadata.expect("meta");
        assert!(stored_meta.get(BROWSER_TOKEN_KEY).is_none());
        assert_eq!(
            stored_meta
                .get(BROWSER_TOKEN_HASH_KEY)
                .and_then(Value::as_str),
            Some(hash_browser_token(&token1).as_str())
        );

        let too_many: Vec<String> = (0..=MAX_BROWSER_TOKENS)
            .map(|_| crate::token::session_token())
            .collect();
        let over_limit = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({
                    "state_id": result_tab1,
                    "requesting_service": "builds",
                    "browser_tokens": too_many,
                }),
            ))
            .await
            .expect("over limit");
        assert_eq!(over_limit.status(), StatusCode::BAD_REQUEST);
        assert!(body_string(over_limit)
            .await
            .contains("too_many_browser_tokens"));

        for payload in [
            json!({"state_id": result_tab1}),
            json!({"state_id": result_tab1, "browser_tokens": []}),
            json!({"state_id": result_tab1, "browser_tokens": [foreign_token]}),
            json!({"state_id": result_tab1, "requesting_service": "activity", "browser_tokens": [token1]}),
        ] {
            let denied = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/consume-result",
                    "brk",
                    payload,
                ))
                .await
                .expect("denied consume");
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
            let denied_body = body_string(denied).await;
            assert!(!denied_body.contains("origin_state_id"), "{denied_body}");
        }

        for (result_id, expected_origin, expected_next) in [
            (&result_tab2, &origin2, "/wrapped"),
            (&result_tab1, &origin1, "/coaching/"),
        ] {
            let consumed = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/consume-result",
                    "brk",
                    json!({
                        "state_id": result_id,
                        "requesting_service": "builds",
                        "browser_tokens": [token1, token2],
                    }),
                ))
                .await
                .expect("consume");
            assert_eq!(consumed.status(), StatusCode::OK);
            let data: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
            assert_eq!(data["discord_id"], "4242");
            assert_eq!(data["browser_bound"], json!(true));
            assert_eq!(data["origin_state_id"], json!(expected_origin));
            assert_eq!(data["service_metadata"]["next"], json!(expected_next));
            assert!(data["service_metadata"]
                .get("broker_browser_token")
                .is_none());
            assert!(data["service_metadata"]
                .get("broker_browser_token_hash")
                .is_none());
            assert!(data["service_metadata"]
                .get("broker_origin_state")
                .is_none());
        }

        let legacy_state = crate::token::session_token();
        let legacy_meta = json!({
            "broker_browser_token": token1,
            "oauth_result": {
                "provider": "discord",
                "status": "success",
                "user": { "id": "4242", "username": "legacy" },
            },
        });
        dashboard_app
            .inner
            .states
            .create(
                NewOAuthState {
                    state: &legacy_state,
                    provider: "discord",
                    flow_type: "delegated:builds",
                    redirect_after: "https://deutsche-deadlock-community.de/fertig",
                    metadata: Some(&legacy_meta),
                    requesting_service: Some("builds"),
                },
                now_unix(),
            )
            .await
            .expect("legacy state");
        for payload in [
            json!({"state_id": legacy_state}),
            json!({"state_id": legacy_state, "browser_tokens": [token1]}),
        ] {
            let legacy_denied = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/consume-result",
                    "brk",
                    payload,
                ))
                .await
                .expect("legacy denied");
            assert_eq!(legacy_denied.status(), StatusCode::FORBIDDEN);
        }

        let unbound_init = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "turnier",
                }),
            ))
            .await
            .expect("unbound init");
        let unbound_origin = serde_json::from_str::<Value>(&body_string(unbound_init).await)
            .expect("json")["state_id"]
            .as_str()
            .expect("state")
            .to_string();
        let unbound_cb = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={unbound_origin}&code=abc"
            )))
            .await
            .expect("unbound cb");
        let unbound_result = result_state_id(&unbound_cb);

        let rejected_cross = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": unbound_result, "browser_tokens": [token1]}),
            ))
            .await
            .expect("rejected cross");
        assert_eq!(rejected_cross.status(), StatusCode::FORBIDDEN);

        let legacy_ok = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": unbound_result}),
            ))
            .await
            .expect("legacy ok");
        assert_eq!(legacy_ok.status(), StatusCode::OK);
        let legacy_data: Value = serde_json::from_str(&body_string(legacy_ok).await).expect("json");
        assert_eq!(legacy_data["browser_bound"], json!(false));

        let err_init = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/initiate",
                "brk",
                json!({
                    "scope": "identify",
                    "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                    "requesting_service": "builds",
                    "browser_token": token1,
                }),
            ))
            .await
            .expect("err init");
        let err_origin = serde_json::from_str::<Value>(&body_string(err_init).await).expect("json")
            ["state_id"]
            .as_str()
            .expect("state")
            .to_string();
        let err_cb = app
            .clone()
            .oneshot(loopback_get(&format!(
                "/callback/discord?state={err_origin}&error=access_denied"
            )))
            .await
            .expect("err cb");
        let err_result = result_state_id(&err_cb);
        let foreign_err = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": err_result, "browser_tokens": [foreign_token]}),
            ))
            .await
            .expect("foreign err");
        assert_eq!(foreign_err.status(), StatusCode::FORBIDDEN);
        let own_err = app
            .clone()
            .oneshot(internal_post(
                "/internal/v1/discord/consume-result",
                "brk",
                json!({"state_id": err_result, "browser_tokens": [token1]}),
            ))
            .await
            .expect("own err");
        assert_eq!(own_err.status(), StatusCode::BAD_REQUEST);
        let own_err_body: Value =
            serde_json::from_str(&body_string(own_err).await).expect("err json");
        assert_eq!(own_err_body["error"], json!("access_denied"));
        assert_eq!(own_err_body["origin_state_id"], json!(err_origin));
    }

    #[tokio::test]
    async fn logout_clears_session_and_login_cookie() {
        let api = mock_discord(json!([])).await;
        let (_dir, _db, app) = test_router(twitch_link_cfg(&api)).await;
        let attempt_a = attempt_cookie_name(LOGIN_COOKIE, "admin.a");
        let attempt_b = attempt_cookie_name(LOGIN_COOKIE, "admin.b");
        let cookie_header = format!("{attempt_a}=tok1; {attempt_b}=tok2; other_cookie=keep");
        let response = app
            .oneshot(with_cookie("/auth/logout", Some(&cookie_header)))
            .await
            .expect("logout");
        assert_eq!(response.status(), StatusCode::FOUND);
        let set_cookies = set_cookie_headers(&response);
        for name in [SESSION_COOKIE, LOGIN_COOKIE, &attempt_a, &attempt_b] {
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
        assert!(!set_cookies.iter().any(|v| v.starts_with("other_cookie=")));
    }

    #[tokio::test]
    async fn internal_sessions_say_whether_the_roles_are_known() {
        let api = mock_discord(json!([])).await;
        for (roles, known, expected) in [
            (None, false, json!([])),
            (Some(vec![7]), true, json!(["7"])),
        ] {
            let lookup = Arc::new(HomeGuildLookup(roles));
            let (_dir, _db, app) = test_app_with_lookup(twitch_link_cfg(&api), lookup).await;
            let app = router(app);
            let response = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/initiate",
                    "brk",
                    json!({
                        "scope": "identify",
                        "redirect_after": "https://deutsche-deadlock-community.de/fertig",
                        "requesting_service": "test",
                    }),
                ))
                .await
                .expect("initiate");
            let data: Value = serde_json::from_str(&body_string(response).await).expect("json");
            let state_id = data["state_id"].as_str().expect("state").to_string();
            let callback = app
                .clone()
                .oneshot(loopback_get(&format!(
                    "/callback/discord?state={state_id}&code=abc"
                )))
                .await
                .expect("callback");
            let result_id = result_state_id(&callback);
            let consumed = app
                .clone()
                .oneshot(internal_post(
                    "/internal/v1/discord/consume-result",
                    "brk",
                    json!({"state_id": result_id}),
                ))
                .await
                .expect("consume");
            let result: Value = serde_json::from_str(&body_string(consumed).await).expect("json");
            assert_eq!(result["discord_roles_known"], known);
            assert_eq!(result["discord_roles"], expected);
        }
    }

    #[tokio::test]
    async fn mod_audit_without_a_folder_serves_nothing() {
        let (_dir, _db, app) = mod_audit_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = mod_audit_session(&app, MODERATOR, "moderator_role").await;
        let (status, _, _) =
            mod_audit_get(&app, "/admin/mod-audit/report.js", Some(&session_id)).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn session_store_failure_on_the_dashboard_offers_a_retry() {
        let (_dir, db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = app
            .inner
            .sessions
            .create(
                NewSession {
                    user_id: 42,
                    username: "admin".to_string(),
                    display_name: "Admin".to_string(),
                    reason: "test".to_string(),
                    access_level: AccessLevel::Full,
                },
                now_unix_f64() - 120.0,
            )
            .await
            .expect("session");
        db.pool().close().await;
        let app = router(app);
        for (uri, retry) in [("/admin", "/admin"), ("/insights", "/insights")] {
            let mut request = loopback_get(uri);
            request.headers_mut().insert(
                header::COOKIE,
                HeaderValue::from_str(&format!("{SESSION_COOKIE}={session_id}")).expect("cookie"),
            );
            let response = app.clone().oneshot(request).await.expect("response");
            let (_, way) = assert_error_page(response, StatusCode::INTERNAL_SERVER_ERROR).await;
            assert_eq!(way, retry);
        }
    }

    async fn hero_request(
        app: &DashboardApp,
        session_id: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> Value {
        let session = app
            .inner
            .sessions
            .touch(session_id, now_unix_f64())
            .await
            .expect("session lookup")
            .expect("session");
        let mut request = axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={session_id}"))
            .header(header::ORIGIN, app.cfg().allowed_origins[0].as_str())
            .header("X-CSRF-Token", session.csrf_token)
            .body(Body::from(body.to_string()))
            .expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 45679))));
        let response = router(app.clone())
            .oneshot(request)
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_str(&body_string(response).await).expect("json")
    }

    async fn removed_heroes(pool: &sqlx::PgPool) -> Vec<String> {
        sqlx::query_scalar("SELECT k FROM bot.kv_store WHERE ns = $1 ORDER BY k")
            .bind(dl_central_db::REMOVED_HEROES_KV_NS)
            .fetch_all(pool)
            .await
            .expect("markers")
    }

    #[tokio::test]
    async fn hero_delete_is_remembered_until_the_hero_is_added_again() {
        let (_dir, db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = mod_audit_session(&app, 42, "test").await;
        let hero = json!({"hero_id": 84, "name": "Rat King"});

        hero_request(
            &app,
            &session_id,
            "POST",
            "/api/deadlock/heroes",
            hero.clone(),
        )
        .await;
        let unknown = hero_request(
            &app,
            &session_id,
            "DELETE",
            "/api/deadlock/heroes/85",
            json!({}),
        )
        .await;
        assert_eq!(unknown["deleted"], false);
        assert!(removed_heroes(db.pool()).await.is_empty());

        let deleted = hero_request(
            &app,
            &session_id,
            "DELETE",
            "/api/deadlock/heroes/84",
            json!({}),
        )
        .await;
        assert_eq!(deleted["deleted"], true);
        assert_eq!(removed_heroes(db.pool()).await, ["84"]);

        let saved = hero_request(&app, &session_id, "POST", "/api/deadlock/heroes", hero).await;
        assert_eq!(saved["hero"]["name"], "Rat King");
        assert!(removed_heroes(db.pool()).await.is_empty());
    }

    fn page_data_of(html: &str) -> Value {
        let block = html
            .split("<script type=\"application/json\" id=\"page-data\">")
            .nth(1)
            .expect("data block")
            .split("</script>")
            .next()
            .expect("closed data block");
        serde_json::from_str(block).expect("data block is JSON")
    }

    fn assert_header(html: &str, label: &str, displays: [&str; 3]) {
        assert!(
            html.contains(&format!("class=\"auth-user\">{label}</span>")),
            "{label}"
        );
        for (link, display) in [
            "auth-login-link",
            "auth-logout-link",
            "auth-agent-exit-link",
        ]
        .into_iter()
        .zip(displays)
        {
            let tag = html
                .split(&format!("<a id=\"{link}\""))
                .nth(1)
                .expect(link)
                .split('>')
                .next()
                .expect(link);
            assert!(
                tag.contains(&format!("style=\"display:{display}\"")),
                "{link}: {tag}"
            );
        }
    }

    fn part_names(data: &Value) -> Vec<&str> {
        let mut names: Vec<&str> = data
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        names
    }

    const ALL_PARTS: [&str; 8] = [
        "brain",
        "clips",
        "facts",
        "member_events",
        "scrim_defaults",
        "scrim_runtime",
        "scrims",
        "server_stats",
    ];

    async fn dashboard_session(app: &DashboardApp, name: &str, level: AccessLevel) -> String {
        app.inner
            .sessions
            .create(
                NewSession {
                    user_id: 42,
                    username: "admin".to_string(),
                    display_name: name.to_string(),
                    reason: "test".to_string(),
                    access_level: level,
                },
                now_unix_f64(),
            )
            .await
            .expect("session")
    }

    async fn dashboard_page(router: &Router, session_id: &str) -> (HeaderMap, String) {
        let mut request = loopback_get("/admin");
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE}={session_id}")).expect("cookie"),
        );
        let response = router.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let headers = response.headers().clone();
        (headers, body_string(response).await)
    }

    #[tokio::test]
    async fn page_data_and_names_cannot_leave_their_place_in_the_html() {
        let hostile = "</script><img src=x>\"'&\u{2028}\u{2029}{{AUTH_LOGOUT_URL}}{{PAGE_DATA}}";
        let template = include_str!("../../../../service/static/dashboard.html");
        let data = json!({"scrims": {"teams": [{"name": hostile}]}});
        for (viewer, label, displays) in [
            (
                Viewer::Member {
                    name: hostile.to_string(),
                    full: true,
                    mod_audit: true,
                },
                format!("Angemeldet: {}", html_escape_attr(hostile)),
                ["none", "inline-flex", "none"],
            ),
            (
                Viewer::Agent("Prüfer".to_string()),
                "Agenten-Sitzung: Prüfer".to_string(),
                ["none", "none", "inline-flex"],
            ),
            (
                Viewer::Anonymous,
                "Nicht angemeldet".to_string(),
                ["inline-flex", "none", "none"],
            ),
        ] {
            let filled = fill_placeholders(
                template,
                &[("{{AUTH_USER_LABEL}}", &html_escape_attr(&viewer.label()))],
            );
            assert!(filled.contains(&format!("class=\"auth-user\">{label}</span>")));
            let response = render_spa(template, &viewer, &data);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-store"
            );
            let html = body_string(response).await;
            assert_header(&html, &label, displays);
            assert_eq!(page_data_of(&html), data);
            let block = page_data::script_json(&data);
            assert!(!block.contains(['<', '>', '&', '\u{2028}', '\u{2029}']));
            assert!(html.contains(&block));
            assert!(html.contains("href=\"/auth/discord/login?next=%2Fadmin\""));
            assert!(html.contains("href=\"/auth/logout\""));
        }
    }

    #[tokio::test]
    async fn dashboard_page_carries_the_parts_the_viewer_may_read() {
        let (_dir, _db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let full = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let limited = dashboard_session(&app, "Turnier", AccessLevel::TurnierOnly).await;
        let router = router(app);

        let (headers, html) = dashboard_page(&router, &full).await;
        assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
        assert_header(&html, "Angemeldet: Admin", ["none", "inline-flex", "none"]);
        assert!(!html.contains("{{AUTH_"));
        let data = page_data_of(&html);
        assert_eq!(part_names(&data), ALL_PARTS);
        assert_eq!(
            data["clips"],
            json!({"waiting": 0, "ready": 0, "open_projects": 0, "failed_tasks": 0})
        );
        for (part, path) in [
            ("server_stats", "/api/server-stats"),
            ("clips", "/api/clips/overview"),
            ("scrims", "/api/scrims"),
            ("scrim_defaults", "/api/scrims/match-requests/defaults"),
            ("scrim_runtime", "/api/scrim-runtime-control"),
        ] {
            let mut request = loopback_get(path);
            request.headers_mut().insert(
                header::COOKIE,
                HeaderValue::from_str(&format!("{SESSION_COOKIE}={full}")).expect("cookie"),
            );
            let response = router.clone().oneshot(request).await.expect("response");
            let mut body: Value =
                serde_json::from_str(&body_string(response).await).expect("api json");
            let mut delivered = data[part].clone();
            for value in [&mut body, &mut delivered] {
                if let Some(block) = value
                    .get_mut("suggested_block")
                    .and_then(Value::as_object_mut)
                {
                    block.remove("deadline_at");
                }
            }
            assert_eq!(delivered, body, "{part}");
        }

        let guild = crate::analytics::main_guild();
        assert_eq!(
            part_names(&data["facts"]["bodies"]),
            [
                "away",
                "chatRanking",
                "dailyEngagement",
                "dailyGrowth",
                "leaving",
                "overview",
                "retention",
                "voice",
                "weeklyGrowth"
            ]
        );
        for (name, field, path) in [
            (
                "leaving",
                None,
                format!("/api/leave-timing?guild_id={guild}"),
            ),
            (
                "voice",
                Some("daily"),
                format!("/api/voice-history?range=31&mode=hour&guild_id={guild}"),
            ),
            (
                "voice",
                Some("top_users"),
                format!("/api/voice-history?range=30&top=5&mode=hour&guild_id={guild}"),
            ),
            (
                "chatRanking",
                Some("top_users"),
                format!("/api/message-activity?days=30&limit=5&guild_id={guild}"),
            ),
            (
                "away",
                Some("recently_away"),
                format!("/api/user-retention?guild_id={guild}"),
            ),
        ] {
            let (status, body) = api_body(&router, &full, &path).await;
            assert_eq!(status, StatusCode::OK, "{name}");
            let delivered = &data["facts"]["bodies"][name];
            match field {
                Some(field) => assert_eq!(delivered[field], body[field], "{name}"),
                None => assert_eq!(delivered, &body, "{name}"),
            }
        }

        let (_, html) = dashboard_page(&router, &limited).await;
        assert_eq!(
            part_names(&page_data_of(&html)),
            ["facts", "member_events", "server_stats"]
        );
    }

    async fn api_body(router: &Router, session_id: &str, path: &str) -> (StatusCode, Value) {
        let mut request = loopback_get(path);
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE}={session_id}")).expect("cookie"),
        );
        let response = router.clone().oneshot(request).await.expect("response");
        let status = response.status();
        let body = body_string(response).await;
        (
            status,
            serde_json::from_str(&body).unwrap_or(Value::String(body)),
        )
    }

    async fn seed_two_servers(pool: &sqlx::PgPool, main: i64, other: i64) {
        for (guild, user, name, seconds) in [
            (main, 501_i64, "Hauptserver", 3600_i64),
            (other, 502, "Zweitserver", 7200),
        ] {
            for insert in [
                "INSERT INTO activity.voice_session_log \
                 (id,user_id,guild_id,channel_id,started_at,ended_at,duration_seconds,points,display_name) \
                 VALUES ($1,$1,$2,5,now() - interval '1 day',now() - interval '23 hours',$4,1,$3)",
                "INSERT INTO activity.member_events(id,user_id,guild_id,event_type,occurred_at,display_name) \
                 VALUES ($1,$1,$2,'join',now() - interval '1 day',$3 || left($4::text,0))",
                "INSERT INTO activity.message_activity(user_id,guild_id,channel_id,message_count,last_message_at) \
                 VALUES ($1,$2,5,$4 / 1800,now() - length($3) * interval '0')",
            ] {
                sqlx::query(insert)
                    .bind(user)
                    .bind(guild)
                    .bind(name)
                    .bind(seconds)
                    .execute(pool)
                    .await
                    .expect("Aktivität");
            }
            for insert in [
                "INSERT INTO activity.user_retention_tracking \
                 (user_id,guild_id,first_seen_at,last_active_at,total_active_days,avg_weekly_sessions,updated_at) \
                 VALUES ($1,$2,now() - interval '200 days',now() - interval '30 days',10,2,now())",
                "INSERT INTO activity.guild_member_directory(guild_id,user_id,present,synced_at) \
                 VALUES ($2,$1,true,now())",
            ] {
                sqlx::query(insert)
                    .bind(user)
                    .bind(guild)
                    .execute(pool)
                    .await
                    .expect("Mitgliedschaft");
            }
        }
    }

    fn overview_figures(path: &str, body: &Value) -> Value {
        match path {
            "/api/voice-history?range=30&top=5" => json!([body["top_users"], body["daily"]]),
            "/api/member-events?limit=50" => body["events"].clone(),
            "/api/server-stats" => json!([
                body["total_messages"],
                body["total_voice_hours"],
                body["member_events"]
            ]),
            _ => body["summary"].clone(),
        }
    }

    #[tokio::test]
    async fn die_rangliste_behaelt_ihr_eigenes_zeitfenster() {
        let (_dir, db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app);
        sqlx::query(
            "INSERT INTO activity.voice_session_log \
             (id,user_id,guild_id,channel_id,started_at,ended_at,duration_seconds,points,display_name) \
             VALUES (1,501,$1,5,now() - interval '30 days 12 hours',now() - interval '30 days 11 hours',3600,1,'Alt')",
        )
        .bind(crate::analytics::main_guild())
        .execute(db.pool())
        .await
        .expect("Sitzung");

        let path = "/api/voice-history?range=31&top=5&top_range=30";
        let (status, body) = api_body(&router, &session_id, path).await;

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["daily"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["top_users"], json!([]));
    }

    #[tokio::test]
    async fn die_startseite_liest_nur_den_gewaehlten_server() {
        let (_dir, db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app);
        let main = crate::analytics::main_guild();
        seed_two_servers(db.pool(), main, 42).await;

        for path in [
            "/api/voice-history?range=30&top=5",
            "/api/member-events?limit=50",
            "/api/server-stats",
            "/api/message-activity?limit=20",
        ] {
            let join = if path.contains('?') { '&' } else { '?' };
            let scoped = |guild: &str| format!("{path}{join}guild_id={guild}");
            let (status, absent) = api_body(&router, &session_id, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let (_, own) = api_body(&router, &session_id, &scoped(&main.to_string())).await;
            let (_, other) = api_body(&router, &session_id, &scoped("42")).await;
            assert_eq!(
                overview_figures(path, &absent),
                overview_figures(path, &own),
                "{path}"
            );
            assert_ne!(
                overview_figures(path, &own),
                overview_figures(path, &other),
                "{path}"
            );
            let (own, other) = (own.to_string(), other.to_string());
            assert!(
                !own.contains("Zweitserver") && !own.contains("\"502\""),
                "{path}: {own}"
            );
            assert!(
                !other.contains("Hauptserver") && !other.contains("\"501\""),
                "{path}: {other}"
            );
            let (status, _) = api_body(&router, &session_id, &scoped("abc")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        }

        let ranked = "/api/voice-history?range=30&top=5";
        let (_, own) = api_body(&router, &session_id, &format!("{ranked}&guild_id={main}")).await;
        let (_, other) = api_body(&router, &session_id, &format!("{ranked}&guild_id=42")).await;
        assert_ne!(own["buckets"], other["buckets"]);

        let member = "/api/voice-history?range=30&user_id=502";
        let (_, everywhere) = api_body(&router, &session_id, member).await;
        assert_eq!(everywhere["user_summary"]["range_seconds"], 7200);
        assert_eq!(everywhere["user_summary"]["lifetime_sessions"], 1);
        assert_eq!(
            everywhere["recent_sessions"].as_array().map(Vec::len),
            Some(1)
        );
        for guild in [main.to_string(), "42".to_string()] {
            let (_, chosen) =
                api_body(&router, &session_id, &format!("{member}&guild_id={guild}")).await;
            assert_eq!(
                chosen["user_summary"], everywhere["user_summary"],
                "{guild}"
            );
            assert_eq!(
                chosen["recent_sessions"], everywhere["recent_sessions"],
                "{guild}"
            );
        }

        let (_, retention) = api_body(&router, &session_id, "/api/user-retention").await;
        assert_eq!(retention["summary"]["total_tracked"], 2);
        let (_, elsewhere) =
            api_body(&router, &session_id, "/api/user-retention?guild_id=42").await;
        assert_eq!(retention["summary"], elsewhere["summary"]);
        assert_eq!(retention["candidates"], elsewhere["candidates"]);
        let away = |body: &Value| body["recently_away"].to_string();
        assert!(away(&retention).contains("\"501\"") && !away(&retention).contains("\"502\""));
        assert!(away(&elsewhere).contains("\"502\"") && !away(&elsewhere).contains("\"501\""));

        for path in ["/api/voice-history?search=server", "/api/co-player-network"] {
            let join = if path.contains('?') { '&' } else { '?' };
            let (status, absent) = api_body(&router, &session_id, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let (_, other) =
                api_body(&router, &session_id, &format!("{path}{join}guild_id=42")).await;
            for key in ["users", "nodes"] {
                assert_eq!(absent[key], other[key], "{path}");
            }
        }

        for path in [
            "/api/insights/overview",
            "/api/insights/growth",
            "/api/insights/engagement",
            "/api/insights/retention",
        ] {
            let (status, absent) = api_body(&router, &session_id, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let (_, own) = api_body(&router, &session_id, &format!("{path}?guild_id={main}")).await;
            let (_, empty) = api_body(&router, &session_id, &format!("{path}?guild_id=")).await;
            let (_, other) = api_body(&router, &session_id, &format!("{path}?guild_id=42")).await;
            assert_eq!(absent, own, "{path}");
            assert_eq!(absent, empty, "{path}");
            assert!(other.is_object(), "{path}");
        }

        for (guild, user, name, token) in [
            (main, 601_i64, "Hauptserver Zwei", "haupt"),
            (42, 602, "Zweitserver Zwei", "zweit"),
        ] {
            sqlx::query(
                "INSERT INTO activity.voice_session_log \
                 (id,user_id,guild_id,channel_id,started_at,ended_at,duration_seconds,points,display_name) \
                 VALUES ($1,$1,$2,5,now() - interval '1 day',now() - interval '23 hours',3600,1,$3)",
            )
            .bind(user)
            .bind(guild)
            .bind(name)
            .execute(db.pool())
            .await
            .expect("gemeinsame Voice-Zeit");
            sqlx::query(
                "INSERT INTO activity.member_leave_surveys \
                 (id,user_id,guild_id,left_at,display_name,user_bucket,survey_token,responded_at) \
                 VALUES ($1,$1,$2,now() - interval '2 days',$3,$4,$4,now() - interval '1 day')",
            )
            .bind(user)
            .bind(guild)
            .bind(name)
            .bind(token)
            .execute(db.pool())
            .await
            .expect("Austrittsumfrage");
        }
        for (path, field, main_only, other_only) in
            [("/api/leave-surveys", "recent", "\"haupt\"", "\"zweit\"")]
        {
            let (status, absent) = api_body(&router, &session_id, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let (_, own) = api_body(&router, &session_id, &format!("{path}?guild_id={main}")).await;
            let (_, other) = api_body(&router, &session_id, &format!("{path}?guild_id=42")).await;
            let (absent, own, other) = (
                absent[field].to_string(),
                own[field].to_string(),
                other[field].to_string(),
            );
            assert_eq!(absent, own, "{path}");
            assert!(
                own.contains(main_only) && !own.contains(other_only),
                "{path}: {own}"
            );
            assert!(
                other.contains(other_only) && !other.contains(main_only),
                "{path}: {other}"
            );
            assert!(!own.contains("Zweitserver"), "{path}: {own}");
            assert!(!other.contains("Hauptserver"), "{path}: {other}");
            let (status, _) = api_body(&router, &session_id, &format!("{path}?guild_id=abc")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        }
        let (_, surveys) = api_body(&router, &session_id, "/api/leave-surveys?guild_id=42").await;
        assert_eq!(surveys["totals"]["total"], 1);
        assert_eq!(surveys["totals"]["by_user_bucket"], json!({ "zweit": 1 }));
        assert_eq!(surveys["totals"]["by_dm_status"], json!({ "unknown": 1 }));
        assert_eq!(surveys["by_reason"][0]["count"], 1);
        assert_eq!(surveys["response_rate"]["dm"]["count"], 1);

        for (guild, entry, word) in [(main, 901_i64, "hauptgrund"), (42, 902, "zweitgrund")] {
            sqlx::query(
                "INSERT INTO core.discord_audit_log \
                 (entry_id,guild_id,action_type,reason,occurred_at) VALUES ($1,$2,22,$3,now())",
            )
            .bind(entry)
            .bind(guild)
            .bind(word)
            .execute(db.pool())
            .await
            .expect("Protokolleintrag");
            sqlx::query(
                "INSERT INTO bot.ai_decision_ledger \
                 (decided_at,guild_id,source,input_summary,decision,reason,action_taken) \
                 VALUES (now(),$1,$2,'','yes',$2,'shadow')",
            )
            .bind(guild)
            .bind(word)
            .execute(db.pool())
            .await
            .expect("Entscheidung");
        }
        for (path, field) in [
            ("/api/audit-log", "entries"),
            ("/api/brain/overview", "ledger_week"),
            ("/api/brain/overview", "top_reasons"),
        ] {
            let (status, absent) = api_body(&router, &session_id, path).await;
            assert_eq!(status, StatusCode::OK, "{path}");
            let (_, own) = api_body(&router, &session_id, &format!("{path}?guild_id={main}")).await;
            let (_, other) = api_body(&router, &session_id, &format!("{path}?guild_id=42")).await;
            let (absent, own, other) = (
                absent[field].to_string(),
                own[field].to_string(),
                other[field].to_string(),
            );
            assert_eq!(absent, own, "{path}");
            assert!(
                own.contains("hauptgrund") && !own.contains("zweitgrund"),
                "{path}: {own}"
            );
            assert!(
                other.contains("zweitgrund") && !other.contains("hauptgrund"),
                "{path}: {other}"
            );
            let (status, _) = api_body(&router, &session_id, &format!("{path}?guild_id=abc")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        }
        let (_, brain) = api_body(&router, &session_id, "/api/brain/overview?guild_id=42").await;
        assert_eq!(brain["effectiveness_week"]["decisions"], 1);

        let listed = [
            (ranked, "top_users"),
            ("/api/user-retention", "recently_away"),
        ];
        for (path, field) in listed {
            let (_, body) = api_body(&router, &session_id, path).await;
            assert!(
                body[field].to_string().contains("\"501\""),
                "{path}: {body}"
            );
        }
        sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out) VALUES (501,true)")
            .execute(db.pool())
            .await
            .expect("Privatsphäre");
        for (path, field) in listed {
            let (_, body) = api_body(&router, &session_id, path).await;
            assert!(
                !body[field].to_string().contains("\"501\""),
                "{path}: {body}"
            );
        }
    }

    async fn server_stats_body(router: &Router, session_id: &str) -> Value {
        let mut request = loopback_get("/api/server-stats");
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{SESSION_COOKIE}={session_id}")).expect("cookie"),
        );
        let response = router.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_str(&body_string(response).await).expect("json")
    }

    #[tokio::test]
    async fn the_page_answer_never_calls_the_broker() {
        let broker = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("broker");
        let mut cfg = twitch_link_cfg("http://127.0.0.1:9");
        cfg.broker_base = format!("http://{}", broker.local_addr().expect("address"));
        cfg.mod_audit_dir = Some(std::env::temp_dir());
        let lookup = Arc::new(BrokerMemberLookup::new(cfg.broker_base.clone()));
        let (_dir, _db, app) = test_app_with_lookup(cfg, lookup).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app);

        let started = std::time::Instant::now();
        let (_, html) = dashboard_page(&router, &session_id).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        let data = page_data_of(&html);
        assert!(data["server_stats"]["member_events"].is_object());
        assert!(data["facts"]["bodies"]["voice"].is_object());
        assert!(data["facts"]["bodies"]["away"].is_object());
        assert!(data["server_stats"]["member_sources_30d"]
            .get("public_links")
            .is_none());
        let called = tokio::time::timeout(std::time::Duration::from_millis(300), broker.accept());
        assert!(called.await.is_err());
    }

    #[tokio::test]
    async fn the_server_link_comes_from_memory_and_survives_a_failed_refresh() {
        let (_dir, _db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app.clone());

        let body = server_stats_body(&router, &session_id).await;
        assert!(body["member_sources_30d"].get("public_links").is_none());

        let broker_answer =
            json!({"found": true, "guild_id": "1", "name": "DDC", "vanity_url_code": "ddc"});
        app.set_guild_stats_cache(None, broker_answer, 0.0);
        let body = server_stats_body(&router, &session_id).await;
        let (_, html) = dashboard_page(&router, &session_id).await;
        for stats in [&body, &page_data_of(&html)["server_stats"]] {
            assert_eq!(
                stats["member_sources_30d"]["public_links"][0]["url"],
                "https://discord.gg/ddc"
            );
        }
    }

    #[tokio::test]
    async fn an_answer_without_a_vanity_code_is_a_known_empty_link_list() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("broker");
        let mut cfg = twitch_link_cfg("http://127.0.0.1:9");
        cfg.broker_base = format!("http://{}", listener.local_addr().expect("address"));
        let broker = Router::new().route(
            "/internal/master/v1/discord/guild-stats",
            axum::routing::get(|| async {
                axum::Json(json!({"found": true, "guild_id": "1", "vanity_url_code": null}))
            }),
        );
        tokio::spawn(async move { axum::serve(listener, broker).await });
        let (_dir, _db, app) = test_app(cfg).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app);

        let body = server_stats_body(&router, &session_id).await;
        assert_eq!(body["member_sources_30d"]["public_links"], json!([]));
    }

    #[tokio::test]
    async fn the_chart_library_is_served_from_our_own_host() {
        let (_dir, _db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let response = router(app)
            .oneshot(loopback_get("/assets/chart-4.4.6.umd.min.js"))
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "public, max-age=604800"
        );
        assert_eq!(
            body_string(response).await,
            include_str!("../../../../service/static/vendor/chart-4.4.6.umd.min.js")
        );
    }

    #[test]
    fn no_route_sits_behind_a_prefix_the_proxy_answers_itself() {
        const PROXY_BLOCKED: [&str; 10] = [
            "/@fs",
            "/actuator",
            "/cgi-bin",
            "/console",
            "/etc",
            "/jenkins",
            "/proc",
            "/solr",
            "/vendor",
            "/wp-includes",
        ];

        for (_, path, _) in crate::agent_rules::AGENT_RULES {
            let segment = path.split('/').nth(1).unwrap_or_default();
            assert!(
                !PROXY_BLOCKED.contains(&format!("/{segment}").as_str()),
                "{path} is answered by the proxy and never reaches the service"
            );
        }
    }

    #[tokio::test]
    async fn a_failing_or_hanging_part_is_left_out_of_the_page() {
        let (_dir, db, app) = test_app(twitch_link_cfg("http://127.0.0.1:9")).await;
        let session_id = dashboard_session(&app, "Admin", AccessLevel::Full).await;
        let router = router(app);

        for (gone, schema, table) in [
            (&["server_stats"][..], "activity", "message_activity"),
            (
                &["member_events", "server_stats"][..],
                "activity",
                "member_events",
            ),
            (&["server_stats"][..], "activity", "voice_session_log"),
            (&["clips"][..], "clip_studio", "outbox"),
            (&["scrims"][..], "scrim", "participants"),
            (&["scrim_defaults"][..], "scrim", "slot_presets"),
            (&["scrim_runtime"][..], "scrim", "runtime_control"),
            (&["brain"][..], "bot", "brain_reports"),
        ] {
            sqlx::query(&format!("ALTER TABLE {schema}.{table} RENAME TO gone"))
                .execute(db.pool())
                .await
                .expect("rename");
            let (_, html) = dashboard_page(&router, &session_id).await;
            let expected: Vec<&str> = ALL_PARTS
                .into_iter()
                .filter(|name| !gone.contains(name))
                .collect();
            let data = page_data_of(&html);
            assert_eq!(part_names(&data), expected, "{table}");
            if table == "voice_session_log" {
                assert!(data["facts"]["bodies"].get("voice").is_none());
                assert!(data["facts"]["bodies"].get("away").is_some());
            }
            sqlx::query(&format!("ALTER TABLE {schema}.gone RENAME TO {table}"))
                .execute(db.pool())
                .await
                .expect("restore");
        }

        let mut lock = db.pool().begin().await.expect("transaction");
        sqlx::query("LOCK TABLE clip_studio.outbox IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .expect("lock");
        let started = std::time::Instant::now();
        let (_, html) = dashboard_page(&router, &session_id).await;
        assert!(started.elapsed() < std::time::Duration::from_secs(8));
        assert_eq!(
            part_names(&page_data_of(&html)),
            [
                "brain",
                "facts",
                "member_events",
                "scrim_defaults",
                "scrim_runtime",
                "scrims",
                "server_stats"
            ]
        );
        lock.rollback().await.expect("rollback");
    }

    #[tokio::test]
    async fn security_headers_stehen_auf_jeder_antwort() {
        let cfg = DashboardConfig::from_lookup(|_| None);
        let (_dir, _db, app) = test_router(cfg).await;

        let response = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/api/auth/me")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        let headers = response.headers();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert_eq!(
            headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            headers
                .get("X-XSS-Protection")
                .and_then(|v| v.to_str().ok()),
            Some("1; mode=block")
        );
        assert_eq!(
            headers
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("strict-origin-when-cross-origin")
        );
        assert_eq!(
            headers
                .get("Permissions-Policy")
                .and_then(|v| v.to_str().ok()),
            Some("geolocation=(), microphone=(), camera=(), payment=()")
        );
    }

    #[tokio::test]
    async fn coaching_no_show_ban_internal_check_liefert_aktive_sperre() {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            "TWITCH_INTERNAL_API_TOKEN" => Some("test-token".to_string()),
            _ => None,
        });
        let (_dir, db, app_state) = test_app(cfg).await;
        let user_id = 424242_i64;
        let expires_at = now_unix() + 3600;
        sqlx::query(
            r#"
            INSERT INTO coaching.bans(discord_user_id, banned_at, expires_at, reason)
            VALUES ($1, $2, $3, $4)
            "#,
        )
        .bind(user_id)
        .bind(chrono::Utc::now())
        .bind(chrono::DateTime::from_timestamp(expires_at, 0).expect("valid expires_at"))
        .bind("no_show")
        .execute(db.pool())
        .await
        .expect("ban fixture");

        let app = router(app_state);
        let response = app
            .oneshot(internal_post(
                "/internal/coaching/v1/no-show-ban",
                "test-token",
                json!({ "discord_user_id": user_id }),
            ))
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 2048)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(data["banned"], json!(true));
        assert_eq!(data["expires_at"], json!(expires_at));
        assert_eq!(data["reason"], json!("no_show"));
    }

    #[tokio::test]
    async fn coaching_no_show_ban_internal_check_ignoriert_abgelaufene_sperre() {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            "TWITCH_INTERNAL_API_TOKEN" => Some("test-token".to_string()),
            _ => None,
        });
        let (_dir, db, app_state) = test_app(cfg).await;
        let user_id = 515151_i64;
        sqlx::query(
            r#"
            INSERT INTO coaching.bans(discord_user_id, banned_at, expires_at, reason)
            VALUES ($1, $2, $3, $4)
            "#,
        )
        .bind(user_id)
        .bind(chrono::DateTime::from_timestamp(now_unix() - 7200, 0).expect("valid banned_at"))
        .bind(chrono::DateTime::from_timestamp(now_unix() - 3600, 0).expect("valid expires_at"))
        .bind("old")
        .execute(db.pool())
        .await
        .expect("ban fixture");

        let response = router(app_state)
            .oneshot(internal_post(
                "/internal/coaching/v1/no-show-ban",
                "test-token",
                json!({ "discord_user_id": user_id }),
            ))
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 2048)
            .await
            .expect("body");
        let data: Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(data, json!({ "banned": false }));
    }

    #[test]
    fn cookie_lesen_findet_richtigen_namen() {
        let h = headers_with("cookie", "a=1; master_dash_session=tok123 ; b=2");
        assert_eq!(read_cookies(&h, SESSION_COOKIE), vec!["tok123"]);
        assert!(read_cookies(&h, "fehlt").is_empty());
        // Leerer Wert zählt als nicht vorhanden.
        let empty = headers_with("cookie", "master_dash_session=");
        assert!(read_cookies(&empty, SESSION_COOKIE).is_empty());
        let duplicate = headers_with(
            "cookie",
            "master_dash_session=alt; master_dash_session=gueltig",
        );
        assert_eq!(
            read_cookies(&duplicate, SESSION_COOKIE),
            vec!["alt".to_string(), "gueltig".to_string()]
        );
    }

    #[tokio::test]
    async fn revoke_session_entfernt_gemeinsame_session() {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            "TWITCH_INTERNAL_API_TOKEN" => Some("twitch-test-token".to_string()),
            _ => None,
        });
        let (_dir, _db, app) = test_app(cfg).await;
        let session_id = app
            .inner
            .sessions
            .create(
                NewSession {
                    user_id: 42,
                    username: "admin".to_string(),
                    display_name: "Admin".to_string(),
                    reason: "test".to_string(),
                    access_level: AccessLevel::Full,
                },
                now_unix_f64(),
            )
            .await
            .expect("session");

        let response = router(app.clone())
            .oneshot(internal_post(
                "/internal/twitch/v1/discord/revoke-session",
                "twitch-test-token",
                json!({ "session_id": session_id }),
            ))
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::OK);
        assert!(app
            .inner
            .sessions
            .touch(&session_id, now_unix_f64())
            .await
            .expect("lookup")
            .is_none());
    }

    #[tokio::test]
    async fn read_guard_akzeptiert_gueltige_non_full_session() {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            _ => None,
        });
        let (_dir, _db, app) = test_app(cfg).await;
        let session_id = app
            .inner
            .sessions
            .create(
                NewSession {
                    user_id: 42,
                    username: "nani".to_string(),
                    display_name: "Nani".to_string(),
                    reason: "turnier_only".to_string(),
                    access_level: AccessLevel::TurnierOnly,
                },
                now_unix_f64(),
            )
            .await
            .expect("create");
        let headers = headers_with("cookie", &format!("{SESSION_COOKIE}={session_id}"));

        assert!(app.guard_read(&headers).await.is_ok());
        assert!(app.guard_full(&headers).await.is_err());
    }

    #[test]
    fn cookie_bauen_und_loeschen() {
        let secure = build_session_cookie("v", 100, true, Some("deutsche-deadlock-community.de"));
        assert!(secure
            .starts_with("master_dash_session=v; Path=/; HttpOnly; SameSite=Lax; Max-Age=100"));
        assert!(secure.ends_with("; Secure"));
        assert!(secure.contains("; Domain=deutsche-deadlock-community.de"));
        let insecure = build_session_cookie("v", 100, false, None);
        assert!(!insecure.contains("Secure"));
        assert!(!insecure.contains("Domain="));
        let cleared = clear_session_cookie(true, Some("deutsche-deadlock-community.de"));
        assert!(cleared.contains("Max-Age=0"));
        assert!(cleared.contains("; Domain=deutsche-deadlock-community.de"));
        assert!(cleared.ends_with("; Secure"));
        let cleared_insecure = clear_session_cookie(false, None);
        assert!(cleared_insecure.contains("Max-Age=0"));
        assert!(!cleared_insecure.contains("Secure"));
        assert!(!cleared_insecure.contains("Domain="));
    }

    #[test]
    fn session_cookie_domain_folgt_python_redirect_domain() {
        assert_eq!(
            session_cookie_domain("https://deutsche-deadlock-community.de/callback/discord"),
            Some("deutsche-deadlock-community.de".to_string())
        );
        assert_eq!(
            session_cookie_domain("http://localhost:8766/callback/discord"),
            None
        );
        assert_eq!(session_cookie_domain("not-a-url"), None);
    }

    #[test]
    fn public_dashboard_redirect_nutzt_konfigurierte_admin_domain() {
        let cfg = DashboardConfig::from_lookup(|key| match key {
            "MASTER_DASHBOARD_PUBLIC_URL" => {
                Some("https://admin.deutsche-deadlock-community.de".to_string())
            }
            _ => None,
        });
        assert_eq!(
            public_dashboard_redirect_url(&cfg, "/admin"),
            "https://admin.deutsche-deadlock-community.de/admin"
        );
        assert_eq!(
            public_dashboard_redirect_url(&cfg, "/admin/mod-audit/?range=7d&tab=all"),
            "https://admin.deutsche-deadlock-community.de/admin/mod-audit/?range=7d&tab=all"
        );
        for bad in [
            "https://evil.example/path",
            "//evil.example",
            "/\\evil.example",
            "/%5Cevil.example",
            "/\t/evil.example",
            "/%255Cevil.example",
        ] {
            assert_eq!(
                public_dashboard_redirect_url(&cfg, bad),
                "https://admin.deutsche-deadlock-community.de/admin",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn coerce_u64_zahl_oder_string() {
        assert_eq!(coerce_u64(&json!(42)), Some(42));
        assert_eq!(coerce_u64(&json!("123")), Some(123));
        assert_eq!(coerce_u64(&json!(" 7 ")), Some(7));
        assert_eq!(coerce_u64(&json!(-1)), None);
        assert_eq!(coerce_u64(&json!("abc")), None);
        assert_eq!(coerce_u64(&Value::Null), None);
    }

    #[test]
    fn secure_aus_forwarded_proto_oder_public_base() {
        let cfg = DashboardConfig::from_lookup(|_| None);
        assert!(request_is_secure(
            &headers_with("x-forwarded-proto", "https"),
            &cfg
        ));
        assert!(request_is_secure(
            &headers_with("x-forwarded-proto", "https, http"),
            &cfg
        ));
        assert!(request_is_secure(&HeaderMap::new(), &cfg));
    }

    #[test]
    fn delegierter_redirect_haengt_state_an() {
        // Ohne Query-Teil → ?state_id=…
        let r = delegated_redirect("https://x/cb", true, "S1");
        let loc = r
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(loc, "https://x/cb?state_id=S1");
        // Mit Query-Teil → &state_id=…
        let r = delegated_redirect("https://x/cb?a=1", true, "S2");
        let loc = r
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(loc, "https://x/cb?a=1&state_id=S2");
        // Nicht-delegiert → schlichte Weiterleitung.
        let r = delegated_redirect("/admin", false, "S3");
        let loc = r
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert_eq!(loc, "/admin");
    }
}

#[cfg(test)]
mod visual_brain_route_tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn wissenskarte_prueft_jede_route_vor_dem_dateizugriff() {
        let dir = tempfile::tempdir().expect("Testverzeichnis");
        let mut cfg = DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("test-id".into()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("test-secret".into()),
            _ => None,
        });
        cfg.data_dir = dir.path().join("data");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgresql://localhost/unused_test_database")
            .expect("Testpool");
        let sessions = SessionStore::new(3600);
        let mut cookies = Vec::new();
        for access_level in [AccessLevel::TurnierOnly, AccessLevel::Full] {
            cookies.push(
                sessions
                    .create(
                        NewSession {
                            user_id: 42,
                            username: "Test".into(),
                            display_name: "Test".into(),
                            reason: "test".into(),
                            access_level,
                        },
                        now_unix_f64(),
                    )
                    .await
                    .expect("Testsitzung"),
            );
        }
        let app = DashboardApp {
            agent_issuer: AgentIssuer::unconfigured(),
            inner: Arc::new(Inner {
                oauth: OAuthClient::new(
                    cfg.discord_client_id.clone(),
                    cfg.discord_client_secret.clone(),
                    cfg.discord_api_base.clone(),
                ),
                states: OAuthStateStore::new(pool.clone(), cfg.oauth_state_ttl_secs),
                data_dir: cfg.data_dir.clone(),
                cfg,
                pool,
                sessions,
                lookup: Arc::new(BrokerMemberLookup::new("http://127.0.0.1:1")),
                names: Arc::new(BrokerNameResolver::new("http://127.0.0.1:1")),
                ai: None,
                lagebild_enabled: true,
                login_states: Mutex::new(HashMap::new()),
                rate: Mutex::new(HashMap::new()),
                broker_http: crate::public::broker_client(),
                guild_stats_cache: Mutex::new(HashMap::new()),
                repo_refresh: Arc::new(tokio::sync::Mutex::new(
                    crate::repo_activity::RepoRefreshState::default(),
                )),
                agent_rejections: crate::agent_access::RejectionAggregator::default(),
            }),
        };
        let routes = router(app);
        for path in [
            "/api/brain/graph",
            "/api/brain/graph-ui.js",
            "/api/brain/knowledge-status",
            "/api/brain/graph-library.js",
            "/api/admin/betriebskonfiguration",
            "/api/admin/steam-betriebskonfiguration",
            "/api/admin/betriebskonfiguration.js",
        ] {
            for (cookie, expected) in [
                (None, 401),
                (Some(&cookies[0]), 403),
                (
                    Some(&cookies[1]),
                    if path.ends_with("graph-ui.js") || path.ends_with("betriebskonfiguration.js") {
                        200
                    } else {
                        503
                    },
                ),
            ] {
                let mut request = axum::http::Request::builder().uri(path);
                if let Some(cookie) = cookie {
                    request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
                }
                let response = routes
                    .clone()
                    .oneshot(request.body(Body::empty()).expect("Testrequest"))
                    .await
                    .expect("Testantwort");
                assert_eq!(response.status().as_u16(), expected, "{path}");
                assert_eq!(
                    response.headers()[header::CACHE_CONTROL],
                    "private, no-store"
                );
                assert_eq!(response.headers()[header::X_FRAME_OPTIONS], "DENY");
            }
        }
        for path in [
            "/api/admin/betriebskonfiguration",
            "/api/admin/steam-betriebskonfiguration",
        ] {
            for (cookie, expected) in [
                (None, 401),
                (Some(&cookies[0]), 403),
                (Some(&cookies[1]), 403),
            ] {
                let mut request = axum::http::Request::builder()
                    .method("PATCH")
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/json");
                if let Some(cookie) = cookie {
                    request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
                }
                let response = routes
                    .clone()
                    .oneshot(request.body(Body::from("{}")).expect("Testrequest"))
                    .await
                    .expect("Testantwort");
                assert_eq!(
                    response.status().as_u16(),
                    expected,
                    "{path}: ohne CSRF nie schreiben"
                );
            }
        }
    }
}
