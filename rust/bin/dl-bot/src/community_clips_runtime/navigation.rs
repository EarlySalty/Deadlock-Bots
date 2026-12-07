use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::Engine as _;
use sha2::{Digest, Sha256};

pub(super) const LOGIN_PATH: &str = "/community-clips/login";

#[derive(Clone)]
pub(super) struct Site {
    pub guild: String,
    pub studio_active: bool,
    pub editorial: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Route {
    Entry(String),
    Page(&'static str),
    Notice,
    Other,
}

impl Site {
    pub(super) fn destination(&self, key: &str) -> Option<String> {
        let studio = |page: &str| {
            if self.studio_active {
                format!("/community-clips/{}/{page}", self.guild)
            } else {
                "/community-clips/team/".to_owned()
            }
        };
        Some(match key {
            "self" => "/community-clips/self/".to_owned(),
            "submit" => "/community-clips/submit/".to_owned(),
            "vote" => "/community-clips/vote/".to_owned(),
            "privacy" => "/community-clips/privacy/".to_owned(),
            "studio" => studio(""),
            "ops" => studio("ops.html"),
            "owner" => studio("ops.html?owner"),
            "team" => "/community-clips/team/".to_owned(),
            _ => return None,
        })
    }

    fn entry(&self, key: &str) -> Route {
        self.destination(key).map_or(Route::Other, Route::Entry)
    }

    pub(super) fn classify(
        &self,
        method: &Method,
        path: &str,
        query: Option<&str>,
        headers: &HeaderMap,
    ) -> Route {
        if !matches!(*method, Method::GET | Method::HEAD) {
            return Route::Other;
        }
        if self.editorial {
            self.classify_editorial(path, query, headers)
        } else {
            classify_user(path)
        }
    }

    fn classify_editorial(&self, path: &str, query: Option<&str>, headers: &HeaderMap) -> Route {
        match path {
            "/community-clips/studio" | "/community-clips/studio/" => self.entry("studio"),
            "/community-clips/studio/login" | "/community-clips/studio/oauth-complete" => {
                Route::Entry(login_target("studio"))
            }
            "/community-clips/review" if !json_request(headers) => self.entry("ops"),
            "/community-clips/review/" => self.entry("ops"),
            "/community-clips/owner"
            | "/community-clips/owner/"
            | "/community-clips/owner/login" => self.entry("owner"),
            "/community-clips/team" => self.entry("team"),
            "/community-clips/team/" => Route::Page("team"),
            _ => self.classify_guild(path, query),
        }
    }

    fn classify_guild(&self, path: &str, query: Option<&str>) -> Route {
        let Some(rest) = path
            .strip_prefix("/community-clips/")
            .and_then(|p| p.strip_prefix(self.guild.as_str()))
        else {
            return Route::Other;
        };
        match rest {
            "" => self.entry("studio"),
            "/" | "/index.html" => Route::Page("studio"),
            "/ops.html" if owner_query(query) => Route::Page("owner"),
            "/ops.html" => Route::Page("ops"),
            _ => Route::Other,
        }
    }
}

fn classify_user(path: &str) -> Route {
    match path {
        "/community-clips/self" => Route::Entry("/community-clips/self/".to_owned()),
        "/community-clips/self/" => Route::Page("self"),
        "/community-clips/login" | "/community-clips/oauth-complete" => Route::Notice,
        _ => Route::Other,
    }
}

fn owner_query(query: Option<&str>) -> bool {
    query.is_some_and(|q| {
        q.split('&')
            .any(|pair| pair == "owner" || pair.starts_with("owner="))
    })
}

fn json_request(headers: &HeaderMap) -> bool {
    let all = headers.get_all(header::ACCEPT);
    let mut values = all.iter();
    values.next().and_then(|v| v.to_str().ok()) == Some("application/json")
        && values.next().is_none()
}

fn page_key(key: &str) -> Option<&'static str> {
    [
        "self", "submit", "vote", "privacy", "studio", "ops", "owner", "team",
    ]
    .into_iter()
    .find(|k| *k == key)
}

fn requested_key(query: Option<&str>) -> Option<&'static str> {
    query?
        .split('&')
        .find_map(|pair| pair.strip_prefix("next="))
        .and_then(page_key)
}

