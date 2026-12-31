use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;

use dl_guild_settings::gate_state;
use dl_guild_settings::installs::InstallService;

use serenity::all::{
    Attachment, Cache, ChannelId, CommandDataOption, CommandDataOptionValue, Context, EventHandler,
    GatewayIntents, GuildChannel, GuildId, GuildMemberFlags, GuildMemberUpdateEvent, Interaction,
    InviteCreateEvent, InviteDeleteEvent, Member, Message, MessageId, MessageType,
    MessageUpdateEvent, OnlineStatus, Permissions, Reaction, ReactionType, Ready, Timestamp, User,
    UserId, VoiceState,
};
use serenity::async_trait;
use serenity::gateway::ActivityData;
use serenity::http::{GuildPagination, HttpError};
use songbird::{SerenityInit, Songbird};

use dl_core::feature_key::FeatureKey;

use crate::adapter::DiscordAdapter;
use crate::core_user_sync::{
    profile_from_interaction, profile_from_user, CoreUserEventKind, CoreUserProfile, CoreUserSync,
};
use crate::dispatcher::{
    member_screening_completed_event, role_events_from_diff, ChannelEvent, Dispatcher,
    GatewayEvent, InteractionEvent, MemberEvent, MessageAttachment, MessageDeleteEvent,
    MessageEvent, MessageRevisionEvent, PresenceEvent, VoiceEvent,
};
use crate::guild_gate::Scope;
use crate::interactions::InteractionRouter;
use crate::invite_tracker::InviteTracker;

const RECONCILE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const GUILD_PAGE_SIZE: u16 = 200;
const UNKNOWN_GUILD_CODE: isize = 10004;
const MISSING_ACCESS_CODE: isize = 50001;

const IMAGE_ATTACHMENT_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif", ".bmp", ".tif", ".tiff", ".heic", ".heif",
];

pub fn is_user_message(message: &Message) -> bool {
    !message.author.bot
        && message.webhook_id.is_none()
        && matches!(
            message.kind,
            MessageType::Regular | MessageType::InlineReply
        )
}

fn local_author_nick(cache: &Cache, message: &Message) -> Option<Option<String>> {
    let cached = message.guild_id.and_then(|guild_id| {
        let guild = cache.guild(guild_id)?;
        let member = guild.members.get(&message.author.id)?;
        Some(member.nick.clone())
    });
    cached.or_else(|| message.member.as_ref().map(|member| member.nick.clone()))
}

async fn author_nick(ctx: &Context, message: &Message) -> Option<String> {
    match local_author_nick(&ctx.cache, message) {
        Some(nick) => nick,
        None => message.author_nick(ctx).await,
    }
}

async fn message_event(ctx: &Context, message: &Message) -> Option<MessageEvent> {
    let Some(message_created_at) = chrono::DateTime::from_timestamp(
        message.timestamp.unix_timestamp(),
        message.timestamp.nanosecond(),
    ) else {
        tracing::error!("Discord-Nachricht enthält keinen gültigen UTC-Zeitpunkt");
        return None;
    };
    let (
        author_is_admin,
        author_can_manage_messages,
        author_can_manage_guild,
        author_is_staff,
        author_joined_at,
        author_staff_status_known,
    ) = message
        .guild_id
        .and_then(|guild_id| {
            let guild = ctx.cache.guild(guild_id)?;
            if let Some(member) = guild.members.get(&message.author.id) {
                let flags = permission_flags(guild.member_permissions(member));
                return Some((
                    flags.author_is_admin,
                    flags.author_can_manage_messages,
                    flags.author_can_manage_guild,
                    flags.author_is_staff,
                    member.joined_at.map(|t| t.unix_timestamp()),
                    true,
                ));
            }
            let member = message.member.as_deref()?;
            let flags =
                permission_flags(guild.partial_member_permissions(message.author.id, member));
            Some((
                flags.author_is_admin,
                flags.author_can_manage_messages,
                flags.author_can_manage_guild,
                flags.author_is_staff,
                member.joined_at.map(|t| t.unix_timestamp()),
                true,
            ))
        })
        .unwrap_or((false, false, false, false, None, false));
    let image_attachment_urls: Vec<String> = message
        .attachments
        .iter()
        .filter(|a| is_image_attachment(a.content_type.as_deref(), &a.filename))
        .map(|a| a.url.clone())
        .collect();
    let attachments = message_attachments(&message.attachments);
    let image_attachment_count = image_attachment_urls.len() as u32;
    let reply_message_id = message
        .message_reference
        .as_ref()
        .and_then(|reference| reference.message_id)
        .map(|id| id.get());
    let reply_channel_id = message
        .message_reference
        .as_ref()
        .map(|reference| reference.channel_id.get());
    Some(MessageEvent {
        guild_id: message.guild_id.map(|g| g.get()),
        channel_id: message.channel_id.get(),
        message_id: message.id.get(),
        author_id: message.author.id.get(),
        author_display_name: author_nick(ctx, message)
            .await
            .unwrap_or_else(|| message.author.name.to_string()),
        author_is_admin,
        author_can_manage_messages,
        author_can_manage_guild,
        author_is_staff,
        author_staff_status_known,
        content: message.content.clone(),
        message_created_at,
        is_reply: message.message_reference.is_some(),
        reply_message_id,
        reply_channel_id,
        attachment_count: message.attachments.len() as u32,
        image_attachment_count,
        image_attachment_urls,
        attachments,
        author_created_at: message.author.id.created_at().unix_timestamp(),
        author_joined_at,
    })
}

pub fn message_attachments(attachments: &[Attachment]) -> Vec<MessageAttachment> {
    attachments
        .iter()
        .map(|attachment| MessageAttachment {
            url: attachment.url.clone(),
            content_type: attachment.content_type.clone().unwrap_or_default(),
            filename: attachment.filename.clone(),
        })
        .collect()
}

pub fn timestamp_utc(timestamp: Timestamp) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::from_timestamp(timestamp.unix_timestamp(), timestamp.nanosecond())
}

fn message_revision_event(event: &MessageUpdateEvent) -> Option<MessageRevisionEvent> {
    let edited_at = timestamp_utc(event.edited_timestamp?)?;
    let guild_id = event.guild_id?.get();
    if event.author.as_ref().is_some_and(|author| author.bot)
        || matches!(event.webhook_id, Some(Some(_)))
        || event
            .kind
            .is_some_and(|kind| !matches!(kind, MessageType::Regular | MessageType::InlineReply))
        || (event.content.is_none() && event.attachments.is_none())
    {
        return None;
    }
    Some(MessageRevisionEvent {
        guild_id,
        channel_id: event.channel_id.get(),
        message_id: event.id.get(),
        author_id: event.author.as_ref().map(|author| author.id.get()),
        created_at: event.timestamp.and_then(timestamp_utc),
        edited_at,
        content: event.content.clone(),
        attachments: event.attachments.as_deref().map(message_attachments),
    })
}

