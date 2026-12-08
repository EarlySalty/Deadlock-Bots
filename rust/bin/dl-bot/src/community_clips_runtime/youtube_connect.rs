use super::{a, e, Runtime};
use a::dashboard::VerifiedSession;
use a::store::delta_web_permissions::{check_actor, Action};
use axum::{
    extract::{rejection::QueryRejection, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::sync::OnceLock;
use uuid::Uuid;

pub const REDIRECT_URI: &str =
    "https://deutsche-deadlock-community.de/community-clips/owner/youtube/callback";
pub const BROKER_PATH: &str = "/internal/master/v1/community-clips/publish-credential/youtube";
const AUTHORIZE_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const LOGIN_REDIRECT: &str = "/community-clips/login?next=ops";
const CALLBACK_PATH: &str = "/community-clips/owner/youtube/callback";
const CALLBACK_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; media-src 'self'; img-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
const CHANNELS_URL: &str = "https://www.googleapis.com/youtube/v3/channels?part=snippet&mine=true";
const UPLOAD_SCOPE: &str = "https://www.googleapis.com/auth/youtube.upload";
const READ_SCOPE: &str = "https://www.googleapis.com/auth/youtube.readonly";
const TARGET_PREFIX: &str = "youtube:";
const MAX_TOKEN_LEN: usize = 4096;
const SCRIPT: &str =
    include_str!("../../../../../service/static/community-clips/youtube_connect.mjs");

struct KeyRing {
    keys: Vec<(i32, LessSafeKey)>,
}
impl KeyRing {
    fn load() -> Option<Self> {
        Self::parse(&super::super::operating_value("CCS_YOUTUBE_TOKEN_KEYS")?)
    }
    fn parse(raw: &str) -> Option<Self> {
        let mut keys: Vec<(i32, LessSafeKey)> = Vec::new();
        for entry in raw.split(';').map(str::trim).filter(|v| !v.is_empty()) {
            let (version, encoded) = entry.split_once(':')?;
            let version = version.trim().parse::<i32>().ok().filter(|v| *v > 0)?;
            let bytes = STANDARD.decode(encoded.trim()).ok()?;
            if bytes.len() != 32
                || bytes.iter().all(|b| *b == 0)
                || keys.iter().any(|(v, _)| *v == version)
            {
                return None;
            }
            let key = UnboundKey::new(&AES_256_GCM, &bytes).ok()?;
            keys.push((version, LessSafeKey::new(key)));
        }
        (!keys.is_empty()).then_some(Self { keys })
    }
    fn active(&self) -> Option<(i32, &LessSafeKey)> {
        self.keys
            .iter()
            .max_by_key(|(v, _)| *v)
            .map(|(v, k)| (*v, k))
    }
    fn get(&self, version: i32) -> Option<&LessSafeKey> {
        self.keys
            .iter()
            .find(|(v, _)| *v == version)
            .map(|(_, k)| k)
    }
}
struct Slot<'a> {
    column: &'a str,
    guild: &'a str,
    row: &'a str,
    version: i32,
}
impl Slot<'_> {
    fn aad(&self) -> Vec<u8> {
        format!(
            "ccs-youtube-token-v1\0{}\0{}\0{}\0{}",
            self.column, self.guild, self.row, self.version
        )
        .into_bytes()
    }
    fn seal(&self, key: &LessSafeKey, plain: &str) -> Option<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let mut buf = plain.as_bytes().to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(self.aad()),
            &mut buf,
        )
        .ok()?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&buf);
        Some(out)
    }
    fn open(&self, ring: &KeyRing, blob: &[u8]) -> Option<String> {
        let key = ring.get(self.version)?;
        if blob.len() < NONCE_LEN + AES_256_GCM.tag_len() {
            return None;
        }
        let (nonce, sealed) = blob.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
        let mut buf = sealed.to_vec();
        let plain = key
            .open_in_place(nonce, Aad::from(self.aad()), &mut buf)
            .ok()?;
        String::from_utf8(plain.to_vec()).ok()
    }
}
struct GoogleClient {
    id: String,
    secret: String,
}
fn google_client() -> Option<GoogleClient> {
    Some(GoogleClient {
        id: super::super::operating_value("GOOGLE_OAUTH_ID")?,
        secret: super::super::operating_value("GOOGLE_CLIENT_SECRET")?,
    })
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClientHealth {
    Live,
    Rejected,
}
static CLIENT_HEALTH: OnceLock<ClientHealth> = OnceLock::new();
fn client_rejected() -> bool {
    CLIENT_HEALTH.get() == Some(&ClientHealth::Rejected)
}
fn rejected_client_error(error: Option<&str>) -> bool {
    matches!(
        error,
        Some("invalid_client" | "deleted_client" | "unauthorized_client")
    )
}
fn classify_probe(status: StatusCode, error: Option<&str>) -> Option<ClientHealth> {
    if status == StatusCode::BAD_REQUEST && error == Some("invalid_grant") {
        Some(ClientHealth::Live)
    } else if rejected_client_error(error) {
        Some(ClientHealth::Rejected)
    } else {
        None
    }
}
pub(super) async fn probe_client() {
    let Some(client) = google_client() else {
        tracing::error!("CCS YouTube OAuth client missing: GOOGLE_OAUTH_ID and GOOGLE_CLIENT_SECRET are required; owner connect unavailable");
        return;
    };
    let Some(http) = http() else {
        tracing::warn!("CCS YouTube OAuth client check skipped: HTTP client unavailable");
        return;
    };
    let reply = http
        .post(TOKEN_URL)
        .form(&[
            ("client_id", client.id.as_str()),
            ("client_secret", client.secret.as_str()),
            ("code", "ccs-client-probe"),
            ("grant_type", "authorization_code"),
            ("redirect_uri", REDIRECT_URI),
        ])
        .send()
        .await;
    let Ok(reply) = reply else {
        tracing::warn!("CCS YouTube OAuth client check inconclusive: Google unreachable");
        return;
    };
    let status = reply.status();
    let body: Value = reply.json().await.unwrap_or(Value::Null);
    let error = body.get("error").and_then(Value::as_str);
    match classify_probe(status, error) {
        Some(health) => {
            let _ = CLIENT_HEALTH.set(health);
            if health == ClientHealth::Live {
                tracing::info!("CCS YouTube OAuth client accepted by Google");
            } else {
                tracing::error!(
                    status = status.as_u16(),
                    error = error.unwrap_or_default(),
                    "CCS YouTube OAuth client rejected by Google; owner connect disabled"
                );
            }
        }
        None => tracing::warn!(
            status = status.as_u16(),
            error = error.unwrap_or_default(),
            "CCS YouTube OAuth client check inconclusive"
        ),
    }
}
fn http() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let limits = e::limits::current();
            reqwest::Client::builder()
                .connect_timeout(e::limits::ms(limits.provider_connect_ms))
                .timeout(e::limits::ms(limits.provider_request_ms))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        })
        .as_ref()
}
fn random_token() -> Option<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(URL_SAFE_NO_PAD.encode(bytes))
}
fn digest(domain: &str, value: &str) -> Vec<u8> {
    Sha256::digest(format!("{domain}\0{value}").as_bytes()).to_vec()
}
fn session_binding(s: &VerifiedSession) -> Vec<u8> {
    digest("ccs-youtube-session", &s.csrf_token)
}
fn actor_id(s: &VerifiedSession) -> Option<String> {
    s.actor
        .discord_user_id
        .as_ref()
        .map(|v| v.as_str().to_owned())
}
fn usable_token(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= MAX_TOKEN_LEN
}
fn channel_id_valid(id: &str) -> bool {
    id.len() == 24
        && id.starts_with("UC")
        && id[2..]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Verbunden,
    Abgebrochen,
    Abgelaufen,
    KanalFehlt,
    ScopeFehlt,
    KeinRefresh,
    SchluesselFehlt,
    Berechtigung,
    Fehler,
}
impl Outcome {
    fn code(self) -> &'static str {
        match self {
            Self::Verbunden => "verbunden",
            Self::Abgebrochen => "abgebrochen",
            Self::Abgelaufen => "abgelaufen",
            Self::KanalFehlt => "kanal_fehlt",
            Self::ScopeFehlt => "scope_fehlt",
            Self::KeinRefresh => "kein_refresh",
            Self::SchluesselFehlt => "schluessel_fehlt",
            Self::Berechtigung => "berechtigung",
            Self::Fehler => "fehler",
        }
    }
}

