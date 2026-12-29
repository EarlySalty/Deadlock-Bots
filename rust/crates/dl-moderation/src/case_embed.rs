use serde_json::{json, Value};

use crate::action_policy::{ModerationAction, PolicyDecision};
use crate::behavior_detector::BehaviorSignal;
use crate::case_facts::CaseFacts;
use crate::moderation_verdict::ModerationVerdict;

const DISCORD_FIELD_LIMIT: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseCardOutcome {
    Executed,
    BanActiveDeleteIncomplete,
    TimeoutActiveDeleteIncomplete,
    Failed,
    Uncertain,
    Shadow,
    Proposal,
    Observed,
}

impl CaseCardOutcome {
    pub fn from_policy_decision(decision: &PolicyDecision) -> Self {
        match decision {
            PolicyDecision::AutoExecute { .. } => Self::Executed,
            PolicyDecision::Proposal { .. } => Self::Proposal,
            PolicyDecision::Ignore => Self::Observed,
        }
    }

    pub fn from_auto_execute(action: ModerationAction, facts: CaseFacts) -> Self {
        if facts.ban.is_done() {
            return if facts.messages.is_done() {
                Self::Executed
            } else {
                Self::BanActiveDeleteIncomplete
            };
        }
        if facts.timeout.is_done() {
            return if facts.messages.is_done() {
                Self::Executed
            } else {
                Self::TimeoutActiveDeleteIncomplete
            };
        }
        match action {
            ModerationAction::DeleteOnly => {
                if facts.messages.is_done() {
                    Self::Executed
                } else if facts.messages.is_uncertain_like() {
                    Self::Uncertain
                } else {
                    Self::Failed
                }
            }
            ModerationAction::Timeout | ModerationAction::Ban => {
                if facts.ban.is_uncertain_like() || facts.timeout.is_uncertain_like() {
                    Self::Uncertain
                } else {
                    Self::Failed
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseButtonSet {
    None,
    Proposal,
    UndoTimeout,
    UndoBan,
    UndoBoth,
    UncertainTimeout,
    UncertainBan,
    UncertainBoth,
}

impl CaseButtonSet {
    pub fn from_policy_decision(decision: &PolicyDecision) -> Self {
        match decision {
            PolicyDecision::AutoExecute { action, .. } => match action {
                ModerationAction::DeleteOnly => Self::None,
                ModerationAction::Timeout => Self::UndoTimeout,
                ModerationAction::Ban => Self::UndoBan,
            },
            PolicyDecision::Proposal { .. } => Self::Proposal,
            PolicyDecision::Ignore => Self::None,
        }
    }

    pub fn for_auto_execute(action: ModerationAction, facts: CaseFacts) -> Self {
        let sanction_confirmed = facts.ban.is_done() || facts.timeout.is_done();
        let allow_proposal = !matches!(action, ModerationAction::DeleteOnly) && !sanction_confirmed;
        Self::from_facts(facts, allow_proposal)
    }

    pub fn from_facts(facts: CaseFacts, allow_proposal: bool) -> Self {
        match (
            allow_proposal,
            facts.timeout_may_stand(),
            facts.ban_may_stand(),
        ) {
            (false, false, false) => Self::None,
            (false, true, false) => Self::UndoTimeout,
            (false, false, true) => Self::UndoBan,
            (false, true, true) => Self::UndoBoth,
            (true, false, false) => Self::Proposal,
            (true, true, false) => Self::UncertainTimeout,
            (true, false, true) => Self::UncertainBan,
            (true, true, true) => Self::UncertainBoth,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompactCaseEmbedInput {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub user_tag: String,
    pub verdict: ModerationVerdict,
    pub behavior_signal: Option<BehaviorSignal>,
    pub policy_decision: PolicyDecision,
    pub card_outcome: CaseCardOutcome,
    pub executed_actions: Vec<String>,
    pub mirrored_image_count: usize,
    pub failed_image_count: usize,
}

pub fn build_compact_case_embed(input: &CompactCaseEmbedInput) -> Value {
    let mut fields = vec![
        json!({
            "name": "Nutzer",
            "value": format!("<@{}> (`{}`)", input.user_id, truncate_chars(&input.user_tag, 80)),
            "inline": false,
        }),
        json!({
            "name": "Kanal",
            "value": format!("<#{}> · [zur Nachricht]({})", input.channel_id, case_jump_url(input.guild_id, input.channel_id, input.message_id)),
            "inline": false,
        }),
        json!({
            "name": "Kategorie",
            "value": effective_category_label(&input.verdict, input.behavior_signal.as_ref()),
            "inline": true,
        }),
        json!({
            "name": "Sicherheit",
            "value": format!(
                "Analyse {:.0}% · Verifikation {:.0}%",
                input.verdict.analysis.confidence * 100.0,
                input.verdict.verification.confidence * 100.0
            ),
            "inline": true,
        }),
        json!({
            "name": "Begründung",
            "value": truncate_chars(&input.verdict.verification.reason, DISCORD_FIELD_LIMIT),
            "inline": false,
        }),
        json!({
            "name": "Auslöser",
            "value": truncate_chars(&input.verdict.trigger, DISCORD_FIELD_LIMIT),
            "inline": false,
        }),
    ];
    if let Some(signal) = &input.behavior_signal {
        fields.push(json!({
            "name": "Verhaltensmuster",
            "value": signal.trigger_label(),
            "inline": true,
        }));
        fields.push(json!({
            "name": "Aktivität",
            "value": format!(
                "{} Nachrichten · {} Kanäle · {}s",
                signal.evidence.message_count,
                signal.evidence.channel_ids.len(),
                signal.evidence.window_seconds
            ),
            "inline": true,
        }));
        fields.push(json!({
            "name": "Signale",
            "value": truncate_chars(&behavior_signal_summary(signal), DISCORD_FIELD_LIMIT),
            "inline": false,
        }));
    }
    if input.mirrored_image_count > 0 || input.failed_image_count > 0 {
        let value = if input.mirrored_image_count == 0 {
            if input.failed_image_count == 1 {
                "Das Bild konnte nicht gespeichert werden.".to_string()
            } else {
                "Die Bilder konnten nicht gespeichert werden.".to_string()
            }
        } else if input.failed_image_count > 0 {
            let attempted = input.mirrored_image_count + input.failed_image_count;
            if input.failed_image_count == 1 {
                format!(
                    "{} von {} Bildern als Anhang gespiegelt (1 konnte nicht gespeichert werden).",
                    input.mirrored_image_count, attempted
                )
            } else {
                format!(
                    "{} von {} Bildern als Anhang gespiegelt ({} konnten nicht gespeichert werden).",
                    input.mirrored_image_count, attempted, input.failed_image_count
                )
            }
        } else {
            format!(
                "{} Bild(er) als Anhang gespiegelt",
                input.mirrored_image_count
            )
        };
        fields.push(json!({
            "name": "Bilder",
            "value": value,
            "inline": false,
        }));
    }
    if !input.executed_actions.is_empty() {
        fields.push(json!({
            "name": "Ausgeführt",
            "value": truncate_chars(&input.executed_actions.join("\n"), DISCORD_FIELD_LIMIT),
            "inline": false,
        }));
    }

    let (title, color) = match input.card_outcome {
        CaseCardOutcome::Executed => ("🚨 Automatisch vollzogen", 0xED4245),
        CaseCardOutcome::BanActiveDeleteIncomplete => (
            "⚠️ Bann aktiv, Nachricht nicht vollständig gelöscht: bitte prüfen",
            0xE67E22,
        ),
        CaseCardOutcome::TimeoutActiveDeleteIncomplete => (
            "⚠️ Timeout aktiv, Nachricht nicht vollständig gelöscht: bitte prüfen",
            0xE67E22,
        ),
        CaseCardOutcome::Failed => (
            "❌ Automatische Aktion fehlgeschlagen: bitte prüfen",
            0xE67E22,
        ),
        CaseCardOutcome::Uncertain => ("⚠️ Ausgang unklar: bitte prüfen", 0xFEE75C),
        CaseCardOutcome::Shadow => ("🧪 Shadow-Modus: nichts ausgeführt", 0x5865F2),
        CaseCardOutcome::Proposal => ("⚠️ Bitte prüfen", 0xFEE75C),
        CaseCardOutcome::Observed => ("ℹ️ Beobachtet", 0x5865F2),
    };

    json!({
        "title": title,
        "color": color,
        "fields": fields,
    })
}

pub fn build_case_components_for_buttons(case_id: &str, button_set: CaseButtonSet) -> Value {
    let buttons = match button_set {
        CaseButtonSet::None => Vec::new(),
        CaseButtonSet::UndoTimeout => vec![json!({
            "type": 2,
            "style": 3,
            "label": "Timeout aufheben",
            "custom_id": format!("aimod:untimeout:{case_id}"),
        })],
        CaseButtonSet::UndoBan => vec![json!({
            "type": 2,
            "style": 3,
            "label": "Entbannen",
            "custom_id": format!("aimod:unban:{case_id}"),
        })],
        CaseButtonSet::UndoBoth => vec![
            json!({
                "type": 2,
                "style": 3,
                "label": "Timeout aufheben",
                "custom_id": format!("aimod:untimeout:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 3,
                "label": "Entbannen",
                "custom_id": format!("aimod:unban:{case_id}"),
            }),
        ],
        CaseButtonSet::Proposal => vec![
            json!({
                "type": 2,
                "style": 3,
                "label": "Übernehmen",
                "custom_id": format!("aimod:accept:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 4,
                "label": "Bannen",
                "custom_id": format!("aimod:ban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 2,
                "label": "Verwerfen",
                "custom_id": format!("aimod:deny:{case_id}"),
            }),
        ],
        CaseButtonSet::UncertainTimeout => vec![
            json!({
                "type": 2,
                "style": 3,
                "label": "Übernehmen",
                "custom_id": format!("aimod:accept:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 4,
                "label": "Bannen",
                "custom_id": format!("aimod:ban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 3,
                "label": "Timeout aufheben",
                "custom_id": format!("aimod:untimeout:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 2,
                "label": "Verwerfen",
                "custom_id": format!("aimod:deny:{case_id}"),
            }),
        ],
        CaseButtonSet::UncertainBan => vec![
            json!({
                "type": 2,
                "style": 3,
                "label": "Übernehmen",
                "custom_id": format!("aimod:accept:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 4,
                "label": "Bannen",
                "custom_id": format!("aimod:ban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 3,
                "label": "Entbannen",
                "custom_id": format!("aimod:unban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 2,
                "label": "Verwerfen",
                "custom_id": format!("aimod:deny:{case_id}"),
            }),
        ],
        CaseButtonSet::UncertainBoth => vec![
            json!({
                "type": 2,
                "style": 3,
                "label": "Übernehmen",
                "custom_id": format!("aimod:accept:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 4,
                "label": "Bannen",
                "custom_id": format!("aimod:ban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 3,
                "label": "Timeout aufheben",
                "custom_id": format!("aimod:untimeout:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 3,
                "label": "Entbannen",
                "custom_id": format!("aimod:unban:{case_id}"),
            }),
            json!({
                "type": 2,
                "style": 2,
                "label": "Verwerfen",
                "custom_id": format!("aimod:deny:{case_id}"),
            }),
        ],
    };
    if buttons.is_empty() {
        return json!([]);
    }
    json!([{ "type": 1, "components": buttons }])
}

fn behavior_signal_summary(signal: &BehaviorSignal) -> String {
    let join_age = signal
        .evidence
        .join_age_hours
        .map(|hours| hours.to_string())
        .unwrap_or_else(|| "n/a".to_string());
    let invite = signal.evidence.invite_code.as_deref().unwrap_or("n/a");
    format!(
        "severity={} action_hint={} images={} attachments={} keyword={} account_age_h={} join_age_h={} invite={}",
        signal.severity.as_label(),
        signal.action_hint.as_label(),
        signal.evidence.image_count,
        signal.evidence.attachment_count,
        signal.evidence.keyword_hit,
        signal.evidence.account_age_hours,
        join_age,
        invite
    )
}

fn case_jump_url(guild_id: u64, channel_id: u64, message_id: u64) -> String {
    format!("https://discord.com/channels/{guild_id}/{channel_id}/{message_id}")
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

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    value.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action_policy::{ModerationAction, PolicyDecision};
    use crate::behavior_detector::{
        BehaviorActionHint, BehaviorEvidence, BehaviorSeverity, BehaviorSignal, BehaviorTriggerType,
    };
    use crate::moderation_verdict::{
        ContentAnalysis, ModerationCategory, ModerationVerdict, VerificationDecision,
    };

    #[test]
    fn compact_embed_has_no_visible_case_id_and_contains_core_fields() {
        let verdict = ModerationVerdict {
            analysis: ContentAnalysis {
                category: ModerationCategory::Scam,
                confidence: 0.66,
                reason: "Analysegrund".to_string(),
                raw_json: "{}".to_string(),
            },
            verification: VerificationDecision {
                confirmed: true,
                category: ModerationCategory::Scam,
                confidence: 0.88,
                reason: "Verifiergrund".to_string(),
                raw_json: "{}".to_string(),
            },
            trigger: "free crypto".to_string(),
        };
        let embed = build_compact_case_embed(&CompactCaseEmbedInput {
            guild_id: 1,
            channel_id: 2,
            message_id: 3,
            user_id: 4,
            user_tag: "Anna".to_string(),
            verdict,
            behavior_signal: None,
            policy_decision: PolicyDecision::AutoExecute {
                action: ModerationAction::Timeout,
                timeout_minutes: 1440,
            },
            card_outcome: CaseCardOutcome::Executed,
            executed_actions: vec!["delete:ok".to_string(), "timeout:ok".to_string()],
            mirrored_image_count: 0,
            failed_image_count: 0,
        });
        let serialized = embed.to_string();

        assert!(!serialized.contains("Case-ID"));
        assert!(serialized.contains("Kategorie"));
        assert!(serialized.contains("66%"));
        assert!(serialized.contains("88%"));
        assert!(serialized.contains("free crypto"));
    }

    #[test]
    fn components_keep_case_id_only_in_button_payload() {
        let components = build_case_components_for_buttons(
            "case-123",
            CaseButtonSet::from_facts(CaseFacts::default(), true),
        );
        let serialized = components.to_string();

        assert!(serialized.contains("aimod:accept:case-123"));
        assert!(serialized.contains("Übernehmen"));
    }

    #[test]
    fn compact_embed_renders_behavior_fields_without_visible_case_id() {
        let verdict = ModerationVerdict {
            analysis: ContentAnalysis {
                category: ModerationCategory::Other,
                confidence: 1.0,
                reason: "behavior:account_takeover".to_string(),
                raw_json: "{}".to_string(),
            },
            verification: VerificationDecision {
                confirmed: true,
                category: ModerationCategory::Other,
                confidence: 1.0,
                reason: "behavior:account_takeover".to_string(),
                raw_json: "{}".to_string(),
            },
            trigger: "account_takeover".to_string(),
        };
        let signal = BehaviorSignal {
            trigger_type: BehaviorTriggerType::AccountTakeover,
            severity: BehaviorSeverity::Critical,
            action_hint: BehaviorActionHint::Ban,
            reason_code: "behavior:account_takeover".to_string(),
            account_is_new: true,
            evidence: BehaviorEvidence {
                window_seconds: 30,
                channel_ids: vec![10, 11],
                message_ids: vec![100, 101],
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
        };

        let embed = build_compact_case_embed(&CompactCaseEmbedInput {
            guild_id: 1,
            channel_id: 10,
            message_id: 100,
            user_id: 4,
            user_tag: "Anna".to_string(),
            verdict,
            behavior_signal: Some(signal),
            policy_decision: PolicyDecision::AutoExecute {
                action: ModerationAction::Ban,
                timeout_minutes: 1440,
            },
            card_outcome: CaseCardOutcome::Executed,
            executed_actions: Vec::new(),
            mirrored_image_count: 1,
            failed_image_count: 0,
        });
        let serialized = embed.to_string();

        assert!(!serialized.contains("Case-ID"));
        assert!(serialized.contains("account_takeover"));
        assert!(serialized.contains("2 Nachrichten · 2 Kanäle · 30s"));
        assert!(serialized.contains("1 Bild"));
        assert!(!serialized.contains("https://img/1.png"));

        let components = build_case_components_for_buttons(
            "case-123",
            CaseButtonSet::from_facts(
                CaseFacts::new(
                    crate::case_facts::FactState::Done,
                    crate::case_facts::FactState::Done,
                    crate::case_facts::FactState::None,
                ),
                false,
            ),
        );
        assert!(components.to_string().contains("aimod:unban:case-123"));
    }

    #[test]
    fn compact_embed_reports_when_evidence_images_could_not_be_saved() {
        let verdict = ModerationVerdict {
            analysis: ContentAnalysis {
                category: ModerationCategory::Scam,
                confidence: 0.9,
                reason: "Scam-Bild".to_string(),
                raw_json: "{}".to_string(),
            },
            verification: VerificationDecision {
                confirmed: true,
                category: ModerationCategory::Scam,
                confidence: 0.95,
                reason: "Scam-Bild bestätigt".to_string(),
                raw_json: "{}".to_string(),
            },
            trigger: "image".to_string(),
        };
        let single_failed = build_compact_case_embed(&CompactCaseEmbedInput {
            guild_id: 1,
            channel_id: 2,
            message_id: 3,
            user_id: 4,
            user_tag: "Anna".to_string(),
            verdict: verdict.clone(),
            behavior_signal: None,
            policy_decision: PolicyDecision::Proposal {
                timeout_minutes: 60,
            },
            card_outcome: CaseCardOutcome::Proposal,
            executed_actions: Vec::new(),
            mirrored_image_count: 0,
            failed_image_count: 1,
        });
        assert!(single_failed
            .to_string()
            .contains("Das Bild konnte nicht gespeichert werden."));

        let partial = build_compact_case_embed(&CompactCaseEmbedInput {
            guild_id: 1,
            channel_id: 2,
            message_id: 3,
            user_id: 4,
            user_tag: "Anna".to_string(),
            verdict,
            behavior_signal: None,
            policy_decision: PolicyDecision::Proposal {
                timeout_minutes: 60,
            },
            card_outcome: CaseCardOutcome::Proposal,
            executed_actions: Vec::new(),
            mirrored_image_count: 1,
            failed_image_count: 2,
        });
        assert!(partial.to_string().contains(
            "1 von 3 Bildern als Anhang gespiegelt (2 konnten nicht gespeichert werden)."
        ));
    }

    #[test]
    fn compact_embed_titles_reflect_failed_uncertain_and_shadow_outcomes() {
        let verdict = ModerationVerdict {
            analysis: ContentAnalysis {
                category: ModerationCategory::Scam,
                confidence: 0.9,
                reason: "Scam".to_string(),
                raw_json: "{}".to_string(),
            },
            verification: VerificationDecision {
                confirmed: true,
                category: ModerationCategory::Scam,
                confidence: 0.95,
                reason: "Scam".to_string(),
                raw_json: "{}".to_string(),
            },
            trigger: "scam".to_string(),
        };
        let decision = PolicyDecision::AutoExecute {
            action: ModerationAction::Ban,
            timeout_minutes: 1440,
        };
        for (outcome, expected_title) in [
            (
                CaseCardOutcome::Failed,
                "❌ Automatische Aktion fehlgeschlagen: bitte prüfen",
            ),
            (
                CaseCardOutcome::Uncertain,
                "⚠️ Ausgang unklar: bitte prüfen",
            ),
            (
                CaseCardOutcome::Shadow,
                "🧪 Shadow-Modus: nichts ausgeführt",
            ),
            (CaseCardOutcome::Executed, "🚨 Automatisch vollzogen"),
        ] {
            let embed = build_compact_case_embed(&CompactCaseEmbedInput {
                guild_id: 1,
                channel_id: 2,
                message_id: 3,
                user_id: 4,
                user_tag: "Anna".to_string(),
                verdict: verdict.clone(),
                behavior_signal: None,
                policy_decision: decision.clone(),
                card_outcome: outcome,
                executed_actions: Vec::new(),
                mirrored_image_count: 0,
                failed_image_count: 0,
            });
            assert_eq!(embed["title"].as_str(), Some(expected_title));
        }
    }

    #[test]
    fn none_button_set_returns_empty_components_and_both_sets_stay_within_row_limit() {
        assert_eq!(
            build_case_components_for_buttons("case-empty", CaseButtonSet::None),
            json!([])
        );
        assert_eq!(
            build_case_components_for_buttons(
                "case-delete-only",
                CaseButtonSet::from_facts(
                    CaseFacts::new(
                        crate::case_facts::FactState::Done,
                        crate::case_facts::FactState::None,
                        crate::case_facts::FactState::None,
                    ),
                    false,
                ),
            ),
            json!([])
        );
        let uncertain_both =
            build_case_components_for_buttons("case-both", CaseButtonSet::UncertainBoth);
        let row = uncertain_both
            .as_array()
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("components"))
            .and_then(Value::as_array)
            .expect("single action row");
        assert_eq!(row.len(), 5);
        assert!(uncertain_both
            .to_string()
            .contains("aimod:untimeout:case-both"));
        assert!(uncertain_both.to_string().contains("aimod:unban:case-both"));

        let undo_both = build_case_components_for_buttons("case-undo", CaseButtonSet::UndoBoth);
        let undo_row = undo_both
            .as_array()
            .and_then(|rows| rows.first())
            .and_then(|row| row.get("components"))
            .and_then(Value::as_array)
            .expect("undo action row");
        assert_eq!(undo_row.len(), 2);
    }

    #[test]
    fn active_sanction_with_incomplete_delete_never_uses_failed_title() {
        use crate::case_facts::FactState;

        let ban_partial = CaseCardOutcome::from_auto_execute(
            ModerationAction::Ban,
            CaseFacts::new(FactState::Uncertain, FactState::Done, FactState::None),
        );
        assert_eq!(ban_partial, CaseCardOutcome::BanActiveDeleteIncomplete);

        let timeout_failed_del = CaseCardOutcome::from_auto_execute(
            ModerationAction::Timeout,
            CaseFacts::new(FactState::None, FactState::None, FactState::Done),
        );
        assert_eq!(
            timeout_failed_del,
            CaseCardOutcome::TimeoutActiveDeleteIncomplete
        );

        let refused_ban_partial_delete = CaseCardOutcome::from_auto_execute(
            ModerationAction::Ban,
            CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
        );
        assert_eq!(refused_ban_partial_delete, CaseCardOutcome::Failed);

        let refused_timeout_partial_delete = CaseCardOutcome::from_auto_execute(
            ModerationAction::Timeout,
            CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
        );
        assert_eq!(refused_timeout_partial_delete, CaseCardOutcome::Failed);

        let uncertain_ban_partial_delete = CaseCardOutcome::from_auto_execute(
            ModerationAction::Ban,
            CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
        );
        assert_eq!(uncertain_ban_partial_delete, CaseCardOutcome::Uncertain);
    }

    #[test]
    fn auto_execute_buttons_offer_a_proposal_only_for_open_sanctions() {
        let nothing_done = CaseFacts::default();
        assert_eq!(
            CaseButtonSet::for_auto_execute(ModerationAction::DeleteOnly, nothing_done),
            CaseButtonSet::None
        );
        assert_eq!(
            CaseButtonSet::for_auto_execute(ModerationAction::Timeout, nothing_done),
            CaseButtonSet::Proposal
        );
        assert_eq!(
            CaseButtonSet::for_auto_execute(ModerationAction::Ban, nothing_done),
            CaseButtonSet::Proposal
        );
    }
}
