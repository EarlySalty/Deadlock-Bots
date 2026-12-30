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
const STATE_STARTING: &str = "starting";
const STATE_START_FAILED: &str = "start_failed";
const STATE_LOBBY_CREATED: &str = "lobby_created";
const STATE_INVITED: &str = "invited";
const STATE_LOBBY_OPEN: &str = "lobby_open";
const STATE_CARD_POSTING: &str = "card_posting";
const STATE_CARD_POST_FAILED: &str = "card_post_failed";
const STATE_LOBBY_POSTING: &str = "lobby_posting";
const STATE_LOBBY_POST_FAILED: &str = "lobby_post_failed";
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
    STATE_STARTING,
    STATE_LOBBY_CREATED,
    STATE_INVITED,
];
const IN_FLIGHT_STATES: &[&str] = &[STATE_STARTING, STATE_LOBBY_CREATED, STATE_INVITED];
const OPEN_STATES: &[&str] = &[
    STATE_LOBBY_OPEN,
    STATE_LOBBY_POSTING,
    "lobby_posted",
    STATE_LOBBY_POST_FAILED,
];

pub const DEFAULT_CREATE_LOBBY_TIMEOUT_SECONDS: u64 = 45;
pub const DEFAULT_LATE_CREATE_GRACE_SECONDS: u64 = 60;
pub const DEFAULT_INVITE_TIMEOUT_SECONDS: u64 = 30;
pub const DEFAULT_SET_SPECTATOR_TIMEOUT_SECONDS: u64 = 20;
pub const DEFAULT_RESULT_TIMEOUT_SECONDS: u64 = 45;
pub const DEFAULT_LEAVE_TIMEOUT_SECONDS: u64 = 20;
pub const DEFAULT_CARD_POST_STALE_SECONDS: u64 = 300;
const STALE_INVITE_ALLOWANCE: u64 = 24;
const STALE_SLACK_SECONDS: u64 = 120;
const POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrimLobbyTimeouts {
    pub create_seconds: u64,
    pub late_create_grace_seconds: u64,
    pub invite_seconds: u64,
    pub spectator_seconds: u64,
    pub leave_seconds: u64,
    pub result_seconds: u64,
    pub card_post_stale_seconds: u64,
}

impl Default for ScrimLobbyTimeouts {
    fn default() -> Self {
        Self {
            create_seconds: DEFAULT_CREATE_LOBBY_TIMEOUT_SECONDS,
            late_create_grace_seconds: DEFAULT_LATE_CREATE_GRACE_SECONDS,
            invite_seconds: DEFAULT_INVITE_TIMEOUT_SECONDS,
            spectator_seconds: DEFAULT_SET_SPECTATOR_TIMEOUT_SECONDS,
            leave_seconds: DEFAULT_LEAVE_TIMEOUT_SECONDS,
            result_seconds: DEFAULT_RESULT_TIMEOUT_SECONDS,
            card_post_stale_seconds: DEFAULT_CARD_POST_STALE_SECONDS,
        }
    }
}

impl ScrimLobbyTimeouts {
    pub fn lobby_stale_after_seconds(&self) -> u64 {
        self.create_seconds
            .saturating_add(self.late_create_grace_seconds)
            .saturating_add(self.invite_seconds.saturating_mul(STALE_INVITE_ALLOWANCE))
            .saturating_add(self.spectator_seconds)
            .saturating_add(self.leave_seconds)
            .saturating_add(STALE_SLACK_SECONDS)
    }

    fn create(&self) -> Duration {
        Duration::from_secs(self.create_seconds)
    }

    fn late_create_grace(&self) -> Duration {
        Duration::from_secs(self.late_create_grace_seconds)
    }

    fn invite(&self) -> Duration {
        Duration::from_secs(self.invite_seconds)
    }

    fn spectator(&self) -> Duration {
        Duration::from_secs(self.spectator_seconds)
    }

    fn leave(&self) -> Duration {
        Duration::from_secs(self.leave_seconds)
    }

