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

const MAX_TOKEN_LEN: usize = 256;
const VALIDATE_TIMEOUT: Duration = Duration::from_secs(3);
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

impl Service {
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::DiscordAdmin => "discord-admin",
            Self::Tierlist => "tierlist",
            Self::ActivityStats => "activity-stats",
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

enum Verdict {
    Active(Box<AgentSession>),
    Inactive,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostFailure {
    Permanent,
    Transient,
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
    target: Option<Arc<IssuerTarget>>,
}

struct IssuerTarget {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl AgentIssuer {
    #[must_use]
    pub fn new(base: &str, token: Option<&str>) -> Self {
        let token = token.map(str::trim).filter(|token| !token.is_empty());
        let base = base.trim().trim_end_matches('/');
        let http = reqwest::Client::builder()
            .timeout(VALIDATE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build();
        let target = match (token, http) {
            (Some(token), Ok(http)) if !base.is_empty() => Some(Arc::new(IssuerTarget {
                http,
                base: base.to_string(),
                token: token.to_string(),
            })),
            _ => None,
        };
        Self { target }
    }

    #[must_use]
    pub fn unconfigured() -> Self {
        Self { target: None }
    }

    async fn post(&self, path: &str, payload: &Value) -> Result<Value, PostFailure> {
        let target = self.target.as_deref().ok_or(PostFailure::Transient)?;
        let response = target
            .http
            .post(format!("{}{path}", target.base))
            .header("X-Internal-Token", &target.token)
            .json(payload)
            .send()
            .await
            .map_err(|error| {
                tracing::warn!(path, %error, "agent issuer unreachable");
                PostFailure::Transient
            })?;
        let status = response.status();
        if status != reqwest::StatusCode::OK {
            tracing::warn!(path, %status, "agent issuer refused");
            return Err(PostFailure::from_status(status));
        }
        response.json().await.map_err(|error| {
            tracing::warn!(path, %error, "agent issuer answer unreadable");
            PostFailure::Transient
        })
    }

    async fn validate(&self, token: &str, client_ip: IpAddr, service: Service) -> Verdict {
        let payload = json!({
            "token": token,
            "client_ip": client_ip.to_string(),
            "service": service.id(),
        });
        let Ok(answer) = self.post(VALIDATE_PATH, &payload).await else {
            return Verdict::Unavailable;
        };
        match answer.get("active").and_then(Value::as_bool) {
            Some(false) => Verdict::Inactive,
            Some(true) => serde_json::from_value::<AgentSession>(answer)
                .ok()
                .filter(AgentSession::is_complete)
                .map_or(Verdict::Unavailable, |session| {
                    Verdict::Active(Box::new(session))
                }),
            None => Verdict::Unavailable,
        }
    }

    fn send_event(&self, service: Service, event: Value) {
        let issuer = self.clone();
        tokio::spawn(async move {
            let payload = json!({ "service": service.id(), "events": [event] });
            for attempt in 1..=EVENT_ATTEMPTS {
                match issuer.post(EVENTS_PATH, &payload).await {
                    Ok(_) => return,
                    Err(PostFailure::Permanent) => break,
                    Err(PostFailure::Transient) if attempt < EVENT_ATTEMPTS => {
                        tokio::time::sleep(EVENT_RETRY_DELAY).await;
                    }
                    Err(PostFailure::Transient) => {}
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
        rejection(kind, html)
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
        Verdict::Unavailable => {
            let reason = "session cannot be checked";
            return guard.refuse(
                Rejection::Unavailable,
                request.method(),
                route,
                reason,
                html,
            );
        }
    };
    let access = match matched {
        Some(_) => guard.access(request.method(), route),
        None => Access::Blocked(Category::Other),
    };
    if let Access::Blocked(category) = access {
        report_rejection(&guard, &session, request.method(), route, category);
        return rejection(Rejection::Blocked(category), html);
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

fn carries_token_outside_cookies(request: &Request) -> bool {
    let in_header = request
        .headers()
        .iter()
        .filter(|(name, _)| **name != header::COOKIE)
        .any(|(_, value)| contains_token(value.as_bytes()));
    in_header
        || request.uri().query().is_some_and(decoded_contains_token)
        || request.uri().path().split('/').any(decoded_contains_token)
}

fn decoded_contains_token(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(&format!("http://localhost/?{raw}")) else {
        return raw.contains(TOKEN_PREFIX);
    };
    let found = url
        .query_pairs()
        .any(|(key, value)| contains_token(key.as_bytes()) || contains_token(value.as_bytes()));
    found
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
    fn parts(self) -> (StatusCode, &'static str, &'static str) {
        match self {
            Self::Invalid => (
                StatusCode::UNAUTHORIZED,
                "agent_session_invalid",
                MESSAGE_INVALID,
            ),
            Self::Blocked(_) => (
                StatusCode::FORBIDDEN,
                "agent_action_blocked",
                MESSAGE_BLOCKED,
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "agent_session_unavailable",
                MESSAGE_UNAVAILABLE,
            ),
        }
    }
}

fn rejection(kind: Rejection, html: bool) -> Response {
    let (status, error, message) = kind.parts();
    let mut response = if html {
        let page = format!(
            "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
             <title>Agenten-Sitzung</title></head><body><main><p>{message}</p></main></body></html>"
        );
        (status, axum::response::Html(page)).into_response()
    } else {
        let mut body = json!({ "error": error, "message": message });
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
    use std::net::SocketAddr;

    use axum::extract::{ConnectInfo, Request};
    use axum::http::{header, HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{any, get};
    use axum::{Json, Router};
    use serde_json::{json, Value};

    use super::{current, Access, AgentGuard, AgentIssuer, Category, PostFailure, Rule, Service};
    use crate::agent_testing::{
        agent_request, plain_request, send, with_header, StubIssuer, STUB_CLIENT_IP, VALID_TOKEN,
    };

    const RULES: &[Rule] = &[
        ("GET", "/read", Access::Read),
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

    fn app(issuer: AgentIssuer) -> Router {
        let router = Router::new()
            .route("/read", get(echo).post(echo))
            .route("/secret", get(echo))
            .route("/unclassified", any(echo))
            .route("/agent-login", get(echo).post(echo));
        AgentGuard::new(issuer, Service::DiscordAdmin, RULES).protect(router)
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
        let requests = [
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
                "authorization",
                "Bearer agt_valid",
            ),
            with_header(
                plain_request("GET", "/read"),
                "x-internal-token",
                "agt_valid",
            ),
            plain_request("GET", "/read?session=agt_valid"),
            plain_request("GET", "/read?session=%61gt%5Fvalid"),
            plain_request("GET", "/agt_valid"),
            with_header(
                agent_request("GET", "/read", VALID_TOKEN),
                "cookie",
                "other=agt_valid",
            ),
        ];
        for (index, request) in requests.into_iter().enumerate() {
            let (status, _, _) = send(&router, request).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "case {index}");
        }
        assert!(stub.validations().is_empty());
    }

    #[tokio::test]
    async fn inactive_session_is_refused() {
        let stub = StubIssuer::start().await;
        let request = agent_request("GET", "/read", "agt_expired");
        let (status, _, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(body.contains("agent_session_invalid"));
    }

    #[tokio::test]
    async fn unreachable_or_confused_issuer_never_lets_a_request_through() {
        let stub = StubIssuer::start().await;
        let router = app(stub.issuer());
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
            assert!(body.contains("agent_session_unavailable"), "{token}");
        }
        for issuer in [
            AgentIssuer::unconfigured(),
            AgentIssuer::new("http://127.0.0.1:1", Some("secret")),
            AgentIssuer::new(stub.base(), None),
            AgentIssuer::new(stub.base(), Some("wrong")),
        ] {
            let request = agent_request("GET", "/read", VALID_TOKEN);
            let (status, _, _) = send(&app(issuer), request).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        }
    }

    #[tokio::test]
    async fn page_navigation_gets_a_german_page() {
        let stub = StubIssuer::start().await;
        let request = with_header(
            agent_request("GET", "/secret", VALID_TOKEN),
            "accept",
            "text/html,application/xhtml+xml",
        );
        let (status, headers, body) = send(&app(stub.issuer()), request).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(headers[header::CONTENT_TYPE]
            .to_str()
            .expect("content type")
            .starts_with("text/html"));
        assert!(body.contains("Diese Aktion ist in Agenten-Sitzungen gesperrt."));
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
