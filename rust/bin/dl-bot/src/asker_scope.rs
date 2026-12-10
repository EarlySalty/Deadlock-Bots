use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use dl_core::runtime_config::{self, AiOptions};
use dl_discord::DiscordAdapter;
use serenity::all::{GuildChannel, GuildId, Member, Permissions, UserId};

const REMEMBERED_LIMIT: usize = 4096;

type Remembered = HashMap<(u64, u64), (Instant, BTreeSet<u64>)>;

static REMEMBERED: LazyLock<Mutex<Remembered>> = LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug)]
pub struct AskerScopeLimits {
    fetch_timeout: Duration,
    fetched_ttl: Duration,
    failed_ttl: Duration,
}

impl AskerScopeLimits {
    pub fn from_options(options: &AiOptions) -> Self {
        Self {
            fetch_timeout: Duration::from_millis(
                options
                    .discord_scope_fetch_timeout_ms
                    .unwrap_or(runtime_config::DISCORD_SCOPE_DEFAULT_FETCH_TIMEOUT_MS),
            ),
            fetched_ttl: Duration::from_millis(
                options
                    .discord_scope_cache_ttl_ms
                    .unwrap_or(runtime_config::DISCORD_SCOPE_DEFAULT_CACHE_TTL_MS),
            ),
            failed_ttl: Duration::from_millis(
                options
                    .discord_scope_failure_ttl_ms
                    .unwrap_or(runtime_config::DISCORD_SCOPE_DEFAULT_FAILURE_TTL_MS),
            ),
        }
    }
}

impl Default for AskerScopeLimits {
    fn default() -> Self {
        Self::from_options(&AiOptions::default())
    }
}

pub(crate) async fn askers_readable_channels(
    adapter: &DiscordAdapter,
    limits: AskerScopeLimits,
    guild_id: u64,
    user_id: u64,
) -> BTreeSet<u64> {
    if guild_id == 0 || user_id == 0 {
        return BTreeSet::new();
    }
    if let Some(readable) = cached_readable_channels(adapter, guild_id, user_id) {
        return readable;
    }
    if adapter.cache().guild(GuildId::new(guild_id)).is_none() || adapter.members_complete(guild_id)
    {
        return BTreeSet::new();
    }
    let now = Instant::now();
    if let Some(readable) = remembered(guild_id, user_id, now) {
        return readable;
    }
    let (readable, ttl) = fetched_readable_channels(adapter, limits, guild_id, user_id).await;
    remember(guild_id, user_id, now + ttl, readable.clone());
    readable
}

pub(crate) fn cached_readable_channels(
    adapter: &DiscordAdapter,
    guild_id: u64,
    user_id: u64,
) -> Option<BTreeSet<u64>> {
    let guild = adapter.cache().guild(GuildId::new(guild_id))?;
    let member = guild.members.get(&UserId::new(user_id))?;
    Some(readable_channels_in(guild.channels.values(), |channel| {
        guild.user_permissions_in(channel, member)
    }))
}

async fn fetched_readable_channels(
    adapter: &DiscordAdapter,
    limits: AskerScopeLimits,
    guild_id: u64,
    user_id: u64,
) -> (BTreeSet<u64>, Duration) {
    let fetch = adapter
        .http
        .get_member(GuildId::new(guild_id), UserId::new(user_id));
    match tokio::time::timeout(limits.fetch_timeout, fetch).await {
        Ok(Ok(member)) => (
            readable_with_member(adapter, guild_id, &member),
            limits.fetched_ttl,
        ),
        Ok(Err(error)) => {
            tracing::warn!(guild_id, user_id, error = %error, "brain_readable_channels_fetch_failed");
            (BTreeSet::new(), limits.failed_ttl)
        }
        Err(_) => {
            tracing::warn!(guild_id, user_id, "brain_readable_channels_fetch_timed_out");
            (BTreeSet::new(), limits.failed_ttl)
        }
    }
}

fn readable_with_member(adapter: &DiscordAdapter, guild_id: u64, member: &Member) -> BTreeSet<u64> {
    adapter
        .cache()
        .guild(GuildId::new(guild_id))
        .map(|guild| {
            readable_channels_in(guild.channels.values(), |channel| {
                guild.user_permissions_in(channel, member)
            })
        })
        .unwrap_or_default()
}

fn readable_channels_in<'a>(
    channels: impl Iterator<Item = &'a GuildChannel>,
    permissions: impl Fn(&GuildChannel) -> Permissions,
) -> BTreeSet<u64> {
    channels
        .filter(|channel| {
            permissions(channel)
                .contains(Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY)
        })
        .map(|channel| channel.id.get())
        .collect()
}

fn remembered(guild_id: u64, user_id: u64, now: Instant) -> Option<BTreeSet<u64>> {
    let remembered = REMEMBERED.lock().ok()?;
    remembered
        .get(&(guild_id, user_id))
        .filter(|(until, _)| *until > now)
        .map(|(_, readable)| readable.clone())
}

fn remember(guild_id: u64, user_id: u64, until: Instant, readable: BTreeSet<u64>) {
    let Ok(mut remembered) = REMEMBERED.lock() else {
        return;
    };
    let now = Instant::now();
    remembered.retain(|_, (expires, _)| *expires > now);
    if remembered.len() >= REMEMBERED_LIMIT {
        return;
    }
    remembered.insert((guild_id, user_id), (until, readable));
}

