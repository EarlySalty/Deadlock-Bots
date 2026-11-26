//! Manual external API rejects non-authorized link providers before resolver or DB I/O.
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Extension,
};
use dl_community_clips::{
    contract::{CreatorId, Snowflake},
    editorial_api,
    rights::Actor,
};
use serde_json::{json, Value};
use tower::ServiceExt;

#[tokio::test]
async fn manual_link_submissions_fail_closed_without_resolver() {
    // Lazy pool must never connect on any of these paths. No credentials/real DB.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgresql://fixture@127.0.0.1:1/fixture")
        .unwrap();
    let actor = Actor {
        guild_id: Snowflake::try_from("123".to_owned()).unwrap(),
        actor_id: CreatorId::try_from("discord:321".to_owned()).unwrap(),
        discord_user_id: Some(Snowflake::try_from("321".to_owned()).unwrap()),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    };
    let app = editorial_api::router(pool).layer(Extension(actor));
    for (provider, url) in [
        ("twitch", "https://clips.twitch.tv/fixture"),
        ("youtube", "https://youtu.be/fixture"),
        ("medal", "https://medal.tv/fixture"),
        (
            "discord",
            "https://cdn.discordapp.com/attachments/1/432/a.mp4",
        ),
        ("upload", "https://example.invalid/a.mp4"),
    ] {
        let request=Request::builder().method("POST").uri("/api/community-clips/v1/guilds/123/submissions")
            .header("content-type","application/json").header("idempotency-key","fixture-unsupported")
            .body(Body::from(json!({"source":{"provider":provider,"url":url},"credit":{"name":"Fixture","platform":"discord"},"rights_confirmation":true,"license_version":"fixture"}).to_string())).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 8192).await.unwrap()).unwrap();
        assert_eq!(body["code"], "unsupported_source");
        assert!(body["message"].as_str().unwrap().contains("Originaldatei"));
    }
}
