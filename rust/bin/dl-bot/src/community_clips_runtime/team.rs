use super::{a, e, Runtime};
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

async fn authorized(
    r: &Runtime,
    s: &a::dashboard::VerifiedSession,
    write: bool,
) -> Result<Transaction<'static, Postgres>, StatusCode> {
    if !s.actor.member || s.actor.guild_id.as_str() != r.guild {
        return Err(StatusCode::FORBIDDEN);
    }
    let mut tx = r
        .pool
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    sqlx::query(if write {
        "SELECT community_clips.lock_privacy_fence()"
    } else {
        "SELECT community_clips.lock_privacy_read_fence()"
    })
    .execute(&mut *tx)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let lock = if write {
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
    use a::store::delta_web_permissions::{check_actor, Action};
    check_actor(
        &mut tx,
        &r.guild,
        &s.actor,
        if write {
            Action::TeamAck
        } else {
            Action::TeamRead
        },
    )
    .await
    .map_err(|e| match e {
        a::contract::Error::Storage => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::FORBIDDEN,
    })?;
    Ok(tx)
}
async fn storage(r: &Runtime) -> e::Result<Value> {
    let store = r.worker.store.clone();
    let g = r.guild.clone();
    e::pg::spawn_blocking_scoped(move || store.storage_health(&g))
        .await
        .map_err(|_| e::Error::Storage)?
}
async fn inbox(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    let mut tx = match authorized(&r, &s, false).await {
        Ok(v) => v,
        Err(v) => return v.into_response(),
    };
    let result=sqlx::query_scalar::<_,Value>("SELECT jsonb_build_object('alerts',coalesce((SELECT jsonb_agg(to_jsonb(x)) FROM (SELECT a.alert_id,a.kind,a.subject_id,a.revision,a.created_at,a.acknowledged_at,h.code,CASE WHEN d.state IN ('sending','uncertain') THEN 'uncertain' WHEN d.state='sent' THEN 'sent' WHEN o.dead_letter THEN 'dead_letter' WHEN o.delivered_at IS NOT NULL THEN 'completed' ELSE 'pending' END AS delivery FROM community_clips.team_alerts a LEFT JOIN community_clips.outbox o ON (o.guild_id,o.event_id)=(a.guild_id,a.alert_id) LEFT JOIN community_clips.discord_effects d ON d.guild_id=a.guild_id AND d.operation='team:'||a.alert_id::text LEFT JOIN community_clips.health_episodes h ON (h.guild_id,h.episode_id)=(a.guild_id,a.subject_id) WHERE a.guild_id=$1 ORDER BY (a.acknowledged_at IS NOT NULL),a.created_at DESC,a.alert_id LIMIT 100)x),'[]'::jsonb),'health',community_clips.operational_health($1),'active_issues',coalesce((SELECT jsonb_agg(code ORDER BY code) FROM community_clips.health_episodes WHERE guild_id=$1 AND active),'[]'::jsonb))")
        .bind(&r.guild).fetch_one(&mut *tx).await;
    let Ok(mut data) = result else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let can_ack = match a::store::delta_web_permissions::check_actor(
        &mut tx,
        &r.guild,
        &s.actor,
        a::store::delta_web_permissions::Action::TeamAck,
    )
    .await
    {
        Ok(_) => true,
        Err(a::contract::Error::Storage) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(_) => false,
    };
    data["can_ack"] = json!(can_ack);
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    data["storage"] = storage(&r)
        .await
        .unwrap_or_else(|_| json!({"unavailable":true}));
    Json(json!({"data":data})).into_response()
}
async fn ack(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
    Path(id): Path<Uuid>,
) -> Response {
    let mut tx = match authorized(&r, &s, true).await {
        Ok(v) => v,
        Err(v) => return v.into_response(),
    };
    let changed=sqlx::query("UPDATE community_clips.team_alerts SET acknowledged_at=clock_timestamp() WHERE guild_id=$1 AND alert_id=$2 AND acknowledged_at IS NULL").bind(&r.guild).bind(id).execute(&mut *tx).await;
    match changed{
        Ok(v) if v.rows_affected()==1=>{
            if sqlx::query("INSERT INTO community_clips.audit(guild_id,audit_id,actor_id,action,subject_id) VALUES($1,$2,$3,'team_alert.ack',$4)").bind(&r.guild).bind(Uuid::new_v4()).bind(s.actor.actor_id.as_str()).bind(id).execute(&mut *tx).await.is_err(){return StatusCode::SERVICE_UNAVAILABLE.into_response()}
        }
        Ok(_)=>{
            let found=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM community_clips.team_alerts WHERE guild_id=$1 AND alert_id=$2 AND acknowledged_at IS NOT NULL)").bind(&r.guild).bind(id).fetch_one(&mut *tx).await;
            match found{Ok(true)=>{},Ok(false)=>return StatusCode::NOT_FOUND.into_response(),Err(_)=>return StatusCode::SERVICE_UNAVAILABLE.into_response()}
        }
        Err(_)=>return StatusCode::SERVICE_UNAVAILABLE.into_response()
    }
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    StatusCode::NO_CONTENT.into_response()
}
const PAGE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";
async fn page(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    let tx = match authorized(&r, &s, false).await {
        Ok(v) => v,
        Err(v) => return v.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (axum::http::header::CONTENT_SECURITY_POLICY, PAGE_CSP),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        include_str!("../../../../../service/static/community-clips/team.html")
            .replace("{{guild}}", &r.guild),
    )
        .into_response()
}
async fn style(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    let tx = match authorized(&r, &s, false).await {
        Ok(v) => v,
        Err(v) => return v.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("../../../../../service/static/community-clips/studio.css"),
    )
        .into_response()
}
async fn studio_home(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    if !s.actor.member || s.actor.guild_id.as_str() != r.guild {
        return StatusCode::FORBIDDEN.into_response();
    }
    axum::response::Redirect::to(&format!("/community-clips/{}/", r.guild)).into_response()
}
async fn script(
    State(r): State<Runtime>,
    Extension(s): Extension<a::dashboard::VerifiedSession>,
) -> Response {
    let tx = match authorized(&r, &s, false).await {
        Ok(v) => v,
        Err(v) => return v.into_response(),
    };
    if tx.commit().await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        include_str!("../../../../../service/static/community-clips/team.mjs"),
    )
        .into_response()
}
pub fn router(r: Runtime) -> Router {
    Router::new()
        .route("/community-clips/team/", get(page))
        .route("/community-clips/team/team.mjs", get(script))
        .route("/community-clips/team/studio.css", get(style))
        .route("/community-clips/studio/", get(studio_home))
        .route("/community-clips/team/inbox", get(inbox))
        .route("/community-clips/team/inbox/{id}/ack", post(ack))
        .with_state(r)
        .layer(axum::middleware::from_fn(a::dashboard::verified_guard))
}
pub async fn monitor(r: &Runtime) -> Result<(), sqlx::Error> {
    let local = storage(r).await.ok();
    let mut tx = r.pool.begin().await?;
    sqlx::query("SELECT community_clips.lock_privacy_fence()")
        .execute(&mut *tx)
        .await?;
    let found = sqlx::query(
        "SELECT guild_id FROM community_clips.guild_settings WHERE guild_id=$1 FOR UPDATE",
    )
    .bind(&r.guild)
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Ok(());
    }
    let health: Value = sqlx::query_scalar("SELECT community_clips.operational_health($1)")
        .bind(&r.guild)
        .fetch_one(&mut *tx)
        .await?;
    let count = |key: &str| health[key].as_u64().unwrap_or(0) > 0;
    let budget = local.as_ref().is_some_and(|v| {
        let n = |key: &str| {
            v[key]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
        };
        let over =
            |used: u64, budget: u64| budget == 0 || u128::from(used) * 10 >= u128::from(budget) * 9;
        over(n("guild_reserved_bytes"), n("guild_budget_bytes"))
            || over(n("global_reserved_bytes"), n("global_budget_bytes"))
            || n("filesystem_available_bytes") < r.worker.store.max_upload()
    });
    let problems = [
        ("dead_letters", count("dead_letters")),
        ("rights_incidents", count("rights_incidents")),
        ("uncertain", count("uncertain")),
        ("rights_gate", count("rights_gate")),
        ("visibility", count("visibility")),
        ("storage_budget", budget),
        ("storage_unavailable", local.is_none()),
        (
            "scan_unavailable",
            !local
                .as_ref()
                .is_some_and(|v| v["scanner_available"].as_bool() == Some(true)),
        ),
        (
            "unscanned_media",
            local
                .as_ref()
                .is_some_and(|v| v["unscanned_refs"].as_u64().unwrap_or(0) > 0),
        ),
        (
            "quarantined_media",
            local
                .as_ref()
                .is_some_and(|v| v["quarantined_content_count"].as_u64().unwrap_or(0) > 0),
        ),
    ];
    for (code, problem) in problems {
        sqlx::query("SELECT community_clips.health_episode($1,$2,$3)")
            .bind(&r.guild)
            .bind(code)
            .bind(problem)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}
