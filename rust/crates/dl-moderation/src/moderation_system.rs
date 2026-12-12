use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::PgPool;

use crate::action_policy::{
    ActionPolicy, MemberTrustProfile, ModerationAction, PolicyDecision, PolicyDecisionSource,
};
use crate::behavior_detector::{
    BehaviorDetector, BehaviorSignal, BehaviorTriggerType, DetectOutcome,
};
use crate::case_embed::{build_case_components, build_compact_case_embed, CompactCaseEmbedInput};
use crate::content_analyzer::{
    ContentModerationEvaluation, ContentModerationPipeline, ModerationInput,
};
use crate::image_hash::{
    compute_image_fingerprint, find_best_match, HashMatch, HashMatchKind, ImageFingerprint,
    ScamImageHashRecord, CURRENT_HASH_VERSION,
};
use crate::moderation_channel::{DEFAULT_MODERATION_CHANNEL_ID, DEFAULT_SCAN_CHANNEL_IDS};
use crate::moderation_verdict::{
    ContentAnalysis, ModerationCategory, ModerationVerdict, VerificationDecision,
};
use crate::store::{CaseAttachment, CaseDraft, CaseRecord, ModerationStore, NewScamImageHash};
use crate::ReviewOutcome;

const FOREIGN_INVITE_NOTICE: &str = "Fremde Discord-Einladungen sind hier nicht erlaubt.";
const HEURISTIC_DECISION_REASON: &str = "KI nicht erreichbar, Heuristik entschieden";
const UNANALYSABLE_IMAGE_REVIEW_REASON: &str = "Bilder nicht durch KI prüfbar, nur zur Sichtung";
const UNVERIFIED_REVIEW_REASON: &str = "Prüf-KI nicht erreichbar, nur zur Sichtung";
const KNOWN_SCAM_HASH_TRIGGER: &str = "known_scam_image_hash";
const SCAM_HASH_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationSystemConfig {
    pub scan_channel_ids: Vec<u64>,
    pub moderation_channel_id: u64,
    pub enforce: bool,
}

impl Default for ModerationSystemConfig {
    fn default() -> Self {
        Self {
            scan_channel_ids: DEFAULT_SCAN_CHANNEL_IDS.to_vec(),
            moderation_channel_id: DEFAULT_MODERATION_CHANNEL_ID,
            enforce: true,
        }
    }
}

#[async_trait]
pub trait ModerationPort: Send + Sync {
    async fn delete_message(&self, channel_id: u64, message_id: u64, reason: &str) -> bool;
    async fn send_moderation_notice(&self, channel_id: u64, user_id: u64, text: &str) -> bool;
    async fn mirror_evidence_images(&self, image_urls: &[String]) -> Vec<ModerationEvidenceFile>;
    async fn timeout_member(&self, guild_id: u64, user_id: u64, minutes: i64, reason: &str)
        -> bool;
    async fn ban_member(&self, guild_id: u64, user_id: u64, reason: &str) -> bool;
    async fn send_takeover_dm(&self, user_id: u64, text: &str) -> bool;
    async fn untimeout_member(&self, guild_id: u64, user_id: u64, reason: &str) -> bool;
    async fn unban_member(&self, guild_id: u64, user_id: u64, reason: &str) -> bool;
    async fn post_moderation_case(
        &self,
        channel_id: u64,
        embed: Value,
        components: Value,
        files: Vec<ModerationEvidenceFile>,
    ) -> Option<u64>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationEvidenceFile {
    pub filename: String,
    pub data: Vec<u8>,
}

#[async_trait]
pub trait ModerationCaseStore: Send + Sync {
    async fn insert_case(&self, draft: CaseDraft) -> Option<String>;
    async fn update_case_action(&self, case_id: &str, action: &str);
    async fn set_review_message(&self, case_id: &str, message_id: u64);
    async fn fetch_case(&self, case_id: &str) -> Option<CaseRecord>;
    async fn resolve_case(&self, case_id: &str, action: &str, mod_id: u64);
    async fn resolve_case_denied(&self, case_id: &str, mod_id: u64, reason: &str);
    async fn fetch_member_trust_profile(&self, guild_id: u64, user_id: u64) -> MemberTrustProfile {
        let _ = (guild_id, user_id);
        MemberTrustProfile::unknown()
    }
    async fn load_active_scam_image_hashes(&self, hash_version: i16) -> Vec<ScamImageHashRecord> {
        let _ = hash_version;
        Vec::new()
    }
    async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
        let _ = entries;
        0
    }
    async fn record_scam_image_hash_hit(&self, hash_id: i64) {
        let _ = hash_id;
    }
    async fn revoke_scam_image_hashes_for_case(&self, case_id: &str) -> usize {
        let _ = case_id;
        0
    }
}

#[async_trait]
impl ModerationCaseStore for ModerationStore {
    async fn insert_case(&self, draft: CaseDraft) -> Option<String> {
        ModerationStore::insert_case(self, draft).await
    }

    async fn update_case_action(&self, case_id: &str, action: &str) {
        ModerationStore::update_case_action(self, case_id, action).await;
    }

    async fn set_review_message(&self, case_id: &str, message_id: u64) {
        ModerationStore::set_review_message(self, case_id, message_id).await;
    }

    async fn fetch_case(&self, case_id: &str) -> Option<CaseRecord> {
        ModerationStore::fetch_case(self, case_id).await
    }

    async fn resolve_case(&self, case_id: &str, action: &str, mod_id: u64) {
        ModerationStore::resolve_case(self, case_id, action, mod_id).await;
    }

    async fn resolve_case_denied(&self, case_id: &str, mod_id: u64, reason: &str) {
        ModerationStore::resolve_case_denied(self, case_id, mod_id, reason).await;
    }

    async fn fetch_member_trust_profile(&self, guild_id: u64, user_id: u64) -> MemberTrustProfile {
        ModerationStore::fetch_member_trust_profile(self, guild_id, user_id).await
    }

    async fn load_active_scam_image_hashes(&self, hash_version: i16) -> Vec<ScamImageHashRecord> {
        ModerationStore::load_active_scam_image_hashes(self, hash_version).await
    }

    async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
        ModerationStore::insert_scam_image_hashes(self, entries).await
    }

    async fn record_scam_image_hash_hit(&self, hash_id: i64) {
        ModerationStore::record_scam_image_hash_hit(self, hash_id).await;
    }

    async fn revoke_scam_image_hashes_for_case(&self, case_id: &str) -> usize {
        ModerationStore::revoke_scam_image_hashes_for_case(self, case_id).await
    }
}

#[derive(Default)]
struct ScamHashCache {
    loaded_at: Option<Instant>,
    records: Vec<ScamImageHashRecord>,
}

pub struct ModerationSystem<S: ModerationCaseStore = ModerationStore> {
    pub store: S,
    pipeline: ContentModerationPipeline,
    behavior_detector: Option<Arc<BehaviorDetector>>,
    policy: ActionPolicy,
    port: Arc<dyn ModerationPort>,
    config: ModerationSystemConfig,
    scam_hash_cache: tokio::sync::Mutex<ScamHashCache>,
}

impl ModerationSystem {
    pub fn new(
        pool: PgPool,
        pipeline: ContentModerationPipeline,
        policy: ActionPolicy,
        port: Arc<dyn ModerationPort>,
        config: ModerationSystemConfig,
    ) -> Arc<Self> {
        Self::new_with_behavior_detector(pool, pipeline, None, policy, port, config)
    }

    pub fn new_with_behavior_detector(
        pool: PgPool,
        pipeline: ContentModerationPipeline,
        behavior_detector: Option<Arc<BehaviorDetector>>,
        policy: ActionPolicy,
        port: Arc<dyn ModerationPort>,
        config: ModerationSystemConfig,
    ) -> Arc<Self> {
        Self::new_with_store(
            ModerationStore { pool },
            pipeline,
            behavior_detector,
            policy,
            port,
            config,
        )
    }
}

