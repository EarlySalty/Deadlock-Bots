//@imports
//@step2
pub(crate) struct ModerationSetup {
    moderation_channel_id: u64,
    moderation_scan_channel_ids: Vec<u64>,
    moderation_text_analyze_client: Option<Arc<dyn dl_ai::TextGenerator>>,
    moderation_text_analyze_model: String,
    moderation_image_analyze_client: Option<(Arc<dyn dl_ai::VisionGenerator>, String)>,
    moderation_verify_vision_client: Option<(Arc<dyn dl_ai::VisionGenerator>, String)>,
    moderation_verify_text_client: Option<Arc<dyn dl_ai::TextGenerator>>,
    moderation_enforce: bool,
    behavior_detector: Arc<dl_moderation::behavior_detector::BehaviorDetector>,
}

pub(crate) fn register_scam_revoke(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    twitch_client: &Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
) {
//@bind Shared shared
//@block scam_revoke
}

pub(crate) async fn prepare(shared: &Shared) -> ModerationSetup {
//@bind Shared shared
//@block moderation_prepare
    ModerationSetup {
        moderation_channel_id,
        moderation_scan_channel_ids,
        moderation_text_analyze_client,
        moderation_text_analyze_model,
        moderation_image_analyze_client,
        moderation_verify_vision_client,
        moderation_verify_text_client,
        moderation_enforce,
        behavior_detector,
    }
}

pub(crate) fn register_moderator(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    moderation_setup: &ModerationSetup,
    tag_service: &Arc<dl_community::tags::TagService>,
) -> Option<Arc<dl_moderation::ModerationSystem>> {
//@bind Shared shared
//@bind ModerationSetup moderation_setup
//@block moderator
    moderator
}

pub(crate) async fn start(
    shared: &Shared,
    moderator: &Option<Arc<dl_moderation::ModerationSystem>>,
) {
//@bind Shared shared
//@block moderation_start
}
//@end
//@items
//@tests
