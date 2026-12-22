use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;
use tokio::sync::watch;

use super::event::{Event, Kind};
use super::store;

pub(super) const WINDOW_SECONDS: i64 = 60;
/// Senders retry failed batches up to 120 times every 5 seconds (600 s); keep seen
/// `event_id`s longer than that window so redeliveries never count twice.
pub(super) const SEEN_EVENT_ID_TTL_SECONDS: i64 = 15 * 60;
pub(super) const MAX_SEEN_EVENT_IDS: usize = 16_384;
const MAX_REJECT_BUCKETS_PER_SESSION: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    kind: Kind,
    service: &'static str,
    method: Option<String>,
    route: Option<String>,
    reason: String,
    session_id: Option<String>,
}

struct Bucket {
    next_flush: DateTime<Utc>,
    pending: i32,
    last_at: DateTime<Utc>,
    agent_label: Option<String>,
}

enum SeenState {
    InFlight(watch::Receiver<Option<bool>>),
    Confirmed,
}

struct SeenEntry {
    seq: u64,
    expires_at: DateTime<Utc>,
    state: SeenState,
}

enum SeenLookup {
    New,
    Confirmed,
    InFlight(watch::Receiver<Option<bool>>),
}

struct SeenIds {
    max_entries: usize,
    next_seq: u64,
    entries: HashMap<String, SeenEntry>,
    order: VecDeque<(String, u64)>,
}

impl SeenIds {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            next_seq: 0,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn lookup(&mut self, id: &str, now: DateTime<Utc>) -> SeenLookup {
        match self.entries.get(id) {
            None => SeenLookup::New,
            Some(entry) => match &entry.state {
                SeenState::InFlight(rx) => SeenLookup::InFlight(rx.clone()),
                SeenState::Confirmed if entry.expires_at > now => SeenLookup::Confirmed,
                SeenState::Confirmed => {
                    self.entries.remove(id);
                    SeenLookup::New
                }
            },
        }
    }

    fn prune_expired(&mut self, now: DateTime<Utc>) {
        self.entries.retain(|_, entry| {
            matches!(entry.state, SeenState::InFlight(_)) || entry.expires_at > now
        });
        self.compact_order();
    }

    fn compact_order(&mut self) {
        self.order
            .retain(|(id, seq)| self.entries.get(id).is_some_and(|entry| entry.seq == *seq));
    }

    fn evict_if_full(&mut self, now: DateTime<Utc>) {
        while let Some((id, seq)) = self.order.front() {
            let drop_front = match self.entries.get(id) {
                None => true,
                Some(entry) if entry.seq != *seq => true,
                Some(entry)
                    if matches!(entry.state, SeenState::Confirmed) && entry.expires_at <= now =>
                {
                    self.entries.remove(id);
                    true
                }
                Some(_) => false,
            };
            if drop_front {
                self.order.pop_front();
            } else {
                break;
            }
        }
        let mut scanned = 0;
        let limit = self.order.len();
        while self.entries.len() >= self.max_entries && scanned < limit {
            let Some((id, seq)) = self.order.pop_front() else {
                break;
            };
            scanned += 1;
            match self.entries.get(&id) {
                Some(entry) if entry.seq == seq => match entry.state {
                    SeenState::Confirmed => {
                        self.entries.remove(&id);
                    }
                    SeenState::InFlight(_) => {
                        self.order.push_back((id, seq));
                    }
                },
                _ => {}
            }
        }
    }

    fn insert(&mut self, id: String, now: DateTime<Utc>, state: SeenState) {
        self.evict_if_full(now);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let expires_at = now + Duration::seconds(SEEN_EVENT_ID_TTL_SECONDS);
        self.entries.insert(
            id.clone(),
            SeenEntry {
                seq,
                expires_at,
                state,
            },
        );
        self.order.push_back((id, seq));
        if self.order.len() > self.max_entries.saturating_mul(2) {
            self.compact_order();
        }
    }

    fn insert_confirmed(&mut self, id: String, now: DateTime<Utc>) {
        self.insert(id, now, SeenState::Confirmed);
    }

    fn insert_in_flight(&mut self, id: String, now: DateTime<Utc>) -> watch::Sender<Option<bool>> {
        let (tx, rx) = watch::channel(None);
        self.insert(id, now, SeenState::InFlight(rx));
        tx
    }

    fn confirm(&mut self, id: &str, now: DateTime<Utc>) {
        if let Some(entry) = self.entries.get_mut(id) {
            entry.state = SeenState::Confirmed;
            entry.expires_at = now + Duration::seconds(SEEN_EVENT_ID_TTL_SECONDS);
        }
    }

    fn remove(&mut self, id: &str) {
        self.entries.remove(id);
    }
}

struct State {
    buckets: HashMap<Key, Bucket>,
    seen: SeenIds,
}

pub(super) struct RejectionRecord {
    pub event_id: Option<String>,
    pub kind: Kind,
    pub service: &'static str,
    pub method: Option<String>,
    pub route: Option<String>,
    pub reason: String,
    pub session_id: Option<String>,
    pub agent_label: Option<String>,
    pub occurrences: i32,
    pub at: DateTime<Utc>,
}

