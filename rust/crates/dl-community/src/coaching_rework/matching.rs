use chrono::NaiveDate;

const GAME_RANK_ORDER: [&str; 11] = [
    "initiate",
    "seeker",
    "acolyte",
    "sentinel",
    "mystic",
    "ritualist",
    "emissary",
    "oracle",
    "phantom",
    "ascendant",
    "eternus",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoachProfile {
    pub discord_id: u64,
    pub main_heroes: Vec<String>,
    pub wanted_heroes: Vec<String>,
    pub rank_min: Option<String>,
    pub rank_max: Option<String>,
    pub coach_experience: Option<String>,
    pub time_keys: Vec<String>,
    pub vacation_from: Option<NaiveDate>,
    pub vacation_until: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestFacts {
    pub hero: Option<String>,
    pub rank: String,
    pub preferred_coach: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipientKind {
    Suggestion,
    Wish,
}

impl RecipientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RecipientKind::Suggestion => "suggestion",
            RecipientKind::Wish => "wish",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchReason {
    Hero,
    Rank,
    HeroRank,
    EmptyProfile,
    Wish,
    NoMatch,
}

impl MatchReason {
    pub fn as_str(self) -> &'static str {
        match self {
            MatchReason::Hero => "hero",
            MatchReason::Rank => "rank",
            MatchReason::HeroRank => "hero_rank",
            MatchReason::EmptyProfile => "empty_profile",
            MatchReason::Wish => "wish",
            MatchReason::NoMatch => "no_match",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipient {
    pub discord_id: u64,
    pub kind: RecipientKind,
    pub reason: MatchReason,
}

fn is_set(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
}

pub fn rank_index(rank: &str) -> Option<usize> {
    let rank = rank.trim().to_lowercase();
    GAME_RANK_ORDER
        .iter()
        .position(|name| rank == *name || rank.starts_with(&format!("{name} ")))
}

pub fn on_vacation(profile: &CoachProfile, today: NaiveDate) -> bool {
    match profile.vacation_until {
        None => false,
        Some(until) => today <= until && profile.vacation_from.is_none_or(|from| from <= today),
    }
}

pub fn profile_complete(profile: &CoachProfile) -> bool {
    has_heroes(profile)
        && is_set(&profile.rank_min)
        && is_set(&profile.rank_max)
        && is_set(&profile.coach_experience)
        && !profile.time_keys.is_empty()
}

fn has_heroes(profile: &CoachProfile) -> bool {
    !profile.main_heroes.is_empty() || !profile.wanted_heroes.is_empty()
}

fn has_range(profile: &CoachProfile) -> bool {
    is_set(&profile.rank_min) || is_set(&profile.rank_max)
}

fn hero_matches(profile: &CoachProfile, hero: Option<&str>) -> bool {
    let Some(hero) = hero.map(str::trim).filter(|hero| !hero.is_empty()) else {
        return true;
    };
    profile
        .main_heroes
        .iter()
        .chain(profile.wanted_heroes.iter())
        .any(|candidate| candidate.trim().eq_ignore_ascii_case(hero))
}

fn rank_matches(profile: &CoachProfile, rank: &str) -> bool {
    let Some(rank) = rank_index(rank) else {
        return true;
    };
    let bound = |value: &Option<String>| value.as_deref().and_then(rank_index);
    bound(&profile.rank_min).is_none_or(|min| rank >= min)
        && bound(&profile.rank_max).is_none_or(|max| rank <= max)
}

fn profile_reason(profile: &CoachProfile, request: &RequestFacts) -> Option<MatchReason> {
    let hero_ok = || hero_matches(profile, request.hero.as_deref());
    let rank_ok = || rank_matches(profile, &request.rank);
    match (has_heroes(profile), has_range(profile)) {
        (false, false) => Some(MatchReason::EmptyProfile),
        (true, true) => (hero_ok() && rank_ok()).then_some(MatchReason::HeroRank),
        (true, false) => hero_ok().then_some(MatchReason::Hero),
        (false, true) => rank_ok().then_some(MatchReason::Rank),
    }
}

pub fn select_suggestions(
    request: &RequestFacts,
    coaches: &[CoachProfile],
    today_berlin: NaiveDate,
    owner_id: u64,
) -> Vec<Recipient> {
    let mut eligible: Vec<&CoachProfile> = coaches
        .iter()
        .filter(|coach| coach.discord_id != owner_id && !on_vacation(coach, today_berlin))
        .collect();
    eligible.sort_by_key(|coach| coach.discord_id);
    eligible.dedup_by_key(|coach| coach.discord_id);

    let reasons: Vec<(u64, Option<MatchReason>)> = eligible
        .iter()
        .map(|coach| (coach.discord_id, profile_reason(coach, request)))
        .collect();
    let any_profile_match = reasons
        .iter()
        .any(|(_, reason)| reason.is_some_and(|reason| reason != MatchReason::EmptyProfile));

    let wish = request
        .preferred_coach
        .filter(|wish| eligible.iter().any(|coach| coach.discord_id == *wish));
    let mut recipients: Vec<Recipient> = wish
        .map(|discord_id| Recipient {
            discord_id,
            kind: RecipientKind::Wish,
            reason: MatchReason::Wish,
        })
        .into_iter()
        .collect();
    recipients.extend(
        reasons
            .into_iter()
            .filter(|(discord_id, _)| Some(*discord_id) != wish)
            .filter_map(|(discord_id, reason)| {
                let reason = match reason {
                    Some(reason) => reason,
                    None if !any_profile_match => MatchReason::NoMatch,
                    None => return None,
                };
                Some(Recipient {
                    discord_id,
                    kind: RecipientKind::Suggestion,
                    reason,
                })
            }),
    );
    recipients
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: u64 = 662995601738170389;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 3).unwrap_or_default()
    }

    fn date(day: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(2026, 12, day)
    }

    fn empty(id: u64) -> CoachProfile {
        CoachProfile {
            discord_id: id,
            ..CoachProfile::default()
        }
    }

    fn filled(id: u64, heroes: &[&str], min: Option<&str>, max: Option<&str>) -> CoachProfile {
        CoachProfile {
            discord_id: id,
            main_heroes: heroes.iter().map(|hero| hero.to_string()).collect(),
            rank_min: min.map(str::to_string),
            rank_max: max.map(str::to_string),
            ..CoachProfile::default()
        }
    }

    fn request(hero: Option<&str>, rank: &str) -> RequestFacts {
        RequestFacts {
            hero: hero.map(str::to_string),
            rank: rank.to_string(),
            preferred_coach: None,
        }
    }

    fn ids(recipients: &[Recipient]) -> Vec<u64> {
        recipients.iter().map(|r| r.discord_id).collect()
    }

    #[test]
    fn nine_empty_profiles_all_get_it_and_vacation_coach_gets_nothing() {
        let mut coaches: Vec<CoachProfile> = (1..=9).map(empty).collect();
        let mut away = empty(10);
        away.vacation_from = date(1);
        away.vacation_until = date(3);
        coaches.push(away);
        coaches.push(empty(OWNER));
        let result = select_suggestions(&request(Some("Haze"), "Oracle"), &coaches, today(), OWNER);
        assert_eq!(ids(&result), (1..=9).collect::<Vec<_>>());
        assert!(result
            .iter()
            .all(|r| r.kind == RecipientKind::Suggestion && r.reason == MatchReason::EmptyProfile));
    }

    #[test]
    fn filled_profiles_only_matching_plus_empty() {
        let coaches = vec![
            filled(1, &["haze"], Some("Emissary"), Some("Phantom")),
            filled(2, &["Vindicta"], Some("Emissary"), Some("Phantom")),
            filled(3, &["Haze"], Some("Initiate"), Some("Seeker")),
            filled(4, &["Haze"], None, None),
            filled(5, &[], Some("Oracle"), None),
            filled(6, &[], None, Some("Ritualist")),
            empty(7),
        ];
        let result =
            select_suggestions(&request(Some("Haze"), "Oracle 3"), &coaches, today(), OWNER);
        let reasons: Vec<(u64, MatchReason)> =
            result.iter().map(|r| (r.discord_id, r.reason)).collect();
        assert_eq!(
            reasons,
            vec![
                (1, MatchReason::HeroRank),
                (4, MatchReason::Hero),
                (5, MatchReason::Rank),
                (7, MatchReason::EmptyProfile),
            ]
        );
    }

    #[test]
    fn request_without_hero_ignores_hero_criterion() {
        let coaches = vec![
            filled(1, &["Vindicta"], Some("Oracle"), Some("Eternus")),
            filled(2, &["Vindicta"], Some("Initiate"), Some("Seeker")),
        ];
        let result = select_suggestions(&request(None, "Phantom"), &coaches, today(), OWNER);
        assert_eq!(ids(&result), vec![1]);
    }

    #[test]
    fn no_match_sends_to_everyone_not_excluded() {
        let mut away = filled(4, &["Haze"], None, None);
        away.vacation_until = date(5);
        let coaches = vec![
            filled(2, &["Vindicta"], None, None),
            empty(3),
            filled(1, &[], Some("Initiate"), Some("Seeker")),
            away,
        ];
        let result =
            select_suggestions(&request(Some("Haze"), "Eternus"), &coaches, today(), OWNER);
        let reasons: Vec<(u64, MatchReason)> =
            result.iter().map(|r| (r.discord_id, r.reason)).collect();
        assert_eq!(
            reasons,
            vec![
                (1, MatchReason::NoMatch),
                (2, MatchReason::NoMatch),
                (3, MatchReason::EmptyProfile),
            ]
        );
    }

    #[test]
    fn wish_coach_gets_exactly_one_wish_entry() {
        let coaches = vec![empty(1), filled(2, &["Haze"], None, None), empty(3)];
        let mut facts = request(Some("Haze"), "Oracle");
        facts.preferred_coach = Some(2);
        let result = select_suggestions(&facts, &coaches, today(), OWNER);
        assert_eq!(
            result[0],
            Recipient {
                discord_id: 2,
                kind: RecipientKind::Wish,
                reason: MatchReason::Wish
            }
        );
        assert_eq!(result.iter().filter(|r| r.discord_id == 2).count(), 1);
        assert_eq!(ids(&result), vec![2, 1, 3]);
    }

    #[test]
    fn wish_coach_on_vacation_gets_nothing() {
        let mut wish = empty(2);
        wish.vacation_from = date(3);
        wish.vacation_until = date(3);
        let mut facts = request(Some("Haze"), "Oracle");
        facts.preferred_coach = Some(2);
        let result = select_suggestions(&facts, &[empty(1), wish], today(), OWNER);
        assert_eq!(ids(&result), vec![1]);
    }

    #[test]
    fn vacation_bounds_are_inclusive_and_open_until_means_none() {
        let mut coach = empty(1);
        coach.vacation_from = date(3);
        coach.vacation_until = None;
        assert!(!on_vacation(&coach, today()));
        coach.vacation_until = date(3);
        assert!(on_vacation(&coach, today()));
        coach.vacation_from = date(4);
        assert!(!on_vacation(&coach, today()));
        coach.vacation_from = None;
        coach.vacation_until = date(2);
        assert!(!on_vacation(&coach, today()));
    }

    #[test]
    fn rank_order_follows_the_game() {
        let ladder = [
            "Initiate",
            "Seeker",
            "Acolyte",
            "Sentinel",
            "Mystic",
            "Ritualist",
            "Emissary",
            "Oracle",
            "Phantom",
            "Ascendant",
            "Eternus",
        ];
        for (position, rank) in ladder.iter().enumerate() {
            assert_eq!(rank_index(rank), Some(position), "{rank}");
        }
        assert_eq!(rank_index("eternus 6"), Some(10));
        assert_eq!(rank_index("Archon"), None);
        let coach = filled(1, &[], Some("Seeker"), Some("Acolyte"));
        assert!(rank_matches(&coach, "Seeker 3"));
        assert!(rank_matches(&coach, "Acolyte"));
        assert!(!rank_matches(&coach, "Sentinel"));
    }

    #[test]
    fn profile_complete_per_contract() {
        let mut profile = filled(1, &[], Some("Seeker"), Some("Oracle"));
        profile.wanted_heroes = vec!["Haze".to_string()];
        profile.coach_experience = Some("einige".to_string());
        assert!(!profile_complete(&profile));
        profile.time_keys = vec!["flexibel".to_string()];
        assert!(profile_complete(&profile));
        profile.rank_max = None;
        assert!(!profile_complete(&profile));
    }
}
