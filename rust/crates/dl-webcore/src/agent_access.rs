use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, MatchedPath, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub const AGENT_COOKIE: &str = "agent_dash_session";
pub const CLIENT_IP_HEADER: &str = "x-ddc-client-ip";
pub const TOKEN_PREFIX: &str = "agt_";
pub const AGENT_EXIT_URL: &str = "https://deutsche-deadlock-community.de/agent-login";
pub const CREDENTIAL_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-internal-token",
    "x-admin-validated",
    "x-csrf-token",
    "x-api-key",
    "x-auth-token",
    "x-session-token",
];

const MAX_TOKEN_LEN: usize = 256;
const ISSUED_TOKEN_SECRET_MIN_LEN: usize = 43;
const EVENT_ATTEMPTS: u32 = 3;
const EVENT_RETRY_DELAY: Duration = Duration::from_secs(2);
const VALIDATE_PATH: &str = "/internal/agent/v1/validate";
const EVENTS_PATH: &str = "/internal/agent/v1/events";
const ISSUER_LOGIN_PATH: &str = "/agent-login";
const ISSUER_LOGIN_PREFIX: &str = "/agent-login/";
const ISSUER_INTERNAL_PREFIX: &str = "/internal/agent/v1/";
const UNMATCHED_ROUTE: &str = "unmatched";

const MESSAGE_INVALID: &str = "Die Agenten-Sitzung ist abgelaufen oder ungültig.";
const MESSAGE_BLOCKED: &str = "Diese Aktion ist in Agenten-Sitzungen gesperrt.";
const MESSAGE_UNAVAILABLE: &str = "Die Agenten-Sitzung kann gerade nicht geprüft werden.";

const GUIDANCE_INVALID: &str =
    "Beende die Agenten-Sitzung im Browser, bevor du dich wieder regulär anmeldest.";
const GUIDANCE_BLOCKED: &str =
    "Gehe zur Startseite zurück oder beende die Agenten-Sitzung, wenn du regulär weiterarbeiten möchtest.";
const GUIDANCE_UNAVAILABLE: &str =
    "Versuche es später erneut, gehe zur Startseite zurück oder beende die Agenten-Sitzung.";

tokio::task_local! {
    static CURRENT: AgentSession;
}

