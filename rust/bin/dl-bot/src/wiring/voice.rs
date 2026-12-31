use super::env_bool_default;
use super::env_u64_default;
use super::steam::TwitchServices;
use super::ServerSyncServices;
use super::Shared;
use crate::twitch_invites::TwitchInvites;
use anyhow::Context;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::{FeatureKey, Scope};
use std::num::NonZeroU64;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(crate) struct VoiceState {
    voice_pair_store: Arc<dl_voice::voice_pair_guard::VoicePairGuardStore>,
    voice_pair_operations: Arc<dl_voice::voice_pair_guard::VoicePairOperationLock>,
    cache_snapshot: Arc<dl_voice::glue::CacheSnapshot>,
}

pub(crate) struct ScrimRecording {
    pub(crate) recording_main_manager: Arc<songbird::Songbird>,
    pub(crate) recording_worker_manager: Arc<songbird::Songbird>,
    pub(crate) recording_main_readiness: Arc<AtomicBool>,
    pub(crate) recording_worker_readiness: Arc<AtomicBool>,
    pub(crate) scrim_recorder: Arc<dl_voice::scrim_record::ScrimRecorder>,
}

pub(crate) struct TempVoiceServices {
    voice_pair_guard: Arc<dl_voice::voice_pair_guard::VoicePairGuard>,
    pub(crate) tempvoice: Arc<dl_voice::tempvoice::TempVoiceEngine>,
    tempvoice_interface: Arc<dl_voice::tempvoice::interface::TempVoiceInterface>,
    pub(crate) lfg_cutover_active: bool,
}

pub(crate) struct LfgChannels {
    lfg_forum_cutover_enabled: bool,
    lfg_panel_channel_id: Option<u64>,
    lfg_panel_channel_reason: Option<String>,
    lfg_forum_channel_id: Option<u64>,
    lfg_forum_channel_reason: Option<String>,
}

pub(crate) struct LaneRouting {
    router_glue: Arc<dl_voice::glue::RouterGlue>,
    lane_router: Arc<dl_voice::router::LaneRouter>,
}

pub(crate) struct VoiceNudgeService {
    steam_voice_nudge_enabled: bool,
    nudge: Arc<dl_voice::nudge::VoiceNudge>,
}

pub(crate) fn register_nudge(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge_memory_store: &Option<dl_community::concierge::ConciergeStore>,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) -> VoiceNudgeService {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    // Steam-Link-Nudge (4c) — standardmäßig deaktiviert. Der Close-Button bleibt
    // registriert, damit bereits versandte DMs weiterhin geschlossen werden können.
    let steam_voice_nudge_enabled = env_bool_default("DL_STEAM_VOICE_NUDGE_ENABLED", false);
    let nudge = dl_voice::nudge::VoiceNudge::new(
        central_pool.clone(),
        Arc::new(VoiceNudgeGlue {
            inner: dl_voice::glue::NudgeGlue {
                adapter: adapter.clone(),
                steam: dl_bridges::steam::SteamBotClient::from_env(operating_value),
                log_channel_id: dl_voice::nudge::LOG_CHANNEL_ID,
            },
            concierge_store: concierge_memory_store.clone(),
            concierge_guild_id: concierge_config.main_guild_id,
        }),
    );
    dl_voice::nudge::register(router, nudge.clone());
    VoiceNudgeService {
        steam_voice_nudge_enabled,
        nudge,
    }
}

pub(crate) fn build_voice_state(shared: &Shared, twitch_services: &TwitchServices) -> VoiceState {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let TwitchServices { twitch_client, .. } = twitch_services;
    // TempVoice-Engine (4b/4c) — Panel-Buttons brauchen den Router,
    // der Event-Subscriber startet erst mit dem Gateway
    let voice_pair_store = Arc::new(dl_voice::voice_pair_guard::VoicePairGuardStore::new(
        central_pool.clone(),
    ));
    let voice_pair_operations =
        Arc::new(dl_voice::voice_pair_guard::VoicePairOperationLock::new(()));
    let cache_snapshot = Arc::new(dl_voice::glue::CacheSnapshot {
        live_streamer_access: twitch_client.as_ref().map(|client| {
            dl_voice::tempvoice::live_streamer::LiveStreamerAccess::new(
                client.clone(),
                dl_bridges::matcher::MatcherConfig::from_env(operating_value).role_id,
            )
        }),
        adapter: adapter.clone(),
        voice_pair_store: voice_pair_store.clone(),
        voice_pair_operations: voice_pair_operations.clone(),
    });
    VoiceState {
        voice_pair_store,
        voice_pair_operations,
        cache_snapshot,
    }
}

