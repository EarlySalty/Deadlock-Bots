use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use anyhow::{bail, Context};
use axum::http::StatusCode;
use axum::response::Redirect;
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use dl_clip_studio::model::{
    failure_code, outbox_kind, ClipState, MediaFacts, NewClip, Publication, SettingsPatch,
    SourceKind,
};
use dl_clip_studio::store::clips::{self, Decision};
use dl_clip_studio::store::{projects, publications, settings};
use dl_clip_studio::{consent, voting};
use dl_discord::DiscordAdapter;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tokio::sync::Notify;
use tower_http::services::ServeDir;

use super::{
    assets, auth, events, http_client, public_router, seconds, upload, Config, Studio, BASE,
    DEFAULT_DOWNLOAD_TIMEOUT_SECS, DEFAULT_HTTP_TIMEOUT_SECS, DEFAULT_JOB_MAX_AGE_SECS,
    DEFAULT_JOB_MAX_ATTEMPTS, DEFAULT_POST_MAX_AGE_SECS, DEFAULT_PROBE_TIMEOUT_SECS,
    DEFAULT_PUBLISH_TIMEOUT_SECS, DEFAULT_SCAN_TIMEOUT_SECS,
};

const GUILD: u64 = 1_289_721_245_281_292_288;
const OWNER: u64 = 900_000_000_000_000_001;
const CUTTER: u64 = 900_000_000_000_000_002;
const MODERATOR: u64 = 900_000_000_000_000_003;
const MEMBER: u64 = 900_000_000_000_000_004;
const UNREACHABLE: u64 = 900_000_000_000_000_006;
const CUTTER_ROLE: u64 = 800_000_000_000_000_001;
const MOD_ROLE: u64 = 800_000_000_000_000_002;
fn new_preview_session_key() -> Vec<u8> {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
    .into_bytes()
}

fn preview_session_key() -> anyhow::Result<Vec<u8>> {
    session_key_from(std::env::var_os("CCS_PREVIEW_SESSION_KEY"))
}

fn session_key_from(configured: Option<std::ffi::OsString>) -> anyhow::Result<Vec<u8>> {
    let Some(configured) = configured else {
        return Ok(new_preview_session_key());
    };
    configured
        .into_string()
        .ok()
        .filter(|key| key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()))
        .map(String::into_bytes)
        .context("CCS_PREVIEW_SESSION_KEY ungültig")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Empty,
    OneWaiting,
    Full,
}

impl Scenario {
    fn parse(value: Option<&str>) -> anyhow::Result<Self> {
        match value {
            None | Some("full") => Ok(Self::Full),
            Some("empty") => Ok(Self::Empty),
            Some("one-waiting") => Ok(Self::OneWaiting),
            Some(other) => bail!("--scenario {other} ungültig: empty, one-waiting oder full"),
        }
    }
}

struct Options {
    port: u16,
    scenario: Scenario,
    publishing: bool,
    brand: PathBuf,
    pg_bin: PathBuf,
}

