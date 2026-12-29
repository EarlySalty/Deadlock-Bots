use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::{mpsc, Mutex};
use tokio::time::{Instant, MissedTickBehavior};

use super::{
    edit_body, lane_panel_components, post_body, LaneMode, LanePanelState, LanePanelView, OwnedLane,
};
use crate::router;
use crate::tempvoice::engine::TempVoiceEngine;
use crate::tempvoice::interface::{looks_missing_message, TempVoiceInterfacePort};
use crate::tempvoice::logic;
use crate::tempvoice::store::InterfaceRecord;

const SYNC_INTERVAL: Duration = Duration::from_secs(3);
const EDIT_RETRY_DELAY: Duration = Duration::from_secs(60);
const NEW_LANE_ATTEMPTS: u32 = 10;
const OFF_TOPIC_CATEGORY_ID: u64 = 1513468298728308757;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewLane {
    pub guild_id: u64,
    pub lane_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostOutcome {
    Posted(u64),
    Existing(u64),
    NotEligible,
    Failed,
}

struct Tracked {
    guild_id: u64,
    message_id: u64,
    shown: Option<Vec<Value>>,
    retry_at: Option<Instant>,
}

#[derive(Default)]
struct Panels {
    restored: bool,
    tracked: BTreeMap<u64, Tracked>,
    waiting: HashMap<u64, (u64, u32)>,
}

pub struct LanePanels {
    engine: Arc<TempVoiceEngine>,
    port: Arc<dyn TempVoiceInterfacePort>,
    lfg_channel_id: Option<u64>,
    panels: Mutex<Panels>,
    new_lanes: StdMutex<Option<mpsc::UnboundedReceiver<NewLane>>>,
}

impl LanePanels {
    pub fn new(
        engine: Arc<TempVoiceEngine>,
        port: Arc<dyn TempVoiceInterfacePort>,
        lfg_channel_id: Option<u64>,
    ) -> Arc<Self> {
        let (sender, receiver) = mpsc::unbounded_channel();
        engine.announce_new_lanes_to(sender);
        Arc::new(Self {
            engine,
            port,
            lfg_channel_id,
            panels: Mutex::new(Panels::default()),
            new_lanes: StdMutex::new(Some(receiver)),
        })
    }

    pub fn start(self: &Arc<Self>) {
        let receiver = self
            .new_lanes
            .lock()
            .ok()
            .and_then(|mut receiver| receiver.take());
        let Some(mut receiver) = receiver else {
            return;
        };
        let service = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(SYNC_INTERVAL);
            interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    new_lane = receiver.recv() => match new_lane {
                        Some(new_lane) => service.queue_new_lane(new_lane).await,
                        None => break,
                    },
                    _ = interval.tick() => service.sync().await,
                }
            }
        });
    }

    pub async fn queue_new_lane(&self, new_lane: NewLane) {
        self.panels
            .lock()
            .await
            .waiting
            .insert(new_lane.lane_id, (new_lane.guild_id, NEW_LANE_ATTEMPTS));
    }

    pub async fn sync(&self) {
        let (tracked, waiting) = {
            let mut panels = self.panels.lock().await;
            self.restore(&mut panels).await;
            (
                panels.tracked.keys().copied().collect::<Vec<_>>(),
                panels.waiting.keys().copied().collect::<Vec<_>>(),
            )
        };
        for lane_id in waiting {
            self.post_waiting(lane_id).await;
        }
        for lane_id in tracked {
            let mut panels = self.panels.lock().await;
            self.refresh(&mut panels, lane_id).await;
        }
    }

    pub async fn show_my_lane(&self, guild_id: u64, lane_id: u64) -> PostOutcome {
        let mut panels = self.panels.lock().await;
        self.restore(&mut panels).await;
        if let Some(tracked) = panels.tracked.get_mut(&lane_id) {
            tracked.shown = None;
            tracked.retry_at = None;
            self.refresh(&mut panels, lane_id).await;
        }
        let outcome = self.post(&mut panels, guild_id, lane_id).await;
        if !matches!(outcome, PostOutcome::Failed) {
            panels.waiting.remove(&lane_id);
        }
        outcome
    }

    async fn restore(&self, panels: &mut Panels) {
        if panels.restored {
            return;
        }
        let rows = match self.engine.store.lane_interface_messages().await {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "Lane-Panels konnten nicht gelesen werden");
                return;
            }
        };
        panels.restored = true;
        for row in rows {
            let Some(lane_id) = row.lane_id else {
                continue;
            };
            panels.tracked.insert(
                lane_id,
                Tracked {
                    guild_id: row.guild_id,
                    message_id: row.message_id,
                    shown: None,
                    retry_at: None,
                },
            );
        }
    }

    async fn post_waiting(&self, lane_id: u64) {
        let mut panels = self.panels.lock().await;
        if !panels.restored {
            return;
        }
        let Some((guild_id, attempts)) = panels.waiting.get(&lane_id).copied() else {
            return;
        };
        if self.owner_arrived(guild_id, lane_id).await {
            panels.waiting.remove(&lane_id);
            self.post(&mut panels, guild_id, lane_id).await;
        } else if attempts <= 1 {
            panels.waiting.remove(&lane_id);
            tracing::debug!(lane_id, "Lane-Panel: Owner ist nicht im Kanal angekommen");
        } else {
            panels.waiting.insert(lane_id, (guild_id, attempts - 1));
        }
    }

    async fn owner_arrived(&self, guild_id: u64, lane_id: u64) -> bool {
        let Some(owner_id) = self.engine.lane_owner(lane_id).await else {
            return false;
        };
        self.engine
            .port
            .channel_members(guild_id, lane_id)
            .await
            .contains(&owner_id)
    }

    async fn post(&self, panels: &mut Panels, guild_id: u64, lane_id: u64) -> PostOutcome {
        if let Some(tracked) = panels.tracked.get(&lane_id) {
            return PostOutcome::Existing(tracked.message_id);
        }
        if !panels.restored {
            return PostOutcome::Failed;
        }
        let Some(components) = self.render(guild_id, lane_id).await else {
            return PostOutcome::NotEligible;
        };
        let message_id = match self
            .port
            .post_rich(lane_id, post_body(components.clone()))
            .await
        {
            Ok(message_id) => message_id,
            Err(err) => {
                tracing::warn!(%err, lane_id, "Lane-Panel konnte nicht gepostet werden");
                return PostOutcome::Failed;
            }
        };
        let record = InterfaceRecord {
            guild_id,
            channel_id: lane_id,
            message_id,
            category_id: self.engine.port.channel_category(guild_id, lane_id).await,
            lane_id: Some(lane_id),
        };
        if let Err(err) = self.engine.store.record_interface_message(record).await {
            tracing::warn!(%err, lane_id, message_id, "Lane-Panel konnte nicht gespeichert werden");
        }
        panels.tracked.insert(
            lane_id,
            Tracked {
                guild_id,
                message_id,
                shown: Some(components),
                retry_at: None,
            },
        );
        PostOutcome::Posted(message_id)
    }

    async fn refresh(&self, panels: &mut Panels, lane_id: u64) {
        let Some(tracked) = panels.tracked.get(&lane_id) else {
            return;
        };
        let (guild_id, message_id) = (tracked.guild_id, tracked.message_id);
        if tracked.retry_at.is_some_and(|at| at > Instant::now()) {
            return;
        }
        if self.engine.lane_snapshot(lane_id).await.is_none() {
            if self
                .engine
                .port
                .channel_name(guild_id, lane_id)
                .await
                .is_none()
            {
                self.forget(panels, lane_id).await;
            }
            return;
        }
        let Some(components) = self.render(guild_id, lane_id).await else {
            return;
        };
        if panels
            .tracked
            .get(&lane_id)
            .is_some_and(|tracked| tracked.shown.as_ref() == Some(&components))
        {
            return;
        }
        let body: Map<String, Value> = edit_body(components.clone());
        match self.port.edit_rich(lane_id, message_id, body).await {
            Ok(()) => {
                if let Some(tracked) = panels.tracked.get_mut(&lane_id) {
                    tracked.shown = Some(components);
                    tracked.retry_at = None;
                }
            }
            Err(err) if looks_missing_message(&err) => self.forget(panels, lane_id).await,
            Err(err) => {
                tracing::warn!(%err, lane_id, message_id, "Lane-Panel konnte nicht editiert werden");
                if let Some(tracked) = panels.tracked.get_mut(&lane_id) {
                    tracked.retry_at = Some(Instant::now() + EDIT_RETRY_DELAY);
                }
            }
        }
    }

    async fn forget(&self, panels: &mut Panels, lane_id: u64) {
        panels.tracked.remove(&lane_id);
        if let Err(err) = self
            .engine
            .store
            .remove_lane_interface_record(lane_id)
            .await
        {
            tracing::warn!(%err, lane_id, "Lane-Panel-Eintrag konnte nicht entfernt werden");
        }
    }

    async fn is_panel_lane(&self, guild_id: u64, lane_id: u64) -> bool {
        let config = &self.engine.config;
        if config.fixed_lane_ids.contains(&lane_id) || config.staging_channels.contains(&lane_id) {
            return false;
        }
        self.engine.port.channel_category(guild_id, lane_id).await
            != Some(crate::rank::MONITORED_CATEGORY_ID)
    }

    async fn render(&self, guild_id: u64, lane_id: u64) -> Option<Vec<Value>> {
        let (base_name, category_id) = self.engine.lane_snapshot(lane_id).await?;
        if category_id == crate::rank::MONITORED_CATEGORY_ID
            || !self.is_panel_lane(guild_id, lane_id).await
        {
            return None;
        }
        let members = self.engine.port.channel_members(guild_id, lane_id).await;
        if members.is_empty() {
            return None;
        }
        let name = match self.engine.port.channel_name(guild_id, lane_id).await {
            Some(name) if !logic::has_live_suffix(&name) => logic::strip_suffixes(&name),
            _ => base_name,
        };
        let owner_id = self.engine.lane_owner(lane_id).await;
        let view = match owner_id.filter(|owner_id| members.contains(owner_id)) {
            Some(owner_id) => LanePanelView::Owned(
                self.owned_view(guild_id, lane_id, owner_id, &members, category_id)
                    .await,
            ),
            None => LanePanelView::Free {
                claim_ready: self.claim_ready(guild_id, lane_id, &members).await,
            },
        };
        Some(lane_panel_components(&LanePanelState {
            lane_id,
            name,
            view,
        }))
    }

    async fn claim_ready(&self, guild_id: u64, lane_id: u64, members: &[u64]) -> bool {
        for member in members {
            if self
                .engine
                .evaluate_claim(guild_id, lane_id, *member)
                .await
                .is_ok()
            {
                return true;
            }
        }
        false
    }

    async fn owned_view(
        &self,
        guild_id: u64,
        lane_id: u64,
        owner_id: u64,
        members: &[u64],
        category_id: u64,
    ) -> OwnedLane {
        let owner_name = self
            .engine
            .port
            .member_display_name(guild_id, owner_id)
            .await
            .unwrap_or_else(|| "Unbekannt".to_string());
        let limit = match self.engine.port.channel_user_limit(guild_id, lane_id).await {
            Some(limit) => limit,
            None => self.engine.default_limit_for_lane(lane_id).await,
        };
        let off_topic = category_id == OFF_TOPIC_CATEGORY_ID;
        let mode = if off_topic {
            Some(LaneMode {
                label: "Off Topic",
                emoji: None,
            })
        } else {
            self.engine.lane_mode(lane_id).await.and_then(mode_display)
        };
        let can_unban = match self.engine.store.list_bans(owner_id).await {
            Ok(bans) => !bans.is_empty(),
            Err(err) => {
                tracing::debug!(%err, lane_id, "Lane-Panel: Bannliste nicht lesbar");
                true
            }
        };
        OwnedLane {
            owner_name,
            member_count: members.len(),
            limit,
            mode,
            can_kick: members.iter().any(|member| *member != owner_id),
            can_unban,
            can_publish: self.lfg_channel_id.is_some()
                && !off_topic
                && !self.publish_blocked(lane_id, owner_id).await,
            lfg_channel_id: self.lfg_channel_id,
        }
    }

    async fn publish_blocked(&self, lane_id: u64, owner_id: u64) -> bool {
        let (Ok(lane_id), Ok(owner_id)) = (i64::try_from(lane_id), i64::try_from(owner_id)) else {
            return true;
        };
        let blocked = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM voice.lfg_posts
              WHERE lane_id = $1 OR (owner_id = $2 AND status IN ('creating', 'open')))",
        )
        .bind(lane_id)
        .bind(owner_id)
        .fetch_one(&self.engine.store.pool)
        .await;
        blocked.unwrap_or_else(|err| {
            tracing::warn!(%err, lane_id, "Lane-Panel: Gesuche nicht lesbar");
            true
        })
    }
}

fn mode_display(mode: &str) -> Option<LaneMode> {
    let (label, emoji) = match mode {
        "casual" => ("Casual", router::ROUTER_EMOJI_CASUAL),
        "ranked" => ("Ranked", router::ROUTER_EMOJI_RANKED),
        "street_brawl" => ("Street Brawl", router::ROUTER_EMOJI_BRAWL),
        _ => return None,
    };
    Some(LaneMode {
        label,
        emoji: Some(emoji),
    })
}
