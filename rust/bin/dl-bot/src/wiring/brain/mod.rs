#[path = "../../brain_followup.rs"]
mod brain_followup;
mod conversation;
mod direct;
mod handler;
mod reply;

use super::brain_answer_timeout;
use super::strip_mentions;
use super::Shared;
use crate::aiglue;
use crate::asker_scope;
use crate::brain_emoji_sync;
use crate::brain_names;
use crate::dev_access::DevAccess;
use crate::onboardglue;
use anyhow::Context;
use conversation::BRAIN_CONVERSATION_TTL;
use direct::MemberReadableChannels;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::DiscordAdapter;
use dl_discord::{FeatureKey, Scope};
use handler::brain_command_spec;
#[cfg(test)]
use handler::parse_brain_channel_allowlist;
use handler::spawn_brain_command;
use handler::BrainHandler;
use handler::MentionOwner;
#[cfg(test)]
use std::collections::HashSet;
use std::sync::Arc;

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
) -> (dl_ai::TransparencyConfig, Option<dl_ai::TransparencyLog>) {
    // KI-Transparenz-Log: jede Modellantwort wird im Transparenz-Kanal mitlesbar.
    // Die Senke wird bei jedem chat()-Aufruf neu aufgeloest, deshalb ist es
    // ungefaehrlich, sie hier vor dem Bau der Provider zu registrieren.
    let transparency_config = dl_ai::TransparencyConfig::from_env(operating_value);
    let _transparency_log = transparency_config.enabled.then(|| {
        let log = dl_ai::TransparencyLog::spawn(
            Arc::new(aiglue::DiscordTransparencyMessenger {
                adapter: adapter.clone(),
            }),
            transparency_config.clone(),
        );
        dl_ai::set_transparency_sink(log.sink());
        log
    });
    (transparency_config, _transparency_log)
}

pub(crate) fn log_ai_inventory(
    transparency_config: &dl_ai::TransparencyConfig,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) {
    // Startinventar: nach dem Hochfahren steht im Journal, welcher Anbieter
    // welchen KI-Pfad bedient und welcher Pfad still ohne Modell weiterlaeuft.
    aiglue::log_ai_startup_inventory(
        &dl_ai::LlmProviderConfig::from_env(operating_value),
        operating_value,
        transparency_config,
        concierge_config,
    );
}

