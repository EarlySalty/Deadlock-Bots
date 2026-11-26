//! Explicit owner-only operations. No blind retry of uncertain Discord effects.
use super::{a,e,Runtime,discord_clips};
use axum::{Router,Json,extract::{State,Path},response::{Response,IntoResponse},http::StatusCode,routing::{get,post},Extension};
use a::dashboard::VerifiedSession;
use e::pg::Members as _;
use serde::Deserialize;
use serde_json::{Value,json};
use serenity::all::{Channel,ChannelId,ChannelType};
use std::sync::Arc;
use uuid::Uuid;
async fn owner(r:&Runtime,s:&VerifiedSession)->Option<String>{
    if !r.active()||s.actor.guild_id.as_str()!=r.guild{return None}
    let id=s.actor.discord_user_id.as_ref()?.as_str();
    r.members.fresh(&r.guild,id).await.ok()?;
    let allowed=sqlx::query_scalar::<_,bool>("SELECT enabled AND owner_id=$2 FROM community_clips.guild_settings WHERE guild_id=$1").bind(&r.guild).bind(id).fetch_optional(&r.pool).await.ok().flatten()?;
    allowed.then(||id.to_owned())
}
fn denied()->Response{StatusCode::FORBIDDEN.into_response()}
fn conflict()->Response{StatusCode::CONFLICT.into_response()}
#[derive(Deserialize)]struct Config{revision:i64,submit_channel_id:String,announce_channel_id:String,license_url:String,poll_hours:i32,max_upload_bytes:i64}
async fn configure(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Json(c):Json<Config>)->Response{
    let Some(owner)=owner(&r,&s).await else{return denied()};
    let (Ok(guild),Ok(sub),Ok(ann))=(r.guild.parse::<u64>(),c.submit_channel_id.parse::<u64>(),c.announce_channel_id.parse::<u64>()) else{return denied()};
    if sub==0||ann==0||sub==ann||c.max_upload_bytes<=0||!(1..=768).contains(&c.poll_hours)||!c.license_url.starts_with("https://")||c.license_url.len()>500||c.license_url.chars().any(char::is_control){return denied()}
    let Some(bot)=r.discord.bot_user_id_cell().get().copied() else{return conflict()};
    let Ok(Channel::Guild(sc))=r.discord.http.get_channel(ChannelId::new(sub)).await else{return denied()};
    let Ok(Channel::Guild(ac))=r.discord.http.get_channel(ChannelId::new(ann)).await else{return denied()};
    if sc.guild_id.get()!=guild||ac.guild_id.get()!=guild||sc.kind!=ChannelType::Text||ac.kind!=ChannelType::Text||!discord_clips::repo_bridge::panel_readonly(&sc,bot){return denied()}
    let Ok(mut tx)=r.pool.begin().await else{return conflict()};
    if sqlx::query("SELECT community_clips.lock_privacy_fence()").execute(&mut *tx).await.is_err(){return conflict()}
    let current=sqlx::query_scalar::<_,i64>("SELECT revision FROM community_clips.guild_settings WHERE guild_id=$1 AND enabled AND owner_id=$2 FOR UPDATE").bind(&r.guild).bind(owner).fetch_optional(&mut *tx).await;
    if !current.is_ok_and(|v|v==Some(c.revision)){return conflict()}
    let res=sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified) VALUES($1,$2,$3,$4,$5,$6,true) ON CONFLICT(guild_id) DO UPDATE SET submit_channel_id=EXCLUDED.submit_channel_id,announce_channel_id=EXCLUDED.announce_channel_id,license_url=EXCLUDED.license_url,poll_hours=EXCLUDED.poll_hours,max_upload_bytes=EXCLUDED.max_upload_bytes,readonly_verified=true").bind(&r.guild).bind(c.submit_channel_id).bind(c.announce_channel_id).bind(c.license_url).bind(c.poll_hours).bind(c.max_upload_bytes).execute(&mut *tx).await;
    if res.is_err(){return conflict()} if tx.commit().await.is_err(){return conflict()}
    Json(json!({"data":{"revision":c.revision+1}})).into_response()
}
#[derive(Deserialize)]struct Panel{revision:u64}
async fn panel(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Json(p):Json<Panel>)->Response{
    let Some(owner)=owner(&r,&s).await else{return denied()};
    let links=Arc::new(discord_clips::pg_authority::PgVerifiedLinks{pool:r.pool.clone(),discord:r.discord.clone()});
    match discord_clips::pg_authority::handle_owner_panel(r.pool.clone(),r.discord.clone(),links,&r.guild,&owner,p.revision).await{
        Ok(discord_clips::Delivery::Done)=>Json(json!({"data":{"state":"confirmed"}})).into_response(),
        Ok(discord_clips::Delivery::Skipped)=>Json(json!({"data":{"state":"skipped"}})).into_response(),
        _=>conflict()
    }
}
#[derive(Deserialize)]struct Confirm{operation:String,generation:i64,channel_id:String,message_id:String}
async fn confirm(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Json(c):Json<Confirm>)->Response{
    let Some(owner)=owner(&r,&s).await else{return denied()};
    let rec=discord_clips::reconcile::Reconciler{pool:&r.pool,discord:&r.discord};
    let (Ok(channel),Ok(message))=(c.channel_id.parse::<u64>(),c.message_id.parse::<u64>()) else{return denied()};
    if channel==0||message==0{return denied()}
    match rec.confirm_sent(&r.guild,&owner,&c.operation,c.generation,channel,message).await{
       Ok(true)=>Json(json!({"data":{"confirmed":true}})).into_response(),_=>conflict()
    }
}
async fn retire_panel(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>)->Response{
    let Some(owner)=owner(&r,&s).await else{return denied()};
    let rec=discord_clips::reconcile::Reconciler{pool:&r.pool,discord:&r.discord};
    match rec.confirm_retired_panel(&r.guild,&owner).await{
        Ok(true)=>Json(json!({"data":{"confirmed":true}})).into_response(),_=>conflict()
    }
}
async fn dlq(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>)->Response{
    if owner(&r,&s).await.is_none(){return denied()}
    match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('event_id',event_id,'event_type',event_type,'attempts',attempts,'generation',lease_generation,'occurred_at',occurred_at) FROM community_clips.outbox WHERE guild_id=$1 AND dead_letter AND delivered_at IS NULL ORDER BY occurred_at LIMIT 100").bind(&r.guild).fetch_all(&r.pool).await{
      Ok(items)=>Json(json!({"data":{"items":items}})).into_response(),Err(_)=>conflict()
    }
}
#[derive(Deserialize)]struct Retry{generation:i64}
async fn retry(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Path(id):Path<Uuid>,Json(v):Json<Retry>)->Response{
    let Some(owner)=owner(&r,&s).await else{return denied()};
    let Ok(mut tx)=r.pool.begin().await else{return conflict()};
    if sqlx::query("SELECT community_clips.lock_privacy_fence()").execute(&mut *tx).await.is_err(){return conflict()}
    let allowed=sqlx::query_scalar::<_,bool>("SELECT enabled AND owner_id=$2 FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE").bind(&r.guild).bind(owner).fetch_optional(&mut *tx).await;
    if !allowed.is_ok_and(|v|v==Some(true)){return denied()}
    // Do not replay uncertain or erased events, or obsolete provider jobs.
    let res=sqlx::query("UPDATE community_clips.outbox o SET dead_letter=false,attempts=0,lease_generation=lease_generation+1,lease_until=NULL,not_before=clock_timestamp() WHERE guild_id=$1 AND event_id=$2 AND lease_generation=$3 AND dead_letter AND delivered_at IS NULL AND payload<>'{}'::jsonb AND event_type IN ('discord.announce','creator.notify','publication.public','retention.due') AND NOT EXISTS(SELECT 1 FROM community_clips.discord_effects d WHERE d.guild_id=o.guild_id AND d.event_id=o.event_id AND d.state IN ('sending','uncertain'))").bind(&r.guild).bind(id).bind(v.generation).execute(&mut *tx).await;
    if !res.is_ok_and(|v|v.rows_affected()==1){return conflict()} if tx.commit().await.is_err(){return conflict()}
    StatusCode::NO_CONTENT.into_response()
}
async fn config(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>)->Response{
 if owner(&r,&s).await.is_none(){return denied()}
 let v=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('revision',g.revision,'config',to_jsonb(d)-'guild_id','panel',to_jsonb(p)-'guild_id') FROM community_clips.guild_settings g LEFT JOIN community_clips.discord_config d USING(guild_id) LEFT JOIN community_clips.discord_panels p USING(guild_id) WHERE g.guild_id=$1").bind(&r.guild).fetch_one(&r.pool).await;
 match v{Ok(v)=>Json(json!({"data":v})).into_response(),Err(_)=>conflict()}
}
async fn uncertain(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>)->Response{
 if owner(&r,&s).await.is_none(){return denied()}
 match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('operation',operation,'generation',generation,'state',state,'updated_at',updated_at) FROM community_clips.discord_effects WHERE guild_id=$1 AND state IN ('uncertain','sending') ORDER BY updated_at LIMIT 100").bind(&r.guild).fetch_all(&r.pool).await{
  Ok(items)=>Json(json!({"data":{"items":items}})).into_response(),Err(_)=>conflict()}
}
#[derive(Deserialize)]struct Assignment{revision:u64,responsible_id:Option<a::contract::Snowflake>}
async fn assign(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Path((guild,id)):Path<(String,Uuid)>,headers:axum::http::HeaderMap,Json(v):Json<Assignment>)->Response{
 if guild!=r.guild||!r.active(){return denied()}
 let Some(key)=headers.get("Idempotency-Key").and_then(|x|x.to_str().ok()) else{return denied()};
 if let Some(id)=v.responsible_id.as_ref(){
    let Ok(m)=r.members.fresh(&guild,id.as_str()).await else{return denied()};
    let allowed=sqlx::query_scalar::<_,bool>("SELECT enabled AND (owner_id=$2 OR coalesce(moderator_role_id=ANY($3),false) OR coalesce(cutter_role_id=ANY($3),false)) FROM community_clips.guild_settings WHERE guild_id=$1").bind(&guild).bind(id.as_str()).bind(m.roles).fetch_optional(&r.pool).await;
    if !allowed.is_ok_and(|v|v==Some(true)){return denied()}
 }
 match a::editor::Editor::new(r.pool.clone()).command(&s.actor,key,a::editor::Command::Assign{project:id,revision:v.revision,responsible:v.responsible_id}).await{
  Ok(v)=>Json(json!({"data":v,"request_id":Uuid::new_v4()})).into_response(),Err(e)=>(StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),Json(e.body(Uuid::new_v4().to_string()))).into_response()
 }
}
// Incident/evidence reads remain available when the feature is disabled.
 // Authentication and the existing verified guard provide tenant, fresh membership
 // and CSRF protection. Do not return lease proofs or encrypted session evidence.
