//! Mount E only at the dedicated D verified-session host. No general dashboard.
use axum::{
    extract::Request,
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Router,
};
use dl_community_clips as a;
use dl_community_clips_media as e;
async fn principal(mut req: Request, next: Next) -> Response {
    let Some(s) = req.extensions().get::<a::dashboard::VerifiedSession>() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let p = e::Principal {
        guild_id: s.actor.guild_id.as_str().to_owned(),
        actor_id: s.actor.actor_id.as_str().to_owned(),
    };
    req.extensions_mut().insert(e::api::VerifiedMedia(p));
    next.run(req).await
}
pub fn routes(pool: sqlx::PgPool, enabled: bool, api: e::api::MediaApi) -> Router {
    if !enabled {
        return Router::new();
    }
    let media = api
        .router()
        .layer(middleware::from_fn(principal))
        .layer(middleware::from_fn(a::dashboard::verified_guard));
    a::dashboard::router(pool, true, true).merge(media)
}