fn options() -> anyhow::Result<Options> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let value = |name: &str| {
        args.iter()
            .position(|arg| arg == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    Ok(Options {
        port: value("--port")
            .context("--port fehlt")?
            .parse()
            .context("--port ungültig")?,
        scenario: Scenario::parse(value("--scenario").as_deref())?,
        publishing: args.iter().any(|arg| arg == "--publishing"),
        brand: value("--brand").context("--brand fehlt")?.into(),
        pg_bin: value("--pg-bin")
            .unwrap_or_else(|| "/usr/lib/postgresql/16/bin".into())
            .into(),
    })
}

struct Cluster {
    dir: PathBuf,
    bin: PathBuf,
}

impl Cluster {
    fn start(bin: &Path) -> anyhow::Result<Self> {
        let nanos = Utc::now().timestamp_nanos_opt().unwrap_or_default();
        let dir = PathBuf::from(format!("/tmp/ccsp-{}-{nanos:x}", std::process::id()));
        std::fs::create_dir_all(&dir).context("Vorschau-Verzeichnis anlegen")?;
        let cluster = Self {
            dir,
            bin: bin.to_path_buf(),
        };
        cluster.run(
            "initdb",
            &[
                "-U",
                "deadlock",
                "--auth=trust",
                "-E",
                "UTF8",
                "--no-sync",
                "-D",
            ],
            &[cluster.data()],
        )?;
        let settings = format!(
            "-k {} -c listen_addresses='' -c shared_preload_libraries=timescaledb -c fsync=off -c max_connections=50",
            cluster.dir.display()
        );
        let log = cluster.dir.join("postgres.log");
        cluster.run(
            "pg_ctl",
            &["-w", "-o", &settings, "-l"],
            &[
                log,
                PathBuf::from("-D"),
                cluster.data(),
                PathBuf::from("start"),
            ],
        )?;
        Ok(cluster)
    }

    fn data(&self) -> PathBuf {
        self.dir.join("data")
    }

    fn run(&self, tool: &str, args: &[&str], paths: &[PathBuf]) -> anyhow::Result<()> {
        let status = Command::new(self.bin.join(tool))
            .args(args)
            .args(paths)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .with_context(|| format!("{tool} starten"))?;
        if !status.success() {
            bail!("{tool} fehlgeschlagen: {status}");
        }
        Ok(())
    }

    fn options(&self) -> PgConnectOptions {
        PgConnectOptions::new()
            .socket(&self.dir)
            .username("deadlock")
            .database("postgres")
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = self.run(
            "pg_ctl",
            &["-m", "immediate", "-D"],
            &[self.data(), PathBuf::from("stop")],
        );
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn guild_json() -> serde_json::Value {
    let role = |id: u64, name: &str, position: u64| {
        json!({"id": id.to_string(), "name": name, "color": 0, "colors": {"primary_color": 0}, "hoist": false, "position": position,
               "permissions": "0", "managed": false, "mentionable": false, "flags": 0})
    };
    let member = |id: u64, name: &str, roles: &[u64]| {
        json!({"user": {"id": id.to_string(), "username": name, "discriminator": "0", "avatar": null},
               "roles": roles.iter().map(u64::to_string).collect::<Vec<_>>(),
               "joined_at": "2025-01-01T00:00:00Z", "deaf": false, "mute": false, "flags": 0})
    };
    let channel = |id: u64, name: &str, position: u64| {
        json!({"id": id.to_string(), "type": 0, "name": name, "position": position,
               "permission_overwrites": []})
    };
    json!({
        "id": GUILD.to_string(), "name": "Deutsche Deadlock Community", "icon": null, "owner_id": OWNER.to_string(),
        "verification_level": 0, "default_message_notifications": 0, "explicit_content_filter": 0,
        "roles": [role(GUILD, "@everyone", 0), role(CUTTER_ROLE, "Cutter", 2), role(MOD_ROLE, "Moderation", 1)],
        "emojis": [], "features": [], "mfa_level": 0, "system_channel_flags": 0, "premium_tier": 0,
        "preferred_locale": "de", "nsfw_level": 0, "stickers": [], "premium_progress_bar_enabled": false,
        "joined_at": "2025-01-01T00:00:00Z", "large": false, "member_count": 4, "voice_states": [],
        "members": [
            member(OWNER, "Jonas", &[]),
            member(CUTTER, "Mara", &[CUTTER_ROLE]),
            member(MODERATOR, "Deniz", &[MOD_ROLE]),
            member(MEMBER, "Lena", &[]),
        ],
        "channels": [channel(700_000_000_000_000_001, "clip-einreichungen", 0),
                     channel(700_000_000_000_000_002, "ankündigungen", 1),
                     channel(700_000_000_000_000_003, "team-clips", 2)],
        "threads": [], "presences": [], "stage_instances": [], "guild_scheduled_events": []
    })
}

async fn fake_discord() -> anyhow::Result<SocketAddr> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .context("Discord-Attrappe binden")?;
    let addr = listener.local_addr()?;
    let app = Router::new().fallback(|uri: axum::http::Uri| async move {
        if uri.path().ends_with(&UNREACHABLE.to_string()) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"message": "Missing Access", "code": 50001})),
            );
        }
        (
            StatusCode::NOT_FOUND,
            Json(json!({"message": "Unknown Member", "code": 10007})),
        )
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(addr)
}

async fn adapter() -> anyhow::Result<Arc<DiscordAdapter>> {
    let adapter = DiscordAdapter::local_simulator(fake_discord().await?);
    let cache = Arc::new(serenity::cache::Cache::new());
    let mut event: serenity::model::event::GuildCreateEvent =
        serde_json::from_value(guild_json()).context("Vorschau-Guild")?;
    cache.update(&mut event);
    adapter.link_cache(cache);
    Ok(adapter)
}

fn id(value: u64) -> i64 {
    i64::try_from(value).unwrap_or_default()
}

fn clip_title(name: &str) -> Option<&'static str> {
    match name {
        "riskanter-sprung" => Some("Riskanter Sprung vom Dach direkt in den Teamfight"),
        "hakenwurf-mitte" => Some("Hakenwurf durch die Mitte"),
        "stummer-clip" => Some("Vier gegen einen am Patron"),
        "zipline-ambush" => Some("Hinterhalt an der Zipline"),
        "neuer-upload" => Some("Letzte Sekunde, letzter Schuss"),
        _ => None,
    }
}

