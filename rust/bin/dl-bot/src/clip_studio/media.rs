use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use dl_clip_studio::model::{Clip, ClipState, MediaFacts, SourceKind};
use dl_clip_studio::store::clips;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::process::Command;
use url::Url;

use super::{upload, Studio};

const VT_BASE: &str = "https://www.virustotal.com/api/v3/files";
const MAX_TITLE_CHARS: usize = 160;
pub const MAX_TRANSIENT_ATTEMPTS: i32 = 12;
const DISK_FULL: &str = "Speicher voll";
const MAX_DOWNLOAD_ATTEMPTS: i32 = 3;

#[derive(Debug)]
pub enum Outcome {
    Done,
    Retry(String),
    Wait(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: SourceKind,
    pub external_id: String,
    pub url: String,
}

fn twitch_clip(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match (host, segments.as_slice()) {
        ("clips.twitch.tv", [slug]) => Some((*slug).to_string()),
        ("www.twitch.tv" | "twitch.tv" | "m.twitch.tv", [_, "clip", slug]) => {
            Some((*slug).to_string())
        }
        _ => None,
    }
}

fn medal_clip(url: &Url) -> Option<String> {
    if !matches!(url.host_str()?, "medal.tv" | "www.medal.tv") {
        return None;
    }
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let index = segments.iter().position(|segment| *segment == "clips")?;
    segments.get(index + 1).map(|id| (*id).to_string())
}

fn youtube_video(url: &Url) -> Option<String> {
    let host = url.host_str()?;
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    match (host, segments.as_slice()) {
        ("youtu.be", [id]) => Some((*id).to_string()),
        ("www.youtube.com" | "youtube.com" | "m.youtube.com", ["watch"]) => url
            .query_pairs()
            .find(|(key, _)| key == "v")
            .map(|(_, value)| value.into_owned()),
        ("www.youtube.com" | "youtube.com" | "m.youtube.com", ["shorts", id]) => {
            Some((*id).to_string())
        }
        _ => None,
    }
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn parse_link(raw: &str) -> Option<Link> {
    let url = Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.port().is_some() {
        return None;
    }
    let (kind, id) = if let Some(id) = twitch_clip(&url) {
        (SourceKind::Twitch, id)
    } else if let Some(id) = medal_clip(&url) {
        (SourceKind::Medal, id)
    } else {
        (SourceKind::Youtube, youtube_video(&url)?)
    };
    safe_id(&id).then(|| Link {
        kind,
        url: canonical_url(kind, &id),
        external_id: id,
    })
}

fn canonical_url(kind: SourceKind, id: &str) -> String {
    match kind {
        SourceKind::Twitch => format!("https://clips.twitch.tv/{id}"),
        SourceKind::Medal => format!("https://medal.tv/clips/{id}"),
        SourceKind::Youtube => format!("https://www.youtube.com/watch?v={id}"),
        SourceKind::File => String::new(),
    }
}

pub fn work_dir(studio: &Studio, clip_id: i64) -> PathBuf {
    studio
        .cfg
        .storage_root
        .join("work")
        .join(clip_id.to_string())
}

pub fn poster_path(studio: &Studio, clip_id: i64) -> PathBuf {
    studio
        .cfg
        .storage_root
        .join("posters")
        .join(format!("{clip_id}.jpg"))
}

pub async fn stage_upload(
    studio: &Studio,
    clip_id: i64,
    finished: &upload::Finished,
) -> std::io::Result<()> {
    let dir = work_dir(studio, clip_id);
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::rename(&finished.path, dir.join(format!("media.{}", finished.ext))).await
}

pub async fn discard_work(studio: &Studio, clip_id: i64) -> bool {
    match tokio::fs::remove_dir_all(work_dir(studio, clip_id)).await {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            tracing::error!(%error, clip_id, "Clip Studio: Arbeitsordner nicht löschbar");
            false
        }
    }
}

pub async fn sweep_work(studio: &Studio, orphan_age: Duration) {
    let Ok(mut entries) = tokio::fs::read_dir(studio.cfg.storage_root.join("work")).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let Some(clip_id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i64>().ok())
        else {
            continue;
        };
        let abandoned = match clips::get(&studio.pool, clip_id).await {
            Ok(clip) => clip.state != ClipState::Processing.as_str(),
            Err(dl_clip_studio::Error::NotFound) => entry
                .metadata()
                .await
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age >= orphan_age),
            Err(error) => {
                tracing::warn!(%error, clip_id, "Clip Studio: Arbeitsordner nicht prüfbar");
                false
            }
        };
        if abandoned {
            discard_work(studio, clip_id).await;
        }
    }
}