impl<S: ModerationCaseStore> ModerationSystem<S> {
    fn new_with_store(
        store: S,
        pipeline: ContentModerationPipeline,
        behavior_detector: Option<Arc<BehaviorDetector>>,
        policy: ActionPolicy,
        port: Arc<dyn ModerationPort>,
        config: ModerationSystemConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            store,
            pipeline,
            behavior_detector,
            policy,
            port,
            config,
            scam_hash_cache: tokio::sync::Mutex::new(ScamHashCache::default()),
        })
    }

    async fn active_scam_image_hashes(&self) -> Vec<ScamImageHashRecord> {
        {
            let cache = self.scam_hash_cache.lock().await;
            if cache
                .loaded_at
                .is_some_and(|at| at.elapsed() < SCAM_HASH_CACHE_TTL)
            {
                return cache.records.clone();
            }
        }
        let records = self
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await;
        let mut cache = self.scam_hash_cache.lock().await;
        cache.loaded_at = Some(Instant::now());
        cache.records = records.clone();
        records
    }

    async fn invalidate_scam_hash_cache(&self) {
        self.scam_hash_cache.lock().await.loaded_at = None;
    }

    async fn match_known_scam_images(
        &self,
        event: &dl_discord::MessageEvent,
    ) -> Option<(HashMatch, ImageFingerprint, Vec<ModerationEvidenceFile>)> {
        if event.image_attachment_urls.is_empty() {
            return None;
        }
        let known = self.active_scam_image_hashes().await;
        if known.is_empty() {
            return None;
        }
        let files = self
            .port
            .mirror_evidence_images(&event.image_attachment_urls)
            .await;
        if files.is_empty() {
            return None;
        }
        for file in &files {
            if let Some(fp) = compute_image_fingerprint(&file.data) {
                if let Some(matched) = find_best_match(&fp, &known) {
                    return Some((matched, fp, files));
                }
            }
        }
        None
    }

    async fn persist_learned_image_hashes(
        &self,
        case_id: &str,
        category: &str,
        source: &str,
        files: &[ModerationEvidenceFile],
    ) {
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for file in files {
            let Some(fp) = compute_image_fingerprint(&file.data) else {
                continue;
            };
            if !seen.insert(fp.sha256.clone()) {
                continue;
            }
            entries.push(NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256,
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: case_id.to_string(),
                category: category.to_string(),
                source: source.to_string(),
            });
        }
        if entries.is_empty() {
            return;
        }
        let inserted = self.store.insert_scam_image_hashes(&entries).await;
        if inserted > 0 {
            self.invalidate_scam_hash_cache().await;
            tracing::info!(
                case_id,
                inserted,
                hash_version = CURRENT_HASH_VERSION,
                source,
                "Moderation: Scam-Bild-Hashes gespeichert"
            );
        }
    }

    pub fn config(&self) -> &ModerationSystemConfig {
        &self.config
    }

    pub async fn handle_message(self: &Arc<Self>, event: &dl_discord::MessageEvent) {
        self.handle_event(event, false).await;
    }

    pub async fn handle_edit(self: &Arc<Self>, event: &dl_discord::MessageEvent) {
        self.handle_event(event, true).await;
    }

    async fn handle_event(self: &Arc<Self>, event: &dl_discord::MessageEvent, is_edit: bool) {
        let Some(guild_id) = event.guild_id else {
            return;
        };
        if !event.author_staff_status_known {
            tracing::warn!(
                guild_id,
                user_id = event.author_id,
                "Moderation: Staff-Status nicht im Cache, fail-closed skip"
            );
            return;
        }
        if event.author_is_staff || event.author_is_admin || event.author_can_manage_messages {
            return;
        }
        if event.content.trim().is_empty() && event.attachment_count == 0 {
            return;
        }

        let behavior_outcome = if let Some(detector) = &self.behavior_detector {
            detector.detect(guild_id, event, is_edit).await
        } else {
            DetectOutcome::Ignore
        };
        if let DetectOutcome::Cleanup = behavior_outcome {
            if self.config.enforce {
                let deleted = self
                    .port
                    .delete_message(
                        event.channel_id,
                        event.message_id,
                        "Automatische Moderation: Restwelle entfernt",
                    )
                    .await;
                let wave_deleted = if let Some(detector) = &self.behavior_detector {
                    detector.note_cleanup_delete(event.author_id, deleted).await
                } else {
                    0
                };
                if deleted {
                    tracing::info!(
                        guild_id,
                        channel_id = event.channel_id,
                        message_id = event.message_id,
                        user_id = event.author_id,
                        wave_deleted,
                        "Moderation: Restwelle-Nachricht entfernt (kein neuer Case)"
                    );
                } else {
                    tracing::warn!(
                        guild_id,
                        channel_id = event.channel_id,
                        message_id = event.message_id,
                        user_id = event.author_id,
                        wave_deleted,
                        "Moderation: Restwelle-Nachricht konnte nicht entfernt werden"
                    );
                }
            }
            return;
        }
        let behavior_signal = behavior_outcome.into_signal();
        let foreign_invite_verdict = behavior_signal
            .as_ref()
            .filter(|signal| {
                signal.trigger_type == BehaviorTriggerType::ForeignInvite
                    && self.config.scan_channel_ids.contains(&event.channel_id)
            })
            .map(behavior_verdict);
        if let Some(verdict) = foreign_invite_verdict {
            let decision = PolicyDecision::AutoExecute {
                action: ModerationAction::DeleteOnly,
                timeout_minutes: 0,
            };
            log_judge_decision(
                event,
                &decision,
                Some(PolicyDecisionSource::Behavior),
                None,
                behavior_signal.as_ref(),
            );
            self.persist_execute_and_post(
                guild_id,
                event,
                verdict,
                behavior_signal,
                decision,
                None,
                None,
            )
            .await;
            return;
        }

        if let Some((matched, _fp, evidence_files)) = self.match_known_scam_images(event).await {
            self.store.record_scam_image_hash_hit(matched.record.id).await;
            let profile = self
                .store
                .fetch_member_trust_profile(guild_id, event.author_id)
                .await;
            let action = if profile.lookup_known {
                profile.sanction_for_confirmed_scam()
            } else {
                ModerationAction::Timeout
            };
            let decision = PolicyDecision::AutoExecute {
                action,
                timeout_minutes: self.policy.config().timeout_minutes,
            };
            let verdict = known_scam_hash_verdict(&matched);
            let hash_learning_source = match matched.kind {
                HashMatchKind::ExactSha256 => None,
                HashMatchKind::Perceptual { .. } => Some("hash_match_variant"),
            };
            log_judge_decision(
                event,
                &decision,
                Some(PolicyDecisionSource::Content),
                None,
                behavior_signal.as_ref(),
            );
            self.persist_execute_and_post(
                guild_id,
                event,
                verdict,
                behavior_signal,
                decision,
                Some(evidence_files),
                hash_learning_source,
            )
            .await;
            return;
        }

        let Some(signal) = behavior_signal.as_ref() else {
            return;
        };
        let input = moderation_input_for_event(event, Some(signal));
        let content_evaluation = if input.content.trim().is_empty() && input.image_urls.is_empty() {
            None
        } else {
            Some(
                self.pipeline
                    .evaluate_behavior_trigger(&input, signal.trigger_label())
                    .await,
            )
        };
        let content_verdict = content_evaluation
            .as_ref()
            .and_then(|evaluation| evaluation.verdict.as_ref());
        let outcome = self
            .policy
            .decide_combined_outcome(content_verdict, behavior_signal.as_ref());
        let source = outcome.source;
        let ai_confirmed = content_verdict.is_some_and(|v| !v.ai_unavailable());
        let decision = if matches!(
            outcome.decision,
            PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout | ModerationAction::Ban,
                ..
            }
        ) {
            if ai_confirmed {
                let profile = self
                    .store
                    .fetch_member_trust_profile(guild_id, event.author_id)
                    .await;
                self.policy
                    .apply_member_trust(outcome.decision, &profile, true)
            } else {
                self.policy.apply_member_trust(
                    outcome.decision,
                    &MemberTrustProfile::unknown(),
                    false,
                )
            }
        } else {
            outcome.decision
        };
        log_judge_decision(
            event,
            &decision,
            source,
            content_evaluation.as_ref(),
            behavior_signal.as_ref(),
        );
        if matches!(decision, PolicyDecision::Ignore) {
            self.persist_non_action_decision(
                guild_id,
                event,
                content_evaluation.as_ref(),
                behavior_signal.as_ref(),
                "ignored",
            )
            .await;
            return;
        };

        let verdict = match source {
            Some(PolicyDecisionSource::Content) => content_verdict.cloned(),
            Some(PolicyDecisionSource::Behavior) | None => content_verdict
                .cloned()
                .or_else(|| behavior_signal.as_ref().map(behavior_verdict)),
        };
        let verdict = verdict.map(mark_heuristic_decision);
        let Some(verdict) = verdict else {
            let input =
                ModerationInput::new(event.content.clone(), event.image_attachment_urls.clone())
                    .trigger_preview();
            let verdict = policy_decision_label(&decision);
            let reason = "decision_without_verdict";
            tracing::error!(
                guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.author_id,
                input = %input,
                verdict = %verdict,
                reason = %reason,
                "Moderation: Policy-Entscheidung ohne Urteil"
            );
            self.persist_non_action_decision(
                guild_id,
                event,
                content_evaluation.as_ref(),
                behavior_signal.as_ref(),
                "decision_unresolved",
            )
            .await;
            return;
        };
        let hash_learning_source = if ai_confirmed
            && verdict.verification.category.is_high_damage()
            && matches!(
                decision,
                PolicyDecision::AutoExecute {
                    action: ModerationAction::Timeout | ModerationAction::Ban,
                    ..
                }
            ) {
            Some("ai_verified")
        } else {
            None
        };
        self.persist_execute_and_post(
            guild_id,
            event,
            verdict,
            behavior_signal,
            decision,
            None,
            hash_learning_source,
        )
        .await;
    }

    async fn persist_non_action_decision(
        &self,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        content_evaluation: Option<&ContentModerationEvaluation>,
        behavior_signal: Option<&BehaviorSignal>,
        action: &str,
    ) {
        let Some(verdict) = non_action_verdict(event, content_evaluation, behavior_signal) else {
            return;
        };
        let draft = self.case_draft(
            guild_id,
            event,
            &verdict,
            behavior_signal,
            action,
            &PolicyDecision::Ignore,
        );
        if self.store.insert_case(draft).await.is_none() {
            tracing::warn!(
                guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.author_id,
                action,
                "Moderation: Nicht-Aktions-Entscheidung konnte nicht persistiert werden"
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_execute_and_post(
        &self,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        verdict: ModerationVerdict,
        behavior_signal: Option<BehaviorSignal>,
        decision: PolicyDecision,
        prefetched_evidence: Option<Vec<ModerationEvidenceFile>>,
        hash_learning_source: Option<&'static str>,
    ) {
        let action = match decision {
            PolicyDecision::AutoExecute { .. } => "auto_execute",
            PolicyDecision::Proposal { .. } => "proposed",
            PolicyDecision::Ignore => "ignored",
        };
        let is_hash_match = verdict.trigger == KNOWN_SCAM_HASH_TRIGGER;
        let is_takeover = is_hash_match
            || behavior_signal
                .as_ref()
                .map(|signal| signal.trigger_type == BehaviorTriggerType::AccountTakeover)
                .unwrap_or(false);
        let draft = self.case_draft(
            guild_id,
            event,
            &verdict,
            behavior_signal.as_ref(),
            action,
            &decision,
        );
        let case_category = draft.category.clone();
        let Some(case_id) = self.store.insert_case(draft).await else {
            tracing::warn!(
                guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.author_id,
                action,
                "Moderation: Case konnte nicht persistiert werden; Aktion/Review-Post werden uebersprungen"
            );
            return;
        };

        let evidence_files = match prefetched_evidence {
            Some(files) => files,
            None => {
                self.port
                    .mirror_evidence_images(&evidence_image_urls(event, behavior_signal.as_ref()))
                    .await
            }
        };
        let evidence_file_count = evidence_files.len();
        if self.config.enforce {
            if let Some(source) = hash_learning_source {
                self.persist_learned_image_hashes(&case_id, &case_category, source, &evidence_files)
                    .await;
            }
        }
        let mut executed_actions = Vec::new();
        if let PolicyDecision::AutoExecute {
            action,
            timeout_minutes,
        } = decision
        {
            if self.config.enforce {
                let delete_targets = auto_delete_targets(event, behavior_signal.as_ref());
                let mut deleted_count = 0usize;
                for (channel_id, message_id) in &delete_targets {
                    let deleted = self
                        .port
                        .delete_message(
                            *channel_id,
                            *message_id,
                            "Automatische Moderation: Nachricht entfernt",
                        )
                        .await;
                    if deleted {
                        deleted_count += 1;
                    }
                }
                let deleted = deleted_count == delete_targets.len();
                executed_actions.push(if delete_targets.len() == 1 {
                    format!("delete:{}", if deleted { "ok" } else { "failed" })
                } else {
                    format!("delete:{deleted_count}/{}", delete_targets.len())
                });
                let action_ok = match action {
                    ModerationAction::DeleteOnly => {
                        let notice_sent = if deleted {
                            self.port
                                .send_moderation_notice(
                                    event.channel_id,
                                    event.author_id,
                                    FOREIGN_INVITE_NOTICE,
                                )
                                .await
                        } else {
                            false
                        };
                        executed_actions.push(format!(
                            "notice:{}",
                            if notice_sent { "ok" } else { "failed" }
                        ));
                        true
                    }
                    ModerationAction::Timeout => {
                        let timed_out = self
                            .port
                            .timeout_member(
                                guild_id,
                                event.author_id,
                                timeout_minutes,
                                "Automatische Moderation: Timeout",
                            )
                            .await;
                        executed_actions.push(format!(
                            "timeout:{}",
                            if timed_out { "ok" } else { "failed" }
                        ));
                        if timed_out && is_takeover {
                            let dm_sent = self
                                .port
                                .send_takeover_dm(
                                    event.author_id,
                                    &takeover_dm_text(timeout_minutes, &case_id),
                                )
                                .await;
                            executed_actions
                                .push(format!("dm:{}", if dm_sent { "ok" } else { "failed" }));
                        }
                        timed_out
                    }
                    ModerationAction::Ban => {
                        let banned = self
                            .port
                            .ban_member(guild_id, event.author_id, "Automatische Moderation: Bann")
                            .await;
                        executed_actions
                            .push(format!("ban:{}", if banned { "ok" } else { "failed" }));
                        banned
                    }
                };
                let enforcement_ok = deleted && action_ok;
                let final_action = match (action, enforcement_ok) {
                    (ModerationAction::DeleteOnly, true) => "auto_delete",
                    (ModerationAction::Timeout, true) => "auto_timeout",
                    (ModerationAction::Ban, true) => "auto_ban",
                    (ModerationAction::DeleteOnly, false) => "auto_delete_failed",
                    (ModerationAction::Timeout, false) => "auto_timeout_failed",
                    (ModerationAction::Ban, false) => "auto_ban_failed",
                };
                self.store.update_case_action(&case_id, final_action).await;
                if is_takeover && enforcement_ok {
                    if let Some(detector) = &self.behavior_detector {
                        detector.arm_takeover_cleanup(event.author_id).await;
                    }
                }
            } else {
                executed_actions.push("shadow:no_action".to_string());
                self.store
                    .update_case_action(&case_id, "auto_execute_shadow")
                    .await;
            }
        }

        let embed = build_compact_case_embed(&CompactCaseEmbedInput {
            guild_id,
            channel_id: event.channel_id,
            message_id: event.message_id,
            user_id: event.author_id,
            user_tag: event.author_display_name.clone(),
            verdict,
            behavior_signal,
            policy_decision: decision.clone(),
            executed_actions,
            mirrored_image_count: evidence_file_count,
        });
        let components = build_case_components(&case_id, &decision);
        if let Some(message_id) = self
            .port
            .post_moderation_case(
                self.config.moderation_channel_id,
                embed,
                components,
                evidence_files,
            )
            .await
        {
            self.store.set_review_message(&case_id, message_id).await;
        }
    }

    fn case_draft(
        &self,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        verdict: &ModerationVerdict,
        behavior_signal: Option<&BehaviorSignal>,
        action: &str,
        policy_decision: &PolicyDecision,
    ) -> CaseDraft {
        let source = match behavior_signal {
            Some(signal)
                if verdict.trigger == signal.trigger_label()
                    && verdict.verification.reason == signal.reason_code =>
            {
                "behavior"
            }
            Some(_) => "content+behavior",
            None if verdict.trigger == KNOWN_SCAM_HASH_TRIGGER => "image_hash",
            None => "content",
        };
        let trigger_type = if verdict.trigger == KNOWN_SCAM_HASH_TRIGGER {
            Some(KNOWN_SCAM_HASH_TRIGGER.to_string())
        } else {
            behavior_signal
                .map(|signal| signal.trigger_label().to_string())
                .or_else(|| Some("content".to_string()))
        };
        CaseDraft {
            guild_id,
            channel_id: event.channel_id,
            message_id: event.message_id,
            user_id: event.author_id,
            user_tag: event.author_display_name.clone(),
            content: event.content.clone(),
            category: effective_category_label(verdict, behavior_signal),
            confidence: verdict.verification.confidence,
            reason: verdict.verification.reason.clone(),
            action: action.to_string(),
            source: source.to_string(),
            trigger_type,
            attachments: event
                .attachments
                .iter()
                .map(|attachment| CaseAttachment {
                    url: attachment.url.clone(),
                    content_type: attachment.content_type.clone(),
                    filename: attachment.filename.clone(),
                })
                .collect(),
            ai_raw_json: serde_json::json!({
                "analysis": {
                    "category": verdict.analysis.category.as_label(),
                    "confidence": verdict.analysis.confidence,
                    "reason": verdict.analysis.reason,
                    "raw": verdict.analysis.raw_json,
                },
                "verification": {
                    "confirmed": verdict.verification.confirmed,
                    "category": verdict.verification.category.as_label(),
                    "confidence": verdict.verification.confidence,
                    "reason": verdict.verification.reason,
                    "raw": verdict.verification.raw_json,
                },
                "trigger": verdict.trigger,
                "behavior": behavior_signal.map(behavior_signal_raw),
                "policy": {
                    "action": action,
                    "timeout_minutes": policy_timeout_minutes(policy_decision),
                },
            })
            .to_string(),
            timeout_minutes: policy_timeout_minutes(policy_decision),
            escalated_with_context: false,
        }
    }

    pub async fn accept_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(case) = self.store.fetch_case(case_id).await else {
            return ReviewOutcome::NotFound;
        };
        if case_already_handled(&case.action) {
            return ReviewOutcome::AlreadyHandled;
        }
        let targets = case_delete_targets(&case);
        let mut deleted_count = 0usize;
        for (channel_id, message_id) in &targets {
            if self
                .port
                .delete_message(
                    *channel_id,
                    *message_id,
                    "Von Moderator bestätigt: Nachricht entfernt",
                )
                .await
            {
                deleted_count += 1;
            }
        }
        let is_takeover = case.trigger_type.as_deref() == Some("account_takeover");
        let timeout_minutes = if is_takeover {
            self.policy.config().timeout_minutes
        } else {
            case.timeout_minutes
                .filter(|minutes| *minutes > 0)
                .unwrap_or_else(|| self.policy.config().timeout_minutes)
        };
        let timed_out = self
            .port
            .timeout_member(
                case.guild_id,
                case.user_id,
                timeout_minutes,
                "Von Moderator bestätigt: Timeout",
            )
            .await;
        if timed_out && is_takeover {
            let _ = self
                .port
                .send_takeover_dm(case.user_id, &takeover_dm_text(timeout_minutes, case_id))
                .await;
            if let Some(detector) = &self.behavior_detector {
                detector.arm_takeover_cleanup(case.user_id).await;
            }
        }
        if is_hashable_mod_confirmed_case(&case) {
            let files = self.port.mirror_evidence_images(&case.image_urls).await;
            let category = hash_category_for_case(&case);
            self.persist_learned_image_hashes(case_id, category, "mod_accepted", &files)
                .await;
        }
        self.store.resolve_case(case_id, "accepted", mod_id).await;
        if targets.len() > 1 {
            ReviewOutcome::Done(format!(
                "Übernommen — {deleted_count}/{} Nachrichten gelöscht und Timeout gesetzt.",
                targets.len()
            ))
        } else {
            ReviewOutcome::Done("Übernommen — Nachricht gelöscht und Timeout gesetzt.".to_string())
        }
    }

    pub async fn ban_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(case) = self.store.fetch_case(case_id).await else {
            return ReviewOutcome::NotFound;
        };
        if case_already_handled(&case.action) {
            return ReviewOutcome::AlreadyHandled;
        }
        let targets = case_delete_targets(&case);
        let mut deleted_count = 0usize;
        for (channel_id, message_id) in &targets {
            if self
                .port
                .delete_message(
                    *channel_id,
                    *message_id,
                    "Von Moderator bestätigt: Nachricht entfernt (Bann)",
                )
                .await
            {
                deleted_count += 1;
            }
        }
        let banned = self
            .port
            .ban_member(case.guild_id, case.user_id, "Von Moderator bestätigt: Bann")
            .await;
        if banned && case.trigger_type.as_deref() == Some("account_takeover") {
            if let Some(detector) = &self.behavior_detector {
                detector.arm_takeover_cleanup(case.user_id).await;
            }
        }
        if is_hashable_mod_confirmed_case(&case) {
            let files = self.port.mirror_evidence_images(&case.image_urls).await;
            let category = hash_category_for_case(&case);
            self.persist_learned_image_hashes(case_id, category, "mod_banned", &files)
                .await;
        }
        self.store.resolve_case(case_id, "banned", mod_id).await;
        if targets.len() > 1 {
            ReviewOutcome::Done(format!(
                "Gebannt — {deleted_count}/{} Nachrichten gelöscht.",
                targets.len()
            ))
        } else {
            ReviewOutcome::Done("Gebannt — Nachricht gelöscht.".to_string())
        }
    }

    pub async fn deny_case(&self, case_id: &str, mod_id: u64, reason: &str) -> ReviewOutcome {
        let Some(case) = self.store.fetch_case(case_id).await else {
            return ReviewOutcome::NotFound;
        };
        if case_already_handled(&case.action) {
            return ReviewOutcome::AlreadyHandled;
        }
        if self
            .store
            .revoke_scam_image_hashes_for_case(case_id)
            .await
            > 0
        {
            self.invalidate_scam_hash_cache().await;
        }
        self.store
            .resolve_case_denied(case_id, mod_id, reason)
            .await;
        ReviewOutcome::Done("Verworfen — keine Aktion, Nachricht bleibt.".to_string())
    }

    pub async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(case) = self.store.fetch_case(case_id).await else {
            return ReviewOutcome::NotFound;
        };
        if matches!(case.action.as_str(), "timeout_reversed" | "denied") {
            return ReviewOutcome::AlreadyHandled;
        }
        let ok = self
            .port
            .untimeout_member(
                case.guild_id,
                case.user_id,
                "Timeout durch Moderator aufgehoben",
            )
            .await;
        if !ok {
            tracing::warn!(
                case_id,
                guild_id = case.guild_id,
                user_id = case.user_id,
                mod_id,
                "Moderation: Timeout-Aufhebung fehlgeschlagen"
            );
            return ReviewOutcome::Done(
                "Timeout konnte nicht aufgehoben werden. Bitte erneut versuchen.".to_string(),
            );
        }
        if let Some(detector) = &self.behavior_detector {
            detector
                .clear_user_after_moderator_reversal(case.user_id)
                .await;
        }
        if self
            .store
            .revoke_scam_image_hashes_for_case(case_id)
            .await
            > 0
        {
            self.invalidate_scam_hash_cache().await;
        }
        self.store
            .resolve_case(case_id, "timeout_reversed", mod_id)
            .await;
        ReviewOutcome::Done("Timeout aufgehoben.".to_string())
    }

    pub async fn unban_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(case) = self.store.fetch_case(case_id).await else {
            return ReviewOutcome::NotFound;
        };
        if matches!(case.action.as_str(), "unbanned" | "denied") {
            return ReviewOutcome::AlreadyHandled;
        }
        let ok = self
            .port
            .unban_member(
                case.guild_id,
                case.user_id,
                "Bann durch Moderator aufgehoben",
            )
            .await;
        if !ok {
            tracing::warn!(
                case_id,
                guild_id = case.guild_id,
                user_id = case.user_id,
                mod_id,
                "Moderation: Entbannen fehlgeschlagen"
            );
            return ReviewOutcome::Done(
                "Entbannen ist fehlgeschlagen. Bitte erneut versuchen.".to_string(),
            );
        }
        if let Some(detector) = &self.behavior_detector {
            detector
                .clear_user_after_moderator_reversal(case.user_id)
                .await;
        }
        if self
            .store
            .revoke_scam_image_hashes_for_case(case_id)
            .await
            > 0
        {
            self.invalidate_scam_hash_cache().await;
        }
        self.store.resolve_case(case_id, "unbanned", mod_id).await;
        ReviewOutcome::Done("Entbannt.".to_string())
    }
}