pub(crate) async fn register_scrim_recording(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    voice_state: &VoiceState,
) -> anyhow::Result<ScrimRecording> {
    let Shared { operating, .. } = shared;
    let VoiceState { cache_snapshot, .. } = voice_state;
    let recording_main_manager = dl_voice::scrim_record::recording_songbird_manager();
    let recording_worker_manager = dl_voice::scrim_record::recording_songbird_manager();
    let recording_main_readiness = Arc::new(AtomicBool::new(false));
    let recording_worker_readiness = Arc::new(AtomicBool::new(false));
    let recording_backend = Arc::new(
        dl_voice::scrim_record::SongbirdRecordingBackend::new(
            recording_main_manager.clone(),
            recording_main_readiness.clone(),
            recording_worker_manager.clone(),
            recording_worker_readiness.clone(),
        )
        .map_err(anyhow::Error::msg)
        .context("Scrim-Record-Backend bauen")?,
    );
    // Nicht XDG_RUNTIME_DIR: das ist eine tmpfs von rund 1,5 GB, und eine sechsstuendige
    // Aufnahme braucht 2,1 GB. Der Zwischenspeicher gehoert deshalb auf die Platte.
    let recording_state_dir = operating
        .runtime
        .community
        .recording_state_dir
        .clone()
        .or_else(|| std::env::var_os("XDG_STATE_HOME").map(std::path::PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME")
                .map(std::path::PathBuf::from)
                .map(|home| home.join(".local/state"))
        })
        .context("XDG_STATE_HOME und HOME fehlen fuer Scrim-Record")?;
    // Der Elternordner muss privat sein (0700), sonst lehnt prepare_recording_temp_dir ab.
    // Deshalb ein eigener, selbst angelegter Ordner statt des vorgefundenen State-Verzeichnisses.
    let recording_base_dir = recording_state_dir.join("deadlock-bots");
    tokio::fs::create_dir_all(&recording_base_dir)
        .await
        .context("Scrim-Record-Basisverzeichnis erstellen")?;
    tokio::fs::set_permissions(&recording_base_dir, std::fs::Permissions::from_mode(0o700))
        .await
        .context("Scrim-Record-Basisverzeichnis absichern")?;
    let recording_temp_dir = recording_base_dir.join("scrim-recordings");
    dl_voice::scrim_record::prepare_recording_temp_dir(&recording_temp_dir)
        .await
        .map_err(anyhow::Error::msg)
        .context("Scrim-Record-Temp-Verzeichnis erstellen")?;
    // Ziel der Aufnahmen ist der Google-Drive-Ordner hinter dem rclone-Remote; beides
    // ist konfigurierbar, damit ein Umzug keinen Rebuild braucht.
    let rclone_path = operating_value("SCRIM_RECORD_RCLONE_PATH")
        .unwrap_or_else(|| "/usr/local/bin/rclone".to_string());
    let archive_base = operating_value("SCRIM_RECORD_ARCHIVE_BASE")
        .unwrap_or_else(|| "gdrive:Deadlock/Scrim-Aufnahmen".to_string());
    let scrim_recorder = dl_voice::scrim_record::ScrimRecorder::new(
        cache_snapshot.clone(),
        recording_backend,
        Arc::new(dl_voice::scrim_record::FfmpegTranscoder),
        Arc::new(dl_voice::scrim_record::RcloneArchive::new(
            rclone_path,
            archive_base,
        )),
        recording_temp_dir,
    );
    dl_voice::scrim_record::register(
        router,
        dl_voice::scrim_record::RecordCommandHandler::new(scrim_recorder.clone()),
    );
    Ok(ScrimRecording {
        recording_main_manager,
        recording_worker_manager,
        recording_main_readiness,
        recording_worker_readiness,
        scrim_recorder,
    })
}

