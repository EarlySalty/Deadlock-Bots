#![allow(clippy::unwrap_used)]
use axum::{
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use dl_community_clips::{central::Central, contract::Snowflake, service::Service};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
const TOKEN: &str = "fixture-source-token-aaaaaaaaaaaaaaaaaaaa";
#[tokio::test]
async fn broker_denies_wrong_peer_token_and_scope_before_db() {
    let pool = PgPoolOptions::new()
        .connect_lazy("postgresql://fixture@localhost/fixture")
        .unwrap();
    let guild = Snowflake::try_from("123".to_owned()).unwrap();
    let app = Service::new(Central::new(pool.clone()), guild, TOKEN)
        .unwrap()
        .router();
    let make = |peer: &str, token: &str, path: &str| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header("X-Internal-Token", token)
            .extension(ConnectInfo(peer.parse::<std::net::SocketAddr>().unwrap()))
            .body(Body::from("{}"))
            .unwrap()
    };
    let path = "/internal/master/v1/community-clips/source-events";
    assert_eq!(
        app.clone()
            .oneshot(make("192.0.2.1:1234", TOKEN, path))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.clone()
            .oneshot(make("127.0.0.1:1234", "wrong", path))
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.clone()
            .oneshot(make("127.0.0.1:1234", TOKEN, path))
            .await
            .unwrap()
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        app.oneshot(make(
            "127.0.0.1:1234",
            TOKEN,
            "/internal/master/v1/community-clips/publish-results"
        ))
        .await
        .unwrap()
        .status(),
        StatusCode::NOT_FOUND
    );
    let editor = dl_community_clips::editorial_api::router(pool);
    let request = Request::builder()
        .uri("/api/community-clips/v1/guilds/123/clips")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        editor.oneshot(request).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
}