fn log_judge_decision(
    event: &dl_discord::MessageEvent,
    decision: &PolicyDecision,
    source: Option<PolicyDecisionSource>,
    content_evaluation: Option<&ContentModerationEvaluation>,
    behavior_signal: Option<&BehaviorSignal>,
) {
    let input = ModerationInput::new(event.content.clone(), event.image_attachment_urls.clone())
        .trigger_preview();
    let verdict = policy_decision_label(decision);
    let source = policy_source_label(source);
    let (category, confidence, reason) =
        decision_details(source, content_evaluation, behavior_signal);
    tracing::info!(
        guild_id = event.guild_id,
        channel_id = event.channel_id,
        message_id = event.message_id,
        user_id = event.author_id,
        input = %input,
        verdict = %verdict,
        category = %category,
        confidence,
        reason = %reason,
        source,
        "Moderation: Judge-Entscheidung"
    );
}

fn non_action_verdict(
    event: &dl_discord::MessageEvent,
    content_evaluation: Option<&ContentModerationEvaluation>,
    behavior_signal: Option<&BehaviorSignal>,
) -> Option<ModerationVerdict> {
    if let Some(evaluation) = content_evaluation {
        if let Some(verdict) = evaluation.verdict.as_ref() {
            return Some(verdict.clone());
        }
        let analysis = evaluation.analysis.clone();
        return Some(ModerationVerdict {
            verification: VerificationDecision {
                confirmed: false,
                category: analysis.category.clone(),
                confidence: analysis.confidence,
                reason: analysis.reason.clone(),
                raw_json: analysis.raw_json.clone(),
            },
            analysis,
            trigger: ModerationInput::new(
                event.content.clone(),
                event.image_attachment_urls.clone(),
            )
            .trigger_preview(),
        });
    }
    behavior_signal.map(behavior_verdict)
}

fn decision_details(
    _source: &str,
    content_evaluation: Option<&ContentModerationEvaluation>,
    behavior_signal: Option<&BehaviorSignal>,
) -> (String, f64, String) {
    if let Some(evaluation) = content_evaluation {
        if let Some(verdict) = evaluation.verdict.as_ref() {
            return (
                verdict.verification.category.as_label().to_string(),
                verdict.verification.confidence,
                verdict.verification.reason.clone(),
            );
        }
        return (
            evaluation.analysis.category.as_label().to_string(),
            evaluation.analysis.confidence,
            evaluation.analysis.reason.clone(),
        );
    }
    if let Some(signal) = behavior_signal {
        return (
            signal.trigger_label().to_string(),
            1.0,
            signal.reason_code.clone(),
        );
    }
    ("none".to_string(), 0.0, "not_evaluated".to_string())
}

fn policy_decision_label(decision: &PolicyDecision) -> &'static str {
    match decision {
        PolicyDecision::Ignore => "ignore",
        PolicyDecision::Proposal { .. } => "proposal",
        PolicyDecision::AutoExecute {
            action: ModerationAction::DeleteOnly,
            ..
        } => "auto_delete",
        PolicyDecision::AutoExecute {
            action: ModerationAction::Timeout,
            ..
        } => "auto_timeout",
        PolicyDecision::AutoExecute {
            action: ModerationAction::Ban,
            ..
        } => "auto_ban",
    }
}

fn policy_source_label(source: Option<PolicyDecisionSource>) -> &'static str {
    match source {
        Some(PolicyDecisionSource::Content) => "content",
        Some(PolicyDecisionSource::Behavior) => "behavior",
        None => "none",
    }
}

fn mark_heuristic_decision(mut verdict: ModerationVerdict) -> ModerationVerdict {
    if verdict.ai_unavailable() {
        verdict.verification.reason = HEURISTIC_DECISION_REASON.to_string();
    } else if verdict.input_unanalysable() {
        verdict.verification.reason = UNANALYSABLE_IMAGE_REVIEW_REASON.to_string();
    } else if verdict.verification_missing() {
        verdict.verification.reason = UNVERIFIED_REVIEW_REASON.to_string();
    }
    verdict
}

fn takeover_dm_text(timeout_minutes: i64, case_id: &str) -> String {
    format!(
        "Du wurdest auf der Deutschen Deadlock Community vorübergehend stummgeschaltet ({}).\nGrund: Auf deinem Account wurde eine verdächtige Scam-Nachricht erkannt. Falls dein Account gehackt wurde, melde dich bitte beim Mod-Team, sobald du ihn zurück hast.\nCase: {case_id}",
        timeout_duration_label(timeout_minutes)
    )
}

fn timeout_duration_label(minutes: i64) -> String {
    match minutes {
        1440 => "24 Stunden".to_string(),
        60 => "1 Stunde".to_string(),
        minutes if minutes % 1440 == 0 => format!("{} Tage", minutes / 1440),
        minutes if minutes % 60 == 0 => format!("{} Stunden", minutes / 60),
        minutes => format!("{minutes} Minuten"),
    }
}

fn auto_delete_targets(
    event: &dl_discord::MessageEvent,
    behavior_signal: Option<&BehaviorSignal>,
) -> Vec<(u64, u64)> {
    let mut targets = Vec::new();
    if let Some(signal) = behavior_signal {
        for message in &signal.messages {
            if !targets
                .iter()
                .any(|(_, message_id)| *message_id == message.message_id)
            {
                targets.push((message.channel_id, message.message_id));
            }
        }
    }
    if !targets
        .iter()
        .any(|(_, message_id)| *message_id == event.message_id)
    {
        targets.push((event.channel_id, event.message_id));
    }
    targets
}

fn push_unique_image(urls: &mut Vec<String>, url: &str) {
    let key = crate::behavior_detector::attachment_key(url);
    if !urls
        .iter()
        .any(|seen| crate::behavior_detector::attachment_key(seen) == key)
    {
        urls.push(url.to_string());
    }
}

fn moderation_input_for_event(
    event: &dl_discord::MessageEvent,
    behavior_signal: Option<&BehaviorSignal>,
) -> ModerationInput {
    let mut image_urls = Vec::new();
    if let Some(signal) = behavior_signal {
        for message in &signal.messages {
            if let Some(url) = message.image_urls.first() {
                push_unique_image(&mut image_urls, url);
            }
        }
        for message in &signal.messages {
            for url in &message.image_urls {
                push_unique_image(&mut image_urls, url);
            }
        }
    }
    for url in &event.image_attachment_urls {
        push_unique_image(&mut image_urls, url);
    }
    ModerationInput::new(event.content.clone(), image_urls)
}

fn evidence_image_urls(
    event: &dl_discord::MessageEvent,
    behavior_signal: Option<&BehaviorSignal>,
) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(signal) = behavior_signal {
        for url in &signal.evidence.image_urls {
            push_unique_image(&mut urls, url);
        }
    }
    for url in &event.image_attachment_urls {
        push_unique_image(&mut urls, url);
    }
    urls
}

fn behavior_verdict(signal: &BehaviorSignal) -> ModerationVerdict {
    let raw = behavior_signal_raw(signal).to_string();
    ModerationVerdict {
        analysis: ContentAnalysis {
            category: ModerationCategory::Other,
            confidence: 1.0,
            reason: signal.reason_code.clone(),
            raw_json: raw.clone(),
        },
        verification: VerificationDecision {
            confirmed: true,
            category: ModerationCategory::Other,
            confidence: 1.0,
            reason: signal.reason_code.clone(),
            raw_json: raw,
        },
        trigger: signal.trigger_label().to_string(),
    }
}

fn effective_category_label(
    verdict: &ModerationVerdict,
    behavior_signal: Option<&BehaviorSignal>,
) -> String {
    if let Some(signal) = behavior_signal {
        if verdict.trigger == signal.trigger_label()
            && verdict.verification.reason == signal.reason_code
        {
            return signal.trigger_label().to_string();
        }
    }
    verdict.verification.category.as_label().to_string()
}

fn policy_timeout_minutes(decision: &PolicyDecision) -> Option<i64> {
    match decision {
        PolicyDecision::AutoExecute {
            timeout_minutes, ..
        }
        | PolicyDecision::Proposal { timeout_minutes } => Some(*timeout_minutes),
        PolicyDecision::Ignore => None,
    }
}