pub(crate) fn build_answers(shared: &Shared) -> BrainAnswers {
    let Shared {
        adapter,
        central_pool,
        operating,
        ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    let brain_privacy_gate: Arc<dyn dl_community::brain_privacy::BrainPrivacyGate> = Arc::new(
        dl_community::brain_privacy::PgBrainPrivacyGate::new(central_pool.clone()),
    );
    let brain_privacy_budget =
        dl_community::brain_privacy::privacy_check_budget(&operating.runtime.ai);
    let community_brain = dl_community::brain_privacy::PrivacyGatedAnswerer::wrap(
        community_brain_for_answers(&operating.runtime.ai, || {
            dl_core::runtime_config::secret_value("DISCORD_BRAIN_CLIENT_TOKEN")
        }),
        brain_privacy_gate.clone(),
        brain_privacy_budget,
    );

    let brain_reply_owners = dl_community::brain_reply_owner::BrainReplyOwners::new();
    let brain_privacy_notices = Arc::new(
        dl_community::brain_privacy::PrivacyNotices::from_options(&operating.runtime.ai),
    );
    let asker_scope = asker_scope::AskerScopeLimits::from_options(&operating.runtime.ai);
    let brain_daily_limit = Arc::new(
        dl_community::brain_daily_limit::BrainDailyLimit::from_options(
            &operating.runtime.ai,
            Arc::new(dl_community::brain_daily_limit::PgDailyUseCounter::new(
                central_pool.clone(),
            )),
            Arc::new(asker_scope::MemberRoles::new(
                adapter.clone(),
                asker_scope,
                our_guild_id,
            )),
        ),
    );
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
    let Shared {
        adapter,
        central_pool,
        operating,
        ..
    } = shared;
    let BrainAnswers {
        brain_privacy_gate,
        brain_reply_owners,
        brain_privacy_notices,
        brain_daily_limit,
        ..
    } = brain_answers;
    let brain_privacy_budget = brain_answers.brain_privacy_budget;
    let asker_scope = brain_answers.asker_scope;
    let brain_handler = {
        let options = &operating.runtime.ai;
        let enabled = options.brain_command_enabled.unwrap_or(false);
        if !enabled {
            tracing::info!("Direkte Discord-Brain-Antworten deaktiviert");
            None
        } else {
            let answerer = dl_community::brain_privacy::PrivacyGatedAnswerer::wrap(
                discord_brain_answerer(
                    options,
                    dl_core::runtime_config::secret_value("DISCORD_BRAIN_CLIENT_TOKEN"),
                )?,
                brain_privacy_gate.clone(),
                brain_privacy_budget,
            );
            tracing::info!("Direkte Discord-Brain-Antworten angeschlossen");
            let emoji_index = Arc::new(brain_names::BrainEmojiIndex::default());
            brain_emoji_sync::spawn(emoji_index.clone(), adapter.clone(), central_pool.clone());
            Some(Arc::new(BrainHandler {
                adapter: adapter.clone(),
                config: Arc::new(dl_brain::BrainConfig {
                    max_question_len: options.brain_max_question_len.unwrap_or(300),
                }),
                daily_limit: brain_daily_limit.clone(),
                privacy_gate: brain_privacy_gate.clone(),
                privacy_budget: brain_privacy_budget,
                followup_budget: followup_budget(options),
                privacy_notices: brain_privacy_notices.clone(),
                answer_timeout: brain_answer_timeout(options),
                answerer,
                followup_classifier: followup_classifier(followup_budget(options), operating_value),
                channel_allowlist: None,
                all_guild_channels: false,
                emoji_index,
                guide_pending: Default::default(),
                conversations: Default::default(),
                followup_decisions: Default::default(),
                reply_owners: brain_reply_owners.clone(),
                asker_scope,
                dev_access: dev_access.clone(),
            }))
        }
    };
    if let Some(handler) = &brain_handler {
        router.on_command_with_defer(
            "brain",
            Scope::Feature(FeatureKey::Brain),
            brain_command_spec(handler.config.max_question_len),
            dl_discord::ImmediateDefer::Public,
            handler.clone(),
        );
    }
    Ok(brain_handler)
}

pub(crate) fn install_reply_owners(
    shared: &Shared,
    brain_answers: &BrainAnswers,
    faq: &Arc<dl_community::faq::FaqChat>,
    concierge: &Arc<dl_community::concierge::Concierge>,
    brain_handler: &Option<Arc<BrainHandler>>,
) -> anyhow::Result<BrainResponders> {
    let Shared {
        adapter, operating, ..
    } = shared;
    let BrainAnswers {
        community_brain,
        brain_reply_owners,
        ..
    } = brain_answers;
    let asker_scope = brain_answers.asker_scope;
    let passive_help_responder = operating_value("DL_BRAIN_HELP_CHANNEL_ID")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|id| *id > 0)
        .map(|channel_id| {
            Arc::new(dl_community::passive_help::PassiveHelpResponder::new(
                channel_id,
                operating_value("COMMAND_PREFIX").unwrap_or_else(|| "!".to_string()),
                community_brain.clone(),
                adapter.clone(),
                Arc::new(MemberReadableChannels {
                    adapter: adapter.clone(),
                    asker_scope,
                }),
                std::time::Duration::from_secs(operating.concierge.timeout_seconds),
                brain_reply_owners.clone(),
            ))
        });
    let voice_hint_responder = Arc::new(
        dl_community::voice_change_hint::VoiceChangeHintResponder::new(
            dl_community::voice_change_hint::enabled_from_lookup(operating_value),
            community_brain.clone(),
            adapter.clone(),
            brain_reply_owners.clone(),
        ),
    );
    {
        let mut owners: Vec<Arc<dyn dl_community::brain_reply_owner::BrainMessageOwner>> = vec![
            Arc::new(dl_community::invite_lounge::InviteLoungeOwner::new(
                onboardglue::MAIN_GUILD_ID,
            )),
            faq.clone(),
            concierge.clone(),
            voice_hint_responder.owner(),
        ];
        owners.extend(brain_handler.as_ref().map(|handler| {
            MentionOwner::new(handler)
                as Arc<dyn dl_community::brain_reply_owner::BrainMessageOwner>
        }));
        owners.extend(
            passive_help_responder
                .as_ref()
                .map(|responder| responder.owner()),
        );
        brain_reply_owners
            .install(owners)
            .map_err(anyhow::Error::msg)
            .context("Brain-Antwortzuständigkeit festlegen")?;
    }
    Ok(BrainResponders {
        passive_help_responder,
        voice_hint_responder,
    })
}

