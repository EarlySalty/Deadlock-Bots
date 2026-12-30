//! Admin-Editor mit dem vorhandenen Session-/CSRF-Gate.
use crate::web::{err_text, DashboardApp};
use axum::{
    body::Bytes,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use dl_core::{
    bot_config::BotConfigStore,
    operating_config::{EditError, OperatingOptions, SavedConfig},
};
use serde::Deserialize;
use serde_json::json;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

static FINGERPRINT_HTTP: OnceLock<reqwest::Client> = OnceLock::new();
static STEAM_CLIENT: Mutex<Option<CachedSteamClient>> = Mutex::new(None);

struct CachedSteamClient {
    base_url: String,
    token: Option<String>,
    client: Arc<dl_bridges::steam::SteamBotClient>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub revision: String,
    pub options: OperatingOptions,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ConfigWrite {
    Catalog(dl_core::settings_catalog::ChangeRequest),
    Legacy(SaveRequest),
}
impl ConfigWrite {
    fn revision(&self) -> &str {
        match self {
            Self::Catalog(value) => &value.revision,
            Self::Legacy(value) => &value.revision,
        }
    }
}

pub fn no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub async fn ui(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return no_store(response);
    }
    no_store(
        (
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            include_str!("../../../../service/static/operating-config.js"),
        )
            .into_response(),
    )
}

async fn active_bot_fingerprint() -> Option<(String, u64)> {
    let url = format!(
        "{}/internal/master/v1/health",
        dl_core::runtime_config::lookup("MASTER_BROKER_BASE_URL")?.trim_end_matches('/')
    );
    let token = [
        "MASTER_BROKER_TOKEN",
        "MAIN_BOT_INTERNAL_TOKEN",
        "TWITCH_INTERNAL_API_TOKEN",
    ]
    .into_iter()
    .find_map(dl_core::runtime_config::secret_value)?;
    fetch_bot_fingerprint(&url, &token).await
}

fn fingerprint_http() -> Option<&'static reqwest::Client> {
    if let Some(http) = FINGERPRINT_HTTP.get() {
        return Some(http);
    }
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(
            dl_core::runtime_config::HTTP_CONNECT_TIMEOUT_MS,
        ))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(3))
        .pool_max_idle_per_host(0)
        .build()
        .ok()?;
    Some(FINGERPRINT_HTTP.get_or_init(|| http))
}

async fn fetch_bot_fingerprint(url: &str, token: &str) -> Option<(String, u64)> {
    let mut response = fingerprint_http()?
        .get(url)
        .header("X-Internal-Token", token)
        .send()
        .await
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > 4096 {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if body.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        return None;
    }
    let process_id = body
        .get("result")?
        .get("process_id")?
        .as_u64()
        .filter(|pid| *pid > 0)?;
    body.get("result")?
        .get("config_fingerprint")?
        .as_str()
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .map(|fingerprint| (fingerprint.to_owned(), process_id))
}

async fn output(saved: SavedConfig, active: &str) -> Response {
    let bot = active_bot_fingerprint().await;
    let selection = match dl_ai::selected_flash_model() {
        Ok(model) => json!({"mode": "automatic", "provider": "fireworks", "model": model}),
        Err(error) => {
            json!({"mode": "automatic", "provider": "fireworks", "model": null, "error": error.to_string()})
        }
    };
    no_store(
        Json(json!({
            "revision": saved.revision,
            "saved_fingerprint": saved.fingerprint,
            "options": OperatingOptions::from(&saved.config),
            "catalog": dl_core::admin_settings::catalog(&saved.config),
            "llm_selection": selection,
            "services": [
                {"name": "Discord-Web", "restart_required": saved.fingerprint != active, "process_id": std::process::id(), "observed_at": crate::now_unix()},
                {"name": "Discord-Bot", "restart_required": bot.as_ref().map(|(fingerprint, _)| fingerprint != &saved.fingerprint), "process_id": bot.as_ref().map(|(_, pid)| pid), "observed_at": bot.as_ref().map(|_| crate::now_unix())}
            ]
        }))
        .into_response(),
    )
}

fn store() -> Result<(BotConfigStore, &'static str), Response> {
    let active = dl_core::config::process_bot_config()
        .map_err(|_| err_text(503, "Betriebseinstellungen sind nicht verfügbar."))?;
    let store = BotConfigStore::open(active.source()).map_err(|_| {
        err_text(
            503,
            "Die gespeicherten Einstellungen sind ungültig oder nicht lesbar.",
        )
    })?;
    Ok((store, active.fingerprint()))
}

pub async fn get(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return no_store(response);
    }
    let (store, active) = match store() {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    match store.read_versioned() {
        Ok(saved) => output(saved, active).await,
        Err(_) => no_store(err_text(
            503,
            "Die gespeicherten Einstellungen sind nicht lesbar.",
        )),
    }
}

