//! Voice-Session-Tracking — Port von `cogs/voice_activity_tracker.py` (Kern).
//!
//! Semantik wie das Original:
//! - Sessions starten, sobald ≥ `min_users_for_tracking` AKTIVE (ungemutete
//!   oder in Grace befindliche) Nicht-Bots im Kanal sind.
//! - Mute/Deaf beendet die Aktivität; Mitglieder mit der Grace-Rolle bekommen
//!   eine Schonfrist (Standard 3 min), bevor die Session endet.
//! - Beim Ende: Punkte (1/Minute + Peak-Bonus), Upsert in `voice_stats`,
//!   History-Insert in `voice_session_log` (UTC-naive Timestamps,
//!   `%Y-%m-%d %H:%M:%S` — Vertrag mit Public-Stats/LFG).
//! - Privacy: Opt-outs (`user_privacy.opted_out`) werden nie getrackt.
//!
//! Bewusste 4a-Lücke (kommt mit 4b, vor dem Voice-Cutover): das
//! Feedback-DM-System nach der ersten Session sowie die Statistik-Commands.

mod reconcile;

use dl_discord::{FeatureKey, Scope};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDateTime, Utc};
use dl_central_db::kv;
use dl_discord::{Dispatcher, VoiceEvent};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};

use crate::db::{i64_to_i32, naive_utc, u64_to_i64, VoiceDbResult};

pub const KV_NAMESPACE: &str = "voice_cfg";
const VOICE_SESSION_LOG_ID_LOCK_KEY: i64 = -7_010_010_001;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackerConfig {
    pub min_users_for_tracking: i64,
    pub grace_period_duration: i64,
    pub session_timeout: i64,
    pub afk_timeout: i64,
    pub special_role_id: u64,
    pub max_sessions_per_user: i64,
}

