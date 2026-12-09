use crate::description::{self, Credit};
use crate::model::{public_credit_name, shown_credit_name, Project, Settings};
use crate::{Error, Result};
use serde::Serialize;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const CHUNK: usize = 64 * 1024;
const CHANNEL_DEPTH: usize = 8;

#[derive(Debug, Clone, Serialize)]
pub struct Bundle {
    pub project: Project,
    pub settings: Settings,
    pub clips: Vec<BundleClip>,
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct BundleClip {
    pub position: i32,
    pub clip_id: i64,
    pub source_kind: String,
    pub source_url: Option<String>,
    pub credit_name: String,
    pub credit_hidden: bool,
    pub profile_url: Option<String>,
    pub duration_ms: Option<i32>,
    pub note: Option<String>,
    pub tags: Vec<String>,
    pub media_path: Option<String>,
    pub sha256_hex: Option<String>,
    pub license_version: Option<String>,
    pub usable: bool,
}

impl BundleClip {
    pub fn shown_name(&self) -> &str {
        shown_credit_name(&self.credit_name, self.credit_hidden)
    }

    pub fn public_profile_url(&self) -> Option<&str> {
        public_credit_name(&self.credit_name, self.credit_hidden).and(self.profile_url.as_deref())
    }
}

pub fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        let mapped = match c {
            'ä' => "ae".to_string(),
            'ö' => "oe".to_string(),
            'ü' => "ue".to_string(),
            'ß' => "ss".to_string(),
            c if c.is_ascii_alphanumeric() => c.to_string(),
            _ => "-".to_string(),
        };
        if mapped == "-" && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push_str(&mapped);
    }
    let trimmed: String = out.trim_end_matches('-').chars().take(40).collect();
    let trimmed = trimmed.trim_end_matches('-').to_string();
    if trimmed.is_empty() {
        "clip".into()
    } else {
        trimmed
    }
}

pub fn clip_file_name(clip: &BundleClip) -> String {
    let ext = clip
        .media_path
        .as_deref()
        .and_then(|path| Path::new(path).extension())
        .and_then(|ext| ext.to_str())
        .filter(|ext| ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .map_or_else(|| "mp4".to_string(), str::to_ascii_lowercase);
    format!(
        "clips/{:03}_{}.{ext}",
        clip.position,
        slug(clip.shown_name())
    )
}

fn csv_field(value: &str) -> String {
    let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

pub fn credits_csv(bundle: &Bundle) -> String {
    let mut out = String::from(
        "position,clip_id,credit_name,profile_url,source_kind,source_url,license_version,sha256\n",
    );
    for clip in &bundle.clips {
        let row = [
            clip.position.to_string(),
            clip.clip_id.to_string(),
            clip.shown_name().to_string(),
            clip.public_profile_url().unwrap_or_default().to_string(),
            clip.source_kind.clone(),
            clip.source_url.clone().unwrap_or_default(),
            clip.license_version.clone().unwrap_or_default(),
            clip.sha256_hex.clone().unwrap_or_default(),
        ];
        let line: Vec<String> = row.iter().map(|field| csv_field(field)).collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    out
}

pub fn manifest(bundle: &Bundle) -> Result<String> {
    let clips: Vec<serde_json::Value> = bundle
        .clips
        .iter()
        .map(|clip| {
            serde_json::json!({
                "position": clip.position,
                "clip_id": clip.clip_id,
                "file": clip_file_name(clip),
                "credit_name": clip.shown_name(),
                "credit_hidden": clip.credit_hidden,
                "profile_url": clip.public_profile_url(),
                "duration_ms": clip.duration_ms,
                "sha256": clip.sha256_hex,
                "license_version": clip.license_version,
                "source_kind": clip.source_kind,
                "source_url": clip.source_url,
            })
        })
        .collect();
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "project": {
            "id": bundle.project.id,
            "title": bundle.project.title,
            "state": bundle.project.state,
        },
        "clips": clips,
    }))?)
}

fn seconds(duration_ms: Option<i32>) -> String {
    duration_ms.map_or_else(
        || "?".to_string(),
        |ms| format!("{}.{:01}", ms / 1000, (ms % 1000) / 100),
    )
}

pub fn cut_notes(bundle: &Bundle) -> String {
    let mut out = format!("Schnittnotizen: {}\n\n", bundle.project.title);
    for clip in &bundle.clips {
        out.push_str(&format!(
            "{:03} {} ({} s)\n",
            clip.position,
            clip.shown_name(),
            seconds(clip.duration_ms)
        ));
        if let Some(note) = clip.note.as_deref().filter(|note| !note.trim().is_empty()) {
            out.push_str(&format!("    Notiz: {}\n", note.trim()));
        }
        if !clip.tags.is_empty() {
            out.push_str(&format!("    Tags: {}\n", clip.tags.join(", ")));
        }
    }
    out
}