pub async fn save(State(app): State<DashboardApp>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(response) = app.guard_mutate(&headers, true).await {
        return no_store(response);
    }
    if body.len() > 131072 {
        return no_store(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    let request: ConfigWrite = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return no_store(err_text(
                400,
                "Die Eingaben sind unvollständig oder ungültig.",
            ))
        }
    };
    if request.revision().len() != 64
        || !request
            .revision()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return no_store(err_text(
            400,
            "Der gespeicherte Stand fehlt. Bitte neu laden.",
        ));
    }
    let (store, active) = match store() {
        Ok(value) => value,
        Err(response) => return no_store(response),
    };
    let result = tokio::task::spawn_blocking(move || match request {
        ConfigWrite::Legacy(request) => store.save_if_revision(&request.revision, &request.options),
        ConfigWrite::Catalog(request) => {
            store.save_changes_if_revision(&request.revision, &request.changes)
        }
    })
    .await;
    match result {
        Ok(Ok(saved)) => output(saved, active).await,
        Ok(Err(error)) => {
            let status = match error {
                EditError::Conflict => 409,
                EditError::Invalid(_) | EditError::Catalog(_) => 422,
                EditError::Busy | EditError::UnsafeLocation => 503,
                EditError::Io | EditError::Durability => 500,
            };
            no_store(err_text(status, &error.to_string()))
        }
        Err(_) => no_store(err_text(
            500,
            "Speichern konnte nicht abgeschlossen werden. Bitte den Stand neu laden.",
        )),
    }
}

fn steam_client(base_url: &str, token: Option<String>) -> Arc<dl_bridges::steam::SteamBotClient> {
    let mut cached = STEAM_CLIENT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = cached
        .as_ref()
        .filter(|known| known.base_url == base_url && known.token == token)
    {
        return Arc::clone(&known.client);
    }
    let client = dl_bridges::steam::SteamBotClient::new(base_url, token.clone());
    *cached = Some(CachedSteamClient {
        base_url: base_url.to_owned(),
        token,
        client: Arc::clone(&client),
    });
    client
}

async fn steam_request(save: Option<dl_bridges::steam_operating::WriteRequest>) -> Response {
    let config = match dl_core::config::process_bot_config() {
        Ok(value) => value.snapshot(),
        Err(_) => {
            return no_store(err_text(
                503,
                "Die Steam-Verbindung ist nicht eingerichtet.",
            ))
        }
    };
    let token = [
        "TWITCH_INTERNAL_API_TOKEN",
        "STEAM_INTERNAL_API_TOKEN",
        "INTERNAL_API_TOKEN",
    ]
    .into_iter()
    .find_map(dl_core::runtime_config::secret_value);
    let client = steam_client(&config.services.steam_api_url, token);
    match client.operating_config_write(save.as_ref()).await {
        Ok(value) => no_store(Json(value).into_response()),
        Err(error) => {
            use dl_bridges::steam_operating::Error;
            let (status, message) = match error {
                Error::Unavailable => (503, "Steam ist momentan nicht erreichbar oder noch nicht eingerichtet."),
                Error::Conflict => (409, "Der gespeicherte Stand wurde inzwischen geändert. Dein Entwurf bleibt erhalten."),
                Error::Invalid => (422, "Die Steam-Einstellungen sind ungültig. Bitte die Grenzen und Konten prüfen."),
                Error::Upstream => (502, "Steam konnte die Anfrage nicht bestätigen. Bitte den Stand neu laden."),
            };
            no_store(err_text(status, message))
        }
    }
}

pub async fn steam_get(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return no_store(response);
    }
    steam_request(None).await
}

pub async fn steam_save(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(response) = app.guard_mutate(&headers, true).await {
        return no_store(response);
    }
    if body.len() > 131072 {
        return no_store(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    let request: dl_bridges::steam_operating::WriteRequest = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return no_store(err_text(
                400,
                "Die Steam-Eingaben sind unvollständig oder ungültig.",
            ))
        }
    };
    if request.revision().len() != 64
        || !request
            .revision()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return no_store(err_text(
            400,
            "Der gespeicherte Stand fehlt. Bitte neu laden.",
        ));
    }
    steam_request(Some(request)).await
}

#[cfg(test)]
mod active_tests {
    use super::{fetch_bot_fingerprint, ConfigWrite};
    use axum::{http::HeaderMap, routing::get, Json, Router};
    use serde_json::json;

