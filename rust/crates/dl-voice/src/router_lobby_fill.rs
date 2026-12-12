use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::Utc;
use sqlx::{PgPool, Row};

use crate::db::{i64_to_u64, u64_to_i64};
use crate::router::{has_voice_capacity, MAX_LANE_MEMBERS, NON_LANE_CHANNEL_IDS, STAGING_IDS};
use crate::voice_pair_guard;

pub const ROUTER_BREAKOUT_WINDOW: Duration = Duration::from_secs(300);
const ROUTER_BREAKOUT_MAX_ENTRIES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterLaneSnapshot {
    pub channel_id: u64,
    pub members: Vec<u64>,
    pub user_limit: Option<u64>,
    pub user_can_connect: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyCandidate {
    pub channel_id: u64,
    pub members: Vec<u64>,
    pub mode: String,
    pub owner_id: Option<u64>,
    pub user_limit: Option<u64>,
    pub user_can_connect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoPlayerAffinity {
    pub sessions_together: i32,
    pub total_minutes_together: i32,
    pub days_since_last_played: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobbyFillChoice {
    Affinity { lane_id: u64, score: i64 },
    Fill { lane_id: u64 },
    CreateNew,
}

impl LobbyFillChoice {
    pub fn move_reason(self) -> Option<&'static str> {
        match self {
            Self::Affinity { .. } => Some("affinity"),
            Self::Fill { .. } => Some("fill"),
            Self::CreateNew => None,
        }
    }

    pub fn lane_id(self) -> Option<u64> {
        match self {
            Self::Affinity { lane_id, .. } | Self::Fill { lane_id } => Some(lane_id),
            Self::CreateNew => None,
        }
    }
}

pub fn mode_lane_capacity(mode: &str) -> usize {
    match mode {
        "street_brawl" => 4,
        _ => MAX_LANE_MEMBERS,
    }
}

pub fn compute_member_affinity(co_player: Option<&CoPlayerAffinity>, rated_again: bool) -> i64 {
    let mut score = 0i64;
    if let Some(co) = co_player {
        if co.sessions_together > 0 || co.total_minutes_together > 0 {
            let sessions = i64::from(co.sessions_together.max(0)).min(200);
            let minutes_bonus = (i64::from(co.total_minutes_together.max(0)) / 15).min(200);
            let recency_bonus = match co.days_since_last_played {
                Some(days) if days <= 7 => 40,
                Some(days) if days <= 30 => 20,
                Some(days) if days <= 90 => 10,
                _ => 0,
            };
            score += sessions * 10 + minutes_bonus + recency_bonus;
        }
    }
    if rated_again {
        score += 100;
    }
    score
}

pub fn select_lobby_fill_target(
    user_id: u64,
    target_mode: &str,
    origin_channel_id: Option<u64>,
    candidates: &[LobbyCandidate],
    banned_by_owners: &HashSet<u64>,
    blocked_members: &HashSet<u64>,
    affinities: &HashMap<u64, i64>,
) -> LobbyFillChoice {
    let cap = mode_lane_capacity(target_mode);
    let pair_counterpart = voice_pair_guard::counterpart(user_id);

    let eligible: Vec<&LobbyCandidate> = candidates
        .iter()
        .filter(|candidate| {
            !STAGING_IDS.contains(&candidate.channel_id)
                && !NON_LANE_CHANNEL_IDS.contains(&candidate.channel_id)
                && Some(candidate.channel_id) != origin_channel_id
                && candidate.mode == target_mode
                && !candidate.members.is_empty()
                && !candidate.members.contains(&user_id)
                && candidate.members.len() < cap
                && has_voice_capacity(candidate.members.len(), candidate.user_limit)
                && candidate.user_can_connect
                && candidate
                    .owner_id
                    .is_none_or(|owner| !banned_by_owners.contains(&owner))
                && !candidate.members.iter().any(|member| {
                    blocked_members.contains(member) || Some(*member) == pair_counterpart
                })
        })
        .collect();

    if eligible.is_empty() {
        return LobbyFillChoice::CreateNew;
    }

    let best_affinity = eligible
        .iter()
        .filter_map(|candidate| {
            let score: i64 = candidate
                .members
                .iter()
                .map(|member| affinities.get(member).copied().unwrap_or(0))
                .sum();
            (score > 0).then_some((candidate, score))
        })
        .max_by_key(|(candidate, score)| {
            (
                *score,
                candidate.members.len(),
                Reverse(candidate.channel_id),
            )
        });

    if let Some((candidate, score)) = best_affinity {
        return LobbyFillChoice::Affinity {
            lane_id: candidate.channel_id,
            score,
        };
    }

    eligible
        .into_iter()
        .max_by_key(|candidate| (candidate.members.len(), Reverse(candidate.channel_id)))
        .map(|candidate| LobbyFillChoice::Fill {
            lane_id: candidate.channel_id,
        })
        .unwrap_or(LobbyFillChoice::CreateNew)
}

#[derive(Default)]
pub struct BreakoutTracker {
    entries: HashMap<u64, (u64, Instant)>,
}

impl BreakoutTracker {
    pub fn record(&mut self, user_id: u64, lane_id: u64, now: Instant) {
        self.prune(now);
        if self.entries.len() >= ROUTER_BREAKOUT_MAX_ENTRIES {
            if let Some(oldest_user) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(uid, _)| *uid)
            {
                self.entries.remove(&oldest_user);
            }
        }
        self.entries.insert(user_id, (lane_id, now));
    }

    pub fn is_active(&mut self, user_id: u64, now: Instant) -> bool {
        self.prune(now);
        self.entries.get(&user_id).is_some_and(|(_, moved_at)| {
            now.saturating_duration_since(*moved_at) <= ROUTER_BREAKOUT_WINDOW
        })
    }

    pub fn consume_if_active(&mut self, user_id: u64, now: Instant) -> Option<u64> {
        self.prune(now);
        let entry = self.entries.get(&user_id).copied()?;
        if now.saturating_duration_since(entry.1) <= ROUTER_BREAKOUT_WINDOW {
            self.entries.remove(&user_id);
            Some(entry.0)
        } else {
            self.entries.remove(&user_id);
            None
        }
    }

    pub fn clear(&mut self, user_id: u64) {
        self.entries.remove(&user_id);
    }

    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, (_, moved_at)| {
            now.saturating_duration_since(*moved_at) <= ROUTER_BREAKOUT_WINDOW
        });
    }
}

