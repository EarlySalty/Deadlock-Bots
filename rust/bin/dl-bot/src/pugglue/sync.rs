use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio::sync::{Mutex, Notify};

use super::api::{AnchorWrite, ApiError, PugClient, SyncSnapshot};
use super::render::{self, Rendered, Slot, MIRROR_CHANNEL_ID};

const FAST_POLL: Duration = Duration::from_secs(5);
const SLOW_POLL: Duration = Duration::from_secs(30);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortError {
    NotFound,
    Other(String),
}

impl std::fmt::Display for PortError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PortError::NotFound => write!(f, "Nachricht nicht gefunden"),
            PortError::Other(detail) => write!(f, "{detail}"),
        }
    }
}

#[async_trait::async_trait]
pub trait DiscordPort: Send + Sync {
    async fn send(&self, channel_id: u64, body: &Map<String, Value>) -> Result<u64, PortError>;
    async fn edit(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), PortError>;
    async fn delete(&self, channel_id: u64, message_id: u64) -> Result<(), PortError>;
    async fn find_marker(&self, channel_id: u64, marker: &str) -> Result<Option<u64>, PortError>;
}

#[async_trait::async_trait]
pub trait AnchorStore: Send + Sync {
    async fn snapshot(&self) -> Result<SyncSnapshot, ApiError>;
    async fn write_anchor(&self, anchor: &AnchorWrite) -> Result<(), ApiError>;
}

#[async_trait::async_trait]
impl AnchorStore for PugClient {
    async fn snapshot(&self) -> Result<SyncSnapshot, ApiError> {
        self.sync().await
    }

    async fn write_anchor(&self, anchor: &AnchorWrite) -> Result<(), ApiError> {
        PugClient::write_anchor(self, anchor).await
    }
}