async fn clip(
    pool: &PgPool,
    creator: u64,
    name: &str,
    state: ClipState,
    license: &str,
) -> anyhow::Result<i64> {
    let provider_id = name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_");
    let grant = consent::grant_manual(pool, id(creator), license).await?;
    let clip_id = clips::insert(
        pool,
        &NewClip {
            guild_id: id(GUILD),
            source_kind: SourceKind::Twitch,
            source_url: Some(format!("https://clips.twitch.tv/{provider_id}")),
            external_id: Some(provider_id),
            creator_discord_id: Some(id(creator)),
            broadcaster_id: None,
            credit_name: name.to_string(),
            credit_hidden: false,
            profile_url: None,
            consent_id: grant.id,
            source_created_at: Some(Utc::now() - chrono::Duration::days(2)),
        },
    )
    .await?;
    if let Some(title) = clip_title(name) {
        clips::set_title(pool, clip_id, title).await?;
    }
    if state != ClipState::Processing {
        let facts = MediaFacts {
            width: 1920,
            height: 1080,
            duration_ms: 14_500,
            sha256: [u8::try_from(clip_id % 250).unwrap_or_default(); 32],
            media_path: format!("{clip_id}.mp4"),
        };
        clips::set_media(pool, clip_id, 1, &facts, state).await?;
    }
    Ok(clip_id)
}

async fn configure(pool: &PgPool) -> anyhow::Result<String> {
    let guild = id(GUILD);
    let current = settings::ensure(pool, guild).await?;
    let license = current
        .license_version
        .clone()
        .context("Lizenzversion fehlt")?;
    let patch = SettingsPatch {
        cutter_role_id: Some(id(CUTTER_ROLE)),
        mod_role_id: Some(id(MOD_ROLE)),
        submit_channel_id: Some(700_000_000_000_000_001),
        announce_channel_id: Some(700_000_000_000_000_002),
        team_channel_id: Some(700_000_000_000_000_003),
        community_name: Some("Deutsche Deadlock Community".into()),
        pitch: Some("Die besten Momente der Woche aus der Community.".into()),
        invite_url: Some("https://discord.gg/deadlock-de".into()),
        hashtags: vec!["Deadlock".into(), "Clips".into()],
        license_version: Some(license.clone()),
        enabled: true,
    };
    settings::update(pool, guild, current.revision, &patch, id(OWNER)).await?;
    Ok(license)
}

async fn seed(pool: &PgPool, scenario: Scenario) -> anyhow::Result<()> {
    let license = configure(pool).await?;
    match scenario {
        Scenario::Empty => Ok(()),
        Scenario::OneWaiting => {
            clip(
                pool,
                MEMBER,
                "riskanter-sprung",
                ClipState::Quarantine,
                &license,
            )
            .await?;
            Ok(())
        }
        Scenario::Full => seed_full(pool, &license).await,
    }
}

async fn decided_clips(pool: &PgPool, license: &str) -> anyhow::Result<()> {
    let refused = clip(pool, MEMBER, "stummer-clip", ClipState::Quarantine, license).await?;
    let current = clips::get(pool, refused).await?;
    let reason = "Der Ton fehlt ab der Hälfte. Lade den Clip bitte noch einmal mit Ton hoch.";
    clips::moderate(
        pool,
        refused,
        current.revision,
        Decision::Reject(reason),
        id(MODERATOR),
    )
    .await?;
    let broken = clip(pool, MEMBER, "zu-klein", ClipState::Processing, license).await?;
    clips::reject_processing(pool, broken, 1, "below_720p").await?;
    let withdrawn = clip(pool, MEMBER, "doch-nicht", ClipState::Ready, license).await?;
    clips::withdraw(pool, withdrawn, id(MEMBER)).await?;
    for (creator, name) in [
        (CUTTER, "dreifach-kill"),
        (MODERATOR, "rettung-in-letzter-sekunde"),
        (MEMBER, "zipline-ambush"),
    ] {
        clip(pool, creator, name, ClipState::Quarantine, license).await?;
    }
    Ok(())
}

async fn finished_project(pool: &PgPool, title: &str, license: &str) -> anyhow::Result<(i64, i64)> {
    let owner = id(OWNER);
    let mut chosen = Vec::new();
    for (creator, part) in [(MEMBER, "a"), (CUTTER, "b")] {
        let name = format!("{}-{part}", title.to_lowercase().replace(' ', "-"));
        chosen.push(clip(pool, creator, &name, ClipState::Ready, license).await?);
    }
    let project = projects::create(pool, id(GUILD), title, None, owner).await?;
    let project = projects::set_items(pool, project.id, project.revision, &chosen).await?;
    let project = projects::complete(pool, project.id, project.revision, owner).await?;
    Ok((project.id, project.revision))
}