fn message_delete_event(
    guild_id: Option<GuildId>,
    channel_id: ChannelId,
    message_ids: &[MessageId],
) -> Option<MessageDeleteEvent> {
    if message_ids.is_empty() {
        return None;
    }
    Some(MessageDeleteEvent {
        guild_id: guild_id?.get(),
        channel_id: channel_id.get(),
        message_ids: message_ids.iter().map(|id| id.get()).collect(),
        deleted_at: chrono::Utc::now(),
    })
}

fn edited_user_message(event: &MessageUpdateEvent) -> Option<Message> {
    event.edited_timestamp?;
    event.author.as_ref()?;
    event.timestamp?;
    event.guild_id?;
    if event.content.is_none() && event.attachments.is_none() {
        return None;
    }
    let mut message = Message::default();
    event.apply_to_message(&mut message);
    is_user_message(&message).then_some(message)
}

fn ready_contains_guild(guild_ids: impl IntoIterator<Item = u64>, guild_id: u64) -> bool {
    guild_ids.into_iter().any(|candidate| candidate == guild_id)
}

fn voice_worker_intents() -> GatewayIntents {
    GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Membership {
    Member,
    Gone,
    Uncertain,
}

struct Installs {
    adapter: Arc<DiscordAdapter>,
    service: InstallService,
    pool: sqlx::PgPool,
    reconciling: tokio::sync::Mutex<()>,
    periodic: Once,
}

impl Installs {
    fn new(adapter: Arc<DiscordAdapter>, pool: sqlx::PgPool) -> Arc<Self> {
        Arc::new(Self {
            adapter,
            service: InstallService::new(pool.clone()),
            pool,
            reconciling: tokio::sync::Mutex::new(()),
            periodic: Once::new(),
        })
    }

    fn foreign(&self, guild_id: u64) -> Option<i64> {
        if guild_id == self.adapter.guild_scope().home() {
            return None;
        }
        i64::try_from(guild_id).ok().filter(|id| *id > 0)
    }

    async fn present(&self, guild_id: u64, owner_id: Option<u64>) {
        let Some(id) = self.foreign(guild_id) else {
            return;
        };
        let owner_id = owner_id.and_then(|owner| i64::try_from(owner).ok());
        if let Err(error) = self.service.observe_present(id, owner_id).await {
            tracing::warn!(guild_id, %error, "server arrival not stored");
        }
    }

    async fn unavailable(&self, guild_id: u64) {
        let Some(id) = self.foreign(guild_id) else {
            return;
        };
        if let Err(error) = self.service.mark_unavailable(id).await {
            tracing::warn!(guild_id, %error, "server outage not stored");
        }
    }

    async fn left(&self, guild_id: u64) {
        let Some(id) = self.foreign(guild_id) else {
            return;
        };
        match self.membership(guild_id).await {
            Membership::Member => {}
            Membership::Gone => {
                if let Err(error) = self.service.observe_removed(id).await {
                    tracing::warn!(guild_id, %error, "server removal not stored");
                }
            }
            Membership::Uncertain => self.unavailable(guild_id).await,
        }
    }

    async fn membership(&self, guild_id: u64) -> Membership {
        match self
            .adapter
            .rest(|http| http.get_guild(GuildId::new(guild_id)))
            .await
        {
            Ok(_) => Membership::Member,
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if matches!(response.status_code.as_u16(), 403 | 404)
                    && matches!(
                        response.error.code,
                        UNKNOWN_GUILD_CODE | MISSING_ACCESS_CODE
                    ) =>
            {
                Membership::Gone
            }
            Err(error) => {
                tracing::warn!(guild_id, %error, "server membership unclear");
                Membership::Uncertain
            }
        }
    }

    async fn listed(&self) -> Option<BTreeSet<u64>> {
        let mut found = BTreeSet::new();
        let mut after: Option<u64> = None;
        loop {
            let target = after.map(|id| GuildPagination::After(GuildId::new(id)));
            let page = self
                .adapter
                .rest(|http| http.get_guilds(target, Some(u64::from(GUILD_PAGE_SIZE))))
                .await
                .map_err(|error| tracing::warn!(%error, "server list not readable"))
                .ok()?;
            let full = page.len() >= usize::from(GUILD_PAGE_SIZE);
            let last = page.iter().map(|guild| guild.id.get()).max();
            found.extend(page.iter().map(|guild| guild.id.get()));
            if !full {
                return Some(found);
            }
            if last <= after {
                return None;
            }
            after = last;
        }
    }

    async fn reconcile(&self) {
        let _running = self.reconciling.lock().await;
        let listed = self.listed().await.filter(|listed| !listed.is_empty());
        let state = match gate_state::load(&self.pool, None).await {
            Ok(state) => state,
            Err(error) => {
                tracing::warn!(%error, "server reconcile skipped, registry not readable");
                return;
            }
        };
        let known: HashMap<i64, &gate_state::Server> = state
            .servers
            .iter()
            .map(|server| (server.guild_id, server))
            .collect();
        let unavailable: BTreeSet<u64> = self
            .adapter
            .cache()
            .unavailable_guilds()
            .iter()
            .map(|guild| guild.key().get())
            .collect();
        let seen: BTreeSet<u64> = self
            .adapter
            .cache()
            .guilds()
            .iter()
            .map(|guild| guild.get())
            .collect();
        let confirmed = listed.clone().unwrap_or_default();
        for &guild_id in seen.union(&confirmed) {
            let Some(id) = self.foreign(guild_id) else {
                continue;
            };
            let due = known.get(&id).is_none_or(|server| {
                confirmed.contains(&guild_id)
                    && (server.status == "removed"
                        || (server.unavailable && !unavailable.contains(&guild_id)))
            });
            if due {
                let owner_id = self
                    .adapter
                    .cache()
                    .guild(GuildId::new(guild_id))
                    .map(|guild| guild.owner_id.get());
                self.present(guild_id, owner_id).await;
            }
        }
        let Some(listed) = listed else {
            tracing::warn!("server removals not checked, no complete server list");
            return;
        };
        let absent = state
            .servers
            .iter()
            .filter(|server| matches!(server.status.as_str(), "pending_setup" | "active"))
            .filter_map(|server| u64::try_from(server.guild_id).ok())
            .filter(|guild_id| !listed.contains(guild_id));
        for guild_id in absent {
            self.left(guild_id).await;
        }
    }

    fn start_reconcile(self: &Arc<Self>) {
        let installs = self.clone();
        tokio::spawn(async move { installs.reconcile().await });
        self.periodic.call_once(|| {
            let installs = self.clone();
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(RECONCILE_INTERVAL).await;
                    installs.reconcile().await;
                }
            });
        });
    }
}

struct Handler {
    installs: Arc<Installs>,
    adapter: Arc<DiscordAdapter>,
    dispatcher: Arc<Dispatcher>,
    router: Arc<InteractionRouter>,
    invite_tracker: Arc<InviteTracker>,
    core_user_sync: Arc<CoreUserSync>,
    reaction_roles: Option<Arc<dyn ReactionRoleGatewayPort>>,
    presence_status: String,
    recording_readiness: Arc<AtomicBool>,
    recording_guild_id: u64,
}