impl Default for TrackerConfig {
    fn default() -> Self {
        Self {
            min_users_for_tracking: 2,
            grace_period_duration: 180,
            session_timeout: 300,
            afk_timeout: 1800,
            special_role_id: 1313624729466441769,
            max_sessions_per_user: 100,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TrackerConfigError {
    #[error("gespeicherte Konfiguration nicht lesbar: {0}")]
    Read(#[from] dl_central_db::CentralDbError),
    #[error("gespeicherte Konfiguration ist ungültig")]
    Invalid,
}

impl TrackerConfig {
    fn from_json(raw: &str, defaults: &Self) -> Result<Self, TrackerConfigError> {
        let data: serde_json::Map<String, Value> =
            serde_json::from_str(raw).map_err(|_| TrackerConfigError::Invalid)?;
        let int = |key: &str, default: i64| {
            let Some(value) = data.get(key) else {
                return Ok(default);
            };
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
                .ok_or(TrackerConfigError::Invalid)
        };
        Ok(Self {
            min_users_for_tracking: int("min_users_for_tracking", defaults.min_users_for_tracking)?,
            grace_period_duration: int("grace_period_duration", defaults.grace_period_duration)?,
            session_timeout: int("session_timeout", defaults.session_timeout)?,
            afk_timeout: int("afk_timeout", defaults.afk_timeout)?,
            special_role_id: int("special_role_id", defaults.special_role_id as i64)? as u64,
            max_sessions_per_user: int("max_sessions_per_user", defaults.max_sessions_per_user)?,
        })
    }

    fn to_json(&self) -> String {
        json!({
            "min_users_for_tracking": self.min_users_for_tracking,
            "grace_period_duration": self.grace_period_duration,
            "session_timeout": self.session_timeout,
            "afk_timeout": self.afk_timeout,
            "special_role_id": self.special_role_id,
            "max_sessions_per_user": self.max_sessions_per_user,
        })
        .to_string()
    }
}

/// Punkte: 1 pro Minute + Peak-Bonus (Referenzwerte aus CPython im Test).
pub fn calculate_points(seconds: i64, peak_users: i64) -> i64 {
    if seconds <= 0 {
        return 0;
    }
    let mut points = seconds / 60;
    if points > 0 {
        if peak_users >= 5 {
            points += (points / 10).max(1);
        } else if peak_users >= 3 {
            points += (points / 20).max(1);
        }
    }
    points.max(0)
}

/// Zustand eines Mitglieds im Voice-Kanal (vom Gateway-Cache geliefert).
#[derive(Debug, Clone, Default)]
pub struct VoiceMemberState {
    pub user_id: u64,
    pub display_name: String,
    pub is_bot: bool,
    pub is_afk_channel: bool,
    pub muted_or_deaf: bool,
    pub has_grace_role: bool,
}

/// Lesezugriff auf den Voice-Zustand — implementiert vom Gateway-Cache,
/// in Tests gemockt.
#[async_trait::async_trait]
pub trait VoiceSnapshot: Send + Sync {
    async fn guild_voice_snapshot(
        &self,
        _guild_id: u64,
    ) -> Option<dl_discord::voice_cache::GuildVoiceSnapshot> {
        None
    }

    async fn channel_states(
        &self,
        guild_id: u64,
        channel_id: u64,
        grace_role_id: u64,
    ) -> Vec<VoiceMemberState>;

    /// Kanal-Name für die Session-Historie (None → Platzhalter).
    async fn channel_name(&self, _guild_id: u64, _channel_id: u64) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone)]
struct Session {
    generation: u64,
    sequence: u64,
    user_id: u64,
    display_name: String,
    guild_id: u64,
    channel_id: u64,
    channel_name: String,
    start_time: NaiveDateTime,
    last_update: NaiveDateTime,
    peak_users: i64,
    user_counts: Vec<i64>,
    co_player_ids: BTreeSet<u64>,
}

#[derive(Debug, Clone)]
struct GracePeriod {
    started: NaiveDateTime,
}

#[derive(Default)]
struct TrackerState {
    generations: HashMap<u64, u64>,
    observed: HashMap<u64, NaiveDateTime>,
    sessions: HashMap<(u64, u64), Session>,
    grace: HashMap<(u64, u64), GracePeriod>,
    config_cache: HashMap<u64, TrackerConfig>,
    pending_channels: BTreeSet<(u64, u64)>,
}

#[async_trait::async_trait]
pub trait VoiceActivityObserver: Send + Sync {
    async fn observe_event(&self, event: &VoiceEvent);
    async fn observe_tick(&self);
    async fn invalidate(&self);
}

pub struct VoiceTracker {
    pool: PgPool,
    activity_observer: tokio::sync::RwLock<Option<Arc<dyn VoiceActivityObserver>>>,
    snapshot: Arc<dyn VoiceSnapshot>,
    state: tokio::sync::Mutex<TrackerState>,
    /// Feedback-DM-System (None = aus, wie Original mit VOICE_FEEDBACK_ENABLED=0).
    feedback: tokio::sync::RwLock<Option<Arc<crate::feedback::VoiceFeedback>>>,
}

impl VoiceTracker {
    pub fn new(pool: PgPool, snapshot: Arc<dyn VoiceSnapshot>) -> Arc<Self> {
        Arc::new(Self {
            pool,
            snapshot,
            activity_observer: tokio::sync::RwLock::new(None),
            state: tokio::sync::Mutex::new(TrackerState::default()),
            feedback: tokio::sync::RwLock::new(None),
        })
    }

    pub async fn set_activity_observer(&self, observer: Arc<dyn VoiceActivityObserver>) {
        *self.activity_observer.write().await = Some(observer);
    }

    pub async fn set_feedback(&self, feedback: Arc<crate::feedback::VoiceFeedback>) {
        *self.feedback.write().await = Some(feedback);
    }

    /// Konfiguration pro Guild aus kv_store (ns voice_cfg) — Default wird
    /// beim ersten Zugriff zurückgeschrieben (wie ConfigManager.get).
    pub async fn config(&self, guild_id: u64) -> Result<TrackerConfig, TrackerConfigError> {
        {
            let state = self.state.lock().await;
            if let Some(cfg) = state.config_cache.get(&guild_id) {
                return Ok(cfg.clone());
            }
        }
        let defaults = TrackerConfig::default();
        let key = guild_id.to_string();
        let cfg = match kv::get(&self.pool, KV_NAMESPACE, &key).await? {
            Some(raw) => TrackerConfig::from_json(&raw, &defaults)?,
            None => {
                if let Err(err) = self.store_config_value(guild_id, defaults.to_json()).await {
                    tracing::warn!(%err, guild_id, "VoiceTracker: Standardkonfiguration nicht gespeichert, nächster Zugriff versucht es erneut");
                    return Ok(defaults);
                }
                defaults
            }
        };
        self.state
            .lock()
            .await
            .config_cache
            .insert(guild_id, cfg.clone());
        Ok(cfg)
    }

    pub async fn store_config(
        &self,
        guild_id: u64,
        config: TrackerConfig,
    ) -> Result<(), dl_central_db::CentralDbError> {
        self.store_config_value(guild_id, config.to_json()).await?;
        self.state
            .lock()
            .await
            .config_cache
            .insert(guild_id, config);
        Ok(())
    }

    async fn store_config_value(
        &self,
        guild_id: u64,
        value: String,
    ) -> Result<(), dl_central_db::CentralDbError> {
        kv::set(&self.pool, KV_NAMESPACE, &guild_id.to_string(), &value).await
    }

    pub async fn active_session_count(&self) -> usize {
        self.state.lock().await.sessions.len()
    }

    pub async fn grace_period_count(&self) -> usize {
        self.state.lock().await.grace.len()
    }

    /// Laufende (Live-)Session eines Users in einer Guild, falls vorhanden:
    /// `(live_secs, peak_users)`. `live_secs` = Sekunden seit Session-Start
    /// (>=0), `peak_users` analog zu Pythons `peak_users or 1` mindestens 1.
    /// Basis für die Live-Felder von `!vstats`.
    pub async fn live_session(&self, user_id: u64, guild_id: u64) -> Option<(i64, i64)> {
        let state = self.state.lock().await;
        let session = state.sessions.get(&(user_id, guild_id))?;
        let live_secs = (Utc::now().naive_utc() - session.start_time)
            .num_seconds()
            .max(0);
        Some((live_secs, session.peak_users.max(1)))
    }

    /// Konfigurierte Grace-/Spezialrolle der Guild (für die Grace-Anzeige in
    /// `!vstats`). Geht über denselben Cache wie [`Self::config`].
    pub async fn special_role_id(&self, guild_id: u64) -> Result<u64, TrackerConfigError> {
        Ok(self.config(guild_id).await?.special_role_id)
    }

    async fn is_opted_out(&self, user_id: u64) -> Result<bool, sqlx::Error> {
        let Ok(user_id) = u64_to_i64("user_privacy.user_id", user_id) else {
            return Ok(false);
        };
        let opted_out = sqlx::query_scalar!(
            r#"
            SELECT opted_out
              FROM core.user_privacy
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(opted_out.unwrap_or(false))
    }

    async fn opted_out_among(&self, user_ids: &[u64]) -> Result<HashSet<u64>, sqlx::Error> {
        let ids: Vec<i64> = user_ids
            .iter()
            .filter_map(|&user_id| u64_to_i64("user_privacy.user_id", user_id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let rows = sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM core.user_privacy WHERE user_id = ANY($1) AND opted_out",
        )
        .bind(&ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .filter_map(|user_id| u64::try_from(user_id).ok())
            .collect())
    }

    /// Zentraler Event-Einstieg (Subscriber des Voice-Dispatchers).
    pub async fn handle_event(self: &Arc<Self>, event: VoiceEvent) {
        if let Some(observer) = self.activity_observer.read().await.clone() {
            observer.observe_event(&event).await;
        }
        // Queued events only wake the writer. The confirmed cache and gateway
        // observation sequence, never an old payload at processing time, decide.
        let (guild_id, user_id, channels) = match event {
            VoiceEvent::Join {
                guild_id,
                user_id,
                channel_id,
            }
            | VoiceEvent::Leave {
                guild_id,
                user_id,
                channel_id,
            }
            | VoiceEvent::Update {
                guild_id,
                user_id,
                channel_id,
                ..
            } => (guild_id, user_id, vec![channel_id]),
            VoiceEvent::Move {
                guild_id,
                user_id,
                from_channel_id,
                to_channel_id,
            } => (guild_id, user_id, vec![from_channel_id, to_channel_id]),
        };
        match self.is_opted_out(user_id).await {
            Ok(true) => {
                self.drop_runtime_state(user_id).await;
                return;
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%err, user_id, "VoiceTracker: Opt-out nicht lesbar");
            }
        }
        for channel in channels {
            self.update_channel(guild_id, channel).await;
        }
    }

    async fn visible_co_players(
        &self,
        co_player_ids: &BTreeSet<u64>,
    ) -> Result<Vec<u64>, sqlx::Error> {
        let ids: Vec<i64> = co_player_ids
            .iter()
            .filter_map(|id| i64::try_from(*id).ok())
            .collect();
        let hidden = dl_central_db::hidden_privacy_users(&self.pool, &ids).await?;
        Ok(ids
            .into_iter()
            .filter(|id| !hidden.contains(id))
            .filter_map(|id| u64::try_from(id).ok())
            .collect())
    }

    async fn drop_runtime_state(&self, user_id: u64) {
        let mut state = self.state.lock().await;
        state.sessions.retain(|(uid, _), _| *uid != user_id);
        state.grace.retain(|(uid, _), _| *uid != user_id);
    }

    async fn end_grace(&self, user_id: u64, guild_id: u64) {
        self.state.lock().await.grace.remove(&(user_id, guild_id));
    }

    /// Kern: Sessions im Kanal starten/aktualisieren/beenden
    /// (wie `update_channel_sessions`).
    pub async fn update_channel(self: &Arc<Self>, guild_id: u64, channel_id: u64) {
        if !self.apply_channel(guild_id, channel_id).await {
            self.state
                .lock()
                .await
                .pending_channels
                .insert((guild_id, channel_id));
        }
    }

    pub async fn retry_pending_channels(self: &Arc<Self>) {
        let pending = std::mem::take(&mut self.state.lock().await.pending_channels);
        for (guild_id, channel_id) in pending {
            self.update_channel(guild_id, channel_id).await;
        }
    }

    async fn apply_channel(self: &Arc<Self>, guild_id: u64, channel_id: u64) -> bool {
        let Some(snapshot) = self.snapshot.guild_voice_snapshot(guild_id).await else {
            return false;
        };
        if let Err(error) = self.reconcile_snapshot(&snapshot).await {
            tracing::debug!(%error, guild_id, "Voice-Fortschreibung wartet auf bestätigten Session-Abschluss");
            return false;
        }
        if !snapshot
            .members
            .values()
            .any(|current| *current == channel_id)
        {
            return true;
        }
        let cfg = match self.config(guild_id).await {
            Ok(cfg) => cfg,
            Err(err) => {
                tracing::warn!(%err, guild_id, channel_id, "VoiceTracker: Konfiguration nicht lesbar, Kanal bleibt unverändert und wird erneut verarbeitet");
                return false;
            }
        };
        let states = self
            .snapshot
            .channel_states(guild_id, channel_id, cfg.special_role_id)
            .await;
        if states.is_empty() {
            return true;
        }
        let now = snapshot.observed_at.min(Utc::now()).naive_utc();
        let channel_name = self
            .snapshot
            .channel_name(guild_id, channel_id)
            .await
            .unwrap_or_else(|| format!("Channel {channel_id}"));

        // Opt-outs vorab filtern (nie tracken)
        let mut filtered: Vec<VoiceMemberState> = states
            .into_iter()
            .filter(|member| {
                snapshot.members.get(&member.user_id) == Some(&channel_id)
                    && !member.is_bot
                    && !member.is_afk_channel
            })
            .collect();
        let candidate_ids: Vec<u64> = filtered.iter().map(|member| member.user_id).collect();
        let opted_out = match self.opted_out_among(&candidate_ids).await {
            Ok(opted_out) => opted_out,
            Err(err) => {
                tracing::warn!(%err, guild_id, channel_id, "VoiceTracker: Opt-out nicht lesbar, Kanal bleibt unverändert und wird erneut verarbeitet");
                return false;
            }
        };
        filtered.retain(|member| !opted_out.contains(&member.user_id));

        let mut to_finalize: Vec<(Session, NaiveDateTime)> = Vec::new();
        {
            let mut state = self.state.lock().await;
            if state.generations.get(&guild_id) != Some(&snapshot.generation)
                || state
                    .observed
                    .get(&guild_id)
                    .is_some_and(|latest| *latest > now)
            {
                return false;
            }

            for member in &filtered {
                let key = (member.user_id, guild_id);
                if member.muted_or_deaf && member.has_grace_role {
                    if let Some(started) = snapshot
                        .observations
                        .get(&member.user_id)
                        .and_then(|o| o.muted_since)
                    {
                        state.grace.insert(
                            key,
                            GracePeriod {
                                started: started.naive_utc(),
                            },
                        );
                    }
                } else {
                    state.grace.remove(&key);
                }
            }

            // aktiv = ungemutet ODER (Grace-Rolle && Grace läuft noch)
            let active: Vec<&VoiceMemberState> = filtered
                .iter()
                .filter(|m| {
                    if !m.muted_or_deaf {
                        return true;
                    }
                    if !m.has_grace_role {
                        return false;
                    }
                    state
                        .grace
                        .get(&(m.user_id, guild_id))
                        .map(|g| (now - g.started).num_seconds() <= cfg.grace_period_duration)
                        .unwrap_or(false)
                })
                .collect();
            let user_count = active.len() as i64;
            let active_ids: BTreeSet<u64> = active.iter().map(|m| m.user_id).collect();

            // Peak/Co-Player-Update für laufende Sessions der Aktiven
            for member in &active {
                if let Some(session) = state.sessions.get_mut(&(member.user_id, guild_id)) {
                    session.user_counts.push(user_count);
                    session.peak_users = session.peak_users.max(user_count);
                    session
                        .co_player_ids
                        .extend(active_ids.iter().filter(|id| **id != member.user_id));
                }
            }

            // Sessions starten, wenn genug aktive User da sind
            if user_count >= cfg.min_users_for_tracking {
                for member in &active {
                    let key = (member.user_id, guild_id);
                    state.sessions.entry(key).or_insert_with(|| Session {
                        generation: snapshot.generation,
                        sequence: snapshot
                            .observations
                            .get(&member.user_id)
                            .map_or(0, |o| o.sequence),
                        user_id: member.user_id,
                        display_name: member.display_name.clone(),
                        guild_id,
                        channel_id,
                        channel_name: channel_name.clone(),
                        start_time: now,
                        last_update: now,
                        peak_users: 1,
                        user_counts: Vec::new(),
                        co_player_ids: BTreeSet::new(),
                    });
                    if let Some(session) = state.sessions.get_mut(&key) {
                        session.last_update = now;
                    }
                }
            }

            // Nicht (mehr) aktive Kanal-Mitglieder: Session beenden
            for member in &filtered {
                let key = (member.user_id, guild_id);
                if !active_ids.contains(&member.user_id) {
                    if let Some(session) = state.sessions.remove(&key) {
                        let end = snapshot
                            .observations
                            .get(&member.user_id)
                            .and_then(|o| o.muted_since)
                            .map(|time| {
                                time.naive_utc()
                                    + chrono::Duration::seconds(if member.has_grace_role {
                                        cfg.grace_period_duration
                                    } else {
                                        0
                                    })
                            })
                            .unwrap_or(session.last_update)
                            .min(now);
                        to_finalize.push((session, end));
                    }
                    state.grace.remove(&key);
                }
            }
        }
        for (session, end) in to_finalize {
            self.finalize(session, end).await;
        }
        true
    }

    #[cfg(test)]
    async fn end_session(self: &Arc<Self>, user_id: u64, guild_id: u64, end_time: NaiveDateTime) {
        let snapshot = self.snapshot.guild_voice_snapshot(guild_id).await;
        let session = {
            let mut state = self.state.lock().await;
            state.grace.remove(&(user_id, guild_id));
            state.sessions.remove(&(user_id, guild_id))
        };
        if let Some(session) = session {
            let end_time = match snapshot {
                Some(snapshot) if snapshot.generation == session.generation => {
                    end_time.min(snapshot.observed_at.naive_utc())
                }
                _ => end_time.min(session.last_update),
            };
            self.finalize(session, end_time).await;
        }
    }

    /// Persistiert eine abgeschlossene Session (wie `_finalize_session`).
    async fn finalize(&self, session: Session, end_time: NaiveDateTime) {
        let seconds = (end_time - session.start_time).num_seconds().max(0);
        if seconds <= 0 {
            return;
        }
        // Erste Session? (VOR dem Insert prüfen, wie das Original)
        let check_user = session.user_id;
        let was_first_session = self.was_first_session(check_user).await;
        let points = calculate_points(seconds, session.peak_users.max(1));
        // Feedback-Daten VOR dem Move in den Write-Closure sichern
        let feedback_data = (
            session.guild_id,
            session.user_id,
            session.channel_id,
            session.channel_name.clone(),
            self.visible_co_players(&session.co_player_ids).await,
        );

        let result = self
            .persist_finalized_session(session, end_time, seconds, points)
            .await;
        if let Err(err) = result {
            tracing::error!(%err, user_id = check_user, "Voice-Session-Persistierung fehlgeschlagen");
            return;
        }
        let was_first_session = match was_first_session {
            Ok(was_first_session) => was_first_session,
            Err(err) => {
                tracing::warn!(%err, user_id = check_user, "Voice-Session: Vorgeschichte nicht lesbar, kein Feedback");
                return;
            }
        };
        let (guild_id, user_id, channel_id, channel_name, co_player_ids) = feedback_data;
        let co_player_ids = match co_player_ids {
            Ok(co_player_ids) => co_player_ids,
            Err(err) => {
                tracing::warn!(%err, user_id, "Voice-Session: Mitspieler nicht lesbar, kein Feedback");
                return;
            }
        };
        if let Some(feedback) = self.feedback.read().await.clone() {
            feedback
                .on_session_end(
                    guild_id,
                    user_id,
                    channel_id,
                    channel_name,
                    co_player_ids,
                    seconds,
                    was_first_session,
                )
                .await;
        }
    }

    /// Anzahl laufender Sessions (Diagnose/Tests).
    pub async fn active_sessions(&self) -> usize {
        self.state.lock().await.sessions.len()
    }

    /// Grace-Monitor-Tick: abgelaufene Schonfristen beenden (60s-Loop).
    pub async fn expire_grace_periods(self: &Arc<Self>) {
        let now = Utc::now().naive_utc();
        let expired: Vec<(u64, u64)> = {
            let state = self.state.lock().await;
            let mut expired = Vec::new();
            for ((user_id, guild_id), grace) in &state.grace {
                let cfg = state
                    .config_cache
                    .get(guild_id)
                    .cloned()
                    .unwrap_or_default();
                if (now - grace.started).num_seconds() >= cfg.grace_period_duration {
                    expired.push((*user_id, *guild_id));
                }
            }
            expired
        };
        for (user_id, guild_id) in expired {
            self.end_grace(user_id, guild_id).await;
        }
    }

    /// Cleanup-Tick: verwaiste Sessions finalisieren (5min-Loop).
    pub async fn cleanup_stale_sessions(self: &Arc<Self>) {
        let now = Utc::now().naive_utc();
        let stale: Vec<Session> = {
            let mut state = self.state.lock().await;
            let mut stale_keys = Vec::new();
            for (key, session) in &state.sessions {
                let timeout = state
                    .config_cache
                    .get(&session.guild_id)
                    .map(|c| c.session_timeout)
                    .unwrap_or_else(|| TrackerConfig::default().session_timeout);
                if (now - session.last_update).num_seconds() >= timeout {
                    stale_keys.push(*key);
                }
            }
            stale_keys
                .iter()
                .filter_map(|key| state.sessions.remove(key))
                .collect()
        };
        for session in stale {
            let end_time = session.last_update;
            self.finalize(session, end_time).await;
        }
    }

    /// Keep-Alive-Tick: echte Anwesenheit bestätigen, Geister konservativ schließen.
    pub async fn touch_sessions(&self) {
        self.reconcile_keepalive().await;
    }

    async fn was_first_session(&self, user_id: u64) -> VoiceDbResult<bool> {
        let user_id = u64_to_i64("voice_stats.user_id", user_id)?;
        let exists = sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM voice.voice_stats WHERE user_id = $1
                UNION ALL
                SELECT 1 FROM activity.voice_session_log WHERE user_id = $1
                LIMIT 1
            ) AS "exists!"
            "#,
            user_id,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(!exists)
    }

    async fn persist_finalized_session(
        &self,
        session: Session,
        end_time: NaiveDateTime,
        seconds: i64,
        points: i64,
    ) -> VoiceDbResult<()> {
        let user_id = u64_to_i64("voice_stats.user_id", session.user_id)?;
        let guild_id = u64_to_i64("voice_session_log.guild_id", session.guild_id)?;
        let channel_id = u64_to_i64("voice_session_log.channel_id", session.channel_id)?;
        let points_i32 = i64_to_i32("voice_session_log.points", points)?;
        let peak_users = i64_to_i32("voice_session_log.peak_users", session.peak_users)?;
        let started_at = naive_utc(session.start_time);
        let ended_at = naive_utc(end_time);
        let user_counts_json = serde_json::to_string(&session.user_counts)?;
        let co_player_ids = self.visible_co_players(&session.co_player_ids).await?;
        let co_player_ids_json = serde_json::to_string(&co_player_ids)?;

        let mut tx = self.pool.begin().await?;
        // Der bestehende Invite-Evidenztrigger schreibt im selben Vorgang.
        dl_central_db::platform_connections::lock_twitch_identity(&mut tx).await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tracing::info!(
                writer = "voice.finalized_session",
                user_id,
                "übersprungen wegen Opt-out"
            );
            tx.commit().await?;
            return Ok(());
        }
        sqlx::query!(
            r#"
            INSERT INTO voice.voice_stats (user_id, total_seconds, total_points, last_update)
            VALUES ($1, $2, $3, NOW())
            ON CONFLICT (user_id) DO UPDATE SET
                total_seconds = voice_stats.total_seconds + EXCLUDED.total_seconds,
                total_points = voice_stats.total_points + EXCLUDED.total_points,
                last_update = NOW()
            "#,
            user_id,
            seconds,
            points,
        )
        .execute(&mut *tx)
        .await?;

        lock_voice_session_ids(&mut tx).await?;
        let id = next_voice_session_log_id(&mut tx).await?;
        sqlx::query!(
            r#"
            INSERT INTO activity.voice_session_log (
                id, user_id, display_name, guild_id, channel_id, channel_name,
                started_at, ended_at, duration_seconds, points, peak_users,
                user_counts, co_player_ids
            )
            VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, $10, $11,
                $12::text::jsonb, $13::text::jsonb
            )
            "#,
            id,
            user_id,
            session.display_name,
            guild_id,
            channel_id,
            session.channel_name,
            started_at,
            ended_at,
            seconds,
            points_i32,
            peak_users,
            user_counts_json,
            co_player_ids_json,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn lock_voice_session_ids(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        SELECT 1 AS "locked!"
          FROM pg_advisory_xact_lock($1)
        "#,
        VOICE_SESSION_LOG_ID_LOCK_KEY,
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

async fn next_voice_session_log_id(tx: &mut Transaction<'_, Postgres>) -> Result<i64, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        SELECT (COALESCE(MAX(id), 0) + 1)::int8 AS "next_id!"
          FROM activity.voice_session_log
        "#
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(row.next_id)
}

/// Subscriber + Wartungs-Loops starten.
pub fn spawn(
    tracker: Arc<VoiceTracker>,
    dispatcher: &Dispatcher,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::new();

    let mut events = dispatcher.subscribe_voice(Scope::Feature(FeatureKey::ActivityStats));
    let event_tracker = tracker.clone();
    handles.push(tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => event_tracker.handle_event(event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "VoiceTracker: Events verpasst");
                    if let Some(observer) = event_tracker.activity_observer.read().await.clone() {
                        observer.invalidate().await;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    }));

    let keepalive = tracker.clone();
    handles.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(120)).await;
            keepalive.touch_sessions().await;
            if let Some(observer) = keepalive.activity_observer.read().await.clone() {
                observer.observe_tick().await;
            }
        }
    }));

    let grace = tracker.clone();
    handles.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            grace.expire_grace_periods().await;
            grace.retry_pending_channels().await;
        }
    }));

    let cleanup = tracker;
    handles.push(tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(300)).await;
            cleanup.cleanup_stale_sessions().await;
        }
    }));

    handles
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[test]
    fn punkte_wie_python() {
        // Referenzwerte aus CPython (calculate_points)
        assert_eq!(calculate_points(600, 5), 11);
        assert_eq!(calculate_points(600, 3), 11);
        assert_eq!(calculate_points(600, 2), 10);
        assert_eq!(calculate_points(59, 5), 0);
        assert_eq!(calculate_points(3600, 5), 66);
        assert_eq!(calculate_points(3600, 4), 63);
        assert_eq!(calculate_points(0, 5), 0);
    }

    /// Mock-Snapshot mit setzbarem Kanal-Zustand.
    struct MockSnapshot {
        generation: std::sync::atomic::AtomicU64,
        states: StdMutex<HashMap<(u64, u64), Vec<VoiceMemberState>>>,
        names: StdMutex<HashMap<u64, String>>,
        observations: StdMutex<HashMap<u64, dl_discord::voice_cache::VoiceObservation>>,
    }

    #[async_trait::async_trait]
    impl VoiceSnapshot for MockSnapshot {
        async fn guild_voice_snapshot(
            &self,
            guild_id: u64,
        ) -> Option<dl_discord::voice_cache::GuildVoiceSnapshot> {
            Some(dl_discord::voice_cache::GuildVoiceSnapshot {
                observations: self.observations.lock().expect("observations").clone(),
                generation: self.generation.load(std::sync::atomic::Ordering::Acquire),
                guild_id,
                observed_at: Utc::now(),
                channels: self
                    .names
                    .lock()
                    .expect("lock")
                    .keys()
                    .map(|&channel| (channel, None))
                    .collect(),
                members: self
                    .states
                    .lock()
                    .expect("lock")
                    .iter()
                    .filter(|((guild, _), _)| *guild == guild_id)
                    .flat_map(|((_, channel), members)| {
                        members.iter().map(move |member| (member.user_id, *channel))
                    })
                    .collect(),
            })
        }

        async fn channel_states(
            &self,
            guild_id: u64,
            channel_id: u64,
            _grace_role_id: u64,
        ) -> Vec<VoiceMemberState> {
            self.states
                .lock()
                .expect("mock lock")
                .get(&(guild_id, channel_id))
                .cloned()
                .unwrap_or_default()
        }

        async fn channel_name(&self, _guild_id: u64, channel_id: u64) -> Option<String> {
            self.names
                .lock()
                .expect("mock lock")
                .get(&channel_id)
                .cloned()
        }
    }

    fn member(user_id: u64, name: &str) -> VoiceMemberState {
        VoiceMemberState {
            user_id,
            display_name: name.to_string(),
            ..VoiceMemberState::default()
        }
    }

    async fn setup() -> (dl_central_db::TestDb, Arc<VoiceTracker>, Arc<MockSnapshot>) {
        mod peer_database {
            include!("../../../test-support/peer_database.rs");
        }
        let db = peer_database::database().await;
        let snapshot = Arc::new(MockSnapshot {
            generation: std::sync::atomic::AtomicU64::new(1),
            states: StdMutex::new(HashMap::new()),
            names: StdMutex::new(HashMap::new()),
            observations: StdMutex::new(HashMap::new()),
        });
        let tracker = VoiceTracker::new(db.pool().clone(), snapshot.clone());
        (db, tracker, snapshot)
    }

    #[tokio::test]
    async fn queued_leave_and_rejoin_cannot_extend_the_historical_session() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        let start = Utc::now() - chrono::Duration::minutes(16);
        {
            let mut state = tracker.state.lock().await;
            let session = state.sessions.get_mut(&(100, 1)).expect("session");
            session.start_time = start.naive_utc();
            session.last_update = (start + chrono::Duration::minutes(13)).naive_utc();
        }
        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(200, "Ben")]);
        snapshot.observations.lock().expect("observations").insert(
            100,
            dl_discord::voice_cache::VoiceObservation {
                sequence: 1,
                changed_at: start + chrono::Duration::minutes(14),
                from_channel: Some(10),
                channel: None,
                muted_since: None,
            },
        );
        tracker
            .handle_event(VoiceEvent::Leave {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        let seconds: i64 = sqlx::query_scalar(
            "SELECT duration_seconds::bigint FROM activity.voice_session_log WHERE user_id=100",
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("historical prefix");
        assert_eq!(seconds, 14 * 60);
        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        snapshot.observations.lock().expect("observations").insert(
            100,
            dl_discord::voice_cache::VoiceObservation {
                sequence: 2,
                changed_at: Utc::now(),
                from_channel: None,
                channel: Some(10),
                muted_since: None,
            },
        );
        tracker.update_channel(1, 10).await;
        let new_start = tracker.state.lock().await.sessions[&(100, 1)].start_time;
        tracker
            .handle_event(VoiceEvent::Leave {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(
            tracker.state.lock().await.sessions[&(100, 1)].start_time,
            new_start
        );
        let stale = snapshot
            .guild_voice_snapshot(1)
            .await
            .expect("older snapshot");
        snapshot
            .observations
            .lock()
            .expect("observations")
            .get_mut(&100)
            .expect("observation")
            .sequence = 4;
        tracker.update_channel(1, 10).await;
        assert!(tracker.state.lock().await.sessions[&(100, 1)].start_time >= new_start);
        let current = tracker.state.lock().await.sessions[&(100, 1)].clone();
        assert_eq!(
            tracker
                .reconcile_snapshot(&stale)
                .await
                .expect("stale snapshot"),
            0
        );
        let state = tracker.state.lock().await;
        assert_eq!(state.sessions[&(100, 1)].sequence, current.sequence);
        assert_eq!(state.sessions[&(100, 1)].start_time, current.start_time);
    }

    #[tokio::test]
    async fn reconnect_between_observations_closes_only_confirmed_prefix() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        let last = Utc::now().naive_utc() - chrono::Duration::minutes(3);
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time = last - chrono::Duration::minutes(7);
                session.last_update = last;
            }
        }
        let old_snapshot = snapshot
            .guild_voice_snapshot(1)
            .await
            .expect("old snapshot");
        // Disconnect and a complete fresh guild load both happen between polls.
        snapshot
            .generation
            .store(2, std::sync::atomic::Ordering::Release);
        tracker.update_channel(1, 10).await;
        let rows: Vec<(i64, chrono::DateTime<Utc>)> = sqlx::query_as(
            "SELECT duration_seconds, ended_at FROM activity.voice_session_log ORDER BY user_id",
        )
        .fetch_all(&tracker.pool)
        .await
        .expect("history");
        assert_eq!(rows.len(), 2);
        for (seconds, ended) in rows {
            assert_eq!(seconds, 420);
            assert_eq!(ended.timestamp_micros(), last.and_utc().timestamp_micros());
        }
        assert_eq!(tracker.active_sessions().await, 2);
        assert_eq!(
            tracker
                .reconcile_snapshot(&old_snapshot)
                .await
                .expect("stale snapshot"),
            0
        );
        assert!(tracker
            .state
            .lock()
            .await
            .sessions
            .values()
            .all(|s| s.generation == 2));
        // An uninterrupted new epoch still extends its own confirmed session.
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time -= chrono::Duration::minutes(16);
            }
        }
        tracker.update_channel(1, 10).await;
        snapshot
            .generation
            .store(3, std::sync::atomic::Ordering::Release);
        // A delayed Leave uses the same boundary before its direct finalizer.
        for user in [100, 200] {
            tracker
                .end_session(user, 1, Utc::now().naive_utc() + chrono::Duration::hours(1))
                .await;
        }
        let durations: Vec<i64> = sqlx::query_scalar(
            "SELECT duration_seconds FROM activity.voice_session_log ORDER BY duration_seconds",
        )
        .fetch_all(&tracker.pool)
        .await
        .expect("history");
        assert_eq!(durations.len(), 4);
        assert_eq!(&durations[..2], &[420, 420]);
        assert!(durations[2..]
            .iter()
            .all(|seconds| (960..970).contains(seconds)));
    }

    #[tokio::test]
    async fn reconcile_keepalive_closes_ghost_at_last_observation() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .names
            .lock()
            .expect("lock")
            .insert(10, "Lane".to_string());
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        let last = Utc::now().naive_utc() - chrono::Duration::minutes(10);
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time = last - chrono::Duration::minutes(10);
                session.last_update = last;
            }
        }
        snapshot.states.lock().expect("lock").clear();
        tracker.touch_sessions().await;
        assert_eq!(tracker.active_sessions().await, 0);
        let rows: Vec<(i64, chrono::DateTime<Utc>)> = sqlx::query_as(
            "SELECT duration_seconds, ended_at FROM activity.voice_session_log ORDER BY user_id",
        )
        .fetch_all(&tracker.pool)
        .await
        .expect("history");
        assert_eq!(rows.len(), 2);
        for (seconds, ended_at) in &rows {
            assert_eq!(*seconds, 600);
            assert_eq!(
                ended_at.timestamp_micros(),
                last.and_utc().timestamp_micros()
            );
        }
        tracker.touch_sessions().await;
        let after: Vec<(i64, chrono::DateTime<Utc>)> = sqlx::query_as(
            "SELECT duration_seconds, ended_at FROM activity.voice_session_log ORDER BY user_id",
        )
        .fetch_all(&tracker.pool)
        .await
        .expect("unchanged history");
        assert_eq!(rows, after);
    }

    #[tokio::test]
    async fn reconcile_db_fehler_behaelt_session_und_rollt_punkte_zurueck() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time -= chrono::Duration::minutes(20);
                session.last_update -= chrono::Duration::minutes(10);
            }
        }
        let snapshot = dl_discord::voice_cache::GuildVoiceSnapshot {
            observations: HashMap::new(),
            generation: 1,
            guild_id: 1,
            observed_at: Utc::now(),
            channels: HashMap::new(),
            members: HashMap::new(),
        };
        // Ausschließlich die Wegwerf-Testdatenbank: History-Insert gezielt ablehnen.
        sqlx::query("ALTER TABLE activity.voice_session_log ADD CONSTRAINT test_reconcile_failure CHECK (FALSE)")
            .execute(&tracker.pool).await.expect("inject failure");
        assert!(tracker.reconcile_snapshot(&snapshot).await.is_err());
        assert_eq!(tracker.active_sessions().await, 2);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice.voice_stats")
            .fetch_one(&tracker.pool)
            .await
            .expect("rolled back");
        assert_eq!(count, 0);
        sqlx::query(
            "ALTER TABLE activity.voice_session_log DROP CONSTRAINT test_reconcile_failure",
        )
        .execute(&tracker.pool)
        .await
        .expect("remove failure");
        assert_eq!(
            tracker.reconcile_snapshot(&snapshot).await.expect("retry"),
            2
        );
        assert_eq!(
            tracker
                .reconcile_snapshot(&snapshot)
                .await
                .expect("idempotent"),
            0
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM activity.voice_session_log")
            .fetch_one(&tracker.pool)
            .await
            .expect("history");
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn session_lebenszyklus_schreibt_stats_und_log() {
        let (_dir, tracker, snapshot) = setup().await;
        snapshot
            .names
            .lock()
            .expect("lock")
            .insert(10, "Lobby 1".to_string());

        // Zwei aktive User betreten den Kanal → Sessions starten
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        // Zweites Join-Event (wie real: jeder Beitritt feuert) → Co-Player-Update
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 200,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 2);

        // Startzeit künstlich zurückdatieren, damit Sekunden > 0 entstehen
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time -= chrono::Duration::seconds(600);
            }
        }

        // Anna verlässt den Kanal → ihre Session wird finalisiert
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Leave {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 1);

        let row = sqlx::query!(
            r#"
            SELECT duration_seconds, points,
                   co_player_ids::text AS "co_player_ids!",
                   channel_name AS "channel_name!"
              FROM activity.voice_session_log
             WHERE user_id = 100
            "#
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("log row");
        let seconds = row.duration_seconds;
        let points = i64::from(row.points);
        assert!(seconds >= 600);
        assert_eq!(points, calculate_points(seconds, 2));
        assert_eq!(row.co_player_ids, "[200]");
        assert_eq!(row.channel_name, "Lobby 1");

        let total = sqlx::query_scalar!(
            r#"
            SELECT total_seconds
              FROM voice.voice_stats
             WHERE user_id = 100
            "#
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("stats row");
        assert_eq!(total, seconds);
    }

    #[tokio::test]
    async fn allein_im_kanal_startet_keine_session() {
        let (_dir, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Solo")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 0);
    }

    #[tokio::test]
    async fn mute_ohne_grace_rolle_beendet_session() {
        let (_dir, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 2);

        // Ben mutet sich (keine Grace-Rolle) → seine Session endet
        let mut muted = member(200, "Ben");
        muted.muted_or_deaf = true;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), muted]);
        tracker
            .handle_event(VoiceEvent::Update {
                guild_id: 1,
                user_id: 200,
                channel_id: 10,
                was_muted: false,
                is_muted: true,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 1);
    }

    #[tokio::test]
    async fn grace_rolle_haelt_session_bei_mute() {
        let (_dir, tracker, snapshot) = setup().await;
        let mut anna = member(100, "Anna");
        anna.has_grace_role = true;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![anna.clone(), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 2);

        // Anna mutet sich — Grace-Rolle → Session bleibt
        anna.muted_or_deaf = true;
        snapshot.observations.lock().expect("observations").insert(
            100,
            dl_discord::voice_cache::VoiceObservation {
                sequence: 0,
                changed_at: Utc::now(),
                from_channel: Some(10),
                channel: Some(10),
                muted_since: Some(Utc::now()),
            },
        );
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![anna, member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Update {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
                was_muted: false,
                is_muted: true,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 2);
    }

    #[tokio::test]
    async fn opt_out_waehrend_der_session_verschwindet_aus_co_spielern() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        tracker.update_channel(1, 10).await;
        let mut session = tracker
            .state
            .lock()
            .await
            .sessions
            .remove(&(100, 1))
            .expect("session");
        assert!(session.co_player_ids.contains(&200));
        session.start_time -= chrono::Duration::seconds(600);
        sqlx::query("INSERT INTO core.user_privacy (user_id, opted_out) VALUES (200, TRUE)")
            .execute(&tracker.pool)
            .await
            .expect("optout");

        tracker.finalize(session, Utc::now().naive_utc()).await;

        let co_players: String = sqlx::query_scalar(
            "SELECT co_player_ids::text FROM activity.voice_session_log WHERE user_id = 100",
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("log row");
        assert_eq!(co_players, "[]");
    }

    #[tokio::test]
    async fn opt_out_wird_nie_getrackt() {
        let (_dir, tracker, snapshot) = setup().await;
        sqlx::query!(
            r#"
            INSERT INTO core.user_privacy (user_id, opted_out)
            VALUES (100, TRUE)
            "#
        )
        .execute(&tracker.pool)
        .await
        .expect("optout");
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 200,
                channel_id: 10,
            })
            .await;
        // Anna (Opt-out) bekommt keine Session; Ben allein reicht nicht für min_users=2
        assert_eq!(tracker.active_sessions().await, 0);
    }

    #[tokio::test]
    async fn invite_evidenz_finalizer_sperrt_identitaet_vor_nutzer_und_erasure() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("Prüfsnapshot")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        let mut session = tracker
            .state
            .lock()
            .await
            .sessions
            .remove(&(100, 1))
            .expect("Aktive Prüfsession");
        session.start_time -= chrono::Duration::minutes(16);
        let end_time = Utc::now().naive_utc();
        let seconds = (end_time - session.start_time).num_seconds();
        let mut held = tracker.pool.begin().await.expect("Erasuretransaktion");
        dl_central_db::platform_connections::lock_twitch_identity(&mut held)
            .await
            .expect("Identitätslock");
        dl_central_db::lock_user_privacy(&mut held, 100)
            .await
            .expect("Nutzerlock");
        sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out,deleted_at) VALUES(100,TRUE,clock_timestamp())")
            .execute(&mut *held).await.expect("Erasureentscheidung");
        let writer_tracker = tracker.clone();
        let writer = tokio::spawn(async move {
            writer_tracker
                .persist_finalized_session(session, end_time, seconds, 1)
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM pg_locks
                    WHERE locktype='advisory' AND NOT granted
                    AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
                    AND classid=hashtext('core.discord_platform_connections')::OID
                    AND objid=hashtext('twitch_reassignment')::OID)",
                )
                .fetch_one(&tracker.pool)
                .await
                .expect("Tatsächliche Sperrprobe");
                if waiting {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Finalizer wartet am Identitätslock vor dem Nutzerlock");
        assert!(!writer.is_finished());
        held.commit().await.expect("Erasurecommit");
        tokio::time::timeout(std::time::Duration::from_secs(10), writer)
            .await
            .expect("Begrenztes Writerende")
            .expect("Writeraufgabe")
            .expect("Voicewriter");
        let rows: i64 = sqlx::query_scalar(
            "SELECT
            (SELECT count(*) FROM activity.voice_session_log WHERE user_id=100) +
            (SELECT count(*) FROM voice.voice_stats WHERE user_id=100) +
            (SELECT count(*) FROM activity.twitch_invite_evidence_queue WHERE user_id=100)",
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("Keine Wiedererfassung");
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn opt_out_waehrend_session_blockiert_voice_refill() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        assert_eq!(tracker.active_sessions().await, 2);
        let session = {
            let mut state = tracker.state.lock().await;
            let session = state.sessions.remove(&(100, 1)).expect("active session");
            Session {
                start_time: session.start_time - chrono::Duration::seconds(600),
                ..session
            }
        };

        sqlx::query("INSERT INTO core.user_privacy(user_id, opted_out) VALUES(100, TRUE)")
            .execute(&tracker.pool)
            .await
            .expect("privacy tombstone");
        let end_time = Utc::now().naive_utc();
        let seconds = (end_time - session.start_time).num_seconds();
        let points = calculate_points(seconds, session.peak_users);
        tracker
            .persist_finalized_session(session, end_time, seconds, points)
            .await
            .expect("voice writer");

        let rows = sqlx::query_scalar::<_, i64>(
            "SELECT
                (SELECT COUNT(*) FROM voice.voice_stats WHERE user_id = 100) +
                (SELECT COUNT(*) FROM activity.voice_session_log WHERE user_id = 100)",
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("voice refill count");
        assert_eq!(
            rows, 0,
            "Opt-out während Session darf Voice-Profil nicht neu anlegen"
        );
    }

    #[tokio::test]
    async fn config_default_wird_persistiert_und_gelesen() {
        let (_dir, tracker, _snapshot) = setup().await;
        let cfg = tracker.config(1).await.expect("config");
        assert_eq!(cfg, TrackerConfig::default());
        let raw = dl_central_db::kv::get(&tracker.pool, KV_NAMESPACE, "1")
            .await
            .expect("kv")
            .expect("persistiert");
        assert!(raw.contains("\"min_users_for_tracking\":2"));

        // Überschreiben + Cache invalidieren prüfen (frischer Tracker)
        dl_central_db::kv::set(
            &tracker.pool,
            KV_NAMESPACE,
            "1",
            &json!({"min_users_for_tracking": 3}).to_string(),
        )
        .await
        .expect("set");
        let fresh = VoiceTracker::new(tracker.pool.clone(), tracker.snapshot.clone());
        let cfg = fresh.config(1).await.expect("config");
        assert_eq!(cfg.min_users_for_tracking, 3);
        assert_eq!(cfg.grace_period_duration, 180); // Default bleibt
    }

    #[tokio::test]
    async fn cleanup_finalisiert_verwaiste_sessions() {
        let (_dir, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("lock")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        // last_update künstlich altern lassen (> session_timeout 300s)
        {
            let mut state = tracker.state.lock().await;
            for session in state.sessions.values_mut() {
                session.start_time -= chrono::Duration::seconds(900);
                session.last_update -= chrono::Duration::seconds(600);
            }
        }
        tracker.cleanup_stale_sessions().await;
        assert_eq!(tracker.active_sessions().await, 0);
        let rows = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.voice_session_log
            "#
        )
        .fetch_one(&tracker.pool)
        .await
        .expect("count");
        assert_eq!(rows, 2);
    }

    #[tokio::test]
    async fn batched_opt_out_read_matches_the_single_read() {
        let (_db, tracker, _snapshot) = setup().await;
        sqlx::query(
            "INSERT INTO core.user_privacy (user_id, opted_out, deleted_at)
             VALUES (100, TRUE, NULL), (200, FALSE, NULL), (300, FALSE, now()), (400, TRUE, now())",
        )
        .execute(&tracker.pool)
        .await
        .expect("privacy rows");
        let user_ids = [100, 200, 300, 400, 500, u64::MAX, 100];
        let batched = tracker.opted_out_among(&user_ids).await.expect("batched");
        for user_id in user_ids {
            assert_eq!(
                batched.contains(&user_id),
                tracker.is_opted_out(user_id).await.expect("opt out"),
                "user {user_id}"
            );
        }
        assert_eq!(batched, HashSet::from([100, 400]));
        assert!(tracker
            .opted_out_among(&[])
            .await
            .expect("empty")
            .is_empty());
    }

    async fn rename_privacy_table(pool: &PgPool, from: &str, to: &str) {
        sqlx::query(&format!("ALTER TABLE core.{from} RENAME TO {to}"))
            .execute(pool)
            .await
            .expect("rename table");
    }

    async fn pending_channels(tracker: &VoiceTracker) -> usize {
        tracker.state.lock().await.pending_channels.len()
    }

    #[tokio::test]
    async fn unreadable_opt_out_is_retried_without_a_new_voice_event() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot.states.lock().expect("states").insert(
            (1, 10),
            vec![member(100, "Anna"), member(200, "Ben"), member(300, "Cleo")],
        );
        rename_privacy_table(&tracker.pool, "user_privacy", "user_privacy_off").await;

        tracker
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 10,
            })
            .await;
        tracker.retry_pending_channels().await;
        assert_eq!(tracker.active_sessions().await, 0);
        assert_eq!(pending_channels(&tracker).await, 1);

        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        rename_privacy_table(&tracker.pool, "user_privacy_off", "user_privacy").await;
        tracker.retry_pending_channels().await;

        assert_eq!(tracker.active_sessions().await, 2);
        assert_eq!(pending_channels(&tracker).await, 0);

        rename_privacy_table(&tracker.pool, "user_privacy", "user_privacy_off").await;
        tracker.update_channel(1, 10).await;
        assert_eq!(tracker.active_sessions().await, 2);
    }

    #[tokio::test]
    async fn unreadable_config_is_retried_without_a_new_voice_event() {
        let (_db, tracker, snapshot) = setup().await;
        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker
            .store_config_value(1, "kein json".to_string())
            .await
            .expect("broken config");

        tracker.update_channel(1, 10).await;
        assert_eq!(tracker.active_sessions().await, 0);
        assert_eq!(pending_channels(&tracker).await, 1);

        snapshot.states.lock().expect("states").remove(&(1, 10));
        tracker.retry_pending_channels().await;
        assert_eq!(pending_channels(&tracker).await, 0);

        snapshot
            .states
            .lock()
            .expect("states")
            .insert((1, 10), vec![member(100, "Anna"), member(200, "Ben")]);
        tracker.update_channel(1, 10).await;
        assert_eq!(pending_channels(&tracker).await, 1);

        tracker
            .store_config(1, TrackerConfig::default())
            .await
            .expect("config");
        tracker.retry_pending_channels().await;

        assert_eq!(tracker.active_sessions().await, 2);
        assert_eq!(pending_channels(&tracker).await, 0);
    }
}