pub struct LobbyExclusionAndAffinityData {
    pub banned_by_owners: HashSet<u64>,
    pub blocked_members: HashSet<u64>,
    pub affinities: HashMap<u64, i64>,
}

pub async fn load_lobby_db_signals(
    pool: &PgPool,
    user_id: u64,
    owner_ids: &[u64],
    member_ids: &[u64],
) -> Result<LobbyExclusionAndAffinityData, String> {
    let db_user_id = u64_to_i64("router_lobby_fill.user_id", user_id).map_err(|e| e.to_string())?;
    let db_owners: Vec<i64> = owner_ids
        .iter()
        .filter_map(|id| u64_to_i64("tempvoice_bans.owner_id", *id).ok())
        .collect();
    let db_members: Vec<i64> = member_ids
        .iter()
        .filter(|id| **id != user_id)
        .filter_map(|id| u64_to_i64("router_lobby_fill.member_id", *id).ok())
        .collect();

    let mut banned_by_owners = HashSet::new();
    if !db_owners.is_empty() {
        let rows = sqlx::query(
            "SELECT owner_id
               FROM voice.tempvoice_bans
              WHERE banned_id = $1
                AND owner_id = ANY($2)",
        )
        .bind(db_user_id)
        .bind(&db_owners)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("tempvoice_bans query failed: {err}"))?;
        for row in rows {
            if let Ok(raw) = row.try_get::<i64, _>("owner_id") {
                if let Ok(owner_id) = i64_to_u64("tempvoice_bans.owner_id", raw) {
                    banned_by_owners.insert(owner_id);
                }
            }
        }
    }

    let mut blocked_members = HashSet::new();
    let mut rated_again = HashSet::new();
    if !db_members.is_empty() {
        let rating_rows = sqlx::query(
            "SELECT DISTINCT ON (rater_user_id, mate_user_id)
                    rater_user_id,
                    mate_user_id,
                    rating
               FROM activity.voice_mate_ratings
              WHERE (rater_user_id = $1 AND mate_user_id = ANY($2))
                 OR (mate_user_id = $1 AND rater_user_id = ANY($2))
              ORDER BY rater_user_id, mate_user_id, created_at DESC",
        )
        .bind(db_user_id)
        .bind(&db_members)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("voice_mate_ratings query failed: {err}"))?;

        for row in rating_rows {
            let Ok(rater) = row.try_get::<i64, _>("rater_user_id") else {
                continue;
            };
            let Ok(mate) = row.try_get::<i64, _>("mate_user_id") else {
                continue;
            };
            let Ok(rating) = row.try_get::<String, _>("rating") else {
                continue;
            };
            let other_raw = if rater == db_user_id { mate } else { rater };
            let Ok(other_id) = i64_to_u64("voice_mate_ratings.other_id", other_raw) else {
                continue;
            };
            if rating == "rather_not" {
                blocked_members.insert(other_id);
            } else if rating == "again" {
                rated_again.insert(other_id);
            }
        }
    }

    let mut co_players: HashMap<u64, CoPlayerAffinity> = HashMap::new();
    if !db_members.is_empty() {
        match sqlx::query(
            "SELECT co_player_id,
                    COALESCE(sessions_together, 0) AS sessions_together,
                    COALESCE(total_minutes_together, 0) AS total_minutes_together,
                    last_played_together
               FROM activity.user_co_players
              WHERE user_id = $1
                AND co_player_id = ANY($2)",
        )
        .bind(db_user_id)
        .bind(&db_members)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                let now = Utc::now();
                for row in rows {
                    let Ok(raw_co) = row.try_get::<i64, _>("co_player_id") else {
                        continue;
                    };
                    let Ok(co_id) = i64_to_u64("user_co_players.co_player_id", raw_co) else {
                        continue;
                    };
                    let sessions = row.try_get::<i32, _>("sessions_together").unwrap_or(0);
                    let minutes = row.try_get::<i32, _>("total_minutes_together").unwrap_or(0);
                    let last_played = row
                        .try_get::<Option<chrono::DateTime<Utc>>, _>("last_played_together")
                        .ok()
                        .flatten();
                    let days_since = last_played.map(|ts| (now - ts).num_days().max(0));
                    co_players.insert(
                        co_id,
                        CoPlayerAffinity {
                            sessions_together: sessions,
                            total_minutes_together: minutes,
                            days_since_last_played: days_since,
                        },
                    );
                }
            }
            Err(err) => {
                tracing::warn!(%err, user_id, "Router-Lobby-Fill: user_co_players konnte nicht gelesen werden");
            }
        }
    }

    let mut affinities = HashMap::new();
    for member_id in member_ids {
        if *member_id == user_id || blocked_members.contains(member_id) {
            continue;
        }
        let score =
            compute_member_affinity(co_players.get(member_id), rated_again.contains(member_id));
        if score > 0 {
            affinities.insert(*member_id, score);
        }
    }

    Ok(LobbyExclusionAndAffinityData {
        banned_by_owners,
        blocked_members,
        affinities,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        channel_id: u64,
        mode: &str,
        members: Vec<u64>,
        owner_id: Option<u64>,
        user_limit: Option<u64>,
        user_can_connect: bool,
    ) -> LobbyCandidate {
        LobbyCandidate {
            channel_id,
            members,
            mode: mode.to_string(),
            owner_id,
            user_limit,
            user_can_connect,
        }
    }

    #[test]
    fn prefers_affinity_over_fuller_unknown_lane() {
        let candidates = vec![
            candidate(101, "casual", vec![10, 11, 12, 13], Some(10), Some(6), true),
            candidate(102, "casual", vec![20], Some(20), Some(6), true),
        ];
        let mut affinities = HashMap::new();
        affinities.insert(20, 80);

        let choice = select_lobby_fill_target(
            99,
            "casual",
            None,
            &candidates,
            &HashSet::new(),
            &HashSet::new(),
            &affinities,
        );
        assert_eq!(
            choice,
            LobbyFillChoice::Affinity {
                lane_id: 102,
                score: 80
            }
        );
    }

    #[test]
    fn fills_fullest_open_lane_when_no_known_co_player_online() {
        let candidates = vec![
            candidate(201, "casual", vec![10], Some(10), Some(6), true),
            candidate(202, "casual", vec![11, 12, 13], Some(11), Some(6), true),
            candidate(203, "casual", vec![14, 15], Some(14), Some(6), true),
        ];
        let choice = select_lobby_fill_target(
            99,
            "casual",
            None,
            &candidates,
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
        );
        assert_eq!(choice, LobbyFillChoice::Fill { lane_id: 202 });
    }

    #[test]
    fn enforces_mode_limit_connect_ban_rather_not_pair_guard_and_origin() {
        let pair_b = voice_pair_guard::USER_B;
        let candidates = vec![
            candidate(301, "ranked", vec![10], Some(10), Some(6), true),
            candidate(302, "casual", vec![11, 12], Some(11), Some(2), true),
            candidate(303, "casual", vec![13], Some(13), Some(6), false),
            candidate(304, "casual", vec![14], Some(14), Some(6), true),
            candidate(305, "casual", vec![15], Some(15), Some(6), true),
            candidate(306, "casual", vec![pair_b], Some(pair_b), Some(6), true),
            candidate(307, "casual", vec![16], Some(16), Some(6), true),
            candidate(308, "casual", vec![17], Some(17), Some(6), true),
        ];
        let banned_by_owners = HashSet::from([14]);
        let blocked_members = HashSet::from([15]);

        let choice = select_lobby_fill_target(
            voice_pair_guard::USER_A,
            "casual",
            Some(307),
            &candidates,
            &banned_by_owners,
            &blocked_members,
            &HashMap::new(),
        );
        assert_eq!(choice, LobbyFillChoice::Fill { lane_id: 308 });
    }

    #[test]
    fn street_brawl_cap_is_four() {
        let candidates = vec![
            candidate(401, "street_brawl", vec![1, 2, 3, 4], Some(1), None, true),
            candidate(402, "street_brawl", vec![5, 6, 7], Some(5), None, true),
        ];
        let choice = select_lobby_fill_target(
            99,
            "street_brawl",
            None,
            &candidates,
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
        );
        assert_eq!(choice, LobbyFillChoice::Fill { lane_id: 402 });
    }

    #[test]
    fn breakout_tracker_respects_five_minute_window_and_consumes_once() {
        let mut tracker = BreakoutTracker::default();
        let t0 = Instant::now();
        tracker.record(42, 500, t0);
        assert!(tracker.is_active(42, t0 + Duration::from_secs(60)));
        assert_eq!(
            tracker.consume_if_active(42, t0 + Duration::from_secs(299)),
            Some(500)
        );
        assert_eq!(
            tracker.consume_if_active(42, t0 + Duration::from_secs(300)),
            None
        );

        tracker.record(43, 501, t0);
        assert!(!tracker.is_active(43, t0 + Duration::from_secs(301)));
    }

    #[test]
    fn affinity_combines_co_player_history_and_again_rating() {
        let zero = compute_member_affinity(None, false);
        assert_eq!(zero, 0);
        let again_only = compute_member_affinity(None, true);
        assert_eq!(again_only, 100);
        let recent = compute_member_affinity(
            Some(&CoPlayerAffinity {
                sessions_together: 3,
                total_minutes_together: 90,
                days_since_last_played: Some(2),
            }),
            false,
        );
        let stale = compute_member_affinity(
            Some(&CoPlayerAffinity {
                sessions_together: 3,
                total_minutes_together: 90,
                days_since_last_played: Some(120),
            }),
            false,
        );
        assert!(recent > stale);
    }

    #[tokio::test]
    async fn db_signals_load_bans_rather_not_again_and_co_players() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();

        sqlx::query("INSERT INTO voice.tempvoice_bans (owner_id, banned_id) VALUES (10, 42)")
            .execute(pool)
            .await
            .expect("insert ban");
        sqlx::query(
            "INSERT INTO activity.voice_mate_ratings (rater_user_id, mate_user_id, rating, channel_id, session_seconds)
             VALUES (20, 42, 'rather_not', 900, 1200),
                    (42, 30, 'again', 901, 1800)",
        )
        .execute(pool)
        .await
        .expect("insert ratings");
        sqlx::query(
            "INSERT INTO activity.user_co_players (user_id, co_player_id, sessions_together, total_minutes_together, last_played_together, user_display_name, co_player_display_name)
             VALUES (42, 30, 4, 180, NOW() - INTERVAL '2 days', 'U42', 'U30'),
                    (42, 20, 2, 60, NOW() - INTERVAL '1 day', 'U42', 'U20')",
        )
        .execute(pool)
        .await
        .expect("insert co_players");

        let signals = load_lobby_db_signals(pool, 42, &[10, 20, 30], &[10, 20, 30])
            .await
            .expect("signals");
        assert!(signals.banned_by_owners.contains(&10));
        assert!(signals.blocked_members.contains(&20));
        assert!(!signals.affinities.contains_key(&20));
        assert!(signals.affinities.get(&30).copied().unwrap_or(0) > 100);
    }
}
