use crate::behavior_detector::{BehaviorActionHint, BehaviorSignal, BehaviorTriggerType};
use crate::moderation_verdict::{ModerationCategory, ModerationVerdict};

const SOFT_CONTENT_PROPOSAL_CONFIDENCE_FLOOR: f64 = 0.80;

/// Mindest-Nachrichtenzahl für den Schutz als aktives Community-Mitglied.
pub const ACTIVE_MEMBER_MIN_MESSAGES: u64 = 5;
/// Mindest-Voice-Zeit (15 Minuten) für den Schutz als aktives Community-Mitglied.
pub const ACTIVE_MEMBER_MIN_VOICE_SECONDS: u64 = 15 * 60;

/// Aktivitäts- und Vorstrafenprofil eines Mitglieds für die Wahl zwischen
/// Timeout (aktives Community-Mitglied beim 1. Mal) und Bann (AFK-Bot oder 2. Verstoß).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberTrustProfile {
    pub total_messages: u64,
    pub voice_seconds: u64,
    pub prior_confirmed_offenses: u64,
    /// False bei DB-Fehler: fail-safe wie aktives Mitglied behandeln (kein Blind-Bann).
    pub lookup_known: bool,
}

impl MemberTrustProfile {
    pub const fn unknown() -> Self {
        Self {
            total_messages: 0,
            voice_seconds: 0,
            prior_confirmed_offenses: 0,
            lookup_known: false,
        }
    }

    pub const fn known(
        total_messages: u64,
        voice_seconds: u64,
        prior_confirmed_offenses: u64,
    ) -> Self {
        Self {
            total_messages,
            voice_seconds,
            prior_confirmed_offenses,
            lookup_known: true,
        }
    }

    pub const fn is_active_community_member(&self) -> bool {
        if !self.lookup_known {
            return true;
        }
        self.total_messages >= ACTIVE_MEMBER_MIN_MESSAGES
            || self.voice_seconds >= ACTIVE_MEMBER_MIN_VOICE_SECONDS
    }

    pub const fn is_repeat_offender(&self) -> bool {
        self.lookup_known && self.prior_confirmed_offenses >= 1
    }