struct VoiceWorkerHandler {
    readiness: Arc<AtomicBool>,
    guild_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PermissionFlags {
    author_is_admin: bool,
    author_can_manage_messages: bool,
    author_can_manage_guild: bool,
    author_is_staff: bool,
}

fn is_staff_permissions(perms: Permissions) -> bool {
    perms.administrator() || perms.manage_messages() || perms.manage_guild()
}

fn permission_flags(perms: Permissions) -> PermissionFlags {
    PermissionFlags {
        author_is_admin: perms.administrator(),
        author_can_manage_messages: perms.manage_messages(),
        author_can_manage_guild: perms.administrator() || perms.manage_guild(),
        author_is_staff: is_staff_permissions(perms),
    }
}

/// Classifies Discord attachments that carry image media (for takeover wave
/// detection, evidence mirroring, and Brain context). Whether an attachment can
/// be sent to the Vision API directly, transcoded/downscaled to JPEG, or must
/// be routed to human review as unanalysable input is decided by
/// `dl_ai::vision_image` from the actual file bytes rather than this header
/// check.
pub fn is_image_attachment(content_type: Option<&str>, filename: &str) -> bool {
    let content_type_is_image = content_type
        .map(|c| c.to_ascii_lowercase().starts_with("image/"))
        .unwrap_or(false);
    let filename = filename.to_ascii_lowercase();
    content_type_is_image
        || IMAGE_ATTACHMENT_EXTENSIONS
            .iter()
            .any(|ext| filename.ends_with(ext))
}

pub const DEFAULT_PRESENCE_STATUS: &str = "DM Support";

pub fn presence_activity(status: &str) -> ActivityData {
    ActivityData::custom(status)
}

fn screening_completed_from_member_update(
    guild_id: u64,
    user_id: u64,
    before_pending: bool,
    after_pending: Option<bool>,
) -> Option<MemberEvent> {
    let after_pending = after_pending?;
    member_screening_completed_event(guild_id, user_id, before_pending, after_pending)
}

fn completed_onboarding_from_member_update(
    guild_id: u64,
    user_id: u64,
    before_flags: GuildMemberFlags,
    after_flags: Option<GuildMemberFlags>,
) -> Option<MemberEvent> {
    let after_flags = after_flags?;
    (!before_flags.contains(GuildMemberFlags::COMPLETED_ONBOARDING)
        && after_flags.contains(GuildMemberFlags::COMPLETED_ONBOARDING))
    .then_some(MemberEvent::NativeOnboardingCompleted { guild_id, user_id })
}

fn known_previous_member(old: Option<Member>) -> Option<Member> {
    old.filter(|member| member.joined_at.is_some())
}

fn is_self_reaction_user(
    user_id: UserId,
    current_user_id: UserId,
    application_id: Option<u64>,
) -> bool {
    user_id == current_user_id || application_id == Some(user_id.get())
}

fn command_route(name: &str, options: &[CommandDataOption]) -> String {
    if let Some(option) = options.first() {
        if let CommandDataOptionValue::SubCommand(inner) = &option.value {
            return format!("{name} {}", command_route(&option.name, inner));
        }
        if let CommandDataOptionValue::SubCommandGroup(inner) = &option.value {
            return format!("{name} {}", command_route(&option.name, inner));
        }
    }
    name.to_string()
}

fn interaction_event(interaction: &Interaction) -> Option<InteractionEvent> {
    match interaction {
        Interaction::Command(cmd) => Some(InteractionEvent {
            guild_id: cmd.guild_id.map(|id| id.get()),
            channel_id: Some(cmd.channel_id.get()),
            message_id: None,
            interaction_id: cmd.id.get(),
            user_id: cmd.user.id.get(),
            interaction_kind: "command",
            route: Some(command_route(&cmd.data.name, &cmd.data.options)),
            occurred_at: cmd.id.created_at().unix_timestamp(),
        }),
        Interaction::Component(component) => Some(InteractionEvent {
            guild_id: component.guild_id.map(|id| id.get()),
            channel_id: Some(component.channel_id.get()),
            message_id: Some(component.message.id.get()),
            interaction_id: component.id.get(),
            user_id: component.user.id.get(),
            interaction_kind: "component",
            route: Some(component.data.custom_id.to_string()),
            occurred_at: component.id.created_at().unix_timestamp(),
        }),
        Interaction::Modal(modal) => Some(InteractionEvent {
            guild_id: modal.guild_id.map(|id| id.get()),
            channel_id: Some(modal.channel_id.get()),
            message_id: modal.message.as_ref().map(|message| message.id.get()),
            interaction_id: modal.id.get(),
            user_id: modal.user.id.get(),
            interaction_kind: "modal",
            route: Some(modal.data.custom_id.to_string()),
            occurred_at: modal.id.created_at().unix_timestamp(),
        }),
        _ => None,
    }
}

#[async_trait]
pub trait ReactionRoleGatewayPort: Send + Sync {
    async fn reaction_add(&self, event: ReactionRoleAddEvent);

    async fn reaction_remove(
        &self,
        guild_id: u64,
        channel_id: u64,
        message_id: u64,
        user_id: u64,
        emoji: ReactionType,
        is_bot: bool,
    );
}

#[derive(Debug, Clone)]
pub struct ReactionRoleAddEvent {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub display_name: Option<String>,
    pub emoji: ReactionType,
    pub is_bot: bool,
}

async fn reaction_user_is_bot(
    adapter: &DiscordAdapter,
    ctx: &Context,
    guild_id: Option<GuildId>,
    user_id: UserId,
    member_is_bot: Option<bool>,
) -> bool {
    if is_self_reaction_user(
        user_id,
        ctx.cache.current_user().id,
        ctx.http.application_id().map(|id| id.get()),
    ) {
        return true;
    }
    if let Some(is_bot) = member_is_bot {
        return is_bot;
    }
    if let Some(guild_id) = guild_id {
        let cached = ctx
            .cache
            .guild(guild_id)
            .and_then(|guild| guild.members.get(&user_id).map(|member| member.user.bot));
        if let Some(is_bot) = cached {
            return is_bot;
        }
    }
    match adapter.rest(|http| http.get_user(user_id)).await {
        Ok(user) => user.bot,
        Err(err) => {
            tracing::debug!(%err, user_id = user_id.get(), "Reaction-User nicht auflösbar; Event wird verarbeitet");
            false
        }
    }
}

impl Handler {
    fn record_core_user(&self, kind: CoreUserEventKind, profile: Option<CoreUserProfile>) {
        let Some(profile) = profile else {
            return;
        };
        self.core_user_sync.record(kind, profile);
    }

    fn serves(&self, guild_id: u64) -> bool {
        self.dispatcher.serves(guild_id)
    }

    fn serves_context(&self, guild_id: Option<GuildId>) -> bool {
        guild_id.is_none_or(|guild_id| self.serves(guild_id.get()))
    }

