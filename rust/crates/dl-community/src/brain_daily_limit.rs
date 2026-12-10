use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use dl_central_db::brain_usage::{self, DailyUse, UsageSubject};
use dl_core::runtime_config::{self, AiOptions};
use sqlx::PgPool;

#[async_trait]
pub trait DailyUseCounter: Send + Sync {
    async fn take(&self, user_id: u64, limit: u64) -> Result<DailyUse, String>;
}

#[async_trait]
pub trait MemberRoleSource: Send + Sync {
    async fn roles(&self, user_id: u64) -> Option<Vec<u64>>;
}

pub struct PgDailyUseCounter {
    pool: PgPool,
}

impl PgDailyUseCounter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl DailyUseCounter for PgDailyUseCounter {
    async fn take(&self, user_id: u64, limit: u64) -> Result<DailyUse, String> {
        brain_usage::take_daily_use(
            &self.pool,
            UsageSubject::DiscordUser(user_id),
            brain_usage::usage_day(chrono::Utc::now()),
            limit,
        )
        .await
        .map_err(|error| error.to_string())
    }
}

const ADMISSION_BUDGET: Duration = Duration::from_secs(2);

#[derive(Default)]
struct UnstoredDailyUse {
    day: Option<NaiveDate>,
    used: HashMap<u64, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DailyAdmission {
    Answer,
    Exhausted,
}

pub struct BrainDailyLimit {
    default_limit: u64,
    role_limits: Vec<(u64, u64)>,
    counter: Arc<dyn DailyUseCounter>,
    roles: Arc<dyn MemberRoleSource>,
    unstored: Mutex<UnstoredDailyUse>,
}

impl BrainDailyLimit {
    pub fn new(
        default_limit: u64,
        role_limits: Vec<(u64, u64)>,
        counter: Arc<dyn DailyUseCounter>,
        roles: Arc<dyn MemberRoleSource>,
    ) -> Self {
        Self {
            default_limit,
            role_limits,
            counter,
            roles,
            unstored: Mutex::new(UnstoredDailyUse::default()),
        }
    }

    pub fn from_options(
        options: &AiOptions,
        counter: Arc<dyn DailyUseCounter>,
        roles: Arc<dyn MemberRoleSource>,
    ) -> Self {
        let default_limit = options
            .brain_daily_user_limit
            .unwrap_or(runtime_config::BRAIN_DAILY_DEFAULT_USER_LIMIT);
        let role_limits = options
            .brain_daily_role_limits
            .iter()
            .flatten()
            .filter_map(|entry| runtime_config::parse_brain_daily_role_limit(entry))
            .map(|(role, limit)| (role, to_u64(limit)))
            .collect();
        Self::new(to_u64(default_limit), role_limits, counter, roles)
    }

    pub async fn admit(&self, user_id: u64, deadline: tokio::time::Instant) -> DailyAdmission {
        let admission_deadline = deadline.min(tokio::time::Instant::now() + ADMISSION_BUDGET);
        let taken = tokio::time::timeout_at(admission_deadline, async {
            let limit = self.limit_for(user_id).await;
            self.counter
                .take(user_id, limit)
                .await
                .map(|taken| (limit, taken))
        })
        .await
        .unwrap_or_else(|_| Err("Frist für die Tageszählung abgelaufen".into()));
        let taken = taken.map(|(limit, taken)| match taken {
            DailyUse::Uncounted => {
                self.take_unstored(user_id, limit, brain_usage::usage_day(chrono::Utc::now()))
            }
            counted => counted,
        });
        match taken {
            Ok(DailyUse::Exhausted) => DailyAdmission::Exhausted,
            Ok(DailyUse::Counted { .. } | DailyUse::Uncounted) => DailyAdmission::Answer,
            Err(error) => {
                tracing::warn!(user_id, %error, "brain_daily_limit_unavailable_answering_anyway");
                DailyAdmission::Answer
            }
        }
    }

    fn take_unstored(&self, user_id: u64, limit: u64, day: NaiveDate) -> DailyUse {
        let mut unstored = self.unstored.lock().unwrap_or_else(PoisonError::into_inner);
        if unstored.day != Some(day) {
            unstored.day = Some(day);
            unstored.used.clear();
        }
        let used = unstored.used.entry(user_id).or_default();
        if *used >= limit {
            return DailyUse::Exhausted;
        }
        *used += 1;
        DailyUse::Counted { used: *used }
    }