    fn result(&self) -> Duration {
        Duration::from_secs(self.result_seconds)
    }
}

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
    #[error("Ergebnis für Match {match_id} ist noch nicht final (Status {status})")]
    ResultNotFinal { match_id: i64, status: String },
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrimLobbyStart {
    Created(ScrimLobbyOutcome),
    Superseded,
}

pub async fn create_scrim_lobby(
    pool: &PgPool,
    match_id: i64,
    timeouts: &ScrimLobbyTimeouts,
) -> Result<ScrimLobbyStart, ScrimMatchErr> {
    let mut progress = LobbyProgress {
        match_id,
        state: STATE_STARTING,
        party_id: None,
    };
    match drive_scrim_lobby(pool, timeouts, &mut progress).await {
        Ok(Some(outcome)) => Ok(ScrimLobbyStart::Created(outcome)),
        Ok(None) => {
            if let Some(party_id) = progress.party_id.as_deref() {
                leave_party(pool, party_id, timeouts).await;
            }
            tracing::warn!(
                match_id,
                expected_state = progress.state,
                "Scrim-Match während der Lobby-Erstellung geändert, Bot zieht sich zurück"
            );
            Ok(ScrimLobbyStart::Superseded)
        }
        Err(err) => {
            fail_scrim_lobby(pool, &progress, timeouts).await;
            Err(err)
        }
    }
}

struct LobbyProgress {
    match_id: i64,
    state: &'static str,
    party_id: Option<String>,
}

async fn drive_scrim_lobby(
    pool: &PgPool,
    timeouts: &ScrimLobbyTimeouts,
    progress: &mut LobbyProgress,
) -> Result<Option<ScrimLobbyOutcome>, ScrimMatchErr> {
    let match_id = progress.match_id;
    let scrim_match = load_scrim_match(pool, match_id).await?;
    let team_a_id = required_team_id(&scrim_match, match_id, "team_a_id")?;
    let team_b_id = required_team_id(&scrim_match, match_id, "team_b_id")?;
    let (mut linked, mut unlinked_participants) = resolve_team_steam_ids(pool, team_a_id).await?;
    let (team_b_linked, team_b_unlinked) = resolve_team_steam_ids(pool, team_b_id).await?;
    linked.extend(team_b_linked);
    unlinked_participants.extend(team_b_unlinked);

    let create_result = run_create_lobby_task(pool, match_id, timeouts).await?;
    let party_id = required_string(create_result.get("party_id"), "party_id")?;
    progress.party_id = Some(party_id.clone());
    let join_code = resolve_join_code(&create_result)?;
    let lobby = CreatedLobby {
        party_id: &party_id,
        join_code: &join_code,
    };
    let Some(prepared) =
        prepare_scrim_lobby(pool, &scrim_match, lobby, &linked, timeouts, progress).await?
    else {
        return Ok(None);
    };
    Ok(Some(ScrimLobbyOutcome {
        party_id,
        join_code,
        invited_participants: prepared.invited_participants,
        failed_invites: prepared.failed_invites,
        unlinked_participants,
        coach_spectator_steam_id64: prepared.coach_spectator_steam_id64,
    }))
}

#[derive(Clone, Copy)]
struct CreatedLobby<'a> {
    party_id: &'a str,
    join_code: &'a str,
}

struct PreparedLobby {
    invited_participants: Vec<(i64, i64)>,
    failed_invites: Vec<i64>,
    coach_spectator_steam_id64: Option<i64>,
}