fn output_lines(text: &str) -> impl DoubleEndedIterator<Item = &str> {
    text.split(['\r', '\n']).filter(|line| !line.is_empty())
}

async fn run(mut command: Command, limit: Duration) -> Result<Vec<u8>, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = tokio::time::timeout(limit, command.output())
        .await
        .map_err(|_| "timeout".to_string())?
        .map_err(|error| format!("start: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let last = output_lines(&stderr).next_back().unwrap_or("failed");
        Err(last.chars().take(300).collect())
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Probe {
    pub width: i32,
    pub height: i32,
    pub duration_ms: i32,
}

fn parse_probe(raw: &[u8]) -> Option<Probe> {
    let value: Value = serde_json::from_slice(raw).ok()?;
    let stream = value.get("streams")?.as_array()?.first()?;
    let width = i32::try_from(stream.get("width")?.as_i64()?).ok()?;
    let height = i32::try_from(stream.get("height")?.as_i64()?).ok()?;
    let seconds: f64 = value
        .get("format")?
        .get("duration")?
        .as_str()?
        .parse()
        .ok()?;
    let millis = (seconds * 1000.0).round();
    if !(1.0..=f64::from(i32::MAX)).contains(&millis) {
        return None;
    }
    let duration_ms = format!("{millis:.0}").parse().ok()?;
    Some(Probe {
        width,
        height,
        duration_ms,
    })
}

pub async fn probe(studio: &Studio, path: &Path) -> Result<Probe, String> {
    let mut command = Command::new(&studio.cfg.ffprobe_path);
    command
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(["-show_entries", "stream=width,height:format=duration"])
        .args(["-of", "json", "--"])
        .arg(path);
    let raw = run(command, studio.cfg.probe_timeout).await?;
    parse_probe(&raw).ok_or_else(|| "keine Videospur".to_string())
}

async fn sha256_file(path: &Path) -> std::io::Result<[u8; 32]> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().into())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Scan {
    Clean,
    Infected(String),
}

async fn clamd_stream(socket: &Path, path: &Path) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket).await?;
    stream.write_all(b"zINSTREAM\0").await?;
    let mut file = tokio::fs::File::open(path).await?;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        let len = u32::try_from(read).map_err(std::io::Error::other)?;
        stream.write_all(&len.to_be_bytes()).await?;
        stream.write_all(&buffer[..read]).await?;
    }
    stream.write_all(&0_u32.to_be_bytes()).await?;
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await?;
    Ok(String::from_utf8_lossy(&reply)
        .trim_end_matches('\0')
        .trim()
        .to_string())
}

pub fn parse_clamd(reply: &str) -> Result<Scan, String> {
    let verdict = reply.strip_prefix("stream:").unwrap_or(reply).trim();
    if verdict == "OK" {
        Ok(Scan::Clean)
    } else if let Some(name) = verdict.strip_suffix("FOUND") {
        Ok(Scan::Infected(name.trim().to_string()))
    } else {
        Err(format!("clamd: {verdict}"))
    }
}

pub async fn clamd_scan(studio: &Studio, path: &Path) -> Result<Scan, String> {
    let reply = tokio::time::timeout(
        studio.cfg.scan_timeout,
        clamd_stream(&studio.cfg.clamd_socket, path),
    )
    .await
    .map_err(|_| "clamd: timeout".to_string())?
    .map_err(|error| format!("clamd: {error}"))?;
    parse_clamd(&reply)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Reputation {
    Clean,
    Malicious,
    Unknown,
}

pub async fn virustotal(studio: &Studio, sha256: &[u8; 32]) -> Reputation {
    let Some(key) = studio.vt_key.as_deref() else {
        return Reputation::Unknown;
    };
    let response = studio
        .http
        .get(format!("{VT_BASE}/{}", hex::encode(sha256)))
        .header("x-apikey", key)
        .send()
        .await;
    let response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            tracing::info!(status = %response.status(), "Clip Studio: VirusTotal kennt den Hash nicht");
            return Reputation::Unknown;
        }
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: VirusTotal nicht erreichbar");
            return Reputation::Unknown;
        }
    };
    let Ok(body) = response.json::<Value>().await else {
        return Reputation::Unknown;
    };
    let stats = body.pointer("/data/attributes/last_analysis_stats");
    let count = |key: &str| {
        stats
            .and_then(|stats| stats.get(key))
            .and_then(Value::as_i64)
            .unwrap_or(0)
    };
    if count("malicious") > 0 || count("suspicious") > 0 {
        Reputation::Malicious
    } else if count("harmless") + count("undetected") > 0 {
        Reputation::Clean
    } else {
        Reputation::Unknown
    }
}

