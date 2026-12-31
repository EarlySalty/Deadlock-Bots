pub mod api;
pub mod assets;
pub mod auth;
pub mod discord;
pub mod events;
pub mod internal;
pub mod jobs;
pub mod media;
pub mod membership;
pub mod pages;
#[cfg(feature = "ccs-preview")]
pub mod preview;
pub mod publish;
pub mod route_probe;
pub mod upload;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use dl_clip_studio::model::Settings;
use dl_core::runtime_config::ClipStudioOptions;
use dl_discord::{DiscordAdapter, Dispatcher};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;

pub const BASE: &str = "/community-clips";
const DEFAULT_BIND: &str = "127.0.0.1:8809";
const DEFAULT_ORIGIN: &str = "https://deutsche-deadlock-community.de";
const DEFAULT_MAX_UPLOAD: u64 = 2 * 1024 * 1024 * 1024;
const DEFAULT_DISK_RESERVE: u64 = 5 * 1024 * 1024 * 1024;
const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 60;
const DEFAULT_DOWNLOAD_TIMEOUT_SECS: u64 = 20 * 60;
const DEFAULT_SCAN_TIMEOUT_SECS: u64 = 10 * 60;
const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 30;
const DEFAULT_PUBLISH_TIMEOUT_SECS: u64 = 24 * 60 * 60;
const DEFAULT_JOB_MAX_ATTEMPTS: u64 = 1000;
const DEFAULT_JOB_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const DEFAULT_POST_MAX_AGE_SECS: u64 = 24 * 60 * 60;
const SESSION_SECRET_NAMES: [&str; 3] = [
    "AUTH_SESSION_SECRET",
    "JWT_SECRET",
    "SESSIONS_ENCRYPTION_KEY",
];

#[derive(Clone, Debug)]
pub struct Config {
    pub guild_id: u64,
    pub bind: SocketAddr,
    pub public_origin: String,
    pub storage_root: PathBuf,
    pub max_upload_bytes: u64,
    pub disk_reserve_bytes: u64,
    pub clamd_socket: PathBuf,
    pub ytdlp_path: PathBuf,
    pub ffprobe_path: PathBuf,
    pub ffmpeg_path: PathBuf,
    pub tb_api_base: Option<String>,
    pub tb_dashboard_url: Option<String>,
    pub broker_base: String,
    pub probe_timeout: Duration,
    pub download_timeout: Duration,
    pub scan_timeout: Duration,
    pub http_timeout: Duration,
    pub publish_timeout: Duration,
    pub job_max_attempts: u64,
    pub job_max_age: Duration,
    pub post_max_age: Duration,
}

fn seconds(value: Option<u64>, default: u64) -> Duration {
    Duration::from_secs(value.filter(|secs| *secs > 0).unwrap_or(default))
}

impl Config {
    pub fn from_options(
        options: &ClipStudioOptions,
        default_guild: u64,
        broker_base: String,
    ) -> anyhow::Result<Option<Self>> {
        if options.enabled != Some(true) {
            return Ok(None);
        }
        let bind = options.bind.as_deref().unwrap_or(DEFAULT_BIND);
        let storage_root = options
            .storage_root
            .clone()
            .context("CLIP_STUDIO_STORAGE_ROOT fehlt")?;
        Ok(Some(Self {
            guild_id: options.guild_id.unwrap_or(default_guild),
            bind: bind
                .parse()
                .with_context(|| format!("CLIP_STUDIO_BIND ungültig: {bind}"))?,
            public_origin: options
                .public_origin
                .clone()
                .unwrap_or_else(|| DEFAULT_ORIGIN.to_string())
                .trim_end_matches('/')
                .to_string(),
            storage_root,
            max_upload_bytes: options.max_upload_bytes.unwrap_or(DEFAULT_MAX_UPLOAD),
            disk_reserve_bytes: options.disk_reserve_bytes.unwrap_or(DEFAULT_DISK_RESERVE),
            clamd_socket: options
                .clamd_socket
                .clone()
                .unwrap_or_else(|| PathBuf::from("/var/run/clamav/clamd.ctl")),
            ytdlp_path: options
                .ytdlp_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("/usr/local/bin/yt-dlp")),
            ffprobe_path: options
                .ffprobe_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("/usr/bin/ffprobe")),
            ffmpeg_path: options
                .ffmpeg_path
                .clone()
                .unwrap_or_else(|| PathBuf::from("/usr/bin/ffmpeg")),
            tb_api_base: options
                .tb_api_base
                .as_deref()
                .map(|base| base.trim_end_matches('/').to_string()),
            tb_dashboard_url: options.tb_dashboard_url.clone(),
            broker_base,
            probe_timeout: seconds(options.probe_timeout_seconds, DEFAULT_PROBE_TIMEOUT_SECS),
            download_timeout: seconds(
                options.download_timeout_seconds,
                DEFAULT_DOWNLOAD_TIMEOUT_SECS,
            ),
            scan_timeout: seconds(options.scan_timeout_seconds, DEFAULT_SCAN_TIMEOUT_SECS),
            http_timeout: seconds(options.http_timeout_seconds, DEFAULT_HTTP_TIMEOUT_SECS),
            publish_timeout: seconds(
                options.publish_timeout_seconds,
                DEFAULT_PUBLISH_TIMEOUT_SECS,
            ),
            job_max_attempts: options
                .job_max_attempts
                .filter(|max| *max > 0)
                .unwrap_or(DEFAULT_JOB_MAX_ATTEMPTS),
            job_max_age: seconds(options.job_max_age_seconds, DEFAULT_JOB_MAX_AGE_SECS),
            post_max_age: seconds(options.post_max_age_seconds, DEFAULT_POST_MAX_AGE_SECS),
        }))
    }

    pub fn page_url(&self, path: &str) -> String {
        format!("{}{BASE}{path}", self.public_origin)
    }
}