pub(crate) fn register_tempvoice(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    voice_state: &VoiceState,
    router_lobby_fill_enabled: bool,
) -> (TempVoiceServices, LfgChannels) {
    let Shared {
        central_pool,
        operating,
        ..
    } = shared;
    let voice_lane_panel_enabled = shared.voice_lane_panel_enabled;
    let VoiceState {
        voice_pair_store,
        voice_pair_operations,
        cache_snapshot,
    } = voice_state;
    let voice_pair_guard = dl_voice::voice_pair_guard::VoicePairGuard::new(
        voice_pair_store.clone(),
        cache_snapshot.clone(),
        voice_pair_operations.clone(),
    );
    let mut tempvoice_config = dl_voice::tempvoice::TempVoiceConfig::production();
    tempvoice_config.empty_lane_grace_seconds = operating.tempvoice.empty_lane_grace_seconds;
    let tempvoice = dl_voice::tempvoice::TempVoiceEngine::new_with_voice_pair_operations(
        tempvoice_config,
        dl_voice::tempvoice::TempVoiceStore::new(central_pool.clone()),
        cache_snapshot.clone(),
        voice_pair_operations.clone(),
    );
    let lfg_forum_cutover_enabled = env_bool_default("DL_LFG_FORUM_CUTOVER", false);
    let (lfg_panel_channel_id, lfg_panel_channel_reason) = lfg_panel_channel_id_from_env();
    let (lfg_forum_channel_id, lfg_forum_channel_reason) = lfg_forum_channel_id_from_env();
    let lfg_cutover_active = lfg_cutover_active(lfg_forum_cutover_enabled, lfg_forum_channel_id);
    let bot_maintains_lane_chats = dl_voice::voice_surfaces::VoiceSurface::LaneChats
        .maintainer(voice_lane_panel_enabled)
        == dl_voice::voice_surfaces::SurfaceMaintainer::BotLanePanels;
    let lane_panels = bot_maintains_lane_chats.then(|| {
        dl_voice::tempvoice::lane_panel::service::LanePanels::new(
            tempvoice.clone(),
            cache_snapshot.clone(),
            lfg_forum_channel_id.filter(|_| lfg_cutover_active),
        )
    });
    dl_voice::tempvoice::lane_panel::my_lane::register(
        router,
        tempvoice.clone(),
        lane_panels.clone(),
    );
    let tempvoice_interface = dl_voice::tempvoice::interface::TempVoiceInterface::with_lane_panels(
        tempvoice.clone(),
        cache_snapshot.clone(),
        lfg_cutover_active,
        router_lobby_fill_enabled,
        lane_panels,
    );
    (
        TempVoiceServices {
            voice_pair_guard,
            tempvoice,
            tempvoice_interface,
            lfg_cutover_active,
        },
        LfgChannels {
            lfg_forum_cutover_enabled,
            lfg_panel_channel_id,
            lfg_panel_channel_reason,
            lfg_forum_channel_id,
            lfg_forum_channel_reason,
        },
    )
}

pub(crate) fn register_lane_router(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    tempvoice_services: &TempVoiceServices,
    activity: &Arc<dl_activity::analyzer::ActivityAnalyzer>,
    router_lobby_fill_enabled: bool,
) -> LaneRouting {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let voice_lane_panel_enabled = shared.voice_lane_panel_enabled;
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    // Lane-Router (4c-Rest) — Panel-Buttons brauchen den Interaction-Router
    let router_glue = Arc::new(dl_voice::glue::RouterGlue {
        adapter: adapter.clone(),
    });
    let lane_router = dl_voice::router::LaneRouter::new_with_auto_move(
        central_pool.clone(),
        router_glue.clone(),
        tempvoice.clone(),
        Some(activity.clone()),
        dl_voice::router::RouterAutoMoveConfig {
            enabled: env_bool_default("DL_ROUTER_AUTO_MOVE_ENABLED", true),
            delay: std::time::Duration::from_secs(env_u64_default(
                "DL_ROUTER_AUTO_MOVE_DELAY_SECONDS",
                60,
            )),
            lobby_fill_enabled: router_lobby_fill_enabled,
        },
    );
    tracing::info!(
        router_lobby_fill_enabled,
        "Router: Lobby-Fill-Konfiguration geladen"
    );
    dl_voice::router::register(router, lane_router.clone(), voice_lane_panel_enabled);
    LaneRouting {
        router_glue,
        lane_router,
    }
}