fn behavior_signal_raw(signal: &BehaviorSignal) -> Value {
    let messages: Vec<Value> = signal
        .messages
        .iter()
        .map(|message| {
            serde_json::json!({
                "channel_id": message.channel_id,
                "message_id": message.message_id,
            })
        })
        .collect();
    serde_json::json!({
        "source": signal.source_label(),
        "trigger_type": signal.trigger_label(),
        "severity": signal.severity.as_label(),
        "action_hint": signal.action_hint.as_label(),
        "reason_code": &signal.reason_code,
        "account_is_new": signal.account_is_new,
        "messages": messages,
        "evidence": {
            "window_seconds": signal.evidence.window_seconds,
            "channel_ids": &signal.evidence.channel_ids,
            "message_ids": &signal.evidence.message_ids,
            "message_count": signal.evidence.message_count,
            "attachment_count": signal.evidence.attachment_count,
            "image_count": signal.evidence.image_count,
            "keyword_hit": signal.evidence.keyword_hit,
            "account_age_hours": signal.evidence.account_age_hours,
            "join_age_hours": signal.evidence.join_age_hours,
            "invite_code": &signal.evidence.invite_code,
            "image_urls": &signal.evidence.image_urls,
        }
    })
}

fn known_scam_hash_verdict(matched: &HashMatch) -> ModerationVerdict {
    let category = match ModerationCategory::from_label(&matched.record.category) {
        cat if cat.is_high_damage() => cat,
        _ => ModerationCategory::Scam,
    };
    let reason = format!(
        "Bekanntes Scam-Bild erkannt ({}, Hash v{}, Referenz-Case {})",
        matched.kind.label(),
        matched.record.hash_version,
        matched.record.case_id
    );
    let raw = serde_json::json!({
        "hash_id": matched.record.id,
        "hash_version": matched.record.hash_version,
        "matched_sha256": matched.record.sha256,
        "match_kind": matched.kind.label(),
        "reference_case_id": matched.record.case_id,
    })
    .to_string();
    ModerationVerdict {
        analysis: ContentAnalysis {
            category: category.clone(),
            confidence: 1.0,
            reason: reason.clone(),
            raw_json: raw.clone(),
        },
        verification: VerificationDecision {
            confirmed: true,
            category,
            confidence: 1.0,
            reason,
            raw_json: raw,
        },
        trigger: KNOWN_SCAM_HASH_TRIGGER.to_string(),
    }
}

fn case_delete_targets(case: &CaseRecord) -> Vec<(u64, u64)> {
    let mut targets = Vec::new();
    for &(channel_id, message_id) in &case.wave_messages {
        if !targets.iter().any(|(_, existing)| *existing == message_id) {
            targets.push((channel_id, message_id));
        }
    }
    if !targets
        .iter()
        .any(|(_, existing)| *existing == case.message_id)
    {
        targets.push((case.channel_id, case.message_id));
    }
    targets
}

fn is_hashable_mod_confirmed_case(case: &CaseRecord) -> bool {
    if case.image_urls.is_empty() {
        return false;
    }
    let high_damage = ModerationCategory::from_label(&case.category).is_high_damage();
    let image_trigger = matches!(
        case.trigger_type.as_deref(),
        Some("account_takeover" | "image_multichannel" | "burst_rate" | "young_account_burst")
    );
    high_damage || image_trigger
}

fn hash_category_for_case(case: &CaseRecord) -> &'static str {
    let parsed = ModerationCategory::from_label(&case.category);
    if parsed.is_high_damage() {
        parsed.as_label()
    } else {
        ModerationCategory::Scam.as_label()
    }
}

fn case_already_handled(action: &str) -> bool {
    matches!(
        action,
        "accepted" | "denied" | "banned" | "timeout_reversed" | "unbanned"
    )
}

pub fn spawn(
    moderator: Arc<ModerationSystem>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let creates = dispatcher.subscribe_messages();
    let edits = dispatcher.subscribe_message_edits();
    let (queue, mut pending) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(drain_gateway(creates, edits, queue));
    tokio::spawn(async move {
        let mut edit_versions = EditVersions::default();
        while let Some((event, is_edit)) = pending.recv().await {
            if !is_edit {
                moderator.handle_message(&event).await;
            } else if edit_versions.is_new(&event) {
                moderator.handle_edit(&event).await;
            }
        }
    })
}