pub struct Studio {
    pub pool: PgPool,
    pub adapter: Arc<DiscordAdapter>,
    pub cfg: Config,
    settings: RwLock<Settings>,
    pub events: events::Bus,
    pub limiter: auth::Limiter,
    pub http: reqwest::Client,
    pub session_secret: Option<Vec<u8>>,
    pub internal_token: String,
    pub vt_key: Option<String>,
    pub assets: assets::Assets,
    pub media_wake: Notify,
    pub fast_wake: Notify,
    pub members_reconciled: AtomicBool,
    pub admission: upload::Admission,
}

pub type Shared = Arc<Studio>;

impl Studio {
    pub fn youtube_ready(&self) -> bool {
        self.cfg.tb_api_base.is_some()
    }

    pub fn guild_cached(&self) -> bool {
        self.adapter
            .cache()
            .guild(serenity::all::GuildId::new(self.cfg.guild_id.max(1)))
            .is_some()
    }

    pub fn settings(&self) -> Settings {
        self.settings
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn store_settings(&self, settings: Settings) {
        *self
            .settings
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = settings;
    }

    pub fn accepts_clips(&self) -> bool {
        let settings = self.settings();
        settings.enabled && settings.license_version.is_some() && settings.license_text.is_some()
    }

    pub fn guild_id(&self) -> i64 {
        i64::try_from(self.cfg.guild_id).unwrap_or_default()
    }

    pub async fn refresh_settings(&self) -> dl_clip_studio::Result<()> {
        let settings = dl_clip_studio::store::settings::ensure(&self.pool, self.guild_id()).await?;
        self.store_settings(settings);
        Ok(())
    }
}

pub struct Deps {
    pub pool: PgPool,
    pub adapter: Arc<DiscordAdapter>,
    pub options: ClipStudioOptions,
    pub default_guild: u64,
    pub broker_base: String,
    pub internal_token: String,
}

pub async fn start(deps: Deps, dispatcher: &Dispatcher) -> anyhow::Result<Option<axum::Router>> {
    let Some(cfg) = Config::from_options(&deps.options, deps.default_guild, deps.broker_base)?
    else {
        tracing::info!("Clip Studio deaktiviert (CLIP_STUDIO_ENABLED)");
        return Ok(None);
    };
    for dir in ["clips", "posters", "finals", "incoming", "work"] {
        tokio::fs::create_dir_all(cfg.storage_root.join(dir))
            .await
            .with_context(|| format!("Clip-Studio-Verzeichnis {dir} anlegen"))?;
    }
    let guild = i64::try_from(cfg.guild_id).context("Clip-Studio-Guild-ID")?;
    let settings = dl_clip_studio::store::settings::ensure(&deps.pool, guild)
        .await
        .context("Clip-Studio-Einstellungen laden")?;
    let session_secret = SESSION_SECRET_NAMES
        .iter()
        .find_map(|name| dl_core::runtime_config::secret_value(name))
        .map(String::into_bytes);
    if session_secret.is_none() {
        tracing::error!("Clip Studio: kein Session-Secret, Anmeldung bleibt gesperrt");
    }
    let http = http_client(cfg.http_timeout)?;
    let listener = tokio::net::TcpListener::bind(cfg.bind)
        .await
        .with_context(|| format!("Clip-Studio-Port binden: {}", cfg.bind))?;
    tracing::info!(addr = %cfg.bind, "Clip Studio gebunden");
    let studio: Shared = Arc::new(Studio {
        pool: deps.pool,
        adapter: deps.adapter,
        cfg,
        settings: RwLock::new(settings),
        events: events::Bus::new(),
        limiter: auth::Limiter::default(),
        http,
        session_secret,
        internal_token: deps.internal_token,
        vt_key: dl_core::runtime_config::secret_value("VIRUSTOTAL_API_KEY"),
        assets: assets::Assets::new(),
        media_wake: Notify::new(),
        fast_wake: Notify::new(),
        members_reconciled: AtomicBool::new(false),
        admission: upload::Admission::default(),
    });
    let app = public_router(studio.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, app).await {
            tracing::error!(%error, "Clip-Studio-Server beendet");
        }
    });
    jobs::spawn(studio.clone());
    route_probe::spawn(studio.cfg.public_origin.clone(), studio.cfg.http_timeout);
    membership::spawn(studio.clone(), dispatcher);
    Ok(Some(internal::router(studio)))
}