async fn publication_in(
    pool: &PgPool,
    title: &str,
    license: &str,
    steps: usize,
) -> anyhow::Result<Publication> {
    let (project, revision) = finished_project(pool, title, license).await?;
    let final_path = format!("final/{project}.mp4");
    let video_id = format!("preview-{project}");
    let mut publication =
        publications::create(pool, project, revision, &final_path, id(OWNER)).await?;
    if steps > 0 {
        publication =
            publications::set_uploaded(pool, publication.id, publication.revision, &video_id)
                .await?;
    }
    if steps > 1 {
        let at = Utc::now() + chrono::Duration::days(2);
        publication =
            publications::schedule(pool, publication.id, publication.revision, at).await?;
    }
    if steps > 2 {
        publication =
            publications::begin_public(pool, publication.id, publication.revision).await?;
    }
    Ok(publication)
}

async fn publication_states(pool: &PgPool, license: &str) -> anyhow::Result<()> {
    finished_project(pool, "Fertig geschnitten", license).await?;
    for (steps, title) in [
        "Upload läuft",
        "Privat bei YouTube",
        "Fest geplant",
        "Geht online",
    ]
    .into_iter()
    .enumerate()
    {
        publication_in(pool, title, license, steps).await?;
    }
    let failed = publication_in(pool, "Upload fehlgeschlagen", license, 0).await?;
    publications::mark_failed(pool, failed.id, failed.revision, "upload_failed").await?;
    Ok(())
}

async fn seed_full(pool: &PgPool, license: &str) -> anyhow::Result<()> {
    let guild = id(GUILD);
    let mut voted = Vec::new();
    for (creator, name) in [
        (MEMBER, "hakenwurf-mitte"),
        (CUTTER, "ult-über-drei"),
        (MODERATOR, "seelen-klau"),
    ] {
        voted.push(clip(pool, creator, name, ClipState::Ready, license).await?);
    }
    let mut open = Vec::new();
    for (creator, name) in [(MEMBER, "verteidigung-patron"), (CUTTER, "flanke-links")] {
        open.push(clip(pool, creator, name, ClipState::Ready, license).await?);
    }
    clip(
        pool,
        MEMBER,
        "riskanter-sprung",
        ClipState::Quarantine,
        license,
    )
    .await?;
    clip(pool, MEMBER, "neuer-upload", ClipState::Processing, license).await?;
    let owner = id(OWNER);
    let project =
        projects::create(pool, guild, "Woche 49", Some("Top-Clips der Woche"), owner).await?;
    let project = projects::set_items(pool, project.id, project.revision, &voted).await?;
    let project = projects::complete(pool, project.id, project.revision, owner).await?;
    let publication =
        publications::create(pool, project.id, project.revision, "final/49.mp4", owner).await?;
    let publication =
        publications::set_uploaded(pool, publication.id, publication.revision, "preview49").await?;
    let public_at = Utc::now() - chrono::Duration::days(1);
    let publication =
        publications::schedule(pool, publication.id, publication.revision, public_at).await?;
    let publication =
        publications::begin_public(pool, publication.id, publication.revision).await?;
    let publication = publications::mark_public(pool, publication.id, public_at).await?;
    for (voter, choice) in [
        (MEMBER, voted[1]),
        (CUTTER, voted[0]),
        (MODERATOR, voted[1]),
    ] {
        voting::cast(pool, publication.id, id(voter), choice, Utc::now()).await?;
    }
    let next = projects::create(pool, guild, "Woche 50", Some("Entwurf"), owner).await?;
    projects::set_items(pool, next.id, next.revision, &open).await?;
    failed_jobs(pool, publication.id, open[0]).await?;
    closed_vote(pool, license).await?;
    publication_states(pool, license).await?;
    decided_clips(pool, license).await
}

