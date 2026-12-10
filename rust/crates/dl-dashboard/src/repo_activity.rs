//! `/api/repo-activity` — liefert das vom Rust-Collector `dl-repostats`
//! erzeugte Artefakt `repo_activity.json` inklusive aktuellem Refresh-Status
//! (Session-Auth), plus `POST /api/repo-activity/refresh`, der den Collector
//! asynchron im Hintergrund startet und sofort `202 Accepted` zurückgibt.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Value};

use crate::config::DashboardConfig;
use crate::web::{err_text, ok_json, DashboardApp};

const DEFAULT_CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Laufstatus des asynchronen `dl-repostats`-Collectors.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct RepoRefreshState {
    pub running: bool,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub last_error: Option<String>,
}

/// Antwort, wenn der Collector noch nie lief (Datei fehlt).
fn unavailable() -> Value {
    json!({
        "available": false,
        "repos": [],
        "excludes": [],
        "error": "Noch keine Daten vorhanden. Starte eine neue Sammlung oder prüfe die Server-Logs.",
    })
}

fn home_from_passwd(passwd: &str, uid: u32) -> Option<String> {
    let uid_str = uid.to_string();
    for line in passwd.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut fields = trimmed.split(':');
        let (Some(_), Some(_), Some(field_uid), Some(_), Some(_), Some(home)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let home = home.trim();
        if field_uid == uid_str && !home.is_empty() {
            return Some(home.to_string());
        }
    }
    None
}

#[cfg(unix)]
fn current_euid() -> Option<u32> {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                if let Some(euid) = rest.split_whitespace().nth(1).and_then(|v| v.parse().ok()) {
                    return Some(euid);
                }
            }
        }
    }
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").ok().map(|m| m.uid())
}

/// Ermittelt das Home-Verzeichnis auch dann, wenn der Produktions-Launcher
/// (`dl-infisical-env`) die Umgebung inklusive `HOME` geleert hat.
fn current_home() -> Option<String> {
    if let Some(home) = std::env::var("HOME")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        return Some(home);
    }
    #[cfg(unix)]
    if let Some(uid) = current_euid() {
        if let Ok(passwd) = std::fs::read_to_string("/etc/passwd") {
            return home_from_passwd(&passwd, uid);
        }
    }
    None
}

/// Gemeinsamer Standardpfad mit `dl-repostats` und `service/systemd/dl-repostats.service`:
/// explizites `REPOSTATS_BASE`, sonst `<home>/repos`. Nie relativ zum Release-Verzeichnis.
fn resolve_repostats_base_with_home(cfg: &DashboardConfig, home: Option<&str>) -> Option<PathBuf> {
    cfg.repostats_base.clone().or_else(|| {
        home.map(str::trim)
            .filter(|h| !h.is_empty())
            .map(|h| PathBuf::from(h).join("repos"))
    })
}

/// Gemeinsamer Ausgabepfad mit `dl-repostats` und `service/systemd/dl-repostats.service`:
/// explizites `REPOSTATS_OUT`, sonst `<REPOSTATS_BASE>/Deadlock-Bots/data/repo_activity.json`.
fn resolve_artifact_path_with_home(cfg: &DashboardConfig, home: Option<&str>) -> Option<PathBuf> {
    cfg.repostats_out.clone().or_else(|| {
        resolve_repostats_base_with_home(cfg, home)
            .map(|base| base.join("Deadlock-Bots/data/repo_activity.json"))
    })
}

