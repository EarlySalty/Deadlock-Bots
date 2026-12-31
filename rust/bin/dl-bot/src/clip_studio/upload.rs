use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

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
const INLINE_HASH_MAX: usize = 64 * 1024;
const CHUNK_HASH_HEADER: &str = "x-chunk-sha256";
const CLIP_EXTENSIONS: [&str; 4] = ["mp4", "mov", "webm", "mkv"];
const THUMBNAIL_EXTENSIONS: [&str; 3] = ["jpg", "jpeg", "png"];
const THUMBNAIL_STORED: [&str; 2] = ["jpg", "png"];
pub const THUMBNAIL_MAX: u64 = 2 * 1024 * 1024;

pub const YOUTUBE_PENDING: &str = "Die Veröffentlichung auf YouTube ist noch nicht freigeschaltet.";
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UploadKind {
    Clip,
    Final,
    Thumbnail,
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
        UploadKind::Thumbnail if THUMBNAIL_EXTENSIONS.contains(&ext.as_str()) => Some(ext),
        _ => None,
    }
}

pub const RESERVATION_IDLE: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct Admission {
    lock: tokio::sync::Mutex<()>,
    imports: AtomicU64,
}

pub struct ImportReservation<'a> {
    admission: &'a Admission,
    bytes: u64,
}

impl Drop for ImportReservation<'_> {
    fn drop(&mut self) {
        self.admission
            .imports
            .fetch_sub(self.bytes, Ordering::SeqCst);
    }
}

async fn reservation_is_live(studio: &Studio, id: &str) -> bool {
    last_activity(&incoming(studio), &sidecar_path(studio, id))
        .await
        .is_some_and(|at| !at.elapsed().is_ok_and(|idle| idle >= RESERVATION_IDLE))
}

pub async fn admits(studio: &Studio, needed: u64) -> bool {
    let reserved = pending_bytes(studio)
        .await
        .saturating_add(studio.admission.imports.load(Ordering::SeqCst));
    disk_has_room(studio, reserved.saturating_add(needed))
}

pub async fn reserve_import(studio: &Studio) -> Option<ImportReservation<'_>> {
    let _admission = studio.admission.lock.lock().await;
    let bytes = studio.cfg.max_upload_bytes;
    if !admits(studio, bytes).await {
        return None;
    }
    studio.admission.imports.fetch_add(bytes, Ordering::SeqCst);
    Some(ImportReservation {
        admission: &studio.admission,
        bytes,
    })
}

pub async fn open_for_chunk(
    studio: &Studio,
    id: &str,
    remaining: u64,
    chunk: u64,
) -> ApiResult<tokio::fs::File> {
    let _admission = studio.admission.lock.lock().await;
    let has_room = if reservation_is_live(studio, id).await {
        disk_has_room(studio, chunk)
    } else {
        admits(studio, remaining).await
    };
    if !has_room {
        return Err(disk_full());
    }
    let file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(data_path(studio, id))
        .await
        .map_err(|_| Fail::internal())?
        .into_std()
        .await;
    file.set_modified(SystemTime::now())
        .map_err(|_| Fail::internal())?;
    Ok(tokio::fs::File::from_std(file))
}

pub async fn pending_bytes(studio: &Studio) -> u64 {
    let dir = incoming(studio);
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return 0;
    };
    let mut pending = 0_u64;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Ok(sidecar) = read_sidecar(studio, id).await else {
            continue;
        };
        if !reservation_is_live(studio, id).await {
            continue;
        }
        pending = pending.saturating_add(sidecar.size.saturating_sub(received(studio, id).await));
    }
    pending
}

fn disk_has_room(studio: &Studio, needed: u64) -> bool {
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
        UploadKind::Final | UploadKind::Thumbnail => Action::Publish,
    }
}

fn size_limit(studio: &Studio, kind: UploadKind) -> u64 {
    match kind {
        UploadKind::Thumbnail => THUMBNAIL_MAX.min(studio.cfg.max_upload_bytes),
        UploadKind::Clip | UploadKind::Final => studio.cfg.max_upload_bytes,
    }
}

