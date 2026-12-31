use std::path::{Component, Path};
use std::time::Duration;

use chrono::{DateTime, Utc};
use dl_clip_studio::model::{failure_code, outbox_kind, Lane, OutboxJob};
use dl_clip_studio::store::{clips, outbox, retention as retention_store};
use dl_clip_studio::{privacy, retention};

use super::media::{self, Outcome};
use super::{discord, publish, upload, Shared, Studio};

pub mod kind {
    pub use dl_clip_studio::model::outbox_kind::{
        ANNOUNCE, CREATOR_NOTIFY, MEDIA_PROCESS, MEDIA_PURGE, PUBLISH_CLEANUP, PUBLISH_UPLOAD,
        PUBLISH_VISIBILITY, SUBMIT_PANEL, TEAM_NOTIFY, VOTE_CLOSE,
    };
}

pub use dl_clip_studio::model::outbox_kind::lane_for;

const MEDIA_LEASE_MINUTES: i64 = 45;
const FAST_LEASE_MINUTES: i64 = 5;
const IDLE: Duration = Duration::from_secs(15);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const SETTINGS_REFRESH: Duration = Duration::from_secs(5 * 60);
const DISABLED_RETRY_MINUTES: i64 = 15;
const WAIT_RETRY_MINUTES: i64 = 5;
const DISABLED: &str = "Clip Studio deaktiviert";

fn is_outward(kind: &str) -> bool {
    !matches!(kind, kind::MEDIA_PROCESS | kind::MEDIA_PURGE)
}

pub fn wake(studio: &Studio, kind: &str) {
    match lane_for(kind) {
        Lane::Media => studio.media_wake.notify_one(),
        Lane::Fast => studio.fast_wake.notify_one(),
    }
}

pub async fn enqueue(studio: &Studio, kind: &str, ref_id: i64) -> Result<(), String> {
    outbox::enqueue_now(&studio.pool, kind, ref_id)
        .await
        .map_err(|error| error.to_string())?;
    wake(studio, kind);
    Ok(())
}

fn expiry(studio: &Studio, job: &OutboxJob) -> Option<&'static str> {
    if outbox_kind::is_discord_post(&job.kind) && discord::stale(studio, job.scheduled_at) {
        return Some(failure_code::POST_STALE);
    }
    let age = (Utc::now() - job.first_due_at).to_std().unwrap_or_default();
    if age > studio.cfg.job_max_age {
        return Some(failure_code::JOB_TOO_OLD);
    }
    (u64::try_from(job.attempts).unwrap_or_default() > studio.cfg.job_max_attempts)
        .then_some(failure_code::TOO_MANY_ATTEMPTS)
}

fn paused(studio: &Studio, job: &OutboxJob) -> bool {
    !studio.settings().enabled && is_outward(&job.kind)
}

async fn pause(studio: &Studio, job: &OutboxJob) {
    let until = Utc::now() + chrono::Duration::minutes(DISABLED_RETRY_MINUTES);
    if let Err(error) = outbox::pause(&studio.pool, job.id, DISABLED, until).await {
        tracing::error!(%error, job_id = job.id, "Clip Studio: Auftragsstatus nicht gespeichert");
    }
}

async fn finalize_expired(studio: &Studio, job: &OutboxJob) -> Result<(), String> {
    match job.kind.as_str() {
        kind::MEDIA_PROCESS => media::give_up(studio, job.ref_id).await,
        kind::PUBLISH_UPLOAD | kind::PUBLISH_VISIBILITY => {
            publish::give_up(studio, &job.kind, job.ref_id).await
        }
        _ => Ok(()),
    }
}

async fn expire(studio: &Studio, job: &OutboxJob, reason: &str) {
    if let Err(error) = finalize_expired(studio, job).await {
        tracing::error!(kind = %job.kind, ref_id = job.ref_id, %error, "Clip Studio: abgelaufener Auftrag nicht abgeschlossen");
        settle(studio, job, Err(error)).await;
        return;
    }
    tracing::warn!(kind = %job.kind, ref_id = job.ref_id, attempts = job.attempts, reason, "Clip Studio: Auftrag endgültig fehlgeschlagen");
    if let Err(error) = outbox::give_up(&studio.pool, job.id, reason).await {
        tracing::error!(%error, job_id = job.id, "Clip Studio: Auftragsstatus nicht gespeichert");
    }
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
    match job.kind.as_str() {
        kind::MEDIA_PROCESS => media::process(studio, job.ref_id, job.attempts).await,
        kind::MEDIA_PURGE => purge(studio, job.ref_id).await,
        kind::PUBLISH_UPLOAD => publish::upload_step(studio, job.ref_id, job.first_due_at).await,
        kind::PUBLISH_CLEANUP => publish::cleanup_step(studio, job.ref_id).await,
        kind::PUBLISH_VISIBILITY => {
            publish::visibility_step(studio, job.ref_id, job.first_due_at).await
        }
        kind::ANNOUNCE => discord::announce(studio, job.ref_id, job.scheduled_at).await,
        kind::CREATOR_NOTIFY => {
            discord::notify_creators(studio, job.ref_id, job.scheduled_at).await
        }
        kind::VOTE_CLOSE => discord::post_result(studio, job.ref_id, job.scheduled_at).await,
        kind::TEAM_NOTIFY => discord::team_notify(studio, job.ref_id, job.scheduled_at).await,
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
        Ok(Outcome::Wait(reason)) => {
            let until = Utc::now() + chrono::Duration::minutes(WAIT_RETRY_MINUTES);
            outbox::wait(&studio.pool, job.id, &reason, until).await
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
            if paused(&studio, &job) {
                pause(&studio, &job).await;
                continue;
            }
            if let Some(reason) = expiry(&studio, &job) {
                expire(&studio, &job, reason).await;
                continue;
            }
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
                if let Err(error) = enqueue(studio, kind::MEDIA_PROCESS, id).await {
                    tracing::error!(%error, clip_id = id, "Clip Studio: Auftrag nicht eingereiht");
                }
            }
        }
        Err(error) => tracing::warn!(%error, "Clip Studio: offene Clips nicht lesbar"),
    }
}

