//@modbrain
mod conversation;
mod direct;
mod handler;
mod reply;

//@imports
//@step2
pub(crate) struct BrainAnswers {
    pub(crate) brain_privacy_gate: Arc<dyn dl_community::brain_privacy::BrainPrivacyGate>,
    pub(crate) brain_privacy_budget: std::time::Duration,
    pub(crate) community_brain: Arc<dyn dl_brain::AiAnswerer>,
    pub(crate) brain_reply_owners: Arc<dl_community::brain_reply_owner::BrainReplyOwners>,
    pub(crate) brain_privacy_notices: Arc<dl_community::brain_privacy::PrivacyNotices>,
    pub(crate) asker_scope: asker_scope::AskerScopeLimits,
    pub(crate) brain_daily_limit: Arc<dl_community::brain_daily_limit::BrainDailyLimit>,
}

pub(crate) struct BrainResponders {
    passive_help_responder: Option<Arc<dl_community::passive_help::PassiveHelpResponder>>,
    voice_hint_responder: Arc<dl_community::voice_change_hint::VoiceChangeHintResponder>,
}

pub(crate) fn start_transparency(
    adapter: &Arc<DiscordAdapter>,
) -> (
    dl_ai::TransparencyConfig,
    Option<dl_ai::TransparencyLog>,
) {
//@block transparency
    (transparency_config, _transparency_log)
}

pub(crate) fn log_ai_inventory(
    transparency_config: &dl_ai::TransparencyConfig,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) {
//@block ai_inventory
}

pub(crate) fn build_answers(shared: &Shared) -> BrainAnswers {
//@bind Shared shared
//@block brain_answers
    BrainAnswers {
        brain_privacy_gate,
        brain_privacy_budget,
        community_brain,
        brain_reply_owners,
        brain_privacy_notices,
        asker_scope,
        brain_daily_limit,
    }
}

pub(crate) fn register_command(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &BrainAnswers,
    dev_access: &Option<Arc<DevAccess>>,
) -> anyhow::Result<Option<Arc<BrainHandler>>> {
//@bind Shared shared
//@bind BrainAnswers brain_answers
//@block brain_command
    Ok(brain_handler)
}

pub(crate) fn install_reply_owners(
    shared: &Shared,
    brain_answers: &BrainAnswers,
    faq: &Arc<dl_community::faq::FaqChat>,
    concierge: &Arc<dl_community::concierge::Concierge>,
    brain_handler: &Option<Arc<BrainHandler>>,
) -> anyhow::Result<BrainResponders> {
//@bind Shared shared
//@bind BrainAnswers brain_answers
//@block reply_owners
    Ok(BrainResponders {
        passive_help_responder,
        voice_hint_responder,
    })
}

pub(crate) fn start_command(shared: &Shared, brain_handler: &Option<Arc<BrainHandler>>) {
//@bind Shared shared
//@block brain_start
}

pub(crate) fn start_passive_help(shared: &Shared, brain_responders: &BrainResponders) {
//@bind Shared shared
//@bind BrainResponders brain_responders
//@block passive_help
}

pub(crate) fn start_voice_change_hint(shared: &Shared, brain_responders: &BrainResponders) {
//@bind Shared shared
//@bind BrainResponders brain_responders
//@block voice_hint
}
//@end
//@items
//@tests
