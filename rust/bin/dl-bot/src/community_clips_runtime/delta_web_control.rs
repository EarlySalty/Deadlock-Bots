//! UI boundary for I3/I4. No publication or privacy state machine in WEB.
//! Shared authorities own durable decisions and every side-effect fence.
use super::{a, Runtime};
use super::{delta_web_submit::fresh_actor, ReimportSession};
use a::{
    contract::Error,
    dashboard::VerifiedSession,
    rights::Actor,
    store::delta_web_permissions::{check_actor, Action},
};
use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicationCommand {
    Approve {
        revision: i64,
        generation: i64,
        confirmed: bool,
    },
    Schedule {
        revision: i64,
        generation: i64,
        scheduled_at: DateTime<Utc>,
        timezone: String,
    },
    Reschedule {
        revision: i64,
        generation: i64,
        scheduled_at: DateTime<Utc>,
        timezone: String,
    },
    Cancel {
        revision: i64,
        generation: i64,
    },
}
impl PublicationCommand {
    fn validate(&self) -> Result<Action, Error> {
        let (r, g, a) = match self {
            Self::Approve {
                revision,
                generation,
                confirmed: true,
            } => (*revision, *generation, Action::Approve),
            Self::Approve { .. } => return Err(Error::Invalid),
            Self::Schedule {
                revision,
                generation,
                scheduled_at,
                timezone,
            }
            | Self::Reschedule {
                revision,
                generation,
                scheduled_at,
                timezone,
            } => {
                if *scheduled_at <= Utc::now()
                    || timezone.is_empty()
                    || timezone.len() > 80
                    || !timezone
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
                {
                    return Err(Error::Invalid);
                }
                (*revision, *generation, Action::Schedule)
            }
            Self::Cancel {
                revision,
                generation,
            } => (*revision, *generation, Action::Schedule),
        };
        if r < 0 || g < 0 {
            return Err(Error::Invalid);
        }
        Ok(a)
    }
}
/// MEDIA must re-enter I1 in the same transaction that validates frozen
/// identity/rights/target/generation/revision and persists the command. The
/// preflight check is not a grant that may survive a concurrent revocation.
#[async_trait::async_trait]
pub trait PublicationControl: Send + Sync {
    async fn view(&self, actor: &Actor, publication: Uuid) -> Result<Value, Error>;
    async fn command(
        &self,
        actor: &Actor,
        publication: Uuid,
        operation: Uuid,
        cmd: PublicationCommand,
    ) -> Result<Value, Error>;
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PrivacyCommand {
    Consent {
        license_version: String,
        policy_revision: i64,
        wording_hash: String,
        music_cleared: bool,
        scope_confirmed: bool,
        age_18: bool,
        rights_confirmed: bool,
        third_party_rights: bool,
        mode: String,
    },
    Revoke {
        grant_id: Uuid,
    },
    Withdraw {
        clip_id: Uuid,
        revision: u64,
    },
    DmOptOut,
    DmOptIn {
        confirmed: bool,
        generation: Uuid,
    },
    ReimportConsent {
        confirmed: bool,
        offer: a::submission::intent::reimport::Offer,
        prospective_only: bool,
    },
    ReimportRevoke {
        confirmed: bool,
        generation: Uuid,
    },
    Erase {
        confirmed: bool,
    },
}
impl PrivacyCommand {
    fn validate(&self) -> Result<bool, Error> {
        match self {
            Self::Consent {
                license_version,
                policy_revision,
                wording_hash,
                music_cleared: true,
                scope_confirmed: true,
                age_18: true,
                rights_confirmed: true,
                third_party_rights: true,
                mode,
            } if !license_version.is_empty()
                && license_version.len() <= 40
                && *policy_revision > 0
                && super::e::valid_sha(wording_hash)
                && matches!(mode.as_str(), "manual" | "auto") =>
            {
                Ok(true)
            }
            Self::DmOptIn {
                confirmed: true,
                generation,
            } if !generation.is_nil() => Ok(true),
            Self::ReimportConsent {
                confirmed: true,
                offer,
                prospective_only: true,
            } if !offer.generation.is_nil() => Ok(true),
            Self::ReimportRevoke {
                confirmed: true,
                generation,
            } if !generation.is_nil() => Ok(false),
            Self::Erase { confirmed: true }
            | Self::DmOptOut
            | Self::Revoke { .. }
            | Self::Withdraw { .. } => Ok(false),
            _ => Err(Error::Invalid),
        }
    }
}
/// Self-only privacy authority. Safety/withdraw/erase/opt-out stay available
/// even when capture is off or membership is lost. Opt-in/consent require
/// fresh membership and explicit distinct purpose; no implied grant revival.
#[async_trait::async_trait]
pub trait PrivacyControl: Send + Sync {
    async fn status(&self, actor: &Actor, scope: Option<Uuid>) -> Result<Value, Error>;
    async fn command(
        &self,
        actor: &Actor,
        operation: Uuid,
        cmd: PrivacyCommand,
        scope: Option<Uuid>,
    ) -> Result<Value, Error>;
}
#[derive(Clone)]
struct Context {
    runtime: Runtime,
    publication: Option<Arc<dyn PublicationControl>>,
    privacy: Option<Arc<dyn PrivacyControl>>,
}
fn reply(r: Result<Value, Error>) -> Response {
    match r {
        Ok(data) => Json(json!({"data":data,"request_id":Uuid::new_v4()})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    }
}
async fn preflight(c: &Context, s: VerifiedSession, action: Action) -> Result<Actor, Error> {
    let actor = fresh_actor(&c.runtime, s).await?;
    let mut tx = c.runtime.pool.begin().await.map_err(|_| Error::Storage)?;
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
    sqlx::query_scalar::<_, String>(
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
    )
    .bind(&c.runtime.guild)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| Error::Storage)?
    .ok_or(Error::NotFound)?;
    check_actor(&mut tx, &c.runtime.guild, &actor, action).await?;
    tx.commit().await.map_err(|_| Error::Storage)?;
    Ok(actor)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PubRequest {
    operation_id: Uuid,
    command: PublicationCommand,
}
async fn publication_view(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
) -> Response {
    let result = async {
        let a = preflight(&c, s, Action::Read).await?;
        c.publication.ok_or(Error::Storage)?.view(&a, id).await
    }
    .await;
    reply(result)
}
async fn publication_command(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<PubRequest>,
) -> Response {
    let result = async {
        if v.operation_id.is_nil() {
            return Err(Error::Invalid);
        }
        let action = v.command.validate()?;
        let a = preflight(&c, s, action).await?;
        c.publication
            .ok_or(Error::Storage)?
            .command(&a, id, v.operation_id, v.command)
            .await
    }
    .await;
    reply(result)
}
fn self_actor(c: &Context, s: VerifiedSession) -> Result<Actor, Error> {
    let mut a = s.actor;
    if a.guild_id.as_str() != c.runtime.guild || a.discord_user_id.is_none() {
        return Err(Error::Forbidden);
    }
    a.member = false;
    a.roles.clear();
    a.dashboard_read = false;
    a.auto_eligible = false;
    Ok(a)
}
async fn privacy_status(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
) -> Response {
    let result = async {
        let a = self_actor(&c, s)?;
        c.privacy
            .ok_or(Error::Storage)?
            .status(&a, scope.map(|Extension(v)| v.0))
            .await
    }
    .await;
    reply(result)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivacyRequest {
    operation_id: Uuid,
    command: PrivacyCommand,
}
async fn privacy_command(
    State(c): State<Context>,
    Extension(s): Extension<VerifiedSession>,
    scope: Option<Extension<ReimportSession>>,
    Json(v): Json<PrivacyRequest>,
) -> Response {
    let result = async {
        if v.operation_id.is_nil() {
            return Err(Error::Invalid);
        }
        let scope=scope.map(|Extension(v)|v.0);
        if scope.is_some() && !matches!(&v.command, PrivacyCommand::ReimportConsent{..}|PrivacyCommand::ReimportRevoke{..}|PrivacyCommand::Erase{..}|PrivacyCommand::Revoke{..}|PrivacyCommand::Withdraw{..}) {
            return Err(Error::Forbidden);
        }
        if matches!(&v.command, PrivacyCommand::ReimportConsent{offer,..} if scope!=Some(offer.generation)) {
            return Err(Error::Forbidden);
        }
        let fresh = v.command.validate()?;
        let a = if fresh {
            fresh_actor(&c.runtime, s).await?
        } else {
            self_actor(&c, s)?
        };
        c.privacy
            .ok_or(Error::Storage)?
            .command(&a, v.operation_id, v.command, scope)
            .await
    }
    .await;
    reply(result)
}
pub(super) fn editorial_router(
    runtime: Runtime,
    publication: Option<Arc<dyn PublicationControl>>,
) -> Router {
    Router::new()
        .route(
            "/community-clips/studio/control/api/publications/{id}",
            get(publication_view).post(publication_command),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Context {
            runtime,
            publication,
            privacy: None,
        })
}
pub(super) fn self_router(runtime: Runtime, privacy: Option<Arc<dyn PrivacyControl>>) -> Router {
    Router::new()
        .route(
            "/community-clips/self/privacy/api/status",
            get(privacy_status),
        )
        .route(
            "/community-clips/self/privacy/api/commands",
            post(privacy_command),
        )
        .layer(DefaultBodyLimit::max(16 * 1024))
        .with_state(Context {
            runtime,
            publication: None,
            privacy,
        })
}