async fn refresh_submit_panel(studio: &Studio) {
    let Some(channel_id) = studio.settings().submit_channel_id else {
        return;
    };
    let outdated = match discord::panel_outdated(studio, channel_id).await {
        Ok(outdated) => outdated,
        Err(error) => {
            tracing::warn!(%error, "Clip Studio: Einreichungs-Panel nicht prüfbar");
            return;
        }
    };
    if outdated {
        if let Err(error) = enqueue(studio, kind::SUBMIT_PANEL, channel_id).await {
            tracing::error!(%error, "Clip Studio: Einreichungs-Panel nicht eingereiht");
        }
    }
}

async fn daily_loop(studio: Shared) {
    recover_processing(&studio).await;
    loop {
        refresh_submit_panel(&studio).await;
        replay(&studio).await;
        sweep(&studio).await;
        upload::sweep_stale(&studio, 24 * 60 * 60).await;
        media::sweep_work(&studio, DAY).await;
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

async fn delete_clip(studio: &Studio, clip_id: i64, now: DateTime<Utc>) -> bool {
    let deletion = match retention_store::begin_clip_deletion(&studio.pool, clip_id, now).await {
        Ok(Some(deletion)) => deletion,
        Ok(None) => return true,
        Err(error) => {
            tracing::error!(%error, clip_id, "Clip Studio: Löschung nicht möglich");
            return false;
        }
    };
    let media = match deletion.path.as_deref() {
        None => None,
        Some(relative) => match stored_path(studio, relative) {
            Some(path) => Some(path),
            None => {
                tracing::error!(clip_id, "Clip Studio: ungültiger Dateipfad");
                return false;
            }
        },
    };
    if !(remove(Some(media::poster_path(studio, clip_id))).await
        && remove(media).await
        && media::discard_work(studio, clip_id).await)
    {
        return false;
    }
    let projects = deletion.projects.clone();
    match deletion.commit().await {
        Ok(()) => {
            for (project_id, revision) in projects {
                studio.events.publish("project", project_id, revision);
            }
            true
        }
        Err(error) => {
            tracing::error!(%error, clip_id, "Clip Studio: Löschung nicht bestätigt");
            false
        }
    }
}

async fn delete_final(studio: &Studio, publication_id: i64, now: DateTime<Utc>) {
    let deletion =
        match retention_store::begin_final_deletion(&studio.pool, publication_id, now).await {
            Ok(Some(deletion)) => deletion,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(%error, publication_id, "Clip Studio: Löschung nicht möglich");
                return;
            }
        };
    let Some(file) = deletion.path.as_deref().map(|p| stored_path(studio, p)) else {
        return;
    };
    let Some(file) = file else {
        tracing::error!(publication_id, "Clip Studio: ungültiger Dateipfad");
        return;
    };
    if !(remove_thumbnails(studio, deletion.path.as_deref()).await && remove(Some(file)).await) {
        return;
    }
    if let Err(error) = deletion.commit().await {
        tracing::error!(%error, publication_id, "Clip Studio: Löschung nicht bestätigt");
    }
}

pub async fn purge(studio: &Studio, clip_id: i64) -> Result<Outcome, String> {
    if delete_clip(studio, clip_id, Utc::now()).await {
        Ok(Outcome::Done)
    } else {
        Ok(Outcome::Retry("Dateien nicht gelöscht".into()))
    }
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
        delete_clip(studio, due.id, now).await;
    }
    for due in &plan.final_videos {
        delete_final(studio, due.id, now).await;
    }
    match retention_store::apply_rows(&studio.pool, &plan, now).await {
        Ok(applied) => tracing::info!(?applied, "Clip Studio: Aufbewahrung angewendet"),
        Err(error) => tracing::error!(%error, "Clip Studio: Aufbewahrung nicht angewendet"),
    }
}
