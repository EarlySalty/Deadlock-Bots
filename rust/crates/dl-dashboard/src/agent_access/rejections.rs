use std::collections::HashMap;
use std::sync::Mutex;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;

use super::event::{Event, Kind};
use super::store;

pub(super) const WINDOW_SECONDS: i64 = 60;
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
    Aggregated,
    WriteImmediate {
        key: Key,
        event: Event,
        count: i32,
    },
    FlushWindow {
        key: Key,
        event: Event,
        count: i32,
        prev_last_at: DateTime<Utc>,
    },
}

#[derive(Default)]
pub(crate) struct RejectionAggregator {
    buckets: Mutex<HashMap<Key, Bucket>>,
}

impl RejectionAggregator {
    pub(super) async fn record(
        &self,
        pool: &PgPool,
        record: RejectionRecord,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let count = record.occurrences.max(1);
        let mut key = Key {
            kind: record.kind,
            service: record.service,
            method: record.method,
            route: record.route,
            reason: record.reason,
            session_id: record.session_id,
        };
        let window = Duration::seconds(WINDOW_SECONDS);
        let action = {
            let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
            if key.kind == Kind::Reject && !map.contains_key(&key) {
                let session_buckets = map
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
            match map.get_mut(&key) {
                None => {
                    let bucket = Bucket {
                        next_flush: now + window,
                        pending: 0,
                        last_at: record.at,
                        agent_label: record.agent_label,
                    };
                    let event = build_event(&key, &bucket, count, record.at, record.event_id);
                    map.insert(key.clone(), bucket);
                    Action::WriteImmediate { key, event, count }
                }
                Some(bucket) if now < bucket.next_flush => {
                    bucket.pending = bucket.pending.saturating_add(count);
                    bucket.last_at = record.at;
                    Action::Aggregated
                }
                Some(bucket) if bucket.pending == 0 => {
                    bucket.next_flush = now + window;
                    bucket.last_at = record.at;
                    let event = build_event(&key, bucket, count, record.at, record.event_id);
                    Action::WriteImmediate { key, event, count }
                }
                Some(bucket) => {
                    let flushed_count = bucket.pending;
                    let prev_last_at = bucket.last_at;
                    let event = build_event(&key, bucket, flushed_count, prev_last_at, None);
                    bucket.pending = count;
                    bucket.last_at = record.at;
                    bucket.next_flush = now + window;
                    Action::FlushWindow {
                        key,
                        event,
                        count: flushed_count,
                        prev_last_at,
                    }
                }
            }
        };

        match action {
            Action::Aggregated => Ok(()),
            Action::WriteImmediate { key, event, count } => {
                if let Err(error) = store::insert_event(pool, &event).await {
                    let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(bucket) = map.get_mut(&key) {
                        if bucket.pending == 0 {
                            map.remove(&key);
                        } else {
                            bucket.pending = bucket.pending.saturating_add(count);
                            bucket.next_flush = now;
                        }
                    }
                    return Err(error);
                }
                Ok(())
            }
            Action::FlushWindow {
                key,
                event,
                count,
                prev_last_at,
            } => {
                if let Err(error) = store::insert_event(pool, &event).await {
                    let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(bucket) = map.get_mut(&key) {
                        bucket.pending = bucket.pending.saturating_add(count);
                        bucket.next_flush = prev_last_at;
                    }
                    return Err(error);
                }
                Ok(())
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
            let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
            let mut due = Vec::new();
            map.retain(|key, bucket| {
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
                    let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(bucket) = map.get_mut(&key) {
                        bucket.pending = bucket.pending.saturating_add(count);
                        bucket.next_flush = last_at;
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
            let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut *map).into_iter().collect()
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
                    let mut map = self.buckets.lock().unwrap_or_else(|p| p.into_inner());
                    map.entry(key)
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
