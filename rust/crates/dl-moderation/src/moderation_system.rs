use dl_discord::{FeatureKey, Scope};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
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
use crate::case_embed::{
    build_case_components_for_buttons, build_compact_case_embed, CaseButtonSet, CaseCardOutcome,
    CompactCaseEmbedInput,
};
use crate::case_facts::{
    auto_action_for_facts, can_unban, can_untimeout, case_already_handled_for_proposal,
    case_was_reversed, deny_plan, next_facts, remaining_after_ban_lifted,
    remaining_after_timeout_lifted, CaseFactEvent, CaseFacts, FactState,
};
use crate::content_analyzer::{
    ContentModerationEvaluation, ContentModerationPipeline, ModerationInput,
    SingleImageConfirmOutcome,
};
use crate::image_hash::{
    compute_fingerprint_and_data_uri, compute_image_fingerprint_async, find_best_match, HashMatch,
    ImageFingerprint, ScamHashIndex, ScamImageHashRecord, CURRENT_HASH_VERSION,
};
use crate::moderation_channel::{DEFAULT_MODERATION_CHANNEL_ID, DEFAULT_SCAN_CHANNEL_IDS};
use crate::moderation_verdict::{
    ContentAnalysis, ModerationCategory, ModerationVerdict, VerificationDecision,
};
use crate::store::{CaseAttachment, CaseDraft, CaseRecord, ModerationStore, NewScamImageHash};
use crate::{
    card_update_failure_note, format_ban_error_reply, format_timeout_error_reply,
    format_unban_error_reply, format_untimeout_error_reply, DeleteSummary, ModPortError,
    ReviewOutcome,
};

const FOREIGN_INVITE_NOTICE: &str = "Fremde Discord-Einladungen sind hier nicht erlaubt.";
const HEURISTIC_DECISION_REASON: &str = "KI nicht erreichbar, Heuristik entschieden";
const UNANALYSABLE_IMAGE_REVIEW_REASON: &str = "Bilder nicht durch KI prüfbar, nur zur Sichtung";
const UNVERIFIED_REVIEW_REASON: &str = "Prüf-KI nicht erreichbar, nur zur Sichtung";
const KNOWN_SCAM_HASH_TRIGGER: &str = "known_scam_image_hash";
const SCAM_HASH_CACHE_TTL: Duration = Duration::from_secs(60);
const SCAM_HASH_ERROR_BACKOFF: Duration = Duration::from_secs(5);
const HASH_CHECK_TOTAL_BUDGET: Duration = Duration::from_secs(4);
const HASH_CHECK_BATCH_SIZE: usize = 4;
const ACTIVITY_WAVE_WINDOW_SECONDS: i64 = 120;
const REVIEW_IN_PROGRESS_REPLY: &str = "Dieser Fall wird gerade bearbeitet. Bitte kurz warten.";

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MirroredEvidence {
    pub files: Vec<ModerationEvidenceFile>,
    pub failed_count: usize,
}

#[async_trait]
pub trait ModerationPort: Send + Sync {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn send_moderation_notice(
        &self,
        channel_id: u64,
        user_id: u64,
        text: &str,
    ) -> Result<(), ModPortError>;
    async fn mirror_evidence_images(
        &self,
        image_urls: &[String],
    ) -> Result<MirroredEvidence, ModPortError>;
    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn send_takeover_dm(&self, user_id: u64, text: &str) -> Result<(), ModPortError>;
    async fn untimeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn unban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn post_moderation_case(
        &self,
        channel_id: u64,
        embed: Value,
        components: Value,
        files: Vec<ModerationEvidenceFile>,
    ) -> Result<u64, ModPortError>;
    async fn update_case_components(
        &self,
        _channel_id: u64,
        _message_id: u64,
        _components: Value,
    ) -> Result<(), ModPortError> {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModerationEvidenceFile {
    pub filename: String,
    pub data: Vec<u8>,
    pub source_url: String,
}

#[async_trait]
pub trait ModerationCaseStore: Send + Sync {
    async fn insert_case(&self, draft: CaseDraft) -> Option<String>;
    async fn update_case_facts(&self, case_id: &str, facts: CaseFacts) -> Result<(), String>;
    async fn update_case_state(
        &self,
        case_id: &str,
        action: &str,
        facts: CaseFacts,
    ) -> Result<(), String>;
    async fn set_review_message(&self, case_id: &str, message_id: u64) -> Result<(), String>;
    async fn fetch_case(&self, case_id: &str) -> Result<Option<CaseRecord>, String>;
    async fn resolve_case(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        facts: CaseFacts,
    ) -> Result<(), String>;
    async fn resolve_case_denied(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        reason: &str,
        facts: CaseFacts,
    ) -> Result<(), String>;
    async fn fetch_member_trust_profile(
        &self,
        guild_id: u64,
        user_id: u64,
        recent_wave_messages: u64,
    ) -> MemberTrustProfile {
        let _ = (guild_id, user_id, recent_wave_messages);
        MemberTrustProfile::unknown()
    }
    async fn load_active_scam_image_hashes(
        &self,
        hash_version: i16,
    ) -> Result<Vec<ScamImageHashRecord>, String> {
        let _ = hash_version;
        Ok(Vec::new())
    }
    async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
        let _ = entries;
        0
    }
    async fn record_scam_image_hash_hit(&self, hash_id: i64) {
        let _ = hash_id;
    }
    async fn revoke_scam_image_hashes_for_case(
        &self,
        case_id: &str,
        matched_hash_id: Option<i64>,
    ) -> Result<usize, String> {
        let _ = (case_id, matched_hash_id);
        Ok(0)
    }
}

#[async_trait]
impl ModerationCaseStore for ModerationStore {
    async fn insert_case(&self, draft: CaseDraft) -> Option<String> {
        ModerationStore::insert_case(self, draft).await
    }

    async fn update_case_facts(&self, case_id: &str, facts: CaseFacts) -> Result<(), String> {
        ModerationStore::update_case_facts(self, case_id, facts).await
    }

    async fn update_case_state(
        &self,
        case_id: &str,
        action: &str,
        facts: CaseFacts,
    ) -> Result<(), String> {
        ModerationStore::update_case_state(self, case_id, action, facts).await
    }

    async fn set_review_message(&self, case_id: &str, message_id: u64) -> Result<(), String> {
        ModerationStore::set_review_message(self, case_id, message_id).await
    }

    async fn fetch_case(&self, case_id: &str) -> Result<Option<CaseRecord>, String> {
        ModerationStore::fetch_case(self, case_id).await
    }

    async fn resolve_case(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        facts: CaseFacts,
    ) -> Result<(), String> {
        ModerationStore::resolve_case_with_facts(self, case_id, action, mod_id, facts).await
    }

    async fn resolve_case_denied(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        reason: &str,
        facts: CaseFacts,
    ) -> Result<(), String> {
        ModerationStore::resolve_case_denied_with_facts(
            self, case_id, action, mod_id, reason, facts,
        )
        .await
    }

    async fn fetch_member_trust_profile(
        &self,
        guild_id: u64,
        user_id: u64,
        recent_wave_messages: u64,
    ) -> MemberTrustProfile {
        ModerationStore::fetch_member_trust_profile(self, guild_id, user_id, recent_wave_messages)
            .await
    }

    async fn load_active_scam_image_hashes(
        &self,
        hash_version: i16,
    ) -> Result<Vec<ScamImageHashRecord>, String> {
        ModerationStore::load_active_scam_image_hashes(self, hash_version).await
    }

    async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
        ModerationStore::insert_scam_image_hashes(self, entries).await
    }

    async fn record_scam_image_hash_hit(&self, hash_id: i64) {
        ModerationStore::record_scam_image_hash_hit(self, hash_id).await;
    }

    async fn revoke_scam_image_hashes_for_case(
        &self,
        case_id: &str,
        matched_hash_id: Option<i64>,
    ) -> Result<usize, String> {
        ModerationStore::revoke_scam_image_hashes_for_case(self, case_id, matched_hash_id).await
    }
}

#[derive(Default)]
struct ScamHashCache {
    loaded_at: Option<Instant>,
    last_error_at: Option<Instant>,
    generation: u64,
    index: Arc<ScamHashIndex>,
}

enum HashLearningPlan {
    None,
    AiVerified {
        input_image_count: usize,
        has_text: bool,
        image_modality_high_damage: bool,
    },
}

#[derive(Default)]
struct LearningTracker {
    inflight: AtomicUsize,
    idle: tokio::sync::Notify,
}

struct LearningGuard {
    tracker: Arc<LearningTracker>,
}

impl Drop for LearningGuard {
    fn drop(&mut self) {
        if self.tracker.inflight.fetch_sub(1, AtomicOrdering::AcqRel) == 1 {
            self.tracker.idle.notify_waiters();
        }
    }
}

struct ReviewClaimGuard {
    in_flight: Arc<std::sync::Mutex<HashSet<String>>>,
    case_id: String,
}

impl Drop for ReviewClaimGuard {
    fn drop(&mut self) {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.remove(&self.case_id);
    }
}

