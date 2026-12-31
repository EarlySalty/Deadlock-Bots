//! Discord-Glue für dl-moderation (ModPort + aimod:*-Review-Buttons).

use super::category_label;
use super::chat_text_generator;
use super::env;
use super::env_bool_default;
use super::env_f64_default;
use super::env_i64_default;
use super::is_message_not_found;
use super::strip_mentions;
use super::truncate_chars;
use super::Shared;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::dm_gate::DmError;
use dl_discord::dm_gate::DmFailureKind;
use dl_discord::dm_gate::DmIntent;
use dl_discord::BridgeInteraction;
use dl_discord::BridgeReply;
use dl_discord::DiscordAdapter;
use dl_discord::InteractionHandler;
use dl_discord::{FeatureKey, Scope};
use serde_json::json;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::CreateAttachment;
use serenity::all::GuildId;
use serenity::all::Message;
use serenity::all::MessageId;
use serenity::all::UserId;
use serenity::builder::GetMessages;
use serenity::http::HttpError;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::RwLock;
use tokio::time::timeout;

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
    let Shared { adapter, .. } = shared;
    let our_guild_id = shared.our_guild_id;
    dl_bridges::scam_revoke::register(router, twitch_client.clone(), adapter.clone(), our_guild_id);
}

pub(crate) async fn prepare(shared: &Shared) -> ModerationSetup {
    let Shared {
        adapter, operating, ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    let moderation_channel_id =
        dl_moderation::moderation_channel::moderation_channel_id_from_lookup(|k| {
            operating_value(k)
        });
    let moderation_scan_channel_ids =
        dl_moderation::moderation_channel::scan_channel_ids_from_lookup(operating_value);

    let moderation_text_analyze_client =
        chat_text_generator(dl_ai::LlmUseCase::ModerationText, true);
    let moderation_text_analyze_model =
        dl_ai::gateway_model_label(dl_ai::LlmUseCase::ModerationText.as_str());
    let moderation_image_analyze_client = Some(moderation_vision_client(
        env,
        dl_ai::MODERATION_IMAGE_SLOT,
        "moderation.image_analyze",
    ));
    let moderation_verify_vision_client = Some(moderation_vision_client(
        env,
        dl_ai::LlmUseCase::ModerationVerify.as_str(),
        "moderation.image_verify",
    ));
    let moderation_verify_text_client =
        chat_text_generator(dl_ai::LlmUseCase::ModerationVerify, false);
    tracing::info!(
        image_analyze_model = moderation_image_analyze_client
            .as_ref()
            .map(|(_, model)| model.as_str())
            .unwrap_or("nicht_verfügbar"),
        image_verify_model = moderation_verify_vision_client
            .as_ref()
            .map(|(_, model)| model.as_str())
            .unwrap_or("nicht_verfügbar"),
        "Moderation Bildprüfung konfiguriert"
    );
    let fallback_invites = env("INVITE_ALLOWLIST_FALLBACK")
        .map(|raw| parse_invite_allowlist_fallback(&raw))
        .unwrap_or_default();
    let behavior_glue = Arc::new(BehaviorDetectorGlue::new(
        adapter.clone(),
        our_guild_id,
        fallback_invites,
    ));
    behavior_glue.refresh_invite_allowlist().await;
    let moderation_enforce = operating.moderation.enforce;
    tracing::info!(
        enforce = moderation_enforce,
        "Moderation Enforcement-Modus gelesen"
    );
    let behavior_detector = dl_moderation::behavior_detector::BehaviorDetector::new(behavior_glue);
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
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let ModerationSetup {
        moderation_scan_channel_ids,
        moderation_text_analyze_client,
        moderation_text_analyze_model,
        moderation_image_analyze_client,
        moderation_verify_vision_client,
        moderation_verify_text_client,
        behavior_detector,
        ..
    } = moderation_setup;
    let moderation_channel_id = moderation_setup.moderation_channel_id;
    let moderation_enforce = moderation_setup.moderation_enforce;
    let moderator = match (
        moderation_text_analyze_client.clone(),
        moderation_image_analyze_client.clone(),
        moderation_verify_vision_client.clone(),
        moderation_verify_text_client.clone(),
    ) {
        (
            Some(analyze_text),
            Some((image_analyze_client, image_analyze_model)),
            Some((verify_client, verify_model)),
            Some(verify_text),
        ) => {
            let analyze_vision: Arc<dyn dl_ai::VisionGenerator> = image_analyze_client;
            let verify_vision: Arc<dyn dl_ai::VisionGenerator> = verify_client;
            let pipeline = dl_moderation::content_analyzer::ContentModerationPipeline::new(
                dl_moderation::content_analyzer::ContentAnalyzer::new(
                    analyze_text,
                    Some(analyze_vision),
                    dl_moderation::content_analyzer::ContentAnalyzerConfig {
                        text_model: moderation_text_analyze_model.clone(),
                        image_model: image_analyze_model,
                    },
                ),
                dl_moderation::content_verifier::ContentVerifier::new(
                    verify_text,
                    Some(verify_vision),
                    dl_moderation::content_verifier::ContentVerifierConfig {
                        model: verify_model,
                    },
                ),
            );
            let policy = dl_moderation::action_policy::ActionPolicy::new(
                dl_moderation::action_policy::ActionPolicyConfig {
                    auto_execute_verified_confidence: env_f64_default(
                        "MOD_AUTO_VERIFY_THRESHOLD",
                        0.85,
                    ),
                    proposal_verified_confidence: env_f64_default(
                        "MOD_PROPOSE_VERIFY_THRESHOLD",
                        0.60,
                    ),
                    timeout_minutes: env_i64_default("MOD_TIMEOUT_MINUTES", 1440),
                    behavior_proposal_timeout_minutes: env_i64_default(
                        "MOD_BEHAVIOR_PROPOSAL_TIMEOUT_MINUTES",
                        60,
                    ),
                },
            );
            let moderator = dl_moderation::ModerationSystem::new_with_behavior_detector(
                central_pool.clone(),
                pipeline,
                Some(behavior_detector.clone()),
                policy,
                Arc::new(ModGlue {
                    adapter: adapter.clone(),
                    tags: tag_service.clone(),
                }),
                dl_moderation::moderation_system::ModerationSystemConfig {
                    scan_channel_ids: moderation_scan_channel_ids.clone(),
                    moderation_channel_id,
                    enforce: moderation_enforce,
                },
            );
            Some(moderator)
        }
        _ => None,
    };
    register_aimod(router, moderator.clone());
    moderator
}

pub(crate) async fn start(
    shared: &Shared,
    moderator: &Option<Arc<dl_moderation::ModerationSystem>>,
) {
    let Shared { dispatcher, .. } = shared;
    // Moderation (6): Scan-Kanal-Subscriber
    // Der automatische Text-Scan ist per Default AUS (AI_MODERATOR_ENABLE),
    // bis der überarbeitete, GPT-verifizierte Moderations-Guard live ist.
    // Das Schema wird weiter angelegt und die aimod:-Review-Buttons bleiben
    // registriert, damit bestehende Fälle abgearbeitet werden können.
    if let Some(moderator) = moderator {
        if let Err(err) = moderator.store.ensure_schema().await {
            tracing::warn!(%err, "Moderation: Schema-Anlage fehlgeschlagen");
        }
        if env_bool_default("AI_MODERATOR_ENABLE", false) {
            dl_moderation::moderation_system::spawn(moderator.clone(), dispatcher);
        } else {
            tracing::info!("AI-Moderator-Scan deaktiviert (AI_MODERATOR_ENABLE nicht gesetzt)");
        }
    } else {
        tracing::info!("AI-Moderator inaktiv (kein MiniMax- oder OpenAI-Key)");
    }
}

#[cfg(test)]
fn moderation_enforce_from_lookup<F>(lookup: F) -> bool
where
    F: Fn(&str) -> Option<String>,
{
    fn explicit_true(value: &str) -> bool {
        matches!(value.to_ascii_lowercase().as_str(), "1" | "true")
    }

    lookup("MODERATION_ENFORCE")
        .or_else(|| lookup("MOD_ENFORCE"))
        .map(|value| explicit_true(&value))
        .unwrap_or_else(|| {
            lookup("SECURITY_GUARD_ENFORCE")
                .map(|value| explicit_true(&value))
                .unwrap_or(false)
        })
}

fn moderation_vision_client(
    lookup: impl Fn(&str) -> Option<String>,
    slot: &str,
    purpose: &'static str,
) -> (Arc<dyn dl_ai::VisionGenerator>, String) {
    let timeout = dl_ai::request_timeout_for(dl_ai::LlmUseCase::ModerationVerify, &lookup);
    let (client, model) = dl_ai::gateway_vision_from_lookup(&lookup, slot, timeout);
    (dl_ai::usage::vision(client, purpose), model)
}

const INVITE_CACHE_TTL_SECONDS: i64 = 3600;

const INVITE_CACHE_MAX_ENTRIES: usize = 256;

const DISCORD_FIELD_LIMIT: usize = 1024;

const CASE_IMAGE_ATTACHMENT_EXTENSIONS: &[&str] =
    &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif"];

const MODERATION_EVIDENCE_IMAGE_LIMIT: usize = 10;

const MODERATION_EVIDENCE_IMAGE_MAX_BYTES: usize = 7_000_000;

const MODERATION_EVIDENCE_DOWNLOAD_DEFAULT_SECS: u64 = 3;

const MODERATION_EVIDENCE_TOTAL_DEFAULT_SECS: u64 = 5;

const MODERATION_EVIDENCE_CONCURRENCY: usize = 4;

fn env_duration_secs(var: &str, default_secs: u64) -> Duration {
    let secs = std::env::var(var)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(default_secs);
    Duration::from_secs(secs)
}

const DISCORD_MESSAGE_SAFE_LIMIT: usize = 1800;

const AUTO_RAGEBAITER_TAG_SET_BY: u64 = 0;

pub struct ModGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub tags: Arc<dl_community::tags::TagService>,
}

