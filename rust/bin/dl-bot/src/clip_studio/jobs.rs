use std::path::{Component, Path};
use std::time::Duration;

use chrono::Utc;
use dl_clip_studio::model::{Lane, OutboxJob};
use dl_clip_studio::store::{clips, outbox, retention as retention_store};
use dl_clip_studio::{privacy, retention};

use super::media::{self, Outcome};
use super::{discord, publish, upload, Shared, Studio};

pub mod kind {
    pub use dl_clip_studio::model::outbox_kind::{ANNOUNCE, CREATOR_NOTIFY, VOTE_CLOSE};
    pub const MEDIA_PROCESS: &str = "media_process";
    pub const PUBLISH_UPLOAD: &str = "publish_upload";
    pub const PUBLISH_CLEANUP: &str = "publish_cleanup";
    pub const PUBLISH_VISIBILITY: &str = "publish_visibility";
    pub const TEAM_NOTIFY: &str = "team_notify";
    pub const SUBMIT_PANEL: &str = "submit_panel";
}

const MEDIA_LEASE_MINUTES: i64 = 45;
const FAST_LEASE_MINUTES: i64 = 5;
const IDLE: Duration = Duration::from_secs(15);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const SETTINGS_REFRESH: Duration = Duration::from_secs(5 * 60);
const DISABLED_RETRY_MINUTES: i64 = 15;
const DISABLED: &str = "Clip Studio deaktiviert";

pub fn lane_for(kind: &str) -> Lane {
    match kind {
        kind::MEDIA_PROCESS | kind::PUBLISH_UPLOAD => Lane::Media,
        _ => Lane::Fast,
    }
}

fn is_outward(kind: &str) -> bool {
    kind != kind::MEDIA_PROCESS
}

pub async fn enqueue(studio: &Studio, lane: Lane, kind: &str, ref_id: i64) {
    if let Err(error) = outbox::enqueue(&studio.pool, lane, kind, ref_id, Utc::now()).await {
        tracing::error!(%error, kind, ref_id, "Clip Studio: Auftrag nicht eingereiht");
        return;
    }
    match lane {
        Lane::Media => studio.media_wake.notify_one(),
        Lane::Fast => studio.fast_wake.notify_one(),
    }
}

pub async fn enqueue_team_notify(studio: &Studio, clip_id: i64) {
    enqueue(studio, Lane::Fast, kind::TEAM_NOTIFY, clip_id).await;
}

pub fn spawn(studio: Shared) {
    tokio::spawn(lane_loop(studio.clone(), Lane::Media));
    tokio::spawn(lane_loop(studio.clone(), Lane::Fast));
    tokio::spawn(daily_loop(studio.clone()));
    tokio::spawn(settings_loop(studio));
}

fn backoff(attempts: i32) -> chrono::Duration {
    let seconds = i64::from(attempts.clamp(1, 30)) * 30;
    chrono::Duration::seconds(seconds.min(15 * 60))
}

async fn run_job(studio: &Studio, job: &OutboxJob) -> Result<Outcome, String> {
    let disabled = !studio.settings().enabled;
    if disabled && is_outward(&job.kind) {
        return Ok(Outcome::Retry(DISABLED.into()));
    }
    match job.kind.as_str() {
        kind::MEDIA_PROCESS => media::process(studio, job.ref_id, job.attempts).await,
        kind::PUBLISH_UPLOAD => publish::upload_step(studio, job.ref_id).await,
        kind::PUBLISH_CLEANUP => publish::cleanup_step(studio, job.ref_id).await,
        kind::PUBLISH_VISIBILITY => publish::visibility_step(studio, job.ref_id).await,
        kind::ANNOUNCE => discord::announce(studio, job.ref_id).await,
        kind::CREATOR_NOTIFY => discord::notify_creators(studio, job.ref_id).await,
        kind::VOTE_CLOSE => discord::post_result(studio, job.ref_id).await,
        kind::TEAM_NOTIFY => discord::team_notify(studio, job.ref_id).await,
        kind::SUBMIT_PANEL => discord::submit_panel(studio, job.ref_id).await,
        other => {
            tracing::error!(kind = other, "Clip Studio: unbekannter Auftrag");
            Ok(Outcome::Done)
        }
    }
}

async fn settle(studio: &Studio, job: &OutboxJob, result: Result<Outcome, String>) {
    let stored = match result {
        Ok(Outcome::Done) => outbox::complete(&studio.pool, job.id).await,
        Ok(Outcome::Retry(reason)) if reason == DISABLED => {
            let wait = chrono::Duration::minutes(DISABLED_RETRY_MINUTES);
            outbox::defer(&studio.pool, job.id, &reason, Utc::now() + wait).await
        }
        Ok(Outcome::Retry(reason)) => {
            outbox::fail(
                &studio.pool,
                job.id,
                &reason,
                Utc::now() + backoff(job.attempts),
            )
            .await
        }
        Err(error) => {
            tracing::warn!(kind = %job.kind, ref_id = job.ref_id, %error, "Clip Studio: Auftrag fehlgeschlagen");
            outbox::fail(
                &studio.pool,
                job.id,
                &error,
                Utc::now() + backoff(job.attempts),
            )
            .await
        }
    };
    if let Err(error) = stored {
        tracing::error!(%error, job_id = job.id, "Clip Studio: Auftragsstatus nicht gespeichert");
    }
}