enum Action {
    WaitInFlight(watch::Receiver<Option<bool>>),
    Aggregated,
    WriteImmediate {
        key: Key,
        event: Event,
        event_id: Option<String>,
        tx: Option<watch::Sender<Option<bool>>>,
    },
    FlushWindow {
        key: Key,
        event: Event,
        count: i32,
        prev_last_at: DateTime<Utc>,
    },
}

struct InFlightGuard<'a> {
    state: &'a Mutex<State>,
    key: Option<Key>,
    event_id: Option<String>,
    now: DateTime<Utc>,
    tx: Option<watch::Sender<Option<bool>>>,
}

impl InFlightGuard<'_> {
    fn commit(&mut self) {
        self.key = None;
        let event_id = self.event_id.take();
        if let Some(id) = event_id.as_deref() {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.seen.confirm(id, self.now);
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(true));
        }
    }

    fn rollback(&mut self) {
        let Some(key) = self.key.take() else {
            return;
        };
        let event_id = self.event_id.take();
        {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(id) = event_id.as_deref() {
                state.seen.remove(id);
            }
            if let Some(bucket) = state.buckets.get_mut(&key) {
                if bucket.pending == 0 {
                    state.buckets.remove(&key);
                } else {
                    bucket.next_flush = self.now;
                }
            }
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Some(false));
        }
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.rollback();
    }
}

struct FlushGuard<'a> {
    state: &'a Mutex<State>,
    key: Option<Key>,
    count: i32,
    prev_last_at: DateTime<Utc>,
    now: DateTime<Utc>,
}

impl FlushGuard<'_> {
    fn commit(&mut self) {
        self.key = None;
    }

    fn rollback(&mut self) {
        let Some(key) = self.key.take() else {
            return;
        };
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(bucket) = state.buckets.get_mut(&key) {
            bucket.pending = bucket.pending.saturating_add(self.count);
            bucket.next_flush = self.prev_last_at.min(self.now);
        }
    }
}

impl Drop for FlushGuard<'_> {
    fn drop(&mut self) {
        self.rollback();
    }
}

pub(crate) struct RejectionAggregator {
    state: Mutex<State>,
}

impl Default for RejectionAggregator {
    fn default() -> Self {
        Self::with_max_seen(MAX_SEEN_EVENT_IDS)
    }
}

impl RejectionAggregator {
    pub(super) fn with_max_seen(max_seen: usize) -> Self {
        Self {
            state: Mutex::new(State {
                buckets: HashMap::new(),
                seen: SeenIds::new(max_seen),
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn seen_len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .seen
            .entries
            .len()
    }

    #[cfg(test)]
    pub(super) fn bucket_len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .buckets
            .len()
    }

    pub(super) async fn record(
        &self,
        pool: &PgPool,
        record: RejectionRecord,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let count = record.occurrences.max(1);
        let base_key = Key {
            kind: record.kind,
            service: record.service,
            method: record.method,
            route: record.route,
            reason: record.reason,
            session_id: record.session_id,
        };
        let window = Duration::seconds(WINDOW_SECONDS);

        loop {
            let action = {
                let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(ref event_id) = record.event_id {
                    match state.seen.lookup(event_id, now) {
                        SeenLookup::Confirmed => return Ok(()),
                        SeenLookup::InFlight(rx) => Action::WaitInFlight(rx),
                        SeenLookup::New => plan_record(
                            &mut state,
                            base_key.clone(),
                            record.event_id.clone(),
                            record.agent_label.clone(),
                            count,
                            record.at,
                            now,
                            window,
                        ),
                    }
                } else {
                    plan_record(
                        &mut state,
                        base_key.clone(),
                        None,
                        record.agent_label.clone(),
                        count,
                        record.at,
                        now,
                        window,
                    )
                }
            };

            match action {
                Action::WaitInFlight(mut rx) => {
                    if rx
                        .wait_for(Option::is_some)
                        .await
                        .is_ok_and(|value| *value == Some(true))
                    {
                        return Ok(());
                    }
                }
                Action::Aggregated => return Ok(()),
                Action::WriteImmediate {
                    key,
                    event,
                    event_id,
                    tx,
                } => {
                    let mut guard = InFlightGuard {
                        state: &self.state,
                        key: Some(key),
                        event_id,
                        now,
                        tx,
                    };
                    store::insert_event(pool, &event).await?;
                    guard.commit();
                    return Ok(());
                }
                Action::FlushWindow {
                    key,
                    event,
                    count,
                    prev_last_at,
                } => {
                    let mut guard = FlushGuard {
                        state: &self.state,
                        key: Some(key),
                        count,
                        prev_last_at,
                        now,
                    };
                    store::insert_event(pool, &event).await?;
                    guard.commit();
                    return Ok(());
                }
            }
        }
    }

    pub(super) async fn flush_due(
        &self,
        pool: &PgPool,
        now: DateTime<Utc>,
    ) -> Result<usize, sqlx::Error> {
        let window = Duration::seconds(WINDOW_SECONDS);
        let due = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            state.seen.prune_expired(now);
            let mut due = Vec::new();
            state.buckets.retain(|key, bucket| {
                if now < bucket.next_flush {
                    return true;
                }
                if bucket.pending == 0 {
                    return false;
                }
                let count = bucket.pending;
                let last_at = bucket.last_at;
                let event = build_event(key, bucket, count, last_at, None);
                bucket.pending = 0;
                bucket.next_flush = now + window;
                due.push((key.clone(), event, count, last_at));
                true
            });
            due
        };

        let mut flushed = 0;
        let mut last_error = None;
        for (key, event, count, last_at) in due {
            match store::insert_event(pool, &event).await {
                Ok(()) => flushed += 1,
                Err(error) => {
                    let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(bucket) = state.buckets.get_mut(&key) {
                        bucket.pending = bucket.pending.saturating_add(count);
                        bucket.next_flush = last_at.min(now);
                    }
                    last_error = Some(error);
                }
            }
        }
        if let Some(error) = last_error {
            return Err(error);
        }
        Ok(flushed)
    }

    pub(super) async fn flush_all(&self, pool: &PgPool) -> Result<usize, sqlx::Error> {
        let entries: Vec<(Key, Bucket)> = {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut state.buckets).into_iter().collect()
        };
        let mut flushed = 0;
        let mut last_error = None;
        for (key, bucket) in entries {
            if bucket.pending <= 0 {
                continue;
            }
            let event = build_event(&key, &bucket, bucket.pending, bucket.last_at, None);
            match store::insert_event(pool, &event).await {
                Ok(()) => flushed += 1,
                Err(error) => {
                    let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                    state
                        .buckets
                        .entry(key)
                        .and_modify(|existing| {
                            existing.pending = existing.pending.saturating_add(bucket.pending);
                            existing.next_flush = bucket.last_at;
                        })
                        .or_insert(bucket);
                    last_error = Some(error);
                }
            }
        }
        if let Some(error) = last_error {
            return Err(error);
        }
        Ok(flushed)
    }
}

