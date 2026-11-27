//! Quarantined upload review. No clip/grant exists until the explicit review
//! and the original C operation's consent are verified by A/E together.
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
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
pub async fn stage(
    pool: &PgPool,
    actor: &a::rights::Actor,
    key: &str,
    input: &a::submission::Submission,
    channel: &str,
    attestation: &a::rights::attestation::RightsAttestation,
) -> Result<String, a::contract::Error> {
    use a::contract::Error;
    let id = input.source.upload_id.ok_or(Error::Invalid)?;
    if !actor.member
        || !input.rights_confirmation
        || input.source.provider != "upload"
        || input.source.url.is_some()
        || input.source.source_id.is_some()
    {
        return Err(Error::Forbidden);
    }
    let op = e::worker::MediaWorker::discord_operation(key).map_err(|_| Error::Invalid)?;
    let mut value = serde_json::to_value(input).map_err(|_| Error::Invalid)?;
    value["attestation"] = serde_json::to_value(attestation).map_err(|_| Error::Invalid)?;
    let mut tx = pool.begin().await.map_err(|_| Error::Storage)?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?;
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
    )
    .bind(actor.guild_id.as_str())
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| Error::Storage)?;
    if enabled != Some(true) {
        return Err(Error::Forbidden);
    }
    attestation
        .require_current(&mut tx, actor.guild_id.as_str(), &input.license_version)
        .await?;
    let r=sqlx::query("INSERT INTO community_clips.pending_submissions(guild_id,operation_id,actor_id,input,channel_id) SELECT r.guild_id,r.operation_id,$3,$4,$5 FROM community_clips.media_submission_receipts r JOIN community_clips.guild_settings g USING(guild_id) JOIN community_clips.license_versions l ON (l.guild_id,l.version)=(g.guild_id,g.current_license_version) JOIN community_clips.discord_config d ON d.guild_id=r.guild_id WHERE r.guild_id=$1 AND r.operation_id=$2 AND r.operation_key=$6 AND r.actor_hash=community_clips.subject_hash($3) AND r.asset_ref=$7 AND r.channel_id=$5 AND d.submit_channel_id=$5 AND d.readonly_verified AND g.enabled AND l.version=$8 AND l.approved_at IS NOT NULL AND r.checksum IS NOT NULL AND r.expires_at>clock_timestamp() AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=r.actor_hash) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=r.guild_id AND asset_ref=r.asset_ref::text) ON CONFLICT(guild_id,operation_id) DO UPDATE SET input=EXCLUDED.input WHERE pending_submissions.actor_id=EXCLUDED.actor_id AND pending_submissions.input=EXCLUDED.input AND pending_submissions.channel_id=EXCLUDED.channel_id")
      .bind(actor.guild_id.as_str()).bind(op).bind(actor.actor_id.as_str()).bind(value).bind(channel).bind(key).bind(id).bind(&input.license_version).execute(&mut *tx).await.map_err(|_|Error::Storage)?;
    if r.rows_affected() != 1 {
        return Err(Error::Rights);
    }
    tx.commit().await.map_err(|_| Error::Storage)?;
    Ok(op.to_string())
}
fn principal(s: &VerifiedSession) -> e::Principal {
    e::Principal {
        guild_id: s.actor.guild_id.as_str().into(),
        actor_id: s.actor.actor_id.as_str().into(),
    }
}
use a::store::delta_web_permissions::{check_subject, Action};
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
            e::Error::Provider => StatusCode::SERVICE_UNAVAILABLE,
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
async fn list(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    let mut tx = match authorized(&r, &s, Action::Review).await {
        Ok(tx) => tx,
        Err(e) => return e.into_response(),
    };
    match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('operation_id',p.operation_id,'created_at',p.created_at,'reviewed',r.review_at IS NOT NULL,'committed',r.consumed,'duration_ms',r.duration_ms,'size_bytes',r.expected_bytes::text) FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) WHERE p.guild_id=$1 AND p.clip_id IS NULL AND (NOT r.consumed OR EXISTS(SELECT 1 FROM community_clips.editorial_receipts q WHERE q.guild_id=p.guild_id AND q.actor_id=p.actor_id AND q.idempotency_key=r.operation_key)) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=r.actor_hash) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=p.guild_id AND asset_ref=r.asset_ref::text) ORDER BY p.created_at LIMIT 100").bind(&r.guild).fetch_all(&mut *tx).await{
       Ok(items)=>{if tx.commit().await.is_err(){return StatusCode::SERVICE_UNAVAILABLE.into_response()} Json(json!({"data":{"items":items}})).into_response()},Err(_)=>StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
}
// Only the quarantine route can instantiate this gate; every read/seek revalidates
// actual membership/role and pending receipt; normal Preview never sees quarantine.
struct ReviewGate {
    r: Runtime,
    handle: tokio::runtime::Handle,
}
impl e::Gate for ReviewGate {
    fn allowed(&self, c: &e::Check<'_>) -> e::Result<()> {
        if c.action != e::Action::Preview
            || c.principal.guild_id != self.r.guild
            || c.lease.is_some()
        {
            return Err(e::Error::Forbidden);
        }
        let id = c
            .principal
            .actor_id
            .strip_prefix("discord:")
            .ok_or(e::Error::Forbidden)?;
        self.handle.block_on(async{
            let m=self.r.members.fresh(&self.r.guild,id).await?;
            let mut tx=self.r.pool.begin().await.map_err(|_|e::Error::Storage)?;
            sqlx::query("SELECT community_clips.lock_privacy_fence()").execute(&mut *tx).await.map_err(|_|e::Error::Storage)?;
            sqlx::query_scalar::<_,String>("SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE")
                .bind(&self.r.guild).fetch_optional(&mut *tx).await.map_err(|_|e::Error::Storage)?.ok_or(e::Error::Forbidden)?;
            check_subject(&mut tx,&self.r.guild,id,&m.roles,Action::Review).await.map_err(|err|match err{
                a::contract::Error::Storage=>e::Error::Storage,_=>e::Error::Forbidden,
            })?;
            let ok:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts r USING(guild_id,operation_id) JOIN community_clips.discord_config d USING(guild_id) WHERE p.guild_id=$1 AND p.operation_id=$2 AND r.asset_ref=$3 AND p.clip_id IS NULL AND NOT r.consumed AND r.expires_at>clock_timestamp() AND r.checksum IS NOT NULL AND d.submit_channel_id=p.channel_id AND d.readonly_verified AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=r.actor_hash OR subject_hash=community_clips.subject_hash($4)) AND NOT EXISTS(SELECT 1 FROM community_clips.media_retired WHERE guild_id=p.guild_id AND asset_ref=r.asset_ref::text))").bind(&self.r.guild).bind(c.resource).bind(c.asset).bind(&c.principal.actor_id).fetch_one(&mut *tx).await.map_err(|_|e::Error::Storage)?;
            if !ok{return Err(e::Error::Forbidden)} tx.commit().await.map_err(|_|e::Error::Storage)
        })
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
    let Ok(Some(id))=sqlx::query_scalar::<_,Uuid>("SELECT asset_ref FROM community_clips.media_submission_receipts WHERE guild_id=$1 AND operation_id=$2 AND asset_ref IS NOT NULL").bind(&r.guild).bind(op).fetch_optional(&r.pool).await else{return StatusCode::NOT_FOUND.into_response()};
    let p = principal(&s);
    let handle = tokio::runtime::Handle::current();
    let result = tokio::task::spawn_blocking(move || {
        let gate = Arc::new(ReviewGate {
            r: r.clone(),
            handle,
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
        _ => StatusCode::FORBIDDEN.into_response(),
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
    // Only the atomic native finalizer may persist a clip binding. A legacy
    // orphan receipt cannot be promoted by a reviewer GET/retry.
    if let Some(clip) = existing {
        let current = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM community_clips.pending_submissions p JOIN community_clips.media_submission_receipts m USING(guild_id,operation_id) JOIN community_clips.guild_clips c ON c.guild_id=p.guild_id AND c.clip_id=p.clip_id JOIN community_clips.editorial_receipts e ON e.guild_id=p.guild_id AND e.actor_id=p.actor_id AND e.idempotency_key=m.operation_key WHERE p.guild_id=$1 AND p.operation_id=$2 AND p.clip_id=$3 AND m.consumed AND e.result->>'clip_id'=$3::text AND c.rights='active' AND community_clips.grant_attestation_ok(c.guild_id,c.grant_id))")
            .bind(&r.guild).bind(op).bind(clip).fetch_one(&mut *tx).await;
        match current {
            Ok(true) => {
                if tx.commit().await.is_err() {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                return Json(json!({"data":{"clip_id":clip}})).into_response();
            }
            Ok(false) => return StatusCode::CONFLICT.into_response(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let Some(discord) = actor.strip_prefix("discord:") else {
        return StatusCode::FORBIDDEN.into_response();
    };
    if r.members.fresh(&r.guild, discord).await.is_err() {
        return StatusCode::FORBIDDEN.into_response();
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
        // Old pending requests need new explicit assent, never inferred declarations.
        return (
            StatusCode::CONFLICT,
            Json(json!({"code":"fresh_native_assent_required"})),
        )
            .into_response();
    };
    let Ok(input) = serde_json::from_value::<a::submission::Submission>(input) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let p = e::Principal {
        guild_id: r.guild.clone(),
        actor_id: actor.clone(),
    };
    let store = r.worker.store.clone();
    let scan = tokio::task::spawn_blocking(move || store.web_scan_proof(&p, op, id)).await;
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
        if !tokio::task::spawn_blocking(move || auth.approve_deadlock(&p, id))
            .await
            .is_ok_and(|v| v.is_ok())
        {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let actor = a::rights::Actor {
        guild_id: guild,
        actor_id,
        discord_user_id: Some(discord_id),
        creator_id: None,
        roles: vec![],
        member: true,
        dashboard_read: false,
        auto_eligible: false,
    };
    let Ok(resolved) = r.resolver.resolve_operation(&actor, &key, &input).await else {
        return StatusCode::CONFLICT.into_response();
    };
    let reviewer = match super::admin::delta_web_submit::fresh_actor(&r, s).await {
        Ok(a) => a,
        Err(_) => return StatusCode::FORBIDDEN.into_response(),
    };
    let Ok(result) = a::submission::submit_from_discord_attested(
        &r.pool,
        &actor,
        &reviewer,
        &key,
        op,
        &input,
        resolved,
        &channel,
        &attestation,
    )
    .await
    else {
        return StatusCode::CONFLICT.into_response();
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
