use super::e;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_SLOTS: usize = 2048;

tokio::task_local! {
    static REQUEST_MEMBER: (String, e::pg::Member);
}

pub(super) fn scoped(discord_id: &str) -> Option<e::pg::Member> {
    REQUEST_MEMBER
        .try_with(|(id, m)| (id == discord_id).then(|| m.clone()))
        .ok()
        .flatten()
}

pub(crate) async fn with_member<F: Future>(
    discord_id: String,
    member: e::pg::Member,
    f: F,
) -> F::Output {
    REQUEST_MEMBER.scope((discord_id, member), f).await
}

struct Entry {
    at: Instant,
    generation: u64,
    member: e::pg::Member,
}

#[derive(Default)]
struct Slot {
    generation: AtomicU64,
    entry: tokio::sync::Mutex<Option<Entry>>,
}

pub(super) struct MemberCache {
    ttl: Duration,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
}

impl MemberCache {
    pub(super) fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn slot(&self, discord_id: &str) -> Option<Arc<Slot>> {
        let mut slots = self.slots.lock().ok()?;
        if slots.len() >= MAX_SLOTS && !slots.contains_key(discord_id) {
            slots.retain(|_, s| Arc::strong_count(s) > 1);
            if slots.len() >= MAX_SLOTS {
                slots.clear();
            }
        }
        Some(slots.entry(discord_id.to_owned()).or_default().clone())
    }

    pub(super) async fn get_or_fetch<F, Fut>(
        &self,
        discord_id: &str,
        fetch: F,
    ) -> e::Result<e::pg::Member>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = e::Result<e::pg::Member>>,
    {
        let Some(slot) = self.slot(discord_id) else {
            return fetch().await;
        };
        let mut entry = slot.entry.lock().await;
        let generation = slot.generation.load(Ordering::Acquire);
        if let Some(hit) = entry
            .as_ref()
            .filter(|x| x.generation == generation && x.at.elapsed() < self.ttl)
        {
            return Ok(hit.member.clone());
        }
        let started = Instant::now();
        let result = fetch().await;
        *entry = match &result {
            Ok(member) if slot.generation.load(Ordering::Acquire) == generation => Some(Entry {
                at: started,
                generation,
                member: member.clone(),
            }),
            _ => None,
        };
        result
    }

    pub(super) async fn store(
        &self,
        discord_id: &str,
        generation: u64,
        started: Instant,
        member: &e::pg::Member,
    ) {
        let Some(slot) = self.slot(discord_id) else {
            return;
        };
        let mut entry = slot.entry.lock().await;
        if slot.generation.load(Ordering::Acquire) == generation {
            *entry = Some(Entry {
                at: started,
                generation,
                member: member.clone(),
            });
        }
    }

    pub(super) fn generation(&self, discord_id: &str) -> u64 {
        self.slot(discord_id)
            .map(|s| s.generation.load(Ordering::Acquire))
            .unwrap_or(u64::MAX)
    }

    pub(super) fn invalidate(&self, discord_id: &str) {
        let Ok(slots) = self.slots.lock() else {
            return;
        };
        if let Some(slot) = slots.get(discord_id) {
            slot.generation.fetch_add(1, Ordering::AcqRel);
        }
    }

    pub(super) fn invalidate_all(&self) {
        let Ok(slots) = self.slots.lock() else {
            return;
        };
        for slot in slots.values() {
            slot.generation.fetch_add(1, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn member(role: &str) -> e::pg::Member {
        e::pg::Member {
            roles: vec![role.to_owned()],
            dashboard_read: true,
        }
    }

    #[tokio::test]
    async fn concurrent_reads_share_one_lookup_and_invalidation_forces_a_new_one() {
        let cache = Arc::new(MemberCache::new(Duration::from_secs(60)));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let cache = cache.clone();
            let calls = calls.clone();
            tasks.push(tokio::spawn(async move {
                cache
                    .get_or_fetch("42", || async {
                        calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Ok(member("1"))
                    })
                    .await
            }));
        }
        for t in tasks {
            assert!(matches!(t.await, Ok(Ok(_))));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        cache.invalidate("42");
        let m = cache
            .get_or_fetch("42", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(member("2"))
            })
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(m.is_ok_and(|m| m.roles == vec!["2".to_owned()]));
    }

    #[tokio::test]
    async fn failures_are_not_cached_and_expiry_forces_a_lookup() {
        let cache = MemberCache::new(Duration::from_millis(30));
        let r = cache
            .get_or_fetch("7", || async { Err(e::Error::Provider) })
            .await;
        assert!(matches!(r, Err(e::Error::Provider)));
        let r = cache
            .get_or_fetch("7", || async { Err(e::Error::Forbidden) })
            .await;
        assert!(matches!(r, Err(e::Error::Forbidden)));
        assert!(cache
            .get_or_fetch("7", || async { Ok(member("1")) })
            .await
            .is_ok());
        assert!(cache
            .get_or_fetch("7", || async { Err(e::Error::Forbidden) })
            .await
            .is_ok());
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(matches!(
            cache
                .get_or_fetch("7", || async { Err(e::Error::Forbidden) })
                .await,
            Err(e::Error::Forbidden)
        ));
    }

    #[tokio::test]
    async fn invalidation_during_a_lookup_discards_the_stale_result() {
        let cache = Arc::new(MemberCache::new(Duration::from_secs(60)));
        let c2 = cache.clone();
        let r = cache
            .get_or_fetch("9", || async move {
                c2.invalidate("9");
                Ok(member("old"))
            })
            .await;
        assert!(r.is_ok());
        let m = cache
            .get_or_fetch("9", || async { Ok(member("new")) })
            .await;
        assert!(m.is_ok_and(|m| m.roles == vec!["new".to_owned()]));
    }

    #[tokio::test]
    async fn request_scope_only_answers_for_its_own_user() {
        let inside = with_member("5".into(), member("1"), async {
            (scoped("5").is_some(), scoped("6").is_none())
        })
        .await;
        assert_eq!(inside, (true, true));
        assert!(scoped("5").is_none());
    }
}
