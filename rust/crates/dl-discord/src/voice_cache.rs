//! Vollständige Voice-Momentaufnahmen für konservative Reconcile-Läufe.

use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex,
};

use chrono::{DateTime, Utc};
use serenity::all::{Cache, ChannelType, Guild, GuildId};

/// Ein Guild-Cache nach GUILD_CREATE oder vollständig abgespieltem RESUMED.
/// Ein fehlender Snapshot bedeutet unbekannt, nicht leer.
#[derive(Debug, Clone)]
pub struct GuildVoiceSnapshot {
    pub guild_id: u64,
    /// Monotone Grenze einer lückenlos beobachteten Gateway-Verbindung.
    pub generation: u64,
    pub observed_at: DateTime<Utc>,
    /// Voice-/Stage-Kanal -> Kategorie, einschließlich fester Kanäle.
    pub channels: HashMap<u64, Option<u64>>,
    /// Mitglied -> Voice-/Stage-Kanal, einschließlich Bots.
    pub members: HashMap<u64, u64>,
    pub observations: HashMap<u64, VoiceObservation>,
}

/// Latest locally observed gateway transition, captured before subscriber work.
#[derive(Debug, Clone)]
pub struct VoiceObservation {
    pub sequence: u64,
    pub changed_at: DateTime<Utc>,
    pub from_channel: Option<u64>,
    pub channel: Option<u64>,
    pub muted_since: Option<DateTime<Utc>>,
}

impl GuildVoiceSnapshot {
    pub fn channel_is_empty(&self, channel_id: u64) -> bool {
        !self.members.values().any(|channel| *channel == channel_id)
    }
}

#[derive(Default)]
struct ShardCache {
    generation: u64,
    connected: bool,
    expected: HashSet<u64>,
    loaded: HashSet<u64>,
    reloaded: HashMap<u64, u64>,
    observations: HashMap<u64, HashMap<u64, VoiceObservation>>,
}

impl ShardCache {
    fn generation_of(&self, guild_id: u64) -> u64 {
        let reloaded = self.reloaded.get(&guild_id).copied().unwrap_or(0);
        self.generation.max(reloaded)
    }
}

/// Getrennt vom allgemeinen READY-Flag: READY allein enthält keine Voice-States.
#[derive(Default)]
pub(crate) struct VoiceCacheHealth {
    shards: Mutex<HashMap<u32, ShardCache>>,
    next_generation: AtomicU64,
}

impl VoiceCacheHealth {
    pub(crate) fn ready(&self, shard_id: u32, guilds: impl IntoIterator<Item = u64>) {
        let Ok(mut shards) = self.shards.lock() else {
            return;
        };
        shards.insert(
            shard_id,
            ShardCache {
                generation: self.next_generation.fetch_add(1, Ordering::Relaxed) + 1,
                connected: true,
                expected: guilds.into_iter().collect(),
                loaded: HashSet::new(),
                reloaded: HashMap::new(),
                observations: HashMap::new(),
            },
        );
    }

    pub(crate) fn guild_loaded(&self, shard_id: u32, guild_id: u64) {
        let Ok(mut shards) = self.shards.lock() else {
            return;
        };
        let shard = shards.entry(shard_id).or_default();
        shard.expected.insert(guild_id);
        shard.loaded.insert(guild_id);
    }

    pub(crate) fn guild_unavailable(&self, guild_id: u64) {
        let Ok(mut shards) = self.shards.lock() else {
            return;
        };
        for shard in shards.values_mut() {
            if shard.loaded.remove(&guild_id) {
                let generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
                shard.reloaded.insert(guild_id, generation);
                shard.observations.remove(&guild_id);
            }
        }
    }

    pub(crate) fn disconnected(&self, shard_id: u32) {
        let Ok(mut shards) = self.shards.lock() else {
            return;
        };
        if let Some(shard) = shards.get_mut(&shard_id) {
            if shard.connected {
                shard.generation = self.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
                shard.observations.clear();
            }
            shard.connected = false;
        }
    }

    pub(crate) fn resumed(&self, shard_id: u32) -> Vec<u64> {
        let Ok(mut shards) = self.shards.lock() else {
            return Vec::new();
        };
        let Some(shard) = shards.get_mut(&shard_id) else {
            return Vec::new();
        };
        shard.connected = true;
        shard.loaded.iter().copied().collect()
    }

    fn with_confirmed_guild<T>(
        &self,
        cache: &Cache,
        guild_id: u64,
        read: impl FnOnce(&ShardCache, &Guild) -> T,
    ) -> Option<T> {
        let shards = self.shards.lock().ok()?;
        let shard = shards
            .values()
            .find(|shard| shard.connected && shard.loaded.contains(&guild_id))?;
        let guild = cache.guild(GuildId::new(guild_id))?;
        if guild.unavailable {
            return None;
        }
        let outdated = shard.observations.get(&guild_id).is_some_and(|observed| {
            observed.iter().any(|(user, observation)| {
                guild
                    .voice_states
                    .get(&serenity::all::UserId::new(*user))
                    .and_then(|state| state.channel_id)
                    .map(|id| id.get())
                    != observation.channel
            })
        });
        (!outdated).then(|| read(shard, &guild))
    }

    fn confirmed(&self, cache: &Cache, guild_id: u64) -> bool {
        self.with_confirmed_guild(cache, guild_id, |_, _| ())
            .is_some()
    }

