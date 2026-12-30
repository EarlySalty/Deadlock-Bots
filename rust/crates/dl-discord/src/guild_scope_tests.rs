use super::*;
use dl_broker::port::DiscordPort;

const FOREIGN: u64 = 10;
const HOME: u64 = 20;
const FOREIGN_ADMIN: u64 = 5;
const HOME_ADMIN: u64 = 6;

fn guild(id: u64, admin: u64, members: &[u64]) -> serenity::all::Guild {
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(id);
    let mut everyone = serenity::all::Role::default();
    everyone.id = serenity::all::RoleId::new(id);
    everyone.permissions = serenity::all::Permissions::empty();
    guild.roles.insert(everyone.id, everyone);
    let mut admin_role = serenity::all::Role::default();
    admin_role.id = serenity::all::RoleId::new(id + 1);
    admin_role.permissions = serenity::all::Permissions::ADMINISTRATOR;
    guild.roles.insert(admin_role.id, admin_role);
    for &user in members {
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(user);
        member.guild_id = guild.id;
        if user == admin {
            member.roles = vec![serenity::all::RoleId::new(id + 1)];
        }
        guild.members.insert(member.user.id, member);
    }
    let mut channel = serenity::all::GuildChannel::default();
    channel.id = ChannelId::new(id * 100);
    channel.guild_id = guild.id;
    channel.kind = serenity::all::ChannelType::Voice;
    guild.channels.insert(channel.id, channel);
    guild
}

fn adapter_in_two_guilds() -> Arc<DiscordAdapter> {
    let adapter = DiscordAdapter::scoped("test-token", GuildScope::new(HOME, []));
    let cache = Arc::new(serenity::all::Cache::new());
    for guild in [
        guild(FOREIGN, FOREIGN_ADMIN, &[FOREIGN_ADMIN, HOME_ADMIN, 7]),
        guild(HOME, HOME_ADMIN, &[FOREIGN_ADMIN, HOME_ADMIN]),
    ] {
        let mut event: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("test guild"))
                .expect("cache event");
        cache.update(&mut event);
    }
    adapter.link_cache(cache);
    adapter.gateway_ready.store(true, Ordering::Relaxed);
    adapter
}

#[tokio::test]
async fn admin_rights_and_roles_of_a_foreign_guild_never_count() {
    let adapter = adapter_in_two_guilds();
    for guild_id in [None, Some(HOME)] {
        let access = adapter
            .member_access(guild_id, FOREIGN_ADMIN)
            .await
            .expect("member access");
        assert!(access.found);
        assert!(!access.is_administrator);
        assert!(access.role_ids.is_empty());
    }
    let foreign = adapter
        .member_access(Some(FOREIGN), FOREIGN_ADMIN)
        .await
        .expect("foreign guild request");
    assert!(!foreign.found);
    assert!(!foreign.is_administrator);
    assert!(foreign.role_ids.is_empty());
}

#[tokio::test]
async fn home_admin_keeps_access() {
    let access = adapter_in_two_guilds()
        .member_access(None, HOME_ADMIN)
        .await
        .expect("member access");
    assert!(access.is_administrator);
    assert_eq!(access.role_ids, vec![HOME + 1]);
}

#[tokio::test]
async fn fallbacks_resolve_to_home_although_a_foreign_guild_is_cached() {
    let adapter = adapter_in_two_guilds();
    assert_eq!(adapter.scoped_guild_ids(), vec![GuildId::new(HOME)]);
    let stats = adapter.guild_stats(None).await.expect("guild stats");
    assert_eq!(stats.guild_id, HOME);
    let members = adapter.list_members().await.expect("members");
    assert_eq!(members.len(), 2);
    assert!(adapter.resolve_names(&[7]).await.expect("names").is_empty());
    assert!(adapter.voice_members(FOREIGN * 100).await.is_err());
    assert!(adapter.voice_members(HOME * 100).await.is_ok());
}
