use std::collections::HashSet;
use std::num::TryFromIntError;
use std::time::Duration;

use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tokio::time::Instant;

use dl_central_db::scrim_runtime::{
    require_local_scrim_write_in_transaction, ScrimRuntimeGateError,
};

pub const GC_CREATE_CUSTOM_LOBBY: &str = "GC_CREATE_CUSTOM_LOBBY";
pub const GC_LOBBY_INVITE_PLAYER: &str = "GC_LOBBY_INVITE_PLAYER";
pub const GC_LOBBY_SET_SPECTATOR: &str = "GC_LOBBY_SET_SPECTATOR";
pub const GC_LOBBY_LEAVE: &str = "GC_LOBBY_LEAVE";
pub const GC_GET_MATCH_RESULT: &str = "GC_GET_MATCH_RESULT";

pub const STATE_LOBBY_REQUESTED: &str = "start_requested";
pub const STATE_CARD_REQUESTED: &str = "card_requested";
const STATE_LOBBY_CREATED: &str = "lobby_created";
const STATE_INVITED: &str = "invited";
const STATE_SPECTATOR: &str = "spectator";
const STATE_LOBBY_OPEN: &str = "lobby_open";
const STATE_FINISHED: &str = "finished";
const REQUESTABLE_STATES: &[&str] = &[
    "",
    "draft",
    "card_posted",
    "card_post_failed",
    "start_failed",
];
const CREATING_STATES: &[&str] = &[
    STATE_LOBBY_REQUESTED,
    "starting",
    STATE_LOBBY_CREATED,
    STATE_INVITED,
    STATE_SPECTATOR,
];
const OPEN_STATES: &[&str] = &[
    STATE_LOBBY_OPEN,
    "lobby_posting",
    "lobby_posted",
    "lobby_post_failed",
];

