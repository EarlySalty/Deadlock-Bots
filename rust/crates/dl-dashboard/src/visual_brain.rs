use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Instant, SystemTime};

use axum::body::{Body, Bytes};
use axum::extract::rejection::JsonRejection;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::Mutex;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::web::{err_text, DashboardApp};

const MAX_NODES: usize = 1500;
const MAX_LINKS: usize = 6000;
const MAX_SOURCE_BYTES: u64 = 1024 * 1024 * 1024;
const KNOWLEDGE_RETRIEVAL_URL: &str = "http://127.0.0.1:8896/public/v1/retrieve";
const MAX_RETRIEVAL_BYTES: usize = 128 * 1024;

#[derive(Deserialize)]
struct Config {
    site_root: PathBuf,
    #[serde(default)]
    knowledge_status_path: Option<PathBuf>,
    #[serde(default)]
    game_status_path: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct KnowledgeStatus {
    schema_version: u32,
    generated_at: String,
    active_snapshot: String,
    refresh_status: RefreshStatus,
    repositories: Vec<RepositoryStatus>,
    totals: KnowledgeCounts,
    gaps: Vec<KnowledgeGap>,
    #[serde(skip_deserializing, default)]
    game_snapshot: Option<GameSnapshot>,
}

#[derive(Deserialize, Serialize)]
struct GameSnapshot {
    schema_version: u32,
    state: GameSnapshotState,
    generation: String,
    rendered_at: String,
    entries: u64,
    provenance: std::collections::BTreeMap<String, GameSourceStatus>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum GameSnapshotState {
    Ready,
}

#[derive(Deserialize, Serialize)]
struct GameSourceStatus {
    entries: u64,
    latest_fetched_at: Option<String>,
    revisions: std::collections::BTreeMap<String, Option<String>>,
}

fn timestamp_valid(value: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

fn hex_digest_valid(value: &str, size: usize) -> bool {
    value.len() == size && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn read_game_status(path: &Path) -> Result<GameSnapshot, String> {
    let status: GameSnapshot = read_status_json(path).await?;
    if status.schema_version != 1
        || !hex_digest_valid(&status.generation, 64)
        || !timestamp_valid(&status.rendered_at)
        || status.provenance.len() > 32
        || status.provenance.iter().any(|(name, source)| {
            name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                || source
                    .latest_fetched_at
                    .as_deref()
                    .is_some_and(|value| !timestamp_valid(value))
                || source.revisions.len() > 64
                || source.revisions.iter().any(|(sha, date)| {
                    !hex_digest_valid(sha, 40)
                        || date.as_deref().is_some_and(|value| !timestamp_valid(value))
                })
        })
    {
        return Err(format!(
            "{}: Spielstand verletzt den Vertrag",
            path.display()
        ));
    }
    Ok(status)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum RefreshStatus {
    Ok,
    Failed,
}

#[derive(Deserialize, Serialize)]
struct KnowledgeCounts {
    public_documents: u64,
    verified_documents: u64,
    pending_review: u64,
    excluded_documents: u64,
}

#[derive(Deserialize, Serialize)]
struct RepositoryStatus {
    id: String,
    label: String,
    revision: String,
    #[serde(flatten)]
    counts: KnowledgeCounts,
    last_verified_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum GapStatus {
    PendingReview,
    Excluded,
}

#[derive(Deserialize, Serialize)]
struct KnowledgeGap {
    source_id: String,
    title: String,
    reason: String,
    status: GapStatus,
}

/// A fixed, configured snapshot; never accepts a caller-supplied file path.
pub async fn knowledge_status(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return private_response(response);
    }
    match load_knowledge_status(&app).await {
        Ok(status) => private_response(axum::Json(status).into_response()),
        Err(cause) => {
            tracing::error!(%cause, "Wissensprüfstand nicht lesbar");
            private_response(err_text(
                503,
                "Noch kein belegter Wissensprüfstand verfügbar.",
            ))
        }
    }
}

async fn load_knowledge_status(app: &DashboardApp) -> Result<KnowledgeStatus, String> {
    let repo = app.repo_root().ok_or("Kein Repository-Pfad gesetzt")?;
    let config = tokio::fs::read(repo.join("assets/visual-brain.json"))
        .await
        .map_err(|error| format!("assets/visual-brain.json: {error}"))?;
    let config: Config = serde_json::from_slice(&config)
        .map_err(|error| format!("assets/visual-brain.json: {error}"))?;
    let path = config
        .knowledge_status_path
        .filter(|path| path.is_absolute())
        .ok_or("knowledge_status_path fehlt oder ist nicht absolut")?;
    let mut status = read_knowledge_status(&path).await?;
    if let Some(path) = config.game_status_path.filter(|path| path.is_absolute()) {
        status.game_snapshot = read_game_status(&path).await.ok();
    }
    Ok(status)
}

async fn read_status_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let failed = |cause: String| format!("{}: {cause}", path.display());
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| failed(error.to_string()))?;
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| failed(error.to_string()))?;
    if bytes.len() > 1024 * 1024 {
        return Err(failed("größer als 1 MiB".to_string()));
    }
    serde_json::from_slice(&bytes).map_err(|error| failed(error.to_string()))
}

async fn read_knowledge_status(path: &Path) -> Result<KnowledgeStatus, String> {
    let status: KnowledgeStatus = read_status_json(path).await?;
    if status.schema_version != 1
        || chrono::DateTime::parse_from_rfc3339(&status.generated_at).is_err()
    {
        return Err(format!(
            "{}: Schema-Version oder Zeitstempel ungültig",
            path.display()
        ));
    }
    Ok(status)
}

#[cfg(test)]
mod knowledge_status_tests {
    use super::*;