pub(crate) fn start_command(shared: &Shared, brain_handler: &Option<Arc<BrainHandler>>) {
    let Shared { dispatcher, .. } = shared;
    if let Some(brain_handler) = brain_handler {
        spawn_brain_command(brain_handler.clone(), dispatcher);
    }
}

pub(crate) fn start_passive_help(shared: &Shared, brain_responders: &BrainResponders) {
    let Shared { dispatcher, .. } = shared;
    let BrainResponders {
        passive_help_responder,
        ..
    } = brain_responders;
    if let Some(responder) = passive_help_responder.clone() {
        let _passive_help = dl_community::passive_help::spawn(responder, dispatcher);
        tracing::info!("Automatische Brain-Hilfe in der Mitspieler-Suche aktiviert");
    } else {
        tracing::info!("Automatische Brain-Hilfe inaktiv: Zielkanal fehlt");
    }
}

pub(crate) fn start_voice_change_hint(shared: &Shared, brain_responders: &BrainResponders) {
    let Shared { dispatcher, .. } = shared;
    let BrainResponders {
        voice_hint_responder,
        ..
    } = brain_responders;
    let _voice_change_hint_responder =
        dl_community::voice_change_hint::spawn(voice_hint_responder.clone(), dispatcher);
}

fn followup_classifier(
    budget: std::time::Duration,
    lookup: impl Fn(&str) -> Option<String> + Copy,
) -> Option<Arc<dyn dl_ai::TextGenerator>> {
    let use_case = dl_ai::LlmUseCase::BrainFollowupAddressee;
    let config = match dl_ai::LlmProviderConfig::from_env(lookup) {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(
                use_case = use_case.as_str(),
                %error,
                "LLM-Anbieterkonfiguration abgelehnt — Feature laeuft ohne KI"
            );
            return None;
        }
    };
    let provider = config.build_gateway_provider_within(use_case, budget, lookup);
    tracing::info!(
        use_case = use_case.as_str(),
        budget_ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX),
        "LLM ueber den geprueften Anbieterweg verdrahtet"
    );
    Some(dl_ai::ChatTextGenerator::new_json(provider, use_case) as Arc<dyn dl_ai::TextGenerator>)
}

#[cfg(test)]
fn brain_channel_allowlist_from_value(raw: Option<&str>) -> Option<HashSet<u64>> {
    raw.and_then(parse_brain_channel_allowlist)
}

fn followup_budget(options: &dl_core::runtime_config::AiOptions) -> std::time::Duration {
    std::time::Duration::from_millis(
        options
            .brain_followup_check_timeout_ms
            .unwrap_or(dl_core::runtime_config::BRAIN_FOLLOWUP_CHECK_DEFAULT_TIMEOUT_MS),
    )
}

fn discord_brain_answerer(
    options: &dl_core::runtime_config::AiOptions,
    token: Option<String>,
) -> anyhow::Result<Arc<dyn dl_brain::AiAnswerer>> {
    let endpoint = options
        .brain_api_endpoint
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Brain-Endpunkt für direkte Discord-Antworten fehlt"))?;
    let token = token
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("Eigener Discord-Brain-Zugang fehlt"))?;
    Ok(Arc::new(
        dl_brain::brain_api::BrainApiAnswerer::new(
            endpoint,
            &token,
            brain_answer_timeout(options),
            "dl-bot-discord".into(),
            std::collections::BTreeSet::from(["bot.public".into()]),
        )?
        .with_image_limits(brain_image_limits(options)?)?
        .with_voice(brain_voice_switch(options)),
    ))
}