const TITLE_LINE: &str = "ddc-title=";
const TOO_LARGE_LINE: &str = "[download] File is larger than max-filesize";

#[derive(Debug, PartialEq, Eq)]
struct Downloaded {
    title: Option<String>,
    too_large: bool,
}

fn source_title(raw: &str) -> Option<String> {
    let title: String = raw.trim().chars().take(MAX_TITLE_CHARS).collect();
    (!title.is_empty() && title != "NA").then_some(title)
}

fn read_download(raw: &[u8]) -> Downloaded {
    let text = String::from_utf8_lossy(raw);
    let title = output_lines(&text)
        .find_map(|line| line.strip_prefix(TITLE_LINE))
        .and_then(source_title);
    let too_large = output_lines(&text).any(|line| line.starts_with(TOO_LARGE_LINE));
    Downloaded { title, too_large }
}

fn missing_file_reason(too_large: bool) -> &'static str {
    if too_large {
        "too_large"
    } else {
        "file_missing"
    }
}

async fn download(studio: &Studio, clip: &Clip, dir: &Path) -> Result<Downloaded, String> {
    let link = clip
        .source_url
        .as_deref()
        .and_then(parse_link)
        .ok_or_else(|| "Quelle nicht erlaubt".to_string())?;
    let Some(_reservation) = upload::reserve_import(studio).await else {
        return Err(DISK_FULL.to_string());
    };
    clear_dir(dir).await?;
    let mut command = Command::new(&studio.cfg.ytdlp_path);
    command
        .args([
            "--no-playlist",
            "--no-progress",
            "--no-config",
            "--no-quiet",
        ])
        .args(["--encoding", "utf-8", "--print"])
        .arg(format!("after_move:{TITLE_LINE}%(title)s"))
        .args(["--max-filesize", &studio.cfg.max_upload_bytes.to_string()])
        .args(["-f", "bv*[height>=720]+ba/b[height>=720]"])
        .args(["--merge-output-format", "mp4"])
        .arg("--ffmpeg-location")
        .arg(&studio.cfg.ffmpeg_path)
        .arg("-o")
        .arg(dir.join("media.%(ext)s"))
        .arg("--")
        .arg(&link.url);
    run(command, studio.cfg.download_timeout)
        .await
        .map(|output| read_download(&output))
}

async fn store_title(studio: &Studio, clip_id: i64, title: Option<&str>) {
    let Some(title) = title else {
        return;
    };
    if let Err(error) = clips::set_title(&studio.pool, clip_id, title).await {
        tracing::warn!(clip_id, %error, "Clip Studio: Titel nicht gespeichert");
    }
}

async fn clear_dir(dir: &Path) -> Result<(), String> {
    match tokio::fs::remove_dir_all(dir).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|error| error.to_string())
}

fn is_final_output(name: &str) -> bool {
    name.strip_prefix("media.")
        .is_some_and(|ext| ["mp4", "mov", "webm", "mkv"].contains(&ext))
}

pub async fn is_stored(root: &Path, relative: Option<&str>) -> bool {
    match relative {
        Some(relative) => tokio::fs::metadata(root.join(relative))
            .await
            .is_ok_and(|meta| meta.is_file()),
        None => false,
    }
}

async fn staged_file(dir: &Path) -> Option<PathBuf> {
    let mut entries = tokio::fs::read_dir(dir).await.ok()?;
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_final_output)
        {
            return Some(path);
        }
    }
    None
}

