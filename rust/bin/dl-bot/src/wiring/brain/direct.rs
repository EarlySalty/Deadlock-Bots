use super::brain_followup;
use super::handler::parse_brain_question;
use crate::wiring::author_is_admin;
use crate::wiring::cached_channel_place;
use crate::wiring::is_message_not_found;
use crate::wiring::is_thread_kind;
use crate::wiring::strip_mentions;
use crate::wiring::truncate_chars;
use crate::wiring::ChannelPlace;
use dl_discord::DiscordAdapter;
use serde_json::Map;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::Message;
use serenity::all::MessageId;
use serenity::all::PermissionOverwriteType;
use serenity::all::Permissions;
use serenity::all::ReactionType;
use serenity::all::RoleId;
use serenity::all::UserId;
use serenity::builder::GetMessages;
use std::sync::Arc;

#[async_trait::async_trait]
pub(super) trait BrainDirectReplyPort: Send + Sync {
    async fn is_human(&self, event: &dl_discord::MessageEvent) -> bool;
    async fn can_reply(&self, event: &dl_discord::MessageEvent) -> bool;
    fn is_public(&self, event: &dl_discord::MessageEvent) -> bool;
    fn channel_place(&self, guild_id: u64, channel_id: u64) -> Option<ChannelPlace>;
    fn is_direct_message_from_member(&self, _event: &dl_discord::MessageEvent) -> bool {
        false
    }
    fn author_is_admin(&self, event: &dl_discord::MessageEvent) -> bool;
    fn answer_context(
        &self,
        _event: &dl_discord::MessageEvent,
    ) -> Option<dl_brain::DiscordAnswerContext> {
        None
    }
    async fn readable_channel_ids(
        &self,
        _event: &dl_discord::MessageEvent,
        _limits: crate::asker_scope::AskerScopeLimits,
    ) -> std::collections::BTreeSet<u64> {
        std::collections::BTreeSet::new()
    }
    async fn referenced_message(
        &self,
        _event: &dl_discord::MessageEvent,
        _bot_id: u64,
        _deadline: tokio::time::Instant,
    ) -> Option<ReferencedMessage> {
        None
    }
    async fn followup_context(
        &self,
        event: &dl_discord::MessageEvent,
        brain_reply_ids: &[u64],
        deadline: tokio::time::Instant,
    ) -> Option<Vec<brain_followup::Line>>;
    async fn reaction(
        &self,
        event: &dl_discord::MessageEvent,
        emoji: &str,
        present: bool,
    ) -> Result<(), String>;
    async fn reply(
        &self,
        event: &dl_discord::MessageEvent,
        body: &Map<String, Value>,
    ) -> Result<u64, String>;
    async fn privacy_notice_dm(
        &self,
        user_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), String>;
}

#[async_trait::async_trait]
impl BrainDirectReplyPort for DiscordAdapter {
    async fn is_human(&self, event: &dl_discord::MessageEvent) -> bool {
        event.guild_id.is_some_and(|guild_id| {
            self.cache()
                .guild(GuildId::new(guild_id))
                .is_some_and(|guild| {
                    guild
                        .members
                        .get(&UserId::new(event.author_id))
                        .is_some_and(|member| !member.user.bot)
                })
        })
    }

    async fn can_reply(&self, event: &dl_discord::MessageEvent) -> bool {
        let Some(guild_id) = event.guild_id else {
            return true;
        };
        let Some(guild) = self.cache().guild(GuildId::new(guild_id)) else {
            return false;
        };
        let Some(channel) = guild.channels.get(&ChannelId::new(event.channel_id)) else {
            return false;
        };
        let Some(member) = guild.members.get(&UserId::new(event.author_id)) else {
            return false;
        };
        if member
            .communication_disabled_until
            .is_some_and(|until| until > serenity::all::Timestamp::now())
        {
            return false;
        }
        guild.user_permissions_in(channel, member).contains(
            Permissions::VIEW_CHANNEL
                | Permissions::READ_MESSAGE_HISTORY
                | Permissions::SEND_MESSAGES,
        )
    }

    fn answer_context(
        &self,
        event: &dl_discord::MessageEvent,
    ) -> Option<dl_brain::DiscordAnswerContext> {
        let mention = self.bot_user_id_cell().get().is_some_and(|id| {
            event.content.contains(&format!("<@{id}>"))
                || event.content.contains(&format!("<@!{id}>"))
        });
        Some(brain_answer_context(
            self,
            event.guild_id,
            event.channel_id,
            event.author_id,
            if mention {
                dl_brain::AnswerInputKind::Mention
            } else {
                dl_brain::AnswerInputKind::Message
            },
        ))
    }