async fn publication_incidents(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>)->Response{
    if s.actor.guild_id.as_str()!=r.guild{return denied()}
    let Some(id)=s.actor.discord_user_id.as_ref() else{return denied()};
    let Ok(member)=r.members.fresh(&r.guild,id.as_str()).await else{return denied()};
    let result=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('incidents',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT i.incident_id,i.publication_id,i.reason_code,i.resolved_at,p.state,p.video_id,p.lease_generation FROM community_clips.rights_incidents i JOIN community_clips.publications p USING(guild_id,publication_id) WHERE i.guild_id=$1 AND i.resolved_at IS NULL ORDER BY i.incident_id LIMIT 100)x),'[]'::jsonb),'evidence',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,event_id,generation,video_id,observed_visibility,status,reason_code,received_at FROM community_clips.publication_evidence WHERE guild_id=$1 AND (evidence_only OR status='unknown') ORDER BY received_at DESC LIMIT 100)x),'[]'::jsonb),'quarantines',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,created_at FROM community_clips.publication_quarantines WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'takedowns',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,video_id,reason_code,visibility,created_at FROM community_clips.publication_takedowns WHERE guild_id=$1 ORDER BY created_at DESC LIMIT 100)x),'[]'::jsonb),'reviews',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT review_id,publication_id,generation,video_id,source_generation,observed_video_id,visibility,processing,requested_at,observed_at FROM community_clips.publication_reviews WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb),'policy_requests',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT publication_id,generation,action,requested_at FROM community_clips.publication_policy_requests WHERE guild_id=$1 ORDER BY requested_at DESC LIMIT 100)x),'[]'::jsonb)) FROM community_clips.guild_settings WHERE guild_id=$1 AND (owner_id=$2 OR coalesce(moderator_role_id=ANY($3),false)) AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2))")
        .bind(&r.guild).bind(id.as_str()).bind(member.roles).fetch_optional(&r.pool).await;
    match result{Ok(Some(data))=>Json(json!({"data":data})).into_response(),Ok(None)=>denied(),Err(_)=>conflict()}
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicationAction{generation:i64,action:String}
async fn publication_action(State(r):State<Runtime>,Extension(s):Extension<VerifiedSession>,Path(id):Path<Uuid>,Json(v):Json<PublicationAction>)->Response{
    if s.actor.guild_id.as_str()!=r.guild{return denied()}
    let Some(actor)=s.actor.discord_user_id.as_ref() else{return denied()};
    let Ok(member)=r.members.fresh(&r.guild,actor.as_str()).await else{return denied()};
    match a::publishing::Publisher::new(r.pool.clone()).operator_action(&s.actor.guild_id,actor.as_str(),&member.roles,id,v.generation,&v.action).await{
        Ok(data)=>Json(json!({"data":data})).into_response(),
        Err(e)=>(StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),Json(e.body(Uuid::new_v4().to_string()))).into_response()
    }
}
pub fn publication_operator_router(r:Runtime)->Router{
    Router::new().route("/community-clips/owner/publication-incidents",get(publication_incidents))
        .route("/community-clips/owner/publication-incidents/{id}/action",post(publication_action))
        .with_state(r).layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
pub fn router(r:Runtime)->Router{Router::new()
    .route("/api/community-clips/v1/guilds/{guild}/projects/{id}/responsible",post(assign))
    .route("/community-clips/owner/uncertain",get(uncertain))
    .route("/community-clips/owner/config",get(config).post(configure))
    .route("/community-clips/owner/panel",post(panel))
    .route("/community-clips/owner/reconcile",post(confirm))
    .route("/community-clips/owner/retire-panel",post(retire_panel))
    .route("/community-clips/owner/dlq",get(dlq))
    .route("/community-clips/owner/dlq/{id}/retry",post(retry))
    .with_state(r).layer(axum::middleware::from_fn(a::dashboard::verified_guard))}