    pub(crate) fn snapshot(&self, cache: &Cache, guild_id: u64) -> Option<GuildVoiceSnapshot> {
        self.with_confirmed_guild(cache, guild_id, |shard, guild| GuildVoiceSnapshot {
            guild_id,
            generation: shard.generation_of(guild_id),
            observations: shard
                .observations
                .get(&guild_id)
                .cloned()
                .unwrap_or_default(),
            observed_at: Utc::now(),
            channels: guild
                .channels
                .values()
                .filter(|channel| matches!(channel.kind, ChannelType::Voice | ChannelType::Stage))
                .map(|channel| (channel.id.get(), channel.parent_id.map(|id| id.get())))
                .collect(),
            members: guild
                .voice_states
                .iter()
                .filter_map(|(user, state)| {
                    state.channel_id.map(|channel| (user.get(), channel.get()))
                })
                .collect(),
        })
    }

    pub(crate) fn observe_voice(
        &self,
        guild_id: u64,
        user_id: u64,
        from_channel: Option<u64>,
        channel: Option<u64>,
        muted: bool,
        observed_at: DateTime<Utc>,
    ) {
        let Ok(mut shards) = self.shards.lock() else {
            return;
        };
        let Some(shard) = shards
            .values_mut()
            .find(|s| s.connected && s.loaded.contains(&guild_id))
        else {
            return;
        };
        let observation = shard
            .observations
            .entry(guild_id)
            .or_default()
            .entry(user_id)
            .or_insert(VoiceObservation {
                sequence: 0,
                changed_at: observed_at,
                from_channel,
                channel: from_channel,
                muted_since: None,
            });
        if from_channel != channel {
            observation.sequence += 1;
            observation.changed_at = observed_at;
            observation.from_channel = from_channel;
            observation.channel = channel;
            observation.muted_since = None;
        }
        observation.muted_since = if muted {
            observation.muted_since.or(Some(observed_at))
        } else {
            None
        };
    }
}

impl crate::DiscordAdapter {
    pub fn voice_cache_ready(&self, guild_id: u64) -> bool {
        self.voice_cache_health.confirmed(self.cache(), guild_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available(health: &VoiceCacheHealth, guild_id: u64) -> bool {
        health
            .shards
            .lock()
            .expect("lock")
            .values()
            .any(|shard| shard.connected && shard.loaded.contains(&guild_id))
    }

    #[test]
    fn ready_und_resumed_unterscheiden_frischen_und_wiederaufgenommenen_cache() {
        let health = VoiceCacheHealth::default();
        health.ready(0, [42]);
        assert!(!available(&health, 42));
        health.guild_loaded(0, 42);
        assert!(available(&health, 42));
        let first = health.shards.lock().expect("shards")[&0].generation;
        health.guild_loaded(0, 42);
        assert_eq!(health.shards.lock().expect("shards")[&0].generation, first);
        health.disconnected(0);
        let interrupted = health.shards.lock().expect("shards")[&0].generation;
        assert!(interrupted > first);
        assert!(!available(&health, 42));
        assert_eq!(health.resumed(0), vec![42]);
        assert!(available(&health, 42));
        // Replay restores the cache, but not uninterrupted wall-clock evidence.
        assert_eq!(
            health.shards.lock().expect("shards")[&0].generation,
            interrupted
        );
        // Eine neue Sitzung darf den alten Guild-Cache nicht freigeben.
        health.ready(0, [42]);
        assert!(health.shards.lock().expect("shards")[&0].generation > interrupted);
        assert!(!available(&health, 42));
        assert!(health.resumed(0).is_empty());
        health.guild_loaded(0, 42);
        assert!(available(&health, 42));
    }

    #[test]
    fn unavailable_und_fremde_shards_geben_keine_leeren_snapshots_frei() {
        let health = VoiceCacheHealth::default();
        health.ready(0, [42]);
        health.guild_loaded(0, 42);
        health.ready(1, [43]);
        health.guild_loaded(1, 43);
        health.disconnected(1);
        assert!(available(&health, 42));
        assert!(!available(&health, 43));
        health.guild_unavailable(42);
        assert!(!available(&health, 42));
        assert!(!health.resumed(0).contains(&42));
    }

    #[test]
    fn an_outage_of_one_server_keeps_the_voice_evidence_of_the_others() {
        let health = VoiceCacheHealth::default();
        health.ready(0, [42, 43]);
        health.guild_loaded(0, 42);
        health.guild_loaded(0, 43);
        health.observe_voice(42, 1, None, Some(5), false, Utc::now());
        health.observe_voice(43, 2, None, Some(6), false, Utc::now());
        let evidence = |guild: u64| {
            let shards = health.shards.lock().expect("shards");
            let shard = &shards[&0];
            (
                shard.generation_of(guild),
                shard.observations.contains_key(&guild),
            )
        };
        let other = evidence(42);
        let lost = evidence(43);
        health.guild_unavailable(43);
        assert_eq!(evidence(42), other);
        assert!(available(&health, 42));
        health.guild_loaded(0, 43);
        let (generation, observed) = evidence(43);
        assert!(generation > lost.0);
        assert!(!observed);
        health.disconnected(0);
        assert!(evidence(43).0 > generation);
        assert!(evidence(42).0 > other.0);
    }
}
