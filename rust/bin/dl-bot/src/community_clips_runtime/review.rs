use super::{a, e, Runtime};
use a::dashboard::VerifiedSession;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::pg::Members as _;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;
fn principal(s: &VerifiedSession) -> e::Principal {
    e::Principal {
        guild_id: s.actor.guild_id.as_str().into(),
        actor_id: s.actor.actor_id.as_str().into(),
    }
}
use a::store::delta_web_permissions::{check_subject, Action};
fn contract_refusal(err: &a::contract::Error) -> Response {
    match err {
        a::contract::Error::Unauthenticated | a::contract::Error::Forbidden => {
            StatusCode::CONFLICT.into_response()
        }
        _ => StatusCode::from_u16(err.status())
            .unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
            .into_response(),
    }
}
async fn authorized(
    r: &Runtime,
    s: &VerifiedSession,
    action: Action,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, StatusCode> {
    if s.actor.guild_id.as_str() != r.guild || !r.active() {
        return Err(StatusCode::FORBIDDEN);
    }
    let id = s
        .actor
        .discord_user_id
        .as_ref()
        .ok_or(StatusCode::UNAUTHORIZED)?
        .as_str();
    let m = r
        .members
        .fresh(&r.guild, id)
        .await
        .map_err(|err| match err {
            e::Error::Provider | e::Error::Storage | e::Error::Busy => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            _ => StatusCode::FORBIDDEN,
        })?;
    let mut tx = r
        .pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *tx)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    sqlx::query_scalar::<_, String>(
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
    )
    .bind(&r.guild)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .ok_or(StatusCode::NOT_FOUND)?;
    check_subject(&mut tx, &r.guild, id, &m.roles, action)
        .await
        .map_err(|err| match err {
            a::contract::Error::Storage => StatusCode::SERVICE_UNAVAILABLE,
            a::contract::Error::NotFound => StatusCode::NOT_FOUND,
            _ => StatusCode::FORBIDDEN,
        })?;
    Ok(tx)
}
const LIST_LIMIT: usize = 100;
async fn list(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    let mut tx = match authorized(&r, &s, Action::Review).await {
        Ok(tx) => tx,
        Err(e) => return e.into_response(),
    };
    match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('operation_id',p.operation_id,'created_at',p.created_at,'reviewed',r.review_at IS NOT NULL,'committed',r.consumed,'duration_ms',r.duration_ms,'size_bytes',r.expected_bytes::text) FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) WHERE p.guild_id=$1 AND p.clip_id IS NULL AND (NOT r.consumed OR EXISTS(SELECT 1 FROM community_clips.editorial_receipts q WHERE q.guild_id=p.guild_id AND q.actor_id=p.actor_id AND q.idempotency_key=r.operation_key)) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=r.actor_hash) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=p.guild_id AND asset_ref=r.asset_ref::text) ORDER BY p.created_at LIMIT $2").bind(&r.guild).bind(LIST_LIMIT as i64 + 1).fetch_all(&mut *tx).await{
       Ok(items)=>{if tx.commit().await.is_err(){return StatusCode::SERVICE_UNAVAILABLE.into_response()} Json(json!({"data":super::owner::Capped::new(items, LIST_LIMIT).json()})).into_response()},Err(_)=>StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}
