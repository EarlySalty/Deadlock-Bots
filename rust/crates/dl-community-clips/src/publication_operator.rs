//! Shared publication operator HTTP adapter; the host supplies fresh membership.
use axum::{Router,Json,extract::{State,Path},response::{Response,IntoResponse},http::StatusCode,routing::{get,post},Extension};
use crate::dashboard::VerifiedSession;
use serde::Deserialize;
use serde_json::{Value,json};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
#[async_trait::async_trait]
pub trait OperatorMembers: Send+Sync {
    async fn fresh_roles(&self,guild:&str,actor:&str)->Result<Vec<String>,crate::contract::Error>;
}
#[derive(Clone)]
struct OperatorState {pool:PgPool,guild:String,members:Arc<dyn OperatorMembers>,enabled:bool}
fn denied()->Response{StatusCode::FORBIDDEN.into_response()}
fn conflict()->Response{StatusCode::CONFLICT.into_response()}
// Incident/evidence reads remain available when the feature is disabled.
 // Authentication and the existing verified guard provide tenant, fresh membership
 // and CSRF protection. Do not return lease proofs or encrypted session evidence.
async fn publication_incidents(State(r):State<OperatorState>,Extension(s):Extension<VerifiedSession>)->Response{
    if s.actor.guild_id.as_str()!=r.guild{return denied()}
    let Some(id)=s.actor.discord_user_id.as_ref() else{return denied()};
    let Ok(roles)=r.members.fresh_roles(&r.guild,id.as_str()).await else{return denied()};
    let result=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('incidents',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT i.incident_id,i.publication_id,i.reason_code,i.resolved_at,p.state,p.video_id,p.lease_generation FROM community_clips.rights_incidents i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=$1 AND i.resolved_at IS NULL ORDER BY i.incident_id LIMIT 100)x),'[]'::jsonb),'evidence',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,event_id,generation,video_id,observed_visibility,status,reason_code,received_at FROM community_clips.publication_evidence WHERE guild_id=$1 AND (evidence_only OR status='unknown') ORDER BY received_at DESC LIMIT 100)x),'[]'::jsonb),'quarantines',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,created_at,released_at FROM community_clips.publication_quarantines WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'takedowns',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,video_id,reason_code,visibility,created_at FROM community_clips.publication_takedowns WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'reviews',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT review_id,publication_id,generation,video_id,source_generation,observed_video_id,visibility,processing,requested_at,observed_at FROM community_clips.publication_reviews WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb),'policy_requests',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT r.publication_id,r.generation,r.request_id,r.action,r.requested_at,a.approved_at,d.result,d.acknowledged_at FROM community_clips.publication_policy_requests r LEFT JOIN community_clips.publication_policy_approvals a USING(guild_id,request_id) LEFT JOIN community_clips.publication_policy_receipts d USING(guild_id,request_id) WHERE r.guild_id=$1 ORDER BY r.requested_at DESC LIMIT 100)x),'[]'::jsonb),'resume_requests',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,review_id,generation,source_generation,next_state,requested_at,acknowledged_at FROM community_clips.publication_resume_requests WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb),'resolutions',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,review_id,resolved_at FROM community_clips.publication_resolutions WHERE guild_id=$1 ORDER BY resolved_at DESC LIMIT 100)x),'[]'::jsonb)) FROM community_clips.guild_settings WHERE guild_id=$1 AND (owner_id=$2 OR coalesce(moderator_role_id=ANY($3),false)) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2))")
        .bind(&r.guild).bind(id.as_str()).bind(roles).fetch_optional(&r.pool).await;
    match result{Ok(Some(data))=>Json(json!({"data":data})).into_response(),Ok(None)=>denied(),Err(_)=>conflict()}
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicationAction{generation:i64,action:String}
async fn publication_action(State(r):State<OperatorState>,Extension(s):Extension<VerifiedSession>,Path(id):Path<Uuid>,Json(v):Json<PublicationAction>)->Response{
    if s.actor.guild_id.as_str()!=r.guild{return denied()}
    let Some(actor)=s.actor.discord_user_id.as_ref() else{return denied()};
    let Ok(roles)=r.members.fresh_roles(&r.guild,actor.as_str()).await else{return denied()};
    match crate::publishing::Publisher::new(r.pool.clone()).operator_action_with_activation(&s.actor.guild_id,actor.as_str(),&roles,id,v.generation,&v.action,r.enabled).await{
        Ok(data)=>Json(json!({"data":data})).into_response(),
        Err(e)=>(StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),Json(e.body(Uuid::new_v4().to_string()))).into_response()
    }
}
pub fn router(pool:PgPool,guild:String,members:Arc<dyn OperatorMembers>,enabled:bool)->Router{
    let r=OperatorState{pool,guild,members,enabled};
    Router::new().route("/community-clips/owner/publication-incidents",get(publication_incidents))
        .route("/community-clips/owner/publication-incidents/{id}/action",post(publication_action))
        .with_state(r).layer(axum::middleware::from_fn(crate::dashboard::verified_guard))
}