fn short_error_text(raw: &str) -> String {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return "unbekannter Fehler".to_string();
    }
    if cleaned.chars().count() <= 220 {
        return cleaned;
    }
    format!("{}…", cleaned.chars().take(219).collect::<String>())
}

fn classify_discord_error(err: &serenity::Error) -> dl_moderation::ModPortError {
    use dl_moderation::ModPortError;
    match err {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) => {
            let status = resp.status_code.as_u16();
            let detail = short_error_text(&format!(
                "HTTP {status} (Code {}): {}",
                resp.error.code, resp.error.message
            ));
            if status == 404 {
                ModPortError::not_found(detail)
            } else if status == 429 {
                ModPortError::rate_limited(detail)
            } else if (400..500).contains(&status) {
                ModPortError::refused(detail)
            } else {
                ModPortError::uncertain(detail)
            }
        }
        serenity::Error::Other(msg) if *msg == dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE => {
            ModPortError::uncertain((*msg).to_string())
        }
        other => ModPortError::uncertain(short_error_text(&other.to_string())),
    }
}

pub(super) fn classify_dm_error(err: &DmError) -> dl_moderation::ModPortError {
    use dl_moderation::ModPortError;
    match err {
        DmError::OptedOut => ModPortError::refused("Nutzer hat Bot-DMs abbestellt"),
        DmError::GateUnavailable(msg) => ModPortError::refused(short_error_text(msg)),
        DmError::Discord { source, .. } => {
            match (err.failure_kind(), classify_discord_error(source)) {
                (DmFailureKind::NotSent, ModPortError::Uncertain(detail)) => {
                    ModPortError::refused(detail)
                }
                (_, classified) => classified,
            }
        }
    }
}

fn log_discord_error(action: &'static str, target_id: u64, err: &dl_moderation::ModPortError) {
    tracing::warn!(%err, action, target_id, "Discord-Aktion fehlgeschlagen");
}