    #[tokio::test]
    async fn spielstatus_uebernimmt_nur_validierte_oeffentliche_provenienz() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("game-status.json");
        let mut value = serde_json::json!({"schema_version":1,"state":"ready","generation":"a".repeat(64),"rendered_at":"2026-09-20T00:00:00Z","entries":1,"provenance":{"deadlock_data":{"entries":1,"latest_fetched_at":"2026-09-16T00:00:00Z","revisions":{"0123456789012345678901234567890123456789":"2026-09-12T00:00:00Z"}}},"snapshot":"/private/source"});
        std::fs::write(&path, value.to_string()).expect("fixture");
        let output =
            serde_json::to_value(read_game_status(&path).await.expect("status")).expect("JSON");
        assert!(output.get("snapshot").is_none());
        assert_eq!(
            output["provenance"]["deadlock_data"]["latest_fetched_at"],
            "2026-09-16T00:00:00Z"
        );
        value["provenance"]["deadlock_data"]["latest_fetched_at"] = serde_json::json!("heute");
        std::fs::write(&path, value.to_string()).expect("fixture");
        assert!(read_game_status(&path).await.is_err());
        assert!(read_game_status(&dir.path().join("missing.json"))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn status_ist_typisiert_begrenzt_und_keine_rohdatei() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("status.json");
        let value = serde_json::json!({
            "schema_version": 1, "generated_at": "2026-09-20T00:00:00Z",
            "active_snapshot":"abc123", "refresh_status":"ok",
            "repositories":[], "gaps":[],
            "totals":{"public_documents":3,"verified_documents":1,"pending_review":2,"excluded_documents":0},
            "debug_private_path":"must-not-be-returned"
        });
        std::fs::write(&path, value.to_string()).expect("fixture");
        let status = read_knowledge_status(&path).await.expect("status");
        let output = serde_json::to_value(status).expect("json");
        assert_eq!(output["totals"]["verified_documents"], 1);
        assert!(output["game_snapshot"].is_null());
        assert!(output.get("debug_private_path").is_none());
        std::fs::write(&path, vec![b' '; 1024 * 1024 + 1]).expect("oversize fixture");
        assert!(read_knowledge_status(&path).await.is_err());
        std::fs::write(&path, "{}").expect("invalid fixture");
        assert!(read_knowledge_status(&path).await.is_err());
    }
}

fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

#[derive(Default, Deserialize)]
struct Metadata {
    #[serde(default, deserialize_with = "null_as_default")]
    kind: String,
    #[serde(default, deserialize_with = "null_as_default")]
    doc_group: String,
    #[serde(default, deserialize_with = "null_as_default")]
    stand: String,
}

#[derive(Deserialize)]
struct RawNode {
    id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    label: String,
    #[serde(default, deserialize_with = "null_as_default")]
    source_file: String,
    #[serde(default, deserialize_with = "null_as_default")]
    source_location: String,
    #[serde(default, deserialize_with = "null_as_default")]
    metadata: Metadata,
}

#[derive(Clone, Deserialize, Serialize)]
struct Link {
    source: String,
    target: String,
    #[serde(default, deserialize_with = "null_as_default")]
    relation: String,
    #[serde(default, deserialize_with = "null_as_default")]
    confidence: String,
}

#[derive(Deserialize)]
struct RawGraph {
    nodes: Vec<RawNode>,
    links: Vec<Link>,
}

#[derive(Serialize)]
struct Node {
    id: String,
    label: String,
    source_file: String,
    source_location: String,
    kind: String,
    layer: String,
    visibility: String,
    group: String,
    stand: String,
    evidence_links: usize,
}

#[derive(Serialize)]
struct Graph {
    nodes: Vec<Node>,
    links: Vec<Link>,
    source_nodes: usize,
    source_links: usize,
    corpus_nodes: usize,
    unlinked_documents: usize,
    omitted_nodes: usize,
    omitted_links: usize,
    generated_at: String,
}

#[derive(PartialEq)]
struct Stamp {
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

struct Cached {
    stamp: Stamp,
    loaded_at: Instant,
    value: Result<Bytes, GraphError>,
}

#[derive(Clone, Debug)]
struct GraphError {
    message: &'static str,
    cause: String,
}

impl From<&'static str> for GraphError {
    fn from(message: &'static str) -> Self {
        Self {
            message,
            cause: message.to_string(),
        }
    }
}

fn graph_failure<E: std::fmt::Display>(message: &'static str) -> impl FnOnce(E) -> GraphError {
    move |error| GraphError {
        message,
        cause: error.to_string(),
    }
}

static RETRIEVAL_HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static GRAPH_CACHE: OnceLock<Arc<Mutex<Option<Cached>>>> = OnceLock::new();

async fn site_root(app: &DashboardApp) -> Result<PathBuf, Response> {
    let Some(repo) = app.repo_root() else {
        tracing::error!("Wissenskarte ohne Repository-Pfad");
        return Err(err_text(503, "Wissenskarte ist noch nicht eingerichtet."));
    };
    let bytes = tokio::fs::read(repo.join("assets/visual-brain.json"))
        .await
        .map_err(|error| {
            tracing::error!(%error, "Wissenskarten-Konfiguration nicht lesbar");
            err_text(503, "Wissenskarte ist noch nicht eingerichtet.")
        })?;
    let cause = match serde_json::from_slice::<Config>(&bytes) {
        Ok(config) if config.site_root.is_absolute() => return Ok(config.site_root),
        Ok(_) => "site_root ist nicht absolut".to_string(),
        Err(error) => error.to_string(),
    };
    tracing::error!(%cause, "Wissenskarten-Konfiguration ungültig");
    Err(err_text(
        503,
        "Die Konfiguration der Wissenskarte ist ungültig.",
    ))
}

fn private_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Cookie"));
    response
}

#[derive(Deserialize, Serialize)]
pub(crate) struct RetrievalRequest {
    question: String,
}

#[derive(Deserialize, Serialize)]
struct RetrievalResponse {
    status: String,
    evidence: Vec<RetrievalEvidence>,
    truncated: bool,
}

#[derive(Deserialize, Serialize)]
struct RetrievalEvidence {
    id: String,
    source: RetrievalSource,
    text: String,
    observed_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct RetrievalSource {
    kind: String,
    title: String,
    path: String,
}

fn safe_public_source(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && path.ends_with(".html")
        && !path.starts_with('/')
        && !path.contains(['\\', ':', '?', '#', '%'])
        && !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        && !path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case("internal"))
}

fn retrieval_response_valid(value: &RetrievalResponse) -> bool {
    matches!(value.status.as_str(), "ready" | "no_evidence")
        && value.evidence.len() <= 12
        && value.evidence.iter().all(|item| {
            !item.id.is_empty()
                && item.id.len() <= 32
                && item.source.kind == "community_page"
                && !item.source.title.trim().is_empty()
                && item.source.title.len() <= 512
                && safe_public_source(&item.source.path)
                && !item.text.trim().is_empty()
                && item.text.encode_utf16().count() <= 12_000
                && item
                    .observed_at
                    .as_deref()
                    .is_none_or(|stamp| stamp.len() <= 64 && !stamp.chars().any(char::is_control))
        })
}

fn retrieval_http() -> reqwest::Result<&'static reqwest::Client> {
    if let Some(client) = RETRIEVAL_HTTP.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(
            dl_core::runtime_config::BRAIN_RETRIEVAL_CONNECT_TIMEOUT_MS,
        ))
        .timeout(std::time::Duration::from_millis(
            dl_core::runtime_config::BRAIN_RETRIEVAL_TIMEOUT_MS,
        ))
        .build()?;
    Ok(RETRIEVAL_HTTP.get_or_init(|| client))
}