async fn begin(
    r: &Runtime,
    s: &VerifiedSession,
    write: bool,
) -> Result<Transaction<'static, Postgres>, StatusCode> {
    if !r.active() || s.actor.guild_id.as_str() != r.guild {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut tx = r
        .pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let lock = if write {
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
    } else {
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE"
    };
    sqlx::query_scalar::<_, String>(lock)
        .bind(&r.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::FORBIDDEN)?;
    check_actor(&mut tx, &r.guild, &s.actor, Action::Publish)
        .await
        .map_err(|e| match e {
            a::contract::Error::Storage => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::FORBIDDEN,
        })?;
    Ok(tx)
}
async fn set_target(
    tx: &mut Transaction<'static, Postgres>,
    guild: &str,
    channel_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    let add: Vec<String> = channel_id
        .map(|id| format!("{TARGET_PREFIX}{id}"))
        .into_iter()
        .collect();
    sqlx::query("UPDATE community_clips.guild_settings SET target_channels=ARRAY(SELECT t FROM unnest(target_channels) t WHERE t NOT LIKE 'youtube:%')||$2::text[] WHERE guild_id=$1")
        .bind(guild)
        .bind(add)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}
async fn may_change(
    tx: &mut Transaction<'static, Postgres>,
    r: &Runtime,
    s: &VerifiedSession,
) -> Result<bool, StatusCode> {
    let connected_by = sqlx::query_scalar::<_, Option<String>>("SELECT connected_by FROM community_clips.youtube_connections WHERE guild_id=$1 AND disconnected_at IS NULL")
        .bind(&r.guild)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let Some(connected_by) = connected_by else {
        return Ok(true);
    };
    if connected_by.is_some() && actor_id(s) == connected_by {
        return Ok(true);
    }
    match check_actor(tx, &r.guild, &s.actor, Action::TargetsManage).await {
        Ok(_) => Ok(true),
        Err(a::contract::Error::Storage) => Err(StatusCode::SERVICE_UNAVAILABLE),
        Err(_) => Ok(false),
    }
}
async fn begin_change(
    r: &Runtime,
    s: &VerifiedSession,
) -> Result<Transaction<'static, Postgres>, StatusCode> {
    let mut tx = begin(r, s, true).await?;
    if may_change(&mut tx, r, s).await? {
        Ok(tx)
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}
fn refuse(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}
fn refuse_status(status: StatusCode) -> Response {
    let code = if status == StatusCode::FORBIDDEN {
        "berechtigung"
    } else {
        "fehler"
    };
    refuse(status, code)
}

