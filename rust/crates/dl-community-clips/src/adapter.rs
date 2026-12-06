//! Adapter router is opt-in. The host broker must supply authenticated tenant
//! context via middleware; missing context always fails closed.
use crate::contract::*;
use axum::{
    extract::{Extension, Json, State},
    http::StatusCode,
    response::{IntoResponse, Response as HttpResponse},
    routing::{get, post},
    Router,
};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Clone)]
pub struct AdapterTenant(pub Snowflake);
pub fn router(port: Arc<dyn AdapterPort>) -> Router {
    Router::new()
        .route(
            "/internal/master/v1/community-clips/source-events",
            post(source_events),
        )
        .route(
            "/internal/master/v1/community-clips/publish-results",
            post(publish_results),
        )
        .route("/internal/master/v1/community-clips/sources", get(sources))
        .route(
            "/internal/master/v1/community-clips/publish-jobs",
            get(publish_jobs),
        )
        .with_state(port)
}
fn respond(result: Result<Value, Error>, request_id: String) -> HttpResponse {
    match result {
        Ok(data) => Json(Response { data, request_id }).into_response(),
        Err(error) => (
            StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(error.body(request_id)),
        )
            .into_response(),
    }
}
async fn event_call(
    port: Arc<dyn AdapterPort>,
    tenant: Option<Extension<AdapterTenant>>,
    event: Event,
    publish: bool,
) -> HttpResponse {
    let id = event.request_id.clone();
    let result = match tenant {
        None => Err(Error::Unauthenticated),
        Some(Extension(t)) => match event.validate(&t.0) {
            Err(e) => Err(e),
            Ok(()) => {
                if publish {
                    port.publish_results(event).await
                } else {
                    port.source_events(event).await
                }
            }
        },
    };
    respond(result, id)
}
async fn source_events(
    State(port): State<Arc<dyn AdapterPort>>,
    tenant: Option<Extension<AdapterTenant>>,
    Json(event): Json<Event>,
) -> HttpResponse {
    event_call(port, tenant, event, false).await
}
async fn publish_results(
    State(port): State<Arc<dyn AdapterPort>>,
    tenant: Option<Extension<AdapterTenant>>,
    Json(event): Json<Event>,
) -> HttpResponse {
    event_call(port, tenant, event, true).await
}
async fn sources(
    State(port): State<Arc<dyn AdapterPort>>,
    tenant: Option<Extension<AdapterTenant>>,
) -> HttpResponse {
    let result = match tenant {
        Some(Extension(t)) => port.sources(t.0).await,
        None => Err(Error::Unauthenticated),
    };
    respond(result, Uuid::new_v4().to_string())
}
async fn publish_jobs(
    State(port): State<Arc<dyn AdapterPort>>,
    tenant: Option<Extension<AdapterTenant>>,
) -> HttpResponse {
    let result = match tenant {
        Some(Extension(t)) => port.publish_jobs(t.0).await,
        None => Err(Error::Unauthenticated),
    };
    respond(result, Uuid::new_v4().to_string())
}