    /// Bestimmt die Sanktion für einen bestätigten Scam-/Takeover-Fall (KI oder bekannter Hash):
    /// - 2. bestätigter Verstoß -> Bann
    /// - AFK-/Schläfer-Account (< 5 Nachrichten UND < 15 min Voice) -> Bann
    /// - Aktives Community-Mitglied beim 1. Vorfall (oder unbekannte DB-Abfrage) -> Timeout
    pub const fn sanction_for_confirmed_scam(&self) -> ModerationAction {
        if self.is_repeat_offender() || !self.is_active_community_member() {
            ModerationAction::Ban
        } else {
            ModerationAction::Timeout
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionPolicyConfig {
    pub auto_execute_verified_confidence: f64,
    pub proposal_verified_confidence: f64,
    pub timeout_minutes: i64,
    pub behavior_proposal_timeout_minutes: i64,
}

impl Default for ActionPolicyConfig {
    fn default() -> Self {
        Self {
            auto_execute_verified_confidence: 0.85,
            proposal_verified_confidence: 0.60,
            timeout_minutes: 1440,
            behavior_proposal_timeout_minutes: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModerationAction {
    DeleteOnly,
    Timeout,
    Ban,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Ignore,
    AutoExecute {
        action: ModerationAction,
        timeout_minutes: i64,
    },
    Proposal {
        timeout_minutes: i64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecisionSource {
    Content,
    Behavior,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDecisionOutcome {
    pub decision: PolicyDecision,
    pub source: Option<PolicyDecisionSource>,
}

#[derive(Debug, Clone)]
pub struct ActionPolicy {
    config: ActionPolicyConfig,
}

impl ActionPolicy {
    pub fn new(config: ActionPolicyConfig) -> Self {
        Self { config }
    }

    pub fn config(&self) -> &ActionPolicyConfig {
        &self.config
    }

    pub fn decide(&self, verdict: &ModerationVerdict) -> PolicyDecision {
        self.decide_content(verdict)
    }

    pub fn decide_combined(
        &self,
        content: Option<&ModerationVerdict>,
        behavior: Option<&BehaviorSignal>,
    ) -> PolicyDecision {
        self.decide_combined_outcome(content, behavior).decision
    }

    pub fn decide_combined_outcome(
        &self,
        content: Option<&ModerationVerdict>,
        behavior: Option<&BehaviorSignal>,
    ) -> PolicyDecisionOutcome {
        let takeover_context = behavior
            .is_some_and(|signal| signal.trigger_type == BehaviorTriggerType::AccountTakeover);
        let content_decision = if takeover_context {
            PolicyDecision::Ignore
        } else {
            content
                .map(|verdict| self.decide_content(verdict))
                .unwrap_or(PolicyDecision::Ignore)
        };
        let behavior_decision = behavior
            .map(|signal| self.decide_behavior(signal, content))
            .unwrap_or(PolicyDecision::Ignore);

        choose_strongest_outcome(
            PolicyDecisionOutcome {
                source: decision_source(&content_decision, PolicyDecisionSource::Content),
                decision: content_decision,
            },
            PolicyDecisionOutcome {
                source: decision_source(&behavior_decision, PolicyDecisionSource::Behavior),
                decision: behavior_decision,
            },
        )
    }

    fn decide_content(&self, verdict: &ModerationVerdict) -> PolicyDecision {
        if !verdict.verification.confirmed
            || verdict.verification.confidence < self.config.proposal_verified_confidence
        {
            return PolicyDecision::Ignore;
        }

        if verdict.verification.category.is_high_damage()
            && verdict.verification.confidence >= self.config.auto_execute_verified_confidence
        {
            return PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: self.config.timeout_minutes,
            };
        }

        if !content_involves_high_damage(verdict) && !soft_content_is_actionable(verdict, self) {
            return PolicyDecision::Ignore;
        }

        PolicyDecision::Proposal {
            timeout_minutes: self.config.timeout_minutes,
        }
    }

    fn decide_behavior(
        &self,
        signal: &BehaviorSignal,
        content: Option<&ModerationVerdict>,
    ) -> PolicyDecision {
        let Some(verdict) = content else {
            return self.decide_behavior_without_ai(signal);
        };

        if verdict.ai_unavailable() {
            return self.decide_behavior_without_ai(signal);
        }

        if verdict.input_unanalysable() || verdict.verification_missing() {
            return self.review_without_sanction();
        }

        if signal.trigger_type == BehaviorTriggerType::AccountTakeover {
            let matching_high_damage = verdict.analysis.category.is_high_damage()
                && verdict.verification.category.is_high_damage()
                && verdict.analysis.category == verdict.verification.category;
            if !verdict.verification.confirmed
                || !matching_high_damage
                || verdict.analysis.confidence < self.config.proposal_verified_confidence
                || verdict.verification.confidence < self.config.proposal_verified_confidence
            {
                return PolicyDecision::Ignore;
            }
            if verdict.analysis.confidence < self.config.auto_execute_verified_confidence
                || verdict.verification.confidence < self.config.auto_execute_verified_confidence
            {
                return PolicyDecision::Proposal {
                    timeout_minutes: self.config.behavior_proposal_timeout_minutes,
                };
            }
            let action = match signal.action_hint {
                BehaviorActionHint::Ban => ModerationAction::Ban,
                BehaviorActionHint::Timeout | BehaviorActionHint::Proposal => {
                    ModerationAction::Timeout
                }
            };
            return PolicyDecision::AutoExecute {
                action,
                timeout_minutes: self.config.timeout_minutes,
            };
        }

        if !verdict.verification.confirmed
            || verdict.verification.confidence < self.config.proposal_verified_confidence
        {
            return PolicyDecision::Ignore;
        }

        if verdict.verification.category.is_high_damage()
            && verdict.verification.confidence >= self.config.auto_execute_verified_confidence
        {
            return PolicyDecision::AutoExecute {
                action: if signal.account_is_new {
                    ModerationAction::Ban
                } else {
                    ModerationAction::Timeout
                },
                timeout_minutes: self.config.timeout_minutes,
            };
        }

        PolicyDecision::Proposal {
            timeout_minutes: self.config.behavior_proposal_timeout_minutes,
        }
    }

    fn decide_behavior_without_ai(&self, signal: &BehaviorSignal) -> PolicyDecision {
        if signal.is_strong_takeover() {
            return PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: self.config.timeout_minutes,
            };
        }
        self.review_without_sanction()
    }

    fn review_without_sanction(&self) -> PolicyDecision {
        PolicyDecision::Proposal {
            timeout_minutes: self.config.behavior_proposal_timeout_minutes,
        }
    }

    /// Wendet die Community-Aktivitäts- und Wiederholungstäter-Regel auf eine bereits
    /// bestätigte (KI- oder Hash-geprüfte) `AutoExecute`-Entscheidung an.
    /// Ein reiner KI-Ausfall-Fallback (`allow_ban = false`) darf niemals zum Bann eskalieren.
    pub fn apply_member_trust(
        &self,
        decision: PolicyDecision,
        profile: &MemberTrustProfile,
        allow_ban: bool,
    ) -> PolicyDecision {
        match decision {
            PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout | ModerationAction::Ban,
                timeout_minutes,
            } => {
                if !allow_ban {
                    return PolicyDecision::AutoExecute {
                        action: ModerationAction::Timeout,
                        timeout_minutes,
                    };
                }
                if !profile.lookup_known {
                    return PolicyDecision::AutoExecute {
                        action: match decision {
                            PolicyDecision::AutoExecute { action, .. } => action,
                            _ => ModerationAction::Timeout,
                        },
                        timeout_minutes,
                    };
                }
                PolicyDecision::AutoExecute {
                    action: profile.sanction_for_confirmed_scam(),
                    timeout_minutes,
                }
            }
            other => other,
        }
    }
}

fn content_involves_high_damage(verdict: &ModerationVerdict) -> bool {
    verdict.analysis.category.is_high_damage() || verdict.verification.category.is_high_damage()
}

fn soft_content_is_actionable(verdict: &ModerationVerdict, policy: &ActionPolicy) -> bool {
    if !soft_moderation_category(&verdict.analysis.category)
        || !soft_moderation_category(&verdict.verification.category)
    {
        return false;
    }
    let threshold = policy
        .config
        .proposal_verified_confidence
        .max(SOFT_CONTENT_PROPOSAL_CONFIDENCE_FLOOR);
    verdict.analysis.confidence >= threshold && verdict.verification.confidence >= threshold
}

fn soft_moderation_category(category: &ModerationCategory) -> bool {
    matches!(
        category,
        ModerationCategory::Harassment | ModerationCategory::HateSpeech
    )
}

fn choose_strongest_outcome(
    left: PolicyDecisionOutcome,
    right: PolicyDecisionOutcome,
) -> PolicyDecisionOutcome {
    if decision_rank(&right.decision) > decision_rank(&left.decision) {
        right
    } else {
        left
    }
}

fn decision_source(
    decision: &PolicyDecision,
    source: PolicyDecisionSource,
) -> Option<PolicyDecisionSource> {
    if matches!(decision, PolicyDecision::Ignore) {
        None
    } else {
        Some(source)
    }
}

fn decision_rank(decision: &PolicyDecision) -> u8 {
    match decision {
        PolicyDecision::Ignore => 0,
        PolicyDecision::Proposal { .. } => 1,
        PolicyDecision::AutoExecute {
            action: ModerationAction::DeleteOnly,
            ..
        } => 2,
        PolicyDecision::AutoExecute {
            action: ModerationAction::Timeout,
            ..
        } => 3,
        PolicyDecision::AutoExecute {
            action: ModerationAction::Ban,
            ..
        } => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::behavior_detector::{BehaviorEvidence, BehaviorSeverity, BehaviorTriggerType};
    use crate::moderation_verdict::{
        parse_verification_decision, ContentAnalysis, ModerationCategory, ModerationVerdict,
        VerificationDecision,
    };

    fn verdict(category: ModerationCategory, verify_confidence: f64) -> ModerationVerdict {
        verdict_with_confidence(category, 0.91, verify_confidence)
    }

    fn verdict_with_confidence(
        category: ModerationCategory,
        analysis_confidence: f64,
        verify_confidence: f64,
    ) -> ModerationVerdict {
        ModerationVerdict {
            analysis: ContentAnalysis {
                category: category.clone(),
                confidence: analysis_confidence,
                reason: "Analyzer".to_string(),
                raw_json: "{}".to_string(),
            },
            verification: VerificationDecision {
                confirmed: true,
                category,
                confidence: verify_confidence,
                reason: "Verifier".to_string(),
                raw_json: "{}".to_string(),
            },
            trigger: "Text".to_string(),
        }
    }

    #[test]
    fn policy_auto_executes_only_high_damage_high_confidence() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());

        assert_eq!(
            policy.decide(&verdict(ModerationCategory::Scam, 0.86)),
            PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: 1440
            }
        );
        assert_eq!(
            policy.decide(&verdict(ModerationCategory::Csam, 0.85)),
            PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: 1440
            }
        );
        assert_eq!(
            policy.decide(&verdict(ModerationCategory::NsfwExplicit, 0.84)),
            PolicyDecision::Proposal {
                timeout_minutes: 1440
            }
        );
    }

    #[test]
    fn policy_proposes_non_high_damage_categories() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());

        assert_eq!(
            policy.decide(&verdict(ModerationCategory::Harassment, 0.99)),
            PolicyDecision::Proposal {
                timeout_minutes: 1440
            }
        );
    }

    #[test]
    fn policy_ignores_weak_soft_content_even_when_verifier_confirms() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());