struct ReviewGate {
    r: Runtime,
    handle: tokio::runtime::Handle,
    roles: std::sync::Mutex<Option<Vec<String>>>,
}
impl ReviewGate {
    fn reviewer<'a>(&self, c: &'a e::Check<'_>) -> e::Result<&'a str> {
        if c.action != e::Action::Preview
            || c.principal.guild_id != self.r.guild
            || c.lease.is_some()
        {
            return Err(e::Error::Forbidden);
        }
        c.principal
            .actor_id
            .strip_prefix("discord:")
            .ok_or(e::Error::Forbidden)
    }
    async fn verify(
        &self,
        c: &e::Check<'_>,
        id: &str,
        roles: &[String],
        read_only: bool,
    ) -> e::Result<()> {
        let mut tx = self.r.pool.begin().await.map_err(|_| e::Error::Storage)?;
        sqlx::query(if read_only {
            "SET TRANSACTION READ ONLY"
        } else {
            "SELECT community_clips.lock_privacy_fence()"
        })
        .execute(&mut *tx)
        .await
        .map_err(|_| e::Error::Storage)?;
        sqlx::query_scalar::<_, String>(if read_only {
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1"
        } else {
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
        })
        .bind(&self.r.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| e::Error::Storage)?
        .ok_or(e::Error::Forbidden)?;
        check_subject(&mut tx, &self.r.guild, id, roles, Action::Review)
            .await
            .map_err(|err| match err {
                a::contract::Error::Storage => e::Error::Storage,
                _ => e::Error::Forbidden,
            })?;
        let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) JOIN community_clips.discord_config d USING(guild_id) WHERE p.guild_id=$1 AND p.operation_id=$2 AND r.asset_ref=$3 AND p.clip_id IS NULL AND NOT r.consumed AND r.expires_at>clock_timestamp() AND r.checksum IS NOT NULL AND d.submit_channel_id=p.channel_id AND d.readonly_verified AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=r.actor_hash OR subject_hash=community_clips.subject_hash($4)) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=p.guild_id AND asset_ref=r.asset_ref::text))").bind(&self.r.guild).bind(c.resource).bind(c.asset).bind(&c.principal.actor_id).fetch_one(&mut *tx).await.map_err(|_|e::Error::Storage)?;
        if !ok {
            return Err(e::Error::Forbidden);
        }
        tx.commit().await.map_err(|_| e::Error::Storage)
    }
}
impl e::Gate for ReviewGate {
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        let id = self.reviewer(c)?;
        self.handle.block_on(async {
            let m = self.r.members.fresh(&self.r.guild, id).await?;
            self.verify(c, id, &m.roles, false).await?;
            *self.roles.lock().map_err(|_| e::Error::Storage)? = Some(m.roles);
            Ok(())
        })
    }
    fn recheck(&self, c: &e::Check<'_>) -> e::Result<()> {
        let id = self.reviewer(c)?;
        let roles = self
            .roles
            .lock()
            .map_err(|_| e::Error::Storage)?
            .clone()
            .ok_or(e::Error::Forbidden)?;
        self.handle
            .block_on(async { self.verify(c, id, &roles, true).await })
    }
}
async fn preview(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Path(op): Path<Uuid>,
    headers: HeaderMap,
) -> Response {
    let tx = match authorized(&r, &s, Action::Review).await {
        Ok(tx) => tx,
        Err(e) => return e.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let id = match sqlx::query_scalar::<_,Uuid>("SELECT asset_ref FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND operation_id=$2 AND asset_ref IS NOT NULL").bind(&r.guild).bind(op).fetch_optional(&r.pool).await {
        Ok(Some(id)) => id,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    let p = principal(&s);
    let handle = tokio::runtime::Handle::current();
    let result = e::pg::spawn_blocking_scoped(move || {
        let gate = Arc::new(ReviewGate {
            r: r.clone(),
            handle,
            roles: Default::default(),
        });
        let reader = r.worker.store.open(
            gate,
            e::store::Access {
                principal: p,
                action: e::Action::Preview,
                resource: op,
                revision: None,
                asset: id,
                lease: None,
            },
            e::store::now() + 120,
        )?;
        e::api::review_stream(reader, &headers)
    })
    .await;
    match result {
        Ok(Ok(r)) => r,
        Ok(Err(e::Error::Provider | e::Error::Storage | e::Error::Busy)) | Err(_) => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Ok(Err(e::Error::NotFound)) => StatusCode::NOT_FOUND.into_response(),
        Ok(Err(_)) => StatusCode::FORBIDDEN.into_response(),
    }
}
#[derive(Deserialize)]
struct Decision {
    confirmed_deadlock: bool,
}
async fn approve(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Path(op): Path<Uuid>,
    Json(d): Json<Decision>,
) -> Response {
    let mut tx = match authorized(&r, &s, Action::Approve).await {
        Ok(tx) => tx,
        Err(e) => return e.into_response(),
    };
    let row=sqlx::query_as::<_,(String,Value,String,String,Uuid,Option<Uuid>,bool)>("SELECT p.actor_id,p.input,p.channel_id,m.operation_key,m.asset_ref,p.clip_id,m.review_at IS NOT NULL FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts m USING(guild_id,operation_id) WHERE p.guild_id=$1 AND p.operation_id=$2 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=m.actor_hash) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=p.guild_id AND asset_ref=m.asset_ref::text)").bind(&r.guild).bind(op).fetch_optional(&mut *tx).await;
    let (actor, input, channel, key, id, existing, reviewed) = match row {
        Ok(Some(row)) => row,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let Some(discord) = actor.strip_prefix("discord:") else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match r.members.fresh(&r.guild, discord).await {
        Ok(_) => {}
        Err(e::Error::Provider | e::Error::Storage | e::Error::Busy) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return StatusCode::FORBIDDEN.into_response(),
    }
    let (Ok(guild), Ok(discord_id), Ok(actor_id)) = (
        a::contract::Snowflake::try_from(r.guild.clone()),
        a::contract::Snowflake::try_from(discord.to_owned()),
        a::contract::CreatorId::try_from(actor.clone()),
    ) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(attestation) = serde_json::from_value::<a::rights::attestation::RightsAttestation>(
        input["attestation"].clone(),
    ) else {
        return (
            StatusCode::CONFLICT,
            Json(json!({"code":"fresh_native_assent_required"})),
        )
            .into_response();
    };
    let Ok(input) = serde_json::from_value::<a::submission::Submission>(input) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reviewer = match super::admin::delta_web_submit::fresh_actor(&r, s.clone()).await {
        Ok(a) => a,
        Err(a::contract::Error::Storage) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => return StatusCode::FORBIDDEN.into_response(),
    };
    let submitter = a::rights::Actor {
        guild_id: guild,
        actor_id,
        discord_user_id: Some(discord_id),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    };
    if existing.is_some() {
        return match a::submission::native_submission_committed_status(
            &r.pool,
            &submitter,
            &reviewer,
            &key,
            op,
            &input,
            &channel,
            &attestation,
        )
        .await
        {
            Ok(result) => Json(json!({"data":{"clip_id":result["clip_id"]}})).into_response(),
            Err(e) => contract_refusal(&e),
        };
    }
    let p = e::Principal {
        guild_id: r.guild.clone(),
        actor_id: actor.clone(),
    };
    let store = r.worker.store.clone();
    let scan = e::pg::spawn_blocking_scoped(move || store.web_scan_proof(&p, op, id)).await;
    if !scan.is_ok_and(|v| v.is_ok_and(|policy| policy == e::scan::ScanPolicy::ReputationRequired))
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if !reviewed {
        if !d.confirmed_deadlock {
            return StatusCode::FORBIDDEN.into_response();
        }
        let p = principal(&s);
        let auth = r.authority.clone();
        match e::pg::spawn_blocking_scoped(move || auth.approve_deadlock(&p, id)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e::Error::Forbidden | e::Error::NotFound | e::Error::Invalid)) => {
                return StatusCode::FORBIDDEN.into_response()
            }
            _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }
    let actor = submitter;
    let resolved = match r.resolver.resolve_operation(&actor, &key, &input).await {
        Ok(v) => v,
        Err(e) => return contract_refusal(&e),
    };
    let p = e::Principal {
        guild_id: r.guild.clone(),
        actor_id: actor.actor_id.as_str().to_owned(),
    };
    let auth = r.authority.clone();
    let store = r.worker.store.clone();
    let proof = e::pg::spawn_blocking_scoped(move || -> e::Result<a::submission::ReviewedAsset> {
        if store.web_scan_proof(&p, op, id)? != e::scan::ScanPolicy::ReputationRequired {
            return Err(e::Error::Forbidden);
        }
        let asset = store.submission_receipt(&p, Some(op), id, auth.as_ref())?;
        Ok(a::submission::ReviewedAsset {
            asset: asset.asset_ref,
            digest: asset.checksum,
            bytes: asset.size_bytes,
            duration_ms: asset.native.duration_ms.ok_or(e::Error::Forbidden)?,
            width: asset.native.width,
            height: asset.native.height,
        })
    })
    .await;
    let Ok(Ok(proof)) = proof else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let reviewer = match super::admin::delta_web_submit::fresh_actor(&r, s).await {
        Ok(a) => a,
        Err(a::contract::Error::Storage) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => return StatusCode::FORBIDDEN.into_response(),
    };
    let result = match a::submission::submit_from_discord_attested(
        &r.pool,
        &actor,
        &reviewer,
        &key,
        op,
        &input,
        resolved,
        &channel,
        &attestation,
        &proof,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return contract_refusal(&e),
    };
    let Some(clip) = result["clip_id"]
        .as_str()
        .and_then(|v| Uuid::parse_str(v).ok())
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    Json(json!({"data":{"clip_id":clip}})).into_response()
}
pub fn router(runtime: Runtime) -> Router {
    Router::new()
        .route("/community-clips/review", get(list))
        .route("/community-clips/review/{op}/preview", get(preview))
        .route("/community-clips/review/{op}/approve", post(approve))
        .with_state(runtime)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
