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
async fn safety_owner_checked(r: &Runtime, s: &VerifiedSession) -> Result<Option<String>, ()> {
    if !s.actor.member || s.actor.guild_id.as_str() != r.guild {
        return Ok(None);
    }
    let Some(id) = s.actor.discord_user_id.as_ref().map(|d| d.as_str()) else {
        return Ok(None);
    };
    let allowed=sqlx::query_scalar::<_,bool>("SELECT owner_id=$2 AND NOT EXISTS(SELECT 1 FROM community_clips.erased_subjects WHERE subject_hash=community_clips.subject_hash('discord:'||$2)) FROM community_clips.guild_settings WHERE guild_id=$1").bind(&r.guild).bind(id).fetch_optional(&r.pool).await.map_err(|_| ())?;
    Ok(allowed.unwrap_or(false).then(|| id.to_owned()))
}
async fn safety_owner(r: &Runtime, s: &VerifiedSession) -> Result<String, Response> {
    match safety_owner_checked(r, s).await {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err(denied()),
        Err(()) => Err(unavailable()),
    }
}
async fn owner(r: &Runtime, s: &VerifiedSession) -> Result<String, Response> {
    if !r.active() {
        return Err(denied());
    }
    let id = safety_owner(r, s).await?;
    let on = sqlx::query_scalar::<_, bool>(
        "SELECT enabled FROM community_clips.guild_settings WHERE guild_id=$1",
    )
    .bind(&r.guild)
    .fetch_optional(&r.pool)
    .await
    .map_err(|_| unavailable())?;
    if on == Some(true) {
        Ok(id)
    } else {
        Err(denied())
    }
}
fn unavailable() -> Response {
    StatusCode::SERVICE_UNAVAILABLE.into_response()
}
fn denied() -> Response {
    StatusCode::FORBIDDEN.into_response()
}
fn conflict() -> Response {
    StatusCode::CONFLICT.into_response()
}
fn refuse(code: StatusCode, reason: &'static str) -> Response {
    (code, Json(json!({ "error": reason }))).into_response()
}
fn channel_refusal(code: StatusCode, reason: &'static str) -> Response {
    if code == StatusCode::SERVICE_UNAVAILABLE {
        refuse(code, "discord_unavailable")
    } else {
        refuse(code, reason)
    }
}
fn discord_refusal(err: discord_clips::Error) -> Response {
    use discord_clips::Error;
    match err {
        Error::Backend | Error::Retry => refuse(StatusCode::SERVICE_UNAVAILABLE, "retry_later"),
        Error::Forbidden => denied(),
        Error::Disabled => refuse(StatusCode::FORBIDDEN, "submission_not_ready"),
        Error::Uncertain => refuse(StatusCode::CONFLICT, "delivery_uncertain"),
        Error::Invalid | Error::StaleLicense => refuse(StatusCode::CONFLICT, "stale"),
    }
}
fn member_refusal(err: e::Error) -> Response {
    match err {
        e::Error::Provider | e::Error::Storage | e::Error::Busy => unavailable(),
        _ => denied(),
    }
}
async fn guild_channel(r: &Runtime, id: u64) -> Result<serenity::all::GuildChannel, StatusCode> {
    match r.discord.http.get_channel(ChannelId::new(id)).await {
        Ok(Channel::Guild(c)) => Ok(c),
        Ok(_) => Err(StatusCode::FORBIDDEN),
        Err(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(e)))
            if matches!(e.status_code.as_u16(), 403 | 404) =>
        {
            Err(StatusCode::FORBIDDEN)
        }
        Err(_) => Err(StatusCode::SERVICE_UNAVAILABLE),
    }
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
    let owner = match owner(&r, &s).await {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let (Ok(guild), Ok(sub), Ok(ann)) = (
        r.guild.parse::<u64>(),
        c.submit_channel_id.parse::<u64>(),
        c.announce_channel_id.parse::<u64>(),
    ) else {
        return refuse(StatusCode::FORBIDDEN, "invalid");
    };
    if sub == 0
        || ann == 0
        || c.max_upload_bytes <= 0
        || !(1..=768).contains(&c.poll_hours)
        || !c.license_url.starts_with("https://")
        || c.license_url.len() > 500
        || c.license_url.chars().any(char::is_control)
    {
        return refuse(StatusCode::FORBIDDEN, "invalid");
    }
    if sub == ann {
        return refuse(StatusCode::FORBIDDEN, "same_channel");
    }
    let Some(bot) = r.discord.bot_user_id_cell().get().copied() else {
        return unavailable();
    };
    let sc = match guild_channel(&r, sub).await {
        Ok(c) => c,
        Err(code) => return channel_refusal(code, "submit_channel_missing"),
    };
    let ac = match guild_channel(&r, ann).await {
        Ok(c) => c,
        Err(code) => return channel_refusal(code, "announce_channel_missing"),
    };
    if sc.guild_id.get() != guild || sc.kind != ChannelType::Text {
        return refuse(StatusCode::FORBIDDEN, "submit_channel_missing");
    }
    if ac.guild_id.get() != guild || ac.kind != ChannelType::Text {
        return refuse(StatusCode::FORBIDDEN, "announce_channel_missing");
    }
    if !discord_clips::repo_bridge::panel_readonly(&sc, bot) {
        return refuse(StatusCode::FORBIDDEN, "submit_channel_writable");
    }
    let team = match c.team_channel_id.as_deref() {
        Some("") => None,
        Some(v) => {
            let Ok(id) = v.parse::<u64>() else {
                return refuse(StatusCode::FORBIDDEN, "invalid");
            };
            if id == 0 || id.to_string() != v {
                return refuse(StatusCode::FORBIDDEN, "invalid");
            }
            if id == sub || id == ann {
                return refuse(StatusCode::FORBIDDEN, "same_channel");
            }
            let tc = match guild_channel(&r, id).await {
                Ok(c) => c,
                Err(code) => return channel_refusal(code, "team_channel_missing"),
            };
            if tc.guild_id.get() != guild {
                return refuse(StatusCode::FORBIDDEN, "team_channel_missing");
            }
            if !discord_clips::repo_bridge::team_private(&tc) {
                return refuse(StatusCode::FORBIDDEN, "team_channel_public");
            }
            Some(v.to_owned())
        }
        None => None,
    };

    let Ok(mut tx) = r.pool.begin().await else {
        return unavailable();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return unavailable();
    }
    let current=sqlx::query_scalar::<_,i64>("SELECT revision FROM community_clips.guild_settings WHERE guild_id=$1 AND enabled AND owner_id=$2 FOR UPDATE").bind(&r.guild).bind(owner).fetch_optional(&mut *tx).await;
    match current {
        Ok(Some(v)) if v == c.revision => {}
        Ok(_) => return conflict(),
        Err(_) => return unavailable(),
    }
    let res=sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified,team_channel_id) VALUES($1,$2,$3,$4,$5,$6,true,$7) ON CONFLICT(guild_id) DO UPDATE SET submit_channel_id=EXCLUDED.submit_channel_id,announce_channel_id=EXCLUDED.announce_channel_id,license_url=EXCLUDED.license_url,poll_hours=EXCLUDED.poll_hours,max_upload_bytes=EXCLUDED.max_upload_bytes,readonly_verified=true,team_channel_id=CASE WHEN $8 THEN EXCLUDED.team_channel_id ELSE community_clips.discord_config.team_channel_id END").bind(&r.guild).bind(c.submit_channel_id).bind(c.announce_channel_id).bind(c.license_url).bind(c.poll_hours).bind(c.max_upload_bytes).bind(team).bind(c.team_channel_id.is_some()).execute(&mut *tx).await;
    if res.is_err() {
        return unavailable();
    }
    if tx.commit().await.is_err() {
        return unavailable();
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
    let owner = match owner(&r, &s).await {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let links = Arc::new(discord_clips::pg_authority::PgVerifiedLinks {
        pool: r.pool.clone(),
        discord: r.discord.clone(),
    });
    use discord_clips::dispatch_adapter::SettingsPort as _;
    let web_ready = match discord_clips::pg_authority::PgSettings(r.pool.clone())
        .web_submission_ready(&r.guild)
        .await
    {
        Ok(v) => v,
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    match discord_clips::pg_authority::handle_owner_panel_mode(
        r.pool.clone(),
        r.discord.clone(),
        links,
        &r.guild,
        &owner,
        p.revision,
        web_ready,
    )
    .await
    {
        Ok(discord_clips::Delivery::Done) => {
            Json(json!({"data":{"state":"confirmed"}})).into_response()
        }
        Ok(discord_clips::Delivery::Skipped) => {
            Json(json!({"data":{"state":"skipped"}})).into_response()
        }
        Ok(discord_clips::Delivery::Retry) => {
            refuse(StatusCode::SERVICE_UNAVAILABLE, "retry_later")
        }
        Ok(discord_clips::Delivery::NeedsReconcile) => {
            refuse(StatusCode::CONFLICT, "delivery_uncertain")
        }
        Err(err) => discord_refusal(err),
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
    let owner = match safety_owner(&r, &s).await {
        Ok(id) => id,
        Err(refusal) => return refusal,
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
        Ok(false) => refuse(StatusCode::CONFLICT, "stale"),
        Err(err) => discord_refusal(err),
    }
}
async fn retire_panel(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    let owner = match owner(&r, &s).await {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let rec = discord_clips::reconcile::Reconciler {
        pool: &r.pool,
        discord: &r.discord,
    };
    match rec.confirm_retired_panel(&r.guild, &owner).await {
        Ok(true) => Json(json!({"data":{"confirmed":true}})).into_response(),
        Ok(false) => refuse(StatusCode::CONFLICT, "stale"),
        Err(err) => discord_refusal(err),
    }
}
async fn dlq(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if let Err(refusal) = safety_owner(&r, &s).await {
        return refusal;
    }
    match dlq_items(&r).await {
        Ok(page) => Json(json!({"data":page.json()})).into_response(),
        Err(_) => unavailable(),
    }
}
const LIST_LIMIT: usize = 100;
pub(super) struct Capped {
    items: Vec<Value>,
    more: bool,
}
impl Capped {
    pub(super) fn new(mut items: Vec<Value>, limit: usize) -> Self {
        let more = items.len() > limit;
        items.truncate(limit);
        Self { items, more }
    }
    pub(super) fn json(self) -> Value {
        json!({"items": self.items, "more": self.more})
    }
}
async fn dlq_items(r: &Runtime) -> Result<Capped, sqlx::Error> {
    sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('event_id',event_id,'event_type',event_type,'attempts',attempts,'generation',lease_generation,'occurred_at',occurred_at) FROM community_clips.outbox WHERE guild_id=$1 AND dead_letter AND delivered_at IS NULL ORDER BY occurred_at LIMIT $2").bind(&r.guild).bind(LIST_LIMIT as i64 + 1).fetch_all(&r.pool).await.map(|v| Capped::new(v, LIST_LIMIT))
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
    let owner = match safety_owner(&r, &s).await {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let Ok(mut tx) = r.pool.begin().await else {
        return unavailable();
    };
    if sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return unavailable();
    }
    let allowed = sqlx::query_scalar::<_, bool>(
        "SELECT owner_id=$2 FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
    )
    .bind(&r.guild)
    .bind(owner)
    .fetch_optional(&mut *tx)
    .await;
    match allowed {
        Ok(Some(true)) => {}
        Ok(_) => return denied(),
        Err(_) => return unavailable(),
    }
    let res=sqlx::query("UPDATE community_clips.outbox o SET dead_letter=false,attempts=0,lease_generation=lease_generation+1,lease_until=NULL,not_before=clock_timestamp() WHERE guild_id=$1 AND event_id=$2 AND lease_generation=$3 AND dead_letter AND delivered_at IS NULL AND payload<>'{}'::jsonb AND $4 AND EXISTS(SELECT 1 FROM community_clips.guild_settings s WHERE s.guild_id=$1 AND s.enabled) AND event_type IN ('team.alert','discord.announce','creator.notify','publication.public','retention.due') AND NOT EXISTS(SELECT 1 FROM community_clips.discord_effects d WHERE d.guild_id=o.guild_id AND d.event_id=o.event_id AND d.state IN ('sending','uncertain'))").bind(&r.guild).bind(id).bind(v.generation).bind(r.active()).execute(&mut *tx).await;
    match res {
        Ok(v) if v.rows_affected() == 1 => {}
        Ok(_) => return conflict(),
        Err(_) => return unavailable(),
    }
    if tx.commit().await.is_err() {
        return unavailable();
    }
    StatusCode::NO_CONTENT.into_response()
}
async fn config(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if let Err(refusal) = safety_owner(&r, &s).await {
        return refusal;
    }
    match config_data(&r).await {
        Ok(v) => Json(json!({"data":v})).into_response(),
        Err(_) => unavailable(),
    }
}
async fn config_data(r: &Runtime) -> Result<Value, sqlx::Error> {
    config_view(&r.pool, &r.guild).await
}
async fn config_view(pool: &sqlx::PgPool, guild: &str) -> Result<Value, sqlx::Error> {
    let (mut v, state, body, other_pending)=sqlx::query_as::<_,(Value,Option<String>,Option<Value>,bool)>("SELECT jsonb_build_object('revision',g.revision,'config',to_jsonb(d)-'guild_id','panel',to_jsonb(p)-'guild_id'),e.state,e.expected_body,EXISTS(SELECT 1 FROM community_clips.discord_effects o WHERE o.guild_id=g.guild_id AND o.operation LIKE 'panel:%' AND o.operation IS DISTINCT FROM e.operation AND o.state IN ('sending','uncertain')) FROM community_clips.guild_settings g LEFT JOIN community_clips.discord_config d USING(guild_id) LEFT JOIN community_clips.discord_panels p USING(guild_id) LEFT JOIN community_clips.discord_effects e ON e.guild_id=g.guild_id AND e.operation='panel:'||p.config_revision WHERE g.guild_id=$1").bind(guild).fetch_one(pool).await?;
    let current = panel_current(&v, state.as_deref(), body.as_ref(), other_pending);
    v["panel_current"] = current.map_or(Value::Null, Value::Bool);
    Ok(v)
}
fn panel_current(
    v: &Value,
    state: Option<&str>,
    body: Option<&Value>,
    other_pending: bool,
) -> Option<bool> {
    if other_pending || state != Some("sent") {
        return None;
    }
    let body = body?;
    let channel = v["panel"]["channel_id"].as_str()?;
    let license = v["config"]["license_url"].as_str()?;
    let submit = v["config"]["submit_channel_id"].as_str();
    Some(submit == Some(channel) && *body == discord_clips::website_panel_body(license))
}
async fn uncertain(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if let Err(refusal) = safety_owner(&r, &s).await {
        return refusal;
    }
    match uncertain_items(&r).await {
        Ok(page) => Json(json!({"data":page.json()})).into_response(),
        Err(_) => unavailable(),
    }
}
async fn uncertain_items(r: &Runtime) -> Result<Capped, sqlx::Error> {
    sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('operation',operation,'generation',generation,'state',state,'updated_at',updated_at) FROM community_clips.discord_effects WHERE guild_id=$1 AND state IN ('uncertain','sending') ORDER BY updated_at LIMIT $2").bind(&r.guild).bind(LIST_LIMIT as i64 + 1).fetch_all(&r.pool).await.map(|v| Capped::new(v, LIST_LIMIT))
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
        let m = match r.members.fresh(&guild, id.as_str()).await {
            Ok(m) => m,
            Err(err) => return member_refusal(err),
        };
        use a::store::delta_web_permissions::{check_subject, Action};
        let Ok(mut tx) = r.pool.begin().await else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        if sqlx::query("SELECT community_clips.lock_privacy_read_fence()")
            .execute(&mut *tx)
            .await
            .is_err()
        {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        match sqlx::query_scalar::<_, String>(
            "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR SHARE",
        )
        .bind(&guild)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(Some(_)) => {}
            Ok(None) => return StatusCode::NOT_FOUND.into_response(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
        if let Err(err) = check_subject(&mut tx, &guild, id.as_str(), &m.roles, Action::Read).await
        {
            return permission_error(err);
        }
        if tx.commit().await.is_err() {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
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
                if matches!(e, e::Error::Provider | e::Error::Storage | e::Error::Busy) {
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionEntry {
    role_id: String,
    action: a::store::delta_web_permissions::Action,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PermissionChange {
    revision: i64,
    permissions: Vec<PermissionEntry>,
}
fn permission_error(e: a::contract::Error) -> Response {
    (
        StatusCode::from_u16(e.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
        Json(e.body(Uuid::new_v4().to_string())),
    )
        .into_response()
}
async fn permission_tx(
    r: &Runtime,
    s: &VerifiedSession,
    write: bool,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, a::contract::Error> {
    use a::{
        contract::Error,
        store::delta_web_permissions::{check_subject, Action},
    };
    if !s.actor.member || s.actor.guild_id.as_str() != r.guild {
        return Err(Error::Forbidden);
    }
    let id = s
        .actor
        .discord_user_id
        .as_ref()
        .ok_or(Error::Unauthenticated)?
        .as_str();
    let m = r.members.fresh(&r.guild, id).await.map_err(|e| {
        if matches!(e, e::Error::Provider | e::Error::Storage | e::Error::Busy) {
            Error::Storage
        } else {
            Error::Forbidden
        }
    })?;
    let mut tx = r.pool.begin().await.map_err(|_| Error::Storage)?;
    if write {
        sqlx::query("SELECT community_clips.lock_privacy_fence()")
            .execute(&mut *tx)
            .await
            .map_err(|_| Error::Storage)?;
    }
    let settings = if write {
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE"
    } else {
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1"
    };
    sqlx::query(settings)
        .bind(&r.guild)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| Error::Storage)?
        .ok_or(Error::NotFound)?;
    check_subject(&mut tx, &r.guild, id, &m.roles, Action::RolesManage).await?;
    Ok(tx)
}
async fn permissions(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
) -> Response {
    match permissions_data(&r, &s).await {
        Ok(data) => Json(json!({"data":data})).into_response(),
        Err(e) => permission_error(e),
    }
}
async fn permissions_data(r: &Runtime, s: &VerifiedSession) -> Result<Value, a::contract::Error> {
    use a::contract::Error;
    let mut tx = permission_tx(r, s, false).await?;
    let data = sqlx::query_scalar::<_, Value>("SELECT jsonb_build_object('revision',coalesce((SELECT revision FROM community_clips.web_permission_policy WHERE guild_id=$1),0),'permissions',coalesce((SELECT jsonb_agg(jsonb_build_object('role_id',role_id,'action',action) ORDER BY role_id,action) FROM community_clips.web_role_permissions WHERE guild_id=$1),'[]'::jsonb))")
        .bind(&r.guild).fetch_one(&mut *tx).await.map_err(|_| Error::Storage)?;
    tx.commit().await.map_err(|_| Error::Storage)?;
    Ok(data)
}
fn section<T>(
    result: Result<T, ()>,
    empty: impl FnOnce(&T) -> bool,
    value: impl FnOnce(T) -> Value,
) -> Value {
    match result {
        Ok(v) if empty(&v) => json!({"state":"empty","data":value(v)}),
        Ok(v) => json!({"state":"ok","data":value(v)}),
        Err(()) => json!({"state":"error"}),
    }
}
fn list_section(result: Result<Capped, sqlx::Error>) -> Value {
    section(
        result.map_err(|_| ()),
        |page| page.items.is_empty(),
        Capped::json,
    )
}
async fn when<T>(on: bool, f: impl std::future::Future<Output = T>) -> Option<T> {
    if on {
        Some(f.await)
    } else {
        None
    }
}
fn owner_section<T>(
    owner: Result<bool, ()>,
    result: Option<T>,
    ok: impl FnOnce(T) -> Value,
) -> Value {
    match (owner, result) {
        (Err(()), _) => json!({"state":"error"}),
        (Ok(_), Some(v)) => ok(v),
        (Ok(_), None) => json!({"state":"forbidden"}),
    }
}
async fn overview(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    use a::contract::Error;
    let owner = safety_owner_checked(&r, &s).await.map(|o| o.is_some());
    let on = owner == Ok(true);
    let (config, uncertain, dlq, permissions) = tokio::join!(
        when(on, config_data(&r)),
        when(on, uncertain_items(&r)),
        when(on, dlq_items(&r)),
        permissions_data(&r, &s),
    );
    let transient = owner.is_err() || matches!(permissions, Err(Error::Storage));
    if !on && permissions.is_err() {
        return if transient {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        } else {
            denied()
        };
    }
    let config = owner_section(owner, config, |r| {
        section(r.map_err(|_| ()), |_| false, |v| v)
    });
    let uncertain = owner_section(owner, uncertain, list_section);
    let dlq = owner_section(owner, dlq, list_section);
    let permissions = match permissions {
        Err(Error::Storage) => json!({"state":"error"}),
        Err(_) => json!({"state":"forbidden"}),
        ok => section(
            ok.map_err(|_| ()),
            |v| {
                v.get("permissions")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
            },
            |v| v,
        ),
    };
    Json(json!({"data":{
        "config": config,
        "uncertain": uncertain,
        "dlq": dlq,
        "permissions": permissions,
    }}))
    .into_response()
}
async fn replace_permissions(
    State(r): State<Runtime>,
    Extension(s): Extension<VerifiedSession>,
    Json(v): Json<PermissionChange>,
) -> Response {
    use a::contract::Error;
    if let Err(refusal) = safety_owner(&r, &s).await {
        return refusal;
    }
    if v.revision < 0 || v.permissions.len() > 256 {
        return permission_error(Error::Invalid);
    }
    let Ok(guild) = r.guild.parse::<u64>() else {
        return denied();
    };
    if guild == 0 {
        return denied();
    }
    let actual = match r
        .discord
        .http
        .get_guild_roles(serenity::all::GuildId::new(guild))
        .await
    {
        Ok(roles) => roles,
        Err(err) => {
            tracing::warn!(error = %err, "CCS permission save: guild roles unavailable");
            return permission_error(Error::Storage);
        }
    };
    let mut mapping = std::collections::BTreeSet::new();
    for entry in v.permissions {
        if entry.action.owner_only()
            || entry.role_id == r.guild
            || !actual
                .iter()
                .any(|role| role.id.get().to_string() == entry.role_id)
            || !mapping.insert((entry.role_id, entry.action.as_str()))
        {
            return permission_error(Error::Invalid);
        }
    }
    let mut tx = match permission_tx(&r, &s, true).await {
        Ok(tx) => tx,
        Err(e) => return permission_error(e),
    };
    let result: Result<i64, Error> = async {
        sqlx::query("INSERT INTO community_clips.web_permission_policy(guild_id) VALUES($1) ON CONFLICT DO NOTHING")
            .bind(&r.guild).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        let current: i64 = sqlx::query_scalar("SELECT revision FROM community_clips.web_permission_policy WHERE guild_id=$1 FOR UPDATE")
            .bind(&r.guild).fetch_one(&mut *tx).await.map_err(|_| Error::Storage)?;
        if current != v.revision { return Err(Error::Conflict(u64::try_from(current).map_err(|_|Error::Storage)?)); }
        let next = current.checked_add(1).ok_or(Error::Invalid)?;
        let previous: Value = sqlx::query_scalar("SELECT coalesce(jsonb_agg(jsonb_build_object('role_id',role_id,'action',action) ORDER BY role_id,action),'[]'::jsonb) FROM community_clips.web_role_permissions WHERE guild_id=$1")
            .bind(&r.guild).fetch_one(&mut *tx).await.map_err(|_| Error::Storage)?;
        sqlx::query("DELETE FROM community_clips.web_role_permissions WHERE guild_id=$1")
            .bind(&r.guild).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        for (role, action) in &mapping {
            sqlx::query("INSERT INTO community_clips.web_role_permissions(guild_id,role_id,action) VALUES($1,$2,$3)")
                .bind(&r.guild).bind(role).bind(action).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        }
        let current_json = Value::Array(mapping.iter().map(|(role, action)|json!({"role_id":role,"action":action})).collect());
        sqlx::query("INSERT INTO community_clips.web_permission_audit(guild_id,revision,previous_mapping,current_mapping) VALUES($1,$2,$3,$4)")
            .bind(&r.guild).bind(next).bind(previous).bind(current_json).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        sqlx::query("UPDATE community_clips.web_permission_policy SET revision=$2 WHERE guild_id=$1")
            .bind(&r.guild).bind(next).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        sqlx::query("UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id=$1")
            .bind(&r.guild).execute(&mut *tx).await.map_err(|_| Error::Storage)?;
        Ok(next)
    }.await;
    match result {
        Ok(revision) if tx.commit().await.is_ok() => {
            Json(json!({"data":{"revision":revision}})).into_response()
        }
        Ok(_) => permission_error(Error::Storage),
        Err(e) => permission_error(e),
    }
}

async fn directory(State(r): State<Runtime>, Extension(s): Extension<VerifiedSession>) -> Response {
    if let Err(refusal) = safety_owner(&r, &s).await {
        return refusal;
    }
    let (Ok(guild), Some(bot)) = (
        r.guild.parse::<u64>(),
        r.discord.bot_user_id_cell().get().copied(),
    ) else {
        return unavailable();
    };
    let id = serenity::all::GuildId::new(guild);
    let (Ok(channels), Ok(roles)) = tokio::join!(
        r.discord.http.get_channels(id),
        r.discord.http.get_guild_roles(id),
    ) else {
        return unavailable();
    };
    let mut channels: Vec<_> = channels
        .iter()
        .filter(|c| c.kind == ChannelType::Text)
        .collect();
    channels.sort_by_key(|c| (c.position, c.id.get()));
    let channels: Vec<Value> = channels
        .into_iter()
        .map(|c| {
            json!({
                "id": c.id.get().to_string(),
                "name": c.name,
                "panel": discord_clips::repo_bridge::panel_readonly(c, bot),
                "team": discord_clips::repo_bridge::team_private(c),
            })
        })
        .collect();
    let mut roles: Vec<_> = roles.iter().filter(|role| role.id.get() != guild).collect();
    roles.sort_by_key(|x| std::cmp::Reverse(x.position));
    let roles: Vec<Value> = roles
        .into_iter()
        .map(|role| json!({"id": role.id.get().to_string(), "name": role.name}))
        .collect();
    Json(json!({"data": {"channels": channels, "roles": roles}})).into_response()
}
pub fn safety_router(r: Runtime) -> Router {
    Router::new()
        .route(
            "/community-clips/owner/permissions",
            get(permissions).post(replace_permissions),
        )
        .route("/community-clips/owner/overview", get(overview))
        .route("/community-clips/owner/uncertain", get(uncertain))
        .route("/community-clips/owner/directory", get(directory))
        .route("/community-clips/owner/reconcile", post(confirm))
        .route("/community-clips/owner/dlq", get(dlq))
        .route("/community-clips/owner/dlq/{id}/retry", post(retry))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(license: &str, panel_channel: &str) -> Value {
        json!({"config":{"license_url":license,"submit_channel_id":"11"},"panel":{"channel_id":panel_channel}})
    }

    #[test]
    fn panel_current_matrix() {
        let url = "https://example.org/a";
        let body = discord_clips::website_panel_body(url);
        let other = discord_clips::website_panel_body("https://example.org/b");
        assert_eq!(
            panel_current(&view(url, "11"), Some("sent"), Some(&body), false),
            Some(true)
        );
        assert_eq!(
            panel_current(&view(url, "11"), Some("sent"), Some(&other), false),
            Some(false)
        );
        assert_eq!(
            panel_current(&view(url, "12"), Some("sent"), Some(&body), false),
            Some(false)
        );
        assert_eq!(
            panel_current(&view(url, "11"), Some("sent"), Some(&body), true),
            None
        );
        assert_eq!(
            panel_current(&view(url, "11"), Some("uncertain"), Some(&body), false),
            None
        );
        assert_eq!(panel_current(&view(url, "11"), None, None, false), None);
        assert_eq!(
            panel_current(
                &json!({"config":{"license_url":url},"panel":null}),
                Some("sent"),
                Some(&body),
                false
            ),
            None
        );
    }
}
#[cfg(test)]
mod config_db_tests {
    use super::*;

    async fn panel_effect(pool: &sqlx::PgPool, revision: i64, state: &str, body: &Value) {
        let message = (state == "sent").then_some("77");
        sqlx::query("INSERT INTO community_clips.discord_effects(guild_id,operation,target,fingerprint,expected_body,state,lease_until,config_revision,message_id) VALUES('123','panel:'||$1::text,'11','\\x00',$2,$3,clock_timestamp(),$1,$4)")
            .bind(revision)
            .bind(body)
            .bind(state)
            .bind(message)
            .execute(pool)
            .await
            .expect("panel effect");
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN; run via test-db-run"]
    async fn panel_stays_current_after_permission_change_until_another_panel_is_pending() {
        let db = dl_central_db::test_pool().await.expect("test db");
        let pool = db.pool();
        let url = "https://example.org/lizenz";
        sqlx::query(
            "INSERT INTO community_clips.guild_settings(guild_id,owner_id) VALUES('123','42')",
        )
        .execute(pool)
        .await
        .expect("settings");
        sqlx::query("INSERT INTO community_clips.discord_config(guild_id,submit_channel_id,announce_channel_id,license_url,poll_hours,max_upload_bytes,readonly_verified) VALUES('123','11','12',$1,24,1000,true)")
            .bind(url)
            .execute(pool)
            .await
            .expect("config");
        let published: i64 = sqlx::query_scalar(
            "SELECT revision FROM community_clips.guild_settings WHERE guild_id='123'",
        )
        .fetch_one(pool)
        .await
        .expect("revision");
        sqlx::query("INSERT INTO community_clips.discord_panels(guild_id,channel_id,message_id,config_revision) VALUES('123','11','77',$1)")
            .bind(published)
            .execute(pool)
            .await
            .expect("panel");
        let body = discord_clips::website_panel_body(url);
        panel_effect(pool, published, "sent", &body).await;
        assert_eq!(
            config_view(pool, "123").await.expect("view")["panel_current"],
            json!(true)
        );
        sqlx::query("INSERT INTO community_clips.web_permission_policy(guild_id,revision) VALUES('123',1) ON CONFLICT(guild_id) DO UPDATE SET revision=community_clips.web_permission_policy.revision+1")
            .execute(pool)
            .await
            .expect("policy");
        sqlx::query(
            "UPDATE community_clips.guild_settings SET revision=revision+1 WHERE guild_id='123'",
        )
        .execute(pool)
        .await
        .expect("bump");
        assert_eq!(
            config_view(pool, "123").await.expect("view")["panel_current"],
            json!(true)
        );
        panel_effect(pool, published + 1, "uncertain", &body).await;
        assert_eq!(
            config_view(pool, "123").await.expect("view")["panel_current"],
            Value::Null
        );
    }
}