async fn status(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    let mut tx = match begin(&r, &s, false).await {
        Ok(tx) => tx,
        Err(status) => return refuse_status(status),
    };
    let latest = sqlx::query_as::<_, (String, String, String, Option<String>)>("SELECT channel_id,channel_title,to_char(connected_at AT TIME ZONE 'Europe/Berlin','DD.MM.YYYY HH24:MI'),disconnect_reason FROM community_clips.youtube_connections WHERE guild_id=$1 ORDER BY connected_at DESC,connection_id LIMIT 1")
        .bind(&r.guild)
        .fetch_optional(&mut *tx)
        .await;
    let Ok(latest) = latest else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    };
    let may_change = match may_change(&mut tx, &r, &s).await {
        Ok(v) => v,
        Err(status) => return refuse_status(status),
    };
    if tx.commit().await.is_err() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    }
    let ready = KeyRing::load().is_some() && google_client().is_some() && !client_rejected();
    let data = match latest {
        Some((channel_id, channel_title, connected_at, None)) => json!({
            "ready": ready,
            "connected": true,
            "channel_id": channel_id,
            "channel_title": channel_title,
            "connected_at": connected_at,
            "notice": Value::Null,
        }),
        Some((_, _, _, Some(reason))) => json!({
            "ready": ready,
            "connected": false,
            "notice": if reason == "revoked" { json!("revoked") } else { Value::Null },
        }),
        None => json!({ "ready": ready, "connected": false, "notice": Value::Null }),
    };
    let mut data = data;
    data["csrf_token"] = json!(s.csrf_token);
    data["may_change"] = json!(may_change);
    Json(json!({ "data": data })).into_response()
}

async fn start(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    let (Some(ring), Some(client), false) = (KeyRing::load(), google_client(), client_rejected())
    else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "schluessel_fehlt");
    };
    let Some((version, key)) = ring.active() else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "schluessel_fehlt");
    };
    let (Some(state), Some(verifier), Some(discord_id)) =
        (random_token(), random_token(), actor_id(&s))
    else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    };
    let state_hash = digest("ccs-youtube-state", &state);
    let row = hex::encode(&state_hash);
    let slot = Slot {
        column: "verifier_enc",
        guild: &r.guild,
        row: &row,
        version,
    };
    let Some(verifier_enc) = slot.seal(key, &verifier) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    };
    let mut tx = match begin_change(&r, &s).await {
        Ok(tx) => tx,
        Err(status) => return refuse_status(status),
    };
    let binding = session_binding(&s);
    let pruned = sqlx::query("DELETE FROM community_clips.youtube_oauth_states WHERE expires_at<=clock_timestamp() OR (guild_id=$1 AND session_binding=$2)")
        .bind(&r.guild)
        .bind(&binding)
        .execute(&mut *tx)
        .await;
    let inserted = sqlx::query("INSERT INTO community_clips.youtube_oauth_states(state_hash,guild_id,session_binding,discord_id,key_version,verifier_enc,expires_at) VALUES($1,$2,$3,$4,$5,$6,clock_timestamp()+interval '10 minutes')")
        .bind(&state_hash)
        .bind(&r.guild)
        .bind(&binding)
        .bind(&discord_id)
        .bind(version)
        .bind(&verifier_enc)
        .execute(&mut *tx)
        .await;
    if pruned.is_err() || inserted.is_err() || tx.commit().await.is_err() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    }
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let scope = format!("{UPLOAD_SCOPE} {READ_SCOPE}");
    let Ok(url) = reqwest::Url::parse_with_params(
        AUTHORIZE_URL,
        &[
            ("client_id", client.id.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("response_type", "code"),
            ("scope", scope.as_str()),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("include_granted_scopes", "false"),
        ],
    ) else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    };
    Json(json!({ "data": { "authorize_url": url.as_str() } })).into_response()
}