async fn read_capped(
    mut upstream: reqwest::Response,
    limit: usize,
) -> reqwest::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = upstream.chunk().await? {
        if bytes.len() + chunk.len() > limit {
            return Ok(None);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some(bytes))
}

pub(crate) async fn retrieve(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    request: Result<Json<RetrievalRequest>, JsonRejection>,
) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return private_response(response);
    }
    let request = match request {
        Ok(Json(request)) => request,
        Err(rejection) => {
            tracing::debug!(detail = %rejection.body_text(), "Eingabe abgelehnt");
            return private_response(err_text(
                rejection.status().as_u16(),
                "Eine Eingabe ist ungültig oder zu lang. Bitte prüfe die Suchfrage.",
            ));
        }
    };
    let question = request.question.trim();
    if question.is_empty() || question.chars().count() > 4000 {
        return private_response(err_text(400, "Die Suche benötigt 1 bis 4000 Zeichen."));
    }
    let client = match retrieval_http() {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "Client der Wissenssuche nicht baubar");
            return private_response(err_text(
                503,
                "Die Wissenssuche ist gerade nicht verfügbar.",
            ));
        }
    };
    let upstream = match client
        .post(KNOWLEDGE_RETRIEVAL_URL)
        .json(&RetrievalRequest {
            question: question.to_string(),
        })
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            tracing::error!(status = %response.status(), "Wissenssuche lieferte einen Fehlerstatus");
            return private_response(err_text(
                503,
                "Die Wissenssuche ist gerade nicht verfügbar.",
            ));
        }
        Err(error) => {
            tracing::error!(?error, "Wissenssuche nicht erreichbar");
            return private_response(err_text(
                503,
                "Die Wissenssuche ist gerade nicht verfügbar.",
            ));
        }
    };
    let bytes = match read_capped(upstream, MAX_RETRIEVAL_BYTES).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            tracing::error!(
                limit = MAX_RETRIEVAL_BYTES,
                "Antwort der Wissenssuche ist zu groß"
            );
            return invalid_retrieval_response();
        }
        Err(error) => {
            tracing::error!(?error, "Antwort der Wissenssuche nicht lesbar");
            return invalid_retrieval_response();
        }
    };
    let value = match serde_json::from_slice::<RetrievalResponse>(&bytes) {
        Ok(value) if retrieval_response_valid(&value) => value,
        Ok(_) => {
            tracing::error!("Antwort der Wissenssuche verletzt den Vertrag");
            return invalid_retrieval_response();
        }
        Err(error) => {
            tracing::error!(
                kind = ?error.classify(),
                line = error.line(),
                column = error.column(),
                "Antwort der Wissenssuche ist kein gültiges JSON"
            );
            return invalid_retrieval_response();
        }
    };
    private_response(Json(value).into_response())
}

