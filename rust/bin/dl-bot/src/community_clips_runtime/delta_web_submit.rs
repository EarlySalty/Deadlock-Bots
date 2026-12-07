use super::{a, e, ReimportSession, Runtime};
use a::{
    contract::{Error, Snowflake},
    dashboard::VerifiedSession,
    rights::Actor,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::pg::Members as _;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

const CHUNK_LIMIT: usize = e::store::CHUNK_BYTES as usize;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Twitch,
    Youtube,
    Medal,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    File {
        filename: String,
        size_bytes: String,
        sha256: String,
    },
    Link {
        provider: Provider,
        url: String,
    },
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Intent {
    pub operation_id: Uuid,
    pub license_version: String,
    pub policy_revision: i64,
    pub wording_hash: String,
    pub age_18: bool,
    pub rights_confirmed: bool,
    pub third_party_rights: bool,
    pub music_cleared: bool,
    pub scope_confirmed: bool,
    #[serde(default)]
    pub credit_name: String,
    #[serde(default)]
    pub credit_platform: String,
    #[serde(default)]
    pub credit_opt_out: bool,
    pub source: Source,
}
#[derive(Debug, Serialize)]
pub struct Configuration {
    pub license_version: String,
    pub license_url: String,
    pub policy_revision: i64,
    pub wording_hash: String,
    pub max_upload_bytes: String,
    pub providers: Vec<Provider>,
    pub file_upload: bool,
}
#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Uploading,
    Quarantined,
    Processing,
    Reviewed,
    Accepted,
    Failed,
}
#[derive(Debug, Serialize)]
pub struct Status {
    pub operation_id: Uuid,
    pub phase: Phase,
    pub offset: String,
    pub chunk_bytes: u32,
    pub reason_code: Option<String>,
}
#[derive(Debug)]
pub enum PortError {
    Contract(Error),
    Busy,
    Limit,
}
impl From<Error> for PortError {
    fn from(e: Error) -> Self {
        Self::Contract(e)
    }
}
#[async_trait::async_trait]
pub trait SubmissionPort: Send + Sync {
    fn reviewer_router(&self) -> Router {
        Router::new()
    }
    async fn configuration(
        &self,
        actor: &Actor,
        scope: Option<Uuid>,
    ) -> Result<Configuration, PortError>;
    async fn begin(
        &self,
        actor: &Actor,
        intent: Intent,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError>;
    async fn status(
        &self,
        actor: &Actor,
        operation: Uuid,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError>;
    async fn chunk(
        &self,
        actor: &Actor,
        operation: Uuid,
        offset: u64,
        bytes: Bytes,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError>;
    async fn complete(
        &self,
        actor: &Actor,
        operation: Uuid,
        scope: Option<Uuid>,
    ) -> Result<Status, PortError>;
}
#[derive(Clone)]
struct Context {
    runtime: Runtime,
    port: Option<Arc<dyn SubmissionPort>>,
}
fn response<T: Serialize>(result: Result<T, PortError>) -> Response {
    match result {
        Ok(data) => Json(json!({"data":data,"request_id":Uuid::new_v4()})).into_response(),
        Err(PortError::Contract(err)) => (
            StatusCode::from_u16(err.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(err.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
        Err(PortError::Busy) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [("Retry-After", "1"), ("Cache-Control", "no-store")],
            Json(json!({"code":"media_busy","request_id":Uuid::new_v4()})),
        )
            .into_response(),
        Err(PortError::Limit) => (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"code":"limit","request_id":Uuid::new_v4()})),
        )
            .into_response(),
    }
}
pub(in crate::community_clips_runtime) fn member_error(err: e::Error) -> Error {
    match err {
        e::Error::Provider | e::Error::Storage | e::Error::Busy => Error::Storage,
        _ => Error::Forbidden,
    }
}
pub(in crate::community_clips_runtime) async fn fresh_actor(
    runtime: &Runtime,
    session: VerifiedSession,
) -> Result<Actor, Error> {
    let mut actor = session.actor;
    if actor.guild_id.as_str() != runtime.guild {
        return Err(Error::NotFound);
    }
    if !runtime.active() {
        return Err(Error::Forbidden);
    }
    let id = actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Unauthenticated)?
        .as_str();
    let m = runtime
        .members
        .fresh(&runtime.guild, id)
        .await
        .map_err(member_error)?;
    actor.roles = m
        .roles
        .into_iter()
        .map(Snowflake::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| Error::Storage)?;
    actor.member = true;
    actor.dashboard_read = false;
    actor.auto_eligible = false;
    Ok(actor)
}
fn bounded(v: &str, n: usize) -> bool {
    !v.trim().is_empty() && v.chars().count() <= n && !v.chars().any(char::is_control)
}
fn credit_ok(intent: &Intent) -> bool {
    if intent.credit_opt_out {
        intent.credit_name.trim().is_empty() && intent.credit_platform.trim().is_empty()
    } else {
        bounded(&intent.credit_name, 100) && bounded(&intent.credit_platform, 32)
    }
}
fn decimal(v: &str) -> Option<u64> {
    v.parse::<u64>().ok().filter(|n| n.to_string() == v)
}
fn link_ok(provider: Provider, raw: &str) -> bool {
    if raw.len() > 2048 || raw.chars().any(char::is_whitespace) {
        return false;
    }
    let Ok(u) = reqwest::Url::parse(raw) else {
        return false;
    };
    if u.scheme() != "https"
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.fragment().is_some()
    {
        return false;
    }
    match provider {
        Provider::Twitch => matches!(
            u.host_str(),
            Some("clips.twitch.tv" | "www.twitch.tv" | "twitch.tv")
        ),
        Provider::Youtube => matches!(
            u.host_str(),
            Some("www.youtube.com" | "youtube.com" | "youtu.be")
        ),
        Provider::Medal => matches!(u.host_str(), Some("medal.tv" | "www.medal.tv")),
    }
}
pub(super) fn validate(intent: &Intent, cfg: &Configuration) -> Result<(), PortError> {
    if intent.operation_id.is_nil()
        || !intent.age_18
        || !intent.rights_confirmed
        || !intent.third_party_rights
        || !intent.music_cleared
        || !intent.scope_confirmed
        || !credit_ok(intent)
    {
        return Err(Error::Invalid.into());
    }
    if !bounded(&cfg.license_version, 40)
        || intent.license_version != cfg.license_version
        || cfg.policy_revision <= 0
        || intent.policy_revision != cfg.policy_revision
        || !e::valid_sha(&cfg.wording_hash)
        || intent.wording_hash != cfg.wording_hash
    {
        return Err(Error::Rights.into());
    }
    match &intent.source {
        Source::File {
            filename,
            size_bytes,
            sha256,
        } => {
            if !cfg.file_upload {
                return Err(Error::Forbidden.into());
            }
            if !bounded(filename, 255)
                || filename.contains('/')
                || filename.contains('\\')
                || sha256.len() != 64
                || !sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(Error::Invalid.into());
            }
            let size = decimal(size_bytes)
                .filter(|n| *n > 0)
                .ok_or(Error::Invalid)?;
            let max = decimal(&cfg.max_upload_bytes)
                .filter(|n| *n > 0)
                .ok_or(Error::Storage)?;
            if size > max {
                return Err(PortError::Limit);
            }
        }
        Source::Link { provider, url } => {
            if !cfg.providers.contains(provider) {
                return Err(Error::Forbidden.into());
            }
            if !link_ok(*provider, url) {
                return Err(Error::Invalid.into());
            }
        }
    }
    Ok(())
}
async fn context(
    c: Context,
    s: VerifiedSession,
) -> Result<(Actor, Arc<dyn SubmissionPort>), PortError> {
    let actor = fresh_actor(&c.runtime, s).await?;
    let port = c.port.ok_or(Error::Storage)?;
    Ok((actor, port))
}
async fn configuration(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
) -> Response {
    let result = async {
        let (a, p) = context(c, s).await?;
        p.configuration(&a, scope.as_ref().map(|Extension(v)| v.0))
            .await
    }
    .await;
    response(result)
}
async fn begin(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
    Json(intent): Json<Intent>,
) -> Response {
    let result = async {
        let (a, p) = context(c, s).await?;
        let cfg = p
            .configuration(&a, scope.as_ref().map(|Extension(v)| v.0))
            .await?;
        validate(&intent, &cfg)?;
        p.begin(&a, intent, scope.map(|Extension(v)| v.0)).await
    }
    .await;
    response(result)
}
async fn status(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
    Path(op): Path<Uuid>,
) -> Response {
    let result = async {
        let (a, p) = context(c, s).await?;
        p.status(&a, op, scope.map(|Extension(v)| v.0)).await
    }
    .await;
    response(result)
}
fn offset(h: &HeaderMap) -> Result<u64, Error> {
    let all = h.get_all("upload-offset");
    let mut v = all.iter();
    let n = v
        .next()
        .and_then(|x| x.to_str().ok())
        .and_then(decimal)
        .ok_or(Error::Invalid)?;
    if v.next().is_some() {
        return Err(Error::Invalid);
    }
    Ok(n)
}
async fn chunk(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
    Path(op): Path<Uuid>,
    h: HeaderMap,
    body: Bytes,
) -> Response {
    let result = async {
        if body.is_empty() || body.len() > CHUNK_LIMIT {
            return Err(PortError::Limit);
        }
        if h.get("content-type").and_then(|x| x.to_str().ok())
            != Some("application/offset+octet-stream")
        {
            return Err(Error::Invalid.into());
        }
        let off = offset(&h)?;
        let (a, p) = context(c, s).await?;
        p.chunk(&a, op, off, body, scope.map(|Extension(v)| v.0))
            .await
    }
    .await;
    response(result)
}
async fn complete(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
    Path(op): Path<Uuid>,
) -> Response {
    let result = async {
        let (a, p) = context(c, s).await?;
        p.complete(&a, op, scope.map(|Extension(v)| v.0)).await
    }
    .await;
    response(result)
}
pub(super) fn router(runtime: Runtime, port: Option<Arc<dyn SubmissionPort>>) -> Router {
    Router::new()
        .route("/community-clips/submit/api/config", get(configuration))
        .route(
            "/community-clips/submit/api/operations",
            post(begin).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/community-clips/submit/api/operations/{op}",
            get(status)
                .patch(chunk)
                .layer(DefaultBodyLimit::max(CHUNK_LIMIT)),
        )
        .route(
            "/community-clips/submit/api/operations/{op}/complete",
            post(complete).layer(DefaultBodyLimit::max(1024)),
        )
        .with_state(Context { runtime, port })
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn provider_and_offset_inputs_are_strict() {
        assert!(link_ok(Provider::Twitch, "https://clips.twitch.tv/Fixture"));
        assert!(!link_ok(
            Provider::Twitch,
            "https://clips.twitch.tv.evil.invalid/Fixture"
        ));
        assert!(!link_ok(
            Provider::Youtube,
            "https://user@youtube.com/watch?v=x"
        ));
        assert!(!link_ok(Provider::Medal, "http://medal.tv/clips/x"));
        assert!(decimal("01").is_none());
        assert!(decimal("-1").is_none());
        let mut h = HeaderMap::new();
        h.append("upload-offset", "0".parse().unwrap());
        assert_eq!(offset(&h).unwrap(), 0);
        h.append("upload-offset", "1".parse().unwrap());
        assert!(offset(&h).is_err());
    }
    fn intent(credit: serde_json::Value) -> Intent {
        let mut v = serde_json::json!({
            "operation_id": Uuid::new_v4(), "license_version": "ddc-v1", "policy_revision": 1,
            "wording_hash": "0".repeat(64), "age_18": true, "rights_confirmed": true,
            "third_party_rights": true, "music_cleared": true, "scope_confirmed": true,
            "source": {"kind": "link", "provider": "twitch", "url": "https://clips.twitch.tv/Fixture"}
        });
        for (k, x) in credit.as_object().unwrap() {
            v[k] = x.clone();
        }
        serde_json::from_value(v).unwrap()
    }
    #[test]
    fn credit_opt_out_contract() {
        let absent =
            intent(serde_json::json!({"credit_name": "Nani", "credit_platform": "twitch"}));
        assert!(!absent.credit_opt_out);
        assert!(credit_ok(&absent));
        assert!(!credit_ok(&intent(serde_json::json!({}))));
        assert!(!credit_ok(&intent(
            serde_json::json!({"credit_name": "Nani", "credit_opt_out": false})
        )));
        assert!(credit_ok(&intent(
            serde_json::json!({"credit_opt_out": true})
        )));
        assert!(credit_ok(&intent(serde_json::json!(
            {"credit_name": " ", "credit_platform": "", "credit_opt_out": true}
        ))));
        assert!(!credit_ok(&intent(
            serde_json::json!({"credit_name": "Nani", "credit_opt_out": true})
        )));
        assert!(!credit_ok(&intent(
            serde_json::json!({"credit_platform": "twitch", "credit_opt_out": true})
        )));
    }
}
