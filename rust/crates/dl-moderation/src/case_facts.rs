use crate::action_policy::ModerationAction;
use crate::case_embed::CaseButtonSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FactState {
    #[default]
    None,
    Attempted,
    Uncertain,
    Done,
    Lifted,
}

impl FactState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Attempted => "attempted",
            Self::Uncertain => "uncertain",
            Self::Done => "done",
            Self::Lifted => "lifted",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "none" => Some(Self::None),
            "attempted" => Some(Self::Attempted),
            "uncertain" => Some(Self::Uncertain),
            "done" => Some(Self::Done),
            "lifted" => Some(Self::Lifted),
            _ => None,
        }
    }

    pub const fn may_stand(self) -> bool {
        matches!(self, Self::Attempted | Self::Uncertain | Self::Done)
    }

    pub const fn is_done(self) -> bool {
        matches!(self, Self::Done)
    }

    pub const fn is_uncertain_like(self) -> bool {
        matches!(self, Self::Attempted | Self::Uncertain)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaseFacts {
    pub messages: FactState,
    pub ban: FactState,
    pub timeout: FactState,
}

impl CaseFacts {
    pub const fn new(messages: FactState, ban: FactState, timeout: FactState) -> Self {
        Self {
            messages,
            ban,
            timeout,
        }
    }

    pub const fn ban_may_stand(self) -> bool {
        self.ban.may_stand()
    }

    pub const fn timeout_may_stand(self) -> bool {
        self.timeout.may_stand()
    }

    pub const fn any_sanction_may_stand(self) -> bool {
        self.ban_may_stand() || self.timeout_may_stand()
    }

    pub const fn any_sanction_done(self) -> bool {
        self.ban.is_done() || self.timeout.is_done()
    }

    pub const fn messages_untouched(self) -> bool {
        matches!(self.messages, FactState::None)
    }

    pub fn from_legacy_action(action: &str) -> Self {
        match action {
            "ignored"
            | "proposed"
            | "ragebait_escalated"
            | "denied"
            | "auto_execute_shadow"
            | "decision_unresolved" => Self::new(FactState::None, FactState::None, FactState::None),
            "auto_delete" | "auto_deleted" => {
                Self::new(FactState::Done, FactState::None, FactState::None)
            }
            "auto_timeout" | "accepted" => {
                Self::new(FactState::Done, FactState::None, FactState::Done)
            }
            "auto_ban" | "banned" => Self::new(FactState::Done, FactState::Done, FactState::None),
            "timeout_reversed" | "untimeout_pending_hash_revoke" => {
                Self::new(FactState::Done, FactState::None, FactState::Lifted)
            }
            "unbanned" | "unban_pending_hash_revoke" => {
                Self::new(FactState::Done, FactState::Lifted, FactState::None)
            }
            "auto_delete_uncertain" | "auto_delete_failed" => {
                Self::new(FactState::Uncertain, FactState::None, FactState::None)
            }
            "auto_timeout_failed"
            | "accept_failed"
            | "auto_timeout_uncertain"
            | "accept_timeout_uncertain"
            | "denied_timeout_uncertain" => {
                Self::new(FactState::Uncertain, FactState::None, FactState::Uncertain)
            }
            "auto_ban_failed"
            | "ban_failed"
            | "auto_ban_uncertain"
            | "ban_uncertain"
            | "denied_ban_uncertain" => {
                Self::new(FactState::Uncertain, FactState::Uncertain, FactState::None)
            }
            "denied_sanctions_uncertain" | "auto_execute" => Self::new(
                FactState::Uncertain,
                FactState::Uncertain,
                FactState::Uncertain,
            ),
            _ => Self::new(FactState::Uncertain, FactState::None, FactState::None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseFactEvent {
    AttemptDelete,
    DeleteConfirmed,
    DeletePartialOrUncertain,
    DeleteRefusedAll,
    AttemptTimeout,
    TimeoutConfirmed,
    TimeoutUncertain,
    TimeoutRefused,
    TimeoutLifted,
    AttemptBan,
    BanConfirmed,
    BanUncertain,
    BanRefused,
    BanLifted,
}

fn next_slot_attempt(current: FactState) -> FactState {
    match current {
        FactState::None | FactState::Lifted => FactState::Attempted,
        FactState::Attempted | FactState::Uncertain => FactState::Uncertain,
        FactState::Done => FactState::Done,
    }
}

fn next_slot_uncertain(current: FactState) -> FactState {
    match current {
        FactState::Done => FactState::Done,
        FactState::None | FactState::Attempted | FactState::Uncertain | FactState::Lifted => {
            FactState::Uncertain
        }
    }
}

fn next_slot_refused(current: FactState) -> FactState {
    match current {
        FactState::Attempted => FactState::None,
        other => other,
    }
}

pub fn next_facts(facts: CaseFacts, event: CaseFactEvent) -> CaseFacts {
    match event {
        CaseFactEvent::AttemptDelete => CaseFacts {
            messages: next_slot_attempt(facts.messages),
            ..facts
        },
        CaseFactEvent::DeleteConfirmed => CaseFacts {
            messages: FactState::Done,
            ..facts
        },
        CaseFactEvent::DeletePartialOrUncertain => CaseFacts {
            messages: next_slot_uncertain(facts.messages),
            ..facts
        },
        CaseFactEvent::DeleteRefusedAll => CaseFacts {
            messages: next_slot_refused(facts.messages),
            ..facts
        },
        CaseFactEvent::AttemptTimeout => CaseFacts {
            timeout: next_slot_attempt(facts.timeout),
            ..facts
        },
        CaseFactEvent::TimeoutConfirmed => CaseFacts {
            timeout: FactState::Done,
            ..facts
        },
        CaseFactEvent::TimeoutUncertain => CaseFacts {
            timeout: next_slot_uncertain(facts.timeout),
            ..facts
        },
        CaseFactEvent::TimeoutRefused => CaseFacts {
            timeout: next_slot_refused(facts.timeout),
            ..facts
        },
        CaseFactEvent::TimeoutLifted => CaseFacts {
            timeout: FactState::Lifted,
            ..facts
        },
        CaseFactEvent::AttemptBan => CaseFacts {
            ban: next_slot_attempt(facts.ban),
            ..facts
        },
        CaseFactEvent::BanConfirmed => CaseFacts {
            ban: FactState::Done,
            ..facts
        },
        CaseFactEvent::BanUncertain => CaseFacts {
            ban: next_slot_uncertain(facts.ban),
            ..facts
        },
        CaseFactEvent::BanRefused => CaseFacts {
            ban: next_slot_refused(facts.ban),
            ..facts
        },
        CaseFactEvent::BanLifted => CaseFacts {
            ban: FactState::Lifted,
            ..facts
        },
    }
}

pub fn auto_action_for_facts(action: ModerationAction, facts: CaseFacts) -> &'static str {
    match action {
        ModerationAction::DeleteOnly => {
            if facts.messages.is_done() {
                "auto_delete"
            } else if facts.messages.is_uncertain_like() {
                "auto_delete_uncertain"
            } else {
                "auto_delete_failed"
            }
        }
        ModerationAction::Timeout => {
            if facts.timeout.is_done() {
                "auto_timeout"
            } else if facts.timeout.is_uncertain_like() {
                "auto_timeout_uncertain"
            } else {
                "auto_timeout_failed"
            }
        }
        ModerationAction::Ban => {
            if facts.ban.is_done() {
                "auto_ban"
            } else if facts.ban.is_uncertain_like() {
                "auto_ban_uncertain"
            } else {
                "auto_ban_failed"
            }
        }
    }
}

pub fn is_dismissed_action(action: &str) -> bool {
    matches!(
        action,
        "denied"
            | "denied_ban_uncertain"
            | "denied_timeout_uncertain"
            | "denied_sanctions_uncertain"
    )
}

pub fn case_already_handled_for_proposal(action: &str, facts: CaseFacts) -> bool {
    facts.any_sanction_done()
        || is_dismissed_action(action)
        || matches!(
            action,
            "accepted"
                | "banned"
                | "auto_timeout"
                | "auto_ban"
                | "timeout_reversed"
                | "unbanned"
                | "untimeout_pending_hash_revoke"
                | "unban_pending_hash_revoke"
        )
}

fn case_is_closed(action: &str) -> bool {
    matches!(action, "timeout_reversed" | "unbanned" | "denied")
}

pub fn can_untimeout(action: &str, facts: CaseFacts) -> bool {
    action == "untimeout_pending_hash_revoke"
        || facts.timeout_may_stand()
        || (facts.timeout == FactState::Lifted && !case_is_closed(action))
}

pub fn can_unban(action: &str, facts: CaseFacts) -> bool {
    action == "unban_pending_hash_revoke"
        || facts.ban_may_stand()
        || (facts.ban == FactState::Lifted && !case_is_closed(action))
}

pub fn case_was_reversed(action: &str, facts: CaseFacts) -> bool {
    !facts.any_sanction_done()
        && (is_dismissed_action(action)
            || matches!(
                action,
                "timeout_reversed"
                    | "unbanned"
                    | "untimeout_pending_hash_revoke"
                    | "unban_pending_hash_revoke"
            )
            || matches!(facts.ban, FactState::Lifted)
            || matches!(facts.timeout, FactState::Lifted))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DenyPlan {
    pub target_action: &'static str,
    pub button_set: CaseButtonSet,
    pub reply: &'static str,
}

pub fn deny_plan(facts: CaseFacts) -> DenyPlan {
    let target_action = match (facts.ban_may_stand(), facts.timeout_may_stand()) {
        (true, true) => "denied_sanctions_uncertain",
        (true, false) => "denied_ban_uncertain",
        (false, true) => "denied_timeout_uncertain",
        (false, false) => "denied",
    };
    let button_set = CaseButtonSet::from_facts(facts, false);
    let reply = match (
        facts.messages_untouched(),
        facts.ban_may_stand(),
        facts.timeout_may_stand(),
    ) {
        (true, false, false) => "Verworfen: keine Aktion, Nachricht bleibt.",
        (false, false, false) => {
            "Verworfen: keine weitere Aktion. Bereits gelöschte Nachrichten bleiben entfernt."
        }
        (true, true, false) => "Verworfen: keine weitere Aktion, Nachricht bleibt. Ein Bann kann bei Discord noch aktiv sein. Über „Entbannen“ kannst du ihn weiter aufheben.",
        (false, true, false) => "Verworfen: keine weitere Aktion. Bereits gelöschte Nachrichten bleiben entfernt, und ein Bann kann bei Discord noch aktiv sein. Über „Entbannen“ kannst du ihn weiter aufheben.",
        (true, false, true) => "Verworfen: keine weitere Aktion, Nachricht bleibt. Ein Timeout kann bei Discord noch aktiv sein. Über „Timeout aufheben“ kannst du ihn weiter aufheben.",
        (false, false, true) => "Verworfen: keine weitere Aktion. Bereits gelöschte Nachrichten bleiben entfernt, und ein Timeout kann bei Discord noch aktiv sein. Über „Timeout aufheben“ kannst du ihn weiter aufheben.",
        (true, true, true) => "Verworfen: keine weitere Aktion, Nachricht bleibt. Ein Bann und ein Timeout können bei Discord noch aktiv sein. Über „Entbannen“ und „Timeout aufheben“ kannst du sie weiter aufheben.",
        (false, true, true) => "Verworfen: keine weitere Aktion. Bereits gelöschte Nachrichten bleiben entfernt, und ein Bann sowie ein Timeout können bei Discord noch aktiv sein. Über „Entbannen“ und „Timeout aufheben“ kannst du sie weiter aufheben.",
    };
    DenyPlan {
        target_action,
        button_set,
        reply,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiftRemainingPlan {
    pub next_action: &'static str,
    pub button_set: CaseButtonSet,
    pub remaining_note: &'static str,
}

pub fn remaining_after_timeout_lifted(
    current_action: &str,
    lifted_facts: CaseFacts,
) -> Option<LiftRemainingPlan> {
    if !lifted_facts.ban_may_stand() {
        return None;
    }
    let (next_action, allow_proposal) = if is_dismissed_action(current_action) {
        ("denied_ban_uncertain", false)
    } else if lifted_facts.ban.is_done() {
        let kept = if current_action == "auto_ban" {
            "auto_ban"
        } else {
            "banned"
        };
        (kept, false)
    } else {
        ("ban_uncertain", true)
    };
    let remaining_note = if lifted_facts.ban.is_done() {
        " Der Bann bleibt aktiv; „Entbannen“ bleibt verfügbar."
    } else {
        " Ein Bann kann bei Discord noch aktiv sein; „Entbannen“ bleibt verfügbar."
    };
    Some(LiftRemainingPlan {
        next_action,
        button_set: CaseButtonSet::from_facts(lifted_facts, allow_proposal),
        remaining_note,
    })
}

pub fn remaining_after_ban_lifted(
    current_action: &str,
    lifted_facts: CaseFacts,
) -> Option<LiftRemainingPlan> {
    if !lifted_facts.timeout_may_stand() {
        return None;
    }
    let (next_action, allow_proposal) = if is_dismissed_action(current_action) {
        ("denied_timeout_uncertain", false)
    } else if lifted_facts.timeout.is_done() {
        let kept = if current_action == "auto_timeout" {
            "auto_timeout"
        } else {
            "accepted"
        };
        (kept, false)
    } else {
        ("accept_timeout_uncertain", true)
    };
    let remaining_note = if lifted_facts.timeout.is_done() {
        " Der Timeout bleibt aktiv; „Timeout aufheben“ bleibt verfügbar."
    } else {
        " Ein Timeout kann bei Discord noch aktiv sein; „Timeout aufheben“ bleibt verfügbar."
    };
    Some(LiftRemainingPlan {
        next_action,
        button_set: CaseButtonSet::from_facts(lifted_facts, allow_proposal),
        remaining_note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifted_sanction_stays_retryable_until_the_case_is_closed() {
        let timeout_lifted = CaseFacts::new(FactState::Done, FactState::Done, FactState::Lifted);
        let ban_lifted = CaseFacts::new(FactState::Done, FactState::Lifted, FactState::Done);
        for action in [
            "banned",
            "auto_ban",
            "ban_uncertain",
            "denied_ban_uncertain",
        ] {
            assert!(can_untimeout(action, timeout_lifted), "{action}");
        }
        for action in ["accepted", "auto_timeout", "accept_timeout_uncertain"] {
            assert!(can_unban(action, ban_lifted), "{action}");
        }
        let all_lifted = CaseFacts::new(FactState::Done, FactState::Lifted, FactState::Lifted);
        for action in ["timeout_reversed", "unbanned", "denied"] {
            assert!(!can_untimeout(action, all_lifted), "{action}");
            assert!(!can_unban(action, all_lifted), "{action}");
        }
    }

    #[test]
    fn legacy_action_derivation_covers_all_production_and_code_states() {
        let cases = [
            (
                "ignored",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "proposed",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "ragebait_escalated",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "denied",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "auto_timeout",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
            ),
            (
                "auto_delete",
                CaseFacts::new(FactState::Done, FactState::None, FactState::None),
            ),
            (
                "auto_deleted",
                CaseFacts::new(FactState::Done, FactState::None, FactState::None),
            ),
            (
                "auto_ban",
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
            ),
            (
                "accepted",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
            ),
            (
                "banned",
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
            ),
            (
                "timeout_reversed",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Lifted),
            ),
            (
                "unbanned",
                CaseFacts::new(FactState::Done, FactState::Lifted, FactState::None),
            ),
            (
                "auto_ban_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "ban_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "denied_ban_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "auto_timeout_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "accept_timeout_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "denied_timeout_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "auto_delete_uncertain",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
            ),
            (
                "auto_delete_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
            ),
            (
                "auto_timeout_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "accept_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "auto_ban_failed",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "ban_failed",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "auto_execute",
                CaseFacts::new(
                    FactState::Uncertain,
                    FactState::Uncertain,
                    FactState::Uncertain,
                ),
            ),
            (
                "denied_sanctions_uncertain",
                CaseFacts::new(
                    FactState::Uncertain,
                    FactState::Uncertain,
                    FactState::Uncertain,
                ),
            ),
            (
                "decision_unresolved",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "untimeout_pending_hash_revoke",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Lifted),
            ),
            (
                "unban_pending_hash_revoke",
                CaseFacts::new(FactState::Done, FactState::Lifted, FactState::None),
            ),
            (
                "auto_execute_shadow",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
        ];
        for (action, expected) in cases {
            assert_eq!(
                CaseFacts::from_legacy_action(action),
                expected,
                "legacy action {action}"
            );
        }
    }

    #[test]
    fn next_facts_transition_table_and_axis_independence() {
        let all_states = [
            FactState::None,
            FactState::Attempted,
            FactState::Uncertain,
            FactState::Done,
            FactState::Lifted,
        ];
        for ban in all_states {
            for timeout in all_states {
                let start = CaseFacts::new(FactState::None, ban, timeout);
                for event in [
                    CaseFactEvent::AttemptDelete,
                    CaseFactEvent::DeleteConfirmed,
                    CaseFactEvent::DeletePartialOrUncertain,
                    CaseFactEvent::DeleteRefusedAll,
                ] {
                    let after = next_facts(start, event);
                    assert_eq!(after.ban, ban, "delete event {event:?} touched ban");
                    assert_eq!(
                        after.timeout, timeout,
                        "delete event {event:?} touched timeout"
                    );
                }
            }
        }
        for messages in all_states {
            for ban in all_states {
                let start = CaseFacts::new(messages, ban, FactState::None);
                for event in [
                    CaseFactEvent::AttemptTimeout,
                    CaseFactEvent::TimeoutConfirmed,
                    CaseFactEvent::TimeoutUncertain,
                    CaseFactEvent::TimeoutRefused,
                    CaseFactEvent::TimeoutLifted,
                ] {
                    let after = next_facts(start, event);
                    assert_eq!(
                        after.messages, messages,
                        "timeout event {event:?} touched messages"
                    );
                    assert_eq!(after.ban, ban, "timeout event {event:?} touched ban");
                }
            }
            for timeout in all_states {
                let start = CaseFacts::new(messages, FactState::None, timeout);
                for event in [
                    CaseFactEvent::AttemptBan,
                    CaseFactEvent::BanConfirmed,
                    CaseFactEvent::BanUncertain,
                    CaseFactEvent::BanRefused,
                    CaseFactEvent::BanLifted,
                ] {
                    let after = next_facts(start, event);
                    assert_eq!(
                        after.messages, messages,
                        "ban event {event:?} touched messages"
                    );
                    assert_eq!(
                        after.timeout, timeout,
                        "ban event {event:?} touched timeout"
                    );
                }
            }
        }

        let table = [
            (
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
                CaseFactEvent::AttemptBan,
                CaseFacts::new(FactState::None, FactState::Attempted, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Attempted, FactState::None),
                CaseFactEvent::BanRefused,
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Attempted, FactState::None),
                CaseFactEvent::AttemptBan,
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::None),
                CaseFactEvent::BanRefused,
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Done, FactState::None),
                CaseFactEvent::BanUncertain,
                CaseFacts::new(FactState::None, FactState::Done, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::None),
                CaseFactEvent::BanLifted,
                CaseFacts::new(FactState::None, FactState::Lifted, FactState::None),
            ),
            (
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::None),
                CaseFactEvent::TimeoutUncertain,
                CaseFacts::new(FactState::None, FactState::Uncertain, FactState::Uncertain),
            ),
            (
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
                CaseFactEvent::AttemptDelete,
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
            ),
            (
                CaseFacts::new(FactState::Attempted, FactState::None, FactState::None),
                CaseFactEvent::DeleteRefusedAll,
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
                CaseFactEvent::DeleteRefusedAll,
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
            ),
        ];
        for (before, event, expected) in table {
            assert_eq!(
                next_facts(before, event),
                expected,
                "transition {before:?} + {event:?}"
            );
        }
    }

    #[test]
    fn deny_plan_says_message_remains_only_when_messages_fact_is_none() {
        let all_states = [
            FactState::None,
            FactState::Attempted,
            FactState::Uncertain,
            FactState::Done,
            FactState::Lifted,
        ];
        for messages in all_states {
            for ban in all_states {
                for timeout in all_states {
                    let facts = CaseFacts::new(messages, ban, timeout);
                    let plan = deny_plan(facts);
                    assert_eq!(
                        plan.reply.contains("Nachricht bleibt"),
                        messages == FactState::None,
                        "facts={facts:?} reply={}",
                        plan.reply
                    );
                }
            }
        }
    }
}