type Key = (Slot, i64);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Placed {
    channel_id: u64,
    message_id: u64,
    hash: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickReport {
    pub sent: usize,
    pub edited: usize,
    pub deleted: usize,
    pub failures: usize,
    pub deferred: usize,
    pub fast: bool,
}

#[derive(Debug, Clone)]
struct Failure {
    attempts: u32,
    retry_at: Instant,
    error: String,
}

pub struct Syncer {
    store: Arc<dyn AnchorStore>,
    port: Arc<dyn DiscordPort>,
    unanchored: Mutex<HashMap<Key, Placed>>,
    absent: Mutex<HashSet<Key>>,
    failing: Mutex<HashMap<Key, Failure>>,
}

impl Syncer {
    pub fn new(store: Arc<dyn AnchorStore>, port: Arc<dyn DiscordPort>) -> Self {
        Self {
            store,
            port,
            unanchored: Mutex::new(HashMap::new()),
            absent: Mutex::new(HashSet::new()),
            failing: Mutex::new(HashMap::new()),
        }
    }

    pub async fn tick(&self) -> Result<TickReport, ApiError> {
        self.tick_at(Instant::now()).await
    }

    pub(super) async fn tick_at(&self, now: Instant) -> Result<TickReport, ApiError> {
        let snapshot = self.store.snapshot().await?;
        let mut report = TickReport {
            fast: snapshot
                .tournaments
                .iter()
                .any(|t| !t.terminal && matches!(t.phase.as_str(), "captain_pick" | "checkin")),
            ..TickReport::default()
        };
        let anchors = anchor_map(&snapshot);
        let gone: Vec<(&str, i64)> = snapshot
            .gone
            .iter()
            .map(|g| (g.entity_kind.as_str(), g.entity_id))
            .collect();
        let mut seen = HashSet::new();
        for (key, rendered) in desired(&snapshot) {
            if gone.contains(&(key.0.entity_kind(), key.1)) {
                continue;
            }
            seen.insert(key);
            if self.deferred(key, now).await {
                report.deferred += 1;
                continue;
            }
            let outcome = self.reconcile(key, &rendered, anchors.get(&key)).await;
            self.settle(key, outcome, now, &mut report).await;
        }
        let tournaments: HashMap<_, _> = snapshot
            .tournaments
            .iter()
            .map(|tournament| (tournament.id, tournament))
            .collect();
        let mut placed_slots = anchors.clone();
        placed_slots.extend(self.unanchored.lock().await.clone());
        for (key, placed) in &placed_slots {
            if seen.contains(key) {
                continue;
            }
            let removed = gone.contains(&(key.0.entity_kind(), key.1));
            let tournament = if removed || key.0 == Slot::Request {
                None
            } else {
                tournaments.get(&key.1)
            };
            if !removed && tournament.is_none() {
                continue;
            }
            seen.insert(*key);
            if self.deferred(*key, now).await {
                report.deferred += 1;
                continue;
            }
            let outcome = match (key.0, tournament) {
                (Slot::Teams, Some(tournament)) => {
                    let rendered = render::inactive_teams(tournament);
                    self.reconcile(*key, &rendered, anchors.get(key)).await
                }
                _ => self.retire(*key, placed).await,
            };
            self.settle(*key, outcome, now, &mut report).await;
        }
        self.failing
            .lock()
            .await
            .retain(|key, _| seen.contains(key));
        self.absent.lock().await.retain(|key| seen.contains(key));
        Ok(report)
    }

    async fn deferred(&self, key: Key, now: Instant) -> bool {
        self.failing
            .lock()
            .await
            .get(&key)
            .is_some_and(|failure| now < failure.retry_at)
    }

    async fn settle(
        &self,
        key: Key,
        outcome: Result<Change, String>,
        now: Instant,
        report: &mut TickReport,
    ) {
        let mut failing = self.failing.lock().await;
        match outcome {
            Ok(change) => {
                if let Some(failure) = failing.remove(&key) {
                    tracing::info!(
                        slot = key.0.as_str(),
                        entity_id = key.1,
                        attempts = failure.attempts,
                        "PUG-Spiegel: Eintrag wieder synchron"
                    );
                }
                count(report, change);
            }
            Err(error) => {
                report.failures += 1;
                let failure = failing.entry(key).or_insert_with(|| Failure {
                    attempts: 0,
                    retry_at: now,
                    error: String::new(),
                });
                failure.attempts = failure.attempts.saturating_add(1);
                let delay = retry_delay(failure.attempts);
                failure.retry_at = now + delay;
                if failure.error == error {
                    tracing::debug!(
                        slot = key.0.as_str(),
                        entity_id = key.1,
                        attempts = failure.attempts,
                        retry_in_secs = delay.as_secs(),
                        %error,
                        "PUG-Spiegel: Eintrag weiter fehlerhaft"
                    );
                } else {
                    tracing::warn!(
                        slot = key.0.as_str(),
                        entity_id = key.1,
                        attempts = failure.attempts,
                        retry_in_secs = delay.as_secs(),
                        %error,
                        "PUG-Spiegel in Discord nicht aktualisiert"
                    );
                    failure.error = error;
                }
            }
        }
    }

    async fn reconcile(
        &self,
        key: Key,
        rendered: &Rendered,
        anchored: Option<&Placed>,
    ) -> Result<Change, String> {
        let pending = self.unanchored.lock().await.get(&key).cloned();
        let current = match (anchored, pending) {
            (Some(anchor), Some(pending)) if pending.message_id == anchor.message_id => {
                self.unanchored.lock().await.remove(&key);
                Some(anchor.clone())
            }
            (_, Some(pending)) => Some(pending),
            (Some(anchor), None) => Some(anchor.clone()),
            (None, None) => None,
        };
        let current = match current {
            Some(placed) => placed,
            None if !rendered.may_create => match self.locate_stale(key).await? {
                Some(found) => found,
                None => return Ok(Change::None),
            },
            None => match self.locate(key).await? {
                Some(found) => found,
                None => return self.post(key, rendered, None).await,
            },
        };
        if current.hash == rendered.hash {
            if anchored != Some(&current) {
                self.anchor(key, &current).await?;
            }
            return Ok(Change::None);
        }
        match self
            .port
            .edit(current.channel_id, current.message_id, &rendered.body)
            .await
        {
            Ok(()) => {
                let next = Placed {
                    hash: rendered.hash.clone(),
                    ..current
                };
                self.remember(key, &next).await;
                self.anchor(key, &next).await?;
                Ok(Change::Edited)
            }
            Err(PortError::NotFound) if !rendered.may_create => {
                self.forget(key, &current, anchored.is_some()).await
            }
            Err(PortError::NotFound) => self.post(key, rendered, Some(current.message_id)).await,
            Err(PortError::Other(error)) => Err(format!("Bearbeiten: {error}")),
        }
    }

    async fn locate_stale(&self, key: Key) -> Result<Option<Placed>, String> {
        if self.absent.lock().await.contains(&key) {
            return Ok(None);
        }
        let found = self.locate(key).await?;
        if found.is_none() {
            self.absent.lock().await.insert(key);
        }
        Ok(found)
    }

    async fn forget(&self, key: Key, placed: &Placed, anchored: bool) -> Result<Change, String> {
        if anchored {
            self.delete_anchor(key, placed).await?;
        }
        self.unanchored.lock().await.remove(&key);
        self.absent.lock().await.insert(key);
        Ok(Change::None)
    }

    async fn locate(&self, key: Key) -> Result<Option<Placed>, String> {
        let marker = render::marker(key.0, key.1);
        let found = self
            .port
            .find_marker(MIRROR_CHANNEL_ID, &marker)
            .await
            .map_err(|error| format!("Markersuche: {error}"))?;
        Ok(found.map(|message_id| Placed {
            channel_id: MIRROR_CHANNEL_ID,
            message_id,
            hash: String::new(),
        }))
    }

    async fn post(
        &self,
        key: Key,
        rendered: &Rendered,
        previous: Option<u64>,
    ) -> Result<Change, String> {
        let nonce = render::nonce(key.0, key.1, previous);
        let message_id = self
            .port
            .send(
                MIRROR_CHANNEL_ID,
                &rendered.create_body(&nonce, previous.is_none()),
            )
            .await
            .map_err(|error| format!("Senden: {error}"))?;
        let placed = Placed {
            channel_id: MIRROR_CHANNEL_ID,
            message_id,
            hash: rendered.hash.clone(),
        };
        self.remember(key, &placed).await;
        self.anchor(key, &placed).await?;
        Ok(Change::Sent)
    }

    async fn retire(&self, key: Key, placed: &Placed) -> Result<Change, String> {
        let change = if key.0 == Slot::Teams {
            self.close_teams(key, placed).await?
        } else {
            match self.port.delete(placed.channel_id, placed.message_id).await {
                Ok(()) => Change::Deleted,
                Err(PortError::NotFound) => Change::None,
                Err(PortError::Other(error)) => return Err(format!("Löschen: {error}")),
            }
        };
        self.delete_anchor(key, placed).await?;
        self.unanchored.lock().await.remove(&key);
        Ok(change)
    }

    async fn close_teams(&self, key: Key, placed: &Placed) -> Result<Change, String> {
        let rendered = render::retired_teams(key.1);
        if placed.hash == rendered.hash {
            return Ok(Change::None);
        }
        match self
            .port
            .edit(placed.channel_id, placed.message_id, &rendered.body)
            .await
        {
            Ok(()) => Ok(Change::Edited),
            Err(PortError::NotFound) => Ok(Change::None),
            Err(PortError::Other(error)) => Err(format!("Bearbeiten: {error}")),
        }
    }

    async fn delete_anchor(&self, key: Key, placed: &Placed) -> Result<(), String> {
        self.store
            .write_anchor(&AnchorWrite {
                entity_kind: key.0.entity_kind().to_string(),
                entity_id: key.1,
                slot: key.0.as_str().to_string(),
                channel_id: placed.channel_id.to_string(),
                message_id: placed.message_id.to_string(),
                render_hash: if placed.hash.is_empty() {
                    "gone".to_string()
                } else {
                    placed.hash.clone()
                },
                delete: true,
            })
            .await
            .map_err(|error| format!("Anker löschen: {error}"))
    }

    async fn remember(&self, key: Key, placed: &Placed) {
        self.unanchored.lock().await.insert(key, placed.clone());
    }

    async fn anchor(&self, key: Key, placed: &Placed) -> Result<(), String> {
        self.store
            .write_anchor(&AnchorWrite {
                entity_kind: key.0.entity_kind().to_string(),
                entity_id: key.1,
                slot: key.0.as_str().to_string(),
                channel_id: placed.channel_id.to_string(),
                message_id: placed.message_id.to_string(),
                render_hash: placed.hash.clone(),
                delete: false,
            })
            .await
            .map_err(|error| format!("Anker speichern: {error}"))?;
        self.unanchored.lock().await.remove(&key);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    None,
    Sent,
    Edited,
    Deleted,
}

fn count(report: &mut TickReport, change: Change) {
    match change {
        Change::Sent => report.sent += 1,
        Change::Edited => report.edited += 1,
        Change::Deleted => report.deleted += 1,
        Change::None => {}
    }
}

fn retry_delay(attempts: u32) -> Duration {
    let doublings = attempts.saturating_sub(1).min(8);
    FAST_POLL.saturating_mul(1 << doublings).min(MAX_BACKOFF)
}

fn anchor_map(snapshot: &SyncSnapshot) -> BTreeMap<Key, Placed> {
    snapshot
        .anchors
        .iter()
        .filter_map(|anchor| {
            let slot = Slot::parse(&anchor.slot)?;
            if slot.entity_kind() != anchor.entity_kind {
                return None;
            }
            Some((
                (slot, anchor.entity_id),
                Placed {
                    channel_id: anchor.channel_id.parse().ok()?,
                    message_id: anchor.message_id.parse().ok()?,
                    hash: anchor.render_hash.clone(),
                },
            ))
        })
        .collect()
}

fn desired(snapshot: &SyncSnapshot) -> Vec<(Key, Rendered)> {
    let mut out = Vec::new();
    for request in &snapshot.requests {
        out.push(((Slot::Request, request.id), render::request(request)));
    }
    for tournament in &snapshot.tournaments {
        out.push(((Slot::Signup, tournament.id), render::signup(tournament)));
        if let Some(rendered) = render::captain_pick(tournament) {
            out.push(((Slot::CaptainPick, tournament.id), rendered));
        }
        if let Some(rendered) = render::teams(tournament) {
            out.push(((Slot::Teams, tournament.id), rendered));
        }
    }
    out
}

pub fn spawn(syncer: Arc<Syncer>, wake: Arc<Notify>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut backoff = SLOW_POLL;
        let mut last_error: Option<String> = None;
        loop {
            let delay = match syncer.tick().await {
                Ok(report) => {
                    if last_error.take().is_some() {
                        tracing::info!("PUG-Spiegel: Turnier-API wieder erreichbar");
                    }
                    if report.sent + report.edited + report.deleted > 0 {
                        tracing::info!(
                            sent = report.sent,
                            edited = report.edited,
                            deleted = report.deleted,
                            failures = report.failures,
                            "PUG-Spiegel aktualisiert"
                        );
                    }
                    backoff = SLOW_POLL;
                    if report.fast || report.failures > 0 {
                        FAST_POLL
                    } else {
                        SLOW_POLL
                    }
                }
                Err(error) => {
                    let text = error.to_string();
                    if last_error.as_deref() != Some(text.as_str()) {
                        tracing::warn!(error = %text, "PUG-Spiegel: Sync fehlgeschlagen");
                    }
                    last_error = Some(text);
                    let delay = backoff;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    delay
                }
            };
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = wake.notified() => {}
            }
        }
    })
}