pub fn description_template(bundle: &Bundle) -> String {
    let credits: Vec<Credit<'_>> = bundle
        .clips
        .iter()
        .filter_map(|clip| {
            public_credit_name(&clip.credit_name, clip.credit_hidden).map(|name| Credit {
                name,
                url: clip.profile_url.as_deref(),
            })
        })
        .collect();
    description::render(
        bundle.project.intro.as_deref(),
        &bundle.settings,
        &credits,
        None,
    )
}

pub const CHECKLIST: &str = "Checkliste vor dem Upload
[ ] Alle Clips aus dem Ordner clips sind im Video, in der Reihenfolge der Nummern.
[ ] Jede namentlich genannte Person aus credits.csv steht in der Beschreibung.
[ ] Einträge mit „Ohne Namensnennung“ werden nirgends genannt, weder im Video noch in der Beschreibung.
[ ] Keine Clips außerhalb dieses Pakets verwendet.
[ ] Musik und Sounds sind frei nutzbar.
[ ] Das fertige Video im Studio hochladen, nicht direkt auf YouTube.
";

struct ChannelWriter {
    tx: mpsc::Sender<Vec<u8>>,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn send(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.tx
            .blocking_send(chunk)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "export reader gone"))
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        if self.buf.len() >= CHUNK {
            self.send()?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send()
    }
}

fn put_text<W: Write>(
    zip: &mut ZipWriter<zip::write::StreamWriter<W>>,
    name: &str,
    text: &str,
) -> Result<()> {
    zip.start_file(name, options())?;
    zip.write_all(text.as_bytes())?;
    Ok(())
}

fn options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true)
}

fn put_file<W: Write>(
    zip: &mut ZipWriter<zip::write::StreamWriter<W>>,
    name: &str,
    path: &Path,
) -> Result<()> {
    let mut file = std::fs::File::open(path)?;
    zip.start_file(name, options())?;
    io::copy(&mut file, zip)?;
    Ok(())
}

fn build(
    writer: ChannelWriter,
    bundle: &Bundle,
    media_root: &Path,
    logo: Option<&Path>,
) -> Result<()> {
    let mut zip = ZipWriter::new_stream(writer);
    for clip in &bundle.clips {
        let media = clip
            .media_path
            .as_deref()
            .ok_or_else(|| Error::Unusable(vec![clip.clip_id]))?;
        put_file(&mut zip, &clip_file_name(clip), &media_root.join(media))?;
    }
    put_text(&mut zip, "credits.csv", &credits_csv(bundle))?;
    put_text(&mut zip, "manifest.json", &manifest(bundle)?)?;
    put_text(&mut zip, "schnittnotizen.txt", &cut_notes(bundle))?;
    put_text(
        &mut zip,
        "beschreibungsvorlage.txt",
        &description_template(bundle),
    )?;
    let pitch = bundle
        .settings
        .pitch
        .clone()
        .filter(|pitch| !pitch.trim().is_empty())
        .unwrap_or_else(|| "Noch kein Pitch hinterlegt.".to_string());
    put_text(&mut zip, "branding/pitch.txt", &pitch)?;
    if let Some(logo) = logo {
        put_file(&mut zip, "branding/logo.png", logo)?;
    }
    put_text(&mut zip, "checkliste.txt", CHECKLIST)?;
    let mut writer = zip.finish()?.into_inner();
    writer.flush()?;
    Ok(())
}

pub async fn write_zip<W: AsyncWrite + Unpin>(
    out: &mut W,
    bundle: &Bundle,
    media_root: PathBuf,
    logo: Option<PathBuf>,
) -> Result<()> {
    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(CHANNEL_DEPTH);
    let bundle = bundle.clone();
    let producer = tokio::task::spawn_blocking(move || {
        let writer = ChannelWriter {
            tx,
            buf: Vec::with_capacity(CHUNK),
        };
        build(writer, &bundle, &media_root, logo.as_deref())
    });
    let mut sink = Ok(());
    while let Some(chunk) = rx.recv().await {
        if let Err(err) = out.write_all(&chunk).await {
            sink = Err(err);
            break;
        }
    }
    drop(rx);
    let built = producer
        .await
        .map_err(|err| Error::Io(io::Error::other(err.to_string())))?;
    sink?;
    built?;
    out.flush().await?;
    Ok(())
}
