//@imports
//@step2
pub(crate) struct Coaching<'a> {
    coaching_website: Option<Arc<dl_community::coaching::WebsiteClient>>,
    coaching_options: &'a dl_core::runtime_config::CommunityOptions,
    coaching_future_only: bool,
    coaching_requests: Arc<dl_community::coaching_requests::CoachingRequests>,
}

pub(crate) fn build_scrim_signup(
    shared: &Shared,
    reaction_role_port: Arc<dyn dl_community::reaction_roles::ReactionRolePort>,
) -> Arc<dl_community::scrim_signup::ScrimSignup> {
//@bind Shared shared
//@tail scrim_signup
}

pub(crate) fn register_tournaments(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) -> Arc<turnierglue::TurnierProposalService> {
//@bind Shared shared
//@block tournaments
    turnier_proposals
}

pub(crate) fn register_scrims(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    scrim_signup: Arc<dl_community::scrim_signup::ScrimSignup>,
) -> scrim_adapter::ScrimRuntimeGate {
//@bind Shared shared
//@block scrims
    scrim_runtime_gate
}

pub(crate) fn build_concierge_config(
    shared: &Shared,
    router_lobby_fill_enabled: bool,
) -> (
    dl_community::concierge::ConciergeConfig,
    Option<dl_community::concierge::ConciergeStore>,
) {
//@bind Shared shared
//@block concierge_config
    (concierge_config, concierge_memory_store)
}

pub(crate) async fn register_coaching<'a>(
    shared: &'a Shared,
    router: &mut dl_discord::InteractionRouter,
) -> anyhow::Result<Coaching<'a>> {
//@bind Shared shared
//@block coaching
    Ok(Coaching {
        coaching_website,
        coaching_options,
        coaching_future_only,
        coaching_requests,
    })
}

pub(crate) fn register_concierge(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &BrainAnswers,
    concierge_config: &dl_community::concierge::ConciergeConfig,
    concierge_twitch_link: impl dl_community::concierge_community::TwitchLinkSource + 'static,
) -> Arc<dl_community::concierge::Concierge> {
//@bind Shared shared
//@bind brain::BrainAnswers brain_answers
//@block concierge
    concierge
}

pub(crate) async fn prepare_concierge(
    shared: &Shared,
    concierge: &Arc<dl_community::concierge::Concierge>,
) -> anyhow::Result<()> {
//@bind Shared shared
//@block concierge_panels
    Ok(())
}

pub(crate) fn build_scrim_lagebild() -> (bool, Option<Arc<dyn dl_ai::ChatProvider>>) {
//@block lagebild
    (scrim_lagebild_enabled, scrim_lagebild_ai)
}

pub(crate) async fn mount_broker_routes(
    shared: &Shared,
    mut broker_app: axum::Router,
    scrim_lagebild_enabled: bool,
    scrim_lagebild_ai: &Option<Arc<dyn dl_ai::ChatProvider>>,
    lagebild_token: String,
    broker_addr: &str,
    broker_token: &str,
) -> axum::Router {
//@bind Shared shared
//@block module_routes
    broker_app
}

pub(crate) fn start_scrim_matches(
    shared: &Shared,
    tempvoice_services: &TempVoiceServices,
    scrim_runtime_gate: scrim_adapter::ScrimRuntimeGate,
    scrim_lagebild_enabled: bool,
    scrim_lagebild_ai: Option<Arc<dyn dl_ai::ChatProvider>>,
) -> tokio::task::JoinHandle<()> {
//@bind Shared shared
//@bind voice::TempVoiceServices tempvoice_services
//@tail scrim_matches
}

pub(crate) fn start_coaching_sync(
    shared: &Shared,
    coaching: &Coaching<'_>,
    coaching_wake: &Arc<tokio::sync::Notify>,
) {
//@bind Shared shared
//@bind Coaching coaching
//@block coaching_sync
}

pub(crate) fn start_concierge(
    shared: &Shared,
    concierge: &Arc<dl_community::concierge::Concierge>,
    brain_answers: &BrainAnswers,
) {
//@bind Shared shared
//@bind brain::BrainAnswers brain_answers
//@block concierge_start
}

pub(crate) fn start_build_publisher(shared: &Shared) {
//@bind Shared shared
//@block build_publisher
}

pub(crate) fn start_coaching_requests(shared: &Shared, coaching: &Coaching<'_>) {
//@bind Shared shared
//@bind Coaching coaching
//@block coaching_requests
}
//@end
//@items
//@tests