#[derive(Deserialize)]
struct CallbackQuery {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}
struct Pending {
    state_hash: Vec<u8>,
    guild: String,
    binding: Vec<u8>,
    discord_id: String,
    key_version: i32,
    verifier_enc: Vec<u8>,
    live: bool,
}
async fn take_state(r: &Runtime, state: &str) -> Result<Option<Pending>, sqlx::Error> {
    let state_hash = digest("ccs-youtube-state", state);
    let row = sqlx::query_as::<_, (String, Vec<u8>, String, i32, Vec<u8>, bool)>("DELETE FROM community_clips.youtube_oauth_states WHERE state_hash=$1 RETURNING guild_id,session_binding,discord_id,key_version,verifier_enc,expires_at>clock_timestamp()")
        .bind(&state_hash)
        .fetch_optional(&r.pool)
        .await?;
    Ok(row.map(
        |(guild, binding, discord_id, key_version, verifier_enc, live)| Pending {
            state_hash,
            guild,
            binding,
            discord_id,
            key_version,
            verifier_enc,
            live,
        },
    ))
}
async fn callback(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    query: Result<Query<CallbackQuery>, QueryRejection>,
) -> Response {
    let outcome = match query {
        Ok(Query(q)) => connect(&r, &s, q).await,
        Err(_) => Outcome::Fehler,
    };
    see_other(&ops_location(&r.guild, outcome))
}
fn ops_location(guild: &str, outcome: Outcome) -> String {
    format!(
        "/community-clips/{guild}/ops.html?owner&youtube={}",
        outcome.code()
    )
}
async fn redirect_refusal(State(guild): State<String>, req: Request, next: Next) -> Response {
    let response = next.run(req).await;
    harden(match response.status() {
        StatusCode::UNAUTHORIZED => see_other(LOGIN_REDIRECT),
        StatusCode::FORBIDDEN => see_other(&ops_location(&guild, Outcome::Berechtigung)),
        _ => response,
    })
}
fn harden(mut r: Response) -> Response {
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CALLBACK_CSP),
    );
    r
}
fn see_other(location: &str) -> Response {
    match HeaderValue::from_str(location) {
        Ok(v) => (
            StatusCode::SEE_OTHER,
            [
                (header::LOCATION, v),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
                (
                    header::REFERRER_POLICY,
                    HeaderValue::from_static("no-referrer"),
                ),
            ],
        )
            .into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}
async fn connect(r: &Runtime, s: &VerifiedSession, q: CallbackQuery) -> Outcome {
    let Some(state) = q.state.filter(|v| !v.is_empty() && v.len() <= 128) else {
        return Outcome::Abgelaufen;
    };
    let pending = match take_state(r, &state).await {
        Ok(Some(p)) => p,
        Ok(None) => return Outcome::Abgelaufen,
        Err(_) => return Outcome::Fehler,
    };
    if pending.guild != r.guild
        || pending.binding != session_binding(s)
        || actor_id(s).as_deref() != Some(pending.discord_id.as_str())
    {
        return Outcome::Berechtigung;
    }
    if !pending.live {
        return Outcome::Abgelaufen;
    }
    if q.error.is_some() {
        return Outcome::Abgebrochen;
    }
    let Some(code) = q.code.filter(|v| usable_token(v)) else {
        return Outcome::Abgebrochen;
    };
    let (Some(ring), Some(client)) = (KeyRing::load(), google_client()) else {
        return Outcome::SchluesselFehlt;
    };
    let row = hex::encode(&pending.state_hash);
    let slot = Slot {
        column: "verifier_enc",
        guild: &r.guild,
        row: &row,
        version: pending.key_version,
    };
    let Some(verifier) = slot.open(&ring, &pending.verifier_enc) else {
        return Outcome::SchluesselFehlt;
    };
    match begin(r, s, false).await {
        Ok(tx) => {
            if tx.commit().await.is_err() {
                return Outcome::Fehler;
            }
        }
        Err(StatusCode::FORBIDDEN) => return Outcome::Berechtigung,
        Err(_) => return Outcome::Fehler,
    }
    let grant = match token_request(&[
        ("client_id", client.id.as_str()),
        ("client_secret", client.secret.as_str()),
        ("code", code.as_str()),
        ("code_verifier", verifier.as_str()),
        ("grant_type", "authorization_code"),
        ("redirect_uri", REDIRECT_URI),
    ])
    .await
    {
        Ok(grant) => grant,
        Err(_) => return Outcome::Fehler,
    };
    accept(r, s, &ring, &grant).await
}
async fn accept(r: &Runtime, s: &VerifiedSession, ring: &KeyRing, grant: &TokenReply) -> Outcome {
    if !scopes_complete(grant.scope.as_deref()) {
        return Outcome::ScopeFehlt;
    }
    let scopes = granted_scopes(grant.scope.as_deref());
    let Some(refresh) = grant.refresh_token.as_deref().filter(|v| usable_token(v)) else {
        return Outcome::KeinRefresh;
    };
    let channel = match lookup_channel(&grant.access_token).await {
        Ok(channel) => channel,
        Err(outcome) => return outcome,
    };
    let fresh = Fresh {
        channel_id: &channel.0,
        channel_title: &channel.1,
        access: &grant.access_token,
        refresh,
        expires_in: grant.expires_in,
        scopes: &scopes,
    };
    match store(r, s, ring, fresh).await {
        Ok(()) => Outcome::Verbunden,
        Err(outcome) => outcome,
    }
}
fn scopes_complete(scope: Option<&str>) -> bool {
    let scopes = granted_scopes(scope);
    scopes.iter().any(|v| v == UPLOAD_SCOPE) && scopes.iter().any(|v| v == READ_SCOPE)
}
fn granted_scopes(scope: Option<&str>) -> Vec<String> {
    let mut scopes: Vec<String> = scope
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    scopes.sort();
    scopes.dedup();
    scopes
}
async fn lookup_channel(access: &str) -> Result<(String, String), Outcome> {
    let http = http().ok_or(Outcome::Fehler)?;
    let reply = http
        .get(CHANNELS_URL)
        .bearer_auth(access)
        .send()
        .await
        .map_err(|_| Outcome::Fehler)?;
    if !reply.status().is_success() {
        return Err(Outcome::Fehler);
    }
    let body: Value = reply.json().await.map_err(|_| Outcome::Fehler)?;
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let [item] = items.as_slice() else {
        return Err(if items.is_empty() {
            Outcome::KanalFehlt
        } else {
            Outcome::Fehler
        });
    };
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|v| channel_id_valid(v))
        .ok_or(Outcome::Fehler)?;
    let title: String = item
        .pointer("/snippet/title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    let title = title.trim();
    if title.is_empty() {
        return Err(Outcome::Fehler);
    }
    Ok((id.to_owned(), title.to_owned()))
}
struct Fresh<'a> {
    channel_id: &'a str,
    channel_title: &'a str,
    access: &'a str,
    refresh: &'a str,
    expires_in: i64,
    scopes: &'a [String],
}
async fn store(
    r: &Runtime,
    s: &VerifiedSession,
    ring: &KeyRing,
    f: Fresh<'_>,
) -> Result<(), Outcome> {
    let (version, key) = ring.active().ok_or(Outcome::SchluesselFehlt)?;
    let actor = actor_id(s).ok_or(Outcome::Berechtigung)?;
    let id = Uuid::new_v4();
    let row = id.to_string();
    let slot = |column| Slot {
        column,
        guild: &r.guild,
        row: &row,
        version,
    };
    let access_enc = slot("access_token_enc")
        .seal(key, f.access)
        .ok_or(Outcome::Fehler)?;
    let refresh_enc = slot("refresh_token_enc")
        .seal(key, f.refresh)
        .ok_or(Outcome::Fehler)?;
    let mut tx = begin_change(r, s).await.map_err(|status| {
        if status == StatusCode::FORBIDDEN {
            Outcome::Berechtigung
        } else {
            Outcome::Fehler
        }
    })?;
    sqlx::query("UPDATE community_clips.youtube_connections SET access_token_enc=NULL,refresh_token_enc=NULL,expires_at=NULL,disconnected_at=clock_timestamp(),disconnected_by=$2,disconnect_reason='replaced' WHERE guild_id=$1 AND disconnected_at IS NULL")
        .bind(&r.guild)
        .bind(&actor)
        .execute(&mut *tx)
        .await
        .map_err(|_| Outcome::Fehler)?;
    sqlx::query("INSERT INTO community_clips.youtube_connections(connection_id,guild_id,channel_id,channel_title,key_version,access_token_enc,refresh_token_enc,expires_at,scopes,connected_by) VALUES($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+make_interval(secs=>$8),$9,$10)")
        .bind(id)
        .bind(&r.guild)
        .bind(f.channel_id)
        .bind(f.channel_title)
        .bind(version)
        .bind(&access_enc)
        .bind(&refresh_enc)
        .bind(f.expires_in as f64)
        .bind(f.scopes)
        .bind(&actor)
        .execute(&mut *tx)
        .await
        .map_err(|_| Outcome::Fehler)?;
    set_target(&mut tx, &r.guild, Some(f.channel_id))
        .await
        .map_err(|_| Outcome::Fehler)?;
    tx.commit().await.map_err(|_| Outcome::Fehler)
}