async fn prepare_scrim_lobby(
    pool: &PgPool,
    scrim_match: &ScrimMatchRow,
    lobby: CreatedLobby<'_>,
    linked: &[(i64, i64)],
    timeouts: &ScrimLobbyTimeouts,
    progress: &mut LobbyProgress,
) -> Result<Option<PreparedLobby>, ScrimMatchErr> {
    let match_id = progress.match_id;
    let party_id = lobby.party_id;
    if !update_lobby_created(pool, match_id, party_id, lobby.join_code).await? {
        return Ok(None);
    }
    progress.state = STATE_LOBBY_CREATED;

    let mut invited_participants = Vec::new();
    let mut failed_invites = Vec::new();
    let mut invited_steam_ids = HashSet::new();
    for (participant_id, steam_id64) in linked.iter().copied() {
        if invited_steam_ids.insert(steam_id64) {
            if let Err(err) = invite_steam_id64(pool, party_id, steam_id64, timeouts).await {
                tracing::warn!(%err, match_id, participant_id, "Scrim-Einladung fehlgeschlagen");
                failed_invites.push(participant_id);
                continue;
            }
        }
        invited_participants.push((participant_id, steam_id64));
    }
    if !advance_lobby_state(pool, match_id, STATE_LOBBY_CREATED, STATE_INVITED).await? {
        return Ok(None);
    }
    progress.state = STATE_INVITED;

    let coach_spectator_steam_id64 = match scrim_match.coach_spectator_discord_id {
        Some(discord_id) => resolve_discord_steam_id64(pool, discord_id).await?,
        None => None,
    };
    if let Some(steam_id64) = coach_spectator_steam_id64 {
        if invited_steam_ids.insert(steam_id64) {
            if let Err(err) = invite_steam_id64(pool, party_id, steam_id64, timeouts).await {
                tracing::warn!(%err, match_id, "Scrim-Coach-Einladung fehlgeschlagen");
            }
        }
    }

    run_steam_task(
        pool,
        GC_LOBBY_SET_SPECTATOR,
        build_set_spectator_payload(party_id),
        timeouts.spectator(),
    )
    .await?;
    if !advance_lobby_state(pool, match_id, STATE_INVITED, STATE_LOBBY_OPEN).await? {
        return Ok(None);
    }
    progress.state = STATE_LOBBY_OPEN;
    Ok(Some(PreparedLobby {
        invited_participants,
        failed_invites,
        coach_spectator_steam_id64,
    }))
}