pub struct ModerationSystem<S: ModerationCaseStore = ModerationStore> {
    pub store: S,
    pipeline: ContentModerationPipeline,
    behavior_detector: Option<Arc<BehaviorDetector>>,
    policy: ActionPolicy,
    port: Arc<dyn ModerationPort>,
    config: ModerationSystemConfig,
    scam_hash_cache: Arc<tokio::sync::Mutex<ScamHashCache>>,
    learning_tracker: Arc<LearningTracker>,
    in_flight_reviews: Arc<std::sync::Mutex<HashSet<String>>>,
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

impl<S: ModerationCaseStore + Clone + 'static> ModerationSystem<S> {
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
            scam_hash_cache: Arc::new(tokio::sync::Mutex::new(ScamHashCache::default())),
            learning_tracker: Arc::new(LearningTracker::default()),
            in_flight_reviews: Arc::new(std::sync::Mutex::new(HashSet::new())),
        })
    }

    fn try_claim_review(&self, case_id: &str) -> Option<ReviewClaimGuard> {
        let mut guard = self
            .in_flight_reviews
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.insert(case_id.to_string()) {
            return None;
        }
        Some(ReviewClaimGuard {
            in_flight: self.in_flight_reviews.clone(),
            case_id: case_id.to_string(),
        })
    }

    #[cfg(test)]
    async fn wait_for_background_learning(&self) {
        while self.learning_tracker.inflight.load(AtomicOrdering::Acquire) > 0 {
            let notified = self.learning_tracker.idle.notified();
            if self.learning_tracker.inflight.load(AtomicOrdering::Acquire) == 0 {
                break;
            }
            notified.await;
        }
    }

    async fn active_scam_image_hashes(&self) -> Arc<ScamHashIndex> {
        for _ in 0..2 {
            let gen_before = {
                let cache = self.scam_hash_cache.lock().await;
                if cache
                    .loaded_at
                    .is_some_and(|at| at.elapsed() < SCAM_HASH_CACHE_TTL)
                {
                    return Arc::clone(&cache.index);
                }
                if cache
                    .last_error_at
                    .is_some_and(|at| at.elapsed() < SCAM_HASH_ERROR_BACKOFF)
                {
                    return Arc::clone(&cache.index);
                }
                cache.generation
            };
            let loaded = self
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .map(|records| Arc::new(ScamHashIndex::new(records)));
            let mut cache = self.scam_hash_cache.lock().await;
            match loaded {
                Ok(index) => {
                    if cache.generation == gen_before {
                        cache.loaded_at = Some(Instant::now());
                        cache.last_error_at = None;
                        cache.index = Arc::clone(&index);
                        return index;
                    }
                }
                Err(_) => {
                    cache.last_error_at = Some(Instant::now());
                    return Arc::clone(&cache.index);
                }
            }
        }
        Arc::clone(&self.scam_hash_cache.lock().await.index)
    }

    async fn invalidate_scam_hash_cache(&self) {
        invalidate_scam_hash_cache_inner(&self.scam_hash_cache).await;
    }

    async fn recent_wave_messages(&self, user_id: u64) -> u64 {
        if let Some(detector) = &self.behavior_detector {
            detector
                .recent_message_count(user_id, ACTIVITY_WAVE_WINDOW_SECONDS)
                .await
                .max(1)
        } else {
            1
        }
    }

    async fn match_known_scam_images(
        &self,
        event: &dl_discord::MessageEvent,
    ) -> Option<(HashMatch, MirroredEvidence)> {
        if event.image_attachment_urls.is_empty() {
            return None;
        }
        let known = self.active_scam_image_hashes().await;
        if known.is_empty() {
            return None;
        }
        let deadline = tokio::time::Instant::now() + HASH_CHECK_TOTAL_BUDGET;
        let urls: Vec<String> = event
            .image_attachment_urls
            .iter()
            .take(crate::behavior_detector::EVIDENCE_IMAGE_LIMIT)
            .cloned()
            .collect();
        let mut collected_files = Vec::new();
        let mut failed_count = 0usize;
        for chunk in urls.chunks(HASH_CHECK_BATCH_SIZE) {
            if tokio::time::Instant::now() >= deadline {
                break;
            }
            let batch_result =
                tokio::time::timeout_at(deadline, self.port.mirror_evidence_images(chunk)).await;
            let batch_files = match batch_result {
                Ok(Ok(mirrored)) => {
                    failed_count += mirrored.failed_count;
                    mirrored.files
                }
                Ok(Err(err)) => {
                    failed_count += chunk.len();
                    tracing::warn!(
                        %err,
                        message_id = event.message_id,
                        "Moderation: Beweisbilder für Hash-Prüfung konnten nicht geladen werden"
                    );
                    continue;
                }
                Err(_) => {
                    tracing::warn!(
                        message_id = event.message_id,
                        "Moderation: Zeitlimit für Hash-Prüfung erreicht"
                    );
                    break;
                }
            };
            for mut file in batch_files {
                let fp = fingerprint_evidence_file(&mut file).await;
                collected_files.push(file);
                if let Some(fp) = fp {
                    if let Some(matched) = find_best_match(&fp, &known) {
                        return Some((
                            matched,
                            MirroredEvidence {
                                files: collected_files,
                                failed_count,
                            },
                        ));
                    }
                }
            }
        }
        None
    }

    async fn fingerprint_unique_candidates(
        &self,
        files: &mut [ModerationEvidenceFile],
    ) -> Vec<ImageFingerprint> {
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for file in files {
            let Some(fp) = fingerprint_evidence_file(file).await else {
                continue;
            };
            if seen.insert(fp.sha256.clone()) {
                candidates.push(fp);
            }
        }
        candidates
    }

    fn spawn_detached_image_hash_learning(
        &self,
        case_id: String,
        source: &'static str,
        files: Vec<ModerationEvidenceFile>,
    ) {
        if files.is_empty() {
            return;
        }
        let store = self.store.clone();
        let pipeline = self.pipeline.clone();
        let cache = self.scam_hash_cache.clone();
        let min_confidence = self.policy.config().auto_execute_verified_confidence;
        let tracker = self.learning_tracker.clone();
        tracker.inflight.fetch_add(1, AtomicOrdering::AcqRel);
        tokio::spawn(async move {
            let _guard = LearningGuard { tracker };
            let mut seen = HashSet::new();
            let mut candidates = Vec::new();
            let mut undecodable = 0usize;
            for file in files {
                let Some((fp, data_uri)) = compute_fingerprint_and_data_uri(file.data).await else {
                    undecodable += 1;
                    continue;
                };
                if seen.insert(fp.sha256.clone()) {
                    candidates.push((fp, data_uri));
                }
            }
            if undecodable > 0 {
                tracing::info!(
                    case_id = %case_id,
                    source,
                    undecodable,
                    "Moderation: Nicht dekodierbare Bilder beim Hash-Lernen uebersprungen"
                );
            }
            if candidates.is_empty() {
                return;
            }
            let total = candidates.len();
            let mut saved_total = 0usize;
            let mut skipped_not_high_damage = 0usize;
            for (index, (fp, data_uri)) in candidates.into_iter().enumerate() {
                match store.fetch_case(&case_id).await {
                    Ok(Some(current))
                        if case_was_reversed(&current.action, current.effective_facts()) =>
                    {
                        let remaining = total - index;
                        tracing::info!(
                            case_id = %case_id,
                            source,
                            action = %current.action,
                            saved = saved_total,
                            remaining,
                            "Moderation: Hash-Lernen nach zwischenzeitlichem Widerruf abgebrochen"
                        );
                        return;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            case_id = %case_id,
                            source,
                            "Moderation: Hash-Lernen wegen Case-Lesefehler abgebrochen"
                        );
                        return;
                    }
                }
                match pipeline
                    .confirm_single_image_high_damage(&data_uri, min_confidence)
                    .await
                {
                    SingleImageConfirmOutcome::Confirmed(category) => {
                        match store.fetch_case(&case_id).await {
                            Ok(Some(current))
                                if case_was_reversed(
                                    &current.action,
                                    current.effective_facts(),
                                ) =>
                            {
                                let remaining = total - index;
                                tracing::info!(
                                    case_id = %case_id,
                                    source,
                                    action = %current.action,
                                    saved = saved_total,
                                    remaining,
                                    "Moderation: Bestaetigten Bild-Hash nach zwischenzeitlichem Widerruf verworfen"
                                );
                                return;
                            }
                            Ok(_) => {}
                            Err(err) => {
                                tracing::warn!(
                                    %err,
                                    case_id = %case_id,
                                    source,
                                    "Moderation: Bestaetigten Bild-Hash wegen Case-Lesefehler verworfen"
                                );
                                return;
                            }
                        }
                        persist_confirmed_image_hashes_with(
                            &store,
                            &cache,
                            &case_id,
                            source,
                            &[(fp, category.as_label().to_string())],
                        )
                        .await;
                        saved_total += 1;
                    }
                    SingleImageConfirmOutcome::NotHighDamage => {
                        skipped_not_high_damage += 1;
                    }
                    SingleImageConfirmOutcome::ProviderUnavailable => {
                        let skipped_unavailable = total - index;
                        tracing::warn!(
                            case_id = %case_id,
                            source,
                            checked = index,
                            saved = saved_total,
                            skipped_unavailable,
                            total,
                            "Moderation: Hash-Lernen wegen KI-Ausfall vorzeitig beendet"
                        );
                        break;
                    }
                }
            }
            if skipped_not_high_damage > 0 || saved_total == 0 {
                tracing::info!(
                    case_id = %case_id,
                    source,
                    saved = saved_total,
                    skipped_not_high_damage,
                    total,
                    "Moderation: Hintergrund-Hash-Lernen abgeschlossen"
                );
            }
        });
    }

    async fn persist_confirmed_image_hashes(
        &self,
        case_id: &str,
        source: &str,
        confirmed: &[(ImageFingerprint, String)],
    ) {
        persist_confirmed_image_hashes_with(
            &self.store,
            &self.scam_hash_cache,
            case_id,
            source,
            confirmed,
        )
        .await;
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
                let delete_result = self
                    .port
                    .delete_message(
                        event.channel_id,
                        event.message_id,
                        "Automatische Moderation: Restwelle entfernt",
                    )
                    .await;
                let deleted = delete_result.is_ok();
                let wave_deleted = if let Some(detector) = &self.behavior_detector {
                    detector.note_cleanup_delete(event.author_id, deleted).await
                } else {
                    0
                };
                match delete_result {
                    Ok(()) => {
                        tracing::info!(
                            guild_id,
                            channel_id = event.channel_id,
                            message_id = event.message_id,
                            user_id = event.author_id,
                            wave_deleted,
                            "Moderation: Restwelle-Nachricht entfernt (kein neuer Case)"
                        );
                    }
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            guild_id,
                            channel_id = event.channel_id,
                            message_id = event.message_id,
                            user_id = event.author_id,
                            wave_deleted,
                            "Moderation: Restwelle-Nachricht konnte nicht entfernt werden"
                        );
                    }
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
                HashLearningPlan::None,
            )
            .await;
            return;
        }

        if let Some((matched, evidence_files)) = self.match_known_scam_images(event).await {
            let matched_category = category_for_hash_record(&matched.record);
            let mut hash_decision: Option<PolicyDecision> = None;
            let mut heuristic_fallback = false;

            if matched_category == ModerationCategory::Scam && !event.content.trim().is_empty() {
                let context_input = ModerationInput::new(
                    event.content.clone(),
                    event.image_attachment_urls.clone(),
                );
                let evaluation = self
                    .pipeline
                    .evaluate_behavior_trigger(&context_input, KNOWN_SCAM_HASH_TRIGGER)
                    .await;
                let context_verdict = evaluation.verdict.as_ref();
                let unverified_or_unavailable = context_verdict.is_none_or(|verdict| {
                    verdict.ai_unavailable()
                        || verdict.input_unanalysable()
                        || verdict.verification_missing()
                });
                if unverified_or_unavailable {
                    let combined = self
                        .policy
                        .decide_combined(context_verdict, behavior_signal.as_ref());
                    let fallback = if matches!(combined, PolicyDecision::Ignore) {
                        PolicyDecision::Proposal {
                            timeout_minutes: self.policy.config().behavior_proposal_timeout_minutes,
                        }
                    } else {
                        self.policy.apply_member_trust(
                            combined,
                            &MemberTrustProfile::unknown(),
                            false,
                        )
                    };
                    heuristic_fallback = matches!(fallback, PolicyDecision::AutoExecute { .. });
                    hash_decision = Some(fallback);
                } else if !context_verdict.is_some_and(|verdict| {
                    verdict.verification.confirmed && verdict.verification.category.is_high_damage()
                }) {
                    log_judge_decision(
                        event,
                        &PolicyDecision::Ignore,
                        Some(PolicyDecisionSource::Content),
                        Some(&evaluation),
                        behavior_signal.as_ref(),
                    );
                    self.persist_non_action_decision(
                        guild_id,
                        event,
                        Some(&evaluation),
                        behavior_signal.as_ref(),
                        "ignored",
                    )
                    .await;
                    return;
                }
            }

            self.store
                .record_scam_image_hash_hit(matched.record.id)
                .await;
            let decision = match hash_decision {
                Some(fallback) => fallback,
                None => {
                    let recent_msgs = self.recent_wave_messages(event.author_id).await;
                    let profile = self
                        .store
                        .fetch_member_trust_profile(guild_id, event.author_id, recent_msgs)
                        .await;
                    PolicyDecision::AutoExecute {
                        action: profile.sanction_for_confirmed_scam(),
                        timeout_minutes: self.policy.config().timeout_minutes,
                    }
                }
            };
            let mut verdict = known_scam_hash_verdict(&matched);
            if heuristic_fallback {
                verdict.verification.confirmed = false;
                verdict.verification.reason = HEURISTIC_DECISION_REASON.to_string();
            }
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
                HashLearningPlan::None,
            )
            .await;
            return;
        }

        let Some(signal) = behavior_signal.as_ref() else {
            return;
        };
        let input = moderation_input_for_event(event, Some(signal));
        let input_image_count = input.image_urls.len();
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
        let image_modality_high_damage = content_evaluation
            .as_ref()
            .is_some_and(|evaluation| evaluation.image_modality_high_damage);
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
                let recent_msgs = self.recent_wave_messages(event.author_id).await;
                let profile = self
                    .store
                    .fetch_member_trust_profile(guild_id, event.author_id, recent_msgs)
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
        let hash_learning_plan = if ai_confirmed
            && image_modality_high_damage
            && verdict.verification.category.is_high_damage()
            && matches!(
                decision,
                PolicyDecision::AutoExecute {
                    action: ModerationAction::Timeout | ModerationAction::Ban,
                    ..
                }
            ) {
            HashLearningPlan::AiVerified {
                input_image_count,
                has_text: !event.content.trim().is_empty(),
                image_modality_high_damage,
            }
        } else {
            HashLearningPlan::None
        };
        self.persist_execute_and_post(
            guild_id,
            event,
            verdict,
            behavior_signal,
            decision,
            None,
            hash_learning_plan,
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
            CaseFacts::default(),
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
        prefetched_evidence: Option<MirroredEvidence>,
        hash_learning_plan: HashLearningPlan,
    ) {
        let action = match decision {
            PolicyDecision::AutoExecute { .. } => "auto_execute",
            PolicyDecision::Proposal { .. } => "proposed",
            PolicyDecision::Ignore => "ignored",
        };
        let is_takeover_signal = behavior_signal
            .as_ref()
            .is_some_and(|signal| signal.trigger_type == BehaviorTriggerType::AccountTakeover);
        let should_send_scam_dm = verdict.verification.category == ModerationCategory::Scam
            || (is_takeover_signal && verdict.ai_unavailable());
        let initial_facts = match decision {
            PolicyDecision::AutoExecute { action, .. } if self.config.enforce => {
                let with_delete = next_facts(CaseFacts::default(), CaseFactEvent::AttemptDelete);
                match action {
                    ModerationAction::DeleteOnly => with_delete,
                    ModerationAction::Timeout => {
                        next_facts(with_delete, CaseFactEvent::AttemptTimeout)
                    }
                    ModerationAction::Ban => next_facts(with_delete, CaseFactEvent::AttemptBan),
                }
            }
            _ => CaseFacts::default(),
        };
        let draft = self.case_draft(
            guild_id,
            event,
            &verdict,
            behavior_signal.as_ref(),
            action,
            &decision,
            initial_facts,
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

        let evidence_urls = evidence_image_urls(event, behavior_signal.as_ref());
        let attempted_image_count = evidence_urls
            .len()
            .min(crate::behavior_detector::EVIDENCE_IMAGE_LIMIT);
        let (evidence_files, failed_image_count) = match prefetched_evidence {
            Some(mirrored) => (mirrored.files, mirrored.failed_count),
            None => match self.port.mirror_evidence_images(&evidence_urls).await {
                Ok(mirrored) => {
                    if mirrored.failed_count > 0 {
                        tracing::warn!(
                            case_id,
                            mirrored = mirrored.files.len(),
                            failed = mirrored.failed_count,
                            attempted = attempted_image_count,
                            "Moderation: Nicht alle Beweisbilder konnten gespiegelt werden"
                        );
                    }
                    (mirrored.files, mirrored.failed_count)
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        case_id,
                        attempted = attempted_image_count,
                        "Moderation: Beweisbilder konnten nicht gespiegelt werden"
                    );
                    (Vec::new(), attempted_image_count)
                }
            },
        };
        let evidence_file_count = evidence_files.len();
        let mut learning_files = if self.config.enforce
            && matches!(hash_learning_plan, HashLearningPlan::AiVerified { .. })
        {
            evidence_files.clone()
        } else {
            Vec::new()
        };
        let mut executed_actions = Vec::new();
        let mut button_set = CaseButtonSet::from_policy_decision(&decision);
        let mut card_outcome = CaseCardOutcome::from_policy_decision(&decision);
        let mut sanction_confirmed = false;
        if let PolicyDecision::AutoExecute {
            action,
            timeout_minutes,
        } = decision
        {
            if self.config.enforce {
                let delete_targets = auto_delete_targets(event, behavior_signal.as_ref());
                let mut deletes = DeleteSummary::default();
                for (channel_id, message_id) in &delete_targets {
                    let result = self
                        .port
                        .delete_message(
                            *channel_id,
                            *message_id,
                            "Automatische Moderation: Nachricht entfernt",
                        )
                        .await;
                    if let Err(err) = &result {
                        tracing::warn!(
                            %err,
                            case_id,
                            channel_id = *channel_id,
                            message_id = *message_id,
                            "Moderation: Nachricht konnte bei Auto-Execute nicht gelöscht werden"
                        );
                    }
                    deletes.record(&result);
                }
                executed_actions.push(deletes.executed_action_entry());
                let mut facts = next_facts(initial_facts, delete_fact_event(&deletes));
                match action {
                    ModerationAction::DeleteOnly => {
                        if deletes.all_deleted() {
                            match self
                                .port
                                .send_moderation_notice(
                                    event.channel_id,
                                    event.author_id,
                                    FOREIGN_INVITE_NOTICE,
                                )
                                .await
                            {
                                Ok(()) => executed_actions.push("notice:ok".to_string()),
                                Err(err) => {
                                    tracing::warn!(
                                        %err,
                                        case_id,
                                        channel_id = event.channel_id,
                                        user_id = event.author_id,
                                        "Moderation: Moderationshinweis konnte nicht gesendet werden"
                                    );
                                    executed_actions.push(if err.is_uncertain() {
                                        "notice:unklar".to_string()
                                    } else {
                                        "notice:fehlgeschlagen".to_string()
                                    });
                                }
                            }
                        } else {
                            executed_actions.push("notice:übersprungen".to_string());
                        }
                    }
                    ModerationAction::Timeout => {
                        match self
                            .port
                            .timeout_member(
                                guild_id,
                                event.author_id,
                                timeout_minutes,
                                "Automatische Moderation: Timeout",
                            )
                            .await
                        {
                            Ok(()) => {
                                facts = next_facts(facts, CaseFactEvent::TimeoutConfirmed);
                                executed_actions.push("timeout:ok".to_string());
                                if should_send_scam_dm {
                                    match self
                                        .port
                                        .send_takeover_dm(
                                            event.author_id,
                                            &takeover_dm_text(timeout_minutes, &case_id),
                                        )
                                        .await
                                    {
                                        Ok(()) => executed_actions.push("dm:ok".to_string()),
                                        Err(err) => {
                                            tracing::warn!(
                                                %err,
                                                case_id,
                                                user_id = event.author_id,
                                                "Moderation: Takeover-DM fehlgeschlagen"
                                            );
                                            executed_actions.push(if err.is_uncertain() {
                                                "dm:unklar".to_string()
                                            } else {
                                                "dm:fehlgeschlagen".to_string()
                                            });
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                tracing::warn!(
                                    %err,
                                    case_id,
                                    guild_id,
                                    user_id = event.author_id,
                                    "Moderation: Auto-Timeout fehlgeschlagen"
                                );
                                let uncertain = err.is_uncertain();
                                facts = next_facts(
                                    facts,
                                    if uncertain {
                                        CaseFactEvent::TimeoutUncertain
                                    } else {
                                        CaseFactEvent::TimeoutRefused
                                    },
                                );
                                executed_actions.push(if uncertain {
                                    "timeout:unklar".to_string()
                                } else {
                                    "timeout:fehlgeschlagen".to_string()
                                });
                            }
                        }
                    }
                    ModerationAction::Ban => {
                        match self
                            .port
                            .ban_member(guild_id, event.author_id, "Automatische Moderation: Bann")
                            .await
                        {
                            Ok(()) => {
                                facts = next_facts(facts, CaseFactEvent::BanConfirmed);
                                executed_actions.push("ban:ok".to_string());
                            }
                            Err(err) => {
                                tracing::warn!(
                                    %err,
                                    case_id,
                                    guild_id,
                                    user_id = event.author_id,
                                    "Moderation: Auto-Bann fehlgeschlagen"
                                );
                                let uncertain = err.is_uncertain();
                                facts = next_facts(
                                    facts,
                                    if uncertain {
                                        CaseFactEvent::BanUncertain
                                    } else {
                                        CaseFactEvent::BanRefused
                                    },
                                );
                                executed_actions.push(if uncertain {
                                    "ban:unklar".to_string()
                                } else {
                                    "ban:fehlgeschlagen".to_string()
                                });
                            }
                        }
                    }
                }
                sanction_confirmed = facts.ban.is_done() || facts.timeout.is_done();
                card_outcome = CaseCardOutcome::from_auto_execute(action, facts);
                button_set = CaseButtonSet::for_auto_execute(action, facts);
                let final_action = auto_action_for_facts(action, facts);
                if let Err(err) = self
                    .store
                    .update_case_state(&case_id, final_action, facts)
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        final_action,
                        "Moderation: Auto-Execute-Status konnte nicht gespeichert werden"
                    );
                    executed_actions.push("status:nicht_gespeichert".to_string());
                }
                if matches!(action, ModerationAction::Timeout | ModerationAction::Ban)
                    && sanction_confirmed
                {
                    if let Some(detector) = &self.behavior_detector {
                        detector.arm_takeover_cleanup(event.author_id).await;
                    }
                }
            } else {
                card_outcome = CaseCardOutcome::Shadow;
                button_set = CaseButtonSet::for_auto_execute(action, CaseFacts::default());
                executed_actions.push("shadow:no_action".to_string());
                if let Err(err) = self
                    .store
                    .update_case_state(&case_id, "auto_execute_shadow", CaseFacts::default())
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        "Moderation: Shadow-Status konnte nicht gespeichert werden"
                    );
                }
            }
        }

        let embed_input = CompactCaseEmbedInput {
            guild_id,
            channel_id: event.channel_id,
            message_id: event.message_id,
            user_id: event.author_id,
            user_tag: event.author_display_name.clone(),
            verdict,
            behavior_signal,
            policy_decision: decision.clone(),
            card_outcome,
            executed_actions,
            mirrored_image_count: evidence_file_count,
            failed_image_count,
        };
        let embed = build_compact_case_embed(&embed_input);
        let components = build_case_components_for_buttons(&case_id, button_set);
        match self
            .port
            .post_moderation_case(
                self.config.moderation_channel_id,
                embed,
                components.clone(),
                evidence_files,
            )
            .await
        {
            Ok(message_id) => {
                if let Err(err) = self.store.set_review_message(&case_id, message_id).await {
                    tracing::warn!(
                        %err,
                        case_id,
                        message_id,
                        "Moderation: Review-Message-ID konnte nicht gespeichert werden"
                    );
                }
            }
            Err(ModPortError::Refused(err)) if evidence_file_count > 0 => {
                tracing::warn!(
                    %err,
                    case_id,
                    file_count = evidence_file_count,
                    "Moderation: Bildupload für Fallkarte abgelehnt, sende Fallkarte ohne Bildanhang"
                );
                let mut fallback_input = embed_input;
                fallback_input.mirrored_image_count = 0;
                fallback_input.failed_image_count = fallback_input
                    .failed_image_count
                    .saturating_add(evidence_file_count);
                let fallback_embed = build_compact_case_embed(&fallback_input);
                match self
                    .port
                    .post_moderation_case(
                        self.config.moderation_channel_id,
                        fallback_embed,
                        components,
                        Vec::new(),
                    )
                    .await
                {
                    Ok(message_id) => {
                        if let Err(err) = self.store.set_review_message(&case_id, message_id).await
                        {
                            tracing::warn!(
                                %err,
                                case_id,
                                message_id,
                                "Moderation: Review-Message-ID (Fallback) konnte nicht gespeichert werden"
                            );
                        }
                    }
                    Err(fallback_err) => {
                        tracing::warn!(
                            %fallback_err,
                            case_id,
                            "Moderation: Fallkarte ohne Bildanhang konnte ebenfalls nicht gesendet werden"
                        );
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    case_id,
                    "Moderation: Fallkarte konnte nicht gesendet werden"
                );
            }
        }
        if self.config.enforce && sanction_confirmed && !learning_files.is_empty() {
            if let HashLearningPlan::AiVerified {
                input_image_count,
                has_text,
                image_modality_high_damage,
            } = hash_learning_plan
            {
                let direct_single = input_image_count == 1
                    && !has_text
                    && image_modality_high_damage
                    && learning_files.len() == evidence_urls.len();
                if direct_single {
                    let candidates = self
                        .fingerprint_unique_candidates(&mut learning_files)
                        .await;
                    if candidates.len() == 1 {
                        self.persist_confirmed_image_hashes(
                            &case_id,
                            "ai_verified",
                            &[(candidates[0].clone(), case_category)],
                        )
                        .await;
                    } else if !candidates.is_empty() {
                        self.spawn_detached_image_hash_learning(
                            case_id,
                            "ai_verified",
                            learning_files,
                        );
                    }
                } else {
                    self.spawn_detached_image_hash_learning(case_id, "ai_verified", learning_files);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn case_draft(
        &self,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        verdict: &ModerationVerdict,
        behavior_signal: Option<&BehaviorSignal>,
        action: &str,
        policy_decision: &PolicyDecision,
        facts: CaseFacts,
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
            facts,
        }
    }

    async fn mirror_mod_case_images(
        &self,
        case_id: &str,
        image_urls: &[String],
    ) -> Vec<ModerationEvidenceFile> {
        match self.port.mirror_evidence_images(image_urls).await {
            Ok(mirrored) => {
                if mirrored.files.is_empty() && !image_urls.is_empty() {
                    tracing::warn!(
                        case_id,
                        url_count = image_urls.len(),
                        "Moderation: Keine Beweisbilder fuer Hash-Lernen abrufbar"
                    );
                } else if mirrored.failed_count > 0 {
                    tracing::warn!(
                        case_id,
                        mirrored = mirrored.files.len(),
                        failed = mirrored.failed_count,
                        "Moderation: Nicht alle Beweisbilder fuer Hash-Lernen abrufbar"
                    );
                }
                mirrored.files
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    case_id,
                    url_count = image_urls.len(),
                    "Moderation: Beweisbilder fuer Hash-Lernen konnten nicht geladen werden"
                );
                Vec::new()
            }
        }
    }

    pub async fn accept_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(_claim) = self.try_claim_review(case_id) else {
            return ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string());
        };
        let case = match self.store.fetch_case(case_id).await {
            Ok(Some(case)) => case,
            Ok(None) => return ReviewOutcome::NotFound,
            Err(_) => return ReviewOutcome::LoadFailed,
        };
        let current_facts = case.effective_facts();
        if case_already_handled_for_proposal(&case.action, current_facts) {
            return ReviewOutcome::AlreadyHandled;
        }
        let attempted_facts = next_facts(
            next_facts(current_facts, CaseFactEvent::AttemptDelete),
            CaseFactEvent::AttemptTimeout,
        );
        if let Err(err) = self.store.update_case_facts(case_id, attempted_facts).await {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Vorab-Status vor Übernahme konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(
                "Es wurde nichts bei Discord ausgeführt, weil der Fall-Status vorab nicht gespeichert werden konnte. Bitte erneut versuchen."
                    .to_string(),
            );
        }
        let mirrored_files = if is_hashable_mod_confirmed_case(&case) {
            self.mirror_mod_case_images(case_id, &case.image_urls).await
        } else {
            Vec::new()
        };
        let targets = case_delete_targets(&case);
        let mut deletes = DeleteSummary::default();
        for (channel_id, message_id) in &targets {
            let result = self
                .port
                .delete_message(
                    *channel_id,
                    *message_id,
                    "Von Moderator bestätigt: Nachricht entfernt",
                )
                .await;
            if let Err(err) = &result {
                tracing::warn!(
                    %err,
                    case_id,
                    channel_id = *channel_id,
                    message_id = *message_id,
                    "Moderation: Nachricht konnte bei Moderator-Übernahme nicht gelöscht werden"
                );
            }
            deletes.record(&result);
        }
        let facts_after_delete = next_facts(attempted_facts, delete_fact_event(&deletes));
        let is_takeover = case.trigger_type.as_deref() == Some("account_takeover");
        let parsed_category = ModerationCategory::from_label(&case.category);
        let timeout_minutes = if is_takeover {
            self.policy.config().timeout_minutes
        } else {
            case.timeout_minutes
                .filter(|minutes| *minutes > 0)
                .unwrap_or_else(|| self.policy.config().timeout_minutes)
        };
        if let Err(err) = self
            .port
            .timeout_member(
                case.guild_id,
                case.user_id,
                timeout_minutes,
                "Von Moderator bestätigt: Timeout",
            )
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                guild_id = case.guild_id,
                user_id = case.user_id,
                mod_id,
                deleted_count = deletes.deleted,
                target_count = deletes.total,
                "Moderation: Timeout bei Moderator-Uebernahme fehlgeschlagen"
            );
            let final_facts = next_facts(
                facts_after_delete,
                if err.is_uncertain() {
                    CaseFactEvent::TimeoutUncertain
                } else {
                    CaseFactEvent::TimeoutRefused
                },
            );
            let next_action = if err.is_uncertain() {
                "accept_timeout_uncertain"
            } else {
                case.action.as_str()
            };
            let mut reply = format_timeout_error_reply(&err, deletes);
            if let Err(store_err) = self
                .store
                .update_case_state(case_id, next_action, final_facts)
                .await
            {
                tracing::warn!(
                    %store_err,
                    case_id,
                    next_action,
                    "Moderation: Fall-Status nach fehlgeschlagenem/unklarem Timeout konnte nicht gespeichert werden"
                );
                reply.push_str(" Der Fall-Status konnte nicht aktualisiert werden.");
            }
            if final_facts.any_sanction_may_stand() {
                if let Some(review_msg_id) = case.mod_review_message_id {
                    let components = build_case_components_for_buttons(
                        case_id,
                        CaseButtonSet::from_facts(final_facts, true),
                    );
                    if let Err(card_err) = self
                        .port
                        .update_case_components(
                            self.config.moderation_channel_id,
                            review_msg_id,
                            components,
                        )
                        .await
                    {
                        tracing::warn!(
                            %card_err,
                            case_id,
                            message_id = review_msg_id,
                            "Moderation: Fallkarte konnte nach unklarem Timeout nicht aktualisiert werden"
                        );
                        reply.push_str(card_update_failure_note(&card_err));
                    }
                }
            }
            return ReviewOutcome::Done(reply);
        }
        let final_facts = next_facts(facts_after_delete, CaseFactEvent::TimeoutConfirmed);
        let mut extra_notes = String::new();
        if is_takeover || parsed_category == ModerationCategory::Scam {
            if let Err(err) = self
                .port
                .send_takeover_dm(case.user_id, &takeover_dm_text(timeout_minutes, case_id))
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    user_id = case.user_id,
                    "Moderation: Takeover-DM nach Moderator-Übernahme fehlgeschlagen"
                );
                if err.is_uncertain() {
                    extra_notes.push_str(" Es ist unklar, ob die Hinweis-DM zugestellt wurde.");
                } else {
                    extra_notes
                        .push_str(" Die Hinweis-DM an den Nutzer konnte nicht zugestellt werden.");
                }
            }
        }
        if is_takeover || parsed_category.is_high_damage() {
            if let Some(detector) = &self.behavior_detector {
                detector.arm_takeover_cleanup(case.user_id).await;
            }
        }
        if let Err(err) = self
            .store
            .resolve_case(case_id, "accepted", mod_id, final_facts)
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Übernahme-Status konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(format!(
                "Timeout gesetzt ({}), aber der Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen.{extra_notes}",
                deletes.moderator_phrase()
            ));
        }
        if let Some(review_msg_id) = case.mod_review_message_id {
            let components = build_case_components_for_buttons(
                case_id,
                CaseButtonSet::from_facts(final_facts, false),
            );
            if let Err(err) = self
                .port
                .update_case_components(
                    self.config.moderation_channel_id,
                    review_msg_id,
                    components,
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    message_id = review_msg_id,
                    "Moderation: Fallkarte konnte nach Übernahme nicht aktualisiert werden"
                );
                extra_notes.push_str(card_update_failure_note(&err));
            }
        }
        if !mirrored_files.is_empty() {
            self.spawn_detached_image_hash_learning(
                case_id.to_string(),
                "mod_accepted",
                mirrored_files,
            );
        }
        let base = if deletes.all_deleted() {
            if deletes.total > 1 {
                format!(
                    "Übernommen: {}/{} Nachrichten gelöscht und Timeout gesetzt.",
                    deletes.deleted, deletes.total
                )
            } else {
                "Übernommen: Nachricht gelöscht und Timeout gesetzt.".to_string()
            }
        } else {
            format!("Timeout gesetzt, aber {}.", deletes.moderator_phrase())
        };
        ReviewOutcome::Done(format!("{base}{extra_notes}"))
    }

    pub async fn ban_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(_claim) = self.try_claim_review(case_id) else {
            return ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string());
        };
        let case = match self.store.fetch_case(case_id).await {
            Ok(Some(case)) => case,
            Ok(None) => return ReviewOutcome::NotFound,
            Err(_) => return ReviewOutcome::LoadFailed,
        };
        let current_facts = case.effective_facts();
        if case_already_handled_for_proposal(&case.action, current_facts) {
            return ReviewOutcome::AlreadyHandled;
        }
        let attempted_facts = next_facts(
            next_facts(current_facts, CaseFactEvent::AttemptDelete),
            CaseFactEvent::AttemptBan,
        );
        if let Err(err) = self.store.update_case_facts(case_id, attempted_facts).await {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Vorab-Status vor Bann konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(
                "Es wurde nichts bei Discord ausgeführt, weil der Fall-Status vorab nicht gespeichert werden konnte. Bitte erneut versuchen."
                    .to_string(),
            );
        }
        let mirrored_files = if is_hashable_mod_confirmed_case(&case) {
            self.mirror_mod_case_images(case_id, &case.image_urls).await
        } else {
            Vec::new()
        };
        let targets = case_delete_targets(&case);
        let mut deletes = DeleteSummary::default();
        for (channel_id, message_id) in &targets {
            let result = self
                .port
                .delete_message(
                    *channel_id,
                    *message_id,
                    "Von Moderator bestätigt: Nachricht entfernt (Bann)",
                )
                .await;
            if let Err(err) = &result {
                tracing::warn!(
                    %err,
                    case_id,
                    channel_id = *channel_id,
                    message_id = *message_id,
                    "Moderation: Nachricht konnte bei Moderator-Bann nicht gelöscht werden"
                );
            }
            deletes.record(&result);
        }
        let facts_after_delete = next_facts(attempted_facts, delete_fact_event(&deletes));
        if let Err(err) = self
            .port
            .ban_member(case.guild_id, case.user_id, "Von Moderator bestätigt: Bann")
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                guild_id = case.guild_id,
                user_id = case.user_id,
                mod_id,
                deleted_count = deletes.deleted,
                target_count = deletes.total,
                "Moderation: Bann bei Moderator-Bestaetigung fehlgeschlagen"
            );
            let final_facts = next_facts(
                facts_after_delete,
                if err.is_uncertain() {
                    CaseFactEvent::BanUncertain
                } else {
                    CaseFactEvent::BanRefused
                },
            );
            let next_action = if err.is_uncertain() {
                "ban_uncertain"
            } else {
                case.action.as_str()
            };
            let mut reply = format_ban_error_reply(&err, deletes);
            if let Err(store_err) = self
                .store
                .update_case_state(case_id, next_action, final_facts)
                .await
            {
                tracing::warn!(
                    %store_err,
                    case_id,
                    next_action,
                    "Moderation: Fall-Status nach fehlgeschlagenem/unklarem Bann konnte nicht gespeichert werden"
                );
                reply.push_str(" Der Fall-Status konnte nicht aktualisiert werden.");
            }
            if final_facts.any_sanction_may_stand() {
                if let Some(review_msg_id) = case.mod_review_message_id {
                    let components = build_case_components_for_buttons(
                        case_id,
                        CaseButtonSet::from_facts(final_facts, true),
                    );
                    if let Err(card_err) = self
                        .port
                        .update_case_components(
                            self.config.moderation_channel_id,
                            review_msg_id,
                            components,
                        )
                        .await
                    {
                        tracing::warn!(
                            %card_err,
                            case_id,
                            message_id = review_msg_id,
                            "Moderation: Fallkarte konnte nach unklarem Bann nicht aktualisiert werden"
                        );
                        reply.push_str(card_update_failure_note(&card_err));
                    }
                }
            }
            return ReviewOutcome::Done(reply);
        }
        let final_facts = next_facts(facts_after_delete, CaseFactEvent::BanConfirmed);
        let is_takeover = case.trigger_type.as_deref() == Some("account_takeover");
        let parsed_category = ModerationCategory::from_label(&case.category);
        if is_takeover || parsed_category.is_high_damage() {
            if let Some(detector) = &self.behavior_detector {
                detector.arm_takeover_cleanup(case.user_id).await;
            }
        }
        if let Err(err) = self
            .store
            .resolve_case(case_id, "banned", mod_id, final_facts)
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Bann-Status konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(format!(
                "Gebannt ({}), aber der Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen.",
                deletes.moderator_phrase()
            ));
        }
        let mut extra_notes = String::new();
        if let Some(review_msg_id) = case.mod_review_message_id {
            let components = build_case_components_for_buttons(
                case_id,
                CaseButtonSet::from_facts(final_facts, false),
            );
            if let Err(err) = self
                .port
                .update_case_components(
                    self.config.moderation_channel_id,
                    review_msg_id,
                    components,
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    message_id = review_msg_id,
                    "Moderation: Fallkarte konnte nach Bann nicht aktualisiert werden"
                );
                extra_notes.push_str(card_update_failure_note(&err));
            }
        }
        if !mirrored_files.is_empty() {
            self.spawn_detached_image_hash_learning(
                case_id.to_string(),
                "mod_banned",
                mirrored_files,
            );
        }
        let base = if deletes.all_deleted() {
            if deletes.total > 1 {
                format!(
                    "Gebannt: {}/{} Nachrichten gelöscht.",
                    deletes.deleted, deletes.total
                )
            } else {
                "Gebannt: Nachricht gelöscht.".to_string()
            }
        } else {
            format!("Gebannt, aber {}.", deletes.moderator_phrase())
        };
        ReviewOutcome::Done(format!("{base}{extra_notes}"))
    }

    pub async fn deny_case(&self, case_id: &str, mod_id: u64, reason: &str) -> ReviewOutcome {
        let Some(_claim) = self.try_claim_review(case_id) else {
            return ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string());
        };
        let case = match self.store.fetch_case(case_id).await {
            Ok(Some(case)) => case,
            Ok(None) => return ReviewOutcome::NotFound,
            Err(_) => return ReviewOutcome::LoadFailed,
        };
        let facts = case.effective_facts();
        if case_already_handled_for_proposal(&case.action, facts) {
            return ReviewOutcome::AlreadyHandled;
        }
        match self
            .store
            .revoke_scam_image_hashes_for_case(case_id, case.matched_hash_id)
            .await
        {
            Ok(revoked) => {
                if revoked > 0 {
                    self.invalidate_scam_hash_cache().await;
                }
            }
            Err(_) => {
                return ReviewOutcome::Done(
                    "Verwerfen fehlgeschlagen (Bild-Hash-Widerruf). Bitte erneut versuchen."
                        .to_string(),
                );
            }
        }
        let plan = deny_plan(facts);
        if let Err(err) = self
            .store
            .resolve_case_denied(case_id, plan.target_action, mod_id, reason, facts)
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                target_action = plan.target_action,
                "Moderation: Verwerfen konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(
                "Verwerfen konnte nicht gespeichert werden. Bitte erneut versuchen.".to_string(),
            );
        }
        let mut extra_notes = String::new();
        if let Some(review_msg_id) = case.mod_review_message_id {
            let next_components = build_case_components_for_buttons(case_id, plan.button_set);
            if let Err(err) = self
                .port
                .update_case_components(
                    self.config.moderation_channel_id,
                    review_msg_id,
                    next_components,
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    message_id = review_msg_id,
                    "Moderation: Fallkarte konnte nach Verwerfen nicht aktualisiert werden"
                );
                extra_notes.push_str(card_update_failure_note(&err));
            }
        }
        ReviewOutcome::Done(format!("{}{extra_notes}", plan.reply))
    }

    pub async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(_claim) = self.try_claim_review(case_id) else {
            return ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string());
        };
        let case = match self.store.fetch_case(case_id).await {
            Ok(Some(case)) => case,
            Ok(None) => return ReviewOutcome::NotFound,
            Err(_) => return ReviewOutcome::LoadFailed,
        };
        let facts = case.effective_facts();
        if !can_untimeout(&case.action, facts) {
            return ReviewOutcome::AlreadyHandled;
        }
        let already_lifted =
            case.action == "untimeout_pending_hash_revoke" || facts.timeout == FactState::Lifted;
        if !already_lifted {
            if let Err(err) = self
                .port
                .untimeout_member(
                    case.guild_id,
                    case.user_id,
                    "Timeout durch Moderator aufgehoben",
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    guild_id = case.guild_id,
                    user_id = case.user_id,
                    mod_id,
                    "Moderation: Timeout-Aufhebung fehlgeschlagen"
                );
                return ReviewOutcome::Done(format_untimeout_error_reply(&err).to_string());
            }
            if let Some(detector) = &self.behavior_detector {
                detector
                    .clear_user_after_moderator_reversal(case.user_id)
                    .await;
            }
        }
        let lifted_facts = next_facts(facts, CaseFactEvent::TimeoutLifted);
        if !already_lifted {
            if let Err(err) = self.store.update_case_facts(case_id, lifted_facts).await {
                tracing::warn!(
                    %err,
                    case_id,
                    "Moderation: Aufgehobener Timeout-Status konnte nicht zwischengespeichert werden"
                );
            }
        }
        if let Some(remaining) = remaining_after_timeout_lifted(&case.action, lifted_facts) {
            if let Err(err) = self
                .store
                .update_case_state(case_id, remaining.next_action, lifted_facts)
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    next_action = remaining.next_action,
                    "Moderation: Fall-Status nach Timeout-Aufhebung konnte nicht gespeichert werden"
                );
                return ReviewOutcome::Done(
                    "Timeout aufgehoben, aber Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen."
                        .to_string(),
                );
            }
            let mut extra_notes = String::new();
            if let Some(review_msg_id) = case.mod_review_message_id {
                let components = build_case_components_for_buttons(case_id, remaining.button_set);
                if let Err(err) = self
                    .port
                    .update_case_components(
                        self.config.moderation_channel_id,
                        review_msg_id,
                        components,
                    )
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        message_id = review_msg_id,
                        "Moderation: Fallkarte konnte nach Timeout-Aufhebung nicht aktualisiert werden"
                    );
                    extra_notes.push_str(card_update_failure_note(&err));
                }
            }
            return ReviewOutcome::Done(format!(
                "Timeout aufgehoben.{}{extra_notes}",
                remaining.remaining_note
            ));
        }
        match self
            .store
            .revoke_scam_image_hashes_for_case(case_id, case.matched_hash_id)
            .await
        {
            Ok(revoked) => {
                if revoked > 0 {
                    self.invalidate_scam_hash_cache().await;
                }
            }
            Err(_) => {
                if let Err(err) = self
                    .store
                    .update_case_state(case_id, "untimeout_pending_hash_revoke", lifted_facts)
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        "Moderation: Pending-Hash-Revoke-Status konnte nach Timeout-Aufhebung nicht gespeichert werden"
                    );
                }
                return ReviewOutcome::Done(
                    "Timeout aufgehoben, aber Bild-Hash-Widerruf fehlgeschlagen. Bitte erneut versuchen."
                        .to_string(),
                );
            }
        }
        if let Err(err) = self
            .store
            .resolve_case(case_id, "timeout_reversed", mod_id, lifted_facts)
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Timeout-Aufhebung konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(
                "Timeout aufgehoben, aber Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen."
                    .to_string(),
            );
        }
        let mut extra_notes = String::new();
        if let Some(review_msg_id) = case.mod_review_message_id {
            let components = build_case_components_for_buttons(
                case_id,
                CaseButtonSet::from_facts(lifted_facts, false),
            );
            if let Err(err) = self
                .port
                .update_case_components(
                    self.config.moderation_channel_id,
                    review_msg_id,
                    components,
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    message_id = review_msg_id,
                    "Moderation: Fallkarte konnte nach Timeout-Aufhebung nicht aktualisiert werden"
                );
                extra_notes.push_str(card_update_failure_note(&err));
            }
        }
        ReviewOutcome::Done(format!("Timeout aufgehoben.{extra_notes}"))
    }

    pub async fn unban_case(&self, case_id: &str, mod_id: u64) -> ReviewOutcome {
        let Some(_claim) = self.try_claim_review(case_id) else {
            return ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string());
        };
        let case = match self.store.fetch_case(case_id).await {
            Ok(Some(case)) => case,
            Ok(None) => return ReviewOutcome::NotFound,
            Err(_) => return ReviewOutcome::LoadFailed,
        };
        let facts = case.effective_facts();
        if !can_unban(&case.action, facts) {
            return ReviewOutcome::AlreadyHandled;
        }
        let already_lifted =
            case.action == "unban_pending_hash_revoke" || facts.ban == FactState::Lifted;
        let mut ban_already_gone = false;
        if !already_lifted {
            match self
                .port
                .unban_member(
                    case.guild_id,
                    case.user_id,
                    "Bann durch Moderator aufgehoben",
                )
                .await
            {
                Ok(()) => {}
                Err(ModPortError::NotFound(detail)) => {
                    tracing::info!(
                        %detail,
                        case_id,
                        guild_id = case.guild_id,
                        user_id = case.user_id,
                        mod_id,
                        "Moderation: Bann war bei Discord bereits aufgehoben"
                    );
                    ban_already_gone = true;
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        case_id,
                        guild_id = case.guild_id,
                        user_id = case.user_id,
                        mod_id,
                        "Moderation: Entbannen fehlgeschlagen"
                    );
                    return ReviewOutcome::Done(format_unban_error_reply(&err).to_string());
                }
            }
            if let Some(detector) = &self.behavior_detector {
                detector
                    .clear_user_after_moderator_reversal(case.user_id)
                    .await;
            }
        }
        let lifted_facts = next_facts(facts, CaseFactEvent::BanLifted);
        if !already_lifted {
            if let Err(err) = self.store.update_case_facts(case_id, lifted_facts).await {
                tracing::warn!(
                    %err,
                    case_id,
                    "Moderation: Aufgehobener Bann-Status konnte nicht zwischengespeichert werden"
                );
            }
        }
        let prefix = if ban_already_gone {
            "Der Bann war schon aufgehoben"
        } else {
            "Entbannt"
        };
        if let Some(remaining) = remaining_after_ban_lifted(&case.action, lifted_facts) {
            if let Err(err) = self
                .store
                .update_case_state(case_id, remaining.next_action, lifted_facts)
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    next_action = remaining.next_action,
                    "Moderation: Fall-Status nach Entbannen konnte nicht gespeichert werden"
                );
                return ReviewOutcome::Done(format!(
                    "{prefix}, aber Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen."
                ));
            }
            let mut extra_notes = String::new();
            if let Some(review_msg_id) = case.mod_review_message_id {
                let components = build_case_components_for_buttons(case_id, remaining.button_set);
                if let Err(err) = self
                    .port
                    .update_case_components(
                        self.config.moderation_channel_id,
                        review_msg_id,
                        components,
                    )
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        message_id = review_msg_id,
                        "Moderation: Fallkarte konnte nach Entbannen nicht aktualisiert werden"
                    );
                    extra_notes.push_str(card_update_failure_note(&err));
                }
            }
            return ReviewOutcome::Done(format!(
                "{prefix}.{}{extra_notes}",
                remaining.remaining_note
            ));
        }
        match self
            .store
            .revoke_scam_image_hashes_for_case(case_id, case.matched_hash_id)
            .await
        {
            Ok(revoked) => {
                if revoked > 0 {
                    self.invalidate_scam_hash_cache().await;
                }
            }
            Err(_) => {
                if let Err(err) = self
                    .store
                    .update_case_state(case_id, "unban_pending_hash_revoke", lifted_facts)
                    .await
                {
                    tracing::warn!(
                        %err,
                        case_id,
                        "Moderation: Pending-Hash-Revoke-Status konnte nach Entbannen nicht gespeichert werden"
                    );
                }
                return ReviewOutcome::Done(format!(
                    "{prefix}, aber Bild-Hash-Widerruf fehlgeschlagen. Bitte erneut versuchen."
                ));
            }
        }
        if let Err(err) = self
            .store
            .resolve_case(case_id, "unbanned", mod_id, lifted_facts)
            .await
        {
            tracing::warn!(
                %err,
                case_id,
                mod_id,
                "Moderation: Entbannen-Status konnte nicht gespeichert werden"
            );
            return ReviewOutcome::Done(format!(
                "{prefix}, aber Fall-Status konnte nicht gespeichert werden. Bitte erneut versuchen."
            ));
        }
        let mut extra_notes = String::new();
        if let Some(review_msg_id) = case.mod_review_message_id {
            let components = build_case_components_for_buttons(
                case_id,
                CaseButtonSet::from_facts(lifted_facts, false),
            );
            if let Err(err) = self
                .port
                .update_case_components(
                    self.config.moderation_channel_id,
                    review_msg_id,
                    components,
                )
                .await
            {
                tracing::warn!(
                    %err,
                    case_id,
                    message_id = review_msg_id,
                    "Moderation: Fallkarte konnte nach Entbannen nicht aktualisiert werden"
                );
                extra_notes.push_str(card_update_failure_note(&err));
            }
        }
        ReviewOutcome::Done(format!("{prefix}.{extra_notes}"))
    }
}