fn public_router(studio: Shared) -> axum::Router {
    pages::router(studio.cfg.guild_id)
        .merge(api::router())
        .merge(assets::router())
        .fallback(pages::fallback)
        .method_not_allowed_fallback(pages::method_not_allowed)
        .with_state(studio)
}

#[derive(Debug)]
pub struct Fail {
    pub status: StatusCode,
    pub message: String,
    stale: bool,
}

impl Fail {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            stale: false,
        }
    }

    fn stale(message: impl Into<String>) -> Self {
        Self {
            stale: true,
            ..Self::new(StatusCode::CONFLICT, message)
        }
    }

    pub fn show_current_state(mut self) -> Self {
        self.stale = true;
        self
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "Nicht gefunden.")
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "Dafür fehlt dir die Berechtigung.")
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Interner Fehler. Bitte später erneut versuchen.",
        )
    }
}

impl From<dl_clip_studio::Error> for Fail {
    fn from(error: dl_clip_studio::Error) -> Self {
        use dl_clip_studio::Error as E;
        match error {
            E::NotFound => Self::not_found(),
            E::Conflict => Self::stale(
                "Das wurde gerade schon geändert. Seite neu laden und erneut versuchen.",
            ),
            E::Invalid(reason) => {
                tracing::debug!(reason, "Clip Studio: ungültige Aktion");
                Self::bad_request("Das ist im aktuellen Zustand nicht möglich.")
            }
            E::Duplicate => Self::new(StatusCode::CONFLICT, "Dieser Clip wurde schon eingereicht."),
            E::ImportBlocked => Self::new(
                StatusCode::FORBIDDEN,
                "Für dieses Konto sind Einreichungen gesperrt, bis du erneut zustimmst.",
            ),
            E::NoConsent => Self::new(
                StatusCode::FORBIDDEN,
                "Ohne gültige Zustimmung kann der Clip nicht verwendet werden.",
            ),
            E::OutdatedCut => Self::stale(
                "In diesem Video steckt ein Clip, der inzwischen gelöscht wurde. Öffne das Projekt wieder, schneide neu und lade dann hoch.",
            ),
            E::RecutNeeded => Self::stale(
                "Ein Clip aus diesem Projekt wurde gelöscht. Lade erst das Schnittpaket neu, schneide das Video ohne diesen Clip und schließe das Projekt dann ab.",
            ),
            E::StillPublishable => Self::stale(
                "Dieses Video kann noch veröffentlicht werden. Verwerfen geht erst, wenn das nicht mehr möglich ist.",
            ),
            E::VotingClosed => Self::new(StatusCode::CONFLICT, "Die Abstimmung ist beendet."),
            E::Unusable(ids) => Self::new(
                StatusCode::CONFLICT,
                format!(
                    "Diese Clips sind nicht mehr verwendbar: {}",
                    ids.iter()
                        .map(|id| format!("#{id}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
            E::Keys => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Datenschutzschlüssel nicht verfügbar. Bitte später erneut versuchen.",
            ),
            other => {
                tracing::error!(error = %other, "Clip Studio: Speicherfehler");
                Self::internal()
            }
        }
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "ok": false, "error": self.message, "stale": self.stale })),
        )
            .into_response()
    }
}

pub type ApiResult<T> = Result<T, Fail>;

fn http_client(timeout: Duration) -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(
            dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
        ))
        .timeout(timeout)
        .build()
        .context("HTTP-Client für Clip Studio")
}