    #[test]
    fn catalog_request_preserves_ids_and_rejects_mixed_envelopes() {
        let request = json!({
            "revision": "a".repeat(64),
            "changes": {"runtime.community.concierge_pate_channel_id": "1547199955133927465"}
        });
        let parsed: ConfigWrite = serde_json::from_value(request.clone()).expect("Katalogauftrag");
        let ConfigWrite::Catalog(parsed) = parsed else {
            panic!("Katalogauftrag muss als Katalog erkannt werden");
        };
        assert_eq!(
            parsed.changes["runtime.community.concierge_pate_channel_id"],
            "1547199955133927465"
        );
        for extra in ["options", "patch", "unknown"] {
            let mut invalid = request.clone();
            invalid[extra] = json!({});
            assert!(serde_json::from_value::<ConfigWrite>(invalid).is_err());
        }
    }

    #[tokio::test]
    async fn broker_evidence_requires_authenticated_fresh_envelope_and_pid() {
        for (body, expected) in [
            (
                json!({"ok":true,"result":{"config_fingerprint":"a".repeat(64),"process_id":1234}}),
                Some(("a".repeat(64), 1234)),
            ),
            (
                json!({"ok":true,"result":{"config_fingerprint":"a".repeat(64)}}),
                None,
            ),
            (
                json!({"ok":false,"result":{"config_fingerprint":"a".repeat(64),"process_id":1234}}),
                None,
            ),
            (
                json!({"ok":true,"result":{"config_fingerprint":"broken","process_id":1234}}),
                None,
            ),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("Testport");
            let address = listener.local_addr().expect("Testadresse");
            let app = Router::new().route(
                "/internal/master/v1/health",
                get(move |headers: HeaderMap| {
                    let body = body.clone();
                    async move {
                        assert_eq!(
                            headers.get("X-Internal-Token").expect("interner Token"),
                            "synthetic-token"
                        );
                        Json(body)
                    }
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.expect("Testserver");
            });
            let url = format!("http://{address}/internal/master/v1/health");
            assert_eq!(
                fetch_bot_fingerprint(&url, "synthetic-token").await,
                expected
            );
            server.abort();
            let _ = server.await;
            assert!(fetch_bot_fingerprint(&url, "synthetic-token")
                .await
                .is_none());
        }
    }
}

#[cfg(test)]
mod steam_token_tests {
    use super::steam_request;
    use axum::{http::HeaderMap, routing::get, Router};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    const CHILD_TEST: &str = "operating_config::steam_token_tests::child_steam_token_contract";

    #[test]
    fn steam_token_comes_from_the_snapshot_not_the_environment() {
        let directory = tempfile::tempdir().expect("fixture directory");
        std::fs::create_dir(directory.path().join("config")).expect("fixture directory");
        std::fs::write(
            directory.path().join("config/infisical.json"),
            br#"{"secret_values_fd":3,"project_id":"fixture","environment":"fixture","secret_path":"/","socket_path":"/nonexistent","database_secret":"DEADLOCK_CENTRAL_DSN"}"#,
        )
        .expect("fixture metadata");
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "exec 3<&0; exec \"$@\"", "private-fifo-test"])
            .arg(std::env::current_exe().expect("test binary"))
            .args(["--ignored", "--exact", CHILD_TEST])
            .env("DL_TEST_CHILD", CHILD_TEST)
            .current_dir(directory.path())
            .env("TWITCH_INTERNAL_API_TOKEN", "environment-token")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = command.spawn().expect("child process");
        child
            .stdin
            .take()
            .expect("child stdin")
            .write_all(br#"{"STEAM_INTERNAL_API_TOKEN":"snapshot-token"}"#)
            .expect("snapshot fixture");
        let output = child.wait_with_output().expect("child result");
        let report = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{report}");
        assert!(report.contains("1 passed"), "{report}");
    }

    #[tokio::test]
    #[ignore = "isolated child process with a private snapshot"]
    async fn child_steam_token_contract() {
        if std::env::var("DL_TEST_CHILD").as_deref() != Ok(CHILD_TEST) {
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "DELEGATED: child_steam_token_contract läuft als Kindprozess von steam_token_comes_from_the_snapshot_not_the_environment"
            );
            return;
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test port");
        let address = listener.local_addr().expect("test address");
        std::fs::write(
            "config/bot.toml",
            format!("schema_version = 1\n[services]\nsteam_api_url = \"http://{address}\"\n"),
        )
        .expect("fixture config");
        dl_core::token_snapshot::load(std::path::Path::new("config/bot.toml"))
            .expect("private snapshot");
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route(
            "/internal/config",
            get(move |headers: HeaderMap| {
                let sender = sender.clone();
                async move {
                    let token = headers
                        .get("x-internal-token")
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    sender.send(token).expect("test channel");
                    axum::http::StatusCode::UNAUTHORIZED
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("test server");
        });
        let response = steam_request(None).await;
        assert_eq!(response.status(), 503);
        assert_eq!(
            receiver.try_recv().expect("request reached the service"),
            Some("snapshot-token".to_owned())
        );
        server.abort();
    }
}
