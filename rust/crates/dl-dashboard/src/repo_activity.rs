//! `/api/repo-activity` — liefert das vom Rust-Collector `dl-repostats`
//! erzeugte Artefakt `repo_activity.json` inklusive aktuellem Refresh-Status
//! (Session-Auth), plus `POST /api/repo-activity/refresh`, der den Collector
//! asynchron im Hintergrund startet und sofort `202 Accepted` zurückgibt.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Value};

use crate::config::DashboardConfig;
use crate::web::{err_text, ok_json, DashboardApp};

/// Laufstatus des asynchronen `dl-repostats`-Collectors.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct RepoRefreshState {
    pub running: bool,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub last_error: Option<String>,
}

/// Antwort, wenn der Collector noch nie lief (Datei fehlt) — wie das Original.
fn unavailable() -> Value {
    json!({
        "available": false,
        "repos": [],
        "excludes": [],
        "error": "Noch keine Daten — der Collector (dl-repostats) lief noch nicht.",
    })
}

fn artifact_path(cfg: &DashboardConfig, data_dir: &Path) -> PathBuf {
    cfg.repostats_out
        .clone()
        .unwrap_or_else(|| data_dir.join("repo_activity.json"))
}

fn resolve_repostats_bin(cfg: &DashboardConfig, data_dir: &Path) -> Option<PathBuf> {
    if let Some(explicit) = cfg.repostats_bin.clone() {
        return Some(explicit);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("dl-repostats");
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    std::path::absolute(data_dir).ok().and_then(|d| {
        d.parent()
            .map(|r| r.join("rust/target/release/dl-repostats"))
    })
}

fn resolve_repostats_base(cfg: &DashboardConfig, data_dir: &Path) -> Option<PathBuf> {
    if let Some(explicit) = cfg.repostats_base.clone() {
        return Some(explicit);
    }
    std::path::absolute(data_dir)
        .ok()
        .and_then(|d| d.parent().and_then(|r| r.parent().map(Path::to_path_buf)))
}

fn attach_refresh_state(mut payload: Value, refresh: &RepoRefreshState) -> Value {
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("refresh".to_string(), json!(refresh));
    }
    payload
}

async fn run_collector(
    bin: PathBuf,
    base: PathBuf,
    out_path: PathBuf,
    timeout: Duration,
) -> Result<(), String> {
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.env("REPOSTATS_BASE", &base)
        .env("REPOSTATS_OUT", &out_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|err| {
        tracing::error!(%err, bin = %bin.display(), "dl-repostats Start fehlgeschlagen");
        format!("Collector-Start fehlgeschlagen: {err}")
    })?;
    let run = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            tracing::error!(%err, "dl-repostats Lauf fehlgeschlagen");
            return Err(format!("Collector-Lauf fehlgeschlagen: {err}"));
        }
        Err(_) => {
            let secs = timeout.as_secs();
            tracing::error!(timeout_secs = secs, "dl-repostats Zeitlimit überschritten");
            return Err(format!(
                "Collector-Lauf hat das Zeitlimit überschritten (>{secs}s)."
            ));
        }
    };
    if !run.status.success() {
        let detail: String = String::from_utf8_lossy(&run.stderr)
            .trim()
            .chars()
            .take(500)
            .collect();
        tracing::error!(
            status = ?run.status.code(),
            detail = %detail,
            "dl-repostats exit != 0"
        );
        return Err(if detail.is_empty() {
            "Collector-Lauf fehlgeschlagen".to_string()
        } else {
            format!("Collector-Lauf fehlgeschlagen: {detail}")
        });
    }
    tracing::info!(out = %out_path.display(), "dl-repostats erfolgreich abgeschlossen");
    Ok(())
}

pub async fn repo_activity(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let path = artifact_path(app.cfg(), app.data_dir());
    let refresh = app.repo_refresh().lock().await.clone();
    let payload = match tokio::fs::read_to_string(&path).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "repo_activity.json ungültiges JSON");
                return err_text(500, "repo_activity.json ungültiges JSON");
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => unavailable(),
        Err(err) => {
            tracing::error!(%err, path = %path.display(), "repo_activity.json unlesbar");
            return err_text(500, "repo_activity.json unlesbar");
        }
    };
    ok_json(attach_refresh_state(payload, &refresh))
}