    fn serves_reactions(&self, guild_id: Option<GuildId>) -> bool {
        let Some(guild_id) = guild_id.map(GuildId::get) else {
            return true;
        };
        guild_id == self.dispatcher.home()
            || self.dispatcher.gate().is_some_and(|gate| {
                gate.enforce(guild_id, Scope::Feature(FeatureKey::ReactionRoles))
                    .is_ok()
            })
    }

    fn served(&self, guild_ids: impl IntoIterator<Item = u64>) -> Vec<u64> {
        let home = self.dispatcher.home();
        let mut served: Vec<u64> = guild_ids
            .into_iter()
            .filter(|&guild_id| self.serves(guild_id))
            .collect();
        served.sort_unstable_by_key(|&guild_id| (guild_id != home, guild_id));
        served
    }

    async fn guild_gone(&self, guild: serenity::all::UnavailableGuild) {
        if guild.id.get() != self.dispatcher.home() {
            if guild.unavailable {
                self.installs.unavailable(guild.id.get()).await;
            } else {
                self.installs.left(guild.id.get()).await;
            }
            if !self.serves(guild.id.get()) {
                return;
            }
        } else if !guild.unavailable {
            tracing::error!(path = "guild_delete", "home_deletion_blocked");
        }
        self.adapter.member_chunks.forget(guild.id.get());
        self.adapter
            .invite_snapshot_health()
            .invalidate(guild.id.get())
            .await;
        self.adapter
            .voice_cache_health
            .guild_unavailable(guild.id.get());
    }
}

fn interaction_guild_id(interaction: &Interaction) -> Option<GuildId> {
    match interaction {
        Interaction::Command(command) | Interaction::Autocomplete(command) => command.guild_id,
        Interaction::Component(component) => component.guild_id,
        Interaction::Modal(modal) => modal.guild_id,
        _ => None,
    }
}

fn request_member_chunks(ctx: &Context, adapter: &DiscordAdapter, guild_id: u64) {
    let nonce = adapter.member_chunks.begin(guild_id);
    ctx.shard.chunk_guild(
        GuildId::new(guild_id),
        None,
        false,
        serenity::all::ChunkGuildFilter::None,
        Some(nonce),
    );
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        self.adapter.record_bot_user_id(ready.user.id.get());
        self.adapter.invite_snapshot_health().invalidate_all().await;
        self.adapter.voice_cache_health.ready(
            ctx.shard_id.0,
            self.served(ready.guilds.iter().map(|guild| guild.id.get())),
        );
        self.adapter.member_chunks.invalidate_all();
        let fresh_guilds: Vec<u64> = ready
            .guilds
            .iter()
            .filter(|guild| {
                ctx.cache
                    .guild(guild.id)
                    .is_some_and(|cached| !cached.unavailable)
            })
            .map(|guild| guild.id.get())
            .collect();
        let fresh_guilds = self.served(fresh_guilds);
        for &guild_id in &fresh_guilds {
            self.adapter
                .voice_cache_health
                .guild_loaded(ctx.shard_id.0, guild_id);
            request_member_chunks(&ctx, &self.adapter, guild_id);
        }
        self.adapter.gateway_ready.store(true, Ordering::Relaxed);
        self.adapter.community_gateway.ready(
            ctx.shard_id.0,
            ready
                .guilds
                .iter()
                .any(|guild| guild.id.get() == 1289721245281292288),
        );
        self.recording_readiness.store(
            ready_contains_guild(
                ready.guilds.iter().map(|guild| guild.id.get()),
                self.recording_guild_id,
            ),
            Ordering::Release,
        );
        ctx.set_activity(Some(presence_activity(&self.presence_status)));
        self.dispatcher.publish_gateway(GatewayEvent::Ready {
            guild_count: ready.guilds.len(),
        });
        if !fresh_guilds.is_empty() {
            self.dispatcher.publish_gateway(GatewayEvent::CacheReady {
                guild_ids: fresh_guilds,
            });
        }
        tracing::info!(user = %ready.user.name, guilds = ready.guilds.len(), "Gateway READY");
        self.installs.start_reconcile();
    }

    async fn resume(&self, ctx: Context, _event: serenity::all::ResumedEvent) {
        self.adapter.invite_snapshot_health().invalidate_all().await;
        self.adapter.community_gateway.resume(ctx.shard_id.0);
        let guild_ids = self.served(self.adapter.voice_cache_health.resumed(ctx.shard_id.0));
        for &guild_id in &guild_ids {
            request_member_chunks(&ctx, &self.adapter, guild_id);
        }
        self.dispatcher
            .publish_gateway(GatewayEvent::CacheReady { guild_ids });
        self.installs.start_reconcile();
    }

    async fn shard_stage_update(
        &self,
        _ctx: Context,
        event: serenity::gateway::ShardStageUpdateEvent,
    ) {
        self.adapter.community_gateway.stage(
            event.shard_id.0,
            event.new == serenity::gateway::ConnectionStage::Connected,
        );
        if event.new != serenity::gateway::ConnectionStage::Connected {
            self.adapter.member_chunks.invalidate_all();
            self.adapter.invite_snapshot_health().invalidate_all().await;
            self.adapter
                .voice_cache_health
                .disconnected(event.shard_id.0);
        }
    }

    async fn guild_create(&self, ctx: Context, guild: serenity::all::Guild, _is_new: Option<bool>) {
        if guild.id.get() != self.dispatcher.home() {
            if guild.unavailable {
                self.installs.unavailable(guild.id.get()).await;
            } else {
                self.installs
                    .present(guild.id.get(), Some(guild.owner_id.get()))
                    .await;
            }
            if !self.serves(guild.id.get()) {
                tracing::warn!(
                    guild_id = guild.id.get(),
                    "Fremder Server verbunden: seine Ereignisse werden ignoriert"
                );
                return;
            }
        }
        if !guild.unavailable {
            self.adapter
                .voice_cache_health
                .guild_loaded(ctx.shard_id.0, guild.id.get());
            request_member_chunks(&ctx, &self.adapter, guild.id.get());
            self.dispatcher.publish_gateway(GatewayEvent::CacheReady {
                guild_ids: vec![guild.id.get()],
            });
            self.dispatcher
                .publish_gateway(GatewayEvent::GuildReloaded {
                    guild_id: guild.id.get(),
                });
        }
    }

    async fn guild_members_chunk(
        &self,
        _ctx: Context,
        chunk: serenity::all::GuildMembersChunkEvent,
    ) {
        self.adapter.member_chunks.received(
            chunk.guild_id.get(),
            chunk.nonce.as_deref(),
            chunk.chunk_index,
            chunk.chunk_count,
        );
    }

    async fn guild_delete(
        &self,
        _ctx: Context,
        guild: serenity::all::UnavailableGuild,
        _full: Option<serenity::all::Guild>,
    ) {
        self.guild_gone(guild).await;
    }

