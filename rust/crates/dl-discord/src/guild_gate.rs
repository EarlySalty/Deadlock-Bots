use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::panic::Location;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use dl_core::feature_key::FeatureKey;
use dl_guild_settings::cache::{SettingsCache, Signal};
use dl_guild_settings::gate_state::{self, GateState};
use dl_guild_settings::multi_server::{MultiServer, Stoppable};
use dl_guild_settings::{Notice, StoreError};
use sqlx::PgPool;
use tokio::sync::{broadcast, Mutex};
use tokio::time::MissedTickBehavior;

use crate::dispatcher::Dispatcher;
use crate::interactions::InteractionRouter;

const COMPARE_INTERVAL: Duration = Duration::from_secs(60);
const LIVE_APPLICATION_ID: u64 = 1_355_078_189_894_078_597;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scope {
    HomeOnly,
    AlwaysOn,
    BotOwner,
    Feature(FeatureKey),
}

impl Scope {
    pub const fn label(self) -> &'static str {
        match self {
            Self::HomeOnly => "home_only",
            Self::AlwaysOn => "always_on",
            Self::BotOwner => "bot_owner",
            Self::Feature(feature) => feature.as_str(),
        }
    }

    pub const fn listens_abroad(self) -> bool {
        matches!(self, Self::AlwaysOn | Self::Feature(_))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Registration {
    scope: Scope,
    entry: String,
}

impl Registration {
    pub(crate) fn new(scope: Scope, call: &str, id: &str, at: &Location<'_>) -> Self {
        Self {
            scope,
            entry: format!("{call} {id} ({}:{})", at.file(), at.line()),
        }
    }
}

fn entries_by_scope(
    registrations: impl IntoIterator<Item = Registration>,
) -> BTreeMap<Scope, Vec<String>> {
    let mut by_scope: BTreeMap<Scope, Vec<String>> = BTreeMap::new();
    for registration in registrations {
        by_scope
            .entry(registration.scope)
            .or_default()
            .push(registration.entry);
    }
    by_scope
}

pub fn log_scope_registrations(dispatcher: &Dispatcher, router: &InteractionRouter) {
    let registrations = dispatcher
        .registrations()
        .into_iter()
        .chain(router.registrations().iter().cloned());
    for (scope, entries) in entries_by_scope(registrations) {
        tracing::info!(
            scope = scope.label(),
            count = entries.len(),
            registrations = %entries.join(", "),
            "scope registrations"
        );
    }
}

pub const SERVER_READY_FEATURES: &[FeatureKey] = &[];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Denied {
    NotInstalled,
    SetupIncomplete,
    Outage,
    Removed,
    Paused,
    Stopped,
    SwitchedOff,
    SchemaNotReady,
    NotEntitled,
    BudgetReached,
    StoreUnavailable,
    HomeOnly,
    ForeignDisabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuildState {
    PendingSetup,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    De,
    En,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuildContext {
    pub guild_id: u64,
    pub state: GuildState,
    pub language: Language,
    pub revision: i64,
    pub provisional: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("guild id out of range")]
    InvalidGuild,
    #[error("guild gate load timed out")]
    Timeout,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Clone)]
struct Server {
    state: Option<GuildState>,
    unavailable: bool,
    paused: bool,
    stopped: bool,
    language: Language,
    revision: i64,
    switches: HashMap<FeatureKey, (bool, i64)>,
}

impl Server {
    fn context(&self, guild_id: u64, state: GuildState, revision: i64) -> GuildContext {
        GuildContext {
            guild_id,
            state,
            language: self.language,
            revision,
            provisional: false,
        }
    }
}

struct Foreign {
    multi_server: MultiServer,
    servers: HashMap<u64, Server>,
}

struct Snapshot {
    ready: &'static [FeatureKey],
    foreign: Option<Foreign>,
}

impl Snapshot {
    fn installed(&self, guild_id: u64) -> Result<(&Foreign, &Server, GuildState), Denied> {
        let foreign = self.foreign.as_ref().ok_or(Denied::StoreUnavailable)?;
        let server = foreign.servers.get(&guild_id).ok_or(Denied::NotInstalled)?;
        let state = server.state.ok_or(Denied::Removed)?;
        Ok((foreign, server, state))
    }

    fn check(&self, home: u64, guild_id: u64, scope: Scope) -> Result<GuildContext, Denied> {
        if guild_id == home {
            return Ok(home_context(home));
        }
        if matches!(scope, Scope::HomeOnly | Scope::BotOwner) {
            return Err(Denied::HomeOnly);
        }
        let (foreign, server, state) = self.installed(guild_id)?;
        let Scope::Feature(feature) = scope else {
            return Ok(server.context(guild_id, state, server.revision));
        };
        if state == GuildState::PendingSetup {
            return Err(Denied::SetupIncomplete);
        }
        if server.unavailable {
            return Err(Denied::Outage);
        }
        if server.stopped {
            return Err(Denied::Stopped);
        }
        if server.paused && feature == FeatureKey::Brain {
            return Err(Denied::Paused);
        }
        if !foreign.multi_server.foreign_enabled {
            return Err(Denied::ForeignDisabled);
        }
        if !self.ready.contains(&feature) {
            return Err(Denied::SchemaNotReady);
        }
        if !foreign.multi_server.allows(Stoppable::Feature(feature)) {
            return Err(Denied::SwitchedOff);
        }
        match server.switches.get(&feature) {
            Some(&(true, revision)) => Ok(GuildContext {
                provisional: !feature.has_feature_row(),
                ..server.context(guild_id, state, revision)
            }),
            _ => Err(Denied::SwitchedOff),
        }
    }

    fn check_cleanup(
        &self,
        home: u64,
        guild_id: u64,
        feature: FeatureKey,
    ) -> Result<GuildContext, Denied> {
        if guild_id == home {
            return Ok(home_context(home));
        }
        let (_, server, state) = self.installed(guild_id)?;
        if server.unavailable {
            return Err(Denied::Outage);
        }
        let revision = server
            .switches
            .get(&feature)
            .map_or(server.revision, |&(_, revision)| revision);
        Ok(server.context(guild_id, state, revision))
    }
}

fn home_context(home: u64) -> GuildContext {
    GuildContext {
        guild_id: home,
        state: GuildState::Active,
        language: Language::De,
        revision: 0,
        provisional: false,
    }
}

fn servers_from(state: &GateState) -> HashMap<u64, Server> {
    let mut servers: HashMap<u64, Server> = state
        .servers
        .iter()
        .filter_map(|row| {
            let guild_id = u64::try_from(row.guild_id).ok()?;
            let install = match row.status.as_str() {
                _ if row.deletion_requested => None,
                "pending_setup" => Some(GuildState::PendingSetup),
                "active" => Some(GuildState::Active),
                _ => None,
            };
            let language = match row.language.as_deref() {
                Some("en") => Language::En,
                _ => Language::De,
            };
            Some((
                guild_id,
                Server {
                    state: install,
                    unavailable: row.unavailable,
                    paused: row.paused,
                    stopped: row.stopped,
                    language,
                    revision: row.revision,
                    switches: HashMap::new(),
                },
            ))
        })
        .collect();
    for switch in &state.switches {
        let server = u64::try_from(switch.guild_id)
            .ok()
            .and_then(|guild_id| servers.get_mut(&guild_id));
        if let Some(server) = server {
            server
                .switches
                .insert(switch.feature, (switch.enabled, switch.revision));
        }
    }
    servers
}

fn foreign_from(state: &GateState, mut servers: HashMap<u64, Server>) -> Foreign {
    servers.extend(servers_from(state));
    Foreign {
        multi_server: state.multi_server.clone().unwrap_or(MultiServer::off()),
        servers,
    }
}

fn home_accepted(
    application_id: Option<u64>,
    home: u64,
    database_home: i64,
    home_rows: &[i64],
) -> bool {
    if application_id == Some(LIVE_APPLICATION_ID) && home != crate::community::GUILD {
        return false;
    }
    i64::try_from(home).is_ok_and(|home| database_home == home && home_rows == [home])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Closed {
    Unreadable,
    HomeMismatch,
}

#[derive(Default)]
struct Reported {
    closed: Option<Closed>,
    multi_server_unreadable: bool,
    unknown_features: BTreeSet<String>,
}

#[derive(Default)]
struct Denials {
    counts: BTreeMap<(Scope, Denied), u64>,
    changed: BTreeSet<(Scope, Denied)>,
}

impl Denials {
    fn add(&mut self, scope: Scope, reason: Denied) {
        let count = self.counts.entry((scope, reason)).or_default();
        *count = count.saturating_add(1);
        self.changed.insert((scope, reason));
    }

    fn take_changed(&mut self) -> Vec<(Scope, Denied, u64)> {
        std::mem::take(&mut self.changed)
            .into_iter()
            .map(|key| (key.0, key.1, self.counts.get(&key).copied().unwrap_or(0)))
            .collect()
    }
}

struct Inner {
    home: u64,
    application_id: Option<u64>,
    ready: &'static [FeatureKey],
    pool: PgPool,
    snapshot: RwLock<Arc<Snapshot>>,
    writer: Mutex<Reported>,
    denials: std::sync::Mutex<Denials>,
}

#[derive(Clone)]
pub struct GuildGate {
    inner: Arc<Inner>,
}

impl GuildGate {
    pub fn new(pool: PgPool, home: u64, application_id: Option<u64>) -> Self {
        Self::with_ready_features(pool, home, application_id, SERVER_READY_FEATURES)
    }

    pub fn with_ready_features(
        pool: PgPool,
        home: u64,
        application_id: Option<u64>,
        ready: &'static [FeatureKey],
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                home,
                application_id,
                ready,
                pool,
                snapshot: RwLock::new(Arc::new(Snapshot {
                    ready,
                    foreign: None,
                })),
                writer: Mutex::default(),
                denials: std::sync::Mutex::default(),
            }),
        }
    }

    pub fn home(&self) -> u64 {
        self.inner.home
    }

    pub fn enforce(&self, guild_id: u64, scope: Scope) -> Result<GuildContext, Denied> {
        self.check(guild_id, scope).inspect_err(|&reason| {
            if guild_id == self.inner.home {
                tracing::warn!(
                    scope = scope.label(),
                    ?reason,
                    "guild gate denied the home server"
                );
            }
            self.denials().add(scope, reason);
        })
    }

    pub fn is_active(&self, guild_id: u64) -> bool {
        if guild_id == self.inner.home {
            return true;
        }
        self.snapshot()
            .installed(guild_id)
            .is_ok_and(|(foreign, server, state)| {
                state == GuildState::Active
                    && !server.stopped
                    && foreign.multi_server.foreign_enabled
            })
    }

    pub fn language(&self, guild_id: u64) -> Language {
        if guild_id == self.inner.home {
            return Language::De;
        }
        self.snapshot()
            .foreign
            .as_ref()
            .and_then(|foreign| foreign.servers.get(&guild_id))
            .map_or(Language::De, |server| server.language)
    }

    fn denials(&self) -> std::sync::MutexGuard<'_, Denials> {
        self.inner
            .denials
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn report_denials(&self) {
        let changed = self.denials().take_changed();
        for (scope, reason, total) in changed {
            tracing::info!(scope = scope.label(), ?reason, total, "guild gate denials");
        }
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn testing(home: u64, active: &[(u64, &[FeatureKey])]) -> Self {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy_with(
                sqlx::postgres::PgConnectOptions::new()
                    .host("127.0.0.1")
                    .port(1),
            );
        let gate = Self::with_ready_features(pool, home, None, FeatureKey::ALL);
        gate.testing_publish(active);
        gate
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn testing_publish(&self, active: &[(u64, &[FeatureKey])]) {
        let home = i64::try_from(self.inner.home).unwrap_or_default();
        let id = |guild_id: u64| i64::try_from(guild_id).unwrap_or_default();
        let state = GateState {
            home_guild_id: home,
            home_rows: vec![home],
            servers: active
                .iter()
                .map(|&(guild_id, _)| gate_state::Server {
                    guild_id: id(guild_id),
                    status: "active".to_owned(),
                    unavailable: false,
                    deletion_requested: false,
                    paused: false,
                    stopped: false,
                    language: None,
                    revision: 1,
                })
                .collect(),
            switches: active
                .iter()
                .flat_map(|&(guild_id, features)| {
                    features
                        .iter()
                        .map(move |&feature| gate_state::FeatureSwitch {
                            guild_id: id(guild_id),
                            feature,
                            enabled: true,
                            revision: 1,
                        })
                })
                .collect(),
            unknown_features: BTreeSet::new(),
            multi_server: Some(MultiServer {
                foreign_enabled: true,
                ..MultiServer::off()
            }),
        };
        self.testing_apply(&state);
    }

    #[cfg(any(test, feature = "testing"))]
    pub fn testing_apply(&self, state: &GateState) {
        self.publish(Some(foreign_from(state, HashMap::new())));
    }

    pub fn check(&self, guild_id: u64, scope: Scope) -> Result<GuildContext, Denied> {
        self.snapshot().check(self.inner.home, guild_id, scope)
    }

    pub async fn check_current(&self, guild_id: u64, scope: Scope) -> Result<GuildContext, Denied> {
        let home = self.inner.home;
        if guild_id == home || matches!(scope, Scope::HomeOnly | Scope::BotOwner) {
            return self.check(guild_id, scope);
        }
        let id = i64::try_from(guild_id).map_err(|_| Denied::NotInstalled)?;
        let state = self.load(Some(id)).await.map_err(|error| {
            tracing::debug!(%error, guild_id, "guild gate current check failed");
            Denied::StoreUnavailable
        })?;
        if !self.accepts(&state) {
            return Err(Denied::StoreUnavailable);
        }
        let current = Snapshot {
            ready: self.inner.ready,
            foreign: Some(foreign_from(&state, HashMap::new())),
        };
        current
            .check(home, guild_id, scope)
            .map(|context| GuildContext {
                provisional: false,
                ..context
            })
    }

    pub fn check_cleanup(&self, guild_id: u64, key: FeatureKey) -> Result<GuildContext, Denied> {
        self.snapshot()
            .check_cleanup(self.inner.home, guild_id, key)
    }

    pub fn guilds_with(&self, key: FeatureKey) -> Vec<GuildContext> {
        let home = self.inner.home;
        let snapshot = self.snapshot();
        let mut foreign: Vec<GuildContext> = snapshot
            .foreign
            .iter()
            .flat_map(|foreign| foreign.servers.keys())
            .filter(|&&guild_id| guild_id != home)
            .filter_map(|&guild_id| snapshot.check(home, guild_id, Scope::Feature(key)).ok())
            .collect();
        foreign.sort_by_key(|context| context.guild_id);
        std::iter::once(home_context(home)).chain(foreign).collect()
    }

    pub async fn start(&self, cache: SettingsCache) {
        let signals = cache.subscribe();
        cache.spawn_listener();
        self.refresh_logged().await;
        self.log_state();
        let gate = self.clone();
        tokio::spawn(async move { gate.follow(cache, signals).await });
    }

    pub async fn refresh(&self) -> Result<(), GateError> {
        let mut reported = self.inner.writer.lock().await;
        match self.load(None).await {
            Ok(state) => {
                self.apply(&mut reported, &state, HashMap::new());
                Ok(())
            }
            Err(error) => {
                self.close(&mut reported, &error);
                Err(error)
            }
        }
    }

    pub async fn reload(&self, guild_id: u64) -> Result<(), GateError> {
        if guild_id == self.inner.home {
            return Ok(());
        }
        let id = i64::try_from(guild_id).map_err(|_| GateError::InvalidGuild)?;
        let mut reported = self.inner.writer.lock().await;
        let Some(mut servers) = self
            .snapshot()
            .foreign
            .as_ref()
            .map(|foreign| foreign.servers.clone())
        else {
            drop(reported);
            return self.refresh().await;
        };
        match self.load(Some(id)).await {
            Ok(state) => {
                servers.remove(&guild_id);
                self.apply(&mut reported, &state, servers);
                Ok(())
            }
            Err(error) => {
                self.close(&mut reported, &error);
                Err(error)
            }
        }
    }

    async fn follow(&self, _cache: SettingsCache, mut signals: broadcast::Receiver<Signal>) {
        let mut compare = tokio::time::interval(COMPARE_INTERVAL);
        compare.set_missed_tick_behavior(MissedTickBehavior::Delay);
        compare.tick().await;
        loop {
            tokio::select! {
                _ = compare.tick() => {
                    self.report_denials();
                    self.refresh_logged().await;
                }
                signal = signals.recv() => match signal {
                    Ok(Signal::Changed(Notice { guild_id: Some(guild_id), .. })) => {
                        if let Ok(guild_id) = u64::try_from(guild_id) {
                            if let Err(error) = self.reload(guild_id).await {
                                tracing::debug!(%error, guild_id, "guild gate reload failed");
                            }
                        }
                    }
                    _ => self.refresh_logged().await,
                },
            }
        }
    }

    async fn refresh_logged(&self) {
        if let Err(error) = self.refresh().await {
            tracing::debug!(%error, "guild gate refresh failed");
        }
    }

    async fn load(&self, guild_id: Option<i64>) -> Result<GateState, GateError> {
        let limit = self.inner.pool.options().get_acquire_timeout();
        tokio::time::timeout(limit, gate_state::load(&self.inner.pool, guild_id))
            .await
            .map_err(|_| GateError::Timeout)?
            .map_err(GateError::from)
    }

    fn accepts(&self, state: &GateState) -> bool {
        home_accepted(
            self.inner.application_id,
            self.inner.home,
            state.home_guild_id,
            &state.home_rows,
        )
    }

    fn apply(&self, reported: &mut Reported, state: &GateState, servers: HashMap<u64, Server>) {
        if !self.accepts(state) {
            if reported.closed != Some(Closed::HomeMismatch) {
                tracing::error!(
                    program_home = self.inner.home,
                    database_home = state.home_guild_id,
                    "home server id not accepted, foreign servers are closed"
                );
            }
            reported.closed = Some(Closed::HomeMismatch);
            self.publish(None);
            return;
        }
        if reported.closed.take().is_some() {
            tracing::info!("guild gate reads the store again");
        }
        if state.multi_server.is_none() && !reported.multi_server_unreadable {
            tracing::warn!("multi_server unreadable, foreign servers are off");
        }
        reported.multi_server_unreadable = state.multi_server.is_none();
        if !state.unknown_features.is_subset(&reported.unknown_features) {
            tracing::warn!(
                features = ?state.unknown_features,
                "unknown feature keys in the store are off"
            );
            reported
                .unknown_features
                .extend(state.unknown_features.iter().cloned());
        }
        self.publish(Some(foreign_from(state, servers)));
    }

    fn close(&self, reported: &mut Reported, error: &GateError) {
        if reported.closed != Some(Closed::Unreadable) {
            tracing::warn!(%error, "guild gate cannot read the store, foreign servers are closed");
        }
        reported.closed = Some(Closed::Unreadable);
        self.publish(None);
    }

    fn log_state(&self) {
        let snapshot = self.snapshot();
        let Some(foreign) = snapshot.foreign.as_ref() else {
            tracing::info!(store = "closed", "guild gate started");
            return;
        };
        let count = |state: Option<GuildState>| {
            foreign
                .servers
                .values()
                .filter(|server| server.state == state)
                .count()
        };
        tracing::info!(
            store = "open",
            foreign_enabled = foreign.multi_server.foreign_enabled,
            pending_setup = count(Some(GuildState::PendingSetup)),
            active = count(Some(GuildState::Active)),
            removed = count(None),
            unavailable = foreign
                .servers
                .values()
                .filter(|server| server.unavailable)
                .count(),
            "guild gate started"
        );
    }

    fn snapshot(&self) -> Arc<Snapshot> {
        self.inner
            .snapshot
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn publish(&self, foreign: Option<Foreign>) {
        *self
            .inner
            .snapshot
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(Snapshot {
            ready: self.inner.ready,
            foreign,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: u64 = crate::community::GUILD;

    #[test]
    fn only_a_test_application_may_run_with_another_home() {
        let home = i64::try_from(HOME).expect("home id");
        let live = Some(LIVE_APPLICATION_ID);
        assert!(home_accepted(live, HOME, home, &[home]));
        assert!(!home_accepted(live, 4242, 4242, &[4242]));
        for application in [None, Some(7)] {
            assert!(home_accepted(application, 4242, 4242, &[4242]));
            assert!(!home_accepted(application, 4242, home, &[home]));
            assert!(!home_accepted(application, HOME, home, &[]));
            assert!(!home_accepted(application, HOME, home, &[4242]));
        }
    }
}
