use super::e;
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const MAX_SLOTS: usize = 2048;
static GENERATIONS: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    GENERATIONS.fetch_add(1, Ordering::Relaxed)
}

type Outcome = Option<e::Result<e::pg::Member>>;

struct Entry {
    at: Instant,
    member: e::pg::Member,
}

struct Flight {
    id: u64,
    generation: u64,
    outcome: watch::Receiver<Outcome>,
}

struct Slot {
    generation: u64,
    entry: Option<Entry>,
    flight: Option<Flight>,
}

impl Slot {
    fn new() -> Self {
        Self {
            generation: next_generation(),
            entry: None,
            flight: None,
        }
    }
}

enum Plan {
    Hit(e::pg::Member),
    Wait(watch::Receiver<Outcome>),
    Lead(u64, u64, watch::Sender<Outcome>),
    Direct,
}

pub(super) struct MemberCache {
    ttl: Duration,
    slots: Mutex<HashMap<String, Slot>>,
}

impl MemberCache {
    pub(super) fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn make_room(&self, slots: &mut HashMap<String, Slot>, discord_id: &str) {
        if slots.len() < MAX_SLOTS || slots.contains_key(discord_id) {
            return;
        }
        let ttl = self.ttl;
        slots.retain(|_, s| {
            s.flight.is_some() || s.entry.as_ref().is_some_and(|x| x.at.elapsed() < ttl)
        });
        if slots.len() >= MAX_SLOTS {
            slots.clear();
        }
    }

    fn plan(&self, discord_id: &str) -> Plan {
        let Ok(mut slots) = self.slots.lock() else {
            return Plan::Direct;
        };
        self.make_room(&mut slots, discord_id);
        let slot = slots.entry(discord_id.to_owned()).or_insert_with(Slot::new);
        if let Some(hit) = slot.entry.as_ref().filter(|x| x.at.elapsed() < self.ttl) {
            return Plan::Hit(hit.member.clone());
        }
        if let Some(f) = slot
            .flight
            .as_ref()
            .filter(|f| f.generation == slot.generation && f.outcome.has_changed().is_ok())
        {
            return Plan::Wait(f.outcome.clone());
        }
        let (tx, rx) = watch::channel(None);
        let id = next_generation();
        slot.flight = Some(Flight {
            id,
            generation: slot.generation,
            outcome: rx,
        });
        Plan::Lead(id, slot.generation, tx)
    }

    fn land(
        &self,
        discord_id: &str,
        flight: u64,
        generation: u64,
        started: Instant,
        result: &e::Result<e::pg::Member>,
    ) {
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        let Some(slot) = slots.get_mut(discord_id) else {
            return;
        };
        if slot.flight.as_ref().is_some_and(|f| f.id == flight) {
            slot.flight = None;
        }
        if let Ok(member) = result {
            if slot.generation == generation {
                slot.entry = Some(Entry {
                    at: started,
                    member: member.clone(),
                });
            }
        }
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
        match self.plan(discord_id) {
            Plan::Hit(m) => Ok(m),
            Plan::Direct => fetch().await,
            Plan::Wait(mut rx) => {
                let shared = rx
                    .wait_for(Option::is_some)
                    .await
                    .ok()
                    .and_then(|v| v.clone());
                match shared {
                    Some(result) => result,
                    None => fetch().await,
                }
            }
            Plan::Lead(flight, generation, tx) => {
                let started = Instant::now();
                let result = fetch().await;
                self.land(discord_id, flight, generation, started, &result);
                let _ = tx.send(Some(result.clone()));
                result
            }
        }
    }

    pub(super) fn generation(&self, discord_id: &str) -> Option<u64> {
        self.slots
            .lock()
            .ok()?
            .get(discord_id)
            .map(|s| s.generation)
    }

    pub(super) async fn observe_live<F, Fut>(
        &self,
        discord_id: &str,
        fetch: F,
    ) -> e::Result<e::pg::Member>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = e::Result<e::pg::Member>>,
    {
        let generation = self.generation(discord_id);
        let started = Instant::now();
        let member = fetch().await?;
        if let Some(generation) = generation {
            self.store(discord_id, generation, started, &member);
        }
        Ok(member)
    }

