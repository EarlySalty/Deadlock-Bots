use dl_webcore::agent_access::{Access, Category, Rule};

use Access::{Blocked, Read};

pub const AGENT_ASSET_PREFIX: &str = "/rank_icons/";

pub const AGENT_RULES: &[Rule] = &[
    ("GET", "/", Read),
    ("GET", "/health", Read),
    ("GET", "/api/activity-heatmap", Read),
    ("GET", "/api/rank-distribution", Read),
    ("GET", "/api/lane-preferences", Read),
    ("GET", "/api/new-player-windows", Read),
    ("GET", "/api/timeline", Read),
    ("GET", "/api/rank-colors", Read),
    ("GET", "/api/best-times", Read),
    ("GET", "/api/voice-history", Read),
    ("GET", "/api/public/leaderboard/voice", Read),
    ("GET", "/api/public/leaderboard/text", Read),
    ("GET", "/api/public/leaderboard/rank", Read),
    ("GET", "/api/public/rank-history/{user_id}", Read),
    ("GET", "/api/public/me", Read),
    ("GET", "/api/public/me/stats", Read),
    ("GET", "/api/public/me/rank-history", Read),
    (
        "PUT",
        "/api/public/me/rank-visibility",
        Blocked(Category::Other),
    ),
    ("GET", "/api/public/me/voice-history", Read),
    ("GET", "/api/public/me/text-history", Read),
    ("GET", "/api/public/me/heatmap", Read),
    ("GET", "/api/public/me/co-players", Read),
    ("GET", "/auth/discord/login", Blocked(Category::Oauth)),
    ("GET", "/auth/discord/complete", Blocked(Category::Oauth)),
    ("POST", "/auth/discord/logout", Blocked(Category::Other)),
    ("OPTIONS", "/api/public/{*tail}", Read),
    ("OPTIONS", "/auth/{*tail}", Read),
    ("GET", "/rank_icons", Read),
    ("GET", "/rank_icons/", Read),
    ("GET", "/rank_icons/{*tail}", Read),
];

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use axum::http::{header, StatusCode};
    use axum::Router;
    use dl_webcore::agent_access::Access;
    use dl_webcore::agent_testing::{
        agent_request, assert_blocked_routes_reject, assert_every_route_classified, send,
        with_header, StubIssuer, STUB_SECRET, VALID_TOKEN,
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
        crate::router(crate::StatsApp::new(lazy_pool(), client, &config))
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
        let (status, headers, _) = send(
            &router,
            with_header(
                agent_request("PUT", "/api/public/me/rank-visibility", VALID_TOKEN),
                "origin",
                "http://localhost:5173",
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(
            headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "http://localhost:5173"
        );

        for (method, route, access) in AGENT_RULES {
            if *method != "GET" || *access != Access::Read || route.contains('{') {
                continue;
            }
            let request = agent_request(method, route, VALID_TOKEN);
            let (status, headers, _) = send(&router, request).await;
            assert!(
                status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN,
                "{route}: {status}"
            );
            if *route != "/rank_icons" && !route.starts_with(super::AGENT_ASSET_PREFIX) {
                assert_eq!(headers[header::CACHE_CONTROL], "no-store", "{route}");
            }
            assert_eq!(
                headers[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff",
                "{route}"
            );
        }
    }
}
