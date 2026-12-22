use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::agent_access::{
    is_issuer_route, Access, AgentIssuer, Rule, AGENT_COOKIE, CLIENT_IP_HEADER,
};

pub const VALID_TOKEN: &str = "agt_valid";
pub const STUB_DISCORD_USER_ID: u64 = 4242;
pub const STUB_CLIENT_IP: &str = "192.0.2.10";

pub const STUB_SECRET: &str = "stub-internal";
const STUB_PATIENCE: Duration = Duration::from_secs(3);
const PEER: ([u8; 4], u16) = ([127, 0, 0, 1], 45000);

#[derive(Clone, Default)]
struct Recorded {
    validations: Arc<Mutex<Vec<Value>>>,
    events: Arc<Mutex<Vec<Value>>>,
}

fn snapshot(values: &Mutex<Vec<Value>>) -> Vec<Value> {
    values
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn record(values: &Mutex<Vec<Value>>, value: Value) {
    values
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(value);
}

pub struct StubIssuer {
    base: String,
    recorded: Recorded,
}

impl StubIssuer {
    pub async fn start() -> Self {
        let recorded = Recorded::default();
        let router = Router::new()
            .route("/internal/agent/v1/validate", post(validate))
            .route("/internal/agent/v1/events", post(events))
            .with_state(recorded.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stub issuer");
        let base = format!("http://{}", listener.local_addr().expect("stub address"));
        tokio::spawn(async move { axum::serve(listener, router).await });
        Self { base, recorded }
    }

    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    #[must_use]
    pub fn issuer(&self) -> AgentIssuer {
        self.issuer_with_timeout(STUB_PATIENCE)
    }

    #[must_use]
    pub fn issuer_with_timeout(&self, timeout: Duration) -> AgentIssuer {
        AgentIssuer::new(&self.base, Some(STUB_SECRET), timeout)
    }

    #[must_use]
    pub fn validations(&self) -> Vec<Value> {
        snapshot(&self.recorded.validations)
    }

    pub async fn wait_for_events(&self, count: usize) -> Vec<Value> {
        for _ in 0..100 {
            if snapshot(&self.recorded.events).len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        snapshot(&self.recorded.events)
    }
}

fn has_secret(headers: &HeaderMap) -> bool {
    headers
        .get("x-internal-token")
        .is_some_and(|value| value == STUB_SECRET)
}

async fn validate(
    State(recorded): State<Recorded>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !has_secret(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    record(&recorded.validations, body.clone());
    match body.get("token").and_then(Value::as_str) {
        Some(VALID_TOKEN) => Json(json!({
            "active": true,
            "session_id": "00000000-0000-4000-8000-000000000001",
            "label": "stub",
            "issued_at": "2030-01-01T00:00:00Z",
            "expires_at": "2030-01-01T00:45:00Z",
            "identity": {
                "twitch_user_id": "1000",
                "twitch_login": "owner_example",
                "discord_user_id": STUB_DISCORD_USER_ID.to_string(),
                "display_name": "Agent Example",
            },
        }))
        .into_response(),
        Some("agt_down") => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        Some("agt_garbage") => "not json".into_response(),
        Some("agt_incomplete") => Json(json!({ "active": true })).into_response(),
        Some("agt_redirect") => (
            StatusCode::FOUND,
            [(header::LOCATION, "/internal/agent/v1/validate")],
        )
            .into_response(),
        Some("agt_slow") => {
            tokio::time::sleep(Duration::from_secs(10)).await;
            StatusCode::OK.into_response()
        }
        _ => Json(json!({ "active": false, "reason": "unknown" })).into_response(),
    }
}

async fn events(
    State(recorded): State<Recorded>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if !has_secret(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let events = body
        .get("events")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let accepted = events.len();
    for event in events {
        record(&recorded.events, event);
    }
    Json(json!({ "accepted": accepted })).into_response()
}

#[must_use]
pub fn plain_request(method: &str, path: &str) -> Request {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .expect("request");
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(PEER)));
    request
}

#[must_use]
pub fn agent_request(method: &str, path: &str, token: &str) -> Request {
    let request = plain_request(method, path);
    let request = with_header(request, "cookie", &format!("{AGENT_COOKIE}={token}"));
    with_header(request, CLIENT_IP_HEADER, STUB_CLIENT_IP)
}

#[must_use]
pub fn with_header(mut request: Request, name: &'static str, value: &str) -> Request {
    request
        .headers_mut()
        .append(name, HeaderValue::from_str(value).expect("header value"));
    request
}

pub async fn send(router: &Router, request: Request) -> (StatusCode, HeaderMap, String) {
    let response = router.clone().oneshot(request).await.expect("response");
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), 1 << 22)
        .await
        .expect("body");
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[must_use]
pub fn registered_routes<S>(router: &Router<S>) -> Vec<(String, String)> {
    let debug = format!("{router:?}");
    let (table, _) = debug
        .split_once("}, fallback_router: ")
        .expect("router debug layout");
    let (endpoints, paths) = table
        .split_once("node: Node { paths: {")
        .expect("router debug paths");
    let paths = route_paths(paths);
    let mut routes = Vec::new();
    for chunk in endpoints.split("RouteId(").skip(1) {
        let (id, endpoint) = chunk.split_once("): ").expect("route id");
        let path = paths.get(id).expect("path of route");
        let methods = endpoint_methods(endpoint);
        assert!(!methods.is_empty(), "no method found for {path}");
        routes.extend(methods.into_iter().map(|method| (method, path.clone())));
    }
    assert_eq!(
        endpoints.matches("RouteId(").count(),
        paths.len(),
        "every path has an endpoint"
    );
    routes.sort_by(|left, right| (&left.1, &left.0).cmp(&(&right.1, &right.0)));
    routes
}

fn route_paths(paths: &str) -> BTreeMap<String, String> {
    paths
        .split("RouteId(")
        .skip(1)
        .map(|chunk| {
            let (id, rest) = chunk.split_once("): \"").expect("path entry");
            let (path, _) = rest.split_once('"').expect("path end");
            let path = path.replace("__private__axum_nest_tail_param", "tail");
            (id.to_string(), path)
        })
        .collect()
}

fn endpoint_methods(endpoint: &str) -> Vec<String> {
    if !endpoint.starts_with("MethodRouter(") {
        return vec!["*".to_string()];
    }
    [
        "get", "head", "delete", "options", "patch", "post", "put", "trace", "connect",
    ]
    .iter()
    .filter(|method| {
        let marker = format!(" {method}: ");
        let (_, value) = endpoint.split_once(&marker).expect("method field");
        !value.starts_with("None")
    })
    .map(|method| method.to_ascii_uppercase())
    .collect()
}

fn lookup(rules: &[Rule], method: &str, route: &str) -> Option<Access> {
    let method = if method == "*" { "GET" } else { method };
    rules
        .iter()
        .find(|(rule_method, rule_route, _)| *rule_method == method && *rule_route == route)
        .map(|(_, _, access)| *access)
}

pub fn assert_every_route_classified<S>(router: &Router<S>, rules: &[Rule]) {
    let routes = registered_routes(router);
    assert!(!routes.is_empty(), "router has routes");
    let missing: Vec<_> = routes
        .iter()
        .filter(|(_, route)| !is_issuer_route(route))
        .filter(|(method, route)| lookup(rules, method, route).is_none())
        .collect();
    assert!(missing.is_empty(), "unclassified routes: {missing:?}");
    let writable: Vec<_> = routes
        .iter()
        .filter(|(_, route)| !is_issuer_route(route))
        .filter(|(method, _)| !matches!(method.as_str(), "*" | "GET" | "HEAD" | "OPTIONS"))
        .filter(|(method, route)| lookup(rules, method, route) == Some(Access::Read))
        .collect();
    assert!(writable.is_empty(), "mutating routes open: {writable:?}");
}

fn concrete_path(route: &str) -> String {
    route
        .split('/')
        .map(|segment| match segment {
            segment if segment.starts_with("{*") => "a",
            segment if segment.starts_with('{') => "1",
            segment => segment,
        })
        .collect::<Vec<_>>()
        .join("/")
}

pub async fn assert_blocked_routes_reject(router: &Router, rules: &[Rule]) -> usize {
    let mut rejected = 0;
    for (method, route) in registered_routes(router) {
        let Some(Access::Blocked(category)) = lookup(rules, &method, &route) else {
            continue;
        };
        let request = agent_request(&method, &concrete_path(&route), VALID_TOKEN);
        let (status, headers, body) = send(router, request).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {route}");
        assert_eq!(
            headers[header::CACHE_CONTROL],
            "no-store",
            "{method} {route}"
        );
        let body: Value = serde_json::from_str(&body).expect("json error");
        assert_eq!(body["error"], "agent_action_blocked", "{method} {route}");
        assert_eq!(
            body["message"], "Diese Aktion ist in Agenten-Sitzungen gesperrt.",
            "{method} {route}"
        );
        assert_eq!(body["detail"], body["message"], "{method} {route}");
        assert_eq!(body["category"], category.id(), "{method} {route}");
        rejected += 1;
    }
    rejected
}