async fn failed_jobs(pool: &PgPool, publication_id: i64, clip_id: i64) -> anyhow::Result<()> {
    for (lane, kind, ref_id, error) in [
        (
            "fast",
            outbox_kind::ANNOUNCE,
            publication_id,
            failure_code::POST_STALE,
        ),
        (
            "media",
            outbox_kind::MEDIA_PROCESS,
            clip_id,
            "ffprobe exited with status 1",
        ),
        (
            "fast",
            outbox_kind::SUBMIT_PANEL,
            700_000_000_000_000_001,
            failure_code::TOO_MANY_ATTEMPTS,
        ),
    ] {
        sqlx::query(
            "INSERT INTO clip_studio.outbox (lane, kind, ref_id, due_at, first_due_at, scheduled_at, attempts, last_error, done_at, failed_at)
             VALUES ($1, $2, $3, now(), now() - interval '2 days', now() - interval '2 days', 7, $4, now(), now())",
        )
        .bind(lane)
        .bind(kind)
        .bind(ref_id)
        .bind(error)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn closed_vote(pool: &PgPool, license: &str) -> anyhow::Result<()> {
    let mut clips = Vec::new();
    for (creator, name) in [(CUTTER, "doppel-kill"), (MODERATOR, "letzte-sekunde")] {
        clips.push(clip(pool, creator, name, ClipState::Ready, license).await?);
    }
    let owner = id(OWNER);
    let project = projects::create(pool, id(GUILD), "Woche 47", None, owner).await?;
    let project = projects::set_items(pool, project.id, project.revision, &clips).await?;
    let project = projects::complete(pool, project.id, project.revision, owner).await?;
    let publication =
        publications::create(pool, project.id, project.revision, "final/47.mp4", owner).await?;
    let publication =
        publications::set_uploaded(pool, publication.id, publication.revision, "preview47").await?;
    let public_at = Utc::now() - chrono::Duration::days(10);
    let publication =
        publications::schedule(pool, publication.id, publication.revision, public_at).await?;
    let publication =
        publications::begin_public(pool, publication.id, publication.revision).await?;
    let publication = publications::mark_public(pool, publication.id, public_at).await?;
    let during = public_at + chrono::Duration::days(1);
    for (voter, choice) in [(CUTTER, clips[1]), (MODERATOR, clips[1]), (OWNER, clips[0])] {
        voting::cast(pool, publication.id, id(voter), choice, during).await?;
    }
    Ok(())
}

fn config(port: u16, publishing: bool, storage_root: PathBuf) -> Config {
    Config {
        guild_id: GUILD,
        bind: SocketAddr::from(([127, 0, 0, 1], port)),
        public_origin: format!("http://127.0.0.1:{port}"),
        storage_root,
        max_upload_bytes: 2 * 1024 * 1024 * 1024,
        disk_reserve_bytes: 0,
        clamd_socket: PathBuf::from("/nonexistent/clamd.ctl"),
        ytdlp_path: PathBuf::from("/nonexistent/yt-dlp"),
        ffprobe_path: PathBuf::from("/nonexistent/ffprobe"),
        ffmpeg_path: PathBuf::from("/nonexistent/ffmpeg"),
        tb_api_base: publishing.then(|| "http://127.0.0.1:9".into()),
        tb_dashboard_url: None,
        broker_base: "http://127.0.0.1:9".into(),
        probe_timeout: seconds(None, DEFAULT_PROBE_TIMEOUT_SECS),
        download_timeout: seconds(None, DEFAULT_DOWNLOAD_TIMEOUT_SECS),
        scan_timeout: seconds(None, DEFAULT_SCAN_TIMEOUT_SECS),
        http_timeout: seconds(None, DEFAULT_HTTP_TIMEOUT_SECS),
        publish_timeout: seconds(None, DEFAULT_PUBLISH_TIMEOUT_SECS),
        job_max_attempts: DEFAULT_JOB_MAX_ATTEMPTS,
        job_max_age: seconds(None, DEFAULT_JOB_MAX_AGE_SECS),
        post_max_age: seconds(None, DEFAULT_POST_MAX_AGE_SECS),
    }
}

async fn sample_media(storage_root: &Path, clip_id: i64, media_path: &str) -> anyhow::Result<()> {
    let video = storage_root.join(media_path);
    let poster = storage_root.join("posters").join(format!("{clip_id}.jpg"));
    let picture = format!(
        "testsrc2=size=640x360:rate=10:duration=2,hue=h={}",
        (clip_id * 47) % 360
    );
    let drawn = tokio::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i", &picture])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p"])
        .arg(&video)
        .args(["-frames:v", "1"])
        .arg(&poster)
        .stdin(std::process::Stdio::null())
        .status()
        .await;
    if !drawn.is_ok_and(|status| status.success()) {
        tokio::fs::write(&video, b"ccs-preview").await?;
    }
    Ok(())
}

async fn studio(pool: PgPool, cfg: Config, session_key: Vec<u8>) -> anyhow::Result<Studio> {
    let guild = i64::try_from(cfg.guild_id)?;
    let current = settings::ensure(&pool, guild).await?;
    let http = http_client(cfg.http_timeout)?;
    for dir in ["clips", "posters", "finals", "incoming", "work"] {
        tokio::fs::create_dir_all(cfg.storage_root.join(dir)).await?;
    }
    let media: Vec<(i64, String)> =
        sqlx::query_as("SELECT id, media_path FROM clip_studio.clips WHERE media_path IS NOT NULL")
            .fetch_all(&pool)
            .await?;
    for (clip_id, path) in media {
        sample_media(&cfg.storage_root, clip_id, &path).await?;
    }
    Ok(Studio {
        pool,
        adapter: adapter().await?,
        cfg,
        settings: RwLock::new(current),
        events: events::Bus::new(),
        limiter: auth::Limiter::default(),
        http,
        session_secret: Some(session_key),
        internal_token: "ccs-preview".into(),
        vt_key: None,
        assets: assets::Assets::new(),
        media_wake: Notify::new(),
        fast_wake: Notify::new(),
        members_reconciled: AtomicBool::new(true),
        admission: upload::Admission::default(),
    })
}

