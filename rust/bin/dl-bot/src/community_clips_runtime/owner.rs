//! Explicit owner-only operations. No blind retry of uncertain Discord effects.
use super::{a, discord_clips, e, Runtime};
use a::dashboard::VerifiedSession;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use e::pg::Members as _;
use serde::Deserialize;
use serde_json::{json, Value};
use serenity::all::{Channel, ChannelId, ChannelType};
use std::sync::Arc;
use uuid::Uuid;
async fn safety_owner(r: &Runtime, s: &VerifiedSession) -> Option<String> {
    if !s.actor.member || s.actor.guild_id.as_str() != r.guild {
        return None;
    }
    let id = s.actor.discord_user_id.as_ref()?.as_str();
    let allowed=sqlx::query_scalar::<_,bool>("SELECT owner_id=$2 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2)) FROM community_clips.guild_settings WHERE guild_id=$1").bind(&r.guild).bind(id).fetch_optional(&r.pool).await.ok().flatten()?;
    allowed.then(|| id.to_owned())
}
async fn owner(r: &Runtime, s: &VerifiedSession) -> Option<String> {
    if !r.active() {
        return None;
    }
    let id = safety_owner(r, s).await?;
    let on = sqlx::query_scalar::<_, bool>(
        "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1",
    )
    .bind(&r.guild)
    .fetch_optional(&r.pool)
    .await
    .ok()
    .flatten()?;
    on.then_some(id)
}
fn denied() -> Response {
    StatusCode::FORBIDDEN.into_response()
}
fn conflict() -> Response {
    StatusCode::CONFLICT.into_response()
}
#[derive(Deserialize)]
struct Config {
    revision: i64,
    submit_channel_id: String,
    announce_channel_id: String,
    license_url: String,
    poll_hours: i32,
    max_upload_bytes: i64,
    team_channel_id: Option<String>,
}
async fn configure(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Json(c): Json<Config>,
) -> Response {
    let Some(owner) = owner(&r, &s).await else {
        return denied();
    };
    let (Ok(guild), Ok(sub), Ok(ann)) = (
        r.guild.parse::<u64>(),
        c.submit_channel_id.parse::<u64>(),
        c.announce_channel_id.parse::<u64>(),
    ) else {
        return denied();
    };
    if sub == 0
        || ann == 0
        || sub == ann
        || c.max_upload_bytes <= 0
        || !(1..=768).contains(&c.poll_hours)
        || !c.license_url.starts_with("https://")
        || c.license_url.len() > 500
        || c.license_url.chars().any(char::is_control)
    {
        return denied();
    }
    let Some(bot) = r.discord.bot_user_id_cell().get().copied() else {
        return conflict();
    };
    let Ok(Channel::Guild(sc)) = r.discord.http.get_channel(ChannelId::new(sub)).await else {
        return denied();
    };
    let Ok(Channel::Guild(ac)) = r.discord.http.get_channel(ChannelId::new(ann)).await else {
        return denied();
    };
    if sc.guild_id.get() != guild
        || ac.guild_id.get() != guild
        || sc.kind != ChannelType::Text
        || ac.kind != ChannelType::Text
        || !discord_clips::repo_bridge::panel_readonly(&sc, bot)
    {
        return denied();
    }
    let team = match c.team_channel_id.as_deref() {
        Some("") => None,
        Some(v) => {
            let Ok(id) = v.parse::<u64>() else {
                return denied();
            };
            if id == 0 || id == sub || id == ann || id.to_string() != v {
                return denied();
            }
            let Ok(Channel::Guild(tc)) = r.discord.http.get_channel(ChannelId::new(id)).await
            else {
                return denied();
            };
            if tc.guild_id.get() != guild || !discord_clips::repo_bridge::team_private(&tc) {
                return denied();
            }
            Some(v.to_owned())
        }
        None => None,
    };

    let Ok(mut tx) = r.pool.begin().await else {
        return conflict();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return conflict();
    }
    let current=sqlx::query_scalar::<_,i64>("SELECT revision FROM community_clips.guild_settings WHERE guild_id=$1 AND enabled AND owner_id=$2 FOR UPDATE").bind(&r.guild).bind(owner).fetch_optional(&mut *tx).await;
    if !current.is_ok_and(|v| v == Some(c.revision)) {
        return conflict();
    }
    let res=sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified,team_channel_id) VALUES($1,$2,$3,$4,$5,$6,true,$7) ON CONFLICT(guild_id) DO UPDATE SET submit_channel_id=EXCLUDED.submit_channel_id,announce_channel_id=EXCLUDED.announce_channel_id,license_url=EXCLUDED.license_url,poll_hours=EXCLUDED.poll_hours,max_upload_bytes=EXCLUDED.max_upload_bytes,readonly_verified=true,team_channel_id=CASE WHEN $8 THEN EXCLUDED.team_channel_id ELSE community_clips.discord_config.team_channel_id END").bind(&r.guild).bind(c.submit_channel_id).bind(c.announce_channel_id).bind(c.license_url).bind(c.poll_hours).bind(c.max_upload_bytes).bind(team).bind(c.team_channel_id.is_some()).execute(&mut *tx).await;
    if res.is_err() {
        return conflict();
    }
    if tx.commit().await.is_err() {
        return conflict();
    }
    Json(json!({"data":{"revision":c.revision+1}})).into_response()
}
#[derive(Deserialize)]
struct Panel {
    revision: u64,
}
async fn panel(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Json(p): Json<Panel>,
) -> Response {
    let Some(owner) = owner(&r, &s).await else {
        return denied();
    };
    let links = Arc::new(discord_clips::pg_authority::PgVerifiedLinks {
        pool: r.pool.clone(),
        discord: r.discord.clone(),
    });
    match discord_clips::pg_authority::handle_owner_panel(
        r.pool.clone(),
        r.discord.clone(),
        links,
        &r.guild,
        &owner,
        p.revision,
    )
    .await
    {
        Ok(discord_clips::Delivery::Done) => {
            Json(json!({"data":{"state":"confirmed"}})).into_response()
        }
        Ok(discord_clips::Delivery::Skipped) => {
            Json(json!({"data":{"state":"skipped"}})).into_response()
        }
        _ => conflict(),
    }
}
#[derive(Deserialize)]
struct Confirm {
    operation: String,
    generation: i64,
    channel_id: String,
    message_id: String,
}
async fn confirm(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Json(c): Json<Confirm>,
) -> Response {
    let Some(owner) = safety_owner(&r, &s).await else {
        return denied();
    };
    let rec = discord_clips::reconcile::Reconciler {
        pool: &r.pool,
        discord: &r.discord,
    };
    let (Ok(channel), Ok(message)) = (c.channel_id.parse::<u64>(), c.message_id.parse::<u64>())
    else {
        return denied();
    };
    if channel == 0 || message == 0 {
        return denied();
    }
    match rec
        .confirm_sent(
            &r.guild,
            &owner,
            &c.operation,
            c.generation,
            channel,
            message,
        )
        .await
    {
        Ok(true) => Json(json!({"data":{"confirmed":true}})).into_response(),
        _ => conflict(),
    }
}
async fn retire_panel(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    let Some(owner) = owner(&r, &s).await else {
        return denied();
    };
    let rec = discord_clips::reconcile::Reconciler {
        pool: &r.pool,
        discord: &r.discord,
    };
    match rec.confirm_retired_panel(&r.guild, &owner).await {
        Ok(true) => Json(json!({"data":{"confirmed":true}})).into_response(),
        _ => conflict(),
    }
}
async fn dlq(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if safety_owner(&r, &s).await.is_none() {
        return denied();
    }
    match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('event_id',event_id,'event_type',event_type,'attempts',attempts,'generation',lease_generation,'occurred_at',occurred_at) FROM community_clips.outbox WHERE guild_id=$1 AND dead_letter AND delivered_at IS NULL ORDER BY occurred_at LIMIT 100").bind(&r.guild).fetch_all(&r.pool).await{
      Ok(items)=>Json(json!({"data":{"items":items}})).into_response(),Err(_)=>conflict()
    }
}
#[derive(Deserialize)]
struct Retry {
    generation: i64,
}
async fn retry(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Path(id): Path<Uuid>,
    Json(v): Json<Retry>,
) -> Response {
    let Some(owner) = safety_owner(&r, &s).await else {
        return denied();
    };
    let Ok(mut tx) = r.pool.begin().await else {
        return conflict();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return conflict();
    }
    let allowed = sqlx::query_scalar::<_, bool>(
        "SELECT owner_id=$2 FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
    )
    .bind(&r.guild)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await;
    if !allowed.is_ok_and(|v| v == Some(true)) {
        return denied();
    }
    // Do not replay uncertain or erased events, or obsolete provider jobs.
    let res=sqlx::query("UPDATE community_clips.outbox o SET dead_letter=false,attempts=0,lease_generation=lease_generation+1,lease_until=NULL,not_before=clock_timestamp() WHERE guild_id=$1 AND event_id=$2 AND lease_generation=$3 AND dead_letter AND delivered_at IS NULL AND payload<>'{}'::jsonb AND (event_type='team.alert' OR ($4 AND EXISTS(SELECT 1 FROM community_clips.guild_settings s WHERE s.guild_id=$1 AND s.enabled) AND event_type IN ('discord.announce','creator.notify','publication.public','retention.due'))) AND NOT EXISTS(SELECT 1 FROM community_clips.discord_effects d WHERE d.guild_id=o.guild_id AND d.event_id=o.event_id AND d.state IN ('sending','uncertain'))").bind(&r.guild).bind(id).bind(v.generation).bind(r.active()).execute(&mut *tx).await;
    if !res.is_ok_and(|v| v.rows_affected() == 1) {
        return conflict();
    }
    if tx.commit().await.is_err() {
        return conflict();
    }
    StatusCode::NO_CONTENT.into_response()
}
async fn config(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if owner(&r, &s).await.is_none() {
        return denied();
    }
    let v=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('revision',g.revision,'config',to_jsonb(d)-'guild_id','panel',to_jsonb(p)-'guild_id') FROM community_clips.guild_settings g LEFT JOIN community_clips.discord_config d USING(guild_id) LEFT JOIN community_clips.discord_panels p USING(guild_id) WHERE g.guild_id=$1").bind(&r.guild).fetch_one(&r.pool).await;
    match v {
        Ok(v) => Json(json!({"data":v})).into_response(),
        Err(_) => conflict(),
    }
}
async fn uncertain(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if safety_owner(&r, &s).await.is_none() {
        return denied();
    }
    match sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('operation',operation,'generation',generation,'state',state,'updated_at',updated_at) FROM community_clips.discord_effects WHERE guild_id=$1 AND state IN ('uncertain','sending') ORDER BY updated_at LIMIT 100").bind(&r.guild).fetch_all(&r.pool).await{
  Ok(items)=>Json(json!({"data":{"items":items}})).into_response(),Err(_)=>conflict()}
}
#[derive(Deserialize)]
struct Assignment {
    revision: u64,
    responsible_id: Option<a::contract::Snowflake>,
}
async fn assign(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Path((guild, id)): Path<(String, Uuid)>,
    headers: axum::http::HeaderMap,
    Json(v): Json<Assignment>,
) -> Response {
    if guild != r.guild || !r.active() {
        return denied();
    }
    let Some(key) = headers.get("Idempotency-Key").and_then(|x| x.to_str().ok()) else {
        return denied();
    };
    if let Some(id) = v.responsible_id.as_ref() {
        let Ok(m) = r.members.fresh(&guild, id.as_str()).await else {
            return denied();
        };
        let allowed=sqlx::query_scalar::<_,bool>("SELECT enabled AND (owner_id=$2 OR coalesce(moderator_role_id=ANY($3),false) OR coalesce(cutter_role_id=ANY($3),false)) FROM community_clips.guild_settings WHERE guild_id=$1").bind(&guild).bind(id.as_str()).bind(m.roles).fetch_optional(&r.pool).await;
        if !allowed.is_ok_and(|v| v == Some(true)) {
            return denied();
        }
    }
    match a::editor::Editor::new(r.pool.clone())
        .command(
            &s.actor,
            key,
            a::editor::Command::Assign {
                project: id,
                revision: v.revision,
                responsible: v.responsible_id,
            },
        )
        .await
    {
        Ok(v) => Json(json!({"data":v,"request_id":Uuid::new_v4()})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(e.body(Uuid::new_v4().to_string())),
        )
            .into_response(),
    }
}
#[async_trait::async_trait]
impl a::publication_operator::OperatorMembers for super::Members {
    async fn fresh_roles(
        &self,
        guild: &str,
        actor: &str,
    ) -> Result<Vec<String>, a::contract::Error> {
        self.fresh(guild, actor)
            .await
            .map(|m| m.roles)
            .map_err(|e| {
                if matches!(e, e::Error::Provider) {
                    a::contract::Error::Storage
                } else {
                    a::contract::Error::Forbidden
                }
            })
    }
}
pub fn publication_operator_router(r: Runtime) -> Router {
    a::publication_operator::router(
        r.pool.clone(),
        r.guild.clone(),
        r.members.clone(),
        r.active(),
    )
}
pub fn router(r: Runtime) -> Router {
    Router::new()
        .route(
            "/api/community-clips/v1/guilds/{guild}/projects/{id}/responsible",
            post(assign),
        )
        .route("/community-clips/owner/config", get(config).post(configure))
        .route("/community-clips/owner/panel", post(panel))
        .route("/community-clips/owner/retire-panel", post(retire_panel))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}

pub fn safety_router(r: Runtime) -> Router {
    Router::new()
        .route("/community-clips/owner/uncertain", get(uncertain))
        .route("/community-clips/owner/reconcile", post(confirm))
        .route("/community-clips/owner/dlq", get(dlq))
        .route("/community-clips/owner/dlq/{id}/retry", post(retry))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