    async fn cache_ready(&self, ctx: Context, guilds: Vec<GuildId>) {
        let guilds: Vec<GuildId> = guilds
            .into_iter()
            .filter(|guild_id| self.serves(guild_id.get()))
            .collect();
        for guild_id in &guilds {
            self.adapter
                .voice_cache_health
                .guild_loaded(ctx.shard_id.0, guild_id.get());
        }
        self.dispatcher.publish_gateway(GatewayEvent::CacheReady {
            guild_ids: guilds.iter().map(|gid| gid.get()).collect(),
        });
        for gid in &guilds {
            if let Err(error) = self.invite_tracker.prime(&ctx.http, gid.get()).await {
                tracing::debug!(guild_id = gid.get(), %error, "Invite-Snapshot konnte nicht gespeichert werden");
            }
        }
        tracing::info!(guilds = guilds.len(), "Invite-Snapshots geprimt");
    }

    async fn presence_update(&self, _ctx: Context, new_data: serenity::all::Presence) {
        let Some(guild_id) = new_data.guild_id else {
            return;
        };
        if matches!(
            new_data.status,
            OnlineStatus::Offline | OnlineStatus::Invisible
        ) {
            return;
        }
        self.dispatcher.publish_presence(PresenceEvent {
            guild_id: guild_id.get(),
            user_id: new_data.user.id.get(),
        });
    }

    async fn interaction_create(&self, _ctx: Context, interaction: serenity::all::Interaction) {
        if self.serves_context(interaction_guild_id(&interaction)) {
            self.record_core_user(
                CoreUserEventKind::InteractionCreate,
                profile_from_interaction(&interaction),
            );
            if let Some(event) = interaction_event(&interaction) {
                self.dispatcher.publish_interaction(event);
            }
        }
        crate::dispatch::dispatch(&self.adapter, &self.router, &interaction).await;
    }

    async fn reaction_add(&self, ctx: Context, add: Reaction) {
        if !self.serves_reactions(add.guild_id) {
            return;
        }
        let Some(port) = &self.reaction_roles else {
            return;
        };
        let (Some(guild_id), Some(user_id)) = (add.guild_id, add.user_id) else {
            return;
        };
        let member_is_bot = add.member.as_ref().map(|member| member.user.bot);
        let display_name = add
            .member
            .as_ref()
            .map(|member| member.display_name().to_string());
        let is_bot =
            reaction_user_is_bot(&self.adapter, &ctx, add.guild_id, user_id, member_is_bot).await;
        port.reaction_add(ReactionRoleAddEvent {
            guild_id: guild_id.get(),
            channel_id: add.channel_id.get(),
            message_id: add.message_id.get(),
            user_id: user_id.get(),
            display_name,
            emoji: add.emoji,
            is_bot,
        })
        .await;
    }

    async fn reaction_remove(&self, ctx: Context, removed: Reaction) {
        if !self.serves_reactions(removed.guild_id) {
            return;
        }
        let Some(port) = &self.reaction_roles else {
            return;
        };
        let (Some(guild_id), Some(user_id)) = (removed.guild_id, removed.user_id) else {
            return;
        };
        let is_bot =
            reaction_user_is_bot(&self.adapter, &ctx, removed.guild_id, user_id, None).await;
        port.reaction_remove(
            guild_id.get(),
            removed.channel_id.get(),
            removed.message_id.get(),
            user_id.get(),
            removed.emoji,
            is_bot,
        )
        .await;
    }

    async fn message(&self, ctx: Context, message: Message) {
        if !is_user_message(&message) || !self.serves_context(message.guild_id) {
            return;
        }
        self.record_core_user(
            CoreUserEventKind::MessageCreate,
            profile_from_user(&message.author),
        );
        if let Some(event) = message_event(&ctx, &message).await {
            self.dispatcher.publish_message(event);
        }
    }

    async fn message_update(
        &self,
        ctx: Context,
        _old_if_available: Option<Message>,
        _new: Option<Message>,
        event: MessageUpdateEvent,
    ) {
        if !self.serves_context(event.guild_id) {
            return;
        }
        if let Some(revision) = message_revision_event(&event) {
            self.dispatcher.publish_message_revision(revision);
        }
        let Some(message) = edited_user_message(&event) else {
            return;
        };
        if let Some(event) = message_event(&ctx, &message).await {
            self.dispatcher.publish_message_edit(event);
        }
    }

    async fn message_delete(
        &self,
        _ctx: Context,
        channel_id: ChannelId,
        deleted_message_id: MessageId,
        guild_id: Option<GuildId>,
    ) {
        if let Some(event) = message_delete_event(guild_id, channel_id, &[deleted_message_id]) {
            self.dispatcher.publish_message_delete(event);
        }
    }

    async fn message_delete_bulk(
        &self,
        _ctx: Context,
        channel_id: ChannelId,
        multiple_deleted_messages_ids: Vec<MessageId>,
        guild_id: Option<GuildId>,
    ) {
        if let Some(event) =
            message_delete_event(guild_id, channel_id, &multiple_deleted_messages_ids)
        {
            self.dispatcher.publish_message_delete(event);
        }
    }

    async fn guild_member_addition(&self, ctx: Context, member: Member) {
        if !self.serves(member.guild_id.get()) {
            return;
        }
        self.record_core_user(
            CoreUserEventKind::GuildMemberAdd,
            profile_from_user(&member.user),
        );
        let metadata = match self.invite_tracker.on_join(&ctx.http, &member).await {
            Ok(metadata) => metadata,
            Err(error) => {
                tracing::debug!(guild_id = member.guild_id.get(), %error.source, "Invite-Attribution nach DB-Fehler unbekannt");
                error.metadata
            }
        };
        let join_position = ctx
            .cache
            .guild(member.guild_id)
            .map(|g| g.members.len() as i64);
        self.dispatcher.publish_member(MemberEvent::Join {
            guild_id: member.guild_id.get(),
            user_id: member.user.id.get(),
            display_name: member.display_name().to_string(),
            account_created_at: member.user.id.created_at().unix_timestamp(),
            join_position,
            is_bot: member.user.bot,
            metadata,
        });
    }

    async fn guild_member_removal(
        &self,
        _ctx: Context,
        guild_id: GuildId,
        user: User,
        member: Option<Member>,
    ) {
        self.dispatcher.publish_member(MemberEvent::Remove {
            guild_id: guild_id.get(),
            user_id: user.id.get(),
            display_name: member
                .as_ref()
                .map(|m| m.display_name().to_string())
                .or_else(|| user.global_name.clone())
                .unwrap_or_else(|| user.name.to_string()),
            is_bot: user.bot,
        });
    }