async fn shutdown() {
    let term = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    tokio::select! {
        _ = term => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

async fn serve(options: Options, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    let session_key = preview_session_key()?;
    let cluster = Cluster::start(&options.pg_bin)?;
    let _ =
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)));
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(cluster.options())
        .await
        .context("Vorschau-Datenbank")?;
    sqlx::migrate!("../../crates/dl-central-db/migrations")
        .run(&pool)
        .await
        .context("Vorschau-Datenbank")?;
    seed(&pool, options.scenario)
        .await
        .context("Vorschau-Daten")?;
    let cfg = config(
        options.port,
        options.publishing,
        cluster.dir.join("storage"),
    );
    let shared = Arc::new(studio(pool.clone(), cfg, session_key).await?);
    let landing = format!("{BASE}/");
    let app = public_router(shared)
        .route(
            "/",
            get(move || async move { Redirect::temporary(&landing) }),
        )
        .nest_service("/brand", ServeDir::new(&options.brand))
        .into_make_service_with_connect_info::<SocketAddr>();
    tracing::info!(port = options.port, "Clip-Studio-Vorschau bereit");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await
        .context("Vorschau-Server")?;
    pool.close().await;
    drop(cluster);
    Ok(())
}

pub async fn run() -> anyhow::Result<()> {
    dl_core::observability::init_tracing("warn");
    let options = options()?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", options.port))
        .await
        .context("Vorschau-Port binden")?;
    tokio::select! {
        result = serve(options, listener) => result,
        () = shutdown() => Ok(()),
    }
}

pub fn requested() -> bool {
    std::env::args().nth(1).as_deref() == Some("ccs-preview")
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn preview_session_keys_are_fresh_or_exactly_the_configured_one() {
        let first = session_key_from(None).expect("fresh key");
        let second = session_key_from(None).expect("fresh key");
        assert_eq!(first.len(), 64);
        assert_ne!(first, second);
        let configured = "a1".repeat(32);
        assert_eq!(
            session_key_from(Some(configured.clone().into())).expect("configured key"),
            configured.into_bytes()
        );
        for invalid in ["", "a1", "not-a-hex-preview-key", &"g".repeat(64)] {
            assert!(session_key_from(Some(invalid.into())).is_err());
        }
    }
}

