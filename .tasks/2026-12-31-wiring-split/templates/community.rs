//@imports
//@step2
pub(crate) struct CommunityServices {
    feedback_hub: Arc<dl_community::feedback_hub::FeedbackHub>,
    streamer_suggestions: Arc<dl_community::streamer_suggest::StreamerSuggestions>,
    leave_survey: Arc<dl_community::leave_survey::LeaveSurvey>,
    retention_port: Arc<dyn dl_community::retention::RetentionPort>,
}

pub(crate) fn build_reaction_roles(
    shared: &Shared,
) -> (
    Arc<dl_community::reaction_roles::ReactionRoleService>,
    Arc<dyn dl_community::reaction_roles::ReactionRolePort>,
) {
//@bind Shared shared
//@block reaction_roles
    (reaction_roles, reaction_role_port)
}

pub(crate) fn register_tags(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) -> Arc<dl_community::tags::TagService> {
//@bind Shared shared
//@block tags
    tag_service
}

pub(crate) async fn register_team_applications(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) {
//@bind Shared shared
//@block team_applications
}

pub(crate) fn register_faq(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &BrainAnswers,
) -> Arc<dl_community::faq::FaqChat> {
//@bind Shared shared
//@bind brain::BrainAnswers brain_answers
//@block faq
    faq
}

pub(crate) fn register_privacy(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge: &Arc<dl_community::concierge::Concierge>,
    twitch_services: &TwitchServices,
) -> Option<Arc<dl_community::scout_privacy::ReceiptKeys>> {
//@bind Shared shared
//@bind steam::TwitchServices twitch_services
//@block privacy
    scout_receipt_keys
}

pub(crate) fn register_feedback(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    twitch_services: &TwitchServices,
) -> CommunityServices {
//@bind Shared shared
//@bind steam::TwitchServices twitch_services
//@block feedback
    CommunityServices {
        feedback_hub,
        streamer_suggestions,
        leave_survey,
        retention_port,
    }
}

pub(crate) async fn start_tags(
    tag_service: &Arc<dl_community::tags::TagService>,
    tempvoice_services: &TempVoiceServices,
) {
//@bind voice::TempVoiceServices tempvoice_services
//@block tags_start
}

pub(crate) fn start_website_invites(shared: &Shared) {
//@bind Shared shared
//@block website_invites
}

pub(crate) fn start_retentions(shared: &Shared) {
//@bind Shared shared
//@block retentions
}

pub(crate) fn start_community(
    shared: &Shared,
    community_services: &CommunityServices,
    twitch_services: &TwitchServices,
    scout_receipt_keys: &Option<Arc<dl_community::scout_privacy::ReceiptKeys>>,
    faq: &Arc<dl_community::faq::FaqChat>,
    brain_answers: &BrainAnswers,
) {
//@bind Shared shared
//@bind CommunityServices community_services
//@bind steam::TwitchServices twitch_services
//@bind brain::BrainAnswers brain_answers
//@block community_start
}

pub(crate) fn start_invite_lounge(
    shared: &Shared,
    steam_client: &Arc<dl_bridges::steam::SteamBotClient>,
    brain_answers: &BrainAnswers,
) {
//@bind Shared shared
//@bind brain::BrainAnswers brain_answers
//@block invite_lounge
}

pub(crate) fn start_feedback_hub(shared: &Shared, community_services: &CommunityServices) {
//@bind Shared shared
//@bind CommunityServices community_services
//@block feedback_hub
}

pub(crate) fn start_reaction_backfill(
    reaction_roles: &Arc<dl_community::reaction_roles::ReactionRoleService>,
) {
//@block reaction_backfill
}
//@end
//@items
//@tests