pub(crate) async fn register_lfg_panel(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    lane_routing: &LaneRouting,
    tempvoice_services: &TempVoiceServices,
    lfg_channels: LfgChannels,
    serversync_services: &ServerSyncServices,
) -> Arc<dl_voice::lfg_panel::LfgPanelInterface> {
    let Shared { central_pool, .. } = shared;
    let voice_lane_panel_enabled = shared.voice_lane_panel_enabled;
    let LaneRouting {
        router_glue,
        lane_router,
    } = lane_routing;
    let TempVoiceServices {
        tempvoice,
        tempvoice_interface,
        ..
    } = tempvoice_services;
    let lfg_cutover_active = tempvoice_services.lfg_cutover_active;
    let LfgChannels {
        lfg_forum_cutover_enabled,
        lfg_panel_channel_id,
        lfg_panel_channel_reason,
        lfg_forum_channel_id,
        lfg_forum_channel_reason,
    } = lfg_channels;
    let ServerSyncServices {
        serversync_concrete,
        ..
    } = serversync_services;
    let router_interface = dl_voice::router::RouterInterface::with_open_panel(
        central_pool.clone(),
        router_glue.clone(),
        voice_lane_panel_enabled,
    );
    router_interface.ensure_panel().await;
    if lfg_forum_cutover_enabled && !lfg_cutover_active {
        let reason = lfg_forum_channel_reason
            .as_deref()
            .unwrap_or("DL_LFG_FORUM_CHANNEL_ID fehlt oder ist ungueltig");
        tracing::warn!(%reason, "LFG-Cutover deaktiviert: ungueltige Forum-Kanal-Konfiguration");
    }
    if lfg_cutover_active && lfg_panel_channel_id.is_none() {
        let reason = lfg_panel_channel_reason
            .as_deref()
            .unwrap_or("DL_LFG_PANEL_CHANNEL_ID fehlt oder ist ungueltig");
        tracing::warn!(%reason, "LFG-Panel deaktiviert: ungueltige Panel-Kanal-Konfiguration");
    }
    let lfg_panel_interface = dl_voice::lfg_panel::LfgPanelInterface::new_with_split_channel_config(
        central_pool.clone(),
        router_glue.clone(),
        lfg_panel_channel_id,
        lfg_panel_channel_reason,
        lfg_forum_channel_id,
        lfg_forum_channel_reason,
        lfg_cutover_active,
    );
    lfg_panel_interface
        .set_lane_spawner(dl_voice::lfg_panel::RouterLfgLaneSpawner::new(
            lane_router.clone(),
        ))
        .await;
    if lfg_cutover_active {
        tempvoice.set_lfg_panel(lfg_panel_interface.clone()).await;
    }
    serversync_concrete
        .set_lfg_panel_interface(lfg_panel_interface.clone())
        .await;
    dl_voice::tempvoice::interface::register(
        router,
        tempvoice.clone(),
        lfg_cutover_active.then_some(lfg_panel_interface.clone()),
        tempvoice_interface.router_lobby_fill_enabled(),
    );
    dl_voice::lfg_panel::register(router, lfg_panel_interface.clone());
    lfg_panel_interface
}

pub(crate) fn register_voice_feedback(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge_memory_store: &Option<dl_community::concierge::ConciergeStore>,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) -> Arc<dl_voice::feedback::VoiceFeedback> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    // Voice-Feedback-DMs (4a-Rest) — Button/Modal brauchen den Router
    let voice_feedback = dl_voice::feedback::VoiceFeedback::new(
        central_pool.clone(),
        Arc::new(VoiceFeedbackGlue {
            inner: dl_voice::glue::FeedbackGlue {
                adapter: adapter.clone(),
            },
            concierge_store: concierge_memory_store.clone(),
            concierge_guild_id: concierge_config.main_guild_id,
        }),
    );
    dl_voice::feedback::register(router, voice_feedback.clone());
    voice_feedback
}