#[async_trait::async_trait]
impl dl_moderation::ModPort for ModGlue {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                tracing::info!(channel_id, message_id, "Nachricht war bereits gelöscht");
                Ok(())
            }
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht löschen", message_id, &classified);
                Err(classified)
            }
        }
    }

    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
    ) -> Result<(), dl_moderation::ModPortError> {
        let until = chrono::Utc::now() + chrono::Duration::minutes(minutes);
        let body = json!({ "communication_disabled_until": until.to_rfc3339() });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some("AI-Moderation: Timeout"),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Timeout setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.ban_user(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    1,
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Bann setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn post_review(
        &self,
        case: &dl_moderation::store::CaseDraft,
        case_id: &str,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let preview: String = case.content.chars().take(900).collect();
        let mut embed = json!({
            "title": format!("🛡️ Moderationsvorschlag — {}", case.category),
            "description": format!(
                "**User:** <@{}> (`{}`)\n**Kanal:** <#{}>\n**Sicherheit:** {:.0}%\n**Begründung:** {}\n\n**Nachricht:**\n{}",
                case.user_id, case.user_tag, case.channel_id,
                case.confidence * 100.0, case.reason, preview
            ),
            "color": 0xE67E22,
        });
        apply_case_attachment_rendering(&mut embed, &case.attachments);
        let components = json!([{ "type": 1, "components": [
            { "type": 2, "style": 3, "label": "Annehmen (Löschen + Timeout)",
              "custom_id": format!("aimod:accept:{case_id}") },
            { "type": 2, "style": 4, "label": "Ban",
              "custom_id": format!("aimod:ban:{case_id}") },
            { "type": 2, "style": 2, "label": "Ablehnen",
              "custom_id": format!("aimod:deny:{case_id}") },
        ]}]);
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::MOD_REVIEW_CHANNEL_ID, &body)
            .await
        {
            Ok(message_id) => Ok(message_id),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::MOD_REVIEW_CHANNEL_ID,
                    case_id,
                    "Moderationsvorschlag konnte nicht gesendet werden"
                );
                Err(classified)
            }
        }
    }

    async fn post_log(&self, text: String) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::LOG_CHANNEL_ID,
                    "Moderations-Log konnte nicht gesendet werden"
                );
                Err(classified)
            }
        }
    }

    async fn post_case_log(
        &self,
        case: &dl_moderation::store::CaseDraft,
        case_id: &str,
        action: &str,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let mut embed = build_case_log_embed(case, case_id, action);
        apply_case_attachment_rendering(&mut embed, &case.attachments);
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        let log_result = match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &body)
            .await
        {
            Ok(message_id) => Ok(message_id),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::LOG_CHANNEL_ID,
                    case_id,
                    "Moderations-Fall-Log konnte nicht gesendet werden"
                );
                Err(classified)
            }
        };

        let original = safe_message_text(&case.content, DISCORD_MESSAGE_SAFE_LIMIT);
        let mut content_message = format!(">>> {original}");
        if case.content.chars().count() > DISCORD_MESSAGE_SAFE_LIMIT {
            content_message.push_str("\nNachricht gekuerzt");
        }
        let mut original_body = serde_json::Map::new();
        original_body.insert("content".into(), json!(content_message));
        original_body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        if let Err(err) = self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &original_body)
            .await
        {
            let classified = classify_discord_error(err.as_ref());
            tracing::warn!(
                %classified,
                channel_id = dl_moderation::LOG_CHANNEL_ID,
                case_id,
                "Originalnachricht im Moderations-Log konnte nicht gesendet werden"
            );
        }
        log_result
    }

    async fn send_dm(&self, user_id: u64, text: String) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Moderation, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_dm_error(&err);
                tracing::warn!(%classified, user_id, "Moderations-DM nicht zugestellt");
                Err(classified)
            }
        }
    }

    async fn add_mod_tag(
        &self,
        user_id: u64,
        tag: &str,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .tags
            .add_mod_tag(
                user_id,
                tag,
                AUTO_RAGEBAITER_TAG_SET_BY,
                Some(reason.to_string()),
                None,
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = dl_moderation::ModPortError::refused(short_error_text(&err));
                log_discord_error("Moderationsmarke speichern", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn fetch_context_lines(
        &self,
        guild_id: u64,
        channel_id: u64,
        before_message_id: u64,
        author_id: u64,
        message_created_at: i64,
        limit: usize,
    ) -> Result<Vec<String>, dl_moderation::ModPortError> {
        let fetch_limit = limit.saturating_add(1).min(100) as u8;
        let channel = ChannelId::new(channel_id);
        let request = GetMessages::new()
            .before(MessageId::new(before_message_id))
            .limit(fetch_limit);
        let mut messages = match self
            .adapter
            .rest(|http| channel.messages(http, request))
            .await
        {
            Ok(messages) => messages,
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Verlauf lesen", channel_id, &classified);
                return Err(classified);
            }
        };
        messages.sort_by_key(|message| message.timestamp.unix_timestamp());

        let mut lines = Vec::new();
        for previous in messages {
            let mut preview = strip_mentions(&previous.content);
            if preview.is_empty() && !previous.attachments.is_empty() {
                preview = "[Anhang]".to_string();
            }
            if preview.is_empty() {
                continue;
            }

            let delta_s = message_created_at - previous.timestamp.unix_timestamp();
            let mins = (delta_s.max(0)) / 60;
            let time_tag = if mins < 60 {
                format!("[{mins}min ago]")
            } else {
                format!("[{}h ago]", mins / 60)
            };
            let prefix = if previous.author.id.get() == author_id {
                ">>>"
            } else {
                "   "
            };
            let display_name = self.display_name_for_message(guild_id, &previous);
            lines.push(format!(
                "{prefix} {time_tag} {display_name}: {}",
                truncate_chars(&preview, 150)
            ));
        }
        if lines.len() > limit {
            Ok(lines.split_off(lines.len() - limit))
        } else {
            Ok(lines)
        }
    }

    async fn fetch_reply_context(
        &self,
        guild_id: u64,
        channel_id: u64,
        reply_channel_id: Option<u64>,
        reply_message_id: Option<u64>,
    ) -> Result<Option<dl_moderation::ReplyContext>, dl_moderation::ModPortError> {
        let Some(message_id) = reply_message_id else {
            return Ok(None);
        };
        let channel_id = reply_channel_id.unwrap_or(channel_id);
        let channel = ChannelId::new(channel_id);
        let message = match self
            .adapter
            .rest(|http| channel.message(http, MessageId::new(message_id)))
            .await
        {
            Ok(msg) => msg,
            Err(err) if is_message_not_found(&err) => return Ok(None),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht lesen", message_id, &classified);
                return Err(classified);
            }
        };
        let mut content = strip_mentions(&message.content);
        if content.is_empty() {
            content = if message.attachments.is_empty() {
                "[kein Text]".to_string()
            } else {
                "[Anhang]".to_string()
            };
        }
        Ok(Some(dl_moderation::ReplyContext {
            author: truncate_chars(&self.display_name_for_message(guild_id, &message), 60),
            content: truncate_chars(&content, 300),
        }))
    }
}