    async fn guild_member_update(
        &self,
        _ctx: Context,
        old: Option<Member>,
        new: Option<Member>,
        event: GuildMemberUpdateEvent,
    ) {
        if !self.serves(event.guild_id.get()) {
            return;
        }
        self.record_core_user(
            CoreUserEventKind::GuildMemberUpdate,
            profile_from_user(&event.user),
        );
        let guild_id = event.guild_id.get();
        let user_id = event.user.id.get();

        let Some(old) = known_previous_member(old) else {
            tracing::info!(
                guild_id,
                user_id,
                "Mitglied-Update ohne bekannten Vorzustand: keine abgeleiteten Ereignisse"
            );
            return;
        };
        if let Some(event) =
            completed_onboarding_from_member_update(guild_id, user_id, old.flags, event.flags)
        {
            self.dispatcher.publish_member(event);
        }
        if let Some(event) = screening_completed_from_member_update(
            guild_id,
            user_id,
            old.pending,
            new.as_ref().map(|m| m.pending),
        ) {
            self.dispatcher.publish_member(event);
        }
        let after_roles: &[serenity::all::RoleId] = new
            .as_ref()
            .map(|m| m.roles.as_slice())
            .unwrap_or(&event.roles);
        if guild_id == self.recording_guild_id && !event.user.bot {
            if let Some(role) = crate::supporter_welcome::newly_supporting(&old.roles, after_roles)
            {
                if let Some(pool) = self.adapter.dm_gate.get() {
                    let pool = pool.clone();
                    let http = self.adapter.http.clone();
                    tokio::spawn(async move {
                        if let Err(error) =
                            crate::supporter_welcome::send(&pool, &http, user_id, role).await
                        {
                            tracing::warn!(%error, "Supporter welcome failed");
                        }
                    });
                }
            }
        }
        let before_roles: Vec<u64> = old.roles.iter().map(|role| role.get()).collect();
        let after_roles: Vec<u64> = after_roles.iter().map(|role| role.get()).collect();
        for event in role_events_from_diff(guild_id, user_id, &before_roles, &after_roles) {
            self.dispatcher.publish_role(event);
        }
    }

    async fn guild_ban_addition(&self, _ctx: Context, guild_id: GuildId, banned_user: User) {
        self.dispatcher.publish_member(MemberEvent::Ban {
            guild_id: guild_id.get(),
            user_id: banned_user.id.get(),
            display_name: banned_user.name.to_string(),
            is_bot: banned_user.bot,
        });
    }

    async fn guild_ban_removal(&self, _ctx: Context, guild_id: GuildId, unbanned_user: User) {
        self.dispatcher.publish_member(MemberEvent::Unban {
            guild_id: guild_id.get(),
            user_id: unbanned_user.id.get(),
            display_name: unbanned_user.name.to_string(),
            is_bot: unbanned_user.bot,
        });
    }

    async fn invite_create(&self, _ctx: Context, data: InviteCreateEvent) {
        if !self.serves_context(data.guild_id) {
            return;
        }
        if let Err(error) = self.invite_tracker.on_invite_create(&data).await {
            tracing::debug!(%error, "Invite-Änderung nicht gespeichert");
        }
    }

    async fn invite_delete(&self, _ctx: Context, data: InviteDeleteEvent) {
        if !self.serves_context(data.guild_id) {
            return;
        }
        if let Some(guild_id) = data.guild_id {
            if let Err(error) = self
                .invite_tracker
                .on_invite_delete(guild_id.get(), &data.code)
                .await
            {
                tracing::debug!(guild_id = guild_id.get(), %error, "Invite-Löschung nicht gespeichert");
            }
        }
    }

    async fn voice_state_update(&self, _ctx: Context, old: Option<VoiceState>, new: VoiceState) {
        let observed_at = chrono::Utc::now();
        let Some(guild_id) = new.guild_id.map(|g| g.get()) else {
            return;
        };
        if !self.serves(guild_id) {
            return;
        }
        let user_id = new.user_id.get();
        let old_channel = old.as_ref().and_then(|v| v.channel_id).map(|c| c.get());
        let new_channel = new.channel_id.map(|c| c.get());
        self.adapter.voice_cache_health.observe_voice(
            guild_id,
            user_id,
            old_channel,
            new_channel,
            new.mute || new.deaf || new.self_mute || new.self_deaf,
            observed_at,
        );
        let event = match (old_channel, new_channel) {
            (None, Some(channel_id)) => VoiceEvent::Join {
                guild_id,
                user_id,
                channel_id,
            },
            (Some(channel_id), None) => VoiceEvent::Leave {
                guild_id,
                user_id,
                channel_id,
            },
            (Some(from), Some(to)) if from != to => VoiceEvent::Move {
                guild_id,
                user_id,
                from_channel_id: from,
                to_channel_id: to,
            },
            (Some(channel_id), Some(_)) => {
                let muted = |vs: &VoiceState| vs.mute || vs.deaf || vs.self_mute || vs.self_deaf;
                VoiceEvent::Update {
                    guild_id,
                    user_id,
                    channel_id,
                    was_muted: old.as_ref().map(&muted).unwrap_or(false),
                    is_muted: muted(&new),
                }
            }
            (None, None) => return,
        };
        self.dispatcher.publish_voice(event);
    }

    async fn voice_channel_status_update(
        &self,
        _ctx: Context,
        old: Option<String>,
        status: Option<String>,
        id: serenity::all::ChannelId,
        guild_id: GuildId,
    ) {
        self.dispatcher
            .publish_channel(ChannelEvent::VoiceChannelStatusUpdated {
                guild_id: guild_id.get(),
                channel_id: id.get(),
                old_status: old,
                status,
            });
    }

    async fn channel_update(&self, _ctx: Context, old: Option<GuildChannel>, new: GuildChannel) {
        if new.kind != serenity::all::ChannelType::Voice {
            return;
        }
        let before = old
            .as_ref()
            .filter(|channel| channel.kind == serenity::all::ChannelType::Voice)
            .and_then(|channel| channel.parent_id.map(|parent| parent.get()));
        let after = new.parent_id.map(|parent| parent.get());
        if before != after {
            self.dispatcher
                .publish_channel(ChannelEvent::VoiceCategoryChanged {
                    guild_id: new.guild_id.get(),
                    channel_id: new.id.get(),
                    before_category_id: before,
                    after_category_id: after,
                });
        }
        if old
            .as_ref()
            .is_some_and(|channel| channel.name != new.name || before != after)
        {
            self.dispatcher
                .publish_channel(ChannelEvent::VoiceChannelUpdated {
                    guild_id: new.guild_id.get(),
                    channel_id: new.id.get(),
                });
        }
    }
}

#[async_trait]
impl EventHandler for VoiceWorkerHandler {
    async fn ready(&self, _ctx: Context, ready: Ready) {
        let ready_for_guild = ready_contains_guild(
            ready.guilds.iter().map(|guild| guild.id.get()),
            self.guild_id,
        );
        self.readiness.store(ready_for_guild, Ordering::Release);
        tracing::info!(
            guild_id = self.guild_id,
            ready = ready_for_guild,
            "Scrim-Record: Voice-Worker READY"
        );
    }
}

pub struct GatewayClientOptions {
    pub reaction_roles: Option<Arc<dyn ReactionRoleGatewayPort>>,
    pub pool: sqlx::PgPool,
    pub presence_status: String,
    pub enable_presence_intent: bool,
    pub recording_readiness: Arc<AtomicBool>,
    pub recording_guild_id: u64,
}