async fn make_poster(studio: &Studio, source: &Path, clip_id: i64) {
    let mut command = Command::new(&studio.cfg.ffmpeg_path);
    command
        .args(["-y", "-v", "error", "-ss", "1", "-i"])
        .arg(source)
        .args(["-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "5"])
        .arg(poster_path(studio, clip_id));
    if let Err(error) = run(command, studio.cfg.probe_timeout).await {
        tracing::warn!(clip_id, %error, "Clip Studio: Vorschaubild fehlt");
    }
}

async fn reject(studio: &Studio, clip: &Clip, reason: &str) -> Result<Outcome, String> {
    let _ = tokio::fs::remove_dir_all(work_dir(studio, clip.id)).await;
    match clips::reject_processing(&studio.pool, clip.id, clip.revision, reason).await {
        Ok(updated) => {
            studio.events.publish("clip", updated.id, updated.revision);
            Ok(Outcome::Done)
        }
        Err(dl_clip_studio::Error::Conflict | dl_clip_studio::Error::NotFound) => Ok(Outcome::Done),
        Err(error) => Err(error.to_string()),
    }
}

fn verdict_state(kind: SourceKind, reputation: Reputation) -> Option<ClipState> {
    match (kind, reputation) {
        (_, Reputation::Malicious) => None,
        (SourceKind::Twitch, _) | (_, Reputation::Clean) => Some(ClipState::Ready),
        (_, Reputation::Unknown) => Some(ClipState::Quarantine),
    }
}

pub async fn give_up(studio: &Studio, clip_id: i64) -> Result<(), String> {
    let clip = match clips::get(&studio.pool, clip_id).await {
        Ok(clip) => clip,
        Err(dl_clip_studio::Error::NotFound) => {
            discard_work(studio, clip_id).await;
            return Ok(());
        }
        Err(error) => return Err(error.to_string()),
    };
    if clip.state != ClipState::Processing.as_str() {
        discard_work(studio, clip_id).await;
        return Ok(());
    }
    reject(studio, &clip, "processing_failed").await.map(|_| ())
}

pub async fn process(studio: &Studio, clip_id: i64, attempts: i32) -> Result<Outcome, String> {
    let clip = match clips::get(&studio.pool, clip_id).await {
        Ok(clip) => clip,
        Err(dl_clip_studio::Error::NotFound) => {
            discard_work(studio, clip_id).await;
            return Ok(Outcome::Done);
        }
        Err(error) => return Err(error.to_string()),
    };
    if clip.state != ClipState::Processing.as_str() {
        discard_work(studio, clip_id).await;
        return Ok(Outcome::Done);
    }
    let kind = SourceKind::parse(&clip.source_kind).unwrap_or(SourceKind::File);
    let dir = work_dir(studio, clip.id);
    let mut too_large = false;
    if kind != SourceKind::File && staged_file(&dir).await.is_none() {
        match download(studio, &clip, &dir).await {
            Ok(downloaded) => {
                store_title(studio, clip.id, downloaded.title.as_deref()).await;
                too_large = downloaded.too_large;
            }
            Err(error) => {
                tracing::warn!(clip_id, %error, "Clip Studio: Import fehlgeschlagen");
                if error == DISK_FULL {
                    return Ok(Outcome::Wait(error));
                }
                if attempts >= MAX_DOWNLOAD_ATTEMPTS {
                    return reject(studio, &clip, "download_failed").await;
                }
                return Ok(Outcome::Retry(error));
            }
        }
    }
    let Some(source) = staged_file(&dir).await else {
        return reject(studio, &clip, missing_file_reason(too_large)).await;
    };
    let probe = match probe(studio, &source).await {
        Ok(probe) => probe,
        Err(error) => {
            tracing::info!(clip_id, %error, "Clip Studio: Datei nicht lesbar");
            return reject(studio, &clip, "probe_failed").await;
        }
    };
    if probe.width.min(probe.height) < clips::MIN_SHORT_EDGE {
        return reject(studio, &clip, "below_720p").await;
    }
    let sha = sha256_file(&source).await.map_err(|e| e.to_string())?;
    let scan = match clamd_scan(studio, &source).await {
        Ok(scan) => scan,
        Err(error) if attempts < MAX_TRANSIENT_ATTEMPTS => return Ok(Outcome::Retry(error)),
        Err(error) => {
            tracing::error!(clip_id, %error, "Clip Studio: Virenscan dauerhaft nicht möglich");
            return finish(studio, &clip, &source, (probe, sha), ClipState::Quarantine).await;
        }
    };
    if let Scan::Infected(signature) = scan {
        tracing::warn!(clip_id, %signature, "Clip Studio: Schadsoftware erkannt");
        return reject(studio, &clip, "malware").await;
    }
    let reputation = if kind == SourceKind::Twitch {
        Reputation::Clean
    } else {
        virustotal(studio, &sha).await
    };
    match verdict_state(kind, reputation) {
        Some(state) => finish(studio, &clip, &source, (probe, sha), state).await,
        None => reject(studio, &clip, "malware_reputation").await,
    }
}

async fn finish(
    studio: &Studio,
    clip: &Clip,
    source: &Path,
    (probe, sha): (Probe, [u8; 32]),
    state: ClipState,
) -> Result<Outcome, String> {
    let ext = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("mp4")
        .to_string();
    let relative = format!("clips/{}.{ext}", clip.id);
    let target = studio.cfg.storage_root.join(&relative);
    tokio::fs::rename(source, &target)
        .await
        .map_err(|error| error.to_string())?;
    make_poster(studio, &target, clip.id).await;
    let facts = MediaFacts {
        width: probe.width,
        height: probe.height,
        duration_ms: probe.duration_ms,
        sha256: sha,
        media_path: relative,
    };
    match clips::set_media(&studio.pool, clip.id, clip.revision, &facts, state).await {
        Ok(updated) => {
            let _ = tokio::fs::remove_dir_all(work_dir(studio, clip.id)).await;
            studio.events.publish("clip", updated.id, updated.revision);
            super::jobs::wake(studio, super::jobs::kind::TEAM_NOTIFY);
            Ok(Outcome::Done)
        }
        Err(dl_clip_studio::Error::Conflict | dl_clip_studio::Error::NotFound) => {
            let _ = tokio::fs::remove_file(&target).await;
            let _ = tokio::fs::remove_file(poster_path(studio, clip.id)).await;
            let _ = tokio::fs::remove_dir_all(work_dir(studio, clip.id)).await;
            Ok(Outcome::Done)
        }
        Err(error) => {
            if let Err(restore) = tokio::fs::rename(&target, source).await {
                tracing::error!(clip_id = clip.id, %restore, "Clip Studio: Datei nicht zurückgelegt");
            }
            Err(error.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_size_skip_is_told_apart_from_a_missing_file() {
        let skipped: [&[u8]; 4] = [
            b"[info] t: Downloading 1 format(s): c\n\r[download] File is larger than max-filesize (77282 bytes > 1000 bytes). Aborting.\n",
            b"[info] t: Downloading 1 format(s): v+a\n\r[download] File is larger than max-filesize (48247 bytes > 1000 bytes). Aborting.\n\r[download] File is larger than max-filesize (27633 bytes > 1000 bytes). Aborting.\n",
            b"[info] t: Downloading 1 format(s): v+a\n\r[download] File is larger than max-filesize (48247 bytes > 40000 bytes). Aborting.\n[download] Destination: dl/media.fa.m4a\n[download] Download completed\n",
            b"[info] t: Downloading 1 format(s): v+a\n[download] Destination: dl/media.fv.mp4\n[download] Download completed\n\r[download] File is larger than max-filesize (492448 bytes > 100000 bytes). Aborting.\n",
        ];
        for raw in skipped {
            let skipped = read_download(raw);
            assert!(skipped.too_large);
            assert_eq!(skipped.title, None);
            assert_eq!(missing_file_reason(skipped.too_large), "too_large");
        }
        assert!(!is_final_output("media.fa.m4a"));
        assert!(!is_final_output("media.fv.mp4"));

        let done = read_download(
            b"[info] t: Downloading 1 format(s): c\n[download] Destination: dl/media.mp4\n[download] Download completed\nddc-title=Test titel\n",
        );
        assert!(!done.too_large);
        assert_eq!(done.title.as_deref(), Some("Test titel"));
        assert_eq!(missing_file_reason(done.too_large), "file_missing");
        assert_eq!(read_download(b"ddc-title=NA\n").title, None);
    }
}