    async fn referenced_message(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        deadline: tokio::time::Instant,
    ) -> Option<ReferencedMessage> {
        let message_id = event.reply_message_id?;
        if event
            .reply_channel_id
            .is_some_and(|channel| channel != event.channel_id)
        {
            return None;
        }
        let message = match fetch_message(self, event.channel_id, message_id, Some(deadline)).await
        {
            Ok(Some(message)) => message,
            Ok(None) => return None,
            Err(err) => {
                tracing::warn!(
                    %err,
                    channel_id = event.channel_id,
                    message_id,
                    "Brain: Referenzierte Nachricht konnte nicht gelesen werden"
                );
                return None;
            }
        };
        if message.author.id.get() == bot_id {
            return None;
        }
        let later = match fetch_messages(
            self,
            event.channel_id,
            GetMessages::new()
                .after(MessageId::new(message_id))
                .limit(REFERENCED_FOLLOW_UP_SCAN),
            Some(deadline),
        )
        .await
        {
            Ok(messages) => messages,
            Err(err) => {
                tracing::warn!(
                    %err,
                    channel_id = event.channel_id,
                    message_id,
                    "Brain: Folgeverlauf für referenzierte Nachricht konnte nicht gelesen werden"
                );
                Vec::new()
            }
        };
        Some(referenced_run(&message, &later, event.message_id))
    }

    async fn followup_context(
        &self,
        event: &dl_discord::MessageEvent,
        brain_reply_ids: &[u64],
        deadline: tokio::time::Instant,
    ) -> Option<Vec<brain_followup::Line>> {
        brain_followup::recent_lines(self, event, brain_reply_ids, deadline).await
    }

    fn is_public(&self, event: &dl_discord::MessageEvent) -> bool {
        event
            .guild_id
            .is_some_and(|guild_id| brain_channel_is_public(self, guild_id, event.channel_id))
    }

    async fn privacy_notice_dm(
        &self,
        user_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), String> {
        self.deliver_requested_reply_dm(user_id, body)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    async fn readable_channel_ids(
        &self,
        event: &dl_discord::MessageEvent,
        limits: crate::asker_scope::AskerScopeLimits,
    ) -> std::collections::BTreeSet<u64> {
        crate::asker_scope::askers_readable_channels(
            self,
            limits,
            event.guild_id.unwrap_or(crate::serversync::GUILD_ID),
            event.author_id,
        )
        .await
    }

    fn channel_place(&self, guild_id: u64, channel_id: u64) -> Option<ChannelPlace> {
        cached_channel_place(self, guild_id, channel_id)
    }

    fn is_direct_message_from_member(&self, event: &dl_discord::MessageEvent) -> bool {
        event.guild_id.is_none()
            && event.author_id != 0
            && self
                .cache()
                .guild(GuildId::new(crate::serversync::GUILD_ID))
                .is_some_and(|guild| {
                    guild
                        .members
                        .get(&UserId::new(event.author_id))
                        .is_some_and(|member| !member.user.bot)
                })
    }

    fn author_is_admin(&self, event: &dl_discord::MessageEvent) -> bool {
        author_is_admin(self, event.guild_id, event.author_id)
    }

    async fn reaction(
        &self,
        event: &dl_discord::MessageEvent,
        emoji: &str,
        present: bool,
    ) -> Result<(), String> {
        if present {
            dl_broker::DiscordPort::add_reaction(self, event.channel_id, event.message_id, emoji)
                .await
                .map_err(|err| err.to_string())
        } else {
            let emoji = ReactionType::Unicode(emoji.to_owned());
            match self
                .rest(|http| {
                    http.delete_reaction_me(
                        ChannelId::new(event.channel_id),
                        MessageId::new(event.message_id),
                        &emoji,
                    )
                })
                .await
            {
                Ok(()) => Ok(()),
                Err(err) if is_message_not_found(&err) => Ok(()),
                Err(err) => Err(err.to_string()),
            }
        }
    }

    async fn reply(
        &self,
        event: &dl_discord::MessageEvent,
        body: &Map<String, Value>,
    ) -> Result<u64, String> {
        self.send_raw_bounded(event.channel_id, body).await
    }
}

pub(super) fn brain_answer_context(
    adapter: &DiscordAdapter,
    guild_id: Option<u64>,
    channel_id: u64,
    user_id: u64,
    input_kind: dl_brain::AnswerInputKind,
) -> dl_brain::DiscordAnswerContext {
    let mut context = dl_brain::DiscordAnswerContext {
        is_direct_message: Some(guild_id.is_none()),
        input_kind: Some(input_kind),
        ..Default::default()
    };
    let Some(guild_id) = guild_id else {
        context.is_thread = Some(false);
        return context;
    };
    let Some(guild) = adapter.cache().guild(GuildId::new(guild_id)) else {
        return context;
    };
    let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
        return context;
    };
    let thread = is_thread_kind(channel.kind);
    context.is_thread = Some(thread);
    let Some(member) = guild.members.get(&UserId::new(user_id)) else {
        return context;
    };
    if thread
        || !guild
            .user_permissions_in(channel, member)
            .contains(Permissions::VIEW_CHANNEL)
        || !brain_channel_is_public(adapter, guild_id, channel_id)
    {
        return context;
    }
    context.channel_name = Some(channel.name.clone());
    context.topic = channel.topic.clone().filter(|text| !text.trim().is_empty());
    if let Some(category) = channel.parent_id.and_then(|id| guild.channels.get(&id)) {
        if guild
            .user_permissions_in(category, member)
            .contains(Permissions::VIEW_CHANNEL)
        {
            context.category_name = Some(category.name.clone());
        }
    }
    context
}