fn invalid_retrieval_response() -> Response {
    private_response(err_text(
        503,
        "Die Wissenssuche lieferte keine gültige Antwort.",
    ))
}

pub async fn graph(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return private_response(response);
    }
    let root = match site_root(&app).await {
        Ok(root) => root,
        Err(response) => return private_response(response),
    };
    match cached_graph(root.join("brain/model.json")).await {
        Ok(bytes) => private_response(
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
                bytes,
            )
                .into_response(),
        ),
        Err(error) => {
            tracing::error!(cause = %error.cause, "Wissenskarte nicht auslieferbar");
            private_response(err_text(503, error.message))
        }
    }
}

pub async fn library(State(app): State<DashboardApp>, request: Request) -> Response {
    if let Err(response) = app.guard_full(request.headers()).await {
        return private_response(response);
    }
    let root = match site_root(&app).await {
        Ok(root) => root,
        Err(response) => return private_response(response),
    };
    match ServeFile::new(root.join("vendor/vis-network.min.js"))
        .oneshot(request)
        .await
    {
        Ok(response) => private_response(response.map(Body::new)),
        Err(never) => match never {},
    }
}

pub async fn ui(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return private_response(response);
    }
    private_response(
        (
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            include_str!("../../../../service/static/visual-brain.js"),
        )
            .into_response(),
    )
}

