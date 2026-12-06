//! Same-origin vote HTTP adapters. The self audience has no editorial
//! privileges, and the editorial audience never authenticates self ballots.
use super::delta_web_submit::fresh_actor;
use super::{a, Runtime};
use a::{
    contract::Error,
    dashboard::VerifiedSession,
    store::{delta_web_voting as vote, Store},
};
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;
#[derive(Clone)]
struct Context {
    runtime: Runtime,
    identity: Option<Arc<dyn vote::VoterIdentity>>,
}
fn reply<T: Serialize>(r: Result<T, Error>) -> Response {
    match r {
        Ok(data) => Json(json!({"data":data,"request_id":Uuid::new_v4()})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    }
}
async fn list(State(c): State<Context>, Extension(s): Extension<VerifiedSession>) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        c.identity.ok_or(Error::Storage)?;
        vote::list(&Store::new(c.runtime.pool.clone()), &actor).await
    }
    .await;
    reply(r)
}
async fn view(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        c.identity.ok_or(Error::Storage)?;
        vote::view(&Store::new(c.runtime.pool.clone()), &actor, id).await
    }
    .await;
    reply(r)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ballot {
    operation_id: Uuid,
    revision: i64,
    choices: Vec<Uuid>,
}
async fn cast(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(b): Json<Ballot>,
) -> Response {
    let r = async {
        if b.operation_id.is_nil() || b.revision < 0 {
            return Err(Error::Invalid);
        }
        let actor = fresh_actor(&c.runtime, s).await?;
        let identity = c.identity.ok_or(Error::Storage)?;
        vote::cast(
            &Store::new(c.runtime.pool.clone()),
            identity.as_ref(),
            &actor,
            id,
            b.operation_id,
            b.revision,
            b.choices,
        )
        .await?;
        Ok(json!({"recorded":true}))
    }
    .await;
    reply(r)
}
async fn manage_view(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        c.identity.ok_or(Error::Storage)?;
        vote::manage_view(&Store::new(c.runtime.pool.clone()), &actor).await
    }
    .await;
    reply(r)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Open {
    publication_id: Uuid,
    event_id: Uuid,
    generation: i64,
    policy_version: i64,
}
async fn open(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Json(v): Json<Open>,
) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        let identity = c.identity.ok_or(Error::Storage)?;
        let version = identity.active_key_version().await?;
        let id = vote::open_from_confirmation(
            &Store::new(c.runtime.pool.clone()),
            &actor,
            v.publication_id,
            v.event_id,
            v.generation,
            v.policy_version,
            version,
        )
        .await?;
        Ok(json!({"contest_id":id}))
    }
    .await;
    reply(r)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    revision: i64,
}
async fn finalize(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<Revision>,
) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        c.identity.ok_or(Error::Storage)?;
        vote::finalize(&Store::new(c.runtime.pool.clone()), &actor, id, v.revision).await
    }
    .await;
    reply(r)
}
async fn cancel(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<Revision>,
) -> Response {
    let r = async {
        let actor = fresh_actor(&c.runtime, s).await?;
        c.identity.ok_or(Error::Storage)?;
        vote::cancel(&Store::new(c.runtime.pool.clone()), &actor, id, v.revision).await?;
        Ok(json!({"cancelled":true}))
    }
    .await;
    reply(r)
}
pub(super) fn self_router(
    runtime: Runtime,
    identity: Option<Arc<dyn vote::VoterIdentity>>,
) -> Router {
    Router::new()
        .route("/community-clips/vote/api/contests", get(list))
        .route(
            "/community-clips/vote/api/contests/{id}",
            get(view).post(cast),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Context { runtime, identity })
}
pub(super) fn editorial_router(
    runtime: Runtime,
    identity: Option<Arc<dyn vote::VoterIdentity>>,
) -> Router {
    Router::new()
        .route(
            "/community-clips/studio/vote/api/contests",
            get(manage_view).post(open),
        )
        .route(
            "/community-clips/studio/vote/api/contests/{id}/finalize",
            post(finalize),
        )
        .route(
            "/community-clips/studio/vote/api/contests/{id}/cancel",
            post(cancel),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Context { runtime, identity })
}