pub(super) fn brain_channel_is_public(
    adapter: &DiscordAdapter,
    guild_id: u64,
    channel_id: u64,
) -> bool {
    if guild_id == 0 || channel_id == 0 {
        return false;
    }
    let Some(guild) = adapter.cache().guild(GuildId::new(guild_id)) else {
        return false;
    };
    let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
        return false;
    };
    brain_channel_is_public_for_everyone(
        channel,
        RoleId::new(guild_id),
        guild
            .roles
            .get(&RoleId::new(guild_id))
            .map(|role| role.permissions),
    )
}

fn brain_channel_is_public_for_everyone(
    channel: &serenity::all::GuildChannel,
    everyone_id: RoleId,
    everyone_permissions: Option<Permissions>,
) -> bool {
    if !matches!(
        channel.kind,
        serenity::all::ChannelType::Text | serenity::all::ChannelType::News
    ) {
        return false;
    }
    let Some(everyone_permissions) = everyone_permissions else {
        return false;
    };
    let mut visible = everyone_permissions.contains(Permissions::VIEW_CHANNEL);
    for overwrite in &channel.permission_overwrites {
        if overwrite.kind == PermissionOverwriteType::Role(everyone_id) {
            if overwrite.deny.contains(Permissions::VIEW_CHANNEL) {
                visible = false;
            }
            if overwrite.allow.contains(Permissions::VIEW_CHANNEL) {
                visible = true;
            }
        }
    }
    visible
}

pub(super) fn direct_brain_question(
    event: &dl_discord::MessageEvent,
    bot_id: u64,
) -> Option<String> {
    if bot_id == 0
        || event.author_id == 0
        || event.author_id == bot_id
        || event.message_id == 0
        || event.channel_id == 0
    {
        return None;
    }
    let mentions = [format!("<@{bot_id}>"), format!("<@!{bot_id}>")];
    if event.guild_id.is_some()
        && !mentions
            .iter()
            .any(|mention| event.content.contains(mention))
    {
        return None;
    }
    let mut question = event.content.clone();
    for mention in mentions {
        question = question.replace(&mention, " ");
    }
    Some(question.trim().to_owned())
}

pub(super) fn event_images(event: &dl_discord::MessageEvent) -> dl_brain::AttachedImages {
    dl_brain::AttachedImages::new(event.channel_id, event.image_attachment_urls.clone())
}

const REFERENCED_FOLLOW_UP_SCAN: u8 = 10;

const REFERENCED_FOLLOW_UP_WINDOW_SECS: i64 = 120;