async fn lane_loop(studio: Shared, lane: Lane) {
    let (limit, lease) = match lane {
        Lane::Media => (1, chrono::Duration::minutes(MEDIA_LEASE_MINUTES)),
        Lane::Fast => (10, chrono::Duration::minutes(FAST_LEASE_MINUTES)),
    };
    loop {
        if lane == Lane::Fast && studio.settings().enabled {
            publish::tick(&studio).await;
        }
        let jobs = outbox::claim(&studio.pool, lane, Utc::now(), limit, lease)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Clip Studio: Aufträge nicht abrufbar");
                Vec::new()
            });
        let idle = jobs.is_empty();
        for job in jobs {
            let result = run_job(&studio, &job).await;
            settle(&studio, &job, result).await;
        }
        if idle {
            let wake = match lane {
                Lane::Media => studio.media_wake.notified(),
                Lane::Fast => studio.fast_wake.notified(),
            };
            let _ = tokio::time::timeout(IDLE, wake).await;
        }
    }
}

async fn settings_loop(studio: Shared) {
    loop {
        tokio::time::sleep(SETTINGS_REFRESH).await;
        if let Err(error) = studio.refresh_settings().await {
            tracing::warn!(%error, "Clip Studio: Einstellungen nicht aktualisiert");
        }
    }
}

async fn recover_processing(studio: &Studio) {
    match clips::processing_ids(&studio.pool).await {
        Ok(ids) => {
            for (id, _) in ids {
                enqueue(studio, Lane::Media, kind::MEDIA_PROCESS, id).await;
            }
        }
        Err(error) => tracing::warn!(%error, "Clip Studio: offene Clips nicht lesbar"),
    }
}

async fn daily_loop(studio: Shared) {
    recover_processing(&studio).await;
    loop {
        replay(&studio).await;
        sweep(&studio).await;
        upload::sweep_stale(&studio, 24 * 60 * 60).await;
        tokio::time::sleep(DAY).await;
    }
}

async fn replay(studio: &Studio) {
    match privacy::replay_erasures(&studio.pool).await {
        Ok(counts) => {
            let total: i64 = counts.values().sum();
            if total > 0 {
                tracing::info!(
                    total,
                    "Clip Studio: Löschungen nach Wiederherstellung erneut angewendet"
                );
            }
        }
        Err(error) => tracing::error!(%error, "Clip Studio: Löschungen nicht erneut anwendbar"),
    }
}

fn stored_path(studio: &Studio, relative: &str) -> Option<std::path::PathBuf> {
    let path = Path::new(relative);
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
        .then(|| studio.cfg.storage_root.join(path))
}

async fn remove(path: Option<std::path::PathBuf>) -> bool {
    match path {
        None => true,
        Some(path) => match tokio::fs::remove_file(&path).await {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                tracing::error!(%error, path = %path.display(), "Clip Studio: Datei nicht löschbar");
                false
            }
        },
    }
}

async fn remove_thumbnails(studio: &Studio, final_relative: Option<&str>) -> bool {
    let Some(final_relative) = final_relative else {
        return true;
    };
    let mut all = true;
    for relative in upload::thumbnail_candidates(final_relative) {
        all &= remove(stored_path(studio, &relative)).await;
    }
    all
}

async fn sweep(studio: &Studio) {
    let now = Utc::now();
    let snapshot = match retention_store::load_snapshot(&studio.pool).await {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::error!(%error, "Clip Studio: Aufbewahrung nicht lesbar");
            return;
        }
    };
    let plan = retention::plan(&snapshot, now);
    if plan.is_empty() {
        return;
    }
    for due in &plan.clip_media {
        let media = due.path.as_deref().map(|p| stored_path(studio, p));
        if media.as_ref().is_some_and(Option::is_none) {
            continue;
        }
        let _ = remove(Some(media::poster_path(studio, due.id))).await;
        if remove(media.flatten()).await {
            if let Err(error) =
                retention_store::confirm_clip_deleted(&studio.pool, due.id, now).await
            {
                tracing::error!(%error, clip_id = due.id, "Clip Studio: Löschung nicht bestätigt");
            }
        }
    }
    for due in &plan.final_videos {
        let file = due.path.as_deref().map(|p| stored_path(studio, p));
        if file.as_ref().is_some_and(Option::is_none) {
            continue;
        }
        if remove_thumbnails(studio, due.path.as_deref()).await && remove(file.flatten()).await {
            if let Err(error) = retention_store::confirm_final_deleted(&studio.pool, due.id).await {
                tracing::error!(%error, publication_id = due.id, "Clip Studio: Löschung nicht bestätigt");
            }
        }
    }
    match retention_store::apply_rows(&studio.pool, &plan).await {
        Ok(applied) => tracing::info!(?applied, "Clip Studio: Aufbewahrung angewendet"),
        Err(error) => tracing::error!(%error, "Clip Studio: Aufbewahrung nicht angewendet"),
    }
}
