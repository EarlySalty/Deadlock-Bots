use crate::{
    contract::{Error, Response as Envelope},
    editor::Editor,
    rights::{Actor, Operation},
    store::{
        db,
        delta_web_permissions::{check_actor, Action},
    },
};
use axum::{
    extract::{Extension, Path, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event as SseEvent, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{postgres::PgListener, PgPool, Row};
use std::{
    convert::Infallible,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

#[derive(Clone)]
pub struct VerifiedSession {
    pub actor: Actor,
    pub csrf_token: String,
    pub expected_origin: String,
}
#[derive(Clone)]
struct Dashboard {
    editor: Editor,
    media_ready: bool,
    live: Arc<LiveHub>,
}
struct LiveHub {
    tx: broadcast::Sender<Option<String>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}
impl LiveHub {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(128);
        Self {
            tx,
            task: Mutex::new(None),
        }
    }
    fn subscribe(&self, pool: PgPool) -> Result<broadcast::Receiver<Option<String>>, Error> {
        let receiver = self.tx.subscribe();
        let mut task = self.task.lock().map_err(|_| Error::Storage)?;
        if task.as_ref().is_none_or(|t| t.is_finished()) {
            let tx = self.tx.clone();
            *task = Some(tokio::spawn(async move {
                loop {
                    if pool.is_closed() {
                        break;
                    }
                    if let Ok(mut listener) = PgListener::connect_with(&pool).await {
                        if listener.listen("community_clips_studio").await.is_ok() {
                            let _ = tx.send(None);
                            loop {
                                match listener.try_recv().await {
                                    Ok(Some(n)) => {
                                        let _ = tx.send(Some(n.payload().to_owned()));
                                    }
                                    Ok(None) => {
                                        let _ = tx.send(None);
                                    }
                                    Err(_) => break,
                                }
                            }
                        }
                    }
                    let _ = tx.send(None);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }));
        }
        Ok(receiver)
    }
}
impl Drop for LiveHub {
    fn drop(&mut self) {
        if let Ok(task) = self.task.get_mut() {
            if let Some(task) = task.take() {
                task.abort();
            }
        }
    }
}

pub fn router(pool: PgPool, enabled: bool, media_ready: bool) -> Router {
    if !enabled {
        return Router::new();
    }
    let state = Dashboard {
        editor: Editor::new(pool.clone()),
        media_ready,
        live: Arc::new(LiveHub::new()),
    };
    let prefix = "/api/community-clips/v1/guilds/{guild}/dashboard";
    let views = Router::new()
        .route(prefix, get(bootstrap))
        .route(&format!("{prefix}/projects/{{id}}"), get(project_context))
        .route(&format!("{prefix}/events"), get(events))
        .route(&format!("{prefix}/receipts/{{key}}"), get(receipt))
        .route("/community-clips/{guild}/", get(page))
        .route("/community-clips/{guild}/{asset}", get(asset))
        .route(
            "/community-clips/{guild}/a/{version}/{asset}",
            get(versioned_asset),
        )
        .with_state(state);
    views
        .merge(crate::editorial_api::router(pool))
        .layer(middleware::from_fn(verified_guard))
}

pub async fn verified_guard(mut req: Request, next: Next) -> Response {
    let Some(session) = req.extensions().get::<VerifiedSession>().cloned() else {
        return response(Err(Error::Unauthenticated));
    };
    if !session.actor.member || session.actor.discord_user_id.is_none() {
        return response(Err(Error::Forbidden));
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        let csrf = req
            .headers()
            .get("X-CSRF-Token")
            .and_then(|h| h.to_str().ok());
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|h| h.to_str().ok());
        if session.csrf_token.is_empty()
            || csrf != Some(session.csrf_token.as_str())
            || !session.expected_origin.starts_with("https://")
            || origin != Some(session.expected_origin.as_str())
        {
            return response(Err(Error::Forbidden));
        }
    }
    req.extensions_mut().insert(session.actor);
    let mut r = next.run(req).await;
    security(&mut r);
    r
}
#[derive(Clone, Copy, Debug)]
pub struct CacheableAsset;
fn security(r: &mut Response) {
    let cacheable = r.extensions().get::<CacheableAsset>().is_some();
    let h = r.headers_mut();
    if !cacheable {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; media-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),
    );
}
fn response(result: Result<Value, Error>) -> Response {
    let request_id = Uuid::new_v4().to_string();
    let mut r = match result {
        Ok(data) => Json(Envelope { data, request_id }).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(request_id)),
        )
            .into_response(),
    };
    security(&mut r);
    r
}
fn scoped(guild: &str, session: &VerifiedSession) -> Result<(), Error> {
    if session.actor.guild_id.as_str() != guild {
        return Err(Error::NotFound);
    }
    Ok(())
}
async fn bootstrap(
    State(s): State<Dashboard>,
    Path(guild): Path<String>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    response(async {
        scoped(&guild, &session)?;
        let a = &session.actor;
        let mut tx = s.editor.authorized(a, Operation::Read).await?;
        let row = sqlx::query("SELECT enabled,revision,target_channels,community_pitch,invite_url,standard_hashtags FROM community_clips.guild_settings WHERE guild_id=$1")
            .bind(&guild).fetch_one(&mut *tx).await.map_err(db)?;
        let mut capabilities = serde_json::Map::new();
        let policy_revision = check_actor(&mut tx, &guild, a, Action::Read).await?;
        for (name, action) in [
            ("read", Action::Read), ("edit", Action::Edit), ("download", Action::Export),
            ("publish", Action::Publish), ("vote", Action::VoteManage), ("incident", Action::Incident),
            ("configure", Action::Configure), ("review", Action::Review), ("upload", Action::Upload),
            ("approve", Action::Approve), ("schedule", Action::Schedule),
            ("team_read", Action::TeamRead), ("team_ack", Action::TeamAck),
            ("roles_manage", Action::RolesManage), ("targets_manage", Action::TargetsManage),
            ("operator_inspect", Action::OperatorInspect), ("operator_resolve", Action::OperatorResolve),
            ("operator_retry", Action::OperatorRetry),
        ] {
            let permitted = match check_actor(&mut tx, &guild, a, action).await {
                Ok(_) => true,
                Err(Error::Forbidden) => false,
                Err(e) => return Err(e),
            };
            capabilities.insert(name.into(), json!(permitted));
        }
        let out = json!({
            "guild_id": guild, "enabled": row.try_get::<bool,_>("enabled").map_err(db)?,
            "permission_revision": policy_revision,
            "revision": row.try_get::<i64,_>("revision").map_err(db)?,
            "target_channels": row.try_get::<Vec<String>,_>("target_channels").map_err(db)?,
            "community_pitch": row.try_get::<Option<String>,_>("community_pitch").map_err(db)?,
            "invite_url": row.try_get::<Option<String>,_>("invite_url").map_err(db)?,
            "standard_hashtags": row.try_get::<Vec<String>,_>("standard_hashtags").map_err(db)?,
            "capabilities": capabilities,
            "csrf_token": session.csrf_token,
            "media_ready": s.media_ready
        });
        tx.commit().await.map_err(db)?;
        Ok(out)
    }.await)
}
async fn project_context(
    State(s): State<Dashboard>,
    Path((guild, id)): Path<(String, String)>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    response(async {
        scoped(&guild, &session)?;
        let id = Uuid::parse_str(&id).map_err(|_| Error::NotFound)?;
        let mut tx = s.editor.authorized(&session.actor, Operation::Read).await?;
        let project = crate::editor::project_json(&mut tx, &guild, id).await?;
        let clips: Vec<Value> = sqlx::query_scalar(
            "SELECT DISTINCT jsonb_build_object('clip_id',c.clip_id,'guild_id',c.guild_id,'rights',CASE WHEN c.rights='active' AND a.status<>'active' THEN 'revoked' ELSE c.rights END,'editorial',c.editorial,'asset',c.asset,'revision',c.revision,'provider',CASE WHEN c.rights='active' AND a.status='active' THEN c.provider ELSE NULL END,'credit',CASE WHEN c.rights='active' AND a.status='active' THEN c.credit_snapshot ELSE NULL END,'source',CASE WHEN c.rights='active' AND a.status='active' THEN jsonb_build_object('title',s.title,'created_at',s.created_at,'duration_ms',s.duration_ms,'width',s.width,'height',s.height) ELSE NULL END) FROM community_clips.project_items i JOIN community_clips.guild_clips c USING(guild_id,clip_id) JOIN community_clips.effective_grants a USING(guild_id,grant_id) JOIN community_clips.sources s USING(guild_id,provider,source_id) WHERE i.guild_id=$1 AND i.project_id=$2 ORDER BY 1"
        ).bind(&guild).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
        let exports: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('export_id',export_id,'revision',revision,'expires_at',expires_at,'blocked',blocked) FROM community_clips.exports WHERE guild_id=$1 AND project_id=$2 ORDER BY created_at DESC,export_id LIMIT 100"
        ).bind(&guild).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
        let uploads: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('upload_id',upload_id,'kind',kind,'project_revision',$3::bigint,'attested_project_revision',project_revision,'size_bytes',bytes::text) FROM community_clips.verified_uploads WHERE guild_id=$1 AND project_id=$2 AND community_clips.upload_current($1,$2,$3,upload_id) ORDER BY verified_at DESC,upload_id LIMIT 100"
        ).bind(&guild).bind(id).bind(project["revision"].as_i64().ok_or(Error::Storage)?).fetch_all(&mut *tx).await.map_err(db)?;
        let publications: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('publication_id',p.publication_id,'state',p.state,'privacy',p.privacy,'public_url',CASE WHEN p.state='public' AND p.privacy='public' THEN p.public_url ELSE NULL END,'vote',CASE WHEN v.revision IS NULL THEN NULL ELSE jsonb_build_object('revision',v.revision,'places',v.places,'note',v.note) END,'candidates',coalesce((SELECT jsonb_agg(jsonb_build_object('clip_id',i.clip_id,'position',i.position) ORDER BY i.position) FROM community_clips.publication_items i WHERE i.guild_id=p.guild_id AND i.publication_id=p.publication_id),'[]'::jsonb)) FROM community_clips.publications p LEFT JOIN community_clips.vote_results v USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.project_id=$2 ORDER BY p.publication_id LIMIT 100"
        ).bind(&guild).bind(id).fetch_all(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"project":project,"clips":clips,"exports":exports,"uploads":uploads,"publications":publications}))
    }.await)
}
async fn receipt(
    State(s): State<Dashboard>,
    Path((guild, key)): Path<(String, String)>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    response(async {
        scoped(&guild, &session)?;
        Uuid::parse_str(&key).map_err(|_| Error::NotFound)?;
        let a = &session.actor;
        let mut tx = s.editor.authorized(a, Operation::Read).await?;
        let committed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM community_clips.editorial_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3) OR EXISTS(SELECT 1 FROM community_clips.command_receipts WHERE guild_id=$1 AND actor_id=$2 AND idempotency_key=$3)"
        ).bind(&guild).bind(a.actor_id.as_str()).bind(&key).fetch_one(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(json!({"committed":committed}))
    }.await)
}