        assert_eq!(
            policy.decide(&verdict_with_confidence(
                ModerationCategory::Harassment,
                0.55,
                0.78
            )),
            PolicyDecision::Ignore
        );
    }

    #[test]
    fn policy_ignores_unconfirmed_or_below_verify_threshold() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let mut case = verdict(ModerationCategory::Scam, 0.59);
        assert_eq!(policy.decide(&case), PolicyDecision::Ignore);

        case.verification.confirmed = false;
        case.verification.confidence = 0.99;
        assert_eq!(policy.decide(&case), PolicyDecision::Ignore);
    }

    #[test]
    fn verifier_without_explicit_category_cannot_auto_execute_suspected_high_damage() {
        let verification = parse_verification_decision(
            Some(r#"{"confirmed":true,"confidence":0.9,"reason":"Bestaetigt"}"#),
            ModerationCategory::Scam,
        );
        let case = ModerationVerdict {
            analysis: ContentAnalysis {
                category: ModerationCategory::Scam,
                confidence: 0.91,
                reason: "Analyzer".to_string(),
                raw_json: "{}".to_string(),
            },
            verification,
            trigger: "Text".to_string(),
        };

        assert_eq!(case.verification.category, ModerationCategory::Other);
        assert_eq!(
            ActionPolicy::new(ActionPolicyConfig::default()).decide(&case),
            PolicyDecision::Proposal {
                timeout_minutes: 1440
            }
        );
    }

    fn behavior_signal(
        trigger_type: BehaviorTriggerType,
        action_hint: BehaviorActionHint,
        account_is_new: bool,
    ) -> BehaviorSignal {
        BehaviorSignal {
            trigger_type,
            severity: if trigger_type == BehaviorTriggerType::AccountTakeover {
                BehaviorSeverity::Critical
            } else {
                BehaviorSeverity::Suspicious
            },
            action_hint,
            reason_code: format!("behavior:{}", trigger_type.as_label()),
            account_is_new,
            evidence: BehaviorEvidence {
                window_seconds: 30,
                channel_ids: vec![1, 2],
                message_ids: vec![10, 11],
                message_count: 2,
                attachment_count: 2,
                image_count: 2,
                keyword_hit: false,
                account_age_hours: 10,
                join_age_hours: Some(1),
                invite_code: None,
                image_urls: vec!["https://img/1.png".to_string()],
            },
            messages: Vec::new(),
        }
    }

    #[test]
    fn account_takeover_requires_ai_confirmed_high_damage_content() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let new_takeover = behavior_signal(
            BehaviorTriggerType::AccountTakeover,
            BehaviorActionHint::Ban,
            true,
        );
        let established_takeover = behavior_signal(
            BehaviorTriggerType::AccountTakeover,
            BehaviorActionHint::Timeout,
            false,
        );

        assert_eq!(
            policy.decide_combined(None, Some(&new_takeover)),
            policy.decide_combined(Some(&unavailable_verdict()), Some(&new_takeover))
        );

        let benign = verdict(ModerationCategory::Other, 0.95);
        assert_eq!(
            policy.decide_combined(Some(&benign), Some(&new_takeover)),
            PolicyDecision::Ignore
        );

        let mut analyzer_cleared = verdict(ModerationCategory::Scam, 0.99);
        analyzer_cleared.analysis.category = ModerationCategory::GameRelatedOk;
        analyzer_cleared.analysis.confidence = 0.99;
        analyzer_cleared.analysis.reason = "Normaler Gaming-Screenshot".to_string();
        assert_eq!(
            policy.decide_combined(Some(&analyzer_cleared), Some(&new_takeover)),
            PolicyDecision::Ignore
        );

        let scam = verdict(ModerationCategory::Scam, 0.90);
        assert_eq!(
            policy.decide_combined(Some(&scam), Some(&new_takeover)),
            PolicyDecision::AutoExecute {
                action: ModerationAction::Ban,
                timeout_minutes: 1440,
            }
        );
        assert_eq!(
            policy.decide_combined(Some(&scam), Some(&established_takeover)),
            PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: 1440,
            }
        );
    }

    fn unavailable_verdict() -> ModerationVerdict {
        let analysis = crate::moderation_verdict::parse_content_analysis(None);
        ModerationVerdict {
            verification: VerificationDecision::skipped_because_analysis_unavailable(&analysis),
            analysis,
            trigger: "account_takeover".to_string(),
        }
    }

    fn takeover_in_channels(channels: &[u64], account_is_new: bool) -> BehaviorSignal {
        let mut signal = behavior_signal(
            BehaviorTriggerType::AccountTakeover,
            if account_is_new {
                BehaviorActionHint::Ban
            } else {
                BehaviorActionHint::Timeout
            },
            account_is_new,
        );
        signal.messages = channels
            .iter()
            .enumerate()
            .map(
                |(index, channel_id)| crate::behavior_detector::RecentMessage {
                    channel_id: *channel_id,
                    message_id: 100 + index as u64,
                    created_at: 1_000 + index as i64,
                    content: String::new(),
                    attachment_count: 4,
                    image_count: 4,
                    image_urls: vec![format!("https://img/{index}.png")],
                },
            )
            .collect();
        signal
    }

    #[test]
    fn unavailable_ai_lets_a_strong_takeover_heuristic_time_out_but_never_ban() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let unavailable = unavailable_verdict();
        for account_is_new in [false, true] {
            assert_eq!(
                policy.decide_combined(
                    Some(&unavailable),
                    Some(&takeover_in_channels(&[1, 2, 3], account_is_new))
                ),
                PolicyDecision::AutoExecute {
                    action: ModerationAction::Timeout,
                    timeout_minutes: 1440,
                }
            );
        }
        assert_eq!(
            policy.decide_combined(
                Some(&unavailable),
                Some(&takeover_in_channels(&[1, 2], false))
            ),
            PolicyDecision::Proposal {
                timeout_minutes: 60
            }
        );
        let burst = behavior_signal(
            BehaviorTriggerType::BurstRate,
            BehaviorActionHint::Proposal,
            false,
        );
        assert_eq!(
            policy.decide_combined(Some(&unavailable), Some(&burst)),
            PolicyDecision::Proposal {
                timeout_minutes: 60
            }
        );
        let mut benign = verdict(ModerationCategory::GameRelatedOk, 0.95);
        benign.verification.confirmed = false;
        assert_eq!(
            policy.decide_combined(
                Some(&benign),
                Some(&takeover_in_channels(&[1, 2, 3], false))
            ),
            PolicyDecision::Ignore
        );
    }

    fn verifier_failed(category: ModerationCategory) -> ModerationVerdict {
        let mut failed = verdict_with_confidence(category, 0.9, 0.0);
        failed.verification = parse_verification_decision(None, failed.analysis.category.clone());
        failed
    }

    #[test]
    fn failed_verifier_sanctions_only_when_the_analyzer_saw_high_damage() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let strong = takeover_in_channels(&[1, 2, 3], false);
        let timeout = PolicyDecision::AutoExecute {
            action: ModerationAction::Timeout,
            timeout_minutes: 1440,
        };
        let review = PolicyDecision::Proposal {
            timeout_minutes: 60,
        };

        let scam = verifier_failed(ModerationCategory::Scam);
        assert!(scam.verification.is_unavailable());
        assert_eq!(policy.decide_combined(Some(&scam), Some(&strong)), timeout);

        let other = verifier_failed(ModerationCategory::Other);
        assert!(other.verification_missing());
        assert!(!other.ai_unavailable());
        assert_eq!(policy.decide_combined(Some(&other), Some(&strong)), review);

        let harmless = verifier_failed(ModerationCategory::GameRelatedOk);
        assert_eq!(
            policy.decide_combined(Some(&harmless), Some(&strong)),
            PolicyDecision::Ignore
        );

        assert_eq!(
            policy.decide_combined(Some(&unavailable_verdict()), Some(&strong)),
            timeout
        );
    }

    #[test]
    fn missing_ai_verdict_proposes_every_signal_including_a_keyword_hit() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let unavailable = unavailable_verdict();
        let other = verifier_failed(ModerationCategory::Other);
        for trigger in [
            BehaviorTriggerType::Keyword,
            BehaviorTriggerType::BurstRate,
            BehaviorTriggerType::ImageMultichannel,
            BehaviorTriggerType::YoungAccountBurst,
            BehaviorTriggerType::ForeignInvite,
        ] {
            let signal = behavior_signal(trigger, BehaviorActionHint::Proposal, false);
            for verdict in [Some(&unavailable), Some(&other), None] {
                assert_eq!(
                    policy.decide_combined(verdict, Some(&signal)),
                    PolicyDecision::Proposal {
                        timeout_minutes: 60
                    },
                    "{trigger:?}"
                );
            }
        }
    }

    #[test]
    fn content_behavior_combination_keeps_heaviest_action() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let content = verdict(ModerationCategory::Scam, 0.90);
        let weak_new_behavior = behavior_signal(
            BehaviorTriggerType::YoungAccountBurst,
            BehaviorActionHint::Proposal,
            true,
        );

        assert_eq!(
            policy.decide_combined(Some(&content), Some(&weak_new_behavior)),
            PolicyDecision::AutoExecute {
                action: ModerationAction::Ban,
                timeout_minutes: 1440,
            }
        );

        let harassment = verdict(ModerationCategory::Harassment, 0.95);
        assert_eq!(
            policy.decide_combined(Some(&harassment), Some(&weak_new_behavior)),
            PolicyDecision::Proposal {
                timeout_minutes: 1440,
            }
        );
    }

    #[test]
    fn unanalysable_images_on_strong_takeover_propose_instead_of_sanctioning() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let analysis = ContentAnalysis::unanalysable_image_input(3);
        let unanalysable = ModerationVerdict {
            verification: VerificationDecision::skipped_because_input_unanalysable(&analysis),
            analysis,
            trigger: "[Bild ohne Text]".to_string(),
        };
        let strong_takeover = takeover_in_channels(&[10, 11, 12], false);
        assert!(unanalysable.input_unanalysable());
        assert!(!unanalysable.ai_unavailable());
        assert_eq!(
            policy.decide_combined(Some(&unanalysable), Some(&strong_takeover)),
            PolicyDecision::Proposal {
                timeout_minutes: 60,
            }
        );
    }

    #[test]
    fn member_trust_bans_afk_and_repeat_offenders_but_protects_first_time_active_members() {
        let policy = ActionPolicy::new(ActionPolicyConfig::default());
        let timeout = PolicyDecision::AutoExecute {
            action: ModerationAction::Timeout,
            timeout_minutes: 1440,
        };
        let ban = PolicyDecision::AutoExecute {
            action: ModerationAction::Ban,
            timeout_minutes: 1440,
        };

        // AFK sleeper account (0 messages, 0 voice) -> Ban even if policy started at Timeout.
        let afk = MemberTrustProfile::known(0, 0, 0);
        assert_eq!(
            policy.apply_member_trust(timeout.clone(), &afk, true),
            ban
        );
        // Below threshold (4 messages, 14m59s voice) -> still AFK -> Ban.
        let barely_inactive = MemberTrustProfile::known(4, 15 * 60 - 1, 0);
        assert_eq!(
            policy.apply_member_trust(timeout.clone(), &barely_inactive, true),
            ban
        );

        // Active member via text (5 messages), 1st offense -> Timeout (even if account was new).
        let active_text = MemberTrustProfile::known(5, 0, 0);
        assert_eq!(
            policy.apply_member_trust(ban.clone(), &active_text, true),
            timeout
        );
        // Active member via voice (15 min), 1st offense -> Timeout.
        let active_voice = MemberTrustProfile::known(0, 15 * 60, 0);
        assert_eq!(
            policy.apply_member_trust(ban.clone(), &active_voice, true),
            timeout
        );

        // Active member on 2nd confirmed offense -> Ban!
        let repeat_active = MemberTrustProfile::known(200, 36000, 1);
        assert_eq!(
            policy.apply_member_trust(timeout.clone(), &repeat_active, true),
            ban
        );

        // AI-outage fallback (allow_ban = false) NEVER bans even an AFK or repeat account.
        assert_eq!(
            policy.apply_member_trust(timeout.clone(), &afk, false),
            timeout
        );
        assert_eq!(
            policy.apply_member_trust(ban.clone(), &repeat_active, false),
            timeout
        );
    }
}