pub(crate) async fn start_voice(
    shared: &Shared,
    voice_state: &VoiceState,
    scrim_recording: &ScrimRecording,
    tempvoice_services: &TempVoiceServices,
    voice_feedback: &Arc<dl_voice::feedback::VoiceFeedback>,
    twitch_invites: &Arc<TwitchInvites>,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    let VoiceState { cache_snapshot, .. } = voice_state;
    let ScrimRecording { scrim_recorder, .. } = scrim_recording;
    let TempVoiceServices {
        voice_pair_guard,
        tempvoice,
        tempvoice_interface,
        ..
    } = tempvoice_services;
    // Rename-Queue (Port rename_manager): zentrale, rate-limit-bewusste
    // Channel-Umbenennung. init() VOR den Voice-Subscribern, damit deren
    // Rename-Wuensche eingereiht statt direkt ausgefuehrt werden; EIN Worker
    // drainiert FIFO mit >=360s Abstand pro Channel.
    dl_voice::rename_queue::init(central_pool.clone());
    let live_dot = dl_voice::live_dot::LiveDot::new(
        adapter.clone(),
        dl_voice::live_dot::LiveDotConfig::new(our_guild_id, operating_value),
    );
    dl_voice::rename_queue::spawn_worker(
        central_pool.clone(),
        Arc::new(dl_voice::glue::RenameExecGlue {
            adapter: adapter.clone(),
            live_dot: Some(live_dot.clone()),
        }),
    );
    dl_voice::live_dot::spawn(live_dot, dispatcher);

    // Voice-Session-Tracker (4a): Subscriber + Wartungs-Loops
    let voice_tracker =
        dl_voice::tracker::VoiceTracker::new(central_pool.clone(), cache_snapshot.clone());
    voice_tracker.set_feedback(voice_feedback.clone()).await;
    voice_tracker
        .set_activity_observer(twitch_invites.clone())
        .await;
    tempvoice.set_voice_tracker(&voice_tracker).await;
    // Voice-Statistik-Befehle (!vstats, !vleaderboard/!vlb/!voicetop):
    // teilen sich den Tracker (Live-Session-Zuschlag) + Cache (Namen,
    // Rollen, Guild-Name). Bewusst ohne Admin-Gate (jeder darf abfragen).
    let voice_stats = dl_voice::stats::VoiceStatsCommands::new(
        central_pool.clone(),
        voice_tracker.clone(),
        cache_snapshot.clone(),
        Some(voice_feedback.clone()),
    );
    dl_voice::stats::spawn_command(voice_stats, dispatcher, adapter.clone());
    dl_voice::tracker::spawn(voice_tracker, dispatcher);
    let _scrim_record_tasks = dl_voice::scrim_record::spawn(scrim_recorder.clone(), dispatcher);

    // Serverweiter Voice-Pair-Guard vor den TempVoice-spezifischen Subscribern.
    dl_voice::voice_pair_guard::spawn(voice_pair_guard.clone(), dispatcher);

    // TempVoice-Engine (4b): Join-to-create + Owner-Lifecycle
    dl_voice::tempvoice::interface::spawn_command(
        tempvoice_interface.clone(),
        dispatcher,
        adapter.clone(),
    );
    dl_voice::tempvoice::engine::spawn(tempvoice.clone(), dispatcher);
}