fn resolve_repostats_bin_with_home(cfg: &DashboardConfig, home: Option<&str>) -> Option<PathBuf> {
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
    resolve_repostats_base_with_home(cfg, home)
        .map(|base| base.join("Deadlock-Bots/rust/target/release/dl-repostats"))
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
    home: Option<String>,
    timeout: Duration,
) -> Result<(), String> {
    let child_path = std::env::var("PATH")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_CHILD_PATH.to_string());
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.env("PATH", child_path)
        .env("REPOSTATS_BASE", &base)
        .env("REPOSTATS_OUT", &out_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(home_dir) = home.as_deref() {
        cmd.env("HOME", home_dir);
    }
    let child = cmd.spawn().map_err(|err| {
        tracing::error!(%err, bin = %bin.display(), "dl-repostats Start fehlgeschlagen");
        "Die Datensammlung konnte nicht gestartet werden. Details stehen im Server-Log.".to_string()
    })?;
    let run = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(err)) => {
            tracing::error!(%err, "dl-repostats Lauf fehlgeschlagen");
            return Err(
                "Die Datensammlung wurde unerwartet unterbrochen. Details stehen im Server-Log."
                    .to_string(),
            );
        }
        Err(_) => {
            tracing::error!(
                timeout_secs = timeout.as_secs(),
                "dl-repostats Zeitlimit überschritten"
            );
            return Err(
                "Die Datensammlung hat das Zeitlimit überschritten. Bitte später erneut versuchen."
                    .to_string(),
            );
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
        return Err(
            "Die Datensammlung ist fehlgeschlagen. Details stehen im Server-Log.".to_string(),
        );
    }
    tracing::info!(out = %out_path.display(), "dl-repostats erfolgreich abgeschlossen");
    Ok(())
}