const REPLY_FILLER_MAX_CHARS: usize = 12;

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct ReferencedMessage {
    pub(super) author_id: u64,
    pub(super) text: String,
    pub(super) image_urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ChannelLine {
    pub(super) message_id: u64,
    pub(super) author_id: u64,
    pub(super) created_at: i64,
    pub(super) content: String,
}

fn channel_line(message: &Message) -> ChannelLine {
    ChannelLine {
        message_id: message.id.get(),
        author_id: message.author.id.get(),
        created_at: message.timestamp.unix_timestamp(),
        content: strip_mentions(&message.content),
    }
}

pub(super) fn same_author_run(
    first: &ChannelLine,
    mut later: Vec<ChannelLine>,
    before_message_id: u64,
) -> String {
    later.sort_by_key(|line| line.message_id);
    std::iter::once(first.content.clone())
        .chain(
            later
                .into_iter()
                .filter(|line| line.message_id > first.message_id)
                .take_while(|line| {
                    line.message_id < before_message_id
                        && line.author_id == first.author_id
                        && line.created_at - first.created_at <= REFERENCED_FOLLOW_UP_WINDOW_SECS
                })
                .map(|line| line.content),
        )
        .filter(|content| !content.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn referenced_run(
    message: &Message,
    later: &[Message],
    before_message_id: u64,
) -> ReferencedMessage {
    ReferencedMessage {
        author_id: message.author.id.get(),
        text: same_author_run(
            &channel_line(message),
            later.iter().map(channel_line).collect(),
            before_message_id,
        ),
        image_urls: message
            .attachments
            .iter()
            .filter(|attachment| {
                dl_discord::gateway::is_image_attachment(
                    attachment.content_type.as_deref(),
                    &attachment.filename,
                )
            })
            .map(|attachment| attachment.url.clone())
            .collect(),
    }
}

fn is_reply_filler(own: &str) -> bool {
    let own = own.trim();
    own.split_whitespace().count() <= 1 && own.chars().count() <= REPLY_FILLER_MAX_CHARS
}

pub(super) fn reply_question(own: &str, referenced: &str, max_len: usize) -> String {
    let referenced = referenced.trim();
    if referenced.is_empty() {
        return own.to_owned();
    }
    if is_reply_filler(own) {
        return truncate_chars(referenced, max_len);
    }
    let prefix = "Nachricht, auf die ich antworte:\n";
    let suffix = format!("\n\nMeine Frage: {}", own.trim());
    let Some(budget) = max_len
        .checked_sub(prefix.chars().count() + suffix.chars().count())
        .filter(|budget| *budget > 0)
    else {
        return own.to_owned();
    };
    format!("{prefix}{}{suffix}", truncate_chars(referenced, budget))
}

async fn fetch_message(
    adapter: &DiscordAdapter,
    channel_id: u64,
    message_id: u64,
    deadline: Option<tokio::time::Instant>,
) -> Result<Option<Message>, String> {
    let channel = ChannelId::new(channel_id);
    let message = MessageId::new(message_id);
    let result = match deadline {
        Some(limit) => {
            adapter
                .rest_until(limit, |http| channel.message(http, message))
                .await
        }
        None => adapter.rest(|http| channel.message(http, message)).await,
    };
    match result {
        Ok(msg) => Ok(Some(msg)),
        Err(err) if is_message_not_found(&err) => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

async fn fetch_messages(
    adapter: &DiscordAdapter,
    channel_id: u64,
    request: GetMessages,
    deadline: Option<tokio::time::Instant>,
) -> Result<Vec<Message>, String> {
    let channel = ChannelId::new(channel_id);
    let result = match deadline {
        Some(limit) => {
            adapter
                .rest_until(limit, |http| channel.messages(http, request))
                .await
        }
        None => adapter.rest(|http| channel.messages(http, request)).await,
    };
    match result {
        Ok(messages) => Ok(messages),
        Err(err) => Err(err.to_string()),
    }
}

pub(super) fn guide_channel(event: &dl_discord::MessageEvent) -> bool {
    event.guild_id == Some(1289721245281292288) && event.channel_id == 1426220702054355077
}

pub(super) fn guide_question(event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
    let age = chrono::Utc::now()
        .signed_duration_since(event.message_created_at)
        .num_seconds();
    let text = event.content.trim().to_lowercase();
    guide_channel(event)
        && bot_id != 0
        && event.author_id != 0
        && event.author_id != bot_id
        && event.message_id != 0
        && !event.is_reply
        && event.reply_message_id.is_none()
        && event.reply_channel_id.is_none()
        && (0..=60).contains(&age)
        && !text.is_empty()
        && !text.contains("<@")
        && !text.starts_with('>')
        && !["danke", "erledigt", "hat sich", "alles klar"]
            .iter()
            .any(|start| text.starts_with(start))
        && ((text.ends_with('?')
            && [
                "wie ", "wo ", "wer ", "was ", "warum ", "wann ", "kann ", "könnte ", "gibt ",
                "hat ", "ist ", "sind ", "welche ", "welcher ",
            ]
            .iter()
            .any(|start| text.starts_with(start)))
            || [
                "wie kann ich ",
                "wo finde ich ",
                "kann mir jemand ",
                "ich brauche hilfe",
            ]
            .iter()
            .any(|start| text.starts_with(start)))
}

pub(super) fn unprompted_candidate(event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
    let has_input = !event.content.trim().is_empty() || !event.image_attachment_urls.is_empty();
    (has_input && !guide_channel(event))
        || parse_brain_question(&event.content).is_some()
        || direct_brain_question(event, bot_id).is_some()
}

pub struct MemberReadableChannels {
    pub adapter: Arc<DiscordAdapter>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
}

#[async_trait::async_trait]
impl dl_community::passive_help::ReadableChannels for MemberReadableChannels {
    async fn readable_channel_ids(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> std::collections::BTreeSet<u64> {
        crate::asker_scope::askers_readable_channels(
            &self.adapter,
            self.asker_scope,
            guild_id,
            user_id,
        )
        .await
    }
}