#[async_trait::async_trait]
impl dl_moderation::moderation_system::ModerationPort for ModGlue {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                tracing::info!(channel_id, message_id, "Nachricht war bereits gelöscht");
                Ok(())
            }
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht löschen", message_id, &classified);
                Err(classified)
            }
        }
    }

    async fn send_moderation_notice(
        &self,
        channel_id: u64,
        user_id: u64,
        text: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert(
            "content".into(),
            Value::String(format!("<@{user_id}> {text}")),
        );
        body.insert(
            "allowed_mentions".into(),
            json!({
                "parse": [],
                "users": [user_id.to_string()],
            }),
        );
        match self
            .adapter
            .rest(|http| http.send_message(ChannelId::new(channel_id), Vec::new(), &body))
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Moderationshinweis senden", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn mirror_evidence_images(
        &self,
        image_urls: &[String],
    ) -> Result<dl_moderation::moderation_system::MirroredEvidence, dl_moderation::ModPortError>
    {
        use dl_moderation::moderation_system::{MirroredEvidence, ModerationEvidenceFile};
        use dl_moderation::ModPortError;

        if image_urls.is_empty() {
            return Ok(MirroredEvidence::default());
        }
        let per_image_budget = env_duration_secs(
            "MODERATION_EVIDENCE_DOWNLOAD_TIMEOUT_SECS",
            MODERATION_EVIDENCE_DOWNLOAD_DEFAULT_SECS,
        );
        let total_budget = env_duration_secs(
            "MODERATION_EVIDENCE_TOTAL_TIMEOUT_SECS",
            MODERATION_EVIDENCE_TOTAL_DEFAULT_SECS,
        );
        static EVIDENCE_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = EVIDENCE_HTTP
            .get_or_init(|| {
                reqwest::Client::builder()
                    .connect_timeout(per_image_budget)
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone();
        let deadline = tokio::time::Instant::now() + total_budget;
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MODERATION_EVIDENCE_CONCURRENCY));
        let mut join_set = tokio::task::JoinSet::new();
        let requested_count = image_urls.len().min(MODERATION_EVIDENCE_IMAGE_LIMIT);
        for (index, url) in image_urls
            .iter()
            .take(MODERATION_EVIDENCE_IMAGE_LIMIT)
            .cloned()
            .enumerate()
        {
            let client = client.clone();
            let semaphore = semaphore.clone();
            join_set.spawn(async move {
                let permit = match tokio::time::timeout_at(deadline, semaphore.acquire_owned())
                    .await
                {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(err)) => {
                        return Err((
                            url,
                            ModPortError::uncertain(short_error_text(&err.to_string())),
                        ));
                    }
                    Err(_) => {
                        return Err((
                            url,
                            ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                        ));
                    }
                };
                let _guard = permit;
                let now = tokio::time::Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Err((
                        url,
                        ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                    ));
                }
                let budget = remaining.min(per_image_budget);
                let fetched = timeout(budget, async {
                    let mut response = client.get(&url).send().await.map_err(|err| {
                        ModPortError::uncertain(short_error_text(&err.to_string()))
                    })?;
                    if !response.status().is_success() {
                        let status = response.status().as_u16();
                        let detail = format!("HTTP {status}");
                        return Err(if status == 404 {
                            ModPortError::not_found(detail)
                        } else if status == 429 {
                            ModPortError::rate_limited(detail)
                        } else if (400..500).contains(&status) {
                            ModPortError::refused(detail)
                        } else {
                            ModPortError::uncertain(detail)
                        });
                    }
                    let content_type = response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    if response
                        .content_length()
                        .is_some_and(|size| size > MODERATION_EVIDENCE_IMAGE_MAX_BYTES as u64)
                    {
                        return Err(ModPortError::refused(
                            "Beweisbild überschreitet Maximalgröße",
                        ));
                    }
                    let mut data = Vec::new();
                    while let Some(chunk) = response.chunk().await.map_err(|err| {
                        ModPortError::uncertain(short_error_text(&err.to_string()))
                    })? {
                        if data.len() + chunk.len() > MODERATION_EVIDENCE_IMAGE_MAX_BYTES {
                            return Err(ModPortError::refused(
                                "Beweisbild überschreitet Maximalgröße",
                            ));
                        }
                        data.extend_from_slice(&chunk);
                    }
                    Ok((content_type, data))
                })
                .await;
                match fetched {
                    Ok(Ok((content_type, data))) => Ok((index, url, content_type, data)),
                    Ok(Err(err)) => Err((url, err)),
                    Err(_) => Err((
                        url,
                        ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                    )),
                }
            });
        }
        let mut collected = Vec::new();
        let mut failed_count = 0usize;
        let mut last_error = None;
        while let Ok(Some(joined)) = tokio::time::timeout_at(deadline, join_set.join_next()).await {
            match joined {
                Ok(Ok(item)) => collected.push(item),
                Ok(Err((url, err))) => {
                    tracing::warn!(%err, %url, "Beweisbild konnte nicht geladen werden");
                    failed_count += 1;
                    last_error = Some(err);
                }
                Err(err) => {
                    tracing::warn!(%err, "Beweisbild-Download-Task abgebrochen");
                    failed_count += 1;
                    last_error = Some(ModPortError::uncertain(short_error_text(&err.to_string())));
                }
            }
        }
        let remaining_aborted = requested_count.saturating_sub(collected.len() + failed_count);
        if remaining_aborted > 0 {
            failed_count += remaining_aborted;
            tracing::warn!(
                remaining_aborted,
                "Beweisbild-Download überschritt das Gesamtzeitlimit"
            );
            last_error.get_or_insert_with(|| {
                ModPortError::uncertain("Gesamtzeitlimit für Beweisbild-Download erreicht")
            });
        }
        join_set.abort_all();
        if collected.is_empty() && failed_count > 0 {
            return Err(last_error.unwrap_or_else(|| {
                ModPortError::uncertain("Beweisbilder konnten nicht geladen werden")
            }));
        }
        collected.sort_by_key(|(index, _, _, _)| *index);
        let files = collected
            .into_iter()
            .enumerate()
            .map(
                |(file_idx, (_, url, content_type, data))| ModerationEvidenceFile {
                    filename: moderation_evidence_filename(file_idx, &content_type, &url),
                    data,
                    source_url: url,
                },
            )
            .collect();
        Ok(MirroredEvidence {
            files,
            failed_count,
        })
    }

    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let until = chrono::Utc::now() + chrono::Duration::minutes(minutes);
        let body = json!({ "communication_disabled_until": until.to_rfc3339() });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some(reason),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Timeout setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.ban_user(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    1,
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Bann setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn send_takeover_dm(
        &self,
        user_id: u64,
        text: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Moderation, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_dm_error(&err);
                tracing::warn!(%classified, user_id, "Takeover-DM nicht zugestellt");
                Err(classified)
            }
        }
    }

    async fn untimeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let body = json!({ "communication_disabled_until": null });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some(reason),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                if classified.is_not_found() {
                    tracing::info!(
                        %classified,
                        user_id,
                        "Mitglied bei Timeout-Aufhebung nicht mehr auf dem Server"
                    );
                } else {
                    log_discord_error("Timeout aufheben", user_id, &classified);
                }
                Err(classified)
            }
        }
    }

    async fn unban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.remove_ban(GuildId::new(guild_id), UserId::new(user_id), Some(reason))
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                if classified.is_not_found() {
                    tracing::info!(
                        %classified,
                        user_id,
                        "Bann war bei Discord bereits nicht mehr vorhanden"
                    );
                } else {
                    log_discord_error("Bann aufheben", user_id, &classified);
                }
                Err(classified)
            }
        }
    }

    async fn post_moderation_case(
        &self,
        channel_id: u64,
        embed: Value,
        components: Value,
        files: Vec<dl_moderation::moderation_system::ModerationEvidenceFile>,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        let attachments = files
            .into_iter()
            .map(|file| CreateAttachment::bytes(file.data, file.filename))
            .collect::<Vec<_>>();
        let result = if attachments.is_empty() {
            self.adapter
                .rest(|http| http.send_message(ChannelId::new(channel_id), attachments, &body))
                .await
        } else {
            self.adapter
                .rest_upload(|http| {
                    http.send_message(ChannelId::new(channel_id), attachments, &body)
                })
                .await
        };
        match result {
            Ok(message) => Ok(message.id.get()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                tracing::warn!(%classified, channel_id, "Moderationsfall-Karte konnte nicht gesendet werden");
                Err(classified)
            }
        }
    }

    async fn update_case_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("components".into(), components);
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Fallkarte aktualisieren", message_id, &classified);
                Err(classified)
            }
        }
    }
}

