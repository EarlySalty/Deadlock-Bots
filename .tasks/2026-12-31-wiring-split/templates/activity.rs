//@imports
//@step2
pub(crate) fn build_analyzer(shared: &Shared) -> Arc<dl_activity::analyzer::ActivityAnalyzer> {
//@bind Shared shared
//@tail activity
}

pub(crate) fn start_survey_pulse(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    Option<tokio::task::JoinHandle<()>>,
)> {
//@bind Shared shared
//@block survey_pulse
    Ok((_outbox_dispatcher, _survey_pulse))
}

pub(crate) fn start_player_search(shared: &Shared) {
//@bind Shared shared
//@block finder
}

pub(crate) fn start_analyzer(activity: &Arc<dl_activity::analyzer::ActivityAnalyzer>) {
//@block activity_start
}

pub(crate) fn start_member_tracking(shared: &Shared) {
//@bind Shared shared
//@block members
}

pub(crate) fn start_journey_events(shared: &Shared) {
//@bind Shared shared
//@block journey_events
}

pub(crate) async fn start_statistics(
    shared: &Shared,
    tag_service: &Arc<dl_community::tags::TagService>,
) {
//@bind Shared shared
//@block statistics
}

pub(crate) fn start_lfg_responder(shared: &Shared, lfg_cutover_active: bool) {
//@bind Shared shared
//@block lfg_responder
}
//@end
//@items
//@tests