fn disk_full() -> Fail {
    Fail::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "Der Speicher ist gerade voll. Bitte später erneut versuchen.",
    )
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
    if request.kind != UploadKind::Clip && !studio.youtube_ready() {
        return Err(Fail::new(StatusCode::SERVICE_UNAVAILABLE, YOUTUBE_PENDING));
    }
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
            UploadKind::Thumbnail => "Das Vorschaubild muss eine JPG- oder PNG-Datei sein.",
        })
    })?;
    let limit = size_limit(&studio, request.kind);
    if request.size == 0 {
        return Err(Fail::bad_request(
            "Die Datei ist leer. Bitte eine Datei mit Inhalt wählen.",
        ));
    }
    if request.size > limit {
        return Err(Fail::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "Die Datei ist zu groß. Erlaubt sind bis zu {} MB.",
                limit / (1024 * 1024)
            ),
        ));
    }
    let _admission = studio.admission.lock.lock().await;
    if !admits(&studio, request.size).await {
        return Err(disk_full());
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
        "chunk": CHUNK_MAX,
    })))
}

async fn chunk_hash(body: &Bytes) -> ApiResult<String> {
    if body.len() <= INLINE_HASH_MAX {
        return Ok(hex::encode(Sha256::digest(body)));
    }
    let body = body.clone();
    tokio::task::spawn_blocking(move || hex::encode(Sha256::digest(&body)))
        .await
        .map_err(|error| {
            tracing::error!(%error, "Clip Studio: Prüfsumme nicht berechenbar");
            Fail::internal()
        })
}

fn chunk_hash_ok(headers: &HeaderMap, actual: &str) -> bool {
    let expected = headers
        .get(CHUNK_HASH_HEADER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    actual == expected.to_ascii_lowercase()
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
    if !chunk_hash_ok(&headers, &chunk_hash(&body).await?) {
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
    let mut file = open_for_chunk(&studio, &id, sidecar.size - have, body_len).await?;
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

fn image_extension(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else {
        None
    }
}

async fn file_head(path: &Path) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut head = Vec::with_capacity(8);
    tokio::fs::File::open(path)
        .await?
        .take(8)
        .read_to_end(&mut head)
        .await?;
    Ok(head)
}

pub async fn finish_thumbnail(studio: &Studio, id: &str, owner: u64) -> ApiResult<Finished> {
    let finished = finish(studio, id, owner, UploadKind::Thumbnail).await?;
    let head = file_head(&finished.path)
        .await
        .map_err(|_| Fail::internal())?;
    let Some(ext) = image_extension(&head) else {
        let _ = tokio::fs::remove_file(&finished.path).await;
        return Err(Fail::bad_request(
            "Das Vorschaubild ist kein gültiges JPG- oder PNG-Bild.",
        ));
    };
    Ok(Finished {
        path: finished.path,
        ext: ext.to_string(),
    })
}

pub fn thumbnail_relative(final_relative: &str, ext: &str) -> String {
    let stem = Path::new(final_relative).with_extension("");
    format!("{}.thumb.{ext}", stem.display())
}

pub fn thumbnail_candidates(final_relative: &str) -> Vec<String> {
    THUMBNAIL_STORED
        .iter()
        .map(|ext| thumbnail_relative(final_relative, ext))
        .collect()
}

pub async fn existing_thumbnail(studio: &Studio, final_relative: &str) -> Option<PathBuf> {
    for relative in thumbnail_candidates(final_relative) {
        let path = studio.cfg.storage_root.join(relative);
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            return Some(path);
        }
    }
    None
}

pub async fn sweep_stale(studio: &Studio, max_age_secs: i64) {
    let dir = incoming(studio);
    let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
        return;
    };
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(
            u64::try_from(max_age_secs).unwrap_or(0),
        ))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if last_activity(&dir, &path)
            .await
            .is_some_and(|at| at < cutoff)
        {
            let _ = tokio::fs::remove_file(&path).await;
        }
    }
}

async fn modified(path: &Path) -> Option<SystemTime> {
    tokio::fs::metadata(path).await.ok()?.modified().ok()
}

async fn last_activity(dir: &Path, path: &Path) -> Option<SystemTime> {
    let own = modified(path).await?;
    let stem = path.file_stem().and_then(|stem| stem.to_str())?;
    let sibling = match path.extension().and_then(|ext| ext.to_str()) {
        Some("json") => dir.join(format!("{stem}.part")),
        Some("part") => dir.join(format!("{stem}.json")),
        _ => return Some(own),
    };
    Some(modified(&sibling).await.map_or(own, |other| own.max(other)))
}