pub(super) fn login_target(key: &str) -> String {
    format!("{LOGIN_PATH}?next={key}")
}

pub(super) fn see_other(location: &str) -> Response {
    let mut r = StatusCode::SEE_OTHER.into_response();
    if let Ok(v) = HeaderValue::from_str(location) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

pub(super) async fn navigate(State(site): State<Site>, req: Request, next: Next) -> Response {
    let route = site.classify(
        req.method(),
        req.uri().path(),
        req.uri().query(),
        req.headers(),
    );
    match route {
        Route::Entry(to) => see_other(&to),
        Route::Page(key) => page_outcome(next.run(req).await, Some(key), Some(key)),
        Route::Notice => {
            let key = requested_key(req.uri().query());
            page_outcome(next.run(req).await, None, key)
        }
        Route::Other => next.run(req).await,
    }
}

fn page_outcome(r: Response, page: Option<&str>, key: Option<&str>) -> Response {
    match (r.status(), page) {
        (StatusCode::UNAUTHORIZED, Some(page)) => see_other(&login_target(page)),
        (StatusCode::FORBIDDEN, Some("studio" | "ops" | "owner" | "team")) => {
            notice(Notice::Denied, key)
        }
        (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => notice(Notice::SignInFailed, key),
        (StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY, None) => {
            notice(Notice::SignInFailed, key)
        }
        (s, _) if s.is_server_error() => notice(Notice::Unavailable, key),
        _ => r,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Notice {
    Denied,
    SignInFailed,
    Unavailable,
}

const NOTICE_STYLE: &str = include_str!("../../../../../service/static/community-clips/notice.css");
const NOTICE_HTML: &str = include_str!("../../../../../service/static/community-clips/notice.html");

fn notice_csp() -> String {
    let digest = Sha256::digest(NOTICE_STYLE.as_bytes());
    let hash = base64::engine::general_purpose::STANDARD.encode(digest);
    format!("default-src 'none'; style-src 'self' 'sha256-{hash}'; font-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
}

fn notice_body(kind: Notice, key: Option<&str>) -> String {
    let retry = key.map_or_else(|| LOGIN_PATH.to_owned(), login_target);
    let (title, text, action, href) = match kind {
        Notice::Denied => (
            "Kein Zugriff",
            "Mit deinem Discord-Konto kannst du diese Seite nicht öffnen. Die Redaktionsbereiche sind nur für das Clip-Team freigeschaltet. Wenn du ein anderes Konto nutzen willst, melde dich neu an.",
            "Mit anderem Konto anmelden",
            retry.as_str(),
        ),
        Notice::SignInFailed => (
            "Anmeldung nicht abgeschlossen",
            "Die Anmeldung mit Discord hat gerade nicht geklappt. Starte sie bitte neu. Klappt es weiterhin nicht, melde dich beim Clip-Team im Discord.",
            "Erneut anmelden",
            retry.as_str(),
        ),
        Notice::Unavailable => (
            "Gerade nicht erreichbar",
            "Die Clip-Seiten sind gerade nicht erreichbar. Bitte versuch es in ein paar Sekunden noch einmal.",
            "Zur Clip-Übersicht",
            "/community-clips/",
        ),
    };
    NOTICE_HTML
        .replace("{{style}}", NOTICE_STYLE)
        .replace("{{title}}", title)
        .replace("{{text}}", text)
        .replace("{{action}}", action)
        .replace("{{href}}", href)
}

pub(super) fn notice(kind: Notice, key: Option<&str>) -> Response {
    let status = match kind {
        Notice::Denied | Notice::SignInFailed => StatusCode::FORBIDDEN,
        Notice::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
    };
    let mut r = (status, notice_body(kind, key)).into_response();
    let headers = r.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    if let Ok(v) = HeaderValue::from_str(&notice_csp()) {
        headers.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if matches!(kind, Notice::Unavailable) {
        headers.insert(header::RETRY_AFTER, HeaderValue::from_static("15"));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::{navigate, Route, Site};
    use axum::{
        body::Body,
        http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode},
        middleware,
        routing::get,
        Router,
    };
    use tower::ServiceExt;

    const GUILD: &str = "1289721245281292288";

    fn site(editorial: bool, studio_active: bool) -> Site {
        Site {
            guild: GUILD.to_owned(),
            studio_active,
            editorial,
        }
    }

    fn route(s: &Site, path: &str, accept: Option<&str>) -> Route {
        let mut headers = HeaderMap::new();
        if let Some(a) = accept {
            headers.insert(
                header::ACCEPT,
                HeaderValue::from_str(a).unwrap_or(HeaderValue::from_static("")),
            );
        }
        let (path, query) = path
            .split_once('?')
            .map_or((path, None), |(p, q)| (p, Some(q)));
        s.classify(&Method::GET, path, query, &headers)
    }

    fn entry(path: &str) -> Route {
        Route::Entry(path.to_owned())
    }

    #[test]
    fn editorial_entry_points_lead_to_real_pages() {
        let s = site(true, true);
        let dash = format!("/community-clips/{GUILD}/");
        let ops = format!("/community-clips/{GUILD}/ops.html");
        let owner = format!("/community-clips/{GUILD}/ops.html?owner");
        assert_eq!(route(&s, "/community-clips/studio", None), entry(&dash));
        assert_eq!(route(&s, "/community-clips/studio/", None), entry(&dash));
        assert_eq!(
            route(&s, &format!("/community-clips/{GUILD}"), None),
            entry(&dash)
        );
        assert_eq!(route(&s, "/community-clips/review", None), entry(&ops));
        assert_eq!(
            route(&s, "/community-clips/review", Some("text/html,*/*")),
            entry(&ops)
        );
        assert_eq!(
            route(&s, "/community-clips/review", Some("application/json")),
            Route::Other
        );
        assert_eq!(route(&s, "/community-clips/review/", None), entry(&ops));
        for p in [
            "/community-clips/owner",
            "/community-clips/owner/",
            "/community-clips/owner/login",
        ] {
            assert_eq!(route(&s, p, None), entry(&owner), "{p}");
        }
        assert_eq!(
            route(&s, "/community-clips/team", None),
            entry("/community-clips/team/")
        );
        assert_eq!(
            route(&s, "/community-clips/studio/login", None),
            entry("/community-clips/login?next=studio")
        );
        assert_eq!(
            route(&s, "/community-clips/team/", None),
            Route::Page("team")
        );
        assert_eq!(route(&s, &dash, None), Route::Page("studio"));
        assert_eq!(route(&s, &ops, None), Route::Page("ops"));
        assert_eq!(route(&s, &owner, None), Route::Page("owner"));
        assert_eq!(
            route(&s, &format!("{owner}&youtube=connected"), None),
            Route::Page("owner")
        );
        assert_eq!(
            route(&s, &format!("{ops}?ownership"), None),
            Route::Page("ops")
        );
        for p in [
            "/community-clips/team/inbox",
            "/community-clips/owner/config",
            "/community-clips/studio/session",
            "/api/community-clips/v1/guilds/1/dashboard",
            "/community-clips/123/",
        ] {
            assert_eq!(route(&s, p, None), Route::Other, "{p}");
        }
        let post = s.classify(
            &Method::POST,
            "/community-clips/owner",
            None,
            &HeaderMap::new(),
        );
        assert_eq!(post, Route::Other);
    }

    #[test]
    fn inactive_studio_routes_entries_to_team_page() {
        let s = site(true, false);
        assert_eq!(
            route(&s, "/community-clips/studio", None),
            entry("/community-clips/team/")
        );
        assert_eq!(
            route(&s, "/community-clips/owner", None),
            entry("/community-clips/team/")
        );
    }

    #[test]
    fn user_host_pages_and_unknown_keys() {
        let s = site(false, true);
        assert_eq!(
            route(&s, "/community-clips/self", None),
            entry("/community-clips/self/")
        );
        assert_eq!(
            route(&s, "/community-clips/self/", None),
            Route::Page("self")
        );
        assert_eq!(route(&s, "/community-clips/login", None), Route::Notice);
        assert_eq!(
            route(&s, "/community-clips/self/status", None),
            Route::Other
        );
        assert_eq!(route(&s, "/community-clips/studio", None), Route::Other);
        assert_eq!(s.destination("https://evil.example"), None);
        assert_eq!(
            s.destination("ops").as_deref(),
            Some("/community-clips/1289721245281292288/ops.html")
        );
        assert_eq!(
            s.destination("owner").as_deref(),
            Some("/community-clips/1289721245281292288/ops.html?owner")
        );
    }

    async fn status_of(app: Router, path: &str) -> (StatusCode, Option<String>, String) {
        let Ok(r) = app
            .oneshot(Request::get(path).body(Body::empty()).unwrap_or_default())
            .await;
        let location = r
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let csp = r
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        (r.status(), location, csp)
    }

    fn app(status: StatusCode) -> Router {
        let dash = format!("/community-clips/{GUILD}/");
        Router::new()
            .route("/community-clips/team/", get(move || async move { status }))
            .route(&dash, get(move || async move { status }))
            .route(
                "/community-clips/team/inbox",
                get(move || async move { status }),
            )
            .layer(middleware::from_fn_with_state(site(true, true), navigate))
    }

    #[tokio::test]
    async fn html_pages_never_answer_with_bare_401_or_403() {
        let (s, l, _) = status_of(app(StatusCode::UNAUTHORIZED), "/community-clips/team/").await;
        assert_eq!(
            (s, l.as_deref()),
            (
                StatusCode::SEE_OTHER,
                Some("/community-clips/login?next=team")
            )
        );
        let (s, l, _) = status_of(
            app(StatusCode::UNAUTHORIZED),
            &format!("/community-clips/{GUILD}/"),
        )
        .await;
        assert_eq!(
            (s, l.as_deref()),
            (
                StatusCode::SEE_OTHER,
                Some("/community-clips/login?next=studio")
            )
        );
        let (s, l, csp) = status_of(app(StatusCode::FORBIDDEN), "/community-clips/team/").await;
        assert_eq!((s, l), (StatusCode::FORBIDDEN, None));
        assert!(csp.contains("style-src 'self' 'sha256-"));
        let (s, _, _) = status_of(
            app(StatusCode::SERVICE_UNAVAILABLE),
            "/community-clips/team/",
        )
        .await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        let (s, l, _) =
            status_of(app(StatusCode::UNAUTHORIZED), "/community-clips/team/inbox").await;
        assert_eq!((s, l), (StatusCode::UNAUTHORIZED, None));
        let (s, l, _) = status_of(app(StatusCode::OK), "/community-clips/owner").await;
        assert_eq!(
            (s, l.as_deref()),
            (
                StatusCode::SEE_OTHER,
                Some("/community-clips/1289721245281292288/ops.html?owner")
            )
        );
    }

    #[test]
    fn notice_page_is_german_and_complete() {
        use base64::Engine as _;
        use sha2::{Digest, Sha256};
        for kind in [
            super::Notice::Denied,
            super::Notice::SignInFailed,
            super::Notice::Unavailable,
        ] {
            let body = super::notice_body(kind, None);
            assert!(!body.contains("{{"));
            assert!(body.contains("/brand/tokens.css"));
            let style = body
                .split_once("<style>")
                .and_then(|(_, rest)| rest.split_once("</style>"))
                .map(|(style, _)| style)
                .unwrap_or_default();
            let hash = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(style));
            assert!(super::notice_csp().contains(&format!("'sha256-{hash}'")));
        }
        assert!(super::notice_body(super::Notice::Denied, None).contains("Kein Zugriff"));
        assert!(super::notice_body(super::Notice::SignInFailed, None)
            .contains("Anmeldung nicht abgeschlossen"));
    }

    #[tokio::test]
    async fn notice_buttons_keep_the_page_key() {
        let denied = super::notice_body(super::Notice::Denied, Some("ops"));
        assert!(denied.contains("href=\"/community-clips/login?next=ops\""));
        let denied = super::notice_body(super::Notice::Denied, Some("owner"));
        assert!(denied.contains("href=\"/community-clips/login?next=owner\""));
        let failed = super::notice_body(super::Notice::SignInFailed, None);
        assert!(failed.contains("href=\"/community-clips/login\""));
        let rejecting = Router::new()
            .route(
                "/community-clips/login",
                get(|| async { StatusCode::BAD_REQUEST }),
            )
            .route(
                "/community-clips/oauth-complete",
                get(|| async { StatusCode::FORBIDDEN }),
            )
            .layer(middleware::from_fn_with_state(site(false, true), navigate));
        for (path, next) in [
            (
                "/community-clips/login?next=studio&utm_source=x",
                "/community-clips/login?next=studio",
            ),
            ("/community-clips/login?next=evil", "/community-clips/login"),
            ("/community-clips/oauth-complete", "/community-clips/login"),
        ] {
            let Ok(r) = rejecting
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap_or_default())
                .await;
            assert_eq!(r.status(), StatusCode::FORBIDDEN, "{path}");
            let body = axum::body::to_bytes(r.into_body(), 1 << 16)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains("Anmeldung nicht abgeschlossen"), "{path}");
            assert!(body.contains(&format!("href=\"{next}\"")), "{path}");
        }
    }

    fn backend(editorial: bool) -> Router {
        let login = || async {
            (
                StatusCode::SEE_OTHER,
                [(header::LOCATION, "https://discord.com/oauth2/authorize")],
            )
        };
        let unauthorized = || async { StatusCode::UNAUTHORIZED };
        let base = if editorial {
            Router::new()
        } else {
            Router::new().route("/community-clips/login", get(login))
        };
        base.fallback(unauthorized)
            .layer(middleware::from_fn_with_state(
                site(editorial, true),
                navigate,
            ))
    }

    #[tokio::test]
    async fn logged_out_html_routes_redirect_to_login_or_page() {
        let ops = format!("/community-clips/{GUILD}/ops.html");
        let owner = format!("/community-clips/{GUILD}/ops.html?owner");
        let dash = format!("/community-clips/{GUILD}/");
        let login = |k: &str| format!("/community-clips/login?next={k}");
        let cases: Vec<(bool, String, String)> = vec![
            (
                false,
                "/community-clips/login".into(),
                "https://discord.com/oauth2/authorize".into(),
            ),
            (
                false,
                "/community-clips/self".into(),
                "/community-clips/self/".into(),
            ),
            (false, "/community-clips/self/".into(), login("self")),
            (true, "/community-clips/studio".into(), dash.clone()),
            (true, "/community-clips/studio/".into(), dash.clone()),
            (
                true,
                "/community-clips/studio/login".into(),
                login("studio"),
            ),
            (true, "/community-clips/review".into(), ops.clone()),
            (true, "/community-clips/review/".into(), ops.clone()),
            (
                true,
                "/community-clips/team".into(),
                "/community-clips/team/".into(),
            ),
            (true, "/community-clips/team/".into(), login("team")),
            (true, "/community-clips/owner".into(), owner.clone()),
            (true, "/community-clips/owner/".into(), owner.clone()),
            (true, "/community-clips/owner/login".into(), owner.clone()),
            (true, format!("/community-clips/{GUILD}"), dash.clone()),
            (true, dash.clone(), login("studio")),
            (true, ops.clone(), login("ops")),
            (true, owner.clone(), login("owner")),
            (true, format!("{owner}&youtube=connected"), login("owner")),
        ];
        for (editorial, path, to) in cases {
            let (s, l, _) = status_of(backend(editorial), &path).await;
            assert_eq!(
                (s, l.as_deref()),
                (StatusCode::SEE_OTHER, Some(to.as_str())),
                "{path}"
            );
        }
        for (editorial, path) in [
            (false, "/community-clips/self/status"),
            (true, "/api/community-clips/review"),
        ] {
            let (s, l, _) = status_of(backend(editorial), path).await;
            assert_eq!((s, l), (StatusCode::UNAUTHORIZED, None), "{path}");
        }
    }
}