pub(crate) fn start_ranks_and_dms(
    shared: &Shared,
    voice_state: &VoiceState,
    tempvoice_services: &TempVoiceServices,
    voice_nudge: &VoiceNudgeService,
    voice_feedback: &Arc<dl_voice::feedback::VoiceFeedback>,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let VoiceState {
        voice_pair_store,
        voice_pair_operations,
        ..
    } = voice_state;
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    let VoiceNudgeService { nudge, .. } = voice_nudge;
    let steam_voice_nudge_enabled = voice_nudge.steam_voice_nudge_enabled;
    // Rank-Voice-Manager (4c): Anker + Rang-Rechte auf Comp-Lanes
    let rank_manager = dl_voice::rank::RankVoiceManager::new(
        central_pool.clone(),
        Arc::new(dl_voice::glue::RankGlue {
            adapter: adapter.clone(),
            voice_pair_store: voice_pair_store.clone(),
            voice_pair_operations: voice_pair_operations.clone(),
        }),
        Arc::new({
            let tempvoice = tempvoice.clone();
            move |channel_id| tempvoice.initial_owner_blocking(channel_id)
        }),
    );
    // !rrang-Admin-Gruppe (toggle/anker/vcstatus/debug/aktualisieren/…):
    // Prefix-Listener über denselben Manager (gemeinsamer Anker-State).
    let rank_commands = dl_voice::rank::RankCommands::new(rank_manager.clone());
    dl_voice::rank::spawn(rank_manager, dispatcher);
    dl_voice::rank::spawn_command(rank_commands, dispatcher, adapter.clone());

    // Steam-Link-Nudge (4c): DM nach 30 min Voice am zweiten Tag.
    // Opt-in, damit der automatische DM-Nudge produktiv standardmäßig aus bleibt.
    if steam_voice_nudge_enabled {
        dl_voice::nudge::spawn_restore(nudge.clone());
        dl_voice::nudge::spawn(nudge.clone(), dispatcher);
        // !nudgesend/!t30-Admin-Test: schickt die Nudge-DM an ein Ziel.
        dl_voice::nudge::spawn_command(nudge.clone(), dispatcher, adapter.clone());
    } else {
        tracing::info!(
            "Steam-Link-Voice-Nudge deaktiviert (DL_STEAM_VOICE_NUDGE_ENABLED nicht gesetzt)"
        );
    }
    // Voice-Feedback: Freitext-Antworten auf Feedback-DMs.
    dl_voice::feedback::spawn_dm_responses(voice_feedback.clone(), dispatcher, adapter.clone());
}

pub(crate) async fn start_lanes(
    shared: &Shared,
    voice_state: &VoiceState,
    tempvoice_services: &TempVoiceServices,
    lane_routing: &LaneRouting,
    lfg_panel_interface: &Arc<dl_voice::lfg_panel::LfgPanelInterface>,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let VoiceState { cache_snapshot, .. } = voice_state;
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    let lfg_cutover_active = tempvoice_services.lfg_cutover_active;
    let LaneRouting { lane_router, .. } = lane_routing;
    // Lane-Router (4c-Rest): Join auf den Router-VC einsortieren
    dl_voice::router::spawn(lane_router.clone(), dispatcher);
    if lfg_cutover_active {
        dl_voice::lfg_panel::spawn(lfg_panel_interface.clone(), dispatcher);
    }

    // Adaptive Spezial-Lanes: Anfänger-Routing + Duo + Sortierung
    let adaptive = dl_voice::adaptive::AdaptiveLanes::new(cache_snapshot.clone());
    adaptive.set_tempvoice(tempvoice.clone()).await;
    tempvoice.set_adaptive(adaptive.clone()).await;
    dl_voice::adaptive::spawn(adaptive, dispatcher);

    // Voice-Status-Worker (4c): LiveMatch-Suffixe an Lane-Namen
    let status_worker = dl_voice::status::VoiceStatusWorker::new(
        central_pool.clone(),
        Arc::new(dl_voice::glue::StatusGlue {
            adapter: adapter.clone(),
            tempvoice: Some(tempvoice.clone()),
        }),
    );
    dl_voice::status::spawn(status_worker.clone());
    dl_voice::status::spawn_routing(status_worker.clone(), dispatcher);
    let status_commands = dl_voice::status::StatusCommands::new(status_worker.clone());
    dl_voice::status::spawn_command(status_commands, dispatcher, adapter.clone());
}

