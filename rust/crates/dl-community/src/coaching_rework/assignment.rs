use rand::seq::SliceRandom;
use rand::Rng;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Candidate {
    pub discord_id: u64,
    pub running_coachings: u32,
    pub on_vacation: bool,
    pub no_time_for_request: bool,
    pub already_tried_this_cycle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Next {
    Coach(u64),
    Owner,
    Done,
}

fn available(candidate: &Candidate, owner_id: u64) -> bool {
    candidate.discord_id != owner_id
        && !candidate.on_vacation
        && !candidate.no_time_for_request
        && !candidate.already_tried_this_cycle
}

pub fn next_assignee<R: Rng + ?Sized>(
    candidates: &[Candidate],
    owner_id: u64,
    owner_tried: bool,
    rng: &mut R,
) -> Next {
    let open: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| available(candidate, owner_id))
        .collect();
    let Some(fewest) = open.iter().map(|c| c.running_coachings).min() else {
        return if owner_tried { Next::Done } else { Next::Owner };
    };
    let mut tied: Vec<u64> = open
        .iter()
        .filter(|candidate| candidate.running_coachings == fewest)
        .map(|candidate| candidate.discord_id)
        .collect();
    tied.sort_unstable();
    tied.dedup();
    tied.choose(rng).map_or(Next::Done, |id| Next::Coach(*id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    const OWNER: u64 = 662995601738170389;

    fn candidate(id: u64, running: u32) -> Candidate {
        Candidate {
            discord_id: id,
            running_coachings: running,
            ..Candidate::default()
        }
    }

    #[test]
    fn fewest_running_first_and_skips_excluded() {
        let mut away = candidate(1, 0);
        away.on_vacation = true;
        let mut busy_free = candidate(2, 0);
        busy_free.no_time_for_request = true;
        let mut tried = candidate(3, 0);
        tried.already_tried_this_cycle = true;
        let candidates = [
            away,
            busy_free,
            tried,
            candidate(OWNER, 0),
            candidate(4, 2),
            candidate(5, 1),
        ];
        let mut rng = StdRng::seed_from_u64(7);
        assert_eq!(
            next_assignee(&candidates, OWNER, false, &mut rng),
            Next::Coach(5)
        );
    }

    #[test]
    fn tie_is_random_among_fewest() {
        let candidates = [candidate(1, 1), candidate(2, 1), candidate(3, 3)];
        let mut seen = std::collections::BTreeSet::new();
        for seed in 0..64 {
            let mut rng = StdRng::seed_from_u64(seed);
            seen.insert(next_assignee(&candidates, OWNER, false, &mut rng));
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            vec![Next::Coach(1), Next::Coach(2)]
        );
    }

    #[test]
    fn chain_walks_every_coach_then_owner_once_then_done() {
        let mut candidates = vec![candidate(1, 0), candidate(2, 1), candidate(3, 2)];
        let mut rng = StdRng::seed_from_u64(1);
        let mut order = Vec::new();
        let mut owner_tried = false;
        loop {
            match next_assignee(&candidates, OWNER, owner_tried, &mut rng) {
                Next::Coach(id) => {
                    order.push(Next::Coach(id));
                    for c in candidates.iter_mut().filter(|c| c.discord_id == id) {
                        c.already_tried_this_cycle = true;
                    }
                }
                Next::Owner => {
                    order.push(Next::Owner);
                    owner_tried = true;
                }
                Next::Done => {
                    order.push(Next::Done);
                    break;
                }
            }
        }
        assert_eq!(
            order,
            vec![
                Next::Coach(1),
                Next::Coach(2),
                Next::Coach(3),
                Next::Owner,
                Next::Done
            ]
        );
    }
}
