#[path = "../../brain_followup.rs"]
mod brain_followup;
mod conversation;
mod direct;
mod handler;
mod reply;

use super::brain_answer_timeout;
use super::strip_mentions;
use conversation::BRAIN_CONVERSATION_TTL;
pub(crate) use direct::MemberReadableChannels;
pub(crate) use handler::brain_command_spec;
#[cfg(test)]
use handler::parse_brain_channel_allowlist;
pub(crate) use handler::spawn_brain_command;
pub(crate) use handler::BrainHandler;
pub(crate) use handler::MentionOwner;
#[cfg(test)]
use std::collections::HashSet;
use std::sync::Arc;

pub(crate) fn followup_classifier(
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

pub(crate) fn followup_budget(options: &dl_core::runtime_config::AiOptions) -> std::time::Duration {
    std::time::Duration::from_millis(
        options
            .brain_followup_check_timeout_ms
            .unwrap_or(dl_core::runtime_config::BRAIN_FOLLOWUP_CHECK_DEFAULT_TIMEOUT_MS),
    )
}

pub(crate) fn discord_brain_answerer(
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

pub(crate) fn community_brain_for_answers(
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