async fn disconnect(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    let Some(actor) = actor_id(&s) else {
        return refuse(StatusCode::FORBIDDEN, "berechtigung");
    };
    let mut tx = match begin_change(&r, &s).await {
        Ok(tx) => tx,
        Err(status) => return refuse_status(status),
    };
    let old = sqlx::query_scalar::<_, Uuid>("SELECT connection_id FROM community_clips.youtube_connections WHERE guild_id=$1 AND disconnected_at IS NULL FOR UPDATE")
        .bind(&r.guild)
        .fetch_optional(&mut *tx)
        .await;
    let Ok(old) = old else {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    };
    let Some(id) = old else {
        return Json(json!({ "data": { "connected": false } })).into_response();
    };
    let cleared = sqlx::query("UPDATE community_clips.youtube_connections SET access_token_enc=NULL,refresh_token_enc=NULL,expires_at=NULL,disconnected_at=clock_timestamp(),disconnected_by=$2,disconnect_reason='owner' WHERE connection_id=$1 AND disconnected_at IS NULL")
        .bind(id)
        .bind(&actor)
        .execute(&mut *tx)
        .await;
    if cleared.is_err() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    }
    if set_target(&mut tx, &r.guild, None).await.is_err() || tx.commit().await.is_err() {
        return refuse(StatusCode::SERVICE_UNAVAILABLE, "fehler");
    }
    Json(json!({ "data": { "connected": false } })).into_response()
}

