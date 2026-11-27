//! Shared publication operator HTTP adapter; the host supplies fresh membership.
use crate::dashboard::VerifiedSession;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
#[async_trait::async_trait]
pub trait OperatorMembers: Send + Sync {
    async fn fresh_roles(
        &self,
        guild: &str,
        actor: &str,
    ) -> Result<Vec<String>, crate::contract::Error>;
}
#[derive(Clone)]
struct OperatorState {
    pool: PgPool,
    guild: String,
    members: Arc<dyn OperatorMembers>,
    enabled: bool,
}
fn denied() -> Response {
    StatusCode::FORBIDDEN.into_response()
}
fn conflict() -> Response {
    StatusCode::CONFLICT.into_response()
}
// Incident/evidence reads remain available when the feature is disabled.
// Authentication and the existing verified guard provide tenant, fresh membership
// and CSRF protection. Do not return lease proofs or encrypted session evidence.
async fn publication_incidents(
    State(r): State<OperatorState>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    if s.actor.guild_id.as_str() != r.guild {
        return denied();
    }
    let Some(id) = s.actor.discord_user_id.as_ref() else {
        return denied();
    };
    let roles = match r.members.fresh_roles(&r.guild, id.as_str()).await {
        Ok(v) => v,
        Err(crate::contract::Error::Storage) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return denied(),
    };
    let Ok(mut tx) = r.pool.begin().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
        || sqlx::query_scalar::<_, String>(
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
        )
        .bind(&r.guild)
        .fetch_optional(&mut *tx)
        .await
        .ok()
        .flatten()
        .is_none()
    {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let result=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('team_alerts',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT kind,subject_id,revision,created_at FROM community_clips.team_alerts WHERE guild_id=$1 ORDER BY created_at DESC,subject_id LIMIT 100)x),'[]'::jsonb),'health',jsonb_build_object('enabled',enabled,'license_configured',current_license_version IS NOT NULL,'queue_pending',(SELECT count(*) FROM community_clips.outbox WHERE guild_id=$1 AND delivered_at IS NULL AND NOT dead_letter),'dead_letters',(SELECT count(*) FROM community_clips.outbox WHERE guild_id=$1 AND delivered_at IS NULL AND dead_letter),'unresolved_incidents',(SELECT count(*) FROM community_clips.rights_incidents WHERE guild_id=$1 AND resolved_at IS NULL),'uncertain_publications',(SELECT count(*) FROM community_clips.publications WHERE guild_id=$1 AND state='uncertain'),'verified_upload_bytes',(SELECT coalesce(sum(bytes),0) FROM community_clips.verified_uploads WHERE guild_id=$1),'visibility_counts',coalesce((SELECT jsonb_object_agg(privacy,n) FROM (SELECT privacy,count(*) n FROM community_clips.publications WHERE guild_id=$1 GROUP BY privacy)v),'{}'::jsonb)),'incidents',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT i.incident_id,i.publication_id,i.reason_code,i.resolved_at,p.state,p.video_id,p.lease_generation FROM community_clips.rights_incidents i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=$1 AND i.resolved_at IS NULL ORDER BY i.incident_id LIMIT 100)x),'[]'::jsonb),'evidence',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,event_id,generation,video_id,observed_visibility,status,reason_code,received_at FROM community_clips.publication_evidence WHERE guild_id=$1 AND (evidence_only OR status='unknown') ORDER BY received_at DESC LIMIT 100)x),'[]'::jsonb),'quarantines',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,created_at,released_at FROM community_clips.publication_quarantines WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'takedowns',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,video_id,reason_code,visibility,created_at FROM community_clips.publication_takedowns WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'reviews',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT review_id,publication_id,generation,video_id,source_generation,observed_video_id,visibility,processing,requested_at,observed_at FROM community_clips.publication_reviews WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb),'policy_requests',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT r.publication_id,r.generation,r.request_id,r.action,r.requested_at,a.approved_at,d.result,d.acknowledged_at FROM community_clips.publication_policy_requests r LEFT JOIN community_clips.publication_policy_approvals a USING(guild_id,request_id) LEFT JOIN community_clips.publication_policy_receipts d USING(guild_id,request_id) WHERE r.guild_id=$1 ORDER BY r.requested_at DESC LIMIT 100)x),'[]'::jsonb),'resume_requests',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,review_id,generation,source_generation,next_state,requested_at,acknowledged_at FROM community_clips.publication_resume_requests WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb),'resolutions',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,review_id,resolved_at FROM community_clips.publication_resolutions WHERE guild_id=$1 ORDER BY resolved_at DESC LIMIT 100)x),'[]'::jsonb)) FROM community_clips.guild_settings WHERE guild_id=$1 AND community_clips.web_permission_revision($1,$2,$3,'operator.inspect') IS NOT NULL")
        .bind(&r.guild).bind(id.as_str()).bind(roles).fetch_optional(&mut *tx).await;
    match result {
        Ok(Some(data)) => {
            if tx.commit().await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            Json(json!({"data":data})).into_response()
        }
        Ok(None) => denied(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicationAction {
    generation: i64,
    action: String,
}
async fn publication_action(
    State(r): State<OperatorState>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<PublicationAction>,
) -> Response {
    if s.actor.guild_id.as_str() != r.guild {
        return denied();
    }
    let Some(actor) = s.actor.discord_user_id.as_ref() else {
        return denied();
    };
    let roles = match r.members.fresh_roles(&r.guild, actor.as_str()).await {
        Ok(v) => v,
        Err(crate::contract::Error::Storage) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return denied(),
    };
    match crate::publishing::Publisher::new(r.pool.clone())
        .operator_action_with_activation(
            &s.actor.guild_id,
            actor.as_str(),
            &roles,
            id,
            v.generation,
            &v.action,
            r.enabled,
        )
        .await
    {
        Ok(data) => Json(json!({"data":data})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    }
}
// The same verified host guard supplies CSRF, audience and authenticated
// actor. The owner-only check inside the transaction is authoritative.
async fn publication_schedule(
    State(r): State<OperatorState>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(command): Json<crate::publishing::ScheduleCommand>,
) -> Response {
    if s.actor.guild_id.as_str() != r.guild {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(actor) = s.actor.discord_user_id.as_ref() else {
        return denied();
    };
    let roles = match r.members.fresh_roles(&r.guild, actor.as_str()).await {
        Ok(roles) => roles,
        Err(crate::contract::Error::Storage) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return denied(),
    };
    let mut response = match crate::publishing::Publisher::new(r.pool.clone())
        .schedule_command(
            &s.actor.guild_id,
            actor.as_str(),
            &roles,
            id,
            command,
            r.enabled,
        )
        .await
    {
        Ok(data) => Json(json!({"data":data})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

async fn schedule_status(
    State(r): State<OperatorState>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
) -> Response {
    if s.actor.guild_id.as_str() != r.guild {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(actor) = s.actor.discord_user_id.as_ref() else {
        return denied();
    };
    match r.members.fresh_roles(&r.guild, actor.as_str()).await {
        Ok(_) => {}
        Err(crate::contract::Error::Storage) => {
            return StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return denied(),
    }
    let data = sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('publication_id',p.publication_id,'state',p.state,'generation',p.lease_generation,'revision',coalesce(s.revision,0),'due_at',s.due_at,'timezone',s.timezone,'cancelled_at',s.cancelled_at,'approved',coalesce(s.cancelled_at IS NULL AND s.revision IS NOT NULL AND s.binding=community_clips.delta_media_schedule_binding(p.guild_id,p.publication_id) AND s.settings_revision=g.revision AND (s.approved_generation=p.lease_generation OR s.approved_generation+1=p.lease_generation),false)) FROM community_clips.publications p JOIN community_clips.guild_settings g USING(guild_id) LEFT JOIN community_clips.publication_schedules s USING(guild_id,publication_id) WHERE p.guild_id=$1 AND p.publication_id=$2 AND g.owner_id=$3 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$3))")
        .bind(&r.guild).bind(id).bind(actor.as_str()).fetch_optional(&r.pool).await;
    let mut response = match data {
        Ok(Some(data)) => Json(json!({"data":data})).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}
pub fn router(
    pool: PgPool,
    guild: String,
    members: Arc<dyn OperatorMembers>,
    enabled: bool,
) -> Router {
    let r = OperatorState {
        pool,
        guild,
        members,
        enabled,
    };
    Router::new()
        .route(
            "/community-clips/owner/publication-incidents",
            get(publication_incidents),
        )
        .route(
            "/community-clips/owner/publication-incidents/{id}/action",
            post(publication_action),
        )
        .route(
            "/community-clips/owner/publications/{id}/schedule",
            get(schedule_status).post(publication_schedule),
        )
        .with_state(r)
        .layer(axum::middleware::from_fn(crate::dashboard::verified_guard))
}
