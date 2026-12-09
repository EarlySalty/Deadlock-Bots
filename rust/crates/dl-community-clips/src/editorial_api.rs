use crate::{
    contract::*,
    editor::{ClipFilter, Command, Editor, PublishRequest, VotePlace},
    rights::Actor,
    store::Store,
};
use axum::{
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Extension, Path, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response as HttpResponse},
    routing::{get, patch, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

pub fn router(pool: sqlx::PgPool) -> Router {
    let state = Editor::new(pool);
    Router::new()
        .route(
            "/api/community-clips/v1/guilds/{guild}/settings",
            get(settings),
        )
        .route("/api/community-clips/v1/guilds/{guild}/clips", get(clips))
        .route(
            "/api/community-clips/v1/guilds/{guild}/creators",
            get(creators),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/clips/bulk",
            post(bulk_clips),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/clips/{id}/annotations",
            patch(annotate),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/clips/{id}",
            get(clip),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/clips/{id}/actions",
            post(clip_action),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects",
            get(projects).post(create),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}",
            get(project).patch(patch_project),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}/items",
            post(add_item),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}/items/reorder",
            post(reorder),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/project-items/{id}",
            patch(patch_item).delete(delete_item),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}/exports",
            post(export),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}/publish",
            post(publish),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/publications/{id}",
            get(publication),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/publications/{id}/vote-results",
            post(vote),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/submissions",
            post(submission),
        )
        .route("/api/community-clips/v1/guilds/{guild}/grants", post(grant))
        .route(
            "/api/community-clips/v1/guilds/{guild}/grants/{id}/revoke",
            post(revoke),
        )
        .route(
            "/api/community-clips/v1/guilds/{guild}/grants/self",
            get(self_grants),
        )
        .with_state(state)
}
fn response(r: Result<Value, Error>) -> HttpResponse {
    let request_id = Uuid::new_v4().to_string();
    let mut r = match r {
        Ok(data) => Json(Response { data, request_id }).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(request_id)),
        )
            .into_response(),
    };
    r.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    r
}
fn actor(guild: &str, a: Option<Extension<Actor>>) -> Result<Actor, Error> {
    let a = a.ok_or(Error::Unauthenticated)?.0;
    if a.guild_id.as_str() != guild {
        return Err(Error::NotFound);
    }
    Ok(a)
}
fn uuid(s: &str) -> Result<Uuid, Error> {
    Uuid::parse_str(s).map_err(|_| Error::NotFound)
}
fn key(h: &HeaderMap) -> Result<&str, Error> {
    let k = h
        .get("Idempotency-Key")
        .or_else(|| h.get("X-Idempotency-Key"))
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Invalid)?;
    crate::store::valid_key(k)?;
    Ok(k)
}
fn body<T>(b: Result<Json<T>, JsonRejection>) -> Result<T, Error> {
    b.map(|Json(v)| v).map_err(|_| Error::Invalid)
}
async fn submission(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    resolver: Option<Extension<std::sync::Arc<dyn crate::submission::Resolver>>>,
    h: HeaderMap,
    b: Result<Json<crate::submission::Submission>, JsonRejection>,
) -> HttpResponse {
    let validated = (|| {
        let a = actor(&g, a)?;
        let input = body(b)?;
        if !a.member || a.discord_user_id.is_none() || !input.rights_confirmation {
            return Err(Error::Forbidden);
        }
        Ok((a, input, key(&h)?))
    })();
    let (a, input, key) = match validated {
        Ok(v) => v,
        Err(err) => return response(Err(err)),
    };
    if input.source.provider != "upload" || input.source.url.is_some() {
        let mut error = Error::Media.body(Uuid::new_v4().to_string());
        error.code = "unsupported_source".into();
        error.message = "Link-Einreichungen werden derzeit nicht unterstützt. Bitte lade die Originaldatei über Discord hoch.".into();
        let mut r = (StatusCode::UNPROCESSABLE_ENTITY, Json(error)).into_response();
        r.headers_mut().insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static("no-store"),
        );
        return r;
    }
    response(
        async {
            let resolver = resolver.ok_or(Error::Storage)?.0;
            let resolved = resolver.resolve_operation(&a, key, &input).await?;
            crate::submission::submit(&e.pool, &a, key, &input, resolved).await
        }
        .await,
    )
}
async fn settings(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(async { e.settings(&actor(&g, a)?).await }.await)
}
async fn clips(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    q: Result<Query<ClipFilter>, QueryRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            e.clips(&a, q.map_err(|_| Error::Invalid)?.0).await
        }
        .await,
    )
}
async fn creators(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(async { e.creators(&actor(&g, a)?).await }.await)
}
#[derive(Deserialize)]
struct Page {
    cursor: Option<Uuid>,
    limit: Option<u32>,
}
async fn projects(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    q: Result<Query<Page>, QueryRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let p = q.map_err(|_| Error::Invalid)?.0;
            e.projects(&a, p.cursor, p.limit).await
        }
        .await,
    )
}
async fn clip(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(async { e.clip(&actor(&g, a)?, uuid(&id)?).await }.await)
}
async fn project(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(async { e.project(&actor(&g, a)?, uuid(&id)?).await }.await)
}
async fn publication(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(async { e.publication(&actor(&g, a)?, uuid(&id)?).await }.await)
}
#[derive(Deserialize)]
struct Title {
    title: String,
}
async fn create(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Title>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            e.command(
                &actor(&g, a)?,
                key(&h)?,
                Command::Create {
                    title: body(b)?.title,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct PatchProject {
    title: Option<String>,
    state: Option<ProjectState>,
    revision: u64,
}
async fn patch_project(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<PatchProject>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Patch {
                    project: uuid(&id)?,
                    title: b.title,
                    state: b.state,
                    revision: b.revision,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Add {
    clip_id: Uuid,
    note: Option<String>,
    position: Option<u32>,
    revision: u64,
}
async fn add_item(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Add>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Add {
                    project: uuid(&id)?,
                    clip_id: b.clip_id,
                    note: b.note,
                    position: b.position,
                    revision: b.revision,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct PatchItem {
    note: Option<String>,
    included: Option<bool>,
    revision: u64,
}
async fn patch_item(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<PatchItem>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Item {
                    item: uuid(&id)?,
                    note: b.note,
                    included: b.included,
                    revision: b.revision,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Revision {
    revision: u64,
}
async fn delete_item(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Revision>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            e.command(
                &actor(&g, a)?,
                key(&h)?,
                Command::Delete {
                    item: uuid(&id)?,
                    revision: body(b)?.revision,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Reorder {
    item_ids: Vec<Uuid>,
    revision: u64,
}
async fn reorder(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Reorder>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Reorder {
                    project: uuid(&id)?,
                    item_ids: b.item_ids,
                    revision: b.revision,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Action {
    action: String,
    revision: u64,
}
async fn clip_action(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Action>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            let id = uuid(&id)?;
            let k = key(&h)?;
            if matches!(b.action.as_str(), "withdraw" | "block") {
                let rev = Store::new(e.pool.clone())
                    .withdraw_clip(&a, id, b.revision, k, b.action == "block")
                    .await?;
                return Ok(json!({"clip_id":id,"revision":rev}));
            }
            e.command(
                &a,
                k,
                Command::Clip {
                    clip: id,
                    action: b.action,
                    revision: b.revision,
                },
            )
            .await
        }
        .await,
    )
}
async fn export(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Revision>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            e.command(
                &actor(&g, a)?,
                key(&h)?,
                Command::Export {
                    project: uuid(&id)?,
                    revision: body(b)?.revision,
                },
            )
            .await
        }
        .await,
    )
}
async fn publish(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<PublishRequest>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            e.command(
                &actor(&g, a)?,
                key(&h)?,
                Command::Publish {
                    project: uuid(&id)?,
                    request: body(b)?,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Vote {
    revision: u64,
    places: Vec<VotePlace>,
    note: Option<String>,
}
async fn vote(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Vote>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Vote {
                    publication: uuid(&id)?,
                    revision: b.revision,
                    places: b.places,
                    note: b.note,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct AttestedGrantRequest {
    #[serde(flatten)]
    command: GrantCommand,
    attestation: crate::rights::attestation::RightsAttestation,
}
async fn grant(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<AttestedGrantRequest>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let request = body(b)?;
            crate::central::Central::new(e.pool)
                .grant_attested(
                    &actor(&g, a)?,
                    request.command,
                    key(&h)?,
                    &request.attestation,
                )
                .await
        }
        .await,
    )
}
async fn revoke(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
) -> HttpResponse {
    response(
        async {
            crate::central::Central::new(e.pool)
                .revoke(&actor(&g, a)?, uuid(&id)?, key(&h)?)
                .await
        }
        .await,
    )
}
async fn self_grants(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            match crate::central::Central::new(e.pool)
                .self_community(&a)
                .await
            {
                Ok(c) => Ok(c["grants"].clone()),
                Err(Error::NotFound) => Ok(json!([])),
                Err(e) => Err(e),
            }
        }
        .await,
    )
}

#[derive(Deserialize)]
struct Annotation {
    revision: u64,
    tags: Vec<String>,
    clip_note: String,
}
async fn annotate(
    State(e): State<Editor>,
    Path((g, id)): Path<(String, String)>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Annotation>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::Annotate {
                    clip: uuid(&id)?,
                    revision: b.revision,
                    tags: b.tags,
                    clip_note: b.clip_note,
                },
            )
            .await
        }
        .await,
    )
}
#[derive(Deserialize)]
struct Bulk {
    action: String,
    clips: Vec<crate::editor::ClipRevision>,
}
async fn bulk_clips(
    State(e): State<Editor>,
    Path(g): Path<String>,
    a: Option<Extension<Actor>>,
    h: HeaderMap,
    b: Result<Json<Bulk>, JsonRejection>,
) -> HttpResponse {
    response(
        async {
            let a = actor(&g, a)?;
            let b = body(b)?;
            e.command(
                &a,
                key(&h)?,
                Command::BulkClip {
                    action: b.action,
                    clips: b.clips,
                },
            )
            .await
        }
        .await,
    )
}
