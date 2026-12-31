use dl_webcore::agent_access::{Access, Category, Rule};

use Access::{Blocked, Read};

pub const AGENT_RULES: &[Rule] = &[
    ("GET", "/auth/discord/login", Blocked(Category::Oauth)),
    ("GET", "/api/heroes", Read),
    ("GET", "/api/tierlist", Read),
    ("GET", "/api/tierlist/history", Read),
    (
        "POST",
        "/api/builds/{build_id}/vote",
        Blocked(Category::Other),
    ),
    ("GET", "/api/admin/me", Read),
    ("GET", "/api/admin/overview", Read),
    ("GET", "/api/admin/hero/{hero_id}", Read),
    (
        "PUT",
        "/api/admin/hero/{hero_id}",
        Blocked(Category::GlobalSetting),
    ),
    ("GET", "/api/admin/settings", Read),
    (
        "PUT",
        "/api/admin/settings",
        Blocked(Category::GlobalSetting),
    ),
    (
        "POST",
        "/api/admin/refresh",
        Blocked(Category::GlobalSetting),
    ),
];

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use axum::Router;
    use dl_webcore::agent_access::Access;
    use dl_webcore::agent_testing::{
        agent_request, assert_blocked_routes_reject, assert_every_route_classified, send,
        StubIssuer, STUB_SECRET, VALID_TOKEN,
    };
    use dl_webcore::dashboard::DashboardClient;
    use sqlx::postgres::PgPoolOptions;
    use sqlx::PgPool;

    use super::AGENT_RULES;

    fn lazy_pool() -> PgPool {
        PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(200))
            .connect_lazy("postgres://127.0.0.1:1/unreachable")
            .expect("lazy pool")
    }

    fn app(stub: &StubIssuer) -> Router {
        let config = dl_webcore::config::WebConfig::from_env();
        let client = DashboardClient::new(
            stub.base().to_string(),
            None,
            Some(STUB_SECRET.to_string()),
            config.agent_validate_timeout,
        );
        crate::router(crate::TierlistApp::new(
            lazy_pool(),
            client,
            "http://127.0.0.1:1",
        ))
    }

    #[tokio::test]
    async fn login_without_session_redirects_to_the_fixed_admin_login() {
        let stub = StubIssuer::start().await;
        let router = app(&stub);
        for uri in [
            "/auth/discord/login",
            "/auth/discord/login?next=https%3A%2F%2Fevil.example%2F",
        ] {
            let request = Request::get(uri).body(Body::empty()).expect("request");
            let (status, headers, _) = send(&router, request).await;
            assert_eq!(status, StatusCode::FOUND, "{uri}");
            assert_eq!(
                headers[header::LOCATION],
                "https://admin.deutsche-deadlock-community.de/auth/discord/login?next=%2Fbuilds%2Fadmin%2F",
                "{uri}"
            );
            assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{uri}");
        }
    }

    #[tokio::test]
    async fn agent_session_reads_everything_classified_and_writes_nothing() {
        let stub = StubIssuer::start().await;
        let router = app(&stub);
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
            agent_request("POST", "/api/admin/refresh", VALID_TOKEN),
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

        for (method, route, access) in AGENT_RULES {
            if *method != "GET" || *access != Access::Read || route.contains('{') {
                continue;
            }
            let request = agent_request(method, route, VALID_TOKEN);
            let (status, _, _) = send(&router, request).await;
            assert!(
                status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
                "{route}: {status}"
            );
        }
    }
}
