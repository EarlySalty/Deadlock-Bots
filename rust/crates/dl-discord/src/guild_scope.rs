use std::collections::HashSet;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct GuildScope {
    home: u64,
    allowed: Arc<HashSet<u64>>,
}

impl Default for GuildScope {
    fn default() -> Self {
        Self::new(crate::community::GUILD, [])
    }
}

impl GuildScope {
    pub fn new(home: u64, further: impl IntoIterator<Item = u64>) -> Self {
        let allowed = further.into_iter().chain([home]).collect();
        Self {
            home,
            allowed: Arc::new(allowed),
        }
    }

    pub fn home(&self) -> u64 {
        self.home
    }

    pub fn allows(&self, guild_id: u64) -> bool {
        self.allowed.contains(&guild_id)
    }

    pub fn allows_optional(&self, guild_id: Option<u64>) -> bool {
        guild_id.is_none_or(|guild_id| self.allows(guild_id))
    }

    pub fn filter(&self, guild_ids: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let mut allowed: Vec<u64> = guild_ids
            .into_iter()
            .filter(|guild_id| self.allows(*guild_id))
            .collect();
        allowed.sort_unstable_by_key(|guild_id| (*guild_id != self.home, *guild_id));
        allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: u64 = 20;
    const FOREIGN: u64 = 10;

    #[test]
    fn home_is_the_only_member_and_wins_over_cache_order() {
        let scope = GuildScope::new(HOME, []);
        assert!(scope.allows(HOME));
        assert!(!scope.allows(FOREIGN));
        assert!(scope.allows_optional(None));
        assert!(!scope.allows_optional(Some(FOREIGN)));
        assert_eq!(scope.filter([FOREIGN, HOME]), vec![HOME]);
    }

    #[test]
    fn further_allowed_guilds_follow_home() {
        let scope = GuildScope::new(HOME, [FOREIGN]);
        assert_eq!(scope.filter([FOREIGN, 30, HOME]), vec![HOME, FOREIGN]);
    }
}