async fn drain_gateway(
    mut creates: tokio::sync::broadcast::Receiver<dl_discord::MessageEvent>,
    mut edits: tokio::sync::broadcast::Receiver<dl_discord::MessageEvent>,
    queue: tokio::sync::mpsc::UnboundedSender<(dl_discord::MessageEvent, bool)>,
) {
    loop {
        let (received, is_edit) = tokio::select! {
            biased;
            received = creates.recv() => (received, false),
            received = edits.recv() => (received, true),
        };
        match received {
            Ok(event) => {
                if queue.send((event, is_edit)).is_err() {
                    break;
                }
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                tracing::error!(
                    skipped,
                    is_edit,
                    "Moderation: Gateway-Ereignisse verloren, Empfang kam nicht hinterher"
                );
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}

const EDIT_VERSIONS_MAX: usize = 4096;

#[derive(Default)]
struct EditVersions {
    seen: std::collections::VecDeque<(u64, u64)>,
}

impl EditVersions {
    fn is_new(&mut self, event: &dl_discord::MessageEvent) -> bool {
        let version = (event.message_id, edit_fingerprint(event));
        if self.seen.contains(&version) {
            return false;
        }
        if self.seen.len() >= EDIT_VERSIONS_MAX {
            self.seen.pop_front();
        }
        self.seen.push_back(version);
        true
    }
}

fn edit_fingerprint(event: &dl_discord::MessageEvent) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    event.content.hash(&mut hasher);
    for attachment in &event.attachments {
        crate::behavior_detector::attachment_key(&attachment.url).hash(&mut hasher);
        attachment.content_type.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action_policy::ActionPolicyConfig;
    use crate::behavior_detector::{
        BehaviorActionHint, BehaviorDetectorPort, BehaviorEvidence, BehaviorSeverity, RecentMessage,
    };
    use crate::content_analyzer::test_support::LogCapture;
    use crate::content_analyzer::{ContentAnalyzer, ContentAnalyzerConfig};
    use crate::content_verifier::ContentVerifier;
    use sqlx::postgres::PgPoolOptions;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Mutex;

    #[derive(Default)]
    struct StaticText {
        responses: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl dl_ai::TextGenerator for StaticText {
        async fn generate_text(&self, _request: dl_ai::GenerateRequest) -> Option<String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.responses.lock().await.pop()
        }
    }

    #[derive(Default)]
    struct StaticVision {
        responses: Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for StaticVision {
        async fn generate_multimodal(
            &self,
            _request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.responses.lock().await.pop()
        }
    }

    struct AiProbe {
        analyzer_text: Arc<StaticText>,
        analyzer_vision: Arc<StaticVision>,
        verifier_text: Arc<StaticText>,
        verifier_vision: Arc<StaticVision>,
    }

    impl AiProbe {
        fn calls(&self) -> usize {
            self.analyzer_text.calls.load(Ordering::Relaxed)
                + self.analyzer_vision.calls.load(Ordering::Relaxed)
                + self.verifier_text.calls.load(Ordering::Relaxed)
                + self.verifier_vision.calls.load(Ordering::Relaxed)
        }
    }

    #[derive(Default)]
    struct CountingPort {
        deletes: AtomicUsize,
        notices: AtomicUsize,
        timeouts: AtomicUsize,
        bans: AtomicUsize,
        untimeouts: AtomicUsize,
        unbans: AtomicUsize,
        fail_timeouts: AtomicBool,
        fail_untimeouts: AtomicBool,
        fail_unbans: AtomicBool,
        posts: AtomicUsize,
        delete_targets: Mutex<Vec<(u64, u64)>>,
        notice_payloads: Mutex<Vec<(u64, u64, String)>>,
        mirrored_urls: Mutex<Vec<String>>,
        image_payloads: Mutex<HashMap<String, Vec<u8>>>,
        posted_file_counts: Mutex<Vec<usize>>,
        timeout_minutes: Mutex<Vec<i64>>,
        posted_embeds: Mutex<Vec<Value>>,
        dms: Mutex<Vec<(u64, String)>>,
    }

    #[async_trait::async_trait]
    impl ModerationPort for CountingPort {
        async fn delete_message(&self, channel_id: u64, message_id: u64, _reason: &str) -> bool {
            self.deletes.fetch_add(1, Ordering::Relaxed);
            self.delete_targets
                .lock()
                .await
                .push((channel_id, message_id));
            true
        }

        async fn send_moderation_notice(&self, channel_id: u64, user_id: u64, text: &str) -> bool {
            self.notices.fetch_add(1, Ordering::Relaxed);
            self.notice_payloads
                .lock()
                .await
                .push((channel_id, user_id, text.to_string()));
            true
        }

        async fn mirror_evidence_images(
            &self,
            image_urls: &[String],
        ) -> Vec<ModerationEvidenceFile> {
            self.mirrored_urls
                .lock()
                .await
                .extend(image_urls.iter().cloned());
            let payloads = self.image_payloads.lock().await;
            image_urls
                .iter()
                .enumerate()
                .map(|(idx, url)| {
                    let data = payloads
                        .get(url)
                        .cloned()
                        .unwrap_or_else(|| vec![idx as u8]);
                    ModerationEvidenceFile {
                        filename: format!("evidence-{idx}.png"),
                        data,
                    }
                })
                .collect()
        }

        async fn timeout_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            minutes: i64,
            _reason: &str,
        ) -> bool {
            self.timeouts.fetch_add(1, Ordering::Relaxed);
            self.timeout_minutes.lock().await.push(minutes);
            !self.fail_timeouts.load(Ordering::Relaxed)
        }

        async fn send_takeover_dm(&self, user_id: u64, text: &str) -> bool {
            self.dms.lock().await.push((user_id, text.to_string()));
            true
        }

        async fn ban_member(&self, _guild_id: u64, _user_id: u64, _reason: &str) -> bool {
            self.bans.fetch_add(1, Ordering::Relaxed);
            true
        }

        async fn untimeout_member(&self, _guild_id: u64, _user_id: u64, _reason: &str) -> bool {
            self.untimeouts.fetch_add(1, Ordering::Relaxed);
            !self.fail_untimeouts.load(Ordering::Relaxed)
        }

        async fn unban_member(&self, _guild_id: u64, _user_id: u64, _reason: &str) -> bool {
            self.unbans.fetch_add(1, Ordering::Relaxed);
            !self.fail_unbans.load(Ordering::Relaxed)
        }

        async fn post_moderation_case(
            &self,
            _channel_id: u64,
            embed: Value,
            _components: Value,
            files: Vec<ModerationEvidenceFile>,
        ) -> Option<u64> {
            self.posts.fetch_add(1, Ordering::Relaxed);
            self.posted_file_counts.lock().await.push(files.len());
            self.posted_embeds.lock().await.push(embed);
            Some(55)
        }
    }

    #[derive(Default)]
    struct MemoryStore {
        drafts: Mutex<Vec<CaseDraft>>,
        actions: Mutex<Vec<String>>,
        review_messages: Mutex<Vec<u64>>,
        records: Mutex<HashMap<String, CaseRecord>>,
        trust_profiles: Mutex<HashMap<u64, MemberTrustProfile>>,
        scam_hashes: Mutex<Vec<(ScamImageHashRecord, bool)>>,
        hash_hits: Mutex<Vec<i64>>,
    }

    #[async_trait::async_trait]
    impl ModerationCaseStore for MemoryStore {
        async fn insert_case(&self, draft: CaseDraft) -> Option<String> {
            let case_id = format!("case-{}", draft.message_id);
            let attachments_json = serde_json::to_string(&draft.attachments).ok();
            let wave_messages = crate::store::wave_messages_from_ai_raw(
                Some(&draft.ai_raw_json),
                draft.channel_id,
                draft.message_id,
            );
            let image_urls = crate::store::image_urls_from_case_json(
                Some(&draft.ai_raw_json),
                attachments_json.as_deref(),
            );
            self.records.lock().await.insert(
                case_id.clone(),
                CaseRecord {
                    case_id: case_id.clone(),
                    guild_id: draft.guild_id,
                    channel_id: draft.channel_id,
                    message_id: draft.message_id,
                    user_id: draft.user_id,
                    user_tag: draft.user_tag.clone(),
                    category: draft.category.clone(),
                    confidence: draft.confidence,
                    reason: draft.reason.clone(),
                    action: draft.action.clone(),
                    timeout_minutes: draft.timeout_minutes,
                    trigger_type: draft.trigger_type.clone(),
                    wave_messages,
                    image_urls,
                },
            );
            self.drafts.lock().await.push(draft);
            Some(case_id)
        }

        async fn update_case_action(&self, case_id: &str, action: &str) {
            self.actions.lock().await.push(action.to_string());
            if let Some(record) = self.records.lock().await.get_mut(case_id) {
                record.action = action.to_string();
            }
        }

        async fn set_review_message(&self, _case_id: &str, message_id: u64) {
            self.review_messages.lock().await.push(message_id);
        }

        async fn fetch_case(&self, case_id: &str) -> Option<CaseRecord> {
            self.records.lock().await.get(case_id).cloned()
        }

        async fn resolve_case(&self, case_id: &str, action: &str, _mod_id: u64) {
            self.update_case_action(case_id, action).await;
        }

        async fn resolve_case_denied(&self, case_id: &str, _mod_id: u64, _reason: &str) {
            self.update_case_action(case_id, "denied").await;
        }

        async fn fetch_member_trust_profile(
            &self,
            guild_id: u64,
            user_id: u64,
        ) -> MemberTrustProfile {
            let Some(mut profile) = self.trust_profiles.lock().await.get(&user_id).copied() else {
                return MemberTrustProfile::unknown();
            };
            if profile.lookup_known {
                let confirmed = self
                    .records
                    .lock()
                    .await
                    .values()
                    .filter(|r| {
                        r.guild_id == guild_id
                            && r.user_id == user_id
                            && matches!(
                                r.action.as_str(),
                                "auto_timeout" | "auto_ban" | "accepted" | "banned"
                            )
                    })
                    .count() as u64;
                profile.prior_confirmed_offenses = profile.prior_confirmed_offenses.max(confirmed);
            }
            profile
        }

        async fn load_active_scam_image_hashes(&self, hash_version: i16) -> Vec<ScamImageHashRecord> {
            self.scam_hashes
                .lock()
                .await
                .iter()
                .filter(|(rec, active)| *active && rec.hash_version == hash_version)
                .map(|(rec, _)| rec.clone())
                .collect()
        }

        async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
            let mut hashes = self.scam_hashes.lock().await;
            let mut inserted = 0usize;
            for entry in entries {
                let duplicate = hashes.iter().any(|(rec, _)| {
                    rec.hash_version == entry.hash_version && rec.sha256 == entry.sha256
                });
                if duplicate {
                    continue;
                }
                let next_id = (hashes.len() + 1) as i64;
                hashes.push((
                    ScamImageHashRecord {
                        id: next_id,
                        hash_version: entry.hash_version,
                        sha256: entry.sha256.clone(),
                        phash: entry.phash,
                        dhash: entry.dhash,
                        case_id: entry.case_id.clone(),
                        category: entry.category.clone(),
                    },
                    true,
                ));
                inserted += 1;
            }
            inserted
        }

        async fn record_scam_image_hash_hit(&self, hash_id: i64) {
            self.hash_hits.lock().await.push(hash_id);
        }

        async fn revoke_scam_image_hashes_for_case(&self, case_id: &str) -> usize {
            let mut hashes = self.scam_hashes.lock().await;
            let mut revoked = 0usize;
            for (rec, active) in hashes.iter_mut() {
                if rec.case_id == case_id && *active {
                    *active = false;
                    revoked += 1;
                }
            }
            revoked
        }
    }

    #[derive(Default)]
    struct FailingInsertStore {
        actions: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl ModerationCaseStore for FailingInsertStore {
        async fn insert_case(&self, _draft: CaseDraft) -> Option<String> {
            None
        }

        async fn update_case_action(&self, _case_id: &str, action: &str) {
            self.actions.lock().await.push(action.to_string());
        }

        async fn set_review_message(&self, _case_id: &str, _message_id: u64) {}

        async fn fetch_case(&self, _case_id: &str) -> Option<CaseRecord> {
            None
        }

        async fn resolve_case(&self, _case_id: &str, _action: &str, _mod_id: u64) {}

        async fn resolve_case_denied(&self, _case_id: &str, _mod_id: u64, _reason: &str) {}
    }

    #[derive(Default)]
    struct FakeBehaviorPort;

    #[async_trait::async_trait]
    impl BehaviorDetectorPort for FakeBehaviorPort {
        async fn resolve_invite_guild(&self, _code: &str) -> Option<u64> {
            None
        }
    }

    struct StaticInviteBehaviorPort {
        guild_id: Option<u64>,
    }

    #[async_trait::async_trait]
    impl BehaviorDetectorPort for StaticInviteBehaviorPort {
        async fn resolve_invite_guild(&self, _code: &str) -> Option<u64> {
            self.guild_id
        }
    }

    fn lazy_pool() -> PgPool {
        PgPoolOptions::new()
            .connect_lazy("postgres://127.0.0.1:1/deadlock")
            .expect("lazy pg pool")
    }

    async fn moderator_with_responses(
        analysis: &str,
        verification: &str,
    ) -> (Arc<ModerationSystem>, Arc<CountingPort>, Arc<StaticVision>) {
        let analyzer_vision = Arc::new(StaticVision::default());
        analyzer_vision
            .responses
            .lock()
            .await
            .push(analysis.to_string());
        let verifier_vision = Arc::new(StaticVision::default());
        verifier_vision
            .responses
            .lock()
            .await
            .push(verification.to_string());
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_behavior_detector(
            lazy_pool(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(analyzer_vision),
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(verifier_vision.clone()),
                    Default::default(),
                ),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![42],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        (moderator, port, verifier_vision)
    }

    async fn probe_moderator(
        analysis: &str,
        verification: &str,
        behavior_detector: Option<Arc<BehaviorDetector>>,
        scan_channel_ids: Vec<u64>,
    ) -> (
        Arc<ModerationSystem<MemoryStore>>,
        Arc<CountingPort>,
        AiProbe,
    ) {
        let probe = AiProbe {
            analyzer_text: Arc::new(StaticText::default()),
            analyzer_vision: Arc::new(StaticVision::default()),
            verifier_text: Arc::new(StaticText::default()),
            verifier_vision: Arc::new(StaticVision::default()),
        };
        probe
            .analyzer_text
            .responses
            .lock()
            .await
            .push(analysis.to_string());
        probe
            .analyzer_vision
            .responses
            .lock()
            .await
            .push(analysis.to_string());
        probe
            .verifier_text
            .responses
            .lock()
            .await
            .push(verification.to_string());
        probe
            .verifier_vision
            .responses
            .lock()
            .await
            .push(verification.to_string());
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    probe.analyzer_text.clone(),
                    Some(probe.analyzer_vision.clone()),
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(
                    probe.verifier_text.clone(),
                    Some(probe.verifier_vision.clone()),
                    Default::default(),
                ),
            ),
            behavior_detector,
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids,
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        (moderator, port, probe)
    }

    async fn memory_moderator(
        analysis_responses: &[&str],
        verification_responses: &[&str],
        behavior_detector: Option<Arc<BehaviorDetector>>,
        scan_channel_ids: Vec<u64>,
        enforce: bool,
    ) -> (Arc<ModerationSystem<MemoryStore>>, Arc<CountingPort>) {
        let analyzer_text = Arc::new(StaticText::default());
        {
            let mut responses = analyzer_text.responses.lock().await;
            for response in analysis_responses {
                responses.push((*response).to_string());
            }
        }
        let verifier_text = Arc::new(StaticText::default());
        {
            let mut responses = verifier_text.responses.lock().await;
            for response in verification_responses {
                responses.push((*response).to_string());
            }
        }
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyzer_text,
                    None,
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(verifier_text, None, Default::default()),
            ),
            behavior_detector,
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids,
                moderation_channel_id: 99,
                enforce,
            },
        );
        (moderator, port)
    }

    async fn memory_image_moderator(
        analysis_responses: &[&str],
        verification_responses: &[&str],
        behavior_detector: Option<Arc<BehaviorDetector>>,
        scan_channel_ids: Vec<u64>,
        enforce: bool,
    ) -> (Arc<ModerationSystem<MemoryStore>>, Arc<CountingPort>) {
        let analyzer_text = Arc::new(StaticText::default());
        let analyzer_vision = Arc::new(StaticVision::default());
        {
            let mut responses = analyzer_vision.responses.lock().await;
            for response in analysis_responses {
                responses.push((*response).to_string());
            }
        }
        let verifier_text = Arc::new(StaticText::default());
        let verifier_vision = Arc::new(StaticVision::default());
        {
            let mut responses = verifier_vision.responses.lock().await;
            for response in verification_responses {
                responses.push((*response).to_string());
            }
        }
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyzer_text,
                    Some(analyzer_vision),
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(
                    verifier_text,
                    Some(verifier_vision),
                    crate::content_verifier::ContentVerifierConfig {
                        model: "gpt-5.4-nano".to_string(),
                    },
                ),
            ),
            behavior_detector,
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids,
                moderation_channel_id: 99,
                enforce,
            },
        );
        (moderator, port)
    }

    fn event_with_unpersistable_guild() -> dl_discord::MessageEvent {
        dl_discord::MessageEvent {
            guild_id: Some(i64::MAX as u64 + 1),
            channel_id: 42,
            message_id: 100,
            author_id: 200,
            author_display_name: "Anna".into(),
            author_is_admin: false,
            author_can_manage_messages: false,
            author_can_manage_guild: false,
            author_is_staff: false,
            author_staff_status_known: true,
            content: "free crypto".into(),
            message_created_at: chrono::Utc::now(),
            is_reply: false,
            reply_message_id: None,
            reply_channel_id: None,
            attachment_count: 0,
            image_attachment_count: 0,
            image_attachment_urls: Vec::new(),
            attachments: Vec::new(),
            author_created_at: 0,
            author_joined_at: None,
        }
    }

    fn image_event(
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        created_at: i64,
        joined_at: Option<i64>,
    ) -> dl_discord::MessageEvent {
        let mut event = event_with_unpersistable_guild();
        event.guild_id = Some(1);
        event.author_id = user_id;
        event.channel_id = channel_id;
        event.message_id = message_id;
        event.content.clear();
        event.attachment_count = 1;
        event.image_attachment_count = 1;
        event.image_attachment_urls = vec![format!("https://img/{message_id}.png")];
        event.author_created_at = created_at;
        event.author_joined_at = joined_at;
        event
    }

    fn scanned_text_event(message_id: u64, content: &str) -> dl_discord::MessageEvent {
        let mut event = event_with_unpersistable_guild();
        event.guild_id = Some(1);
        event.message_id = message_id;
        event.content = content.to_string();
        event.author_created_at = chrono::Utc::now().timestamp() - 90 * 24 * 3600;
        event.author_joined_at = Some(chrono::Utc::now().timestamp() - 30 * 24 * 3600);
        event
    }

    fn multi_image_event(
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        images: u32,
        created_at: i64,
        joined_at: Option<i64>,
    ) -> dl_discord::MessageEvent {
        let mut event = image_event(user_id, channel_id, message_id, created_at, joined_at);
        let urls: Vec<String> = (0..images)
            .map(|idx| format!("https://img/{message_id}-{idx}.png"))
            .collect();
        event.attachment_count = images;
        event.image_attachment_count = images;
        event.image_attachment_urls = urls;
        event
    }

    fn burst_text_attachment_event(
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        created_at: i64,
        joined_at: Option<i64>,
    ) -> dl_discord::MessageEvent {
        let mut event = scanned_text_event(message_id, "lfg wer hat bock auf ranked");
        event.author_id = user_id;
        event.channel_id = channel_id;
        event.message_created_at = chrono::Utc::now();
        event.attachment_count = 1;
        event.image_attachment_count = 0;
        event.image_attachment_urls = Vec::new();
        event.author_created_at = created_at;
        event.author_joined_at = joined_at;
        event
    }

    #[test]
    fn behavior_moderation_input_collects_images_from_the_trigger_wave() {
        let event = image_event(200, 11, 1001, 1_000, Some(900));
        let signal = BehaviorSignal {
            trigger_type: BehaviorTriggerType::AccountTakeover,
            severity: BehaviorSeverity::Critical,
            action_hint: BehaviorActionHint::Timeout,
            reason_code: "behavior:account_takeover".to_string(),
            account_is_new: false,
            evidence: BehaviorEvidence {
                window_seconds: 30,
                channel_ids: vec![10, 11],
                message_ids: vec![1000, 1001],
                message_count: 2,
                attachment_count: 2,
                image_count: 2,
                keyword_hit: false,
                account_age_hours: 100,
                join_age_hours: Some(50),
                invite_code: None,
                image_urls: vec!["https://img/1001.png".to_string()],
            },
            messages: vec![
                RecentMessage {
                    channel_id: 10,
                    message_id: 1000,
                    created_at: 999,
                    content: String::new(),
                    attachment_count: 3,
                    image_count: 3,
                    image_urls: vec![
                        "https://img/1000-a.png".to_string(),
                        "https://img/1000-b.png".to_string(),
                        "https://img/1000-c.png".to_string(),
                    ],
                },
                RecentMessage {
                    channel_id: 11,
                    message_id: 1001,
                    created_at: 1_000,
                    content: String::new(),
                    attachment_count: 2,
                    image_count: 2,
                    image_urls: vec![
                        "https://img/1001.png".to_string(),
                        "https://img/1001-b.png".to_string(),
                    ],
                },
            ],
        };

        let input = moderation_input_for_event(&event, Some(&signal));

        assert_eq!(
            input.image_urls,
            vec![
                "https://img/1000-a.png".to_string(),
                "https://img/1001.png".to_string(),
                "https://img/1000-b.png".to_string(),
                "https://img/1000-c.png".to_string(),
                "https://img/1001-b.png".to_string(),
            ]
        );
        assert_eq!(
            &input.image_urls[..4],
            &[
                "https://img/1000-a.png".to_string(),
                "https://img/1001.png".to_string(),
                "https://img/1000-b.png".to_string(),
                "https://img/1000-c.png".to_string(),
            ]
        );
    }

    #[test]
    fn default_config_uses_single_moderation_channel() {
        let config = ModerationSystemConfig::default();

        assert_eq!(config.moderation_channel_id, DEFAULT_MODERATION_CHANNEL_ID);
        assert_eq!(config.scan_channel_ids, DEFAULT_SCAN_CHANNEL_IDS);
    }

    async fn send_unpersistable_takeover_wave(moderator: &Arc<ModerationSystem>) {
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);
        for (channel_id, message_id) in [(10, 1000), (11, 1001)] {
            let mut event = image_event(200, channel_id, message_id, created_at, joined_at);
            event.guild_id = event_with_unpersistable_guild().guild_id;
            moderator.handle_message(&event).await;
        }
    }

    #[tokio::test]
    async fn auto_execute_does_not_delete_or_timeout_when_case_persist_fails() {
        let (moderator, port, verifier) = moderator_with_responses(
            r#"{"category":"scam","confidence":0.9,"reason":"Analyzer"}"#,
            r#"{"confirmed":true,"category":"scam","confidence":0.9,"reason":"Verifier"}"#,
        )
        .await;

        send_unpersistable_takeover_wave(&moderator).await;

        assert_eq!(verifier.calls.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn proposal_does_not_post_review_with_fake_case_when_case_persist_fails() {
        let (moderator, port, verifier) = moderator_with_responses(
            r#"{"category":"scam","confidence":0.7,"reason":"Analyzer"}"#,
            r#"{"confirmed":true,"category":"scam","confidence":0.7,"reason":"Verifier"}"#,
        )
        .await;

        send_unpersistable_takeover_wave(&moderator).await;

        assert_eq!(verifier.calls.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn shadow_mode_persists_and_posts_without_discord_enforcement_actions() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.9,"reason":"Analyzer"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.9,"reason":"Verifier"}"#],
            Some(detector),
            vec![42],
            false,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(210, 10, 1010, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(210, 11, 1011, created_at, joined_at))
            .await;

        assert_eq!(moderator.store.drafts.lock().await.len(), 1);
        assert_eq!(moderator.store.review_messages.lock().await.len(), 1);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeout_minutes.lock().await.as_slice(), &[] as &[i64]);
        assert_eq!(
            moderator.store.actions.lock().await.as_slice(),
            &["auto_execute_shadow".to_string()]
        );
    }

    #[tokio::test]
    async fn scan_channel_text_without_behavior_signal_skips_ai_and_case() {
        let (moderator, port, probe) = probe_moderator(
            r#"{"category":"scam","confidence":0.9,"reason":"Analyzer"}"#,
            r#"{"confirmed":true,"category":"scam","confidence":0.9,"reason":"Verifier"}"#,
            None,
            vec![42],
        )
        .await;

        moderator
            .handle_message(&scanned_text_event(102, "free crypto"))
            .await;

        assert_eq!(probe.calls(), 0);
        assert!(moderator.store.drafts.lock().await.is_empty());
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn scan_channel_image_without_behavior_signal_skips_ai_and_case() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port, probe) = probe_moderator(
            r#"{"category":"scam","confidence":0.9,"reason":"Analyzer"}"#,
            r#"{"confirmed":true,"category":"scam","confidence":0.9,"reason":"Verifier"}"#,
            Some(detector),
            vec![42],
        )
        .await;
        let now = chrono::Utc::now().timestamp();

        moderator
            .handle_message(&image_event(
                230,
                42,
                1030,
                now - 100_000 * 3600,
                Some(now - 3_000 * 3600),
            ))
            .await;

        assert_eq!(probe.calls(), 0);
        assert!(moderator.store.drafts.lock().await.is_empty());
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn ignored_policy_decision_is_logged_and_persisted_without_discord_action() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_moderator(
            &[r#"{"category":"scam","confidence":0.9,"reason":"Analyzer"}"#],
            &[r#"{"confirmed":false,"category":"scam","confidence":0.95,"reason":"Nicht bestaetigt"}"#],
            Some(detector),
            vec![42],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        moderator
            .handle_message(&burst_text_attachment_event(
                402, 10, 1040, created_at, joined_at,
            ))
            .await;
        moderator
            .handle_message(&burst_text_attachment_event(
                402, 11, 1041, created_at, joined_at,
            ))
            .await;
        drop(guard);

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].action, "ignored");
        assert_eq!(drafts[0].reason, "Nicht bestaetigt");
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        let logs = capture.text();
        assert!(logs.contains("input=lfg wer hat bock auf ranked"), "{logs}");
        assert!(logs.contains("verdict=ignore"), "{logs}");
        assert!(logs.contains("reason=Nicht bestaetigt"), "{logs}");
    }

    #[tokio::test]
    async fn missing_content_verdict_turns_a_burst_into_a_review_proposal_without_sanction() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_moderator(&[], &[], Some(detector), vec![42], true).await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);
        let capture = LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .without_time()
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        moderator
            .handle_message(&burst_text_attachment_event(
                403, 10, 1050, created_at, joined_at,
            ))
            .await;
        moderator
            .handle_message(&burst_text_attachment_event(
                403, 11, 1051, created_at, joined_at,
            ))
            .await;
        drop(guard);

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].action, "proposed");
        assert_eq!(drafts[0].category, "other");
        assert_eq!(drafts[0].reason, HEURISTIC_DECISION_REASON);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        let logs = capture.text();
        assert!(logs.contains("ERROR"), "{logs}");
        assert!(logs.contains("input=lfg wer hat bock auf ranked"), "{logs}");
    }

    #[tokio::test]
    async fn benign_burst_rate_does_not_create_review_case() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_moderator(
            &[r#"{"category":"game_related_ok","confidence":0.2,"reason":"harmlos"}"#],
            &[],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&burst_text_attachment_event(
                400, 10, 1300, created_at, joined_at,
            ))
            .await;
        moderator
            .handle_message(&burst_text_attachment_event(
                400, 11, 1301, created_at, joined_at,
            ))
            .await;

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].action, "ignored");
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn burst_rate_with_ai_confirmed_scam_creates_case_with_real_confidence() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_moderator(
            &[r#"{"category":"scam","confidence":0.7,"reason":"Krypto-Verdacht"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.72,"reason":"Bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&burst_text_attachment_event(
                401, 10, 1400, created_at, joined_at,
            ))
            .await;
        moderator
            .handle_message(&burst_text_attachment_event(
                401, 11, 1401, created_at, joined_at,
            ))
            .await;

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].category, "scam");
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        let embed = port.posted_embeds.lock().await.pop().expect("embed");
        let serialized = embed.to_string();
        assert!(serialized.contains("72%"));
        assert!(!serialized.contains("100%"));
        assert!(serialized.contains("Nachrichten"));
        assert!(serialized.contains("Kanäle"));
        assert!(serialized.contains("scam"));
    }

    #[tokio::test]
    async fn takeover_signal_needs_real_ai_confirmation_before_auto_action() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(200, 10, 1000, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(200, 11, 1001, created_at, joined_at))
            .await;

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        assert_eq!(drafts[0].category, "scam");
        assert_eq!(drafts[0].confidence, 0.93);
        assert_eq!(drafts[0].source, "content+behavior");
        assert_eq!(moderator.store.review_messages.lock().await.len(), 1);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 2);
        assert_eq!(
            port.delete_targets.lock().await.as_slice(),
            &[(10, 1000), (11, 1001)]
        );
        assert_eq!(
            port.mirrored_urls.lock().await.as_slice(),
            &["https://img/1001.png".to_string()]
        );
        assert_eq!(port.posted_file_counts.lock().await.as_slice(), &[1]);
        assert_eq!(port.bans.load(Ordering::Relaxed), 1);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(drafts[0].trigger_type.as_deref(), Some("account_takeover"));
        assert!(drafts[0].ai_raw_json.contains("account_takeover"));
        let embed = port
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("embed");
        let serialized = embed.to_string();
        assert!(serialized.contains("91%"));
        assert!(serialized.contains("93%"));
        assert!(!serialized.contains("Analyse 100%"));
    }

    #[tokio::test]
    async fn takeover_heuristic_with_benign_image_is_ignored_by_ai() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"game_related_ok","confidence":0.99,"reason":"Normaler Gaming-Screenshot"}"#],
            &[r#"{"confirmed":false,"category":"other","confidence":0.99,"reason":"Kein schädlicher Inhalt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(300, 10, 1100, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(300, 11, 1101, created_at, joined_at))
            .await;

        let drafts = moderator.store.drafts.lock().await;
        assert_eq!(drafts.len(), 1);
        let draft = drafts.last().expect("draft");
        assert_eq!(draft.action, "ignored");
        assert_eq!(draft.category, "other");
        assert_eq!(draft.reason, "Kein schädlicher Inhalt");
        assert_eq!(draft.confidence, 0.99);
        assert_eq!(draft.source, "content+behavior");
        assert_eq!(draft.trigger_type.as_deref(), Some("account_takeover"));
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn foreign_invite_in_scan_channel_is_deleted_noticed_and_logged() {
        let detector =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(StaticInviteBehaviorPort {
                guild_id: Some(2),
            }));
        let (moderator, port) = memory_moderator(&[], &[], Some(detector), vec![42], true).await;

        moderator
            .handle_message(&scanned_text_event(1200, "join https://discord.gg/FOREIGN"))
            .await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 1);
        assert_eq!(port.notices.load(Ordering::Relaxed), 1);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        assert_eq!(
            port.notice_payloads.lock().await.as_slice(),
            &[(42, 200, FOREIGN_INVITE_NOTICE.to_string())]
        );
        let draft = moderator.store.drafts.lock().await.pop().expect("draft");
        assert_eq!(draft.category, "foreign_invite");
        assert_eq!(draft.reason, "behavior:foreign_invite");
        assert_eq!(draft.source, "behavior");
        assert_eq!(draft.timeout_minutes, Some(0));
        assert_eq!(
            moderator.store.actions.lock().await.as_slice(),
            &["auto_delete".to_string()]
        );
        let embed = port.posted_embeds.lock().await.pop().expect("embed");
        let serialized = embed.to_string();
        assert!(serialized.contains("foreign_invite"));
        assert!(serialized.contains("delete:ok"));
        assert!(serialized.contains("notice:ok"));
    }

    #[tokio::test]
    async fn own_server_invite_in_scan_channel_is_not_deleted() {
        let detector =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(StaticInviteBehaviorPort {
                guild_id: Some(1),
            }));
        let (moderator, port) = memory_moderator(&[], &[], Some(detector), vec![42], true).await;

        moderator
            .handle_message(&scanned_text_event(1201, "https://discord.gg/OURS"))
            .await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.notices.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn foreign_invite_outside_scan_channel_keeps_existing_review_flow() {
        let detector =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(StaticInviteBehaviorPort {
                guild_id: Some(2),
            }));
        let (moderator, port) = memory_moderator(
            &[r#"{"category":"other","confidence":0.7,"reason":"Invite-Kontext"}"#],
            &[r#"{"confirmed":true,"category":"other","confidence":0.72,"reason":"Bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;

        moderator
            .handle_message(&scanned_text_event(1202, "join https://discord.gg/FOREIGN"))
            .await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.notices.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        let draft = moderator.store.drafts.lock().await.pop().expect("draft");
        assert_eq!(draft.action, "proposed");
        assert_eq!(draft.timeout_minutes, Some(60));
    }

    #[tokio::test]
    async fn behavior_takeover_fires_outside_scan_channels_after_ai_confirmation() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector),
            vec![777],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(200, 10, 1000, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(200, 11, 1001, created_at, joined_at))
            .await;

        assert_eq!(port.bans.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 2);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        let draft = moderator.store.drafts.lock().await.pop().expect("draft");
        assert_eq!(draft.source, "content+behavior");
        assert_eq!(draft.category, "scam");
        assert_eq!(draft.trigger_type.as_deref(), Some("account_takeover"));
    }

    #[tokio::test]
    async fn takeover_unconfirmed_scam_verifier_is_not_rechecked_or_enforced() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.92,"reason":"Krypto-Bonus, Promo-Code und Auszahlung als Scam-Muster"}"#],
            &[
                r#"{"confirmed":true,"category":"scam","confidence":0.94,"reason":"Sichtbarer Krypto-Bonus- und Auszahlungs-Scam ohne Reporting-Kontext"}"#,
                r#"{"confirmed":false,"category":"scam","confidence":0.90,"reason":"Sichtbarer Scam mit Krypto-Casino, Promo-Code und Auszahlungsversprechen."}"#,
            ],
            Some(detector),
            vec![777],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(201, 10, 1100, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(201, 11, 1101, created_at, joined_at))
            .await;

        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        let draft = moderator.store.drafts.lock().await.pop().expect("draft");
        assert_eq!(draft.action, "ignored");
        assert_eq!(draft.trigger_type.as_deref(), Some("account_takeover"));
    }

    #[tokio::test]
    async fn takeover_negated_scam_hint_in_reason_creates_no_review_card() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"other","confidence":0.92,"reason":"Kein Phishing und kein Scam-Muster, normaler Gameplay-Screenshot"}"#],
            &[r#"{"confirmed":false,"category":"other","confidence":0.90,"reason":"Kein sichtbarer Scam, kein Phishing, nur Gameplay"}"#],
            Some(detector),
            vec![777],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(202, 10, 1200, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(202, 11, 1201, created_at, joined_at))
            .await;

        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        let draft = moderator.store.drafts.lock().await.pop().expect("draft");
        assert_eq!(draft.action, "ignored");
        assert_eq!(draft.trigger_type.as_deref(), Some("account_takeover"));
    }

    #[tokio::test]
    async fn takeover_wave_deletes_all_messages_with_one_case_and_one_timeout() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        for (idx, channel_id) in [10u64, 11, 12, 13].into_iter().enumerate() {
            moderator
                .handle_message(&image_event(
                    500,
                    channel_id,
                    1000 + idx as u64,
                    created_at,
                    joined_at,
                ))
                .await;
        }

        assert_eq!(port.deletes.load(Ordering::Relaxed), 4);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 1);
        assert_eq!(
            port.delete_targets.lock().await.as_slice(),
            &[(10, 1000), (11, 1001), (12, 1002), (13, 1003)]
        );
    }

    async fn incident_moderator(
        analysis: Option<&str>,
        verification: Option<&str>,
    ) -> (Arc<ModerationSystem<MemoryStore>>, Arc<CountingPort>) {
        let analyzer_text = Arc::new(StaticText::default());
        let analyzer_vision = Arc::new(StaticVision::default());
        let verifier_text = Arc::new(StaticText::default());
        let verifier_vision = Arc::new(StaticVision::default());
        for _ in 0..32 {
            if let Some(analysis) = analysis {
                analyzer_text
                    .responses
                    .lock()
                    .await
                    .push(analysis.to_string());
                analyzer_vision
                    .responses
                    .lock()
                    .await
                    .push(analysis.to_string());
            }
            if let Some(verification) = verification {
                verifier_text
                    .responses
                    .lock()
                    .await
                    .push(verification.to_string());
                verifier_vision
                    .responses
                    .lock()
                    .await
                    .push(verification.to_string());
            }
        }
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyzer_text,
                    Some(analyzer_vision),
                    ContentAnalyzerConfig {
                        text_model: "gateway".to_string(),
                        image_model: "gateway".to_string(),
                    },
                ),
                ContentVerifier::new(verifier_text, Some(verifier_vision), Default::default()),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        (moderator, port)
    }

    async fn replay_dot_then_scam_edit_incident(moderator: &Arc<ModerationSystem<MemoryStore>>) {
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 3 * 365 * 24 * 3600;
        let joined_at = Some(now - 2 * 365 * 24 * 3600);
        let channels = [101u64, 102, 103, 104, 105, 106, 107];
        let message_id = |index: usize| 5000 + index as u64;
        for (index, channel_id) in channels.iter().enumerate() {
            let mut dot = image_event(650, *channel_id, message_id(index), created_at, joined_at);
            dot.content = ".".to_string();
            dot.attachment_count = 0;
            dot.image_attachment_count = 0;
            dot.image_attachment_urls.clear();
            moderator.handle_message(&dot).await;
        }
        for (index, channel_id) in channels.iter().enumerate() {
            let mut edit = image_event(650, *channel_id, message_id(index), created_at, joined_at);
            edit.attachment_count = 4;
            edit.image_attachment_count = 4;
            edit.image_attachment_urls = (0..4)
                .map(|image| format!("https://img/{}-{image}.png", message_id(index)))
                .collect();
            moderator.handle_edit(&edit).await;
        }
    }

    #[tokio::test]
    async fn incident_replay_with_failing_ai_deletes_wave_times_out_once_and_sends_dm() {
        let (moderator, port) = incident_moderator(None, None).await;
        replay_dot_then_scam_edit_incident(&moderator).await;

        let deleted = port
            .delete_targets
            .lock()
            .await
            .iter()
            .map(|(_, message_id)| *message_id)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(deleted, (5000..5007).collect());
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.timeout_minutes.lock().await.as_slice(), &[1440]);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        let dms = port.dms.lock().await;
        assert_eq!(dms.len(), 1);
        assert_eq!(dms[0].0, 650);
        let drafts = moderator.store.drafts.lock().await;
        let enforced = drafts
            .iter()
            .filter(|draft| draft.action == "auto_execute")
            .collect::<Vec<_>>();
        assert_eq!(enforced.len(), 1);
        assert_eq!(enforced[0].reason, HEURISTIC_DECISION_REASON);
        assert_eq!(
            dms[0].1,
            takeover_dm_text(1440, &format!("case-{}", enforced[0].message_id))
        );
        assert!(drafts.iter().all(|draft| draft.action != "ignored"));
    }

    #[test]
    fn repeated_edit_version_is_moderated_once() {
        let mut versions = EditVersions::default();
        let mut edit = burst_text_attachment_event(650, 101, 5000, 0, None);
        assert!(versions.is_new(&edit));
        assert!(!versions.is_new(&edit));
        edit.content.push_str(" neu");
        assert!(versions.is_new(&edit));
    }

    #[test]
    fn evidence_images_collapse_resigned_urls_of_one_attachment() {
        let mut event = burst_text_attachment_event(652, 101, 5002, 0, None);
        event.image_attachment_urls = vec![
            "https://cdn.discordapp.com/attachments/101/7001/image.png?hm=a".to_string(),
            "https://cdn.discordapp.com/attachments/101/7001/image.png?hm=b".to_string(),
            "https://cdn.discordapp.com/attachments/101/7002/image.png?hm=a".to_string(),
        ];
        assert_eq!(evidence_image_urls(&event, None).len(), 2);
        assert_eq!(moderation_input_for_event(&event, None).image_urls.len(), 2);
    }

    #[test]
    fn edit_version_follows_attachment_identity_not_filename_or_signature() {
        let attachment = |id: u64, query: &str| dl_discord::MessageAttachment {
            url: format!("https://cdn.discordapp.com/attachments/101/{id}/image.png?{query}"),
            content_type: "image/png".to_string(),
            filename: "image.png".to_string(),
        };
        let mut versions = EditVersions::default();
        let mut edit = burst_text_attachment_event(651, 101, 5001, 0, None);
        edit.attachments = vec![attachment(7001, "ex=1&hm=a")];
        assert!(versions.is_new(&edit));
        edit.attachments = vec![attachment(7001, "ex=2&hm=b")];
        assert!(!versions.is_new(&edit));
        edit.attachments = vec![attachment(7002, "ex=2&hm=b")];
        assert!(versions.is_new(&edit));
    }

    struct DecoyAwareVision {
        harmful: &'static str,
        harmless: &'static str,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for DecoyAwareVision {
        async fn generate_multimodal(
            &self,
            request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if request.image_urls.len() > self.max_images_per_request() {
                return None;
            }
            let scam = request
                .image_urls
                .iter()
                .any(|url| url.contains("/scam.png"));
            Some(if scam { self.harmful } else { self.harmless }.to_string())
        }

        fn max_images_per_request(&self) -> usize {
            2
        }
    }

    fn wave_image_url(channel_id: u64, uploaded_at: i64, seq: u64, name: &str) -> String {
        let millis = u64::try_from(uploaded_at * 1000).expect("positive time") - 1_420_070_400_000;
        let id = (millis << 22) | seq;
        format!("https://cdn.discordapp.com/attachments/{channel_id}/{id}/{name}?ex=1&hm=a")
    }

    #[tokio::test]
    async fn decoy_images_in_front_do_not_hide_the_scam_images_behind_them() {
        let analyzer_vision = Arc::new(DecoyAwareVision {
            harmful: r#"{"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
            harmless: r#"{"category":"game_related_ok","confidence":0.97,"reason":"Spielszene"}"#,
            calls: AtomicUsize::new(0),
        });
        let verifier_vision = Arc::new(DecoyAwareVision {
            harmful: r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
            harmless: r#"{"confirmed":false,"category":"other","confidence":0.95,"reason":"Spielszene"}"#,
            calls: AtomicUsize::new(0),
        });
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(analyzer_vision.clone()),
                    ContentAnalyzerConfig {
                        text_model: "gateway".to_string(),
                        image_model: "gateway".to_string(),
                    },
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(verifier_vision),
                    Default::default(),
                ),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 3 * 365 * 24 * 3600;
        let joined_at = Some(now - 2 * 365 * 24 * 3600);
        for (index, channel_id) in [121u64, 122].into_iter().enumerate() {
            let mut post = image_event(660, channel_id, 6600 + index as u64, created_at, joined_at);
            post.attachment_count = 5;
            post.image_attachment_count = 5;
            post.image_attachment_urls = (0..5)
                .map(|seq| {
                    let name = if seq < 3 { "decoy.png" } else { "scam.png" };
                    wave_image_url(channel_id, now, seq, name)
                })
                .collect();
            moderator.handle_message(&post).await;
        }

        assert!(analyzer_vision.calls.load(Ordering::Relaxed) >= 3);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        let drafts = moderator.store.drafts.lock().await;
        assert!(drafts.iter().any(
            |draft| draft.action == "auto_execute" && draft.reason != HEURISTIC_DECISION_REASON
        ));
    }

    #[tokio::test]
    async fn incident_replay_with_benign_ai_takes_no_action() {
        let (moderator, port) = incident_moderator(
            Some(r#"{"category":"game_related_ok","confidence":0.97,"reason":"Normales Bild"}"#),
            Some(r#"{"confirmed":false,"category":"other","confidence":0.95,"reason":"Kein schädlicher Inhalt"}"#),
        )
        .await;
        replay_dot_then_scam_edit_incident(&moderator).await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert!(port.dms.lock().await.is_empty());
    }

    #[tokio::test]
    async fn failed_timeout_does_not_arm_takeover_cleanup() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        port.fail_timeouts.store(true, Ordering::Relaxed);
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(540, 10, 1400, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(540, 11, 1401, created_at, joined_at))
            .await;

        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert!(!detector.cleanup_armed(540).await);
        let record = moderator.store.fetch_case("case-1401").await.expect("case");
        assert_eq!(record.action, "auto_timeout_failed");
    }

    #[tokio::test]
    async fn reversing_timeout_clears_takeover_cleanup_state() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(550, 10, 1500, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(550, 11, 1501, created_at, joined_at))
            .await;

        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert!(detector.cleanup_armed(550).await);

        let outcome = moderator.untimeout_case("case-1501", 999).await;
        assert_eq!(
            outcome,
            ReviewOutcome::Done("Timeout aufgehoben.".to_string())
        );
        assert_eq!(port.untimeouts.load(Ordering::Relaxed), 1);
        assert!(!detector.cleanup_armed(550).await);

        moderator
            .handle_message(&image_event(550, 12, 1502, created_at, joined_at))
            .await;
        assert_eq!(port.deletes.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn failed_timeout_reversal_keeps_case_and_cleanup_retryable() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(560, 10, 1600, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(560, 11, 1601, created_at, joined_at))
            .await;
        assert!(detector.cleanup_armed(560).await);

        port.fail_untimeouts.store(true, Ordering::Relaxed);
        let failed = moderator.untimeout_case("case-1601", 999).await;
        assert_eq!(
            failed,
            ReviewOutcome::Done(
                "Timeout konnte nicht aufgehoben werden. Bitte erneut versuchen.".to_string()
            )
        );
        assert!(detector.cleanup_armed(560).await);
        let record = moderator.store.fetch_case("case-1601").await.expect("case");
        assert_eq!(record.action, "auto_timeout");

        port.fail_untimeouts.store(false, Ordering::Relaxed);
        let retried = moderator.untimeout_case("case-1601", 999).await;
        assert_eq!(
            retried,
            ReviewOutcome::Done("Timeout aufgehoben.".to_string())
        );
        assert!(!detector.cleanup_armed(560).await);
        let record = moderator.store.fetch_case("case-1601").await.expect("case");
        assert_eq!(record.action, "timeout_reversed");
    }

    #[tokio::test]
    async fn failed_unban_keeps_case_and_cleanup_retryable() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        moderator
            .handle_message(&image_event(570, 10, 1700, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(570, 11, 1701, created_at, joined_at))
            .await;
        assert_eq!(port.bans.load(Ordering::Relaxed), 1);
        assert!(detector.cleanup_armed(570).await);

        port.fail_unbans.store(true, Ordering::Relaxed);
        let failed = moderator.unban_case("case-1701", 999).await;
        assert_eq!(
            failed,
            ReviewOutcome::Done(
                "Entbannen ist fehlgeschlagen. Bitte erneut versuchen.".to_string()
            )
        );
        assert!(detector.cleanup_armed(570).await);
        let record = moderator.store.fetch_case("case-1701").await.expect("case");
        assert_eq!(record.action, "auto_ban");

        port.fail_unbans.store(false, Ordering::Relaxed);
        let retried = moderator.unban_case("case-1701", 999).await;
        assert_eq!(retried, ReviewOutcome::Done("Entbannt.".to_string()));
        assert!(!detector.cleanup_armed(570).await);
        let record = moderator.store.fetch_case("case-1701").await.expect("case");
        assert_eq!(record.action, "unbanned");
    }

    #[tokio::test]
    async fn takeover_mirrors_exactly_one_complete_message() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&multi_image_event(600, 10, 2000, 4, created_at, joined_at))
            .await;
        moderator
            .handle_message(&multi_image_event(600, 11, 2001, 4, created_at, joined_at))
            .await;

        assert_eq!(
            port.mirrored_urls.lock().await.as_slice(),
            &[
                "https://img/2001-0.png".to_string(),
                "https://img/2001-1.png".to_string(),
                "https://img/2001-2.png".to_string(),
                "https://img/2001-3.png".to_string(),
            ]
        );
        assert_eq!(port.posted_file_counts.lock().await.as_slice(), &[4]);
    }

    #[tokio::test]
    async fn shadow_mode_does_not_arm_takeover_cleanup() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            false,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(700, 10, 3000, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(700, 11, 3001, created_at, joined_at))
            .await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert!(!detector.cleanup_armed(700).await);
    }

    #[tokio::test]
    async fn failed_case_persist_does_not_arm_takeover_cleanup() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyzer_text = Arc::new(StaticText::default());
        let analyzer_vision = Arc::new(StaticVision::default());
        analyzer_vision.responses.lock().await.push(
            r#"{"category":"scam","confidence":0.91,"reason":"Phishing im Bild"}"#.to_string(),
        );
        let verifier_text = Arc::new(StaticText::default());
        let verifier_vision = Arc::new(StaticVision::default());
        verifier_vision.responses.lock().await.push(
            r#"{"confirmed":true,"category":"scam","confidence":0.93,"reason":"Phishing bestätigt"}"#
                .to_string(),
        );
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            FailingInsertStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyzer_text,
                    Some(analyzer_vision),
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(
                    verifier_text,
                    Some(verifier_vision),
                    crate::content_verifier::ContentVerifierConfig {
                        model: "gpt-5.4-nano".to_string(),
                    },
                ),
            ),
            Some(detector.clone()),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        moderator
            .handle_message(&image_event(800, 10, 4000, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(800, 11, 4001, created_at, joined_at))
            .await;
        moderator
            .handle_message(&image_event(800, 12, 4002, created_at, joined_at))
            .await;

        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.posts.load(Ordering::Relaxed), 0);
        assert!(!detector.cleanup_armed(800).await);
    }

    struct FormatAwareVision {
        outage: bool,
        harmful: &'static str,
        harmless: &'static str,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for FormatAwareVision {
        async fn generate_multimodal(
            &self,
            _request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            None
        }

        async fn generate_multimodal_detailed(
            &self,
            request: dl_ai::GenerateMultimodalRequest,
        ) -> dl_ai::VisionResponse {
            if self.outage {
                return dl_ai::VisionResponse::ProviderUnavailable;
            }
            let mut usable = Vec::new();
            let mut unanalysed_count = 0usize;
            for url in &request.image_urls {
                if url.contains(".heic") || url.contains(".avif") || url.contains(".svg") {
                    unanalysed_count += 1;
                } else {
                    usable.push(url.as_str());
                }
            }
            if usable.is_empty() {
                return dl_ai::VisionResponse::UnanalysableInput { unanalysed_count };
            }
            let text = if usable.iter().any(|url| url.contains("/scam.")) {
                self.harmful
            } else {
                self.harmless
            }
            .to_string();
            if unanalysed_count == 0 {
                dl_ai::VisionResponse::Complete(text)
            } else {
                dl_ai::VisionResponse::Partial {
                    text,
                    unanalysed_count,
                }
            }
        }

        fn max_images_per_request(&self) -> usize {
            2
        }
    }

    #[tokio::test]
    async fn heic_and_avif_wave_with_healthy_ai_proposes_review_without_sanction_or_outage_reason() {
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        for ext in ["heic", "avif"] {
            let port = Arc::new(CountingPort::default());
            let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ));
            let moderator = ModerationSystem::new_with_store(
                MemoryStore::default(),
                ContentModerationPipeline::new(
                    ContentAnalyzer::new(
                        Arc::new(StaticText::default()),
                        Some(Arc::new(FormatAwareVision {
                            outage: false,
                            harmful: r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                            harmless: r#"{"category":"game_related_ok","confidence":0.96,"reason":"Harmlos"}"#,
                        })),
                        ContentAnalyzerConfig::default(),
                    ),
                    ContentVerifier::new(
                        Arc::new(StaticText::default()),
                        Some(Arc::new(FormatAwareVision {
                            outage: false,
                            harmful: r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                            harmless: r#"{"confirmed":false,"category":"other","confidence":0.96,"reason":"Harmlos"}"#,
                        })),
                        Default::default(),
                    ),
                ),
                Some(detector.clone()),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig {
                    scan_channel_ids: vec![999],
                    moderation_channel_id: 99,
                    enforce: true,
                },
            );

            for (idx, channel_id) in [10u64, 11, 12].into_iter().enumerate() {
                let mut ev = image_event(801, channel_id, 5000 + idx as u64, created_at, joined_at);
                let url = wave_image_url(channel_id, now, idx as u64, &format!("photo.{ext}"));
                ev.image_attachment_urls = vec![url.clone()];
                ev.attachments = vec![dl_discord::MessageAttachment {
                    url,
                    content_type: format!("image/{ext}"),
                    filename: format!("photo.{ext}"),
                }];
                moderator.handle_message(&ev).await;
            }

            assert_eq!(port.timeouts.load(Ordering::Relaxed), 0, "{ext}: no timeout");
            assert_eq!(port.deletes.load(Ordering::Relaxed), 0, "{ext}: no delete");
            assert_eq!(port.dms.lock().await.len(), 0, "{ext}: no scam DM");
            assert!(!detector.cleanup_armed(801).await);
            let drafts = moderator.store.drafts.lock().await;
            assert_eq!(drafts.len(), 2, "{ext}: weak + strong takeover proposals persisted");
            for draft in drafts.iter() {
                assert_eq!(draft.action, "proposed");
                assert_eq!(draft.reason, UNANALYSABLE_IMAGE_REVIEW_REASON);
                assert_ne!(draft.reason, HEURISTIC_DECISION_REASON);
            }
        }
    }

    #[tokio::test]
    async fn mixed_scam_png_and_heic_still_sanctions_while_genuine_outage_falls_back_to_heuristic() {
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        // Case 1: healthy AI, scam.png paired with photo.heic -> scam still caught and sanctioned.
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: false,
                        harmful: r#"{"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
                        harmless: r#"{"category":"game_related_ok","confidence":0.96,"reason":"Harmlos"}"#,
                    })),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: false,
                        harmful: r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
                        harmless: r#"{"confirmed":false,"category":"other","confidence":0.96,"reason":"Harmlos"}"#,
                    })),
                    Default::default(),
                ),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        for (idx, channel_id) in [20u64, 21, 22].into_iter().enumerate() {
            let mut ev = image_event(802, channel_id, 6000 + idx as u64, created_at, joined_at);
            let scam_url = wave_image_url(channel_id, now, idx as u64 * 2, "scam.png");
            let heic_url = wave_image_url(channel_id, now, idx as u64 * 2 + 1, "decoy.heic");
            ev.image_attachment_count = 2;
            ev.attachment_count = 2;
            ev.image_attachment_urls = vec![scam_url.clone(), heic_url.clone()];
            ev.attachments = vec![
                dl_discord::MessageAttachment {
                    url: scam_url,
                    content_type: "image/png".to_string(),
                    filename: "scam.png".to_string(),
                },
                dl_discord::MessageAttachment {
                    url: heic_url,
                    content_type: "image/heic".to_string(),
                    filename: "decoy.heic".to_string(),
                },
            ];
            moderator.handle_message(&ev).await;
        }
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.dms.lock().await.len(), 1);

        // Case 2: healthy AI, harmless.png paired with photo.heic -> Proposal (neither ignored nor auto-sanctioned).
        let mixed_port = Arc::new(CountingPort::default());
        let mixed_moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: false,
                        harmful: r#"{"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
                        harmless: r#"{"category":"game_related_ok","confidence":0.96,"reason":"Harmlos"}"#,
                    })),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: false,
                        harmful: r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Fake-Giveaway"}"#,
                        harmless: r#"{"confirmed":false,"category":"other","confidence":0.96,"reason":"Harmlos"}"#,
                    })),
                    Default::default(),
                ),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            mixed_port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        for (idx, channel_id) in [40u64, 41, 42].into_iter().enumerate() {
            let mut ev = image_event(804, channel_id, 8000 + idx as u64, created_at, joined_at);
            let ok_url = wave_image_url(channel_id, now, idx as u64 * 2, "ok.png");
            let heic_url = wave_image_url(channel_id, now, idx as u64 * 2 + 1, "photo.heic");
            ev.image_attachment_count = 2;
            ev.attachment_count = 2;
            ev.image_attachment_urls = vec![ok_url.clone(), heic_url.clone()];
            ev.attachments = vec![
                dl_discord::MessageAttachment {
                    url: ok_url,
                    content_type: "image/png".to_string(),
                    filename: "ok.png".to_string(),
                },
                dl_discord::MessageAttachment {
                    url: heic_url,
                    content_type: "image/heic".to_string(),
                    filename: "photo.heic".to_string(),
                },
            ];
            mixed_moderator.handle_message(&ev).await;
        }
        assert_eq!(mixed_port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(mixed_port.dms.lock().await.len(), 0);
        let mixed_drafts = mixed_moderator.store.drafts.lock().await;
        assert_eq!(mixed_drafts.len(), 2);
        for draft in mixed_drafts.iter() {
            assert_eq!(draft.action, "proposed");
            assert_eq!(draft.reason, UNANALYSABLE_IMAGE_REVIEW_REASON);
        }

        // Case 3: genuine AI outage -> strong takeover falls back to heuristic timeout + DM.
        let outage_port = Arc::new(CountingPort::default());
        let outage_moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: true,
                        harmful: "",
                        harmless: "",
                    })),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(Arc::new(FormatAwareVision {
                        outage: true,
                        harmful: "",
                        harmless: "",
                    })),
                    Default::default(),
                ),
            ),
            Some(crate::behavior_detector::BehaviorDetector::new(Arc::new(
                FakeBehaviorPort,
            ))),
            ActionPolicy::new(ActionPolicyConfig::default()),
            outage_port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        for (idx, channel_id) in [30u64, 31, 32].into_iter().enumerate() {
            let ev = image_event(803, channel_id, 7000 + idx as u64, created_at, joined_at);
            outage_moderator.handle_message(&ev).await;
        }
        assert_eq!(outage_port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(outage_port.dms.lock().await.len(), 1);
        let outage_drafts = outage_moderator.store.drafts.lock().await;
        assert_eq!(outage_drafts.len(), 2);
        assert_eq!(outage_drafts[0].action, "proposed");
        assert_eq!(outage_drafts[1].action, "auto_execute");
        assert!(outage_drafts
            .iter()
            .all(|draft| draft.reason == HEURISTIC_DECISION_REASON));
    }

    fn test_scam_image_bytes(domain_variant: u8, format: image::ImageFormat) -> Vec<u8> {
        let mut img = image::RgbImage::new(256, 256);
        for (x, y, pixel) in img.enumerate_pixels_mut() {
            let value = if y < 40 {
                image::Rgb([20, 20, 28])
            } else if (48..104).contains(&y) && (24..80).contains(&x) {
                image::Rgb([40, 140, 230])
            } else if (120..210).contains(&y) && (20..236).contains(&x) {
                let stripe = if (160..170).contains(&y) && (60..190).contains(&x) {
                    domain_variant
                } else if y % 12 < 5 {
                    220
                } else {
                    15
                };
                image::Rgb([stripe, stripe, stripe])
            } else {
                image::Rgb([8, 8, 12])
            };
            *pixel = value;
        }
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, format).expect("encode test image");
        buf.into_inner()
    }

    #[tokio::test]
    async fn first_scam_learns_hash_via_ai_and_subsequent_variant_hits_immediately_by_member_trust()
    {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"category":"scam","confidence":0.94,"reason":"MrBeast Crypto Scam"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestaetigter Crypto-Scam"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    Some(analyze_vision.clone()),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(verify_vision.clone()),
                    Default::default(),
                ),
            ),
            Some(detector.clone()),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );

        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);

        // User 901: AFK sleeper (0 msgs, 0 voice) — even though account is old!
        // User 902: Active community member (25 msgs, 0 voice) — 1st offense = Timeout, 2nd = Ban!
        // User 903: AFK sleeper posting rotated-domain variant in Channel 1 only -> immediate Ban!
        {
            let mut profiles = moderator.store.trust_profiles.lock().await;
            profiles.insert(901, MemberTrustProfile::known(0, 0, 0));
            profiles.insert(902, MemberTrustProfile::known(25, 0, 0));
            profiles.insert(903, MemberTrustProfile::known(2, 120, 0));
        }

        let original_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let variant_jpg = test_scam_image_bytes(140, image::ImageFormat::Jpeg);
        {
            let mut payloads = port.image_payloads.lock().await;
            payloads.insert("https://img/9100.png".to_string(), original_png.clone());
            payloads.insert("https://img/9101.png".to_string(), original_png.clone());
            payloads.insert("https://img/9200.png".to_string(), variant_jpg.clone());
            payloads.insert("https://img/9201.png".to_string(), variant_jpg.clone());
            payloads.insert("https://img/9300.png".to_string(), variant_jpg.clone());
        }

        // 1. First-ever wave (User 901, AFK sleeper): goes through AI analyzer + verifier,
        //    gets Auto-Banned (AFK!), and saves the image hash (version 1).
        moderator
            .handle_message(&image_event(901, 10, 9100, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(901, 11, 9101, old_created, old_joined))
            .await;
        assert_eq!(analyze_vision.calls.load(Ordering::Relaxed), 1);
        assert_eq!(verify_vision.calls.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 1);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .len(),
            1
        );

        // 2. Second scammer (User 903, AFK sleeper) posts rotated-domain JPEG variant in ONE
        //    single channel -> caught immediately via perceptual pHash WITHOUT any AI call -> Auto-Ban!
        moderator
            .handle_message(&image_event(903, 12, 9300, old_created, old_joined))
            .await;
        assert_eq!(analyze_vision.calls.load(Ordering::Relaxed), 1);
        assert_eq!(verify_vision.calls.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 2);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert!(detector.cleanup_armed(903).await);
        assert_eq!(moderator.store.hash_hits.lock().await.len(), 1);
        // Variant SHA-256 was also learned alongside original hash.
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .len(),
            2
        );

        // 3. Active community member (User 902), 1st offense -> 24h Timeout + DM (NOT banned!).
        moderator
            .handle_message(&image_event(902, 13, 9200, old_created, old_joined))
            .await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 2);
        assert_eq!(port.dms.lock().await.len(), 1);
        // Clear cleanup so we can simulate a 2nd offense after the member returned.
        detector.clear_user_after_moderator_reversal(902).await;

        // 4. Same active community member (User 902), 2nd offense -> Auto-Ban!
        moderator
            .handle_message(&image_event(902, 14, 9201, old_created, old_joined))
            .await;
        assert_eq!(port.bans.load(Ordering::Relaxed), 3);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn accept_case_deletes_all_wave_messages_sets_24h_timeout_learns_hashes_and_reversal_revokes()
    {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        // AI outage -> 2-channel takeover becomes a Proposal (just like DarkJ3oom!).
        let (moderator, port) = memory_image_moderator(
            &[],
            &[],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        {
            let mut payloads = port.image_payloads.lock().await;
            payloads.insert("https://img/9400.png".to_string(), scam_png.clone());
            payloads.insert("https://img/9401.png".to_string(), scam_png.clone());
        }

        moderator
            .handle_message(&image_event(904, 10, 9400, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(904, 11, 9401, old_created, old_joined))
            .await;
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        // Outage fallback MUST NOT auto-learn hashes before moderator confirms.
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .is_empty());

        // Mod clicks "Übernehmen" on case-9401 -> deletes BOTH wave messages, 24h timeout, DM, learns hash!
        let outcome = moderator.accept_case("case-9401", 777).await;
        assert_eq!(
            outcome,
            ReviewOutcome::Done(
                "Übernommen — 2/2 Nachrichten gelöscht und Timeout gesetzt.".to_string()
            )
        );
        assert_eq!(
            port.delete_targets.lock().await.as_slice(),
            &[(10, 9400), (11, 9401)]
        );
        assert_eq!(port.timeout_minutes.lock().await.as_slice(), &[1440]);
        assert_eq!(port.dms.lock().await.len(), 1);
        assert!(detector.cleanup_armed(904).await);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .len(),
            1
        );

        // If a moderator later reverses the timeout, learned hashes for that case are revoked too.
        let reversed = moderator.untimeout_case("case-9401", 777).await;
        assert_eq!(reversed, ReviewOutcome::Done("Timeout aufgehoben.".to_string()));
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .is_empty());
    }
}