async fn run_create_lobby_task(
    pool: &PgPool,
    match_id: i64,
    timeouts: &ScrimLobbyTimeouts,
) -> Result<Value, ScrimMatchErr> {
    let task_id = enqueue_steam_task(
        pool,
        GC_CREATE_CUSTOM_LOBBY,
        build_create_custom_lobby_payload(match_id),
    )
    .await?;
    match poll_steam_task(pool, task_id, timeouts.create()).await {
        Err(timeout @ ScrimMatchErr::SteamTaskTimeout { .. }) => {
            if !cancel_pending_task(pool, task_id).await? {
                leave_late_lobby(pool, match_id, task_id, timeouts).await;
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

async fn leave_late_lobby(
    pool: &PgPool,
    match_id: i64,
    task_id: i64,
    timeouts: &ScrimLobbyTimeouts,
) {
    let party_id = match poll_steam_task(pool, task_id, timeouts.late_create_grace()).await {
        Ok(result) => required_string(result.get("party_id"), "party_id").ok(),
        Err(err) => {
            tracing::warn!(%err, match_id, task_id, "Verspätete Scrim-Lobby nicht bestätigt");
            None
        }
    };
    if let Some(party_id) = party_id {
        if !leave_party(pool, &party_id, timeouts).await {
            tracing::error!(
                match_id,
                task_id,
                "Verspätete Scrim-Lobby konnte nicht verlassen werden"
            );
        }
    }
}

async fn fail_scrim_lobby(pool: &PgPool, progress: &LobbyProgress, timeouts: &ScrimLobbyTimeouts) {
    let match_id = progress.match_id;
    let leave_queued = match progress.party_id.as_deref() {
        Some(party_id) => leave_party(pool, party_id, timeouts).await,
        None => true,
    };
    if !leave_queued {
        tracing::error!(
            match_id,
            "Scrim-Lobby nach Fehler nicht verlassen; party_id bleibt gesperrt"
        );
    }
    match mark_start_failed(pool, match_id, progress.state, leave_queued).await {
        Ok(true) => {}
        Ok(false) => tracing::warn!(
            match_id,
            expected_state = progress.state,
            "Scrim-Match während der Lobby-Erstellung geändert, start_failed nicht geschrieben"
        ),
        Err(err) => tracing::error!(%err, match_id, "Scrim-Lobby-Fehlerzustand nicht gespeichert"),
    }
}

async fn mark_start_failed(
    pool: &PgPool,
    match_id: i64,
    expected_state: &str,
    clear_party: bool,
) -> Result<bool, ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $3,
               party_id = CASE WHEN $4 THEN NULL ELSE party_id END,
               join_code = CASE WHEN $4 THEN NULL ELSE join_code END,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $2
        "#,
    )
    .bind(match_id)
    .bind(expected_state)
    .bind(STATE_START_FAILED)
    .bind(clear_party)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    Ok(updated)
}

async fn leave_party(pool: &PgPool, party_id: &str, timeouts: &ScrimLobbyTimeouts) -> bool {
    let task_id =
        match enqueue_steam_task(pool, GC_LOBBY_LEAVE, build_leave_payload(party_id)).await {
            Ok(task_id) => task_id,
            Err(err) => {
                tracing::warn!(%err, "Scrim-Lobby-Leave nicht eingereiht");
                return false;
            }
        };
    if let Err(err) = poll_steam_task(pool, task_id, timeouts.leave()).await {
        tracing::warn!(%err, task_id, "Scrim-Lobby-Leave nicht bestätigt, Task bleibt eingereiht");
    }
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveredScrimLobbies {
    pub start_failed: Vec<i64>,
    pub card_post_failed: Vec<i64>,
    pub lobby_post_failed: Vec<i64>,
    pub parties_released: Vec<i64>,
}

pub async fn recover_stale_scrim_lobbies(
    pool: &PgPool,
    timeouts: &ScrimLobbyTimeouts,
) -> Result<RecoveredScrimLobbies, ScrimMatchErr> {
    let stale_lobbies = sqlx::query(
        r#"
        UPDATE scrim.matches m
           SET lobby_state = $3,
               updated_at = now()
          FROM (
              SELECT id, party_id
                FROM scrim.matches
               WHERE lobby_state = ANY($1)
                 AND updated_at <= now() - make_interval(secs => $2::bigint)
                 FOR UPDATE SKIP LOCKED
          ) stale
         WHERE m.id = stale.id
        RETURNING m.id::bigint AS match_id,
                  stale.party_id
        "#,
    )
    .bind(IN_FLIGHT_STATES)
    .bind(seconds_i64(timeouts.lobby_stale_after_seconds()))
    .bind(STATE_START_FAILED)
    .fetch_all(pool)
    .await?;
    let mut recovered = RecoveredScrimLobbies::default();
    for row in stale_lobbies {
        let match_id: i64 = row.get("match_id");
        let recorded_party = row
            .get::<Option<String>, _>("party_id")
            .map(|party_id| party_id.trim().to_string())
            .filter(|party_id| !party_id.is_empty());
        release_stale_lobby_tasks(pool, match_id, recorded_party).await?;
        tracing::warn!(
            match_id,
            "Hängende Scrim-Lobby-Erstellung auf start_failed gesetzt"
        );
        recovered.start_failed.push(match_id);
    }
    recovered.card_post_failed = fail_stale_posting(
        pool,
        STATE_CARD_POSTING,
        STATE_CARD_POST_FAILED,
        timeouts.card_post_stale_seconds,
    )
    .await?;
    recovered.lobby_post_failed = fail_stale_posting(
        pool,
        STATE_LOBBY_POSTING,
        STATE_LOBBY_POST_FAILED,
        timeouts.card_post_stale_seconds,
    )
    .await?;
    recovered.parties_released = release_failed_lobby_parties(pool).await?;
    Ok(recovered)
}

async fn fail_stale_posting(
    pool: &PgPool,
    posting_state: &str,
    failed_state: &str,
    stale_seconds: u64,
) -> Result<Vec<i64>, ScrimMatchErr> {
    let failed = sqlx::query_scalar::<_, i64>(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $3,
               updated_at = now()
         WHERE lobby_state = $1
           AND updated_at <= now() - make_interval(secs => $2::bigint)
        RETURNING id::bigint
        "#,
    )
    .bind(posting_state)
    .bind(seconds_i64(stale_seconds))
    .bind(failed_state)
    .fetch_all(pool)
    .await?;
    for match_id in &failed {
        tracing::warn!(
            match_id,
            posting_state,
            failed_state,
            "Hängender Scrim-Discord-Post als fehlgeschlagen markiert"
        );
    }
    Ok(failed)
}

async fn release_failed_lobby_parties(pool: &PgPool) -> Result<Vec<i64>, ScrimMatchErr> {
    let held = sqlx::query(
        r#"
        SELECT id::bigint AS match_id,
               party_id,
               join_code
          FROM scrim.matches
         WHERE lobby_state = $1
           AND (
                NULLIF(btrim(COALESCE(party_id, '')), '') IS NOT NULL
                OR NULLIF(btrim(COALESCE(join_code, '')), '') IS NOT NULL
           )
         ORDER BY id
        "#,
    )
    .bind(STATE_START_FAILED)
    .fetch_all(pool)
    .await?;
    let mut released = Vec::with_capacity(held.len());
    for row in held {
        let match_id: i64 = row.get("match_id");
        let stored_party: Option<String> = row.get("party_id");
        let stored_code: Option<String> = row.get("join_code");
        if release_failed_lobby_party(pool, match_id, stored_party, stored_code).await? {
            released.extend([match_id]);
        }
    }
    Ok(released)
}

async fn release_failed_lobby_party(
    pool: &PgPool,
    match_id: i64,
    stored_party: Option<String>,
    stored_code: Option<String>,
) -> Result<bool, ScrimMatchErr> {
    let party = stored_party
        .as_deref()
        .map(str::trim)
        .filter(|party_id| !party_id.is_empty());
    if let Some(party_id) = party {
        if let Err(err) = enqueue_leave_once(pool, party_id).await {
            tracing::warn!(
                %err,
                match_id,
                party_id,
                "Scrim-Lobby-Leave für start_failed nicht eingereiht, nächster Tick versucht es erneut"
            );
            return Ok(false);
        }
    }
    let cleared = clear_failed_party(
        pool,
        match_id,
        stored_party.as_deref(),
        stored_code.as_deref(),
    )
    .await?;
    if cleared {
        tracing::info!(
            match_id,
            party_id = party.unwrap_or_default(),
            "Scrim-Lobby nach start_failed verlassen, Match wieder anforderbar"
        );
    }
    Ok(cleared)
}

async fn clear_failed_party(
    pool: &PgPool,
    match_id: i64,
    party_id: Option<&str>,
    join_code: Option<&str>,
) -> Result<bool, ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    let cleared = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET party_id = NULL,
               join_code = NULL,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $2
           AND party_id IS NOT DISTINCT FROM $3
           AND join_code IS NOT DISTINCT FROM $4
        "#,
    )
    .bind(match_id)
    .bind(STATE_START_FAILED)
    .bind(party_id)
    .bind(join_code)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    Ok(cleared)
}

async fn release_stale_lobby_tasks(
    pool: &PgPool,
    match_id: i64,
    recorded_party: Option<String>,
) -> Result<(), ScrimMatchErr> {
    let newest_create = sqlx::query(
        r#"
        SELECT id,
               status,
               NULLIF(btrim(COALESCE(result::jsonb ->> 'party_id', '')), '') AS party_id
          FROM steam.steam_tasks
         WHERE type = $1
           AND payload::jsonb ->> 'scrim_match_id' = $2
         ORDER BY id DESC
         LIMIT 1
        "#,
    )
    .bind(GC_CREATE_CUSTOM_LOBBY)
    .bind(match_id.to_string())
    .fetch_optional(pool)
    .await?;
    let mut parties: Vec<String> = recorded_party.into_iter().collect();
    if let Some(task) = newest_create {
        let task_id: i64 = task.get("id");
        match task.get::<String, _>("status").as_str() {
            "PENDING" => {
                if cancel_pending_task(pool, task_id).await? {
                    tracing::warn!(
                        match_id,
                        task_id,
                        "Hängende Scrim-Lobby-Erstellung abgebrochen"
                    );
                }
            }
            "DONE" => parties.extend(task.get::<Option<String>, _>("party_id")),
            status => {
                tracing::warn!(
                    match_id,
                    task_id,
                    status,
                    "Scrim-Lobby-Erstellung ohne Abschluss"
                );
            }
        }
    }
    parties.sort();
    parties.dedup();
    for party_id in parties {
        enqueue_leave_once(pool, &party_id).await?;
    }
    Ok(())
}

async fn enqueue_leave_once(pool: &PgPool, party_id: &str) -> Result<(), ScrimMatchErr> {
    sqlx::query(
        r#"
        INSERT INTO steam.steam_tasks(type, payload, status)
        SELECT $1, $2, 'PENDING'
         WHERE NOT EXISTS (
               SELECT 1
                 FROM steam.steam_tasks
                WHERE type = $1
                  AND status IN ('PENDING', 'RUNNING')
                  AND payload::jsonb ->> 'party_id' = $3
         )
        "#,
    )
    .bind(GC_LOBBY_LEAVE)
    .bind(build_leave_payload(party_id))
    .bind(party_id)
    .execute(pool)
    .await?;
    Ok(())
}

fn seconds_i64(seconds: u64) -> i64 {
    i64::try_from(seconds).unwrap_or(i64::MAX)
}

pub async fn fetch_scrim_match_result(
    pool: &PgPool,
    match_id: i64,
    timeouts: &ScrimLobbyTimeouts,
) -> Result<ScrimMatchResultOutcome, ScrimMatchErr> {
    fetch_scrim_match_result_with_lookup(pool, match_id, None, timeouts).await
}

pub async fn fetch_scrim_match_result_by_steam_match_id(
    pool: &PgPool,
    match_id: i64,
    steam_match_id: i64,
    timeouts: &ScrimLobbyTimeouts,
) -> Result<ScrimMatchResultOutcome, ScrimMatchErr> {
    fetch_scrim_match_result_with_lookup(pool, match_id, Some(steam_match_id), timeouts).await
}

async fn fetch_scrim_match_result_with_lookup(
    pool: &PgPool,
    match_id: i64,
    lookup_steam_match_id: Option<i64>,
    timeouts: &ScrimLobbyTimeouts,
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

    let result = run_steam_task(pool, GC_GET_MATCH_RESULT, payload, timeouts.result()).await?;
    if result.get("final").and_then(Value::as_bool) != Some(true) {
        if lookup_steam_match_id.is_none() {
            remember_steam_match_id(pool, match_id, first_match_id(&result)?).await?;
        }
        return Err(ScrimMatchErr::ResultNotFinal {
            match_id,
            status: result
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unbekannt")
                .to_string(),
        });
    }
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
            timeouts.leave(),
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

pub fn build_create_custom_lobby_payload(scrim_match_id: i64) -> Value {
    json!({
        "scrim_match_id": scrim_match_id,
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
    timeouts: &ScrimLobbyTimeouts,
) -> Result<(), ScrimMatchErr> {
    run_steam_task(
        pool,
        GC_LOBBY_INVITE_PLAYER,
        build_invite_player_payload(party_id, steam_id64),
        timeouts.invite(),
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
) -> Result<bool, ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET party_id = $2,
               join_code = $3,
               lobby_state = $4,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $5
        "#,
    )
    .bind(match_id)
    .bind(party_id)
    .bind(join_code)
    .bind(STATE_LOBBY_CREATED)
    .bind(STATE_STARTING)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    Ok(updated)
}

async fn advance_lobby_state(
    pool: &PgPool,
    match_id: i64,
    expected_state: &str,
    lobby_state: &str,
) -> Result<bool, ScrimMatchErr> {
    let match_id = to_i32_id("match_id", match_id)?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $3,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $2
        "#,
    )
    .bind(match_id)
    .bind(expected_state)
    .bind(lobby_state)
    .execute(pool)
    .await?
    .rows_affected()
        == 1;
    Ok(updated)
}

async fn remember_steam_match_id(
    pool: &PgPool,
    match_id: i64,
    steam_match_id: Option<i64>,
) -> Result<(), ScrimMatchErr> {
    let Some(steam_match_id) = steam_match_id else {
        return Ok(());
    };
    sqlx::query(
        "UPDATE scrim.matches SET steam_match_id = COALESCE(steam_match_id, $2) WHERE id = $1",
    )
    .bind(to_i32_id("match_id", match_id)?)
    .bind(steam_match_id)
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
