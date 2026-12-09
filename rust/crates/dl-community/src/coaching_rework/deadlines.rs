use chrono::{DateTime, Duration, Utc};

pub const ASSIGNMENT_AFTER_DAYS: i64 = 7;
pub const REMINDER_AFTER_DAYS: i64 = 14;
pub const HANDOFF_AFTER_DAYS: i64 = 21;
pub const SILENT_CLOSE_AFTER_DAYS: i64 = 30;
pub const RESPONSE_WINDOW_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestPhase {
    Open,
    Claimed,
    Other,
}

impl RequestPhase {
    pub fn from_status(status: Option<&str>) -> Self {
        match status {
            Some("analyzed") => RequestPhase::Open,
            Some("matched") => RequestPhase::Claimed,
            _ => RequestPhase::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenWindow {
    pub coach_discord_id: u64,
    pub respond_by: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadlineSnapshot {
    pub phase: RequestPhase,
    pub deadline_start_at: Option<DateTime<Utc>>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub first_claimed_at: Option<DateTime<Utc>>,
    pub reminder_14_sent_at: Option<DateTime<Utc>>,
    pub handoff_21_at: Option<DateTime<Utc>>,
    pub silent_closed_at: Option<DateTime<Utc>>,
    pub voice_started_at: Option<DateTime<Utc>>,
    pub cycle: i32,
    pub assignment_started: bool,
    pub open_window: Option<OpenWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    StartAssignment,
    AdvanceChain { expired_coach: u64 },
    Reminder14,
    StartHandoff21,
    SilentClose30,
}

fn day_reached(anchor: DateTime<Utc>, start: DateTime<Utc>, days: i64, now: DateTime<Utc>) -> bool {
    now >= anchor.max(start) + Duration::days(days)
}

fn expired_window(snapshot: &DeadlineSnapshot, now: DateTime<Utc>) -> Option<Action> {
    snapshot
        .open_window
        .filter(|window| window.respond_by <= now)
        .map(|window| Action::AdvanceChain {
            expired_coach: window.coach_discord_id,
        })
}

fn plan_open(snapshot: &DeadlineSnapshot, start: DateTime<Utc>, now: DateTime<Utc>) -> Vec<Action> {
    if snapshot.open_window.is_some() {
        return expired_window(snapshot, now).into_iter().collect();
    }
    if !snapshot.assignment_started && day_reached(start, start, ASSIGNMENT_AFTER_DAYS, now) {
        return vec![Action::StartAssignment];
    }
    Vec::new()
}

fn plan_claimed(
    snapshot: &DeadlineSnapshot,
    start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Vec<Action> {
    if snapshot.voice_started_at.is_some() {
        return Vec::new();
    }
    let claimed = snapshot.claimed_at.unwrap_or(start);
    let first_claimed = snapshot.first_claimed_at.unwrap_or(claimed);
    if day_reached(first_claimed, start, SILENT_CLOSE_AFTER_DAYS, now) {
        return vec![Action::SilentClose30];
    }
    let mut actions: Vec<Action> = expired_window(snapshot, now).into_iter().collect();
    if day_reached(claimed, start, HANDOFF_AFTER_DAYS, now) {
        if snapshot.handoff_21_at.is_none() {
            actions.push(Action::StartHandoff21);
        }
    } else if day_reached(claimed, start, REMINDER_AFTER_DAYS, now)
        && snapshot.reminder_14_sent_at.is_none()
    {
        actions.push(Action::Reminder14);
    }
    actions
}

pub fn plan(snapshot: &DeadlineSnapshot, now: DateTime<Utc>) -> Vec<Action> {
    let Some(start) = snapshot.deadline_start_at else {
        return Vec::new();
    };
    if snapshot.silent_closed_at.is_some() {
        return Vec::new();
    }
    match snapshot.phase {
        RequestPhase::Open => plan_open(snapshot, start, now),
        RequestPhase::Claimed => plan_claimed(snapshot, start, now),
        RequestPhase::Other => Vec::new(),
    }
}

pub fn respond_by(sent_at: DateTime<Utc>) -> DateTime<Utc> {
    sent_at + Duration::hours(RESPONSE_WINDOW_HOURS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn days_after(base: DateTime<Utc>, days: i64) -> DateTime<Utc> {
        base + Duration::days(days)
    }

    fn open(start: DateTime<Utc>) -> DeadlineSnapshot {
        DeadlineSnapshot {
            phase: RequestPhase::Open,
            deadline_start_at: Some(start),
            claimed_at: None,
            first_claimed_at: None,
            reminder_14_sent_at: None,
            handoff_21_at: None,
            silent_closed_at: None,
            voice_started_at: None,
            cycle: 0,
            assignment_started: false,
            open_window: None,
        }
    }

    fn claimed(start: DateTime<Utc>, claimed_at: DateTime<Utc>) -> DeadlineSnapshot {
        DeadlineSnapshot {
            phase: RequestPhase::Claimed,
            claimed_at: Some(claimed_at),
            first_claimed_at: Some(claimed_at),
            ..open(start)
        }
    }

    #[test]
    fn nothing_without_deadline_start() {
        let mut snapshot = open(at(1, 0));
        snapshot.deadline_start_at = None;
        assert!(plan(&snapshot, days_after(at(1, 0), 90)).is_empty());
        let mut legacy = claimed(at(1, 0), at(1, 0));
        legacy.deadline_start_at = None;
        assert!(plan(&legacy, days_after(at(1, 0), 90)).is_empty());
    }

    #[test]
    fn open_request_assigned_on_day_seven_once() {
        let start = at(1, 12);
        let snapshot = open(start);
        assert!(plan(&snapshot, days_after(start, 7) - Duration::seconds(1)).is_empty());
        assert_eq!(
            plan(&snapshot, days_after(start, 7)),
            vec![Action::StartAssignment]
        );
        let started = DeadlineSnapshot {
            assignment_started: true,
            ..snapshot
        };
        assert!(plan(&started, days_after(start, 8)).is_empty());
    }

    #[test]
    fn expired_window_advances_chain_and_open_window_waits() {
        let start = at(1, 12);
        let sent = days_after(start, 7);
        let mut snapshot = open(start);
        snapshot.assignment_started = true;
        snapshot.open_window = Some(OpenWindow {
            coach_discord_id: 42,
            respond_by: respond_by(sent),
        });
        assert!(plan(&snapshot, sent + Duration::hours(23)).is_empty());
        assert_eq!(
            plan(&snapshot, sent + Duration::hours(24)),
            vec![Action::AdvanceChain { expired_coach: 42 }]
        );
    }

    #[test]
    fn open_request_never_closes_even_at_day_sixty() {
        let start = at(1, 12);
        let mut snapshot = open(start);
        snapshot.assignment_started = true;
        let actions = plan(&snapshot, days_after(start, 60));
        assert!(actions.is_empty());
        let fresh = plan(&open(start), days_after(start, 60));
        assert_eq!(fresh, vec![Action::StartAssignment]);
    }

    #[test]
    fn claimed_without_voice_reminds_hands_off_and_closes() {
        let start = at(1, 12);
        let snapshot = claimed(start, start);
        assert!(plan(&snapshot, days_after(start, 13)).is_empty());
        assert_eq!(
            plan(&snapshot, days_after(start, 14)),
            vec![Action::Reminder14]
        );
        let reminded = DeadlineSnapshot {
            reminder_14_sent_at: Some(days_after(start, 14)),
            ..snapshot.clone()
        };
        assert!(plan(&reminded, days_after(start, 15)).is_empty());
        assert_eq!(
            plan(&reminded, days_after(start, 21)),
            vec![Action::StartHandoff21]
        );
        let handed = DeadlineSnapshot {
            handoff_21_at: Some(days_after(start, 21)),
            ..reminded
        };
        assert!(plan(&handed, days_after(start, 29)).is_empty());
        assert_eq!(
            plan(&handed, days_after(start, 30)),
            vec![Action::SilentClose30]
        );
        let closed = DeadlineSnapshot {
            silent_closed_at: Some(days_after(start, 30)),
            ..handed
        };
        assert!(plan(&closed, days_after(start, 31)).is_empty());
    }

    #[test]
    fn day_thirty_counts_from_first_claim_after_handoff() {
        let start = at(1, 12);
        let mut snapshot = claimed(start, days_after(start, 22));
        snapshot.first_claimed_at = Some(start);
        snapshot.reminder_14_sent_at = Some(days_after(start, 14));
        snapshot.handoff_21_at = Some(days_after(start, 21));
        assert_eq!(
            plan(&snapshot, days_after(start, 30)),
            vec![Action::SilentClose30]
        );
    }

    #[test]
    fn voice_together_stops_claimed_deadlines() {
        let start = at(1, 12);
        let mut snapshot = claimed(start, start);
        snapshot.voice_started_at = Some(days_after(start, 2));
        assert!(plan(&snapshot, days_after(start, 40)).is_empty());
    }

    #[test]
    fn legacy_claims_count_from_launch_time() {
        let launch = at(1, 12);
        let old_claim = launch - Duration::days(45);
        let mut snapshot = claimed(launch, old_claim);
        snapshot.first_claimed_at = Some(old_claim);
        assert!(plan(&snapshot, days_after(launch, 13)).is_empty());
        assert_eq!(
            plan(&snapshot, days_after(launch, 14)),
            vec![Action::Reminder14]
        );
        assert_eq!(
            plan(&snapshot, days_after(launch, 30)),
            vec![Action::SilentClose30]
        );
    }

    #[test]
    fn handoff_window_expiry_advances_during_claim() {
        let start = at(1, 12);
        let mut snapshot = claimed(start, start);
        snapshot.reminder_14_sent_at = Some(days_after(start, 14));
        snapshot.handoff_21_at = Some(days_after(start, 21));
        snapshot.open_window = Some(OpenWindow {
            coach_discord_id: 9,
            respond_by: respond_by(days_after(start, 21)),
        });
        assert_eq!(
            plan(&snapshot, days_after(start, 22)),
            vec![Action::AdvanceChain { expired_coach: 9 }]
        );
    }

    #[test]
    fn other_statuses_get_nothing() {
        let mut snapshot = open(at(1, 0));
        snapshot.phase = RequestPhase::from_status(Some("completed"));
        assert!(plan(&snapshot, days_after(at(1, 0), 40)).is_empty());
        assert_eq!(
            RequestPhase::from_status(Some("analyzed")),
            RequestPhase::Open
        );
        assert_eq!(
            RequestPhase::from_status(Some("matched")),
            RequestPhase::Claimed
        );
    }
}