fn moderation_evidence_filename(index: usize, content_type: &str, url: &str) -> String {
    let ext = if content_type.contains("png") {
        "png"
    } else if content_type.contains("gif") {
        "gif"
    } else if content_type.contains("webp") {
        "webp"
    } else if content_type.contains("avif") {
        "avif"
    } else {
        url.rsplit('?')
            .next()
            .and_then(|clean| clean.rsplit('.').next())
            .filter(|ext| matches!(*ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif"))
            .unwrap_or("jpg")
    };
    format!("moderation-evidence-{}.{}", index + 1, ext)
}

impl ModGlue {
    fn display_name_for_message(&self, guild_id: u64, message: &Message) -> String {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|guild| {
                guild
                    .members
                    .get(&message.author.id)
                    .map(|member| member.display_name().to_string())
            })
            .unwrap_or_else(|| message.author.name.to_string())
    }
}

/// Review-Buttons: aimod:accept|ban|deny:{case_id} (Mod-Guard via Rechte).
/// `deny` öffnet ein Modal (Pflicht-Grund) → Submit kommt als
/// `aimod:denysubmit:{case_id}` über dieselbe Prefix-Route zurück.
#[async_trait::async_trait]
trait AimodReviewActions: Send + Sync {
    async fn accept_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn ban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn deny_case(
        &self,
        case_id: &str,
        mod_id: u64,
        reason: &str,
    ) -> dl_moderation::ReviewOutcome;
    async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn unban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
}

#[async_trait::async_trait]
impl AimodReviewActions for dl_moderation::ModerationSystem {
    async fn accept_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.accept_case(case_id, mod_id).await
    }

    async fn ban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.ban_case(case_id, mod_id).await
    }

    async fn deny_case(
        &self,
        case_id: &str,
        mod_id: u64,
        reason: &str,
    ) -> dl_moderation::ReviewOutcome {
        self.deny_case(case_id, mod_id, reason).await
    }

    async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.untimeout_case(case_id, mod_id).await
    }

    async fn unban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.unban_case(case_id, mod_id).await
    }
}

pub const MSG_AIMOD_NOT_CONFIGURED: &str =
    "Die KI-Moderation ist gerade nicht eingerichtet. Es wurde nichts geändert. Bitte melde das einem Admin.";

pub struct ReviewHandler {
    moderator: Option<Arc<dyn AimodReviewActions>>,
}

impl ReviewHandler {
    pub fn new(moderator: Option<Arc<dl_moderation::ModerationSystem>>) -> Self {
        Self {
            moderator: moderator.map(|m| m as Arc<dyn AimodReviewActions>),
        }
    }

    #[cfg(test)]
    fn with_actions(moderator: Arc<dyn AimodReviewActions>) -> Self {
        Self {
            moderator: Some(moderator),
        }
    }

    fn outcome_reply(outcome: dl_moderation::ReviewOutcome) -> BridgeReply {
        use dl_moderation::ReviewOutcome;
        match outcome {
            ReviewOutcome::NotFound => BridgeReply::ephemeral_text("Fall nicht gefunden."),
            ReviewOutcome::LoadFailed => BridgeReply::ephemeral_text(
                "Der Fall konnte gerade nicht geladen werden. Bitte versuch es gleich noch einmal.",
            ),
            ReviewOutcome::AlreadyHandled => {
                BridgeReply::ephemeral_text("Dieser Fall wurde bereits bearbeitet.")
            }
            ReviewOutcome::Done(text) => BridgeReply::ephemeral_text(text),
        }
    }
}

pub fn register_aimod(
    router: &mut dl_discord::InteractionRouter,
    moderator: Option<Arc<dl_moderation::ModerationSystem>>,
) {
    router.on_prefix(
        "aimod:",
        Scope::Feature(FeatureKey::Moderation),
        Arc::new(ReviewHandler::new(moderator)),
    );
}

