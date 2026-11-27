//! D's exact v1 HTTP upload/preview/export paths. Mount only below a host
//! middleware that verifies the current session, membership, CSRF and origin.
//! The host creates VerifiedMedia; there is no Deserialize implementation.
use crate::export::{build_zip, Branding, Claim, DownloadKind, ExportSnapshot, Signer};
use crate::store::{now, Access, CreateUpload, GuardedReader, CHUNK_BYTES};
use crate::worker::{Central, MediaWorker};
use crate::{authorize, Action, Check, Error, Gate, Kind, Principal, Result};
use axum::{
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{Read, Seek, SeekFrom},
    sync::Arc,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct VerifiedMedia(pub Principal);
/// All methods must consult the current central state, never browser roles or
/// a cached export snapshot. Concrete authority is injected by A's host.
pub trait Authority: Gate {
    fn project_revision(&self, p: &Principal, project: Uuid) -> Result<u64>;
    fn preview(&self, p: &Principal, clip: Uuid) -> Result<(Uuid, u64)>;
    fn export_snapshot(&self, p: &Principal, export: Uuid) -> Result<ExportSnapshot>;
    fn branding(&self, p: &Principal) -> Result<Branding>;
}
#[derive(Clone)]
pub struct MediaApi {
    pub worker: Arc<MediaWorker>,
    pub gate: Arc<dyn Gate>,
    pub authority: Arc<dyn Authority>,
    pub central: Arc<dyn Central>,
    pub signer: Arc<Signer>,
    pub max_zip_bytes: u64,
}
impl MediaApi {
    pub fn router(self) -> Router {
        let prefix = "/api/community-clips/v1/guilds/{guild_id}";
        Router::new()
            .route(
                &format!("{prefix}/projects/{{project_id}}/uploads"),
                post(create),
            )
            .route(
                &format!("{prefix}/projects/{{project_id}}/uploads/{{upload_id}}"),
                get(offset).head(head_offset).merge(patch(chunk)),
            )
            .route(
                &format!("{prefix}/projects/{{project_id}}/uploads/{{upload_id}}/complete"),
                post(complete),
            )
            .route(&format!("{prefix}/clips/{{clip_id}}/preview"), get(preview))
            .route(
                &format!("{prefix}/exports/{{export_id}}/download"),
                get(export),
            )
            .route(
                &format!("{prefix}/exports/{{export_id}}/signed-download"),
                post(sign_export),
            )
            .route(&format!("{prefix}/downloads/{{token}}"), get(redeem))
            .layer(DefaultBodyLimit::max(CHUNK_BYTES as usize))
            .with_state(self)
    }
}
fn principal(guild: &str, v: VerifiedMedia) -> Result<Principal> {
    if guild != v.0.guild_id {
        return Err(Error::NotFound);
    }
    v.0.validate()?;
    Ok(v.0)
}
fn data(v: Value) -> Response {
    Json(json!({"data":v,"request_id":Uuid::new_v4()})).into_response()
}
pub(crate) fn err(e: Error) -> Response {
    let (status, code) = match e {
        Error::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
        Error::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        Error::Conflict => (StatusCode::CONFLICT, "conflict"),
        Error::Invalid => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_media"),
        Error::Limit => (StatusCode::PAYLOAD_TOO_LARGE, "limit"),
        Error::Busy => (StatusCode::SERVICE_UNAVAILABLE, "media_busy"),
        Error::Provider | Error::Storage => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
    };
    let mut response = (
        status,
        Json(json!({"code":code,"message":e.to_string(),"request_id":Uuid::new_v4()})),
    )
        .into_response();
    if matches!(e, Error::Busy) {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}
async fn run(f: impl FnOnce() -> Result<Response> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => err(e),
        Err(_) => err(Error::Storage),
    }
}
fn key(h: &HeaderMap) -> Result<Uuid> {
    h.get("idempotency-key")
        .and_then(|s| s.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|k| !k.is_nil())
        .ok_or(Error::Invalid)
}
fn offset_header(h: &HeaderMap) -> Result<u64> {
    let s = h
        .get("upload-offset")
        .and_then(|v| v.to_str().ok())
        .ok_or(Error::Invalid)?;
    decimal(s)
}
fn decimal(s: &str) -> Result<u64> {
    let n = s.parse::<u64>().map_err(|_| Error::Invalid)?;
    if n.to_string() != s {
        return Err(Error::Invalid);
    }
    Ok(n)
}
#[derive(Deserialize)]
struct Create {
    revision: Option<u64>,
    kind: Kind,
    filename: String,
    size_bytes: String,
    sha256: Option<String>,
}
async fn create(
    State(a): State<MediaApi>,
    Path((guild, project)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
    Json(r): Json<Create>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let rev = a.authority.project_revision(&p, project)?;
        if r.revision.is_some_and(|expected| expected != rev) {
            return Err(Error::Conflict);
        }
        let u = a.worker.store.create(
            &p,
            CreateUpload {
                project_id: project,
                project_revision: rev,
                kind: r.kind,
                filename: r.filename,
                size_bytes: decimal(&r.size_bytes)?,
                sha256: r.sha256,
                operation_key: key(&h)?,
            },
            a.gate.as_ref(),
        )?;
        Ok(data(
            json!({"upload_id":u.upload_id,"offset":u.offset,"chunk_bytes":u.chunk_bytes}),
        ))
    })
    .await
}
async fn offset(
    State(a): State<MediaApi>,
    Path((guild, project, id)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let u = a.worker.store.offset(&p, project, id, a.gate.as_ref())?;
        Ok(data(
            json!({"upload_id":id,"offset":u.offset,"chunk_bytes":u.chunk_bytes}),
        ))
    })
    .await
}
async fn head_offset(
    State(a): State<MediaApi>,
    Path((guild, project, id)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let u = a.worker.store.offset(&p, project, id, a.gate.as_ref())?;
        let mut r = StatusCode::NO_CONTENT.into_response();
        r.headers_mut().insert(
            "upload-offset",
            HeaderValue::from_str(&u.offset.to_string()).map_err(|_| Error::Storage)?,
        );
        r.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        Ok(r)
    })
    .await
}
async fn chunk(
    State(a): State<MediaApi>,
    Path((guild, project, id)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
    bytes: Bytes,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        key(&h)?;
        if h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
            != Some("application/offset+octet-stream")
        {
            return Err(Error::Invalid);
        }
        let u =
            a.worker
                .store
                .append(&p, project, id, offset_header(&h)?, &bytes, a.gate.as_ref())?;
        Ok(data(json!({"offset":u.offset})))
    })
    .await
}
async fn complete(
    State(a): State<MediaApi>,
    Path((guild, project, id)): Path<(String, Uuid, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        key(&h)?;
        let (revision, kind) = a
            .worker
            .store
            .upload_binding(&p, project, id, a.gate.as_ref())?;
        a.worker.complete_upload(
            &p,
            project,
            revision,
            id,
            kind,
            a.gate.as_ref(),
            a.central.as_ref(),
        )?;
        Ok(data(
            json!({"upload_id":id,"project_revision":revision,"kind":kind,"verified":true}),
        ))
    })
    .await
}
// One bounded range; no multipart range parsing or arbitrary offsets. Never send
// a response whose Content-Length exceeds the actual authorized file length.
fn range(h: &HeaderMap, size: u64) -> Result<Option<(u64, u64)>> {
    let Some(v) = h.get(header::RANGE) else {
        return Ok(None);
    };
    let s = v
        .to_str()
        .map_err(|_| Error::Invalid)?
        .strip_prefix("bytes=")
        .ok_or(Error::Invalid)?;
    let (start, end) = s.split_once('-').ok_or(Error::Invalid)?;
    if size == 0 {
        return Err(Error::Invalid);
    }
    if start.is_empty() {
        let n = decimal(end)?;
        if n == 0 {
            return Err(Error::Invalid);
        }
        return Ok(Some((size.saturating_sub(n), size - 1)));
    }
    let start = decimal(start)?;
    let end = if end.is_empty() {
        size - 1
    } else {
        decimal(end)?.min(size - 1)
    };
    if start > end || start >= size {
        return Err(Error::Invalid);
    }
    Ok(Some((start, end)))
}
fn stream<R: Read + Send + 'static>(
    mut reader: R,
    mime: &str,
    filename: Option<&str>,
    length: Option<u64>,
    status: StatusCode,
) -> Result<Response> {
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<Bytes, std::io::Error>>(2);
    // The blocking worker terminates immediately when the receiver disconnects.
    std::thread::spawn(move || {
        let mut buf = vec![0; 65536];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .blocking_send(Ok(Bytes::copy_from_slice(&buf[..n])))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
    });
    let mut r = Response::new(Body::from_stream(
        tokio_stream::wrappers::ReceiverStream::new(rx),
    ));
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(mime).map_err(|_| Error::Storage)?,
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    if let Some(n) = length {
        h.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&n.to_string()).map_err(|_| Error::Storage)?,
        );
    }
    if let Some(f) = filename {
        h.insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_str(&format!("attachment; filename=\"{f}\""))
                .map_err(|_| Error::Storage)?,
        );
    }
    Ok(r)
}
fn preview_file(
    a: &MediaApi,
    p: Principal,
    clip: Uuid,
    id: Uuid,
    revision: u64,
    h: &HeaderMap,
    expiry: u64,
) -> Result<Response> {
    let reader: GuardedReader = a.worker.store.open(
        a.gate.clone(),
        Access {
            principal: p,
            action: Action::Preview,
            resource: clip,
            revision: Some(revision),
            asset: id,
            lease: None,
        },
        expiry,
    )?;
    review_stream(reader, h)
}
/// Only callers holding a GuardedReader obtained through an authenticated gate.
pub fn review_stream(mut reader: GuardedReader, h: &HeaderMap) -> Result<Response> {
    let size = reader.metadata.size_bytes;
    let mime = reader.metadata.native.mime.clone();
    let rg = match range(h, size) {
        Ok(v) => v,
        Err(_) => {
            let mut r = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            r.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{size}")).map_err(|_| Error::Storage)?,
            );
            return Ok(r);
        }
    };
    let mut r = if let Some((start, end)) = rg {
        reader.seek(SeekFrom::Start(start))?;
        let mut r = stream(
            reader.take(end - start + 1),
            &mime,
            None,
            Some(end - start + 1),
            StatusCode::PARTIAL_CONTENT,
        )?;
        r.headers_mut().insert(
            header::CONTENT_RANGE,
            HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
                .map_err(|_| Error::Storage)?,
        );
        r
    } else {
        stream(reader, &mime, None, Some(size), StatusCode::OK)?
    };
    r.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    Ok(r)
}
async fn preview(
    State(a): State<MediaApi>,
    Path((guild, clip)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let (id, rev) = a.authority.preview(&p, clip)?;
        preview_file(&a, p, clip, id, rev, &h, now() + 300)
    })
    .await
}
fn export_file(a: &MediaApi, p: &Principal, id: Uuid, expiry: u64) -> Result<Response> {
    let mut s = a.authority.export_snapshot(p, id)?;
    if s.export_id != id {
        return Err(Error::Forbidden);
    }
    s.expires_at = s.expires_at.min(expiry);
    let b = a.authority.branding(p)?;
    let r = build_zip(&a.worker.store, a.gate.clone(), p, &s, &b, a.max_zip_bytes)?;
    stream(
        r,
        "application/zip",
        Some("community-clips.zip"),
        None,
        StatusCode::OK,
    )
}
async fn export(
    State(a): State<MediaApi>,
    Path((guild, id)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        export_file(&a, &p, id, now() + 300)
    })
    .await
}
async fn sign_export(
    State(a): State<MediaApi>,
    Path((guild, id)): Path<(String, Uuid)>,
    Extension(v): Extension<VerifiedMedia>,
) -> Response {
    run(move||{
        let p=principal(&guild,v)?;
        let snapshot=a.authority.export_snapshot(&p,id)?;
        let m=snapshot.validate(&p)?;
        let c=Claim{principal:p,kind:DownloadKind::Export,resource:id,asset:None,revision:Some(m.revision),expires:snapshot.expires_at.min(now()+120)};
        let token=a.signer.issue(&c,a.gate.as_ref())?;
        Ok(data(json!({"url":format!("/api/community-clips/v1/guilds/{guild}/downloads/{token}"),"expires_at_unix":c.expires})))
    }).await
}
async fn redeem(
    State(a): State<MediaApi>,
    Path((guild, token)): Path<(String, String)>,
    Extension(v): Extension<VerifiedMedia>,
    h: HeaderMap,
) -> Response {
    run(move || {
        let p = principal(&guild, v)?;
        let c = a.signer.redeem(&token, &p, a.gate.as_ref())?;
        match c.kind {
            DownloadKind::Export => export_file(&a, &p, c.resource, c.expires),
            DownloadKind::Preview => preview_file(
                &a,
                p,
                c.resource,
                c.asset.ok_or(Error::Invalid)?,
                c.revision.ok_or(Error::Invalid)?,
                &h,
                c.expires,
            ),
        }
    })
    .await
}
/// Guard host integrations that resolve uploads at creation time. Exposed only
/// for testing or a trusted host; all actual store operations recheck.
pub fn check_project(gate: &dyn Gate, p: &Principal, project: Uuid, revision: u64) -> Result<()> {
    authorize(
        gate,
        &Check {
            principal: p,
            action: Action::Upload,
            resource: project,
            revision: Some(revision),
            asset: None,
            lease: None,
        },
    )
}