async fn cached_graph(path: PathBuf) -> Result<Bytes, GraphError> {
    let metadata = tokio::fs::metadata(&path).await.map_err(graph_failure(
        "Die Wissenskarte wurde noch nicht bereitgestellt.",
    ))?;
    if metadata.len() > MAX_SOURCE_BYTES {
        return Err("Die Wissenskarte ist zu groß und muss neu aufbereitet werden.".into());
    }
    let stamp = Stamp {
        path,
        modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        len: metadata.len(),
    };
    let mut cache = GRAPH_CACHE
        .get_or_init(|| Arc::new(Mutex::new(None)))
        .clone()
        .lock_owned()
        .await;
    if let Some(cached) = cache.as_ref() {
        if cached.stamp == stamp
            && (cached.value.is_ok() || cached.loaded_at.elapsed().as_secs() < 30)
        {
            return cached.value.clone();
        }
    }
    let source = stamp.path.clone();
    let modified = stamp.modified;
    tokio::task::spawn_blocking(move || {
        let value = load_graph(&source, modified);
        *cache = Some(Cached {
            stamp,
            loaded_at: Instant::now(),
            value: value.clone(),
        });
        value
    })
    .await
    .map_err(graph_failure(
        "Die Wissenskarte konnte nicht aufbereitet werden.",
    ))?
}

fn load_graph(path: &Path, modified: SystemTime) -> Result<Bytes, GraphError> {
    let file = std::fs::File::open(path).map_err(graph_failure(
        "Die Wissenskarte konnte nicht geöffnet werden.",
    ))?;
    if file
        .metadata()
        .map_err(graph_failure("Wissenskarten-Datei nicht lesbar."))?
        .len()
        > MAX_SOURCE_BYTES
    {
        return Err("Die Wissenskarte ist zu groß und muss neu aufbereitet werden.".into());
    }
    let reader = std::io::BufReader::with_capacity(1024 * 1024, file.take(MAX_SOURCE_BYTES + 1));
    let raw: RawGraph = serde_json::from_reader(reader).map_err(|error| GraphError {
        message: "Die Wissenskarte ist beschädigt und muss neu erstellt werden.",
        cause: format!(
            "{:?} in Zeile {}, Spalte {}",
            error.classify(),
            error.line(),
            error.column()
        ),
    })?;
    let graph = reduce_graph(raw, modified)?;
    serde_json::to_vec(&graph)
        .map(Bytes::from)
        .map_err(graph_failure(
            "Die Wissenskarte konnte nicht aufbereitet werden.",
        ))
}