const CREATE_LOBBY_TIMEOUT: Duration = Duration::from_secs(45);
const INVITE_TIMEOUT: Duration = Duration::from_secs(30);
const LATE_CREATE_GRACE: Duration = Duration::from_secs(60);
const SET_SPECTATOR_TIMEOUT: Duration = Duration::from_secs(20);
const RESULT_TIMEOUT: Duration = Duration::from_secs(45);
const LEAVE_TIMEOUT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, thiserror::Error)]
pub enum ScrimMatchErr {
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error("Scrim-Match fehlt: id {0}")]
    MissingMatch(i64),
    #[error("Scrim-Match {match_id} fehlt {field}")]
    MissingMatchTeam { match_id: i64, field: &'static str },
    #[error("Scrim-ID {label}={value} passt nicht in PostgreSQL int4")]
    IdOutOfRange {
        label: &'static str,
        value: i64,
        source: TryFromIntError,
    },
    #[error("Steam task {0} fehlt")]
    SteamTaskMissing(i64),
    #[error("Steam task {task_id} fehlgeschlagen: {error}")]
    SteamTaskFailed { task_id: i64, error: String },
    #[error("Steam task {task_id} Timeout nach {timeout_secs}s")]
    SteamTaskTimeout { task_id: i64, timeout_secs: u64 },
    #[error("{field} fehlt im Steam-Ergebnis")]
    MissingTaskResultField { field: &'static str },
    #[error("{field} muss eine ganze Zahl sein")]
    InvalidTaskResultInt { field: &'static str },
    #[error("winning_team={winning_team} passt nicht zu Team A/B")]
    InvalidWinningTeam { winning_team: i64 },
    #[error("GC_GET_MATCH_RESULT braucht steam_match_id oder party_id")]
    MissingResultLookup,
    #[error(transparent)]
    RuntimeGate(#[from] ScrimRuntimeGateError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrimLobbyOutcome {
    pub party_id: String,
    pub join_code: String,
    pub invited_participants: Vec<(i64, i64)>,
    pub failed_invites: Vec<i64>,
    pub unlinked_participants: Vec<i64>,
    pub coach_spectator_steam_id64: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScrimMatchResultOutcome {
    pub steam_match_id: Option<i64>,
    pub winner_team_id: Option<i64>,
    pub result_json: Value,
}

#[derive(Debug, Clone)]
struct ScrimMatchRow {
    team_a_id: Option<i64>,
    team_b_id: Option<i64>,
    party_id: Option<String>,
    steam_match_id: Option<i64>,
    coach_spectator_discord_id: Option<i64>,
}

pub async fn resolve_team_steam_ids(
    pool: &PgPool,
    team_id: i64,
) -> Result<(Vec<(i64, i64)>, Vec<i64>), ScrimMatchErr> {
    let team_id = to_i32_id("team_id", team_id)?;
    let rows = sqlx::query(
        r#"
        SELECT tm.participant_id::bigint AS participant_id,
               linked.steam_id64
          FROM scrim.team_members tm
          JOIN scrim.participants p ON p.id = tm.participant_id
          LEFT JOIN LATERAL (
              SELECT sl.steam_id64
                FROM core.steam_links sl
               WHERE sl.discord_id = p.discord_id
                 AND sl.steam_id64 IS NOT NULL
               ORDER BY sl.primary_account DESC,
                        sl.verified DESC,
                        sl.updated_at DESC NULLS LAST,
                        sl.steam_id ASC
               LIMIT 1
          ) linked ON TRUE
         WHERE tm.team_id = $1
         ORDER BY tm.participant_id ASC
        "#,
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;

    let mut linked = Vec::new();
    let mut unlinked = Vec::new();
    for row in rows {
        let participant_id: i64 = row.get("participant_id");
        if let Some(steam_id64) = row.get::<Option<i64>, _>("steam_id64") {
            linked.push((participant_id, steam_id64));
        } else {
            unlinked.push(participant_id);
        }
    }
    Ok((linked, unlinked))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrimLobbyRequest {
    Requested,
    InProgress,
    Open { join_code: String },
    Unavailable { lobby_state: String },
}

pub fn scrim_lobby_request_decision(
    lobby_state: &str,
    party_id: Option<&str>,
    join_code: Option<&str>,
    has_teams: bool,
) -> ScrimLobbyRequest {
    let party_id = party_id.map(str::trim).filter(|value| !value.is_empty());
    let join_code = join_code.map(str::trim).filter(|value| !value.is_empty());
    if CREATING_STATES.contains(&lobby_state) {
        return ScrimLobbyRequest::InProgress;
    }
    if let Some(code) = join_code.filter(|_| OPEN_STATES.contains(&lobby_state)) {
        return ScrimLobbyRequest::Open {
            join_code: code.to_ascii_uppercase(),
        };
    }
    if has_teams
        && party_id.is_none()
        && join_code.is_none()
        && REQUESTABLE_STATES.contains(&lobby_state)
    {
        return ScrimLobbyRequest::Requested;
    }
    ScrimLobbyRequest::Unavailable {
        lobby_state: lobby_state.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrimLobbyCardRequest {
    Requested,
    Unavailable { lobby_state: String },
}

pub async fn request_scrim_lobby_gated(
    pool: &PgPool,
    match_id: i64,
    path: &str,
    action: &str,
) -> Result<ScrimLobbyRequest, ScrimMatchErr> {
    let mut tx = pool.begin().await?;
    require_local_scrim_write_in_transaction(&mut tx, path, action).await?;
    let decision = request_scrim_lobby(&mut tx, match_id).await?;
    tx.commit().await?;
    Ok(decision)
}

pub async fn request_scrim_lobby_card_gated(
    pool: &PgPool,
    match_id: i64,
    path: &str,
    action: &str,
) -> Result<ScrimLobbyCardRequest, ScrimMatchErr> {
    let match_id_i32 = to_i32_id("match_id", match_id)?;
    let mut tx = pool.begin().await?;
    require_local_scrim_write_in_transaction(&mut tx, path, action).await?;
    let lobby_state = sqlx::query_scalar::<_, String>(
        r#"
        SELECT COALESCE(lobby_state, '')
          FROM scrim.matches
         WHERE id = $1
           FOR UPDATE
        "#,
    )
    .bind(match_id_i32)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ScrimMatchErr::MissingMatch(match_id))?;
    let requested = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $2,
               updated_at = now()
         WHERE id = $1
           AND COALESCE(lobby_state, '') = ANY($3)
           AND NULLIF(btrim(COALESCE(party_id, '')), '') IS NULL
           AND NULLIF(btrim(COALESCE(join_code, '')), '') IS NULL
           AND team_a_id IS NOT NULL
           AND team_b_id IS NOT NULL
        "#,
    )
    .bind(match_id_i32)
    .bind(STATE_CARD_REQUESTED)
    .bind(REQUESTABLE_STATES)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    tx.commit().await?;
    if requested {
        Ok(ScrimLobbyCardRequest::Requested)
    } else {
        Ok(ScrimLobbyCardRequest::Unavailable { lobby_state })
    }
}

async fn request_scrim_lobby(
    tx: &mut Transaction<'_, Postgres>,
    match_id: i64,
) -> Result<ScrimLobbyRequest, ScrimMatchErr> {
    let match_id_i32 = to_i32_id("match_id", match_id)?;
    let row = sqlx::query(
        r#"
        SELECT COALESCE(lobby_state, '') AS lobby_state,
               party_id,
               join_code,
               (team_a_id IS NOT NULL AND team_b_id IS NOT NULL) AS has_teams
          FROM scrim.matches
         WHERE id = $1
           FOR UPDATE
        "#,
    )
    .bind(match_id_i32)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(ScrimMatchErr::MissingMatch(match_id))?;
    let decision = scrim_lobby_request_decision(
        row.get::<String, _>("lobby_state").as_str(),
        row.get::<Option<String>, _>("party_id").as_deref(),
        row.get::<Option<String>, _>("join_code").as_deref(),
        row.get("has_teams"),
    );
    if decision == ScrimLobbyRequest::Requested {
        sqlx::query("UPDATE scrim.matches SET lobby_state = $2, updated_at = now() WHERE id = $1")
            .bind(match_id_i32)
            .bind(STATE_LOBBY_REQUESTED)
            .execute(&mut **tx)
            .await?;
    }
    Ok(decision)
}

pub async fn create_scrim_lobby(
    pool: &PgPool,
    match_id: i64,
) -> Result<ScrimLobbyOutcome, ScrimMatchErr> {
    let scrim_match = load_scrim_match(pool, match_id).await?;
    let team_a_id = required_team_id(&scrim_match, match_id, "team_a_id")?;
    let team_b_id = required_team_id(&scrim_match, match_id, "team_b_id")?;
    let (mut linked, mut unlinked_participants) = resolve_team_steam_ids(pool, team_a_id).await?;
    let (team_b_linked, team_b_unlinked) = resolve_team_steam_ids(pool, team_b_id).await?;
    linked.extend(team_b_linked);
    unlinked_participants.extend(team_b_unlinked);

    let create_result = run_create_lobby_task(pool, match_id).await?;
    let party_id = required_string(create_result.get("party_id"), "party_id")?;
    let prepared = match resolve_join_code(&create_result) {
        Ok(join_code) => {
            prepare_scrim_lobby(pool, match_id, &scrim_match, &party_id, &join_code, &linked)
                .await
                .map(|prepared| (join_code, prepared))
        }
        Err(err) => Err(err),
    };
    match prepared {
        Ok((join_code, prepared)) => Ok(ScrimLobbyOutcome {
            party_id,
            join_code,
            invited_participants: prepared.invited_participants,
            failed_invites: prepared.failed_invites,
            unlinked_participants,
            coach_spectator_steam_id64: prepared.coach_spectator_steam_id64,
        }),
        Err(err) => {
            abandon_scrim_lobby(pool, match_id, &party_id).await;
            Err(err)
        }
    }
}

struct PreparedLobby {
    invited_participants: Vec<(i64, i64)>,
    failed_invites: Vec<i64>,
    coach_spectator_steam_id64: Option<i64>,
}

async fn prepare_scrim_lobby(
    pool: &PgPool,
    match_id: i64,
    scrim_match: &ScrimMatchRow,
    party_id: &str,
    join_code: &str,
    linked: &[(i64, i64)],
) -> Result<PreparedLobby, ScrimMatchErr> {
    update_lobby_created(pool, match_id, party_id, join_code).await?;

    let mut invited_participants = Vec::new();
    let mut failed_invites = Vec::new();
    let mut invited_steam_ids = HashSet::new();
    for (participant_id, steam_id64) in linked.iter().copied() {
        if invited_steam_ids.insert(steam_id64) {
            if let Err(err) = invite_steam_id64(pool, party_id, steam_id64).await {
                tracing::warn!(%err, match_id, participant_id, "Scrim-Einladung fehlgeschlagen");
                failed_invites.push(participant_id);
                continue;
            }
        }
        invited_participants.push((participant_id, steam_id64));
    }
    update_lobby_state(pool, match_id, STATE_INVITED).await?;

    let coach_spectator_steam_id64 = match scrim_match.coach_spectator_discord_id {
        Some(discord_id) => resolve_discord_steam_id64(pool, discord_id).await?,
        None => None,
    };
    if let Some(steam_id64) = coach_spectator_steam_id64 {
        if invited_steam_ids.insert(steam_id64) {
            if let Err(err) = invite_steam_id64(pool, party_id, steam_id64).await {
                tracing::warn!(%err, match_id, "Scrim-Coach-Einladung fehlgeschlagen");
            }
        }
    }

    run_steam_task(
        pool,
        GC_LOBBY_SET_SPECTATOR,
        build_set_spectator_payload(party_id),
        SET_SPECTATOR_TIMEOUT,
    )
    .await?;
    update_lobby_state(pool, match_id, STATE_LOBBY_OPEN).await?;
    Ok(PreparedLobby {
        invited_participants,
        failed_invites,
        coach_spectator_steam_id64,
    })
}

async fn run_create_lobby_task(pool: &PgPool, match_id: i64) -> Result<Value, ScrimMatchErr> {
    let task_id = enqueue_steam_task(
        pool,
        GC_CREATE_CUSTOM_LOBBY,
        build_create_custom_lobby_payload(),
    )
    .await?;
    match poll_steam_task(pool, task_id, CREATE_LOBBY_TIMEOUT).await {
        Err(timeout @ ScrimMatchErr::SteamTaskTimeout { .. }) => {
            if !cancel_pending_task(pool, task_id).await? {
                leave_late_lobby(pool, match_id, task_id).await;
            }
            Err(timeout)
        }
        other => other,
    }
}

async fn cancel_pending_task(pool: &PgPool, task_id: i64) -> Result<bool, ScrimMatchErr> {
    let cancelled = sqlx::query(
        r#"
        UPDATE steam.steam_tasks
           SET status = 'FAILED',
               error = 'Task timed out before claim',
               updated_at = now(),
               finished_at = now()
         WHERE id = $1
           AND status = 'PENDING'
        "#,
    )
    .bind(task_id)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    Ok(cancelled)
}

async fn leave_late_lobby(pool: &PgPool, match_id: i64, task_id: i64) {
    let party_id = match poll_steam_task(pool, task_id, LATE_CREATE_GRACE).await {
        Ok(result) => required_string(result.get("party_id"), "party_id").ok(),
        Err(err) => {
            tracing::warn!(%err, match_id, task_id, "Verspätete Scrim-Lobby nicht bestätigt");
            None
        }
    };
    if let Some(party_id) = party_id {
        if !leave_party(pool, &party_id).await {
            tracing::error!(
                match_id,
                task_id,
                "Verspätete Scrim-Lobby konnte nicht verlassen werden"
            );
        }
    }
}

async fn abandon_scrim_lobby(pool: &PgPool, match_id: i64, party_id: &str) {
    if !leave_party(pool, party_id).await {
        tracing::error!(
            match_id,
            "Scrim-Lobby nach Fehler nicht verlassen; party_id bleibt gesperrt"
        );
        return;
    }
    if let Err(err) = clear_lobby(pool, match_id, party_id).await {
        tracing::error!(%err, match_id, "Scrim-Lobby verlassen, Freigabe fehlgeschlagen");
    }
}

async fn leave_party(pool: &PgPool, party_id: &str) -> bool {
    match run_steam_task(
        pool,
        GC_LOBBY_LEAVE,
        build_leave_payload(party_id),
        LEAVE_TIMEOUT,
    )
    .await
    {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(%err, "Scrim-Lobby-Leave fehlgeschlagen");
            false
        }
    }
}

async fn clear_lobby(pool: &PgPool, match_id: i64, party_id: &str) -> Result<(), ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    sqlx::query(
        r#"
        UPDATE scrim.matches
           SET party_id = NULL,
               join_code = NULL,
               updated_at = now()
         WHERE id = $1
           AND party_id = $2
        "#,
    )
    .bind(match_id)
    .bind(party_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn fetch_scrim_match_result(
    pool: &PgPool,
    match_id: i64,
) -> Result<ScrimMatchResultOutcome, ScrimMatchErr> {
    fetch_scrim_match_result_with_lookup(pool, match_id, None).await
}

pub async fn fetch_scrim_match_result_by_steam_match_id(
    pool: &PgPool,
    match_id: i64,
    steam_match_id: i64,
) -> Result<ScrimMatchResultOutcome, ScrimMatchErr> {
    fetch_scrim_match_result_with_lookup(pool, match_id, Some(steam_match_id)).await
}

async fn fetch_scrim_match_result_with_lookup(
    pool: &PgPool,
    match_id: i64,
    lookup_steam_match_id: Option<i64>,
) -> Result<ScrimMatchResultOutcome, ScrimMatchErr> {
    let scrim_match = load_scrim_match(pool, match_id).await?;
    let team_a_id = required_team_id(&scrim_match, match_id, "team_a_id")?;
    let team_b_id = required_team_id(&scrim_match, match_id, "team_b_id")?;
    let payload = build_match_result_payload(
        lookup_steam_match_id.or(scrim_match.steam_match_id),
        scrim_match.party_id.as_deref(),
    );
    if payload.as_object().is_none_or(serde_json::Map::is_empty) {
        return Err(ScrimMatchErr::MissingResultLookup);
    }

    let result = run_steam_task(pool, GC_GET_MATCH_RESULT, payload, RESULT_TIMEOUT).await?;
    let steam_match_id = first_match_id(&result)?
        .or(lookup_steam_match_id)
        .or(scrim_match.steam_match_id);
    let winner_team_id = winner_team_id(result.get("winning_team"), team_a_id, team_b_id)?;

    update_match_finished(pool, match_id, steam_match_id, winner_team_id, &result).await?;

    if let Some(party_id) = scrim_match
        .party_id
        .as_deref()
        .filter(|p| !p.trim().is_empty())
    {
        if let Err(err) = run_steam_task(
            pool,
            GC_LOBBY_LEAVE,
            build_leave_payload(party_id),
            LEAVE_TIMEOUT,
        )
        .await
        {
            tracing::warn!(%err, match_id, "Scrim-Ergebnis gespeichert, Lobby-Leave fehlgeschlagen");
        }
    }

    Ok(ScrimMatchResultOutcome {
        steam_match_id,
        winner_team_id,
        result_json: result,
    })
}

pub fn build_create_custom_lobby_payload() -> Value {
    json!({
        "game_mode": 1,
        "region_mode": 1,
        "convars": default_scrim_convars(),
        "is_private": true,
    })
}

pub fn build_invite_player_payload(party_id: &str, steam_id64: i64) -> Value {
    json!({
        "steam_id": steam_id64.to_string(),
        "party_id": party_id,
    })
}

pub fn build_party_id_payload(party_id: &str) -> Value {
    json!({ "party_id": party_id })
}

pub fn build_set_spectator_payload(party_id: &str) -> Value {
    build_party_id_payload(party_id)
}

pub fn build_leave_payload(party_id: &str) -> Value {
    build_party_id_payload(party_id)
}

pub fn build_match_result_payload(steam_match_id: Option<i64>, party_id: Option<&str>) -> Value {
    let mut payload = serde_json::Map::new();
    if let Some(steam_match_id) = steam_match_id {
        payload.insert("match_id".to_string(), json!(steam_match_id));
    }
    if let Some(party_id) = party_id
        .map(str::trim)
        .filter(|party_id| !party_id.is_empty())
    {
        payload.insert("party_id".to_string(), json!(party_id));
    }
    Value::Object(payload)
}

fn default_scrim_convars() -> Value {
    json!({ "citadel_allow_duplicate_heroes": 0 })
}

async fn invite_steam_id64(
    pool: &PgPool,
    party_id: &str,
    steam_id64: i64,
) -> Result<(), ScrimMatchErr> {
    run_steam_task(
        pool,
        GC_LOBBY_INVITE_PLAYER,
        build_invite_player_payload(party_id, steam_id64),
        INVITE_TIMEOUT,
    )
    .await?;
    Ok(())
}

async fn run_steam_task(
    pool: &PgPool,
    task_type: &str,
    payload: Value,
    timeout: Duration,
) -> Result<Value, ScrimMatchErr> {
    let task_id = enqueue_steam_task(pool, task_type, payload).await?;
    poll_steam_task(pool, task_id, timeout).await
}

async fn enqueue_steam_task(
    pool: &PgPool,
    task_type: &str,
    payload: Value,
) -> Result<i64, ScrimMatchErr> {
    let task_id = sqlx::query_scalar::<_, i64>(
        r#"
        INSERT INTO steam.steam_tasks(type, payload, status)
        VALUES($1, $2, 'PENDING')
        RETURNING id
        "#,
    )
    .bind(task_type)
    .bind(payload)
    .fetch_one(pool)
    .await?;
    Ok(task_id)
}

async fn poll_steam_task(
    pool: &PgPool,
    task_id: i64,
    timeout: Duration,
) -> Result<Value, ScrimMatchErr> {
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            return Err(ScrimMatchErr::SteamTaskTimeout {
                task_id,
                timeout_secs: timeout.as_secs(),
            });
        }

        let row = sqlx::query(
            r#"
            SELECT status,
                   result,
                   error
              FROM steam.steam_tasks
             WHERE id = $1
            "#,
        )
        .bind(task_id)
        .fetch_optional(pool)
        .await?
        .ok_or(ScrimMatchErr::SteamTaskMissing(task_id))?;

        let status: String = row.get("status");
        match status.as_str() {
            "DONE" => {
                let result = row
                    .get::<Option<Value>, _>("result")
                    .unwrap_or_else(|| json!({ "success": true }));
                return Ok(result);
            }
            "FAILED" => {
                let error = row
                    .get::<Option<String>, _>("error")
                    .filter(|error| !error.is_empty())
                    .unwrap_or_else(|| "Steam-Task fehlgeschlagen".to_string());
                return Err(ScrimMatchErr::SteamTaskFailed { task_id, error });
            }
            _ => tokio::time::sleep(POLL_INTERVAL).await,
        }
    }
}

async fn load_scrim_match(pool: &PgPool, match_id: i64) -> Result<ScrimMatchRow, ScrimMatchErr> {
    let match_id_i32 = to_i32_id("match_id", match_id)?;
    let row = sqlx::query(
        r#"
        SELECT team_a_id::bigint AS team_a_id,
               team_b_id::bigint AS team_b_id,
               party_id,
               steam_match_id,
               coach_spectator_discord_id
          FROM scrim.matches
         WHERE id = $1
        "#,
    )
    .bind(match_id_i32)
    .fetch_optional(pool)
    .await?
    .ok_or(ScrimMatchErr::MissingMatch(match_id))?;

    Ok(ScrimMatchRow {
        team_a_id: row.get("team_a_id"),
        team_b_id: row.get("team_b_id"),
        party_id: row.get("party_id"),
        steam_match_id: row.get("steam_match_id"),
        coach_spectator_discord_id: row.get("coach_spectator_discord_id"),
    })
}

async fn resolve_discord_steam_id64(
    pool: &PgPool,
    discord_id: i64,
) -> Result<Option<i64>, ScrimMatchErr> {
    let steam_id64 = sqlx::query_scalar::<_, i64>(
        r#"
        SELECT steam_id64
          FROM core.steam_links
         WHERE discord_id = $1
           AND steam_id64 IS NOT NULL
         ORDER BY primary_account DESC,
                  verified DESC,
                  updated_at DESC NULLS LAST,
                  steam_id ASC
         LIMIT 1
        "#,
    )
    .bind(discord_id)
    .fetch_optional(pool)
    .await?;
    Ok(steam_id64)
}

async fn update_lobby_created(
    pool: &PgPool,
    match_id: i64,
    party_id: &str,
    join_code: &str,
) -> Result<(), ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    sqlx::query(
        r#"
        UPDATE scrim.matches
           SET party_id = $2,
               join_code = $3,
               lobby_state = $4,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(match_id)
    .bind(party_id)
    .bind(join_code)
    .bind(STATE_LOBBY_CREATED)
    .execute(pool)
    .await?;
    Ok(())
}

async fn update_lobby_state(
    pool: &PgPool,
    match_id: i64,
    lobby_state: &str,
) -> Result<(), ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $2,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(match_id)
    .bind(lobby_state)
    .execute(pool)
    .await?;
    Ok(())
}

async fn update_match_finished(
    pool: &PgPool,
    match_id: i64,
    steam_match_id: Option<i64>,
    winner_team_id: Option<i64>,
    result_json: &Value,
) -> Result<(), ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    let winner_team_id = winner_team_id
        .map(|id| to_i32_id("winner_team_id", id))
        .transpose()?;
    sqlx::query(
        r#"
        UPDATE scrim.matches
           SET steam_match_id = COALESCE(steam_match_id, $2),
               winner_team_id = $3,
               result_json = $4,
               lobby_state = $5,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(match_id)
    .bind(steam_match_id)
    .bind(winner_team_id)
    .bind(result_json)
    .bind(STATE_FINISHED)
    .execute(pool)
    .await?;
    Ok(())
}

fn required_team_id(
    scrim_match: &ScrimMatchRow,
    match_id: i64,
    field: &'static str,
) -> Result<i64, ScrimMatchErr> {
    match field {
        "team_a_id" => scrim_match.team_a_id,
        "team_b_id" => scrim_match.team_b_id,
        _ => None,
    }
    .ok_or(ScrimMatchErr::MissingMatchTeam { match_id, field })
}

fn required_string(value: Option<&Value>, field: &'static str) -> Result<String, ScrimMatchErr> {
    let out = match value {
        Some(Value::String(value)) => value.trim().to_string(),
        Some(Value::Number(value)) => value.to_string(),
        _ => String::new(),
    };
    if out.is_empty() {
        return Err(ScrimMatchErr::MissingTaskResultField { field });
    }
    Ok(out)
}

fn resolve_join_code(result: &Value) -> Result<String, ScrimMatchErr> {
    for key in ["join_code", "party_code", "party_code_display"] {
        if let Some(value) = result.get(key) {
            if let Ok(code) = required_string(Some(value), "join_code") {
                return Ok(code);
            }
        }
    }
    Err(ScrimMatchErr::MissingTaskResultField { field: "join_code" })
}

fn first_match_id(result: &Value) -> Result<Option<i64>, ScrimMatchErr> {
    for key in ["match_id", "deadlock_match_id"] {
        match result.get(key) {
            None | Some(Value::Null) => {}
            Some(value) => return optional_i64(Some(value), key),
        }
    }
    Ok(None)
}

fn winner_team_id(
    winning_team: Option<&Value>,
    team_a_id: i64,
    team_b_id: i64,
) -> Result<Option<i64>, ScrimMatchErr> {
    match optional_i64(winning_team, "winning_team")? {
        Some(0) => Ok(Some(team_a_id)),
        Some(1) => Ok(Some(team_b_id)),
        Some(winning_team) => Err(ScrimMatchErr::InvalidWinningTeam { winning_team }),
        None => Ok(None),
    }
}

fn optional_i64(value: Option<&Value>, field: &'static str) -> Result<Option<i64>, ScrimMatchErr> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|value| value as i64))
            .map(Some)
            .ok_or(ScrimMatchErr::InvalidTaskResultInt { field }),
        Some(Value::String(value)) => value
            .trim()
            .parse::<i64>()
            .map(Some)
            .map_err(|_| ScrimMatchErr::InvalidTaskResultInt { field }),
        _ => Err(ScrimMatchErr::InvalidTaskResultInt { field }),
    }
}

fn to_i32_id(label: &'static str, value: i64) -> Result<i32, ScrimMatchErr> {
    i32::try_from(value).map_err(|source| ScrimMatchErr::IdOutOfRange {
        label,
        value,
        source,
    })
}