fn brain_voice_switch(options: &dl_core::runtime_config::AiOptions) -> dl_brain::VoiceSwitch {
    dl_brain::VoiceSwitch::new(
        options.brain_voice.unwrap_or(false),
        options.brain_voice_channels.iter().flatten().copied(),
        options.brain_serious_channels.iter().flatten().copied(),
    )
}

const _: () = {
    use dl_core::runtime_config as rc;
    assert!(*rc::BRAIN_IMAGE_MAX_COUNT_RANGE.start() == *dl_brain::IMAGE_COUNT_RANGE.start());
    assert!(*rc::BRAIN_IMAGE_MAX_COUNT_RANGE.end() == *dl_brain::IMAGE_COUNT_RANGE.end());
    assert!(*rc::BRAIN_IMAGE_MAX_DOWNLOAD_BYTES_RANGE.start() == dl_brain::DOWNLOAD_BYTES_MIN);
    assert!(*rc::BRAIN_IMAGE_MAX_EDGE_RANGE.start() == *dl_brain::EDGE_RANGE.start() as u64);
    assert!(*rc::BRAIN_IMAGE_MAX_EDGE_RANGE.end() == *dl_brain::EDGE_RANGE.end() as u64);
    assert!(
        *rc::BRAIN_IMAGE_JPEG_QUALITY_RANGE.start() == *dl_brain::JPEG_QUALITY_RANGE.start() as u64
    );
    assert!(
        *rc::BRAIN_IMAGE_JPEG_QUALITY_RANGE.end() == *dl_brain::JPEG_QUALITY_RANGE.end() as u64
    );
};

fn brain_image_limits(
    options: &dl_core::runtime_config::AiOptions,
) -> anyhow::Result<dl_brain::ImageLimits> {
    let defaults = dl_brain::ImageLimits::default();
    Ok(dl_brain::ImageLimits {
        max_images: options.brain_image_max_count.unwrap_or(defaults.max_images),
        max_download_bytes: options
            .brain_image_max_download_bytes
            .unwrap_or(defaults.max_download_bytes),
        max_edge: options
            .brain_image_max_edge
            .map(u32::try_from)
            .transpose()?
            .unwrap_or(defaults.max_edge),
        jpeg_quality: options
            .brain_image_jpeg_quality
            .map(u8::try_from)
            .transpose()?
            .unwrap_or(defaults.jpeg_quality),
        followup_ttl: options
            .brain_image_followup_seconds
            .map(std::time::Duration::from_secs)
            .unwrap_or(defaults.followup_ttl),
    })
}

struct UnavailableCommunityBrain {
    voice: dl_brain::VoiceSwitch,
}

#[async_trait::async_trait]
impl dl_brain::AiAnswerer for UnavailableCommunityBrain {
    fn voice_active(&self, channel_id: u64) -> bool {
        self.voice.active(channel_id)
    }

    async fn answer(&self, _: &str) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
        Err(dl_brain::BrainError::Backend(
            "Brain-Antworten gerade nicht verfügbar".into(),
        ))
    }
}

fn community_brain_answerer(
    options: &dl_core::runtime_config::AiOptions,
    token: Option<String>,
) -> Arc<dyn dl_brain::AiAnswerer> {
    match discord_brain_answerer(options, token) {
        Ok(answerer) => answerer,
        Err(error) => {
            tracing::warn!(%error, "Brain-Antworten für Concierge und FAQ nicht verfügbar");
            Arc::new(UnavailableCommunityBrain {
                voice: brain_voice_switch(options),
            })
        }
    }
}

fn community_brain_for_answers(
    options: &dl_core::runtime_config::AiOptions,
    token: impl FnOnce() -> Option<String>,
) -> Arc<dyn dl_brain::AiAnswerer> {
    if options.community_brain_answers == Some(false) {
        tracing::warn!(
            "runtime.ai.community_brain_answers=false wird ignoriert, Concierge und FAQ nutzen immer das Brain"
        );
    }
    tracing::info!("Concierge und FAQ antworten ausschließlich über das Brain");
    community_brain_answerer(options, token())
}

#[cfg(test)]
mod tests;