pub struct MemberRoles {
    adapter: Arc<DiscordAdapter>,
    limits: AskerScopeLimits,
    guild_id: u64,
}

impl MemberRoles {
    pub fn new(adapter: Arc<DiscordAdapter>, limits: AskerScopeLimits, guild_id: u64) -> Self {
        Self {
            adapter,
            limits,
            guild_id,
        }
    }

    fn cached_roles(&self, user_id: u64) -> Option<Vec<u64>> {
        let guild = self.adapter.cache().guild(GuildId::new(self.guild_id))?;
        let member = guild.members.get(&UserId::new(user_id))?;
        Some(member.roles.iter().map(|role| role.get()).collect())
    }
}

#[async_trait::async_trait]
impl dl_community::brain_daily_limit::MemberRoleSource for MemberRoles {
    async fn roles(&self, user_id: u64) -> Option<Vec<u64>> {
        if self.guild_id == 0 || user_id == 0 {
            return None;
        }
        if let Some(roles) = self.cached_roles(user_id) {
            return Some(roles);
        }
        let fetch = self
            .adapter
            .http
            .get_member(GuildId::new(self.guild_id), UserId::new(user_id));
        match tokio::time::timeout(self.limits.fetch_timeout, fetch).await {
            Ok(Ok(member)) => Some(member.roles.iter().map(|role| role.get()).collect()),
            Ok(Err(error)) => {
                tracing::warn!(user_id, error = %error, "brain_daily_limit_role_fetch_failed");
                None
            }
            Err(_) => {
                tracing::warn!(user_id, "brain_daily_limit_role_fetch_timed_out");
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use serenity::all::{
        ChannelId, ChannelType, Guild, GuildCreateEvent, PermissionOverwrite,
        PermissionOverwriteType, Role, RoleId,
    };

    async fn silent_discord() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Testport");
        let addr = listener.local_addr().expect("Testadresse");
        let accepted = Arc::new(AtomicUsize::new(0));
        let counter = accepted.clone();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                counter.fetch_add(1, Ordering::SeqCst);
                open.push(stream);
            }
        });
        (addr, accepted)
    }

    fn cached_guild(adapter: &DiscordAdapter, member: Option<(u64, Vec<RoleId>)>) {
        let mut guild = Guild::default();
        guild.id = GuildId::new(1);
        let mut everyone = Role::default();
        everyone.id = RoleId::new(1);
        everyone.permissions = Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY;
        guild.roles.insert(everyone.id, everyone);
        let mut channel = GuildChannel::default();
        channel.id = ChannelId::new(5);
        channel.guild_id = guild.id;
        channel.kind = ChannelType::Text;
        guild.channels.insert(channel.id, channel);
        let mut staff = Role::default();
        staff.id = RoleId::new(2);
        guild.roles.insert(staff.id, staff);
        let mut private = GuildChannel::default();
        private.id = ChannelId::new(6);
        private.guild_id = guild.id;
        private.kind = ChannelType::Text;
        private.permission_overwrites = vec![
            PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
                kind: PermissionOverwriteType::Role(RoleId::new(1)),
            },
            PermissionOverwrite {
                allow: Permissions::VIEW_CHANNEL | Permissions::READ_MESSAGE_HISTORY,
                deny: Permissions::empty(),
                kind: PermissionOverwriteType::Role(RoleId::new(2)),
            },
        ];
        guild.channels.insert(private.id, private);
        if let Some((user_id, roles)) = member {
            let mut cached = Member::default();
            cached.user.id = UserId::new(user_id);
            cached.guild_id = guild.id;
            cached.roles = roles;
            guild.members.insert(cached.user.id, cached);
        }
        let cache = Arc::new(serenity::all::Cache::new());
        let mut event: GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Testcacheereignis");
        cache.update(&mut event);
        adapter.link_cache(cache);
    }

    #[tokio::test]
    async fn cached_member_needs_no_discord_call() {
        let (addr, accepted) = silent_discord().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        cached_guild(&adapter, Some((901, Vec::new())));
        assert_eq!(
            askers_readable_channels(&adapter, AskerScopeLimits::default(), 1, 901).await,
            BTreeSet::from([5])
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn asker_set_includes_channels_hidden_from_everyone() {
        let (addr, accepted) = silent_discord().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        cached_guild(&adapter, Some((904, vec![RoleId::new(2)])));
        assert_eq!(
            askers_readable_channels(&adapter, AskerScopeLimits::default(), 1, 904).await,
            BTreeSet::from([5, 6])
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn stalled_member_fetch_fails_closed_once_within_the_bound() {
        let (addr, accepted) = silent_discord().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        cached_guild(&adapter, None);
        for _ in 0..3 {
            let started = Instant::now();
            assert!(
                askers_readable_channels(&adapter, AskerScopeLimits::default(), 1, 902)
                    .await
                    .is_empty()
            );
            assert!(started.elapsed() < Duration::from_secs(5));
        }
        assert_eq!(accepted.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn uncached_guild_fails_closed_without_discord_call() {
        let (addr, accepted) = silent_discord().await;
        let adapter = DiscordAdapter::local_simulator(addr);
        assert!(
            askers_readable_channels(&adapter, AskerScopeLimits::default(), 1, 903)
                .await
                .is_empty()
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
    }
}
