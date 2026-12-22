use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;

use super::store::{self, IssueError, NewSession, Session};
use super::{Settings, LOGIN_ORIGIN, SECRET_BYTES};
use crate::{token, DashboardApp};

const MAX_CONNECTIONS: usize = 8;
const MAX_REQUEST_BYTES: u64 = 4096;
const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
const MAX_LABEL_CHARS: usize = 80;
const KILL_ACTOR: &str = "agent-dash";

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Request {
    Issue { label: String, target: String },
    Finish { session_id: String },
    Status { session_id: String },
    Kill,
}

#[derive(Debug, Clone, Copy)]
enum Failure {
    InvalidRequest,
    InvalidLabel,
    InvalidTarget,
    ServiceNotEnabled,
    UnknownSession,
    SwitchedOff,
    TooMany,
    Unavailable,
}

impl Failure {
    fn body(self) -> Value {
        let (error, message) = match self {
            Self::InvalidRequest => ("invalid_request", "Die Anfrage ist ungültig."),
            Self::InvalidLabel => (
                "invalid_label",
                "Die Bezeichnung muss 1 bis 80 Zeichen ohne Steuerzeichen haben.",
            ),
            Self::InvalidTarget => ("invalid_target", "Dieses Ziel ist unbekannt."),
            Self::ServiceNotEnabled => (
                "service_not_enabled",
                "Der Dienst für dieses Ziel ist für den Agentenzugang nicht freigeschaltet.",
            ),
            Self::UnknownSession => ("unknown_session", "Diese Sitzung ist unbekannt."),
            Self::SwitchedOff => ("switched_off", "Der Agentenzugang ist abgeschaltet."),
            Self::TooMany => (
                "too_many_sessions",
                "Es laufen bereits zu viele Agenten-Sitzungen.",
            ),
            Self::Unavailable => (
                "unavailable",
                "Der Agentenzugang ist gerade nicht erreichbar.",
            ),
        };
        json!({ "ok": false, "error": error, "message": message })
    }
}

impl From<sqlx::Error> for Failure {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(%error, "agent access store failed");
        Self::Unavailable
    }
}

impl From<IssueError> for Failure {
    fn from(error: IssueError) -> Self {
        match error {
            IssueError::SwitchedOff => Self::SwitchedOff,
            IssueError::TooMany => Self::TooMany,
            IssueError::Database(error) => error.into(),
        }
    }
}

pub fn spawn(app: DashboardApp) {
    let Some(settings) = app.cfg().agent_access.clone() else {
        if app.cfg().agent_access_config_error.is_none() {
            tracing::info!("agent access is not configured");
        }
        return;
    };
    tokio::spawn(sweep(app.clone(), settings.rejection_retention_days));
    spawn_socket(app, settings);
}

pub(super) fn spawn_socket(app: DashboardApp, settings: Settings) {
    tokio::spawn(async move {
        if let Err(error) = serve(app, &settings).await {
            tracing::error!(%error, "agent access socket unavailable, nobody can sign in");
        }
    });
}

async fn sweep(app: DashboardApp, retention_days: u32) {
    let mut interval = tokio::time::interval(SWEEP_INTERVAL);
    loop {
        interval.tick().await;
        let now = Utc::now();
        if let Err(error) = store::sweep_expired(app.pool(), now).await {
            tracing::warn!(%error, "agent session expiry not recorded");
        }
        if let Err(error) = app.agent_rejections().flush_due(app.pool(), now).await {
            tracing::warn!(%error, "agent access rejection summary not recorded");
        }
        if let Err(error) = store::purge_old_rejections(app.pool(), now, retention_days).await {
            tracing::warn!(%error, "expired agent access rejections not purged");
        }
    }
}

pub(super) fn bind(path: &Path) -> io::Result<UnixListener> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_socket() => std::fs::remove_file(path)?,
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

fn own_uid() -> io::Result<u32> {
    let (stream, _peer) = UnixStream::pair()?;
    Ok(stream.peer_cred()?.uid())
}

pub(super) fn peer_allowed(peer: Option<u32>, own: u32) -> bool {
    peer == Some(own)
}