pub(crate) fn start_panel_refresh(
    shared: &Shared,
    tempvoice_services: &TempVoiceServices,
    lane_routing: &LaneRouting,
) {
    let Shared { dispatcher, .. } = shared;
    let TempVoiceServices {
        tempvoice_interface,
        ..
    } = tempvoice_services;
    let LaneRouting { lane_router, .. } = lane_routing;
    let mut panel_cache_ready =
        dispatcher.subscribe_gateway(Scope::Feature(FeatureKey::VoiceLanes));
    let tempvoice_interface_ready = tempvoice_interface.clone();
    tokio::spawn(async move {
        wait_for_gateway_cache_ready(&mut panel_cache_ready, 1289721245281292288, "voice_panels")
            .await;
        tempvoice_interface_ready.refresh_all_interfaces().await;
    });
    let _router_outage_recovery =
        lane_router.spawn_outage_recovery(dispatcher, dl_voice::router::ROUTER_GUILD_ID);
}

fn lfg_panel_channel_id_from_env() -> (Option<u64>, Option<String>) {
    lfg_panel_channel_id_from_value(operating_value("DL_LFG_PANEL_CHANNEL_ID").as_deref())
}

fn lfg_forum_channel_id_from_env() -> (Option<u64>, Option<String>) {
    lfg_forum_channel_id_from_value(operating_value("DL_LFG_FORUM_CHANNEL_ID").as_deref())
}

fn lfg_panel_channel_id_from_value(raw: Option<&str>) -> (Option<u64>, Option<String>) {
    lfg_channel_id_from_value("DL_LFG_PANEL_CHANNEL_ID", raw)
}

fn lfg_forum_channel_id_from_value(raw: Option<&str>) -> (Option<u64>, Option<String>) {
    lfg_channel_id_from_value("DL_LFG_FORUM_CHANNEL_ID", raw)
}

fn lfg_channel_id_from_value(name: &str, raw: Option<&str>) -> (Option<u64>, Option<String>) {
    let Some(raw) = raw else {
        return (None, Some(format!("{name} ist nicht gesetzt")));
    };
    let value = raw.trim();
    if value.is_empty() {
        return (None, Some(format!("{name} ist leer")));
    }
    match value.parse::<u64>() {
        Ok(0) => (None, Some(format!("{name} darf nicht 0 sein"))),
        Ok(id) => (
            Some(NonZeroU64::new(id).expect("checked non-zero").get()),
            None,
        ),
        Err(_) => (
            None,
            Some(format!("{name} ist keine gueltige positive Discord-ID")),
        ),
    }
}

fn lfg_cutover_active(lfg_forum_cutover_enabled: bool, lfg_forum_channel_id: Option<u64>) -> bool {
    lfg_forum_cutover_enabled && lfg_forum_channel_id.is_some()
}