pub async fn repo_activity(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let home = current_home();
    let refresh = app.repo_refresh().lock().await.clone();
    let Some(path) = resolve_artifact_path_with_home(app.cfg(), home.as_deref()) else {
        tracing::error!(
            "repo_activity: weder REPOSTATS_OUT/REPOSTATS_BASE noch Benutzer-Home ermittelbar"
        );
        return ok_json(attach_refresh_state(unavailable(), &refresh));
    };
    let payload = match tokio::fs::read_to_string(&path).await {
        Ok(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(parsed) => parsed,
            Err(err) => {
                tracing::error!(%err, path = %path.display(), "repo_activity.json ungültiges JSON");
                return err_text(
                    500,
                    "Die Aktivitätsdaten konnten nicht gelesen werden. Details stehen im Server-Log.",
                );
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => unavailable(),
        Err(err) => {
            tracing::error!(%err, path = %path.display(), "repo_activity.json unlesbar");
            return err_text(
                500,
                "Die Aktivitätsdaten konnten nicht gelesen werden. Details stehen im Server-Log.",
            );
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
    let home = current_home();
    let Some(bin) = resolve_repostats_bin_with_home(app.cfg(), home.as_deref()) else {
        tracing::error!("repo_activity: dl-repostats-Pfad nicht auflösbar");
        return err_text(
            503,
            "Die Datensammlung ist auf diesem Server derzeit nicht verfügbar. Bitte die Installation prüfen.",
        );
    };
    if !bin.is_file() {
        tracing::error!(bin = %bin.display(), "repo_activity: dl-repostats fehlt");
        return err_text(
            503,
            "Die Datensammlung ist auf diesem Server derzeit nicht verfügbar. Bitte die Installation prüfen.",
        );
    }
    let Some(base) = resolve_repostats_base_with_home(app.cfg(), home.as_deref()) else {
        tracing::error!("repo_activity: REPOSTATS_BASE und Benutzer-Home fehlen");
        return err_text(
            503,
            "Das Repository-Verzeichnis ist auf diesem Server nicht erreichbar. Bitte die Server-Konfiguration prüfen.",
        );
    };
    if !base.is_dir() {
        tracing::error!(base = %base.display(), "repo_activity: REPOSTATS_BASE Verzeichnis fehlt");
        return err_text(
            503,
            "Das Repository-Verzeichnis ist auf diesem Server nicht erreichbar. Bitte die Server-Konfiguration prüfen.",
        );
    }
    let Some(out_path) = resolve_artifact_path_with_home(app.cfg(), home.as_deref()) else {
        tracing::error!("repo_activity: REPOSTATS_OUT nicht auflösbar");
        return err_text(
            503,
            "Der Zielpfad für die Aktivitätsdaten ist nicht konfiguriert. Bitte die Server-Konfiguration prüfen.",
        );
    };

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
        let result = run_collector(bin, base, out_path, home, timeout).await;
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
    fn explicit_repostats_paths_override_home_defaults() {
        let cfg = cfg_with(&[
            ("REPOSTATS_BASE", "/srv/repos"),
            ("REPOSTATS_OUT", "/var/lib/repostats/out.json"),
            ("REPOSTATS_BIN", "/opt/bots/dl-repostats"),
        ]);
        assert_eq!(
            resolve_artifact_path_with_home(&cfg, Some("/home/ignored")),
            Some(PathBuf::from("/var/lib/repostats/out.json"))
        );
        assert_eq!(
            resolve_repostats_base_with_home(&cfg, Some("/home/ignored")),
            Some(PathBuf::from("/srv/repos"))
        );
        assert_eq!(
            resolve_repostats_bin_with_home(&cfg, Some("/home/ignored")),
            Some(PathBuf::from("/opt/bots/dl-repostats"))
        );
    }

    #[test]
    fn unset_keys_match_timer_and_collector_home_defaults_and_fail_closed_without_home() {
        let cfg = cfg_with(&[("DEADLOCK_DB_DIR", "/opt/deadlock/bots/current/data")]);
        assert_eq!(
            resolve_repostats_base_with_home(&cfg, Some("/home/tester")),
            Some(PathBuf::from("/home/tester/repos"))
        );
        assert_eq!(
            resolve_artifact_path_with_home(&cfg, Some("/home/tester")),
            Some(PathBuf::from(
                "/home/tester/repos/Deadlock-Bots/data/repo_activity.json"
            ))
        );
        assert_eq!(resolve_repostats_base_with_home(&cfg, None), None);
        assert_eq!(resolve_artifact_path_with_home(&cfg, Some("   ")), None);

        let out_only = cfg_with(&[("REPOSTATS_OUT", "/var/lib/repostats/out.json")]);
        assert_eq!(
            resolve_artifact_path_with_home(&out_only, None),
            Some(PathBuf::from("/var/lib/repostats/out.json"))
        );
    }

    #[test]
    fn home_from_passwd_resolves_uid_when_launcher_strips_env() {
        let passwd = "# header\nroot:x:0:0:root:/root:/bin/bash\nmalformed\nnathanael:x:1000:1000:nathanael:/home/nathanael:/bin/bash\nempty:x:1001:1001:::/bin/false\n";
        assert_eq!(
            home_from_passwd(passwd, 1000).as_deref(),
            Some("/home/nathanael")
        );
        assert_eq!(home_from_passwd(passwd, 1001), None);
        assert_eq!(home_from_passwd(passwd, 4242), None);
        assert!(current_home().is_some());
    }

    #[tokio::test]
    async fn run_collector_passes_explicit_env_and_sanitizes_user_errors() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path().join("repos");
        std::fs::create_dir_all(&base).expect("create base");
        let out = tmp.path().join("out/repo_activity.json");

        let ok_bin = tmp.path().join("ok.sh");
        std::fs::write(
            &ok_bin,
            "#!/bin/sh\nmkdir -p \"$(dirname \"$REPOSTATS_OUT\")\"\nprintf '{\"base\":\"%s\",\"path\":\"%s\"}' \"$REPOSTATS_BASE\" \"$PATH\" > \"$REPOSTATS_OUT\"\n",
        )
        .expect("write ok stub");
        std::fs::set_permissions(&ok_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod ok stub");
        run_collector(
            ok_bin,
            base.clone(),
            out.clone(),
            Some("/home/tester".to_string()),
            Duration::from_secs(5),
        )
        .await
        .expect("ok stub should succeed");
        let written = std::fs::read_to_string(&out).expect("read artifact");
        assert!(written.contains(base.to_str().expect("utf8 base")));

        let fail_bin = tmp.path().join("fail.sh");
        std::fs::write(
            &fail_bin,
            "#!/bin/sh\necho '/secret/internal/path kaputt' >&2\nexit 1\n",
        )
        .expect("write fail stub");
        std::fs::set_permissions(&fail_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fail stub");
        let err = run_collector(
            fail_bin,
            base.clone(),
            out.clone(),
            None,
            Duration::from_secs(5),
        )
        .await
        .expect_err("fail stub should fail");
        assert!(err.contains("Server-Log"), "got: {err}");
        assert!(
            !err.contains("/secret/internal/path"),
            "stderr leaked: {err}"
        );

        let slow_bin = tmp.path().join("slow.sh");
        std::fs::write(&slow_bin, "#!/bin/sh\nsleep 10\n").expect("write slow stub");
        std::fs::set_permissions(&slow_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod slow stub");
        let err = run_collector(slow_bin, base, out, None, Duration::from_millis(150))
            .await
            .expect_err("slow stub should time out");
        assert!(err.contains("Zeitlimit"), "got: {err}");
    }
}