    pub(super) fn store(
        &self,
        discord_id: &str,
        generation: u64,
        started: Instant,
        member: &e::pg::Member,
    ) {
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        if let Some(slot) = slots
            .get_mut(discord_id)
            .filter(|s| s.generation == generation)
        {
            slot.entry = Some(Entry {
                at: started,
                member: member.clone(),
            });
        }
    }

    pub(super) fn invalidate(&self, discord_id: &str) {
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        if let Some(slot) = slots.get_mut(discord_id) {
            slot.generation = next_generation();
            slot.entry = None;
            slot.flight = None;
        }
    }

    pub(super) fn invalidate_all(&self) {
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        for slot in slots.values_mut() {
            slot.generation = next_generation();
            slot.entry = None;
            slot.flight = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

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
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                let calls = calls.clone();
                tokio::spawn(async move {
                    cache
                        .get_or_fetch("42", || async {
                            calls.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(20)).await;
                            Ok(member("1"))
                        })
                        .await
                })
            })
            .collect();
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
    async fn request_scope_only_answers_for_its_own_user_and_guild() {
        let inside = e::pg::with_request_member("1".into(), "5".into(), member("1"), async {
            (
                e::pg::request_member("1", "5").is_some(),
                e::pg::request_member("1", "6").is_none(),
                e::pg::request_member("2", "5").is_none(),
            )
        })
        .await;
        assert_eq!(inside, (true, true, true));
        assert!(e::pg::request_member("1", "5").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn request_scope_crosses_spawn_blocking_and_block_on() {
        let handle = tokio::runtime::Handle::current();
        let plain = handle.clone();
        let (scoped, unscoped) =
            e::pg::with_request_member("1".into(), "5".into(), member("r"), async move {
                let scoped = e::pg::spawn_blocking_scoped(move || {
                    handle.block_on(async { e::pg::request_member("1", "5") })
                })
                .await;
                let unscoped = tokio::task::spawn_blocking(move || {
                    plain.block_on(async { e::pg::request_member("1", "5") })
                })
                .await;
                (scoped, unscoped)
            })
            .await;
        assert!(scoped.is_ok_and(|m| m.is_some_and(|m| m.roles == vec!["r".to_owned()])));
        assert!(unscoped.is_ok_and(|m| m.is_none()));
    }

    #[tokio::test]
    async fn concurrent_waiters_share_one_failure() {
        let cache = Arc::new(MemberCache::new(Duration::from_secs(60)));
        let calls = Arc::new(AtomicUsize::new(0));
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                let cache = cache.clone();
                let calls = calls.clone();
                tokio::spawn(async move {
                    cache
                        .get_or_fetch("11", || async {
                            calls.fetch_add(1, Ordering::SeqCst);
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            Err(e::Error::Provider)
                        })
                        .await
                })
            })
            .collect();
        for t in tasks {
            assert!(matches!(t.await, Ok(Err(e::Error::Provider))));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn store_and_invalidate_do_not_wait_for_an_in_flight_lookup() {
        let cache = Arc::new(MemberCache::new(Duration::from_secs(60)));
        let gate = Arc::new(tokio::sync::Notify::new());
        let leader = {
            let cache = cache.clone();
            let gate = gate.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch("12", || async move {
                        gate.notified().await;
                        Ok(member("stale"))
                    })
                    .await
            })
        };
        tokio::task::yield_now().await;
        let generation = cache.generation("12");
        assert!(generation.is_some());
        if let Some(g) = generation {
            cache.store("12", g, Instant::now(), &member("live"));
        }
        cache.invalidate("12");
        gate.notify_one();
        assert!(matches!(leader.await, Ok(Ok(_))));
        let calls = AtomicUsize::new(0);
        let m = cache
            .get_or_fetch("12", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(member("new"))
            })
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(m.is_ok_and(|m| m.roles == vec!["new".to_owned()]));
    }

    async fn invalidation_detaches_the_running_lookup(invalidate: fn(&MemberCache)) {
        let cache = Arc::new(MemberCache::new(Duration::from_secs(60)));
        let gate = Arc::new(tokio::sync::Notify::new());
        let leader = {
            let cache = cache.clone();
            let gate = gate.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch("15", || async move {
                        gate.notified().await;
                        Ok(member("old"))
                    })
                    .await
            })
        };
        tokio::task::yield_now().await;
        let early = {
            let cache = cache.clone();
            tokio::spawn(async move {
                cache
                    .get_or_fetch("15", || async { Ok(member("fallback")) })
                    .await
            })
        };
        tokio::task::yield_now().await;
        invalidate(&cache);
        let calls = AtomicUsize::new(0);
        let late = cache
            .get_or_fetch("15", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok(member("new"))
            })
            .await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(late.is_ok_and(|m| m.roles == vec!["new".to_owned()]));
        gate.notify_one();
        assert!(matches!(leader.await, Ok(Ok(m)) if m.roles == vec!["old".to_owned()]));
        assert!(matches!(early.await, Ok(Ok(m)) if m.roles == vec!["old".to_owned()]));
        let cached = cache
            .get_or_fetch("15", || async { Ok(member("other")) })
            .await;
        assert!(cached.is_ok_and(|m| m.roles == vec!["new".to_owned()]));
    }

    #[tokio::test]
    async fn invalidate_detaches_the_running_lookup() {
        invalidation_detaches_the_running_lookup(|c| c.invalidate("15")).await;
    }

    #[tokio::test]
    async fn invalidate_all_detaches_the_running_lookup() {
        invalidation_detaches_the_running_lookup(MemberCache::invalidate_all).await;
    }

    #[tokio::test]
    async fn eviction_never_lets_an_old_generation_store() {
        let cache = MemberCache::new(Duration::from_secs(60));
        let _ = cache
            .get_or_fetch("13", || async { Err(e::Error::Provider) })
            .await;
        let old = cache.generation("13");
        assert!(old.is_some());
        for n in 0..MAX_SLOTS {
            let _ = cache
                .get_or_fetch(&format!("x{n}"), || async { Err(e::Error::Provider) })
                .await;
        }
        assert!(cache.generation("13").is_none());
        let _ = cache
            .get_or_fetch("13", || async { Err(e::Error::Provider) })
            .await;
        if let Some(g) = old {
            cache.store("13", g, Instant::now(), &member("stale"));
        }
        assert!(matches!(
            cache
                .get_or_fetch("13", || async { Err(e::Error::Forbidden) })
                .await,
            Err(e::Error::Forbidden)
        ));
    }

    #[tokio::test]
    async fn live_results_for_unknown_users_do_not_take_slots() {
        let cache = MemberCache::new(Duration::from_secs(60));
        let fetched = cache
            .observe_live("14", || async { Ok(member("live")) })
            .await;
        assert!(fetched.is_ok_and(|m| m.roles == member("live").roles));
        assert!(cache.generation("14").is_none());
        assert!(cache.slots.lock().is_ok_and(|s| s.is_empty()));
        let _ = cache
            .get_or_fetch("15", || async { Ok(member("old")) })
            .await;
        let _ = cache
            .observe_live("15", || async { Ok(member("new")) })
            .await;
        assert!(matches!(
            cache.get_or_fetch("15", || async { Err(e::Error::Provider) }).await,
            Ok(m) if m.roles == member("new").roles
        ));
        assert!(cache.slots.lock().is_ok_and(|s| s.len() == 1));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stream_rechecks_answer_from_the_cache_instead_of_discord() {
        let members = super::super::Members {
            discord: dl_discord::DiscordAdapter::new("cache-test"),
            guild: "123".into(),
            read_roles: Vec::new(),
            membership_slots: Arc::new(tokio::sync::Semaphore::new(0)),
            cache: Arc::new(MemberCache::new(Duration::from_secs(60))),
        };
        let seeded = members
            .cache
            .get_or_fetch("6", || async { Ok(member("cached")) })
            .await;
        assert!(seeded.is_ok());
        let outside = e::pg::Members::fresh(&members, "123", "6").await;
        assert!(matches!(outside, Err(e::Error::Provider)));
        let handle = tokio::runtime::Handle::current();
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = members.clone();
        e::pg::with_request_member("123".into(), "5".into(), member("r"), async move {
            e::pg::spawn_thread_scoped(move || {
                let got = handle.block_on(e::pg::Members::fresh(&shared, "123", "6"));
                let _ = tx.send(got.map(|m| m.roles));
            });
        })
        .await;
        let inside = tokio::task::spawn_blocking(move || rx.recv()).await;
        assert!(
            inside.is_ok_and(|r| r.is_ok_and(|m| m.is_ok_and(|r| r == vec!["cached".to_owned()])))
        );
    }
}
