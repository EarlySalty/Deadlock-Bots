use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use axum::body::Bytes;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use dl_clip_studio::model::Action;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::auth::{self, Bucket};
use super::{ApiResult, Fail, Shared, Studio};

pub const CHUNK_MAX: usize = 8 * 1024 * 1024;
const CHUNK_HASH_HEADER: &str = "x-chunk-sha256";
const CLIP_EXTENSIONS: [&str; 4] = ["mp4", "mov", "webm", "mkv"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadKind {
    Clip,
    Final,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sidecar {
    pub owner: u64,
    pub kind: UploadKind,
    pub size: u64,
    pub ext: String,
    pub created_at: i64,
}

#[derive(Debug, Deserialize)]
pub struct StartRequest {
    pub kind: UploadKind,
    pub size: u64,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct ChunkQuery {
    pub offset: u64,
}

#[derive(Default)]
pub struct Busy(Mutex<HashSet<String>>);

impl Busy {
    fn claim(&self, id: &str) -> Option<BusyGuard<'_>> {
        let mut set = self.0.lock().unwrap_or_else(|p| p.into_inner());
        set.insert(id.to_string()).then(|| BusyGuard {
            busy: self,
            id: id.to_string(),
        })
    }
}

struct BusyGuard<'a> {
    busy: &'a Busy,
    id: String,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.busy
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.id);
    }
}

static BUSY: std::sync::OnceLock<Busy> = std::sync::OnceLock::new();

fn busy() -> &'static Busy {
    BUSY.get_or_init(Busy::default)
}

fn valid_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok()
}

fn incoming(studio: &Studio) -> PathBuf {
    studio.cfg.storage_root.join("incoming")
}

pub fn data_path(studio: &Studio, id: &str) -> PathBuf {
    incoming(studio).join(format!("{id}.part"))
}

fn sidecar_path(studio: &Studio, id: &str) -> PathBuf {
    incoming(studio).join(format!("{id}.json"))
}

fn extension(kind: UploadKind, name: &str) -> Option<String> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    match kind {
        UploadKind::Clip if CLIP_EXTENSIONS.contains(&ext.as_str()) => Some(ext),
        UploadKind::Final if ext == "mp4" => Some(ext),
        _ => None,
    }
}

pub fn disk_has_room(studio: &Studio, needed: u64) -> bool {
    fs2::available_space(&studio.cfg.storage_root)
        .map(|free| free >= needed.saturating_add(studio.cfg.disk_reserve_bytes))
        .unwrap_or(false)
}

async fn read_sidecar(studio: &Studio, id: &str) -> ApiResult<Sidecar> {
    let raw = tokio::fs::read(sidecar_path(studio, id))
        .await
        .map_err(|_| Fail::new(StatusCode::NOT_FOUND, "Upload nicht gefunden."))?;
    serde_json::from_slice(&raw).map_err(|_| Fail::internal())
}

async fn received(studio: &Studio, id: &str) -> u64 {
    tokio::fs::metadata(data_path(studio, id))
        .await
        .map(|meta| meta.len())
        .unwrap_or(0)
}

async fn owned(studio: &Studio, id: &str, owner: u64) -> ApiResult<Sidecar> {
    if !valid_id(id) {
        return Err(Fail::new(StatusCode::NOT_FOUND, "Upload nicht gefunden."));
    }
    let sidecar = read_sidecar(studio, id).await?;
    if sidecar.owner != owner {
        return Err(Fail::new(StatusCode::NOT_FOUND, "Upload nicht gefunden."));
    }
    Ok(sidecar)
}

fn required_action(kind: UploadKind) -> Action {
    match kind {
        UploadKind::Clip => Action::Submit,
        UploadKind::Final => Action::Publish,
    }
}