pub async fn build_client(
    token: &str,
    adapter: Arc<DiscordAdapter>,
    dispatcher: Arc<Dispatcher>,
    router: Arc<InteractionRouter>,
    options: GatewayClientOptions,
    songbird_manager: Arc<Songbird>,
) -> Result<serenity::Client, Box<serenity::Error>> {
    let mut intents = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_MEMBERS
        | GatewayIntents::GUILD_VOICE_STATES
        | GatewayIntents::GUILD_MESSAGES
        | GatewayIntents::GUILD_MESSAGE_REACTIONS
        | GatewayIntents::GUILD_INVITES
        | GatewayIntents::DIRECT_MESSAGES
        | GatewayIntents::MESSAGE_CONTENT;
    if options.enable_presence_intent {
        intents |= GatewayIntents::GUILD_PRESENCES;
    }
    let invite_tracker = Arc::new(InviteTracker::with_health(
        options.pool.clone(),
        adapter.invite_snapshot_health(),
    ));
    adapter.link_invite_tracker(invite_tracker.clone());
    serenity::client::ClientBuilder::new_with_http(
        crate::adapter::build_bounded_http(token),
        intents,
    )
    .register_songbird_with(songbird_manager)
    .event_handler(Handler {
        installs: Installs::new(adapter.clone(), options.pool.clone()),
        adapter,
        dispatcher,
        router,
        invite_tracker,
        core_user_sync: Arc::new(CoreUserSync::new(options.pool)),
        reaction_roles: options.reaction_roles,
        presence_status: options.presence_status,
        recording_readiness: options.recording_readiness,
        recording_guild_id: options.recording_guild_id,
    })
    .await
    .map_err(Box::new)
}

#[cfg(feature = "testing")]
pub async fn build_loopback_gateway(
    addr: std::net::SocketAddr,
    adapter: Arc<DiscordAdapter>,
    router: Arc<InteractionRouter>,
    pool: sqlx::PgPool,
) -> Result<serenity::Client, Box<serenity::Error>> {
    assert!(addr.ip().is_loopback());
    let http = serenity::http::HttpBuilder::new("fixture-only-not-a-token")
        .proxy(format!("http://{addr}"))
        .ratelimiter_disabled(true)
        .build();
    let invite_tracker = Arc::new(InviteTracker::with_health(
        pool.clone(),
        adapter.invite_snapshot_health(),
    ));
    adapter.link_invite_tracker(invite_tracker.clone());
    let client = serenity::client::ClientBuilder::new_with_http(
        http,
        GatewayIntents::GUILDS | GatewayIntents::GUILD_MEMBERS,
    )
    .application_id(serenity::all::ApplicationId::new(7))
    .event_handler(Handler {
        installs: Installs::new(adapter.clone(), pool.clone()),
        adapter: adapter.clone(),
        dispatcher: Arc::new(Dispatcher::new(adapter.guild_scope().clone())),
        router,
        invite_tracker,
        core_user_sync: Arc::new(CoreUserSync::new(pool)),
        reaction_roles: None,
        presence_status: "fixture".into(),
        recording_readiness: Arc::new(AtomicBool::new(false)),
        recording_guild_id: 123,
    })
    .await?;
    assert!(client.ws_url.lock().await.starts_with("ws://127.0.0.1:"));
    adapter.link_cache(client.cache.clone());
    Ok(client)
}

pub async fn build_voice_worker_client(
    token: &str,
    manager: Arc<Songbird>,
    readiness: Arc<AtomicBool>,
    guild_id: u64,
) -> Result<serenity::Client, Box<serenity::Error>> {
    serenity::client::ClientBuilder::new_with_http(
        crate::adapter::build_bounded_http(token),
        voice_worker_intents(),
    )
    .register_songbird_with(manager)
    .event_handler(VoiceWorkerHandler {
        readiness,
        guild_id,
    })
    .await
    .map_err(Box::new)
}