#[cfg(test)]
mod flow_tests {
    use super::super::{media, upload};
    use super::*;
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request};
    use dl_clip_studio::model::Lane;
    use dl_clip_studio::store::outbox;
    use serde_json::Value;
    use tower::ServiceExt;

    const KEY: &[u8] = b"flow-test-session-key";

    struct Site {
        app: Router,
        origin: String,
        storage: tempfile::TempDir,
    }

    impl Site {
        async fn new(pool: &PgPool) -> Self {
            let storage = tempfile::tempdir().expect("storage");
            let cfg = config(0, false, storage.path().to_path_buf());
            let origin = cfg.public_origin.clone();
            let shared = studio(pool.clone(), cfg, KEY.to_vec())
                .await
                .expect("studio");
            Self {
                app: public_router(Arc::new(shared)),
                origin,
                storage,
            }
        }

        async fn send(&self, method: Method, path: &str, body: Value) -> (StatusCode, String) {
            let request = Request::builder()
                .method(method)
                .uri(format!("{BASE}{path}"))
                .header(header::COOKIE, auth::tests::cookie_for(OWNER, KEY))
                .header(header::ORIGIN, &self.origin)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .expect("request");
            let response = self.app.clone().oneshot(request).await.expect("response");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 4 << 20).await.expect("body");
            (status, String::from_utf8(bytes.to_vec()).expect("utf-8"))
        }

        async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
            let (status, text) = self.send(Method::POST, path, body).await;
            (status, serde_json::from_str(&text).expect("json"))
        }
    }

    #[tokio::test]
    async fn every_scenario_seeds_a_migrated_database() {
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        for scenario in [Scenario::Empty, Scenario::OneWaiting, Scenario::Full] {
            let db = dl_central_db::testing::test_pool()
                .await
                .expect("scratch database from CENTRAL_TEST_DSN");
            seed(db.pool(), scenario)
                .await
                .unwrap_or_else(|error| panic!("{scenario:?}: {error:#}"));
        }
    }

    async fn seeded() -> (dl_central_db::testing::TestDb, Site) {
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("scratch database from CENTRAL_TEST_DSN");
        let license = configure(db.pool()).await.expect("settings");
        for name in ["erster-clip", "zweiter-clip"] {
            clip(db.pool(), MEMBER, name, ClipState::Quarantine, &license)
                .await
                .expect("waiting clip");
        }
        let site = Site::new(db.pool()).await;
        (db, site)
    }

    #[tokio::test]
    async fn abandoned_work_files_go_and_open_uploads_reserve_their_rest() {
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("scratch database from CENTRAL_TEST_DSN");
        let license = configure(db.pool()).await.expect("settings");
        let withdrawn = clip(
            db.pool(),
            MEMBER,
            "zurueck",
            ClipState::Processing,
            &license,
        )
        .await
        .expect("processing clip");
        let running = clip(db.pool(), MEMBER, "laeuft", ClipState::Processing, &license)
            .await
            .expect("running clip");
        let storage = tempfile::tempdir().expect("storage");
        let cfg = config(0, false, storage.path().to_path_buf());
        let studio = studio(db.pool().clone(), cfg, KEY.to_vec())
            .await
            .expect("studio");
        let gone = 999_999;
        for clip_id in [withdrawn, running, gone] {
            let dir = media::work_dir(&studio, clip_id);
            tokio::fs::create_dir_all(&dir).await.expect("work dir");
            tokio::fs::write(dir.join("media.mp4"), b"raw")
                .await
                .expect("raw file");
        }
        clips::withdraw(db.pool(), withdrawn, id(MEMBER))
            .await
            .expect("withdraw");

        media::process(&studio, withdrawn, 1)
            .await
            .expect("process withdrawn clip");
        assert!(!media::work_dir(&studio, withdrawn).exists());

        media::sweep_work(&studio, std::time::Duration::from_secs(3600)).await;
        assert!(media::work_dir(&studio, gone).exists());
        media::sweep_work(&studio, std::time::Duration::ZERO).await;
        assert!(!media::work_dir(&studio, gone).exists());
        assert!(media::work_dir(&studio, running).exists());

        let upload = "11111111-1111-4111-8111-111111111111";
        let incoming = storage.path().join("incoming");
        tokio::fs::write(
            incoming.join(format!("{upload}.json")),
            r#"{"owner":1,"kind":"clip","size":100,"ext":"mp4","created_at":0}"#,
        )
        .await
        .expect("sidecar");
        tokio::fs::write(incoming.join(format!("{upload}.part")), [0_u8; 40])
            .await
            .expect("part");
        assert_eq!(upload::pending_bytes(&studio).await, 60);
    }

    #[tokio::test]
    async fn idle_reservations_expire_and_imports_share_the_disk_admission() {
        const MIB: u64 = 1024 * 1024;
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("scratch database from CENTRAL_TEST_DSN");
        let storage = tempfile::tempdir().expect("storage");
        let mut cfg = config(0, false, storage.path().to_path_buf());
        cfg.max_upload_bytes = 700 * MIB;
        cfg.disk_reserve_bytes = fs2::available_space(storage.path())
            .expect("free space")
            .checked_sub(1024 * MIB)
            .expect("test needs 1 GiB of free disk");
        let studio = studio(db.pool().clone(), cfg, KEY.to_vec())
            .await
            .expect("studio");
        let id = "22222222-2222-4222-8222-222222222222";
        let incoming = storage.path().join("incoming");
        let sidecar = incoming.join(format!("{id}.json"));
        let part = incoming.join(format!("{id}.part"));
        tokio::fs::write(
            &sidecar,
            format!(
                r#"{{"owner":1,"kind":"clip","size":{},"ext":"mp4","created_at":0}}"#,
                700 * MIB
            ),
        )
        .await
        .expect("sidecar");
        tokio::fs::write(&part, b"").await.expect("part");

        assert_eq!(upload::pending_bytes(&studio).await, 700 * MIB);
        assert!(upload::reserve_import(&studio).await.is_none());

        let idle = std::time::SystemTime::now()
            - upload::RESERVATION_IDLE
            - std::time::Duration::from_secs(60);
        for path in [&sidecar, &part] {
            std::fs::File::options()
                .write(true)
                .open(path)
                .and_then(|file| file.set_modified(idle))
                .expect("age upload");
        }
        assert_eq!(upload::pending_bytes(&studio).await, 0);

        let import = upload::reserve_import(&studio).await.expect("import");
        assert!(!upload::admits(&studio, 700 * MIB).await);
        assert!(upload::open_for_chunk(&studio, id, 700 * MIB, 1)
            .await
            .is_err());
        assert!(part.exists() && sidecar.exists());
        drop(import);

        upload::open_for_chunk(&studio, id, 700 * MIB, 1)
            .await
            .expect("resume with room");
        assert_eq!(upload::pending_bytes(&studio).await, 700 * MIB);

        let license = configure(db.pool()).await.expect("settings");
        let link = clip(db.pool(), MEMBER, "voll", ClipState::Processing, &license)
            .await
            .expect("link clip");
        assert!(matches!(
            media::process(&studio, link, media::MAX_TRANSIENT_ATTEMPTS).await,
            Ok(media::Outcome::Wait(_))
        ));
        let waiting = clips::get(db.pool(), link).await.expect("link clip");
        assert_eq!(waiting.state, ClipState::Processing.as_str());
    }

    #[tokio::test]
    #[ignore = "needs CENTRAL_TEST_DSN scratch database"]
    async fn waiting_for_disk_space_keeps_the_download_attempts_and_the_age_limit() {
        let db = seeded().await.0;
        let pool = db.pool();
        let now = Utc::now();
        let lease = chrono::Duration::minutes(1);
        let kind = outbox_kind::MEDIA_PROCESS;
        outbox::enqueue(pool, Lane::Media, kind, i64::MAX, now)
            .await
            .expect("enqueue");
        let claim = |at| async move {
            outbox::claim(pool, Lane::Media, at, 100, lease)
                .await
                .expect("claim")
                .into_iter()
                .find(|job| job.ref_id == i64::MAX)
                .expect("job")
        };
        let first = claim(now + lease).await;
        outbox::wait(pool, first.id, "Speicher voll", now)
            .await
            .expect("wait");
        let second = claim(now + lease).await;
        assert_eq!(second.attempts, first.attempts);
        assert_eq!(second.first_due_at, first.first_due_at);
    }

    async fn first_waiting(pool: &PgPool) -> dl_clip_studio::model::Clip {
        clips::list_waiting(pool, id(GUILD), 1)
            .await
            .expect("waiting clips")
            .remove(0)
    }

    fn queue_part(reply: &Value) -> &str {
        let html = reply["html"].as_str().expect("html");
        let start = html.find("id=\"queue\"").expect("queue region");
        &html[start..]
    }

    #[tokio::test]
    #[ignore = "needs CENTRAL_TEST_DSN scratch database"]
    async fn a_note_hands_the_queue_the_revision_it_needs_to_decide() {
        let (db, site) = seeded().await;
        let clip = first_waiting(db.pool()).await;
        let path = format!("/api/clips/{}", clip.id);
        let (status, noted) = site
            .post(
                &format!("{path}/notes"),
                json!({"rev": clip.revision, "note": "Gute Szene", "tags": ""}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let revision = first_waiting(db.pool()).await.revision;
        assert!(revision > clip.revision);
        let queue = queue_part(&noted);
        assert!(queue.contains(&format!("name=\"rev\" value=\"{revision}\"")));
        assert!(queue.contains("Gute Szene"));

        let decide = |rev: i64| json!({"rev": rev, "from": "card", "state": "ready"});
        let endpoint = format!("{path}/moderate");
        let (status, stale) = site.post(&endpoint, decide(clip.revision)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(stale["stale"], json!(true));

        let (status, decided) = site.post(&endpoint, decide(revision)).await;
        assert_eq!(status, StatusCode::OK);
        let queue = queue_part(&decided);
        assert!(!queue.contains(&format!("/clips/{}/moderate", clip.id)));
        assert!(queue.contains("1 Clip wartet"));
    }

    #[tokio::test]
    #[ignore = "needs CENTRAL_TEST_DSN scratch database"]
    async fn a_clip_page_is_a_page_for_every_visit() {
        let (db, site) = seeded().await;
        let clip_id = first_waiting(db.pool()).await.id;
        let request = Request::builder()
            .uri(format!("{BASE}/studio/clips/{clip_id}"))
            .body(Body::empty())
            .expect("request");
        let response = site.app.clone().oneshot(request).await.expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4 << 20).await.expect("body");
        let signed_out = String::from_utf8(bytes.to_vec()).expect("utf-8");
        assert!(signed_out.contains("Mit Discord anmelden"));
        assert!(!signed_out.contains("<video"));

        std::fs::remove_file(site.storage.path().join(format!("{clip_id}.mp4"))).expect("video");
        let path = format!("/studio/clips/{clip_id}");
        let (status, lost) = site.send(Method::GET, &path, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert!(lost.contains("liegt nicht mehr auf dem Server"));

        let (status, gone) = site
            .send(Method::GET, "/studio/clips/999999", Value::Null)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(gone.contains("Seite nicht gefunden"));
    }

    #[tokio::test]
    #[ignore = "needs CENTRAL_TEST_DSN scratch database"]
    async fn the_archive_shows_waiting_clips_only_on_request() {
        let (db, site) = seeded().await;
        let card = format!("id=\"clip-{}\"", first_waiting(db.pool()).await.id);
        for (path, listed) in [("/studio", false), ("/studio?state=quarantine", true)] {
            let (status, page) = site.send(Method::GET, path, Value::Null).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(page.contains(&card), listed, "{path}");
        }
    }
}
