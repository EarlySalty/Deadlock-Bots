use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use dl_core::feature_key::FeatureKey;
use sqlx::postgres::PgListener;
use sqlx::PgPool;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

use crate::installs::{Install, InstallService};
use crate::multi_server::{self, MultiServer};
use crate::store::{self, Stored, Switch};
use crate::{Notice, StoreError, CHANNEL};

const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const SIGNAL_CAPACITY: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Changed(Notice),
    Resync,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key {
    Settings(i64, FeatureKey),
    Switch(i64, FeatureKey),
    Install(i64),
    MultiServer,
}

#[derive(Clone)]
enum Entry {
    Settings(Option<Stored>),
    Switch(Option<Switch>),
    Install(Box<Option<Install>>),
    MultiServer(MultiServer),
}

#[derive(Default)]
struct State {
    listening: bool,
    multi_server_off: bool,
    generation: u64,
    fresh: HashMap<Key, Entry>,
    last_read: HashMap<Key, (u64, Entry)>,
}

#[derive(Clone)]
pub struct SettingsCache {
    pool: PgPool,
    state: Arc<RwLock<State>>,
    signals: broadcast::Sender<Signal>,
}

impl SettingsCache {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            state: Arc::default(),
            signals: broadcast::channel(SIGNAL_CAPACITY).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Signal> {
        self.signals.subscribe()
    }

    pub fn is_listening(&self) -> bool {
        self.read_state(|state| state.listening)
    }

    pub async fn settings(
        &self,
        guild_id: i64,
        feature: FeatureKey,
    ) -> Result<Option<Stored>, StoreError> {
        let key = Key::Settings(guild_id, feature);
        let (cached, generation) = self.lookup(key);
        if let Some(Entry::Settings(value)) = cached {
            return Ok(value);
        }
        let value = store::load(&self.pool, guild_id, feature).await?;
        self.keep(key, Entry::Settings(value.clone()), generation);
        Ok(value)
    }

    pub async fn switch(
        &self,
        guild_id: i64,
        feature: FeatureKey,
    ) -> Result<Option<Switch>, StoreError> {
        let key = Key::Switch(guild_id, feature);
        let (cached, generation) = self.lookup(key);
        if let Some(Entry::Switch(value)) = cached {
            return Ok(value);
        }
        let value = store::switch(&self.pool, guild_id, feature).await?;
        self.keep(key, Entry::Switch(value), generation);
        Ok(value)
    }

    pub async fn install(&self, guild_id: i64) -> Result<Option<Install>, StoreError> {
        let key = Key::Install(guild_id);
        let (cached, generation) = self.lookup(key);
        if let Some(Entry::Install(value)) = cached {
            return Ok(*value);
        }
        let value = InstallService::new(self.pool.clone())
            .load(guild_id)
            .await?;
        self.keep(key, Entry::Install(Box::new(value.clone())), generation);
        Ok(value)
    }

    pub async fn multi_server(&self) -> MultiServer {
        let (cached, generation) = self.lookup(Key::MultiServer);
        if let Some(Entry::MultiServer(value)) = cached {
            return value;
        }
        let read = match multi_server::row(&self.pool).await {
            Ok(Some(row)) => row.interpret().ok(),
            _ => None,
        };
        let was_off = self
            .write_state(|state| std::mem::replace(&mut state.multi_server_off, read.is_none()));
        match read {
            Some(value) => {
                self.keep(
                    Key::MultiServer,
                    Entry::MultiServer(value.clone()),
                    generation,
                );
                value
            }
            None => {
                if !was_off {
                    tracing::warn!("multi_server unreadable, foreign servers are off");
                }
                MultiServer::off()
            }
        }
    }

    pub fn last_read_settings(&self, guild_id: i64, feature: FeatureKey) -> Option<Option<Stored>> {
        match self.last_read(Key::Settings(guild_id, feature)) {
            Some(Entry::Settings(value)) => Some(value),
            _ => None,
        }
    }

    pub fn last_read_switch(&self, guild_id: i64, feature: FeatureKey) -> Option<Option<Switch>> {
        match self.last_read(Key::Switch(guild_id, feature)) {
            Some(Entry::Switch(value)) => Some(value),
            _ => None,
        }
    }

    pub fn spawn_listener(&self) -> JoinHandle<()> {
        let cache = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(error) = cache.listen().await {
                    tracing::warn!(%error, "guild settings listener lost, rereading");
                }
                cache.reset(false);
                tokio::time::sleep(RECONNECT_DELAY).await;
            }
        })
    }

    async fn listen(&self) -> Result<(), sqlx::Error> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(CHANNEL).await?;
        self.reset(true);
        loop {
            match listener.try_recv().await? {
                Some(notification) => self.invalidate(notification.payload()),
                None => self.reset(true),
            }
        }
    }

    fn reset(&self, listening: bool) {
        self.write_state(|state| {
            state.listening = listening;
            state.generation += 1;
            state.fresh.clear();
        });
        if listening {
            let _ = self.signals.send(Signal::Resync);
        }
    }

    fn invalidate(&self, payload: &str) {
        let notice: Notice = serde_json::from_str(payload).unwrap_or_default();
        self.write_state(|state| {
            state.generation += 1;
            match (notice.guild_id, notice.feature) {
                (Some(guild), Some(feature)) => {
                    state.fresh.remove(&Key::Settings(guild, feature));
                    state.fresh.remove(&Key::Switch(guild, feature));
                }
                (Some(guild), None) => state.fresh.retain(|key, _| {
                    !matches!(
                        key,
                        Key::Settings(id, _) | Key::Switch(id, _) | Key::Install(id) if *id == guild
                    )
                }),
                _ => state.fresh.clear(),
            }
        });
        let _ = self.signals.send(Signal::Changed(notice));
    }

    fn lookup(&self, key: Key) -> (Option<Entry>, u64) {
        self.read_state(|state| (state.fresh.get(&key).cloned(), state.generation))
    }

    fn keep(&self, key: Key, entry: Entry, generation: u64) {
        let notified = !matches!(
            key,
            Key::Switch(_, feature) if !feature.has_feature_row()
        );
        self.write_state(|state| {
            if state
                .last_read
                .get(&key)
                .is_none_or(|(seen, _)| *seen <= generation)
            {
                state.last_read.insert(key, (generation, entry.clone()));
            }
            if notified && state.listening && state.generation == generation {
                state.fresh.insert(key, entry);
            }
        });
    }

    fn last_read(&self, key: Key) -> Option<Entry> {
        self.read_state(|state| state.last_read.get(&key).map(|(_, entry)| entry.clone()))
    }

    fn read_state<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(&self.state.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn write_state<T>(&self, write: impl FnOnce(&mut State) -> T) -> T {
        write(&mut self.state.write().unwrap_or_else(PoisonError::into_inner))
    }
}