struct Selection {
    seeds: HashSet<String>,
    selected: HashSet<String>,
    omitted: usize,
}

fn select_nodes(raw: &RawGraph) -> Result<Selection, &'static str> {
    let existing: HashSet<_> = raw.nodes.iter().map(|node| node.id.as_str()).collect();
    let seeds: HashSet<_> = raw
        .nodes
        .iter()
        .filter(|node| node.metadata.kind == "corpus")
        .map(|node| node.id.clone())
        .collect();
    if seeds.is_empty() {
        return Err("Die Wissenskarte enthält noch keine Wissensdokumente.");
    }
    if seeds.len() > MAX_NODES {
        return Err(
            "Zu viele Wissensdokumente für diese Ansicht. Die Karte muss aufgeteilt werden.",
        );
    }
    let mut selected = seeds.clone();
    let direct: HashSet<_> = raw
        .links
        .iter()
        .filter(|link| {
            link.relation == "documents"
                && seeds.contains(&link.source)
                && existing.contains(link.target.as_str())
        })
        .map(|link| link.target.clone())
        .collect();
    add_sorted_nodes(&mut selected, direct);
    let mut neighbors = HashSet::new();
    for link in &raw.links {
        if selected.contains(&link.source)
            && !selected.contains(&link.target)
            && existing.contains(link.target.as_str())
        {
            neighbors.insert(link.target.clone());
        } else if selected.contains(&link.target)
            && !selected.contains(&link.source)
            && existing.contains(link.source.as_str())
        {
            neighbors.insert(link.source.clone());
        }
    }
    let omitted = neighbors.len().saturating_sub(MAX_NODES - selected.len());
    add_sorted_nodes(&mut selected, neighbors);
    Ok(Selection {
        seeds,
        selected,
        omitted,
    })
}

fn add_sorted_nodes(selected: &mut HashSet<String>, candidates: HashSet<String>) {
    let mut candidates: Vec<_> = candidates
        .into_iter()
        .filter(|id| !selected.contains(id))
        .collect();
    candidates.sort();
    selected.extend(candidates.into_iter().take(MAX_NODES - selected.len()));
}

fn node_view(node: RawNode, evidence_links: usize) -> Node {
    let is_document = node.metadata.kind == "corpus";
    let visibility = if is_document && node.source_file.starts_with("public/") {
        "public"
    } else {
        "internal"
    };
    Node {
        id: node.id,
        label: node.label,
        source_file: node.source_file,
        source_location: node.source_location,
        kind: if is_document { "document" } else { "code" }.into(),
        layer: if is_document { "knowledge" } else { "evidence" }.into(),
        visibility: visibility.into(),
        group: node.metadata.doc_group,
        stand: node.metadata.stand,
        evidence_links,
    }
}

fn evidence_counts(raw: &RawGraph, seeds: &HashSet<String>) -> HashMap<String, usize> {
    let existing: HashSet<_> = raw.nodes.iter().map(|node| node.id.as_str()).collect();
    let mut counts = HashMap::new();
    for link in &raw.links {
        if link.relation == "documents"
            && seeds.contains(&link.source)
            && existing.contains(link.target.as_str())
        {
            *counts.entry(link.source.clone()).or_default() += 1;
        }
    }
    counts
}