#[cfg(test)]
#[path = "gateway_install_tests.rs"]
mod install_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn member_join_mit_menschlichem_autor_ist_keine_chatnachricht() {
        let mut message = serenity::all::Message::default();
        message.author.bot = false;
        message.kind = serenity::all::MessageType::MemberJoin;
        assert!(!super::is_user_message(&message));
        message.kind = serenity::all::MessageType::PinsAdd;
        assert!(!super::is_user_message(&message));
    }

    #[test]
    fn echte_nachrichten_bleiben_auch_ohne_text_erhalten() {
        let mut message = serenity::all::Message::default();
        for kind in [
            serenity::all::MessageType::Regular,
            serenity::all::MessageType::InlineReply,
        ] {
            message.kind = kind;
            message.content.clear(); // Anhänge, Sticker und Weiterleitungen benötigen keinen Text.
            assert!(super::is_user_message(&message));
            message.content = "Hallo zusammen".into();
            assert!(super::is_user_message(&message));
        }
        message.author.bot = true;
        assert!(!super::is_user_message(&message));
        message.author.bot = false;
        message.webhook_id = Some(serenity::all::WebhookId::new(123));
        assert!(!super::is_user_message(&message));
    }
    use super::*;

    #[test]
    fn ready_presence_is_custom_dm_status() {
        let activity = presence_activity(DEFAULT_PRESENCE_STATUS);
        assert_eq!(activity.kind, serenity::all::ActivityType::Custom);
        assert_eq!(activity.state.as_deref(), Some(DEFAULT_PRESENCE_STATUS));
        assert!(!activity.name.contains("Cogs"));
    }

    #[test]
    fn recording_readiness_requires_the_fixed_guild_in_ready() {
        assert!(ready_contains_guild([7, 11, 13], 11));
        assert!(!ready_contains_guild([7, 13], 11));
        assert!(!ready_contains_guild([], 11));
    }

    #[test]
    fn voice_worker_uses_only_guild_and_voice_state_intents() {
        assert_eq!(
            voice_worker_intents(),
            GatewayIntents::GUILDS | GatewayIntents::GUILD_VOICE_STATES
        );
    }

    #[test]
    fn staff_permissions_match_python_guard_skip() {
        assert!(is_staff_permissions(Permissions::ADMINISTRATOR));
        assert!(is_staff_permissions(Permissions::MANAGE_MESSAGES));
        assert!(is_staff_permissions(Permissions::MANAGE_GUILD));
        assert!(!is_staff_permissions(Permissions::SEND_MESSAGES));
    }

    #[test]
    fn permission_flags_map_staff_variants() {
        let flags = permission_flags(Permissions::ADMINISTRATOR);
        assert!(flags.author_is_admin);
        assert!(flags.author_is_staff);

        let flags = permission_flags(Permissions::MANAGE_MESSAGES);
        assert!(!flags.author_is_admin);
        assert!(flags.author_can_manage_messages);
        assert!(flags.author_is_staff);

        let flags = permission_flags(Permissions::MANAGE_GUILD);
        assert!(!flags.author_is_admin);
        assert!(flags.author_can_manage_guild);
        assert!(flags.author_is_staff);
    }

    #[test]
    fn image_attachment_detection_uses_filename_fallback_for_octet_stream() {
        assert!(is_image_attachment(
            Some("application/octet-stream"),
            "proof.PNG"
        ));
        for filename in [
            "photo.heic",
            "photo.heif",
            "shot.avif",
            "frame.bmp",
            "scan.tiff",
        ] {
            assert!(is_image_attachment(
                Some("application/octet-stream"),
                filename
            ));
        }
        assert!(is_image_attachment(Some("image/jpeg"), "upload.bin"));
        assert!(is_image_attachment(Some("image/heic"), "upload.bin"));
        assert!(is_image_attachment(Some("image/svg+xml"), "vector.svg"));
        assert!(!is_image_attachment(Some("application/pdf"), "rules.pdf"));
    }

    #[test]
    fn image_attachment_detection_covers_discord_scam_exports() {
        for filename in [
            "IMG-20260502-WA3379.jpg",
            "1778988670733.jpg",
            "DSC_0113.jpg",
        ] {
            assert!(is_image_attachment(Some("image/jpeg"), filename));
            assert!(is_image_attachment(
                Some("application/octet-stream"),
                filename
            ));
        }
    }

    #[test]
    fn screening_completion_braucht_cache_after_pending() {
        let event = screening_completed_from_member_update(1, 2, true, None);

        assert!(
            event.is_none(),
            "fehlender Cache-After darf event.pending=false nicht als echten Übergang werten"
        );
    }

    #[test]
    fn screening_completion_erkennt_cache_transition() {
        let event = screening_completed_from_member_update(1, 2, true, Some(false));

        assert!(matches!(
            event,
            Some(MemberEvent::ScreeningCompleted {
                guild_id: 1,
                user_id: 2,
            })
        ));
    }

    #[test]
    fn completed_onboarding_flag_liefert_nur_echten_uebergang() {
        let event = completed_onboarding_from_member_update(
            1,
            2,
            serenity::all::GuildMemberFlags::empty(),
            Some(serenity::all::GuildMemberFlags::COMPLETED_ONBOARDING),
        );

        assert!(matches!(
            event,
            Some(MemberEvent::NativeOnboardingCompleted {
                guild_id: 1,
                user_id: 2,
            })
        ));
        assert!(
            completed_onboarding_from_member_update(
                1,
                2,
                serenity::all::GuildMemberFlags::COMPLETED_ONBOARDING,
                Some(serenity::all::GuildMemberFlags::COMPLETED_ONBOARDING),
            )
            .is_none(),
            "Rollenupdates bestehender Mitglieder duerfen kein Onboarding ausloesen"
        );
        assert!(completed_onboarding_from_member_update(
            1,
            2,
            serenity::all::GuildMemberFlags::empty(),
            None
        )
        .is_none());
    }

    #[test]
    fn reaction_self_ignore_erkennt_bot_id_und_application_id() {
        assert!(is_self_reaction_user(
            UserId::new(10),
            UserId::new(10),
            Some(20)
        ));
        assert!(is_self_reaction_user(
            UserId::new(20),
            UserId::new(10),
            Some(20)
        ));
        assert!(!is_self_reaction_user(
            UserId::new(30),
            UserId::new(10),
            Some(20)
        ));
    }

    fn scam_edit_payload(edited_timestamp: Option<&str>) -> serde_json::Value {
        serde_json::json!({
            "id": "5000",
            "channel_id": "101",
            "guild_id": "1289721245281292288",
            "author": {"id": "650", "username": "kompromittiert", "discriminator": "0", "avatar": null},
            "content": "",
            "timestamp": "2026-12-10T10:00:00.000000+00:00",
            "edited_timestamp": edited_timestamp,
            "type": 0,
            "attachments": [{
                "id": "9000",
                "filename": "scam.png",
                "size": 1,
                "url": "https://cdn.discordapp.com/attachments/101/9000/scam.png",
                "proxy_url": "https://media.discordapp.net/attachments/101/9000/scam.png",
                "content_type": "image/png"
            }]
        })
    }

    #[test]
    fn edit_with_added_images_becomes_a_user_message() {
        let event: serenity::all::MessageUpdateEvent =
            serde_json::from_value(scam_edit_payload(Some("2026-12-10T10:00:20.000000+00:00")))
                .expect("payload");
        let message = super::edited_user_message(&event).expect("edit is moderated");
        assert_eq!(message.id.get(), 5000);
        assert_eq!(message.author.id.get(), 650);
        assert!(message.content.is_empty());
        assert_eq!(message.attachments.len(), 1);
    }

    #[test]
    fn edit_becomes_an_archive_revision_with_its_attachments() {
        let event: serenity::all::MessageUpdateEvent =
            serde_json::from_value(scam_edit_payload(Some("2026-12-10T10:00:20.000000+00:00")))
                .expect("payload");
        let revision = super::message_revision_event(&event).expect("revision");
        assert_eq!(revision.message_id, 5000);
        assert_eq!(revision.author_id, Some(650));
        assert_eq!(revision.attachments.map(|items| items.len()), Some(1));
        assert_eq!(revision.edited_at.to_rfc3339(), "2026-12-10T10:00:20+00:00");
    }

    #[test]
    fn update_without_edit_timestamp_is_no_archive_revision() {
        let event: serenity::all::MessageUpdateEvent =
            serde_json::from_value(scam_edit_payload(None)).expect("payload");
        assert!(super::message_revision_event(&event).is_none());
    }

    #[test]
    fn delete_outside_a_guild_is_not_archived() {
        let ids = [serenity::all::MessageId::new(7)];
        let channel = serenity::all::ChannelId::new(3);
        assert!(super::message_delete_event(None, channel, &ids).is_none());
        let event =
            super::message_delete_event(Some(serenity::all::GuildId::new(1)), channel, &ids)
                .expect("guild delete");
        assert_eq!((event.guild_id, event.channel_id), (1, 3));
        assert_eq!(event.message_ids, vec![7]);
    }

    #[test]
    fn update_without_edit_timestamp_is_ignored() {
        let event: serenity::all::MessageUpdateEvent =
            serde_json::from_value(scam_edit_payload(None)).expect("payload");
        assert!(super::edited_user_message(&event).is_none());
    }

    #[test]
    fn placeholder_member_from_a_presence_update_yields_no_role_gain() {
        let gains = |old: Option<Member>| {
            known_previous_member(old).map(|old| {
                let before: Vec<u64> = old.roles.iter().map(|role| role.get()).collect();
                role_events_from_diff(1, 77, &before, &[5]).len()
            })
        };
        let placeholder = Member::default();
        assert!(placeholder.joined_at.is_none());
        let mut known = Member::default();
        known.joined_at = Some(serenity::all::Timestamp::now());
        assert_eq!(gains(Some(known.clone())), Some(1));
        known.roles = vec![serenity::all::RoleId::new(5)];
        assert_eq!(gains(Some(known)), Some(0));
        assert_eq!(gains(None), None);
        assert_eq!(gains(Some(placeholder)), None);
    }
}
