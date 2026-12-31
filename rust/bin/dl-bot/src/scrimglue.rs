use dl_discord::{FeatureKey, Scope};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use chrono::{DateTime, Utc};
use dl_central_db::scrim_runtime::{SCRIM_TRANSITION_LOCK_A, SCRIM_TRANSITION_LOCK_B};
use dl_core::runtime_config::{
    SCRIM_CARD_POST_STALE_SECONDS_RANGE, SCRIM_LOBBY_WAIT_SECONDS_RANGE,
};
use dl_squads::scrim_match::{
    create_scrim_lobby, fetch_scrim_match_result, fetch_scrim_match_result_by_steam_match_id,
    recover_stale_scrim_lobbies, request_scrim_lobby_gated, ScrimLobbyOutcome, ScrimLobbyRequest,
    ScrimLobbyStart, ScrimLobbyTimeouts, ScrimMatchErr, ScrimMatchResultOutcome,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use tokio::task::JoinHandle;
use tokio::time::{self, MissedTickBehavior};

use crate::scrim_adapter::{self, InteractionRoute, ScrimRuntimeGate};

const POLL_INTERVAL: Duration = Duration::from_secs(15);
const STATE_LOBBY_OPEN: &str = "lobby_open";
const STATE_CARD_REQUESTED: &str = "card_requested";
const STATE_CARD_POSTING: &str = "card_posting";
const STATE_CARD_POSTED: &str = "card_posted";
const STATE_CARD_POST_FAILED: &str = "card_post_failed";
pub const SCRIM_LOBBY_PREFIX: &str = "scrimlobby:v1:create:";
const SCRIM_BOT_DISPLAY_NAME: &str = "Scrim-Bot";
const SCRIM_RESULT_SELECTION_REASON: &str = "bot_fetched_result";
const STATE_LOBBY_POSTING: &str = "lobby_posting";
const STATE_LOBBY_POSTED: &str = "lobby_posted";
const STATE_LOBBY_POST_FAILED: &str = "lobby_post_failed";
const STATE_START_REQUESTED: &str = "start_requested";
const STATE_STARTING: &str = "starting";
const STATE_RESULT_REQUESTED: &str = "result_requested";
const STATE_RESULT_FETCHING: &str = "result_fetching";
const STATE_RESULT_FAILED: &str = "result_failed";
const STATE_FINISHED: &str = "finished";
const MATCH_RESULT_REF_STATUS_PENDING: &str = "pending";
const MATCH_RESULT_REF_STATUS_FETCHING: &str = "fetching";
const MATCH_RESULT_REF_STATUS_WAITING: &str = "waiting";
const MATCH_RESULT_REF_STATUS_FETCHED: &str = "fetched";
const MATCH_RESULT_REF_STATUS_FAILED: &str = "failed";
const RESULT_WAIT_LIMIT_HOURS: i32 = 6;
const RESULT_WAIT_TIMEOUT_ERROR: &str =
    "Match-Ergebnis war nach 6 Stunden noch nicht final. Bitte Match-ID prüfen: Stimmt sie, startet „Ergebnis holen“ den Abruf neu. Sonst die richtige ID eintragen.";
const MATCH_REQUEST_STATUS_DRAFT: &str = "draft";
const MATCH_REQUEST_STATUS_POSTING: &str = "posting";
const MATCH_REQUEST_STATUS_OPEN: &str = "open";
const MATCH_REQUEST_STATUS_POST_FAILED: &str = "post_failed";
const MATCH_REQUEST_STATUS_CLOSED: &str = "closed";
const MATCH_REQUEST_REMINDER_STATUS_APPROVED: &str = "approved";
const MATCH_REQUEST_REMINDER_STATUS_POSTING: &str = "posting";
const MATCH_REQUEST_REMINDER_STATUS_POSTED: &str = "posted";
const MATCH_REQUEST_REMINDER_STATUS_FAILED: &str = "failed";
const MATCH_REQUEST_REMINDER_STATUS_CANCELLED: &str = "cancelled";
const MATCH_REQUEST_REMINDER_TEMPLATE_MISSING_RESPONSE: &str = "antwort_fehlt";
const MATCH_REQUEST_REMINDER_TEMPLATE_DEADLINE_SOON: &str = "frist_bald";
const MATCH_REQUEST_REMINDER_TEMPLATE_CONFIRMATION_OPEN: &str = "bestaetigung_offen";
const MATCH_STATUS_MESSAGE_STATE_PENDING: &str = "pending";
const MATCH_STATUS_MESSAGE_STATE_POSTING: &str = "posting";
const MATCH_STATUS_MESSAGE_STATE_POSTED: &str = "posted";
const MATCH_STATUS_MESSAGE_STATE_POST_FAILED: &str = "post_failed";
const INTERRUPTED_POSTING_ERROR: &str =
    "Versand unterbrochen, Ergebnis unbekannt. Bitte im Teamkanal prüfen.";
const MATCH_REQUEST_RESPONSE_PREFIX: &str = "scrimreq:v1:";
const LOG_CHANNEL_ID: u64 = dl_moderation::LOG_CHANNEL_ID;
const MAIN_GUILD_ID: u64 = 1289721245281292288;
const SCRIM_VOICE_CHANNEL_NAME: &str = "Scrim Team";
const SCRIM_GOLD_ACCENT: u32 = 0xC8A86B;
const DISCORD_EFFECT_MAX_BODY_BYTES: usize = 32 * 1024;
const DIRECT_DISCORD_EFFECT_LEASE_OWNER: &str = "dlbots:scrim_direct_dispatch";

#[derive(Debug, Clone, Copy)]
pub struct ScrimVoiceConfig {
    pub enabled: bool,
    pub category_id: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrimVoiceAction {
    Create,
    Keep,
    Cleanup,
    SkipDisabled,
    SkipMissingCategory,
    SkipNoChannel,
}

fn decide_scrim_voice_action(
    enabled: bool,
    category_id: Option<u64>,
    has_channel: bool,
    terminal: bool,
) -> ScrimVoiceAction {
    if terminal {
        return if has_channel {
            ScrimVoiceAction::Cleanup
        } else {
            ScrimVoiceAction::SkipNoChannel
        };
    }
    if has_channel {
        ScrimVoiceAction::Keep
    } else if !enabled {
        ScrimVoiceAction::SkipDisabled
    } else if category_id.is_none() {
        ScrimVoiceAction::SkipMissingCategory
    } else {
        ScrimVoiceAction::Create
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrimDriverAction {
    PostLobbyCard,
    PostLobbyCode,
    Start,
    FetchResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultQueueState {
    Pending,
    Fetching,
    Finished,
    Failed,
}

impl ScrimDriverAction {
    fn from_requested_state(state: &str) -> Option<Self> {
        match state {
            STATE_LOBBY_OPEN => Some(Self::PostLobbyCode),
            STATE_CARD_REQUESTED => Some(Self::PostLobbyCard),
            STATE_START_REQUESTED => Some(Self::Start),
            STATE_RESULT_REQUESTED | STATE_RESULT_FAILED => Some(Self::FetchResult),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClaimedMatch {
    match_id: i64,
    action: ScrimDriverAction,
    team_channels: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchRequestTarget {
    team_id: i64,
    team_name: String,
    channel_id: u64,
    opponent_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct ClaimedMatchRequest {
    request_id: i64,
    slot_options: Value,
    targets: Vec<MatchRequestTarget>,
    missing_targets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct ClaimedMatchRequestBatch {
    batch_id: i64,
    template: String,
    deadline_at: DateTime<Utc>,
    requests: Vec<ClaimedMatchRequest>,
}

struct MatchRequestPost {
    request_id: i64,
    team_id: i64,
    channel_id: u64,
    message_id: u64,
}

struct MatchRequestSendResult {
    posts: Vec<MatchRequestPost>,
    errors: Vec<String>,
}

struct LobbyCodeSyncResult {
    message_ids: BTreeMap<u64, u64>,
    errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClaimedMatchResultRef {
    ref_id: i64,
    steam_match_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchStatusNeed {
    display_name: String,
    reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchStatusTeam {
    team_id: i64,
    team_name: String,
    confirmed: Vec<String>,
    needs: Vec<MatchStatusNeed>,
    no_slot_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchStatusMember {
    participant_id: i64,
    display_name: String,
    is_bench: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchStatusResponse {
    participant_id: i64,
    slot_index: i32,
    response: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchStatusTarget {
    team_id: i64,
    team_name: String,
    channel_id: u64,
    query_channel_id: u64,
    query_message_id: u64,
    status_message_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
struct ClaimedMatchStatus {
    request_id: i64,
    publication_approval_id: i64,
    team_a_name: String,
    team_b_name: Option<String>,
    released_slot: Value,
    teams: Vec<MatchStatusTeam>,
    targets: Vec<MatchStatusTarget>,
    missing_targets: Vec<String>,
}

struct MatchStatusPost {
    team_id: i64,
    channel_id: u64,
    message_id: u64,
}

struct MatchStatusSyncResult {
    posts: Vec<MatchStatusPost>,
    errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClaimedMatchRequestReminder {
    reminder_id: i64,
    request_id: i64,
    team_id: i64,
    template: String,
    team_name: String,
    channel_id: u64,
    source_message_id: u64,
    target_kind: String,
    target_user_ids: Vec<u64>,
    target_role_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatchRequestResponseInput {
    custom_id: String,
    user_id: u64,
    channel_id: u64,
    message_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MatchRequestResponseOutcome {
    SavedSlot(i32),
    SavedNone,
    InvalidAction,
    NotOpen,
    WrongMessage,
    WrongTeam,
    RuntimeClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedMatchRequestResponse {
    request_id: i64,
    team_id: i64,
    slot_index: i32,
}

struct MatchRequestResponseHandler {
    pool: PgPool,
}

struct ScrimLobbyButtonHandler {
    pool: PgPool,
    runtime_gate: ScrimRuntimeGate,
    access: dl_dashboard::DashboardConfig,
}

struct RuntimeAwareMatchRequestResponseHandler {
    pool: PgPool,
    runtime_gate: ScrimRuntimeGate,
    relay_handler: Arc<dyn dl_discord::InteractionHandler>,
}

struct RuntimeAwareReplacementRequestResponseHandler {
    runtime_gate: ScrimRuntimeGate,
    relay_handler: Arc<dyn dl_discord::InteractionHandler>,
}

pub fn register(
    router: &mut dl_discord::InteractionRouter,
    pool: PgPool,
    runtime_gate: ScrimRuntimeGate,
    relay_handler: Arc<dyn dl_discord::InteractionHandler>,
) {
    let handler_pool = pool.clone();
    let handler = Arc::new(RuntimeAwareMatchRequestResponseHandler {
        pool,
        runtime_gate: runtime_gate.clone(),
        relay_handler: relay_handler.clone(),
    });
    router.on_prefix(
        MATCH_REQUEST_RESPONSE_PREFIX,
        Scope::Feature(FeatureKey::Scrims),
        handler,
    );
    router.on_prefix(
        SCRIM_LOBBY_PREFIX,
        Scope::Feature(FeatureKey::Scrims),
        Arc::new(ScrimLobbyButtonHandler {
            pool: handler_pool,
            runtime_gate: runtime_gate.clone(),
            access: dl_dashboard::DashboardConfig::from_env(),
        }),
    );
    router.on_prefix(
        scrim_adapter::SCRIMREPL_PREFIX,
        Scope::Feature(FeatureKey::Scrims),
        Arc::new(RuntimeAwareReplacementRequestResponseHandler {
            runtime_gate,
            relay_handler,
        }),
    );
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for RuntimeAwareMatchRequestResponseHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        match self.runtime_gate.interaction_route().await {
            Ok(InteractionRoute::LegacyMutation) => {
                MatchRequestResponseHandler {
                    pool: self.pool.clone(),
                }
                .handle(interaction)
                .await
            }
            Ok(InteractionRoute::RelayToTurnier) => self.relay_handler.handle(interaction).await,
            Err(error) => {
                tracing::warn!(%error, "Scrim-Runtime-Gate blockiert Interaction fail-closed");
                dl_discord::BridgeReply::ephemeral_text(
                    "Scrim-Planung ist gerade nicht eindeutig erreichbar. Bitte kurz später erneut versuchen.",
                )
            }
        }
    }
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for ScrimLobbyButtonHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        let Some(match_id) = parse_scrim_lobby_custom_id(&interaction.custom_id) else {
            return dl_discord::BridgeReply::ephemeral_text("Dieser Knopf ist nicht mehr gültig.");
        };
        if !scrim_lobby_click_allowed(&self.access, &interaction) {
            return dl_discord::BridgeReply::ephemeral_text(
                "Nur die Orga kann die Lobby erstellen.",
            );
        }
        match self.runtime_gate.interaction_route_fresh().await {
            Ok(InteractionRoute::LegacyMutation) => {}
            Ok(InteractionRoute::RelayToTurnier) => {
                return dl_discord::BridgeReply::ephemeral_text(
                    "Scrims laufen gerade über die Turnier-Seite. Bitte erstelle die Lobby dort.",
                );
            }
            Err(error) => {
                tracing::warn!(%error, "Scrim-Runtime-Gate blockiert Lobby-Knopf fail-closed");
                return dl_discord::BridgeReply::ephemeral_text(SCRIM_LOBBY_BUSY_TEXT);
            }
        }
        match request_scrim_lobby_gated(&self.pool, match_id, SCRIM_LOBBY_PREFIX, "click").await {
            Ok(decision) => {
                tracing::info!(
                    target: "audit",
                    action = "scrim.match.lobby_request",
                    user_id = interaction.user_id,
                    match_id,
                    decision = ?decision,
                    source = "discord",
                    "AUDIT scrims"
                );
                dl_discord::BridgeReply::ephemeral_text(scrim_lobby_reply_text(&decision))
            }
            Err(ScrimMatchErr::MissingMatch(_)) => {
                dl_discord::BridgeReply::ephemeral_text("Dieses Match gibt es nicht mehr.")
            }
            Err(ScrimMatchErr::RuntimeGate(error)) => {
                tracing::warn!(%error, match_id, "Scrim-Lobby-Knopf vom Runtime-Gate abgelehnt");
                dl_discord::BridgeReply::ephemeral_text(SCRIM_LOBBY_BUSY_TEXT)
            }
            Err(error) => {
                tracing::error!(%error, match_id, "Scrim-Lobby-Anforderung fehlgeschlagen");
                dl_discord::BridgeReply::ephemeral_text(
                    "Die Lobby konnte gerade nicht angefordert werden. Bitte versuch es gleich noch einmal.",
                )
            }
        }
    }
}

const SCRIM_LOBBY_BUSY_TEXT: &str =
    "Die Scrim-Planung ist gerade nicht erreichbar. Bitte versuch es gleich noch einmal.";

fn parse_scrim_lobby_custom_id(custom_id: &str) -> Option<i64> {
    custom_id
        .strip_prefix(SCRIM_LOBBY_PREFIX)?
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
}

fn scrim_lobby_click_allowed(
    access: &dl_dashboard::DashboardConfig,
    interaction: &dl_discord::BridgeInteraction,
) -> bool {
    interaction.member_present
        && dl_dashboard::decide_access(
            access,
            interaction.user_id,
            &dl_dashboard::MemberAccessInfo {
                found: true,
                display_name: None,
                is_administrator: false,
                role_ids: interaction.role_ids.clone(),
            },
        )
        .is_granted()
}

fn scrim_lobby_reply_text(decision: &ScrimLobbyRequest) -> String {
    match decision {
        ScrimLobbyRequest::Requested => {
            "Die Lobby wird erstellt. Der Lobbycode erscheint gleich in euren Teamkanälen."
                .to_string()
        }
        ScrimLobbyRequest::InProgress => {
            "Die Lobby wird gerade schon erstellt. Der Code kommt gleich.".to_string()
        }
        ScrimLobbyRequest::Open { join_code } => {
            format!("Die Lobby steht schon. Lobbycode: {join_code}")
        }
        ScrimLobbyRequest::Unavailable { .. } => {
            "Für dieses Match kann gerade keine Lobby erstellt werden.".to_string()
        }
    }
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for RuntimeAwareReplacementRequestResponseHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        match self.runtime_gate.interaction_route_fresh().await {
            Ok(InteractionRoute::RelayToTurnier) => self.relay_handler.handle(interaction).await,
            Ok(InteractionRoute::LegacyMutation) => {
                tracing::warn!(custom_id = %interaction.custom_id, "Scrim-Ersatzbutton im Legacy-Modus fail-closed ohne lokale Semantik");
                dl_discord::BridgeReply::ephemeral_text(
                    "Ersatzantworten werden hier nicht lokal verarbeitet. Bitte die aktuelle Turnier-Nachricht verwenden.",
                )
            }
            Err(error) => {
                tracing::warn!(%error, "Scrim-Runtime-Gate blockiert Ersatz-Interaction fail-closed");
                dl_discord::BridgeReply::ephemeral_text(
                    "Scrim-Planung ist gerade nicht eindeutig erreichbar. Bitte kurz später erneut versuchen.",
                )
            }
        }
    }
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for MatchRequestResponseHandler {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        match record_match_request_response(
            &self.pool,
            MatchRequestResponseInput {
                custom_id: interaction.custom_id,
                user_id: interaction.user_id,
                channel_id: interaction.channel_id,
                message_id: interaction.message_id,
            },
        )
        .await
        {
            Ok(outcome) => match_request_response_reply(outcome),
            Err(err) => {
                tracing::warn!(%err, "Scrim-Terminantwort konnte nicht gespeichert werden");
                dl_discord::BridgeReply::ephemeral_text("Antwort konnte nicht gespeichert werden.")
            }
        }
    }
}

pub fn scrim_lobby_timeouts(lookup: impl Fn(&str) -> Option<String>) -> ScrimLobbyTimeouts {
    let defaults = ScrimLobbyTimeouts::default();
    let wait = |key: &str, default: u64| {
        bounded_seconds(lookup(key), &SCRIM_LOBBY_WAIT_SECONDS_RANGE, default)
    };
    ScrimLobbyTimeouts {
        create_seconds: wait(
            "DL_SCRIM_LOBBY_CREATE_TIMEOUT_SECONDS",
            defaults.create_seconds,
        ),
        late_create_grace_seconds: wait(
            "DL_SCRIM_LOBBY_LATE_CREATE_GRACE_SECONDS",
            defaults.late_create_grace_seconds,
        ),
        invite_seconds: wait(
            "DL_SCRIM_LOBBY_INVITE_TIMEOUT_SECONDS",
            defaults.invite_seconds,
        ),
        spectator_seconds: wait(
            "DL_SCRIM_LOBBY_SPECTATOR_TIMEOUT_SECONDS",
            defaults.spectator_seconds,
        ),
        leave_seconds: wait(
            "DL_SCRIM_LOBBY_LEAVE_TIMEOUT_SECONDS",
            defaults.leave_seconds,
        ),
        result_seconds: wait("DL_SCRIM_RESULT_TIMEOUT_SECONDS", defaults.result_seconds),
        card_post_stale_seconds: bounded_seconds(
            lookup("DL_SCRIM_CARD_POST_STALE_SECONDS"),
            &SCRIM_CARD_POST_STALE_SECONDS_RANGE,
            defaults.card_post_stale_seconds,
        ),
    }
}

fn bounded_seconds(
    configured: Option<String>,
    range: &std::ops::RangeInclusive<u64>,
    default: u64,
) -> u64 {
    configured
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|seconds| range.contains(seconds))
        .unwrap_or(default)
}

#[derive(Clone, Copy)]
enum LagebildMode<'a> {
    Off,
    On(Option<&'a dyn dl_ai::ChatProvider>),
}

pub struct ScrimLagebildSettings {
    pub enabled: bool,
    pub ai: Option<Arc<dyn dl_ai::ChatProvider>>,
}

pub fn spawn(
    pool: PgPool,
    adapter: Arc<dl_discord::DiscordAdapter>,
    tempvoice: Arc<dl_voice::tempvoice::TempVoiceEngine>,
    voice_config: ScrimVoiceConfig,
    runtime_gate: ScrimRuntimeGate,
    lagebild: ScrimLagebildSettings,
    timeouts: ScrimLobbyTimeouts,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = time::interval(POLL_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            if let Err(err) = process_one_pending(
                &pool,
                adapter.as_ref(),
                tempvoice.as_ref(),
                voice_config,
                &timeouts,
                &runtime_gate,
                if lagebild.enabled {
                    LagebildMode::On(lagebild.ai.as_deref())
                } else {
                    LagebildMode::Off
                },
            )
            .await
            {
                tracing::warn!(%err, "Scrim-Match-Treiber-Tick fehlgeschlagen");
            }
        }
    })
}

enum FollowUpWork {
    Reminder(ClaimedMatchRequestReminder),
    Status(ClaimedMatchStatus),
    Batch(ClaimedMatchRequestBatch),
    Match(ClaimedMatch),
}

struct TickWork {
    first_match: Option<ClaimedMatch>,
    follow_up: Option<FollowUpWork>,
}

async fn process_one_pending(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
    voice_config: ScrimVoiceConfig,
    timeouts: &ScrimLobbyTimeouts,
    _runtime_gate: &ScrimRuntimeGate,
    lagebild: LagebildMode<'_>,
) -> anyhow::Result<()> {
    process_one_discord_outbox(pool, adapter).await?;
    let tick_guard = match begin_legacy_operational_tick(pool).await? {
        Some(tx) => tx,
        None => return Ok(()),
    };
    recover_stale_scrim_lobbies(pool, timeouts).await?;
    fail_stale_follow_up_posting(pool, timeouts.card_post_stale_seconds).await?;
    let work = claim_tick_work(pool).await?;
    tick_guard.commit().await?;

    let ctx = TickContext {
        pool,
        adapter,
        tempvoice,
        voice_config,
        timeouts,
        lagebild,
    };
    run_tick_work(&ctx, work).await;
    Ok(())
}

struct TickContext<'a> {
    pool: &'a PgPool,
    adapter: &'a dl_discord::DiscordAdapter,
    tempvoice: &'a dl_voice::tempvoice::TempVoiceEngine,
    voice_config: ScrimVoiceConfig,
    timeouts: &'a ScrimLobbyTimeouts,
    lagebild: LagebildMode<'a>,
}

async fn fail_stale_follow_up_posting(pool: &PgPool, stale_seconds: u64) -> anyhow::Result<()> {
    let stale_seconds = i64::try_from(stale_seconds)?;
    let batches = sqlx::query(
        r#"
        WITH stale AS (
            UPDATE scrim.match_request_batches
               SET status = $1,
                   updated_at = now()
             WHERE status = $2
               AND updated_at <= now() - make_interval(secs => $3::bigint)
            RETURNING id
        )
        UPDATE scrim.match_requests mr
           SET status = $1,
               updated_at = now()
          FROM stale
         WHERE mr.batch_id = stale.id
        "#,
    )
    .bind(MATCH_REQUEST_STATUS_POST_FAILED)
    .bind(MATCH_REQUEST_STATUS_POSTING)
    .bind(stale_seconds)
    .execute(pool)
    .await?
    .rows_affected();
    let reminders = sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $1,
               last_error = $4,
               updated_at = now()
         WHERE status = $2
           AND updated_at <= now() - make_interval(secs => $3::bigint)
        "#,
    )
    .bind(MATCH_REQUEST_REMINDER_STATUS_FAILED)
    .bind(MATCH_REQUEST_REMINDER_STATUS_POSTING)
    .bind(stale_seconds)
    .bind(INTERRUPTED_POSTING_ERROR)
    .execute(pool)
    .await?
    .rows_affected();
    let status_messages = sqlx::query(
        r#"
        UPDATE scrim.match_requests
           SET status_message_state = $1,
               status_message_last_error = $4,
               updated_at = now()
         WHERE status_message_state = $2
           AND updated_at <= now() - make_interval(secs => $3::bigint)
        "#,
    )
    .bind(MATCH_STATUS_MESSAGE_STATE_POST_FAILED)
    .bind(MATCH_STATUS_MESSAGE_STATE_POSTING)
    .bind(stale_seconds)
    .bind(INTERRUPTED_POSTING_ERROR)
    .execute(pool)
    .await?
    .rows_affected();
    if batches + reminders + status_messages > 0 {
        tracing::warn!(
            batches,
            reminders,
            status_messages,
            "Hängende Scrim-Versände als fehlgeschlagen markiert"
        );
    }
    Ok(())
}

async fn claim_tick_work(pool: &PgPool) -> anyhow::Result<TickWork> {
    let first_match = claim_next_pending_match(pool).await?;
    let follow_up = match claim_follow_up_work(pool).await {
        Ok(follow_up) => follow_up,
        Err(err) => {
            tracing::warn!(%err, "Scrim-Folgearbeit konnte nicht beansprucht werden");
            None
        }
    };
    Ok(TickWork {
        first_match,
        follow_up,
    })
}

async fn claim_follow_up_work(pool: &PgPool) -> anyhow::Result<Option<FollowUpWork>> {
    if let Some(reminder) = claim_next_pending_match_request_reminder(pool).await? {
        return Ok(Some(FollowUpWork::Reminder(reminder)));
    }
    if let Some(status) = claim_next_pending_match_status(pool).await? {
        return Ok(Some(FollowUpWork::Status(status)));
    }
    if let Some(batch) = claim_next_pending_match_request_batch(pool).await? {
        return Ok(Some(FollowUpWork::Batch(batch)));
    }
    Ok(claim_next_pending_match_or_result_retry(pool)
        .await?
        .map(FollowUpWork::Match))
}

async fn run_tick_work(ctx: &TickContext<'_>, work: TickWork) {
    if let Err(err) = cleanup_terminal_scrim_voice_channels(ctx.pool, ctx.tempvoice).await {
        tracing::warn!(%err, "Scrim-Voice-Aufräumen fehlgeschlagen");
    }
    if let Some(claim) = work.first_match {
        run_claimed_match(ctx, &claim).await;
    }
    let follow_up = match work.follow_up {
        Some(FollowUpWork::Reminder(reminder)) => {
            handle_match_request_reminder(ctx.pool, ctx.adapter, reminder).await
        }
        Some(FollowUpWork::Status(status)) => {
            handle_match_status(ctx.pool, ctx.adapter, status).await
        }
        Some(FollowUpWork::Batch(batch)) => {
            handle_match_request_batch(ctx.pool, ctx.adapter, batch).await
        }
        Some(FollowUpWork::Match(claim)) => {
            run_claimed_match(ctx, &claim).await;
            Ok(())
        }
        None => Ok(()),
    };
    if let Err(err) = follow_up {
        tracing::warn!(%err, "Scrim-Folgearbeit fehlgeschlagen");
    }
    if let LagebildMode::On(lagebild_ai) = ctx.lagebild {
        generate_weekly_lagebilder(ctx.pool, ctx.adapter, lagebild_ai).await;
    }
}

async fn run_claimed_match(ctx: &TickContext<'_>, claim: &ClaimedMatch) {
    if let Err(err) = handle_claimed_match(ctx, claim).await {
        tracing::warn!(%err, match_id = claim.match_id, "Scrim-Match-Schritt fehlgeschlagen");
    }
}

async fn generate_weekly_lagebilder(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    lagebild_ai: Option<&dyn dl_ai::ChatProvider>,
) {
    let channel_history = scrim_adapter::DiscordChannelHistory::new(adapter);
    match dl_squads::lagebild::generate_due_lagebilder(pool, lagebild_ai, Some(&channel_history), 1)
        .await
    {
        Ok(generated) if generated > 0 => {
            tracing::info!(generated, "Scrim-Lagebilder im Wochenlauf erzeugt");
        }
        Ok(_) => {}
        Err(err) => {
            tracing::error!(%err, "Scrim-Lagebild-Wochenlauf fehlgeschlagen");
        }
    }
}

async fn begin_legacy_operational_tick(
    pool: &PgPool,
) -> anyhow::Result<Option<Transaction<'_, Postgres>>> {
    let mut tx = pool.begin().await?;
    if !lock_transition_and_require_legacy(&mut tx).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

async fn lock_transition_and_require_legacy(
    tx: &mut Transaction<'_, Postgres>,
) -> anyhow::Result<bool> {
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(SCRIM_TRANSITION_LOCK_A)
        .bind(SCRIM_TRANSITION_LOCK_B)
        .execute(&mut **tx)
        .await?;
    let row = sqlx::query(
        r#"
        SELECT mode, operational_writer
          FROM scrim.runtime_control
         WHERE control_key = 'scrim_runtime'
        "#,
    )
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        tracing::warn!(
            "Scrim-Runtime-Gate blockiert lokalen Driver ohne Runtime-Zeile fail-closed"
        );
        return Ok(false);
    };
    let mode = row.get::<String, _>("mode");
    let writer = row.get::<String, _>("operational_writer");
    let legacy = scrim_adapter::legacy_driver_enabled_for_runtime(&mode, &writer);
    if !legacy {
        tracing::info!(
            mode,
            writer,
            "Scrim-Runtime-Gate blockiert lokalen Driver nach frischem DB-Read"
        );
    }
    Ok(legacy)
}

async fn claim_next_pending_match(pool: &PgPool) -> anyhow::Result<Option<ClaimedMatch>> {
    claim_next_match(pool, false).await
}

async fn claim_next_pending_match_or_result_retry(
    pool: &PgPool,
) -> anyhow::Result<Option<ClaimedMatch>> {
    claim_next_match(pool, true).await
}

async fn claim_next_match(
    pool: &PgPool,
    include_result_retries: bool,
) -> anyhow::Result<Option<ClaimedMatch>> {
    let row = sqlx::query(
        r#"
        WITH candidate AS (
            SELECT m.id,
                   CASE
                       WHEN m.lobby_state IN ($1, $2, $3, $12) THEN m.lobby_state
                       ELSE $7
                   END AS requested_state,
                   ta.discord_channel_id AS team_a_channel_id,
                   tb.discord_channel_id AS team_b_channel_id
              FROM scrim.matches m
              LEFT JOIN scrim.teams ta ON ta.id = m.team_a_id
              LEFT JOIN scrim.teams tb ON tb.id = m.team_b_id
             WHERE m.lobby_state IN ($1, $2, $3, $12)
                OR ($8::boolean AND (
                    (
                        m.lobby_state IN ($5, $7)
                        AND m.updated_at <= now() - interval '15 minutes'
                        AND NOT EXISTS (
                            SELECT 1
                              FROM scrim.match_result_refs result_ref
                             WHERE result_ref.match_id = m.id
                               AND result_ref.fetch_status = $14
                               AND result_ref.updated_at > now() - interval '15 minutes'
                        )
                        AND (
                            m.lobby_state = $5
                            OR (
                                m.result_wait_timed_out_at IS NULL
                                AND (
                                    NOT EXISTS (
                                        SELECT 1
                                          FROM scrim.match_result_refs result_ref
                                         WHERE result_ref.match_id = m.id
                                           AND result_ref.wait_timed_out_at IS NOT NULL
                                    )
                                    OR EXISTS (
                                        SELECT 1
                                          FROM scrim.match_result_refs result_ref
                                         WHERE result_ref.match_id = m.id
                                           AND result_ref.wait_timed_out_at IS NULL
                                           AND result_ref.fetch_status IN ($9, $10, $11, $14)
                                    )
                                )
                            )
                        )
                    )
                    OR EXISTS (
                        SELECT 1
                          FROM scrim.match_result_refs result_ref
                         WHERE result_ref.match_id = m.id
                           AND result_ref.fetch_status IN ($9, $10, $11, $14)
                           AND result_ref.wait_timed_out_at IS NULL
                           AND result_ref.updated_at <= now() - interval '15 minutes'
                           AND NOT EXISTS (
                               SELECT 1
                                 FROM scrim.match_result_selections selection
                                 JOIN scrim.match_result_refs selected_ref
                                   ON selected_ref.id = selection.result_ref_id
                                WHERE selection.match_id = result_ref.match_id
                                  AND (selected_ref.entered_at, selected_ref.id)
                                      > (result_ref.entered_at, result_ref.id)
                           )
                    )
                ))
             ORDER BY CASE WHEN m.lobby_state IN ($1, $2, $3, $12) THEN 0 ELSE 1 END,
                      COALESCE(m.updated_at, m.created_at),
                      m.id
             LIMIT 1
             FOR UPDATE OF m SKIP LOCKED
        )
        UPDATE scrim.matches m
	           SET lobby_state = CASE candidate.requested_state
	                    WHEN $1 THEN $4
	                    WHEN $2 THEN $5
	                    WHEN $3 THEN $6
	                    WHEN $7 THEN $5
	                    WHEN $12 THEN $13
	                    ELSE m.lobby_state
	               END,
               updated_at = now()
          FROM candidate
         WHERE m.id = candidate.id
        RETURNING m.id::bigint AS match_id,
                  candidate.requested_state,
                  candidate.team_a_channel_id,
                  candidate.team_b_channel_id
        "#,
    )
    .bind(STATE_START_REQUESTED)
    .bind(STATE_RESULT_REQUESTED)
    .bind(STATE_LOBBY_OPEN)
    .bind(STATE_STARTING)
    .bind(STATE_RESULT_FETCHING)
    .bind(STATE_LOBBY_POSTING)
    .bind(STATE_RESULT_FAILED)
    .bind(include_result_retries)
    .bind(MATCH_RESULT_REF_STATUS_FAILED)
    .bind(MATCH_RESULT_REF_STATUS_FETCHING)
    .bind(MATCH_RESULT_REF_STATUS_PENDING)
    .bind(STATE_CARD_REQUESTED)
    .bind(STATE_CARD_POSTING)
    .bind(MATCH_RESULT_REF_STATUS_WAITING)
    .fetch_optional(pool)
    .await
    .context("Scrim-Match-Claim fehlgeschlagen")?;

    let Some(row) = row else {
        return Ok(None);
    };
    let requested_state: String = row.get("requested_state");
    let action = ScrimDriverAction::from_requested_state(&requested_state)
        .ok_or_else(|| anyhow!("unerwarteter Scrim-Claim-State: {requested_state}"))?;
    Ok(Some(ClaimedMatch {
        match_id: row.get("match_id"),
        action,
        team_channels: target_channels(row.get("team_a_channel_id"), row.get("team_b_channel_id")),
    }))
}

async fn handle_claimed_match(ctx: &TickContext<'_>, claim: &ClaimedMatch) -> anyhow::Result<()> {
    let (pool, adapter) = (ctx.pool, ctx.adapter);
    match claim.action {
        ScrimDriverAction::PostLobbyCard => handle_lobby_card(pool, adapter, claim).await,
        ScrimDriverAction::PostLobbyCode => handle_lobby_code(pool, adapter, claim).await,
        ScrimDriverAction::Start => handle_start(ctx, claim).await,
        ScrimDriverAction::FetchResult => {
            handle_result(
                pool,
                adapter,
                ctx.tempvoice,
                claim,
                ctx.lagebild,
                ctx.timeouts,
            )
            .await
        }
    }
}

async fn handle_lobby_card(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    claim: &ClaimedMatch,
) -> anyhow::Result<()> {
    if claim.team_channels.is_empty() {
        set_lobby_state(
            pool,
            claim.match_id,
            STATE_CARD_POSTING,
            STATE_CARD_POST_FAILED,
        )
        .await?;
        post_log(
            adapter,
            missing_target_message(claim.match_id, "lobby_card", line!()),
            claim.match_id,
        )
        .await;
        return Ok(());
    }
    let (team_a, team_b) = load_match_team_names(pool, claim.match_id).await?;
    let body = lobby_card_body(claim.match_id, &team_a, &team_b);
    let mut stored = load_lobby_code_message_ids(pool, claim.match_id).await?;
    let errors = upsert_team_messages(adapter, &mut stored, &claim.team_channels, &body).await;
    let state = if errors.is_empty() {
        STATE_CARD_POSTED
    } else {
        STATE_CARD_POST_FAILED
    };
    if !save_lobby_code_message_ids(pool, claim.match_id, &stored, STATE_CARD_POSTING, state)
        .await?
    {
        return Ok(());
    }
    if !errors.is_empty() {
        post_log(
            adapter,
            lobby_card_failure_message(claim.match_id, &errors.join("; ")),
            claim.match_id,
        )
        .await;
    }
    Ok(())
}

async fn load_match_team_names(pool: &PgPool, match_id: i64) -> anyhow::Result<(String, String)> {
    let row = sqlx::query(
        r#"
        SELECT COALESCE(ta.name, 'Team A') AS team_a_name,
               COALESCE(tb.name, 'Team B') AS team_b_name
          FROM scrim.matches m
          LEFT JOIN scrim.teams ta ON ta.id = m.team_a_id
          LEFT JOIN scrim.teams tb ON tb.id = m.team_b_id
         WHERE m.id = $1
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .fetch_one(pool)
    .await
    .with_context(|| format!("Scrim-Teamnamen-Lookup fehlgeschlagen: {match_id}"))?;
    Ok((row.get("team_a_name"), row.get("team_b_name")))
}

async fn handle_lobby_code(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    claim: &ClaimedMatch,
) -> anyhow::Result<()> {
    let Some(code) = load_lobby_code(pool, claim.match_id).await? else {
        set_lobby_state(
            pool,
            claim.match_id,
            STATE_LOBBY_POSTING,
            STATE_LOBBY_POST_FAILED,
        )
        .await?;
        post_log(
            adapter,
            lobby_code_failure_message(claim.match_id, "Lobbycode fehlt", line!()),
            claim.match_id,
        )
        .await;
        return Ok(());
    };
    if claim.team_channels.is_empty() {
        set_lobby_state(
            pool,
            claim.match_id,
            STATE_LOBBY_POSTING,
            STATE_LOBBY_POST_FAILED,
        )
        .await?;
        post_log(
            adapter,
            missing_target_message(claim.match_id, "lobby_code", line!()),
            claim.match_id,
        )
        .await;
        return Ok(());
    }

    match sync_lobby_code_messages(pool, adapter, claim.match_id, &claim.team_channels, &code).await
    {
        Ok(result) => {
            let state = if result.errors.is_empty() {
                STATE_LOBBY_POSTED
            } else {
                STATE_LOBBY_POST_FAILED
            };
            if !save_lobby_code_message_ids(
                pool,
                claim.match_id,
                &result.message_ids,
                STATE_LOBBY_POSTING,
                state,
            )
            .await?
            {
                return Ok(());
            }
            if result.errors.is_empty() {
                post_log(
                    adapter,
                    lobby_code_success_log_message(
                        claim.match_id,
                        &code,
                        result.message_ids.len(),
                        line!(),
                    ),
                    claim.match_id,
                )
                .await;
            } else {
                post_log(
                    adapter,
                    lobby_code_failure_message(claim.match_id, &result.errors.join("; "), line!()),
                    claim.match_id,
                )
                .await;
            }
        }
        Err(err) => {
            set_lobby_state(
                pool,
                claim.match_id,
                STATE_LOBBY_POSTING,
                STATE_LOBBY_POST_FAILED,
            )
            .await?;
            post_log(
                adapter,
                lobby_code_failure_message(claim.match_id, &err, line!()),
                claim.match_id,
            )
            .await;
        }
    }
    Ok(())
}

async fn claim_next_pending_match_request_batch(
    pool: &PgPool,
) -> anyhow::Result<Option<ClaimedMatchRequestBatch>> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        r#"
        WITH candidate AS (
            SELECT id
              FROM scrim.match_request_batches
             WHERE status = $1
               AND deadline_at > now()
             ORDER BY created_at, id
             LIMIT 1
             FOR UPDATE SKIP LOCKED
        )
        UPDATE scrim.match_request_batches b
           SET status = $2,
               updated_at = now()
          FROM candidate
         WHERE b.id = candidate.id
        RETURNING b.id::bigint AS batch_id,
                  b.template,
                  b.deadline_at
        "#,
    )
    .bind(MATCH_REQUEST_STATUS_DRAFT)
    .bind(MATCH_REQUEST_STATUS_POSTING)
    .fetch_optional(&mut *tx)
    .await
    .context("Scrim-Match-Abfrage-Claim fehlgeschlagen")?;

    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let batch_id: i64 = row.get("batch_id");
    let request_rows = sqlx::query(
        r#"
        SELECT mr.id::bigint AS request_id,
               mr.slot_options,
               ta.id::bigint AS team_a_id,
               ta.name AS team_a_name,
               ta.discord_channel_id AS team_a_channel_id,
               tb.id::bigint AS team_b_id,
               tb.name AS team_b_name,
               tb.discord_channel_id AS team_b_channel_id
          FROM scrim.match_requests mr
          JOIN scrim.teams ta ON ta.id = mr.team_a_id
          LEFT JOIN scrim.teams tb ON tb.id = mr.team_b_id
         WHERE mr.batch_id = $1
           AND mr.status = $2
         ORDER BY mr.id
        "#,
    )
    .bind(i32::try_from(batch_id)?)
    .bind(MATCH_REQUEST_STATUS_DRAFT)
    .fetch_all(&mut *tx)
    .await
    .context("Scrim-Match-Abfragen laden")?;
    tx.commit().await?;

    let mut requests = Vec::with_capacity(request_rows.len());
    for row in request_rows {
        let team_a_id: i64 = row.get("team_a_id");
        let team_a_name: String = row.get("team_a_name");
        let team_b_id: Option<i64> = row.get("team_b_id");
        let team_b_name: Option<String> = row.get("team_b_name");
        let mut targets = Vec::new();
        let mut missing_targets = Vec::new();
        if let Some(channel_id) = valid_channel_id(row.get("team_a_channel_id")) {
            targets.push(MatchRequestTarget {
                team_id: team_a_id,
                team_name: team_a_name.clone(),
                channel_id,
                opponent_name: team_b_name.clone(),
            });
        } else {
            missing_targets.push(team_a_name.clone());
        }
        if let (Some(team_id), Some(team_name)) = (team_b_id, team_b_name.clone()) {
            if let Some(channel_id) = valid_channel_id(row.get("team_b_channel_id")) {
                targets.push(MatchRequestTarget {
                    team_id,
                    team_name,
                    channel_id,
                    opponent_name: Some(team_a_name),
                });
            } else {
                missing_targets.push(team_name);
            }
        }
        requests.push(ClaimedMatchRequest {
            request_id: row.get("request_id"),
            slot_options: row.get("slot_options"),
            targets,
            missing_targets,
        });
    }

    Ok(Some(ClaimedMatchRequestBatch {
        batch_id,
        template: row.get("template"),
        deadline_at: row.get("deadline_at"),
        requests,
    }))
}

async fn handle_match_request_batch(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    batch: ClaimedMatchRequestBatch,
) -> anyhow::Result<()> {
    let result = send_match_request_batch(adapter, &batch).await;
    if !result.posts.is_empty() {
        save_match_request_posts(
            pool,
            batch.batch_id,
            &result.posts,
            if result.errors.is_empty() {
                MATCH_REQUEST_STATUS_OPEN
            } else {
                MATCH_REQUEST_STATUS_POST_FAILED
            },
        )
        .await?;
    }
    if result.errors.is_empty() {
        post_log(
            adapter,
            match_request_success_log_message(batch.batch_id, result.posts.len(), line!()),
            batch.batch_id,
        )
        .await;
    } else {
        if result.posts.is_empty() {
            set_match_request_batch_status(pool, batch.batch_id, MATCH_REQUEST_STATUS_POST_FAILED)
                .await?;
        }
        post_log(
            adapter,
            match_request_failure_message(batch.batch_id, &result.errors.join("; "), line!()),
            batch.batch_id,
        )
        .await;
    }
    Ok(())
}

async fn claim_next_pending_match_request_reminder(
    pool: &PgPool,
) -> anyhow::Result<Option<ClaimedMatchRequestReminder>> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        r#"
        SELECT r.id::bigint AS reminder_id,
               r.request_id::bigint AS request_id,
               r.team_id::bigint AS team_id,
               r.template,
               r.target_participant_ids,
               r.target_role_id,
               r.discord_channel_id,
               r.source_message_id,
               mr.status AS request_status,
               t.name AS team_name
          FROM scrim.match_request_reminders r
          JOIN scrim.match_requests mr ON mr.id = r.request_id
          JOIN scrim.teams t ON t.id = r.team_id
         WHERE r.status = $1
           AND r.scheduled_for <= now()
         ORDER BY r.scheduled_for, r.id
         LIMIT 1
         FOR UPDATE OF r, mr SKIP LOCKED
        "#,
    )
    .bind(MATCH_REQUEST_REMINDER_STATUS_APPROVED)
    .fetch_optional(&mut *tx)
    .await
    .context("Scrim-Reminder-Claim fehlgeschlagen")?;

    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let reminder_id = row.get::<i64, _>("reminder_id");
    let request_id = row.get::<i64, _>("request_id");
    let team_id = row.get::<i64, _>("team_id");
    let request_status = row.get::<String, _>("request_status");
    if !matches!(
        request_status.as_str(),
        MATCH_REQUEST_STATUS_OPEN | MATCH_REQUEST_STATUS_POST_FAILED
    ) {
        cancel_match_request_reminder(&mut tx, reminder_id, "Terminabfrage geschlossen").await?;
        tx.commit().await?;
        tracing::info!(
            reminder_id,
            request_id,
            team_id,
            action = "cancelled",
            reason = "request_closed",
            "Scrim-Reminder nicht gepostet"
        );
        return Ok(None);
    }
    let approved_participant_ids = row.get::<Vec<i32>, _>("target_participant_ids");
    let missing_rows = sqlx::query(
        r#"
        SELECT p.id, p.discord_id
          FROM scrim.participants p
         WHERE p.id = ANY($1)
           AND NOT EXISTS (
                SELECT 1
                  FROM scrim.match_request_responses response
                 WHERE response.request_id = $2
                   AND response.team_id = $3
                   AND response.participant_id = p.id
           )
         ORDER BY array_position($1, p.id), p.id
        "#,
    )
    .bind(&approved_participant_ids)
    .bind(i32::try_from(request_id)?)
    .bind(i32::try_from(team_id)?)
    .fetch_all(&mut *tx)
    .await?;
    if missing_rows.is_empty() {
        cancel_match_request_reminder(&mut tx, reminder_id, "Keine offenen Antworten mehr").await?;
        tx.commit().await?;
        tracing::info!(
            reminder_id,
            request_id,
            team_id,
            action = "cancelled",
            reason = "no_missing_answers",
            "Scrim-Reminder nicht gepostet"
        );
        return Ok(None);
    }

    let target_participant_ids = missing_rows
        .iter()
        .map(|missing| missing.get::<i32, _>("id"))
        .collect::<Vec<_>>();
    let target_discord_user_ids = missing_rows
        .iter()
        .filter_map(|missing| missing.get::<Option<i64>, _>("discord_id"))
        .filter(|id| *id > 0)
        .collect::<Vec<_>>();
    let target_kind = if target_discord_user_ids.len() == target_participant_ids.len() {
        "members"
    } else {
        "team"
    };
    let target_role_id = row
        .get::<Option<i64>, _>("target_role_id")
        .and_then(|id| u64::try_from(id).ok().filter(|id| *id > 0));
    let stored_target_user_ids = if target_kind == "members" {
        target_discord_user_ids
    } else {
        Vec::new()
    };
    if target_kind == "team" && target_role_id.is_none() {
        fail_unaddressable_match_request_reminder(
            &mut tx,
            reminder_id,
            &target_participant_ids,
            "Keine pingbare Teamrolle hinterlegt",
        )
        .await?;
        tx.commit().await?;
        tracing::warn!(
            reminder_id,
            request_id,
            team_id,
            target_kind = "team",
            action = "failed",
            "Scrim-Reminder ohne pingbares Ziel nicht gepostet"
        );
        return Ok(None);
    }
    sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $2,
               target_kind = $3,
               target_participant_ids = $4,
               target_discord_user_ids = $5,
               missing_count = $6,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(reminder_id)
    .bind(MATCH_REQUEST_REMINDER_STATUS_POSTING)
    .bind(target_kind)
    .bind(&target_participant_ids)
    .bind(&stored_target_user_ids)
    .bind(i32::try_from(target_participant_ids.len())?)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let target_user_ids = stored_target_user_ids
        .into_iter()
        .filter_map(|id| u64::try_from(id).ok().filter(|id| *id > 0))
        .collect();
    Ok(Some(ClaimedMatchRequestReminder {
        reminder_id,
        request_id,
        team_id,
        template: row.get("template"),
        team_name: row.get("team_name"),
        channel_id: u64::try_from(row.get::<i64, _>("discord_channel_id"))
            .context("Scrim-Reminder-Channel-ID ungültig")?,
        source_message_id: u64::try_from(row.get::<i64, _>("source_message_id"))
            .context("Scrim-Reminder-Source-Message-ID ungültig")?,
        target_kind: target_kind.to_string(),
        target_user_ids,
        target_role_id,
    }))
}

async fn fail_unaddressable_match_request_reminder(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    reminder_id: i64,
    target_participant_ids: &[i32],
    reason: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $2,
               target_kind = 'team',
               target_participant_ids = $3,
               target_discord_user_ids = '{}',
               missing_count = $4,
               last_error = $5,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(reminder_id)
    .bind(MATCH_REQUEST_REMINDER_STATUS_FAILED)
    .bind(target_participant_ids)
    .bind(i32::try_from(target_participant_ids.len())?)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn cancel_match_request_reminder(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    reminder_id: i64,
    reason: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $2,
               missing_count = 0,
               target_discord_user_ids = '{}',
               last_error = $3,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(reminder_id)
    .bind(MATCH_REQUEST_REMINDER_STATUS_CANCELLED)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn handle_match_request_reminder(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    reminder: ClaimedMatchRequestReminder,
) -> anyhow::Result<()> {
    let content = match_request_reminder_message(
        &reminder.template,
        &reminder.team_name,
        &reminder.target_user_ids,
        reminder.target_role_id,
    )?;
    let mut body = match_request_reminder_body(
        &content,
        reminder.source_message_id,
        &reminder.target_user_ids,
    );
    if reminder.target_user_ids.is_empty() {
        body.insert(
            "allowed_mentions".to_string(),
            reminder.target_role_id.map_or_else(
                || json!({ "parse": [], "replied_user": false }),
                |role_id| json!({ "parse": [], "roles": [role_id.to_string()], "replied_user": false }),
            ),
        );
    }
    let effect_payload = discord_effect_payload(
        "match_request_reminder",
        "post",
        reminder.channel_id,
        None,
        &body,
    );
    let outbox_id =
        enqueue_match_request_reminder_effect(pool, reminder.reminder_id, &effect_payload).await?;

    match adapter.send_raw_public(reminder.channel_id, &body).await {
        Ok(message_id) => {
            save_match_request_reminder_success(pool, reminder.reminder_id, message_id).await?;
            if let Err(err) = mark_pending_discord_effect_delivered(
                pool,
                outbox_id,
                &effect_payload,
                reminder.channel_id,
                message_id,
            )
            .await
            {
                tracing::warn!(%err, reminder_id = reminder.reminder_id, outbox_id, "Scrim-Reminder-Outbox-Receipt konnte nicht bestaetigt werden");
            }
            post_log(
                adapter,
                match_request_reminder_success_log_message(
                    reminder.reminder_id,
                    reminder.request_id,
                    reminder.team_id,
                    &reminder.target_kind,
                    line!(),
                ),
                reminder.request_id,
            )
            .await;
        }
        Err(err) => {
            if let Err(mark_err) =
                mark_pending_discord_effect_uncertain(pool, adapter, outbox_id, &err).await
            {
                tracing::warn!(%mark_err, reminder_id = reminder.reminder_id, outbox_id, "Scrim-Reminder-Outbox-Fehler konnte nicht gespeichert werden");
            }
            save_match_request_reminder_failure(pool, reminder.reminder_id, &err).await?;
            post_log(
                adapter,
                match_request_reminder_failure_log_message(
                    reminder.reminder_id,
                    reminder.request_id,
                    &err,
                    line!(),
                ),
                reminder.request_id,
            )
            .await;
        }
    }
    Ok(())
}

async fn enqueue_match_request_reminder_effect(
    pool: &PgPool,
    reminder_id: i64,
    payload: &Value,
) -> anyhow::Result<i64> {
    let payload_hash = scrim_payload_hash(payload);
    let idempotency_key = format!("scrimreminder:v1:{reminder_id}");
    let mut tx = pool.begin().await?;
    let outbox_id: i64 = sqlx::query_scalar(
        r#"
        INSERT INTO scrim.outbox_effects(
            effect_type, idempotency_key, idempotency_generation, payload_hash,
            payload, state, lease_owner, lease_until, attempts, command_receipt_id, remote_system
        )
        VALUES('discord_scrim_effect', $1, 0, $2, $3::jsonb, 'leased', $4, now() + interval '30 seconds', 1, NULL, 'discord')
        RETURNING id
        "#,
    )
    .bind(idempotency_key)
    .bind(&payload_hash)
    .bind(payload)
    .bind(DIRECT_DISCORD_EFFECT_LEASE_OWNER)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO scrim.match_request_reminder_effects(reminder_id, outbox_effect_id)
        VALUES($1, $2)
        "#,
    )
    .bind(reminder_id)
    .bind(outbox_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(outbox_id)
}

async fn claim_next_pending_match_status(
    pool: &PgPool,
) -> anyhow::Result<Option<ClaimedMatchStatus>> {
    let row = sqlx::query(
        r#"
        WITH candidate AS (
            SELECT mr.id,
                   mr.team_a_id,
                   ta.name AS team_a_name,
                   ta.discord_channel_id AS team_a_channel_id,
                   mr.team_b_id,
                   tb.name AS team_b_name,
                   tb.discord_channel_id AS team_b_channel_id,
                   mr.slot_options,
                   mr.released_slot_index,
                   mr.released_slot,
                   mr.team_query_message_ids,
                   mr.team_status_message_ids,
                   approval.id AS publication_approval_id
              FROM scrim.match_requests mr
              JOIN scrim.teams ta ON ta.id = mr.team_a_id
              LEFT JOIN scrim.teams tb ON tb.id = mr.team_b_id
              JOIN scrim.status_publication_approvals approval
                ON approval.target_kind = 'match_request'
               AND approval.target_id = mr.id::text
               AND approval.status_kind = 'match_status'
               AND approval.decision = 'approved'
             WHERE mr.status = $3
               AND mr.released_at IS NOT NULL
               AND mr.released_slot_index IS NOT NULL
               AND mr.status_message_state = $1
             ORDER BY mr.released_at, mr.id
             LIMIT 1
             FOR UPDATE OF mr SKIP LOCKED
        )
        UPDATE scrim.match_requests mr
           SET status_message_state = $2,
               status_message_last_error = NULL,
               updated_at = now()
         FROM candidate
         WHERE mr.id = candidate.id
        RETURNING mr.id::bigint AS request_id,
                  candidate.team_a_id::bigint AS team_a_id,
                  candidate.team_a_name,
                  candidate.team_a_channel_id,
                  candidate.team_b_id::bigint AS team_b_id,
                  candidate.team_b_name,
                  candidate.team_b_channel_id,
                  candidate.slot_options,
                  candidate.released_slot_index,
                  candidate.released_slot,
                  candidate.team_query_message_ids,
                  candidate.team_status_message_ids,
                  candidate.publication_approval_id::bigint AS publication_approval_id
        "#,
    )
    .bind(MATCH_STATUS_MESSAGE_STATE_PENDING)
    .bind(MATCH_STATUS_MESSAGE_STATE_POSTING)
    .bind(MATCH_REQUEST_STATUS_CLOSED)
    .fetch_optional(pool)
    .await
    .context("Scrim-Match-Status-Claim fehlgeschlagen")?;

    let Some(row) = row else {
        return Ok(None);
    };
    let request_id: i64 = row.get("request_id");
    let team_a_id: i64 = row.get("team_a_id");
    let team_a_name: String = row.get("team_a_name");
    let team_a_channel_id: Option<i64> = row.get("team_a_channel_id");
    let team_b_id: Option<i64> = row.get("team_b_id");
    let team_b_name: Option<String> = row.get("team_b_name");
    let team_b_channel_id: Option<i64> = row.get("team_b_channel_id");
    let released_slot_index: i32 = row
        .get::<Option<i32>, _>("released_slot_index")
        .ok_or_else(|| anyhow!("freigegebener Slot fehlt fuer Request {request_id}"))?;
    let slot_options: Value = row.get("slot_options");
    let released_slot: Value = row
        .get::<Option<Value>, _>("released_slot")
        .or_else(|| {
            usize::try_from(released_slot_index)
                .ok()
                .and_then(|index| slot_options.as_array()?.get(index).cloned())
        })
        .ok_or_else(|| anyhow!("freigegebener Slot ungueltig fuer Request {request_id}"))?;
    let query_message_ids: Value = row.get("team_query_message_ids");
    let status_message_ids: Value = row.get("team_status_message_ids");

    let mut team_infos = vec![(team_a_id, team_a_name.clone(), team_a_channel_id)];
    if let (Some(team_id), Some(team_name)) = (team_b_id, team_b_name.clone()) {
        team_infos.push((team_id, team_name, team_b_channel_id));
    }
    let team_ids = team_infos
        .iter()
        .map(|(team_id, _, _)| i32::try_from(*team_id))
        .collect::<Result<Vec<_>, _>>()?;

    let member_rows = sqlx::query(
        r#"
        SELECT tm.team_id,
               p.id AS participant_id,
               p.display_name,
               tm.is_bench
          FROM scrim.team_members tm
          JOIN scrim.participants p ON p.id = tm.participant_id
         WHERE tm.team_id = ANY($1)
         ORDER BY tm.team_id ASC, tm.is_bench ASC, p.display_name ASC, p.id ASC
        "#,
    )
    .bind(&team_ids)
    .fetch_all(pool)
    .await?;
    let mut members = BTreeMap::<i64, Vec<MatchStatusMember>>::new();
    for member in member_rows {
        members
            .entry(i64::from(member.get::<i32, _>("team_id")))
            .or_default()
            .push(MatchStatusMember {
                participant_id: i64::from(member.get::<i32, _>("participant_id")),
                display_name: member.get("display_name"),
                is_bench: member.get("is_bench"),
            });
    }

    let response_rows = sqlx::query(
        r#"
        SELECT team_id, participant_id, slot_index, response
          FROM scrim.match_request_responses
         WHERE request_id = $1
           AND team_id = ANY($2)
        "#,
    )
    .bind(i32::try_from(request_id)?)
    .bind(&team_ids)
    .fetch_all(pool)
    .await?;
    let mut responses = BTreeMap::<i64, Vec<MatchStatusResponse>>::new();
    for response in response_rows {
        responses
            .entry(i64::from(response.get::<i32, _>("team_id")))
            .or_default()
            .push(MatchStatusResponse {
                participant_id: i64::from(response.get::<i32, _>("participant_id")),
                slot_index: response.get("slot_index"),
                response: response.get("response"),
            });
    }

    let mut targets = Vec::new();
    let mut missing_targets = Vec::new();
    for (team_id, team_name, channel_id) in &team_infos {
        let Some(channel_id) = valid_channel_id(*channel_id) else {
            missing_targets.push(format!("{team_name}: Teamkanal fehlt"));
            continue;
        };
        let Some((query_channel_id, query_message_id)) =
            message_ids_for_team(&query_message_ids, *team_id)
        else {
            missing_targets.push(format!("{team_name}: Terminabfrage fehlt"));
            continue;
        };
        let status_message_id = message_ids_for_team(&status_message_ids, *team_id).and_then(
            |(stored_channel_id, message_id)| {
                (stored_channel_id == channel_id).then_some(message_id)
            },
        );
        targets.push(MatchStatusTarget {
            team_id: *team_id,
            team_name: team_name.clone(),
            channel_id,
            query_channel_id,
            query_message_id,
            status_message_id,
        });
    }

    let teams = team_infos
        .iter()
        .map(|(team_id, team_name, _)| {
            match_status_team(
                *team_id,
                team_name,
                members.get(team_id).map(Vec::as_slice).unwrap_or(&[]),
                responses.get(team_id).map(Vec::as_slice).unwrap_or(&[]),
                released_slot_index,
            )
        })
        .collect();

    Ok(Some(ClaimedMatchStatus {
        request_id,
        publication_approval_id: row.get("publication_approval_id"),
        team_a_name,
        team_b_name,
        released_slot,
        teams,
        targets,
        missing_targets,
    }))
}

fn match_status_team(
    team_id: i64,
    team_name: &str,
    members: &[MatchStatusMember],
    responses: &[MatchStatusResponse],
    released_slot_index: i32,
) -> MatchStatusTeam {
    let mut confirmed = Vec::new();
    let mut needs = Vec::new();
    let mut no_slot_count = 0usize;
    for member in members.iter().filter(|member| !member.is_bench) {
        let member_responses = responses
            .iter()
            .filter(|response| response.participant_id == member.participant_id)
            .collect::<Vec<_>>();
        if member_responses.iter().any(|response| {
            response.response == "available" && response.slot_index == released_slot_index
        }) {
            confirmed.push(member.display_name.clone());
            continue;
        }
        let reason = if member_responses
            .iter()
            .any(|response| response.response == "unavailable" && response.slot_index == -1)
        {
            no_slot_count += 1;
            "Kein Slot passt"
        } else if member_responses.is_empty() {
            "Antwort fehlt"
        } else {
            "Für finalen Slot nicht zugesagt"
        };
        needs.push(MatchStatusNeed {
            display_name: member.display_name.clone(),
            reason: reason.to_string(),
        });
    }
    MatchStatusTeam {
        team_id,
        team_name: team_name.to_string(),
        confirmed,
        needs,
        no_slot_count,
    }
}

async fn handle_match_status(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    status: ClaimedMatchStatus,
) -> anyhow::Result<()> {
    let result = sync_match_status_messages(pool, adapter, &status).await;
    let mut errors = status.missing_targets.clone();
    errors.extend(result.errors);
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    save_match_status_messages(pool, status.request_id, &result.posts, error.as_deref()).await?;
    if error.is_none() {
        mark_status_publication_published(pool, status.publication_approval_id).await?;
    }

    if let Some(reason) = error {
        post_log(
            adapter,
            match_status_failure_log_message(status.request_id, &reason, line!()),
            status.request_id,
        )
        .await;
    } else {
        post_log(
            adapter,
            match_status_success_log_message(status.request_id, result.posts.len(), line!()),
            status.request_id,
        )
        .await;
    }
    Ok(())
}

async fn sync_match_status_messages(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    status: &ClaimedMatchStatus,
) -> MatchStatusSyncResult {
    let mut posts = Vec::new();
    let mut errors = Vec::new();
    if status.targets.is_empty() {
        errors.push("kein Teamkanal mit Terminabfrage".to_string());
    }
    for target in &status.targets {
        let content = match match_status_message(status, target) {
            Ok(content) => content,
            Err(err) => {
                errors.push(format!("request {}: {err}", status.request_id));
                continue;
            }
        };
        let body = match_status_body(&content);
        let effect_payload = discord_effect_payload(
            "match_status",
            if target.status_message_id.is_some() {
                "edit"
            } else {
                "post"
            },
            target.channel_id,
            target.status_message_id,
            &body,
        );
        let outbox_id =
            match enqueue_status_publication_effect(pool, status, target, &effect_payload).await {
                Ok(outbox_id) => outbox_id,
                Err(err) => {
                    errors.push(format!("outbox {}: {err}", target.team_id));
                    continue;
                }
            };
        if let Some(message_id) = target.status_message_id {
            match adapter
                .edit_raw_public(target.channel_id, message_id, &body)
                .await
            {
                Ok(()) => {
                    if let Err(err) = mark_pending_discord_effect_delivered(
                        pool,
                        outbox_id,
                        &effect_payload,
                        target.channel_id,
                        message_id,
                    )
                    .await
                    {
                        errors.push(format!(
                            "receipt {}/{}: {err}",
                            target.channel_id, message_id
                        ));
                    }
                    posts.push(MatchStatusPost {
                        team_id: target.team_id,
                        channel_id: target.channel_id,
                        message_id,
                    })
                }
                Err(err) => {
                    let error = format!("edit {}/{}: {err}", target.channel_id, message_id);
                    if let Err(mark_err) =
                        mark_pending_discord_effect_uncertain(pool, adapter, outbox_id, &error)
                            .await
                    {
                        errors.push(format!("outbox-error {}: {mark_err}", target.team_id));
                    }
                    errors.push(error);
                }
            }
        } else {
            match adapter.send_raw_public(target.channel_id, &body).await {
                Ok(message_id) => {
                    if let Err(err) = mark_pending_discord_effect_delivered(
                        pool,
                        outbox_id,
                        &effect_payload,
                        target.channel_id,
                        message_id,
                    )
                    .await
                    {
                        errors.push(format!(
                            "receipt {}/{}: {err}",
                            target.channel_id, message_id
                        ));
                    }
                    posts.push(MatchStatusPost {
                        team_id: target.team_id,
                        channel_id: target.channel_id,
                        message_id,
                    })
                }
                Err(err) => {
                    let error = format!("post {}: {err}", target.channel_id);
                    if let Err(mark_err) =
                        mark_pending_discord_effect_uncertain(pool, adapter, outbox_id, &error)
                            .await
                    {
                        errors.push(format!("outbox-error {}: {mark_err}", target.team_id));
                    }
                    errors.push(error);
                }
            }
        }
    }
    MatchStatusSyncResult { posts, errors }
}

async fn enqueue_status_publication_effect(
    pool: &PgPool,
    status: &ClaimedMatchStatus,
    target: &MatchStatusTarget,
    payload: &Value,
) -> anyhow::Result<i64> {
    let payload_hash = scrim_payload_hash(payload);
    let idempotency_key = format!(
        "scrimstatus:v1:request:{}:team:{}",
        status.request_id, target.team_id
    );
    let outbox_id = sqlx::query_scalar(
        r#"
        WITH next_generation AS (
            SELECT COALESCE(MAX(idempotency_generation) + 1, 0) AS generation
              FROM scrim.outbox_effects
             WHERE effect_type = 'discord_scrim_effect'
               AND idempotency_key = $1
        )
        INSERT INTO scrim.outbox_effects(
            effect_type, idempotency_key, idempotency_generation, payload_hash,
            payload, state, lease_owner, lease_until, attempts, command_receipt_id, remote_system
        )
        SELECT 'discord_scrim_effect', $1, generation, $2, $3::jsonb,
               'leased', $4, now() + interval '30 seconds', 1, NULL, 'discord'
          FROM next_generation
        RETURNING id
        "#,
    )
    .bind(idempotency_key)
    .bind(payload_hash)
    .bind(payload)
    .bind(DIRECT_DISCORD_EFFECT_LEASE_OWNER)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"
        INSERT INTO scrim.status_publication_effects(status_publication_approval_id, outbox_effect_id)
        VALUES($1, $2)
        ON CONFLICT DO NOTHING
        "#,
    )
    .bind(status.publication_approval_id)
    .bind(outbox_id)
    .execute(pool)
    .await?;
    Ok(outbox_id)
}

async fn mark_pending_discord_effect_delivered(
    pool: &PgPool,
    outbox_id: i64,
    payload: &Value,
    channel_id: u64,
    message_id: u64,
) -> anyhow::Result<()> {
    let payload_hash = scrim_payload_hash(payload);
    let remote_message_id = format!("discord:{channel_id}:{message_id}");
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'delivered',
               lease_owner = NULL,
               lease_until = NULL,
               remote_system = 'discord',
               remote_message_id = $2,
               updated_at = now(),
               delivered_at = now()
          WHERE id = $1
            AND state IN ('pending', 'leased')
        "#,
    )
    .bind(outbox_id)
    .bind(&remote_message_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(anyhow!(
            "Discord-Outbox {outbox_id} konnte nicht delivered markiert werden"
        ));
    }
    reconcile_discord_effect_links_tx(&mut tx, outbox_id).await?;
    sqlx::query(
        r#"
        INSERT INTO scrim.effect_receipts(
            outbox_effect_id, remote_system, remote_message_id, payload_hash,
            receipt_payload, status, observed_at
        )
        VALUES($1, 'discord', $2, $3, $4::jsonb, 'confirmed', now())
        ON CONFLICT (remote_system, remote_message_id) WHERE remote_message_id IS NOT NULL DO NOTHING
        "#,
    )
    .bind(outbox_id)
    .bind(&remote_message_id)
    .bind(payload_hash)
    .bind(json!({"channel_id": channel_id.to_string(), "message_id": message_id.to_string()}))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn reconcile_discord_effect_links_tx(
    tx: &mut Transaction<'_, Postgres>,
    outbox_id: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        WITH reconciled_reminder AS (
            UPDATE scrim.match_request_reminder_effects
               SET reconciled_at = now()
             WHERE outbox_effect_id = $1
               AND reconciled_at IS NULL
        ),
        reconciled_replacement AS (
            UPDATE scrim.replacement_request_effects
               SET reconciled_at = now()
             WHERE outbox_effect_id = $1
               AND reconciled_at IS NULL
        )
        UPDATE scrim.status_publication_effects
           SET reconciled_at = now()
         WHERE outbox_effect_id = $1
           AND reconciled_at IS NULL
        "#,
    )
    .bind(outbox_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn mark_pending_discord_effect_uncertain(
    pool: &PgPool,
    sender: &dyn ScrimDiscordEffectSender,
    outbox_id: i64,
    error: &str,
) -> anyhow::Result<()> {
    let row = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'uncertain',
               lease_owner = NULL,
               lease_until = NULL,
               last_error_code = 'err_discord_effect_uncertain',
               last_error_hash = $2,
               updated_at = now()
         WHERE id = $1
           AND state IN ('pending', 'leased')
        RETURNING attempts, payload ->> 'message_kind' AS effect_type, last_error_code
        "#,
    )
    .bind(outbox_id)
    .bind(scrim_payload_hash(&json!({"error": error})))
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Err(anyhow!(
            "Discord-Outbox {outbox_id} konnte nicht uncertain markiert werden"
        ));
    };
    let attempts = row.get::<i32, _>("attempts");
    let effect_type = row
        .get::<Option<String>, _>("effect_type")
        .unwrap_or_else(|| "unknown".to_string());
    let last_error_code = row.get::<String, _>("last_error_code");
    report_uncertain_discord_effect(
        sender,
        outbox_id,
        &effect_type,
        attempts,
        &last_error_code,
        error,
    )
    .await;
    Ok(())
}

async fn mark_status_publication_published(
    pool: &PgPool,
    publication_approval_id: i64,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.status_publication_approvals
           SET decision = 'published',
               decided_at = now(),
               remote_system = 'discord'
         WHERE id = $1
           AND decision = 'approved'
        "#,
    )
    .bind(publication_approval_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn save_match_status_messages(
    pool: &PgPool,
    request_id: i64,
    posts: &[MatchStatusPost],
    error: Option<&str>,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let raw = sqlx::query_scalar::<_, Value>(
        r#"
        SELECT team_status_message_ids
          FROM scrim.match_requests
         WHERE id = $1
         FOR UPDATE
        "#,
    )
    .bind(i32::try_from(request_id)?)
    .fetch_one(&mut *tx)
    .await?;
    let mut value = raw.as_object().cloned().unwrap_or_default();
    for post in posts {
        value.insert(
            post.team_id.to_string(),
            json!({
                "channel_id": post.channel_id,
                "message_id": post.message_id,
            }),
        );
    }
    sqlx::query(
        r#"
        UPDATE scrim.match_requests
           SET team_status_message_ids = $2::jsonb,
               status_message_state = $3,
               status_message_last_error = $4,
               status_message_posted_at = CASE
                   WHEN $5 THEN COALESCE(status_message_posted_at, now())
                   ELSE status_message_posted_at
               END,
               status_message_updated_at = now(),
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(i32::try_from(request_id)?)
    .bind(Value::Object(value))
    .bind(if error.is_some() {
        MATCH_STATUS_MESSAGE_STATE_POST_FAILED
    } else {
        MATCH_STATUS_MESSAGE_STATE_POSTED
    })
    .bind(error)
    .bind(!posts.is_empty())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn send_match_request_batch(
    adapter: &dl_discord::DiscordAdapter,
    batch: &ClaimedMatchRequestBatch,
) -> MatchRequestSendResult {
    let mut posts = Vec::new();
    let mut errors = Vec::new();
    if batch.requests.is_empty() {
        errors.push("keine Match-Abfragen".to_string());
    }
    for request in &batch.requests {
        if !request.missing_targets.is_empty() {
            errors.push(format!(
                "request {}: fehlender Teamkanal für {}",
                request.request_id,
                request.missing_targets.join(", ")
            ));
        }
        if request.targets.is_empty() {
            errors.push(format!("request {}: kein Teamkanal", request.request_id));
            continue;
        }
        for target in &request.targets {
            let content = match match_request_message(
                batch.batch_id,
                &batch.template,
                &target.team_name,
                target.opponent_name.as_deref(),
                batch.deadline_at.timestamp(),
                &request.slot_options,
            ) {
                Ok(content) => content,
                Err(err) => {
                    errors.push(format!("request {}: {err}", request.request_id));
                    continue;
                }
            };
            let body = match match_request_body(
                request.request_id,
                target.team_id,
                &content,
                &request.slot_options,
            ) {
                Ok(body) => body,
                Err(err) => {
                    errors.push(format!("request {}: {err}", request.request_id));
                    continue;
                }
            };
            match adapter.send_raw_public(target.channel_id, &body).await {
                Ok(message_id) => posts.push(MatchRequestPost {
                    request_id: request.request_id,
                    team_id: target.team_id,
                    channel_id: target.channel_id,
                    message_id,
                }),
                Err(err) => errors.push(format!("post {}: {err}", target.channel_id)),
            }
        }
    }
    MatchRequestSendResult { posts, errors }
}

async fn save_match_request_posts(
    pool: &PgPool,
    batch_id: i64,
    posts: &[MatchRequestPost],
    status: &str,
) -> anyhow::Result<()> {
    let mut by_request = BTreeMap::<i64, Map<String, Value>>::new();
    for post in posts {
        by_request.entry(post.request_id).or_default().insert(
            post.team_id.to_string(),
            json!({
                "channel_id": post.channel_id,
                "message_id": post.message_id,
            }),
        );
    }

    let mut tx = pool.begin().await?;
    for (request_id, message_ids) in by_request {
        sqlx::query(
            r#"
            UPDATE scrim.match_requests
               SET team_query_message_ids = $2::jsonb,
                   status = $3,
                   posted_at = COALESCE(posted_at, now()),
                   updated_at = now()
             WHERE id = $1
            "#,
        )
        .bind(i32::try_from(request_id)?)
        .bind(Value::Object(message_ids))
        .bind(status)
        .execute(&mut *tx)
        .await?;
    }
    if status != MATCH_REQUEST_STATUS_OPEN {
        sqlx::query(
            r#"
            UPDATE scrim.match_requests
               SET status = $2,
                   updated_at = now()
             WHERE batch_id = $1
               AND status <> $2
            "#,
        )
        .bind(i32::try_from(batch_id)?)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        r#"
        UPDATE scrim.match_request_batches
           SET status = $2,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(i32::try_from(batch_id)?)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn set_match_request_batch_status(
    pool: &PgPool,
    batch_id: i64,
    status: &str,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"
        UPDATE scrim.match_request_batches
           SET status = $2,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(i32::try_from(batch_id)?)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"
        UPDATE scrim.match_requests
           SET status = $2,
               updated_at = now()
         WHERE batch_id = $1
        "#,
    )
    .bind(i32::try_from(batch_id)?)
    .bind(status)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn save_match_request_reminder_success(
    pool: &PgPool,
    reminder_id: i64,
    message_id: u64,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $2,
               discord_message_id = $3,
               last_error = NULL,
               posted_at = now(),
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(reminder_id)
    .bind(MATCH_REQUEST_REMINDER_STATUS_POSTED)
    .bind(i64::try_from(message_id)?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn save_match_request_reminder_failure(
    pool: &PgPool,
    reminder_id: i64,
    error: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.match_request_reminders
           SET status = $2,
               last_error = $3,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(reminder_id)
    .bind(MATCH_REQUEST_REMINDER_STATUS_FAILED)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

async fn handle_start(ctx: &TickContext<'_>, claim: &ClaimedMatch) -> anyhow::Result<()> {
    let (pool, adapter) = (ctx.pool, ctx.adapter);
    match create_scrim_lobby(pool, claim.match_id, ctx.timeouts).await {
        Ok(ScrimLobbyStart::Created(outcome)) => {
            if let Err(err) = provision_scrim_voice_channels(
                pool,
                ctx.tempvoice,
                ctx.voice_config,
                claim.match_id,
            )
            .await
            {
                tracing::error!(%err, match_id = claim.match_id, action = "error", "Scrim-Voice-Erstellung fehlgeschlagen");
            }
            post_log(
                adapter,
                start_success_log_message(claim.match_id, &outcome, line!()),
                claim.match_id,
            )
            .await;
        }
        Ok(ScrimLobbyStart::Superseded) => {
            tracing::warn!(
                match_id = claim.match_id,
                "Scrim-Lobby verworfen, Match wurde zwischenzeitlich von Hand geändert"
            );
        }
        Err(err) => {
            tracing::warn!(%err, match_id = claim.match_id, "Scrim-Match-Start fehlgeschlagen");
            post_log(
                adapter,
                start_failure_message(claim.match_id, line!()),
                claim.match_id,
            )
            .await;
        }
    }
    Ok(())
}

async fn log_superseded_result_refs(pool: &PgPool, match_id: i64) -> anyhow::Result<()> {
    let rows = sqlx::query(
        r#"
        SELECT r.id::bigint AS ref_id,
               selection.result_ref_id::bigint AS selected_ref_id
          FROM scrim.match_result_refs r
          JOIN scrim.match_result_selections selection
            ON selection.match_id = r.match_id
          JOIN scrim.match_result_refs selected_ref
            ON selected_ref.id = selection.result_ref_id
         WHERE r.match_id = $1
           AND r.fetch_status IN ($2, $3, $4, $5)
           AND (selected_ref.entered_at, selected_ref.id) > (r.entered_at, r.id)
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(MATCH_RESULT_REF_STATUS_PENDING)
    .bind(MATCH_RESULT_REF_STATUS_FAILED)
    .bind(MATCH_RESULT_REF_STATUS_FETCHING)
    .bind(MATCH_RESULT_REF_STATUS_WAITING)
    .fetch_all(pool)
    .await
    .with_context(|| format!("Überholte Scrim-Match-IDs nicht lesbar: {match_id}"))?;
    for row in rows {
        tracing::info!(
            match_id,
            ref_id = row.get::<i64, _>("ref_id"),
            selected_ref_id = row.get::<i64, _>("selected_ref_id"),
            "Scrim-Match-ID übersprungen, eine später eingetragene ist schon gewählt"
        );
    }
    Ok(())
}

async fn claim_next_pending_match_result_ref(
    pool: &PgPool,
    match_id: i64,
) -> anyhow::Result<Option<ClaimedMatchResultRef>> {
    log_superseded_result_refs(pool, match_id).await?;
    let row = sqlx::query(
        r#"
        WITH candidate AS (
            SELECT id, steam_match_id
              FROM scrim.match_result_refs
             WHERE match_id = $1
               AND wait_timed_out_at IS NULL
               AND (
                    fetch_status IN ($2, $3)
                    OR (fetch_status IN ($4, $5) AND updated_at <= now() - interval '15 minutes')
               )
               AND NOT EXISTS (
                   SELECT 1
                     FROM scrim.match_result_selections selection
                     JOIN scrim.match_result_refs selected_ref
                       ON selected_ref.id = selection.result_ref_id
                    WHERE selection.match_id = scrim.match_result_refs.match_id
                      AND (selected_ref.entered_at, selected_ref.id)
                          > (scrim.match_result_refs.entered_at, scrim.match_result_refs.id)
               )
              ORDER BY CASE
                           WHEN fetch_status = $2 THEN 0
                           WHEN updated_at <= now() - interval '15 minutes' THEN 1
                           ELSE 2
                       END,
                       CASE WHEN fetch_status = $2 THEN entered_at ELSE updated_at END ASC,
                       id ASC
             LIMIT 1
             FOR UPDATE SKIP LOCKED
        )
        UPDATE scrim.match_result_refs r
           SET fetch_status = $4,
               last_error = NULL,
               updated_at = now()
          FROM candidate
         WHERE r.id = candidate.id
        RETURNING r.id::bigint AS ref_id,
                  r.steam_match_id
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(MATCH_RESULT_REF_STATUS_PENDING)
    .bind(MATCH_RESULT_REF_STATUS_FAILED)
    .bind(MATCH_RESULT_REF_STATUS_FETCHING)
    .bind(MATCH_RESULT_REF_STATUS_WAITING)
    .fetch_optional(pool)
    .await
    .with_context(|| format!("Scrim-Match-ID-Claim fehlgeschlagen: {match_id}"))?;

    Ok(row.map(|row| ClaimedMatchResultRef {
        ref_id: row.get("ref_id"),
        steam_match_id: row.get("steam_match_id"),
    }))
}

async fn save_match_result_ref_success(
    pool: &PgPool,
    ref_id: i64,
    outcome: &ScrimMatchResultOutcome,
) -> anyhow::Result<()> {
    let normalized = normalize_match_result_payload(outcome);
    sqlx::query(
        r#"
        UPDATE scrim.match_result_refs
           SET fetch_status = $2,
               fetched_at = now(),
               last_error = NULL,
               waiting_since = NULL,
               wait_timed_out_at = NULL,
               winner_team_id = $3,
               validation_status = CASE WHEN $3 IS NULL THEN 'ambiguous' ELSE 'valid' END,
               raw_result_json = $4,
               normalized_result_json = $5,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(ref_id)
    .bind(MATCH_RESULT_REF_STATUS_FETCHED)
    .bind(outcome.winner_team_id.map(i32::try_from).transpose()?)
    .bind(&outcome.result_json)
    .bind(&normalized)
    .execute(pool)
    .await
    .with_context(|| format!("Scrim-Match-ID-Ergebnis-Speicherung fehlgeschlagen: {ref_id}"))?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultCredit {
    Selected,
    Reselected,
    AlreadySelected,
    HumanSelectionKept,
    NewerSelectionKept { ref_id: i64, selected_ref_id: i64 },
    NotCreditable,
    NoMatchId,
}

async fn credit_scrim_result(
    pool: &PgPool,
    match_id: i64,
    claimed_ref_id: Option<i64>,
    outcome: &ScrimMatchResultOutcome,
) -> anyhow::Result<ResultCredit> {
    let ref_id = match claimed_ref_id {
        Some(ref_id) => Some(ref_id),
        None => record_bot_result_ref(pool, match_id, outcome).await?,
    };
    let Some(ref_id) = ref_id else {
        return Ok(ResultCredit::NoMatchId);
    };
    let row = sqlx::query(
        r#"
        WITH previous AS (
            SELECT result_ref_id, selection_reason
              FROM scrim.match_result_selections
             WHERE match_id = $2
        ),
        written AS (
            INSERT INTO scrim.match_result_selections(
                match_id, result_ref_id, selected_by_user_id, selected_by_display_name,
                selection_reason, selected_at
            )
            SELECT r.match_id, r.id, $3, $4, $5, clock_timestamp()
              FROM scrim.match_result_refs r
             WHERE r.id = $1
               AND r.match_id = $2
               AND r.fetch_status = 'fetched'
               AND r.validation_status = 'valid'
               AND r.winner_team_id IS NOT NULL
               AND r.voided_at IS NULL
               AND r.superseded_by_ref_id IS NULL
            ON CONFLICT (match_id) DO UPDATE
               SET result_ref_id = EXCLUDED.result_ref_id,
                   selected_by_user_id = EXCLUDED.selected_by_user_id,
                   selected_by_display_name = EXCLUDED.selected_by_display_name,
                   selected_at = EXCLUDED.selected_at
             WHERE scrim.match_result_selections.selection_reason = $5
               AND scrim.match_result_selections.result_ref_id IS DISTINCT FROM EXCLUDED.result_ref_id
               AND EXISTS (
                   SELECT 1
                     FROM scrim.match_result_refs new_ref
                     JOIN scrim.match_result_refs selected_ref
                       ON selected_ref.id = scrim.match_result_selections.result_ref_id
                    WHERE new_ref.id = EXCLUDED.result_ref_id
                      AND (new_ref.entered_at, new_ref.id)
                          > (selected_ref.entered_at, selected_ref.id)
               )
            RETURNING result_ref_id
        )
        SELECT (SELECT count(*) FROM written) AS written,
               (SELECT result_ref_id FROM previous) AS previous_ref_id,
               (SELECT selection_reason FROM previous) AS previous_reason,
               EXISTS (
                   SELECT 1
                     FROM scrim.match_result_refs r
                    WHERE r.id = $1
                      AND r.match_id = $2
                      AND r.fetch_status = 'fetched'
                      AND r.validation_status = 'valid'
                      AND r.winner_team_id IS NOT NULL
                      AND r.voided_at IS NULL
                      AND r.superseded_by_ref_id IS NULL
               ) AS creditable
        "#,
    )
    .bind(ref_id)
    .bind(i32::try_from(match_id)?)
    .bind(dl_dashboard::config::DEFAULT_AUDIT_BOT_USER_ID.to_string())
    .bind(SCRIM_BOT_DISPLAY_NAME)
    .bind(SCRIM_RESULT_SELECTION_REASON)
    .fetch_one(pool)
    .await
    .with_context(|| format!("Scrim-Ergebnis-Wertung fehlgeschlagen: {match_id}"))?;
    let written = row.get::<i64, _>("written") > 0;
    let previous_ref_id = row.get::<Option<i64>, _>("previous_ref_id");
    Ok(match (written, previous_ref_id) {
        (true, None) => ResultCredit::Selected,
        (true, Some(_)) => ResultCredit::Reselected,
        (false, _) if !row.get::<bool, _>("creditable") => ResultCredit::NotCreditable,
        (false, Some(previous)) if previous == ref_id => ResultCredit::AlreadySelected,
        (false, Some(previous))
            if row.get::<Option<String>, _>("previous_reason").as_deref()
                == Some(SCRIM_RESULT_SELECTION_REASON) =>
        {
            ResultCredit::NewerSelectionKept {
                ref_id,
                selected_ref_id: previous,
            }
        }
        (false, _) => ResultCredit::HumanSelectionKept,
    })
}

fn log_result_credit(match_id: i64, credit: ResultCredit) {
    let reason = match credit {
        ResultCredit::Selected | ResultCredit::Reselected | ResultCredit::AlreadySelected => {
            return;
        }
        ResultCredit::NewerSelectionKept {
            ref_id,
            selected_ref_id,
        } => {
            tracing::info!(
                match_id,
                ref_id,
                selected_ref_id,
                "Geholtes Scrim-Ergebnis übersprungen, eine später eingetragene Match-ID ist gewählt"
            );
            return;
        }
        ResultCredit::HumanSelectionKept => "menschliche Ergebniswahl bleibt bestehen",
        ResultCredit::NotCreditable => "Ergebnis ohne eindeutigen Sieger oder ungültig",
        ResultCredit::NoMatchId => "Ergebnis ohne Match-ID",
    };
    tracing::warn!(
        match_id,
        reason,
        "Geholtes Scrim-Ergebnis zählt nicht für die Teams"
    );
}

async fn record_bot_result_ref(
    pool: &PgPool,
    match_id: i64,
    outcome: &ScrimMatchResultOutcome,
) -> anyhow::Result<Option<i64>> {
    let Some(steam_match_id) = outcome.steam_match_id else {
        return Ok(None);
    };
    let normalized = normalize_match_result_payload(outcome);
    let ref_id = sqlx::query_scalar::<_, i64>(
        r#"
        WITH inserted AS (
            INSERT INTO scrim.match_result_refs(
                match_id, steam_match_id, source_user_id, source_display_name,
                fetch_status, entered_at, fetched_at, updated_at,
                winner_team_id, validation_status, raw_result_json, normalized_result_json
            )
            VALUES (
                $1, $2, $3, $4, $5, now(), now(), now(),
                $6, CASE WHEN $6::integer IS NULL THEN 'ambiguous' ELSE 'valid' END, $7, $8
            )
            ON CONFLICT (steam_match_id) DO NOTHING
            RETURNING id
        )
        SELECT id FROM inserted
        UNION ALL
        SELECT id
          FROM scrim.match_result_refs
         WHERE steam_match_id = $2
           AND match_id = $1
        LIMIT 1
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(steam_match_id)
    .bind(dl_dashboard::config::DEFAULT_AUDIT_BOT_USER_ID.to_string())
    .bind(SCRIM_BOT_DISPLAY_NAME)
    .bind(MATCH_RESULT_REF_STATUS_FETCHED)
    .bind(outcome.winner_team_id.map(i32::try_from).transpose()?)
    .bind(&outcome.result_json)
    .bind(&normalized)
    .fetch_optional(pool)
    .await
    .with_context(|| format!("Scrim-Ergebnis-Ref fehlgeschlagen: {match_id}"))?;
    if ref_id.is_none() {
        tracing::warn!(
            match_id,
            steam_match_id,
            "Steam-Match-ID gehört schon zu einem anderen Scrim"
        );
    }
    Ok(ref_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitingOutcome {
    Waiting,
    TimedOut,
    AlreadyTimedOut,
}

async fn save_match_result_ref_waiting(
    pool: &PgPool,
    ref_id: i64,
) -> anyhow::Result<WaitingOutcome> {
    let row = sqlx::query(
        r#"
        WITH previous AS (
            SELECT id,
                   waiting_since,
                   wait_timed_out_at
              FROM scrim.match_result_refs
             WHERE id = $1
             FOR UPDATE
        ),
        updated AS (
            UPDATE scrim.match_result_refs r
               SET waiting_since = COALESCE(previous.waiting_since, now()),
                   fetch_status = CASE
                       WHEN previous.wait_timed_out_at IS NOT NULL
                         OR (
                             previous.waiting_since IS NOT NULL
                             AND previous.waiting_since <= now() - make_interval(hours => $4)
                         )
                           THEN $3
                       ELSE $2
                   END,
                   last_error = CASE
                       WHEN previous.wait_timed_out_at IS NOT NULL
                         OR (
                             previous.waiting_since IS NOT NULL
                             AND previous.waiting_since <= now() - make_interval(hours => $4)
                         )
                           THEN $5
                       ELSE NULL
                   END,
                   wait_timed_out_at = CASE
                       WHEN previous.wait_timed_out_at IS NOT NULL THEN previous.wait_timed_out_at
                       WHEN previous.waiting_since IS NOT NULL
                        AND previous.waiting_since <= now() - make_interval(hours => $4)
                           THEN now()
                       ELSE NULL
                   END,
                   updated_at = now()
              FROM previous
             WHERE r.id = previous.id
            RETURNING r.wait_timed_out_at IS NOT NULL AS now_timed_out,
                      previous.wait_timed_out_at IS NOT NULL AS was_timed_out
        )
        SELECT now_timed_out, was_timed_out
          FROM updated
        "#,
    )
    .bind(ref_id)
    .bind(MATCH_RESULT_REF_STATUS_WAITING)
    .bind(MATCH_RESULT_REF_STATUS_FAILED)
    .bind(RESULT_WAIT_LIMIT_HOURS)
    .bind(RESULT_WAIT_TIMEOUT_ERROR)
    .fetch_one(pool)
    .await
    .with_context(|| format!("Scrim-Match-ID-Wartestatus fehlgeschlagen: {ref_id}"))?;
    let now_timed_out: bool = row.get("now_timed_out");
    let was_timed_out: bool = row.get("was_timed_out");
    Ok(match (was_timed_out, now_timed_out) {
        (true, _) => WaitingOutcome::AlreadyTimedOut,
        (false, true) => WaitingOutcome::TimedOut,
        (false, false) => WaitingOutcome::Waiting,
    })
}

async fn save_match_result_waiting(pool: &PgPool, match_id: i64) -> anyhow::Result<WaitingOutcome> {
    let row = sqlx::query(
        r#"
        WITH previous AS (
            SELECT id,
                   result_waiting_since,
                   result_wait_timed_out_at
              FROM scrim.matches
             WHERE id = $1
             FOR UPDATE
        ),
        updated AS (
            UPDATE scrim.matches m
               SET result_waiting_since = COALESCE(previous.result_waiting_since, now()),
                   result_wait_timed_out_at = CASE
                       WHEN previous.result_wait_timed_out_at IS NOT NULL
                           THEN previous.result_wait_timed_out_at
                       WHEN previous.result_waiting_since IS NOT NULL
                        AND previous.result_waiting_since <= now() - make_interval(hours => $2)
                           THEN now()
                       ELSE NULL
                   END,
                   updated_at = now()
              FROM previous
             WHERE m.id = previous.id
            RETURNING m.result_wait_timed_out_at IS NOT NULL AS now_timed_out,
                      previous.result_wait_timed_out_at IS NOT NULL AS was_timed_out
        )
        SELECT now_timed_out, was_timed_out
          FROM updated
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(RESULT_WAIT_LIMIT_HOURS)
    .fetch_one(pool)
    .await
    .with_context(|| format!("Scrim-Match-Wartestatus fehlgeschlagen: {match_id}"))?;
    let now_timed_out: bool = row.get("now_timed_out");
    let was_timed_out: bool = row.get("was_timed_out");
    Ok(match (was_timed_out, now_timed_out) {
        (true, _) => WaitingOutcome::AlreadyTimedOut,
        (false, true) => WaitingOutcome::TimedOut,
        (false, false) => WaitingOutcome::Waiting,
    })
}

async fn save_match_result_ref_failure(
    pool: &PgPool,
    ref_id: i64,
    error: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        r#"
        UPDATE scrim.match_result_refs
           SET fetch_status = $2,
               last_error = $3,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(ref_id)
    .bind(MATCH_RESULT_REF_STATUS_FAILED)
    .bind(error)
    .execute(pool)
    .await
    .with_context(|| format!("Scrim-Match-ID-Fehler-Speicherung fehlgeschlagen: {ref_id}"))?;
    Ok(())
}

fn normalize_match_result_payload(outcome: &ScrimMatchResultOutcome) -> Value {
    let raw = &outcome.result_json;
    let mut obj = Map::new();
    if let Some(steam_match_id) = outcome.steam_match_id {
        obj.insert("steam_match_id".to_string(), json!(steam_match_id));
    }
    if let Some(winner_team_id) = outcome.winner_team_id {
        obj.insert("winner_team_id".to_string(), json!(winner_team_id));
    }
    copy_first(raw, &mut obj, "winner", &["winner", "winning_team"]);
    copy_first(
        raw,
        &mut obj,
        "match_time",
        &["match_time", "match_started_at", "start_time", "started_at"],
    );
    copy_first(
        raw,
        &mut obj,
        "duration",
        &["duration", "duration_s", "duration_seconds"],
    );
    copy_first(raw, &mut obj, "teams", &["teams", "team_results"]);
    copy_first(raw, &mut obj, "players", &["players", "player_results"]);
    copy_first(raw, &mut obj, "lineups", &["lineups", "lineup"]);
    copy_first(raw, &mut obj, "substitutes", &["substitutes", "standins"]);
    copy_first(
        raw,
        &mut obj,
        "stats",
        &["stats", "statistics", "performance"],
    );
    Value::Object(obj)
}

fn copy_first(raw: &Value, obj: &mut Map<String, Value>, target: &str, keys: &[&str]) {
    if let Some(value) = keys.iter().find_map(|key| raw.get(*key)) {
        obj.insert(target.to_string(), value.clone());
    }
}

async fn result_winner_team_name(pool: &PgPool, team_id: i64) -> anyhow::Result<Option<String>> {
    let team_id = i32::try_from(team_id).context("Ungültige Sieger-Team-ID")?;
    Ok(
        sqlx::query_scalar("SELECT name FROM scrim.teams WHERE id = $1")
            .bind(team_id)
            .fetch_optional(pool)
            .await?,
    )
}

async fn handle_result(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
    claim: &ClaimedMatch,
    lagebild: LagebildMode<'_>,
    timeouts: &ScrimLobbyTimeouts,
) -> anyhow::Result<()> {
    let claimed_ref = claim_next_pending_match_result_ref(pool, claim.match_id).await?;
    let result = if let Some(result_ref) = claimed_ref.as_ref() {
        fetch_scrim_match_result_by_steam_match_id(
            pool,
            claim.match_id,
            result_ref.steam_match_id,
            timeouts,
        )
        .await
    } else {
        fetch_scrim_match_result(pool, claim.match_id, timeouts).await
    };

    match result {
        Ok(outcome) => {
            if let Some(result_ref) = claimed_ref.as_ref() {
                save_match_result_ref_success(pool, result_ref.ref_id, &outcome).await?;
            }
            match credit_scrim_result(
                pool,
                claim.match_id,
                claimed_ref.as_ref().map(|result_ref| result_ref.ref_id),
                &outcome,
            )
            .await
            {
                Ok(credit) => log_result_credit(claim.match_id, credit),
                Err(err) => {
                    tracing::error!(%err, match_id = claim.match_id, action = "error", "Scrim-Ergebnis zählt nicht für die Teams");
                    post_log(
                        adapter,
                        result_credit_failure_message(claim.match_id, &err.to_string()),
                        claim.match_id,
                    )
                    .await;
                }
            }
            if let Err(err) = cleanup_scrim_voice_channels_for_match(
                pool,
                tempvoice,
                claim.match_id,
                "Scrim beendet",
            )
            .await
            {
                tracing::error!(%err, match_id = claim.match_id, action = "error", "Scrim-Voice-Cleanup fehlgeschlagen");
            }
            let winner_team_name = if let Some(team_id) = outcome.winner_team_id {
                match result_winner_team_name(pool, team_id).await {
                    Ok(team_name) => team_name,
                    Err(err) => {
                        tracing::warn!(%err, team_id, "Sieger-Teamname konnte nicht aufgelöst werden");
                        None
                    }
                }
            } else {
                None
            };
            post_to_targets_or_log(
                adapter,
                &claim.team_channels,
                result_success_message(
                    claim.match_id,
                    &outcome,
                    winner_team_name.as_deref(),
                    line!(),
                ),
                "result_success",
                claim.match_id,
            )
            .await;
            post_log(
                adapter,
                result_success_log_message(claim.match_id, &outcome, line!()),
                claim.match_id,
            )
            .await;
            if set_result_state_after_attempt(pool, claim.match_id, ResultAttempt::Fetched).await?
                == ResultQueueState::Finished
            {
                generate_lagebilder_after_result(pool, adapter, lagebild, claim.match_id).await;
            }
        }
        Err(err) => {
            let settlement =
                settle_unfetched_result(pool, claim.match_id, claimed_ref.as_ref(), &err).await?;
            if matches!(err, ScrimMatchErr::ResultNotFinal { .. })
                && settlement.log_message.is_none()
            {
                tracing::info!(%err, match_id = claim.match_id, "Scrim-Ergebnis noch nicht final, neuer Versuch folgt");
            } else {
                tracing::warn!(%err, match_id = claim.match_id, "Scrim-Match-Ergebnis fehlgeschlagen");
            }
            if settlement.queue_state == ResultQueueState::Finished
                && matches!(lagebild, LagebildMode::On(_))
                && !has_match_lagebild_snapshot(pool, claim.match_id).await?
            {
                generate_lagebilder_after_result(pool, adapter, lagebild, claim.match_id).await;
            }
            notify_unfetched_result_log(adapter, claim.match_id, &settlement).await;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultAttempt {
    Fetched,
    NotFinal,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnfetchedResultSettlement {
    queue_state: ResultQueueState,
    log_message: Option<String>,
}

async fn notify_unfetched_result_log(
    sender: &dyn ScrimDiscordEffectSender,
    match_id: i64,
    settlement: &UnfetchedResultSettlement,
) {
    let Some(content) = settlement.log_message.as_deref() else {
        return;
    };
    if let Err(err) = sender.post_log(content).await {
        tracing::warn!(
            %err,
            match_id,
            channel_id = LOG_CHANNEL_ID,
            "Scrim-Match-Log-Post fehlgeschlagen"
        );
    }
}

async fn settle_unfetched_result(
    pool: &PgPool,
    match_id: i64,
    claimed_ref: Option<&ClaimedMatchResultRef>,
    err: &ScrimMatchErr,
) -> anyhow::Result<UnfetchedResultSettlement> {
    let (attempt, log_message) = if matches!(err, ScrimMatchErr::ResultNotFinal { .. }) {
        let outcome = if let Some(result_ref) = claimed_ref {
            save_match_result_ref_waiting(pool, result_ref.ref_id).await?
        } else {
            save_match_result_waiting(pool, match_id).await?
        };
        match outcome {
            WaitingOutcome::Waiting => (ResultAttempt::NotFinal, None),
            WaitingOutcome::TimedOut => (
                ResultAttempt::Failed,
                Some(result_wait_timeout_message(
                    match_id,
                    claimed_ref.map(|result_ref| result_ref.steam_match_id),
                )),
            ),
            WaitingOutcome::AlreadyTimedOut => (ResultAttempt::Failed, None),
        }
    } else {
        if let Some(result_ref) = claimed_ref {
            save_match_result_ref_failure(pool, result_ref.ref_id, &err.to_string()).await?;
        }
        (
            ResultAttempt::Failed,
            Some(result_failure_message(match_id, &err.to_string(), line!())),
        )
    };
    let queue_state = set_result_state_after_attempt(pool, match_id, attempt).await?;
    Ok(UnfetchedResultSettlement {
        queue_state,
        log_message,
    })
}

async fn generate_lagebilder_after_result(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    lagebild: LagebildMode<'_>,
    match_id: i64,
) {
    let LagebildMode::On(lagebild_ai) = lagebild else {
        return;
    };
    let channel_history = scrim_adapter::DiscordChannelHistory::new(adapter);
    match dl_squads::lagebild::generate_match_lagebilder(
        pool,
        lagebild_ai,
        Some(&channel_history),
        match_id,
    )
    .await
    {
        Ok(generated) if generated > 0 => {
            tracing::info!(match_id, generated, "Scrim-Lagebilder nach Match erzeugt");
        }
        Ok(_) => {}
        Err(err) => {
            tracing::error!(%err, match_id, "Scrim-Lagebilder nach Match fehlgeschlagen");
        }
    }
}

async fn has_match_lagebild_snapshot(pool: &PgPool, match_id: i64) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scrim.lagebild_snapshots WHERE generated_for = $1 AND source = 'match')",
    )
    .bind(format!("match:{match_id}"))
    .fetch_one(pool)
    .await?)
}

async fn set_result_state_after_attempt(
    pool: &PgPool,
    match_id: i64,
    attempt: ResultAttempt,
) -> anyhow::Result<ResultQueueState> {
    let match_id_i32 = i32::try_from(match_id)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM scrim.matches WHERE id = $1 FOR UPDATE")
        .bind(match_id_i32)
        .fetch_one(&mut *tx)
        .await?;
    let has_pending =
        has_open_result_ref(&mut tx, match_id_i32, MATCH_RESULT_REF_STATUS_PENDING).await?;
    let has_fetching =
        has_open_result_ref(&mut tx, match_id_i32, MATCH_RESULT_REF_STATUS_FETCHING).await?;
    let has_waiting =
        has_open_result_ref(&mut tx, match_id_i32, MATCH_RESULT_REF_STATUS_WAITING).await?;
    let has_success = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT result_json IS NOT NULL OR EXISTS(
                   SELECT 1
                     FROM scrim.match_result_refs
                    WHERE match_id = $1
                      AND fetch_status = $2
               )
          FROM scrim.matches
         WHERE id = $1
        "#,
    )
    .bind(match_id_i32)
    .bind(MATCH_RESULT_REF_STATUS_FETCHED)
    .fetch_one(&mut *tx)
    .await?;
    let queue_state = if has_pending {
        ResultQueueState::Pending
    } else if has_fetching || has_waiting {
        ResultQueueState::Fetching
    } else if has_success || attempt == ResultAttempt::Fetched {
        ResultQueueState::Finished
    } else if attempt == ResultAttempt::NotFinal {
        ResultQueueState::Fetching
    } else {
        ResultQueueState::Failed
    };
    let next_state = match queue_state {
        ResultQueueState::Pending => STATE_RESULT_REQUESTED,
        ResultQueueState::Fetching => STATE_RESULT_FETCHING,
        ResultQueueState::Finished => STATE_FINISHED,
        ResultQueueState::Failed => STATE_RESULT_FAILED,
    };
    sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $2,
               result_waiting_since = CASE WHEN $2 = $3 THEN NULL ELSE result_waiting_since END,
               result_wait_timed_out_at = CASE WHEN $2 = $3 THEN NULL ELSE result_wait_timed_out_at END,
               updated_at = now()
         WHERE id = $1
        "#,
    )
    .bind(match_id_i32)
    .bind(next_state)
    .bind(STATE_FINISHED)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(queue_state)
}

async fn has_open_result_ref(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    match_id: i32,
    fetch_status: &str,
) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar::<_, bool>(
        r#"
        SELECT EXISTS(
            SELECT 1
              FROM scrim.match_result_refs result_ref
             WHERE result_ref.match_id = $1
               AND result_ref.fetch_status = $2
               AND NOT EXISTS (
                   SELECT 1
                     FROM scrim.match_result_selections selection
                     JOIN scrim.match_result_refs selected_ref
                       ON selected_ref.id = selection.result_ref_id
                    WHERE selection.match_id = result_ref.match_id
                      AND (selected_ref.entered_at, selected_ref.id)
                          > (result_ref.entered_at, result_ref.id)
               )
        )
        "#,
    )
    .bind(match_id)
    .bind(fetch_status)
    .fetch_one(&mut **tx)
    .await?)
}

async fn set_lobby_state(
    pool: &PgPool,
    match_id: i64,
    expected_state: &str,
    lobby_state: &str,
) -> anyhow::Result<bool> {
    let updated = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_state = $3,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $2
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(expected_state)
    .bind(lobby_state)
    .execute(pool)
    .await
    .with_context(|| format!("Scrim-Match-State-Update fehlgeschlagen: {match_id}"))?
    .rows_affected()
        == 1;
    warn_if_superseded(match_id, expected_state, updated);
    Ok(updated)
}

fn warn_if_superseded(match_id: i64, expected_state: &str, updated: bool) {
    if !updated {
        tracing::warn!(
            match_id,
            expected_state,
            "Scrim-Match wurde zwischenzeitlich geändert, Bot-Zustand nicht geschrieben"
        );
    }
}

async fn load_lobby_code(pool: &PgPool, match_id: i64) -> anyhow::Result<Option<String>> {
    let code = sqlx::query_scalar::<_, Option<String>>(
        r#"
        SELECT join_code
          FROM scrim.matches
         WHERE id = $1
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .fetch_optional(pool)
    .await
    .with_context(|| format!("Scrim-Lobbycode-Lookup fehlgeschlagen: {match_id}"))?
    .flatten()
    .map(|value| value.trim().to_ascii_uppercase())
    .filter(|value| !value.is_empty());
    Ok(code)
}

async fn load_lobby_code_message_ids(
    pool: &PgPool,
    match_id: i64,
) -> anyhow::Result<BTreeMap<u64, u64>> {
    let raw = sqlx::query_scalar::<_, Option<Value>>(
        r#"
        SELECT lobby_code_message_ids
          FROM scrim.matches
         WHERE id = $1
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .fetch_optional(pool)
    .await
    .with_context(|| format!("Scrim-Lobbycode-Message-Lookup fehlgeschlagen: {match_id}"))?
    .flatten()
    .unwrap_or_else(|| json!({}));
    let mut ids = BTreeMap::new();
    if let Some(obj) = raw.as_object() {
        for (channel_id, message_id) in obj {
            if let (Ok(channel_id), Some(message_id)) = (channel_id.parse(), message_id.as_u64()) {
                ids.insert(channel_id, message_id);
            }
        }
    }
    Ok(ids)
}

async fn sync_lobby_code_messages(
    pool: &PgPool,
    adapter: &dl_discord::DiscordAdapter,
    match_id: i64,
    team_channels: &[u64],
    code: &str,
) -> Result<LobbyCodeSyncResult, String> {
    let mut stored = load_lobby_code_message_ids(pool, match_id)
        .await
        .map_err(|err| err.to_string())?;
    let mut body = message_body(&lobby_code_message(code));
    body.insert("components".to_string(), json!([]));
    let errors = upsert_team_messages(adapter, &mut stored, team_channels, &body).await;
    Ok(LobbyCodeSyncResult {
        message_ids: stored,
        errors,
    })
}

async fn upsert_team_messages(
    adapter: &dl_discord::DiscordAdapter,
    stored: &mut BTreeMap<u64, u64>,
    team_channels: &[u64],
    body: &Map<String, Value>,
) -> Vec<String> {
    let mut errors = Vec::new();
    for &channel_id in team_channels {
        if let Some(message_id) = stored.get(&channel_id).copied() {
            if let Err(err) = adapter.edit_raw_public(channel_id, message_id, body).await {
                errors.push(format!("edit {channel_id}/{message_id}: {err}"));
            }
        } else {
            match adapter.send_raw_public(channel_id, body).await {
                Ok(message_id) => {
                    stored.insert(channel_id, message_id);
                }
                Err(err) => errors.push(format!("post {channel_id}: {err}")),
            }
        }
    }
    errors
}

async fn save_lobby_code_message_ids(
    pool: &PgPool,
    match_id: i64,
    message_ids: &BTreeMap<u64, u64>,
    expected_state: &str,
    lobby_state: &str,
) -> anyhow::Result<bool> {
    let mut value = Map::new();
    for (channel_id, message_id) in message_ids {
        value.insert(channel_id.to_string(), json!(message_id));
    }
    let updated = sqlx::query(
        r#"
        UPDATE scrim.matches
           SET lobby_code_message_ids = $2::jsonb,
               lobby_state = $3,
               updated_at = now()
         WHERE id = $1
           AND lobby_state = $4
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(Value::Object(value))
    .bind(lobby_state)
    .bind(expected_state)
    .execute(pool)
    .await
    .with_context(|| format!("Scrim-Lobbycode-Message-Speicherung fehlgeschlagen: {match_id}"))?
    .rows_affected()
        == 1;
    warn_if_superseded(match_id, expected_state, updated);
    Ok(updated)
}

#[derive(Debug)]
struct ScrimVoiceTeam {
    team_id: i64,
    connect_user_ids: Vec<u64>,
}

#[derive(Debug)]
struct ScrimVoiceChannel {
    match_id: i64,
    team_id: i64,
    channel_id: u64,
}

async fn provision_scrim_voice_channels(
    pool: &PgPool,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
    config: ScrimVoiceConfig,
    match_id: i64,
) -> anyhow::Result<()> {
    match decide_scrim_voice_action(config.enabled, config.category_id, false, false) {
        ScrimVoiceAction::SkipDisabled => {
            tracing::info!(
                match_id,
                action = "skipped",
                reason = "feature_disabled",
                "Scrim-Voice-Entscheidung"
            );
            return Ok(());
        }
        ScrimVoiceAction::SkipMissingCategory => {
            tracing::warn!(
                match_id,
                action = "skipped",
                reason = "category_missing",
                "Scrim-Voice-Entscheidung"
            );
            return Ok(());
        }
        _ => {}
    }
    let category_id = config
        .category_id
        .ok_or_else(|| anyhow!("Scrim-Voice-Kategorie fehlt"))?;
    let teams = load_scrim_voice_teams(pool, match_id).await?;
    if teams.is_empty() {
        tracing::warn!(
            match_id,
            action = "skipped",
            reason = "teams_missing",
            "Scrim-Voice-Entscheidung"
        );
        return Ok(());
    }

    for (team_index, team) in teams.into_iter().enumerate() {
        let channel_name = format!("{} {}", SCRIM_VOICE_CHANNEL_NAME, team_index + 1);
        let existing = stored_scrim_voice_channel(pool, match_id, team.team_id).await?;
        match decide_scrim_voice_action(true, Some(category_id), existing.is_some(), false) {
            ScrimVoiceAction::Keep => {
                tracing::info!(
                    match_id,
                    team_id = team.team_id,
                    channel_id = existing,
                    action = "skipped",
                    reason = "already_created",
                    "Scrim-Voice-Entscheidung"
                );
                continue;
            }
            ScrimVoiceAction::Create => {}
            action => {
                tracing::warn!(
                    match_id,
                    team_id = team.team_id,
                    decision = ?action,
                    action = "skipped",
                    reason = "unexpected_decision",
                    "Scrim-Voice-Entscheidung"
                );
                continue;
            }
        }

        let channel_id = match tempvoice
            .create_restricted_voice_channel(category_id, &channel_name, &team.connect_user_ids)
            .await
        {
            Ok(channel_id) => channel_id,
            Err(err) => {
                tracing::error!(%err, match_id, team_id = team.team_id, action = "error", reason = "discord_create_failed", "Scrim-Voice-Entscheidung");
                continue;
            }
        };

        match store_scrim_voice_channel(pool, match_id, team.team_id, channel_id).await {
            Ok(true) => tracing::info!(
                match_id,
                team_id = team.team_id,
                channel_id,
                action = "created",
                "Scrim-Voice-Entscheidung"
            ),
            Ok(false) => {
                tracing::info!(
                    match_id,
                    team_id = team.team_id,
                    channel_id,
                    action = "skipped",
                    reason = "concurrent_create",
                    "Scrim-Voice-Entscheidung"
                );
                if let Err(err) = tempvoice
                    .delete_managed_voice_channel(channel_id, "Scrim: doppelten Voice entfernen")
                    .await
                {
                    tracing::error!(%err, match_id, team_id = team.team_id, channel_id, action = "error", reason = "duplicate_cleanup_failed", "Scrim-Voice-Entscheidung");
                }
            }
            Err(err) => {
                tracing::error!(%err, match_id, team_id = team.team_id, channel_id, action = "error", reason = "persist_failed", "Scrim-Voice-Entscheidung");
                if let Err(cleanup_err) = tempvoice
                    .delete_managed_voice_channel(channel_id, "Scrim: ungetrackten Voice entfernen")
                    .await
                {
                    tracing::error!(%cleanup_err, match_id, team_id = team.team_id, channel_id, action = "error", reason = "rollback_cleanup_failed", "Scrim-Voice-Entscheidung");
                }
            }
        }
    }
    Ok(())
}

async fn load_scrim_voice_teams(
    pool: &PgPool,
    match_id: i64,
) -> anyhow::Result<Vec<ScrimVoiceTeam>> {
    let rows = sqlx::query(
        r#"
        SELECT t.id::bigint AS team_id,
               p.discord_id,
               m.coach_spectator_discord_id
          FROM scrim.matches m
          JOIN scrim.teams t ON t.id IN (m.team_a_id, m.team_b_id)
          LEFT JOIN scrim.team_members tm ON tm.team_id = t.id
          LEFT JOIN scrim.participants p ON p.id = tm.participant_id
         WHERE m.id = $1
         ORDER BY t.id, p.id
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .fetch_all(pool)
    .await
    .context("Scrim-Voice-Teams laden")?;
    let mut teams = BTreeMap::<i64, BTreeSet<u64>>::new();
    for row in rows {
        let team_id: i64 = row.get("team_id");
        let users = teams.entry(team_id).or_default();
        if let Some(user_id) = valid_channel_id(row.get("discord_id")) {
            users.insert(user_id);
        }
        if let Some(coach_id) = valid_channel_id(row.get("coach_spectator_discord_id")) {
            users.insert(coach_id);
        }
    }
    Ok(teams
        .into_iter()
        .map(|(team_id, connect_user_ids)| ScrimVoiceTeam {
            team_id,
            connect_user_ids: connect_user_ids.into_iter().collect(),
        })
        .collect())
}

async fn stored_scrim_voice_channel(
    pool: &PgPool,
    match_id: i64,
    team_id: i64,
) -> anyhow::Result<Option<u64>> {
    let channel_id = sqlx::query_scalar::<_, i64>(
        "SELECT channel_id FROM scrim.voice_channels WHERE match_id = $1 AND team_id = $2",
    )
    .bind(i32::try_from(match_id)?)
    .bind(i32::try_from(team_id)?)
    .fetch_optional(pool)
    .await?;
    Ok(channel_id.and_then(|id| u64::try_from(id).ok()))
}

async fn store_scrim_voice_channel(
    pool: &PgPool,
    match_id: i64,
    team_id: i64,
    channel_id: u64,
) -> anyhow::Result<bool> {
    let result = sqlx::query(
        r#"
        INSERT INTO scrim.voice_channels(match_id, team_id, channel_id)
        VALUES($1, $2, $3)
        ON CONFLICT (match_id, team_id) DO NOTHING
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .bind(i32::try_from(team_id)?)
    .bind(i64::try_from(channel_id)?)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

async fn cleanup_terminal_scrim_voice_channels(
    pool: &PgPool,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
) -> anyhow::Result<()> {
    let rows = sqlx::query(
        r#"
        SELECT vc.match_id::bigint AS match_id,
               vc.team_id::bigint AS team_id,
               vc.channel_id
          FROM scrim.voice_channels vc
          LEFT JOIN scrim.matches m ON m.id = vc.match_id
         WHERE m.id IS NULL
            OR lower(COALESCE(m.lobby_state, '')) IN ('finished', 'aborted', 'cancelled', 'canceled')
            OR lower(COALESCE(m.status, '')) IN ('finished', 'completed', 'aborted', 'cancelled', 'canceled')
         ORDER BY vc.match_id, vc.team_id
        "#,
    )
    .fetch_all(pool)
    .await
    .context("terminale Scrim-Voice-Channels laden")?;
    for row in rows {
        let channel_id: i64 = row.get("channel_id");
        let Ok(channel_id) = u64::try_from(channel_id) else {
            tracing::error!(
                match_id = row.get::<i64, _>("match_id"),
                team_id = row.get::<i64, _>("team_id"),
                channel_id,
                action = "error",
                reason = "invalid_channel_id",
                "Scrim-Voice-Cleanup"
            );
            continue;
        };
        cleanup_scrim_voice_channel(
            pool,
            tempvoice,
            ScrimVoiceChannel {
                match_id: row.get("match_id"),
                team_id: row.get("team_id"),
                channel_id,
            },
            "Scrim beendet oder abgebrochen",
        )
        .await?;
    }
    Ok(())
}

async fn cleanup_scrim_voice_channels_for_match(
    pool: &PgPool,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
    match_id: i64,
    reason: &str,
) -> anyhow::Result<()> {
    let rows = sqlx::query(
        r#"
        SELECT team_id::bigint AS team_id, channel_id
          FROM scrim.voice_channels
         WHERE match_id = $1
         ORDER BY team_id
        "#,
    )
    .bind(i32::try_from(match_id)?)
    .fetch_all(pool)
    .await?;
    for row in rows {
        let channel_id: i64 = row.get("channel_id");
        let Ok(channel_id) = u64::try_from(channel_id) else {
            tracing::error!(
                match_id,
                team_id = row.get::<i64, _>("team_id"),
                channel_id,
                action = "error",
                reason = "invalid_channel_id",
                "Scrim-Voice-Cleanup"
            );
            continue;
        };
        cleanup_scrim_voice_channel(
            pool,
            tempvoice,
            ScrimVoiceChannel {
                match_id,
                team_id: row.get("team_id"),
                channel_id,
            },
            reason,
        )
        .await?;
    }
    Ok(())
}

async fn cleanup_scrim_voice_channel(
    pool: &PgPool,
    tempvoice: &dl_voice::tempvoice::TempVoiceEngine,
    channel: ScrimVoiceChannel,
    reason: &str,
) -> anyhow::Result<()> {
    let delete_result = tempvoice
        .delete_managed_voice_channel(channel.channel_id, reason)
        .await;
    let already_missing = delete_result
        .as_ref()
        .is_err_and(|err| channel_already_missing(err));
    if let Err(err) = delete_result {
        if !already_missing {
            tracing::error!(%err, match_id = channel.match_id, team_id = channel.team_id, channel_id = channel.channel_id, action = "error", reason = "discord_delete_failed", "Scrim-Voice-Cleanup");
            return Ok(());
        }
    }
    if let Err(err) =
        sqlx::query("DELETE FROM scrim.voice_channels WHERE match_id = $1 AND team_id = $2")
            .bind(i32::try_from(channel.match_id)?)
            .bind(i32::try_from(channel.team_id)?)
            .execute(pool)
            .await
    {
        tracing::error!(%err, match_id = channel.match_id, team_id = channel.team_id, channel_id = channel.channel_id, action = "error", reason = "record_delete_failed", "Scrim-Voice-Cleanup");
        return Err(err.into());
    }
    tracing::info!(
        match_id = channel.match_id,
        team_id = channel.team_id,
        channel_id = channel.channel_id,
        action = "cleanup",
        already_missing,
        "Scrim-Voice-Cleanup"
    );
    Ok(())
}

fn channel_already_missing(err: &str) -> bool {
    err.contains("Unknown Channel") || err.contains("10003") || err.contains("404")
}

fn target_channels(team_a_channel_id: Option<i64>, team_b_channel_id: Option<i64>) -> Vec<u64> {
    [team_a_channel_id, team_b_channel_id]
        .into_iter()
        .filter_map(valid_channel_id)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn valid_channel_id(channel_id: Option<i64>) -> Option<u64> {
    u64::try_from(channel_id?).ok().filter(|id| *id > 0)
}

async fn post_to_targets_or_log(
    adapter: &dl_discord::DiscordAdapter,
    channel_ids: &[u64],
    content: String,
    message_kind: &'static str,
    match_id: i64,
) {
    if channel_ids.is_empty() {
        post_log(
            adapter,
            missing_target_message(match_id, message_kind, line!()),
            match_id,
        )
        .await;
        return;
    }

    for channel_id in channel_ids {
        if let Err(err) = send_content(adapter, *channel_id, &content).await {
            tracing::warn!(%err, match_id, channel_id, "Scrim-Match-Discord-Post fehlgeschlagen");
            post_log(
                adapter,
                target_post_failure_message(match_id, message_kind, *channel_id, &err, line!()),
                match_id,
            )
            .await;
        }
    }
}

async fn post_log(adapter: &dl_discord::DiscordAdapter, content: String, match_id: i64) {
    if let Err(err) = send_content(adapter, LOG_CHANNEL_ID, &content).await {
        tracing::warn!(%err, match_id, channel_id = LOG_CHANNEL_ID, "Scrim-Match-Log-Post fehlgeschlagen");
    }
}

async fn send_content(
    adapter: &dl_discord::DiscordAdapter,
    channel_id: u64,
    content: &str,
) -> Result<u64, String> {
    adapter
        .send_raw_public(channel_id, &message_body(content))
        .await
}

fn message_body(content: &str) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".to_string(), json!(content));
    body.insert("allowed_mentions".to_string(), json!({ "parse": [] }));
    body
}

fn match_status_body(content: &str) -> Map<String, Value> {
    components_v2_body(
        content,
        Vec::new(),
        json!({ "parse": [], "replied_user": false }),
    )
}

fn components_v2_body(
    content: &str,
    extra_components: Vec<Value>,
    allowed_mentions: Value,
) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("flags".to_string(), json!(scrim_adapter::COMPONENTS_V2));
    body.insert("allowed_mentions".to_string(), allowed_mentions);
    let mut components = vec![json!({ "type": 10, "content": content })];
    components.extend(extra_components);
    body.insert(
        "components".to_string(),
        json!([{ "type": 17, "accent_color": SCRIM_GOLD_ACCENT, "components": components }]),
    );
    body
}

fn scrim_payload_hash(value: &Value) -> Vec<u8> {
    use sha2::{Digest, Sha256};

    Sha256::digest(value.to_string().as_bytes()).to_vec()
}

#[async_trait::async_trait]
trait ScrimDiscordEffectSender: Send + Sync {
    async fn send_effect(&self, channel_id: u64, body: &Map<String, Value>) -> Result<u64, String>;
    async fn post_log(&self, content: &str) -> Result<(), String>;
    async fn send_dm_effect(
        &self,
        recipient_user_id: &str,
        body: &Map<String, Value>,
    ) -> Result<DiscordDmReceipt, ScrimDmFailure>;
    async fn edit_effect(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), String>;
}

#[async_trait::async_trait]
impl ScrimDiscordEffectSender for dl_discord::DiscordAdapter {
    async fn send_effect(&self, channel_id: u64, body: &Map<String, Value>) -> Result<u64, String> {
        self.send_raw_public(channel_id, body).await
    }

    async fn post_log(&self, content: &str) -> Result<(), String> {
        send_content(self, LOG_CHANNEL_ID, content)
            .await
            .map(|_| ())
    }

    async fn send_dm_effect(
        &self,
        recipient_user_id: &str,
        body: &Map<String, Value>,
    ) -> Result<DiscordDmReceipt, ScrimDmFailure> {
        let user_id = recipient_user_id
            .parse::<u64>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                ScrimDmFailure::Uncertain("Discord-DM-Recipient-ID ungueltig".to_string())
            })?;
        match self
            .deliver_dm(
                user_id,
                dl_discord::dm_gate::DmIntent::Proactive("scrim"),
                body,
            )
            .await
        {
            Ok(delivery) => Ok(DiscordDmReceipt {
                dm_channel_id: delivery.channel_id.to_string(),
                message_id: delivery.message_id.to_string(),
            }),
            Err(dl_discord::dm_gate::DmError::OptedOut) => Err(ScrimDmFailure::OptedOut),
            Err(err) => Err(ScrimDmFailure::Uncertain(format!(
                "Discord-DM fehlgeschlagen: {err}"
            ))),
        }
    }

    async fn edit_effect(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), String> {
        self.edit_raw_public(channel_id, message_id, body)
            .await
            .map_err(|err| err.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscordEffectOperation {
    Post,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiscordDmReceipt {
    dm_channel_id: String,
    message_id: String,
}

#[derive(Debug)]
enum ScrimDmFailure {
    OptedOut,
    Uncertain(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DiscordEffectTarget {
    Channel { channel_id: u64 },
    Dm { recipient_user_id: String },
}

#[derive(Debug, Clone)]
struct ClaimedDiscordEffect {
    id: i64,
    attempts: i32,
    payload_hash: Vec<u8>,
    effect_type: String,
    operation: DiscordEffectOperation,
    target: DiscordEffectTarget,
    message_id: Option<u64>,
    body: Map<String, Value>,
}

async fn process_one_discord_outbox(
    pool: &PgPool,
    sender: &dyn ScrimDiscordEffectSender,
) -> anyhow::Result<()> {
    mark_expired_discord_effect_leases_uncertain(pool, sender).await?;
    let Some(effect) = claim_next_discord_effect(pool).await? else {
        return Ok(());
    };
    deliver_claimed_discord_effect(pool, sender, effect).await
}

async fn mark_expired_discord_effect_leases_uncertain(
    pool: &PgPool,
    sender: &dyn ScrimDiscordEffectSender,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'uncertain',
               lease_owner = NULL,
               lease_until = NULL,
               last_error_code = 'err_discord_effect_lease_expired',
               last_error_hash = $1,
               updated_at = now()
         WHERE effect_type = 'discord_scrim_effect'
           AND state = 'leased'
           AND lease_until <= now()
         RETURNING id, attempts, payload_hash, payload ->> 'message_kind' AS effect_type,
                   last_error_code
        "#,
    )
    .bind(scrim_payload_hash(&json!({"error": "lease_expired"})))
    .fetch_all(&mut *tx)
    .await?;
    for row in &rows {
        let id = row.get::<i64, _>("id");
        let attempts = row.get::<i32, _>("attempts");
        let payload_hash = row.get::<Vec<u8>, _>("payload_hash");
        let last_error_code = row.get::<String, _>("last_error_code");
        insert_uncertain_effect_receipt_tx(
            &mut tx,
            id,
            attempts,
            &payload_hash,
            &last_error_code,
            "leased outbox effect expired before delivery proof",
        )
        .await?;
    }
    tx.commit().await?;
    for row in rows {
        let id = row.get::<i64, _>("id");
        let attempts = row.get::<i32, _>("attempts");
        let effect_type = row
            .get::<Option<String>, _>("effect_type")
            .unwrap_or_else(|| "unknown".to_string());
        let last_error_code = row.get::<String, _>("last_error_code");
        let error = "leased outbox effect expired before delivery proof";
        report_uncertain_discord_effect(
            sender,
            id,
            &effect_type,
            attempts,
            &last_error_code,
            error,
        )
        .await;
    }
    Ok(())
}

async fn claim_next_discord_effect(pool: &PgPool) -> anyhow::Result<Option<ClaimedDiscordEffect>> {
    let row = sqlx::query(
        r#"
        WITH candidate AS (
            SELECT id
              FROM scrim.outbox_effects
             WHERE effect_type = 'discord_scrim_effect'
               AND (
                    state = 'pending'
                    OR (state = 'retry' AND next_attempt_at <= now())
               )
             ORDER BY created_at, id
             LIMIT 1
             FOR UPDATE SKIP LOCKED
        )
        UPDATE scrim.outbox_effects effect
           SET state = 'leased',
               lease_owner = 'dlbots:scrim_discord_outbox',
               lease_until = now() + interval '30 seconds',
               attempts = attempts + 1,
               next_attempt_at = NULL,
               updated_at = now()
          FROM candidate
         WHERE effect.id = candidate.id
        RETURNING effect.id, effect.attempts, effect.payload_hash, effect.payload
        "#,
    )
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id = row.get::<i64, _>("id");
    let attempts = row.get::<i32, _>("attempts");
    let payload_hash = row.get::<Vec<u8>, _>("payload_hash");
    let payload = row.get::<Value, _>("payload");
    match parse_discord_effect_payload(id, attempts, payload_hash.clone(), &payload) {
        Ok(effect) => Ok(Some(effect)),
        Err(err) => {
            mark_discord_effect_dead(
                pool,
                id,
                attempts,
                &payload_hash,
                "err_discord_effect_invalid_payload",
                &err.to_string(),
            )
            .await?;
            Ok(None)
        }
    }
}

fn parse_discord_effect_payload(
    id: i64,
    attempts: i32,
    payload_hash: Vec<u8>,
    payload: &Value,
) -> anyhow::Result<ClaimedDiscordEffect> {
    let schema = payload
        .get("schema_version")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("discord effect schema_version fehlt"))?;
    if schema != "discord-scrim-effect:v1" {
        return Err(anyhow!("discord effect schema_version ungueltig"));
    }
    let message_kind = payload
        .get("message_kind")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        })
        .ok_or_else(|| anyhow!("discord effect message_kind ungueltig"))?;
    let operation = match payload.get("operation").and_then(Value::as_str) {
        Some("post") => DiscordEffectOperation::Post,
        Some("edit") => DiscordEffectOperation::Edit,
        _ => return Err(anyhow!("discord effect operation ungueltig")),
    };
    let channel_id = optional_snowflake(payload, "channel_id")?;
    let recipient_user_id = optional_snowflake(payload, "recipient_user_id")?;
    let target = match (channel_id, recipient_user_id) {
        (Some(channel_id), None) => DiscordEffectTarget::Channel {
            channel_id: snowflake_to_u64(&channel_id, "discord effect channel_id ungueltig")?,
        },
        (None, Some(recipient_user_id)) => DiscordEffectTarget::Dm { recipient_user_id },
        (Some(_), Some(_)) => {
            return Err(anyhow!(
                "discord effect target darf nicht Channel und DM sein"
            ))
        }
        (None, None) => return Err(anyhow!("discord effect target fehlt")),
    };
    let message_id = payload
        .get("message_id")
        .and_then(Value::as_str)
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| anyhow!("discord effect message_id ungueltig"))?
        .filter(|value| *value > 0);
    if operation == DiscordEffectOperation::Edit && message_id.is_none() {
        return Err(anyhow!("discord edit effect braucht message_id"));
    }
    if operation == DiscordEffectOperation::Edit && matches!(target, DiscordEffectTarget::Dm { .. })
    {
        return Err(anyhow!("discord dm effect erlaubt nur post"));
    }
    let body = payload
        .get("body")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| anyhow!("discord effect body fehlt"))?;
    validate_discord_effect_body(message_kind, operation, &target, &body)?;
    Ok(ClaimedDiscordEffect {
        id,
        attempts,
        payload_hash,
        effect_type: message_kind.to_string(),
        operation,
        target,
        message_id,
        body,
    })
}

fn optional_snowflake(payload: &Value, field: &str) -> anyhow::Result<Option<String>> {
    match payload.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if snowflake_to_u64(value, "snowflake ungueltig").is_ok() => {
            Ok(Some(value.clone()))
        }
        _ => Err(anyhow!("discord effect {field} ungueltig")),
    }
}

fn snowflake_to_u64(value: &str, error: &str) -> anyhow::Result<u64> {
    value
        .parse::<u64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| anyhow!(error.to_string()))
}

fn validate_discord_effect_body(
    message_kind: &str,
    operation: DiscordEffectOperation,
    target: &DiscordEffectTarget,
    body: &Map<String, Value>,
) -> anyhow::Result<()> {
    let body_bytes = serde_json::to_vec(&Value::Object(body.clone()))?;
    if body_bytes.len() > DISCORD_EFFECT_MAX_BODY_BYTES {
        return Err(anyhow!("discord effect body zu gross"));
    }
    validate_allowed_mentions(body.get("allowed_mentions"))?;
    match message_kind {
        "match_status" => {
            require_channel_target(target)?;
            validate_structured_scrim_body(body)
        }
        "match_request_reminder" => {
            require_channel_target(target)?;
            if operation != DiscordEffectOperation::Post {
                return Err(anyhow!("match_request_reminder erlaubt nur post"));
            }
            validate_structured_scrim_body(body)
        }
        "replacement_request" => {
            require_dm_target(target)?;
            if operation != DiscordEffectOperation::Post {
                return Err(anyhow!("replacement_request erlaubt nur post"));
            }
            validate_replacement_request_body(body)
        }
        "lobby_code_text" => {
            require_channel_target(target)?;
            validate_lobby_code_body(body)
        }
        _ => Err(anyhow!("discord effect message_kind unbekannt")),
    }
}

fn require_channel_target(target: &DiscordEffectTarget) -> anyhow::Result<()> {
    if matches!(target, DiscordEffectTarget::Channel { .. }) {
        Ok(())
    } else {
        Err(anyhow!("discord effect braucht Channel-Ziel"))
    }
}

fn require_dm_target(target: &DiscordEffectTarget) -> anyhow::Result<()> {
    if matches!(target, DiscordEffectTarget::Dm { .. }) {
        Ok(())
    } else {
        Err(anyhow!("discord effect braucht DM-Ziel"))
    }
}

fn validate_allowed_mentions(value: Option<&Value>) -> anyhow::Result<()> {
    let allowed = value
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("allowed_mentions fehlt"))?;
    for key in allowed.keys() {
        if !matches!(key.as_str(), "parse" | "users" | "roles" | "replied_user") {
            return Err(anyhow!("allowed_mentions enthaelt unbekanntes Feld"));
        }
    }
    let parse = allowed
        .get("parse")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("allowed_mentions.parse fehlt"))?;
    if !parse.is_empty() {
        return Err(anyhow!("allowed_mentions.parse muss leer sein"));
    }
    for key in ["users", "roles"] {
        if let Some(values) = allowed.get(key) {
            let values = values
                .as_array()
                .ok_or_else(|| anyhow!("allowed_mentions.{key} ist keine Liste"))?;
            for value in values {
                let id = value
                    .as_str()
                    .and_then(|raw| raw.parse::<u64>().ok())
                    .filter(|id| *id > 0)
                    .ok_or_else(|| anyhow!("allowed_mentions.{key} enthaelt ungueltige ID"))?;
                if id == 0 {
                    return Err(anyhow!("allowed_mentions.{key} enthaelt 0"));
                }
            }
        }
    }
    if let Some(replied_user) = allowed.get("replied_user") {
        if !replied_user.is_boolean() {
            return Err(anyhow!("allowed_mentions.replied_user ist kein Bool"));
        }
    }
    Ok(())
}

fn validate_structured_scrim_body(body: &Map<String, Value>) -> anyhow::Result<()> {
    for key in body.keys() {
        if !matches!(
            key.as_str(),
            "flags" | "allowed_mentions" | "components" | "message_reference"
        ) {
            return Err(anyhow!(
                "structured discord effect enthaelt unbekanntes Feld"
            ));
        }
    }
    if body.contains_key("content") {
        return Err(anyhow!(
            "structured discord effect darf kein top-level content haben"
        ));
    }
    if body.get("flags").and_then(Value::as_u64) != Some(scrim_adapter::COMPONENTS_V2) {
        return Err(anyhow!(
            "structured discord effect braucht Components V2 flags"
        ));
    }
    let components = body
        .get("components")
        .and_then(Value::as_array)
        .filter(|components| !components.is_empty())
        .ok_or_else(|| anyhow!("structured discord effect braucht components"))?;
    for component in components {
        let component = component
            .as_object()
            .ok_or_else(|| anyhow!("structured discord component ist kein Objekt"))?;
        if component.get("type").and_then(Value::as_u64) != Some(17) {
            return Err(anyhow!(
                "structured discord effect braucht type-17 container"
            ));
        }
        if component.get("accent_color").and_then(Value::as_u64)
            != Some(u64::from(SCRIM_GOLD_ACCENT))
        {
            return Err(anyhow!(
                "structured discord effect braucht Scrim-Gold-Accent"
            ));
        }
    }
    Ok(())
}

fn validate_replacement_request_body(body: &Map<String, Value>) -> anyhow::Result<()> {
    validate_structured_scrim_body(body)?;
    if body.contains_key("message_reference") {
        return Err(anyhow!(
            "replacement_request dm darf keine message_reference haben"
        ));
    }
    validate_no_direct_mentions(body.get("allowed_mentions"))?;

    let mut request_id: Option<String> = None;
    let mut accept = false;
    let mut decline = false;
    let containers = body
        .get("components")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("replacement_request braucht components"))?;
    for container in containers {
        let Some(container_components) = container.get("components").and_then(Value::as_array)
        else {
            continue;
        };
        for component in container_components {
            if component.get("type").and_then(Value::as_u64) != Some(1) {
                continue;
            }
            let row_components = component
                .get("components")
                .and_then(Value::as_array)
                .ok_or_else(|| anyhow!("replacement_request action row ungueltig"))?;
            for button in row_components {
                let button = button
                    .as_object()
                    .ok_or_else(|| anyhow!("replacement_request button ist kein Objekt"))?;
                if button.get("type").and_then(Value::as_u64) != Some(2) {
                    return Err(anyhow!("replacement_request erlaubt nur Buttons"));
                }
                let custom_id = button
                    .get("custom_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("replacement_request button custom_id fehlt"))?;
                let (button_request_id, action) =
                    scrim_adapter::replacement_request_button_parts(custom_id)
                        .map_err(|err| anyhow!(err))?;
                if let Some(expected) = &request_id {
                    if expected != &button_request_id {
                        return Err(anyhow!("replacement_request button ids uneinheitlich"));
                    }
                } else {
                    request_id = Some(button_request_id);
                }
                match action {
                    scrim_adapter::ReplacementRequestAction::Accept => accept = true,
                    scrim_adapter::ReplacementRequestAction::Decline => decline = true,
                }
            }
        }
    }
    if request_id.is_none() || !accept || !decline {
        return Err(anyhow!(
            "replacement_request braucht accept und decline Buttons"
        ));
    }
    Ok(())
}

fn validate_no_direct_mentions(value: Option<&Value>) -> anyhow::Result<()> {
    let allowed = value
        .and_then(Value::as_object)
        .ok_or_else(|| anyhow!("allowed_mentions fehlt"))?;
    for key in ["users", "roles"] {
        if let Some(values) = allowed.get(key).and_then(Value::as_array) {
            if !values.is_empty() {
                return Err(anyhow!(
                    "replacement_request dm darf keine Mentions erlauben"
                ));
            }
        }
    }
    Ok(())
}

fn validate_lobby_code_body(body: &Map<String, Value>) -> anyhow::Result<()> {
    for key in body.keys() {
        if !matches!(key.as_str(), "content" | "allowed_mentions") {
            return Err(anyhow!(
                "lobby_code_text erlaubt nur content und allowed_mentions"
            ));
        }
    }
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("lobby_code_text braucht content"))?;
    if content.chars().count() > 2_000 || !content.starts_with("Lobby Code: ") {
        return Err(anyhow!("lobby_code_text content ungueltig"));
    }
    Ok(())
}

async fn deliver_claimed_discord_effect(
    pool: &PgPool,
    sender: &dyn ScrimDiscordEffectSender,
    effect: ClaimedDiscordEffect,
) -> anyhow::Result<()> {
    match effect.operation {
        DiscordEffectOperation::Post => match &effect.target {
            DiscordEffectTarget::Channel { channel_id } => {
                match sender.send_effect(*channel_id, &effect.body).await {
                    Ok(message_id) => {
                        mark_discord_effect_delivered(
                            pool,
                            &effect,
                            DiscordDeliveryReceipt::Channel {
                                channel_id: *channel_id,
                                message_id,
                            },
                        )
                        .await?;
                    }
                    Err(err) => {
                        mark_discord_effect_uncertain(
                            pool,
                            sender,
                            &effect,
                            "err_discord_post_uncertain",
                            &err,
                        )
                        .await?;
                    }
                }
            }
            DiscordEffectTarget::Dm { recipient_user_id } => {
                match sender.send_dm_effect(recipient_user_id, &effect.body).await {
                    Ok(receipt) => {
                        mark_discord_effect_delivered(
                            pool,
                            &effect,
                            DiscordDeliveryReceipt::Dm { receipt },
                        )
                        .await?;
                    }
                    Err(ScrimDmFailure::OptedOut) => {
                        mark_discord_effect_dead(
                            pool,
                            effect.id,
                            effect.attempts,
                            &effect.payload_hash,
                            "err_discord_dm_opted_out",
                            "empfaenger hat bot-dms abbestellt",
                        )
                        .await?;
                    }
                    Err(ScrimDmFailure::Uncertain(err)) => {
                        mark_discord_effect_uncertain(
                            pool,
                            sender,
                            &effect,
                            "err_discord_dm_uncertain",
                            &err,
                        )
                        .await?;
                    }
                }
            }
        },
        DiscordEffectOperation::Edit => {
            let message_id = effect
                .message_id
                .ok_or_else(|| anyhow!("discord edit effect braucht message_id"))?;
            match &effect.target {
                DiscordEffectTarget::Channel { channel_id } => {
                    match sender
                        .edit_effect(*channel_id, message_id, &effect.body)
                        .await
                    {
                        Ok(()) => {
                            mark_discord_effect_delivered(
                                pool,
                                &effect,
                                DiscordDeliveryReceipt::Channel {
                                    channel_id: *channel_id,
                                    message_id,
                                },
                            )
                            .await?;
                        }
                        Err(err) => {
                            mark_discord_effect_uncertain(
                                pool,
                                sender,
                                &effect,
                                "err_discord_edit_uncertain",
                                &err,
                            )
                            .await?;
                        }
                    }
                }
                DiscordEffectTarget::Dm { .. } => {
                    mark_discord_effect_dead(
                        pool,
                        effect.id,
                        effect.attempts,
                        &effect.payload_hash,
                        "err_discord_effect_invalid_payload",
                        "discord dm edit ist nicht erlaubt",
                    )
                    .await?;
                }
            }
        }
    }
    Ok(())
}

enum DiscordDeliveryReceipt {
    Channel { channel_id: u64, message_id: u64 },
    Dm { receipt: DiscordDmReceipt },
}

impl DiscordDeliveryReceipt {
    fn remote_message_id(&self) -> String {
        match self {
            Self::Channel {
                channel_id,
                message_id,
            } => format!("discord:{channel_id}:{message_id}"),
            Self::Dm { receipt } => {
                format!("discorddm:{}:{}", receipt.dm_channel_id, receipt.message_id)
            }
        }
    }

    fn payload(&self, operation: DiscordEffectOperation) -> Value {
        match self {
            Self::Channel {
                channel_id,
                message_id,
            } => json!({
                "schema_version": "discord-scrim-effect-receipt:v1",
                "target": "channel",
                "channel_id": channel_id.to_string(),
                "message_id": message_id.to_string(),
                "operation": match operation { DiscordEffectOperation::Post => "post", DiscordEffectOperation::Edit => "edit" },
            }),
            Self::Dm { receipt } => json!({
                "schema_version": "discord-scrim-effect-receipt:v1",
                "target": "dm",
                "dm_channel_id": receipt.dm_channel_id,
                "message_id": receipt.message_id,
                "operation": "post",
            }),
        }
    }
}

async fn mark_discord_effect_delivered(
    pool: &PgPool,
    effect: &ClaimedDiscordEffect,
    delivery: DiscordDeliveryReceipt,
) -> anyhow::Result<()> {
    let remote_message_id = delivery.remote_message_id();
    let receipt_payload = delivery.payload(effect.operation);
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'delivered',
               lease_owner = NULL,
               lease_until = NULL,
               remote_system = 'discord',
               remote_message_id = $2,
               updated_at = now(),
               delivered_at = now()
         WHERE id = $1
           AND state = 'leased'
        "#,
    )
    .bind(effect.id)
    .bind(&remote_message_id)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(anyhow!(
            "discord effect {} konnte nicht delivered markiert werden",
            effect.id
        ));
    }
    reconcile_discord_effect_links_tx(&mut tx, effect.id).await?;
    sqlx::query(
        r#"
        INSERT INTO scrim.effect_receipts(
            outbox_effect_id, remote_system, remote_message_id, payload_hash,
            receipt_payload, status, observed_at
        )
        VALUES($1, 'discord', $2, $3, $4::jsonb, 'confirmed', now())
        ON CONFLICT (remote_system, remote_message_id) WHERE remote_message_id IS NOT NULL DO NOTHING
        "#,
    )
    .bind(effect.id)
    .bind(&remote_message_id)
    .bind(&effect.payload_hash)
    .bind(receipt_payload)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn mark_discord_effect_dead(
    pool: &PgPool,
    outbox_id: i64,
    attempts: i32,
    payload_hash: &[u8],
    error_code: &'static str,
    error: &str,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'dead',
               lease_owner = NULL,
               lease_until = NULL,
               last_error_code = $2,
               last_error_hash = $3,
               updated_at = now()
         WHERE id = $1
           AND state = 'leased'
        "#,
    )
    .bind(outbox_id)
    .bind(error_code)
    .bind(scrim_payload_hash(&json!({"error": error})))
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(anyhow!(
            "discord effect {outbox_id} konnte nicht dead markiert werden"
        ));
    }
    insert_failed_effect_receipt_tx(
        &mut tx,
        outbox_id,
        attempts,
        payload_hash,
        error_code,
        error,
    )
    .await?;
    tx.commit().await?;
    tracing::warn!(outbox_effect_id = outbox_id, error_code, error = %error.chars().take(200).collect::<String>(), "Scrim-Discord-Outbox-Payload dead");
    Ok(())
}

async fn mark_discord_effect_uncertain(
    pool: &PgPool,
    sender: &dyn ScrimDiscordEffectSender,
    effect: &ClaimedDiscordEffect,
    error_code: &'static str,
    error: &str,
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        r#"
        UPDATE scrim.outbox_effects
           SET state = 'uncertain',
               lease_owner = NULL,
               lease_until = NULL,
               last_error_code = $2,
               last_error_hash = $3,
               updated_at = now()
         WHERE id = $1
           AND state = 'leased'
        "#,
    )
    .bind(effect.id)
    .bind(error_code)
    .bind(scrim_payload_hash(&json!({"error": error})))
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(anyhow!(
            "discord effect {} konnte nicht uncertain markiert werden",
            effect.id
        ));
    }
    insert_uncertain_effect_receipt_tx(
        &mut tx,
        effect.id,
        effect.attempts,
        &effect.payload_hash,
        error_code,
        error,
    )
    .await?;
    tx.commit().await?;
    report_uncertain_discord_effect(
        sender,
        effect.id,
        &effect.effect_type,
        effect.attempts,
        error_code,
        error,
    )
    .await;
    Ok(())
}

async fn report_uncertain_discord_effect(
    sender: &dyn ScrimDiscordEffectSender,
    outbox_effect_id: i64,
    effect_type: &str,
    attempts: i32,
    last_error_code: &str,
    error: &str,
) {
    let cause = short_error(error);
    tracing::warn!(
        outbox_effect_id,
        effect_type,
        attempts,
        last_error_code,
        cause = %cause,
        "Scrim-Discord-Outbox-Sendestatus uncertain"
    );
    let content = format!(
        "Scrim-Zustellung unklar: Eine Discord-Nachricht ist weder als zugestellt noch als fehlgeschlagen bestätigt. Sie wird nicht automatisch wiederholt, damit kein doppelter Post entsteht, also bitte im Zielkanal nachsehen. outbox_effect_id={outbox_effect_id} effect_type={effect_type} attempts={attempts} last_error_code={last_error_code} cause={cause}"
    );
    if let Err(err) = sender.post_log(&content).await {
        tracing::warn!(
            %err,
            outbox_effect_id,
            channel_id = LOG_CHANNEL_ID,
            "Scrim-Discord-Outbox-Log-Post fehlgeschlagen"
        );
    }
}

async fn insert_uncertain_effect_receipt_tx(
    tx: &mut Transaction<'_, Postgres>,
    outbox_id: i64,
    attempts: i32,
    payload_hash: &[u8],
    error_code: &str,
    error: &str,
) -> anyhow::Result<()> {
    let remote_task_id = format!("outbox:{outbox_id}:attempt:{attempts}");
    sqlx::query(
        r#"
        INSERT INTO scrim.effect_receipts(
            outbox_effect_id, remote_system, remote_task_id, payload_hash,
            receipt_payload, status, observed_at
        )
        VALUES($1, 'discord', $2, $3, $4::jsonb, 'uncertain', now())
        ON CONFLICT (remote_system, remote_task_id) WHERE remote_task_id IS NOT NULL DO NOTHING
        "#,
    )
    .bind(outbox_id)
    .bind(remote_task_id)
    .bind(payload_hash)
    .bind(json!({
        "schema_version": "discord-scrim-effect-receipt:v1",
        "error_code": error_code,
        "error_hash": hex::encode(scrim_payload_hash(&json!({"error": error}))),
    }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn insert_failed_effect_receipt_tx(
    tx: &mut Transaction<'_, Postgres>,
    outbox_id: i64,
    attempts: i32,
    payload_hash: &[u8],
    error_code: &'static str,
    error: &str,
) -> anyhow::Result<()> {
    let remote_task_id = format!("outbox:{outbox_id}:attempt:{attempts}:dead");
    sqlx::query(
        r#"
        INSERT INTO scrim.effect_receipts(
            outbox_effect_id, remote_system, remote_task_id, payload_hash,
            receipt_payload, status, observed_at
        )
        VALUES($1, 'discord', $2, $3, $4::jsonb, 'failed', now())
        ON CONFLICT (remote_system, remote_task_id) WHERE remote_task_id IS NOT NULL DO NOTHING
        "#,
    )
    .bind(outbox_id)
    .bind(remote_task_id)
    .bind(payload_hash)
    .bind(json!({
        "schema_version": "discord-scrim-effect-receipt:v1",
        "error_code": error_code,
        "error_hash": hex::encode(scrim_payload_hash(&json!({"error": error}))),
    }))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn discord_effect_payload(
    message_kind: &str,
    operation: &str,
    channel_id: u64,
    message_id: Option<u64>,
    body: &Map<String, Value>,
) -> Value {
    json!({
        "schema_version": "discord-scrim-effect:v1",
        "message_kind": message_kind,
        "operation": operation,
        "channel_id": channel_id.to_string(),
        "recipient_user_id": null,
        "message_id": message_id.map(|value| value.to_string()),
        "body": body,
    })
}

#[cfg(test)]
fn discord_dm_effect_payload(
    message_kind: &str,
    recipient_user_id: u64,
    body: &Map<String, Value>,
) -> Value {
    json!({
        "schema_version": "discord-scrim-effect:v1",
        "message_kind": message_kind,
        "operation": "post",
        "channel_id": null,
        "recipient_user_id": recipient_user_id.to_string(),
        "message_id": null,
        "body": body,
    })
}

fn match_request_body(
    request_id: i64,
    team_id: i64,
    content: &str,
    slot_options: &Value,
) -> anyhow::Result<Map<String, Value>> {
    let components = match_request_components(request_id, team_id, slot_options)?;
    let action_rows = components
        .as_array()
        .cloned()
        .ok_or_else(|| anyhow!("match_request_components ist kein Array"))?;
    Ok(components_v2_body(
        content,
        action_rows,
        json!({ "parse": [], "replied_user": false }),
    ))
}

#[cfg(test)]
fn replacement_request_body(replacement_request_id: i64, content: &str) -> Map<String, Value> {
    components_v2_body(
        content,
        vec![json!({
            "type": 1,
            "components": [
                {
                    "type": 2,
                    "style": 3,
                    "label": "Ich springe ein",
                    "custom_id": format!("scrimrepl:v1:{replacement_request_id}:accept")
                },
                {
                    "type": 2,
                    "style": 4,
                    "label": "Passt nicht",
                    "custom_id": format!("scrimrepl:v1:{replacement_request_id}:decline")
                }
            ]
        })],
        json!({ "parse": [], "replied_user": false }),
    )
}

fn lobby_card_message(team_a: &str, team_b: &str) -> String {
    format!(
        "Scrim: {team_a} vs {team_b}\nDie Steam-Lobby wird erst erstellt, wenn jemand aus der Orga auf „Lobby erstellen“ klickt. Den Lobbycode bekommt ihr dann hier."
    )
}

fn lobby_card_failure_message(match_id: i64, reason: &str) -> String {
    format!(
        "Scrim-Lobby-Knopf konnte nicht gepostet werden (Match {match_id}): {}.",
        short_error(reason)
    )
}

fn lobby_card_body(match_id: i64, team_a: &str, team_b: &str) -> Map<String, Value> {
    let mut body = message_body(&lobby_card_message(team_a, team_b));
    body.insert(
        "components".to_string(),
        json!([{
            "type": 1,
            "components": [{
                "type": 2,
                "style": 1,
                "label": "Lobby erstellen",
                "custom_id": format!("{SCRIM_LOBBY_PREFIX}{match_id}"),
            }],
        }]),
    );
    body
}

fn lobby_code_message(code: &str) -> String {
    format!("Lobby Code: {}", code.trim().to_ascii_uppercase())
}

fn match_request_message(
    batch_id: i64,
    template: &str,
    team_name: &str,
    opponent_name: Option<&str>,
    deadline_ts: i64,
    slot_options: &Value,
) -> anyhow::Result<String> {
    let slots = slot_options
        .as_array()
        .ok_or_else(|| anyhow!("slot_options ist kein Array"))?;
    let mut lines = vec![
        format!("Scrim-Terminabfrage #{batch_id}"),
        format!("Team: {team_name}"),
        format!("Gegner: {}", opponent_name.unwrap_or("offen")),
        format!("Vorlage: {}", template_label(template)),
        format!("Antwortfrist: <t:{deadline_ts}:f>"),
        "Slots:".to_string(),
    ];
    for (index, slot) in slots.iter().enumerate() {
        lines.push(format!(
            "{}. {}",
            index + 1,
            format_match_request_slot(slot)?
        ));
    }
    lines.push(
        "Antwortet bitte über die Buttons. Freitext könnt ihr ergänzen, wenn etwas unklar ist."
            .to_string(),
    );
    Ok(lines.join("\n"))
}

fn match_status_message(
    status: &ClaimedMatchStatus,
    target: &MatchStatusTarget,
) -> anyhow::Result<String> {
    let target_team = status
        .teams
        .iter()
        .find(|team| team.team_id == target.team_id)
        .ok_or_else(|| anyhow!("Statusziel ohne Teamdaten: {}", target.team_id))?;
    let match_label = status.team_b_name.as_ref().map_or_else(
        || format!("{} vs Gegner offen", status.team_a_name),
        |team_b_name| format!("{} vs {}", status.team_a_name, team_b_name),
    );
    let vote_summary = status
        .teams
        .iter()
        .map(match_status_vote_summary)
        .collect::<Vec<_>>()
        .join(". ");
    let mut lines = vec![
        format!("Scrim-Status #{}", status.request_id),
        format!("Match: {match_label}"),
        format!(
            "Finaler Termin: {}",
            format_match_request_slot(&status.released_slot)?
        ),
        format!("Abstimmung: {vote_summary}."),
        format!(
            "Zusagen {}: {}",
            target.team_name,
            format_name_list(&target_team.confirmed)
        ),
        format!(
            "Fehlt/unsicher {}: {}",
            target.team_name,
            format_need_list(&target_team.needs)
        ),
    ];
    if target_team.needs.is_empty() {
        lines.push("Ersatzbedarf: keiner sichtbar.".to_string());
        lines.push("Nächste Aktion: Lineup bestätigen und Lobby vorbereiten.".to_string());
    } else {
        lines.push(format!(
            "Ersatzbedarf: {} Spieler klären: {}",
            target_team.needs.len(),
            format_need_list(&target_team.needs)
        ));
        lines.push("Nächste Aktion: Ersatz klären, dann Lineup bestätigen.".to_string());
    }
    lines.push(format!(
        "Terminabfrage: {}",
        discord_message_url(target.query_channel_id, target.query_message_id)
    ));
    Ok(lines.join("\n"))
}

fn match_status_vote_summary(team: &MatchStatusTeam) -> String {
    format!(
        "{}: {} {}, {} offen/unsicher, {} Kein Slot passt",
        team.team_name,
        team.confirmed.len(),
        if team.confirmed.len() == 1 {
            "Zusage"
        } else {
            "Zusagen"
        },
        team.needs.len(),
        team.no_slot_count
    )
}

fn format_name_list(names: &[String]) -> String {
    if names.is_empty() {
        "keine".to_string()
    } else {
        names.join(", ")
    }
}

fn format_need_list(needs: &[MatchStatusNeed]) -> String {
    if needs.is_empty() {
        return "keine".to_string();
    }
    needs
        .iter()
        .map(|need| format!("{} ({})", need.display_name, need.reason))
        .collect::<Vec<_>>()
        .join(", ")
}

fn discord_message_url(channel_id: u64, message_id: u64) -> String {
    format!("https://discord.com/channels/{MAIN_GUILD_ID}/{channel_id}/{message_id}")
}

fn match_request_reminder_message(
    template: &str,
    team_name: &str,
    target_user_ids: &[u64],
    target_role_id: Option<u64>,
) -> anyhow::Result<String> {
    let target = if target_user_ids.is_empty() {
        target_role_id.map_or_else(|| "euch".to_string(), |id| format!("<@&{id}>"))
    } else {
        target_user_ids
            .iter()
            .map(|id| format!("<@{id}>"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match template {
        MATCH_REQUEST_REMINDER_TEMPLATE_MISSING_RESPONSE => Ok(format!(
            "Erinnerung für {team_name}: Es fehlen noch Antworten von {target}.\nBitte stimmt in der Terminabfrage oben ab."
        )),
        MATCH_REQUEST_REMINDER_TEMPLATE_DEADLINE_SOON => Ok(format!(
            "Erinnerung für {team_name}: Die Frist läuft bald ab und es fehlen noch Antworten von {target}.\nBitte stimmt in der Terminabfrage oben ab, damit der Termin stehen kann."
        )),
        MATCH_REQUEST_REMINDER_TEMPLATE_CONFIRMATION_OPEN => Ok(format!(
            "Erinnerung für {team_name}: Es fehlen noch Bestätigungen von {target}.\nBitte gebt oben kurz Bescheid, ob ihr beim Match dabei seid."
        )),
        _ => Err(anyhow!("Unbekannte Scrim-Reminder-Vorlage: {template}")),
    }
}

fn match_request_reminder_body(
    content: &str,
    source_message_id: u64,
    target_user_ids: &[u64],
) -> Map<String, Value> {
    let mut body = components_v2_body(
        content,
        Vec::new(),
        json!({
            "parse": [],
            "users": target_user_ids.iter().map(u64::to_string).collect::<Vec<_>>(),
            "replied_user": false,
        }),
    );
    body.insert(
        "message_reference".to_string(),
        json!({ "message_id": source_message_id.to_string(), "fail_if_not_exists": false }),
    );
    body
}

fn match_request_components(
    request_id: i64,
    team_id: i64,
    slot_options: &Value,
) -> anyhow::Result<Value> {
    let slots = slot_options
        .as_array()
        .ok_or_else(|| anyhow!("slot_options ist kein Array"))?;
    let mut buttons = Vec::with_capacity(slots.len() + 1);
    for index in 0..slots.len() {
        buttons.push(json!({
            "type": 2,
            "style": 3,
            "label": format!("Slot {} passt", index + 1),
            "custom_id": format!("{MATCH_REQUEST_RESPONSE_PREFIX}slot:{request_id}:{team_id}:{index}"),
        }));
    }
    buttons.push(json!({
        "type": 2,
        "style": 2,
        "label": "Kein Slot passt",
        "custom_id": format!("{MATCH_REQUEST_RESPONSE_PREFIX}none:{request_id}:{team_id}"),
    }));

    Ok(Value::Array(
        buttons
            .chunks(5)
            .map(|chunk| {
                json!({
                    "type": 1,
                    "components": chunk,
                })
            })
            .collect(),
    ))
}

fn parse_match_request_response_custom_id(value: &str) -> Option<ParsedMatchRequestResponse> {
    let rest = value.strip_prefix(MATCH_REQUEST_RESPONSE_PREFIX)?;
    let mut parts = rest.split(':');
    let action = parts.next()?;
    let request_id = parts.next()?.parse().ok()?;
    let team_id = parts.next()?.parse().ok()?;
    let slot_index = match action {
        "slot" => parts.next()?.parse().ok()?,
        "none" => -1,
        _ => return None,
    };
    if parts.next().is_some() || request_id <= 0 || team_id <= 0 || slot_index < -1 {
        return None;
    }
    Some(ParsedMatchRequestResponse {
        request_id,
        team_id,
        slot_index,
    })
}

fn match_request_response_lock_keys(
    request_id: i64,
    participant_id: i64,
) -> anyhow::Result<(i32, i32)> {
    Ok((i32::try_from(request_id)?, i32::try_from(participant_id)?))
}

async fn record_match_request_response(
    pool: &PgPool,
    input: MatchRequestResponseInput,
) -> anyhow::Result<MatchRequestResponseOutcome> {
    let Some(parsed) = parse_match_request_response_custom_id(&input.custom_id) else {
        return Ok(MatchRequestResponseOutcome::InvalidAction);
    };
    let user_id = i64::try_from(input.user_id).context("Discord-User-ID zu gross")?;
    let channel_id = i64::try_from(input.channel_id).context("Discord-Channel-ID zu gross")?;
    let message_id = input
        .message_id
        .map(i64::try_from)
        .transpose()
        .context("Discord-Message-ID zu gross")?;

    let mut tx = pool.begin().await?;
    if !lock_transition_and_require_legacy(&mut tx).await? {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::RuntimeClosed);
    }

    let Some(row) = sqlx::query(
        r#"
        SELECT mr.status,
               mr.slot_options,
               mr.team_query_message_ids,
               tm.participant_id::bigint AS participant_id
          FROM scrim.match_requests mr
          LEFT JOIN scrim.participants p ON p.discord_id = $3
          LEFT JOIN scrim.team_members tm ON tm.participant_id = p.id AND tm.team_id = $2
         WHERE mr.id = $1
           AND (mr.team_a_id = $2 OR mr.team_b_id = $2)
        "#,
    )
    .bind(i32::try_from(parsed.request_id)?)
    .bind(i32::try_from(parsed.team_id)?)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::InvalidAction);
    };

    let status = row.get::<String, _>("status");
    if !matches!(
        status.as_str(),
        MATCH_REQUEST_STATUS_OPEN | MATCH_REQUEST_STATUS_POST_FAILED
    ) {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::NotOpen);
    }
    let participant_id = row.get::<Option<i64>, _>("participant_id");
    let Some(participant_id) = participant_id else {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::WrongTeam);
    };
    let slot_options: Value = row.get("slot_options");
    let slot_count = slot_options
        .as_array()
        .ok_or_else(|| anyhow!("slot_options ist kein Array"))?
        .len();
    if parsed.slot_index >= 0 && parsed.slot_index as usize >= slot_count {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::InvalidAction);
    }
    let message_ids: Value = row.get("team_query_message_ids");
    if !posted_message_matches(&message_ids, parsed.team_id, channel_id, message_id) {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::WrongMessage);
    }

    let (lock_a, lock_b) = match_request_response_lock_keys(parsed.request_id, participant_id)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(lock_a)
        .bind(lock_b)
        .execute(&mut *tx)
        .await?;

    let Some(current_row) = sqlx::query(
        r#"
        SELECT mr.status,
               mr.slot_options,
               mr.team_query_message_ids,
               tm.participant_id::bigint AS participant_id
          FROM scrim.match_requests mr
          LEFT JOIN scrim.participants p ON p.discord_id = $3
          LEFT JOIN scrim.team_members tm ON tm.participant_id = p.id AND tm.team_id = $2
         WHERE mr.id = $1
           AND (mr.team_a_id = $2 OR mr.team_b_id = $2)
         FOR UPDATE OF mr
        "#,
    )
    .bind(i32::try_from(parsed.request_id)?)
    .bind(i32::try_from(parsed.team_id)?)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::InvalidAction);
    };
    let current_status = current_row.get::<String, _>("status");
    if !matches!(
        current_status.as_str(),
        MATCH_REQUEST_STATUS_OPEN | MATCH_REQUEST_STATUS_POST_FAILED
    ) {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::NotOpen);
    }
    if current_row.get::<Option<i64>, _>("participant_id") != Some(participant_id) {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::WrongTeam);
    }
    let current_slot_options: Value = current_row.get("slot_options");
    let current_slot_count = current_slot_options
        .as_array()
        .ok_or_else(|| anyhow!("slot_options ist kein Array"))?
        .len();
    if parsed.slot_index >= 0 && parsed.slot_index as usize >= current_slot_count {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::InvalidAction);
    }
    let current_message_ids: Value = current_row.get("team_query_message_ids");
    if !posted_message_matches(&current_message_ids, parsed.team_id, channel_id, message_id) {
        tx.rollback().await?;
        return Ok(MatchRequestResponseOutcome::WrongMessage);
    }
    if parsed.slot_index == -1 {
        sqlx::query(
            r#"
            DELETE FROM scrim.match_request_responses
             WHERE request_id = $1
               AND team_id = $2
               AND participant_id = $3
               AND slot_index <> -1
            "#,
        )
        .bind(i32::try_from(parsed.request_id)?)
        .bind(i32::try_from(parsed.team_id)?)
        .bind(i32::try_from(participant_id)?)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            r#"
            DELETE FROM scrim.match_request_responses
             WHERE request_id = $1
               AND team_id = $2
               AND participant_id = $3
               AND slot_index = -1
            "#,
        )
        .bind(i32::try_from(parsed.request_id)?)
        .bind(i32::try_from(parsed.team_id)?)
        .bind(i32::try_from(participant_id)?)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        r#"
        INSERT INTO scrim.match_request_responses(
            request_id, team_id, participant_id, discord_user_id, slot_index, response,
            source, message_id, channel_id, responded_at, updated_at
        )
        VALUES($1, $2, $3, $4, $5, $6, 'button', $7, $8, now(), now())
        ON CONFLICT(request_id, team_id, participant_id, slot_index) DO UPDATE SET
            discord_user_id = excluded.discord_user_id,
            response = excluded.response,
            source = excluded.source,
            message_id = excluded.message_id,
            channel_id = excluded.channel_id,
            responded_at = now(),
            updated_at = now()
        "#,
    )
    .bind(i32::try_from(parsed.request_id)?)
    .bind(i32::try_from(parsed.team_id)?)
    .bind(i32::try_from(participant_id)?)
    .bind(user_id)
    .bind(parsed.slot_index)
    .bind(if parsed.slot_index == -1 {
        "unavailable"
    } else {
        "available"
    })
    .bind(message_id)
    .bind(channel_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(if parsed.slot_index == -1 {
        MatchRequestResponseOutcome::SavedNone
    } else {
        MatchRequestResponseOutcome::SavedSlot(parsed.slot_index + 1)
    })
}

fn posted_message_matches(
    message_ids: &Value,
    team_id: i64,
    channel_id: i64,
    message_id: Option<i64>,
) -> bool {
    let Some(entry) = message_ids.get(team_id.to_string()) else {
        return false;
    };
    entry.get("channel_id").and_then(Value::as_i64) == Some(channel_id)
        && entry.get("message_id").and_then(Value::as_i64) == message_id
}

fn message_ids_for_team(message_ids: &Value, team_id: i64) -> Option<(u64, u64)> {
    let entry = message_ids.get(team_id.to_string())?;
    let channel_id = entry
        .get("channel_id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)?;
    let message_id = entry
        .get("message_id")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)?;
    Some((channel_id, message_id))
}

fn match_request_response_reply(outcome: MatchRequestResponseOutcome) -> dl_discord::BridgeReply {
    let text = match outcome {
        MatchRequestResponseOutcome::SavedSlot(slot) => {
            format!("Antwort gespeichert: Slot {slot} passt.")
        }
        MatchRequestResponseOutcome::SavedNone => {
            "Antwort gespeichert: Kein Slot passt.".to_string()
        }
        MatchRequestResponseOutcome::InvalidAction => {
            "Diese Terminantwort ist ungültig.".to_string()
        }
        MatchRequestResponseOutcome::NotOpen => {
            "Diese Abstimmung ist nicht mehr offen.".to_string()
        }
        MatchRequestResponseOutcome::WrongMessage => {
            "Diese Antwort passt nicht zu dieser Terminabfrage.".to_string()
        }
        MatchRequestResponseOutcome::WrongTeam => {
            "Diese Terminabfrage gehört nicht zu deinem Team.".to_string()
        }
        MatchRequestResponseOutcome::RuntimeClosed => {
            "Scrim-Planung ist gerade nicht eindeutig lokal beschreibbar. Bitte kurz später erneut versuchen."
                .to_string()
        }
    };
    dl_discord::BridgeReply::ephemeral_text(text)
}

fn template_label(template: &str) -> &str {
    match template {
        "regular_scrim" => "Regulärer Scrim",
        "testmatch" => "Testmatch",
        "training" => "Training/Teamspiel",
        value => value,
    }
}

fn format_match_request_slot(slot: &Value) -> anyhow::Result<String> {
    let day = slot
        .get("day")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("slot day fehlt"))?;
    let from = slot
        .get("from")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow!("slot from fehlt"))?;
    let to = slot
        .get("to")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow!("slot to fehlt"))?;
    Ok(format!(
        "{} {}-{}",
        day_label(day),
        minute_label(from)?,
        minute_label(to)?
    ))
}

fn day_label(day: &str) -> &str {
    match day {
        "mon" => "Montag",
        "tue" => "Dienstag",
        "wed" => "Mittwoch",
        "thu" => "Donnerstag",
        "fri" => "Freitag",
        "sat" => "Samstag",
        "sun" => "Sonntag",
        value => value,
    }
}

fn minute_label(value: i64) -> anyhow::Result<String> {
    if !(0..=1440).contains(&value) {
        return Err(anyhow!("slot minute außerhalb des Tages"));
    }
    Ok(format!("{:02}:{:02}", value / 60, value % 60))
}

fn lobby_code_success_log_message(
    match_id: i64,
    code: &str,
    target_count: usize,
    _source_line: u32,
) -> String {
    format!(
        "Scrim-Lobbycode gepostet (Match {match_id}, Ziele: {target_count}, Code: {}).",
        code
    )
}

fn start_success_log_message(
    match_id: i64,
    outcome: &ScrimLobbyOutcome,
    _source_line: u32,
) -> String {
    format!(
        "Scrim-Lobby erstellt (Match {match_id}, Code: {}, eingeladen: {}, Einladung fehlgeschlagen: {}, ohne Steam-Verknüpfung: {}).",
        outcome.join_code.trim().to_ascii_uppercase(),
        outcome.invited_participants.len(),
        outcome.failed_invites.len(),
        outcome.unlinked_participants.len(),
    )
}

fn result_success_log_message(
    match_id: i64,
    outcome: &ScrimMatchResultOutcome,
    _source_line: u32,
) -> String {
    outcome.winner_team_id.map_or_else(
        || format!("Scrim-Ergebnis gespeichert (Match {match_id})."),
        |team_id| format!("Scrim-Ergebnis gespeichert (Match {match_id}, Sieger: Team {team_id})."),
    )
}

fn target_post_failure_message(
    match_id: i64,
    message_kind: &str,
    channel_id: u64,
    reason: &str,
    _source_line: u32,
) -> String {
    format!(
        "Scrim-Meldung konnte nicht gepostet werden (Match {match_id}, Typ {message_kind}, Kanal {channel_id}): {}.",
        short_error(reason)
    )
}

fn lobby_code_failure_message(match_id: i64, reason: &str, _source_line: u32) -> String {
    format!("Scrim-Lobbycode konnte nicht gepostet werden (Match {match_id}): {reason}.")
}

fn match_request_success_log_message(
    batch_id: i64,
    target_count: usize,
    _source_line: u32,
) -> String {
    format!("Scrim-Terminabfragen gepostet (Batch {batch_id}, Ziele: {target_count}).")
}

fn match_request_failure_message(batch_id: i64, reason: &str, _source_line: u32) -> String {
    format!("Scrim-Terminabfragen konnten nicht gepostet werden (Batch {batch_id}): {reason}.")
}

fn match_status_success_log_message(
    request_id: i64,
    target_count: usize,
    _source_line: u32,
) -> String {
    format!("Scrim-Match-Status gepostet (Abfrage {request_id}, Ziele: {target_count}).")
}

fn match_status_failure_log_message(request_id: i64, reason: &str, _source_line: u32) -> String {
    format!("Scrim-Match-Status konnte nicht gepostet werden (Abfrage {request_id}): {reason}.")
}

fn match_request_reminder_success_log_message(
    reminder_id: i64,
    request_id: i64,
    team_id: i64,
    target_kind: &str,
    _source_line: u32,
) -> String {
    format!(
        "Scrim-Reminder gepostet (Reminder {reminder_id}, Abfrage {request_id}, Team {team_id}, Ziel: {target_kind})."
    )
}

fn match_request_reminder_failure_log_message(
    reminder_id: i64,
    request_id: i64,
    reason: &str,
    _source_line: u32,
) -> String {
    format!(
        "Scrim-Reminder konnte nicht gepostet werden (Reminder {reminder_id}, Abfrage {request_id}): {reason}."
    )
}

fn start_failure_message(match_id: i64, _source_line: u32) -> String {
    format!(
        "Scrim-Lobby ließ sich nicht starten (Match {match_id}). Der Steam-GC war nicht erreichbar oder die Lobby-Erstellung schlug fehl. Details stehen im Bot-Log. Der Start lässt sich erneut anstoßen."
    )
}

fn result_success_message(
    match_id: i64,
    outcome: &ScrimMatchResultOutcome,
    winner_team_name: Option<&str>,
    _source_line: u32,
) -> String {
    match outcome.winner_team_id {
        Some(team_id) => {
            let winner = winner_team_name
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Team {team_id}"));
            format!("Scrim beendet. Das Ergebnis ist eingetragen. Sieger: {winner}.")
        }
        None => {
            format!("Scrim beendet. Das Ergebnis ist eingetragen (Match {match_id}).")
        }
    }
}

fn result_failure_message(match_id: i64, error: &str, _source_line: u32) -> String {
    format!(
        "Scrim-Ergebnis konnte noch nicht abgerufen werden (Match {match_id}). Fehler: {}. Der Abruf wird später erneut versucht und kann auch manuell angestoßen werden.",
        short_error(error)
    )
}

fn result_wait_timeout_message(match_id: i64, steam_match_id: Option<i64>) -> String {
    match steam_match_id {
        Some(steam_match_id) => format!(
            "Scrim-Ergebnis für Match {match_id} (Steam-Match-ID #{steam_match_id}) war nach {RESULT_WAIT_LIMIT_HOURS} Stunden noch nicht final. Der automatische Abruf wurde beendet. Bitte die Match-ID prüfen: Stimmt sie, startet „Ergebnis holen“ im Dashboard den Abruf neu. Sonst die richtige ID eintragen."
        ),
        None => format!(
            "Scrim-Ergebnis für Match {match_id} war nach {RESULT_WAIT_LIMIT_HOURS} Stunden noch nicht final. Der automatische Abruf wurde beendet. Bitte die Match-ID im Dashboard eintragen oder das Ergebnis manuell anstoßen."
        ),
    }
}

fn result_credit_failure_message(match_id: i64, error: &str) -> String {
    format!(
        "Scrim-Ergebnis wurde abgerufen, konnte aber nicht für die Teams gewertet werden (Match {match_id}). Fehler: {}. Bitte die Wertung von Hand prüfen.",
        short_error(error)
    )
}

fn short_error(error: &str) -> String {
    let mut out = error.trim().chars().take(220).collect::<String>();
    if error.trim().chars().count() > 220 {
        out.push_str("...");
    }
    if out.is_empty() {
        "unbekannt".to_string()
    } else {
        out
    }
}

fn missing_target_message(match_id: i64, message_kind: &str, _source_line: u32) -> String {
    format!(
        "Scrim-Meldung ohne Zielkanal (Match {match_id}, Typ {message_kind}). Bitte die Teamkanäle prüfen."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    struct RelayOnlyHandler;

    struct NoDashboardMemberLookup;

    #[async_trait::async_trait]
    impl dl_dashboard::MemberLookup for NoDashboardMemberLookup {
        async fn member_access(
            &self,
            _guild_id: Option<u64>,
            _user_id: u64,
        ) -> Option<dl_dashboard::MemberAccessInfo> {
            None
        }
    }

    struct NoDashboardNameResolver;

    #[async_trait::async_trait]
    impl dl_dashboard::NameResolver for NoDashboardNameResolver {
        async fn resolve(&self, _user_ids: &[u64]) -> std::collections::HashMap<u64, String> {
            std::collections::HashMap::new()
        }
    }

    struct RecordingDiscordSender {
        sent: tokio::sync::Mutex<Vec<(u64, Value)>>,
        dm_sent: tokio::sync::Mutex<Vec<(String, Value)>>,
        logs: tokio::sync::Mutex<Vec<String>>,
        fail_send: bool,
    }

    impl RecordingDiscordSender {
        fn new(fail_send: bool) -> Self {
            Self {
                sent: tokio::sync::Mutex::new(Vec::new()),
                dm_sent: tokio::sync::Mutex::new(Vec::new()),
                logs: tokio::sync::Mutex::new(Vec::new()),
                fail_send,
            }
        }
    }

    #[async_trait::async_trait]
    impl ScrimDiscordEffectSender for RecordingDiscordSender {
        async fn send_effect(
            &self,
            channel_id: u64,
            body: &Map<String, Value>,
        ) -> Result<u64, String> {
            self.sent
                .lock()
                .await
                .push((channel_id, Value::Object(body.clone())));
            if self.fail_send {
                Err("discord timeout after send attempt".to_string())
            } else {
                Ok(9001)
            }
        }

        async fn post_log(&self, content: &str) -> Result<(), String> {
            self.logs.lock().await.push(content.to_string());
            Ok(())
        }

        async fn send_dm_effect(
            &self,
            recipient_user_id: &str,
            body: &Map<String, Value>,
        ) -> Result<DiscordDmReceipt, ScrimDmFailure> {
            self.dm_sent
                .lock()
                .await
                .push((recipient_user_id.to_string(), Value::Object(body.clone())));
            if self.fail_send {
                Err(ScrimDmFailure::Uncertain(
                    "discord dm timeout after send attempt".to_string(),
                ))
            } else {
                Ok(DiscordDmReceipt {
                    dm_channel_id: "7001".to_string(),
                    message_id: "9001".to_string(),
                })
            }
        }

        async fn edit_effect(
            &self,
            channel_id: u64,
            message_id: u64,
            body: &Map<String, Value>,
        ) -> Result<(), String> {
            self.sent.lock().await.push((
                channel_id,
                json!({"message_id": message_id, "body": Value::Object(body.clone())}),
            ));
            if self.fail_send {
                Err("discord edit timeout".to_string())
            } else {
                Ok(())
            }
        }
    }

    async fn insert_discord_effect(
        pool: &PgPool,
        idempotency_key: &str,
        payload: &Value,
        state: &str,
    ) -> anyhow::Result<i64> {
        let row = sqlx::query(
            r#"
            INSERT INTO scrim.outbox_effects(
                effect_type, idempotency_key, payload_hash, payload, state, lease_owner, lease_until
            )
            VALUES(
                'discord_scrim_effect', $1, $2, $3::jsonb, $4,
                CASE WHEN $4 = 'leased' THEN 'dlbots:scrim_discord_outbox' ELSE NULL END,
                CASE WHEN $4 = 'leased' THEN now() + interval '30 seconds' ELSE NULL END
            )
            RETURNING id
            "#,
        )
        .bind(idempotency_key)
        .bind(scrim_payload_hash(payload))
        .bind(payload)
        .bind(state)
        .fetch_one(pool)
        .await?;
        Ok(row.get("id"))
    }

    #[async_trait::async_trait]
    impl dl_discord::InteractionHandler for RelayOnlyHandler {
        async fn handle(
            &self,
            _interaction: dl_discord::BridgeInteraction,
        ) -> dl_discord::BridgeReply {
            dl_discord::BridgeReply::ephemeral_text("Turnier hat die Antwort erhalten.")
        }
    }

    #[tokio::test]
    async fn relay_interaction_hat_keinen_lokalen_mutation_fallback() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        sqlx::query(
            "SELECT applied FROM scrim.transition_runtime_control(0, 'draining', 'turniere', '42', 'Coach', 'runtime:test', 'runtime:test', '{}'::jsonb)",
        )
        .fetch_one(pool)
        .await?;
        let mut router = dl_discord::InteractionRouter::new();
        register(
            &mut router,
            pool.clone(),
            ScrimRuntimeGate::new(pool.clone(), Duration::ZERO),
            Arc::new(RelayOnlyHandler),
        );

        let handler = router
            .resolve_component("scrimreq:v1:slot:31:1:0")
            .expect("relay handler");
        let reply = handler
            .handle(dl_discord::BridgeInteraction {
                custom_id: "scrimreq:v1:slot:31:1:0".to_string(),
                user_id: 555,
                channel_id: 100,
                message_id: Some(9001),
                ..dl_discord::BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            reply.content.as_deref(),
            Some("Turnier hat die Antwort erhalten.")
        );
        let writes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM scrim.match_request_responses WHERE request_id = 31",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(writes, 0, "relay must not fall back to local persistence");

        let replacement_handler = router
            .resolve_component("scrimrepl:v1:77:accept")
            .expect("replacement relay handler");
        let replacement_reply = replacement_handler
            .handle(dl_discord::BridgeInteraction {
                custom_id: "scrimrepl:v1:77:accept".to_string(),
                user_id: 555,
                channel_id: 100,
                message_id: Some(9001),
                ..dl_discord::BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            replacement_reply.content.as_deref(),
            Some("Turnier hat die Antwort erhalten.")
        );
        Ok(())
    }

    #[tokio::test]
    async fn replacement_button_legacy_fail_closed_ohne_lokalen_fallback() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let mut router = dl_discord::InteractionRouter::new();
        register(
            &mut router,
            pool.clone(),
            ScrimRuntimeGate::new(pool.clone(), Duration::ZERO),
            Arc::new(RelayOnlyHandler),
        );

        let handler = router
            .resolve_component("scrimrepl:v1:77:accept")
            .expect("replacement handler");
        let reply = handler
            .handle(dl_discord::BridgeInteraction {
                custom_id: "scrimrepl:v1:77:accept".to_string(),
                user_id: 555,
                channel_id: 100,
                message_id: Some(9001),
                ..dl_discord::BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some(
                "Ersatzantworten werden hier nicht lokal verarbeitet. Bitte die aktuelle Turnier-Nachricht verwenden."
            )
        );
        let writes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scrim.replacement_requests")
            .fetch_one(pool)
            .await?;
        assert_eq!(writes, 0);
        Ok(())
    }

    #[test]
    fn scrim_voice_entscheidung_deckt_create_skip_keep_und_cleanup_ab() {
        assert_eq!(
            decide_scrim_voice_action(false, Some(10), false, false),
            ScrimVoiceAction::SkipDisabled
        );
        assert_eq!(
            decide_scrim_voice_action(true, None, false, false),
            ScrimVoiceAction::SkipMissingCategory
        );
        assert_eq!(
            decide_scrim_voice_action(true, Some(10), false, false),
            ScrimVoiceAction::Create
        );
        assert_eq!(
            decide_scrim_voice_action(true, Some(10), true, false),
            ScrimVoiceAction::Keep
        );
        assert_eq!(
            decide_scrim_voice_action(false, None, true, true),
            ScrimVoiceAction::Cleanup
        );
        assert_eq!(
            decide_scrim_voice_action(true, Some(10), false, true),
            ScrimVoiceAction::SkipNoChannel
        );
    }

    #[tokio::test]
    async fn claim_next_pending_match_markiert_start_und_verhindert_doppelstart() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 12, STATE_STARTING).await?;
        insert_match(pool, 10, STATE_START_REQUESTED).await?;
        insert_match(pool, 11, STATE_RESULT_REQUESTED).await?;
        insert_match(pool, 13, "lobby_open").await?;
        insert_match(pool, 14, STATE_CARD_REQUESTED).await?;

        let first = claim_next_pending_match(pool).await?;
        assert_eq!(
            first,
            Some(ClaimedMatch {
                match_id: 10,
                action: ScrimDriverAction::Start,
                team_channels: vec![100, 200],
            })
        );
        assert_eq!(lobby_state(pool, 10).await?, STATE_STARTING);

        let second = claim_next_pending_match(pool).await?;
        assert_eq!(
            second,
            Some(ClaimedMatch {
                match_id: 11,
                action: ScrimDriverAction::FetchResult,
                team_channels: vec![100, 200],
            })
        );
        assert_eq!(lobby_state(pool, 11).await?, STATE_RESULT_FETCHING);
        assert_eq!(lobby_state(pool, 12).await?, STATE_STARTING);
        let third = claim_next_pending_match(pool).await?;
        assert_eq!(
            third,
            Some(ClaimedMatch {
                match_id: 13,
                action: ScrimDriverAction::PostLobbyCode,
                team_channels: vec![100, 200],
            })
        );
        assert_eq!(lobby_state(pool, 13).await?, "lobby_posting");
        let fourth = claim_next_pending_match(pool).await?;
        assert_eq!(
            fourth,
            Some(ClaimedMatch {
                match_id: 14,
                action: ScrimDriverAction::PostLobbyCard,
                team_channels: vec![100, 200],
            })
        );
        assert_eq!(lobby_state(pool, 14).await?, STATE_CARD_POSTING);
        assert_eq!(claim_next_pending_match(pool).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn geholtes_ergebnis_zaehlt_fuer_teams_und_bleibt_beim_wiederholen_gleich() -> TestResult
    {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 31, STATE_RESULT_FETCHING).await?;
        insert_match(pool, 32, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 80, 31, 555).await?;
        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(555),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 555, "winning_team": 0 }),
        };
        save_match_result_ref_success(pool, 80, &outcome).await?;
        assert_eq!(
            credit_scrim_result(pool, 31, Some(80), &outcome).await?,
            ResultCredit::Selected
        );
        assert_eq!(
            credit_scrim_result(pool, 31, Some(80), &outcome).await?,
            ResultCredit::AlreadySelected
        );

        let party_outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(556),
            winner_team_id: Some(2),
            result_json: json!({ "match_id": 556, "winning_team": 1 }),
        };
        assert_eq!(
            credit_scrim_result(pool, 32, None, &party_outcome).await?,
            ResultCredit::Selected
        );
        assert_eq!(
            credit_scrim_result(pool, 32, None, &party_outcome).await?,
            ResultCredit::AlreadySelected
        );

        let rows = sqlx::query(
            "SELECT match_id, winner_team_id FROM scrim.selected_match_results WHERE match_id IN (31, 32) ORDER BY match_id",
        )
        .fetch_all(pool)
        .await?;
        let winners = rows
            .iter()
            .map(|row| {
                (
                    row.get::<i32, _>("match_id"),
                    row.get::<Option<i32>, _>("winner_team_id"),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(winners, vec![(31, Some(1)), (32, Some(2))]);
        let refs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM scrim.match_result_refs WHERE match_id = 32")
                .fetch_one(pool)
                .await?;
        assert_eq!(refs, 1);
        Ok(())
    }

    async fn selected_ref(pool: &PgPool, match_id: i32) -> anyhow::Result<i64> {
        Ok(sqlx::query_scalar(
            "SELECT result_ref_id FROM scrim.match_result_selections WHERE match_id = $1",
        )
        .bind(match_id)
        .fetch_one(pool)
        .await?)
    }

    #[tokio::test]
    async fn spaeteres_bot_ergebnis_ersetzt_nur_eine_bot_wahl() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 33, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 81, 33, 601).await?;
        insert_match_result_ref(pool, 82, 33, 602).await?;
        let first = ScrimMatchResultOutcome {
            steam_match_id: Some(601),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 601, "winning_team": 0 }),
        };
        let later = ScrimMatchResultOutcome {
            steam_match_id: Some(602),
            winner_team_id: Some(2),
            result_json: json!({ "match_id": 602, "winning_team": 1 }),
        };
        save_match_result_ref_success(pool, 81, &first).await?;
        save_match_result_ref_success(pool, 82, &later).await?;
        assert_eq!(
            credit_scrim_result(pool, 33, Some(81), &first).await?,
            ResultCredit::Selected
        );
        assert_eq!(
            credit_scrim_result(pool, 33, Some(82), &later).await?,
            ResultCredit::Reselected
        );
        assert_eq!(selected_ref(pool, 33).await?, 82);
        Ok(())
    }

    #[tokio::test]
    async fn frueher_eingetragene_match_id_ersetzt_keine_spaetere_wahl() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 35, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 90, 35, 701).await?;
        insert_match_result_ref(pool, 85, 35, 702).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs SET entered_at = now() - interval '1 hour' WHERE id = 90",
        )
        .execute(pool)
        .await?;
        save_match_result_ref_failure(pool, 90, "gc timeout").await?;
        let newer = ScrimMatchResultOutcome {
            steam_match_id: Some(702),
            winner_team_id: Some(2),
            result_json: json!({ "match_id": 702, "winning_team": 1 }),
        };
        save_match_result_ref_success(pool, 85, &newer).await?;
        assert_eq!(
            credit_scrim_result(pool, 35, Some(85), &newer).await?,
            ResultCredit::Selected
        );
        sqlx::query(
            "UPDATE scrim.match_result_refs SET updated_at = now() - interval '16 minutes' WHERE id = 90",
        )
        .execute(pool)
        .await?;
        assert!(claim_next_pending_match_result_ref(pool, 35)
            .await?
            .is_none());
        assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);

        let older = ScrimMatchResultOutcome {
            steam_match_id: Some(701),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 701, "winning_team": 0 }),
        };
        save_match_result_ref_success(pool, 90, &older).await?;
        assert_eq!(
            credit_scrim_result(pool, 35, Some(90), &older).await?,
            ResultCredit::NewerSelectionKept {
                ref_id: 90,
                selected_ref_id: 85,
            }
        );
        assert_eq!(selected_ref(pool, 35).await?, 85);
        Ok(())
    }

    #[tokio::test]
    async fn bot_ergebnis_ueberschreibt_keine_menschliche_wahl() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 34, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 83, 34, 603).await?;
        insert_match_result_ref(pool, 84, 34, 604).await?;
        let human = ScrimMatchResultOutcome {
            steam_match_id: Some(603),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 603, "winning_team": 0 }),
        };
        let bot = ScrimMatchResultOutcome {
            steam_match_id: Some(604),
            winner_team_id: Some(2),
            result_json: json!({ "match_id": 604, "winning_team": 1 }),
        };
        save_match_result_ref_success(pool, 83, &human).await?;
        save_match_result_ref_success(pool, 84, &bot).await?;
        sqlx::query(
            "INSERT INTO scrim.match_result_selections(match_id, result_ref_id, selected_by_user_id, \
             selected_by_display_name, selection_reason, selected_at) \
             VALUES(34, 83, '42', 'Orga', 'manual_choice', now())",
        )
        .execute(pool)
        .await?;
        assert_eq!(
            credit_scrim_result(pool, 34, Some(84), &bot).await?,
            ResultCredit::HumanSelectionKept
        );
        assert_eq!(selected_ref(pool, 34).await?, 83);
        Ok(())
    }

    #[tokio::test]
    async fn match_result_ref_status_speichert_fehler_raw_und_normaldaten() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_REQUESTED).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;

        let claim = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("result ref claim");
        assert_eq!(claim.ref_id, 70);
        assert_eq!(claim.steam_match_id, 987_654_321);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            ("fetching".to_string(), None)
        );

        save_match_result_ref_failure(pool, 70, "match data not ready").await?;
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (
                "failed".to_string(),
                Some("match data not ready".to_string())
            )
        );

        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;
        let pending = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("pending refs win over failed refs");
        assert_eq!(pending.ref_id, 71);
        assert_eq!(pending.steam_match_id, 987_654_322);
        save_match_result_ref_failure(pool, 71, "new match data not ready").await?;

        let retry = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("failed refs are retryable");
        assert_eq!(retry.ref_id, 70);
        save_match_result_ref_failure(pool, 70, "still not ready").await?;
        let next_retry = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("failed refs rotate by last attempt");
        assert_eq!(next_retry.ref_id, 71);

        let raw = json!({
            "match_id": 987654321,
            "winning_team": 0,
            "teams": [{"team": 0, "players": ["76561197960265729"]}],
            "players": [{"steam_id": "76561197960265729", "kills": 12, "deaths": 4}],
            "lineups": {"0": ["76561197960265729"]},
            "substitutes": [{"steam_id": "76561197960265730", "reason": "standin"}],
            "start_time": 1_785_000_000,
            "duration_s": 1810,
            "stats": {"team_damage": [12345, 11000]}
        });
        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(987_654_321),
            winner_team_id: Some(1),
            result_json: raw.clone(),
        };
        save_match_result_ref_success(pool, 70, &outcome).await?;
        save_match_result_ref_success(
            pool,
            71,
            &ScrimMatchResultOutcome {
                steam_match_id: Some(987_654_322),
                winner_team_id: None,
                result_json: json!({"match_id": 987654322}),
            },
        )
        .await?;

        let row = sqlx::query(
            r#"
            SELECT fetch_status,
                   validation_status,
                   last_error,
                   raw_result_json,
                   normalized_result_json,
                   winner_team_id,
                   fetched_at
              FROM scrim.match_result_refs
             WHERE id = 70
            "#,
        )
        .fetch_one(pool)
        .await?;
        let ambiguous_status: (String, String) = sqlx::query_as(
            "SELECT fetch_status, validation_status
               FROM scrim.match_result_refs
              WHERE id = 71",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(
            (
                row.get::<String, _>("fetch_status"),
                row.get::<String, _>("validation_status"),
                ambiguous_status,
            ),
            (
                "fetched".to_string(),
                "valid".to_string(),
                ("fetched".to_string(), "ambiguous".to_string()),
            )
        );
        assert_eq!(row.get::<Option<String>, _>("last_error"), None);
        assert_eq!(row.get::<Option<Value>, _>("raw_result_json"), Some(raw));
        let normalized = row
            .get::<Option<Value>, _>("normalized_result_json")
            .expect("normalized");
        assert_eq!(normalized["steam_match_id"], 987_654_321);
        assert_eq!(normalized["winner_team_id"], 1);
        assert_eq!(normalized["teams"][0]["team"], 0);
        assert_eq!(normalized["players"][0]["steam_id"], "76561197960265729");
        assert_eq!(normalized["lineups"]["0"][0], "76561197960265729");
        assert_eq!(normalized["substitutes"][0]["reason"], "standin");
        assert_eq!(normalized["match_time"], 1_785_000_000);
        assert_eq!(normalized["stats"]["team_damage"][0], 12345);
        assert_eq!(row.get::<Option<i32>, _>("winner_team_id"), Some(1));
        assert!(row.get::<Option<DateTime<Utc>>, _>("fetched_at").is_some());
        Ok(())
    }

    #[tokio::test]
    async fn result_state_bleibt_bei_neuer_pending_id_angefordert() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;

        let mut tx = pool.begin().await?;
        sqlx::query("SELECT id FROM scrim.matches WHERE id = 30 FOR UPDATE")
            .fetch_one(&mut *tx)
            .await?;

        let pool_for_state = pool.clone();
        let mut update = tokio::spawn(async move {
            set_result_state_after_attempt(&pool_for_state, 30, ResultAttempt::Failed).await
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut update)
                .await
                .is_err()
        );

        insert_match_result_ref_tx(&mut tx, 70, 30, 987_654_321).await?;
        sqlx::query("UPDATE scrim.matches SET lobby_state = $2 WHERE id = $1")
            .bind(30)
            .bind(STATE_RESULT_REQUESTED)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;

        assert_eq!(update.await??, ResultQueueState::Pending);
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_REQUESTED);
        Ok(())
    }

    #[tokio::test]
    async fn alter_result_fehler_wird_nach_backoff_neu_geclaimt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FAILED).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        sqlx::query("UPDATE scrim.match_result_refs SET fetch_status = 'failed' WHERE id = 70")
            .execute(pool)
            .await?;
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;

        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("stale result failure must be retried");
        assert_eq!(claim.match_id, 30);
        assert_eq!(claim.action, ScrimDriverAction::FetchResult);
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FETCHING);
        Ok(())
    }

    #[tokio::test]
    async fn frische_lobby_aktion_hat_vorrang_vor_altem_result_retry() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FAILED).await?;
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        insert_match(pool, 31, STATE_LOBBY_OPEN).await?;

        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("active lobby claim");
        assert_eq!(claim.match_id, 31);
        assert_eq!(claim.action, ScrimDriverAction::PostLobbyCode);
        Ok(())
    }

    #[tokio::test]
    async fn erfolgreiches_result_bleibt_finished_wenn_weitere_id_fehlschlaegt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs
                SET fetch_status = CASE id WHEN 70 THEN 'fetched' ELSE 'failed' END,
                    validation_status = CASE id WHEN 70 THEN 'ambiguous' ELSE 'unvalidated' END
              WHERE match_id = 30",
        )
        .execute(pool)
        .await?;

        assert_eq!(
            set_result_state_after_attempt(pool, 30, ResultAttempt::Failed).await?,
            ResultQueueState::Finished
        );

        assert_eq!(lobby_state(pool, 30).await?, "finished");
        Ok(())
    }

    #[tokio::test]
    async fn result_queue_bleibt_offen_solange_eine_weitere_id_fetching_ist() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs
                SET fetch_status = CASE id WHEN 70 THEN 'fetched' ELSE 'fetching' END,
                    validation_status = CASE id WHEN 70 THEN 'ambiguous' ELSE 'unvalidated' END
              WHERE match_id = 30",
        )
        .execute(pool)
        .await?;

        assert_eq!(
            set_result_state_after_attempt(pool, 30, ResultAttempt::Fetched).await?,
            ResultQueueState::Fetching
        );
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FETCHING);
        Ok(())
    }

    #[tokio::test]
    async fn nicht_finale_id_wird_freigegeben_und_nach_neuer_id_nicht_erneut_gemeldet() -> TestResult
    {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        let claimed = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("first ref");
        let not_final = ScrimMatchErr::ResultNotFinal {
            match_id: 30,
            status: "started".to_string(),
        };

        let settlement = settle_unfetched_result(pool, 30, Some(&claimed), &not_final).await?;
        assert_eq!(settlement.queue_state, ResultQueueState::Fetching);
        assert_eq!(settlement.log_message, None);
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FETCHING);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (MATCH_RESULT_REF_STATUS_WAITING.to_string(), None)
        );
        let waiting_since: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT waiting_since FROM scrim.match_result_refs WHERE id = 70")
                .fetch_one(pool)
                .await?;
        assert!(waiting_since.is_some());

        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs SET entered_at = now() - interval '1 hour' WHERE id = 70",
        )
        .execute(pool)
        .await?;
        let claimed = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("second ref");
        assert_eq!(claimed.ref_id, 71);
        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(987_654_322),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 987_654_322, "winning_team": 0 }),
        };
        save_match_result_ref_success(pool, 71, &outcome).await?;
        assert_eq!(
            credit_scrim_result(pool, 30, Some(71), &outcome).await?,
            ResultCredit::Selected
        );
        assert_eq!(
            set_result_state_after_attempt(pool, 30, ResultAttempt::Fetched).await?,
            ResultQueueState::Finished
        );

        for status in [
            MATCH_RESULT_REF_STATUS_PENDING,
            MATCH_RESULT_REF_STATUS_FETCHING,
            MATCH_RESULT_REF_STATUS_WAITING,
            MATCH_RESULT_REF_STATUS_FAILED,
        ] {
            sqlx::query(
                "UPDATE scrim.match_result_refs SET fetch_status = $1, updated_at = now() - interval '16 minutes' WHERE id = 70",
            )
            .bind(status)
            .execute(pool)
            .await?;
            sqlx::query(
                "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
            )
            .execute(pool)
            .await?;
            assert_eq!(
                set_result_state_after_attempt(pool, 30, ResultAttempt::Fetched).await?,
                ResultQueueState::Finished,
                "{status}"
            );
            assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);
        }
        Ok(())
    }

    #[tokio::test]
    async fn nicht_finale_id_wird_nach_backoff_erneut_geholt_und_einmal_abgeschlossen() -> TestResult
    {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        let first_claim = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("first attempt");
        let not_final = ScrimMatchErr::ResultNotFinal {
            match_id: 30,
            status: "started".to_string(),
        };
        let settlement = settle_unfetched_result(pool, 30, Some(&first_claim), &not_final).await?;
        assert_eq!(settlement.queue_state, ResultQueueState::Fetching);
        assert_eq!(settlement.log_message, None);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (MATCH_RESULT_REF_STATUS_WAITING.to_string(), None)
        );
        assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);
        assert!(claim_next_pending_match_result_ref(pool, 30)
            .await?
            .is_none());

        sqlx::query(
            "UPDATE scrim.match_result_refs SET updated_at = now() - interval '16 minutes' WHERE id = 70",
        )
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("retry after backoff");
        assert_eq!(claim.action, ScrimDriverAction::FetchResult);
        let claimed = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("same ref again");
        assert_eq!(claimed.ref_id, 70);

        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(987_654_321),
            winner_team_id: Some(1),
            result_json: json!({ "match_id": 987_654_321, "winning_team": 0 }),
        };
        save_match_result_ref_success(pool, 70, &outcome).await?;
        let waiting_since: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT waiting_since FROM scrim.match_result_refs WHERE id = 70")
                .fetch_one(pool)
                .await?;
        assert!(waiting_since.is_none());
        assert_eq!(
            credit_scrim_result(pool, 30, Some(70), &outcome).await?,
            ResultCredit::Selected
        );
        assert_eq!(
            set_result_state_after_attempt(pool, 30, ResultAttempt::Fetched).await?,
            ResultQueueState::Finished
        );
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn nicht_finale_id_wird_vor_sechs_stunden_nie_failed_und_endet_am_limit_mit_einem_post(
    ) -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;

        let claimed = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("initial ref claim");
        let not_final = ScrimMatchErr::ResultNotFinal {
            match_id: 30,
            status: "in_progress".to_string(),
        };

        let first = settle_unfetched_result(pool, 30, Some(&claimed), &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &first).await;
        assert_eq!(first.queue_state, ResultQueueState::Fetching);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (MATCH_RESULT_REF_STATUS_WAITING.to_string(), None)
        );
        assert!(sender.logs.lock().await.is_empty());

        sqlx::query(
            "UPDATE scrim.match_result_refs
                SET waiting_since = now() - interval '5 hours 59 minutes',
                    updated_at = now() - interval '16 minutes'
              WHERE id = 70",
        )
        .execute(pool)
        .await?;
        let before_limit_claim = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("claim before 6h limit");
        let before_limit =
            settle_unfetched_result(pool, 30, Some(&before_limit_claim), &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &before_limit).await;
        assert_eq!(before_limit.queue_state, ResultQueueState::Fetching);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (MATCH_RESULT_REF_STATUS_WAITING.to_string(), None)
        );
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FETCHING);
        assert!(sender.logs.lock().await.is_empty());

        sqlx::query(
            "UPDATE scrim.match_result_refs
                SET waiting_since = now() - interval '6 hours 1 minute',
                    updated_at = now() - interval '16 minutes'
              WHERE id = 70",
        )
        .execute(pool)
        .await?;
        let at_limit_claim = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("claim at 6h limit");
        let at_limit = settle_unfetched_result(pool, 30, Some(&at_limit_claim), &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &at_limit).await;
        assert_eq!(at_limit.queue_state, ResultQueueState::Failed);
        assert_eq!(
            match_result_ref_status(pool, 70).await?,
            (
                MATCH_RESULT_REF_STATUS_FAILED.to_string(),
                Some(RESULT_WAIT_TIMEOUT_ERROR.to_string()),
            )
        );
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FAILED);
        {
            let logs = sender.logs.lock().await;
            assert_eq!(logs.len(), 1);
            assert!(logs[0].contains("6 Stunden"));
            assert!(logs[0].contains("#987654321"));
        }

        sqlx::query(
            "UPDATE scrim.match_result_refs SET updated_at = now() - interval '16 minutes' WHERE id = 70",
        )
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);
        assert!(claim_next_pending_match_result_ref(pool, 30)
            .await?
            .is_none());

        sqlx::query(
            "UPDATE scrim.matches
                SET lobby_state = $1, updated_at = now() - interval '16 minutes'
              WHERE id = 30",
        )
        .bind(STATE_RESULT_FETCHING)
        .execute(pool)
        .await?;
        let interrupted = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("interrupted fetch is picked up after the limit");
        assert_eq!(interrupted.match_id, 30);

        let repeat = settle_unfetched_result(pool, 30, Some(&at_limit_claim), &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &repeat).await;
        assert_eq!(sender.logs.lock().await.len(), 1);

        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;
        sqlx::query("UPDATE scrim.matches SET lobby_state = $1, updated_at = now() WHERE id = 30")
            .bind(STATE_RESULT_REQUESTED)
            .execute(pool)
            .await?;
        let new_match_claim = claim_next_pending_match(pool)
            .await?
            .expect("new staff id claims match immediately");
        assert_eq!(new_match_claim.match_id, 30);
        let new_ref = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("new staff id claimed");
        assert_eq!(new_ref.ref_id, 71);
        let fresh_wait = settle_unfetched_result(pool, 30, Some(&new_ref), &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &fresh_wait).await;
        assert_eq!(fresh_wait.queue_state, ResultQueueState::Fetching);
        assert_eq!(
            match_result_ref_status(pool, 71).await?,
            (MATCH_RESULT_REF_STATUS_WAITING.to_string(), None)
        );
        assert_eq!(sender.logs.lock().await.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn nicht_finaler_party_lookup_endet_nach_sechs_stunden_mit_einem_post() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        let not_final = ScrimMatchErr::ResultNotFinal {
            match_id: 30,
            status: "in_progress".to_string(),
        };

        let first = settle_unfetched_result(pool, 30, None, &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &first).await;
        assert_eq!(first.queue_state, ResultQueueState::Fetching);
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FETCHING);
        assert!(sender.logs.lock().await.is_empty());

        sqlx::query(
            "UPDATE scrim.matches
                SET result_waiting_since = now() - interval '6 hours 1 minute',
                    updated_at = now() - interval '16 minutes'
              WHERE id = 30",
        )
        .execute(pool)
        .await?;
        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("party lookup retry before timeout");
        assert_eq!(claim.match_id, 30);

        let at_limit = settle_unfetched_result(pool, 30, None, &not_final).await?;
        notify_unfetched_result_log(&sender, 30, &at_limit).await;
        assert_eq!(at_limit.queue_state, ResultQueueState::Failed);
        assert_eq!(lobby_state(pool, 30).await?, STATE_RESULT_FAILED);
        assert_eq!(sender.logs.lock().await.len(), 1);

        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        assert_eq!(claim_next_pending_match_or_result_retry(pool).await?, None);
        Ok(())
    }

    #[tokio::test]
    async fn fehlgeschlagene_id_wird_trotz_finished_match_neu_geclaimt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, "finished").await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs SET fetch_status = 'failed', updated_at = now() - interval '16 minutes' WHERE id = 70",
        )
        .execute(pool)
        .await?;

        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("stale failed ref on finished match");
        assert_eq!(claim.match_id, 30);
        assert_eq!(claim.action, ScrimDriverAction::FetchResult);
        Ok(())
    }

    #[tokio::test]
    async fn haengende_pending_id_wird_ausserhalb_der_anforderungsstates_neu_geclaimt() -> TestResult
    {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_LOBBY_POSTED).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs SET fetch_status = 'pending', updated_at = now() - interval '16 minutes' WHERE id = 70",
        )
        .execute(pool)
        .await?;

        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("stale pending ref outside request states");
        assert_eq!(claim.match_id, 30);
        assert_eq!(claim.action, ScrimDriverAction::FetchResult);
        Ok(())
    }

    #[tokio::test]
    async fn haengender_result_abruf_wird_nach_backoff_neu_geclaimt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FETCHING).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        sqlx::query(
            "UPDATE scrim.matches SET updated_at = now() - interval '16 minutes' WHERE id = 30",
        )
        .execute(pool)
        .await?;
        sqlx::query(
            "UPDATE scrim.match_result_refs SET fetch_status = 'fetching', updated_at = now() - interval '16 minutes' WHERE id = 70",
        )
        .execute(pool)
        .await?;

        let claim = claim_next_pending_match_or_result_retry(pool)
            .await?
            .expect("stale fetching claim");
        assert_eq!(claim.match_id, 30);
        let result_ref = claim_next_pending_match_result_ref(pool, 30)
            .await?
            .expect("stale fetching ref");
        assert_eq!(result_ref.ref_id, 70);
        Ok(())
    }

    #[tokio::test]
    async fn ueberfaellige_id_kommt_vor_frisch_gescheiterter_und_danach_ist_ruhe() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_RESULT_FAILED).await?;
        insert_match_result_ref(pool, 70, 30, 987_654_321).await?;
        insert_match_result_ref(pool, 71, 30, 987_654_322).await?;

        for overdue_status in [
            MATCH_RESULT_REF_STATUS_FETCHING,
            MATCH_RESULT_REF_STATUS_WAITING,
            MATCH_RESULT_REF_STATUS_FAILED,
        ] {
            save_match_result_ref_failure(pool, 70, "gc failed").await?;
            sqlx::query(
                "UPDATE scrim.match_result_refs
                    SET fetch_status = $1, last_error = NULL,
                        updated_at = now() - interval '16 minutes'
                  WHERE id = 71",
            )
            .bind(overdue_status)
            .execute(pool)
            .await?;

            let claim = claim_next_pending_match_or_result_retry(pool)
                .await?
                .expect("overdue ref opens the match");
            assert_eq!(claim.match_id, 30, "{overdue_status}");
            let claimed = claim_next_pending_match_result_ref(pool, 30)
                .await?
                .expect("overdue ref");
            assert_eq!(claimed.ref_id, 71, "{overdue_status}");

            save_match_result_ref_failure(pool, 71, "gc failed").await?;
            set_result_state_after_attempt(pool, 30, ResultAttempt::Failed).await?;
            assert_eq!(
                claim_next_pending_match_or_result_retry(pool).await?,
                None,
                "{overdue_status}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn operative_scrim_posts_bleiben_in_den_teamkanaelen() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match(pool, 30, STATE_LOBBY_OPEN).await?;

        let claim = claim_next_pending_match(pool)
            .await?
            .expect("lobby post claim");
        assert_eq!(claim.team_channels, vec![100, 200]);
        Ok(())
    }

    #[test]
    fn lobby_code_message_ist_schlicht_und_pingfrei() {
        assert_eq!(lobby_code_message("ABC12"), "Lobby Code: ABC12");
        let body = message_body(&lobby_code_message("ABC12"));
        assert_eq!(body["allowed_mentions"], json!({ "parse": [] }));
    }

    #[test]
    fn match_request_message_ist_teambezogen_pingfrei_und_enthaelt_slots() -> TestResult {
        let content = match_request_message(
            7,
            "regular_scrim",
            "Team Alpha",
            Some("Team Beta"),
            1_783_354_800,
            &json!([
                { "day": "sat", "from": 1200, "to": 1320 },
                { "day": "sun", "from": 1200, "to": 1320 }
            ]),
        )?;
        assert!(content.contains("Team Alpha"));
        assert!(content.contains("Team Beta"));
        assert!(content.contains("Samstag 20:00-22:00"));
        assert!(content.contains("Regulärer Scrim"));
        assert!(!content.contains("Regulaerer"));
        assert!(content.contains("<t:1783354800:f>"));
        assert!(!content.contains("<@"));
        let body = match_request_body(
            31,
            1,
            &content,
            &json!([
                { "day": "sat", "from": 1200, "to": 1320 },
                { "day": "sun", "from": 1200, "to": 1320 }
            ]),
        )?;
        assert_eq!(body["flags"], json!(scrim_adapter::COMPONENTS_V2));
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "replied_user": false })
        );
        assert_eq!(body["components"][0]["type"], json!(17));
        assert_eq!(
            body["components"][0]["accent_color"],
            json!(SCRIM_GOLD_ACCENT)
        );
        Ok(())
    }

    #[test]
    fn match_request_components_enthalten_slot_buttons() -> TestResult {
        let components = match_request_components(
            31,
            1,
            &json!([
                { "day": "sat", "from": 1200, "to": 1320 },
                { "day": "sun", "from": 1200, "to": 1320 }
            ]),
        )?;

        assert_eq!(
            components,
            json!([
                {
                    "type": 1,
                    "components": [
                        {
                            "type": 2,
                            "style": 3,
                            "label": "Slot 1 passt",
                            "custom_id": "scrimreq:v1:slot:31:1:0"
                        },
                        {
                            "type": 2,
                            "style": 3,
                            "label": "Slot 2 passt",
                            "custom_id": "scrimreq:v1:slot:31:1:1"
                        },
                        {
                            "type": 2,
                            "style": 2,
                            "label": "Kein Slot passt",
                            "custom_id": "scrimreq:v1:none:31:1"
                        }
                    ]
                }
            ])
        );
        Ok(())
    }

    #[test]
    fn match_request_reminder_body_verlinkt_abfrage_und_pinged_nur_fehlende() -> TestResult {
        let content =
            match_request_reminder_message("antwort_fehlt", "Team Alpha", &[555, 666], None)?;
        assert!(content.contains("Team Alpha"));
        assert!(content.contains("<@555>"));
        assert!(content.contains("<@666>"));
        assert!(!content.contains("<@777>"));

        let body = match_request_reminder_body(&content, 9001, &[555, 666]);
        assert_eq!(
            body["message_reference"],
            json!({ "message_id": "9001", "fail_if_not_exists": false })
        );
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "users": ["555", "666"], "replied_user": false })
        );
        assert_eq!(body["flags"], json!(scrim_adapter::COMPONENTS_V2));
        assert_eq!(body["components"][0]["type"], json!(17));
        assert_eq!(
            body["components"][0]["accent_color"],
            json!(SCRIM_GOLD_ACCENT)
        );
        Ok(())
    }

    #[test]
    fn match_request_reminder_nennt_teamrolle_wenn_einzelziele_fehlen() -> TestResult {
        let content =
            match_request_reminder_message("antwort_fehlt", "Team Alpha", &[], Some(888))?;
        assert!(content.contains("<@&888>"));
        assert!(!content.contains("von euch"));
        Ok(())
    }

    #[test]
    fn match_request_reminder_waehlt_gespeicherte_vorlage() -> TestResult {
        assert_eq!(
            match_request_reminder_message("frist_bald", "Team Alpha", &[555], None)?,
            "Erinnerung für Team Alpha: Die Frist läuft bald ab und es fehlen noch Antworten von <@555>.\nBitte stimmt in der Terminabfrage oben ab, damit der Termin stehen kann."
        );
        assert_eq!(
            match_request_reminder_message("bestaetigung_offen", "Team Alpha", &[], Some(888))?,
            "Erinnerung für Team Alpha: Es fehlen noch Bestätigungen von <@&888>.\nBitte gebt oben kurz Bescheid, ob ihr beim Match dabei seid."
        );
        Ok(())
    }

    #[test]
    fn result_success_message_nennt_teamnamen_mit_id_fallback() {
        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(123),
            winner_team_id: Some(1),
            result_json: json!({}),
        };

        assert_eq!(
            result_success_message(30, &outcome, Some("Team Alpha"), line!()),
            "Scrim beendet. Das Ergebnis ist eingetragen. Sieger: Team Alpha."
        );
        assert_eq!(
            result_success_message(30, &outcome, None, line!()),
            "Scrim beendet. Das Ergebnis ist eingetragen. Sieger: Team 1."
        );
    }

    #[test]
    fn sichtbare_scrim_ergebnistexte_sind_klar_und_ohne_standard_emojis() {
        let outcome = ScrimMatchResultOutcome {
            steam_match_id: Some(123),
            winner_team_id: Some(1),
            result_json: json!({}),
        };
        let success = result_success_message(30, &outcome, Some("Team Alpha"), line!());
        let failure = result_failure_message(30, "noch nicht verfügbar", line!());

        for text in [success, failure] {
            assert!(!text.contains(['⚠', '🏁', '🤝', '—', '–']));
        }
    }

    #[test]
    fn match_status_message_enthaelt_freigabe_ergebnis_ersatzbedarf_link_und_bleibt_pingfrei(
    ) -> TestResult {
        let content = match_status_message(
            &ClaimedMatchStatus {
                request_id: 31,
                publication_approval_id: 80,
                team_a_name: "team-1".to_string(),
                team_b_name: Some("team-2".to_string()),
                released_slot: json!({ "day": "sat", "from": 1200, "to": 1320 }),
                teams: vec![
                    MatchStatusTeam {
                        team_id: 1,
                        team_name: "team-1".to_string(),
                        confirmed: vec!["Alice".to_string(), "Bob".to_string()],
                        needs: vec![MatchStatusNeed {
                            display_name: "Cara".to_string(),
                            reason: "Antwort fehlt".to_string(),
                        }],
                        no_slot_count: 0,
                    },
                    MatchStatusTeam {
                        team_id: 2,
                        team_name: "team-2".to_string(),
                        confirmed: vec!["Dino".to_string()],
                        needs: Vec::new(),
                        no_slot_count: 0,
                    },
                ],
                targets: Vec::new(),
                missing_targets: Vec::new(),
            },
            &MatchStatusTarget {
                team_id: 1,
                team_name: "team-1".to_string(),
                channel_id: 100,
                query_channel_id: 100,
                query_message_id: 9001,
                status_message_id: None,
            },
        )?;

        assert!(content.contains("Scrim-Status #31"));
        assert!(content.contains("Match: team-1 vs team-2"));
        assert!(content.contains("Finaler Termin: Samstag 20:00-22:00"));
        assert!(content.contains("team-1: 2 Zusagen, 1 offen/unsicher"));
        assert!(content.contains("Zusagen team-1: Alice, Bob"));
        assert!(content.contains("Fehlt/unsicher team-1: Cara (Antwort fehlt)"));
        assert!(content.contains("Ersatzbedarf: 1 Spieler klären"));
        assert!(content
            .contains("Terminabfrage: https://discord.com/channels/1289721245281292288/100/9001"));
        assert!(!content.contains("<@"));
        let body = match_status_body(&content);
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "replied_user": false })
        );
        assert_eq!(body["flags"], json!(scrim_adapter::COMPONENTS_V2));
        assert_eq!(body["components"][0]["type"], json!(17));
        assert_eq!(
            body["components"][0]["accent_color"],
            json!(SCRIM_GOLD_ACCENT)
        );
        Ok(())
    }

    #[tokio::test]
    async fn match_request_reminder_claim_und_result_speichern_ziel_zeitpunkt_und_fehler(
    ) -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 1, 502, 666).await?;
        insert_team_member(pool, 2, 601, 777).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;
        insert_match_request_reminder(pool, 80, 31, 1, "frist_bald", &[502], &[666]).await?;

        let claim = claim_next_pending_match_request_reminder(pool)
            .await?
            .expect("reminder claim");
        assert_eq!(claim.reminder_id, 80);
        assert_eq!(claim.request_id, 31);
        assert_eq!(claim.team_id, 1);
        assert_eq!(claim.template, "frist_bald");
        assert_eq!(claim.channel_id, 100);
        assert_eq!(claim.source_message_id, 9001);
        assert_eq!(claim.target_user_ids, vec![666]);
        assert_eq!(claim.target_kind, "members");
        assert_eq!(match_request_reminder_status(pool, 80).await?, "posting");

        let reminder_content = match_request_reminder_message(
            &claim.template,
            &claim.team_name,
            &claim.target_user_ids,
            claim.target_role_id,
        )?;
        let reminder_body = match_request_reminder_body(
            &reminder_content,
            claim.source_message_id,
            &claim.target_user_ids,
        );
        let reminder_payload = discord_effect_payload(
            "match_request_reminder",
            "post",
            claim.channel_id,
            None,
            &reminder_body,
        );
        let outbox_id = enqueue_match_request_reminder_effect(pool, 80, &reminder_payload).await?;
        let outbox = sqlx::query(
            "SELECT effect_type, idempotency_key, state, payload FROM scrim.outbox_effects WHERE id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(
            outbox.get::<String, _>("effect_type"),
            "discord_scrim_effect"
        );
        assert_eq!(
            outbox.get::<String, _>("idempotency_key"),
            "scrimreminder:v1:80"
        );
        assert_eq!(outbox.get::<String, _>("state"), "leased");
        let payload = outbox.get::<Value, _>("payload");
        assert_eq!(payload["message_kind"], json!("match_request_reminder"));
        assert_eq!(payload["operation"], json!("post"));
        assert_eq!(payload["channel_id"], json!("100"));
        assert_eq!(
            payload["body"]["message_reference"]["message_id"],
            json!("9001")
        );
        let linked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM scrim.match_request_reminder_effects WHERE reminder_id = 80 AND outbox_effect_id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(linked, 1);

        save_match_request_reminder_failure(pool, 80, "discord down").await?;
        let row = sqlx::query(
            r#"
            SELECT status, last_error, posted_at, discord_message_id
              FROM scrim.match_request_reminders
             WHERE id = 80
            "#,
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<String, _>("status"), "failed");
        assert_eq!(
            row.get::<Option<String>, _>("last_error"),
            Some("discord down".to_string())
        );
        assert!(row
            .get::<Option<chrono::DateTime<Utc>>, _>("posted_at")
            .is_none());
        assert!(row.get::<Option<i64>, _>("discord_message_id").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn reminder_claim_entfernt_inzwischen_beantwortete_personen() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 1, 502, 666).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_reminder(pool, 80, 31, 1, "antwort_fehlt", &[501, 502], &[555, 666])
            .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;

        let claim = claim_next_pending_match_request_reminder(pool)
            .await?
            .expect("one missing participant remains");
        assert_eq!(claim.target_user_ids, vec![666]);
        assert_eq!(claim.target_kind, "members");
        Ok(())
    }

    #[tokio::test]
    async fn reminder_claim_storniert_wenn_niemand_mehr_fehlt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_reminder(pool, 80, 31, 1, "antwort_fehlt", &[501], &[555]).await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;

        assert_eq!(claim_next_pending_match_request_reminder(pool).await?, None);
        assert_eq!(match_request_reminder_status(pool, 80).await?, "cancelled");
        Ok(())
    }

    #[tokio::test]
    async fn reminder_claim_storniert_nach_freigabe_des_slots() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_reminder(pool, 80, 31, 1, "antwort_fehlt", &[501], &[555]).await?;
        sqlx::query("UPDATE scrim.match_requests SET status = 'closed' WHERE id = 31")
            .execute(pool)
            .await?;

        assert_eq!(claim_next_pending_match_request_reminder(pool).await?, None);
        assert_eq!(match_request_reminder_status(pool, 80).await?, "cancelled");
        Ok(())
    }

    #[tokio::test]
    async fn reminder_ohne_pingbares_ziel_wird_nicht_gepostet() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        sqlx::query("UPDATE scrim.participants SET discord_id = NULL WHERE id = 501")
            .execute(pool)
            .await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_reminder(pool, 80, 31, 1, "antwort_fehlt", &[501], &[]).await?;

        assert_eq!(claim_next_pending_match_request_reminder(pool).await?, None);
        assert_eq!(match_request_reminder_status(pool, 80).await?, "failed");
        Ok(())
    }

    #[tokio::test]
    async fn match_request_buttonantwort_validiert_team_und_speichert_slot() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;

        let outcome = record_match_request_response(
            pool,
            MatchRequestResponseInput {
                custom_id: "scrimreq:v1:slot:31:1:0".to_string(),
                user_id: 555,
                channel_id: 100,
                message_id: Some(9001),
            },
        )
        .await?;

        assert_eq!(outcome, MatchRequestResponseOutcome::SavedSlot(1));
        let row = sqlx::query(
            r#"
            SELECT request_id, team_id, participant_id, discord_user_id, slot_index, response
              FROM scrim.match_request_responses
             WHERE request_id = 31 AND team_id = 1 AND participant_id = 501
            "#,
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<i32, _>("request_id"), 31);
        assert_eq!(row.get::<i32, _>("team_id"), 1);
        assert_eq!(row.get::<i32, _>("participant_id"), 501);
        assert_eq!(row.get::<i64, _>("discord_user_id"), 555);
        assert_eq!(row.get::<i32, _>("slot_index"), 0);
        assert_eq!(row.get::<String, _>("response"), "available");

        let wrong_team = record_match_request_response(
            pool,
            MatchRequestResponseInput {
                custom_id: "scrimreq:v1:slot:31:2:0".to_string(),
                user_id: 555,
                channel_id: 200,
                message_id: Some(9002),
            },
        )
        .await?;
        assert_eq!(wrong_team, MatchRequestResponseOutcome::WrongTeam);
        Ok(())
    }

    #[tokio::test]
    async fn match_request_buttonantwort_serialisiert_userwechsel() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;

        let (lock_a, lock_b) = match_request_response_lock_keys(31, 501)?;
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(lock_a)
            .bind(lock_b)
            .execute(&mut *tx)
            .await?;

        let pool_for_click = pool.clone();
        let mut click = tokio::spawn(async move {
            record_match_request_response(
                &pool_for_click,
                MatchRequestResponseInput {
                    custom_id: "scrimreq:v1:slot:31:1:0".to_string(),
                    user_id: 555,
                    channel_id: 100,
                    message_id: Some(9001),
                },
            )
            .await
        });

        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut click)
                .await
                .is_err(),
            "zweiter Klick darf denselben User/Request nicht parallel schreiben"
        );
        tx.commit().await?;
        assert_eq!(click.await??, MatchRequestResponseOutcome::SavedSlot(1));
        Ok(())
    }

    #[tokio::test]
    async fn match_request_buttonantwort_schreibt_nicht_nach_schliessung() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[MatchRequestPost {
                request_id: 31,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;

        let (lock_a, lock_b) = match_request_response_lock_keys(31, 501)?;
        let mut lock_tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(lock_a)
            .bind(lock_b)
            .execute(&mut *lock_tx)
            .await?;

        let pool_for_click = pool.clone();
        let mut click = tokio::spawn(async move {
            record_match_request_response(
                &pool_for_click,
                MatchRequestResponseInput {
                    custom_id: "scrimreq:v1:slot:31:1:0".to_string(),
                    user_id: 555,
                    channel_id: 100,
                    message_id: Some(9001),
                },
            )
            .await
        });
        assert!(tokio::time::timeout(Duration::from_millis(100), &mut click)
            .await
            .is_err());

        sqlx::query("UPDATE scrim.match_requests SET status = 'closed' WHERE id = 31")
            .execute(pool)
            .await?;
        lock_tx.commit().await?;

        assert_eq!(click.await??, MatchRequestResponseOutcome::NotOpen);
        let stored: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM scrim.match_request_responses WHERE request_id = 31",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(stored, 0);
        Ok(())
    }

    #[tokio::test]
    async fn match_request_buttonantwort_akzeptiert_sichtbare_teilfehler_posts() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, None).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_match_request_batch(pool, 40).await?;
        save_match_request_posts(
            pool,
            40,
            &[MatchRequestPost {
                request_id: 41,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_POST_FAILED,
        )
        .await?;

        let outcome = record_match_request_response(
            pool,
            MatchRequestResponseInput {
                custom_id: "scrimreq:v1:slot:41:1:0".to_string(),
                user_id: 555,
                channel_id: 100,
                message_id: Some(9001),
            },
        )
        .await?;

        assert_eq!(outcome, MatchRequestResponseOutcome::SavedSlot(1));
        Ok(())
    }

    #[tokio::test]
    async fn match_status_claim_speichert_ids_und_liefert_edit_ziel() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 1, 502, 666).await?;
        insert_team_member(pool, 2, 601, 777).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[
                MatchRequestPost {
                    request_id: 31,
                    team_id: 1,
                    channel_id: 100,
                    message_id: 9001,
                },
                MatchRequestPost {
                    request_id: 31,
                    team_id: 2,
                    channel_id: 200,
                    message_id: 9002,
                },
            ],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;
        insert_match_request_response(pool, 31, 2, 601, 777, 0, (Some(9002), Some(200))).await?;
        release_match_request_for_test(pool, 31).await?;

        assert!(
            claim_next_pending_match_status(pool).await?.is_none(),
            "unapproved status publication must not be claimed"
        );
        approve_status_publication_for_test(pool, 31).await?;

        let claim = claim_next_pending_match_status(pool).await?.expect("claim");
        assert_eq!(claim.request_id, 31);
        assert!(claim.publication_approval_id > 0);
        assert_eq!(claim.targets.len(), 2);
        assert_eq!(claim.targets[0].query_message_id, 9001);
        assert_eq!(claim.targets[0].status_message_id, None);
        assert_eq!(
            match_request_status_message_state(pool, 31).await?,
            MATCH_STATUS_MESSAGE_STATE_POSTING
        );

        save_match_status_messages(
            pool,
            31,
            &[
                MatchStatusPost {
                    team_id: 1,
                    channel_id: 100,
                    message_id: 9101,
                },
                MatchStatusPost {
                    team_id: 2,
                    channel_id: 200,
                    message_id: 9102,
                },
            ],
            None,
        )
        .await?;
        assert_eq!(
            match_request_status_message_state(pool, 31).await?,
            MATCH_STATUS_MESSAGE_STATE_POSTED
        );
        let ids = sqlx::query_scalar::<_, Value>(
            "SELECT team_status_message_ids FROM scrim.match_requests WHERE id = 31",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(
            ids,
            json!({
                "1": { "channel_id": 100, "message_id": 9101 },
                "2": { "channel_id": 200, "message_id": 9102 }
            })
        );

        sqlx::query("UPDATE scrim.match_requests SET status_message_state = $2 WHERE id = $1")
            .bind(31)
            .bind(MATCH_STATUS_MESSAGE_STATE_PENDING)
            .execute(pool)
            .await?;
        let edit_claim = claim_next_pending_match_status(pool)
            .await?
            .expect("edit claim");
        assert_eq!(edit_claim.targets[0].status_message_id, Some(9101));
        assert_eq!(edit_claim.targets[1].status_message_id, Some(9102));
        Ok(())
    }

    #[tokio::test]
    async fn dashboard_release_authorisiert_und_postet_match_status_idempotent() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 2, 601, 777).await?;
        insert_match_request_batch_with_deadline_offset(pool, 30, -1).await?;
        save_match_request_posts(
            pool,
            30,
            &[
                MatchRequestPost {
                    request_id: 31,
                    team_id: 1,
                    channel_id: 100,
                    message_id: 9001,
                },
                MatchRequestPost {
                    request_id: 31,
                    team_id: 2,
                    channel_id: 200,
                    message_id: 9002,
                },
            ],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;
        insert_match_request_response(pool, 31, 2, 601, 777, 0, (Some(9002), Some(200))).await?;
        let (app, session_id, csrf) = dashboard_app_with_session(pool).await?;

        let response = app
            .clone()
            .oneshot(dashboard_release_request(&session_id, &csrf)?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);

        let claim = claim_next_pending_match_status(pool)
            .await?
            .expect("dashboard release did not authorize status publication");
        let target = claim.targets.first().expect("status target");
        let body = match_status_body(&match_status_message(&claim, target)?);
        let payload =
            discord_effect_payload("match_status", "post", target.channel_id, None, &body);
        let outbox_id = enqueue_status_publication_effect(pool, &claim, target, &payload).await?;
        let sender = RecordingDiscordSender::new(false);
        deliver_claimed_discord_effect(
            pool,
            &sender,
            ClaimedDiscordEffect {
                id: outbox_id,
                attempts: 1,
                payload_hash: scrim_payload_hash(&payload),
                effect_type: "match_status".to_string(),
                operation: DiscordEffectOperation::Post,
                target: DiscordEffectTarget::Channel {
                    channel_id: target.channel_id,
                },
                message_id: None,
                body,
            },
        )
        .await?;
        assert_eq!(sender.sent.lock().await.len(), 1);

        let response = app
            .oneshot(dashboard_release_request(&session_id, &csrf)?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let approval = sqlx::query(
            r#"
            SELECT COUNT(*)::BIGINT AS approval_count,
                   MIN(decided_by_user_id) AS decided_by_user_id,
                   MIN(decided_by_display_name) AS decided_by_display_name
              FROM scrim.status_publication_approvals
             WHERE target_kind = 'match_request'
               AND target_id = '31'
               AND status_kind = 'match_status'
            "#,
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(approval.get::<i64, _>("approval_count"), 1);
        assert_eq!(
            approval
                .get::<Option<String>, _>("decided_by_user_id")
                .as_deref(),
            Some("42")
        );
        assert_eq!(
            approval
                .get::<Option<String>, _>("decided_by_display_name")
                .as_deref(),
            Some("Coach")
        );
        Ok(())
    }

    #[tokio::test]
    async fn approved_match_status_publication_wird_als_components_v2_outbox_persistiert(
    ) -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 2, 601, 777).await?;
        insert_match_request_batch(pool, 30).await?;
        save_match_request_posts(
            pool,
            30,
            &[
                MatchRequestPost {
                    request_id: 31,
                    team_id: 1,
                    channel_id: 100,
                    message_id: 9001,
                },
                MatchRequestPost {
                    request_id: 31,
                    team_id: 2,
                    channel_id: 200,
                    message_id: 9002,
                },
            ],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;
        insert_match_request_response(pool, 31, 2, 601, 777, 0, (Some(9002), Some(200))).await?;
        release_match_request_for_test(pool, 31).await?;
        approve_status_publication_for_test(pool, 31).await?;
        let claim = claim_next_pending_match_status(pool).await?.expect("claim");
        let target = &claim.targets[0];
        let content = match_status_message(&claim, target)?;
        let body = match_status_body(&content);
        let effect_payload =
            discord_effect_payload("match_status", "post", target.channel_id, None, &body);

        let outbox_id =
            enqueue_status_publication_effect(pool, &claim, target, &effect_payload).await?;

        let row = sqlx::query(
            "SELECT effect_type, idempotency_key, state, payload FROM scrim.outbox_effects WHERE id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<String, _>("effect_type"), "discord_scrim_effect");
        assert_eq!(
            row.get::<String, _>("idempotency_key"),
            "scrimstatus:v1:request:31:team:1"
        );
        assert_eq!(row.get::<String, _>("state"), "leased");
        let payload = row.get::<Value, _>("payload");
        assert_eq!(payload["schema_version"], json!("discord-scrim-effect:v1"));
        assert_eq!(payload["message_kind"], json!("match_status"));
        assert_eq!(payload["operation"], json!("post"));
        assert_eq!(payload["channel_id"], json!("100"));
        assert_eq!(
            payload["body"]["flags"],
            json!(scrim_adapter::COMPONENTS_V2)
        );
        assert_eq!(
            payload["body"]["allowed_mentions"],
            json!({"parse": [], "replied_user": false})
        );
        assert_eq!(payload["body"]["components"][0]["type"], json!(17));
        assert_eq!(
            payload["body"]["components"][0]["accent_color"],
            json!(SCRIM_GOLD_ACCENT)
        );
        let linked: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::BIGINT FROM scrim.status_publication_effects WHERE outbox_effect_id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(linked, 1);
        Ok(())
    }

    #[tokio::test]
    async fn delivered_effect_setzt_reminder_link_reconciled_at() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match_request_batch(pool, 30).await?;
        insert_match_request_reminder(pool, 80, 31, 1, "antwort_fehlt", &[], &[]).await?;
        let payload = discord_effect_payload(
            "match_request_reminder",
            "post",
            100,
            None,
            &match_request_reminder_body("Antwort fehlt", 9001, &[]),
        );
        let outbox_id =
            insert_discord_effect(pool, "discord:test_reminder_reconciled", &payload, "leased")
                .await?;
        sqlx::query(
            "INSERT INTO scrim.match_request_reminder_effects(reminder_id, outbox_effect_id) VALUES(80, $1)",
        )
        .bind(outbox_id)
        .execute(pool)
        .await?;

        mark_pending_discord_effect_delivered(pool, outbox_id, &payload, 100, 9101).await?;

        let reconciled_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
            "SELECT reconciled_at FROM scrim.match_request_reminder_effects WHERE outbox_effect_id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert!(reconciled_at.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn delivered_effect_setzt_replacement_link_reconciled_at() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let need_id: i64 = sqlx::query_scalar(
            "INSERT INTO scrim.replacement_needs(reason, created_by_user_id, created_by_display_name)
             VALUES('lineup_gap', '42', 'Coach') RETURNING id",
        )
        .fetch_one(pool)
        .await?;
        let replacement_request_id: i64 = sqlx::query_scalar(
            "INSERT INTO scrim.replacement_requests(
                 need_id, discord_user_id, requested_by_user_id, requested_by_display_name
             )
             VALUES($1, 555, '42', 'Coach') RETURNING id",
        )
        .bind(need_id)
        .fetch_one(pool)
        .await?;
        let body = replacement_request_body(replacement_request_id, "Kannst du einspringen?");
        let payload = discord_dm_effect_payload("replacement_request", 555, &body);
        let outbox_id = insert_discord_effect(
            pool,
            "discord:test_replacement_reconciled",
            &payload,
            "leased",
        )
        .await?;
        sqlx::query(
            "INSERT INTO scrim.replacement_request_effects(replacement_request_id, outbox_effect_id)
             VALUES($1, $2)",
        )
        .bind(replacement_request_id)
        .bind(outbox_id)
        .execute(pool)
        .await?;

        mark_pending_discord_effect_delivered(pool, outbox_id, &payload, 555, 9102).await?;

        let reconciled_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
            "SELECT reconciled_at FROM scrim.replacement_request_effects WHERE outbox_effect_id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert!(
            reconciled_at.is_some(),
            "zugestellte Ersatz-DM muss ihren Link reconciled setzen"
        );
        Ok(())
    }

    #[tokio::test]
    async fn delivered_effect_setzt_status_publication_link_reconciled_at() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let approval_id = approve_status_publication_for_test(pool, 31).await?;
        let payload = discord_effect_payload(
            "match_status",
            "post",
            100,
            None,
            &match_status_body("Status ist bereit"),
        );
        let outbox_id =
            insert_discord_effect(pool, "discord:test_status_reconciled", &payload, "leased")
                .await?;
        sqlx::query(
            "INSERT INTO scrim.status_publication_effects(status_publication_approval_id, outbox_effect_id) VALUES($1, $2)",
        )
        .bind(approval_id)
        .bind(outbox_id)
        .execute(pool)
        .await?;

        mark_pending_discord_effect_delivered(pool, outbox_id, &payload, 100, 9101).await?;

        let reconciled_at: Option<chrono::DateTime<Utc>> = sqlx::query_scalar(
            "SELECT reconciled_at FROM scrim.status_publication_effects WHERE outbox_effect_id = $1",
        )
        .bind(outbox_id)
        .fetch_one(pool)
        .await?;
        assert!(reconciled_at.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn uncertain_uebergang_meldet_alle_pflichtfelder_genau_einmal() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let payload = discord_effect_payload(
            "match_status",
            "post",
            100,
            None,
            &match_status_body("Status ist bereit"),
        );
        let outbox_id =
            insert_discord_effect(pool, "discord:test_direct_uncertain", &payload, "leased")
                .await?;
        sqlx::query("UPDATE scrim.outbox_effects SET attempts = 3 WHERE id = $1")
            .bind(outbox_id)
            .execute(pool)
            .await?;

        mark_pending_discord_effect_uncertain(
            pool,
            &sender,
            outbox_id,
            "discord timeout after send attempt",
        )
        .await?;

        let logs = sender.logs.lock().await;
        assert_eq!(logs.len(), 1);
        let log = &logs[0];
        assert!(log.contains(&format!("outbox_effect_id={outbox_id}")));
        assert!(log.contains("effect_type=match_status"));
        assert!(log.contains("attempts=3"));
        assert!(log.contains("last_error_code=err_discord_effect_uncertain"));
        assert!(log.contains("cause=discord timeout after send attempt"));
        Ok(())
    }

    #[tokio::test]
    async fn abgelaufener_lease_batch_meldet_jede_zeile_einzeln() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let payload = discord_effect_payload(
            "match_status",
            "post",
            100,
            None,
            &match_status_body("Status ist bereit"),
        );
        for key in [
            "discord:test_expired_batch_1",
            "discord:test_expired_batch_2",
        ] {
            let id = insert_discord_effect(pool, key, &payload, "leased").await?;
            sqlx::query(
                "UPDATE scrim.outbox_effects SET lease_until = now() - interval '1 second', attempts = 2 WHERE id = $1",
            )
            .bind(id)
            .execute(pool)
            .await?;
        }

        mark_expired_discord_effect_leases_uncertain(pool, &sender).await?;

        let logs = sender.logs.lock().await;
        assert_eq!(logs.len(), 2);
        assert!(logs.iter().all(|log| {
            log.contains("effect_type=match_status")
                && log.contains("attempts=2")
                && log.contains("last_error_code=err_discord_effect_lease_expired")
                && log.contains("cause=leased outbox effect expired before delivery proof")
        }));
        Ok(())
    }

    #[tokio::test]
    async fn uncertain_effect_wird_von_claim_query_nicht_aufgenommen() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let payload = discord_effect_payload(
            "match_status",
            "post",
            100,
            None,
            &match_status_body("Status ist bereit"),
        );
        insert_discord_effect(
            pool,
            "discord:test_uncertain_not_claimed",
            &payload,
            "uncertain",
        )
        .await?;

        assert!(claim_next_discord_effect(pool).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn discord_outbox_consumer_liefert_einmalig_und_schreibt_receipt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let body = match_status_body("Status ist bereit");
        let payload = discord_effect_payload("match_status", "post", 100, None, &body);
        insert_discord_effect(pool, "discord:test_success", &payload, "pending").await?;

        process_one_discord_outbox(pool, &sender).await?;
        process_one_discord_outbox(pool, &sender).await?;

        assert_eq!(sender.sent.lock().await.len(), 1);
        let row = sqlx::query(
            "SELECT state, remote_message_id FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_success'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<String, _>("state"), "delivered");
        assert_eq!(
            row.get::<Option<String>, _>("remote_message_id"),
            Some("discord:100:9001".to_string())
        );
        let receipt_status: String = sqlx::query_scalar(
            "SELECT status FROM scrim.effect_receipts WHERE remote_message_id = 'discord:100:9001'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(receipt_status, "confirmed");
        Ok(())
    }

    #[tokio::test]
    async fn discord_outbox_dm_liefert_einmalig_und_schreibt_domain_receipt() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let body = replacement_request_body(77, "Kannst du einspringen?");
        let payload = discord_dm_effect_payload("replacement_request", 555, &body);
        insert_discord_effect(pool, "discord:test_dm_success", &payload, "pending").await?;

        process_one_discord_outbox(pool, &sender).await?;
        process_one_discord_outbox(pool, &sender).await?;

        assert!(sender.sent.lock().await.is_empty());
        assert_eq!(sender.dm_sent.lock().await.len(), 1);
        let row = sqlx::query(
            "SELECT state, remote_message_id FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_dm_success'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<String, _>("state"), "delivered");
        assert_eq!(
            row.get::<Option<String>, _>("remote_message_id"),
            Some("discorddm:7001:9001".to_string())
        );
        let receipt: Value = sqlx::query_scalar(
            "SELECT receipt_payload FROM scrim.effect_receipts WHERE remote_message_id = 'discorddm:7001:9001'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(receipt["target"], json!("dm"));
        assert_eq!(receipt["dm_channel_id"], json!("7001"));
        assert!(receipt.get("recipient_user_id").is_none());
        Ok(())
    }

    #[tokio::test]
    async fn discord_outbox_invalid_payload_wird_dead_vor_send() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let payload =
            json!({"schema_version": "discord-scrim-effect:v1", "operation": "post", "body": {}});
        insert_discord_effect(pool, "discord:test_invalid", &payload, "pending").await?;

        process_one_discord_outbox(pool, &sender).await?;

        assert!(sender.sent.lock().await.is_empty());
        let row = sqlx::query(
            "SELECT state, next_attempt_at IS NOT NULL AS has_retry FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_invalid'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(row.get::<String, _>("state"), "dead");
        assert!(!row.get::<bool, _>("has_retry"));
        let receipt_status: String = sqlx::query_scalar(
            "SELECT status FROM scrim.effect_receipts WHERE outbox_effect_id = (SELECT id FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_invalid')",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(receipt_status, "failed");
        Ok(())
    }

    #[test]
    fn discord_effect_payload_validation_blockt_unsichere_bodies_und_erlaubt_lobby_code_text() {
        let body = match_status_body("Status ist bereit");
        let valid = discord_effect_payload("match_status", "post", 100, None, &body);
        assert!(parse_discord_effect_payload(1, 1, vec![0; 32], &valid).is_ok());

        let reminder_body = match_request_reminder_body("Antwort fehlt", 9001, &[555]);
        let reminder =
            discord_effect_payload("match_request_reminder", "post", 100, None, &reminder_body);
        assert!(parse_discord_effect_payload(10, 1, vec![0; 32], &reminder).is_ok());

        let replacement_body = replacement_request_body(77, "Kannst du einspringen?");
        let replacement = discord_dm_effect_payload("replacement_request", 555, &replacement_body);
        assert!(parse_discord_effect_payload(11, 1, vec![0; 32], &replacement).is_ok());

        let replacement_channel =
            discord_effect_payload("replacement_request", "post", 100, None, &replacement_body);
        assert!(parse_discord_effect_payload(12, 1, vec![0; 32], &replacement_channel).is_err());

        let mut both_targets = replacement.clone();
        both_targets["channel_id"] = json!("100");
        assert!(parse_discord_effect_payload(13, 1, vec![0; 32], &both_targets).is_err());

        let mut edit_dm = replacement.clone();
        edit_dm["operation"] = json!("edit");
        edit_dm["message_id"] = json!("9001");
        assert!(parse_discord_effect_payload(14, 1, vec![0; 32], &edit_dm).is_err());

        let mut unsafe_replacement_mentions = replacement_body.clone();
        unsafe_replacement_mentions.insert(
            "allowed_mentions".to_string(),
            json!({"parse": [], "users": ["555"], "replied_user": false}),
        );
        let unsafe_replacement =
            discord_dm_effect_payload("replacement_request", 555, &unsafe_replacement_mentions);
        assert!(parse_discord_effect_payload(15, 1, vec![0; 32], &unsafe_replacement).is_err());

        let mut missing_decline = replacement_body.clone();
        missing_decline["components"][0]["components"][1]["components"] = json!([
            {
                "type": 2,
                "style": 3,
                "label": "Ich springe ein",
                "custom_id": "scrimrepl:v1:77:accept"
            }
        ]);
        let invalid_buttons =
            discord_dm_effect_payload("replacement_request", 555, &missing_decline);
        assert!(parse_discord_effect_payload(16, 1, vec![0; 32], &invalid_buttons).is_err());

        let mut unsafe_mentions = body.clone();
        unsafe_mentions.insert(
            "allowed_mentions".to_string(),
            json!({"parse": ["everyone"]}),
        );
        let unsafe_payload =
            discord_effect_payload("match_status", "post", 100, None, &unsafe_mentions);
        assert!(parse_discord_effect_payload(2, 1, vec![0; 32], &unsafe_payload).is_err());

        let mut missing_flags = body.clone();
        missing_flags.remove("flags");
        let missing_flags_payload =
            discord_effect_payload("match_status", "post", 100, None, &missing_flags);
        assert!(parse_discord_effect_payload(3, 1, vec![0; 32], &missing_flags_payload).is_err());

        let mut wrong_accent = body.clone();
        wrong_accent["components"][0]["accent_color"] = json!(1);
        let wrong_accent_payload =
            discord_effect_payload("match_status", "post", 100, None, &wrong_accent);
        assert!(parse_discord_effect_payload(4, 1, vec![0; 32], &wrong_accent_payload).is_err());

        let lobby = discord_effect_payload(
            "lobby_code_text",
            "post",
            100,
            None,
            &message_body("Lobby Code: DL-ABCD"),
        );
        assert!(parse_discord_effect_payload(5, 1, vec![0; 32], &lobby).is_ok());

        let arbitrary_text = discord_effect_payload(
            "lobby_code_text",
            "post",
            100,
            None,
            &message_body("Hallo @everyone"),
        );
        assert!(parse_discord_effect_payload(6, 1, vec![0; 32], &arbitrary_text).is_err());

        let huge_lobby = discord_effect_payload(
            "lobby_code_text",
            "post",
            100,
            None,
            &message_body(&format!(
                "Lobby Code: {}",
                "X".repeat(DISCORD_EFFECT_MAX_BODY_BYTES)
            )),
        );
        assert!(parse_discord_effect_payload(7, 1, vec![0; 32], &huge_lobby).is_err());
    }

    #[tokio::test]
    async fn discord_outbox_send_timeout_wird_uncertain_und_nicht_repostet() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(true);
        let body = match_status_body("Status ist bereit");
        let payload = discord_effect_payload("match_status", "post", 100, None, &body);
        insert_discord_effect(pool, "discord:test_uncertain", &payload, "pending").await?;

        process_one_discord_outbox(pool, &sender).await?;
        process_one_discord_outbox(pool, &sender).await?;

        assert_eq!(sender.sent.lock().await.len(), 1);
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_uncertain'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(state, "uncertain");
        let receipt_status: String = sqlx::query_scalar(
            "SELECT status FROM scrim.effect_receipts WHERE outbox_effect_id = (SELECT id FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_uncertain')",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(receipt_status, "uncertain");
        Ok(())
    }

    #[tokio::test]
    async fn discord_outbox_dm_timeout_wird_uncertain_und_nicht_repostet() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(true);
        let body = replacement_request_body(77, "Kannst du einspringen?");
        let payload = discord_dm_effect_payload("replacement_request", 555, &body);
        insert_discord_effect(pool, "discord:test_dm_uncertain", &payload, "pending").await?;

        process_one_discord_outbox(pool, &sender).await?;
        process_one_discord_outbox(pool, &sender).await?;

        assert_eq!(sender.dm_sent.lock().await.len(), 1);
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_dm_uncertain'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(state, "uncertain");
        let receipt_status: String = sqlx::query_scalar(
            "SELECT status FROM scrim.effect_receipts WHERE outbox_effect_id = (SELECT id FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_dm_uncertain')",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(receipt_status, "uncertain");
        Ok(())
    }

    #[tokio::test]
    async fn discord_outbox_abgelaufene_lease_wird_uncertain_und_nicht_gesendet() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let sender = RecordingDiscordSender::new(false);
        let body = match_status_body("Status ist bereit");
        let payload = discord_effect_payload("match_status", "post", 100, None, &body);
        let id = insert_discord_effect(pool, "discord:test_expired", &payload, "leased").await?;
        sqlx::query(
            "UPDATE scrim.outbox_effects
                SET lease_owner = 'dlbots:scrim_discord_outbox',
                    lease_until = now() - interval '1 second',
                    attempts = 1
              WHERE id = $1",
        )
        .bind(id)
        .execute(pool)
        .await?;

        process_one_discord_outbox(pool, &sender).await?;

        assert!(sender.sent.lock().await.is_empty());
        let state: String = sqlx::query_scalar(
            "SELECT state FROM scrim.outbox_effects WHERE idempotency_key = 'discord:test_expired'",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(state, "uncertain");
        Ok(())
    }

    #[tokio::test]
    async fn haengende_versaende_werden_nach_ablauf_als_fehlgeschlagen_markiert() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_team_member(pool, 1, 501, 555).await?;
        insert_team_member(pool, 1, 502, 666).await?;
        insert_team_member(pool, 2, 601, 777).await?;
        insert_match_request_batch(pool, 30).await?;

        claim_next_pending_match_request_batch(pool)
            .await?
            .expect("claim");
        fail_stale_follow_up_posting(pool, 600).await?;
        assert_eq!(match_request_batch_status(pool, 30).await?, "posting");
        age_row(pool, "scrim.match_request_batches", 30).await?;
        fail_stale_follow_up_posting(pool, 600).await?;
        assert_eq!(match_request_batch_status(pool, 30).await?, "post_failed");

        save_match_request_posts(
            pool,
            30,
            &[
                MatchRequestPost {
                    request_id: 31,
                    team_id: 1,
                    channel_id: 100,
                    message_id: 9001,
                },
                MatchRequestPost {
                    request_id: 31,
                    team_id: 2,
                    channel_id: 200,
                    message_id: 9002,
                },
            ],
            MATCH_REQUEST_STATUS_OPEN,
        )
        .await?;
        insert_match_request_response(pool, 31, 1, 501, 555, 0, (Some(9001), Some(100))).await?;
        insert_match_request_reminder(pool, 80, 31, 1, "frist_bald", &[502], &[666]).await?;
        claim_next_pending_match_request_reminder(pool)
            .await?
            .expect("claim");
        age_row(pool, "scrim.match_request_reminders", 80).await?;
        fail_stale_follow_up_posting(pool, 600).await?;
        let reminder_state: String =
            sqlx::query_scalar("SELECT status FROM scrim.match_request_reminders WHERE id = 80")
                .fetch_one(pool)
                .await?;
        assert_eq!(reminder_state, "failed");

        insert_match_request_response(pool, 31, 2, 601, 777, 0, (Some(9002), Some(200))).await?;
        release_match_request_for_test(pool, 31).await?;
        approve_status_publication_for_test(pool, 31).await?;
        claim_next_pending_match_status(pool).await?.expect("claim");
        fail_stale_follow_up_posting(pool, 600).await?;
        assert_eq!(
            match_request_status_message_state(pool, 31).await?,
            "posting"
        );
        age_row(pool, "scrim.match_requests", 31).await?;
        fail_stale_follow_up_posting(pool, 600).await?;
        assert_eq!(
            match_request_status_message_state(pool, 31).await?,
            "post_failed"
        );
        Ok(())
    }

    async fn age_row(pool: &PgPool, table: &str, id: i32) -> TestResult {
        let sql =
            format!("UPDATE {table} SET updated_at = now() - interval '1 hour' WHERE id = $1");
        sqlx::query(&sql).bind(id).execute(pool).await?;
        Ok(())
    }

    #[tokio::test]
    async fn claim_next_pending_match_request_batch_markiert_batch_als_posting() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match_request_batch(pool, 30).await?;

        let claim = claim_next_pending_match_request_batch(pool)
            .await?
            .expect("claim");
        assert_eq!(claim.batch_id, 30);
        assert_eq!(claim.requests.len(), 1);
        assert_eq!(claim.requests[0].request_id, 31);
        assert_eq!(
            claim.requests[0].targets,
            vec![
                MatchRequestTarget {
                    team_id: 1,
                    team_name: "team-1".to_string(),
                    channel_id: 100,
                    opponent_name: Some("team-2".to_string()),
                },
                MatchRequestTarget {
                    team_id: 2,
                    team_name: "team-2".to_string(),
                    channel_id: 200,
                    opponent_name: Some("team-1".to_string()),
                },
            ]
        );
        assert!(claim.requests[0].missing_targets.is_empty());
        assert_eq!(match_request_batch_status(pool, 30).await?, "posting");
        Ok(())
    }

    #[tokio::test]
    async fn claim_next_pending_match_request_batch_meldet_fehlenden_teamkanal() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, None).await?;
        insert_match_request_batch(pool, 50).await?;

        let claim = claim_next_pending_match_request_batch(pool)
            .await?
            .expect("claim");
        assert_eq!(claim.requests[0].targets.len(), 1);
        assert_eq!(claim.requests[0].missing_targets, vec!["team-2"]);
        Ok(())
    }

    #[tokio::test]
    async fn claim_next_pending_match_request_batch_ignoriert_abgelaufene_drafts() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match_request_batch_with_deadline_offset(pool, 70, -1).await?;

        assert!(claim_next_pending_match_request_batch(pool)
            .await?
            .is_none());
        assert_eq!(
            match_request_batch_status(pool, 70).await?,
            MATCH_REQUEST_STATUS_DRAFT
        );
        Ok(())
    }

    #[tokio::test]
    async fn save_match_request_posts_speichert_ids_auch_bei_post_failed() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, Some(200)).await?;
        insert_match_request_batch(pool, 40).await?;

        save_match_request_posts(
            pool,
            40,
            &[MatchRequestPost {
                request_id: 41,
                team_id: 1,
                channel_id: 100,
                message_id: 9001,
            }],
            MATCH_REQUEST_STATUS_POST_FAILED,
        )
        .await?;

        assert_eq!(
            match_request_batch_status(pool, 40).await?,
            MATCH_REQUEST_STATUS_POST_FAILED
        );
        let row = sqlx::query(
            "SELECT status, team_query_message_ids FROM scrim.match_requests WHERE id = 41",
        )
        .fetch_one(pool)
        .await?;
        assert_eq!(
            row.get::<String, _>("status"),
            MATCH_REQUEST_STATUS_POST_FAILED
        );
        assert_eq!(
            row.get::<Value, _>("team_query_message_ids"),
            json!({ "1": { "channel_id": 100, "message_id": 9001 } })
        );
        Ok(())
    }

    #[tokio::test]
    async fn set_match_request_batch_status_markiert_requests_mit() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        insert_team(pool, 1, Some(100)).await?;
        insert_team(pool, 2, None).await?;
        insert_match_request_batch(pool, 60).await?;

        set_match_request_batch_status(pool, 60, MATCH_REQUEST_STATUS_POST_FAILED).await?;

        assert_eq!(
            match_request_batch_status(pool, 60).await?,
            MATCH_REQUEST_STATUS_POST_FAILED
        );
        assert_eq!(
            match_request_status(pool, 61).await?,
            MATCH_REQUEST_STATUS_POST_FAILED
        );
        Ok(())
    }

    async fn release_match_request_for_test(pool: &PgPool, request_id: i32) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            UPDATE scrim.match_requests
               SET status = 'closed',
                   released_slot_index = 0,
                   released_slot = '{"day":"sat","from":1200,"to":1320}'::jsonb,
                   released_at = now(),
                   released_by_user_id = '42',
                   released_by_display_name = 'Coach',
                   status_message_state = 'pending',
                   updated_at = now()
             WHERE id = $1
            "#,
        )
        .bind(request_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn dashboard_app_with_session(
        pool: &PgPool,
    ) -> Result<(axum::Router, String, String), Box<dyn std::error::Error + Send + Sync>> {
        let session_id = "scrim-status-release-session".to_string();
        let csrf = "scrim-status-release-csrf".to_string();
        let now = dl_dashboard::now_unix_f64();
        dl_central_db::kv::set(
            pool,
            "dl_dashboard_admin_session",
            &session_id,
            &json!({
                "user_id": 42,
                "username": "coach",
                "display_name": "Coach",
                "reason": "test",
                "access_level": dl_dashboard::AccessLevel::Full.as_str(),
                "csrf_token": csrf,
                "created_at": now,
                "last_seen_at": now,
                "expires_at": now + 3600.0,
            })
            .to_string(),
        )
        .await?;
        let config = dl_dashboard::DashboardConfig::from_lookup(|key| match key {
            "DISCORD_OAUTH_CLIENT_ID" => Some("id".to_string()),
            "DISCORD_OAUTH_CLIENT_SECRET" => Some("secret".to_string()),
            _ => None,
        });
        let app = dl_dashboard::DashboardApp::new(
            config,
            pool.clone(),
            Arc::new(NoDashboardMemberLookup),
            Arc::new(NoDashboardNameResolver),
        )
        .await?;
        Ok((dl_dashboard::router(app), session_id, csrf))
    }

    #[tokio::test]
    async fn lobby_click_without_orga_rights_is_refused_before_the_gate_read() -> anyhow::Result<()>
    {
        use dl_discord::InteractionHandler;

        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        let handler = ScrimLobbyButtonHandler {
            pool: pool.clone(),
            runtime_gate: ScrimRuntimeGate::new(pool, Duration::ZERO),
            access: dl_dashboard::DashboardConfig::from_lookup(|_| None),
        };
        let reply = handler
            .handle(dl_discord::BridgeInteraction {
                custom_id: format!("{SCRIM_LOBBY_PREFIX}7"),
                user_id: 1,
                member_present: true,
                ..dl_discord::BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            reply.content.as_deref(),
            Some("Nur die Orga kann die Lobby erstellen.")
        );
        Ok(())
    }

    fn dashboard_release_request(
        session_id: &str,
        csrf: &str,
    ) -> Result<Request<Body>, axum::http::Error> {
        Request::builder()
            .method("POST")
            .uri("/api/scrims/match-requests/31/release")
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::ORIGIN,
                "https://admin.deutsche-deadlock-community.de",
            )
            .header("X-CSRF-Token", csrf)
            .header(
                header::COOKIE,
                format!("{}={session_id}", dl_dashboard::SESSION_COOKIE),
            )
            .body(Body::from("{}"))
    }

    async fn approve_status_publication_for_test(
        pool: &PgPool,
        request_id: i32,
    ) -> anyhow::Result<i64> {
        Ok(sqlx::query_scalar(
            r#"
            INSERT INTO scrim.status_publication_approvals(
                target_kind, target_id, status_kind, payload, payload_hash,
                decision, decided_by_user_id, decided_by_display_name, decided_at
            )
            VALUES(
                'match_request', $1::text, 'match_status', '{}'::jsonb,
                scrim.status_publication_effect_hash('match_request', $1::text, 'match_status', '{}'::jsonb),
                'approved', '42', 'Coach', now()
            )
            RETURNING id
            "#,
        )
        .bind(request_id)
        .fetch_one(pool)
        .await?)
    }

    async fn match_request_status_message_state(
        pool: &PgPool,
        request_id: i32,
    ) -> anyhow::Result<String> {
        Ok(sqlx::query_scalar(
            "SELECT status_message_state FROM scrim.match_requests WHERE id = $1",
        )
        .bind(request_id)
        .fetch_one(pool)
        .await?)
    }

    async fn insert_team(
        pool: &PgPool,
        team_id: i32,
        channel_id: Option<i64>,
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.teams(id, name, discord_channel_id, created_at)
            VALUES($1, $2, $3, now())
            "#,
        )
        .bind(team_id)
        .bind(format!("team-{team_id}"))
        .bind(channel_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_team_member(
        pool: &PgPool,
        team_id: i32,
        participant_id: i32,
        discord_user_id: i64,
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.participants(
                id, discord_id, display_name, rank_source, status, source, created_at, updated_at
            )
            VALUES($1, $2, $3, 'manual', 'assigned', 'test', now(), now())
            "#,
        )
        .bind(participant_id)
        .bind(discord_user_id)
        .bind(format!("user-{discord_user_id}"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO scrim.team_members(team_id, participant_id, role, is_captain, is_bench)
            VALUES($1, $2, 'player', false, false)
            "#,
        )
        .bind(team_id)
        .bind(participant_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_match(pool: &PgPool, match_id: i32, lobby_state: &str) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.matches(
                id, team_a_id, team_b_id, status, lobby_state, created_at, updated_at
            )
            VALUES($1, 1, 2, 'scheduled', $2, now(), now())
            "#,
        )
        .bind(match_id)
        .bind(lobby_state)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_match_result_ref(
        pool: &PgPool,
        ref_id: i64,
        match_id: i32,
        steam_match_id: i64,
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.match_result_refs(
                id, match_id, steam_match_id, source_user_id, source_display_name,
                fetch_status, entered_at, updated_at
            )
            VALUES($1, $2, $3, '42', 'Coach', 'pending', now(), now())
            "#,
        )
        .bind(ref_id)
        .bind(match_id)
        .bind(steam_match_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_match_result_ref_tx(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        ref_id: i64,
        match_id: i32,
        steam_match_id: i64,
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.match_result_refs(
                id, match_id, steam_match_id, source_user_id, source_display_name,
                fetch_status, entered_at, updated_at
            )
            VALUES($1, $2, $3, '42', 'Coach', 'pending', now(), now())
            "#,
        )
        .bind(ref_id)
        .bind(match_id)
        .bind(steam_match_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn match_result_ref_status(
        pool: &PgPool,
        ref_id: i64,
    ) -> anyhow::Result<(String, Option<String>)> {
        let row = sqlx::query(
            r#"
            SELECT fetch_status, last_error
              FROM scrim.match_result_refs
             WHERE id = $1
            "#,
        )
        .bind(ref_id)
        .fetch_one(pool)
        .await?;
        Ok((row.get("fetch_status"), row.get("last_error")))
    }

    async fn insert_match_request_batch(pool: &PgPool, batch_id: i32) -> anyhow::Result<()> {
        insert_match_request_batch_with_deadline_offset(pool, batch_id, 48).await
    }

    async fn insert_match_request_batch_with_deadline_offset(
        pool: &PgPool,
        batch_id: i32,
        deadline_offset_hours: i32,
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.match_request_batches(
                id, template, deadline_at, status, created_by_user_id,
                created_by_display_name, created_at, updated_at
            )
            VALUES($1, 'regular_scrim', now() + ($2 * interval '1 hour'), 'draft', '42', 'Coach', now(), now())
            "#,
        )
        .bind(batch_id)
        .bind(deadline_offset_hours)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO scrim.match_requests(
                id, batch_id, team_a_id, team_b_id, status, slot_options, created_at, updated_at
            )
            VALUES(
                $1, $2, 1, 2, 'draft',
                '[{"day":"sat","from":1200,"to":1320},{"day":"sun","from":1200,"to":1320}]'::jsonb,
                now(), now()
            )
            "#,
        )
        .bind(batch_id + 1)
        .bind(batch_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_match_request_response(
        pool: &PgPool,
        request_id: i32,
        team_id: i32,
        participant_id: i32,
        discord_user_id: i64,
        slot_index: i32,
        source_message: (Option<i64>, Option<i64>),
    ) -> anyhow::Result<()> {
        let (message_id, channel_id) = source_message;
        sqlx::query(
            r#"
            INSERT INTO scrim.match_request_responses(
                request_id, team_id, participant_id, discord_user_id, slot_index,
                response, source, message_id, channel_id, responded_at, updated_at
            )
            VALUES($1, $2, $3, $4, $5, $6, 'button', $7, $8, now(), now())
            "#,
        )
        .bind(request_id)
        .bind(team_id)
        .bind(participant_id)
        .bind(discord_user_id)
        .bind(slot_index)
        .bind(if slot_index == -1 {
            "unavailable"
        } else {
            "available"
        })
        .bind(message_id)
        .bind(channel_id)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn insert_match_request_reminder(
        pool: &PgPool,
        reminder_id: i32,
        request_id: i32,
        team_id: i32,
        template: &str,
        target_participant_ids: &[i32],
        target_user_ids: &[i64],
    ) -> anyhow::Result<()> {
        sqlx::query(
            r#"
            INSERT INTO scrim.match_request_reminders(
                id, request_id, team_id, template, target_kind, target_participant_ids,
                target_discord_user_ids, missing_count, approved_by_user_id,
                approved_by_display_name, approved_at, scheduled_for, status, discord_channel_id,
                source_message_id, created_at, updated_at
            )
            VALUES(
                $1, $2, $3, $4, 'members', $5, $6, 1, '42',
                'Coach', now(), now(), 'approved', 100, 9001, now(), now()
            )
            "#,
        )
        .bind(reminder_id)
        .bind(request_id)
        .bind(team_id)
        .bind(template)
        .bind(target_participant_ids)
        .bind(target_user_ids)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn match_request_reminder_status(
        pool: &PgPool,
        reminder_id: i32,
    ) -> anyhow::Result<String> {
        Ok(
            sqlx::query_scalar("SELECT status FROM scrim.match_request_reminders WHERE id = $1")
                .bind(reminder_id)
                .fetch_one(pool)
                .await?,
        )
    }

    async fn match_request_batch_status(pool: &PgPool, batch_id: i32) -> anyhow::Result<String> {
        Ok(
            sqlx::query_scalar("SELECT status FROM scrim.match_request_batches WHERE id = $1")
                .bind(batch_id)
                .fetch_one(pool)
                .await?,
        )
    }

    async fn match_request_status(pool: &PgPool, request_id: i32) -> anyhow::Result<String> {
        Ok(
            sqlx::query_scalar("SELECT status FROM scrim.match_requests WHERE id = $1")
                .bind(request_id)
                .fetch_one(pool)
                .await?,
        )
    }

    async fn lobby_state(pool: &PgPool, match_id: i32) -> anyhow::Result<String> {
        let state = sqlx::query_scalar::<_, String>(
            r#"
            SELECT lobby_state
              FROM scrim.matches
             WHERE id = $1
            "#,
        )
        .bind(match_id)
        .fetch_one(pool)
        .await?;
        Ok(state)
    }
}