async fn script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        SCRIPT,
    )
        .into_response()
}

pub fn router(r: Runtime) -> Router {
    Router::new()
        .route("/community-clips/owner/youtube/status", get(status))
        .route("/community-clips/owner/youtube/start", post(start))
        .route(
            "/community-clips/owner/youtube/disconnect",
            post(disconnect),
        )
        .route("/community-clips/owner/youtube/connect.mjs", get(script))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
pub fn callback_router(r: Runtime) -> Router {
    Router::new()
        .route(CALLBACK_PATH, get(callback))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
pub fn redirect_refusals(r: &Runtime, sessioned: Router) -> Router {
    sessioned.layer(axum::middleware::from_fn_with_state(
        r.guild.clone(),
        redirect_refusal,
    ))
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: String,
    expires_in: i64,
    refresh_token: Option<String>,
    scope: Option<String>,
}
enum TokenError {
    InvalidGrant,
    Unavailable,
}
async fn token_request(form: &[(&str, &str)]) -> Result<TokenReply, TokenError> {
    let http = http().ok_or(TokenError::Unavailable)?;
    let reply = http
        .post(TOKEN_URL)
        .form(form)
        .send()
        .await
        .map_err(|_| TokenError::Unavailable)?;
    let status = reply.status();
    if !status.is_success() {
        let body: Value = reply.json().await.unwrap_or(Value::Null);
        let error = body.get("error").and_then(Value::as_str);
        if rejected_client_error(error) {
            tracing::error!(
                status = status.as_u16(),
                error = error.unwrap_or_default(),
                "CCS YouTube OAuth client rejected by Google"
            );
        }
        let invalid_grant = error == Some("invalid_grant");
        return Err(if status == StatusCode::BAD_REQUEST && invalid_grant {
            TokenError::InvalidGrant
        } else {
            TokenError::Unavailable
        });
    }
    let grant: TokenReply = reply.json().await.map_err(|_| TokenError::Unavailable)?;
    if !usable_token(&grant.access_token) || !(1..=86_400).contains(&grant.expires_in) {
        return Err(TokenError::Unavailable);
    }
    Ok(grant)
}

enum Broker {
    Ready(Credential),
    NotConnected,
    KeyMissing,
    RefreshUnavailable,
    Storage,
}
struct Credential {
    channel_id: String,
    channel_title: String,
    access_token: String,
    expires_at_unix: i64,
}
struct Active {
    id: Uuid,
    channel_id: String,
    channel_title: String,
    key_version: i32,
    access_enc: Vec<u8>,
    refresh_enc: Vec<u8>,
    expires_at_unix: i64,
    due: bool,
}
async fn load_active(r: &Runtime) -> Result<Option<Active>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Uuid, String, String, i32, Vec<u8>, Vec<u8>, i64, bool)>("SELECT connection_id,channel_id,channel_title,key_version,access_token_enc,refresh_token_enc,extract(epoch FROM expires_at)::bigint,expires_at<clock_timestamp()+interval '300 seconds' FROM community_clips.youtube_connections WHERE guild_id=$1 AND disconnected_at IS NULL")
        .bind(&r.guild)
        .fetch_optional(&r.pool)
        .await?;
    Ok(row.map(
        |(
            id,
            channel_id,
            channel_title,
            key_version,
            access_enc,
            refresh_enc,
            expires_at_unix,
            due,
        )| {
            Active {
                id,
                channel_id,
                channel_title,
                key_version,
                access_enc,
                refresh_enc,
                expires_at_unix,
                due,
            }
        },
    ))
}
impl Active {
    fn slot<'a>(&self, column: &'a str, guild: &'a str, row: &'a str) -> Slot<'a> {
        Slot {
            column,
            guild,
            row,
            version: self.key_version,
        }
    }
    fn credential(self, access_token: String, expires_at_unix: i64) -> Credential {
        Credential {
            channel_id: self.channel_id,
            channel_title: self.channel_title,
            access_token,
            expires_at_unix,
        }
    }
}
async fn resolve(r: &Runtime) -> Broker {
    if !r.active() {
        return Broker::NotConnected;
    }
    let Some(ring) = KeyRing::load() else {
        return Broker::KeyMissing;
    };
    for attempt in 0..2 {
        let active = match load_active(r).await {
            Ok(Some(active)) => active,
            Ok(None) => return Broker::NotConnected,
            Err(_) => return Broker::Storage,
        };
        let row = active.id.to_string();
        let Some(access) = active
            .slot("access_token_enc", &r.guild, &row)
            .open(&ring, &active.access_enc)
        else {
            return Broker::KeyMissing;
        };
        if !active.due {
            let expires = active.expires_at_unix;
            return Broker::Ready(active.credential(access, expires));
        }
        if attempt > 0 {
            return Broker::RefreshUnavailable;
        }
        let Some(refresh) = active
            .slot("refresh_token_enc", &r.guild, &row)
            .open(&ring, &active.refresh_enc)
        else {
            return Broker::KeyMissing;
        };
        let Some(client) = google_client() else {
            return Broker::RefreshUnavailable;
        };
        let reply = token_request(&[
            ("client_id", client.id.as_str()),
            ("client_secret", client.secret.as_str()),
            ("refresh_token", refresh.as_str()),
            ("grant_type", "refresh_token"),
        ])
        .await;
        match reply {
            Ok(grant) => match swap_tokens(r, &ring, &active, &grant, &refresh).await {
                Ok(Some(expires)) => {
                    return Broker::Ready(active.credential(grant.access_token, expires))
                }
                Ok(None) => continue,
                Err(SwapError::Key) => return Broker::KeyMissing,
                Err(SwapError::Storage) => return Broker::Storage,
            },
            Err(TokenError::InvalidGrant) => match mark_revoked(r, &active).await {
                Ok(true) => return Broker::NotConnected,
                Ok(false) => continue,
                Err(_) => return Broker::Storage,
            },
            Err(TokenError::Unavailable) => return Broker::RefreshUnavailable,
        }
    }
    Broker::RefreshUnavailable
}
enum SwapError {
    Key,
    Storage,
}
async fn swap_tokens(
    r: &Runtime,
    ring: &KeyRing,
    active: &Active,
    grant: &TokenReply,
    refresh: &str,
) -> Result<Option<i64>, SwapError> {
    let (version, key) = ring.active().ok_or(SwapError::Key)?;
    let row = active.id.to_string();
    let refresh = grant
        .refresh_token
        .as_deref()
        .filter(|v| usable_token(v))
        .unwrap_or(refresh);
    let slot = |column| Slot {
        column,
        guild: &r.guild,
        row: &row,
        version,
    };
    let access_enc = slot("access_token_enc")
        .seal(key, &grant.access_token)
        .ok_or(SwapError::Key)?;
    let refresh_enc = slot("refresh_token_enc")
        .seal(key, refresh)
        .ok_or(SwapError::Key)?;
    sqlx::query_scalar::<_, i64>("UPDATE community_clips.youtube_connections SET key_version=$3,access_token_enc=$4,refresh_token_enc=$5,expires_at=clock_timestamp()+make_interval(secs=>$6) WHERE connection_id=$1 AND access_token_enc=$2 AND disconnected_at IS NULL RETURNING extract(epoch FROM expires_at)::bigint")
        .bind(active.id)
        .bind(&active.access_enc)
        .bind(version)
        .bind(&access_enc)
        .bind(&refresh_enc)
        .bind(grant.expires_in as f64)
        .fetch_optional(&r.pool)
        .await
        .map_err(|_| SwapError::Storage)
}
async fn mark_revoked(r: &Runtime, active: &Active) -> Result<bool, sqlx::Error> {
    let mut tx = r.pool.begin().await?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE")
        .bind(&r.guild)
        .execute(&mut *tx)
        .await?;
    let done = sqlx::query("UPDATE community_clips.youtube_connections SET access_token_enc=NULL,refresh_token_enc=NULL,expires_at=NULL,disconnected_at=clock_timestamp(),disconnect_reason='revoked' WHERE connection_id=$1 AND access_token_enc=$2 AND disconnected_at IS NULL")
        .bind(active.id)
        .bind(&active.access_enc)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        == 1;
    if done {
        set_target(&mut tx, &r.guild, None).await?;
    }
    tx.commit().await?;
    Ok(done)
}
async fn credential(State(r): State<Runtime>) -> Response {
    let (status, body) = match resolve(&r).await {
        Broker::Ready(c) => (
            StatusCode::OK,
            json!({ "data": {
                "target_channel_ref": format!("{TARGET_PREFIX}{}", c.channel_id),
                "channel_id": c.channel_id,
                "channel_title": c.channel_title,
                "access_token": c.access_token,
                "expires_at_unix": c.expires_at_unix,
            }}),
        ),
        Broker::NotConnected => (StatusCode::NOT_FOUND, json!({ "error": "not_connected" })),
        Broker::KeyMissing => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "key_missing" }),
        ),
        Broker::RefreshUnavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "refresh_unavailable" }),
        ),
        Broker::Storage => (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "error": "storage_unavailable" }),
        ),
    };
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
pub fn broker_router(r: Runtime) -> Router {
    Router::new()
        .route(BROKER_PATH, get(credential))
        .with_state(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_or_foreign_client_is_rejected_and_bad_code_proves_a_live_client() {
        for error in ["deleted_client", "invalid_client", "unauthorized_client"] {
            assert_eq!(
                classify_probe(StatusCode::UNAUTHORIZED, Some(error)),
                Some(ClientHealth::Rejected),
                "{error}"
            );
        }
        assert_eq!(
            classify_probe(StatusCode::BAD_REQUEST, Some("invalid_grant")),
            Some(ClientHealth::Live)
        );
        assert_eq!(
            classify_probe(StatusCode::INTERNAL_SERVER_ERROR, None),
            None
        );
    }

    fn ring(raw: &str) -> Option<KeyRing> {
        KeyRing::parse(raw)
    }

    #[test]
    fn key_ring_rejects_malformed_entries() {
        let good = STANDARD.encode([7u8; 32]);
        assert!(ring(&format!("1:{good}")).is_some());
        assert!(ring("").is_none());
        assert!(ring(&format!("0:{good}")).is_none());
        assert!(ring(&format!("1:{}", STANDARD.encode([7u8; 16]))).is_none());
        assert!(ring(&format!("1:{}", STANDARD.encode([0u8; 32]))).is_none());
        assert!(ring(&format!("1:{good};1:{good}")).is_none());
        assert!(ring(&good).is_none());
    }

    #[test]
    fn sealed_field_is_bound_to_column_row_and_version() {
        let first = STANDARD.encode([7u8; 32]);
        let second = STANDARD.encode([9u8; 32]);
        let Some(keys) = ring(&format!("1:{first};2:{second}")) else {
            panic!("key ring");
        };
        let Some((version, key)) = keys.active() else {
            panic!("active key");
        };
        assert_eq!(version, 2);
        let slot = Slot {
            column: "access_token_enc",
            guild: "1",
            row: "a",
            version,
        };
        let Some(blob) = slot.seal(key, "token") else {
            panic!("seal");
        };
        assert_eq!(slot.open(&keys, &blob).as_deref(), Some("token"));
        for other in [
            Slot {
                column: "refresh_token_enc",
                ..slot
            },
            Slot { row: "b", ..slot },
            Slot { guild: "2", ..slot },
            Slot { version: 1, ..slot },
        ] {
            assert_eq!(other.open(&keys, &blob), None);
        }
    }

    #[test]
    fn channel_ids_must_be_youtube_channels() {
        assert!(channel_id_valid("UCabcdefghijklmnopqrstuv"));
        assert!(!channel_id_valid("UCabc"));
        assert!(!channel_id_valid("HCabcdefghijklmnopqrstuv"));
        assert!(!channel_id_valid("UCabcdefghijklmnopqrst/v"));
    }

    #[test]
    fn granted_scopes_require_both_youtube_scopes() {
        let both = granted_scopes(Some(&format!("{READ_SCOPE} {UPLOAD_SCOPE} {READ_SCOPE}")));
        assert_eq!(both, vec![READ_SCOPE.to_owned(), UPLOAD_SCOPE.to_owned()]);
        assert!(granted_scopes(None).is_empty());
        assert!(scopes_complete(Some(&format!(
            "{UPLOAD_SCOPE} {READ_SCOPE}"
        ))));
        assert!(scopes_complete(Some(&format!(
            "openid {READ_SCOPE} {UPLOAD_SCOPE}"
        ))));
        assert!(!scopes_complete(Some(UPLOAD_SCOPE)));
        assert!(!scopes_complete(Some(READ_SCOPE)));
        assert!(!scopes_complete(Some("")));
        assert!(!scopes_complete(None));
    }
}