    async fn limit_for(&self, user_id: u64) -> u64 {
        if self.role_limits.is_empty() {
            return self.default_limit;
        }
        let Some(roles) = self.roles.roles(user_id).await else {
            tracing::warn!(user_id, "brain_daily_limit_roles_unknown_using_default");
            return self.default_limit;
        };
        self.role_limits
            .iter()
            .filter(|(role, _)| roles.contains(role))
            .map(|(_, limit)| *limit)
            .fold(self.default_limit, u64::max)
    }
}

fn to_u64(limit: usize) -> u64 {
    u64::try_from(limit).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Counted(Mutex<HashMap<u64, u64>>);

    #[async_trait]
    impl DailyUseCounter for Counted {
        async fn take(&self, user_id: u64, limit: u64) -> Result<DailyUse, String> {
            let mut used = self.0.lock().map_err(|error| error.to_string())?;
            let used = used.entry(user_id).or_default();
            if *used >= limit {
                return Ok(DailyUse::Exhausted);
            }
            *used += 1;
            Ok(DailyUse::Counted { used: *used })
        }
    }

    struct Broken;

    #[async_trait]
    impl DailyUseCounter for Broken {
        async fn take(&self, _: u64, _: u64) -> Result<DailyUse, String> {
            Err("Datenbank weg".into())
        }
    }

    struct Hanging;

    #[async_trait]
    impl DailyUseCounter for Hanging {
        async fn take(&self, _: u64, _: u64) -> Result<DailyUse, String> {
            std::future::pending().await
        }
    }

    struct OptedOut;

    #[async_trait]
    impl DailyUseCounter for OptedOut {
        async fn take(&self, _: u64, _: u64) -> Result<DailyUse, String> {
            Ok(DailyUse::Uncounted)
        }
    }

    struct Roles(HashMap<u64, Vec<u64>>);

    #[async_trait]
    impl MemberRoleSource for Roles {
        async fn roles(&self, user_id: u64) -> Option<Vec<u64>> {
            self.0.get(&user_id).cloned()
        }
    }

    fn far_deadline() -> tokio::time::Instant {
        tokio::time::Instant::now() + std::time::Duration::from_secs(60)
    }

    async fn answered(limit: &BrainDailyLimit, user_id: u64, asks: usize) -> usize {
        let mut answered = 0;
        for _ in 0..asks {
            if limit.admit(user_id, far_deadline()).await == DailyAdmission::Answer {
                answered += 1;
            }
        }
        answered
    }

    #[tokio::test]
    async fn highest_matching_role_limit_wins_and_others_keep_the_default() {
        let roles = Roles(HashMap::from([(1, vec![10, 20]), (2, vec![30])]));
        let limit = BrainDailyLimit::new(
            2,
            vec![(10, 4), (20, 6), (30, 1)],
            Arc::new(Counted::default()),
            Arc::new(roles),
        );
        assert_eq!(answered(&limit, 1, 10).await, 6);
        assert_eq!(answered(&limit, 2, 10).await, 2);
        assert_eq!(answered(&limit, 3, 10).await, 2);
    }

    #[tokio::test]
    async fn a_broken_counter_still_answers() {
        let limit = BrainDailyLimit::new(
            1,
            Vec::new(),
            Arc::new(Broken),
            Arc::new(Roles(HashMap::new())),
        );
        assert_eq!(answered(&limit, 5, 3).await, 3);
    }

    #[tokio::test]
    async fn a_held_counter_answers_at_the_deadline() {
        let limit = BrainDailyLimit::new(
            1,
            Vec::new(),
            Arc::new(Hanging),
            Arc::new(Roles(HashMap::new())),
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(50);
        assert_eq!(limit.admit(5, deadline).await, DailyAdmission::Answer);
        assert!(tokio::time::Instant::now() >= deadline);
    }

    #[tokio::test]
    async fn a_held_counter_leaves_the_brain_call_its_budget() {
        let limit = BrainDailyLimit::new(
            1,
            Vec::new(),
            Arc::new(Hanging),
            Arc::new(Roles(HashMap::new())),
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
        assert_eq!(limit.admit(5, deadline).await, DailyAdmission::Answer);
        assert!(deadline - tokio::time::Instant::now() > std::time::Duration::from_secs(50));
    }

    #[tokio::test]
    async fn opted_out_members_keep_the_daily_limit_without_storage() {
        let roles = Roles(HashMap::from([(1, vec![10])]));
        let limit = BrainDailyLimit::new(2, vec![(10, 3)], Arc::new(OptedOut), Arc::new(roles));
        assert_eq!(answered(&limit, 1, 5).await, 3);
        assert_eq!(answered(&limit, 2, 5).await, 2);
        let zero = BrainDailyLimit::new(
            0,
            Vec::new(),
            Arc::new(OptedOut),
            Arc::new(Roles(HashMap::new())),
        );
        assert_eq!(answered(&zero, 1, 2).await, 0);
    }

    #[test]
    fn the_unstored_count_starts_fresh_each_day() {
        let limit = BrainDailyLimit::new(
            1,
            Vec::new(),
            Arc::new(OptedOut),
            Arc::new(Roles(HashMap::new())),
        );
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap_or_default();
        let tomorrow = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap_or_default();
        assert_eq!(
            limit.take_unstored(7, 1, today),
            DailyUse::Counted { used: 1 }
        );
        assert_eq!(limit.take_unstored(7, 1, today), DailyUse::Exhausted);
        assert_eq!(
            limit.take_unstored(7, 1, tomorrow),
            DailyUse::Counted { used: 1 }
        );
        assert_eq!(
            limit.take_unstored(7, 2, tomorrow),
            DailyUse::Counted { used: 2 }
        );
    }
}