pub async fn start(
    State(studio): State<Shared>,
    headers: HeaderMap,
    Json(request): Json<StartRequest>,
) -> ApiResult<Json<Value>> {
    let access = auth::resolve(&studio, &headers).await;
    let viewer = auth::guard_write(
        &studio,
        &headers,
        &access,
        required_action(request.kind),
        Bucket::Submit,
    )?;
    if request.kind == UploadKind::Clip && !studio.settings().enabled {
        return Err(Fail::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Einreichungen sind gerade geschlossen.",
        ));
    }
    let ext = extension(request.kind, &request.name).ok_or_else(|| {
        Fail::bad_request(match request.kind {
            UploadKind::Clip => "Bitte eine Videodatei im Format MP4, MOV, WebM oder MKV wählen.",
            UploadKind::Final => "Das fertige Video muss eine MP4-Datei sein.",
        })
    })?;
    if request.size == 0 || request.size > studio.cfg.max_upload_bytes {
        return Err(Fail::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Die Datei ist zu groß. Erlaubt sind bis zu {} MB.",
                studio.cfg.max_upload_bytes / (1024 * 1024)
            ),
        ));
    }
    if !disk_has_room(&studio, request.size) {
        return Err(Fail::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "Der Speicher ist gerade voll. Bitte später erneut versuchen.",
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let sidecar = Sidecar {
        owner: viewer.session.user_id,
        kind: request.kind,
        size: request.size,
        ext,
        created_at: chrono::Utc::now().timestamp(),
    };
    let raw = serde_json::to_vec(&sidecar).map_err(|_| Fail::internal())?;
    tokio::fs::write(sidecar_path(&studio, &id), raw)
        .await
        .map_err(|error| {
            tracing::error!(%error, "Clip Studio: Upload-Datei nicht anlegbar");
            Fail::internal()
        })?;
    tokio::fs::File::create(data_path(&studio, &id))
        .await
        .map_err(|_| Fail::internal())?;
    Ok(Json(
        json!({ "ok": true, "id": id, "received": 0, "chunk": CHUNK_MAX }),
    ))
}

pub async fn status(
    State(studio): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> ApiResult<Json<Value>> {
    let access = auth::resolve(&studio, &headers).await;
    let session = access
        .session()
        .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "Bitte zuerst anmelden."))?;
    let sidecar = owned(&studio, &id, session.user_id).await?;
    Ok(Json(json!({
        "ok": true,
        "received": received(&studio, &id).await,
        "size": sidecar.size,
    })))
}

fn chunk_hash_ok(headers: &HeaderMap, body: &[u8]) -> bool {
    let expected = headers
        .get(CHUNK_HASH_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    hex::encode(Sha256::digest(body)) == expected.to_ascii_lowercase()
}

pub async fn chunk(
    State(studio): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<ChunkQuery>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let access = auth::resolve(&studio, &headers).await;
    auth::check_origin(&headers, &studio.cfg.public_origin)?;
    let session = access
        .session()
        .ok_or_else(|| Fail::new(StatusCode::UNAUTHORIZED, "Bitte zuerst anmelden."))?
        .clone();
    let sidecar = owned(&studio, &id, session.user_id).await?;
    access.require(required_action(sidecar.kind))?;
    studio.limiter.hit(session.user_id, Bucket::Chunk)?;
    if body.is_empty() || body.len() > CHUNK_MAX {
        return Err(Fail::bad_request("Ungültiger Upload-Abschnitt."));
    }
    if !chunk_hash_ok(&headers, &body) {
        return Err(Fail::bad_request(
            "Prüfsumme passt nicht. Der Abschnitt wird erneut gesendet.",
        ));
    }
    let Some(_guard) = busy().claim(&id) else {
        return Err(Fail::new(StatusCode::CONFLICT, "Upload läuft bereits."));
    };
    let have = received(&studio, &id).await;
    if query.offset != have {
        return Ok(Json(
            json!({ "ok": false, "received": have, "resume": true }),
        ));
    }
    let body_len = u64::try_from(body.len()).unwrap_or(u64::MAX);
    if have.saturating_add(body_len) > sidecar.size {
        return Err(Fail::bad_request("Mehr Daten als angekündigt."));
    }
    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(data_path(&studio, &id))
        .await
        .map_err(|_| Fail::internal())?;
    file.write_all(&body).await.map_err(|error| {
        tracing::error!(%error, "Clip Studio: Upload-Abschnitt nicht schreibbar");
        Fail::internal()
    })?;
    file.flush().await.map_err(|_| Fail::internal())?;
    Ok(Json(
        json!({ "ok": true, "received": have + body_len, "size": sidecar.size }),
    ))
}

pub struct Finished {
    pub path: PathBuf,
    pub ext: String,
}

pub async fn finish(
    studio: &Studio,
    id: &str,
    owner: u64,
    kind: UploadKind,
) -> ApiResult<Finished> {
    let sidecar = owned(studio, id, owner).await?;
    if sidecar.kind != kind {
        return Err(Fail::bad_request("Falsche Upload-Art."));
    }
    if received(studio, id).await != sidecar.size {
        return Err(Fail::bad_request("Der Upload ist noch nicht vollständig."));
    }
    let _ = tokio::fs::remove_file(sidecar_path(studio, id)).await;
    Ok(Finished {
        path: data_path(studio, id),
        ext: sidecar.ext,
    })
}

pub async fn sweep_stale(studio: &Studio, max_age_secs: i64) {
    let Ok(mut entries) = tokio::fs::read_dir(incoming(studio)).await else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(
            u64::try_from(max_age_secs).unwrap_or(0),
        ))
        .unwrap_or(std::time::UNIX_EPOCH);
    while let Ok(Some(entry)) = entries.next_entry().await {
        let stale = entry
            .metadata()
            .await
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified < cutoff);
        if stale {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}
