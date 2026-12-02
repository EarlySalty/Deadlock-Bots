use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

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
    pub fast: bool,
}

pub struct Syncer {
    store: Arc<dyn AnchorStore>,
    port: Arc<dyn DiscordPort>,
    unanchored: Mutex<HashMap<Key, Placed>>,
}

impl Syncer {
    pub fn new(store: Arc<dyn AnchorStore>, port: Arc<dyn DiscordPort>) -> Self {
        Self {
            store,
            port,
            unanchored: Mutex::new(HashMap::new()),
        }
    }

    pub async fn tick(&self) -> Result<TickReport, ApiError> {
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
        for (key, rendered) in desired(&snapshot) {
            if gone.contains(&(key.0.entity_kind(), key.1)) {
                continue;
            }
            let outcome = self.reconcile(key, &rendered, anchors.get(&key)).await;
            tally(&mut report, outcome);
        }
        for (key, placed) in &anchors {
            if gone.contains(&(key.0.entity_kind(), key.1)) {
                let outcome = self.retire(*key, placed).await;
                tally(&mut report, outcome);
            }
        }
        Ok(report)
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
            None if !rendered.may_create => return Ok(Change::None),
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
            Err(PortError::NotFound) => self.post(key, rendered, Some(current.message_id)).await,
            Err(PortError::Other(error)) => Err(format!("Bearbeiten: {error}")),
        }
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
        let mut change = Change::None;
        if key.0 != Slot::Teams {
            match self.port.delete(placed.channel_id, placed.message_id).await {
                Ok(()) => change = Change::Deleted,
                Err(PortError::NotFound) => {}
                Err(PortError::Other(error)) => return Err(format!("Löschen: {error}")),
            }
        }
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
            .map_err(|error| format!("Anker löschen: {error}"))?;
        self.unanchored.lock().await.remove(&key);
        Ok(change)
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

fn tally(report: &mut TickReport, outcome: Result<Change, String>) {
    match outcome {
        Ok(Change::Sent) => report.sent += 1,
        Ok(Change::Edited) => report.edited += 1,
        Ok(Change::Deleted) => report.deleted += 1,
        Ok(Change::None) => {}
        Err(error) => {
            report.failures += 1;
            tracing::warn!(%error, "PUG-Spiegel in Discord nicht aktualisiert");
        }
    }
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