#[must_use]
pub fn current() -> Option<AgentSession> {
    CURRENT.try_with(Clone::clone).ok()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentIdentity {
    pub twitch_user_id: String,
    pub twitch_login: String,
    pub discord_user_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentSession {
    pub session_id: String,
    pub label: String,
    pub issued_at: String,
    pub expires_at: String,
    pub identity: AgentIdentity,
}

impl AgentSession {
    #[must_use]
    pub fn discord_user_id(&self) -> u64 {
        self.identity.discord_user_id.parse().unwrap_or_default()
    }

    fn is_complete(&self) -> bool {
        let texts = [
            &self.session_id,
            &self.label,
            &self.issued_at,
            &self.expires_at,
            &self.identity.twitch_user_id,
            &self.identity.twitch_login,
            &self.identity.display_name,
        ];
        texts.iter().all(|text| !text.trim().is_empty()) && self.discord_user_id() > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    DiscordAdmin,
    Tierlist,
    ActivityStats,
}

struct ServicePageStyle {
    start_url: &'static str,
    start_label: &'static str,
    bg_color: &'static str,
    bg_image: &'static str,
    card_bg: &'static str,
    card_border: &'static str,
    text_color: &'static str,
    muted_color: &'static str,
    primary_bg: &'static str,
    primary_text: &'static str,
    secondary_border: &'static str,
    secondary_text: &'static str,
    font_family: &'static str,
}

impl Service {
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::DiscordAdmin => "discord-admin",
            Self::Tierlist => "tierlist",
            Self::ActivityStats => "activity-stats",
        }
    }

    #[must_use]
    pub fn start_url(self) -> &'static str {
        self.page_style().start_url
    }

    fn page_style(self) -> ServicePageStyle {
        match self {
            Self::DiscordAdmin => ServicePageStyle {
                start_url: "/admin",
                start_label: "Zur Discord-Verwaltung",
                bg_color: "#0d0d0d",
                bg_image: "linear-gradient(180deg, #101010 0%, #0d0d0d 55%, #121212 100%)",
                card_bg: "#161616",
                card_border: "rgba(239, 212, 157, 0.24)",
                text_color: "#f2eee6",
                muted_color: "#9d968a",
                primary_bg: "linear-gradient(135deg, #C5A059, #D6B676)",
                primary_text: "#241A12",
                secondary_border: "rgba(239, 212, 157, 0.34)",
                secondary_text: "#D6B676",
                font_family: "Inter, Manrope, 'Segoe UI', system-ui, -apple-system, sans-serif",
            },
            Self::Tierlist => ServicePageStyle {
                start_url: "/builds/",
                start_label: "Zur Tierlist",
                bg_color: "#0d0d0d",
                bg_image: "linear-gradient(180deg, #101010 0%, #0d0d0d 55%, #121212 100%)",
                card_bg: "#161616",
                card_border: "rgba(239, 212, 157, 0.24)",
                text_color: "#f2eee6",
                muted_color: "#9d968a",
                primary_bg: "linear-gradient(135deg, #C5A059, #D6B676)",
                primary_text: "#241A12",
                secondary_border: "rgba(239, 212, 157, 0.34)",
                secondary_text: "#D6B676",
                font_family: "Inter, Manrope, 'Segoe UI', system-ui, -apple-system, sans-serif",
            },
            Self::ActivityStats => ServicePageStyle {
                start_url: "/aktivitaet/",
                start_label: "Zur Aktivitätsstatistik",
                bg_color: "#07151d",
                bg_image: "radial-gradient(900px 460px at 12% -20%, rgba(16, 183, 173, 0.24), transparent 60%), linear-gradient(160deg, #07151d 0%, #081a24 55%, #0a202c 100%)",
                card_bg: "#102635",
                card_border: "rgba(194, 221, 240, 0.14)",
                text_color: "#e9f1f7",
                muted_color: "#9bb3c5",
                primary_bg: "linear-gradient(135deg, #ff7a18, #10b7ad)",
                primary_text: "#ffffff",
                secondary_border: "rgba(194, 221, 240, 0.3)",
                secondary_text: "#e9f1f7",
                font_family: "Manrope, 'Segoe UI', system-ui, -apple-system, sans-serif",
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Chat,
    Raid,
    Social,
    Payment,
    Oauth,
    Credentials,
    BotDisconnect,
    Delete,
    Block,
    Archive,
    Verify,
    Roles,
    Discord,
    OtherStreamer,
    GlobalSetting,
    AgentControl,
    Other,
}

impl Category {
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Raid => "raid",
            Self::Social => "social",
            Self::Payment => "payment",
            Self::Oauth => "oauth",
            Self::Credentials => "credentials",
            Self::BotDisconnect => "bot_disconnect",
            Self::Delete => "delete",
            Self::Block => "block",
            Self::Archive => "archive",
            Self::Verify => "verify",
            Self::Roles => "roles",
            Self::Discord => "discord",
            Self::OtherStreamer => "other_streamer",
            Self::GlobalSetting => "global_setting",
            Self::AgentControl => "agent_control",
            Self::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Blocked(Category),
}

pub type Rule = (&'static str, &'static str, Access);

#[must_use]
pub fn is_issuer_route(route: &str) -> bool {
    route == ISSUER_LOGIN_PATH
        || route.starts_with(ISSUER_LOGIN_PREFIX)
        || route.starts_with(ISSUER_INTERNAL_PREFIX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnavailableCause {
    MissingToken,
    MissingBase,
    InvalidTimeout,
    ClientInit,
    Timeout,
    Network,
    Status(u16),
    UnreadableBody,
}

impl UnavailableCause {
    fn as_str(self) -> &'static str {
        match self {
            Self::MissingToken => "missing_token",
            Self::MissingBase => "missing_base",
            Self::InvalidTimeout => "invalid_timeout",
            Self::ClientInit => "client_init",
            Self::Timeout => "timeout",
            Self::Network => "network",
            Self::Status(_) => "status",
            Self::UnreadableBody => "unreadable_body",
        }
    }

    fn status_code(self) -> Option<u16> {
        match self {
            Self::Status(code) => Some(code),
            _ => None,
        }
    }
}

enum Verdict {
    Active(Box<AgentSession>),
    Inactive,
    Unavailable(UnavailableCause),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostFailure {
    Permanent,
    Transient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PostError {
    failure: PostFailure,
    cause: UnavailableCause,
}

impl PostFailure {
    fn from_status(status: reqwest::StatusCode) -> Self {
        let retryable = matches!(
            status,
            reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
        );
        if status.is_client_error() && !retryable {
            Self::Permanent
        } else {
            Self::Transient
        }
    }
}

#[derive(Clone)]
pub struct AgentIssuer {
    target: Result<Arc<IssuerTarget>, UnavailableCause>,
}

struct IssuerTarget {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl AgentIssuer {
    #[must_use]
    pub fn new(base: &str, token: Option<&str>, timeout: Duration) -> Self {
        let base = base.trim().trim_end_matches('/');
        if base.is_empty() {
            return Self {
                target: Err(UnavailableCause::MissingBase),
            };
        }
        let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) else {
            return Self {
                target: Err(UnavailableCause::MissingToken),
            };
        };
        if timeout.is_zero() {
            return Self {
                target: Err(UnavailableCause::InvalidTimeout),
            };
        }
        let target = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(
                dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
            ))
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map(|http| {
                Arc::new(IssuerTarget {
                    http,
                    base: base.to_string(),
                    token: token.to_string(),
                })
            })
            .map_err(|_| UnavailableCause::ClientInit);
        Self { target }
    }

    #[must_use]
    pub fn unconfigured() -> Self {
        Self {
            target: Err(UnavailableCause::MissingToken),
        }
    }

    async fn post(&self, path: &str, payload: &Value) -> Result<Value, PostError> {
        let target = match &self.target {
            Ok(target) => target.as_ref(),
            Err(cause) => {
                tracing::warn!(path, cause = cause.as_str(), "agent issuer unavailable");
                return Err(PostError {
                    failure: PostFailure::Transient,
                    cause: *cause,
                });
            }
        };
        let response = target
            .http
            .post(format!("{}{path}", target.base))
            .header("X-Internal-Token", &target.token)
            .json(payload)
            .send()
            .await
            .map_err(|error| {
                let cause = if error.is_timeout() {
                    UnavailableCause::Timeout
                } else {
                    UnavailableCause::Network
                };
                tracing::warn!(path, cause = cause.as_str(), %error, "agent issuer unreachable");
                PostError {
                    failure: PostFailure::Transient,
                    cause,
                }
            })?;
        let status = response.status();
        if status != reqwest::StatusCode::OK {
            let cause = UnavailableCause::Status(status.as_u16());
            tracing::warn!(
                path,
                cause = cause.as_str(),
                status = status.as_u16(),
                "agent issuer refused"
            );
            return Err(PostError {
                failure: PostFailure::from_status(status),
                cause,
            });
        }
        response.json().await.map_err(|error| {
            tracing::warn!(
                path,
                cause = UnavailableCause::UnreadableBody.as_str(),
                %error,
                "agent issuer answer unreadable"
            );
            PostError {
                failure: PostFailure::Transient,
                cause: UnavailableCause::UnreadableBody,
            }
        })
    }

    async fn validate(&self, token: &str, client_ip: IpAddr, service: Service) -> Verdict {
        let payload = json!({
            "token": token,
            "client_ip": client_ip.to_string(),
            "service": service.id(),
        });
        let answer = match self.post(VALIDATE_PATH, &payload).await {
            Ok(answer) => answer,
            Err(err) => return Verdict::Unavailable(err.cause),
        };
        match answer.get("active").and_then(Value::as_bool) {
            Some(false) => Verdict::Inactive,
            Some(true) => match serde_json::from_value::<AgentSession>(answer)
                .ok()
                .filter(AgentSession::is_complete)
            {
                Some(session) => Verdict::Active(Box::new(session)),
                None => {
                    tracing::warn!(
                        path = VALIDATE_PATH,
                        cause = UnavailableCause::UnreadableBody.as_str(),
                        "agent issuer answer incomplete"
                    );
                    Verdict::Unavailable(UnavailableCause::UnreadableBody)
                }
            },
            None => {
                tracing::warn!(
                    path = VALIDATE_PATH,
                    cause = UnavailableCause::UnreadableBody.as_str(),
                    "agent issuer answer missing active flag"
                );
                Verdict::Unavailable(UnavailableCause::UnreadableBody)
            }
        }
    }

    fn send_event(&self, service: Service, event: Value) {
        let issuer = self.clone();
        tokio::spawn(async move {
            let payload = json!({ "service": service.id(), "events": [event] });
            for attempt in 1..=EVENT_ATTEMPTS {
                match issuer.post(EVENTS_PATH, &payload).await {
                    Ok(_) => return,
                    Err(PostError {
                        failure: PostFailure::Permanent,
                        ..
                    }) => break,
                    Err(PostError {
                        failure: PostFailure::Transient,
                        ..
                    }) if attempt < EVENT_ATTEMPTS => {
                        tokio::time::sleep(EVENT_RETRY_DELAY).await;
                    }
                    Err(PostError {
                        failure: PostFailure::Transient,
                        ..
                    }) => {}
                }
            }
            tracing::error!(service = service.id(), "agent rejection event was dropped");
        });
    }
}

#[derive(Clone)]
pub struct AgentGuard {
    issuer: AgentIssuer,
    service: Service,
    rules: &'static [Rule],
    public_assets: Option<&'static str>,
}

impl AgentGuard {
    #[must_use]
    pub fn new(issuer: AgentIssuer, service: Service, rules: &'static [Rule]) -> Self {
        Self {
            issuer,
            service,
            rules,
            public_assets: None,
        }
    }

    #[must_use]
    pub fn with_public_assets(mut self, prefix: &'static str) -> Self {
        self.public_assets = Some(prefix);
        self
    }

    fn is_public_asset(&self, request: &Request) -> bool {
        let reads = matches!(*request.method(), Method::GET | Method::HEAD);
        reads
            && self
                .public_assets
                .and_then(|prefix| {
                    let directory = prefix.trim_end_matches('/');
                    request.uri().path().strip_prefix(directory)
                })
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    pub fn protect<S>(self, router: Router<S>) -> Router<S>
    where
        S: Clone + Send + Sync + 'static,
    {
        router.layer(axum::middleware::from_fn_with_state(self, enforce))
    }

    fn rule(&self, method: &str, route: &str) -> Option<Access> {
        self.rules
            .iter()
            .find(|(rule_method, rule_route, _)| *rule_method == method && *rule_route == route)
            .map(|(_, _, access)| *access)
    }

    fn refuse(
        &self,
        kind: Rejection,
        method: &Method,
        route: &str,
        reason: &str,
        html: bool,
    ) -> Response {
        tracing::warn!(
            service = self.service.id(),
            %method,
            route,
            reason,
            "agent request refused"
        );
        rejection(self.service, kind, html)
    }

    fn refuse_unavailable(
        &self,
        method: &Method,
        route: &str,
        cause: UnavailableCause,
        html: bool,
    ) -> Response {
        tracing::warn!(
            service = self.service.id(),
            %method,
            route,
            reason = "unavailable",
            cause = cause.as_str(),
            status = cause.status_code(),
            "agent request refused"
        );
        rejection(self.service, Rejection::Unavailable, html)
    }

    fn access(&self, method: &Method, route: &str) -> Access {
        if let Some(access) = self.rule(method.as_str(), route) {
            return access;
        }
        let follows_get = *method == Method::HEAD || *method == Method::OPTIONS;
        if follows_get && self.rule("GET", route) == Some(Access::Read) {
            return Access::Read;
        }
        Access::Blocked(Category::Other)
    }
}

async fn enforce(State(guard): State<AgentGuard>, mut request: Request, next: Next) -> Response {
    let matched = request
        .extensions()
        .get::<MatchedPath>()
        .map(|path| path.as_str().to_string());
    let asset = matched.is_none() && guard.is_public_asset(&request);
    if asset || matched.as_deref().is_some_and(is_issuer_route) {
        return next.run(request).await;
    }
    let html = wants_html(request.method(), request.headers());
    let route = matched.as_deref().unwrap_or(UNMATCHED_ROUTE);
    let cookies = scan_cookies(request.headers());
    if cookies.foreign_token || carries_token_outside_cookies(&request) {
        let reason = "agent token outside the agent cookie";
        return guard.refuse(Rejection::Invalid, request.method(), route, reason, html);
    }
    if cookies.agent.is_empty() {
        return next.run(request).await;
    }
    let Some((token, client_ip)) = local_proof(&request, &cookies.agent) else {
        let reason = "local proof failed";
        return guard.refuse(Rejection::Invalid, request.method(), route, reason, html);
    };
    let session = match guard
        .issuer
        .validate(&token, client_ip, guard.service)
        .await
    {
        Verdict::Active(session) => *session,
        Verdict::Inactive => {
            let reason = "session not active";
            return guard.refuse(Rejection::Invalid, request.method(), route, reason, html);
        }
        Verdict::Unavailable(cause) => {
            return guard.refuse_unavailable(request.method(), route, cause, html);
        }
    };
    let access = match matched {
        Some(_) => guard.access(request.method(), route),
        None => Access::Blocked(Category::Other),
    };
    if let Access::Blocked(category) = access {
        report_rejection(&guard, &session, request.method(), route, category);
        return rejection(guard.service, Rejection::Blocked(category), html);
    }
    strip_real_credentials(request.headers_mut());
    let mut response = CURRENT.scope(session, next.run(request)).await;
    response.headers_mut().remove(header::SET_COOKIE);
    no_store(response.headers_mut());
    response
}

struct Cookies {
    agent: Vec<Vec<u8>>,
    foreign_token: bool,
}

fn scan_cookies(headers: &HeaderMap) -> Cookies {
    let mut cookies = Cookies {
        agent: Vec::new(),
        foreign_token: false,
    };
    for header in headers.get_all(header::COOKIE) {
        for pair in header.as_bytes().split(|byte| *byte == b';') {
            let mut parts = pair.splitn(2, |byte| *byte == b'=');
            let name = parts.next().unwrap_or_default().trim_ascii();
            let value = parts.next().map(<[u8]>::trim_ascii);
            if name == AGENT_COOKIE.as_bytes() {
                cookies.agent.push(value.unwrap_or_default().to_vec());
            } else if contains_token(value.unwrap_or(name)) {
                cookies.foreign_token = true;
            }
        }
    }
    cookies
}

fn contains_token(value: &[u8]) -> bool {
    value
        .split(|byte| matches!(byte, b' ' | b'\t' | b',' | b';' | b'=' | b'"' | b'\''))
        .any(|part| part.starts_with(TOKEN_PREFIX.as_bytes()))
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
}

fn contains_issued_token(text: &str) -> bool {
    text.as_bytes()
        .split(|byte| !is_token_byte(*byte))
        .any(|piece| {
            piece
                .strip_prefix(TOKEN_PREFIX.as_bytes())
                .is_some_and(|secret| secret.len() >= ISSUED_TOKEN_SECRET_MIN_LEN)
        })
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                out.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn carries_token_outside_cookies(request: &Request) -> bool {
    let in_header = CREDENTIAL_HEADERS.iter().any(|name| {
        request
            .headers()
            .get_all(*name)
            .iter()
            .any(|value| contains_token(value.as_bytes()))
    });
    in_header
        || request
            .uri()
            .query()
            .is_some_and(query_contains_issued_token)
        || path_contains_issued_token(request.uri().path())
}

fn query_contains_issued_token(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(&format!("http://localhost/?{raw}")) else {
        return contains_issued_token(&percent_decode(raw));
    };
    url.query_pairs()
        .any(|(key, value)| contains_issued_token(&key) || contains_issued_token(&value))
}

fn path_contains_issued_token(path: &str) -> bool {
    path.split('/')
        .any(|segment| contains_issued_token(&percent_decode(segment)))
}

fn local_proof(request: &Request, agent_cookies: &[Vec<u8>]) -> Option<(String, IpAddr)> {
    let [cookie] = agent_cookies else {
        return None;
    };
    let token = std::str::from_utf8(cookie).ok()?;
    let secret = token.strip_prefix(TOKEN_PREFIX)?;
    let well_formed = !secret.is_empty()
        && token.len() <= MAX_TOKEN_LEN
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if !well_formed {
        return None;
    }
    let mut addresses = request.headers().get_all(CLIENT_IP_HEADER).iter();
    let address = addresses.next()?;
    if addresses.next().is_some() {
        return None;
    }
    let client_ip = address.to_str().ok()?.trim().parse::<IpAddr>().ok()?;
    let ConnectInfo(peer) = request.extensions().get::<ConnectInfo<SocketAddr>>()?;
    if !peer.ip().to_canonical().is_loopback() {
        return None;
    }
    Some((token.to_string(), client_ip))
}

fn strip_real_credentials(headers: &mut HeaderMap) {
    headers.remove(header::COOKIE);
    headers.remove(header::AUTHORIZATION);
    headers.remove("x-internal-token");
    headers.remove("x-admin-validated");
}

fn report_rejection(
    guard: &AgentGuard,
    session: &AgentSession,
    method: &Method,
    route: &str,
    category: Category,
) {
    tracing::warn!(
        service = guard.service.id(),
        session_id = %session.session_id,
        agent_label = %session.label,
        %method,
        route,
        category = category.id(),
        "agent action rejected"
    );
    let event = json!({
        "event_id": uuid::Uuid::new_v4().to_string(),
        "session_id": session.session_id,
        "service": guard.service.id(),
        "kind": "reject",
        "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "method": method.as_str(),
        "route": route,
        "target": null,
        "setting": null,
        "old_value": null,
        "new_value": null,
        "result": "blocked",
        "category": category.id(),
        "entry_id": null,
    });
    guard.issuer.send_event(guard.service, event);
}

fn wants_html(method: &Method, headers: &HeaderMap) -> bool {
    (*method == Method::GET || *method == Method::HEAD)
        && headers
            .get(header::ACCEPT)
            .and_then(|accept| accept.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"))
}

#[derive(Clone, Copy)]
enum Rejection {
    Invalid,
    Blocked(Category),
    Unavailable,
}

impl Rejection {
    fn parts(self) -> (StatusCode, &'static str, &'static str, &'static str, bool) {
        match self {
            Self::Invalid => (
                StatusCode::UNAUTHORIZED,
                "agent_session_invalid",
                MESSAGE_INVALID,
                GUIDANCE_INVALID,
                false,
            ),
            Self::Blocked(_) => (
                StatusCode::FORBIDDEN,
                "agent_action_blocked",
                MESSAGE_BLOCKED,
                GUIDANCE_BLOCKED,
                true,
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "agent_session_unavailable",
                MESSAGE_UNAVAILABLE,
                GUIDANCE_UNAVAILABLE,
                true,
            ),
        }
    }
}

fn render_refusal_page(
    service: Service,
    message: &str,
    guidance: &str,
    show_start_link: bool,
) -> String {
    let style = service.page_style();
    let start_link = if show_start_link {
        format!(
            "<a class=\"btn secondary\" href=\"{}\">{}</a>",
            style.start_url, style.start_label
        )
    } else {
        String::new()
    };
    format!(
        "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\">\
         <title>Agenten-Sitzung</title>\
         <style>\
         *{{box-sizing:border-box}}\
         html{{min-height:100%;background-color:{bg_color}}}\
         body{{margin:0;min-height:100vh;background-color:{bg_color};background-image:{bg_image};background-repeat:no-repeat;color:{text_color};font-family:{font_family};line-height:1.55;-webkit-font-smoothing:antialiased;display:flex;align-items:center;justify-content:center;padding:24px 16px}}\
         main{{width:100%;max-width:520px;background:{card_bg};border:1px solid {card_border};border-radius:16px;padding:28px 24px;box-shadow:0 16px 36px rgba(0,0,0,.4)}}\
         h1{{margin:0 0 12px;font-size:24px;line-height:1.25;letter-spacing:-.02em}}\
         p{{margin:0 0 14px;font-size:15px}}\
         .hint{{color:{muted_color};margin-bottom:22px}}\
         .actions{{display:flex;flex-wrap:wrap;gap:12px}}\
         .btn{{display:inline-flex;align-items:center;justify-content:center;min-height:44px;padding:10px 18px;border-radius:10px;font-size:14px;font-weight:600;text-decoration:none}}\
         .btn.primary{{background:{primary_bg};color:{primary_text}}}\
         .btn.secondary{{border:1px solid {secondary_border};color:{secondary_text};background:transparent}}\
         .btn:focus-visible{{outline:2px solid {secondary_text};outline-offset:2px}}\
         @media(max-width:480px){{main{{padding:22px 18px}}.actions{{flex-direction:column}}.btn{{width:100%}}}}\
         </style></head><body><main>\
         <h1>Agenten-Sitzung</h1>\
         <p>{message}</p>\
         <p class=\"hint\">{guidance}</p>\
         <div class=\"actions\">\
         <a class=\"btn primary\" href=\"{AGENT_EXIT_URL}\">Agenten-Sitzung beenden</a>\
         {start_link}\
         </div></main></body></html>",
        bg_color = style.bg_color,
        bg_image = style.bg_image,
        text_color = style.text_color,
        font_family = style.font_family,
        card_bg = style.card_bg,
        card_border = style.card_border,
        muted_color = style.muted_color,
        primary_bg = style.primary_bg,
        primary_text = style.primary_text,
        secondary_border = style.secondary_border,
        secondary_text = style.secondary_text,
    )
}

fn rejection(service: Service, kind: Rejection, html: bool) -> Response {
    let (status, error, message, guidance, show_start_link) = kind.parts();
    let mut response = if html {
        let page = render_refusal_page(service, message, guidance, show_start_link);
        (status, axum::response::Html(page)).into_response()
    } else {
        let mut body = json!({
            "error": error,
            "message": message,
            "detail": message,
        });
        if let Rejection::Blocked(category) = kind {
            body["category"] = json!(category.id());
        }
        (status, Json(body)).into_response()
    };
    no_store(response.headers_mut());
    response
}

fn no_store(headers: &mut HeaderMap) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, SocketAddr};
    use std::time::Duration;

    use axum::extract::{ConnectInfo, Request};
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{any, get};
    use axum::{Json, Router};
    use serde_json::{json, Value};

    use super::{
        current, Access, AgentGuard, AgentIssuer, Category, PostFailure, Rule, Service,
        UnavailableCause, Verdict, AGENT_EXIT_URL, CREDENTIAL_HEADERS,
    };
    use crate::agent_testing::{
        agent_request, plain_request, send, with_header, StubIssuer, STUB_CLIENT_IP, VALID_TOKEN,
    };

    const RULES: &[Rule] = &[
        ("GET", "/read", Access::Read),
        ("GET", "/items/{name}", Access::Read),
        ("POST", "/read", Access::Blocked(Category::Delete)),
        ("GET", "/secret", Access::Blocked(Category::Credentials)),
    ];

    async fn echo(headers: HeaderMap) -> impl IntoResponse {
        let text = |name: &str| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        };
        (
            [(header::SET_COOKIE, "stale=1")],
            Json(json!({
                "cookie": text("cookie"),
                "authorization": text("authorization"),
                "internal": text("x-internal-token"),
                "validated": text("x-admin-validated"),
                "agent": current().map(|agent| agent.discord_user_id()),
            })),
        )
    }

    fn app_for(service: Service, issuer: AgentIssuer) -> Router {
        let router = Router::new()
            .route("/read", get(echo).post(echo))
            .route("/items/{name}", get(echo))
            .route("/secret", get(echo))
            .route("/unclassified", any(echo))
            .route("/agent-login", get(echo).post(echo));
        AgentGuard::new(issuer, service, RULES).protect(router)
    }

    fn app(issuer: AgentIssuer) -> Router {
        app_for(Service::DiscordAdmin, issuer)
    }

    fn with_real_credentials(request: Request) -> Request {
        let request = with_header(request, "cookie", "master_dash_session=real-session");
        let request = with_header(request, "authorization", "Bearer real");
        let request = with_header(request, "x-internal-token", "real");
        with_header(request, "x-admin-validated", "1")
    }

    #[tokio::test]
    async fn agent_read_drops_every_real_credential() {
        let stub = StubIssuer::start().await;
        let request = with_real_credentials(agent_request("GET", "/read", VALID_TOKEN));
        let (status, headers, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(!headers.contains_key(header::SET_COOKIE));
        let body: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(
            body,
            json!({
                "cookie": null,
                "authorization": null,
                "internal": null,
                "validated": null,
                "agent": 4242,
            })
        );
        assert_eq!(
            stub.validations(),
            vec![json!({
                "token": VALID_TOKEN,
                "client_ip": STUB_CLIENT_IP,
                "service": "discord-admin",
            })]
        );
    }

    #[tokio::test]
    async fn agent_stays_restricted_next_to_a_real_session_and_reports_it() {
        let stub = StubIssuer::start().await;
        let request = with_real_credentials(agent_request("POST", "/read", VALID_TOKEN));
        let (status, _, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let body: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(
            body,
            json!({
                "error": "agent_action_blocked",
                "message": "Diese Aktion ist in Agenten-Sitzungen gesperrt.",
                "detail": "Diese Aktion ist in Agenten-Sitzungen gesperrt.",
                "category": "delete",
            })
        );
        let events = stub.wait_for_events(1).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["kind"], "reject");
        assert_eq!(events[0]["route"], "/read");
        assert_eq!(events[0]["method"], "POST");
        assert_eq!(events[0]["result"], "blocked");
        assert_eq!(events[0]["service"], "discord-admin");
        assert!(!events[0].to_string().contains(VALID_TOKEN));
    }

    #[tokio::test]
    async fn anything_outside_the_read_entries_is_blocked() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer());
        for (method, path) in [
            ("PUT", "/read"),
            ("DELETE", "/read"),
            ("GET", "/secret"),
            ("HEAD", "/secret"),
            ("OPTIONS", "/secret"),
            ("GET", "/unclassified"),
            ("PROPFIND", "/unclassified"),
            ("GET", "/nowhere"),
        ] {
            let request = agent_request(method, path, VALID_TOKEN);
            let (status, _, _) = send(&router, request).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
        for method in ["HEAD", "OPTIONS"] {
            let (status, _, _) = send(&router, agent_request(method, "/read", VALID_TOKEN)).await;
            assert_ne!(status, StatusCode::FORBIDDEN, "{method}");
        }
    }

    #[tokio::test]
    async fn broken_local_proof_is_refused_without_asking_the_issuer() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer());
        let cookie = |value: &str| {
            let request = with_header(plain_request("GET", "/read"), "cookie", value);
            with_header(request, "x-ddc-client-ip", STUB_CLIENT_IP)
        };
        let with_ip = |ip: &str| {
            let request = with_header(
                plain_request("GET", "/read"),
                "cookie",
                "agent_dash_session=agt_valid",
            );
            with_header(request, "x-ddc-client-ip", ip)
        };
        let mut remote_peer = agent_request("GET", "/read", VALID_TOKEN);
        remote_peer
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([198, 51, 100, 7], 1))));
        let mut unknown_peer = agent_request("GET", "/read", VALID_TOKEN);
        unknown_peer
            .extensions_mut()
            .remove::<ConnectInfo<SocketAddr>>();
        let requests = [
            cookie("agent_dash_session="),
            cookie("agent_dash_session"),
            cookie("agent_dash_session=plain"),
            cookie("agent_dash_session=agt_"),
            cookie("agent_dash_session=agt_valid; agent_dash_session=agt_valid"),
            with_header(
                cookie("agent_dash_session=agt_valid"),
                "cookie",
                "agent_dash_session=agt_valid",
            ),
            with_header(
                plain_request("GET", "/read"),
                "cookie",
                "agent_dash_session=agt_valid",
            ),
            with_ip("not-an-ip"),
            with_ip("192.0.2.10, 192.0.2.11"),
            with_header(with_ip(STUB_CLIENT_IP), "x-ddc-client-ip", STUB_CLIENT_IP),
            remote_peer,
            unknown_peer,
        ];
        for (index, request) in requests.into_iter().enumerate() {
            let (status, _, body) = send(&router, request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "case {index}");
            assert!(body.contains("agent_session_invalid"), "case {index}");
        }
        assert!(stub.validations().is_empty());
    }

    #[tokio::test]
    async fn agent_token_anywhere_else_is_refused() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer());
        let issued_shape = "agt_AbCdEf0123456789-_AbCdEf0123456789-_AbCdEf0";
        let encoded_issued = "%61gt%5FAbCdEf0123456789-_AbCdEf0123456789-_AbCdEf0";
        assert_eq!(issued_shape.len(), super::TOKEN_PREFIX.len() + 43);
        let mut requests = vec![
            with_header(
                plain_request("GET", "/read"),
                "cookie",
                "master_dash_session=agt_valid",
            ),
            with_header(
                plain_request("GET", "/read"),
                "cookie",
                "master_dash_session=\"agt_valid\"",
            ),
            with_header(
                plain_request("GET", "/read"),
                "cookie",
                "master_dash_session=agt_",
            ),
            plain_request("GET", &format!("/read?session={issued_shape}")),
            plain_request("GET", &format!("/read?session={encoded_issued}")),
            plain_request("GET", &format!("/read?search=hello+{issued_shape}")),
            plain_request("GET", &format!("/items/{issued_shape}")),
            plain_request("GET", &format!("/items/{encoded_issued}")),
            plain_request("GET", &format!("/{issued_shape}")),
            with_header(
                agent_request("GET", "/read", VALID_TOKEN),
                "cookie",
                "other=agt_valid",
            ),
            agent_request("GET", &format!("/read?search={issued_shape}"), VALID_TOKEN),
        ];
        for header_name in CREDENTIAL_HEADERS {
            let value = if *header_name == "authorization" || *header_name == "proxy-authorization"
            {
                "Bearer agt_valid"
            } else {
                "agt_valid"
            };
            requests.push(with_header(
                plain_request("GET", "/read"),
                header_name,
                value,
            ));
        }
        for (index, request) in requests.into_iter().enumerate() {
            let (status, _, body) = send(&router, request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "case {index}");
            let body: Value = serde_json::from_str(&body).expect("json");
            assert_eq!(body["error"], "agent_session_invalid", "case {index}");
            assert_eq!(body["detail"], body["message"], "case {index}");
        }
        assert!(stub.validations().is_empty());
    }

    #[tokio::test]
    async fn free_text_in_query_path_and_non_credential_headers_passes() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer());
        for (header_name, value) in [
            ("x-actor-display-name", "agt_smith"),
            ("user-agent", "agt_smith/1.0"),
            ("x-custom-note", "agt_smith"),
        ] {
            let request = with_header(plain_request("GET", "/read"), header_name, value);
            let (status, _, _) = send(&router, request).await;
            assert_eq!(status, StatusCode::OK, "{header_name}: {value}");
        }
        let short_42 = format!("agt_{}", "a".repeat(42));
        for uri in [
            "/read?search=agt_".to_string(),
            "/read?search=agt_smith".to_string(),
            "/read?search=%61gt%5Fsmith".to_string(),
            format!("/read?search={short_42}"),
            "/items/agt_".to_string(),
            "/items/agt_smith".to_string(),
            "/items/%61gt%5Fsmith".to_string(),
            format!("/items/{short_42}"),
        ] {
            let (status, _, _) = send(&router, plain_request("GET", &uri)).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
        }
        assert!(stub.validations().is_empty());
    }

    #[tokio::test]
    async fn inactive_session_is_refused() {
        let stub = StubIssuer::start().await;
        let request = agent_request("GET", "/read", "agt_expired");
        let (status, _, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let body: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(
            body,
            json!({
                "error": "agent_session_invalid",
                "message": "Die Agenten-Sitzung ist abgelaufen oder ungültig.",
                "detail": "Die Agenten-Sitzung ist abgelaufen oder ungültig.",
            })
        );
    }

    #[tokio::test]
    async fn unreachable_or_confused_issuer_never_lets_a_request_through() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer_with_timeout(Duration::from_millis(200)));
        for token in [
            "agt_down",
            "agt_garbage",
            "agt_incomplete",
            "agt_redirect",
            "agt_slow",
        ] {
            let request = with_real_credentials(agent_request("GET", "/read", token));
            let (status, _, body) = send(&router, request).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{token}");
            let body: Value = serde_json::from_str(&body).expect("json");
            assert_eq!(
                body,
                json!({
                    "error": "agent_session_unavailable",
                    "message": "Die Agenten-Sitzung kann gerade nicht geprüft werden.",
                    "detail": "Die Agenten-Sitzung kann gerade nicht geprüft werden.",
                }),
                "{token}"
            );
        }
        let timeout = Duration::from_millis(200);
        for issuer in [
            AgentIssuer::unconfigured(),
            AgentIssuer::new("", Some("secret"), timeout),
            AgentIssuer::new("http://127.0.0.1:1", Some("secret"), timeout),
            AgentIssuer::new(stub.base(), None, timeout),
            AgentIssuer::new(stub.base(), Some("wrong"), timeout),
            AgentIssuer::new(stub.base(), Some("secret"), Duration::ZERO),
        ] {
            let request = agent_request("GET", "/read", VALID_TOKEN);
            let (status, _, _) = send(&app(issuer), request).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        }
    }

    #[tokio::test]
    async fn unavailable_causes_are_distinguished() {
        let stub = StubIssuer::start().await;
        let ip: IpAddr = STUB_CLIENT_IP.parse().expect("ip");
        let fast = stub.issuer_with_timeout(Duration::from_millis(150));
        let cases = [
            (
                AgentIssuer::new(stub.base(), None, Duration::from_secs(1)),
                VALID_TOKEN,
                UnavailableCause::MissingToken,
            ),
            (
                AgentIssuer::new("", Some("secret"), Duration::from_secs(1)),
                VALID_TOKEN,
                UnavailableCause::MissingBase,
            ),
            (
                AgentIssuer::new(stub.base(), Some("secret"), Duration::ZERO),
                VALID_TOKEN,
                UnavailableCause::InvalidTimeout,
            ),
            (
                AgentIssuer::new("http://127.0.0.1:1", Some("secret"), Duration::from_secs(1)),
                VALID_TOKEN,
                UnavailableCause::Network,
            ),
            (fast.clone(), "agt_slow", UnavailableCause::Timeout),
            (fast.clone(), "agt_down", UnavailableCause::Status(500)),
            (fast.clone(), "agt_redirect", UnavailableCause::Status(302)),
            (
                fast.clone(),
                "agt_garbage",
                UnavailableCause::UnreadableBody,
            ),
            (fast, "agt_incomplete", UnavailableCause::UnreadableBody),
        ];
        for (issuer, token, expected) in cases {
            match issuer.validate(token, ip, Service::DiscordAdmin).await {
                Verdict::Unavailable(cause) => assert_eq!(cause, expected, "{token}"),
                _ => panic!("expected unavailable cause {expected:?} for {token}"),
            }
        }
    }

    #[tokio::test]
    async fn page_navigation_gets_a_complete_service_refusal_page() {
        let stub = StubIssuer::start().await;
        for (service, expected_start_href, expected_start_label) in [
            (Service::DiscordAdmin, "/admin", "Zur Discord-Verwaltung"),
            (Service::Tierlist, "/builds/", "Zur Tierlist"),
            (
                Service::ActivityStats,
                "/aktivitaet/",
                "Zur Aktivitätsstatistik",
            ),
        ] {
            let router = app_for(
                service,
                stub.issuer_with_timeout(Duration::from_millis(200)),
            );
            let cases = [
                (
                    "GET",
                    "/read",
                    "agt_expired",
                    StatusCode::UNAUTHORIZED,
                    "Die Agenten-Sitzung ist abgelaufen oder ungültig.",
                    false,
                ),
                (
                    "GET",
                    "/secret",
                    VALID_TOKEN,
                    StatusCode::FORBIDDEN,
                    "Diese Aktion ist in Agenten-Sitzungen gesperrt.",
                    true,
                ),
                (
                    "GET",
                    "/read",
                    "agt_down",
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Die Agenten-Sitzung kann gerade nicht geprüft werden.",
                    true,
                ),
            ];
            for (method, path, token, expected_status, expected_message, expect_start_link) in cases
            {
                let request = with_header(
                    agent_request(method, path, token),
                    "accept",
                    "text/html,application/xhtml+xml",
                );
                let (status, headers, body) = send(&router, request).await;
                assert_eq!(status, expected_status, "{service:?} {path}");
                assert_eq!(headers[header::CACHE_CONTROL], "no-store");
                assert!(headers[header::CONTENT_TYPE]
                    .to_str()
                    .expect("content type")
                    .starts_with("text/html"));
                assert!(body.contains("name=\"viewport\""), "{service:?} {status}");
                assert!(
                    body.contains("<meta name=\"robots\" content=\"noindex\">"),
                    "{service:?} {status}"
                );
                assert!(
                    body.contains("<h1>Agenten-Sitzung</h1>"),
                    "{service:?} {status}"
                );
                assert!(body.contains(expected_message), "{service:?} {status}");
                assert!(
                    body.contains(&format!(
                        "href=\"{AGENT_EXIT_URL}\">Agenten-Sitzung beenden</a>"
                    )),
                    "{service:?} {status}"
                );
                let start_fragment =
                    format!("href=\"{expected_start_href}\">{expected_start_label}</a>");
                assert_eq!(
                    body.contains(&start_fragment),
                    expect_start_link,
                    "{service:?} {status} start link"
                );
            }
        }
    }

    #[tokio::test]
    async fn requests_without_the_agent_cookie_stay_as_they_were() {
        let stub = StubIssuer::start().await;
        let request = with_real_credentials(plain_request("POST", "/read"));
        let (status, headers, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::SET_COOKIE], "stale=1");
        assert!(!headers.contains_key(header::CACHE_CONTROL));
        let body: Value = serde_json::from_str(&body).expect("json");
        assert_eq!(body["cookie"], "master_dash_session=real-session");
        assert_eq!(body["authorization"], "Bearer real");
        assert_eq!(body["agent"], Value::Null);
        assert!(stub.validations().is_empty());
    }

    #[test]
    fn only_permanent_client_errors_stop_event_delivery() {
        for (status, failure) in [
            (400, PostFailure::Permanent),
            (401, PostFailure::Permanent),
            (422, PostFailure::Permanent),
            (408, PostFailure::Transient),
            (429, PostFailure::Transient),
            (500, PostFailure::Transient),
            (503, PostFailure::Transient),
            (302, PostFailure::Transient),
        ] {
            let status = StatusCode::from_u16(status).expect("status");
            assert_eq!(PostFailure::from_status(status), failure, "{status}");
        }
    }

    #[tokio::test]
    async fn issuer_routes_keep_their_own_checks() {
        let stub = StubIssuer::start().await;
        let request = agent_request("POST", "/agent-login", VALID_TOKEN);
        let (status, _, _) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::OK);
        assert!(stub.validations().is_empty());
    }
}