fn delete_fact_event(deletes: &DeleteSummary) -> CaseFactEvent {
    if deletes.total > 0 && deletes.all_deleted() {
        CaseFactEvent::DeleteConfirmed
    } else if deletes.deleted > 0 || deletes.uncertain > 0 {
        CaseFactEvent::DeletePartialOrUncertain
    } else {
        CaseFactEvent::DeleteRefusedAll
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

fn category_for_hash_record(record: &ScamImageHashRecord) -> ModerationCategory {
    match ModerationCategory::from_label(&record.category) {
        cat if cat.is_high_damage() => cat,
        _ => ModerationCategory::Scam,
    }
}

fn known_scam_hash_verdict(matched: &HashMatch) -> ModerationVerdict {
    let category = category_for_hash_record(&matched.record);
    let prefix = match category {
        ModerationCategory::Scam => "Bekanntes Scam-Bild erkannt",
        ModerationCategory::NsfwExplicit => "Bekanntes verbotenes NSFW-Bild erkannt",
        ModerationCategory::Csam => "Bekanntes verbotenes CSAM-Bild erkannt",
        _ => "Bekanntes verbotenes Bild erkannt",
    };
    let reason = format!(
        "{prefix} ({}, Hash v{}, Referenz-Case {})",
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

fn is_unanalysed_outage_reason(reason: &str) -> bool {
    matches!(
        reason,
        HEURISTIC_DECISION_REASON | UNVERIFIED_REVIEW_REASON | UNANALYSABLE_IMAGE_REVIEW_REASON
    )
}

fn is_hashable_mod_confirmed_case(case: &CaseRecord) -> bool {
    if case.image_urls.is_empty() {
        return false;
    }
    if ModerationCategory::from_label(&case.category).is_high_damage() {
        return true;
    }
    case.trigger_type.as_deref() == Some("account_takeover")
        && is_unanalysed_outage_reason(&case.reason)
}

async fn fingerprint_evidence_file(file: &mut ModerationEvidenceFile) -> Option<ImageFingerprint> {
    let (data, fingerprint) = compute_image_fingerprint_async(std::mem::take(&mut file.data)).await;
    file.data = data;
    fingerprint
}

async fn invalidate_scam_hash_cache_inner(cache: &tokio::sync::Mutex<ScamHashCache>) {
    let mut cache = cache.lock().await;
    cache.generation = cache.generation.wrapping_add(1);
    cache.loaded_at = None;
    cache.last_error_at = None;
}

async fn persist_confirmed_image_hashes_with<S: ModerationCaseStore>(
    store: &S,
    cache: &tokio::sync::Mutex<ScamHashCache>,
    case_id: &str,
    source: &str,
    confirmed: &[(ImageFingerprint, String)],
) {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for (fp, category) in confirmed {
        if !seen.insert(fp.sha256.clone()) {
            continue;
        }
        entries.push(NewScamImageHash {
            hash_version: fp.hash_version,
            sha256: fp.sha256.clone(),
            phash: fp.phash,
            dhash: fp.dhash,
            case_id: case_id.to_string(),
            category: category.clone(),
            source: source.to_string(),
        });
    }
    if entries.is_empty() {
        return;
    }
    let inserted = store.insert_scam_image_hashes(&entries).await;
    if inserted > 0 {
        invalidate_scam_hash_cache_inner(cache).await;
        tracing::info!(
            case_id,
            inserted,
            hash_version = CURRENT_HASH_VERSION,
            source,
            "Moderation: Scam-Bild-Hashes gespeichert"
        );
    }
}

pub fn spawn(
    moderator: Arc<ModerationSystem>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let creates = dispatcher.subscribe_messages(Scope::Feature(FeatureKey::Moderation));
    let edits = dispatcher.subscribe_message_edits(Scope::Feature(FeatureKey::Moderation));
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
    mut creates: dl_discord::ScopedReceiver<dl_discord::MessageEvent>,
    mut edits: dl_discord::ScopedReceiver<dl_discord::MessageEvent>,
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
    seen: HashSet<(u64, u64)>,
    order: std::collections::VecDeque<(u64, u64)>,
}

impl EditVersions {
    fn is_new(&mut self, event: &dl_discord::MessageEvent) -> bool {
        let version = (event.message_id, edit_fingerprint(event));
        if !self.seen.insert(version) {
            return false;
        }
        if self.order.len() >= EDIT_VERSIONS_MAX {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        self.order.push_back(version);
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
        fail_bans: AtomicBool,
        fail_untimeouts: AtomicBool,
        fail_unbans: AtomicBool,
        fail_mirror_after_delete: AtomicBool,
        delete_override: Mutex<Option<Result<(), ModPortError>>>,
        timeout_override: Mutex<Option<Result<(), ModPortError>>>,
        ban_override: Mutex<Option<Result<(), ModPortError>>>,
        untimeout_override: Mutex<Option<Result<(), ModPortError>>>,
        unban_override: Mutex<Option<Result<(), ModPortError>>>,
        dm_override: Mutex<Option<Result<(), ModPortError>>>,
        update_components_override: Mutex<Option<Result<(), ModPortError>>>,
        mirror_override: Mutex<Option<Result<MirroredEvidence, ModPortError>>>,
        fail_post_with_files_once: AtomicBool,
        posts: AtomicUsize,
        delete_targets: Mutex<Vec<(u64, u64)>>,
        notice_payloads: Mutex<Vec<(u64, u64, String)>>,
        mirrored_urls: Mutex<Vec<String>>,
        image_payloads: Mutex<HashMap<String, Vec<u8>>>,
        posted_file_counts: Mutex<Vec<usize>>,
        timeout_minutes: Mutex<Vec<i64>>,
        posted_embeds: Mutex<Vec<Value>>,
        posted_components: Mutex<Vec<Value>>,
        updated_components: Mutex<Vec<(u64, u64, Value)>>,
        dms: Mutex<Vec<(u64, String)>>,
    }

    #[async_trait::async_trait]
    impl ModerationPort for CountingPort {
        async fn delete_message(
            &self,
            channel_id: u64,
            message_id: u64,
            _reason: &str,
        ) -> Result<(), ModPortError> {
            self.deletes.fetch_add(1, Ordering::Relaxed);
            self.delete_targets
                .lock()
                .await
                .push((channel_id, message_id));
            if let Some(override_result) = self.delete_override.lock().await.clone() {
                return override_result;
            }
            Ok(())
        }

        async fn send_moderation_notice(
            &self,
            channel_id: u64,
            user_id: u64,
            text: &str,
        ) -> Result<(), ModPortError> {
            self.notices.fetch_add(1, Ordering::Relaxed);
            self.notice_payloads
                .lock()
                .await
                .push((channel_id, user_id, text.to_string()));
            Ok(())
        }

        async fn mirror_evidence_images(
            &self,
            image_urls: &[String],
        ) -> Result<MirroredEvidence, ModPortError> {
            self.mirrored_urls
                .lock()
                .await
                .extend(image_urls.iter().cloned());
            if let Some(override_result) = self.mirror_override.lock().await.clone() {
                return override_result;
            }
            if self.fail_mirror_after_delete.load(Ordering::Relaxed)
                && self.deletes.load(Ordering::Relaxed) > 0
            {
                return Err(ModPortError::refused("simulated mirror error after delete"));
            }
            let payloads = self.image_payloads.lock().await;
            let files = image_urls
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
                        source_url: url.clone(),
                    }
                })
                .collect();
            Ok(MirroredEvidence {
                files,
                failed_count: 0,
            })
        }

        async fn timeout_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            minutes: i64,
            _reason: &str,
        ) -> Result<(), ModPortError> {
            self.timeouts.fetch_add(1, Ordering::Relaxed);
            self.timeout_minutes.lock().await.push(minutes);
            if let Some(override_result) = self.timeout_override.lock().await.clone() {
                return override_result;
            }
            if self.fail_timeouts.load(Ordering::Relaxed) {
                return Err(ModPortError::refused("HTTP 403"));
            }
            Ok(())
        }

        async fn send_takeover_dm(&self, user_id: u64, text: &str) -> Result<(), ModPortError> {
            self.dms.lock().await.push((user_id, text.to_string()));
            if let Some(override_result) = self.dm_override.lock().await.clone() {
                return override_result;
            }
            Ok(())
        }

        async fn ban_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _reason: &str,
        ) -> Result<(), ModPortError> {
            self.bans.fetch_add(1, Ordering::Relaxed);
            if let Some(override_result) = self.ban_override.lock().await.clone() {
                return override_result;
            }
            if self.fail_bans.load(Ordering::Relaxed) {
                return Err(ModPortError::refused("HTTP 403"));
            }
            Ok(())
        }

        async fn untimeout_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _reason: &str,
        ) -> Result<(), ModPortError> {
            self.untimeouts.fetch_add(1, Ordering::Relaxed);
            if let Some(override_result) = self.untimeout_override.lock().await.clone() {
                return override_result;
            }
            if self.fail_untimeouts.load(Ordering::Relaxed) {
                return Err(ModPortError::refused("HTTP 403"));
            }
            Ok(())
        }

        async fn unban_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _reason: &str,
        ) -> Result<(), ModPortError> {
            self.unbans.fetch_add(1, Ordering::Relaxed);
            if let Some(override_result) = self.unban_override.lock().await.clone() {
                return override_result;
            }
            if self.fail_unbans.load(Ordering::Relaxed) {
                return Err(ModPortError::refused("HTTP 403"));
            }
            Ok(())
        }

        async fn post_moderation_case(
            &self,
            _channel_id: u64,
            embed: Value,
            components: Value,
            files: Vec<ModerationEvidenceFile>,
        ) -> Result<u64, ModPortError> {
            if !files.is_empty()
                && self
                    .fail_post_with_files_once
                    .swap(false, Ordering::Relaxed)
            {
                return Err(ModPortError::refused("HTTP 413 payload too large"));
            }
            self.posts.fetch_add(1, Ordering::Relaxed);
            self.posted_file_counts.lock().await.push(files.len());
            self.posted_embeds.lock().await.push(embed);
            self.posted_components.lock().await.push(components);
            Ok(55)
        }

        async fn update_case_components(
            &self,
            channel_id: u64,
            message_id: u64,
            components: Value,
        ) -> Result<(), ModPortError> {
            if let Some(override_result) = self.update_components_override.lock().await.clone() {
                return override_result;
            }
            self.updated_components
                .lock()
                .await
                .push((channel_id, message_id, components));
            Ok(())
        }
    }

    #[derive(Default, Clone)]
    struct MemoryStore {
        drafts: Arc<Mutex<Vec<CaseDraft>>>,
        actions: Arc<Mutex<Vec<String>>>,
        review_messages: Arc<Mutex<Vec<u64>>>,
        records: Arc<Mutex<HashMap<String, CaseRecord>>>,
        case_meta: Arc<Mutex<HashMap<String, (String, String)>>>,
        trust_profiles: Arc<Mutex<HashMap<u64, MemberTrustProfile>>>,
        scam_hashes: Arc<Mutex<Vec<(ScamImageHashRecord, bool)>>>,
        hash_hits: Arc<Mutex<Vec<i64>>>,
        fail_fetch_case: Arc<AtomicBool>,
        fail_hash_load: Arc<AtomicBool>,
        fail_hash_revoke: Arc<AtomicBool>,
        fail_resolve: Arc<AtomicBool>,
        fail_update_facts: Arc<AtomicBool>,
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
            let matched_hash_id =
                crate::store::matched_hash_id_from_ai_raw(Some(&draft.ai_raw_json));
            self.case_meta.lock().await.insert(
                case_id.clone(),
                (draft.source.clone(), draft.ai_raw_json.clone()),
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
                    mod_review_message_id: None,
                    matched_hash_id,
                    facts: Some(draft.facts),
                },
            );
            self.drafts.lock().await.push(draft);
            Some(case_id)
        }

        async fn update_case_facts(&self, case_id: &str, facts: CaseFacts) -> Result<(), String> {
            if self.fail_update_facts.load(Ordering::Relaxed) {
                return Err("simulated update_case_facts failure".to_string());
            }
            let mut records = self.records.lock().await;
            let Some(record) = records.get_mut(case_id) else {
                return Err(format!("missing case {case_id}"));
            };
            record.facts = Some(facts);
            Ok(())
        }

        async fn update_case_state(
            &self,
            case_id: &str,
            action: &str,
            facts: CaseFacts,
        ) -> Result<(), String> {
            if self.fail_update_facts.load(Ordering::Relaxed) {
                return Err("simulated update_case_state failure".to_string());
            }
            self.actions.lock().await.push(action.to_string());
            let mut records = self.records.lock().await;
            let Some(record) = records.get_mut(case_id) else {
                return Err(format!("missing case {case_id}"));
            };
            record.action = action.to_string();
            record.facts = Some(facts);
            Ok(())
        }

        async fn set_review_message(&self, case_id: &str, message_id: u64) -> Result<(), String> {
            self.review_messages.lock().await.push(message_id);
            let mut records = self.records.lock().await;
            let Some(record) = records.get_mut(case_id) else {
                return Err(format!("missing case {case_id}"));
            };
            record.mod_review_message_id = Some(message_id);
            Ok(())
        }

        async fn fetch_case(&self, case_id: &str) -> Result<Option<CaseRecord>, String> {
            if self.fail_fetch_case.load(Ordering::Relaxed) {
                return Err("simulated fetch failure".to_string());
            }
            Ok(self.records.lock().await.get(case_id).cloned())
        }

        async fn resolve_case(
            &self,
            case_id: &str,
            action: &str,
            _mod_id: u64,
            facts: CaseFacts,
        ) -> Result<(), String> {
            if self.fail_resolve.load(Ordering::Relaxed) {
                return Err("simulated resolve failure".to_string());
            }
            self.update_case_state(case_id, action, facts).await
        }

        async fn resolve_case_denied(
            &self,
            case_id: &str,
            action: &str,
            _mod_id: u64,
            _reason: &str,
            facts: CaseFacts,
        ) -> Result<(), String> {
            if self.fail_resolve.load(Ordering::Relaxed) {
                return Err("simulated resolve_denied failure".to_string());
            }
            self.update_case_state(case_id, action, facts).await
        }

        async fn fetch_member_trust_profile(
            &self,
            guild_id: u64,
            user_id: u64,
            _recent_wave_messages: u64,
        ) -> MemberTrustProfile {
            let Some(mut profile) = self.trust_profiles.lock().await.get(&user_id).copied() else {
                return MemberTrustProfile::unknown();
            };
            if profile.offenses_known {
                let meta = self.case_meta.lock().await;
                let confirmed = self
                    .records
                    .lock()
                    .await
                    .values()
                    .filter(|r| {
                        if r.guild_id != guild_id || r.user_id != user_id {
                            return false;
                        }
                        let (source, ai_raw) = meta
                            .get(&r.case_id)
                            .map(|(s, raw)| (s.as_str(), raw.as_str()))
                            .unwrap_or(("", ""));
                        let high_damage =
                            ModerationCategory::from_label(&r.category).is_high_damage();
                        match r.action.as_str() {
                            "auto_timeout" | "auto_ban" => {
                                let verified_confirmed = serde_json::from_str::<Value>(ai_raw)
                                    .ok()
                                    .and_then(|v| {
                                        v.pointer("/verification/confirmed")
                                            .and_then(Value::as_bool)
                                    })
                                    .unwrap_or(false);
                                high_damage
                                    && source != "behavior"
                                    && r.reason != HEURISTIC_DECISION_REASON
                                    && verified_confirmed
                            }
                            "accepted" | "banned" => {
                                high_damage
                                    || (r.trigger_type.as_deref() == Some("account_takeover")
                                        && !matches!(
                                            r.category.as_str(),
                                            "harassment"
                                                | "hate_speech"
                                                | "ragebait_ok"
                                                | "game_related_ok"
                                        ))
                            }
                            _ => false,
                        }
                    })
                    .count() as u64;
                profile.prior_confirmed_offenses = profile.prior_confirmed_offenses.max(confirmed);
            }
            profile
        }

        async fn load_active_scam_image_hashes(
            &self,
            hash_version: i16,
        ) -> Result<Vec<ScamImageHashRecord>, String> {
            if self.fail_hash_load.load(Ordering::Relaxed) {
                return Err("simulated db error".to_string());
            }
            Ok(self
                .scam_hashes
                .lock()
                .await
                .iter()
                .filter(|(rec, active)| *active && rec.hash_version == hash_version)
                .map(|(rec, _)| rec.clone())
                .collect())
        }

        async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
            let mut hashes = self.scam_hashes.lock().await;
            let mut inserted = 0usize;
            for entry in entries {
                if let Some((rec, active)) = hashes.iter_mut().find(|(rec, _)| {
                    rec.hash_version == entry.hash_version && rec.sha256 == entry.sha256
                }) {
                    if !*active {
                        rec.phash = entry.phash;
                        rec.dhash = entry.dhash;
                        rec.case_id = entry.case_id.clone();
                        rec.category = entry.category.clone();
                        *active = true;
                        inserted += 1;
                    }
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

        async fn revoke_scam_image_hashes_for_case(
            &self,
            case_id: &str,
            matched_hash_id: Option<i64>,
        ) -> Result<usize, String> {
            if self.fail_hash_revoke.load(Ordering::Relaxed) {
                return Err("simulated revoke failure".to_string());
            }
            let mut hashes = self.scam_hashes.lock().await;
            let mut revoked = 0usize;
            for (rec, active) in hashes.iter_mut() {
                if *active
                    && (rec.case_id == case_id || matched_hash_id.is_some_and(|id| rec.id == id))
                {
                    *active = false;
                    revoked += 1;
                }
            }
            Ok(revoked)
        }
    }

    #[derive(Default, Clone)]
    struct FailingInsertStore {
        actions: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait::async_trait]
    impl ModerationCaseStore for FailingInsertStore {
        async fn insert_case(&self, _draft: CaseDraft) -> Option<String> {
            None
        }

        async fn update_case_facts(&self, _case_id: &str, _facts: CaseFacts) -> Result<(), String> {
            Ok(())
        }

        async fn update_case_state(
            &self,
            _case_id: &str,
            action: &str,
            _facts: CaseFacts,
        ) -> Result<(), String> {
            self.actions.lock().await.push(action.to_string());
            Ok(())
        }

        async fn set_review_message(&self, _case_id: &str, _message_id: u64) -> Result<(), String> {
            Ok(())
        }

        async fn fetch_case(&self, _case_id: &str) -> Result<Option<CaseRecord>, String> {
            Ok(None)
        }

        async fn resolve_case(
            &self,
            _case_id: &str,
            _action: &str,
            _mod_id: u64,
            _facts: CaseFacts,
        ) -> Result<(), String> {
            Ok(())
        }

        async fn resolve_case_denied(
            &self,
            _case_id: &str,
            _action: &str,
            _mod_id: u64,
            _reason: &str,
            _facts: CaseFacts,
        ) -> Result<(), String> {
            Ok(())
        }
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
            .store
            .trust_profiles
            .lock()
            .await
            .insert(200, MemberTrustProfile::known(0, 0, 0));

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
            .store
            .trust_profiles
            .lock()
            .await
            .insert(200, MemberTrustProfile::known(0, 0, 0));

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
    fn edit_versions_evict_the_oldest_entry_at_capacity() {
        let mut versions = EditVersions::default();
        let capacity = EDIT_VERSIONS_MAX as u64;
        let edit = |message_id| burst_text_attachment_event(650, 101, message_id, 0, None);
        for message_id in 0..capacity {
            assert!(versions.is_new(&edit(message_id)));
        }
        assert!(!versions.is_new(&edit(0)));
        assert!(versions.is_new(&edit(capacity)));
        assert!(!versions.is_new(&edit(1)));
        assert!(versions.is_new(&edit(0)));
        assert!(!versions.is_new(&edit(2)));
        assert!(versions.is_new(&edit(1)));
        assert_eq!(versions.seen.len(), EDIT_VERSIONS_MAX);
        assert_eq!(versions.order.len(), EDIT_VERSIONS_MAX);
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
        let record = moderator
            .store
            .fetch_case("case-1401")
            .await
            .expect("fetch ok")
            .expect("case");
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
                "Der Timeout konnte nicht aufgehoben werden, Discord hat die Aktion abgelehnt. Der Fall bleibt offen.".to_string()
            )
        );
        assert!(detector.cleanup_armed(560).await);
        let record = moderator
            .store
            .fetch_case("case-1601")
            .await
            .expect("fetch ok")
            .expect("case");
        assert_eq!(record.action, "auto_timeout");

        port.fail_untimeouts.store(false, Ordering::Relaxed);
        let retried = moderator.untimeout_case("case-1601", 999).await;
        assert_eq!(
            retried,
            ReviewOutcome::Done("Timeout aufgehoben.".to_string())
        );
        assert!(!detector.cleanup_armed(560).await);
        let record = moderator
            .store
            .fetch_case("case-1601")
            .await
            .expect("fetch ok")
            .expect("case");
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
            .store
            .trust_profiles
            .lock()
            .await
            .insert(570, MemberTrustProfile::known(0, 0, 0));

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
                "Entbannen hat nicht geklappt, Discord hat die Aktion abgelehnt. Der Fall bleibt offen.".to_string()
            )
        );
        assert!(detector.cleanup_armed(570).await);
        let record = moderator
            .store
            .fetch_case("case-1701")
            .await
            .expect("fetch ok")
            .expect("case");
        assert_eq!(record.action, "auto_ban");

        port.fail_unbans.store(false, Ordering::Relaxed);
        let retried = moderator.unban_case("case-1701", 999).await;
        assert_eq!(retried, ReviewOutcome::Done("Entbannt.".to_string()));
        assert!(!detector.cleanup_armed(570).await);
        let record = moderator
            .store
            .fetch_case("case-1701")
            .await
            .expect("fetch ok")
            .expect("case");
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
    async fn heic_and_avif_wave_with_healthy_ai_proposes_review_without_sanction_or_outage_reason()
    {
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 100_000 * 3600;
        let joined_at = Some(now - 3_000 * 3600);

        for ext in ["heic", "avif"] {
            let port = Arc::new(CountingPort::default());
            let detector =
                crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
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

            assert_eq!(
                port.timeouts.load(Ordering::Relaxed),
                0,
                "{ext}: no timeout"
            );
            assert_eq!(port.deletes.load(Ordering::Relaxed), 0, "{ext}: no delete");
            assert_eq!(port.dms.lock().await.len(), 0, "{ext}: no scam DM");
            assert!(!detector.cleanup_armed(801).await);
            let drafts = moderator.store.drafts.lock().await;
            assert_eq!(
                drafts.len(),
                2,
                "{ext}: weak + strong takeover proposals persisted"
            );
            for draft in drafts.iter() {
                assert_eq!(draft.action, "proposed");
                assert_eq!(draft.reason, UNANALYSABLE_IMAGE_REVIEW_REASON);
                assert_ne!(draft.reason, HEURISTIC_DECISION_REASON);
            }
        }
    }

    #[tokio::test]
    async fn mixed_scam_png_and_heic_still_sanctions_while_genuine_outage_falls_back_to_heuristic()
    {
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
                r#"{"category":"scam","confidence":0.94,"reason":"MrBeast Crypto Scam"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestaetigter Crypto-Scam"}"#
                    .to_string(),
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

        {
            let mut profiles = moderator.store.trust_profiles.lock().await;
            profiles.insert(901, MemberTrustProfile::known(0, 0, 0));
            profiles.insert(902, MemberTrustProfile::known(25, 0, 0));
            profiles.insert(903, MemberTrustProfile::known(2, 120, 0));
            profiles.insert(905, MemberTrustProfile::activity_hidden(0));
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
            payloads.insert("https://img/9500.png".to_string(), variant_jpg.clone());
        }

        moderator
            .handle_message(&image_event(901, 10, 9100, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(901, 11, 9101, old_created, old_joined))
            .await;
        moderator.wait_for_background_learning().await;
        assert_eq!(analyze_vision.calls.load(Ordering::Relaxed), 2);
        assert_eq!(verify_vision.calls.load(Ordering::Relaxed), 2);
        assert_eq!(port.bans.load(Ordering::Relaxed), 1);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );

        moderator
            .handle_message(&image_event(903, 12, 9300, old_created, old_joined))
            .await;
        assert_eq!(analyze_vision.calls.load(Ordering::Relaxed), 2);
        assert_eq!(verify_vision.calls.load(Ordering::Relaxed), 2);
        assert_eq!(port.bans.load(Ordering::Relaxed), 2);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert!(detector.cleanup_armed(903).await);
        assert_eq!(moderator.store.hash_hits.lock().await.len(), 1);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );

        moderator
            .handle_message(&image_event(902, 13, 9200, old_created, old_joined))
            .await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 2);
        assert_eq!(port.dms.lock().await.len(), 1);
        detector.clear_user_after_moderator_reversal(902).await;

        moderator
            .handle_message(&image_event(902, 14, 9201, old_created, old_joined))
            .await;
        assert_eq!(port.bans.load(Ordering::Relaxed), 3);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);

        moderator
            .handle_message(&image_event(905, 15, 9500, old_created, old_joined))
            .await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 2);
        assert_eq!(port.bans.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn accept_case_deletes_all_wave_messages_sets_24h_timeout_learns_hashes_and_reversal_revokes(
    ) {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(Vec::new()),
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
        port.fail_mirror_after_delete.store(true, Ordering::Relaxed);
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
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());

        analyze_vision.responses.lock().await.push(
            r#"{"category":"scam","confidence":0.94,"reason":"Crypto-Scam im Bild"}"#.to_string(),
        );
        verify_vision.responses.lock().await.push(
            r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestaetigter Bild-Scam"}"#
                .to_string(),
        );
        let outcome = moderator.accept_case("case-9401", 777).await;
        moderator.wait_for_background_learning().await;
        assert_eq!(
            outcome,
            ReviewOutcome::Done(
                "Übernommen: 2/2 Nachrichten gelöscht und Timeout gesetzt.".to_string()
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
                .expect("hashes")
                .len(),
            1
        );
        let updated = port.updated_components.lock().await;
        assert_eq!(updated.len(), 1);
        assert!(updated[0]
            .2
            .to_string()
            .contains("aimod:untimeout:case-9401"));
        drop(updated);

        let reversed = moderator.untimeout_case("case-9401", 777).await;
        assert_eq!(
            reversed,
            ReviewOutcome::Done("Timeout aufgehoben.".to_string())
        );
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());
    }

    #[tokio::test]
    async fn accept_case_with_single_harmless_image_does_not_learn_unconfirmed_hash() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"game_related_ok","confidence":0.95,"reason":"Normaler Screenshot"}"#],
            &[],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        port.image_payloads
            .lock()
            .await
            .insert("https://img/single-harmless.png".to_string(), scam_png);
        moderator.store.records.lock().await.insert(
            "case-text-scam-harmless-img".to_string(),
            CaseRecord {
                case_id: "case-text-scam-harmless-img".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9850,
                user_id: 935,
                user_tag: "user-935".to_string(),
                category: "scam".to_string(),
                confidence: 0.75,
                reason: "Scam-Text mit harmlosem Bild".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("keyword".to_string()),
                wave_messages: vec![(10, 9850)],
                image_urls: vec!["https://img/single-harmless.png".to_string()],
                mod_review_message_id: Some(79),
                matched_hash_id: None,
                facts: None,
            },
        );

        let ok = moderator
            .accept_case("case-text-scam-harmless-img", 777)
            .await;
        moderator.wait_for_background_learning().await;
        assert!(matches!(ok, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt")));
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());
    }

    #[tokio::test]
    async fn hash_match_reversal_revokes_reference_hash_and_allows_reactivation() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[
                r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#,
            ],
            &[
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#,
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#,
            ],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);
        {
            let mut profiles = moderator.store.trust_profiles.lock().await;
            profiles.insert(910, MemberTrustProfile::known(0, 0, 0));
            profiles.insert(911, MemberTrustProfile::known(0, 0, 0));
            profiles.insert(912, MemberTrustProfile::known(0, 0, 0));
        }
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        {
            let mut payloads = port.image_payloads.lock().await;
            for id in [9600, 9601, 9610, 9620, 9621] {
                payloads.insert(format!("https://img/{id}.png"), scam_png.clone());
            }
        }

        moderator
            .handle_message(&image_event(910, 10, 9600, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(910, 11, 9601, old_created, old_joined))
            .await;
        moderator.wait_for_background_learning().await;
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );

        moderator
            .handle_message(&image_event(911, 12, 9610, old_created, old_joined))
            .await;
        assert_eq!(port.bans.load(Ordering::Relaxed), 2);

        let unbanned = moderator.unban_case("case-9610", 777).await;
        assert_eq!(unbanned, ReviewOutcome::Done("Entbannt.".to_string()));
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());

        moderator
            .handle_message(&image_event(912, 13, 9620, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(912, 14, 9621, old_created, old_joined))
            .await;
        moderator.wait_for_background_learning().await;
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn multi_image_case_learns_only_individually_confirmed_image() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"category":"game_related_ok","confidence":0.95,"reason":"Normaler Screenshot"}"#
                    .to_string(),
                r#"{"category":"scam","confidence":0.95,"reason":"Crypto-Scam"}"#.to_string(),
                r#"{"category":"scam","confidence":0.95,"reason":"Crypto-Scam"}"#.to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Crypto-Scam"}"#
                    .to_string(),
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Crypto-Scam"}"#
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
                    Some(analyze_vision),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(verify_vision),
                    Default::default(),
                ),
            ),
            Some(detector),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );

        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let mut harmless = image::RgbImage::new(128, 128);
        for (x, y, p) in harmless.enumerate_pixels_mut() {
            *p = image::Rgb([
                (x * 2 % 256) as u8,
                (y * 2 % 256) as u8,
                ((x + y) % 256) as u8,
            ]);
        }
        let mut harmless_buf = std::io::Cursor::new(Vec::new());
        harmless
            .write_to(&mut harmless_buf, image::ImageFormat::Png)
            .expect("encode harmless");
        let harmless_png = harmless_buf.into_inner();
        let scam_fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("scam fp");

        {
            let mut payloads = port.image_payloads.lock().await;
            payloads.insert("https://img/scam-a.png".to_string(), scam_png.clone());
            payloads.insert("https://img/harmless-b.png".to_string(), harmless_png);
        }
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(920, MemberTrustProfile::known(0, 0, 0));

        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);
        let mut msg1 = image_event(920, 10, 9700, old_created, old_joined);
        msg1.image_attachment_urls = vec!["https://img/scam-a.png".to_string()];
        let mut msg2 = image_event(920, 11, 9701, old_created, old_joined);
        msg2.image_attachment_urls = vec![
            "https://img/scam-a.png".to_string(),
            "https://img/harmless-b.png".to_string(),
        ];
        msg2.image_attachment_count = 2;
        msg2.attachment_count = 2;

        moderator.handle_message(&msg1).await;
        moderator.handle_message(&msg2).await;
        moderator.wait_for_background_learning().await;

        let learned = moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes");
        assert_eq!(learned.len(), 1);
        assert_eq!(learned[0].sha256, scam_fp.sha256);
    }

    #[tokio::test]
    async fn non_scam_proposals_do_not_learn_hashes_and_failed_sanctions_do_not_resolve() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector), vec![999], true).await;
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        port.image_payloads
            .lock()
            .await
            .insert("https://img/meme.png".to_string(), scam_png);
        moderator.store.records.lock().await.insert(
            "case-meme".to_string(),
            CaseRecord {
                case_id: "case-meme".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9800,
                user_id: 930,
                user_tag: "user-930".to_string(),
                category: "harassment".to_string(),
                confidence: 0.85,
                reason: "Spam-Meme".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(60),
                trigger_type: Some("burst_rate".to_string()),
                wave_messages: vec![(10, 9800)],
                image_urls: vec!["https://img/meme.png".to_string()],
                mod_review_message_id: Some(77),
                matched_hash_id: None,
                facts: None,
            },
        );

        port.fail_timeouts.store(true, Ordering::Relaxed);
        let failed = moderator.accept_case("case-meme", 777).await;
        assert!(matches!(
            failed,
            ReviewOutcome::Done(ref text)
                if text.contains("Der Timeout hat nicht geklappt")
                    && text.contains("Der Fall bleibt offen")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-meme")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "proposed"
        );

        port.fail_timeouts.store(false, Ordering::Relaxed);
        let ok = moderator.accept_case("case-meme", 777).await;
        assert!(matches!(ok, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt")));
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());

        port.fail_bans.store(true, Ordering::Relaxed);
        moderator.store.records.lock().await.insert(
            "case-ban-fail".to_string(),
            CaseRecord {
                case_id: "case-ban-fail".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9801,
                user_id: 931,
                user_tag: "user-931".to_string(),
                category: "scam".to_string(),
                confidence: 0.9,
                reason: "Scam".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("account_takeover".to_string()),
                wave_messages: vec![(10, 9801)],
                image_urls: vec!["https://img/meme.png".to_string()],
                mod_review_message_id: Some(78),
                matched_hash_id: None,
                facts: None,
            },
        );
        let ban_failed = moderator.ban_case("case-ban-fail", 777).await;
        assert!(matches!(
            ban_failed,
            ReviewOutcome::Done(ref text)
                if text.contains("Der Bann hat nicht geklappt")
                    && text.contains("Der Fall bleibt offen")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-ban-fail")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "proposed"
        );
    }

    #[tokio::test]
    async fn hash_match_warning_context_is_ignored_and_nsfw_hash_skips_scam_dm() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyze_text = Arc::new(StaticText {
            responses: Mutex::new(vec![
                r#"{"category":"game_related_ok","confidence":0.95,"reason":"Warnung vor Scam"}"#
                    .to_string(),
                r#"{"category":"game_related_ok","confidence":0.95,"reason":"Warnung vor Scam"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"category":"game_related_ok","confidence":0.95,"reason":"Warnkontext"}"#
                    .to_string(),
                r#"{"category":"game_related_ok","confidence":0.95,"reason":"Warnkontext"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":false,"category":"game_related_ok","confidence":0.95,"reason":"Warnung"}"#
                    .to_string(),
                r#"{"confirmed":false,"category":"game_related_ok","confidence":0.95,"reason":"Warnung"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyze_text,
                    Some(analyze_vision),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    Some(verify_vision),
                    Default::default(),
                ),
            ),
            Some(detector),
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );

        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let scam_fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("scam fp");
        let mut nsfw_img = image::RgbImage::new(128, 128);
        for (x, y, p) in nsfw_img.enumerate_pixels_mut() {
            *p = image::Rgb([((x * 5) % 256) as u8, ((y * 3) % 256) as u8, 40]);
        }
        let mut nsfw_buf = std::io::Cursor::new(Vec::new());
        nsfw_img
            .write_to(&mut nsfw_buf, image::ImageFormat::Png)
            .expect("encode nsfw");
        let nsfw_png = nsfw_buf.into_inner();
        let nsfw_fp = crate::image_hash::compute_image_fingerprint(&nsfw_png).expect("nsfw fp");

        moderator
            .store
            .insert_scam_image_hashes(&[
                NewScamImageHash {
                    hash_version: scam_fp.hash_version,
                    sha256: scam_fp.sha256,
                    phash: scam_fp.phash,
                    dhash: scam_fp.dhash,
                    case_id: "case-orig-scam".to_string(),
                    category: "scam".to_string(),
                    source: "ai_verified".to_string(),
                },
                NewScamImageHash {
                    hash_version: nsfw_fp.hash_version,
                    sha256: nsfw_fp.sha256,
                    phash: nsfw_fp.phash,
                    dhash: nsfw_fp.dhash,
                    case_id: "case-orig-nsfw".to_string(),
                    category: "nsfw_explicit".to_string(),
                    source: "ai_verified".to_string(),
                },
            ])
            .await;

        {
            let mut payloads = port.image_payloads.lock().await;
            payloads.insert("https://img/9900.png".to_string(), scam_png.clone());
            payloads.insert("https://img/9902.png".to_string(), scam_png);
            payloads.insert("https://img/9901.png".to_string(), nsfw_png);
        }
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(941, MemberTrustProfile::known(50, 0, 0));

        let now = chrono::Utc::now().timestamp();
        let mut warning = image_event(940, 10, 9900, now - 30_000 * 3600, Some(now - 5_000 * 3600));
        warning.content = "Achtung, das ist Scam, nicht anklicken!".to_string();
        moderator.handle_message(&warning).await;
        let mut warning_ch2 =
            image_event(940, 11, 9902, now - 30_000 * 3600, Some(now - 5_000 * 3600));
        warning_ch2.content = "Achtung, das ist Scam, auch hier nicht anklicken!".to_string();
        moderator.handle_message(&warning_ch2).await;
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);

        let nsfw_post = image_event(941, 10, 9901, now - 30_000 * 3600, Some(now - 5_000 * 3600));
        moderator.handle_message(&nsfw_post).await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert!(port.dms.lock().await.is_empty());
        let nsfw_case = moderator
            .store
            .fetch_case("case-9901")
            .await
            .expect("fetch ok")
            .expect("case");
        assert!(nsfw_case.reason.contains("NSFW"));
    }

    #[tokio::test]
    async fn keyword_scam_wave_arms_cleanup_so_queued_second_message_does_not_ban_active_member() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let analyze_text = Arc::new(StaticText {
            responses: Mutex::new(vec![
                r#"{"category":"scam","confidence":0.95,"reason":"Promo-Scam"}"#.to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_text = Arc::new(StaticText {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Promo-Scam"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"category":"scam","confidence":0.95,"reason":"Scam-Bild"}"#.to_string(),
                r#"{"category":"scam","confidence":0.95,"reason":"Scam-Bild"}"#.to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam-Bild"}"#
                    .to_string(),
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam-Bild"}"#
                    .to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let port = Arc::new(CountingPort::default());
        let moderator = ModerationSystem::new_with_store(
            MemoryStore::default(),
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    analyze_text,
                    Some(analyze_vision),
                    ContentAnalyzerConfig::default(),
                ),
                ContentVerifier::new(verify_text, Some(verify_vision), Default::default()),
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

        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        {
            let mut payloads = port.image_payloads.lock().await;
            payloads.insert("https://img/9950.png".to_string(), scam_png.clone());
            payloads.insert("https://img/9951.png".to_string(), scam_png);
        }
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(950, MemberTrustProfile::known(40, 0, 0));

        let now = chrono::Utc::now().timestamp();
        let mut msg1 = image_event(950, 10, 9950, now - 30_000 * 3600, Some(now - 5_000 * 3600));
        msg1.content = "free promo code".to_string();
        let mut msg2 = image_event(950, 11, 9951, now - 30_000 * 3600, Some(now - 5_000 * 3600));
        msg2.content = "free promo code".to_string();

        moderator.handle_message(&msg1).await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert!(detector.cleanup_armed(950).await);

        moderator.handle_message(&msg2).await;
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn hash_revoke_db_failure_keeps_unban_retryable_without_repeating_discord_unban() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector), vec![999], true).await;
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256,
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: "case-9960".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        moderator.store.records.lock().await.insert(
            "case-9960".to_string(),
            CaseRecord {
                case_id: "case-9960".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9960,
                user_id: 960,
                user_tag: "user-960".to_string(),
                category: "scam".to_string(),
                confidence: 0.95,
                reason: "Scam".to_string(),
                action: "auto_ban".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("account_takeover".to_string()),
                wave_messages: vec![(10, 9960)],
                image_urls: Vec::new(),
                mod_review_message_id: Some(88),
                matched_hash_id: None,
                facts: None,
            },
        );

        moderator
            .store
            .fail_hash_revoke
            .store(true, Ordering::Relaxed);
        let failed = moderator.unban_case("case-9960", 777).await;
        assert!(
            matches!(failed, ReviewOutcome::Done(ref text) if text.contains("Hash-Widerruf fehlgeschlagen"))
        );
        assert_eq!(port.unbans.load(Ordering::Relaxed), 1);
        assert_eq!(
            moderator
                .store
                .fetch_case("case-9960")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "unban_pending_hash_revoke"
        );

        moderator
            .store
            .fail_hash_revoke
            .store(false, Ordering::Relaxed);
        let retried = moderator.unban_case("case-9960", 777).await;
        assert_eq!(retried, ReviewOutcome::Done("Entbannt.".to_string()));
        assert_eq!(port.unbans.load(Ordering::Relaxed), 1);
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());
    }

    #[tokio::test]
    async fn heuristic_outage_timeout_does_not_count_as_prior_confirmed_offense() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector.clone()), vec![999], true).await;
        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(970, MemberTrustProfile::known(50, 0, 0));

        moderator
            .handle_message(&image_event(970, 10, 9970, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(970, 11, 9971, old_created, old_joined))
            .await;
        moderator
            .handle_message(&image_event(970, 12, 9972, old_created, old_joined))
            .await;
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);

        let profile = moderator.store.fetch_member_trust_profile(1, 970, 1).await;
        assert_eq!(profile.prior_confirmed_offenses, 0);
    }

    #[tokio::test]
    async fn scam_hash_cache_retains_last_known_good_records_on_db_error() {
        let (moderator, _port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256,
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: "case-cache".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        assert_eq!(moderator.active_scam_image_hashes().await.len(), 1);

        moderator.invalidate_scam_hash_cache().await;
        moderator
            .store
            .fail_hash_load
            .store(true, Ordering::Relaxed);
        assert_eq!(moderator.active_scam_image_hashes().await.len(), 1);
    }

    #[tokio::test]
    async fn known_hash_texted_strong_takeover_still_enforces_heuristic_timeout_during_ai_outage() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector.clone()), vec![999], true).await;
        let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
        let fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256,
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: "case-known-outage".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(980, MemberTrustProfile::known(0, 0, 0));

        let now = chrono::Utc::now().timestamp();
        let old_created = now - 30_000 * 3600;
        let old_joined = Some(now - 5_000 * 3600);
        for (channel_id, msg_id) in [(10, 9980), (11, 9981), (12, 9982), (13, 9983)] {
            port.image_payloads
                .lock()
                .await
                .insert(format!("https://img/{msg_id}.png"), scam_png.clone());
            let mut ev = image_event(980, channel_id, msg_id, old_created, old_joined);
            ev.content = "claim now".to_string();
            moderator.handle_message(&ev).await;
        }

        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert_eq!(port.dms.lock().await.len(), 1);
        assert!(detector.cleanup_armed(980).await);
        assert_eq!(port.deletes.load(Ordering::Relaxed), 4);
        let profile = moderator.store.fetch_member_trust_profile(1, 980, 1).await;
        assert_eq!(profile.prior_confirmed_offenses, 0);
    }

    struct GatedDataUriVision {
        release: Arc<tokio::sync::Notify>,
        started: Arc<tokio::sync::Notify>,
        seen_urls: Arc<Mutex<Vec<String>>>,
        response: Option<String>,
        calls: Arc<AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl dl_ai::VisionGenerator for GatedDataUriVision {
        async fn generate_multimodal(
            &self,
            request: dl_ai::GenerateMultimodalRequest,
        ) -> Option<String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.seen_urls
                .lock()
                .await
                .extend(request.image_urls.iter().cloned());
            self.started.notify_waiters();
            self.release.notified().await;
            self.response.clone()
        }
    }

    #[tokio::test]
    async fn hanging_ai_does_not_delay_mod_accept_or_ban_and_detached_learning_uses_mirrored_data_uri(
    ) {
        for is_ban in [false, true] {
            let port = Arc::new(CountingPort::default());
            port.fail_mirror_after_delete.store(true, Ordering::Relaxed);
            let release = Arc::new(tokio::sync::Notify::new());
            let started = Arc::new(tokio::sync::Notify::new());
            let seen_urls = Arc::new(Mutex::new(Vec::new()));
            let calls = Arc::new(AtomicUsize::new(0));
            let analyze_vision = Arc::new(GatedDataUriVision {
                release: release.clone(),
                started: started.clone(),
                seen_urls: seen_urls.clone(),
                response: Some(
                    r#"{"category":"scam","confidence":0.95,"reason":"Scam"}"#.to_string(),
                ),
                calls: calls.clone(),
            });
            let verify_vision = Arc::new(StaticVision {
                responses: Mutex::new(vec![
                    r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam"}"#
                        .to_string(),
                ]),
                calls: AtomicUsize::new(0),
            });
            let moderator = ModerationSystem::new_with_store(
                MemoryStore::default(),
                ContentModerationPipeline::new(
                    ContentAnalyzer::new(
                        Arc::new(StaticText::default()),
                        Some(analyze_vision),
                        ContentAnalyzerConfig::default(),
                    ),
                    ContentVerifier::new(
                        Arc::new(StaticText::default()),
                        Some(verify_vision),
                        Default::default(),
                    ),
                ),
                None,
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig {
                    scan_channel_ids: vec![999],
                    moderation_channel_id: 99,
                    enforce: true,
                },
            );

            let scam_png = test_scam_image_bytes(210, image::ImageFormat::Png);
            port.image_payloads.lock().await.insert(
                "https://cdn.discordapp.com/attachments/1/2/scam.png".to_string(),
                scam_png,
            );
            moderator.store.records.lock().await.insert(
                "case-detached".to_string(),
                CaseRecord {
                    case_id: "case-detached".to_string(),
                    guild_id: 1,
                    channel_id: 10,
                    message_id: 9990,
                    user_id: 990,
                    user_tag: "user-990".to_string(),
                    category: "scam".to_string(),
                    confidence: 0.75,
                    reason: "Scam".to_string(),
                    action: "proposed".to_string(),
                    timeout_minutes: Some(1440),
                    trigger_type: Some("account_takeover".to_string()),
                    wave_messages: vec![(10, 9990)],
                    image_urls: vec![
                        "https://cdn.discordapp.com/attachments/1/2/scam.png".to_string()
                    ],
                    mod_review_message_id: Some(90),
                    matched_hash_id: None,
                    facts: None,
                },
            );

            let max_wait = Duration::from_millis(500);
            let outcome = tokio::time::timeout(max_wait, async {
                if is_ban {
                    moderator.ban_case("case-detached", 777).await
                } else {
                    moderator.accept_case("case-detached", 777).await
                }
            })
            .await
            .expect("sanction must not wait on hanging AI");

            if is_ban {
                assert!(
                    matches!(outcome, ReviewOutcome::Done(ref text) if text.contains("Gebannt"))
                );
                assert_eq!(port.bans.load(Ordering::Relaxed), 1);
            } else {
                assert!(
                    matches!(outcome, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt"))
                );
                assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
            }
            assert_eq!(port.deletes.load(Ordering::Relaxed), 1);
            assert_eq!(
                moderator.deny_case("case-detached", 778, "zu spaet").await,
                ReviewOutcome::AlreadyHandled
            );

            if calls.load(Ordering::Relaxed) == 0 {
                started.notified().await;
            }
            release.notify_waiters();
            moderator.wait_for_background_learning().await;

            let urls = seen_urls.lock().await;
            assert_eq!(urls.len(), 1);
            assert!(
                urls[0].starts_with("data:image/png;base64,"),
                "detached learning must pass mirrored bytes as data URI, got {}",
                urls[0]
            );
            assert_eq!(
                moderator
                    .store
                    .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                    .await
                    .expect("hashes")
                    .len(),
                1
            );
        }
    }

    #[tokio::test]
    async fn detached_learning_saves_confirmed_images_incrementally_and_stops_early_on_outage() {
        let analyze_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"category":"scam","confidence":0.95,"reason":"Scam 1"}"#.to_string(),
            ]),
            calls: AtomicUsize::new(0),
        });
        let verify_vision = Arc::new(StaticVision {
            responses: Mutex::new(vec![
                r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Scam 1"}"#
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
                    Some(verify_vision),
                    Default::default(),
                ),
            ),
            None,
            ActionPolicy::new(ActionPolicyConfig::default()),
            port.clone(),
            ModerationSystemConfig {
                scan_channel_ids: vec![999],
                moderation_channel_id: 99,
                enforce: true,
            },
        );
        let mut urls = Vec::new();
        for idx in 0..4u8 {
            let img = test_scam_image_bytes(100 + idx * 30, image::ImageFormat::Png);
            let url = format!("https://img/outage-{idx}.png");
            port.image_payloads.lock().await.insert(url.clone(), img);
            urls.push(url);
        }
        moderator.store.records.lock().await.insert(
            "case-outage-early-stop".to_string(),
            CaseRecord {
                case_id: "case-outage-early-stop".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9991,
                user_id: 991,
                user_tag: "user-991".to_string(),
                category: "scam".to_string(),
                confidence: 0.75,
                reason: "Scam".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("account_takeover".to_string()),
                wave_messages: vec![(10, 9991)],
                image_urls: urls,
                mod_review_message_id: Some(91),
                matched_hash_id: None,
                facts: None,
            },
        );

        let outcome = moderator.accept_case("case-outage-early-stop", 777).await;
        assert!(
            matches!(outcome, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt"))
        );
        moderator.wait_for_background_learning().await;
        assert_eq!(analyze_vision.calls.load(Ordering::Relaxed), 2);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn in_process_review_claim_blocks_concurrent_clicks_and_releases_on_drop() {
        let (moderator, _port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-claimed".to_string(),
            CaseRecord {
                case_id: "case-claimed".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9992,
                user_id: 992,
                user_tag: "user-992".to_string(),
                category: "scam".to_string(),
                confidence: 0.75,
                reason: "Scam".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("account_takeover".to_string()),
                wave_messages: vec![(10, 9992)],
                image_urls: Vec::new(),
                mod_review_message_id: Some(92),
                matched_hash_id: None,
                facts: None,
            },
        );
        let guard = moderator
            .try_claim_review("case-claimed")
            .expect("initial claim");
        assert_eq!(
            moderator.accept_case("case-claimed", 777).await,
            ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string())
        );
        assert_eq!(
            moderator.ban_case("case-claimed", 777).await,
            ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string())
        );
        assert_eq!(
            moderator.deny_case("case-claimed", 777, "nein").await,
            ReviewOutcome::Done(REVIEW_IN_PROGRESS_REPLY.to_string())
        );
        drop(guard);
        assert_eq!(
            moderator
                .store
                .fetch_case("case-claimed")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "proposed"
        );
        let accepted = moderator.accept_case("case-claimed", 777).await;
        assert!(
            matches!(accepted, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt"))
        );
    }

    #[tokio::test]
    async fn failed_resolve_reports_real_outcome_and_keeps_case_retryable() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-resolve-fail".to_string(),
            CaseRecord {
                case_id: "case-resolve-fail".to_string(),
                guild_id: 1,
                channel_id: 10,
                message_id: 9993,
                user_id: 993,
                user_tag: "user-993".to_string(),
                category: "scam".to_string(),
                confidence: 0.75,
                reason: "Scam".to_string(),
                action: "proposed".to_string(),
                timeout_minutes: Some(1440),
                trigger_type: Some("account_takeover".to_string()),
                wave_messages: vec![(10, 9993)],
                image_urls: Vec::new(),
                mod_review_message_id: Some(93),
                matched_hash_id: None,
                facts: None,
            },
        );

        moderator.store.fail_resolve.store(true, Ordering::Relaxed);
        let first = moderator.accept_case("case-resolve-fail", 777).await;
        assert!(
            matches!(first, ReviewOutcome::Done(ref text) if text.contains("Fall-Status konnte nicht gespeichert werden"))
        );
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 1);
        assert_eq!(
            moderator
                .store
                .fetch_case("case-resolve-fail")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "proposed"
        );

        moderator.store.fail_resolve.store(false, Ordering::Relaxed);
        let retry = moderator.accept_case("case-resolve-fail", 777).await;
        assert!(matches!(retry, ReviewOutcome::Done(ref text) if text.contains("Timeout gesetzt")));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-resolve-fail")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "accepted"
        );
    }

    fn proposed_case(case_id: &str, message_id: u64, user_id: u64) -> CaseRecord {
        CaseRecord {
            case_id: case_id.to_string(),
            guild_id: 1,
            channel_id: 10,
            message_id,
            user_id,
            user_tag: format!("user-{user_id}"),
            category: "scam".to_string(),
            confidence: 0.9,
            reason: "Scam".to_string(),
            action: "proposed".to_string(),
            timeout_minutes: Some(1440),
            trigger_type: Some("account_takeover".to_string()),
            wave_messages: vec![(10, message_id)],
            image_urls: Vec::new(),
            mod_review_message_id: Some(99),
            matched_hash_id: None,
            facts: None,
        }
    }

    #[tokio::test]
    async fn uncertain_ban_and_timeout_leave_case_open_and_report_unclear() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-uncertain-ban".to_string(),
            proposed_case("case-uncertain-ban", 10001, 1001),
        );
        *port.ban_override.lock().await = Some(Err(ModPortError::uncertain(
            "Discord-Anfrage hat das Zeitlimit überschritten",
        )));

        let ban_outcome = moderator.ban_case("case-uncertain-ban", 777).await;
        assert!(matches!(
            ban_outcome,
            ReviewOutcome::Done(ref text)
                if text.contains("Es ist unklar, ob der Nutzer gebannt wurde")
                    && text.contains("Der Fall bleibt offen.")
                    && text.contains("Nachricht gelöscht")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-uncertain-ban")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "ban_uncertain"
        );

        moderator.store.records.lock().await.insert(
            "case-uncertain-timeout".to_string(),
            proposed_case("case-uncertain-timeout", 10002, 1002),
        );
        *port.timeout_override.lock().await =
            Some(Err(ModPortError::uncertain("connection reset")));
        let timeout_outcome = moderator.accept_case("case-uncertain-timeout", 777).await;
        assert!(matches!(
            timeout_outcome,
            ReviewOutcome::Done(ref text)
                if text.contains("Es ist unklar, ob der Timeout gesetzt wurde")
                    && text.contains("Der Fall bleibt offen.")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-uncertain-timeout")
                .await
                .expect("fetch ok")
                .expect("case")
                .action,
            "accept_timeout_uncertain"
        );
    }

    #[tokio::test]
    async fn uncertain_auto_ban_is_never_stored_as_done() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.95,"reason":"Phishing"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Phishing bestätigt"}"#],
            Some(detector.clone()),
            vec![999],
            true,
        )
        .await;
        *port.ban_override.lock().await = Some(Err(ModPortError::uncertain("timeout")));
        let now = chrono::Utc::now().timestamp();
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(580, MemberTrustProfile::known(0, 0, 0));

        moderator
            .handle_message(&image_event(
                580,
                10,
                1800,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        moderator
            .handle_message(&image_event(
                580,
                11,
                1801,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;

        assert!(!detector.cleanup_armed(580).await);
        let record = moderator
            .store
            .fetch_case("case-1801")
            .await
            .expect("fetch ok")
            .expect("case");
        assert_eq!(record.action, "auto_ban_uncertain");
    }

    #[tokio::test]
    async fn partial_failures_report_delete_dm_and_card_update_honestly() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-partial-ban".to_string(),
            proposed_case("case-partial-ban", 10010, 1010),
        );
        *port.delete_override.lock().await = Some(Err(ModPortError::refused("HTTP 403")));
        *port.update_components_override.lock().await =
            Some(Err(ModPortError::uncertain("timeout")));

        let outcome = moderator.ban_case("case-partial-ban", 777).await;
        assert!(matches!(
            outcome,
            ReviewOutcome::Done(ref text)
                if text.contains("Gebannt, aber Nachricht konnte nicht gelöscht werden.")
                    && text.contains("Es ist unklar, ob die Fallkarte aktualisiert wurde.")
        ));

        moderator.store.records.lock().await.insert(
            "case-partial-accept".to_string(),
            proposed_case("case-partial-accept", 10011, 1011),
        );
        *port.delete_override.lock().await = Some(Ok(()));
        *port.dm_override.lock().await = Some(Err(ModPortError::refused("DMs zu")));
        *port.update_components_override.lock().await =
            Some(Err(ModPortError::refused("HTTP 403")));

        let accept = moderator.accept_case("case-partial-accept", 777).await;
        assert!(matches!(
            accept,
            ReviewOutcome::Done(ref text)
                if text.contains("Übernommen: Nachricht gelöscht und Timeout gesetzt.")
                    && text.contains("Hinweis-DM an den Nutzer konnte nicht zugestellt werden.")
                    && text.contains("Die Fallkarte konnte nicht aktualisiert werden.")
        ));
    }

    #[tokio::test]
    async fn rate_limited_and_member_gone_and_fetch_error_return_distinct_outcomes() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-429".to_string(),
            proposed_case("case-429", 10020, 1020),
        );
        *port.ban_override.lock().await = Some(Err(ModPortError::rate_limited("HTTP 429")));
        let limited = moderator.ban_case("case-429", 777).await;
        assert!(matches!(
            limited,
            ReviewOutcome::Done(ref text)
                if text.contains("drosselt gerade Anfragen") && text.contains("Der Fall bleibt offen.")
        ));

        *port.timeout_override.lock().await = Some(Err(ModPortError::not_found("HTTP 404")));
        let gone = moderator.accept_case("case-429", 777).await;
        assert!(matches!(
            gone,
            ReviewOutcome::Done(ref text)
                if text.contains("nicht mehr auf dem Server") && text.contains("Der Fall bleibt offen.")
        ));

        assert_eq!(
            moderator.ban_case("missing-id", 777).await,
            ReviewOutcome::NotFound
        );
        moderator
            .store
            .fail_fetch_case
            .store(true, Ordering::Relaxed);
        assert_eq!(
            moderator.ban_case("case-429", 777).await,
            ReviewOutcome::LoadFailed
        );
        moderator
            .store
            .fail_fetch_case
            .store(false, Ordering::Relaxed);

        let mut already = proposed_case("case-already-banned", 10021, 1021);
        already.action = "banned".to_string();
        moderator
            .store
            .records
            .lock()
            .await
            .insert("case-already-banned".to_string(), already);
        assert_eq!(
            moderator.ban_case("case-already-banned", 777).await,
            ReviewOutcome::AlreadyHandled
        );
    }

    #[tokio::test]
    async fn failed_evidence_mirror_or_refused_upload_marks_case_card() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.92,"reason":"Scam-Bild"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.95,"reason":"Bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        *port.mirror_override.lock().await = Some(Err(ModPortError::uncertain("download timeout")));
        let now = chrono::Utc::now().timestamp();
        moderator
            .handle_message(&image_event(
                590,
                10,
                1900,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        moderator
            .handle_message(&image_event(
                590,
                11,
                1901,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;

        let embeds = port.posted_embeds.lock().await;
        let last = embeds.last().expect("case card posted").to_string();
        assert!(
            last.contains("konnte nicht gespeichert werden")
                || last.contains("konnten nicht gespeichert werden")
        );
        drop(embeds);

        *port.mirror_override.lock().await = None;
        port.fail_post_with_files_once
            .store(true, Ordering::Relaxed);
        moderator
            .handle_message(&image_event(
                591,
                10,
                1902,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        moderator
            .handle_message(&image_event(
                591,
                11,
                1903,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;

        let embeds = port.posted_embeds.lock().await;
        let fallback = embeds.last().expect("fallback card posted").to_string();
        assert!(
            fallback.contains("konnte nicht gespeichert werden")
                || fallback.contains("konnten nicht gespeichert werden")
        );
        assert_eq!(
            port.posted_file_counts.lock().await.last().copied(),
            Some(0)
        );
    }

    #[tokio::test]
    async fn card_titles_and_buttons_reflect_failed_uncertain_and_shadow_outcomes() {
        let now = chrono::Utc::now().timestamp();

        let detector_failed =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (mod_failed, port_failed) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.95,"reason":"Phishing"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestätigt"}"#],
            Some(detector_failed),
            vec![999],
            true,
        )
        .await;
        *port_failed.ban_override.lock().await = Some(Err(ModPortError::refused("HTTP 403")));
        mod_failed
            .store
            .trust_profiles
            .lock()
            .await
            .insert(601, MemberTrustProfile::known(0, 0, 0));
        mod_failed
            .handle_message(&image_event(
                601,
                10,
                2001,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        mod_failed
            .handle_message(&image_event(
                601,
                11,
                2002,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        let failed_embed = port_failed
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("failed embed");
        assert_eq!(
            failed_embed["title"].as_str(),
            Some("❌ Automatische Aktion fehlgeschlagen: bitte prüfen")
        );

        let detector_uncertain =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (mod_uncertain, port_uncertain) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.95,"reason":"Phishing"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestätigt"}"#],
            Some(detector_uncertain),
            vec![999],
            true,
        )
        .await;
        *port_uncertain.ban_override.lock().await = Some(Err(ModPortError::uncertain("timeout")));
        mod_uncertain
            .store
            .trust_profiles
            .lock()
            .await
            .insert(602, MemberTrustProfile::known(0, 0, 0));
        mod_uncertain
            .handle_message(&image_event(
                602,
                10,
                2003,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        mod_uncertain
            .handle_message(&image_event(
                602,
                11,
                2004,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        let uncertain_embed = port_uncertain
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("uncertain embed");
        assert_eq!(
            uncertain_embed["title"].as_str(),
            Some("⚠️ Ausgang unklar: bitte prüfen")
        );
        let uncertain_components = port_uncertain
            .posted_components
            .lock()
            .await
            .last()
            .cloned()
            .expect("uncertain components")
            .to_string();
        assert!(uncertain_components.contains("aimod:unban:case-2004"));
        assert!(uncertain_components.contains("aimod:deny:case-2004"));

        let detector_shadow =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (mod_shadow, port_shadow) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.95,"reason":"Phishing"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Bestätigt"}"#],
            Some(detector_shadow),
            vec![999],
            false,
        )
        .await;
        mod_shadow
            .store
            .trust_profiles
            .lock()
            .await
            .insert(603, MemberTrustProfile::known(0, 0, 0));
        mod_shadow
            .handle_message(&image_event(
                603,
                10,
                2005,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        mod_shadow
            .handle_message(&image_event(
                603,
                11,
                2006,
                now - 10 * 3600,
                Some(now - 3600),
            ))
            .await;
        let shadow_embed = port_shadow
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("shadow embed");
        assert_eq!(
            shadow_embed["title"].as_str(),
            Some("🧪 Shadow-Modus: nichts ausgeführt")
        );
        let shadow_components = port_shadow
            .posted_components
            .lock()
            .await
            .last()
            .cloned()
            .expect("shadow components")
            .to_string();
        assert!(shadow_components.contains("aimod:accept:case-2006"));
        assert!(!shadow_components.contains("aimod:unban:case-2006"));
    }

    #[tokio::test]
    async fn dismiss_of_uncertain_ban_keeps_unban_path_and_failed_accept_reports_honestly() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        let mut uncertain_ban = proposed_case("case-deny-uncertain-ban", 10101, 1101);
        uncertain_ban.action = "auto_ban_uncertain".to_string();
        moderator
            .store
            .records
            .lock()
            .await
            .insert("case-deny-uncertain-ban".to_string(), uncertain_ban);

        let denied = moderator
            .deny_case("case-deny-uncertain-ban", 777, "Fehlalarm")
            .await;
        assert!(matches!(
            denied,
            ReviewOutcome::Done(ref text)
                if text.contains("Bereits gelöschte Nachrichten bleiben entfernt")
                    && text.contains("Bann kann bei Discord noch aktiv sein")
                    && !text.contains("Nachricht bleibt.")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-deny-uncertain-ban")
                .await
                .expect("fetch")
                .expect("case")
                .action,
            "denied_ban_uncertain"
        );
        let updated = port.updated_components.lock().await;
        assert!(updated
            .last()
            .expect("updated components")
            .2
            .to_string()
            .contains("aimod:unban:case-deny-uncertain-ban"));
        drop(updated);

        assert_eq!(
            moderator
                .deny_case("case-deny-uncertain-ban", 777, "nochmal")
                .await,
            ReviewOutcome::AlreadyHandled
        );

        let unbanned = moderator.unban_case("case-deny-uncertain-ban", 777).await;
        assert_eq!(unbanned, ReviewOutcome::Done("Entbannt.".to_string()));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-deny-uncertain-ban")
                .await
                .expect("fetch")
                .expect("case")
                .action,
            "unbanned"
        );

        moderator.store.records.lock().await.insert(
            "case-failed-accept".to_string(),
            proposed_case("case-failed-accept", 10102, 1102),
        );
        *port.timeout_override.lock().await = Some(Err(ModPortError::refused("HTTP 403")));
        let _ = moderator.accept_case("case-failed-accept", 777).await;
        let denied_after_failed = moderator
            .deny_case("case-failed-accept", 777, "Fehlalarm")
            .await;
        assert!(matches!(
            denied_after_failed,
            ReviewOutcome::Done(ref text)
                if text.contains("Bereits gelöschte Nachrichten bleiben entfernt")
                    && !text.contains("Nachricht bleibt.")
        ));
    }

    #[tokio::test]
    async fn unban_with_404_closes_case_while_untimeout_with_404_keeps_case_and_button_open() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector.clone()), vec![999], true).await;
        let scam_png = test_scam_image_bytes(220, image::ImageFormat::Png);
        let fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256.clone(),
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: "case-unban-404".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        detector.arm_takeover_cleanup(1201).await;
        let mut ban_case = proposed_case("case-unban-404", 10201, 1201);
        ban_case.action = "auto_ban".to_string();
        moderator
            .store
            .records
            .lock()
            .await
            .insert("case-unban-404".to_string(), ban_case);
        *port.unban_override.lock().await =
            Some(Err(ModPortError::not_found("HTTP 404 Unknown Ban")));

        let unban_outcome = moderator.unban_case("case-unban-404", 777).await;
        assert_eq!(
            unban_outcome,
            ReviewOutcome::Done("Der Bann war schon aufgehoben.".to_string())
        );
        assert_eq!(
            moderator
                .store
                .fetch_case("case-unban-404")
                .await
                .expect("fetch")
                .expect("case")
                .action,
            "unbanned"
        );
        assert!(!detector.cleanup_armed(1201).await);
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());

        let timeout_png = test_scam_image_bytes(221, image::ImageFormat::Png);
        let tfp = crate::image_hash::compute_image_fingerprint(&timeout_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: tfp.hash_version,
                sha256: tfp.sha256,
                phash: tfp.phash,
                dhash: tfp.dhash,
                case_id: "case-untimeout-404".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        detector.arm_takeover_cleanup(1202).await;
        let mut timeout_case = proposed_case("case-untimeout-404", 10202, 1202);
        timeout_case.action = "auto_timeout".to_string();
        moderator
            .store
            .records
            .lock()
            .await
            .insert("case-untimeout-404".to_string(), timeout_case);
        *port.untimeout_override.lock().await =
            Some(Err(ModPortError::not_found("HTTP 404 Unknown Member")));
        let updates_before = port.updated_components.lock().await.len();

        let untimeout_outcome = moderator.untimeout_case("case-untimeout-404", 777).await;
        assert!(matches!(
            untimeout_outcome,
            ReviewOutcome::Done(ref text)
                if text.contains("nicht auf dem Server")
                    && text.contains("läuft bei Discord weiter")
                    && text.contains("Timeout aufheben")
        ));
        assert_eq!(
            moderator
                .store
                .fetch_case("case-untimeout-404")
                .await
                .expect("fetch")
                .expect("case")
                .action,
            "auto_timeout"
        );
        assert_eq!(port.updated_components.lock().await.len(), updates_before);
        assert!(detector.cleanup_armed(1202).await);
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );

        *port.untimeout_override.lock().await = None;
        let retry_outcome = moderator.untimeout_case("case-untimeout-404", 777).await;
        assert_eq!(
            retry_outcome,
            ReviewOutcome::Done("Timeout aufgehoben.".to_string())
        );
        assert_eq!(
            moderator
                .store
                .fetch_case("case-untimeout-404")
                .await
                .expect("fetch")
                .expect("case")
                .action,
            "timeout_reversed"
        );
        assert!(!detector.cleanup_armed(1202).await);
        assert!(moderator
            .store
            .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
            .await
            .expect("hashes")
            .is_empty());
    }

    #[tokio::test]
    async fn known_hash_match_with_four_images_does_not_claim_unattempted_images_failed() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        let scam_png = test_scam_image_bytes(230, image::ImageFormat::Png);
        let other_png = test_scam_image_bytes(231, image::ImageFormat::Png);
        let fp = crate::image_hash::compute_image_fingerprint(&scam_png).expect("fp");
        moderator
            .store
            .insert_scam_image_hashes(&[NewScamImageHash {
                hash_version: fp.hash_version,
                sha256: fp.sha256,
                phash: fp.phash,
                dhash: fp.dhash,
                case_id: "case-known-seed".to_string(),
                category: "scam".to_string(),
                source: "ai_verified".to_string(),
            }])
            .await;
        let urls = vec![
            "https://img/match-1.png".to_string(),
            "https://img/match-2.png".to_string(),
            "https://img/match-3.png".to_string(),
            "https://img/match-4.png".to_string(),
        ];
        port.image_payloads
            .lock()
            .await
            .insert(urls[0].clone(), scam_png);
        for url in &urls[1..] {
            port.image_payloads
                .lock()
                .await
                .insert(url.clone(), other_png.clone());
        }
        let now = chrono::Utc::now().timestamp();
        let mut ev = image_event(1301, 10, 10301, now - 10 * 3600, Some(now - 3600));
        ev.image_attachment_urls = urls.clone();
        ev.attachment_count = urls.len() as u32;
        ev.attachments = urls
            .iter()
            .enumerate()
            .map(|(idx, url)| dl_discord::MessageAttachment {
                url: url.clone(),
                content_type: "image/png".to_string(),
                filename: format!("img-{idx}.png"),
            })
            .collect();

        moderator.handle_message(&ev).await;

        let embed = port
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("case embed")
            .to_string();
        assert!(
            embed.contains("1 Bild(er) als Anhang gespiegelt"),
            "embed: {embed}"
        );
        assert!(
            !embed.contains("konnte nicht gespeichert werden")
                && !embed.contains("konnten nicht gespeichert werden"),
            "embed falsely reported failure: {embed}"
        );
    }

    #[tokio::test]
    async fn auto_ban_with_failed_delete_uses_active_ban_title_and_still_learns_hash() {
        let detector = crate::behavior_detector::BehaviorDetector::new(Arc::new(FakeBehaviorPort));
        let scam_png = test_scam_image_bytes(240, image::ImageFormat::Png);
        let (moderator, port) = memory_image_moderator(
            &[r#"{"category":"scam","confidence":0.95,"reason":"Crypto-Scam"}"#],
            &[r#"{"confirmed":true,"category":"scam","confidence":0.96,"reason":"Crypto-Scam bestätigt"}"#],
            Some(detector),
            vec![999],
            true,
        )
        .await;
        let url = "https://img/active-ban-partial-delete.png".to_string();
        port.image_payloads
            .lock()
            .await
            .insert(url.clone(), scam_png);
        moderator
            .store
            .trust_profiles
            .lock()
            .await
            .insert(1401, MemberTrustProfile::known(0, 0, 0));
        *port.delete_override.lock().await = Some(Err(ModPortError::refused("HTTP 403")));
        let now = chrono::Utc::now().timestamp();
        let make_ev = |channel_id, message_id| {
            let mut ev = image_event(
                1401,
                channel_id,
                message_id,
                now - 10 * 3600,
                Some(now - 3600),
            );
            ev.content = String::new();
            ev.image_attachment_urls = vec![url.clone()];
            ev.attachment_count = 1;
            ev.attachments = vec![dl_discord::MessageAttachment {
                url: url.clone(),
                content_type: "image/png".to_string(),
                filename: "scam.png".to_string(),
            }];
            ev
        };

        moderator.handle_message(&make_ev(10, 10400)).await;
        moderator.handle_message(&make_ev(11, 10401)).await;
        moderator.wait_for_background_learning().await;

        let embed = port
            .posted_embeds
            .lock()
            .await
            .last()
            .cloned()
            .expect("embed");
        let title = embed["title"].as_str().unwrap_or("");
        assert_eq!(
            title,
            "⚠️ Bann aktiv, Nachricht nicht vollständig gelöscht: bitte prüfen"
        );
        assert!(!title.contains("fehlgeschlagen"));
        let components = port
            .posted_components
            .lock()
            .await
            .last()
            .cloned()
            .expect("components")
            .to_string();
        assert!(components.contains("aimod:unban:case-10401"));
        assert_eq!(
            moderator
                .store
                .load_active_scam_image_hashes(CURRENT_HASH_VERSION)
                .await
                .expect("hashes")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn delete_only_foreign_invite_posts_empty_components_never_empty_action_row() {
        let detector =
            crate::behavior_detector::BehaviorDetector::new(Arc::new(StaticInviteBehaviorPort {
                guild_id: Some(9999),
            }));
        let (moderator, port) =
            memory_image_moderator(&[], &[], Some(detector), vec![10], true).await;
        let now = chrono::Utc::now().timestamp();
        let mut ev = image_event(1402, 10, 10402, now - 10 * 3600, Some(now - 3600));
        ev.content = "Kommt alle auf discord.gg/fremdserver".to_string();
        ev.image_attachment_urls.clear();
        ev.attachments.clear();
        ev.attachment_count = 0;

        moderator.handle_message(&ev).await;

        let components = port
            .posted_components
            .lock()
            .await
            .last()
            .cloned()
            .expect("components");
        assert_eq!(components, serde_json::json!([]));
    }

    #[tokio::test]
    async fn intent_write_failure_performs_zero_discord_calls() {
        let (moderator, port) = memory_image_moderator(&[], &[], None, vec![999], true).await;
        moderator.store.records.lock().await.insert(
            "case-intent-fail".to_string(),
            proposed_case("case-intent-fail", 10410, 1410),
        );
        moderator
            .store
            .fail_update_facts
            .store(true, Ordering::Relaxed);

        let accept_out = moderator.accept_case("case-intent-fail", 777).await;
        assert!(matches!(
            accept_out,
            ReviewOutcome::Done(ref text)
                if text.contains("nichts bei Discord ausgeführt")
                    && text.contains("vorab nicht gespeichert")
        ));
        let ban_out = moderator.ban_case("case-intent-fail", 777).await;
        assert!(matches!(
            ban_out,
            ReviewOutcome::Done(ref text)
                if text.contains("nichts bei Discord ausgeführt")
                    && text.contains("vorab nicht gespeichert")
        ));
        assert_eq!(port.deletes.load(Ordering::Relaxed), 0);
        assert_eq!(port.timeouts.load(Ordering::Relaxed), 0);
        assert_eq!(port.bans.load(Ordering::Relaxed), 0);
        assert!(port.dms.lock().await.is_empty());
    }

    #[cfg(feature = "testing")]
    mod pg_case_facts_tests {
        use super::*;

        #[derive(Clone)]
        struct FailOnceResolveStore {
            inner: ModerationStore,
            fail_resolve: Arc<AtomicBool>,
        }

        #[async_trait::async_trait]
        impl ModerationCaseStore for FailOnceResolveStore {
            async fn insert_case(&self, draft: CaseDraft) -> Option<String> {
                self.inner.insert_case(draft).await
            }
            async fn update_case_facts(
                &self,
                case_id: &str,
                facts: CaseFacts,
            ) -> Result<(), String> {
                self.inner.update_case_facts(case_id, facts).await
            }
            async fn update_case_state(
                &self,
                case_id: &str,
                action: &str,
                facts: CaseFacts,
            ) -> Result<(), String> {
                self.inner.update_case_state(case_id, action, facts).await
            }
            async fn set_review_message(
                &self,
                case_id: &str,
                message_id: u64,
            ) -> Result<(), String> {
                self.inner.set_review_message(case_id, message_id).await
            }
            async fn fetch_case(&self, case_id: &str) -> Result<Option<CaseRecord>, String> {
                self.inner.fetch_case(case_id).await
            }
            async fn resolve_case(
                &self,
                case_id: &str,
                action: &str,
                mod_id: u64,
                facts: CaseFacts,
            ) -> Result<(), String> {
                if self.fail_resolve.swap(false, Ordering::SeqCst) {
                    return Err("simulated outcome write failure".to_string());
                }
                self.inner
                    .resolve_case_with_facts(case_id, action, mod_id, facts)
                    .await
            }
            async fn resolve_case_denied(
                &self,
                case_id: &str,
                action: &str,
                mod_id: u64,
                reason: &str,
                facts: CaseFacts,
            ) -> Result<(), String> {
                self.inner
                    .resolve_case_denied_with_facts(case_id, action, mod_id, reason, facts)
                    .await
            }
        }

        fn empty_pipeline() -> ContentModerationPipeline {
            ContentModerationPipeline::new(
                ContentAnalyzer::new(
                    Arc::new(StaticText::default()),
                    None,
                    ContentAnalyzerConfig {
                        text_model: dl_ai::DEFAULT_FIREWORKS_MODEL.to_string(),
                        image_model: "gpt-5.4-nano".to_string(),
                    },
                ),
                ContentVerifier::new(
                    Arc::new(StaticText::default()),
                    None,
                    crate::content_verifier::ContentVerifierConfig {
                        model: "gpt-5.4-nano".to_string(),
                    },
                ),
            )
        }

        async fn seed_proposed_case(
            store: &ModerationStore,
            message_id: u64,
            user_id: u64,
        ) -> String {
            let case_id = store
                .insert_case(CaseDraft {
                    guild_id: 1,
                    channel_id: 10,
                    message_id,
                    user_id,
                    user_tag: format!("user-{user_id}"),
                    content: "scam".to_string(),
                    category: "scam".to_string(),
                    confidence: 0.9,
                    reason: "Scam".to_string(),
                    action: "proposed".to_string(),
                    source: "content".to_string(),
                    trigger_type: Some("content".to_string()),
                    attachments: Vec::new(),
                    ai_raw_json: "{}".to_string(),
                    timeout_minutes: Some(1440),
                    escalated_with_context: false,
                    facts: CaseFacts::default(),
                })
                .await
                .expect("insert case");
            store
                .set_review_message(&case_id, 50_000 + message_id)
                .await
                .expect("set review msg");
            case_id
        }

        #[tokio::test]
        #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
        async fn pg_outcome_write_fails_after_ban_then_dismiss_keeps_unban_and_unban_works() {
            let db = dl_central_db::testing::test_pool().await.expect("test db");
            let pg_store = ModerationStore {
                pool: db.pool().clone(),
            };
            let case_id = seed_proposed_case(&pg_store, 20001, 2001).await;

            let port = Arc::new(CountingPort::default());
            let fail_store = FailOnceResolveStore {
                inner: pg_store.clone(),
                fail_resolve: Arc::new(AtomicBool::new(true)),
            };
            let moderator = ModerationSystem::new_with_store(
                fail_store,
                empty_pipeline(),
                None,
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );

            let ban_out = moderator.ban_case(&case_id, 777).await;
            assert!(matches!(
                ban_out,
                ReviewOutcome::Done(ref text)
                    if text.contains("Gebannt") && text.contains("nicht gespeichert werden")
            ));
            let after_failed_write = pg_store
                .fetch_case(&case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(
                after_failed_write.facts,
                Some(CaseFacts::new(
                    FactState::Attempted,
                    FactState::Attempted,
                    FactState::None
                ))
            );

            let restarted = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );
            let deny_out = restarted.deny_case(&case_id, 777, "doch falsch").await;
            assert!(matches!(
                deny_out,
                ReviewOutcome::Done(ref text)
                    if !text.contains("Nachricht bleibt")
                        && text.contains("Bann kann bei Discord noch aktiv sein")
                        && text.contains("Entbannen")
            ));
            let deny_components = port
                .updated_components
                .lock()
                .await
                .last()
                .cloned()
                .expect("updated components")
                .2
                .to_string();
            assert!(deny_components.contains(&format!("aimod:unban:{case_id}")));

            let unban_out = restarted.unban_case(&case_id, 777).await;
            assert_eq!(unban_out, ReviewOutcome::Done("Entbannt.".to_string()));
            let closed = pg_store
                .fetch_case(&case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(closed.action, "unbanned");
            assert_eq!(
                closed.facts,
                Some(CaseFacts::new(
                    FactState::Attempted,
                    FactState::Lifted,
                    FactState::None
                ))
            );
            assert_eq!(
                port.updated_components
                    .lock()
                    .await
                    .last()
                    .expect("cleared")
                    .2,
                serde_json::json!([])
            );
        }

        #[tokio::test]
        #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
        async fn pg_ban_uncertain_then_timeout_uncertain_keeps_both_undo_buttons_until_both_lifted()
        {
            let db = dl_central_db::testing::test_pool().await.expect("test db");
            let pg_store = ModerationStore {
                pool: db.pool().clone(),
            };
            let case_id = seed_proposed_case(&pg_store, 20002, 2002).await;

            let port = Arc::new(CountingPort::default());
            let moderator = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );

            *port.ban_override.lock().await = Some(Err(ModPortError::uncertain("HTTP 504")));
            let _ = moderator.ban_case(&case_id, 777).await;

            *port.timeout_override.lock().await = Some(Err(ModPortError::uncertain("HTTP 504")));
            let _ = moderator.accept_case(&case_id, 777).await;

            let both_components = port
                .updated_components
                .lock()
                .await
                .last()
                .cloned()
                .expect("both buttons")
                .2;
            let both_str = both_components.to_string();
            assert!(both_str.contains(&format!("aimod:unban:{case_id}")));
            assert!(both_str.contains(&format!("aimod:untimeout:{case_id}")));
            let row_len = both_components[0]["components"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0);
            assert!(row_len <= 5);

            let deny_out = moderator.deny_case(&case_id, 777, "Fehlalarm").await;
            assert!(matches!(
                deny_out,
                ReviewOutcome::Done(ref text)
                    if text.contains("Entbannen") && text.contains("Timeout aufheben")
            ));
            let after_deny = port
                .updated_components
                .lock()
                .await
                .last()
                .cloned()
                .expect("after deny")
                .2
                .to_string();
            assert!(after_deny.contains(&format!("aimod:unban:{case_id}")));
            assert!(after_deny.contains(&format!("aimod:untimeout:{case_id}")));

            let unban_out = moderator.unban_case(&case_id, 777).await;
            assert!(matches!(
                unban_out,
                ReviewOutcome::Done(ref text)
                    if text.contains("Entbannt.") && text.contains("Timeout aufheben")
            ));
            let after_unban = port
                .updated_components
                .lock()
                .await
                .last()
                .cloned()
                .expect("after unban")
                .2
                .to_string();
            assert!(!after_unban.contains(&format!("aimod:unban:{case_id}")));
            assert!(after_unban.contains(&format!("aimod:untimeout:{case_id}")));

            let unbans_after_first = port.unbans.load(Ordering::Relaxed);
            assert_eq!(unbans_after_first, 1);
            let repeated_unban = moderator.unban_case(&case_id, 777).await;
            assert!(matches!(
                repeated_unban,
                ReviewOutcome::Done(ref text)
                    if text.contains("Entbannt.") && text.contains("Timeout aufheben")
            ));
            assert_eq!(port.unbans.load(Ordering::Relaxed), unbans_after_first);

            let untimeout_out = moderator.untimeout_case(&case_id, 777).await;
            assert_eq!(
                untimeout_out,
                ReviewOutcome::Done("Timeout aufgehoben.".to_string())
            );
            assert_eq!(
                port.updated_components
                    .lock()
                    .await
                    .last()
                    .expect("closed")
                    .2,
                serde_json::json!([])
            );
            assert_eq!(
                moderator.unban_case(&case_id, 777).await,
                ReviewOutcome::AlreadyHandled
            );
            assert_eq!(
                moderator.untimeout_case(&case_id, 777).await,
                ReviewOutcome::AlreadyHandled
            );
        }

        #[tokio::test]
        #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
        async fn pg_restart_after_refused_ban_with_deleted_message_gives_truthful_dismiss_text() {
            let db = dl_central_db::testing::test_pool().await.expect("test db");
            let pg_store = ModerationStore {
                pool: db.pool().clone(),
            };
            let case_id = seed_proposed_case(&pg_store, 20003, 2003).await;

            let port = Arc::new(CountingPort::default());
            *port.ban_override.lock().await = Some(Err(ModPortError::refused("HTTP 403")));
            let before_restart = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );
            let _ = before_restart.ban_case(&case_id, 777).await;
            drop(before_restart);

            let after_restart = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );
            let deny_out = after_restart.deny_case(&case_id, 777, "erledigt").await;
            assert!(matches!(
                deny_out,
                ReviewOutcome::Done(ref text)
                    if text.contains("Bereits gelöschte Nachrichten bleiben entfernt")
                        && !text.contains("Nachricht bleibt")
            ));
            assert_eq!(
                port.updated_components
                    .lock()
                    .await
                    .last()
                    .expect("cleared")
                    .2,
                serde_json::json!([])
            );
        }

        #[tokio::test]
        #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
        async fn pg_untimeout_404_keeps_case_and_button_open_until_member_returns() {
            let db = dl_central_db::testing::test_pool().await.expect("test db");
            let pg_store = ModerationStore {
                pool: db.pool().clone(),
            };
            let case_id = seed_proposed_case(&pg_store, 20004, 2004).await;
            pg_store
                .update_case_state(
                    &case_id,
                    "auto_timeout",
                    CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
                )
                .await
                .expect("seed auto_timeout");

            let port = Arc::new(CountingPort::default());
            *port.untimeout_override.lock().await =
                Some(Err(ModPortError::not_found("HTTP 404 Unknown Member")));
            let moderator = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );

            let first = moderator.untimeout_case(&case_id, 777).await;
            assert!(matches!(
                first,
                ReviewOutcome::Done(ref text)
                    if text.contains("nicht auf dem Server")
                        && text.contains("läuft bei Discord weiter")
                        && text.contains("Timeout aufheben")
            ));
            assert!(port.updated_components.lock().await.is_empty());
            let still_open = pg_store
                .fetch_case(&case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(still_open.action, "auto_timeout");
            assert_eq!(
                still_open.facts,
                Some(CaseFacts::new(
                    FactState::Done,
                    FactState::None,
                    FactState::Done
                ))
            );

            *port.untimeout_override.lock().await = None;
            let second = moderator.untimeout_case(&case_id, 777).await;
            assert_eq!(
                second,
                ReviewOutcome::Done("Timeout aufgehoben.".to_string())
            );
            let closed = pg_store
                .fetch_case(&case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(closed.action, "timeout_reversed");
            assert_eq!(
                closed.facts,
                Some(CaseFacts::new(
                    FactState::Done,
                    FactState::None,
                    FactState::Lifted
                ))
            );
            assert_eq!(
                port.updated_components
                    .lock()
                    .await
                    .last()
                    .expect("cleared")
                    .2,
                serde_json::json!([])
            );
        }

        #[tokio::test]
        #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
        async fn pg_legacy_null_facts_auto_ban_failed_and_auto_timeout_failed_can_be_lifted() {
            let db = dl_central_db::testing::test_pool().await.expect("test db");
            let pg_store = ModerationStore {
                pool: db.pool().clone(),
            };
            let ban_case_id = "legacy-auto-ban-failed-20005";
            let timeout_case_id = "legacy-auto-timeout-failed-20006";

            for (case_id, msg_id, user_id, action, review_msg_id) in [
                (
                    ban_case_id,
                    20005_i64,
                    2005_i64,
                    "auto_ban_failed",
                    60005_i64,
                ),
                (
                    timeout_case_id,
                    20006_i64,
                    2006_i64,
                    "auto_timeout_failed",
                    60006_i64,
                ),
            ] {
                sqlx::query(
                    r#"
                    INSERT INTO moderation.ai_moderation_cases(
                        case_id, guild_id, channel_id, message_id, user_id,
                        action, mod_review_message_id, created_at
                    )
                    VALUES ($1, 1, 10, $2, $3, $4, $5, now())
                    "#,
                )
                .bind(case_id)
                .bind(msg_id)
                .bind(user_id)
                .bind(action)
                .bind(review_msg_id)
                .execute(db.pool())
                .await
                .expect("insert legacy case");
            }

            let port = Arc::new(CountingPort::default());
            let moderator = ModerationSystem::new(
                db.pool().clone(),
                empty_pipeline(),
                ActionPolicy::new(ActionPolicyConfig::default()),
                port.clone(),
                ModerationSystemConfig::default(),
            );

            let unban_out = moderator.unban_case(ban_case_id, 777).await;
            assert_eq!(unban_out, ReviewOutcome::Done("Entbannt.".to_string()));
            assert_eq!(port.unbans.load(Ordering::Relaxed), 1);
            let unbanned = pg_store
                .fetch_case(ban_case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(unbanned.action, "unbanned");
            assert_eq!(
                unbanned.facts,
                Some(CaseFacts::new(
                    FactState::Uncertain,
                    FactState::Lifted,
                    FactState::None
                ))
            );
            assert_eq!(
                moderator.unban_case(ban_case_id, 777).await,
                ReviewOutcome::AlreadyHandled
            );

            let untimeout_out = moderator.untimeout_case(timeout_case_id, 777).await;
            assert_eq!(
                untimeout_out,
                ReviewOutcome::Done("Timeout aufgehoben.".to_string())
            );
            assert_eq!(port.untimeouts.load(Ordering::Relaxed), 1);
            let untimed_out = pg_store
                .fetch_case(timeout_case_id)
                .await
                .expect("fetch")
                .expect("case");
            assert_eq!(untimed_out.action, "timeout_reversed");
            assert_eq!(
                untimed_out.facts,
                Some(CaseFacts::new(
                    FactState::Uncertain,
                    FactState::None,
                    FactState::Lifted
                ))
            );
            assert_eq!(
                moderator.untimeout_case(timeout_case_id, 777).await,
                ReviewOutcome::AlreadyHandled
            );
        }
    }
}