async fn serve(app: DashboardApp, settings: &Settings) -> io::Result<()> {
    let listener = bind(&settings.socket_path)?;
    let request_timeout = settings.request_timeout;
    let own = own_uid()?;
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                tracing::warn!(%error, "agent access connection not accepted");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        let peer = stream.peer_cred().ok().map(|credentials| credentials.uid());
        if !peer_allowed(peer, own) {
            tracing::warn!("agent access connection of another user refused");
            continue;
        }
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            continue;
        };
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(error) = handle(&app, stream, request_timeout).await {
                tracing::debug!(%error, "agent access connection closed");
            }
        });
    }
}

async fn handle(
    app: &DashboardApp,
    stream: UnixStream,
    request_timeout: Duration,
) -> io::Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut line = String::new();
    let mut reader = BufReader::new(reader.take(MAX_REQUEST_BYTES));
    tokio::time::timeout(request_timeout, reader.read_line(&mut line)).await??;
    let mut reply = respond(app, &line)
        .await
        .unwrap_or_else(Failure::body)
        .to_string();
    reply.push('\n');
    writer.write_all(reply.as_bytes()).await?;
    writer.shutdown().await
}

async fn respond(app: &DashboardApp, line: &str) -> Result<Value, Failure> {
    let request: Request = serde_json::from_str(line).map_err(|_| Failure::InvalidRequest)?;
    let settings = app
        .cfg()
        .agent_access
        .as_ref()
        .ok_or(Failure::Unavailable)?;
    match request {
        Request::Issue { label, target } => issue(app, settings, &label, &target).await,
        Request::Finish { session_id } => {
            let session = store::finish(app.pool(), &session_id, Utc::now()).await?;
            describe(app, session).await
        }
        Request::Status { session_id } => {
            let session = store::find(app.pool(), &session_id).await?;
            describe(app, session).await
        }
        Request::Kill => {
            let state = store::set_switch(app.pool(), false, KILL_ACTOR, Utc::now()).await?;
            Ok(json!({ "ok": true, "enabled": state.enabled }))
        }
    }
}

async fn issue(
    app: &DashboardApp,
    settings: &Settings,
    label: &str,
    target: &str,
) -> Result<Value, Failure> {
    let label = label.trim();
    let length = label.chars().count();
    if length == 0 || length > MAX_LABEL_CHARS || label.chars().any(char::is_control) {
        return Err(Failure::InvalidLabel);
    }
    let target_spec = super::lookup_target(target).ok_or(Failure::InvalidTarget)?;
    if !settings.service_enabled(target_spec.service) {
        return Err(Failure::ServiceNotEnabled);
    }
    let session_id = uuid::Uuid::new_v4().to_string();
    let code = token::token_urlsafe(SECRET_BYTES);
    let now = Utc::now();
    let code_expires_at = now + chrono::Duration::seconds(i64::from(settings.code_ttl_seconds));
    let new = NewSession {
        session_id: &session_id,
        label,
        target,
        code_hash: &super::lookup_hash(&code),
        code_expires_at,
    };
    store::issue(app.pool(), new, now).await?;
    Ok(json!({
        "ok": true,
        "session_id": session_id,
        "url": format!("{LOGIN_ORIGIN}/agent-login#{code}"),
        "code_expires_at": code_expires_at,
    }))
}

async fn describe(app: &DashboardApp, session: Option<Session>) -> Result<Value, Failure> {
    let session = session.ok_or(Failure::UnknownSession)?;
    let resets = store::reset_summary(app.pool(), &session.session_id).await?;
    let end_reason = session.end_reason(Utc::now());
    let state = match (end_reason, session.redeemed_at) {
        (Some(_), _) => "ended",
        (None, Some(_)) => "active",
        (None, None) => "pending",
    };
    let open: i64 = resets.values().map(|counts| counts.open).sum();
    Ok(json!({
        "ok": true,
        "session_id": session.session_id,
        "label": session.label,
        "state": state,
        "end_reason": end_reason.map(store::EndReason::as_str),
        "expires_at": session.expires_at,
        "resets": resets,
        "open": open,
    }))
}