fn reduce_graph(raw: RawGraph, modified: SystemTime) -> Result<Graph, &'static str> {
    let selection = select_nodes(&raw)?;
    let evidence = evidence_counts(&raw, &selection.seeds);
    let source_nodes = raw.nodes.len();
    let source_links = raw.links.len();
    let mut links: Vec<_> = raw
        .links
        .into_iter()
        .filter(|link| {
            selection.selected.contains(&link.source) && selection.selected.contains(&link.target)
        })
        .collect();
    links.sort_by(|a, b| {
        (a.relation != "documents", &a.source, &a.target, &a.relation).cmp(&(
            b.relation != "documents",
            &b.source,
            &b.target,
            &b.relation,
        ))
    });
    let omitted_links = links.len().saturating_sub(MAX_LINKS);
    links.truncate(MAX_LINKS);
    let mut nodes: Vec<_> = raw
        .nodes
        .into_iter()
        .filter(|node| selection.selected.contains(&node.id))
        .map(|node| {
            let count = evidence.get(&node.id).copied().unwrap_or(0);
            node_view(node, count)
        })
        .collect();
    nodes.sort_by(|a, b| (&a.kind, &a.label, &a.id).cmp(&(&b.kind, &b.label, &b.id)));
    Ok(Graph {
        nodes,
        links,
        source_nodes,
        source_links,
        corpus_nodes: selection.seeds.len(),
        unlinked_documents: selection.seeds.len() - evidence.len(),
        omitted_nodes: selection.omitted,
        omitted_links,
        generated_at: chrono::DateTime::<chrono::Utc>::from(modified).to_rfc3339(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wissenskarte_behaelt_dokumente_und_nur_belegte_beziehungen() {
        let raw = serde_json::from_value(json!({
            "nodes": [
                {"id":"doc", "label":"Concierge", "metadata":{"kind":"corpus"}},
                {"id":"unlinked", "metadata":{"kind":"corpus"}},
                {"id":"code", "metadata":{"file_url":"file:///private"}},
                {"id":"neighbor"}, {"id":"unrelated"}
            ],
            "links": [
                {"source":"doc", "target":"code", "relation":"documents"},
                {"source":"code", "target":"neighbor", "relation":"calls"},
                {"source":"neighbor", "target":"unrelated", "relation":"calls"}
            ]
        }))
        .expect("test setup");
        let graph = reduce_graph(raw, SystemTime::UNIX_EPOCH).expect("test setup");
        assert_eq!(graph.nodes.len(), 4);
        assert_eq!(graph.links.len(), 2);
        assert_eq!(graph.unlinked_documents, 1);
        let document = graph
            .nodes
            .iter()
            .find(|node| node.id == "doc")
            .expect("test setup");
        let code = graph
            .nodes
            .iter()
            .find(|node| node.id == "code")
            .expect("test setup");
        assert_eq!(document.layer, "knowledge");
        assert_eq!(document.visibility, "internal");
        assert_eq!(code.layer, "evidence");
        assert_eq!(code.visibility, "internal");
        let encoded = serde_json::to_string(&graph).expect("test setup");
        assert!(!encoded.contains("file://"));
        assert!(!encoded.contains("unrelated"));
    }

    #[tokio::test]
    async fn read_capped_liefert_bis_zur_grenze_und_nicht_darueber() {
        let response = || reqwest::Response::from(axum::http::Response::new("abcd"));
        let exact = read_capped(response(), 4).await.expect("lesbar");
        assert_eq!(exact.as_deref(), Some(b"abcd".as_slice()));
        assert!(read_capped(response(), 3).await.expect("lesbar").is_none());
    }

    #[test]
    fn retrieval_proxy_akzeptiert_begrenzte_oeffentliche_belege() {
        let mut response = RetrievalResponse {
            status: "ready".into(),
            evidence: vec![RetrievalEvidence {
                id: "C1".into(),
                source: RetrievalSource {
                    kind: "community_page".into(),
                    title: "Paten".into(),
                    path: "discord/paten.html".into(),
                },
                text: "Paten helfen beim Einstieg.".into(),
                observed_at: Some("2026-09-20".into()),
            }],
            truncated: false,
        };
        assert!(retrieval_response_valid(&response));
        response.evidence[0].source.path = "internal/paten.html".into();
        assert!(!retrieval_response_valid(&response));
        response.evidence[0].source.path = "../paten.html".into();
        assert!(!retrieval_response_valid(&response));
        response.evidence[0].source.path = "discord/paten.html".into();
        response.evidence[0].source.kind = "internal_page".into();
        assert!(!retrieval_response_valid(&response));
    }

    #[test]
    fn leeres_korpus_ist_ein_sichtbarer_fehler() {
        let raw = RawGraph {
            nodes: vec![],
            links: vec![],
        };
        assert!(reduce_graph(raw, SystemTime::UNIX_EPOCH).is_err());
    }

    #[test]
    fn grosse_nachbarschaft_bleibt_begrenzt_und_zaehlt_auslassungen_einmal() {
        let mut nodes = vec![serde_json::json!({"id":"doc", "metadata":{"kind":"corpus"}})];
        let mut links = Vec::new();
        for index in 0..1600 {
            nodes.push(serde_json::json!({"id":format!("code-{index}")}));
            links.push(serde_json::json!({"source":"doc", "target":format!("code-{index}"), "relation":"documents"}));
        }
        let raw = serde_json::from_value(serde_json::json!({"nodes":nodes,"links":links}))
            .expect("test setup");
        let graph = reduce_graph(raw, SystemTime::UNIX_EPOCH).expect("test setup");
        assert_eq!(graph.nodes.len(), MAX_NODES);
        assert_eq!(graph.omitted_nodes, 101);
        assert_eq!(graph.unlinked_documents, 0);
        assert_eq!(
            graph
                .nodes
                .iter()
                .find(|node| node.id == "doc")
                .expect("test setup")
                .evidence_links,
            1600
        );
    }

    fn load_value(value: &serde_json::Value) -> Result<Bytes, GraphError> {
        let dir = tempfile::tempdir().expect("fixture directory");
        let path = dir.path().join("graph.json");
        std::fs::write(&path, value.to_string()).expect("fixture graph");
        load_graph(&path, SystemTime::UNIX_EPOCH)
    }

    #[test]
    fn null_in_der_graphdatei_zaehlt_wie_ein_fehlendes_feld() {
        let with_null = json!({
            "nodes": [
                {"id":"doc", "metadata":{"kind":"corpus", "doc_group":null, "stand":null}},
                {"id":"code", "label":null, "source_file":null, "source_location":null, "metadata":null},
                {"id":"neighbor", "metadata":{"kind":null}}
            ],
            "links": [
                {"source":"doc", "target":"code", "relation":"documents", "confidence":null},
                {"source":"code", "target":"neighbor", "relation":null}
            ]
        });
        let without = json!({
            "nodes": [
                {"id":"doc", "metadata":{"kind":"corpus"}},
                {"id":"code"},
                {"id":"neighbor"}
            ],
            "links": [
                {"source":"doc", "target":"code", "relation":"documents"},
                {"source":"code", "target":"neighbor"}
            ]
        });
        assert_eq!(
            load_value(&with_null).expect("null fields"),
            load_value(&without).expect("absent fields")
        );
        for pointer in ["/nodes/1/id", "/links/0/source", "/links/0/target"] {
            let mut broken = without.clone();
            *broken.pointer_mut(pointer).expect("fixture field") = serde_json::Value::Null;
            assert!(
                load_value(&broken).is_err(),
                "{pointer} muss Pflicht bleiben"
            );
        }
    }

    #[tokio::test]
    async fn cache_wird_beim_neuen_dateistand_erneuert() {
        let dir = tempfile::tempdir().expect("test setup");
        let path = dir.path().join("graph.json");
        std::fs::write(
            &path,
            r#"{"nodes":[{"id":"a","metadata":{"kind":"corpus"}}],"links":[]}"#,
        )
        .expect("test setup");
        let first = cached_graph(path.clone()).await.expect("test setup");
        let same = cached_graph(path.clone()).await.expect("test setup");
        assert_eq!(first.as_ptr(), same.as_ptr());
        std::fs::write(
            &path,
            r#"{"nodes":[{"id":"neuer-stand","metadata":{"kind":"corpus"}}],"links":[]}"#,
        )
        .expect("test setup");
        let updated = cached_graph(path).await.expect("test setup");
        assert_ne!(first, updated);
        assert!(String::from_utf8_lossy(&updated).contains("neuer-stand"));
    }
}