#[async_trait::async_trait]
impl InteractionHandler for ReviewHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let rest = interaction
            .custom_id
            .strip_prefix("aimod:")
            .unwrap_or_default();
        let Some((action, case_id)) = rest.split_once(':') else {
            return BridgeReply::ephemeral_text("Unbekannte Aktion.");
        };
        let authorized = match action {
            "accept" | "deny" | "denysubmit" | "untimeout" => {
                interaction.author_can_moderate_members
            }
            "ban" | "unban" => interaction.author_can_ban_members,
            _ => return BridgeReply::ephemeral_text("Unbekannte Aktion."),
        };
        if !authorized {
            return BridgeReply::ephemeral_text("Dir fehlt die Berechtigung für diese Aktion.");
        }
        let Some(moderator) = &self.moderator else {
            tracing::error!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "not_configured",
                "AI-Moderation-Klick ohne konfigurierten Moderator"
            );
            return BridgeReply::ephemeral_text(MSG_AIMOD_NOT_CONFIGURED);
        };
        match action {
            "accept" => {
                let outcome = moderator.accept_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "ban" => {
                let outcome = moderator.ban_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "deny" => BridgeReply {
                modal: Some(dl_discord::ModalSpec {
                    custom_id: format!("aimod:denysubmit:{case_id}"),
                    title: "Fall verwerfen".to_string(),
                    fields: vec![dl_discord::ModalField {
                        custom_id: "reason".to_string(),
                        label: "Grund".to_string(),
                        placeholder: "Warum ist das kein Verstoß?".to_string(),
                        value: None,
                        required: true,
                        min_length: 4,
                        max_length: 500,
                        paragraph: true,
                    }],
                }),
                ..BridgeReply::default()
            },
            "denysubmit" => {
                let reason = interaction
                    .options
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let outcome = moderator
                    .deny_case(case_id, interaction.user_id, &reason)
                    .await;
                Self::outcome_reply(outcome)
            }
            "untimeout" => {
                let outcome = moderator.untimeout_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "unban" => {
                let outcome = moderator.unban_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            _ => BridgeReply::ephemeral_text("Unbekannte Aktion."),
        }
    }
}

fn case_jump_url(guild_id: u64, channel_id: u64, message_id: u64) -> String {
    format!("https://discord.com/channels/{guild_id}/{channel_id}/{message_id}")
}

fn safe_message_text(value: &str, limit: usize) -> String {
    let text = value.trim();
    if text.is_empty() {
        return "[kein Text]".to_string();
    }
    truncate_chars(text, limit)
}

fn embed_fields_mut(embed: &mut Value) -> Option<&mut Vec<Value>> {
    let object = embed.as_object_mut()?;
    object
        .entry("fields")
        .or_insert_with(|| json!([]))
        .as_array_mut()
}

fn push_embed_field(embed: &mut Value, name: &str, value: String, inline: bool) {
    if value.is_empty() {
        return;
    }
    let Some(fields) = embed_fields_mut(embed) else {
        return;
    };
    fields.push(json!({
        "name": name,
        "value": truncate_chars(&value, DISCORD_FIELD_LIMIT),
        "inline": inline,
    }));
}

fn case_attachment_is_image(attachment: &dl_moderation::store::CaseAttachment) -> bool {
    attachment.content_type.to_lowercase().starts_with("image/")
        || CASE_IMAGE_ATTACHMENT_EXTENSIONS
            .iter()
            .any(|ext| attachment.filename.to_lowercase().ends_with(ext))
}

fn apply_case_attachment_rendering(
    embed: &mut Value,
    attachments: &[dl_moderation::store::CaseAttachment],
) {
    if attachments.is_empty() {
        return;
    }
    let image_urls: Vec<&str> = attachments
        .iter()
        .filter(|attachment| case_attachment_is_image(attachment))
        .map(|attachment| attachment.url.as_str())
        .collect();
    let other_urls: Vec<String> = attachments
        .iter()
        .filter(|attachment| !case_attachment_is_image(attachment))
        .map(|attachment| {
            let filename = if attachment.filename.trim().is_empty() {
                "attachment"
            } else {
                attachment.filename.as_str()
            };
            format!("[{}]({})", truncate_chars(filename, 80), attachment.url)
        })
        .collect();

    if let Some(first_image) = image_urls.first() {
        if let Some(object) = embed.as_object_mut() {
            object.insert("image".into(), json!({ "url": first_image }));
        }
    }
    if image_urls.len() > 1 {
        push_embed_field(embed, "Weitere Bilder", image_urls[1..].join("\n"), false);
    }
    if !other_urls.is_empty() {
        push_embed_field(embed, "Attachments", other_urls.join("\n"), false);
    }
}

fn build_case_log_embed(
    case: &dl_moderation::store::CaseDraft,
    case_id: &str,
    action: &str,
) -> Value {
    let title = match action {
        "auto_delete" => format!(
            "🚨 Auto-Delete: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "auto_delete_failed" => format!(
            "⚠️ Auto-Delete fehlgeschlagen: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "proposed" => format!(
            "📝 Vorschlag: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "ragebait_escalated" => "📝 Ragebait eskaliert".to_string(),
        other => format!("📝 KI-Moderation: {other}"),
    };
    let color = match action {
        "auto_delete" => 0xE74C3C,
        "auto_delete_failed" => 0x992D22,
        "proposed" | "ragebait_escalated" => 0xE67E22,
        _ => 0x5865F2,
    };
    let mut embed = json!({
        "title": title,
        "color": color,
        "fields": [
            { "name": "Author", "value": format!("<@{}> (`{}`)", case.user_id, case.user_tag), "inline": false },
            { "name": "Channel", "value": format!("<#{}> | [Jump]({})", case.channel_id, case_jump_url(case.guild_id, case.channel_id, case.message_id)), "inline": false },
            { "name": "Kategorie", "value": category_label(&case.category), "inline": true },
            { "name": "Confidence", "value": format!("{:.2}", case.confidence), "inline": true },
            { "name": "AI-Reason", "value": truncate_chars(&case.reason, DISCORD_FIELD_LIMIT), "inline": false },
            { "name": "Aktion", "value": action, "inline": true },
            { "name": "Case-ID", "value": case_id, "inline": true }
        ]
    });
    if case.escalated_with_context {
        push_embed_field(
            &mut embed,
            "Detail",
            "context_escalation".to_string(),
            false,
        );
    }
    embed
}

#[derive(Debug, Clone)]
struct InviteCacheEntry {
    guild_id: u64,
    expires_at: i64,
    last_seen_at: i64,
}

struct BehaviorInviteResolver {
    our_guild_id: u64,
    fallback_codes: HashSet<String>,
    allowlist: RwLock<HashSet<String>>,
    cache: Mutex<HashMap<String, InviteCacheEntry>>,
}

impl BehaviorInviteResolver {
    fn new(our_guild_id: u64, fallback_codes: Vec<String>) -> Self {
        let fallback_codes: HashSet<String> = fallback_codes.into_iter().collect();
        Self {
            our_guild_id,
            allowlist: RwLock::new(fallback_codes.clone()),
            fallback_codes,
            cache: Mutex::new(HashMap::new()),
        }
    }

    async fn refresh_allowlist(&self, adapter: &DiscordAdapter) {
        let mut next = self.fallback_codes.clone();
        match adapter
            .rest(|http| http.get_guild_invites(GuildId::new(self.our_guild_id)))
            .await
        {
            Ok(invites) => {
                for invite in invites {
                    next.insert(invite.code);
                }
            }
            Err(err) => {
                tracing::warn!(%err, guild_id = self.our_guild_id, "BehaviorDetector: eigene Invites nicht abrufbar");
            }
        }
        match adapter
            .rest(|http| http.get_guild_vanity_url(GuildId::new(self.our_guild_id)))
            .await
        {
            Ok(code) if !code.trim().is_empty() => {
                next.insert(code.trim().to_string());
            }
            Ok(_) => {}
            Err(err) => {
                tracing::debug!(%err, guild_id = self.our_guild_id, "BehaviorDetector: Vanity-Invite nicht abrufbar");
            }
        }
        *self.allowlist.write().await = next;
    }

    async fn cached_guild_id(&self, code: &str, now: i64) -> Option<u64> {
        let mut cache = self.cache.lock().await;
        prune_invite_cache(&mut cache, now);
        let entry = cache.get_mut(code).filter(|entry| entry.expires_at > now)?;
        entry.last_seen_at = now;
        Some(entry.guild_id)
    }

    async fn remember_resolve_result(&self, code: &str, guild_id: Option<u64>, now: i64) {
        let Some(guild_id) = guild_id else {
            return;
        };
        let mut cache = self.cache.lock().await;
        prune_invite_cache(&mut cache, now);
        cache.insert(
            code.to_string(),
            InviteCacheEntry {
                guild_id,
                expires_at: now + INVITE_CACHE_TTL_SECONDS,
                last_seen_at: now,
            },
        );
        prune_invite_cache(&mut cache, now);
    }

    async fn resolve(&self, adapter: &DiscordAdapter, code: &str) -> Option<u64> {
        let code = code.trim();
        if code.is_empty() {
            return None;
        }
        if self.allowlist.read().await.contains(code) {
            return Some(self.our_guild_id);
        }

        let now = chrono::Utc::now().timestamp();
        if let Some(guild_id) = self.cached_guild_id(code, now).await {
            return Some(guild_id);
        }

        let guild_id = match adapter
            .rest(|http| http.get_invite(code, false, false, None))
            .await
        {
            Ok(invite) => invite.guild.map(|guild| guild.id.get()),
            Err(err) => {
                tracing::debug!(%err, %code, "BehaviorDetector: Invite nicht aufloesbar");
                None
            }
        };
        if guild_id == Some(self.our_guild_id) {
            self.allowlist.write().await.insert(code.to_string());
        }
        self.remember_resolve_result(code, guild_id, now).await;
        guild_id
    }
}

fn prune_invite_cache(cache: &mut HashMap<String, InviteCacheEntry>, now: i64) {
    cache.retain(|_, entry| entry.expires_at > now);
    while cache.len() > INVITE_CACHE_MAX_ENTRIES {
        let Some(victim) = cache
            .iter()
            .min_by_key(|(code, entry)| (entry.last_seen_at, entry.expires_at, (*code).clone()))
            .map(|(code, _)| code.clone())
        else {
            break;
        };
        cache.remove(&victim);
    }
}

fn looks_like_invite_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

pub fn parse_invite_allowlist_fallback(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in raw.split([',', ';', '\n', '\r', '\t', ' ']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let extracted = dl_moderation::behavior_detector::extract_invite_codes(token);
        if extracted.is_empty() && looks_like_invite_code(token) {
            if seen.insert(token.to_string()) {
                out.push(token.to_string());
            }
            continue;
        }
        for code in extracted {
            if seen.insert(code.clone()) {
                out.push(code);
            }
        }
    }
    out
}

pub struct BehaviorDetectorGlue {
    pub adapter: Arc<DiscordAdapter>,
    invite_resolver: Arc<BehaviorInviteResolver>,
}

impl BehaviorDetectorGlue {
    pub fn new(
        adapter: Arc<DiscordAdapter>,
        our_guild_id: u64,
        fallback_codes: Vec<String>,
    ) -> Self {
        Self {
            adapter,
            invite_resolver: Arc::new(BehaviorInviteResolver::new(our_guild_id, fallback_codes)),
        }
    }

    pub async fn refresh_invite_allowlist(&self) {
        self.invite_resolver
            .refresh_allowlist(self.adapter.as_ref())
            .await;
    }
}

#[async_trait::async_trait]
impl dl_moderation::behavior_detector::BehaviorDetectorPort for BehaviorDetectorGlue {
    async fn resolve_invite_guild(&self, code: &str) -> Option<u64> {
        self.invite_resolver
            .resolve(self.adapter.as_ref(), code)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::apply_case_attachment_rendering;
    use super::moderation_enforce_from_lookup;
    use super::register_aimod;
    use super::AimodReviewActions;
    use super::BehaviorInviteResolver;
    use super::ModGlue;
    use super::ReviewHandler;
    use super::MSG_AIMOD_NOT_CONFIGURED;
    use crate::wiring::tests::lookup;
    use dl_discord::BridgeInteraction;
    use dl_discord::DiscordAdapter;
    use dl_discord::InteractionHandler;
    use serde_json::json;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn moderation_enforce_defaults_to_shadow_when_all_vars_are_unset() {
        let vars = HashMap::new();

        assert!(!moderation_enforce_from_lookup(lookup(&vars)));
    }

    #[test]
    fn moderation_enforce_uses_ordered_strict_true_vars() {
        let vars = HashMap::from([
            ("MODERATION_ENFORCE", "false"),
            ("MOD_ENFORCE", "true"),
            ("SECURITY_GUARD_ENFORCE", "true"),
        ]);
        assert!(!moderation_enforce_from_lookup(lookup(&vars)));

        let vars = HashMap::from([("MOD_ENFORCE", "1")]);
        assert!(moderation_enforce_from_lookup(lookup(&vars)));

        let vars = HashMap::from([("SECURITY_GUARD_ENFORCE", "true")]);
        assert!(moderation_enforce_from_lookup(lookup(&vars)));

        let vars = HashMap::from([("MODERATION_ENFORCE", "yes")]);
        assert!(!moderation_enforce_from_lookup(lookup(&vars)));
    }

    #[derive(Default)]
    struct FakeReviewActions;

    #[async_trait::async_trait]
    impl AimodReviewActions for FakeReviewActions {
        async fn accept_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("accepted".to_string())
        }

        async fn ban_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("banned".to_string())
        }

        async fn deny_case(
            &self,
            _case_id: &str,
            _mod_id: u64,
            _reason: &str,
        ) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("denied".to_string())
        }

        async fn untimeout_case(
            &self,
            _case_id: &str,
            _mod_id: u64,
        ) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("untimeout".to_string())
        }

        async fn unban_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("unban".to_string())
        }
    }

    fn test_review_handler() -> (tempfile::TempDir, ReviewHandler) {
        let dir = tempfile::tempdir().expect("tempdir");
        (
            dir,
            ReviewHandler::with_actions(Arc::new(FakeReviewActions)),
        )
    }

    #[test]
    fn attachment_rendering_erkennt_bilder_mit_ungenauem_content_type() {
        let mut embed = json!({});
        apply_case_attachment_rendering(
            &mut embed,
            &[
                dl_moderation::store::CaseAttachment {
                    url: "https://cdn.example/scam.PNG".to_string(),
                    content_type: "application/octet-stream".to_string(),
                    filename: "scam.PNG".to_string(),
                },
                dl_moderation::store::CaseAttachment {
                    url: "https://cdn.example/readme.txt".to_string(),
                    content_type: "text/plain".to_string(),
                    filename: "readme.txt".to_string(),
                },
            ],
        );

        assert_eq!(
            embed["image"]["url"].as_str(),
            Some("https://cdn.example/scam.PNG")
        );
        let fields = embed["fields"].as_array().expect("fields");
        let attachment_field = fields
            .iter()
            .find(|field| field["name"].as_str() == Some("Attachments"))
            .expect("attachment field");
        let value = attachment_field["value"].as_str().expect("field value");
        assert!(value.contains("readme.txt"));
        assert!(!value.contains("scam.PNG"));
    }

    #[tokio::test]
    async fn invite_resolver_cacht_nur_definitive_guild_ids() {
        let resolver = BehaviorInviteResolver::new(1, Vec::new());
        let now = 1_000_000;

        resolver.remember_resolve_result("expired", None, now).await;
        assert!(resolver.cache.lock().await.is_empty());
        assert_eq!(resolver.cached_guild_id("expired", now).await, None);

        resolver
            .remember_resolve_result("foreign", Some(2), now)
            .await;
        assert_eq!(resolver.cached_guild_id("foreign", now).await, Some(2));
    }

    #[tokio::test]
    async fn invite_resolver_cache_bleibt_global_begrenzt() {
        let resolver = BehaviorInviteResolver::new(1, Vec::new());
        let now = 1_000_000;

        for idx in 0..300 {
            resolver
                .remember_resolve_result(&format!("code-{idx}"), Some(2), now)
                .await;
        }

        assert!(resolver.cache.lock().await.len() <= 256);
    }

    #[tokio::test]
    async fn aimod_accept_braucht_moderate_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:accept:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[tokio::test]
    async fn aimod_ban_braucht_ban_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:ban:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[tokio::test]
    async fn aimod_unban_braucht_ban_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:unban:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[tokio::test]
    async fn unconfigured_aimod_replies_clearly_through_dispatcher() {
        let calls: Arc<std::sync::Mutex<Vec<(String, Value)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let calls_clone = calls.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let calls = calls_clone.clone();
                async move {
                    let path = uri.path().to_string();
                    let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                    calls
                        .lock()
                        .expect("calls lock")
                        .push((path.clone(), parsed));
                    if path.contains("/callback") {
                        (axum::http::StatusCode::NO_CONTENT, String::new())
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            json!({
                                "id": "9001",
                                "channel_id": "42",
                                "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                                "content": "",
                                "timestamp": "2026-12-28T00:00:00Z",
                                "tts": false,
                                "mention_everyone": false,
                                "mentions": [],
                                "mention_roles": [],
                                "attachments": [],
                                "embeds": [],
                                "pinned": false,
                                "type": 0
                            })
                            .to_string(),
                        )
                    }
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind discord mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        let mut router =
            dl_discord::InteractionRouter::gated(dl_discord::GuildGate::testing(7, &[]));
        register_aimod(&mut router, None);
        let router = Arc::new(router);

        let make_click = |custom_id: &str, permissions: &str| -> serenity::all::Interaction {
            serde_json::from_value(json!({
                "id": "4001",
                "application_id": "1",
                "type": 3,
                "data": { "custom_id": custom_id, "component_type": 2 },
                "guild_id": "7",
                "channel_id": "42",
                "message": {
                    "id": "888",
                    "channel_id": "42",
                    "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                    "content": "",
                    "timestamp": "2026-12-28T00:00:00Z",
                    "tts": false,
                    "mention_everyone": false,
                    "mentions": [],
                    "mention_roles": [],
                    "attachments": [],
                    "embeds": [],
                    "pinned": false,
                    "type": 0
                },
                "member": {
                    "user": { "id": "42", "username": "mod", "discriminator": "0000" },
                    "roles": [],
                    "joined_at": "2026-01-01T00:00:00Z",
                    "deaf": false,
                    "mute": false,
                    "flags": 0,
                    "permissions": permissions
                },
                "token": "tok-aimod",
                "version": 1,
                "locale": "de",
                "entitlements": [],
                "attachment_size_limit": 8388608
            }))
            .expect("component interaction")
        };

        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:accept:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[0].1["type"], 5);
            assert_eq!(recorded[0].1["data"]["flags"], 64);
            assert_eq!(recorded[1].1["content"], MSG_AIMOD_NOT_CONFIGURED);
            assert_eq!(recorded[1].1["flags"], 64);
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:deny:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].1["type"], 4);
            assert_eq!(recorded[0].1["data"]["content"], MSG_AIMOD_NOT_CONFIGURED);
            assert_eq!(recorded[0].1["data"]["flags"], 64);
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:accept:case-1", "0"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 2);
            assert_eq!(
                recorded[1].1["content"],
                "Dir fehlt die Berechtigung für diese Aktion."
            );
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:unknown:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].1["data"]["content"], "Unbekannte Aktion.");
        }

        server.abort();
    }

    #[tokio::test]
    async fn modglue_classifies_discord_http_errors_and_404_delete() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_moderation::moderation_system::ModerationPort;
        use dl_moderation::{ModPort, ModPortError};

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1002") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2001") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2002") {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2003") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2004") {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    return (StatusCode::NO_CONTENT, Json(json!({})));
                }
                if method == axum::http::Method::PATCH && path.ends_with("/members/3001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10007, "message": "Unknown Member" })),
                    );
                }
                if method == axum::http::Method::PATCH && path.ends_with("/messages/4001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/messages/5001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/messages/5002") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(120));
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1:1/unused").expect("lazy pool");
        let glue = ModGlue {
            adapter: adapter.clone(),
            tags: dl_community::tags::TagService::new(pool),
        };

        assert_eq!(
            ModerationPort::delete_message(&glue, 10, 1001, "already gone").await,
            Ok(())
        );
        assert!(matches!(
            ModerationPort::delete_message(&glue, 10, 1002, "no perms").await,
            Err(ModPortError::Refused(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2001, "no perms").await,
            Err(ModPortError::Refused(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2002, "429").await,
            Err(ModPortError::RateLimited(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2003, "500").await,
            Err(ModPortError::Uncertain(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2004, "timeout").await,
            Err(ModPortError::Uncertain(_))
        ));
        assert!(matches!(
            ModerationPort::timeout_member(&glue, 1, 3001, 60, "gone").await,
            Err(ModPortError::NotFound(_))
        ));
        assert!(matches!(
            ModerationPort::update_case_components(&glue, 10, 4001, json!([])).await,
            Err(ModPortError::NotFound(_))
        ));
        assert_eq!(
            ModPort::fetch_reply_context(&glue, 1, 10, Some(10), Some(5001)).await,
            Ok(None)
        );
        assert!(matches!(
            ModPort::fetch_reply_context(&glue, 1, 10, Some(10), Some(5002)).await,
            Err(ModPortError::Uncertain(_))
        ));

        server.abort();
    }
}
