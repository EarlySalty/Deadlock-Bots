//@imports
//@step2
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
//@bind Shared shared
//@block nudge
    VoiceNudgeService {
        steam_voice_nudge_enabled,
        nudge,
    }
}

pub(crate) fn build_voice_state(shared: &Shared, twitch_services: &TwitchServices) -> VoiceState {
//@bind Shared shared
//@bind steam::TwitchServices twitch_services
//@block voice_state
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
//@bind Shared shared
//@bind VoiceState voice_state
//@block recording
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
//@bind Shared shared
//@bind VoiceState voice_state
//@block tempvoice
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
//@bind Shared shared
//@bind TempVoiceServices tempvoice_services
//@block lane_router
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
//@bind Shared shared
//@bind LaneRouting lane_routing
//@bind TempVoiceServices tempvoice_services
//@move LfgChannels lfg_channels lfg_forum_cutover_enabled,lfg_panel_channel_id,lfg_panel_channel_reason,lfg_forum_channel_id,lfg_forum_channel_reason
//@bind mod::ServerSyncServices serversync_services
//@block lfg_panel
    lfg_panel_interface
}

pub(crate) fn register_voice_feedback(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge_memory_store: &Option<dl_community::concierge::ConciergeStore>,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) -> Arc<dl_voice::feedback::VoiceFeedback> {
//@bind Shared shared
//@block voice_feedback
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
//@bind Shared shared
//@bind VoiceState voice_state
//@bind ScrimRecording scrim_recording
//@bind TempVoiceServices tempvoice_services
//@block voice_start
}

pub(crate) fn start_ranks_and_dms(
    shared: &Shared,
    voice_state: &VoiceState,
    tempvoice_services: &TempVoiceServices,
    voice_nudge: &VoiceNudgeService,
    voice_feedback: &Arc<dl_voice::feedback::VoiceFeedback>,
) {
//@bind Shared shared
//@bind VoiceState voice_state
//@bind TempVoiceServices tempvoice_services
//@bind VoiceNudgeService voice_nudge
//@block ranks
}

pub(crate) async fn start_lanes(
    shared: &Shared,
    voice_state: &VoiceState,
    tempvoice_services: &TempVoiceServices,
    lane_routing: &LaneRouting,
    lfg_panel_interface: &Arc<dl_voice::lfg_panel::LfgPanelInterface>,
) {
//@bind Shared shared
//@bind VoiceState voice_state
//@bind TempVoiceServices tempvoice_services
//@bind LaneRouting lane_routing
//@block lanes
}

pub(crate) fn start_panel_refresh(
    shared: &Shared,
    tempvoice_services: &TempVoiceServices,
    lane_routing: &LaneRouting,
) {
//@bind Shared shared
//@bind TempVoiceServices tempvoice_services
//@bind LaneRouting lane_routing
//@block panel_refresh
}
//@end
//@items
//@tests