async fn wait_for_gateway_cache_ready(
    events: &mut dl_discord::ScopedReceiver<dl_discord::GatewayEvent>,
    guild_id: u64,
    label: &'static str,
) {
    loop {
        match events.recv().await {
            Ok(dl_discord::GatewayEvent::CacheReady { guild_ids }) => {
                if guild_ids.contains(&guild_id) {
                    tracing::info!(label, guild_id, "Gateway-Cache bereit");
                    return;
                }
            }
            Ok(
                dl_discord::GatewayEvent::Ready { .. }
                | dl_discord::GatewayEvent::GuildReloaded { .. },
            ) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

// ── Voice-DM-Anbindung mit Concierge-Gedächtnis ───────────────────────────

async fn record_concierge_system_dm(
    store: &Option<dl_community::concierge::ConciergeStore>,
    guild_id: u64,
    user_id: u64,
    marker: &str,
) {
    if let Some(store) = store {
        if let Err(err) = store.record_system_dm(user_id, guild_id, marker).await {
            tracing::warn!(%err, user_id, "Concierge: System-DM-Marker konnte nicht gespeichert werden");
        }
    }
}

pub struct VoiceNudgeGlue {
    pub inner: dl_voice::glue::NudgeGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::nudge::NudgePort for VoiceNudgeGlue {
    async fn is_in_voice(&self, guild_id: u64, user_id: u64) -> bool {
        dl_voice::nudge::NudgePort::is_in_voice(&self.inner, guild_id, user_id).await
    }

    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
        dl_voice::nudge::NudgePort::member_role_ids(&self.inner, guild_id, user_id).await
    }

    async fn send_dm(
        &self,
        user_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<dl_voice::nudge::NudgeDmOutcome, String> {
        let outcome =
            dl_voice::nudge::NudgePort::send_dm(&self.inner, user_id, embeds, components).await?;
        if matches!(outcome, dl_voice::nudge::NudgeDmOutcome::Sent { .. }) {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::STEAM_NUDGE_MEMORY_MARKER,
            )
            .await;
        }
        Ok(outcome)
    }

    async fn send_log(&self, text: String) {
        dl_voice::nudge::NudgePort::send_log(&self.inner, text).await;
    }

    async fn fetch_steam_link_url(&self, user_id: u64) -> Option<String> {
        dl_voice::nudge::NudgePort::fetch_steam_link_url(&self.inner, user_id).await
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) {
        dl_voice::nudge::NudgePort::delete_message(&self.inner, channel_id, message_id).await;
    }

    async fn refresh_dm(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<bool, String> {
        dl_voice::nudge::NudgePort::refresh_dm(
            &self.inner,
            channel_id,
            message_id,
            embeds,
            components,
        )
        .await
    }
}

pub struct VoiceFeedbackGlue {
    pub inner: dl_voice::glue::FeedbackGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::feedback::FeedbackPort for VoiceFeedbackGlue {
    async fn send_feedback_dm(&self, user_id: u64, text: String) -> (String, Option<u64>) {
        let sent =
            dl_voice::feedback::FeedbackPort::send_feedback_dm(&self.inner, user_id, text).await;
        if sent.0 == "sent" {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::VOICE_FEEDBACK_MEMORY_MARKER,
            )
            .await;
        }
        sent
    }

    async fn forward_to_owner(&self, owner_id: u64, text: String) {
        dl_voice::feedback::FeedbackPort::forward_to_owner(&self.inner, owner_id, text).await;
    }

    async fn delete_feedback_prompt(&self, user_id: u64, message_id: u64) {
        dl_voice::feedback::FeedbackPort::delete_feedback_prompt(&self.inner, user_id, message_id)
            .await;
    }

    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String> {
        dl_voice::feedback::FeedbackPort::display_name(&self.inner, guild_id, user_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::lfg_cutover_active;
    use super::lfg_forum_channel_id_from_value;
    use super::lfg_panel_channel_id_from_value;
    use crate::wiring::activity::legacy_lfg_responder_enabled;

    #[test]
    fn lfg_panel_channel_id_parst_nur_positive_nonzero_ids() {
        assert_eq!(
            lfg_panel_channel_id_from_value(Some("12345")),
            (Some(12345), None)
        );

        for raw in [None, Some(""), Some("0"), Some("abc")] {
            let (channel_id, reason) = lfg_panel_channel_id_from_value(raw);
            assert_eq!(channel_id, None);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("DL_LFG_PANEL_CHANNEL_ID")),
                "reason fehlt fuer {raw:?}: {reason:?}"
            );
        }
    }

    #[test]
    fn lfg_forum_channel_id_parst_nur_positive_nonzero_ids() {
        assert_eq!(
            lfg_forum_channel_id_from_value(Some("54321")),
            (Some(54321), None)
        );

        for raw in [None, Some(""), Some("0"), Some("abc")] {
            let (channel_id, reason) = lfg_forum_channel_id_from_value(raw);
            assert_eq!(channel_id, None);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("DL_LFG_FORUM_CHANNEL_ID")),
                "reason fehlt fuer {raw:?}: {reason:?}"
            );
        }
    }

    #[test]
    fn forum_cutover_haengt_an_forum_id_nicht_an_panel_id() {
        assert!(legacy_lfg_responder_enabled(lfg_cutover_active(
            false,
            Some(123)
        )));
        assert!(legacy_lfg_responder_enabled(lfg_cutover_active(true, None)));
        assert!(!legacy_lfg_responder_enabled(lfg_cutover_active(
            true,
            Some(123)
        )));
    }
}