/// POST `/api/repo-activity/refresh` — startet `dl-repostats` asynchron im
/// Hintergrund und gibt sofort `202 Accepted` mit dem Laufstatus zurück.
/// Voll-Zugriff + CSRF via `guard_mutate`.
pub async fn repo_activity_refresh(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
) -> Response {
    if let Err(resp) = app.guard_mutate(&headers, true).await {
        return resp;
    }
    let Some(bin) = resolve_repostats_bin(app.cfg(), app.data_dir()) else {
        tracing::error!("repo_activity: dl-repostats-Pfad nicht auflösbar");
        return err_text(503, "dl-repostats-Binary nicht auffindbar.");
    };
    if !bin.is_file() {
        tracing::error!(bin = %bin.display(), "repo_activity: dl-repostats fehlt");
        return err_text(
            503,
            "dl-repostats-Binary fehlt im Release-Verzeichnis (dl-repostats).",
        );
    }
    let Some(base) = resolve_repostats_base(app.cfg(), app.data_dir()) else {
        tracing::error!("repo_activity: REPOSTATS_BASE nicht auflösbar");
        return err_text(503, "REPOSTATS_BASE nicht konfiguriert.");
    };
    if !base.is_dir() {
        tracing::error!(base = %base.display(), "repo_activity: REPOSTATS_BASE Verzeichnis fehlt");
        return err_text(503, "REPOSTATS_BASE-Verzeichnis existiert nicht.");
    }
    let out_path = artifact_path(app.cfg(), app.data_dir());

    let refresh_lock = Arc::clone(app.repo_refresh());
    let started_at = {
        let mut state = refresh_lock.lock().await;
        if state.running {
            return (
                StatusCode::ACCEPTED,
                axum::Json(json!({
                    "accepted": true,
                    "running": true,
                    "already_running": true,
                    "started_at": state.started_at,
                })),
            )
                .into_response();
        }
        let now = chrono::Utc::now().to_rfc3339();
        state.running = true;
        state.started_at = Some(now.clone());
        state.last_error = None;
        now
    };

    tracing::info!(
        bin = %bin.display(),
        base = %base.display(),
        out = %out_path.display(),
        "AUDIT master-dashboard repo-activity refresh gestartet"
    );

    let timeout = Duration::from_secs(app.cfg().repo_refresh_timeout_secs);
    tokio::spawn(async move {
        let result = run_collector(bin, base, out_path, timeout).await;
        let finished_at = chrono::Utc::now().to_rfc3339();
        let mut state = refresh_lock.lock().await;
        state.running = false;
        state.finished_at = Some(finished_at);
        state.last_error = result.err();
    });

    (
        StatusCode::ACCEPTED,
        axum::Json(json!({
            "accepted": true,
            "running": true,
            "already_running": false,
            "started_at": started_at,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    fn cfg_with(pairs: &[(&str, &str)]) -> DashboardConfig {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        DashboardConfig::from_lookup(move |k| map.get(k).cloned())
    }

    #[test]
    fn explicit_repostats_paths_override_data_dir_fallback() {
        let cfg = cfg_with(&[
            ("REPOSTATS_BASE", "/srv/repos"),
            ("REPOSTATS_OUT", "/var/lib/repostats/out.json"),
            ("REPOSTATS_BIN", "/opt/bots/dl-repostats"),
        ]);
        let data_dir = Path::new("/tmp/ignored/data");
        assert_eq!(
            artifact_path(&cfg, data_dir),
            PathBuf::from("/var/lib/repostats/out.json")
        );
        assert_eq!(
            resolve_repostats_base(&cfg, data_dir),
            Some(PathBuf::from("/srv/repos"))
        );
        assert_eq!(
            resolve_repostats_bin(&cfg, data_dir),
            Some(PathBuf::from("/opt/bots/dl-repostats"))
        );
    }

    #[test]
    fn fallback_uses_data_dir_when_repostats_env_unset() {
        let cfg = cfg_with(&[]);
        let data_dir = Path::new("/tmp/root/Deadlock-Bots/data");
        assert_eq!(
            artifact_path(&cfg, data_dir),
            PathBuf::from("/tmp/root/Deadlock-Bots/data/repo_activity.json")
        );
        assert_eq!(
            resolve_repostats_base(&cfg, data_dir),
            Some(PathBuf::from("/tmp/root"))
        );
    }

    #[tokio::test]
    async fn run_collector_passes_explicit_env_and_handles_timeout_and_failure() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("repos");
        std::fs::create_dir_all(&base).expect("create base");
        let out = tmp.path().join("out/repo_activity.json");

        // 1. Erfolgreicher Stub prüft REPOSTATS_BASE und REPOSTATS_OUT
        let ok_bin = tmp.path().join("ok.sh");
        std::fs::write(
            &ok_bin,
            "#!/bin/sh\nmkdir -p \"$(dirname \"$REPOSTATS_OUT\")\"\nprintf '{\"base\":\"%s\"}' \"$REPOSTATS_BASE\" > \"$REPOSTATS_OUT\"\n",
        )
        .expect("write ok stub");
        std::fs::set_permissions(&ok_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ok stub");
        run_collector(ok_bin, base.clone(), out.clone(), Duration::from_secs(5))
            .await
            .expect("ok stub should succeed");
        let written = std::fs::read_to_string(&out).expect("read artifact");
        assert!(written.contains(base.to_str().expect("utf8 base")));

        // 2. Fehlgeschlagener Stub liefert stderr-Detail zurück
        let fail_bin = tmp.path().join("fail.sh");
        std::fs::write(&fail_bin, "#!/bin/sh\necho 'kaputtes repo' >&2\nexit 1\n")
            .expect("write fail stub");
        std::fs::set_permissions(&fail_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fail stub");
        let err = run_collector(fail_bin, base.clone(), out.clone(), Duration::from_secs(5))
            .await
            .expect_err("fail stub should fail");
        assert!(err.contains("kaputtes repo"), "got: {err}");

        // 3. Timeout beendet den Stub und meldet Zeitüberschreitung
        let slow_bin = tmp.path().join("slow.sh");
        std::fs::write(&slow_bin, "#!/bin/sh\nsleep 10\n").expect("write slow stub");
        std::fs::set_permissions(&slow_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod slow stub");
        let err = run_collector(slow_bin, base, out, Duration::from_millis(150))
            .await
            .expect_err("slow stub should time out");
        assert!(err.contains("Zeitlimit"), "got: {err}");
    }
}