async fn events(
    State(s): State<Dashboard>,
    Path(guild): Path<String>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    if let Err(e) = allowed(&s, &guild, &session).await {
        return response(Err(e));
    }
    let mut receiver = match s.live.subscribe(s.editor.pool.clone()) {
        Ok(r) => r,
        Err(e) => return response(Err(e)),
    };
    let (tx, rx) = mpsc::channel::<Result<SseEvent, Infallible>>(2);
    let hub = s.live.clone();
    tokio::spawn(async move {
        let _hub = hub;
        let event = || {
            Ok(SseEvent::default()
                .event("refresh")
                .data("{}")
                .retry(Duration::from_secs(5)))
        };
        if tx.try_send(event()).is_err() {
            return;
        }
        let lifetime = Duration::from_secs(15 + u64::from(Uuid::new_v4().as_bytes()[0] % 6));
        let end = tokio::time::sleep(lifetime);
        tokio::pin!(end);
        let mut ticks = tokio::time::interval(Duration::from_secs(2));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticks.tick().await;
        let mut dirty = false;
        loop {
            tokio::select! {
                biased;
                _ = tx.closed() => break,
                _ = &mut end => break,
                _ = ticks.tick() => {
                    if dirty && tx.try_send(event()).is_ok() { dirty = false; }
                }
                hint = receiver.recv() => match hint {
                    Ok(Some(g)) if g == guild => dirty = true,
                    Ok(None) | Err(broadcast::error::RecvError::Lagged(_)) => dirty = true,
                    Ok(Some(_)) => {},
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    });
    let mut r = Sse::new(tokio_stream::wrappers::ReceiverStream::new(rx))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(5)))
        .into_response();
    r.headers_mut().insert(
        header::HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    security(&mut r);
    r
}
async fn allowed(s: &Dashboard, guild: &str, session: &VerifiedSession) -> Result<(), Error> {
    scoped(guild, session)?;
    s.editor.settings(&session.actor).await?;
    Ok(())
}
const HTML: &str = include_str!("../../../../service/static/community-clips/index.html");
const OPS_HTML: &str = include_str!("../../../../service/static/community-clips/ops.html");
const JS_MIME: &str = "text/javascript; charset=utf-8";
const ASSETS: [(&str, &str, &str); 7] = [
    (
        "studio.css",
        "text/css; charset=utf-8",
        include_str!("../../../../service/static/community-clips/studio.css"),
    ),
    (
        "studio.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/studio.mjs"),
    ),
    (
        "ops.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/ops.mjs"),
    ),
    (
        "api.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/api.mjs"),
    ),
    (
        "delta_web_vote_manage.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/delta_web_vote_manage.mjs"),
    ),
    (
        "delta_web_control.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/delta_web_control.mjs"),
    ),
    (
        "delta_web_media_retry.mjs",
        JS_MIME,
        include_str!("../../../../service/static/community-clips/delta_web_media_retry.mjs"),
    ),
];
static ASSET_VERSION: LazyLock<String> = LazyLock::new(|| {
    let mut d = Sha256::new();
    for (name, _, body) in ASSETS {
        d.update(name.as_bytes());
        d.update([0]);
        d.update(body.as_bytes());
        d.update([0]);
    }
    format!("{:x}", d.finalize())[..16].to_owned()
});
static INDEX_PAGE: LazyLock<String> = LazyLock::new(|| versioned_html(HTML));
static OPS_PAGE: LazyLock<String> = LazyLock::new(|| versioned_html(OPS_HTML));
fn versioned_html(html: &str) -> String {
    ASSETS.iter().fold(html.to_owned(), |page, (name, _, _)| {
        page.replace(
            &format!("\"./{name}\""),
            &format!("\"./a/{}/{name}\"", ASSET_VERSION.as_str()),
        )
    })
}
fn find_asset(name: &str) -> Option<(&'static str, &'static str)> {
    ASSETS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, mime, body)| (*mime, *body))
}
fn html_response(body: &'static str) -> Response {
    static_response("text/html; charset=utf-8", body)
}
fn static_response(mime: &'static str, body: &'static str) -> Response {
    let mut r = ([(header::CONTENT_TYPE, mime)], body).into_response();
    security(&mut r);
    r
}
async fn page(
    State(s): State<Dashboard>,
    Path(guild): Path<String>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    match allowed(&s, &guild, &session).await {
        Ok(()) => html_response(INDEX_PAGE.as_str()),
        Err(e) => response(Err(e)),
    }
}
async fn asset(
    State(s): State<Dashboard>,
    Path((guild, asset)): Path<(String, String)>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    if let Err(e) = allowed(&s, &guild, &session).await {
        return response(Err(e));
    }
    match asset.as_str() {
        "index.html" => html_response(INDEX_PAGE.as_str()),
        "ops.html" => html_response(OPS_PAGE.as_str()),
        name => match find_asset(name) {
            Some((mime, body)) => static_response(mime, body),
            None => response(Err(Error::NotFound)),
        },
    }
}
async fn versioned_asset(
    State(s): State<Dashboard>,
    Path((guild, version, asset)): Path<(String, String, String)>,
    Extension(session): Extension<VerifiedSession>,
) -> Response {
    if let Err(e) = allowed(&s, &guild, &session).await {
        return response(Err(e));
    }
    match find_asset(&asset) {
        Some((mime, body)) if version == ASSET_VERSION.as_str() => cached_response(mime, body),
        _ => response(Err(Error::NotFound)),
    }
}
fn cached_response(mime: &'static str, body: &'static str) -> Response {
    let mut r = (
        [
            (header::CONTENT_TYPE, mime),
            (
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable",
            ),
        ],
        body,
    )
        .into_response();
    r.extensions_mut().insert(CacheableAsset);
    security(&mut r);
    r
}
#[cfg(test)]
mod asset_tests {
    use super::*;

    fn relative_refs(text: &str) -> Vec<String> {
        text.split(['"', '\''])
            .filter_map(|part| part.strip_prefix("./"))
            .filter(|p| p.ends_with(".mjs") || p.ends_with(".css"))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn every_page_and_module_reference_resolves_under_the_versioned_path() {
        let prefix = format!("a/{}/", ASSET_VERSION.as_str());
        for page in [INDEX_PAGE.as_str(), OPS_PAGE.as_str()] {
            let refs = relative_refs(page);
            assert!(!refs.is_empty());
            for r in refs {
                let name = r
                    .strip_prefix(&prefix)
                    .unwrap_or_else(|| panic!("unversioned {r}"));
                assert!(find_asset(name).is_some(), "{name}");
            }
        }
        for (name, _, body) in ASSETS {
            for r in relative_refs(body) {
                assert!(find_asset(&r).is_some(), "{name} imports unregistered {r}");
            }
        }
    }
}