#[allow(clippy::too_many_arguments)]
fn plan_record(
    state: &mut State,
    mut key: Key,
    event_id: Option<String>,
    agent_label: Option<String>,
    count: i32,
    at: DateTime<Utc>,
    now: DateTime<Utc>,
    window: Duration,
) -> Action {
    if key.kind == Kind::Reject && !state.buckets.contains_key(&key) {
        let session_buckets = state
            .buckets
            .keys()
            .filter(|existing| {
                existing.kind == Kind::Reject
                    && existing.service == key.service
                    && existing.session_id == key.session_id
            })
            .count();
        if session_buckets >= MAX_REJECT_BUCKETS_PER_SESSION {
            key.method = None;
            key.route = Some("*".to_string());
            key.reason = "other".to_string();
        }
    }
    match state.buckets.get_mut(&key) {
        None => {
            let bucket = Bucket {
                next_flush: now + window,
                pending: 0,
                last_at: at,
                agent_label,
            };
            let event = build_event(&key, &bucket, count, at, event_id.clone());
            let tx = event_id
                .clone()
                .map(|id| state.seen.insert_in_flight(id, now));
            state.buckets.insert(key.clone(), bucket);
            Action::WriteImmediate {
                key,
                event,
                event_id,
                tx,
            }
        }
        Some(bucket) if now < bucket.next_flush => {
            bucket.pending = bucket.pending.saturating_add(count);
            bucket.last_at = at;
            if let Some(id) = event_id {
                state.seen.insert_confirmed(id, now);
            }
            Action::Aggregated
        }
        Some(bucket) if bucket.pending == 0 => {
            bucket.next_flush = now + window;
            bucket.last_at = at;
            let event = build_event(&key, bucket, count, at, event_id.clone());
            let tx = event_id
                .clone()
                .map(|id| state.seen.insert_in_flight(id, now));
            Action::WriteImmediate {
                key,
                event,
                event_id,
                tx,
            }
        }
        Some(bucket) => {
            let flushed_count = bucket.pending;
            let prev_last_at = bucket.last_at;
            let event = build_event(&key, bucket, flushed_count, prev_last_at, None);
            bucket.pending = count;
            bucket.last_at = at;
            bucket.next_flush = now + window;
            if let Some(id) = event_id {
                state.seen.insert_confirmed(id, now);
            }
            Action::FlushWindow {
                key,
                event,
                count: flushed_count,
                prev_last_at,
            }
        }
    }
}

fn build_event(
    key: &Key,
    bucket: &Bucket,
    occurrences: i32,
    at: DateTime<Utc>,
    event_id: Option<String>,
) -> Event {
    let mut event = Event::issuer(key.kind, key.session_id.as_deref(), at);
    if let Some(id) = event_id {
        event.event_id = id;
    }
    event.service = key.service.to_string();
    event.agent_label = bucket.agent_label.clone();
    event.method = key.method.clone();
    event.route = key.route.clone();
    event.category = (!key.reason.is_empty()).then(|| key.reason.clone());
    event.occurrences = occurrences;
    event
}
