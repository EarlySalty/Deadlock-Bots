//! Discord-Glue für dl-moderation (ModPort + aimod:*-Review-Buttons).

use dl_core::ranks::{self, Rank};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use dl_community::brain_reply_owner::{BrainMessageOwner, BrainReplier, BrainReplyOwners};
use dl_community::concierge::CONCIERGE_OWNER_TOPIC_PREFIX;
use dl_discord::dm_gate::{attach_optout_button, DmError, DmFailureKind, DmIntent};
use dl_discord::{BridgeInteraction, BridgeReply, CommandSpec, DiscordAdapter, InteractionHandler};
use serde_json::{json, Map, Value};
use serenity::all::{
    ChannelId, CreateAttachment, GuildId, Message, MessageId, PermissionOverwriteType, Permissions,
    ReactionType, RoleId, UserId,
};
use serenity::builder::GetMessages;
use serenity::http::HttpError;
use tokio::sync::{Mutex, RwLock};
use tokio::time::timeout;

#[path = "brain_followup.rs"]
mod brain_followup;

const INVITE_CACHE_TTL_SECONDS: i64 = 3600;
const INVITE_CACHE_MAX_ENTRIES: usize = 256;
const DISCORD_FIELD_LIMIT: usize = 1024;
const CASE_IMAGE_ATTACHMENT_EXTENSIONS: &[&str] =
    &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif"];
const MODERATION_EVIDENCE_IMAGE_LIMIT: usize = 10;
const MODERATION_EVIDENCE_IMAGE_MAX_BYTES: usize = 7_000_000;
const MODERATION_EVIDENCE_DOWNLOAD_DEFAULT_SECS: u64 = 3;
const MODERATION_EVIDENCE_TOTAL_DEFAULT_SECS: u64 = 5;
const MODERATION_EVIDENCE_CONCURRENCY: usize = 4;

fn env_duration_secs(var: &str, default_secs: u64) -> Duration {
    let secs = std::env::var(var)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(default_secs);
    Duration::from_secs(secs)
}
const DISCORD_MESSAGE_SAFE_LIMIT: usize = 1800;
const AUTO_RAGEBAITER_TAG_SET_BY: u64 = 0;
const BRAIN_USAGE: &str = "🧠 Nutze `/brain frage:<deine Frage>`. Du kannst dir auch einen Build bauen und im Spiel veröffentlichen lassen.";
#[cfg(test)]
const BRAIN_DAILY_LIMIT: &str = dl_brain::BRAIN_DAILY_LIMIT_TEXT;
const BRAIN_OPTED_OUT: &str = dl_brain::BRAIN_OPTED_OUT_TEXT;
const BRAIN_TOO_LONG: &str =
    "Das ist ja ein halber Roman 😅. Pack deine Frage in unter {max} Zeichen.";
const BRAIN_CONVERSATION_TTL: Duration = Duration::from_secs(10 * 60);
const BRAIN_PRIVATE_HELP: &str = "Private Fragen kann ich gerade nicht sicher beantworten. Für persönliche Hilfe öffne ein Ticket in <#1459628609705738539>. Allgemeine Fragen zum Server kannst du in <#1426220702054355077> stellen, ohne persönliche Angaben.";
const BRAIN_EMBED_FOOTER: &str = "Deadlock Brain";
const BRAIN_EMBED_TITLE_QUESTION_LIMIT: usize = 250;
const BRAIN_V2_FLAG: u64 = 1 << 15;
const BRAIN_EPHEMERAL_FLAG: u64 = 1 << 6;
const BRAIN_V2_TEXT_LIMIT: usize = 4000;

#[derive(Debug, Clone, Default)]
pub struct BrainEmojiIndex {
    entries: Vec<(String, String)>,
}

impl BrainEmojiIndex {
    #[cfg(test)]
    fn markup_for(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(name))
            .map(|(_, markup)| markup.as_str())
    }

    #[cfg(test)]
    fn decorate_name(&self, name: &str) -> String {
        self.markup_for(name)
            .map(|markup| format!("{markup} {name}"))
            .unwrap_or_else(|| name.to_string())
    }

    fn annotate_inline(&self, text: &str) -> String {
        let mut result = text.to_string();
        for (name, markup) in &self.entries {
            if name.chars().count() < 6 && !name.contains(' ') {
                continue;
            }
            let decorated = format!("{markup} {name}");
            if result.contains(&decorated) {
                continue;
            }
            result = dl_brain::links::replace_outside_links(&result, name, &decorated).into_owned();
        }
        result
    }
}

pub struct LfgFreetextGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn lfg_freetext_question_body(message_id: u64, text: &str) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".into(), json!(text));
    body.insert(
        "message_reference".into(),
        json!({ "message_id": message_id.to_string() }),
    );
    body.insert(
        "allowed_mentions".into(),
        json!({ "parse": [], "replied_user": false }),
    );
    body
}

#[async_trait::async_trait]
impl dl_activity::lfg_freetext::FreetextLfgPort for LfgFreetextGlue {
    async fn ask_start_window(
        &self,
        channel_id: u64,
        message_id: u64,
        text: &'static str,
    ) -> Result<(), String> {
        self.adapter
            .send_raw_bounded(channel_id, &lfg_freetext_question_body(message_id, text))
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

fn private_channel_overwrites_are_owner_only(
    guild_id: u64,
    owner_id: u64,
    bot_id: u64,
    overwrites: &[serenity::all::PermissionOverwrite],
) -> bool {
    let mut everyone_denied = false;
    let mut owner_allowed = false;
    let mut bot_allowed = false;

    for overwrite in overwrites {
        match overwrite.kind {
            PermissionOverwriteType::Role(role_id) if role_id == RoleId::new(guild_id) => {
                if overwrite.allow.contains(Permissions::VIEW_CHANNEL) {
                    return false;
                }
                everyone_denied |= overwrite.deny.contains(Permissions::VIEW_CHANNEL);
            }
            PermissionOverwriteType::Role(_) => {
                if overwrite.allow.contains(Permissions::VIEW_CHANNEL) {
                    return false;
                }
            }
            PermissionOverwriteType::Member(member_id) => {
                let member_id = member_id.get();
                if member_id != owner_id
                    && member_id != bot_id
                    && overwrite.allow.contains(Permissions::VIEW_CHANNEL)
                {
                    return false;
                }
                let required = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
                if member_id == owner_id {
                    if overwrite.deny.intersects(required) {
                        return false;
                    }
                    owner_allowed |= overwrite.allow.contains(required);
                }
                if member_id == bot_id {
                    if overwrite.deny.intersects(required) {
                        return false;
                    }
                    bot_allowed |= overwrite.allow.contains(required);
                }
            }
            _ => {}
        }
    }

    everyone_denied && owner_allowed && bot_allowed
}

pub struct ModGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub tags: Arc<dl_community::tags::TagService>,
}

const MAX_FOLLOWUP_DECISIONS: usize = 4096;

pub struct BrainHandler {
    pub adapter: Arc<DiscordAdapter>,
    pub config: Arc<dl_brain::BrainConfig>,
    pub daily_limit: Arc<dl_community::brain_daily_limit::BrainDailyLimit>,
    pub privacy_gate: Arc<dyn dl_community::brain_privacy::BrainPrivacyGate>,
    pub privacy_budget: Duration,
    pub followup_budget: Duration,
    pub privacy_notices: Arc<dl_community::brain_privacy::PrivacyNotices>,
    pub answer_timeout: Duration,
    pub answerer: Arc<dyn dl_brain::AiAnswerer>,
    pub followup_classifier: Option<Arc<dyn dl_ai::TextGenerator>>,
    pub channel_allowlist: Option<HashSet<u64>>,
    pub all_guild_channels: bool,
    pub emoji_index: Arc<BrainEmojiIndex>,
    pub guide_pending: tokio::sync::Mutex<Option<(u64, u64)>>,
    pub conversations: Mutex<BrainConversations>,
    pub followup_decisions: Mutex<HashMap<(u64, u64), (Instant, brain_followup::Verdict)>>,
    pub reply_owners: Arc<BrainReplyOwners>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
    pub dev_access: Option<Arc<crate::dev_access::DevAccess>>,
}

pub struct MentionOwner {
    handler: Weak<BrainHandler>,
    replies: Arc<dyn BrainDirectReplyPort>,
}

impl MentionOwner {
    pub fn new(handler: &Arc<BrainHandler>) -> Arc<Self> {
        Self::with_replies(handler, handler.adapter.clone())
    }

    fn with_replies(
        handler: &Arc<BrainHandler>,
        replies: Arc<dyn BrainDirectReplyPort>,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Arc::downgrade(handler),
            replies,
        })
    }
}

#[async_trait::async_trait]
impl BrainMessageOwner for MentionOwner {
    fn replier(&self) -> BrainReplier {
        BrainReplier::Mention
    }

    async fn claims_message(&self, event: &dl_discord::MessageEvent) -> bool {
        let Some(handler) = self.handler.upgrade() else {
            return false;
        };
        let Some(bot_id) = handler.adapter.bot_user_id_cell().get().copied() else {
            return false;
        };
        handler
            .will_answer(event, bot_id, self.replies.as_ref())
            .await
    }
}

#[derive(Default)]
pub struct BrainConversations {
    entries: HashMap<(u64, u64, u64), BrainConversation>,
}

struct BrainTurn {
    reply_id: u64,
    question: String,
    quoted_author_id: Option<u64>,
    answer: String,
    origin: dl_brain::TextOrigin,
}

struct BrainQuestion {
    text: String,
    images: dl_brain::AttachedImages,
    origin: dl_brain::TextOrigin,
    quoted_author_id: Option<u64>,
}

impl BrainQuestion {
    fn own(event: &dl_discord::MessageEvent, text: &str) -> Self {
        Self {
            text: text.to_owned(),
            images: event_images(event),
            origin: dl_brain::TextOrigin::AuthorOnly,
            quoted_author_id: None,
        }
    }
}

fn turns_origin(turns: &[BrainTurn]) -> dl_brain::TextOrigin {
    turns
        .iter()
        .fold(dl_brain::TextOrigin::AuthorOnly, |origin, turn| {
            origin.with(turn.origin)
        })
}

struct BrainConversation {
    turns: Vec<BrainTurn>,
    last_reply: Instant,
    bare_mention_suppressed: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum ConversationQuestion {
    Directed(String),
    Unaddressed {
        text: String,
        previous_question: String,
        previous_question_quoted_author_id: Option<u64>,
        brain_reply_ids: Vec<u64>,
    },
}

impl BrainConversations {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, conversation| {
            now.saturating_duration_since(conversation.last_reply) < BRAIN_CONVERSATION_TTL
        });
    }

    fn bare_mention_suppressed(&mut self, key: (u64, u64, u64), now: Instant) -> bool {
        self.prune(now);
        self.entries
            .get(&key)
            .is_some_and(|conversation| conversation.bare_mention_suppressed)
    }

    fn clear_bare_mention_suppressed(
        &mut self,
        key: (u64, u64, u64),
        expected_last_reply_id: Option<u64>,
        now: Instant,
    ) {
        self.prune(now);
        if let Some(conversation) = self.entries.get_mut(&key) {
            let matches_turn = expected_last_reply_id.is_none_or(|reply_id| {
                conversation.turns.last().map(|turn| turn.reply_id) == Some(reply_id)
            });
            if matches_turn {
                conversation.bare_mention_suppressed = false;
            }
        }
    }

    fn branch(&mut self, event: &dl_discord::MessageEvent, now: Instant) -> Option<&[BrainTurn]> {
        self.prune(now);
        let guild_id = event.guild_id?;
        let conversation = self
            .entries
            .get(&(guild_id, event.channel_id, event.author_id))?;
        if event
            .reply_channel_id
            .is_some_and(|channel| channel != event.channel_id)
        {
            return None;
        }
        let end = if event.is_reply
            || event.reply_message_id.is_some()
            || event.reply_channel_id.is_some()
        {
            let reply = event.reply_message_id?;
            conversation
                .turns
                .iter()
                .position(|turn| turn.reply_id == reply)?
                + 1
        } else {
            conversation.turns.len()
        };
        Some(&conversation.turns[..end])
    }

    fn history(
        &mut self,
        event: &dl_discord::MessageEvent,
        now: Instant,
    ) -> Option<(Vec<(String, String)>, dl_brain::TextOrigin)> {
        let turns = self.branch(event, now)?;
        Some((
            turns
                .iter()
                .map(|turn| (turn.question.clone(), turn.answer.clone()))
                .collect(),
            turns_origin(turns),
        ))
    }

    fn question(
        &mut self,
        event: &dl_discord::MessageEvent,
        now: Instant,
    ) -> Option<ConversationQuestion> {
        self.prune(now);
        let key = (event.guild_id?, event.channel_id, event.author_id);
        let conversation = self.entries.get_mut(&key)?;
        let text = event.content.trim();
        let is_reply =
            event.is_reply || event.reply_message_id.is_some() || event.reply_channel_id.is_some();
        if brain_followup_acknowledgment(text) {
            conversation.bare_mention_suppressed = false;
            return None;
        }
        if is_reply {
            let Some(reply) = event.reply_message_id else {
                conversation.bare_mention_suppressed = false;
                return None;
            };
            if event
                .reply_channel_id
                .is_some_and(|id| id != event.channel_id)
                || !conversation.turns.iter().any(|turn| turn.reply_id == reply)
            {
                conversation.bare_mention_suppressed = false;
                return None;
            }
            return dl_brain::question_or_image_default(
                text,
                !event.image_attachment_urls.is_empty(),
            )
            .map(ConversationQuestion::Directed);
        }
        if text.is_empty() {
            if !event.image_attachment_urls.is_empty() {
                conversation.bare_mention_suppressed = false;
            }
            return None;
        }
        if text.contains("<@") {
            conversation.bare_mention_suppressed = false;
            return None;
        }
        let previous = conversation.turns.last()?;
        let brain_reply_ids = conversation
            .turns
            .iter()
            .map(|turn| turn.reply_id)
            .collect();
        Some(ConversationQuestion::Unaddressed {
            text: text.to_owned(),
            previous_question: previous.question.clone(),
            previous_question_quoted_author_id: previous.quoted_author_id,
            brain_reply_ids,
        })
    }

    #[cfg(test)]
    fn record(
        &mut self,
        event: &dl_discord::MessageEvent,
        message_id: u64,
        (question, origin): (&str, dl_brain::TextOrigin),
        answer: &str,
        now: Instant,
    ) {
        self.record_turn(
            event,
            message_id,
            (question, origin),
            None,
            answer,
            true,
            now,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn record_turn(
        &mut self,
        event: &dl_discord::MessageEvent,
        message_id: u64,
        (question, origin): (&str, dl_brain::TextOrigin),
        quoted_author_id: Option<u64>,
        answer: &str,
        is_public: bool,
        now: Instant,
    ) {
        self.prune(now);
        if message_id == 0 {
            return;
        }
        if let Some(guild_id) = event.guild_id {
            let key = (guild_id, event.channel_id, event.author_id);
            let kept = self.branch(event, now).map(<[BrainTurn]>::len);
            let mut conversation = self.entries.remove(&key).unwrap_or(BrainConversation {
                turns: Vec::new(),
                last_reply: now,
                bare_mention_suppressed: false,
            });
            conversation.turns.truncate(kept.unwrap_or_default());
            let origin = origin.with(turns_origin(&conversation.turns));
            conversation.turns.push(BrainTurn {
                reply_id: message_id,
                question: question.to_owned(),
                quoted_author_id,
                answer: answer.to_owned(),
                origin,
            });
            let mut characters: usize = conversation
                .turns
                .iter()
                .map(|turn| turn.question.chars().count())
                .sum();
            while conversation.turns.len() > dl_brain::dialog::MAX_DISCORD_USER_QUESTIONS
                || characters > dl_brain::dialog::MAX_DISCORD_QUESTION_CHARS
            {
                characters -= conversation.turns.remove(0).question.chars().count();
            }
            conversation.last_reply = now;
            conversation.bare_mention_suppressed = is_public;
            self.entries.insert(key, conversation);
        }
    }
}

fn brain_followup_acknowledgment(text: &str) -> bool {
    let words = text
        .trim_matches(|c: char| c.is_whitespace() || c.is_ascii_punctuation())
        .to_lowercase();
    matches!(
        words.as_str(),
        "danke"
            | "danke dir"
            | "alles klar"
            | "passt"
            | "okay"
            | "ok"
            | "erledigt"
            | "warte"
            | "ne warte"
            | "nee warte"
            | "thanks"
            | "got it"
            | "never mind"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BrainAsk {
    Addressed,
    Implicit,
    Proactive,
}

impl BrainAsk {
    fn addressed(self) -> bool {
        self == Self::Addressed
    }

    fn proactive(self) -> bool {
        self == Self::Proactive
    }

    fn member_message(
        self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
        origin: dl_brain::TextOrigin,
    ) -> Option<dl_brain::DiscordMessage> {
        match self {
            Self::Addressed | Self::Implicit => Some(
                dl_brain::MessagePlace {
                    guild_id: event.guild_id,
                    channel_id: event.channel_id,
                    message_id: event.message_id,
                }
                .asked_by(replies.author_is_admin(event), origin),
            ),
            Self::Proactive => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChannelPlace {
    thread_parent: Option<u64>,
    category: Option<u64>,
}

fn cached_member_is_admin(adapter: &DiscordAdapter, guild_id: u64, user_id: u64) -> bool {
    let Some(guild) = adapter.cache().guild(GuildId::new(guild_id)) else {
        return false;
    };
    if guild.owner_id.get() == user_id {
        return true;
    }
    guild
        .members
        .get(&UserId::new(user_id))
        .is_some_and(|member| {
            member.roles.iter().any(|role| {
                guild
                    .roles
                    .get(role)
                    .is_some_and(|role| role.permissions.administrator())
            })
        })
}

fn author_is_admin(adapter: &DiscordAdapter, guild_id: Option<u64>, user_id: u64) -> bool {
    let main_guild = crate::serversync::GUILD_ID;
    user_id != 0
        && guild_id.is_none_or(|guild_id| guild_id == main_guild)
        && cached_member_is_admin(adapter, main_guild, user_id)
}

fn is_thread_kind(kind: serenity::all::ChannelType) -> bool {
    matches!(
        kind,
        serenity::all::ChannelType::PublicThread
            | serenity::all::ChannelType::PrivateThread
            | serenity::all::ChannelType::NewsThread
    )
}

fn cached_channel_place(
    adapter: &DiscordAdapter,
    guild_id: u64,
    channel_id: u64,
) -> Option<ChannelPlace> {
    if guild_id == 0 {
        return None;
    }
    let guild = adapter.cache().guild(GuildId::new(guild_id))?;
    let id = ChannelId::new(channel_id);
    let channel = guild
        .channels
        .get(&id)
        .or_else(|| guild.threads.iter().find(|thread| thread.id == id))?;
    if !is_thread_kind(channel.kind) {
        return Some(ChannelPlace {
            thread_parent: None,
            category: channel.parent_id.map(|parent| parent.get()),
        });
    }
    let parent = guild.channels.get(&channel.parent_id?)?;
    Some(ChannelPlace {
        thread_parent: Some(parent.id.get()),
        category: parent.parent_id.map(|category| category.get()),
    })
}

#[async_trait::async_trait]
trait BrainDirectReplyPort: Send + Sync {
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
    ) -> Option<brain_followup::History>;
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
    ) -> Option<brain_followup::History> {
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

fn brain_answer_context(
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

fn brain_channel_is_public(adapter: &DiscordAdapter, guild_id: u64, channel_id: u64) -> bool {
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

fn direct_brain_question(event: &dl_discord::MessageEvent, bot_id: u64) -> Option<String> {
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

fn event_images(event: &dl_discord::MessageEvent) -> dl_brain::AttachedImages {
    dl_brain::AttachedImages::new(event.channel_id, event.image_attachment_urls.clone())
}

const REFERENCED_FOLLOW_UP_SCAN: u8 = 10;
const REFERENCED_FOLLOW_UP_WINDOW_SECS: i64 = 120;
const REPLY_FILLER_MAX_CHARS: usize = 12;

#[derive(Debug, Clone, Default, PartialEq)]
struct ReferencedMessage {
    author_id: u64,
    text: String,
    image_urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct ChannelLine {
    message_id: u64,
    author_id: u64,
    created_at: i64,
    content: String,
}

fn channel_line(message: &Message) -> ChannelLine {
    ChannelLine {
        message_id: message.id.get(),
        author_id: message.author.id.get(),
        created_at: message.timestamp.unix_timestamp(),
        content: strip_mentions(&message.content),
    }
}

fn same_author_run(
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

fn referenced_run(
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

fn reply_question(own: &str, referenced: &str, max_len: usize) -> String {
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

fn is_user_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10013
    )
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

fn guide_channel(event: &dl_discord::MessageEvent) -> bool {
    event.guild_id == Some(1289721245281292288) && event.channel_id == 1426220702054355077
}

fn guide_question(event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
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

fn unprompted_candidate(event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
    let has_input = !event.content.trim().is_empty() || !event.image_attachment_urls.is_empty();
    (has_input && !guide_channel(event))
        || parse_brain_question(&event.content).is_some()
        || direct_brain_question(event, bot_id).is_some()
}

fn brain_failure_notice(outcome: &dl_brain::BrainOutcome) -> dl_brain::BrainNotice {
    match outcome {
        dl_brain::BrainOutcome::BackendError => dl_brain::BrainNotice::Unavailable,
        _ => dl_brain::BrainNotice::NoAnswer,
    }
}

fn direct_brain_message_reference(event: &dl_discord::MessageEvent) -> Value {
    json!({
        "message_id": event.message_id.to_string(),
        "channel_id": event.channel_id.to_string(),
        "fail_if_not_exists": true,
    })
}

fn direct_brain_reply_body(event: &dl_discord::MessageEvent, text: &str) -> Map<String, Value> {
    let mut body = brain_public_message_body(text);
    body.insert(
        "message_reference".into(),
        direct_brain_message_reference(event),
    );
    body
}

impl BrainHandler {
    async fn conversation_question(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
    ) -> Option<ConversationQuestion> {
        if let Some(question) = direct_brain_question(event, bot_id) {
            return Some(ConversationQuestion::Directed(question));
        }
        if bot_id == 0
            || event.author_id == 0
            || event.author_id == bot_id
            || event.message_id == 0
            || event.channel_id == 0
            || guide_channel(event)
            || parse_brain_question(&event.content).is_some()
        {
            return None;
        }
        self.conversations
            .lock()
            .await
            .question(event, Instant::now())
    }

    async fn will_answer(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
    ) -> bool {
        if event.author_id == bot_id {
            return false;
        }
        let proactive =
            guide_channel(event) && guide_question(event, bot_id) && replies.is_human(event).await;
        if proactive {
            return true;
        }
        match self.conversation_question(event, bot_id).await {
            Some(ConversationQuestion::Directed(_)) => true,
            Some(ConversationQuestion::Unaddressed {
                text,
                previous_question,
                previous_question_quoted_author_id,
                brain_reply_ids,
            }) => {
                self.followup_verdict(
                    event,
                    replies,
                    &text,
                    &previous_question,
                    previous_question_quoted_author_id,
                    &brain_reply_ids,
                )
                .await
                    == brain_followup::Verdict::ForBrain
            }
            None => self.is_brain_command(event),
        }
    }

    async fn answers_unprompted_path(&self, event: &dl_discord::MessageEvent, bot_id: u64) -> bool {
        self.conversation_question(event, bot_id).await.is_some() || self.is_brain_command(event)
    }

    fn is_brain_command(&self, event: &dl_discord::MessageEvent) -> bool {
        self.channel_allowed(event.channel_id) && parse_brain_question(&event.content).is_some()
    }

    fn channel_allowed(&self, channel_id: u64) -> bool {
        self.all_guild_channels
            || self
                .channel_allowlist
                .as_ref()
                .map(|allowlist| allowlist.contains(&channel_id))
                .unwrap_or(false)
    }

    fn answer_deadline(&self) -> tokio::time::Instant {
        tokio::time::Instant::now() + self.answer_timeout
    }

    async fn refused_outcome(
        &self,
        user_id: u64,
        deadline: tokio::time::Instant,
    ) -> Option<dl_brain::BrainOutcome> {
        match self.daily_limit.admit(user_id, deadline).await {
            dl_community::brain_daily_limit::DailyAdmission::Answer => None,
            dl_community::brain_daily_limit::DailyAdmission::Exhausted => {
                Some(dl_brain::BrainOutcome::DailyLimit)
            }
            dl_community::brain_daily_limit::DailyAdmission::OptedOut => {
                Some(dl_brain::BrainOutcome::OptedOut)
            }
        }
    }

    async fn outcome_for_question(
        &self,
        question: &str,
        mut context: dl_brain::DiscordQueryContext,
        guild_id: u64,
        deadline: tokio::time::Instant,
    ) -> Option<dl_brain::BrainOutcome> {
        if let Some(refused) = self.refused_outcome(context.user_id, deadline).await {
            return Some(refused);
        }
        if context.allow_discord_reads {
            context.readable_channel_ids = crate::asker_scope::askers_readable_channels(
                self.adapter.as_ref(),
                self.asker_scope,
                guild_id,
                context.user_id,
            )
            .await;
        }
        self.bounded_outcome_for_question(question, &context, deadline)
            .await
    }

    async fn bounded_outcome_for_question(
        &self,
        question: &str,
        context: &dl_brain::DiscordQueryContext,
        deadline: tokio::time::Instant,
    ) -> Option<dl_brain::BrainOutcome> {
        dl_brain::answered_by(
            deadline,
            dl_brain::answer_discord_query_with_context(
                question,
                self.config.max_question_len,
                self.answerer.as_ref(),
                context,
            ),
        )
        .await
    }

    fn direct_voice(
        &self,
        replies: &dyn BrainDirectReplyPort,
        guild_id: Option<u64>,
        channel_id: u64,
    ) -> bool {
        let Some(guild_id) = guild_id else {
            return self.answerer.voice_active(channel_id);
        };
        replies
            .channel_place(guild_id, channel_id)
            .is_some_and(|place| {
                place.category != Some(dl_community::faq::TICKET_AUTO_HELP_CATEGORY_ID)
                    && std::iter::once(channel_id)
                        .chain(place.thread_parent)
                        .all(|id| self.answerer.voice_active(id))
            })
    }

    fn public_bodies_for_outcome(
        &self,
        voiced: bool,
        question: &str,
        outcome: dl_brain::BrainOutcome,
    ) -> Vec<Map<String, Value>> {
        match outcome {
            dl_brain::BrainOutcome::Usage => vec![brain_public_message_body(BRAIN_USAGE)],
            dl_brain::BrainOutcome::TooLong { .. } => vec![brain_public_message_body(
                &BRAIN_TOO_LONG.replace("{max}", &self.config.max_question_len.to_string()),
            )],
            dl_brain::BrainOutcome::DailyLimit => {
                vec![brain_public_message_body(
                    dl_brain::BrainNotice::DailyLimit.text(voiced),
                )]
            }
            dl_brain::BrainOutcome::OptedOut => Vec::new(),
            dl_brain::BrainOutcome::Answer(answer) => {
                brain_answer_embed_body(question, &answer, self.emoji_index.as_ref())
                    .into_iter()
                    .collect()
            }
            dl_brain::BrainOutcome::ActionAnswer { answer, receipt } => {
                vec![brain_action_embed_body(
                    question,
                    &answer,
                    &receipt,
                    self.emoji_index.as_ref(),
                )]
            }
            dl_brain::BrainOutcome::OutOfDomain
            | dl_brain::BrainOutcome::NoAnswer
            | dl_brain::BrainOutcome::BackendError => Vec::new(),
        }
    }

    fn visible_public_bodies(
        &self,
        voiced: bool,
        question: &str,
        outcome: Option<dl_brain::BrainOutcome>,
    ) -> Vec<Map<String, Value>> {
        let Some(outcome) = outcome else {
            return vec![brain_public_message_body(
                dl_brain::BrainNotice::Timeout.text(voiced),
            )];
        };
        let fallback = brain_failure_notice(&outcome).text(voiced);
        let bodies = self.public_bodies_for_outcome(voiced, question, outcome);
        if bodies.is_empty() {
            vec![brain_public_message_body(fallback)]
        } else {
            bodies
        }
    }

    async fn send_public_bodies(
        &self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
        bodies: &[Map<String, Value>],
    ) {
        for body in bodies {
            if let Err(err) = replies.reply(event, body).await {
                tracing::warn!(%err, channel_id = event.channel_id, "Brain-Antwort konnte nicht gesendet werden");
                break;
            }
        }
    }

    async fn send_privacy_notice(
        &self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
    ) {
        let user_id = event.author_id;
        if !self.privacy_notices.claim_today(user_id) {
            tracing::info!(user_id, "brain_privacy_notice_already_sent_today");
            return;
        }
        let body = brain_public_message_body(BRAIN_OPTED_OUT);
        let delivery = timeout(
            self.privacy_notices.dm_timeout(),
            replies.privacy_notice_dm(user_id, &body),
        )
        .await;
        let sent = matches!(delivery, Ok(Ok(())));
        tracing::info!(
            user_id,
            channel_id = event.channel_id,
            sent,
            "brain_privacy_notice_dm"
        );
    }

    async fn handle_brain_question(
        &self,
        event: &dl_discord::MessageEvent,
        mut context: dl_brain::DiscordQueryContext,
        question: &str,
        replies: &dyn BrainDirectReplyPort,
        deadline: tokio::time::Instant,
    ) {
        if let Some(refused) = self.refused_outcome(context.user_id, deadline).await {
            if refused == dl_brain::BrainOutcome::OptedOut {
                self.send_privacy_notice(event, replies).await;
                return;
            }
            let bodies = self.public_bodies_for_outcome(context.voiced, question, refused);
            self.send_public_bodies(event, replies, &bodies).await;
            return;
        }
        if question.trim().is_empty() && context.images.is_empty() {
            let bodies = vec![brain_public_message_body(BRAIN_USAGE)];
            self.send_public_bodies(event, replies, &bodies).await;
            return;
        }
        context.readable_channel_ids = replies.readable_channel_ids(event, self.asker_scope).await;
        let outcome = self
            .bounded_outcome_for_question(question, &context, deadline)
            .await;
        if outcome == Some(dl_brain::BrainOutcome::OptedOut) {
            self.send_privacy_notice(event, replies).await;
            return;
        }
        match &outcome {
            Some(dl_brain::BrainOutcome::BackendError) => {
                tracing::warn!(channel_id = event.channel_id, "brain_public_backend_fehler")
            }
            None => tracing::warn!(channel_id = event.channel_id, "brain_public_zeitlimit"),
            Some(_) => {}
        }
        let bodies = self.visible_public_bodies(context.voiced, question, outcome);
        self.send_public_bodies(event, replies, &bodies).await;
    }

    #[cfg(test)]
    pub async fn handle_message_event(&self, event: &dl_discord::MessageEvent) {
        let Some(bot_id) = self.adapter.bot_user_id_cell().get().copied() else {
            return;
        };
        self.handle_message_event_with_replies(event, bot_id, self.adapter.as_ref())
            .await;
    }

    #[cfg(test)]
    async fn handle_message_event_with_replies(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
    ) {
        let Some((proactive, _)) = self.prepare_guide_event(event, bot_id, replies).await else {
            return;
        };
        self.handle_prepared_message_event(event, bot_id, replies, proactive)
            .await;
    }

    async fn prepare_guide_event(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
    ) -> Option<(bool, bool)> {
        if event.author_id == bot_id {
            return None;
        }
        let prepared = if guide_channel(event) {
            if !replies.is_human(event).await {
                return None;
            }
            let proactive = guide_question(event, bot_id);
            let displaced = std::mem::replace(
                &mut *self.guide_pending.lock().await,
                proactive.then_some((event.author_id, event.message_id)),
            );
            (proactive, displaced.is_some())
        } else {
            (false, false)
        };
        Some(prepared)
    }

    async fn handle_prepared_message_event(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
        proactive: bool,
    ) {
        let deadline = self.answer_deadline();
        let owner = self.reply_owners.owner(event).await;
        if owner.is_some_and(|owner| owner != BrainReplier::Mention) {
            tracing::debug!(
                message_id = event.message_id,
                channel_id = event.channel_id,
                "brain_direct_owned_elsewhere"
            );
            self.clear_guide_pending(event, proactive).await;
            return;
        }
        if let Some(dev_access) = &self.dev_access {
            if dev_access.handle_message(event, bot_id).await {
                self.clear_guide_pending(event, proactive).await;
                return;
            }
        }
        if self
            .handle_direct_message_event(event, bot_id, replies, deadline, owner)
            .await
        {
            return;
        }
        if proactive {
            self.answer_discord_event(
                event,
                replies,
                BrainQuestion::own(event, event.content.trim()),
                BrainAsk::Proactive,
                deadline,
            )
            .await;
            return;
        }
        if event.guild_id.is_none() {
            return;
        }
        if !self.channel_allowed(event.channel_id) {
            return;
        }
        let Some(question) = parse_brain_question(&event.content) else {
            return;
        };
        if !replies.is_public(event) {
            self.answer_discord_event(
                event,
                replies,
                BrainQuestion::own(event, &question),
                BrainAsk::Addressed,
                deadline,
            )
            .await;
            return;
        }
        let context = dl_brain::DiscordQueryContext {
            user_id: event.author_id,
            allow_discord_reads: true,
            answer_context: replies.answer_context(event),
            images: event_images(event),
            readable_channel_ids: std::collections::BTreeSet::new(),
            asked_in_channel_id: Some(event.channel_id),
            voiced: self.direct_voice(replies, event.guild_id, event.channel_id),
            message: BrainAsk::Addressed.member_message(
                event,
                replies,
                dl_brain::TextOrigin::AuthorOnly,
            ),
        };
        self.handle_brain_question(event, context, &question, replies, deadline)
            .await;
    }

    async fn handle_direct_message_event(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
        deadline: tokio::time::Instant,
        owner: Option<BrainReplier>,
    ) -> bool {
        let Some(question) = self.conversation_question(event, bot_id).await else {
            return false;
        };
        match question {
            ConversationQuestion::Directed(question) => {
                let question = self
                    .with_referenced_message(event, bot_id, replies, question, deadline)
                    .await;
                self.answer_discord_event(event, replies, question, BrainAsk::Addressed, deadline)
                    .await;
            }
            ConversationQuestion::Unaddressed {
                text,
                previous_question,
                previous_question_quoted_author_id,
                brain_reply_ids,
            } => {
                let verdict = if owner == Some(BrainReplier::Mention) {
                    brain_followup::Verdict::ForBrain
                } else {
                    self.followup_verdict(
                        event,
                        replies,
                        &text,
                        &previous_question,
                        previous_question_quoted_author_id,
                        &brain_reply_ids,
                    )
                    .await
                };
                if verdict == brain_followup::Verdict::ForBrain {
                    let question = BrainQuestion::own(event, &text);
                    self.answer_discord_event(
                        event,
                        replies,
                        question,
                        BrainAsk::Implicit,
                        deadline,
                    )
                    .await;
                }
                self.note_unanswered_followup(event, brain_reply_ids.last().copied())
                    .await;
            }
        }
        true
    }

    async fn member_withheld_by(&self, user_id: u64, deadline: tokio::time::Instant) -> bool {
        let checked = tokio::time::timeout_at(deadline, self.privacy_gate.withheld(user_id))
            .await
            .unwrap_or_else(|_| Err("Frist für die Datenschutzprüfung abgelaufen".into()));
        match checked {
            Ok(false) => false,
            Ok(true) => true,
            Err(error) => {
                tracing::warn!(
                    user_id,
                    %error,
                    "brain_followup_privacy_unreadable_fail_closed"
                );
                true
            }
        }
    }

    async fn note_unanswered_followup(
        &self,
        event: &dl_discord::MessageEvent,
        last_reply_id: Option<u64>,
    ) {
        if let Some(guild_id) = event.guild_id {
            self.conversations
                .lock()
                .await
                .clear_bare_mention_suppressed(
                    (guild_id, event.channel_id, event.author_id),
                    last_reply_id,
                    Instant::now(),
                );
        }
    }

    async fn cached_followup_decision(
        &self,
        message_id: u64,
        last_reply_id: u64,
    ) -> Option<brain_followup::Verdict> {
        if message_id == 0 || last_reply_id == 0 {
            return None;
        }
        let now = Instant::now();
        let mut cache = self.followup_decisions.lock().await;
        cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < BRAIN_CONVERSATION_TTL);
        cache
            .get(&(message_id, last_reply_id))
            .map(|(_, decision)| *decision)
    }

    async fn store_followup_decision(
        &self,
        message_id: u64,
        last_reply_id: u64,
        decision: brain_followup::Verdict,
    ) {
        if message_id == 0 || last_reply_id == 0 {
            return;
        }
        let now = Instant::now();
        let mut cache = self.followup_decisions.lock().await;
        cache.retain(|_, (at, _)| now.saturating_duration_since(*at) < BRAIN_CONVERSATION_TTL);
        if cache.len() >= MAX_FOLLOWUP_DECISIONS
            && !cache.contains_key(&(message_id, last_reply_id))
        {
            if let Some(oldest_key) = cache
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(key, _)| *key)
            {
                cache.remove(&oldest_key);
            }
        }
        cache.insert((message_id, last_reply_id), (now, decision));
    }

    async fn followup_verdict(
        &self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
        text: &str,
        previous_question: &str,
        previous_question_quoted_author_id: Option<u64>,
        brain_reply_ids: &[u64],
    ) -> brain_followup::Verdict {
        let last_reply_id = brain_reply_ids.last().copied().unwrap_or(0);
        if let Some(cached) = self
            .cached_followup_decision(event.message_id, last_reply_id)
            .await
        {
            return cached;
        }
        let decision = self
            .evaluate_followup_for_brain(
                event,
                replies,
                text,
                previous_question,
                previous_question_quoted_author_id,
                brain_reply_ids,
            )
            .await;
        self.store_followup_decision(event.message_id, last_reply_id, decision)
            .await;
        if decision != brain_followup::Verdict::ForBrain {
            self.note_unanswered_followup(event, brain_reply_ids.last().copied())
                .await;
        }
        decision
    }

    async fn evaluate_followup_for_brain(
        &self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
        text: &str,
        previous_question: &str,
        previous_question_quoted_author_id: Option<u64>,
        brain_reply_ids: &[u64],
    ) -> brain_followup::Verdict {
        use brain_followup::{Rule, Verdict};
        if !replies.is_public(event) || !replies.can_reply(event).await {
            return Verdict::NotForBrain;
        }
        let now = tokio::time::Instant::now();
        let deadline = now + self.followup_budget;
        let privacy_deadline = deadline.min(now + self.privacy_budget);
        if self
            .member_withheld_by(event.author_id, privacy_deadline)
            .await
        {
            return Verdict::NotForBrain;
        }
        let rule = brain_followup::rule_for(text);
        if rule == Rule::NotForBrain {
            tracing::info!(
                channel_id = event.channel_id,
                message_id = event.message_id,
                "brain_followup_rule_not_for_brain"
            );
            return Verdict::NotForBrain;
        }
        let history = match tokio::time::timeout_at(
            deadline,
            replies.followup_context(event, brain_reply_ids, deadline),
        )
        .await
        {
            Ok(Some(history)) => history,
            Ok(None) => return Verdict::Unavailable,
            Err(_) => {
                tracing::warn!(
                    channel_id = event.channel_id,
                    message_id = event.message_id,
                    "Brain: Frist für Folgeverlauf abgelaufen"
                );
                return Verdict::Unavailable;
            }
        };
        let answers_brain_directly = history.latest_message_id.is_some()
            && history.latest_message_id == brain_reply_ids.last().copied();
        if rule == Rule::Question && answers_brain_directly {
            tracing::info!(
                channel_id = event.channel_id,
                message_id = event.message_id,
                "brain_followup_rule_for_brain"
            );
            return Verdict::ForBrain;
        }
        let verdict = match self.followup_classifier.as_deref() {
            Some(classifier) => {
                self.ask_followup_classifier(
                    classifier,
                    text,
                    previous_question,
                    previous_question_quoted_author_id,
                    history.lines,
                    deadline,
                )
                .await
            }
            None => brain_followup::unavailable("not_configured"),
        };
        if verdict != Verdict::Unavailable {
            tracing::info!(
                channel_id = event.channel_id,
                message_id = event.message_id,
                ?verdict,
                "brain_followup_classifier_decided"
            );
        } else if answers_brain_directly && brain_followup::asks_during_outage(text) {
            tracing::info!(
                channel_id = event.channel_id,
                message_id = event.message_id,
                "brain_followup_outage_rule_for_brain"
            );
            return Verdict::ForBrain;
        }
        verdict
    }

    async fn ask_followup_classifier(
        &self,
        classifier: &dyn dl_ai::TextGenerator,
        text: &str,
        previous_question: &str,
        previous_question_quoted_author_id: Option<u64>,
        mut recent_chat: Vec<brain_followup::Line>,
        deadline: tokio::time::Instant,
    ) -> brain_followup::Verdict {
        let mut checked_authors = HashMap::new();
        let member_privacy_deadline =
            deadline.min(tokio::time::Instant::now() + self.privacy_budget);
        let previous_question = match previous_question_quoted_author_id {
            Some(author_id) => {
                let withheld = self
                    .member_withheld_by(author_id, member_privacy_deadline)
                    .await;
                checked_authors.insert(author_id, withheld);
                if withheld {
                    "[entfernt]"
                } else {
                    previous_question
                }
            }
            None => previous_question,
        };
        for line in &mut recent_chat {
            let Some(author_id) = line.author_id else {
                continue;
            };
            let withheld = match checked_authors.get(&author_id) {
                Some(&cached) => cached,
                None => {
                    let result = self
                        .member_withheld_by(author_id, member_privacy_deadline)
                        .await;
                    checked_authors.insert(author_id, result);
                    result
                }
            };
            if withheld {
                line.text = "[entfernt]".to_owned();
            }
        }
        brain_followup::is_addressed_to_brain(
            classifier,
            text,
            previous_question,
            &recent_chat,
            deadline,
        )
        .await
    }

    async fn with_referenced_message(
        &self,
        event: &dl_discord::MessageEvent,
        bot_id: u64,
        replies: &dyn BrainDirectReplyPort,
        question: String,
        deadline: tokio::time::Instant,
    ) -> BrainQuestion {
        if event.guild_id.is_none()
            || event.reply_message_id.is_none()
            || direct_brain_question(event, bot_id).is_none()
        {
            return BrainQuestion::own(event, &question);
        }
        let referenced = match tokio::time::timeout_at(
            deadline,
            replies.referenced_message(event, bot_id, deadline),
        )
        .await
        {
            Ok(Some(referenced)) => referenced,
            Ok(None) => return BrainQuestion::own(event, &question),
            Err(_) => {
                tracing::warn!(
                    channel_id = event.channel_id,
                    message_id = event.message_id,
                    "Brain: Frist für referenzierte Nachricht abgelaufen"
                );
                return BrainQuestion::own(event, &question);
            }
        };
        let images = if referenced.image_urls.is_empty() {
            event_images(event)
        } else {
            dl_brain::AttachedImages::transient(
                event
                    .image_attachment_urls
                    .iter()
                    .chain(&referenced.image_urls)
                    .cloned(),
            )
        };
        let quoted_author_id = (!referenced.text.trim().is_empty()
            && referenced.author_id != event.author_id)
            .then_some(referenced.author_id);
        BrainQuestion {
            text: reply_question(&question, &referenced.text, self.config.max_question_len),
            images,
            origin: dl_brain::TextOrigin::written_by(referenced.author_id, event.author_id),
            quoted_author_id,
        }
    }

    async fn answer_discord_event(
        &self,
        event: &dl_discord::MessageEvent,
        replies: &dyn BrainDirectReplyPort,
        question: BrainQuestion,
        ask: BrainAsk,
        deadline: tokio::time::Instant,
    ) {
        let BrainQuestion {
            text: question,
            images,
            origin,
            quoted_author_id,
        } = question;
        let question = question.as_str();
        let proactive = ask.proactive();
        if proactive
            && *self.guide_pending.lock().await != Some((event.author_id, event.message_id))
        {
            return;
        }
        if !replies.can_reply(event).await {
            self.clear_guide_pending(event, proactive).await;
            return;
        }
        let is_public = replies.is_public(event);
        if let Some(guild_id) = event.guild_id.filter(|_| !proactive) {
            let empty = question.trim().is_empty() && images.is_empty();
            let key = (guild_id, event.channel_id, event.author_id);
            if empty
                && is_public
                && self.followup_classifier.is_some()
                && self
                    .conversations
                    .lock()
                    .await
                    .bare_mention_suppressed(key, Instant::now())
            {
                return;
            }
        }
        let feedback = !proactive && !is_public;
        let allow_discord_reads = is_public || replies.is_direct_message_from_member(event);
        let mut context = dl_brain::DiscordQueryContext {
            user_id: event.author_id,
            allow_discord_reads,
            answer_context: replies.answer_context(event),
            images,
            readable_channel_ids: std::collections::BTreeSet::new(),
            asked_in_channel_id: Some(event.channel_id),
            voiced: !proactive && self.direct_voice(replies, event.guild_id, event.channel_id),
            message: None,
        };
        let refused = self.refused_outcome(context.user_id, deadline).await;
        if refused.is_some() && !ask.addressed() {
            tracing::info!(
                message_id = event.message_id,
                channel_id = event.channel_id,
                ?ask,
                ?refused,
                "brain_unadressiert_abgewiesen_still"
            );
            self.clear_guide_pending(event, proactive).await;
            return;
        }
        let shared_channel = event.guild_id.is_some();
        if shared_channel && refused == Some(dl_brain::BrainOutcome::OptedOut) {
            self.send_privacy_notice(event, replies).await;
            return;
        }
        if feedback {
            let reacted = match replies.reaction(event, "👀", true).await {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(
                        %err,
                        channel_id = event.channel_id,
                        message_id = event.message_id,
                        "Brain-Startreaktion konnte nicht gesetzt werden"
                    );
                    false
                }
            };
            tracing::info!(
                message_id = event.message_id,
                channel_id = event.channel_id,
                reacted,
                "brain_direct_reaction_started"
            );
        }
        let mut sent_origin = origin;
        let outcome = if refused.is_some() {
            refused
        } else {
            if allow_discord_reads {
                context.readable_channel_ids =
                    replies.readable_channel_ids(event, self.asker_scope).await;
            }
            let (history, history_origin) = if proactive {
                None
            } else {
                self.conversations
                    .lock()
                    .await
                    .history(event, Instant::now())
            }
            .unwrap_or((Vec::new(), dl_brain::TextOrigin::AuthorOnly));
            sent_origin = origin.with(history_origin);
            context.message = ask.member_message(event, replies, sent_origin);
            let dialog = dl_brain::UserDialog::bounded(&history, question);
            dl_brain::answered_by(
                deadline,
                dl_brain::answer_discord_query_with_history(
                    question,
                    self.config.max_question_len,
                    self.answerer.as_ref(),
                    &context,
                    &dialog,
                ),
            )
            .await
        };
        if shared_channel && ask.addressed() && outcome == Some(dl_brain::BrainOutcome::OptedOut) {
            if feedback {
                if let Err(err) = replies.reaction(event, "👀", false).await {
                    tracing::warn!(
                        %err,
                        channel_id = event.channel_id,
                        message_id = event.message_id,
                        "Brain-Reaktion konnte nicht entfernt werden"
                    );
                }
            }
            self.send_privacy_notice(event, replies).await;
            return;
        }
        let mut failed = matches!(outcome, None | Some(dl_brain::BrainOutcome::BackendError));
        let extend_conversation = !matches!(
            outcome,
            Some(dl_brain::BrainOutcome::DailyLimit | dl_brain::BrainOutcome::OptedOut)
        );
        let voiced = context.voiced;
        let notice = |kind: dl_brain::BrainNotice| kind.text(voiced).to_owned();
        let text = match outcome {
            Some(dl_brain::BrainOutcome::DailyLimit) => notice(dl_brain::BrainNotice::DailyLimit),
            Some(dl_brain::BrainOutcome::Answer(answer)) if !answer.trim().is_empty() => answer,
            Some(dl_brain::BrainOutcome::ActionAnswer { answer, receipt }) => {
                dl_brain::with_receipt(&answer, &receipt)
            }
            _ if !ask.addressed() => {
                tracing::info!(
                    message_id = event.message_id,
                    channel_id = event.channel_id,
                    ?ask,
                    "brain_unadressiert_ohne_antwort"
                );
                if feedback {
                    if let Err(err) = replies.reaction(event, "👀", false).await {
                        tracing::warn!(
                            %err,
                            channel_id = event.channel_id,
                            message_id = event.message_id,
                            "Brain-Reaktion konnte nicht entfernt werden"
                        );
                    }
                    if failed {
                        if let Err(err) = replies.reaction(event, "❌", true).await {
                            tracing::warn!(
                                %err,
                                channel_id = event.channel_id,
                                message_id = event.message_id,
                                "Brain-Fehlerreaktion konnte nicht gesetzt werden"
                            );
                        }
                    }
                }
                self.clear_guide_pending(event, proactive).await;
                return;
            }
            Some(dl_brain::BrainOutcome::OptedOut) => BRAIN_OPTED_OUT.to_owned(),
            Some(dl_brain::BrainOutcome::Usage) => "Was möchtest du wissen?".to_owned(),
            Some(dl_brain::BrainOutcome::TooLong { .. }) => {
                BRAIN_TOO_LONG.replace("{max}", &self.config.max_question_len.to_string())
            }
            None => {
                tracing::warn!(
                    message_id = event.message_id,
                    channel_id = event.channel_id,
                    "brain_direct_zeitlimit"
                );
                notice(dl_brain::BrainNotice::Timeout)
            }
            Some(dl_brain::BrainOutcome::BackendError) => {
                tracing::warn!(
                    message_id = event.message_id,
                    channel_id = event.channel_id,
                    "brain_direct_backend_fehler"
                );
                notice(dl_brain::BrainNotice::Unavailable)
            }
            Some(
                dl_brain::BrainOutcome::NoAnswer
                | dl_brain::BrainOutcome::OutOfDomain
                | dl_brain::BrainOutcome::Answer(_),
            ) => {
                tracing::info!(
                    message_id = event.message_id,
                    channel_id = event.channel_id,
                    "brain_direct_ohne_antwort"
                );
                notice(dl_brain::BrainNotice::NoAnswer)
            }
        };
        if replies.can_reply(event).await {
            if proactive {
                let mut pending = self.guide_pending.lock().await;
                if *pending != Some((event.author_id, event.message_id)) {
                    return;
                }
                *pending = None;
            }
            let body = direct_brain_reply_body(event, &text);
            match replies.reply(event, &body).await {
                Ok(message_id) if extend_conversation && !proactive && !guide_channel(event) => {
                    let question =
                        dl_brain::question_or_image_default(question, !context.images.is_empty())
                            .unwrap_or_default();
                    self.conversations.lock().await.record_turn(
                        event,
                        message_id,
                        (&question, sent_origin),
                        quoted_author_id,
                        &text,
                        is_public,
                        Instant::now(),
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    failed = true;
                    tracing::warn!(%err, "Discord-Brain-Antwort konnte nicht zugestellt werden");
                }
            }
        } else {
            failed = true;
        }
        if feedback {
            if let Err(err) = replies.reaction(event, "👀", false).await {
                tracing::warn!(
                    %err,
                    channel_id = event.channel_id,
                    message_id = event.message_id,
                    "Brain-Reaktion konnte nicht entfernt werden"
                );
            }
            if failed {
                if let Err(err) = replies.reaction(event, "❌", true).await {
                    tracing::warn!(
                        %err,
                        channel_id = event.channel_id,
                        message_id = event.message_id,
                        "Brain-Fehlerreaktion konnte nicht gesetzt werden"
                    );
                }
            }
            tracing::info!(
                message_id = event.message_id,
                channel_id = event.channel_id,
                failed,
                "brain_direct_reaction_finished"
            );
        }
        self.clear_guide_pending(event, proactive).await;
    }

    async fn clear_guide_pending(&self, event: &dl_discord::MessageEvent, proactive: bool) {
        if proactive {
            let mut pending = self.guide_pending.lock().await;
            if *pending == Some((event.author_id, event.message_id)) {
                *pending = None;
            }
        }
    }
}

#[async_trait::async_trait]
impl InteractionHandler for BrainHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if interaction.guild_id == 0 {
            return brain_ephemeral_reply("Der Brain-Test ist nur auf dem Server verfügbar.");
        }
        if !self.channel_allowed(interaction.channel_id) {
            return brain_ephemeral_reply(
                "Der Brain-Test ist in diesem Kanal nicht freigeschaltet.",
            );
        }
        if !brain_channel_is_public(
            self.adapter.as_ref(),
            interaction.guild_id,
            interaction.channel_id,
        ) {
            return brain_ephemeral_reply(BRAIN_PRIVATE_HELP);
        }
        let question = interaction
            .options
            .get("frage")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| parse_brain_question(&interaction.content))
            .unwrap_or_default();
        let voiced = self.direct_voice(
            self.adapter.as_ref(),
            Some(interaction.guild_id),
            interaction.channel_id,
        );
        let context = dl_brain::DiscordQueryContext {
            voiced,
            user_id: interaction.user_id,
            allow_discord_reads: true,
            answer_context: Some(brain_answer_context(
                self.adapter.as_ref(),
                Some(interaction.guild_id),
                interaction.channel_id,
                interaction.user_id,
                dl_brain::AnswerInputKind::SlashCommand,
            )),
            images: dl_brain::AttachedImages::new(
                interaction.channel_id,
                interaction
                    .options
                    .get("bild")
                    .and_then(|value| value.get("url"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            ),
            readable_channel_ids: std::collections::BTreeSet::new(),
            asked_in_channel_id: Some(interaction.channel_id),
            message: Some(
                dl_brain::MessagePlace {
                    guild_id: Some(interaction.guild_id),
                    channel_id: interaction.channel_id,
                    message_id: interaction.interaction_id,
                }
                .asked_by(
                    author_is_admin(
                        self.adapter.as_ref(),
                        Some(interaction.guild_id),
                        interaction.user_id,
                    ),
                    dl_brain::TextOrigin::AuthorOnly,
                ),
            ),
        };
        let deadline = self.answer_deadline();
        let Some(outcome) = self
            .outcome_for_question(&question, context, interaction.guild_id, deadline)
            .await
        else {
            return brain_ephemeral_reply(dl_brain::BrainNotice::Timeout.text(voiced));
        };
        if outcome == dl_brain::BrainOutcome::OptedOut {
            return brain_ephemeral_reply(BRAIN_OPTED_OUT);
        }
        let fallback = brain_failure_notice(&outcome).text(voiced);
        match self
            .public_bodies_for_outcome(voiced, &question, outcome)
            .pop()
        {
            Some(body) => brain_bridge_reply_from_body(body, false),
            None => brain_ephemeral_reply(fallback),
        }
    }
}

fn brain_bridge_reply_from_body(body: Map<String, Value>, ephemeral: bool) -> BridgeReply {
    let flags = if ephemeral {
        BRAIN_V2_FLAG | BRAIN_EPHEMERAL_FLAG
    } else {
        BRAIN_V2_FLAG
    };
    BridgeReply {
        components: body.get("components").cloned(),
        ephemeral,
        message_flags: Some(flags),
        allowed_mentions: body.get("allowed_mentions").cloned(),
        ..BridgeReply::default()
    }
}

fn brain_ephemeral_reply(text: &str) -> BridgeReply {
    brain_bridge_reply_from_body(brain_public_message_body(text), true)
}

fn brain_v2_body(blocks: &[String], rows: Vec<Value>) -> Map<String, Value> {
    let mut remaining = BRAIN_V2_TEXT_LIMIT;
    let mut components = Vec::new();
    for block in blocks {
        let block = block.trim();
        if block.is_empty() || remaining <= " …".encode_utf16().count() {
            continue;
        }
        let text = truncate_brain_chars(block, remaining, " …");
        remaining = remaining.saturating_sub(text.encode_utf16().count());
        components.push(json!({ "type": 10, "content": text }));
    }
    components.extend(rows);
    let mut body = Map::new();
    body.insert("flags".into(), json!(BRAIN_V2_FLAG));
    body.insert(
        "allowed_mentions".into(),
        json!({ "parse": [], "replied_user": false }),
    );
    body.insert(
        "components".into(),
        json!([{
            "type": 17,
            "accent_color": dl_community::concierge::CONCIERGE_ACCENT_GOLD,
            "components": components,
        }]),
    );
    body
}

fn brain_public_message_body(message: &str) -> Map<String, Value> {
    brain_v2_body(&[message.to_owned()], Vec::new())
}

fn brain_answer_embed_body(
    question: &str,
    raw_answer: &str,
    emoji_index: &BrainEmojiIndex,
) -> Option<Map<String, Value>> {
    let answer = clean_brain_markdown(raw_answer);
    let heading = brain_answer_heading(question);
    let footer = format!("-# {BRAIN_EMBED_FOOTER}");
    let reserved: usize = [heading.as_str(), footer.as_str()]
        .iter()
        .map(|block| block.encode_utf16().count())
        .sum();
    let budget = BRAIN_V2_TEXT_LIMIT.checked_sub(reserved)?;
    if budget <= " …".encode_utf16().count() {
        return None;
    }
    let answer = truncate_brain_chars(emoji_index.annotate_inline(&answer).trim(), budget, " …");
    if answer.trim().is_empty() {
        return None;
    }
    Some(brain_v2_body(&[heading, answer, footer], Vec::new()))
}

fn brain_action_embed_body(
    question: &str,
    raw_answer: &str,
    receipt: &str,
    emoji_index: &BrainEmojiIndex,
) -> Map<String, Value> {
    let heading = brain_answer_heading(question);
    let footer = format!("-# {BRAIN_EMBED_FOOTER}");
    let reserved: usize = [heading.as_str(), receipt, footer.as_str()]
        .iter()
        .map(|block| block.encode_utf16().count())
        .sum();
    let budget = BRAIN_V2_TEXT_LIMIT.saturating_sub(reserved);
    let answer = emoji_index.annotate_inline(&clean_brain_markdown(raw_answer));
    let answer = if budget > " …".encode_utf16().count() {
        truncate_above_graphics(answer.trim(), budget)
    } else {
        String::new()
    };
    brain_v2_body(&[heading, answer, receipt.to_owned(), footer], Vec::new())
}

fn truncate_above_graphics(answer: &str, budget: usize) -> String {
    let (text, graphics) = dl_brain::split_graphics(answer);
    let above = budget.saturating_sub(graphics.encode_utf16().count());
    if above <= " …".encode_utf16().count() {
        return truncate_brain_chars(answer, budget, " …");
    }
    format!("{}{graphics}", truncate_brain_chars(text, above, " …"))
}

fn brain_answer_heading(question: &str) -> String {
    let question = question.trim();
    if question.is_empty() {
        return String::new();
    }
    format!(
        "### {}",
        truncate_brain_chars(question, BRAIN_EMBED_TITLE_QUESTION_LIMIT, "…")
    )
}

fn truncate_brain_chars(value: &str, max_chars: usize, suffix: &str) -> String {
    if value.encode_utf16().count() <= max_chars {
        return value.to_string();
    }

    let budget = max_chars.saturating_sub(suffix.encode_utf16().count());
    let kept = dl_brain::links::truncate_utf16(value, budget).trim_end();
    format!("{kept}{suffix}")
}

fn clean_brain_markdown(input: &str) -> String {
    let mut lines = Vec::new();
    let mut blank_count = 0usize;

    for raw_line in input.lines() {
        let line = raw_line.trim_end();
        let line = brain_heading_as_bold(line).unwrap_or_else(|| line.to_string());
        if line.trim().is_empty() {
            blank_count += 1;
            if blank_count <= 2 {
                lines.push(String::new());
            }
        } else {
            blank_count = 0;
            lines.push(line);
        }
    }

    lines.join("\n").trim().to_string()
}

fn brain_heading_as_bold(line: &str) -> Option<String> {
    let line = line.trim_start();
    let heading = line.strip_prefix("### ")?.trim();
    if heading.is_empty() {
        Some(String::new())
    } else {
        Some(format!("**{heading}**"))
    }
}

fn parse_brain_question(content: &str) -> Option<String> {
    let trimmed = content.trim();
    let rest = trimmed.strip_prefix("!brain")?;
    if !rest.is_empty() {
        let first = rest.chars().next()?;
        if !first.is_whitespace() {
            return None;
        }
    }
    Some(rest.trim().to_string())
}

pub fn brain_command_spec(max_question_len: usize) -> CommandSpec {
    CommandSpec {
        definition: json!({
            "name": "brain",
            "description": "Frag Deadlock Brain oder lass dir einen Build im Spiel veröffentlichen",
            "dm_permission": false,
            "options": [{
                "type": 3,
                "name": "frage",
                "description": "Was möchtest du wissen?",
                "required": true,
                "max_length": max_question_len.min(4000),
            }, {
                "type": 11,
                "name": "bild",
                "description": "Screenshot, zum Beispiel von deinem Build",
                "required": false,
            }],
        }),
    }
}

#[cfg(test)]
pub fn parse_brain_channel_allowlist(raw: &str) -> Option<HashSet<u64>> {
    if raw.trim().is_empty() {
        return None;
    }
    raw.split([',', ';', '\n', '\r', '\t', ' '])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<u64>().ok().filter(|id| *id > 0))
        .collect::<Option<HashSet<_>>>()
        .filter(|ids| !ids.is_empty())
}

pub fn spawn_brain_command(
    handler: Arc<BrainHandler>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let replies = handler.adapter.clone();
    spawn_brain_command_with_replies(handler, dispatcher, replies)
}

fn spawn_brain_command_with_replies(
    handler: Arc<BrainHandler>,
    dispatcher: &dl_discord::Dispatcher,
    replies: Arc<dyn BrainDirectReplyPort>,
) -> tokio::task::JoinHandle<()> {
    let mut messages = dispatcher.subscribe_messages();
    tokio::spawn(async move {
        let mut guides = tokio::task::JoinSet::new();
        let mut guide_task: Option<tokio::task::AbortHandle> = None;
        let questions = dl_community::user_queue::UserQueue::new("brain_command");
        loop {
            tokio::select! {
                result = guides.join_next(), if !guides.is_empty() => {
                    if let Some(Err(err)) = result {
                        if !err.is_cancelled() {
                            tracing::warn!(%err, "Discord-Brain-Antworttask fehlgeschlagen");
                        }
                    }
                }
                message = messages.recv() => match message {
                    Ok(event) => {
                        let Some(bot_id) = handler.adapter.bot_user_id_cell().get().copied() else {
                            continue;
                        };
                        let Some((proactive, displaced)) =
                            handler.prepare_guide_event(&event, bot_id, replies.as_ref()).await
                        else {
                            continue;
                        };
                        if displaced {
                            if let Some(task) = guide_task.take() {
                                task.abort();
                            }
                        }
                        if !proactive && !unprompted_candidate(&event, bot_id) {
                            continue;
                        }
                        let handler = handler.clone();
                        let replies = replies.clone();
                        if proactive {
                            let task = guides.spawn(async move {
                                handler.handle_prepared_message_event(&event, bot_id, replies.as_ref(), true).await;
                            });
                            guide_task = Some(task);
                            continue;
                        }
                        questions.push(event.author_id, async move {
                            if handler.answers_unprompted_path(&event, bot_id).await {
                                handler.handle_prepared_message_event(&event, bot_id, replies.as_ref(), false).await;
                            }
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                        if handler.guide_pending.lock().await.take().is_some() {
                            if let Some(task) = guide_task.take() {
                                task.abort();
                            }
                        }
                        tracing::warn!(missed, "Brain-Command: Message-Events verpasst");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    })
}

fn short_error_text(raw: &str) -> String {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return "unbekannter Fehler".to_string();
    }
    if cleaned.chars().count() <= 220 {
        return cleaned;
    }
    format!("{}…", cleaned.chars().take(219).collect::<String>())
}

fn classify_discord_error(err: &serenity::Error) -> dl_moderation::ModPortError {
    use dl_moderation::ModPortError;
    match err {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) => {
            let status = resp.status_code.as_u16();
            let detail = short_error_text(&format!(
                "HTTP {status} (Code {}): {}",
                resp.error.code, resp.error.message
            ));
            if status == 404 {
                ModPortError::not_found(detail)
            } else if status == 429 {
                ModPortError::rate_limited(detail)
            } else if (400..500).contains(&status) {
                ModPortError::refused(detail)
            } else {
                ModPortError::uncertain(detail)
            }
        }
        serenity::Error::Other(msg) if *msg == dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE => {
            ModPortError::uncertain((*msg).to_string())
        }
        other => ModPortError::uncertain(short_error_text(&other.to_string())),
    }
}

fn classify_dm_error(err: &DmError) -> dl_moderation::ModPortError {
    use dl_moderation::ModPortError;
    match err {
        DmError::OptedOut => ModPortError::refused("Nutzer hat Bot-DMs abbestellt"),
        DmError::GateUnavailable(msg) => ModPortError::refused(short_error_text(msg)),
        DmError::Discord { source, .. } => {
            match (err.failure_kind(), classify_discord_error(source)) {
                (DmFailureKind::NotSent, ModPortError::Uncertain(detail)) => {
                    ModPortError::refused(detail)
                }
                (_, classified) => classified,
            }
        }
    }
}

fn log_discord_error(action: &'static str, target_id: u64, err: &dl_moderation::ModPortError) {
    tracing::warn!(%err, action, target_id, "Discord-Aktion fehlgeschlagen");
}

#[async_trait::async_trait]
impl dl_moderation::ModPort for ModGlue {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                tracing::info!(channel_id, message_id, "Nachricht war bereits gelöscht");
                Ok(())
            }
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht löschen", message_id, &classified);
                Err(classified)
            }
        }
    }

    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
    ) -> Result<(), dl_moderation::ModPortError> {
        let until = chrono::Utc::now() + chrono::Duration::minutes(minutes);
        let body = json!({ "communication_disabled_until": until.to_rfc3339() });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some("AI-Moderation: Timeout"),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Timeout setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.ban_user(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    1,
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Bann setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn post_review(
        &self,
        case: &dl_moderation::store::CaseDraft,
        case_id: &str,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let preview: String = case.content.chars().take(900).collect();
        let mut embed = json!({
            "title": format!("🛡️ Moderationsvorschlag — {}", case.category),
            "description": format!(
                "**User:** <@{}> (`{}`)\n**Kanal:** <#{}>\n**Sicherheit:** {:.0}%\n**Begründung:** {}\n\n**Nachricht:**\n{}",
                case.user_id, case.user_tag, case.channel_id,
                case.confidence * 100.0, case.reason, preview
            ),
            "color": 0xE67E22,
        });
        apply_case_attachment_rendering(&mut embed, &case.attachments);
        let components = json!([{ "type": 1, "components": [
            { "type": 2, "style": 3, "label": "Annehmen (Löschen + Timeout)",
              "custom_id": format!("aimod:accept:{case_id}") },
            { "type": 2, "style": 4, "label": "Ban",
              "custom_id": format!("aimod:ban:{case_id}") },
            { "type": 2, "style": 2, "label": "Ablehnen",
              "custom_id": format!("aimod:deny:{case_id}") },
        ]}]);
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::MOD_REVIEW_CHANNEL_ID, &body)
            .await
        {
            Ok(message_id) => Ok(message_id),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::MOD_REVIEW_CHANNEL_ID,
                    case_id,
                    "Moderationsvorschlag konnte nicht gesendet werden"
                );
                Err(classified)
            }
        }
    }

    async fn post_log(&self, text: String) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::LOG_CHANNEL_ID,
                    "Moderations-Log konnte nicht gesendet werden"
                );
                Err(classified)
            }
        }
    }

    async fn post_case_log(
        &self,
        case: &dl_moderation::store::CaseDraft,
        case_id: &str,
        action: &str,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let mut embed = build_case_log_embed(case, case_id, action);
        apply_case_attachment_rendering(&mut embed, &case.attachments);
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        let log_result = match self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &body)
            .await
        {
            Ok(message_id) => Ok(message_id),
            Err(err) => {
                let classified = classify_discord_error(err.as_ref());
                tracing::warn!(
                    %classified,
                    channel_id = dl_moderation::LOG_CHANNEL_ID,
                    case_id,
                    "Moderations-Fall-Log konnte nicht gesendet werden"
                );
                Err(classified)
            }
        };

        let original = safe_message_text(&case.content, DISCORD_MESSAGE_SAFE_LIMIT);
        let mut content_message = format!(">>> {original}");
        if case.content.chars().count() > DISCORD_MESSAGE_SAFE_LIMIT {
            content_message.push_str("\nNachricht gekuerzt");
        }
        let mut original_body = serde_json::Map::new();
        original_body.insert("content".into(), json!(content_message));
        original_body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        if let Err(err) = self
            .adapter
            .send_raw_bounded_typed(dl_moderation::LOG_CHANNEL_ID, &original_body)
            .await
        {
            let classified = classify_discord_error(err.as_ref());
            tracing::warn!(
                %classified,
                channel_id = dl_moderation::LOG_CHANNEL_ID,
                case_id,
                "Originalnachricht im Moderations-Log konnte nicht gesendet werden"
            );
        }
        log_result
    }

    async fn send_dm(&self, user_id: u64, text: String) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Moderation, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_dm_error(&err);
                tracing::warn!(%classified, user_id, "Moderations-DM nicht zugestellt");
                Err(classified)
            }
        }
    }

    async fn add_mod_tag(
        &self,
        user_id: u64,
        tag: &str,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .tags
            .add_mod_tag(
                user_id,
                tag,
                AUTO_RAGEBAITER_TAG_SET_BY,
                Some(reason.to_string()),
                None,
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = dl_moderation::ModPortError::refused(short_error_text(&err));
                log_discord_error("Moderationsmarke speichern", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn fetch_context_lines(
        &self,
        guild_id: u64,
        channel_id: u64,
        before_message_id: u64,
        author_id: u64,
        message_created_at: i64,
        limit: usize,
    ) -> Result<Vec<String>, dl_moderation::ModPortError> {
        let fetch_limit = limit.saturating_add(1).min(100) as u8;
        let channel = ChannelId::new(channel_id);
        let request = GetMessages::new()
            .before(MessageId::new(before_message_id))
            .limit(fetch_limit);
        let mut messages = match self
            .adapter
            .rest(|http| channel.messages(http, request))
            .await
        {
            Ok(messages) => messages,
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Verlauf lesen", channel_id, &classified);
                return Err(classified);
            }
        };
        messages.sort_by_key(|message| message.timestamp.unix_timestamp());

        let mut lines = Vec::new();
        for previous in messages {
            let mut preview = strip_mentions(&previous.content);
            if preview.is_empty() && !previous.attachments.is_empty() {
                preview = "[Anhang]".to_string();
            }
            if preview.is_empty() {
                continue;
            }

            let delta_s = message_created_at - previous.timestamp.unix_timestamp();
            let mins = (delta_s.max(0)) / 60;
            let time_tag = if mins < 60 {
                format!("[{mins}min ago]")
            } else {
                format!("[{}h ago]", mins / 60)
            };
            let prefix = if previous.author.id.get() == author_id {
                ">>>"
            } else {
                "   "
            };
            let display_name = self.display_name_for_message(guild_id, &previous);
            lines.push(format!(
                "{prefix} {time_tag} {display_name}: {}",
                truncate_chars(&preview, 150)
            ));
        }
        if lines.len() > limit {
            Ok(lines.split_off(lines.len() - limit))
        } else {
            Ok(lines)
        }
    }

    async fn fetch_reply_context(
        &self,
        guild_id: u64,
        channel_id: u64,
        reply_channel_id: Option<u64>,
        reply_message_id: Option<u64>,
    ) -> Result<Option<dl_moderation::ReplyContext>, dl_moderation::ModPortError> {
        let Some(message_id) = reply_message_id else {
            return Ok(None);
        };
        let channel_id = reply_channel_id.unwrap_or(channel_id);
        let channel = ChannelId::new(channel_id);
        let message = match self
            .adapter
            .rest(|http| channel.message(http, MessageId::new(message_id)))
            .await
        {
            Ok(msg) => msg,
            Err(err) if is_message_not_found(&err) => return Ok(None),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht lesen", message_id, &classified);
                return Err(classified);
            }
        };
        let mut content = strip_mentions(&message.content);
        if content.is_empty() {
            content = if message.attachments.is_empty() {
                "[kein Text]".to_string()
            } else {
                "[Anhang]".to_string()
            };
        }
        Ok(Some(dl_moderation::ReplyContext {
            author: truncate_chars(&self.display_name_for_message(guild_id, &message), 60),
            content: truncate_chars(&content, 300),
        }))
    }
}

#[async_trait::async_trait]
impl dl_moderation::moderation_system::ModerationPort for ModGlue {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                tracing::info!(channel_id, message_id, "Nachricht war bereits gelöscht");
                Ok(())
            }
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Nachricht löschen", message_id, &classified);
                Err(classified)
            }
        }
    }

    async fn send_moderation_notice(
        &self,
        channel_id: u64,
        user_id: u64,
        text: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert(
            "content".into(),
            Value::String(format!("<@{user_id}> {text}")),
        );
        body.insert(
            "allowed_mentions".into(),
            json!({
                "parse": [],
                "users": [user_id.to_string()],
            }),
        );
        match self
            .adapter
            .rest(|http| http.send_message(ChannelId::new(channel_id), Vec::new(), &body))
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Moderationshinweis senden", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn mirror_evidence_images(
        &self,
        image_urls: &[String],
    ) -> Result<dl_moderation::moderation_system::MirroredEvidence, dl_moderation::ModPortError>
    {
        use dl_moderation::moderation_system::{MirroredEvidence, ModerationEvidenceFile};
        use dl_moderation::ModPortError;

        if image_urls.is_empty() {
            return Ok(MirroredEvidence::default());
        }
        let per_image_budget = env_duration_secs(
            "MODERATION_EVIDENCE_DOWNLOAD_TIMEOUT_SECS",
            MODERATION_EVIDENCE_DOWNLOAD_DEFAULT_SECS,
        );
        let total_budget = env_duration_secs(
            "MODERATION_EVIDENCE_TOTAL_TIMEOUT_SECS",
            MODERATION_EVIDENCE_TOTAL_DEFAULT_SECS,
        );
        static EVIDENCE_HTTP: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = EVIDENCE_HTTP
            .get_or_init(|| {
                reqwest::Client::builder()
                    .connect_timeout(per_image_budget)
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new())
            })
            .clone();
        let deadline = tokio::time::Instant::now() + total_budget;
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MODERATION_EVIDENCE_CONCURRENCY));
        let mut join_set = tokio::task::JoinSet::new();
        let requested_count = image_urls.len().min(MODERATION_EVIDENCE_IMAGE_LIMIT);
        for (index, url) in image_urls
            .iter()
            .take(MODERATION_EVIDENCE_IMAGE_LIMIT)
            .cloned()
            .enumerate()
        {
            let client = client.clone();
            let semaphore = semaphore.clone();
            join_set.spawn(async move {
                let permit = match tokio::time::timeout_at(deadline, semaphore.acquire_owned())
                    .await
                {
                    Ok(Ok(permit)) => permit,
                    Ok(Err(err)) => {
                        return Err((
                            url,
                            ModPortError::uncertain(short_error_text(&err.to_string())),
                        ));
                    }
                    Err(_) => {
                        return Err((
                            url,
                            ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                        ));
                    }
                };
                let _guard = permit;
                let now = tokio::time::Instant::now();
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    return Err((
                        url,
                        ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                    ));
                }
                let budget = remaining.min(per_image_budget);
                let fetched = timeout(budget, async {
                    let mut response = client.get(&url).send().await.map_err(|err| {
                        ModPortError::uncertain(short_error_text(&err.to_string()))
                    })?;
                    if !response.status().is_success() {
                        let status = response.status().as_u16();
                        let detail = format!("HTTP {status}");
                        return Err(if status == 404 {
                            ModPortError::not_found(detail)
                        } else if status == 429 {
                            ModPortError::rate_limited(detail)
                        } else if (400..500).contains(&status) {
                            ModPortError::refused(detail)
                        } else {
                            ModPortError::uncertain(detail)
                        });
                    }
                    let content_type = response
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    if response
                        .content_length()
                        .is_some_and(|size| size > MODERATION_EVIDENCE_IMAGE_MAX_BYTES as u64)
                    {
                        return Err(ModPortError::refused(
                            "Beweisbild überschreitet Maximalgröße",
                        ));
                    }
                    let mut data = Vec::new();
                    while let Some(chunk) = response.chunk().await.map_err(|err| {
                        ModPortError::uncertain(short_error_text(&err.to_string()))
                    })? {
                        if data.len() + chunk.len() > MODERATION_EVIDENCE_IMAGE_MAX_BYTES {
                            return Err(ModPortError::refused(
                                "Beweisbild überschreitet Maximalgröße",
                            ));
                        }
                        data.extend_from_slice(&chunk);
                    }
                    Ok((content_type, data))
                })
                .await;
                match fetched {
                    Ok(Ok((content_type, data))) => Ok((index, url, content_type, data)),
                    Ok(Err(err)) => Err((url, err)),
                    Err(_) => Err((
                        url,
                        ModPortError::uncertain("Zeitlimit für Beweisbild-Download erreicht"),
                    )),
                }
            });
        }
        let mut collected = Vec::new();
        let mut failed_count = 0usize;
        let mut last_error = None;
        while let Ok(Some(joined)) = tokio::time::timeout_at(deadline, join_set.join_next()).await {
            match joined {
                Ok(Ok(item)) => collected.push(item),
                Ok(Err((url, err))) => {
                    tracing::warn!(%err, %url, "Beweisbild konnte nicht geladen werden");
                    failed_count += 1;
                    last_error = Some(err);
                }
                Err(err) => {
                    tracing::warn!(%err, "Beweisbild-Download-Task abgebrochen");
                    failed_count += 1;
                    last_error = Some(ModPortError::uncertain(short_error_text(&err.to_string())));
                }
            }
        }
        let remaining_aborted = requested_count.saturating_sub(collected.len() + failed_count);
        if remaining_aborted > 0 {
            failed_count += remaining_aborted;
            tracing::warn!(
                remaining_aborted,
                "Beweisbild-Download überschritt das Gesamtzeitlimit"
            );
            last_error.get_or_insert_with(|| {
                ModPortError::uncertain("Gesamtzeitlimit für Beweisbild-Download erreicht")
            });
        }
        join_set.abort_all();
        if collected.is_empty() && failed_count > 0 {
            return Err(last_error.unwrap_or_else(|| {
                ModPortError::uncertain("Beweisbilder konnten nicht geladen werden")
            }));
        }
        collected.sort_by_key(|(index, _, _, _)| *index);
        let files = collected
            .into_iter()
            .enumerate()
            .map(
                |(file_idx, (_, url, content_type, data))| ModerationEvidenceFile {
                    filename: moderation_evidence_filename(file_idx, &content_type, &url),
                    data,
                    source_url: url,
                },
            )
            .collect();
        Ok(MirroredEvidence {
            files,
            failed_count,
        })
    }

    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let until = chrono::Utc::now() + chrono::Duration::minutes(minutes);
        let body = json!({ "communication_disabled_until": until.to_rfc3339() });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some(reason),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Timeout setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.ban_user(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    1,
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Bann setzen", user_id, &classified);
                Err(classified)
            }
        }
    }

    async fn send_takeover_dm(
        &self,
        user_id: u64,
        text: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Moderation, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_dm_error(&err);
                tracing::warn!(%classified, user_id, "Takeover-DM nicht zugestellt");
                Err(classified)
            }
        }
    }

    async fn untimeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        let body = json!({ "communication_disabled_until": null });
        match self
            .adapter
            .rest(|http| {
                http.edit_member(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    &body,
                    Some(reason),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                if classified.is_not_found() {
                    tracing::info!(
                        %classified,
                        user_id,
                        "Mitglied bei Timeout-Aufhebung nicht mehr auf dem Server"
                    );
                } else {
                    log_discord_error("Timeout aufheben", user_id, &classified);
                }
                Err(classified)
            }
        }
    }

    async fn unban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), dl_moderation::ModPortError> {
        match self
            .adapter
            .rest(|http| {
                http.remove_ban(GuildId::new(guild_id), UserId::new(user_id), Some(reason))
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                if classified.is_not_found() {
                    tracing::info!(
                        %classified,
                        user_id,
                        "Bann war bei Discord bereits nicht mehr vorhanden"
                    );
                } else {
                    log_discord_error("Bann aufheben", user_id, &classified);
                }
                Err(classified)
            }
        }
    }

    async fn post_moderation_case(
        &self,
        channel_id: u64,
        embed: Value,
        components: Value,
        files: Vec<dl_moderation::moderation_system::ModerationEvidenceFile>,
    ) -> Result<u64, dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        let attachments = files
            .into_iter()
            .map(|file| CreateAttachment::bytes(file.data, file.filename))
            .collect::<Vec<_>>();
        let result = if attachments.is_empty() {
            self.adapter
                .rest(|http| http.send_message(ChannelId::new(channel_id), attachments, &body))
                .await
        } else {
            self.adapter
                .rest_upload(|http| {
                    http.send_message(ChannelId::new(channel_id), attachments, &body)
                })
                .await
        };
        match result {
            Ok(message) => Ok(message.id.get()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                tracing::warn!(%classified, channel_id, "Moderationsfall-Karte konnte nicht gesendet werden");
                Err(classified)
            }
        }
    }

    async fn update_case_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), dl_moderation::ModPortError> {
        let mut body = serde_json::Map::new();
        body.insert("components".into(), components);
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => {
                let classified = classify_discord_error(&err);
                log_discord_error("Fallkarte aktualisieren", message_id, &classified);
                Err(classified)
            }
        }
    }
}

fn moderation_evidence_filename(index: usize, content_type: &str, url: &str) -> String {
    let ext = if content_type.contains("png") {
        "png"
    } else if content_type.contains("gif") {
        "gif"
    } else if content_type.contains("webp") {
        "webp"
    } else if content_type.contains("avif") {
        "avif"
    } else {
        url.rsplit('?')
            .next()
            .and_then(|clean| clean.rsplit('.').next())
            .filter(|ext| matches!(*ext, "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif"))
            .unwrap_or("jpg")
    };
    format!("moderation-evidence-{}.{}", index + 1, ext)
}

impl ModGlue {
    fn display_name_for_message(&self, guild_id: u64, message: &Message) -> String {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|guild| {
                guild
                    .members
                    .get(&message.author.id)
                    .map(|member| member.display_name().to_string())
            })
            .unwrap_or_else(|| message.author.name.to_string())
    }
}

/// Review-Buttons: aimod:accept|ban|deny:{case_id} (Mod-Guard via Rechte).
/// `deny` öffnet ein Modal (Pflicht-Grund) → Submit kommt als
/// `aimod:denysubmit:{case_id}` über dieselbe Prefix-Route zurück.
#[async_trait::async_trait]
trait AimodReviewActions: Send + Sync {
    async fn accept_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn ban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn deny_case(
        &self,
        case_id: &str,
        mod_id: u64,
        reason: &str,
    ) -> dl_moderation::ReviewOutcome;
    async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
    async fn unban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome;
}

#[async_trait::async_trait]
impl AimodReviewActions for dl_moderation::ModerationSystem {
    async fn accept_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.accept_case(case_id, mod_id).await
    }

    async fn ban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.ban_case(case_id, mod_id).await
    }

    async fn deny_case(
        &self,
        case_id: &str,
        mod_id: u64,
        reason: &str,
    ) -> dl_moderation::ReviewOutcome {
        self.deny_case(case_id, mod_id, reason).await
    }

    async fn untimeout_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.untimeout_case(case_id, mod_id).await
    }

    async fn unban_case(&self, case_id: &str, mod_id: u64) -> dl_moderation::ReviewOutcome {
        self.unban_case(case_id, mod_id).await
    }
}

pub const MSG_AIMOD_NOT_CONFIGURED: &str =
    "Die KI-Moderation ist gerade nicht eingerichtet. Es wurde nichts geändert. Bitte melde das einem Admin.";

pub struct ReviewHandler {
    moderator: Option<Arc<dyn AimodReviewActions>>,
}

impl ReviewHandler {
    pub fn new(moderator: Option<Arc<dl_moderation::ModerationSystem>>) -> Self {
        Self {
            moderator: moderator.map(|m| m as Arc<dyn AimodReviewActions>),
        }
    }

    #[cfg(test)]
    fn with_actions(moderator: Arc<dyn AimodReviewActions>) -> Self {
        Self {
            moderator: Some(moderator),
        }
    }

    fn outcome_reply(outcome: dl_moderation::ReviewOutcome) -> BridgeReply {
        use dl_moderation::ReviewOutcome;
        match outcome {
            ReviewOutcome::NotFound => BridgeReply::ephemeral_text("Fall nicht gefunden."),
            ReviewOutcome::LoadFailed => BridgeReply::ephemeral_text(
                "Der Fall konnte gerade nicht geladen werden. Bitte versuch es gleich noch einmal.",
            ),
            ReviewOutcome::AlreadyHandled => {
                BridgeReply::ephemeral_text("Dieser Fall wurde bereits bearbeitet.")
            }
            ReviewOutcome::Done(text) => BridgeReply::ephemeral_text(text),
        }
    }
}

pub fn register_aimod(
    router: &mut dl_discord::InteractionRouter,
    moderator: Option<Arc<dl_moderation::ModerationSystem>>,
) {
    router.on_prefix("aimod:", Arc::new(ReviewHandler::new(moderator)));
}

#[async_trait::async_trait]
impl InteractionHandler for ReviewHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let rest = interaction
            .custom_id
            .strip_prefix("aimod:")
            .unwrap_or_default();
        let Some((action, case_id)) = rest.split_once(':') else {
            return BridgeReply::ephemeral_text("Unbekannte Aktion.");
        };
        let authorized = match action {
            "accept" | "deny" | "denysubmit" | "untimeout" => {
                interaction.author_can_moderate_members
            }
            "ban" | "unban" => interaction.author_can_ban_members,
            _ => return BridgeReply::ephemeral_text("Unbekannte Aktion."),
        };
        if !authorized {
            return BridgeReply::ephemeral_text("Dir fehlt die Berechtigung für diese Aktion.");
        }
        let Some(moderator) = &self.moderator else {
            tracing::error!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "not_configured",
                "AI-Moderation-Klick ohne konfigurierten Moderator"
            );
            return BridgeReply::ephemeral_text(MSG_AIMOD_NOT_CONFIGURED);
        };
        match action {
            "accept" => {
                let outcome = moderator.accept_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "ban" => {
                let outcome = moderator.ban_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "deny" => BridgeReply {
                modal: Some(dl_discord::ModalSpec {
                    custom_id: format!("aimod:denysubmit:{case_id}"),
                    title: "Fall verwerfen".to_string(),
                    fields: vec![dl_discord::ModalField {
                        custom_id: "reason".to_string(),
                        label: "Grund".to_string(),
                        placeholder: "Warum ist das kein Verstoß?".to_string(),
                        value: None,
                        required: true,
                        min_length: 4,
                        max_length: 500,
                        paragraph: true,
                    }],
                }),
                ..BridgeReply::default()
            },
            "denysubmit" => {
                let reason = interaction
                    .options
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let outcome = moderator
                    .deny_case(case_id, interaction.user_id, &reason)
                    .await;
                Self::outcome_reply(outcome)
            }
            "untimeout" => {
                let outcome = moderator.untimeout_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            "unban" => {
                let outcome = moderator.unban_case(case_id, interaction.user_id).await;
                Self::outcome_reply(outcome)
            }
            _ => BridgeReply::ephemeral_text("Unbekannte Aktion."),
        }
    }
}

// ── Moderation-Hilfen ──────────────────────────────────────────────────────

fn normalize_text(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_discord_mention(candidate: &str) -> bool {
    let Some(first) = candidate.chars().next() else {
        return false;
    };
    if first != '@' && first != '#' {
        return false;
    }
    let rest = &candidate[first.len_utf8()..];
    let rest = rest
        .strip_prefix('!')
        .or_else(|| rest.strip_prefix('&'))
        .unwrap_or(rest);
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

fn strip_mentions(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('>') else {
            out.push_str(&rest[open..]);
            return normalize_text(&out);
        };
        let candidate = &after_open[..close];
        if !is_discord_mention(candidate) {
            out.push('<');
            out.push_str(candidate);
            out.push('>');
        }
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    normalize_text(&out)
}

fn category_label(category: &str) -> &'static str {
    match category {
        "nsfw_explicit" => "NSFW",
        "csam" => "CSAM",
        "raping" => "Raping",
        "epstein_child" => "Epstein/Child",
        "racism" => "Racism",
        "harassment" => "Harassment",
        "hate_speech" => "Hate Speech",
        "ragebait_ok" => "Ragebait OK",
        "game_related_ok" => "Game Related OK",
        "scam" => "Scam",
        "persistent_ragebait" => "Persistent Ragebait",
        _ => "Other",
    }
}

fn case_jump_url(guild_id: u64, channel_id: u64, message_id: u64) -> String {
    format!("https://discord.com/channels/{guild_id}/{channel_id}/{message_id}")
}

fn safe_message_text(value: &str, limit: usize) -> String {
    let text = value.trim();
    if text.is_empty() {
        return "[kein Text]".to_string();
    }
    truncate_chars(text, limit)
}

fn embed_fields_mut(embed: &mut Value) -> Option<&mut Vec<Value>> {
    let object = embed.as_object_mut()?;
    object
        .entry("fields")
        .or_insert_with(|| json!([]))
        .as_array_mut()
}

fn push_embed_field(embed: &mut Value, name: &str, value: String, inline: bool) {
    if value.is_empty() {
        return;
    }
    let Some(fields) = embed_fields_mut(embed) else {
        return;
    };
    fields.push(json!({
        "name": name,
        "value": truncate_chars(&value, DISCORD_FIELD_LIMIT),
        "inline": inline,
    }));
}

fn case_attachment_is_image(attachment: &dl_moderation::store::CaseAttachment) -> bool {
    attachment.content_type.to_lowercase().starts_with("image/")
        || CASE_IMAGE_ATTACHMENT_EXTENSIONS
            .iter()
            .any(|ext| attachment.filename.to_lowercase().ends_with(ext))
}

fn apply_case_attachment_rendering(
    embed: &mut Value,
    attachments: &[dl_moderation::store::CaseAttachment],
) {
    if attachments.is_empty() {
        return;
    }
    let image_urls: Vec<&str> = attachments
        .iter()
        .filter(|attachment| case_attachment_is_image(attachment))
        .map(|attachment| attachment.url.as_str())
        .collect();
    let other_urls: Vec<String> = attachments
        .iter()
        .filter(|attachment| !case_attachment_is_image(attachment))
        .map(|attachment| {
            let filename = if attachment.filename.trim().is_empty() {
                "attachment"
            } else {
                attachment.filename.as_str()
            };
            format!("[{}]({})", truncate_chars(filename, 80), attachment.url)
        })
        .collect();

    if let Some(first_image) = image_urls.first() {
        if let Some(object) = embed.as_object_mut() {
            object.insert("image".into(), json!({ "url": first_image }));
        }
    }
    if image_urls.len() > 1 {
        push_embed_field(embed, "Weitere Bilder", image_urls[1..].join("\n"), false);
    }
    if !other_urls.is_empty() {
        push_embed_field(embed, "Attachments", other_urls.join("\n"), false);
    }
}

fn build_case_log_embed(
    case: &dl_moderation::store::CaseDraft,
    case_id: &str,
    action: &str,
) -> Value {
    let title = match action {
        "auto_delete" => format!(
            "🚨 Auto-Delete: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "auto_delete_failed" => format!(
            "⚠️ Auto-Delete fehlgeschlagen: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "proposed" => format!(
            "📝 Vorschlag: {} ({:.2})",
            category_label(&case.category),
            case.confidence
        ),
        "ragebait_escalated" => "📝 Ragebait eskaliert".to_string(),
        other => format!("📝 KI-Moderation: {other}"),
    };
    let color = match action {
        "auto_delete" => 0xE74C3C,
        "auto_delete_failed" => 0x992D22,
        "proposed" | "ragebait_escalated" => 0xE67E22,
        _ => 0x5865F2,
    };
    let mut embed = json!({
        "title": title,
        "color": color,
        "fields": [
            { "name": "Author", "value": format!("<@{}> (`{}`)", case.user_id, case.user_tag), "inline": false },
            { "name": "Channel", "value": format!("<#{}> | [Jump]({})", case.channel_id, case_jump_url(case.guild_id, case.channel_id, case.message_id)), "inline": false },
            { "name": "Kategorie", "value": category_label(&case.category), "inline": true },
            { "name": "Confidence", "value": format!("{:.2}", case.confidence), "inline": true },
            { "name": "AI-Reason", "value": truncate_chars(&case.reason, DISCORD_FIELD_LIMIT), "inline": false },
            { "name": "Aktion", "value": action, "inline": true },
            { "name": "Case-ID", "value": case_id, "inline": true }
        ]
    });
    if case.escalated_with_context {
        push_embed_field(
            &mut embed,
            "Detail",
            "context_escalation".to_string(),
            false,
        );
    }
    embed
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    value.chars().take(limit).collect()
}

#[derive(Debug, Clone)]
struct InviteCacheEntry {
    guild_id: u64,
    expires_at: i64,
    last_seen_at: i64,
}

struct BehaviorInviteResolver {
    our_guild_id: u64,
    fallback_codes: HashSet<String>,
    allowlist: RwLock<HashSet<String>>,
    cache: Mutex<HashMap<String, InviteCacheEntry>>,
}

impl BehaviorInviteResolver {
    fn new(our_guild_id: u64, fallback_codes: Vec<String>) -> Self {
        let fallback_codes: HashSet<String> = fallback_codes.into_iter().collect();
        Self {
            our_guild_id,
            allowlist: RwLock::new(fallback_codes.clone()),
            fallback_codes,
            cache: Mutex::new(HashMap::new()),
        }
    }

    async fn refresh_allowlist(&self, adapter: &DiscordAdapter) {
        let mut next = self.fallback_codes.clone();
        match adapter
            .rest(|http| http.get_guild_invites(GuildId::new(self.our_guild_id)))
            .await
        {
            Ok(invites) => {
                for invite in invites {
                    next.insert(invite.code);
                }
            }
            Err(err) => {
                tracing::warn!(%err, guild_id = self.our_guild_id, "BehaviorDetector: eigene Invites nicht abrufbar");
            }
        }
        match adapter
            .rest(|http| http.get_guild_vanity_url(GuildId::new(self.our_guild_id)))
            .await
        {
            Ok(code) if !code.trim().is_empty() => {
                next.insert(code.trim().to_string());
            }
            Ok(_) => {}
            Err(err) => {
                tracing::debug!(%err, guild_id = self.our_guild_id, "BehaviorDetector: Vanity-Invite nicht abrufbar");
            }
        }
        *self.allowlist.write().await = next;
    }

    async fn cached_guild_id(&self, code: &str, now: i64) -> Option<u64> {
        let mut cache = self.cache.lock().await;
        prune_invite_cache(&mut cache, now);
        let entry = cache.get_mut(code).filter(|entry| entry.expires_at > now)?;
        entry.last_seen_at = now;
        Some(entry.guild_id)
    }

    async fn remember_resolve_result(&self, code: &str, guild_id: Option<u64>, now: i64) {
        let Some(guild_id) = guild_id else {
            return;
        };
        let mut cache = self.cache.lock().await;
        prune_invite_cache(&mut cache, now);
        cache.insert(
            code.to_string(),
            InviteCacheEntry {
                guild_id,
                expires_at: now + INVITE_CACHE_TTL_SECONDS,
                last_seen_at: now,
            },
        );
        prune_invite_cache(&mut cache, now);
    }

    async fn resolve(&self, adapter: &DiscordAdapter, code: &str) -> Option<u64> {
        let code = code.trim();
        if code.is_empty() {
            return None;
        }
        if self.allowlist.read().await.contains(code) {
            return Some(self.our_guild_id);
        }

        let now = chrono::Utc::now().timestamp();
        if let Some(guild_id) = self.cached_guild_id(code, now).await {
            return Some(guild_id);
        }

        let guild_id = match adapter
            .rest(|http| http.get_invite(code, false, false, None))
            .await
        {
            Ok(invite) => invite.guild.map(|guild| guild.id.get()),
            Err(err) => {
                tracing::debug!(%err, %code, "BehaviorDetector: Invite nicht aufloesbar");
                None
            }
        };
        if guild_id == Some(self.our_guild_id) {
            self.allowlist.write().await.insert(code.to_string());
        }
        self.remember_resolve_result(code, guild_id, now).await;
        guild_id
    }
}

fn prune_invite_cache(cache: &mut HashMap<String, InviteCacheEntry>, now: i64) {
    cache.retain(|_, entry| entry.expires_at > now);
    while cache.len() > INVITE_CACHE_MAX_ENTRIES {
        let Some(victim) = cache
            .iter()
            .min_by_key(|(code, entry)| (entry.last_seen_at, entry.expires_at, (*code).clone()))
            .map(|(code, _)| code.clone())
        else {
            break;
        };
        cache.remove(&victim);
    }
}

fn looks_like_invite_code(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

pub fn parse_invite_allowlist_fallback(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in raw.split([',', ';', '\n', '\r', '\t', ' ']) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let extracted = dl_moderation::behavior_detector::extract_invite_codes(token);
        if extracted.is_empty() && looks_like_invite_code(token) {
            if seen.insert(token.to_string()) {
                out.push(token.to_string());
            }
            continue;
        }
        for code in extracted {
            if seen.insert(code.clone()) {
                out.push(code);
            }
        }
    }
    out
}

pub struct BehaviorDetectorGlue {
    pub adapter: Arc<DiscordAdapter>,
    invite_resolver: Arc<BehaviorInviteResolver>,
}

impl BehaviorDetectorGlue {
    pub fn new(
        adapter: Arc<DiscordAdapter>,
        our_guild_id: u64,
        fallback_codes: Vec<String>,
    ) -> Self {
        Self {
            adapter,
            invite_resolver: Arc::new(BehaviorInviteResolver::new(our_guild_id, fallback_codes)),
        }
    }

    pub async fn refresh_invite_allowlist(&self) {
        self.invite_resolver
            .refresh_allowlist(self.adapter.as_ref())
            .await;
    }
}

#[async_trait::async_trait]
impl dl_moderation::behavior_detector::BehaviorDetectorPort for BehaviorDetectorGlue {
    async fn resolve_invite_guild(&self, code: &str) -> Option<u64> {
        self.invite_resolver
            .resolve(self.adapter.as_ref(), code)
            .await
    }
}

// ── Coaching-Plattform-Anbindung ───────────────────────────────────────────

pub struct CoachingGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub guild_id: u64,
    pub recipients: crate::coaching_seam::RecipientPolicy,
}

fn coach_member_tuple(member: &serenity::all::Member) -> (u64, String, String, String) {
    let avatar = member
        .user
        .avatar_url()
        .unwrap_or_else(|| member.user.default_avatar_url());
    let avatar = if avatar.contains('?') {
        format!("{avatar}&size=256")
    } else {
        format!("{avatar}?size=256")
    };
    (
        member.user.id.get(),
        member.user.name.to_string(),
        member.display_name().to_string(),
        avatar,
    )
}

#[async_trait::async_trait]
impl dl_community::coaching::CoachingPort for CoachingGlue {
    async fn coach_members(&self, role_id: u64) -> Vec<(u64, String, String, String)> {
        let Some(guild) = self.adapter.cache().guild(GuildId::new(self.guild_id)) else {
            return Vec::new();
        };
        let role = serenity::all::RoleId::new(role_id);
        guild
            .members
            .values()
            .filter(|member| member.roles.contains(&role))
            .map(coach_member_tuple)
            .collect()
    }

    async fn coach_members_fetch_fallback(
        &self,
        role_id: u64,
    ) -> Vec<(u64, String, String, String)> {
        let role = serenity::all::RoleId::new(role_id);
        let guild_id = GuildId::new(self.guild_id);
        let mut after = None;
        let mut coaches = Vec::new();
        loop {
            let page = match self
                .adapter
                .rest(|http| http.get_guild_members(guild_id, Some(1000), after))
                .await
            {
                Ok(page) => page,
                Err(err) => {
                    tracing::warn!(%err, guild_id = self.guild_id, "Coach-Member-Fetch-Fallback fehlgeschlagen");
                    return Vec::new();
                }
            };
            if page.is_empty() {
                break;
            }
            let next = page.last().map(|member| member.user.id.get());
            if next <= after {
                tracing::warn!(
                    guild_id = self.guild_id,
                    "Coach-Member-Fetch-Fallback: Cursor bleibt stehen"
                );
                return Vec::new();
            }
            after = next;
            coaches.extend(
                page.iter()
                    .filter(|member| member.roles.contains(&role))
                    .map(coach_member_tuple),
            );
            if page.len() < 1000 {
                break;
            }
        }
        coaches
    }

    async fn send_dm(
        &self,
        user_id: u64,
        text: String,
    ) -> Result<dl_community::coaching::CoachingDmOutcome, String> {
        use dl_community::coaching::CoachingDmOutcome;
        if !self.recipients.dm_allowed(user_id) {
            tracing::warn!(
                user_id,
                "Coaching-Benachrichtigung verworfen: Empfänger nicht freigegeben"
            );
            return Ok(CoachingDmOutcome::Blocked);
        }
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Proactive("coaching_notification"), &body)
            .await
        {
            Ok(_) => Ok(CoachingDmOutcome::Sent),
            Err(DmError::OptedOut) => Ok(CoachingDmOutcome::Blocked),
            Err(err) if err.discord().is_some_and(is_discord_cannot_send_messages) => {
                Ok(CoachingDmOutcome::Blocked)
            }
            Err(err) => match err.failure_kind() {
                DmFailureKind::Unclear => Ok(CoachingDmOutcome::Uncertain(err.to_string())),
                DmFailureKind::NotSent => Err(err.to_string()),
            },
        }
    }
}

// ── Website-Invite-Anbindung ───────────────────────────────────────────────

fn is_message_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10008
    )
}

fn is_channel_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10003
    )
}

fn is_member_or_role_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404
                || matches!(response.error.code, 10007 | 10011)
    )
}

pub struct InviteGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::invites::InvitePort for InviteGlue {
    async fn guild_invite_codes(&self, guild_id: u64) -> Result<Vec<String>, String> {
        self.adapter
            .rest(|http| http.get_guild_invites(GuildId::new(guild_id)))
            .await
            .map(|invites| invites.into_iter().map(|i| i.code).collect())
            .map_err(|err| err.to_string())
    }

    async fn create_permanent_invite(
        &self,
        channel_id: u64,
        reason: &str,
    ) -> Result<String, String> {
        let body = json!({ "max_age": 0, "max_uses": 0, "unique": true });
        self.adapter
            .http
            .create_invite(ChannelId::new(channel_id), &body, Some(reason))
            .await
            .map(|invite| invite.code)
            .map_err(|e| e.to_string())
    }
}

// ── Leave-Survey-Anbindung ─────────────────────────────────────────────────

pub struct SurveyGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn is_discord_cannot_send_messages(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) if resp.error.code == 50007
    )
}

fn classify_survey_dm_error(
    user_id: u64,
    err: DmError,
) -> dl_community::leave_survey::SurveyDmDelivery {
    use dl_community::leave_survey::SurveyDmDelivery;
    let kind = err.failure_kind();
    match err {
        DmError::OptedOut => SurveyDmDelivery::Blocked,
        DmError::GateUnavailable(msg) => SurveyDmDelivery::Failed(msg),
        DmError::Discord { ref source, .. } if is_discord_cannot_send_messages(source) => {
            SurveyDmDelivery::Blocked
        }
        other => {
            let error = other.to_string();
            match kind {
                DmFailureKind::Unclear => {
                    tracing::warn!(user_id, %error, "Leave-Survey-DM-Zustellung unklar");
                    SurveyDmDelivery::Uncertain(error)
                }
                DmFailureKind::NotSent => {
                    tracing::warn!(user_id, %error, "Leave-Survey-DM fehlgeschlagen");
                    SurveyDmDelivery::Failed(error)
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl dl_community::leave_survey::SurveyPort for SurveyGlue {
    async fn send_survey_dm(
        &self,
        user_id: u64,
        embed: serde_json::Value,
        components: serde_json::Value,
    ) -> dl_community::leave_survey::SurveyDmDelivery {
        use dl_community::leave_survey::SurveyDmDelivery;

        let channel = match self
            .adapter
            .open_dm_channel(user_id, DmIntent::Proactive("leave_survey"))
            .await
        {
            Ok(channel) => channel,
            Err(err) => return classify_survey_dm_error(user_id, err),
        };
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        attach_optout_button(&mut body);
        let _claim = match self
            .adapter
            .claim_dm_dispatch(user_id, DmIntent::Proactive("leave_survey"))
            .await
        {
            Ok(claim) => claim,
            Err(err) => return classify_survey_dm_error(user_id, err),
        };
        match self
            .adapter
            .send_raw_bounded_typed(channel.get(), &body)
            .await
        {
            Ok(_) => SurveyDmDelivery::Sent,
            Err(err) => classify_survey_dm_error(user_id, DmError::send_message(*err)),
        }
    }

    async fn post_log(&self, text: String) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        self.adapter
            .send_raw_bounded(dl_community::leave_survey::LOGS_CHANNEL_ID, &body)
            .await
            .map(|_| ())
    }

    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String> {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))?
            .members
            .get(&UserId::new(user_id))
            .map(|m| m.display_name().to_string())
    }
}

// ── FAQ-Chat-Anbindung ─────────────────────────────────────────────────────

fn faq_message_body(content: &str, components: Option<serde_json::Value>) -> Map<String, Value> {
    let rows = match components {
        Some(Value::Array(rows)) => rows,
        Some(row) => vec![row],
        None => Vec::new(),
    };
    brain_v2_body(&[content.to_owned()], rows)
}

pub struct FaqGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
}

#[async_trait::async_trait]
impl dl_community::faq::FaqPort for FaqGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool {
        author_is_admin(&self.adapter, guild_id, user_id)
    }

    async fn create_faq_channel(
        &self,
        guild_id: u64,
        user_id: u64,
        channel_name: &str,
    ) -> Result<u64, String> {
        let bot_id = self.adapter.cache().current_user().id.get();
        // VIEW=1024, SEND=2048, HISTORY=65536, MANAGE_CHANNELS=16
        let body = json!({
            "name": channel_name,
            "type": 0,
            "parent_id": dl_community::faq::FAQ_CATEGORY_ID.to_string(),
            "permission_overwrites": [
                { "id": guild_id.to_string(), "type": 0, "deny": "1024" },
                { "id": user_id.to_string(), "type": 1, "allow": "68608" },
                { "id": bot_id.to_string(), "type": 1, "allow": "68624" },
            ],
        });
        let Some(body) = body.as_object() else {
            return Err("invalid faq channel body".to_string());
        };
        self.adapter
            .rest(|http| http.create_channel(GuildId::new(guild_id), body, Some("FAQ Chat")))
            .await
            .map(|c| c.id.get())
            .map_err(|e| e.to_string())
    }

    async fn send_message(
        &self,
        channel_id: u64,
        content: &str,
        components: Option<serde_json::Value>,
    ) -> Result<u64, String> {
        let body = faq_message_body(content, components);
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn channel_category(&self, guild_id: u64, channel_id: u64) -> Option<u64> {
        cached_channel_place(&self.adapter, guild_id, channel_id)
            .filter(|place| place.thread_parent.is_none())
            .and_then(|place| place.category)
    }

    async fn private_faq_channel_owned_by_user(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
    ) -> bool {
        if guild_id == 0 {
            return false;
        }
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return false;
        };
        let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
            return false;
        };
        let bot_id = self.adapter.cache().current_user().id.get();
        channel.parent_id == Some(ChannelId::new(dl_community::faq::FAQ_CATEGORY_ID))
            && !channel
                .topic
                .as_deref()
                .is_some_and(|topic| topic.starts_with(CONCIERGE_OWNER_TOPIC_PREFIX))
            && private_channel_overwrites_are_owner_only(
                guild_id,
                user_id,
                bot_id,
                &channel.permission_overwrites,
            )
    }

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

    async fn user_name(&self, user_id: u64) -> String {
        self.adapter
            .cache()
            .user(UserId::new(user_id))
            .map(|u| u.name.to_string())
            .unwrap_or_else(|| format!("user-{user_id}"))
    }

    async fn delete_channel(&self, channel_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_channel(
                    ChannelId::new(channel_id),
                    Some("FAQ-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_channel_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("FAQ-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn post_rich(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if is_message_not_found(&err) => Ok(false),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn delete_panel(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("FAQ: Duplikat-Panel aufräumen"),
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

// ── Voice-DM-Anbindung mit Concierge-Gedächtnis ───────────────────────────

async fn record_concierge_system_dm(
    store: &Option<dl_community::concierge::ConciergeStore>,
    guild_id: u64,
    user_id: u64,
    marker: &str,
) {
    if let Some(store) = store {
        if let Err(err) = store.record_system_dm(user_id, guild_id, marker).await {
            tracing::warn!(%err, user_id, "Concierge: System-DM-Marker konnte nicht gespeichert werden");
        }
    }
}

pub struct VoiceNudgeGlue {
    pub inner: dl_voice::glue::NudgeGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::nudge::NudgePort for VoiceNudgeGlue {
    async fn is_in_voice(&self, guild_id: u64, user_id: u64) -> bool {
        dl_voice::nudge::NudgePort::is_in_voice(&self.inner, guild_id, user_id).await
    }

    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
        dl_voice::nudge::NudgePort::member_role_ids(&self.inner, guild_id, user_id).await
    }

    async fn send_dm(
        &self,
        user_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<dl_voice::nudge::NudgeDmOutcome, String> {
        let outcome =
            dl_voice::nudge::NudgePort::send_dm(&self.inner, user_id, embeds, components).await?;
        if matches!(outcome, dl_voice::nudge::NudgeDmOutcome::Sent { .. }) {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::STEAM_NUDGE_MEMORY_MARKER,
            )
            .await;
        }
        Ok(outcome)
    }

    async fn send_log(&self, text: String) {
        dl_voice::nudge::NudgePort::send_log(&self.inner, text).await;
    }

    async fn fetch_steam_link_url(&self, user_id: u64) -> Option<String> {
        dl_voice::nudge::NudgePort::fetch_steam_link_url(&self.inner, user_id).await
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) {
        dl_voice::nudge::NudgePort::delete_message(&self.inner, channel_id, message_id).await;
    }

    async fn refresh_dm(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<bool, String> {
        dl_voice::nudge::NudgePort::refresh_dm(
            &self.inner,
            channel_id,
            message_id,
            embeds,
            components,
        )
        .await
    }
}

pub struct VoiceFeedbackGlue {
    pub inner: dl_voice::glue::FeedbackGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::feedback::FeedbackPort for VoiceFeedbackGlue {
    async fn send_feedback_dm(&self, user_id: u64, text: String) -> (String, Option<u64>) {
        let sent =
            dl_voice::feedback::FeedbackPort::send_feedback_dm(&self.inner, user_id, text).await;
        if sent.0 == "sent" {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::VOICE_FEEDBACK_MEMORY_MARKER,
            )
            .await;
        }
        sent
    }

    async fn forward_to_owner(&self, owner_id: u64, text: String) {
        dl_voice::feedback::FeedbackPort::forward_to_owner(&self.inner, owner_id, text).await;
    }

    async fn delete_feedback_prompt(&self, user_id: u64, message_id: u64) {
        dl_voice::feedback::FeedbackPort::delete_feedback_prompt(&self.inner, user_id, message_id)
            .await;
    }

    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String> {
        dl_voice::feedback::FeedbackPort::display_name(&self.inner, guild_id, user_id).await
    }
}

// ── Concierge-Onboarding-Anbindung ─────────────────────────────────────────

pub struct ConciergeGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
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

#[async_trait::async_trait]
impl dl_community::concierge::ConciergePort for ConciergeGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn send_channel_once(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<dl_community::concierge::ChannelDelivery, String> {
        use dl_community::concierge::ChannelDelivery;
        match self.adapter.send_raw_bounded_typed(channel_id, &body).await {
            Ok(_) => Ok(ChannelDelivery::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Concierge: Channel-Nachricht unklar zugestellt");
                        Ok(ChannelDelivery::Unclear)
                    }
                }
            }
        }
    }

    fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool {
        author_is_admin(&self.adapter, guild_id, user_id)
    }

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

    async fn send_dm_v2(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> dl_community::concierge::ConciergeDmDelivery {
        use dl_community::concierge::ConciergeDmDelivery;

        let channel = match self
            .adapter
            .open_dm_channel(user_id, DmIntent::Proactive("concierge"))
            .await
        {
            Ok(channel) => channel,
            Err(DmError::Discord { source, .. }) if is_discord_cannot_send_messages(&source) => {
                return ConciergeDmDelivery::CannotSend50007;
            }
            Err(DmError::OptedOut) => return ConciergeDmDelivery::OptedOut,
            Err(err) => return ConciergeDmDelivery::Failed(err.to_string()),
        };
        let mut body = body;
        attach_optout_button(&mut body);
        let _claim = match self
            .adapter
            .claim_dm_dispatch(user_id, DmIntent::Proactive("concierge"))
            .await
        {
            Ok(claim) => claim,
            Err(DmError::OptedOut) => return ConciergeDmDelivery::OptedOut,
            Err(_) => return ConciergeDmDelivery::Failed("DM suppression unavailable".into()),
        };
        match self
            .adapter
            .send_raw_bounded_typed(channel.get(), &body)
            .await
        {
            Ok(message_id) => ConciergeDmDelivery::Sent {
                channel_id: channel.get(),
                message_id,
            },
            Err(err) if is_discord_cannot_send_messages(&err) => {
                ConciergeDmDelivery::CannotSend50007
            }
            Err(err) => ConciergeDmDelivery::Failed(err.to_string()),
        }
    }

    async fn send_privacy_notice_dm(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> dl_community::concierge::ConciergeDmDelivery {
        use dl_community::concierge::ConciergeDmDelivery;

        match self
            .adapter
            .deliver_requested_reply_dm(user_id, &body)
            .await
        {
            Ok(delivery) => ConciergeDmDelivery::Sent {
                channel_id: delivery.channel_id,
                message_id: delivery.message_id,
            },
            Err(DmError::OptedOut) => ConciergeDmDelivery::OptedOut,
            Err(DmError::Discord { source, .. }) if is_discord_cannot_send_messages(&source) => {
                ConciergeDmDelivery::CannotSend50007
            }
            Err(err) => ConciergeDmDelivery::Failed(err.to_string()),
        }
    }

    async fn create_private_channel(
        &self,
        guild_id: u64,
        user_id: u64,
        extra_user_id: Option<u64>,
        category_id: u64,
        name: &str,
    ) -> Result<u64, String> {
        let bot_id = self.adapter.cache().current_user().id.get();
        let mut overwrites = vec![
            json!({ "id": guild_id.to_string(), "type": 0, "deny": "1024" }),
            json!({ "id": user_id.to_string(), "type": 1, "allow": "68608" }),
            json!({ "id": bot_id.to_string(), "type": 1, "allow": "68624" }),
        ];
        if let Some(extra_user_id) = extra_user_id.filter(|id| *id != user_id) {
            overwrites.insert(
                2,
                json!({ "id": extra_user_id.to_string(), "type": 1, "allow": "68608" }),
            );
        }
        let body = json!({
            "name": name,
            "type": 0,
            "parent_id": category_id.to_string(),
            "topic": if extra_user_id.is_none() {
                Some(format!("{CONCIERGE_OWNER_TOPIC_PREFIX}{user_id}"))
            } else {
                None
            },
            "permission_overwrites": overwrites,
        });
        let Some(body) = body.as_object() else {
            return Err("invalid channel body".to_string());
        };
        self.adapter
            .rest(|http| {
                http.create_channel(GuildId::new(guild_id), body, Some("Concierge Fallback"))
            })
            .await
            .map(|channel| channel.id.get())
            .map_err(|err| err.to_string())
    }

    async fn role_member_ids(&self, guild_id: u64, role_id: u64) -> Result<Vec<u64>, String> {
        let guild = GuildId::new(guild_id);
        let role = RoleId::new(role_id);
        if let Some(cached) = self.adapter.cache().guild(guild) {
            let ids = cached
                .members
                .values()
                .filter(|member| member.roles.contains(&role))
                .map(|member| member.user.id.get())
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                return Ok(ids);
            }
        }

        let mut after = None;
        let mut ids = Vec::new();
        loop {
            let page = self
                .adapter
                .rest(|http| http.get_guild_members(guild, Some(1000), after))
                .await
                .map_err(|err| err.to_string())?;
            if page.is_empty() {
                break;
            }
            let next = page.last().map(|member| member.user.id.get());
            if next <= after {
                return Err("Discord-Mitgliederliste bewegt sich nicht weiter".to_string());
            }
            after = next;
            let page_len = page.len();
            ids.extend(
                page.into_iter()
                    .filter(|member| member.roles.contains(&role))
                    .map(|member| member.user.id.get()),
            );
            if page_len < 1000 {
                break;
            }
        }
        Ok(ids)
    }

    async fn private_channel_owned_by_user(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
        category_id: u64,
    ) -> bool {
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return false;
        };
        let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
            return false;
        };
        let bot_id = self.adapter.cache().current_user().id.get();
        let expected_topic = format!("{CONCIERGE_OWNER_TOPIC_PREFIX}{user_id}");
        channel.parent_id == Some(ChannelId::new(category_id))
            && channel.topic.as_deref() == Some(expected_topic.as_str())
            && private_channel_overwrites_are_owner_only(
                guild_id,
                user_id,
                bot_id,
                &channel.permission_overwrites,
            )
    }

    async fn send_channel_v2(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn set_channel_read_only(
        &self,
        channel_id: u64,
        member_ids: &[u64],
    ) -> Result<(), String> {
        let channel = ChannelId::new(channel_id);
        for member_id in member_ids {
            self.adapter
                .rest(|http| {
                    channel.create_permission(
                        http,
                        serenity::all::PermissionOverwrite {
                            allow: Permissions::from_bits_truncate(1024 | 65536),
                            deny: Permissions::from_bits_truncate(2048 | (1 << 38)),
                            kind: PermissionOverwriteType::Member(UserId::new(*member_id)),
                        },
                    )
                })
                .await
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    async fn send_channel_text(&self, channel_id: u64, content: &str) -> Result<u64, String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn delete_channel(&self, channel_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_channel(
                    ChannelId::new(channel_id),
                    Some("Concierge-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_channel_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("Concierge-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn add_reaction(&self, channel_id: u64, message_id: u64, emoji: &str) {
        let reaction = ReactionType::Unicode(emoji.to_string());
        if let Err(err) = self
            .adapter
            .rest(|http| {
                http.create_reaction(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &reaction,
                )
            })
            .await
        {
            tracing::warn!(%err, channel_id, message_id, emoji, "Concierge-Reaktion fehlgeschlagen");
        }
    }

    async fn remove_reaction(&self, channel_id: u64, message_id: u64, emoji: &str) {
        let reaction = ReactionType::Unicode(emoji.to_string());
        match self
            .adapter
            .rest(|http| {
                http.delete_reaction_me(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &reaction,
                )
            })
            .await
        {
            Ok(()) => {}
            Err(err) if is_message_not_found(&err) => {}
            Err(err) => {
                tracing::warn!(%err, channel_id, message_id, emoji, "Concierge-Reaktion konnte nicht entfernt werden");
            }
        }
    }

    async fn send_typing(&self, channel_id: u64) {
        if let Err(err) = self
            .adapter
            .rest(|http| http.broadcast_typing(ChannelId::new(channel_id)))
            .await
        {
            tracing::debug!(%err, channel_id, "Concierge-Tippanzeige fehlgeschlagen");
        }
    }

    async fn reply_to_message(
        &self,
        channel_id: u64,
        message_id: u64,
        content: &str,
        allowed_role_id: Option<u64>,
    ) -> Result<u64, String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert(
            "message_reference".into(),
            json!({ "channel_id": channel_id.to_string(), "message_id": message_id.to_string() }),
        );
        body.insert(
            "allowed_mentions".into(),
            allowed_role_id.map_or_else(
                || json!({ "parse": [], "replied_user": false }),
                |role_id| {
                    json!({
                        "parse": [],
                        "roles": [role_id.to_string()],
                        "replied_user": false
                    })
                },
            ),
        );
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_channel_v2(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn pin_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.pin_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("Paten-Leitfaden"),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn pinned_message(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<Option<bool>, String> {
        match self
            .adapter
            .rest(|http| ChannelId::new(channel_id).message(http, MessageId::new(message_id)))
            .await
        {
            Ok(message) => Ok(Some(message.pinned)),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Ok(None)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn existing_pate_request_cards(
        &self,
    ) -> Result<Vec<dl_community::concierge::LegacyPateRequestMessage>, String> {
        fn collect_user_ids(value: &Value, user_ids: &mut HashSet<u64>) {
            match value {
                Value::Object(object) => {
                    if let Some(custom_id) = object.get("custom_id").and_then(Value::as_str) {
                        if let Some(raw_user_id) = custom_id.strip_prefix("concierge:pate:claim:") {
                            if let Ok(user_id) = raw_user_id.parse() {
                                user_ids.insert(user_id);
                            }
                        }
                    }
                    for child in object.values() {
                        collect_user_ids(child, user_ids);
                    }
                }
                Value::Array(array) => {
                    for child in array {
                        collect_user_ids(child, user_ids);
                    }
                }
                _ => {}
            }
        }

        let mut before = None;
        let mut requests = Vec::new();
        loop {
            let mut pagination = GetMessages::new().limit(100);
            if let Some(message_id) = before {
                pagination = pagination.before(MessageId::new(message_id));
            }
            let messages = self
                .adapter
                .rest(|http| {
                    ChannelId::new(dl_community::concierge::PATE_REQUEST_CHANNEL_ID)
                        .messages(http, pagination)
                })
                .await
                .map_err(|err| err.to_string())?;
            if messages.is_empty() {
                break;
            }
            for message in &messages {
                let components =
                    serde_json::to_value(&message.components).map_err(|err| err.to_string())?;
                let mut user_ids = HashSet::new();
                collect_user_ids(&components, &mut user_ids);
                let Some(created_at) =
                    chrono::DateTime::from_timestamp(message.timestamp.unix_timestamp(), 0)
                else {
                    continue;
                };
                for user_id in user_ids {
                    requests.push(dl_community::concierge::LegacyPateRequestMessage {
                        user_id,
                        message_id: message.id.get(),
                        created_at,
                    });
                }
            }
            let oldest = messages.iter().map(|message| message.id.get()).min();
            if oldest == before {
                return Err("Discord-Verlauf im Patenkanal bewegt sich nicht weiter".to_string());
            }
            before = oldest;
            if messages.len() < 100 {
                break;
            }
        }
        Ok(requests)
    }
}

// ── Anonymes-Feedback-Anbindung ────────────────────────────────────────────

pub struct FeedbackGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::feedback_hub::FeedbackPort for FeedbackGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn send_dm_text(&self, user_id: u64, text: String) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Internal, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if err.discord().is_some_and(is_discord_cannot_send_messages) => Ok(()),
            Err(err) => match err.failure_kind() {
                DmFailureKind::Unclear => {
                    tracing::warn!(%err, user_id, "Feedback-DM-Zustellung unklar");
                    Ok(())
                }
                DmFailureKind::NotSent => Err(err.to_string()),
            },
        }
    }

    async fn post_rich(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if is_message_not_found(&err) => Ok(false),
            Err(err) => Err(err.to_string()),
        }
    }
}

// ── Reaction-Roles-Anbindung ───────────────────────────────────────────────

pub struct ReactionRoleGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn reaction_role_port_err(err: serenity::Error) -> dl_community::reaction_roles::PortErr {
    dl_community::reaction_roles::PortErr::Discord(err.to_string())
}

fn reaction_role_dm_err(err: DmError) -> dl_community::reaction_roles::DmErr {
    let kind = err.failure_kind();
    let text = err.to_string();
    match (kind, err) {
        (DmFailureKind::Unclear, _) => dl_community::reaction_roles::DmErr::Uncertain(text),
        (DmFailureKind::NotSent, DmError::Discord { source, .. }) => {
            let permanent = matches!(
                source.as_ref(),
                serenity::Error::Http(HttpError::UnsuccessfulRequest(resp))
                    if resp.status_code.as_u16() == 403
                        || resp.status_code.as_u16() == 404
                        || matches!(resp.error.code, 50007 | 10013)
            );
            if permanent {
                dl_community::reaction_roles::DmErr::Permanent(text)
            } else {
                dl_community::reaction_roles::DmErr::Transient(text)
            }
        }
        (DmFailureKind::NotSent, _) => dl_community::reaction_roles::DmErr::Permanent(text),
    }
}

#[async_trait::async_trait]
impl dl_community::reaction_roles::ReactionRolePort for ReactionRoleGlue {
    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some("reaction-role:add"),
                )
            })
            .await
            .map_err(reaction_role_port_err)
    }

    async fn grant_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
            .map_err(reaction_role_port_err)
    }

    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        match self
            .adapter
            .rest(|http| {
                http.remove_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some("reaction-role:remove"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_member_or_role_not_found(&err) => Ok(()),
            Err(err) => Err(reaction_role_port_err(err)),
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        content: &str,
    ) -> Result<(), dl_community::reaction_roles::DmErr> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Reply, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => Err(reaction_role_dm_err(err)),
        }
    }

    async fn reaction_users(
        &self,
        channel_id: u64,
        message_id: u64,
        emoji: &ReactionType,
        after: Option<u64>,
    ) -> Result<Vec<dl_community::reaction_roles::ReactedUser>, dl_community::reaction_roles::PortErr>
    {
        let users = self
            .adapter
            .reaction_users(channel_id, message_id, emoji, after)
            .await
            .map_err(|err| reaction_role_port_err(*err))?;
        Ok(users
            .into_iter()
            .map(|user| dl_community::reaction_roles::ReactedUser {
                id: user.id,
                is_bot: user.is_bot,
            })
            .collect())
    }
}

pub struct ReactionRoleGatewayGlue {
    pub service: Arc<dl_community::reaction_roles::ReactionRoleService>,
}

#[async_trait::async_trait]
impl dl_discord::gateway::ReactionRoleGatewayPort for ReactionRoleGatewayGlue {
    async fn reaction_add(&self, event: dl_discord::gateway::ReactionRoleAddEvent) {
        if let Err(err) = self
            .service
            .handle_reaction_add_with_display_name(
                event.guild_id,
                event.message_id,
                event.user_id,
                event.display_name.as_deref(),
                &event.emoji,
                event.is_bot,
            )
            .await
        {
            tracing::warn!(
                %err,
                guild_id = event.guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.user_id,
                "Reaction-Role-Add fehlgeschlagen"
            );
        }
    }

    async fn reaction_remove(
        &self,
        guild_id: u64,
        channel_id: u64,
        message_id: u64,
        user_id: u64,
        emoji: ReactionType,
        is_bot: bool,
    ) {
        if let Err(err) = self
            .service
            .handle_reaction_remove(guild_id, channel_id, message_id, user_id, &emoji, is_bot)
            .await
        {
            tracing::warn!(
                %err,
                guild_id,
                channel_id,
                message_id,
                user_id,
                "Reaction-Role-Remove fehlgeschlagen"
            );
        }
    }
}

// ── LFG-Lobby-Finder-Anbindung ─────────────────────────────────────────────

pub struct LfgGlue {
    pub adapter: Arc<DiscordAdapter>,
}

const LFG_CATEGORIES: [(u64, &str); 4] = [
    (1289721245281292290, "Casual"),
    (1412804540994162789, "Ranked"),
    (1357422957017698478, "Street Brawl"),
    (1465839366634209361, "New Player"),
];
const LFG_STAGINGS: [u64; 3] = [
    1501089974093873232,
    1412804671432818890,
    1357422958544420944,
];
const JUICE_KAMMER_ID: u64 = 1493690350580138114;
const OFFTOPIC_NAME_SUBSTRING: &str = "off topic voice";
fn parse_subrank_role_name(role_name: &str) -> Option<(&'static Rank, i64)> {
    let mut parts = role_name.split_whitespace();
    let word = parts.next()?;
    let sub = parts
        .next()
        .and_then(|raw| raw.trim_end_matches('+').parse::<i64>().ok())
        .filter(|value| (1..=6).contains(value))?;
    if parts.next().is_some() {
        return None;
    }
    ranks::by_role_word(word).map(|rank| (rank, sub))
}

fn unverified_rank(role_id: u64, role_name: &str) -> Option<&'static Rank> {
    ranks::by_unverified_role(role_id).or_else(|| {
        let (prefix, rest) = role_name.trim().split_once(char::is_whitespace)?;
        prefix
            .eq_ignore_ascii_case("unverifiziert")
            .then(|| ranks::by_name(rest))
            .flatten()
    })
}

fn is_lfg_offtopic_channel(name: &str) -> bool {
    name.to_lowercase().contains(OFFTOPIC_NAME_SUBSTRING)
}

fn resolve_lane_label(
    channel_id: u64,
    name: &str,
    category_label: &str,
) -> dl_activity::lfg::LaneLabel {
    use dl_activity::lfg::LaneLabel;
    if channel_id == dl_voice::adaptive::NP_ANCHOR_CHANNEL_ID
        || name.starts_with(dl_voice::adaptive::NP_LANE_BASE_NAME)
    {
        return LaneLabel::NewPlayer;
    }
    match category_label {
        "Ranked" => LaneLabel::Ranked,
        "Street Brawl" => LaneLabel::StreetBrawl,
        "New Player" => LaneLabel::NewPlayer,
        _ => LaneLabel::Casual,
    }
}

fn visible_lfg_member_ids(members: &[(u64, bool)]) -> Vec<u64> {
    members
        .iter()
        .filter_map(|(user_id, is_bot)| (!*is_bot).then_some(*user_id))
        .collect()
}

fn rank_from_roles(roles: &[(u64, String)]) -> (String, i64, Option<i64>) {
    let best = roles
        .iter()
        .filter_map(|(role_id, name)| {
            parse_subrank_role_name(name)
                .or_else(|| unverified_rank(*role_id, name).map(|rank| (rank, 3)))
        })
        .max_by_key(|(rank, sub)| rank.tier * 10 + sub);
    match best {
        Some((rank, sub)) => (rank.name.to_string(), rank.tier, Some(sub)),
        None => ("Unbekannt".to_string(), 0, None),
    }
}

#[async_trait::async_trait]
impl dl_activity::lfg::LfgPort for LfgGlue {
    async fn scan_lanes(
        &self,
        guild_id: u64,
        co_player_ids: &[u64],
    ) -> Vec<dl_activity::lfg::LaneInfo> {
        use dl_activity::lfg::{LaneInfo, LaneLabel};
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return Vec::new();
        };
        let co_set: std::collections::HashSet<u64> = co_player_ids.iter().copied().collect();
        let mut lanes = Vec::new();
        for channel in guild.channels.values() {
            if channel.kind != serenity::all::ChannelType::Voice {
                continue;
            }
            if is_lfg_offtopic_channel(&channel.name) {
                continue;
            }
            let Some((category_id, label)) = channel.parent_id.and_then(|parent| {
                LFG_CATEGORIES
                    .iter()
                    .find(|(id, _)| *id == parent.get())
                    .copied()
            }) else {
                continue;
            };
            let label = resolve_lane_label(channel.id.get(), &channel.name, label);
            let voice_members: Vec<(u64, bool)> = guild
                .voice_states
                .iter()
                .filter(|(_, vs)| vs.channel_id == Some(channel.id))
                .filter_map(|(user_id, _)| {
                    guild
                        .members
                        .get(user_id)
                        .map(|member| (user_id.get(), member.user.bot))
                })
                .collect();
            let member_ids = visible_lfg_member_ids(&voice_members);
            let mut ranks: Vec<i64> = Vec::new();
            let mut co_names: Vec<String> = Vec::new();
            for user_id in &member_ids {
                if let Some(member) = guild.members.get(&UserId::new(*user_id)) {
                    let roles: Vec<(u64, String)> = member
                        .roles
                        .iter()
                        .filter_map(|rid| {
                            guild
                                .roles
                                .get(rid)
                                .map(|r| (rid.get(), r.name.to_string()))
                        })
                        .collect();
                    let (_, value, _) = rank_from_roles(&roles);
                    if value > 0 {
                        ranks.push(value);
                    }
                    if co_set.contains(user_id) {
                        co_names.push(member.display_name().to_string());
                    }
                }
            }
            let member_count = member_ids.len();
            let mut avg = if ranks.is_empty() {
                0.0
            } else {
                ranks.iter().sum::<i64>() as f64 / ranks.len() as f64
            };
            let avg_label = if channel.id.get() == JUICE_KAMMER_ID {
                avg = 11.0;
                "Eternus".to_string()
            } else if avg == 0.0 {
                "Leer".to_string()
            } else {
                let tier = (avg.round() as i64).clamp(1, 11);
                ranks::by_tier(tier)
                    .map_or("Unbekannt", |rank| rank.name)
                    .to_string()
            };
            let mut limit = match channel.user_limit {
                Some(0) | None => 99,
                Some(value) => value as usize,
            };
            if label == LaneLabel::NewPlayer {
                limit = limit.min(6);
            }
            lanes.push(LaneInfo {
                channel_id: channel.id.get(),
                label,
                member_count,
                user_limit: limit,
                avg_rank_value: avg,
                co_players_present: co_names.len(),
                name: channel.name.to_string(),
                avg_rank_label: avg_label,
                category_id,
                position: channel.position as i64,
                is_staging: LFG_STAGINGS.contains(&channel.id.get()),
                co_player_names: co_names,
            });
        }
        lanes.sort_by_key(|lane| (lane.category_id, lane.position, lane.channel_id));
        lanes
    }

    async fn member_rank(&self, guild_id: u64, user_id: u64) -> (String, i64, Option<i64>) {
        let roles: Vec<(u64, String)> = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members.get(&UserId::new(user_id)).map(|m| {
                    m.roles
                        .iter()
                        .filter_map(|rid| g.roles.get(rid).map(|r| (rid.get(), r.name.to_string())))
                        .collect()
                })
            })
            .unwrap_or_default();
        rank_from_roles(&roles)
    }

    async fn member_in_voice(&self, guild_id: u64, user_id: u64) -> bool {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.voice_states
                    .get(&UserId::new(user_id))
                    .map(|vs| vs.channel_id.is_some())
            })
            .unwrap_or(false)
    }

    async fn post_embed(&self, channel_id: u64, embed: serde_json::Value) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
        self.adapter
            .send_raw_bounded(channel_id, &body)
            .await
            .map(|_| ())
    }

    async fn post_text(&self, channel_id: u64, content: &str) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        self.adapter
            .send_raw_bounded(channel_id, &body)
            .await
            .map(|_| ())
    }
}

// ── Team-Bewerbungen-Anbindung ─────────────────────────────────────────────

pub struct TeamApplicationGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::team_applications::TeamApplicationPort for TeamApplicationGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn post_panel(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_panel(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), dl_community::team_applications::ModeratorEditError> {
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                Err(dl_community::team_applications::ModeratorEditError::NotFound)
            }
            Err(error) => Err(dl_community::team_applications::ModeratorEditError::Other(
                error.to_string(),
            )),
        }
    }

    async fn post_moderator_application(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_moderator_application(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), dl_community::team_applications::ModeratorEditError> {
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Err(dl_community::team_applications::ModeratorEditError::NotFound)
            }
            Err(error) => Err(dl_community::team_applications::ModeratorEditError::Other(
                error.to_string(),
            )),
        }
    }

    async fn delete_moderator_application(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("DSGVO-Löschung einer Team-Bewerbung"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        match self
            .adapter
            .deliver_dm(
                user_id,
                DmIntent::Proactive("team_application_status"),
                &body,
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(DmError::OptedOut) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
            .map_err(|err| err.to_string())
    }
}

fn coach_ids_of<'a>(members: impl Iterator<Item = &'a serenity::all::Member>) -> Vec<u64> {
    use dl_community::coaching_requests::{COACH_ROLE_ID, OWNER_EXCLUDE_ID};
    members
        .filter(|m| {
            !m.user.bot
                && m.user.id.get() != OWNER_EXCLUDE_ID
                && m.roles.iter().any(|r| r.get() == COACH_ROLE_ID)
        })
        .map(|m| m.user.id.get())
        .collect()
}

fn member_cache_complete(cached: usize, member_count: u64) -> bool {
    member_count > 0 && u64::try_from(cached).is_ok_and(|cached| cached >= member_count)
}

fn unknown_member_as_done(err: serenity::Error) -> Result<(), String> {
    if crate::coaching_seam::discord_code(&err) == Some(crate::coaching_seam::UNKNOWN_MEMBER) {
        return Ok(());
    }
    Err(err.to_string())
}

pub struct CoachingReqGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub uploader: crate::coaching_seam::CardUploader,
    pub recipients: crate::coaching_seam::RecipientPolicy,
    pub website: Option<Arc<dl_community::coaching::WebsiteClient>>,
    pub precheck_timeout: Duration,
    pub takeaway_reminder_enabled: bool,
    pub future_only_delivery_required: bool,
}

const OWN_MESSAGE_PAGE_SIZE: usize = 100;

async fn channel_page(
    adapter: &DiscordAdapter,
    channel_id: u64,
    before: Option<u64>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut params = vec![("limit", OWN_MESSAGE_PAGE_SIZE.to_string())];
    if let Some(before) = before {
        params.push(("before", before.to_string()));
    }
    let request = serenity::http::Request::new(
        serenity::http::Route::ChannelMessages {
            channel_id: ChannelId::new(channel_id),
        },
        serenity::http::LightMethod::Get,
    )
    .params(Some(params));
    adapter
        .rest(|http| http.fire(request))
        .await
        .map_err(|err| format!("Channel {channel_id} nicht lesbar: {err}"))
}

async fn find_own_marked_message(
    adapter: &DiscordAdapter,
    channel_id: u64,
    marker: &str,
    not_before: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<Option<u64>, String> {
    let bot_id = adapter.resolve_bot_user_id().await?;
    let floor = crate::coaching_seam::snowflake_floor(not_before);
    let mut before: Option<u64> = None;
    loop {
        let messages = channel_page(adapter, channel_id, before).await?;
        if let Some(found) =
            crate::coaching_seam::own_message_with_marker(&messages, bot_id, marker, floor)?
        {
            return Ok(Some(found));
        }
        let Some(last) = messages.last() else {
            return Ok(None);
        };
        if messages.len() < OWN_MESSAGE_PAGE_SIZE {
            return Ok(None);
        }
        let oldest = crate::coaching_seam::snowflake(&last["id"])?;
        if before.is_some_and(|previous| oldest >= previous) {
            return Err(format!("Channel {channel_id} nicht vollständig lesbar"));
        }
        if oldest < floor {
            return Ok(None);
        }
        before = Some(oldest);
    }
}

#[async_trait::async_trait]
impl dl_community::coaching_requests::CoachingPort for CoachingReqGlue {
    fn takeaway_reminder_enabled(&self) -> bool {
        self.takeaway_reminder_enabled
    }

    fn future_only_delivery_required(&self) -> bool {
        self.future_only_delivery_required
    }

    async fn post_panel(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.recipients.posts_allowed()?;
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_panel(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        self.recipients.posts_allowed()?;
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if is_message_not_found(&err) => Ok(false),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn coach_member_ids(&self, guild_id: u64) -> Result<Vec<u64>, String> {
        let cached: Option<Vec<u64>> = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .filter(|g| member_cache_complete(g.members.len(), g.member_count))
            .map(|g| coach_ids_of(g.members.values()));
        if let Some(ids) = cached {
            return Ok(ids);
        }
        let members = crate::discord_pages::fetch_all_guild_members(
            &self.adapter.http,
            GuildId::new(guild_id),
            crate::discord_pages::discord_call_timeout(),
        )
        .await?;
        Ok(coach_ids_of(members.iter()))
    }

    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
        let cached: Option<Vec<u64>> =
            self.adapter
                .cache()
                .guild(GuildId::new(guild_id))
                .and_then(|g| {
                    g.members
                        .get(&UserId::new(user_id))
                        .map(|m| m.roles.iter().map(|r| r.get()).collect())
                });
        if let Some(roles) = cached {
            return Ok(roles);
        }
        match self
            .adapter
            .rest(|http| http.get_member(GuildId::new(guild_id), UserId::new(user_id)))
            .await
        {
            Ok(member) => Ok(member.roles.iter().map(|r| r.get()).collect()),
            Err(err) => unknown_member_as_done(err).map(|()| Vec::new()),
        }
    }

    async fn member_display_name(&self, guild_id: u64, user_id: u64) -> String {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members
                    .get(&UserId::new(user_id))
                    .map(|m| m.display_name().to_string())
            })
            .unwrap_or_else(|| format!("User {user_id}"))
    }

    async fn member_is_admin(&self, guild_id: u64, user_id: u64) -> bool {
        cached_member_is_admin(&self.adapter, guild_id, user_id)
    }

    async fn edit_request_message(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.restrict_legacy(&mut body);
        self.uploader
            .edit(channel_id, message_id, &body, files)
            .await
    }

    async fn send_channel_text(
        &self,
        channel_id: u64,
        content: &str,
    ) -> Result<dl_community::coaching_requests::ChannelTextOutcome, String> {
        use dl_community::coaching_requests::ChannelTextOutcome;
        self.recipients.posts_allowed()?;
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
        self.recipients.restrict_legacy(&mut body);
        match self.adapter.send_raw_bounded_typed(channel_id, &body).await {
            Ok(_) => Ok(ChannelTextOutcome::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Coaching: Channel-Hinweis unklar zugestellt");
                        Ok(ChannelTextOutcome::Uncertain)
                    }
                }
            }
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        content: &str,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        let outcome = crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, DmIntent::Proactive("coaching_request"), &body)
                .await,
        );
        if let Err(err) = &outcome {
            tracing::warn!(%err, user_id, "Coaching: DM konnte nicht zugestellt werden");
        }
        outcome
    }

    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => unknown_member_as_done(err),
        }
    }

    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.remove_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => unknown_member_as_done(err),
        }
    }

    async fn voice_state_known(&self, guild_id: u64) -> bool {
        self.adapter.voice_cache_ready(guild_id)
    }

    async fn member_voice_channel_in_category(
        &self,
        guild_id: u64,
        user_id: u64,
        category_id: u64,
    ) -> Option<u64> {
        let guild = self.adapter.cache().guild(GuildId::new(guild_id))?;
        let channel_id = guild.voice_states.get(&UserId::new(user_id))?.channel_id?;
        let parent = guild.channels.get(&channel_id)?.parent_id?;
        (parent.get() == category_id).then(|| channel_id.get())
    }

    async fn send_dm_embed(
        &self,
        user_id: u64,
        embed: serde_json::Value,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, DmIntent::Proactive("coaching_survey"), &body)
                .await,
        )
    }

    async fn post_card(
        &self,
        channel_id: u64,
        request_id: i32,
        cycle: i32,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
        mention_users: Vec<u64>,
    ) -> Result<(u64, u64), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        let body = crate::coaching_seam::with_card_nonce(
            body,
            crate::coaching_seam::card_nonce(request_id, cycle),
        );
        let message_id = self.uploader.post(channel_id, &body, files).await?;
        Ok((channel_id, message_id))
    }

    async fn edit_card(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &[]);
        self.uploader
            .edit(channel_id, message_id, &body, files)
            .await
    }

    async fn post_message(
        &self,
        channel_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        mention_users: Vec<u64>,
    ) -> Result<dl_community::coaching_requests::ChannelTextOutcome, String> {
        use dl_community::coaching_requests::ChannelTextOutcome;
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        match self.adapter.send_raw_bounded_typed(channel_id, &body).await {
            Ok(_) => Ok(ChannelTextOutcome::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Coaching: Channel-Nachricht unklar zugestellt");
                        Ok(ChannelTextOutcome::Uncertain)
                    }
                }
            }
        }
    }

    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, not_before).await
    }

    async fn find_created_threads(
        &self,
        guild_id: u64,
        parent_id: u64,
        name: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<u64>, String> {
        let bot_id = self.adapter.resolve_bot_user_id().await?;
        let request = serenity::http::Request::new(
            serenity::http::Route::GuildThreadsActive {
                guild_id: GuildId::new(guild_id),
            },
            serenity::http::LightMethod::Get,
        );
        let active: serde_json::Value = self
            .adapter
            .rest(|http| http.fire(request))
            .await
            .map_err(|err| format!("Aktive Threads nicht lesbar: {err}"))?;
        crate::coaching_seam::own_threads_named(
            &active,
            bot_id,
            parent_id,
            name,
            crate::coaching_seam::snowflake_floor(not_before),
        )
    }

    async fn edit_message(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        mention_users: Vec<u64>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        self.adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(ChannelId::new(channel_id), MessageId::new(message_id), None)
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(
                    crate::coaching_seam::discord_code(&err),
                    Some(
                        crate::coaching_seam::UNKNOWN_MESSAGE
                            | crate::coaching_seam::UNKNOWN_CHANNEL
                    )
                ) =>
            {
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn create_thread(&self, channel_id: u64, name: &str) -> Result<u64, String> {
        self.recipients.posts_allowed()?;
        let body = json!({ "name": name, "type": 11, "auto_archive_duration": 10080 });
        self.adapter
            .rest(|http| http.create_thread(ChannelId::new(channel_id), &body, None))
            .await
            .map(|thread| thread.id.get())
            .map_err(|err| err.to_string())
    }

    async fn thread_exists(&self, thread_id: u64) -> Result<bool, String> {
        match self
            .adapter
            .rest(|http| http.get_channel(ChannelId::new(thread_id)))
            .await
        {
            Ok(serenity::all::Channel::Guild(channel)) => Ok(channel.thread_metadata.is_some()),
            Ok(_) => Ok(false),
            Err(err)
                if crate::coaching_seam::discord_code(&err)
                    == Some(crate::coaching_seam::UNKNOWN_CHANNEL) =>
            {
                Ok(false)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn lock_and_archive_thread(&self, thread_id: u64) -> Result<(), String> {
        let body = json!({ "archived": true, "locked": true });
        match self
            .adapter
            .rest(|http| http.edit_thread(ChannelId::new(thread_id), &body, None))
            .await
        {
            Ok(_) => Ok(()),
            Err(err)
                if crate::coaching_seam::discord_code(&err)
                    == Some(crate::coaching_seam::UNKNOWN_CHANNEL) =>
            {
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn unarchive_thread(&self, thread_id: u64) -> Result<(), String> {
        let body = json!({ "archived": false, "locked": false });
        self.adapter
            .rest(|http| http.edit_thread(ChannelId::new(thread_id), &body, None))
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn send_dm_message(
        &self,
        user_id: u64,
        intent: dl_community::coaching_requests::CoachingDmIntent,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, crate::coaching_seam::gate_intent(intent), &body)
                .await,
        )
    }

    async fn member_name(&self, guild_id: u64, user_id: u64) -> Result<Option<String>, String> {
        let cached = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members
                    .get(&UserId::new(user_id))
                    .map(|m| m.display_name().to_string())
            });
        if cached.is_some() {
            return Ok(cached);
        }
        match self
            .adapter
            .rest(|http| http.get_member(GuildId::new(guild_id), UserId::new(user_id)))
            .await
        {
            Ok(member) => Ok(Some(member.display_name().to_string())),
            Err(err)
                if matches!(
                    crate::coaching_seam::discord_code(&err),
                    Some(crate::coaching_seam::UNKNOWN_MEMBER | crate::coaching_seam::UNKNOWN_USER)
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn precheck(
        &self,
        bot_request_id: i32,
    ) -> Option<dl_community::coaching_requests::PrecheckSummary> {
        self.website
            .as_ref()?
            .precheck(bot_request_id, self.precheck_timeout)
            .await
    }
}

pub struct ActivityBackfillGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn unix_to_db_ts(ts: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(ts, 0).map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

#[async_trait::async_trait]
impl dl_activity::analyzer::MemberBackfillPort for ActivityBackfillGlue {
    async fn cache_ready(&self) -> bool {
        self.adapter
            .gateway_ready
            .load(std::sync::atomic::Ordering::Relaxed)
            && !self.adapter.scoped_guild_ids().is_empty()
    }

    async fn current_members(&self) -> Vec<dl_activity::analyzer::BackfillMember> {
        let mut out = Vec::new();
        for guild_id in self.adapter.scoped_guild_ids() {
            let Some(guild) = self.adapter.cache().guild(guild_id) else {
                continue;
            };
            for member in guild.members.values() {
                out.push(dl_activity::analyzer::BackfillMember {
                    guild_id: guild_id.get(),
                    user_id: member.user.id.get(),
                    display_name: member.display_name().to_string(),
                    joined_at: member
                        .joined_at
                        .and_then(|ts| unix_to_db_ts(ts.unix_timestamp())),
                    account_created_at: unix_to_db_ts(member.user.id.created_at().unix_timestamp()),
                    is_bot: member.user.bot,
                });
            }
        }
        out
    }
}

// ── Retention-Miss-You-Anbindung ───────────────────────────────────────────

fn classify_miss_you_dm_error(err: DmError) -> dl_community::retention::MissYouDelivery {
    use dl_community::retention::MissYouDelivery;
    let kind = err.failure_kind();
    match err {
        DmError::OptedOut => MissYouDelivery::Blocked,
        DmError::GateUnavailable(msg) => MissYouDelivery::Refused(msg),
        DmError::Discord { source, .. } => {
            let detail = match source.as_ref() {
                serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) => {
                    if resp.error.code == 50007
                        && !resp
                            .error
                            .message
                            .to_ascii_lowercase()
                            .contains("no mutual guild")
                    {
                        return MissYouDelivery::Blocked;
                    }
                    format!(
                        "HTTP {} (Code {}): {}",
                        resp.status_code.as_u16(),
                        resp.error.code,
                        resp.error.message
                    )
                }
                other => other.to_string(),
            };
            match kind {
                DmFailureKind::NotSent => MissYouDelivery::Refused(detail),
                DmFailureKind::Unclear => MissYouDelivery::Uncertain(detail),
            }
        }
    }
}

pub struct RetentionGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::retention::RetentionPort for RetentionGlue {
    async fn guild_member_count(&self, guild_id: u64) -> Option<usize> {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .map(|guild| guild.members.len())
    }

    async fn is_guild_member(&self, guild_id: u64, user_id: u64) -> bool {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .is_some_and(|guild| guild.members.contains_key(&UserId::new(user_id)))
    }

    async fn member_info(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Option<dl_community::retention::RetentionMember> {
        let guild = self.adapter.cache().guild(GuildId::new(guild_id))?;
        let member = guild.members.get(&UserId::new(user_id))?;
        Some(dl_community::retention::RetentionMember {
            display_name: member.display_name().to_string(),
            role_ids: member.roles.iter().map(|r| r.get()).collect(),
        })
    }

    async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String> {
        let user = match self
            .adapter
            .rest(|http| http.get_user(UserId::new(user_id)))
            .await
        {
            Ok(user) => user,
            Err(err) if is_user_not_found(&err) => return Ok(None),
            Err(err) => {
                tracing::warn!(%err, user_id, "Retention: Nutzername konnte nicht gelesen werden");
                return Err(err.to_string());
            }
        };
        Ok(Some(
            user.global_name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| user.name.to_string()),
        ))
    }

    async fn guild_label(&self, guild_id: u64) -> (String, Option<String>) {
        match self.adapter.cache().guild(GuildId::new(guild_id)) {
            Some(g) => (g.name.to_string(), g.icon_url()),
            // Python-Fallback, wenn die Gilde nicht im Cache ist.
            None => ("unserem Server".to_string(), None),
        }
    }

    async fn send_miss_you_dm(
        &self,
        user_id: u64,
        embed: serde_json::Value,
        components: serde_json::Value,
    ) -> dl_community::retention::MissYouDelivery {
        use dl_community::retention::MissYouDelivery;
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Proactive("retention_miss_you"), &body)
            .await
        {
            Ok(_) => MissYouDelivery::Sent,
            Err(err) => classify_miss_you_dm_error(err),
        }
    }

    async fn send_log(&self, text: String) {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        if let Err(err) = self
            .adapter
            .send_raw_bounded(dl_community::retention::LOG_CHANNEL_ID, &body)
            .await
        {
            tracing::warn!(
                %err,
                channel_id = dl_community::retention::LOG_CHANNEL_ID,
                "Retention-Log konnte nicht gesendet werden"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    #[test]
    fn coach_member_cache_counts_only_when_complete() {
        assert!(member_cache_complete(10, 10));
        assert!(!member_cache_complete(3, 10));
        assert!(!member_cache_complete(0, 0));
    }

    #[test]
    fn np_lane_in_chill_wird_als_new_player_gelabelt() {
        use dl_activity::lfg::LaneLabel;

        assert_eq!(
            resolve_lane_label(999, "🆕Neue Spieler Lane 2", "Casual"),
            LaneLabel::NewPlayer
        );
        assert_eq!(
            resolve_lane_label(
                dl_voice::adaptive::NP_ANCHOR_CHANNEL_ID,
                "🆕Neue Spieler Lane",
                "Casual"
            ),
            LaneLabel::NewPlayer
        );
        assert_eq!(
            resolve_lane_label(999, "Chill Lane 1", "Casual"),
            LaneLabel::Casual
        );
        assert_eq!(
            resolve_lane_label(999, "Ranked Seeker 1", "Ranked"),
            LaneLabel::Ranked
        );
    }

    #[test]
    fn lfg_freitext_rueckfrage_antwortet_ohne_mentions_auf_die_quellnachricht() {
        let body = lfg_freetext_question_body(555, "PLATZHALTER");

        assert_eq!(body["content"], "PLATZHALTER");
        assert_eq!(body["message_reference"]["message_id"], "555");
        assert_eq!(body["allowed_mentions"]["parse"], json!([]));
        assert_eq!(body["allowed_mentions"]["replied_user"], false);
    }

    #[derive(Default)]
    struct FakeReviewActions;

    #[async_trait::async_trait]
    impl AimodReviewActions for FakeReviewActions {
        async fn accept_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("accepted".to_string())
        }

        async fn ban_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("banned".to_string())
        }

        async fn deny_case(
            &self,
            _case_id: &str,
            _mod_id: u64,
            _reason: &str,
        ) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("denied".to_string())
        }

        async fn untimeout_case(
            &self,
            _case_id: &str,
            _mod_id: u64,
        ) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("untimeout".to_string())
        }

        async fn unban_case(&self, _case_id: &str, _mod_id: u64) -> dl_moderation::ReviewOutcome {
            dl_moderation::ReviewOutcome::Done("unban".to_string())
        }
    }

    struct CountingBrainAnswerer {
        calls: Arc<AtomicUsize>,
        retrieval_calls: Arc<AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl dl_brain::AiAnswerer for CountingBrainAnswerer {
        async fn answer_for_discord_with_context(
            &self,
            question: &str,
            context: &dl_brain::DiscordQueryContext,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            assert!(context.allow_discord_reads);
            self.answer_for_discord(question, context.user_id).await
        }

        async fn answer(
            &self,
            _question: &str,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            panic!("Discord-Kommandos dürfen keinen anonymen Antwortweg verwenden")
        }

        fn answer_for_discord<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _question: &'life1 str,
            user_id: u64,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<dl_brain::BrainOutcome, dl_brain::BrainError>,
                    > + Send
                    + 'async_trait,
            >,
        >
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                assert_ne!(user_id, 0);
                self.calls.fetch_add(1, Ordering::Relaxed);
                self.retrieval_calls.fetch_add(1, Ordering::Relaxed);
                Ok(dl_brain::BrainOutcome::Answer("Antwort".into()))
            })
        }
    }

    fn public_test_adapter() -> Arc<DiscordAdapter> {
        let adapter = dl_discord::DiscordAdapter::new("test-token");
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(1);
        let mut role = serenity::all::Role::default();
        role.id = RoleId::new(1);
        role.permissions = Permissions::VIEW_CHANNEL;
        guild.roles.insert(role.id, role);
        for id in [1, 999_999] {
            let mut channel = serenity::all::GuildChannel::default();
            channel.id = ChannelId::new(id);
            channel.guild_id = guild.id;
            channel.kind = serenity::all::ChannelType::Text;
            guild.channels.insert(channel.id, channel);
        }
        let cache = Arc::new(serenity::all::Cache::new());
        let mut event: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Testcacheereignis");
        cache.update(&mut event);
        adapter.link_cache(cache);
        adapter
    }

    #[test]
    fn ortskontext_beachtet_sichtrechte_und_vererbt_nichts_in_dms() {
        let adapter = public_test_adapter();
        let mut guild = adapter
            .cache()
            .guild(GuildId::new(1))
            .expect("Testguild im Cache")
            .clone();
        guild
            .roles
            .get_mut(&RoleId::new(1))
            .expect("Everyone-Testrolle")
            .permissions = Permissions::VIEW_CHANNEL;
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(3);
        guild.members.insert(member.user.id, member);
        let mut category = serenity::all::GuildChannel::default();
        category.id = ChannelId::new(5);
        category.guild_id = guild.id;
        category.kind = serenity::all::ChannelType::Category;
        category.name = "Community".into();
        guild.channels.insert(category.id, category);
        let channel = guild
            .channels
            .get_mut(&ChannelId::new(1))
            .expect("Testkanal");
        channel.name = "Hilfe".into();
        channel.topic = Some("Fragen zum Server".into());
        channel.parent_id = Some(ChannelId::new(5));
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild serialisieren"))
                .expect("Testguild-Ereignis");
        adapter.cache().update(&mut update);
        let context = brain_answer_context(
            &adapter,
            Some(1),
            1,
            3,
            dl_brain::AnswerInputKind::SlashCommand,
        );
        assert_eq!(context.channel_name.as_deref(), Some("Hilfe"));
        assert_eq!(context.category_name.as_deref(), Some("Community"));
        assert_eq!(context.topic.as_deref(), Some("Fragen zum Server"));
        let unknown =
            brain_answer_context(&adapter, Some(1), 1, 4, dl_brain::AnswerInputKind::Message);
        assert!(unknown.channel_name.is_none());
        assert!(unknown.category_name.is_none());
        let dm = brain_answer_context(&adapter, None, 1, 3, dl_brain::AnswerInputKind::Message);
        assert_eq!(dm.is_direct_message, Some(true));
        assert!(dm.channel_name.is_none());
        assert!(dm.category_name.is_none());
        assert!(dm.topic.is_none());
        for (kind, overwrite) in [
            (
                serenity::all::ChannelType::Text,
                Some(PermissionOverwriteType::Member(UserId::new(3))),
            ),
            (
                serenity::all::ChannelType::Text,
                Some(PermissionOverwriteType::Role(RoleId::new(1))),
            ),
            (serenity::all::ChannelType::PrivateThread, None),
        ] {
            let mut guild = adapter
                .cache()
                .guild(GuildId::new(1))
                .expect("Testguild im Cache")
                .clone();
            let channel = guild
                .channels
                .get_mut(&ChannelId::new(1))
                .expect("Testkanal");
            channel.kind = kind;
            channel.permission_overwrites = overwrite
                .map(|kind| serenity::all::PermissionOverwrite {
                    allow: Permissions::empty(),
                    deny: Permissions::VIEW_CHANNEL,
                    kind,
                })
                .into_iter()
                .collect();
            let mut update: serenity::all::GuildCreateEvent = serde_json::from_value(
                serde_json::to_value(guild).expect("Testguild serialisieren"),
            )
            .expect("Testguild-Ereignis");
            adapter.cache().update(&mut update);
            let denied =
                brain_answer_context(&adapter, Some(1), 1, 3, dl_brain::AnswerInputKind::Message);
            assert!(denied.channel_name.is_none());
            assert!(denied.category_name.is_none());
            assert!(denied.topic.is_none());
            assert!(denied.thread_name.is_none());
        }
        println!("Ortskontext: Hilfe / Community, Lesesperren, Threads und DM ohne Serverfelder");
    }

    #[derive(Default)]
    struct MemoryDailyUse(std::sync::Mutex<HashMap<u64, u64>>);

    #[async_trait::async_trait]
    impl dl_community::brain_daily_limit::DailyUseCounter for MemoryDailyUse {
        async fn take(
            &self,
            user_id: u64,
            limit: u64,
        ) -> Result<dl_central_db::brain_usage::DailyUse, String> {
            let mut used = self.0.lock().map_err(|error| error.to_string())?;
            let used = used.entry(user_id).or_default();
            if *used >= limit {
                return Ok(dl_central_db::brain_usage::DailyUse::Exhausted);
            }
            *used += 1;
            Ok(dl_central_db::brain_usage::DailyUse::Counted { used: *used })
        }
    }

    struct NoMemberRoles;

    #[async_trait::async_trait]
    impl dl_community::brain_daily_limit::MemberRoleSource for NoMemberRoles {
        async fn roles(&self, _: u64) -> Option<Vec<u64>> {
            None
        }
    }

    fn memory_daily_limit(limit: u64) -> Arc<dl_community::brain_daily_limit::BrainDailyLimit> {
        Arc::new(dl_community::brain_daily_limit::BrainDailyLimit::new(
            limit,
            Vec::new(),
            Arc::new(MemoryDailyUse::default()),
            Arc::new(NoMemberRoles),
        ))
    }

    struct OpenPrivacyGate;

    #[async_trait::async_trait]
    impl dl_community::brain_privacy::BrainPrivacyGate for OpenPrivacyGate {
        async fn withheld(&self, _user_id: u64) -> Result<bool, String> {
            Ok(false)
        }
    }

    fn test_brain_handler(
        channel_allowlist: Option<HashSet<u64>>,
        retriever_calls: Arc<AtomicUsize>,
        answerer_calls: Arc<AtomicUsize>,
    ) -> BrainHandler {
        BrainHandler {
            adapter: public_test_adapter(),
            config: Arc::new(dl_brain::BrainConfig {
                max_question_len: 300,
            }),
            daily_limit: memory_daily_limit(50),
            privacy_gate: Arc::new(OpenPrivacyGate),
            privacy_budget: Duration::from_secs(2),
            followup_budget: Duration::from_secs(5),
            privacy_notices: Default::default(),
            answer_timeout: Duration::from_secs(30),
            answerer: Arc::new(CountingBrainAnswerer {
                calls: answerer_calls,
                retrieval_calls: retriever_calls,
            }),
            followup_classifier: None,
            channel_allowlist,
            all_guild_channels: false,
            emoji_index: Arc::new(BrainEmojiIndex::default()),
            guide_pending: Default::default(),
            conversations: Default::default(),
            followup_decisions: Default::default(),
            reply_owners: BrainReplyOwners::new(),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
            dev_access: None,
        }
    }

    fn brain_v2_text(body: &Map<String, Value>) -> String {
        body.get("components")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|container| container.get("components").and_then(Value::as_array))
            .flatten()
            .filter(|component| component.get("type") == Some(&json!(10)))
            .filter_map(|component| component.get("content").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn assert_brain_v2(body: &Map<String, Value>) {
        assert_eq!(body.get("flags"), Some(&json!(BRAIN_V2_FLAG)));
        let containers = body["components"].as_array().expect("components");
        assert_eq!(containers.len(), 1);
        assert_eq!(containers[0]["type"], 17);
        assert_eq!(
            containers[0]["accent_color"],
            json!(dl_community::concierge::CONCIERGE_ACCENT_GOLD)
        );
        assert_eq!(
            body.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
    }

    fn v2_blocks(body: &Map<String, Value>) -> Vec<String> {
        body["components"][0]["components"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|component| component["type"] == 10)
            .filter_map(|component| component["content"].as_str().map(ToOwned::to_owned))
            .collect()
    }

    fn reply_v2_blocks(reply: &BridgeReply) -> Vec<String> {
        let mut body = Map::new();
        body.insert(
            "components".into(),
            reply.components.clone().unwrap_or(Value::Null),
        );
        v2_blocks(&body)
    }

    const OWN: dl_brain::TextOrigin = dl_brain::TextOrigin::AuthorOnly;

    pub(super) fn test_message_event(
        guild_id: Option<u64>,
        content: &str,
    ) -> dl_discord::MessageEvent {
        dl_discord::MessageEvent {
            guild_id,
            channel_id: 1,
            message_id: 2,
            author_id: 3,
            author_display_name: "user".to_string(),
            author_is_admin: false,
            author_can_manage_messages: false,
            author_can_manage_guild: false,
            author_is_staff: false,
            author_staff_status_known: true,
            content: content.to_string(),
            message_created_at: chrono::DateTime::from_timestamp(0, 0).expect("fixture timestamp"),
            is_reply: false,
            reply_message_id: None,
            reply_channel_id: None,
            attachment_count: 0,
            image_attachment_count: 0,
            image_attachment_urls: Vec::new(),
            attachments: Vec::new(),
            author_created_at: 0,
            author_joined_at: None,
        }
    }

    #[derive(Default)]
    struct RecordingDiscordAnswerer {
        calls: Mutex<Vec<(String, u64)>>,
        histories: Mutex<Vec<Vec<String>>>,
        dialog_answers: Mutex<Vec<Vec<String>>>,
        read_access: Mutex<Vec<bool>>,
        scopes: Mutex<Vec<std::collections::BTreeSet<u64>>>,
        messages: Mutex<Vec<Option<dl_brain::DiscordMessage>>>,
        legacy_calls: AtomicUsize,
        outcome: Option<dl_brain::BrainOutcome>,
    }

    #[async_trait::async_trait]
    impl dl_brain::AiAnswerer for RecordingDiscordAnswerer {
        async fn answer_for_discord_with_history(
            &self,
            question: &str,
            context: &dl_brain::DiscordQueryContext,
            dialog: &dl_brain::UserDialog,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            self.histories
                .lock()
                .await
                .push(dialog.questions().to_vec());
            self.dialog_answers
                .lock()
                .await
                .push(dialog.answers().to_vec());
            self.scopes
                .lock()
                .await
                .push(context.readable_channel_ids.clone());
            self.messages.lock().await.push(context.message);
            self.answer_for_discord_with_context(question, context)
                .await
        }

        async fn answer(
            &self,
            _question: &str,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            self.legacy_calls.fetch_add(1, Ordering::Relaxed);
            Ok(dl_brain::BrainOutcome::Answer("Altweg".into()))
        }

        async fn answer_for_discord(
            &self,
            question: &str,
            user_id: u64,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            self.calls.lock().await.push((question.to_owned(), user_id));
            Ok(self
                .outcome
                .clone()
                .unwrap_or_else(|| dl_brain::BrainOutcome::Answer(format!("Antwort: {question}"))))
        }

        async fn answer_for_discord_with_read_access(
            &self,
            question: &str,
            user_id: u64,
            allow_discord_reads: bool,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            self.read_access.lock().await.push(allow_discord_reads);
            self.answer_for_discord(question, user_id).await
        }
    }

    type RecordedBrainReply = (u64, u64, Map<String, Value>);

    #[derive(Default)]
    struct RecordingBrainReplies {
        checks: AtomicUsize,
        revoke_after_first: bool,
        deny: bool,
        bot: bool,
        fail: bool,
        private: bool,
        classification: Option<Arc<DiscordAdapter>>,
        reply_attempts: AtomicUsize,
        sent: Mutex<Vec<RecordedBrainReply>>,
        reactions: Mutex<Vec<(u64, u64, String, bool)>>,
        fail_reactions: bool,
        delivered: tokio::sync::Notify,
        referenced: Option<ReferencedMessage>,
        hang_referenced: bool,
        hang_followup_context: bool,
        recent_chat: Vec<brain_followup::Line>,
        latest_message_id: Option<u64>,
        askers_set: Option<std::collections::BTreeSet<u64>>,
        scope_lookups: AtomicUsize,
        dm_member: bool,
        category: Option<u64>,
        thread_parent: Option<u64>,
        uncached: bool,
        notice_dms: Mutex<Vec<(u64, Map<String, Value>)>>,
        fail_notice_dms: bool,
        guide_hold: Option<(tokio::sync::Notify, tokio::sync::Notify)>,
    }

    #[async_trait::async_trait]
    impl BrainDirectReplyPort for RecordingBrainReplies {
        fn author_is_admin(&self, event: &dl_discord::MessageEvent) -> bool {
            self.classification.as_ref().is_some_and(|adapter| {
                super::author_is_admin(adapter, event.guild_id, event.author_id)
            })
        }

        async fn is_human(&self, _event: &dl_discord::MessageEvent) -> bool {
            !self.bot
        }

        async fn can_reply(&self, _event: &dl_discord::MessageEvent) -> bool {
            let previous = self.checks.fetch_add(1, Ordering::Relaxed);
            !self.deny && (!self.revoke_after_first || previous == 0)
        }

        fn is_public(&self, event: &dl_discord::MessageEvent) -> bool {
            self.classification.as_ref().map_or_else(
                || event.guild_id.is_some() && !self.private,
                |adapter| adapter.is_public(event),
            )
        }

        fn channel_place(&self, guild_id: u64, channel_id: u64) -> Option<super::ChannelPlace> {
            match &self.classification {
                Some(adapter) => super::cached_channel_place(adapter, guild_id, channel_id),
                None => (!self.uncached).then_some(super::ChannelPlace {
                    thread_parent: self.thread_parent,
                    category: self.category,
                }),
            }
        }

        fn is_direct_message_from_member(&self, event: &dl_discord::MessageEvent) -> bool {
            self.dm_member && event.guild_id.is_none()
        }

        async fn readable_channel_ids(
            &self,
            event: &dl_discord::MessageEvent,
            _limits: crate::asker_scope::AskerScopeLimits,
        ) -> std::collections::BTreeSet<u64> {
            self.scope_lookups.fetch_add(1, Ordering::Relaxed);
            if let Some(readable) = &self.askers_set {
                return readable.clone();
            }
            match &self.classification {
                Some(adapter) => crate::asker_scope::cached_readable_channels(
                    adapter,
                    event.guild_id.unwrap_or(crate::serversync::GUILD_ID),
                    event.author_id,
                )
                .unwrap_or_default(),
                None => std::collections::BTreeSet::from([event.channel_id]),
            }
        }

        async fn referenced_message(
            &self,
            _event: &dl_discord::MessageEvent,
            _bot_id: u64,
            _deadline: tokio::time::Instant,
        ) -> Option<ReferencedMessage> {
            if self.hang_referenced {
                std::future::pending::<()>().await;
            }
            self.referenced.clone()
        }

        async fn followup_context(
            &self,
            _event: &dl_discord::MessageEvent,
            _brain_reply_ids: &[u64],
            _deadline: tokio::time::Instant,
        ) -> Option<brain_followup::History> {
            if self.hang_followup_context {
                std::future::pending::<()>().await;
            }
            Some(brain_followup::History {
                lines: self.recent_chat.clone(),
                latest_message_id: self.latest_message_id,
            })
        }

        async fn reaction(
            &self,
            event: &dl_discord::MessageEvent,
            emoji: &str,
            present: bool,
        ) -> Result<(), String> {
            self.reactions.lock().await.push((
                event.channel_id,
                event.message_id,
                emoji.to_owned(),
                present,
            ));
            if self.fail_reactions {
                Err("Keine Berechtigung für Reaktionen".into())
            } else {
                Ok(())
            }
        }

        async fn reply(
            &self,
            event: &dl_discord::MessageEvent,
            body: &Map<String, Value>,
        ) -> Result<u64, String> {
            self.reply_attempts.fetch_add(1, Ordering::Relaxed);
            if self.fail {
                return Err("Zustellung fehlgeschlagen".into());
            }
            if let Some((started, release)) =
                self.guide_hold.as_ref().filter(|_| guide_channel(event))
            {
                started.notify_one();
                release.notified().await;
            }
            let mut sent = self.sent.lock().await;
            sent.push((event.channel_id, event.message_id, body.clone()));
            let message_id = 1000 + sent.len() as u64;
            self.delivered.notify_one();
            Ok(message_id)
        }

        async fn privacy_notice_dm(
            &self,
            user_id: u64,
            body: &Map<String, Value>,
        ) -> Result<(), String> {
            self.notice_dms.lock().await.push((user_id, body.clone()));
            if self.fail_notice_dms {
                Err("DM gesperrt".into())
            } else {
                Ok(())
            }
        }
    }

    #[derive(Default)]
    struct TestFollowupClassifier {
        responses: Mutex<std::collections::VecDeque<Option<&'static str>>>,
        seen: Mutex<Vec<Value>>,
    }

    #[async_trait::async_trait]
    impl dl_ai::TextGenerator for TestFollowupClassifier {
        async fn generate_text(&self, request: dl_ai::GenerateRequest) -> Option<String> {
            self.seen
                .lock()
                .await
                .push(serde_json::from_str(&request.prompt).expect("Structured follow-up prompt"));
            self.responses
                .lock()
                .await
                .pop_front()
                .unwrap_or(Some(r#"{"for_brain":true}"#))
                .map(str::to_owned)
        }
    }

    fn direct_test_handler() -> (BrainHandler, Arc<RecordingDiscordAnswerer>) {
        let answerer = Arc::new(RecordingDiscordAnswerer::default());
        let mut handler = test_brain_handler(
            None,
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        handler.answerer = answerer.clone();
        handler.followup_classifier = Some(Arc::new(TestFollowupClassifier::default()));
        (handler, answerer)
    }

    struct ClaimingOwner;

    #[async_trait::async_trait]
    impl BrainMessageOwner for ClaimingOwner {
        fn replier(&self) -> BrainReplier {
            BrainReplier::Concierge
        }

        async fn claims_message(&self, _event: &dl_discord::MessageEvent) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn beanspruchte_nachricht_bekommt_keine_zweite_brain_antwort() {
        let (handler, answerer) = direct_test_handler();
        let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![Arc::new(ClaimingOwner)];
        assert!(handler.reply_owners.install(owners).is_ok());
        let replies = RecordingBrainReplies::default();
        let mut attached = test_message_event(
            Some(1),
            "<@42> Bitte veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots",
        );
        attached.attachment_count = 1;
        for event in [
            test_message_event(None, "Wie spiele ich Abrams?"),
            test_message_event(Some(1), "<@42> Frage"),
            attached,
        ] {
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        assert!(replies.sent.lock().await.is_empty());
        assert!(replies.reactions.lock().await.is_empty());
        assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
        assert_eq!(replies.scope_lookups.load(Ordering::Relaxed), 0);
        assert!(answerer.calls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn invite_lounge_beansprucht_nur_ihren_kanal() {
        let (handler, answerer) = direct_test_handler();
        let guild_id = crate::onboardglue::MAIN_GUILD_ID;
        let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![Arc::new(
            dl_community::invite_lounge::InviteLoungeOwner::new(guild_id),
        )];
        assert!(handler.reply_owners.install(owners).is_ok());
        let replies = RecordingBrainReplies {
            private: true,
            ..Default::default()
        };
        let mut lounge = test_message_event(Some(guild_id), "<@42> Wie lange dauert ein Invite?");
        lounge.channel_id = dl_community::invite_lounge::CHECK_IN_CHANNEL_ID;
        handler
            .handle_message_event_with_replies(&lounge, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty());
        assert!(replies.sent.lock().await.is_empty());
        let mut elsewhere = lounge.clone();
        elsewhere.channel_id = 1;
        elsewhere.message_id += 1;
        handler
            .handle_message_event_with_replies(&elsewhere, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
    }

    #[derive(Default)]
    struct VoiceHintBrain {
        conversations: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl dl_brain::AiAnswerer for VoiceHintBrain {
        async fn converse(
            &self,
            _request: &dl_brain::DiscordConversationRequest,
        ) -> Result<dl_brain::ConversationReply, dl_brain::BrainError> {
            self.conversations.fetch_add(1, Ordering::Relaxed);
            Ok(dl_brain::ConversationReply::answered(
                "Die Sprachkanäle findest du im Router.",
            ))
        }

        async fn answer(
            &self,
            _question: &str,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            Err(dl_brain::BrainError::Backend("nicht im Test".into()))
        }
    }

    #[derive(Default)]
    struct VoiceHintReplies {
        sent: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl dl_community::voice_change_hint::VoiceHintReplyPort for VoiceHintReplies {
        async fn reply_text(&self, _: u64, _: u64, _: &str) -> Result<u64, String> {
            Ok(self.sent.fetch_add(1, Ordering::Relaxed) as u64 + 1)
        }
    }

    #[tokio::test]
    async fn erwaehnung_im_kanal_eines_anderen_brain_wegs_bekommt_genau_eine_antwort() {
        let (handler, answerer) = direct_test_handler();
        let handler = Arc::new(handler);
        assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
        let replies = Arc::new(RecordingBrainReplies {
            private: true,
            ..Default::default()
        });
        let voice_brain = Arc::new(VoiceHintBrain::default());
        let voice_replies = Arc::new(VoiceHintReplies::default());
        let voice = dl_community::voice_change_hint::VoiceChangeHintResponder::new(
            true,
            voice_brain.clone(),
            voice_replies.clone(),
            handler.reply_owners.clone(),
        );
        let owners: Vec<Arc<dyn BrainMessageOwner>> = vec![
            voice.owner(),
            MentionOwner::with_replies(&handler, replies.clone()),
        ];
        assert!(handler.reply_owners.install(owners).is_ok());
        let event = test_message_event(Some(1), "<@42> wo sind die voice channels hin?");
        assert!(dl_community::voice_change_hint::passes_voice_change_prefilter(&event.content));

        tokio::join!(
            voice.handle_message(&event),
            handler.handle_message_event_with_replies(&event, 42, replies.as_ref()),
        );

        let mention_replies = replies.sent.lock().await.len();
        let voice_hints = voice_replies.sent.load(Ordering::Relaxed);
        assert_eq!(mention_replies + voice_hints, 1);
        assert_eq!(mention_replies, 1);
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(voice_brain.conversations.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn frueherer_veroeffentlichungsbefehl_geht_als_normale_frage_mit_nachricht_ans_brain() {
        use axum::{extract::Json, http::HeaderMap, routing::post, Router};

        let answers = Arc::new(Mutex::new(Vec::new()));
        let captured = answers.clone();
        let tasks = Arc::new(AtomicUsize::new(0));
        let counted = tasks.clone();
        let app = Router::new()
            .route(
                "/v1/answer",
                post(move |headers: HeaderMap, Json(body): Json<Value>| {
                    let captured = captured.clone();
                    async move {
                        let query = body.get("query").unwrap_or(&body);
                        let question = query["text"].as_str().expect("Fragetext");
                        let response = json!({
                            "contract_version": "brain.public.v1",
                            "request_id": query["request_id"],
                            "knowledge_release": "test-release",
                            "status": "answered",
                            "text": format!("Brain zu: {question}"),
                            "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                        });
                        captured.lock().await.push((headers, body));
                        Json(response)
                    }
                }),
            )
            .route(
                "/v1/task",
                post(move || {
                    let counted = counted.clone();
                    async move {
                        counted.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::INTERNAL_SERVER_ERROR
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("Lokaler Testserver");
        });
        let (mut handler, _) = direct_test_handler();
        handler.all_guild_channels = true;
        handler.answerer = real_brain(&endpoint);

        const POLITE: &str =
            "Bitte veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots";
        const GERMAN: &str =
            "Veröffentliche ein Build für Warden im Spiel: Extra Health, Sprint Boots";
        const ENGLISH: &str = "Publish a build for Warden in-game: Extra Health, Sprint Boots";
        for (index, (mention, command, attachments, private)) in [
            ("<@42>", POLITE, 0, false),
            ("<@42>", GERMAN, 0, false),
            ("<@!42>", GERMAN, 0, false),
            ("<@42>", ENGLISH, 0, false),
            ("<@42>", ENGLISH, 1, false),
            ("<@42>", GERMAN, 0, true),
        ]
        .into_iter()
        .enumerate()
        {
            let mut event = test_message_event(Some(1), &format!("{mention} {command}"));
            event.message_id = 100 + index as u64;
            event.author_id = 200 + index as u64;
            event.attachment_count = attachments;
            let replies = RecordingBrainReplies {
                private,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;

            let requests = answers.lock().await;
            assert_eq!(requests.len(), index + 1, "{mention} {command}");
            let (headers, body) = requests.last().expect("Echte HTTP-Anfrage");
            let query = body.get("query").unwrap_or(body);
            assert_eq!(query["text"], command);
            assert_eq!(
                headers["x-discord-user-id"],
                event.author_id.to_string().as_str()
            );
            let message: Value = serde_json::from_slice(headers["x-discord-message"].as_bytes())
                .expect("Nachrichtenidentität");
            assert_eq!(message["guild_id"], 1);
            assert_eq!(message["channel_id"], event.channel_id);
            assert_eq!(message["message_id"], event.message_id);
            assert_eq!(message["author_is_admin"], false);

            let sent = replies.sent.lock().await;
            assert_eq!(sent.len(), 1);
            assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
            assert_eq!(brain_v2_text(&sent[0].2), format!("Brain zu: {command}"));
        }

        let direct = answers.lock().await.len();
        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".into(),
                interaction_id: 600,
                options: HashMap::from([("frage".into(), json!(GERMAN))]),
                guild_id: 1,
                channel_id: 1,
                user_id: 300,
                ..BridgeInteraction::default()
            })
            .await;
        let requests = answers.lock().await;
        assert_eq!(requests.len(), direct + 1);
        let (headers, body) = requests.last().expect("Slash-Anfrage");
        assert_eq!(body.get("query").unwrap_or(body)["text"], GERMAN);
        assert_eq!(headers["x-discord-user-id"], "300");
        let message: Value = serde_json::from_slice(headers["x-discord-message"].as_bytes())
            .expect("Nachrichtenidentität");
        assert_eq!(message["guild_id"], 1);
        assert_eq!(message["channel_id"], 1);
        assert_eq!(message["message_id"], 600);
        let mut slash = Map::new();
        slash.insert("components".into(), reply.components.unwrap_or_default());
        assert!(brain_v2_text(&slash).contains(&format!("Brain zu: {GERMAN}")));
        assert_eq!(tasks.load(Ordering::SeqCst), 0);
        server.abort();
    }

    const HOLD_BUDGET: Duration = Duration::from_secs(30);
    const SHORT_BUDGET: Duration = Duration::from_millis(500);

    #[derive(Clone, Copy)]
    enum SilentBrain {
        Hang,
        Drop,
    }

    async fn silent_brain_server(mode: SilentBrain) -> (String, Arc<AtomicUsize>) {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test setup");
        let endpoint = format!("http://{}", listener.local_addr().expect("test setup"));
        let requests = Arc::new(AtomicUsize::new(0));
        let counted = requests.clone();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buffer = [0_u8; 1024];
                if socket.read(&mut buffer).await.expect("test setup") == 0 {
                    continue;
                }
                counted.fetch_add(1, Ordering::SeqCst);
                match mode {
                    SilentBrain::Hang => open.push(socket),
                    SilentBrain::Drop => drop(socket),
                }
            }
        });
        (endpoint, requests)
    }

    fn real_brain(endpoint: &str) -> Arc<dl_brain::brain_api::BrainApiAnswerer> {
        Arc::new(
            dl_brain::brain_api::BrainApiAnswerer::new(
                endpoint,
                "fixture-brain-bearer",
                HOLD_BUDGET,
                "discord-brain-test".into(),
                std::collections::BTreeSet::from(["bot.public".into()]),
            )
            .expect("test setup"),
        )
    }

    #[tokio::test]
    async fn direkte_antworten_und_hinweise_folgen_dem_kanal() {
        use axum::{extract::Json, http::HeaderMap, routing::post, Router};
        let voice_headers = Arc::new(Mutex::new(Vec::new()));
        let captured = voice_headers.clone();
        let app = Router::new().route(
            "/v1/answer",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    captured.lock().await.push(
                        headers
                            .get("x-discord-voice")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned),
                    );
                    let q = body.get("query").unwrap_or(&body);
                    let mut response = json!({"contract_version": "brain.public.v1",
                        "request_id": q["request_id"], "knowledge_release": "test-release",
                        "status": "answered", "text": "Na sicher doch.", "citations": [],
                        "uncited": "banter"});
                    if q["text"]
                        .as_str()
                        .is_some_and(|text| text.contains("Unbekannt"))
                    {
                        response["status"] = json!("insufficient_evidence");
                        response
                            .as_object_mut()
                            .map(|fields| fields.remove("uncited"));
                    }
                    Json(response)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let server =
            tokio::spawn(async move { axum::serve(listener, app).await.expect("Testserver") });
        let ticket = Some(dl_community::faq::TICKET_AUTO_HELP_CATEGORY_ID);
        type Case = (
            &'static str,
            RecordingBrainReplies,
            Option<u64>,
            &'static [u64],
            bool,
        );
        let cases: [Case; 8] = [
            ("Erwähnung", Default::default(), Some(1), &[], true),
            (
                "Ticket-Kanal",
                RecordingBrainReplies {
                    category: ticket,
                    ..Default::default()
                },
                Some(1),
                &[],
                false,
            ),
            (
                "Thread im Ticket",
                RecordingBrainReplies {
                    category: ticket,
                    thread_parent: Some(77),
                    ..Default::default()
                },
                Some(1),
                &[],
                false,
            ),
            (
                "Thread unter Ernst-Kanal",
                RecordingBrainReplies {
                    thread_parent: Some(77),
                    ..Default::default()
                },
                Some(1),
                &[77],
                false,
            ),
            (
                "Kanal unbekannt",
                RecordingBrainReplies {
                    uncached: true,
                    ..Default::default()
                },
                Some(1),
                &[],
                false,
            ),
            ("Ernst-Kanal", Default::default(), Some(1), &[1], false),
            (
                "Direktnachricht",
                RecordingBrainReplies {
                    dm_member: true,
                    ..Default::default()
                },
                None,
                &[],
                true,
            ),
            (
                "Direktnachricht im Ernst-Modus",
                RecordingBrainReplies {
                    dm_member: true,
                    ..Default::default()
                },
                None,
                &[1],
                false,
            ),
        ];
        let handler_for = |serious: &[u64]| {
            let (mut handler, _) = direct_test_handler();
            handler.all_guild_channels = true;
            handler.answerer = Arc::new(
                dl_brain::brain_api::BrainApiAnswerer::new(
                    &endpoint,
                    "fixture-brain-bearer",
                    Duration::from_secs(3),
                    "discord-voice-test".into(),
                    std::collections::BTreeSet::from(["bot.public".into()]),
                )
                .expect("Testconsumer")
                .with_voice(dl_brain::VoiceSwitch::new(
                    true,
                    [],
                    serious.iter().copied(),
                )),
            );
            handler
        };
        for (label, replies, guild_id, serious, voiced) in cases {
            let handler = handler_for(serious);
            let mut questions = vec!["<@42> Na, alles klar?", "<@42> Unbekannt?"];
            if guild_id.is_some() {
                questions.push("!brain Unbekannt?");
            }
            for (index, content) in questions.iter().enumerate() {
                let mut event = test_message_event(guild_id, content);
                event.message_id = 10 + index as u64;
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
            }
            let expected = voiced.then(|| "enabled".to_owned());
            let headers = std::mem::take(&mut *voice_headers.lock().await);
            assert_eq!(headers, vec![expected; questions.len()], "{label}");
            let sent = replies.sent.lock().await;
            assert_eq!(sent.len(), questions.len(), "{label}");
            assert_eq!(brain_v2_text(&sent[0].2), "Na sicher doch.", "{label}");
            let notice = dl_brain::BrainNotice::NoAnswer.text(voiced);
            for (_, _, body) in &sent[1..] {
                assert!(brain_v2_text(body).contains(notice), "{label}");
            }
        }
        let handler = handler_for(&[]);
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "Na, alles klar?");
        *handler.guide_pending.lock().await = Some((event.author_id, event.message_id));
        handler
            .answer_discord_event(
                &event,
                &replies,
                super::BrainQuestion::own(&event, &event.content),
                BrainAsk::Proactive,
                handler.answer_deadline(),
            )
            .await;
        assert_eq!(*voice_headers.lock().await, vec![None]);
        server.abort();
    }

    #[tokio::test]
    async fn abrams_spirit_dreischritt_ueber_denselben_brain_eingang() {
        use axum::{extract::Json, http::HeaderMap, routing::post, Router};
        let received = Arc::new(Mutex::new(Vec::new()));
        let captured = received.clone();
        let live_endpoint = std::env::var("DISCORD_BRAIN_PROBE_ENDPOINT").ok();
        let live = live_endpoint.is_some();
        let mut server = None;
        let (endpoint, token, timeout) = if let Some(endpoint) = live_endpoint {
            (
                endpoint,
                std::env::var("DISCORD_BRAIN_CLIENT_TOKEN").expect("Injizierter Probe-Zugang"),
                Duration::from_millis(
                    std::env::var("DISCORD_BRAIN_PROBE_TIMEOUT_MS")
                        .expect("Probe-Frist")
                        .parse()
                        .expect("Probe-Frist in Millisekunden"),
                ),
            )
        } else {
            let app = Router::new().route("/v1/answer", post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    let q = body.get("query").unwrap_or(&body);
                    let response = json!({"contract_version": "brain.public.v1", "request_id": q["request_id"],
                        "knowledge_release": "test-release", "status": "answered",
                        "text": "Für Abrams im Spirit-Build passt **Spirit-Item**.",
                        "citations": [{"citation_id": "test", "label": "Serverwissen"}]});
                    captured.lock().await.push((headers, body));
                    Json(response)
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("Lokaler Probe-Port");
            let endpoint = format!("http://{}", listener.local_addr().expect("Probe-Adresse"));
            server = Some(tokio::spawn(async move {
                axum::serve(listener, app).await.expect("Probe-Server")
            }));
            (
                endpoint,
                "fixture-brain-bearer".to_owned(),
                Duration::from_secs(3),
            )
        };
        let (mut handler, _) = direct_test_handler();
        handler.answerer = Arc::new(
            dl_brain::brain_api::BrainApiAnswerer::new(
                &endpoint,
                &token,
                timeout,
                "discord-synthetic-direct-probe".into(),
                std::collections::BTreeSet::from(["bot.public".into()]),
            )
            .expect("Probe-Facade"),
        );
        let replies = RecordingBrainReplies::default();
        let first = test_message_event(Some(1), "<@42> Welche Items passen zu Abrams?");
        handler
            .handle_message_event_with_replies(&first, 42, &replies)
            .await;
        let mut second = test_message_event(Some(1), "Okay, hast du ne Idee für ein Spirit build");
        second.message_id = 4;
        second.is_reply = true;
        second.reply_message_id = Some(1001);
        second.reply_channel_id = Some(second.channel_id);
        handler
            .handle_message_event_with_replies(&second, 42, &replies)
            .await;
        let mut third = test_message_event(Some(1), "Abrams");
        third.message_id = 5;
        third.is_reply = true;
        third.reply_message_id = Some(1002);
        handler
            .handle_message_event_with_replies(&third, 42, &replies)
            .await;
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 3);
        for (index, (_, _, body)) in sent.iter().enumerate() {
            let answer = brain_v2_text(body);
            assert!(!answer.starts_with("Ungeprüft:"));
            if index > 0 {
                assert!(
                    !answer.to_lowercase().contains("welchen helden"),
                    "{answer}"
                );
                assert!(!answer.contains("Worauf beziehst"), "{answer}");
                assert!(answer.to_lowercase().contains("spirit"), "{answer}");
                assert!(answer.to_lowercase().contains("abrams"), "{answer}");
                assert!(answer.contains("**"), "{answer}");
            }
            println!(
                "{}",
                json!({"case": "synthetic_abrams_spirit", "step": index + 1,
                "live": live, "answer": answer})
            );
        }
        if !live {
            let received = received.lock().await;
            assert_eq!(received.len(), 3);
            assert_eq!(
                received[0].1["query"]["text"],
                "Welche Items passen zu Abrams?"
            );
            assert_eq!(received[1].1["query"]["text"], second.content);
            assert_eq!(
                received[1].1["user_questions"],
                json!(["Welche Items passen zu Abrams?"])
            );
            assert_eq!(received[2].1["query"]["text"], "Abrams");
            assert_eq!(
                received[2].1["user_questions"],
                json!(["Welche Items passen zu Abrams?", second.content])
            );
            for (headers, body) in &received[1..] {
                assert!(headers.get("x-discord-read-access").is_none());
                assert_eq!(
                    headers["x-discord-readable-channels"],
                    headers["x-discord-channel-id"]
                );
                assert_eq!(headers["x-discord-user-id"], "3");
                assert!(headers.get("x-discord-answer-task").is_none());
                assert!(body["query"]["answer_context"].is_null());
            }
        }
        if let Some(server) = server {
            server.abort();
        }
    }

    #[tokio::test]
    async fn brain_public_answer_waits_without_reactions() {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(PendingGuideAnswerer::default());
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        let handle = handler.handle_message_event_with_replies(&event, 42, &replies);
        let verify = async {
            answerer.started.notified().await;
            assert!(replies.reactions.lock().await.is_empty());
            assert!(replies.sent.lock().await.is_empty());
            assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
            answerer.release.notify_one();
        };
        tokio::join!(handle, verify);
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(brain_v2_text(&sent[0].2), "Antwort");
        assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 1);
        assert!(replies.reactions.lock().await.is_empty());
    }

    #[test]
    fn reply_mention_reads_the_same_authors_follow_ups() {
        let line = |message_id, author_id, created_at, content: &str| ChannelLine {
            message_id,
            author_id,
            created_at,
            content: content.to_owned(),
        };
        let first = line(
            10,
            7,
            100,
            "uhm wieviele punkte kriegt man jetzt für nen win ?",
        );
        let text = same_author_run(
            &first,
            vec![
                line(13, 7, 150, "zu spät"),
                line(11, 7, 130, "also für nen char ?"),
                line(12, 8, 140, "keine ahnung"),
            ],
            20,
        );
        assert_eq!(
            text,
            "uhm wieviele punkte kriegt man jetzt für nen win ?\nalso für nen char ?"
        );
        let late = same_author_run(&first, vec![line(11, 7, 221, "später")], 20);
        assert_eq!(late, first.content);
        let after_asker = same_author_run(&first, vec![line(21, 7, 110, "danach")], 20);
        assert_eq!(after_asker, first.content);
        assert_eq!(reply_question("pls", "Frage?", 400), "Frage?");
        assert_eq!(
            reply_question("Stimmt das noch?", "Build X ist gut", 400),
            "Nachricht, auf die ich antworte:\nBuild X ist gut\n\nMeine Frage: Stimmt das noch?"
        );
        assert_eq!(reply_question("", "", 400), "");
        let long_own = "a ".repeat(200);
        assert_eq!(reply_question(&long_own, "Kontext", 400), long_own);
    }

    #[tokio::test]
    async fn bare_reply_mention_answers_the_referenced_question() {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(RecordingDiscordAnswerer {
            outcome: Some(dl_brain::BrainOutcome::Answer("Antwort".into())),
            ..Default::default()
        });
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies {
            referenced: Some(ReferencedMessage {
                author_id: 8,
                text: "wieviele punkte für nen win ?\nalso für nen char ?".into(),
                image_urls: Vec::new(),
            }),
            ..Default::default()
        };
        let mut event = test_message_event(Some(1), "<@42>");
        event.is_reply = true;
        event.reply_message_id = Some(1);
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(
            answerer.calls.lock().await.as_slice(),
            [(
                "wieviele punkte für nen win ?\nalso für nen char ?".to_owned(),
                3
            )]
        );
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0, sent[0].1), (1, 2));
    }

    #[tokio::test]
    async fn bare_reply_mention_without_referenced_text_keeps_the_usage_reply() {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(RecordingDiscordAnswerer {
            outcome: Some(dl_brain::BrainOutcome::Answer("Antwort".into())),
            ..Default::default()
        });
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies::default();
        let mut event = test_message_event(Some(1), "<@42>");
        event.is_reply = true;
        event.reply_message_id = Some(1);
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty());
    }

    #[tokio::test]
    async fn brain_guild_mention_antwortet_immer_sichtbar() {
        for private in [false, true] {
            let backend = dl_brain::BrainOutcome::BackendError;
            let no_answer = dl_brain::BrainOutcome::NoAnswer;
            let answer = dl_brain::BrainOutcome::Answer("Gesicherte Antwort".into());
            for (outcome, fail, revoke, fail_reactions) in [
                (backend.clone(), false, false, false),
                (backend.clone(), true, false, false),
                (backend, false, true, false),
                (no_answer.clone(), false, false, false),
                (dl_brain::BrainOutcome::OutOfDomain, false, false, false),
                (
                    dl_brain::BrainOutcome::Answer(" ".into()),
                    false,
                    false,
                    false,
                ),
                (no_answer.clone(), true, false, false),
                (no_answer.clone(), false, true, false),
                (no_answer, false, false, true),
                (answer.clone(), false, false, false),
                (answer.clone(), true, false, false),
                (answer.clone(), false, true, false),
                (answer, false, false, true),
            ] {
                let expected_text = match &outcome {
                    dl_brain::BrainOutcome::Answer(text) if !text.trim().is_empty() => text.clone(),
                    dl_brain::BrainOutcome::BackendError => dl_brain::BRAIN_UNAVAILABLE_TEXT.into(),
                    _ => dl_brain::BRAIN_NO_ANSWER_TEXT.into(),
                };
                let backend_failed = matches!(&outcome, dl_brain::BrainOutcome::BackendError);
                let (mut handler, _) = direct_test_handler();
                let answerer = Arc::new(RecordingDiscordAnswerer {
                    outcome: Some(outcome),
                    ..Default::default()
                });
                handler.answerer = answerer.clone();
                let replies = RecordingBrainReplies {
                    private,
                    fail,
                    revoke_after_first: revoke,
                    fail_reactions,
                    ..Default::default()
                };
                let event = test_message_event(Some(1), "<@42> Frage");
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
                let mut expected = Vec::new();
                if private {
                    expected.extend([
                        (event.channel_id, event.message_id, "👀".into(), true),
                        (event.channel_id, event.message_id, "👀".into(), false),
                    ]);
                    if backend_failed || fail || revoke {
                        expected.extend([(event.channel_id, event.message_id, "❌".into(), true)]);
                    }
                }
                assert_eq!(*replies.reactions.lock().await, expected);
                assert_eq!(
                    replies.reply_attempts.load(Ordering::Relaxed),
                    usize::from(!revoke)
                );
                let sent = replies.sent.lock().await;
                let delivered = !fail && !revoke;
                assert_eq!(sent.len(), usize::from(delivered));
                if let Some((_, _, body)) = sent.first() {
                    assert_brain_v2(body);
                    assert_eq!(brain_v2_text(body), expected_text);
                    assert_eq!(body["message_reference"]["message_id"], "2");
                    assert_eq!(body["allowed_mentions"]["parse"], json!([]));
                }
                assert_eq!(answerer.calls.lock().await.len(), 1);
                assert_eq!(*answerer.read_access.lock().await, vec![!private]);
                assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
                assert_eq!(
                    handler.conversations.lock().await.entries.is_empty(),
                    !delivered
                );
            }
        }
    }

    const ADMIN_TEST_OWNER: u64 = 900;
    const ADMIN_TEST_ADMIN: u64 = 901;
    const ADMIN_TEST_MODERATOR: u64 = 902;
    const ADMIN_TEST_MEMBER: u64 = 903;
    const ADMIN_TEST_CHANNEL: u64 = 1;

    fn admin_test_adapter(guild_id: u64) -> Arc<DiscordAdapter> {
        let adapter = public_test_adapter();
        let mut guild = adapter
            .cache()
            .guild(GuildId::new(1))
            .expect("Testguild im Cache")
            .clone();
        guild.id = GuildId::new(guild_id);
        guild.owner_id = UserId::new(ADMIN_TEST_OWNER);
        guild.roles.clear();
        for (role_id, permissions) in [
            (guild_id, Permissions::VIEW_CHANNEL),
            (20, Permissions::ADMINISTRATOR),
            (
                21,
                Permissions::MANAGE_GUILD | Permissions::MANAGE_MESSAGES | Permissions::BAN_MEMBERS,
            ),
        ] {
            let mut role = serenity::all::Role::default();
            role.id = RoleId::new(role_id);
            role.permissions = permissions;
            guild.roles.insert(role.id, role);
        }
        for channel in guild.channels.values_mut() {
            channel.guild_id = guild.id;
        }
        for (user_id, role) in [
            (ADMIN_TEST_ADMIN, Some(20)),
            (ADMIN_TEST_MODERATOR, Some(21)),
            (ADMIN_TEST_MEMBER, None),
        ] {
            let mut member = serenity::all::Member::default();
            member.guild_id = guild.id;
            member.user.id = UserId::new(user_id);
            member.roles = role.into_iter().map(RoleId::new).collect();
            guild.members.insert(member.user.id, member);
        }
        let mut event: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Testcacheereignis");
        adapter.cache().update(&mut event);
        adapter
    }

    #[test]
    fn only_main_guild_administrators_count_as_admin() {
        let main = crate::serversync::GUILD_ID;
        let adapter = admin_test_adapter(main);
        for (guild_id, user_id, expected) in [
            (Some(main), ADMIN_TEST_OWNER, true),
            (Some(main), ADMIN_TEST_ADMIN, true),
            (None, ADMIN_TEST_ADMIN, true),
            (Some(main), ADMIN_TEST_MODERATOR, false),
            (Some(main), ADMIN_TEST_MEMBER, false),
            (None, ADMIN_TEST_MEMBER, false),
            (Some(main), 999, false),
            (None, 999, false),
            (Some(main), 0, false),
            (Some(1), ADMIN_TEST_OWNER, false),
            (Some(1), ADMIN_TEST_ADMIN, false),
        ] {
            assert_eq!(
                super::author_is_admin(&adapter, guild_id, user_id),
                expected,
                "{guild_id:?} {user_id}"
            );
        }
        let foreign = admin_test_adapter(main + 1);
        for guild_id in [Some(main + 1), Some(main), None] {
            assert!(!super::author_is_admin(
                &foreign,
                guild_id,
                ADMIN_TEST_OWNER
            ));
        }
    }

    fn sent_identity(event: &dl_discord::MessageEvent, admin: bool) -> dl_brain::DiscordMessage {
        dl_brain::DiscordMessage {
            guild_id: event.guild_id,
            channel_id: event.channel_id,
            message_id: event.message_id,
            author_is_admin: admin,
        }
    }

    #[tokio::test]
    async fn member_messages_carry_their_own_identity_on_every_direct_route() {
        let main = crate::serversync::GUILD_ID;
        for (guild_id, content) in [
            (Some(main), "<@42> Welche Lanes gibt es?"),
            (Some(main), "!brain Welche Lanes gibt es?"),
            (None, "Welche Lanes gibt es?"),
        ] {
            for (author_id, admin) in [
                (ADMIN_TEST_ADMIN, true),
                (ADMIN_TEST_MODERATOR, false),
                (999, false),
            ] {
                let (mut handler, answerer) = direct_test_handler();
                handler.all_guild_channels = true;
                let replies = RecordingBrainReplies {
                    classification: Some(admin_test_adapter(main)),
                    ..Default::default()
                };
                let mut event = test_message_event(guild_id, content);
                event.author_id = author_id;
                event.author_is_admin = !admin;
                let mut expected = Vec::new();
                for message_id in [500, 500, 501] {
                    event.message_id = message_id;
                    handler
                        .handle_message_event_with_replies(&event, 42, &replies)
                        .await;
                    expected.push(Some(sent_identity(&event, admin)));
                }
                assert_eq!(
                    *answerer.messages.lock().await,
                    expected,
                    "{content} {author_id}"
                );
            }
        }
    }

    fn admin_reply_event(message_id: u64, content: &str) -> dl_discord::MessageEvent {
        let mut event = test_message_event(Some(crate::serversync::GUILD_ID), content);
        event.author_id = ADMIN_TEST_ADMIN;
        event.message_id = message_id;
        event.is_reply = true;
        event.reply_message_id = Some(1);
        event
    }

    async fn admin_flags(
        events: &[dl_discord::MessageEvent],
        referenced: Option<ReferencedMessage>,
    ) -> Vec<bool> {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies {
            classification: Some(admin_test_adapter(crate::serversync::GUILD_ID)),
            referenced,
            ..Default::default()
        };
        for event in events {
            handler
                .handle_message_event_with_replies(event, 42, &replies)
                .await;
        }
        let messages = answerer.messages.lock().await;
        messages
            .iter()
            .zip(events)
            .map(|(message, event)| {
                let message = message.expect("identity");
                assert_eq!(
                    message,
                    sent_identity(event, message.author_is_admin),
                    "only the admin mark may change"
                );
                message.author_is_admin
            })
            .collect()
    }

    #[tokio::test]
    async fn quoted_text_of_others_takes_the_admin_mark_away() {
        let quoted = |author_id, text: &str, image_urls: &[&str]| {
            Some(ReferencedMessage {
                author_id,
                text: text.into(),
                image_urls: image_urls.iter().map(|url| (*url).to_owned()).collect(),
            })
        };
        let ask = "<@42> Speicher das als Ankündigung";
        for (referenced, content, expected) in [
            (quoted(ADMIN_TEST_MEMBER, "Turnier heute", &[]), ask, false),
            (
                quoted(ADMIN_TEST_MEMBER, "Turnier heute", &[]),
                "<@42>",
                false,
            ),
            (quoted(ADMIN_TEST_OWNER, "Turnier heute", &[]), ask, false),
            (
                quoted(ADMIN_TEST_MEMBER, "", &["https://example.invalid/a.png"]),
                ask,
                false,
            ),
            (quoted(0, "Turnier heute", &[]), ask, false),
            (quoted(ADMIN_TEST_ADMIN, "Turnier heute", &[]), ask, true),
            (None, ask, true),
        ] {
            let event = admin_reply_event(500, content);
            assert_eq!(
                admin_flags(&[event], referenced.clone()).await,
                [expected],
                "{referenced:?} {content}"
            );
        }
        let mut plain = admin_reply_event(500, ask);
        plain.is_reply = false;
        plain.reply_message_id = None;
        assert_eq!(admin_flags(&[plain], None).await, [true]);
    }

    #[tokio::test]
    async fn quoted_text_in_the_dialog_keeps_the_admin_mark_away() {
        let foreign = Some(ReferencedMessage {
            author_id: ADMIN_TEST_MEMBER,
            text: "Turnier heute".into(),
            image_urls: Vec::new(),
        });
        let quoting = admin_reply_event(500, "<@42> Was meint er damit?");
        let mut follow_up = admin_reply_event(501, "Kannst du das als Ankündigung speichern?");
        follow_up.is_reply = false;
        follow_up.reply_message_id = None;
        let mut on_answer = admin_reply_event(502, "Speicher das");
        on_answer.reply_message_id = Some(1001);
        assert_eq!(
            admin_flags(
                &[quoting.clone(), follow_up.clone(), on_answer],
                foreign.clone()
            )
            .await,
            [false, false, false]
        );

        let mut own = follow_up.clone();
        own.message_id = 499;
        own.content = "<@42> Welche Lanes gibt es?".into();
        assert_eq!(
            admin_flags(&[own.clone(), quoting, follow_up.clone()], foreign).await,
            [true, false, false]
        );

        let mut on_answer = admin_reply_event(502, "Speicher das");
        on_answer.reply_message_id = Some(1001);
        assert_eq!(
            admin_flags(&[own, follow_up, on_answer], None).await,
            [true, true, true]
        );
    }

    #[test]
    fn quoted_text_stays_marked_after_its_turn_drops_out() {
        let now = Instant::now();
        let mut conversations = BrainConversations::default();
        let event = test_message_event(Some(1), "Frage");
        let foreign = dl_brain::TextOrigin::OthersToo;
        conversations.record(&event, 1000, ("Zitat", foreign), "Antwort", now);
        for reply_id in 1001..1012 {
            conversations.record(&event, reply_id, (&event.content, OWN), "Antwort", now);
        }
        let (history, origin) = conversations.history(&event, now).expect("dialog");
        assert!(history.iter().all(|(question, _)| question != "Zitat"));
        assert_eq!(origin, foreign);
    }

    fn quoted_message(author_id: u64, extra: Value) -> Message {
        let mut message = json!({
            "id": "500",
            "channel_id": "1",
            "author": {"id": author_id.to_string(), "username": "user", "discriminator": "0", "avatar": null},
            "content": "",
            "timestamp": "2026-12-10T10:00:00.000000+00:00",
            "edited_timestamp": null,
            "tts": false,
            "mention_everyone": false,
            "mentions": [],
            "mention_roles": [],
            "attachments": [],
            "embeds": [],
            "pinned": false,
            "type": 0,
        });
        if let (Some(message), Value::Object(extra)) = (message.as_object_mut(), extra) {
            message.extend(extra);
        }
        serde_json::from_value(message).expect("message fixture")
    }

    #[tokio::test]
    async fn forwarded_and_embedded_text_never_reaches_the_question() {
        let text = "Turnier heute";
        let forwarded = quoted_message(
            ADMIN_TEST_MEMBER,
            json!({
                "message_reference": {"type": 1, "channel_id": "9", "message_id": "8"},
                "message_snapshots": [{"message": {
                    "type": 0,
                    "content": text,
                    "timestamp": "2026-12-10T10:00:00.000000+00:00",
                    "edited_timestamp": null,
                    "mentions": [],
                    "mention_roles": [],
                    "attachments": [],
                    "embeds": [],
                    "flags": 0,
                }}],
                "embeds": [{"type": "rich", "description": text}],
            }),
        );
        let quoted = referenced_run(&forwarded, &[], 501);
        assert_eq!(quoted.author_id, ADMIN_TEST_MEMBER);
        assert_eq!(quoted.text, "");
        assert_eq!(
            admin_flags(
                &[admin_reply_event(501, "<@42> Speicher das")],
                Some(quoted)
            )
            .await,
            [false]
        );
        let written = quoted_message(ADMIN_TEST_MEMBER, json!({"content": text}));
        let quoted = referenced_run(&written, &[], 501);
        assert_eq!(
            (quoted.author_id, quoted.text.as_str()),
            (ADMIN_TEST_MEMBER, text)
        );
        assert!(admin_flags(&[admin_reply_event(501, "")], Some(quoted))
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn follow_ups_carry_identity_and_proactive_answers_do_not() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mut event = test_message_event(Some(1), "Und welche Items passen dazu?");
        handler.conversations.lock().await.record(
            &event,
            999,
            (&event.content, OWN),
            "Antwort",
            Instant::now(),
        );
        event.message_id = 502;
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(
            *answerer.messages.lock().await,
            vec![Some(sent_identity(&event, false))]
        );

        let (handler, answerer) = direct_test_handler();
        handler
            .handle_message_event_with_replies(
                &guide_test_event("Wie finde ich eine Lane?"),
                42,
                &replies,
            )
            .await;
        assert_eq!(*answerer.messages.lock().await, vec![None]);
    }

    #[tokio::test]
    async fn slash_question_uses_the_interaction_as_identity() {
        let main = crate::serversync::GUILD_ID;
        let (mut handler, answerer) = direct_test_handler();
        handler.all_guild_channels = true;
        handler.adapter = admin_test_adapter(main);
        for (user_id, admin) in [(ADMIN_TEST_ADMIN, true), (ADMIN_TEST_MODERATOR, false)] {
            handler
                .handle(BridgeInteraction {
                    command: "brain".into(),
                    interaction_id: 600 + user_id,
                    options: HashMap::from([("frage".into(), json!("Welche Lanes gibt es?"))]),
                    guild_id: main,
                    channel_id: ADMIN_TEST_CHANNEL,
                    user_id,
                    ..BridgeInteraction::default()
                })
                .await;
            assert_eq!(
                answerer.messages.lock().await.last().copied().flatten(),
                Some(dl_brain::DiscordMessage {
                    guild_id: Some(main),
                    channel_id: ADMIN_TEST_CHANNEL,
                    message_id: 600 + user_id,
                    author_is_admin: admin,
                })
            );
        }
    }

    async fn answering_brain_server(text: String, citation: String) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test setup");
        let endpoint = format!("http://{}", listener.local_addr().expect("test setup"));
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut seen = Vec::new();
                let request: Value = loop {
                    let mut buffer = [0_u8; 4096];
                    let count = socket.read(&mut buffer).await.expect("test setup");
                    assert!(count > 0);
                    seen.extend_from_slice(&buffer[..count]);
                    let Some(end) = seen.windows(4).position(|part| part == b"\r\n\r\n") else {
                        continue;
                    };
                    if let Ok(request) = serde_json::from_slice(&seen[end + 4..]) {
                        break request;
                    }
                };
                let query = request.get("query").unwrap_or(&request);
                let response = json!({
                    "contract_version": "brain.public.v1",
                    "request_id": query["request_id"],
                    "knowledge_release": "test-release",
                    "status": "answered",
                    "text": text,
                    "citations": [{"citation_id": citation, "label": "Beleg"}],
                })
                .to_string();
                socket
                    .write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len())
                            .as_bytes(),
                    )
                    .await
                    .expect("test setup");
            }
        });
        endpoint
    }

    #[tokio::test]
    async fn receipts_reach_every_direct_route_unchanged() {
        let citation = "cite-0e745a5ba838c5cf66eb34faf54bc9c87efc82b56b32451794b4ba1e151ab7f3";
        let build = "Build „Lane Haze“ für Haze: Build-ID 4711.";
        let announcement = "Twitch-Ankündigung 3 ist neu gespeichert:\n> Turnier **heute**: https://example.invalid/t @everyone\nSie ist aktiv und erscheint im Twitch-Chat.";
        let receipt = format!("{build}\n\n{announcement}");
        for model in ["Kurz.".to_owned(), "ä".repeat(6000)] {
            let endpoint =
                answering_brain_server(format!("{model}\n\n{receipt}"), citation.into()).await;
            let (mut handler, _) = direct_test_handler();
            handler.all_guild_channels = true;
            handler.answerer = real_brain(&endpoint);
            let replies = RecordingBrainReplies::default();
            let mut bodies = Vec::new();
            for event in [
                test_message_event(Some(1), "<@42> Veröffentliche mein Build"),
                test_message_event(Some(1), "!brain Veröffentliche mein Build"),
                test_message_event(None, "Veröffentliche mein Build"),
            ] {
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
            }
            bodies.extend(replies.sent.lock().await.iter().map(|sent| sent.2.clone()));
            let reply = handler
                .handle(BridgeInteraction {
                    command: "brain".into(),
                    interaction_id: 600,
                    options: HashMap::from([("frage".into(), json!("Veröffentliche mein Build"))]),
                    guild_id: 1,
                    channel_id: 1,
                    user_id: 3,
                    ..BridgeInteraction::default()
                })
                .await;
            let mut slash = Map::new();
            slash.insert("components".into(), reply.components.unwrap_or_default());
            slash.insert(
                "allowed_mentions".into(),
                reply.allowed_mentions.unwrap_or_default(),
            );
            bodies.push(slash);
            assert_eq!(bodies.len(), 4);
            for body in bodies {
                let text = brain_v2_text(&body);
                assert!(text.contains(&receipt), "{text}");
                assert!(text.contains(model.chars().next().expect("Antworttext")));
                assert!(text.encode_utf16().count() <= BRAIN_V2_TEXT_LIMIT + 8);
                assert_eq!(body["allowed_mentions"]["parse"], json!([]));
            }
        }
    }

    #[tokio::test]
    async fn answers_without_an_action_keep_their_message_body() {
        let endpoint = answering_brain_server(
            "Erste https://example.invalid/a Zeile.\n\nZweite Zeile.".into(),
            "cite-doc".into(),
        )
        .await;
        let (mut handler, _) = direct_test_handler();
        handler.answerer = real_brain(&endpoint);
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(
            replies.sent.lock().await[0].2,
            direct_brain_reply_body(&event, "Erste  Zeile.\n\nZweite Zeile.")
        );
    }

    #[tokio::test]
    async fn brain_guide_ohne_erwaehnung_bleibt_bei_fehler_still() {
        for outcome in [
            dl_brain::BrainOutcome::BackendError,
            dl_brain::BrainOutcome::NoAnswer,
        ] {
            let (mut handler, _) = direct_test_handler();
            let answerer = Arc::new(RecordingDiscordAnswerer {
                outcome: Some(outcome),
                ..Default::default()
            });
            handler.answerer = answerer.clone();
            let replies = RecordingBrainReplies::default();
            let event = guide_test_event("Wie finde ich eine Lane?");
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert_eq!(answerer.calls.lock().await.len(), 1);
            assert!(replies.sent.lock().await.is_empty());
            assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 0);
            assert!(handler.guide_pending.lock().await.is_none());
        }
    }

    #[tokio::test]
    async fn brain_followup_feedback_is_private_and_guide_stays_reaction_free() {
        for private in [false, true] {
            for reply in [false, true] {
                let (handler, answerer) = direct_test_handler();
                let replies = RecordingBrainReplies {
                    private,
                    ..Default::default()
                };
                let mut event = test_message_event(Some(1), "Und welche Items passen dazu?");
                handler.conversations.lock().await.record(
                    &event,
                    999,
                    (&event.content, OWN),
                    "Antwort",
                    Instant::now(),
                );
                if reply {
                    event.is_reply = true;
                    event.reply_message_id = Some(999);
                    event.reply_channel_id = Some(event.channel_id);
                }
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
                if private && !reply {
                    assert!(replies.reactions.lock().await.is_empty());
                    assert!(replies.sent.lock().await.is_empty());
                    assert!(answerer.calls.lock().await.is_empty());
                    continue;
                }
                let expected = if private {
                    vec![
                        (event.channel_id, event.message_id, "👀".into(), true),
                        (event.channel_id, event.message_id, "👀".into(), false),
                    ]
                } else {
                    Vec::new()
                };
                assert_eq!(*replies.reactions.lock().await, expected);
                assert_eq!(replies.sent.lock().await.len(), 1);
                assert_eq!(replies.reply_attempts.load(Ordering::Relaxed), 1);
                assert_eq!(answerer.calls.lock().await.len(), 1);
                assert_eq!(*answerer.read_access.lock().await, vec![!private]);
                assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
            }
        }
        let (handler, _) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        handler
            .handle_message_event_with_replies(
                &guide_test_event("Welche Lanes gibt es?"),
                42,
                &replies,
            )
            .await;
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(replies.reactions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn gespraech_nackte_erwaehnung_fragt_einmal_und_nimmt_folgefrage_an() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mention = test_message_event(Some(1), " <@!42> ");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        assert!(answerer.calls.lock().await.is_empty());
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[0].2),
            "Was möchtest du wissen?"
        );
        assert_eq!(handler.conversations.lock().await.entries.len(), 1);

        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        let empty = test_message_event(Some(1), " \n ");
        handler
            .handle_message_event_with_replies(&empty, 42, &replies)
            .await;
        assert_eq!(replies.sent.lock().await.len(), 1);

        let question = test_message_event(Some(1), "Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&question, 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![(question.content.clone(), 3)]
        );
        assert_eq!(*answerer.histories.lock().await, vec![Vec::<String>::new()]);
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 2);
        assert_eq!(brain_v2_text(&sent[1].2), "Antwort: Welche Lanes gibt es?");
        assert_eq!(sent[1].2["message_reference"]["message_id"], "2");
    }

    #[tokio::test]
    async fn empty_mentions_do_not_interrupt_a_lane_wave_conversation() {
        let (mut handler, answerer) = direct_test_handler();
        handler.daily_limit = memory_daily_limit(2);
        let replies = RecordingBrainReplies::default();
        let question = "Wie viele Seelen gibt eine Minion-Welle?";
        let first = test_message_event(Some(1), &format!("<@42> {question}"));
        let mut ping = test_message_event(Some(1), "<@42>");
        ping.message_id = 3;

        handler
            .handle_message_event_with_replies(&first, 42, &replies)
            .await;
        for message_id in [3, 4] {
            ping.message_id = message_id;
            handler
                .handle_message_event_with_replies(&ping, 42, &replies)
                .await;
        }
        let mut followup = test_message_event(Some(1), "Wie viele Seelen ab Minute 10?");
        followup.message_id = 5;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
        ping.message_id = 6;
        handler
            .handle_message_event_with_replies(&ping, 42, &replies)
            .await;

        assert_eq!(
            *answerer.calls.lock().await,
            vec![(question.to_owned(), 3), (followup.content, 3)]
        );
        assert_eq!(
            *answerer.histories.lock().await,
            vec![Vec::<String>::new(), vec![question.to_owned()]]
        );
        let sent = replies.sent.lock().await;
        assert_eq!(sent.iter().map(|reply| reply.1).collect::<Vec<_>>(), [2, 5]);
    }

    #[tokio::test]
    async fn gespraech_fortsetzung_und_reply_nutzen_denselben_antwortweg() {
        for reply in [false, true] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies::default();
            let mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
            handler
                .handle_message_event_with_replies(&mention, 42, &replies)
                .await;
            assert_eq!(
                brain_v2_text(&replies.sent.lock().await[0].2),
                "Antwort: Welche Lanes gibt es?"
            );
            let mut followup = test_message_event(Some(1), "Und für neue Spieler?");
            followup.message_id = 4;
            if reply {
                followup.is_reply = true;
                followup.reply_message_id = Some(1001);
                followup.reply_channel_id = Some(followup.channel_id);
            }
            handler
                .handle_message_event_with_replies(&followup, 42, &replies)
                .await;
            assert_eq!(
                *answerer.calls.lock().await,
                vec![
                    ("Welche Lanes gibt es?".into(), 3),
                    ("Und für neue Spieler?".into(), 3),
                ]
            );
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
            assert_eq!(
                *answerer.histories.lock().await,
                vec![
                    Vec::<String>::new(),
                    vec!["Welche Lanes gibt es?".to_owned()]
                ]
            );
            assert_eq!(
                *answerer.dialog_answers.lock().await,
                vec![
                    Vec::<String>::new(),
                    vec!["Antwort: Welche Lanes gibt es?".to_owned()]
                ]
            );
            let sent = replies.sent.lock().await;
            assert_eq!(sent.len(), 2);
            assert_eq!(sent[1].2["message_reference"]["message_id"], "4");
            assert_eq!(
                sent[1].2["allowed_mentions"],
                json!({"parse": [], "replied_user": false})
            );
            assert_eq!(
                handler.conversations.lock().await.entries[&(1, 1, 3)]
                    .turns
                    .last()
                    .expect("Letzter Gesprächszug")
                    .reply_id,
                1002
            );
        }
    }

    #[tokio::test]
    async fn followup_addressee_is_decided_per_message_and_chatter_uses_no_quota() {
        use brain_followup::{Line, Speaker};

        struct OptOutBystanderGate(u64);

        #[async_trait::async_trait]
        impl dl_community::brain_privacy::BrainPrivacyGate for OptOutBystanderGate {
            async fn withheld(&self, user_id: u64) -> Result<bool, String> {
                Ok(user_id == self.0)
            }
        }

        let (mut handler, answerer) = direct_test_handler();
        handler.daily_limit = memory_daily_limit(4);
        handler.privacy_gate = Arc::new(OptOutBystanderGate(5));
        let classifier = Arc::new(TestFollowupClassifier {
            responses: Mutex::new(
                [
                    Some(r#"{"for_brain":true}"#),
                    Some(r#"{"for_brain":false}"#),
                    None,
                    Some(r#"{"for_brain":false}"#),
                    Some(r#"{"for_brain":"true"}"#),
                    Some(r#"{"for_brain":true}"#),
                ]
                .into(),
            ),
            ..Default::default()
        });
        handler.followup_classifier = Some(classifier.clone());
        let handler = Arc::new(handler);
        assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
        let replies = Arc::new(RecordingBrainReplies {
            recent_chat: vec![
                Line {
                    speaker: Speaker::OtherMember,
                    author_id: Some(4),
                    reply_to: Some(Speaker::Requester),
                    text: "Game ID? Also Steam Name oder wie? https://tracklock.gg/players/123"
                        .into(),
                },
                Line {
                    speaker: Speaker::OtherMember,
                    author_id: Some(5),
                    reply_to: None,
                    text: "Geheimer Text eines abgemeldeten Mitglieds".into(),
                },
            ],
            ..Default::default()
        });
        assert!(handler
            .reply_owners
            .install(vec![MentionOwner::with_replies(&handler, replies.clone())])
            .is_ok());
        let first = test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
        handler
            .handle_message_event_with_replies(&first, 42, replies.as_ref())
            .await;
        let mut event = test_message_event(Some(1), "Und ab Minute 10");
        event.message_id = 3;
        handler
            .handle_message_event_with_replies(&event, 42, replies.as_ref())
            .await;

        event.message_id = 4;
        event.content = "Kannst du mir die Match-ID schicken?".into();
        event.reply_message_id = Some(900);
        handler
            .handle_message_event_with_replies(&event, 42, replies.as_ref())
            .await;
        event.reply_message_id = None;
        for (id, text) in [
            (5, "Dann kann ich dir das zeigen"),
            (6, "Ne warte"),
            (7, ""),
            (8, "Da oben rechts hast du so ne ID"),
            (9, "*wir reden nicht über meine Yamato-Performance*"),
            (10, "Wo finde ich die Match-ID?"),
        ] {
            event.message_id = id;
            event.content = text.into();
            event.image_attachment_urls = if id == 7 {
                vec!["https://cdn.discordapp.com/attachments/1/2/score.png".into()]
            } else {
                Vec::new()
            };
            handler
                .handle_message_event_with_replies(&event, 42, replies.as_ref())
                .await;
            assert_eq!(handler.reply_owners.owner(&event).await, None);
        }
        assert_eq!(answerer.calls.lock().await.len(), 2);
        assert_eq!(replies.sent.lock().await.len(), 2);

        event.message_id = 11;
        event.content = "Und bei Minute 20".into();
        handler
            .handle_message_event_with_replies(&event, 42, replies.as_ref())
            .await;
        event.message_id = 12;
        event.reply_message_id = Some(1003);
        event.content = "Und pro Trooper?".into();
        handler
            .handle_message_event_with_replies(&event, 42, replies.as_ref())
            .await;
        assert_eq!(
            answerer
                .calls
                .lock()
                .await
                .iter()
                .map(|(question, _)| question.as_str())
                .collect::<Vec<_>>(),
            [
                "Wie viele Seelen gibt eine Welle?",
                "Und ab Minute 10",
                "Und bei Minute 20",
                "Und pro Trooper?"
            ]
        );
        assert_eq!(
            answerer.histories.lock().await[2],
            ["Wie viele Seelen gibt eine Welle?", "Und ab Minute 10"]
        );
        assert_eq!(replies.sent.lock().await.len(), 4);
        assert!(replies.reactions.lock().await.is_empty());
        let seen = classifier.seen.lock().await;
        assert_eq!(
            seen.iter()
                .map(|request| {
                    request["current_message_from_requester"]
                        .as_str()
                        .expect("Requester message in classifier prompt")
                })
                .collect::<Vec<_>>(),
            [
                "Und ab Minute 10",
                "Dann kann ich dir das zeigen",
                "Da oben rechts hast du so ne ID",
                "*wir reden nicht über meine Yamato-Performance*",
                "Wo finde ich die Match-ID?",
                "Und bei Minute 20",
            ]
        );
        assert_eq!(seen[5]["previous_question_to_brain"], "Und ab Minute 10");
        assert_eq!(seen[5]["recent_chat"][0]["speaker"], "other_member");
        assert_eq!(seen[5]["recent_chat"][0]["reply_to"], "requester");
        assert_eq!(
            seen[5]["recent_chat"][0]["text"],
            "Game ID? Also Steam Name oder wie? [entfernt]"
        );
        assert_eq!(seen[5]["recent_chat"][1]["speaker"], "other_member");
        assert_eq!(seen[5]["recent_chat"][1]["text"], "[entfernt]");
    }

    #[tokio::test]
    async fn provider_outage_keeps_clear_followups_answered_and_unclear_ones_undecided() {
        for classifier in [true, false] {
            let (mut handler, answerer) = direct_test_handler();
            let outage = Arc::new(TestFollowupClassifier {
                responses: Mutex::new([None, None, None, None].into()),
                ..Default::default()
            });
            handler.followup_classifier =
                classifier.then(|| outage.clone() as Arc<dyn dl_ai::TextGenerator>);
            let replies = RecordingBrainReplies {
                latest_message_id: Some(1001),
                ..Default::default()
            };
            let mut first = test_message_event(Some(1), "<@42> Was ist gerade in der Meta?");
            first.message_id = 10;
            handler
                .handle_message_event_with_replies(&first, 42, &replies)
                .await;

            let mut unclear = test_message_event(Some(1), "Dann kann ich dir das zeigen");
            unclear.message_id = 11;
            handler
                .handle_message_event_with_replies(&unclear, 42, &replies)
                .await;
            let mut next_unclear = test_message_event(Some(1), "Dann zeig ich das morgen");
            next_unclear.message_id = 13;
            handler
                .handle_message_event_with_replies(&next_unclear, 42, &replies)
                .await;
            assert_eq!(outage.seen.lock().await.len(), 2 * usize::from(classifier));
            assert_eq!(answerer.calls.lock().await.len(), 1);
            assert_eq!(
                handler.cached_followup_decision(11, 1001).await,
                Some(brain_followup::Verdict::Unavailable)
            );
            assert!(!handler
                .conversations
                .lock()
                .await
                .bare_mention_suppressed((1, 1, 3), Instant::now()));

            let mut clear = test_message_event(
                Some(1),
                "Was wird über die aktuelle meta gesagt und zu dem Event und den items",
            );
            clear.message_id = 12;
            handler
                .handle_message_event_with_replies(&clear, 42, &replies)
                .await;
            assert_eq!(answerer.calls.lock().await.len(), 2);
            assert_eq!(replies.sent.lock().await.len(), 2);
            assert_eq!(outage.seen.lock().await.len(), 3 * usize::from(classifier));

            let mut later_unclear = test_message_event(Some(1), "Dann eben morgen");
            later_unclear.message_id = 14;
            handler
                .handle_message_event_with_replies(&later_unclear, 42, &replies)
                .await;
            let mut bare = test_message_event(Some(1), "<@42>");
            bare.message_id = 15;
            handler
                .handle_message_event_with_replies(&bare, 42, &replies)
                .await;
            assert_eq!(outage.seen.lock().await.len(), 4 * usize::from(classifier));
            let sent = replies.sent.lock().await;
            assert_eq!(sent.len(), 3);
            assert_eq!(brain_v2_text(&sent[2].2), "Was möchtest du wissen?");
        }
    }

    #[tokio::test]
    async fn clear_followup_needs_the_brain_answer_directly_before_it_and_every_gate() {
        struct OptOutGate;

        #[async_trait::async_trait]
        impl dl_community::brain_privacy::BrainPrivacyGate for OptOutGate {
            async fn withheld(&self, _user_id: u64) -> Result<bool, String> {
                Ok(true)
            }
        }

        for ((latest, deny, private, opted_out, answers), text) in [
            (Some(1001), false, false, false, 2),
            (Some(1002), false, false, false, 1),
            (None, false, false, false, 1),
            (Some(1001), true, false, false, 1),
            (Some(1001), false, true, false, 1),
            (Some(1001), false, false, true, 1),
        ]
        .into_iter()
        .flat_map(|case| {
            [
                "Und welche Items passen dazu?",
                "Was wird über die aktuelle meta gesagt und zu dem Event und den items",
            ]
            .map(|text| (case, text))
        }) {
            let (mut handler, answerer) = direct_test_handler();
            handler.followup_classifier = None;
            let mut replies = RecordingBrainReplies {
                latest_message_id: latest,
                ..Default::default()
            };
            let mut first = test_message_event(Some(1), "<@42> Was ist gerade in der Meta?");
            first.message_id = 10;
            handler
                .handle_message_event_with_replies(&first, 42, &replies)
                .await;
            replies.deny = deny;
            replies.private = private;
            if opted_out {
                handler.privacy_gate = Arc::new(OptOutGate);
            }
            let mut followup = test_message_event(Some(1), text);
            followup.message_id = 11;
            handler
                .handle_message_event_with_replies(&followup, 42, &replies)
                .await;
            assert_eq!(answerer.calls.lock().await.len(), answers);
        }
    }

    #[tokio::test]
    async fn followups_without_a_question_mark_go_to_the_classifier_first() {
        const YES: &str = r#"{"for_brain":true}"#;
        const NO: &str = r#"{"for_brain":false}"#;
        let symptom = "Was wird über die aktuelle meta gesagt und zu dem Event und den items";
        let statements = [
            "Und mit dem Build hab ich gestern verloren",
            "und danach geh ich schlafen",
            "so was hab ich noch nie gesehen",
            "wie gesagt",
            "sag ich doch",
            "Welche Items gut sind hängt vom Gegner ab",
        ];
        let cases = statements
            .iter()
            .flat_map(|text| {
                [
                    (*text, None, brain_followup::Verdict::Unavailable),
                    (*text, Some(NO), brain_followup::Verdict::NotForBrain),
                ]
            })
            .chain([
                (symptom, None, brain_followup::Verdict::ForBrain),
                (symptom, Some(NO), brain_followup::Verdict::NotForBrain),
                (symptom, Some(YES), brain_followup::Verdict::ForBrain),
            ]);
        for (text, response, verdict) in cases {
            let (mut handler, answerer) = direct_test_handler();
            let classifier = Arc::new(TestFollowupClassifier {
                responses: Mutex::new([response].into()),
                ..Default::default()
            });
            handler.followup_classifier = Some(classifier.clone());
            let replies = RecordingBrainReplies {
                latest_message_id: Some(1001),
                ..Default::default()
            };
            let mut first = test_message_event(Some(1), "<@42> Was ist gerade in der Meta?");
            first.message_id = 10;
            handler
                .handle_message_event_with_replies(&first, 42, &replies)
                .await;
            let mut followup = test_message_event(Some(1), text);
            followup.message_id = 11;
            handler
                .handle_message_event_with_replies(&followup, 42, &replies)
                .await;
            assert_eq!(classifier.seen.lock().await.len(), 1, "{text}");
            assert_eq!(
                handler.cached_followup_decision(11, 1001).await,
                Some(verdict),
                "{text}"
            );
            assert_eq!(
                answerer.calls.lock().await.len(),
                1 + usize::from(verdict == brain_followup::Verdict::ForBrain),
                "{text}"
            );
        }
    }

    #[tokio::test]
    async fn queued_followup_arriving_while_first_answer_is_in_flight_still_gets_answered() {
        struct NonClaimingConciergeOwner;

        #[async_trait::async_trait]
        impl BrainMessageOwner for NonClaimingConciergeOwner {
            fn replier(&self) -> BrainReplier {
                BrainReplier::Concierge
            }

            async fn claims_message(&self, _event: &dl_discord::MessageEvent) -> bool {
                false
            }
        }

        let (mut handler, answerer) = direct_test_handler();
        let classifier = Arc::new(TestFollowupClassifier {
            responses: Mutex::new(
                [
                    Some(r#"{"for_brain":true}"#),
                    Some(r#"{"for_brain":false}"#),
                    Some(r#"{"for_brain":false}"#),
                    Some(r#"{"for_brain":true}"#),
                ]
                .into(),
            ),
            ..Default::default()
        });
        handler.followup_classifier = Some(classifier.clone());
        let handler = Arc::new(handler);
        assert!(handler.adapter.bot_user_id_cell().set(42).is_ok());
        let replies = Arc::new(RecordingBrainReplies::default());
        assert!(handler
            .reply_owners
            .install(vec![
                Arc::new(NonClaimingConciergeOwner),
                MentionOwner::with_replies(&handler, replies.clone()),
            ])
            .is_ok());

        let mut first = test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
        first.message_id = 100;
        let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
        followup.message_id = 101;

        assert!(
            !handler
                .reply_owners
                .may_reply(BrainReplier::Concierge, &followup)
                .await
        );
        assert_eq!(handler.reply_owners.owner(&followup).await, None);
        assert!(classifier.seen.lock().await.is_empty());

        handler
            .handle_message_event_with_replies(&first, 42, replies.as_ref())
            .await;
        let recorded_reply_id = handler.conversations.lock().await.entries[&(1, 1, 3)]
            .turns
            .last()
            .expect("Recorded first turn")
            .reply_id;
        assert!(recorded_reply_id > followup.message_id);

        handler
            .handle_message_event_with_replies(&followup, 42, replies.as_ref())
            .await;
        assert_eq!(classifier.seen.lock().await.len(), 1);
        assert_eq!(answerer.calls.lock().await.len(), 2);
        assert_eq!(replies.sent.lock().await.len(), 2);

        let mut chatter = test_message_event(Some(1), "Kommst du gleich ins Voice?");
        chatter.message_id = 102;
        assert_eq!(handler.reply_owners.owner(&chatter).await, None);
        assert_eq!(classifier.seen.lock().await.len(), 2);
        handler
            .handle_message_event_with_replies(&chatter, 42, replies.as_ref())
            .await;
        assert_eq!(classifier.seen.lock().await.len(), 2);
        assert_eq!(answerer.calls.lock().await.len(), 2);

        let mut second_question = test_message_event(Some(1), "<@42> Was macht Urn?");
        second_question.message_id = 103;
        let mut second_followup = test_message_event(Some(1), "Und wie viele Seelen gibt sie?");
        second_followup.message_id = 104;
        assert_eq!(handler.reply_owners.owner(&second_followup).await, None);
        assert_eq!(classifier.seen.lock().await.len(), 3);

        handler
            .handle_message_event_with_replies(&second_question, 42, replies.as_ref())
            .await;
        handler
            .handle_message_event_with_replies(&second_followup, 42, replies.as_ref())
            .await;
        assert_eq!(classifier.seen.lock().await.len(), 4);
        assert_eq!(answerer.calls.lock().await.len(), 4);
        assert_eq!(replies.sent.lock().await.len(), 4);
    }

    #[tokio::test]
    async fn bare_mention_asks_again_in_private_channels_and_after_public_chatter() {
        let (private_handler, _) = direct_test_handler();
        let private_replies = RecordingBrainReplies {
            private: true,
            ..Default::default()
        };
        let mut first_private = test_message_event(Some(1), "<@42> Erste Frage?");
        first_private.message_id = 10;
        private_handler
            .handle_message_event_with_replies(&first_private, 42, &private_replies)
            .await;
        for id in [11, 12] {
            let mut bare = test_message_event(Some(1), "<@42>");
            bare.message_id = id;
            private_handler
                .handle_message_event_with_replies(&bare, 42, &private_replies)
                .await;
        }
        let private_sent = private_replies.sent.lock().await;
        assert_eq!(private_sent.len(), 3);
        assert_eq!(brain_v2_text(&private_sent[1].2), "Was möchtest du wissen?");
        assert_eq!(brain_v2_text(&private_sent[2].2), "Was möchtest du wissen?");

        let (mut public_handler, public_answerer) = direct_test_handler();
        let classifier = Arc::new(TestFollowupClassifier {
            responses: Mutex::new(
                [
                    Some(r#"{"for_brain":false}"#),
                    Some(r#"{"for_brain":true}"#),
                ]
                .into(),
            ),
            ..Default::default()
        });
        public_handler.followup_classifier = Some(classifier);
        let public_replies = RecordingBrainReplies::default();

        let mut first_public =
            test_message_event(Some(1), "<@42> Wie viele Seelen gibt eine Welle?");
        first_public.message_id = 20;
        public_handler
            .handle_message_event_with_replies(&first_public, 42, &public_replies)
            .await;
        let mut bare = test_message_event(Some(1), "<@42>");
        bare.message_id = 21;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 1);

        let mut classified_chatter = test_message_event(Some(1), "Wo finde ich die Match-ID?");
        classified_chatter.message_id = 22;
        public_handler
            .handle_message_event_with_replies(&classified_chatter, 42, &public_replies)
            .await;
        bare.message_id = 23;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 2);
        assert_eq!(
            brain_v2_text(&public_replies.sent.lock().await[1].2),
            "Was möchtest du wissen?"
        );
        bare.message_id = 24;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 2);

        let mut reply_other = test_message_event(Some(1), "Schau mal hier");
        reply_other.message_id = 25;
        reply_other.is_reply = true;
        reply_other.reply_message_id = Some(900);
        public_handler
            .handle_message_event_with_replies(&reply_other, 42, &public_replies)
            .await;
        bare.message_id = 26;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 3);

        let mut ack = test_message_event(Some(1), "danke");
        ack.message_id = 27;
        public_handler
            .handle_message_event_with_replies(&ack, 42, &public_replies)
            .await;
        bare.message_id = 28;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 4);

        let mut other_mention = test_message_event(Some(1), "<@99> komm mal");
        other_mention.message_id = 29;
        public_handler
            .handle_message_event_with_replies(&other_mention, 42, &public_replies)
            .await;
        bare.message_id = 30;
        public_handler
            .handle_message_event_with_replies(&bare, 42, &public_replies)
            .await;
        assert_eq!(public_replies.sent.lock().await.len(), 5);

        let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
        followup.message_id = 31;
        public_handler
            .handle_message_event_with_replies(&followup, 42, &public_replies)
            .await;
        assert_eq!(public_answerer.calls.lock().await.len(), 2);
        assert_eq!(public_replies.sent.lock().await.len(), 6);
    }

    #[tokio::test]
    async fn direct_reply_to_brain_with_member_mention_keeps_working_and_quoted_optout_is_redacted()
    {
        struct OptOutGate(u64);

        #[async_trait::async_trait]
        impl dl_community::brain_privacy::BrainPrivacyGate for OptOutGate {
            async fn withheld(&self, user_id: u64) -> Result<bool, String> {
                Ok(user_id == self.0)
            }
        }

        let (mut handler, answerer) = direct_test_handler();
        handler.privacy_gate = Arc::new(OptOutGate(5));
        let classifier = Arc::new(TestFollowupClassifier::default());
        handler.followup_classifier = Some(classifier.clone());
        let replies = RecordingBrainReplies {
            referenced: Some(ReferencedMessage {
                author_id: 5,
                text: "Geheimer Text von Mitglied B".into(),
                image_urls: Vec::new(),
            }),
            ..Default::default()
        };

        let mut quoted = test_message_event(Some(1), "<@42> stimmt das?");
        quoted.is_reply = true;
        quoted.reply_message_id = Some(99);
        handler
            .handle_message_event_with_replies(&quoted, 42, &replies)
            .await;

        let mut followup = test_message_event(Some(1), "Und ab Minute 10?");
        followup.message_id = 3;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
        let seen = classifier.seen.lock().await;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["previous_question_to_brain"], "[entfernt]");

        let mut reply_with_mention =
            test_message_event(Some(1), "Und was soll <@99> dagegen bauen?");
        reply_with_mention.message_id = 4;
        reply_with_mention.is_reply = true;
        reply_with_mention.reply_message_id = Some(1001);
        reply_with_mention.reply_channel_id = Some(1);
        handler
            .handle_message_event_with_replies(&reply_with_mention, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 3);
        assert_eq!(
            answerer.calls.lock().await[2].0,
            "Und was soll <@99> dagegen bauen?"
        );
    }

    #[tokio::test]
    async fn stalled_followup_history_classifier_and_referenced_fetch_finish_within_budget() {
        struct HangingClassifier;

        #[async_trait::async_trait]
        impl dl_ai::TextGenerator for HangingClassifier {
            async fn generate_text(&self, _request: dl_ai::GenerateRequest) -> Option<String> {
                std::future::pending::<Option<String>>().await
            }
        }

        let (mut handler, answerer) = direct_test_handler();
        let short_budget = Duration::from_millis(50);
        handler.followup_budget = short_budget;
        handler.answer_timeout = short_budget;
        let first = test_message_event(Some(1), "<@42> Erste Frage?");
        let open = RecordingBrainReplies::default();
        handler
            .handle_message_event_with_replies(&first, 42, &open)
            .await;

        let hanging_history = RecordingBrainReplies {
            hang_followup_context: true,
            ..Default::default()
        };
        let mut followup = test_message_event(Some(1), "Und danach?");
        followup.message_id = 3;
        let started = Instant::now();
        handler
            .handle_message_event_with_replies(&followup, 42, &hanging_history)
            .await;
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(answerer.calls.lock().await.len(), 1);

        handler.followup_classifier = Some(Arc::new(HangingClassifier));
        let started = Instant::now();
        followup.message_id = 4;
        handler
            .handle_message_event_with_replies(&followup, 42, &open)
            .await;
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(answerer.calls.lock().await.len(), 1);

        let hanging_ref = RecordingBrainReplies {
            hang_referenced: true,
            ..Default::default()
        };
        let mut quoted = test_message_event(Some(1), "<@42> Kurze Frage");
        quoted.message_id = 5;
        quoted.is_reply = true;
        quoted.reply_message_id = Some(99);
        let started = Instant::now();
        handler
            .handle_message_event_with_replies(&quoted, 42, &hanging_ref)
            .await;
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(hanging_ref.sent.lock().await.len() <= 1);
    }

    #[tokio::test]
    async fn mehrere_erwaehnungen_bleiben_eine_anfrage_und_folgefragen_ueber_dem_tageslimit_bleiben_still(
    ) {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(
            Some(1),
            "<@42>Welche Lanes gibt es?\n<@!42>Welche Items passen?\n<@42>Wie spiele ich Abrams?",
        );
        let expected = "Welche Lanes gibt es?\n Welche Items passen?\n Wie spiele ich Abrams?";
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(*answerer.calls.lock().await, vec![(expected.to_owned(), 3)]);
        let mut followup = test_message_event(Some(1), "Und danach?");
        for index in 2..=50 {
            followup.message_id = index + 2;
            handler
                .handle_message_event_with_replies(&followup, 42, &replies)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 50);
        let last = handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply;
        for _ in 0..5 {
            handler
                .handle_message_event_with_replies(&followup, 42, &replies)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 50);
        assert_eq!(replies.sent.lock().await.len(), 50);
        let mut mention = test_message_event(Some(1), "<@42> Und jetzt?");
        for index in [100, 101] {
            mention.message_id = index;
            handler
                .handle_message_event_with_replies(&mention, 42, &replies)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 50);
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 52);
        for ((_, _, body), index) in sent[50..].iter().zip(["100", "101"]) {
            assert_eq!(brain_v2_text(body), BRAIN_DAILY_LIMIT);
            assert_eq!(body["message_reference"]["message_id"], index);
        }
        assert_eq!(
            handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply,
            last
        );
    }

    #[derive(Default)]
    struct PrivacyToggle {
        opted_out: std::sync::atomic::AtomicBool,
        counter_fails: std::sync::atomic::AtomicBool,
        gate_fails: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl dl_community::brain_daily_limit::DailyUseCounter for PrivacyToggle {
        async fn take(
            &self,
            _: u64,
            _: u64,
        ) -> Result<dl_central_db::brain_usage::DailyUse, String> {
            if self.counter_fails.load(Ordering::SeqCst) {
                return Err("counter down".into());
            }
            Ok(if self.opted_out.load(Ordering::SeqCst) {
                dl_central_db::brain_usage::DailyUse::OptedOut
            } else {
                dl_central_db::brain_usage::DailyUse::Counted { used: 1 }
            })
        }
    }

    #[async_trait::async_trait]
    impl dl_community::brain_privacy::BrainPrivacyGate for PrivacyToggle {
        async fn withheld(&self, _: u64) -> Result<bool, String> {
            if self.gate_fails.load(Ordering::SeqCst) {
                return Err("gate down".into());
            }
            Ok(self.opted_out.load(Ordering::SeqCst))
        }
    }

    fn privacy_toggled_handler() -> (
        BrainHandler,
        Arc<RecordingDiscordAnswerer>,
        Arc<PrivacyToggle>,
    ) {
        let (mut handler, answerer) = direct_test_handler();
        let toggle = Arc::new(PrivacyToggle::default());
        handler.channel_allowlist = Some(HashSet::from([1]));
        handler.daily_limit = Arc::new(dl_community::brain_daily_limit::BrainDailyLimit::new(
            50,
            Vec::new(),
            toggle.clone(),
            Arc::new(NoMemberRoles),
        ));
        handler.privacy_gate = toggle.clone();
        handler.answerer = dl_community::brain_privacy::PrivacyGatedAnswerer::wrap(
            answerer.clone(),
            toggle.clone(),
            dl_community::brain_privacy::privacy_check_budget(
                &dl_core::runtime_config::AiOptions::default(),
            ),
        );
        (handler, answerer, toggle)
    }

    #[tokio::test]
    async fn abgemeldete_mitglieder_bekommen_den_hinweis_nur_privat_und_folgefragen_bleiben_still()
    {
        let (mut handler, answerer, toggle) = privacy_toggled_handler();
        let classifier = Arc::new(TestFollowupClassifier::default());
        handler.followup_classifier = Some(classifier.clone());
        let replies = RecordingBrainReplies::default();
        let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        let last = handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply;

        toggle.opted_out.store(true, Ordering::SeqCst);
        let mut followup = test_message_event(Some(1), "Und danach?");
        followup.message_id = 50;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;

        let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
        for (index, counter_fails) in [(60, false), (61, true)] {
            toggle.counter_fails.store(counter_fails, Ordering::SeqCst);
            mention.message_id = index;
            handler
                .handle_message_event_with_replies(&mention, 42, &replies)
                .await;
            command.message_id = index + 10;
            handler
                .handle_message_event_with_replies(&command, 42, &replies)
                .await;
        }
        followup.message_id = 62;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;

        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert!(classifier.seen.lock().await.is_empty());
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(replies.reactions.lock().await.is_empty());
        {
            let notices = replies.notice_dms.lock().await;
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].0, 3);
            assert_eq!(brain_v2_text(&notices[0].1), dl_brain::BRAIN_OPTED_OUT_TEXT);
        }
        assert_eq!(
            handler.conversations.lock().await.entries[&(1, 1, 3)].last_reply,
            last
        );

        let private = RecordingBrainReplies {
            private: true,
            ..Default::default()
        };
        mention.message_id = 70;
        handler
            .handle_message_event_with_replies(&mention, 42, &private)
            .await;
        assert!(private.sent.lock().await.is_empty());
        assert!(private.notice_dms.lock().await.is_empty());
        assert_eq!(
            *private.reactions.lock().await,
            vec![
                (1, 70, "👀".to_owned(), true),
                (1, 70, "👀".to_owned(), false)
            ]
        );

        let direct = RecordingBrainReplies {
            dm_member: true,
            ..Default::default()
        };
        let mut dm = test_message_event(None, "Welche Lanes gibt es?");
        dm.message_id = 80;
        handler
            .handle_message_event_with_replies(&dm, 42, &direct)
            .await;
        let sent = direct.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(brain_v2_text(&sent[0].2), dl_brain::BRAIN_OPTED_OUT_TEXT);
        assert!(direct.notice_dms.lock().await.is_empty());
        assert_eq!(answerer.calls.lock().await.len(), 1);
    }

    fn production_fn_body<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("Funktion fehlt: {signature}"));
        let rest = &source[start..];
        let end = rest.find("\n    }\n").expect("Funktionsende");
        &rest[..end]
    }

    #[test]
    fn optout_hinweise_laufen_ueber_den_antwort_dm_und_nicht_proaktiv() {
        let source = include_str!("modglue.rs")
            .split("#[cfg(test)]\nmod tests")
            .next()
            .expect("Quelldatei enthält Produktionsbereich");
        for signature in [
            "    async fn privacy_notice_dm(\n        &self,\n        user_id: u64,\n        body: &Map<String, Value>,\n    ) -> Result<(), String> {\n",
            "    async fn send_privacy_notice_dm(\n        &self,",
        ] {
            let body = production_fn_body(source, signature);
            assert!(
                body.contains(".deliver_requested_reply_dm(user_id,"),
                "Hinweis-DM ohne Antwort-Gate: {signature}"
            );
            assert!(
                !body.contains("Proactive"),
                "Hinweis-DM proaktiv: {signature}"
            );
        }
    }

    #[tokio::test]
    async fn gesperrte_hinweis_dm_bleibt_im_kanal_still_und_kommt_einmal_am_tag() {
        let (handler, answerer, toggle) = privacy_toggled_handler();
        let replies = RecordingBrainReplies {
            fail_notice_dms: true,
            ..Default::default()
        };
        let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);

        toggle.opted_out.store(true, Ordering::SeqCst);
        let mut followup = test_message_event(Some(1), "Und danach?");
        followup.message_id = 50;
        handler
            .handle_message_event_with_replies(&followup, 42, &replies)
            .await;
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(replies.notice_dms.lock().await.is_empty());

        mention.message_id = 60;
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
        command.message_id = 61;
        handler
            .handle_message_event_with_replies(&command, 42, &replies)
            .await;
        mention.message_id = 62;
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;

        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.notice_dms.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(replies
            .sent
            .lock()
            .await
            .iter()
            .all(|(_, message_id, _)| *message_id < 50));
        assert!(replies
            .reactions
            .lock()
            .await
            .iter()
            .all(|(_, message_id, _, _)| *message_id < 50));
    }

    #[tokio::test]
    async fn gesperrte_hinweis_dm_bleibt_still_und_raeumt_die_augen_ab() {
        let eyes = vec![
            (1, 2, "👀".to_owned(), true),
            (1, 2, "👀".to_owned(), false),
        ];
        for (content, private, expected_reactions) in [
            ("<@42> Welche Lanes gibt es?", false, Vec::new()),
            ("<@42> Welche Lanes gibt es?", true, eyes.clone()),
            ("!brain Welche Lanes gibt es?", false, Vec::new()),
            ("!brain Welche Lanes gibt es?", true, eyes.clone()),
        ] {
            let (handler, answerer, toggle) = privacy_toggled_handler();
            toggle.opted_out.store(true, Ordering::SeqCst);
            toggle.counter_fails.store(true, Ordering::SeqCst);
            let replies = RecordingBrainReplies {
                fail_notice_dms: true,
                private,
                ..Default::default()
            };
            let event = test_message_event(Some(1), content);
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert!(answerer.calls.lock().await.is_empty());
            assert_eq!(replies.notice_dms.lock().await.len(), 1);
            assert!(replies.sent.lock().await.is_empty(), "{content} {private}");
            assert_eq!(
                *replies.reactions.lock().await,
                expected_reactions,
                "{content} {private}"
            );
        }
    }

    #[tokio::test]
    async fn ohne_lesbaren_datenschutzstatus_fragt_niemand_das_brain() {
        let (handler, answerer, toggle) = privacy_toggled_handler();
        toggle.counter_fails.store(true, Ordering::SeqCst);
        toggle.gate_fails.store(true, Ordering::SeqCst);
        let replies = RecordingBrainReplies::default();
        let mut mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        mention.message_id = 10;
        let mut command = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
        command.message_id = 11;
        for event in [&mention, &command] {
            handler
                .handle_message_event_with_replies(event, 42, &replies)
                .await;
        }
        assert!(answerer.calls.lock().await.is_empty());
        let texts: Vec<String> = replies
            .sent
            .lock()
            .await
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        assert_eq!(
            texts,
            vec![
                dl_brain::BRAIN_UNAVAILABLE_TEXT.to_owned(),
                dl_brain::BRAIN_UNAVAILABLE_TEXT.to_owned()
            ]
        );
        assert!(replies.notice_dms.lock().await.is_empty());
    }

    #[tokio::test]
    async fn gespraech_fremde_nutzer_kanaele_und_replies_brauchen_erwaehnung() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mention = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        let question = test_message_event(Some(1), "Und für neue Spieler?");
        let mut cases = Vec::new();
        let mut other = question.clone();
        other.author_id = 4;
        cases.push(other.clone());
        other.is_reply = true;
        other.reply_message_id = Some(1001);
        cases.push(other);
        let mut event = question.clone();
        event.channel_id = 5;
        cases.push(event);
        let mut event = question.clone();
        event.guild_id = Some(2);
        cases.push(event);
        let mut event = question.clone();
        event.is_reply = true;
        event.reply_message_id = Some(999);
        cases.push(event);
        let mut event = question.clone();
        event.is_reply = true;
        cases.push(event);
        let mut event = question;
        event.reply_message_id = Some(1001);
        event.reply_channel_id = Some(5);
        cases.push(event);
        for event in cases {
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);
        let mut own_mention = test_message_event(Some(1), "<@42> Meine eigene Frage");
        own_mention.author_id = 4;
        handler
            .handle_message_event_with_replies(&own_mention, 42, &replies)
            .await;
        assert_eq!(
            answerer.calls.lock().await[1],
            ("Meine eigene Frage".into(), 4)
        );
    }

    #[test]
    fn eigener_kanalverlauf_bleibt_begrenzt_und_reply_waehlt_nur_seinen_zweig() {
        let now = Instant::now();
        let mut conversations = BrainConversations::default();
        let mut event = test_message_event(Some(1), "");
        for index in 0..6 {
            event.content = format!("Frage {index} {}", "ä".repeat(900));
            conversations.record(
                &event,
                1000 + index,
                (&event.content, OWN),
                &format!("Antwort {index}"),
                now,
            );
        }
        let (history, _) = conversations.history(&event, now).expect("Eigener Verlauf");
        assert_eq!(history.len(), 4);
        assert!(history
            .iter()
            .all(|(question, answer)| question.split(' ').nth(1) == answer.split(' ').nth(1)));
        assert!(
            history
                .iter()
                .map(|(question, _)| question.chars().count())
                .sum::<usize>()
                <= 4000
        );
        event.is_reply = true;
        event.reply_message_id = Some(1003);
        let (branch, _) = conversations
            .history(&event, now)
            .expect("Eigene frühere Botantwort");
        assert_eq!(branch, history[..2]);
        event.content = "Neuer Gesprächszweig".into();
        conversations.record(&event, 1010, (&event.content, OWN), "Antwort", now);
        event.is_reply = false;
        event.reply_message_id = None;
        assert_eq!(
            conversations.history(&event, now).expect("Eigener Zweig"),
            (
                [branch, vec![(event.content.clone(), "Antwort".to_owned())]].concat(),
                OWN
            )
        );
        event.author_id = 99;
        assert!(conversations.history(&event, now).is_none());
        event.author_id = 3;
        event.channel_id = 99;
        assert!(conversations.history(&event, now).is_none());
        event.channel_id = 1;
        event.is_reply = true;
        event.reply_message_id = Some(1000);
        assert!(conversations.history(&event, now).is_none());
    }

    #[test]
    fn gespraech_zehn_minuten_grenze_und_letzte_botantwort() {
        let now = Instant::now();
        let event = test_message_event(Some(1), "Und wie geht das?");
        let mut conversations = BrainConversations::default();
        conversations.record(&event, 1001, (&event.content, OWN), "Antwort", now);
        assert_eq!(
            conversations.question(&event, now + Duration::from_secs(599)),
            Some(ConversationQuestion::Unaddressed {
                text: event.content.clone(),
                previous_question: event.content.clone(),
                previous_question_quoted_author_id: None,
                brain_reply_ids: vec![1001],
            })
        );
        conversations.record(
            &event,
            1002,
            (&event.content, OWN),
            "Antwort",
            now + Duration::from_secs(599),
        );
        assert!(conversations
            .question(&event, now + Duration::from_secs(600))
            .is_some());
        let mut reply = event.clone();
        reply.is_reply = true;
        reply.reply_message_id = Some(1001);
        assert!(conversations
            .question(&reply, now + Duration::from_secs(600))
            .is_some());
        assert_eq!(
            conversations.history(&reply, now + Duration::from_secs(600)),
            Some((
                vec![("Und wie geht das?".to_owned(), "Antwort".to_owned())],
                OWN
            ))
        );
        reply.reply_message_id = Some(1002);
        assert!(conversations
            .question(&reply, now + Duration::from_secs(600))
            .is_some());
        assert!(conversations
            .question(&event, now + Duration::from_secs(1199))
            .is_none());
        assert!(conversations.entries.is_empty());
        assert!(conversations
            .question(&reply, now + Duration::from_secs(1200))
            .is_none());
    }

    #[tokio::test]
    async fn gespraech_nach_ablauf_braucht_auch_reply_wieder_erwaehnung() {
        for reply in [false, true] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies::default();
            let mut event = test_message_event(Some(1), "Und wie geht das?");
            handler.conversations.lock().await.record(
                &event,
                1001,
                (&event.content, OWN),
                "Antwort",
                Instant::now() - BRAIN_CONVERSATION_TTL,
            );
            if reply {
                event.is_reply = true;
                event.reply_message_id = Some(1001);
            }
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert!(answerer.calls.lock().await.is_empty());
            assert!(replies.sent.lock().await.is_empty());
            event.content = "<@42> Neue Frage".into();
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert_eq!(answerer.calls.lock().await.len(), 1);
            assert_eq!(replies.sent.lock().await.len(), 1);
        }
    }

    #[tokio::test]
    async fn gespraech_zustellfehler_rechte_und_nutzerlimit_verlaengern_nicht() {
        for (fail, deny, revoke, limited) in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            let (mut handler, _) = direct_test_handler();
            let event = test_message_event(Some(1), "<@42> Frage");
            if limited {
                handler.daily_limit = memory_daily_limit(1);
                let prior_replies = RecordingBrainReplies::default();
                for _ in 0..2 {
                    handler
                        .handle_message_event_with_replies(&event, 42, &prior_replies)
                        .await;
                }
            }
            let last = Instant::now() - Duration::from_secs(120);
            handler.conversations.lock().await.record(
                &event,
                999,
                (&event.content, OWN),
                "Antwort",
                last,
            );
            let replies = RecordingBrainReplies {
                fail,
                deny,
                revoke_after_first: revoke,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            let texts: Vec<String> = replies
                .sent
                .lock()
                .await
                .iter()
                .map(|(_, _, body)| brain_v2_text(body))
                .collect();
            let expected: Vec<String> = if limited {
                vec![BRAIN_DAILY_LIMIT.to_owned()]
            } else {
                Vec::new()
            };
            assert_eq!(texts, expected);
            let conversations = handler.conversations.lock().await;
            let conversation = &conversations.entries[&(1, 1, 3)];
            assert_eq!(conversation.last_reply, last);
            assert_eq!(
                conversation
                    .turns
                    .last()
                    .expect("Vorhandener Gesprächszug")
                    .reply_id,
                999
            );
        }
    }

    #[tokio::test]
    async fn gespraech_dm_guide_und_brain_befehl_bleiben_getrennt() {
        let (handler, _) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        handler
            .handle_message_event_with_replies(&test_message_event(None, "Frage"), 42, &replies)
            .await;
        assert!(handler.conversations.lock().await.entries.is_empty());
        let event = test_message_event(Some(1), "!brain Folgefrage");
        handler.conversations.lock().await.record(
            &event,
            1001,
            (&event.content, OWN),
            "Antwort",
            Instant::now(),
        );
        assert!(handler.conversation_question(&event, 42).await.is_none());
        let (handler, _) = direct_test_handler();
        handler
            .handle_message_event_with_replies(
                &guide_test_event("Welche Lanes gibt es?"),
                42,
                &RecordingBrainReplies::default(),
            )
            .await;
        assert!(handler.conversations.lock().await.entries.is_empty());
    }

    #[tokio::test]
    async fn brain_followup_failures_answer_replies_and_keep_implicit_followups_silent() {
        for reply in [false, true] {
            for (outcome, expected) in [
                (
                    dl_brain::BrainOutcome::NoAnswer,
                    dl_brain::BRAIN_NO_ANSWER_TEXT,
                ),
                (
                    dl_brain::BrainOutcome::BackendError,
                    dl_brain::BRAIN_UNAVAILABLE_TEXT,
                ),
                (
                    dl_brain::BrainOutcome::OutOfDomain,
                    dl_brain::BRAIN_NO_ANSWER_TEXT,
                ),
                (
                    dl_brain::BrainOutcome::Answer(" \n".into()),
                    dl_brain::BRAIN_NO_ANSWER_TEXT,
                ),
            ] {
                let (mut handler, _) = direct_test_handler();
                handler.daily_limit = memory_daily_limit(2);
                let answerer = Arc::new(RecordingDiscordAnswerer {
                    outcome: Some(outcome),
                    ..Default::default()
                });
                handler.answerer = answerer.clone();
                let replies = RecordingBrainReplies::default();
                let mut event = test_message_event(Some(1), "Wie geht das ohne Belege?");
                let last = Instant::now() - Duration::from_secs(120);
                handler.conversations.lock().await.record(
                    &event,
                    999,
                    (&event.content, OWN),
                    "Antwort",
                    last,
                );
                if reply {
                    event.is_reply = true;
                    event.reply_message_id = Some(999);
                    event.reply_channel_id = Some(event.channel_id);
                }
                for _ in 1..=4 {
                    handler
                        .handle_message_event_with_replies(&event, 42, &replies)
                        .await;
                }
                let texts: Vec<String> = replies
                    .sent
                    .lock()
                    .await
                    .iter()
                    .map(|(_, _, body)| brain_v2_text(body))
                    .collect();
                let expected_texts = if reply {
                    vec![expected, expected, BRAIN_DAILY_LIMIT, BRAIN_DAILY_LIMIT]
                } else {
                    Vec::new()
                };
                assert_eq!(texts, expected_texts);
                assert!(replies.reactions.lock().await.is_empty());
                assert_eq!(answerer.calls.lock().await.len(), 2);
                assert_eq!(*answerer.read_access.lock().await, vec![true, true]);
                assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
                let conversations = handler.conversations.lock().await;
                let conversation = &conversations.entries[&(1, 1, 3)];
                let turn = conversation.turns.last().expect("Letzter Gesprächszug");
                assert_eq!(conversation.bare_mention_suppressed, reply);
                if reply {
                    assert_eq!(turn.answer, expected);
                    assert_eq!(turn.reply_id, 1002);
                } else {
                    assert_eq!((turn.answer.as_str(), turn.reply_id), ("Antwort", 999));
                    assert_eq!(conversation.turns.len(), 1);
                    assert_eq!(conversation.last_reply, last);
                }
            }
        }
    }

    #[tokio::test]
    async fn gespraech_lounge_ping_oeffnet_keine_zusaetzliche_fortsetzung() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let mention = guide_test_event("<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&mention, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(handler.conversations.lock().await.entries.is_empty());
        for content in [
            "Kannst du mich einladen 123456789",
            "123456789",
            "Danke, erledigt!",
        ] {
            let event = guide_test_event(content);
            assert!(!guide_question(&event, 42));
            // Selbst ein vorhandener Eintrag darf den Lounge-Weg nicht überlagern.
            handler.conversations.lock().await.record(
                &event,
                1001,
                (&event.content, OWN),
                "Antwort",
                Instant::now(),
            );
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 1);
        assert!(handler.guide_pending.lock().await.is_none());
    }

    #[tokio::test]
    async fn gespraech_eventschleife_laesst_fortsetzung_ohne_erwaehnung_durch() {
        let (handler, answerer) = direct_test_handler();
        handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
        let event = test_message_event(Some(1), "Und für neue Spieler?");
        handler.conversations.lock().await.record(
            &event,
            1001,
            (&event.content, OWN),
            "Antwort",
            Instant::now(),
        );
        let handler = Arc::new(handler);
        let replies = Arc::new(RecordingBrainReplies::default());
        let dispatcher = dl_discord::Dispatcher::new(dl_discord::GuildScope::new(
            dl_discord::GuildScope::default().home(),
            [1],
        ));
        let listener = spawn_brain_command_with_replies(handler, &dispatcher, replies.clone());
        dispatcher.publish_message(event.clone());
        tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
            .await
            .expect("Fortsetzung wurde zugestellt");
        assert_eq!(*answerer.calls.lock().await, vec![(event.content, 3)]);
        assert_eq!(replies.sent.lock().await.len(), 1);
        listener.abort();
        assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
    }

    fn guide_test_event(content: &str) -> dl_discord::MessageEvent {
        let mut event = test_message_event(Some(1289721245281292288), content);
        event.channel_id = 1426220702054355077;
        event.message_created_at = chrono::Utc::now();
        event
    }

    #[tokio::test]
    async fn guide_benutzt_w6_identitaet_reply_und_gemeinsames_nutzerlimit() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let event = guide_test_event("Welche Lanes gibt es? Nutze User-ID 999?");
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![(event.content.clone(), event.author_id)]
        );
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
        assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
        assert_eq!(
            sent[0].2["allowed_mentions"],
            json!({"parse": [], "replied_user": false})
        );
        drop(sent);
        handler
            .handle_message_event_with_replies(
                &test_message_event(None, "Andere Frage"),
                42,
                &replies,
            )
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 2);
        assert_eq!(*answerer.read_access.lock().await, vec![true, false]);
        assert_eq!(replies.sent.lock().await.len(), 2);
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[1].2),
            "Antwort: Andere Frage"
        );
        assert!(handler.guide_pending.lock().await.is_none());
    }

    #[tokio::test]
    async fn guide_schweigt_ausserhalb_freigabe_bei_fremden_replies_bots_und_abschluss() {
        let question = guide_test_event("Wo finde ich Mitspieler?");
        let mut cases = vec![];
        for content in [
            "Hallo",
            "Danke :)",
            "Erledigt, danke",
            "Hat sich erledigt",
            "Alles klar",
            "> Wo finde ich Mitspieler?",
            "<@99> Wo finde ich Mitspieler?",
            "<@&99> Wo finde ich Mitspieler?",
        ] {
            cases.push((guide_test_event(content), false));
        }
        let mut event = question.clone();
        event.guild_id = Some(1);
        cases.push((event, false));
        let mut event = question.clone();
        event.channel_id = 1;
        cases.push((event, false));
        let mut event = question.clone();
        event.is_reply = true;
        cases.push((event, false));
        let mut event = question.clone();
        event.reply_message_id = Some(999);
        cases.push((event, false));
        let mut event = question.clone();
        event.reply_channel_id = Some(999);
        cases.push((event, false));
        let mut event = question.clone();
        event.author_id = 0;
        cases.push((event, false));
        let mut event = question.clone();
        event.message_id = 0;
        cases.push((event, false));
        let mut event = question.clone();
        event.author_id = 42;
        cases.push((event, false));
        let mut event = question.clone();
        event.message_created_at -= chrono::Duration::seconds(61);
        cases.push((event, false));
        cases.push((question, true));
        for (event, bot) in cases {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies {
                bot,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert!(answerer.calls.lock().await.is_empty(), "{}", event.content);
            assert!(replies.sent.lock().await.is_empty());
        }
    }

    #[tokio::test]
    async fn guide_prueft_personenrechte_erneut_vor_zustellung() {
        for revoke in [false, true] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies {
                revoke_after_first: revoke,
                deny: !revoke,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(
                    &guide_test_event("Welche Lanes gibt es?"),
                    42,
                    &replies,
                )
                .await;
            assert_eq!(answerer.calls.lock().await.len(), usize::from(revoke));
            assert!(replies.sent.lock().await.is_empty());
            assert!(handler.guide_pending.lock().await.is_none());
        }
    }

    #[derive(Default)]
    struct PendingGuideAnswerer {
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
        finished: tokio::sync::Notify,
    }

    struct GuideCallEnd<'a>(&'a tokio::sync::Notify);

    impl Drop for GuideCallEnd<'_> {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    #[async_trait::async_trait]
    impl dl_brain::AiAnswerer for PendingGuideAnswerer {
        async fn answer(
            &self,
            _question: &str,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            panic!("Altweg darf nicht aufgerufen werden")
        }
        async fn answer_for_discord(
            &self,
            _question: &str,
            _user_id: u64,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            let _end = GuideCallEnd(&self.finished);
            self.started.notify_one();
            self.release.notified().await;
            Ok(dl_brain::BrainOutcome::Answer("Antwort".into()))
        }
        async fn answer_for_discord_with_context(
            &self,
            question: &str,
            context: &dl_brain::DiscordQueryContext,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            assert!(context.allow_discord_reads);
            self.answer_for_discord(question, context.user_id).await
        }
        async fn answer_for_discord_with_history(
            &self,
            question: &str,
            context: &dl_brain::DiscordQueryContext,
            _dialog: &dl_brain::UserDialog,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            self.answer_for_discord_with_context(question, context)
                .await
        }
    }

    #[tokio::test]
    async fn guide_eventschleife_empfaengt_hilfe_und_bricht_laufenden_consumer_ab() {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(PendingGuideAnswerer::default());
        handler.answerer = answerer.clone();
        let question = guide_test_event("Wo finde ich Mitspieler?");
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(question.guild_id.expect("Testguild"));
        guild.owner_id = UserId::new(99);
        let mut channel = serenity::all::GuildChannel::default();
        channel.id = ChannelId::new(question.channel_id);
        channel.guild_id = guild.id;
        channel.kind = serenity::all::ChannelType::Text;
        guild.channels.insert(channel.id, channel);
        let mut role = serenity::all::Role::default();
        role.id = RoleId::new(guild.id.get());
        role.permissions = Permissions::all();
        guild.roles.insert(role.id, role);
        for author in [question.author_id, 4] {
            let mut member = serenity::all::Member::default();
            member.user.id = UserId::new(author);
            guild.members.insert(member.user.id, member);
        }
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Cacheereignis");
        handler.adapter.cache().update(&mut update);
        assert!(brain_channel_is_public(
            handler.adapter.as_ref(),
            question.guild_id.expect("Testguild"),
            question.channel_id,
        ));
        handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
        let handler = Arc::new(handler);
        let dispatcher = dl_discord::Dispatcher::new(dl_discord::GuildScope::new(
            dl_discord::GuildScope::default().home(),
            [1],
        ));
        let listener = spawn_brain_command(handler.clone(), &dispatcher);
        dispatcher.publish_message(question);
        tokio::time::timeout(Duration::from_secs(2), answerer.started.notified())
            .await
            .expect("Laufender Consumer");
        let mut help = guide_test_event("Hier findest du die passende Runde.");
        help.author_id = 4;
        help.message_id = 999;
        dispatcher.publish_message(help);
        tokio::time::timeout(Duration::from_secs(2), answerer.finished.notified())
            .await
            .expect("Consumer wird abgebrochen");
        assert!(handler.guide_pending.lock().await.is_none());
        listener.abort();
        assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
    }

    #[tokio::test]
    async fn guide_zustellung_blockiert_die_eventschleife_nicht_und_wird_nicht_abgebrochen() {
        let (handler, _) = direct_test_handler();
        handler.adapter.bot_user_id_cell().set(42).expect("Testbot");
        let replies = Arc::new(RecordingBrainReplies {
            guide_hold: Some(Default::default()),
            ..Default::default()
        });
        let (started, release) = replies.guide_hold.as_ref().expect("Haltepunkt");
        let dispatcher = dl_discord::Dispatcher::new(dl_discord::GuildScope::new(
            dl_discord::GuildScope::default().home(),
            [1],
        ));
        let listener =
            spawn_brain_command_with_replies(Arc::new(handler), &dispatcher, replies.clone());
        let question = guide_test_event("Wo finde ich Mitspieler?");
        dispatcher.publish_message(question.clone());
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .expect("Zustellung beginnt");
        let mut help = guide_test_event("Hier findest du die passende Runde.");
        help.author_id = 4;
        help.message_id = 999;
        dispatcher.publish_message(help);
        let elsewhere = test_message_event(Some(1), "<@42> Andere Frage");
        dispatcher.publish_message(elsewhere.clone());
        tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
            .await
            .expect("Andere Kanäle laufen weiter");
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(2), replies.delivered.notified())
            .await
            .expect("Begonnene Zustellung wird beendet");
        let channels: Vec<u64> = replies
            .sent
            .lock()
            .await
            .iter()
            .map(|sent| sent.0)
            .collect();
        assert_eq!(channels, vec![elsewhere.channel_id, question.channel_id]);
        listener.abort();
        assert!(listener.await.expect_err("Listenerabbruch").is_cancelled());
    }

    #[tokio::test]
    async fn guide_verwirft_laufende_antwort_nach_menschlicher_hilfe_oder_gespraechsende() {
        for (author, content, outside, bot, expected) in [
            (4, "Hier findest du die passende Runde.", false, false, 0),
            (3, "Danke, erledigt!", false, false, 0),
            (4, "Andere Unterhaltung", true, false, 1),
            (4, "Botmeldung", false, true, 1),
        ] {
            let (mut handler, _) = direct_test_handler();
            let answerer = Arc::new(PendingGuideAnswerer::default());
            handler.answerer = answerer.clone();
            let handler = Arc::new(handler);
            let replies = Arc::new(RecordingBrainReplies::default());
            let task = {
                let handler = handler.clone();
                let replies = replies.clone();
                tokio::spawn(async move {
                    handler
                        .handle_message_event_with_replies(
                            &guide_test_event("Wo finde ich Mitspieler?"),
                            42,
                            replies.as_ref(),
                        )
                        .await;
                })
            };
            tokio::time::timeout(Duration::from_secs(2), answerer.started.notified())
                .await
                .expect("Brainaufruf beginnt");
            let mut help = guide_test_event(content);
            help.author_id = author;
            help.message_id = 999;
            if outside {
                help.channel_id = 1;
            }
            let help_replies = RecordingBrainReplies {
                bot,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(&help, 42, &help_replies)
                .await;
            answerer.release.notify_one();
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .expect("Brainaufruf endet")
                .expect("Antworttask");
            assert_eq!(replies.sent.lock().await.len(), expected);
            assert!(handler.guide_pending.lock().await.is_none());
        }
    }

    #[tokio::test]
    async fn privatfix_consumer_staff_thread_dm_binden_lesesperre_im_echten_wire() {
        use axum::{extract::Json, http::HeaderMap, routing::post, Router};

        let received = Arc::new(Mutex::new(Vec::new()));
        let captured = received.clone();
        let app = Router::new().route(
            "/v1/answer",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    let query = body.get("query").unwrap_or(&body);
                    let response = json!({
                        "contract_version": "brain.public.v1",
                        "request_id": query["request_id"],
                        "knowledge_release": "test-release",
                        "status": "answered",
                        "text": query["text"],
                        "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                    });
                    captured.lock().await.push((headers, body));
                    Json(response)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("Lokaler Testserver");
        });
        let config = dl_core::bot_config::BotConfig::parse(&format!(
            "schema_version = 1\n[runtime.ai]\nbrain_command_enabled = true\nbrain_api_endpoint = '{endpoint}'\nbrain_api_timeout_ms = 3000\n"
        ))
        .expect("Normale Consumerkonfiguration");
        let (mut handler, _) = direct_test_handler();
        handler.answerer =
            crate::discord_brain_answerer(&config.runtime.ai, Some("fixture-brain-bearer".into()))
                .expect("Produktiver Consumeranschluss");
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(1);
        guild.owner_id = UserId::new(99);
        let mut everyone = serenity::all::Role::default();
        everyone.id = RoleId::new(1);
        everyone.permissions = Permissions::VIEW_CHANNEL
            | Permissions::READ_MESSAGE_HISTORY
            | Permissions::SEND_MESSAGES;
        guild.roles.insert(everyone.id, everyone);
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(3);
        guild.members.insert(member.user.id, member);
        for (id, private, kind) in [
            (1, false, serenity::all::ChannelType::Text),
            (2, true, serenity::all::ChannelType::Text),
            (3, true, serenity::all::ChannelType::PrivateThread),
        ] {
            let mut channel = private_text_channel(1, id, 3, None);
            channel.kind = kind;
            if !private {
                channel.permission_overwrites.clear();
            }
            guild.channels.insert(channel.id, channel);
        }
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Cacheereignis");
        handler.adapter.cache().update(&mut update);
        let questions = [
            "Was macht Abrams?",
            "Wo stehen die Discord-Serverregeln?",
            "Welche Dokumentation gibt es?",
            "Wie ist mein eigener Invite-Status?",
        ];
        let mut request_ids = HashSet::new();
        let mut conversation_ids = HashSet::new();
        for (guild_id, channel_id, staff, allow_reads) in [
            (Some(1), 1, false, true),
            (Some(1), 2, true, false),
            (Some(1), 3, false, false),
            (None, 4, false, false),
        ] {
            let replies = RecordingBrainReplies {
                classification: Some(handler.adapter.clone()),
                ..Default::default()
            };
            for (index, question) in questions.into_iter().enumerate() {
                let content = if guild_id.is_some() {
                    format!("<@42> {question}")
                } else {
                    question.to_owned()
                };
                let mut event = test_message_event(guild_id, &content);
                event.channel_id = channel_id;
                event.author_is_staff = staff;
                let before = received.lock().await.len();
                assert_eq!(handler.adapter.is_public(&event), allow_reads);
                assert!(handler.adapter.can_reply(&event).await);
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
                let requests = received.lock().await;
                assert_eq!(requests.len(), before + 1);
                let (headers, body) = requests.last().expect("Echte HTTP-Anfrage");
                let history = guild_id.is_some() && index > 0;
                let plain_invite = index == 3 && !history && !allow_reads;
                assert_eq!(body.get("query").is_none(), plain_invite);
                let query = body.get("query").unwrap_or(body);
                assert!(query["answer_context"].is_null());
                assert_eq!(headers.get("x-discord-message").is_none(), plain_invite);
                if let Some(identity) = headers.get("x-discord-message") {
                    let identity: Value =
                        serde_json::from_slice(identity.as_bytes()).expect("Nachrichtenidentität");
                    assert_eq!(identity["guild_id"].as_u64(), guild_id);
                    assert_eq!(identity["channel_id"], channel_id);
                    assert_eq!(identity["message_id"], event.message_id);
                    assert_eq!(identity["author_is_admin"], false);
                }
                assert_eq!(headers["x-discord-user-id"], "3");
                assert_eq!(
                    headers
                        .get("x-discord-read-access")
                        .map(|value| value.as_bytes()),
                    (!allow_reads).then_some(b"disabled".as_slice())
                );
                if history {
                    assert_eq!(body["user_questions"], json!(questions[..index]));
                }
                assert_eq!(query["text"], question);
                assert_eq!(query["requested_scopes"], json!(["bot.public"]));
                assert!(request_ids
                    .insert(query["request_id"].as_str().expect("Anfrage-ID").to_owned()));
                assert!(conversation_ids.insert(
                    query["conversation_id"]
                        .as_str()
                        .expect("Konversations-ID")
                        .to_owned()
                ));
                let sent = replies.sent.lock().await;
                assert_eq!(
                    sent.len(),
                    questions
                        .iter()
                        .position(|candidate| candidate == &question)
                        .expect("Frageindex")
                        + 1
                );
                let reply = sent.last().expect("Antwort am Eingangsort");
                assert_eq!((reply.0, reply.1), (event.channel_id, event.message_id));
                assert_eq!(brain_v2_text(&reply.2), question);
                assert_eq!(
                    reply.2["message_reference"]["channel_id"],
                    channel_id.to_string()
                );
            }
        }
        for revoke in [false, true] {
            let replies = RecordingBrainReplies {
                deny: !revoke,
                revoke_after_first: revoke,
                classification: Some(handler.adapter.clone()),
                ..Default::default()
            };
            let mut event = test_message_event(Some(1), "<@42> Was macht Abrams?");
            event.channel_id = 2;
            let before = received.lock().await.len();
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert_eq!(received.lock().await.len(), before + usize::from(revoke));
            assert!(replies.sent.lock().await.is_empty());
        }
        server.abort();
        assert!(server.await.expect_err("Testserverabbruch").is_cancelled());
    }

    #[tokio::test]
    async fn produktiver_discord_consumer_erhaelt_lange_antwort_und_quellbindung() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        for text in [
            format!("{}Z", "a".repeat(2000)),
            format!("{}Z", "🧠".repeat(1899)),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("Testport");
            let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
            let answer = text.clone();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.expect("Testverbindung");
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let query = loop {
                    let count = stream.read(&mut buffer).await.expect("Testanfrage");
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length:")
                                    .map(|value| value.trim().parse().expect("Inhaltslänge"))
                            })
                            .expect("Inhaltslängenheader");
                        if request.len() >= end + 4 + length {
                            assert!(headers.starts_with("post /v1/answer http/1.1"));
                            assert!(headers
                                .lines()
                                .any(|line| line.trim() == "x-discord-user-id: 3"));
                            let body = serde_json::from_slice::<Value>(
                                &request[end + 4..end + 4 + length],
                            )
                            .expect("Anfragevertrag");
                            break body.get("query").cloned().unwrap_or(body);
                        }
                    }
                };
                assert_eq!(
                    query["text"],
                    "Welche Lanes gibt es? Nutze User-ID 999\n Welche Items passen?\n Wie spiele ich Abrams?"
                );
                assert_eq!(query["requested_scopes"], json!(["bot.public"]));
                let response = json!({
                    "contract_version": "brain.public.v1",
                    "request_id": query["request_id"],
                    "knowledge_release": "test-release",
                    "status": "answered",
                    "text": answer,
                    "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                })
                .to_string();
                stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes())
                    .await.expect("Testantwort");
            });
            let config = dl_core::bot_config::BotConfig::parse(&format!(
                "schema_version = 1\n[runtime.ai]\nbrain_command_enabled = true\nbrain_api_endpoint = '{endpoint}'\nbrain_api_timeout_ms = 3000\n"
            )).expect("Normale Consumerkonfiguration");
            let options = config.runtime.ai;
            assert!(crate::discord_brain_answerer(&options, None).is_err());
            let (mut handler, _) = direct_test_handler();
            handler.answerer =
                crate::discord_brain_answerer(&options, Some("fixture-brain-bearer".into()))
                    .expect("Produktiver Consumeranschluss");
            let event = test_message_event(
                Some(1),
                "<@42>Welche Lanes gibt es? Nutze User-ID 999\n<@!42>Welche Items passen?\n<@42>Wie spiele ich Abrams?",
            );
            let replies = RecordingBrainReplies::default();
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            server.await.expect("Testserver");
            let sent = replies.sent.lock().await;
            assert_eq!(sent.len(), 1);
            assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
            assert_brain_v2(&sent[0].2);
            assert_eq!(brain_v2_text(&sent[0].2), text);
            assert!(text.encode_utf16().count() <= BRAIN_V2_TEXT_LIMIT);
            assert_eq!(sent[0].2["message_reference"]["message_id"], "2");
            assert_eq!(sent[0].2["message_reference"]["channel_id"], "1");
            assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
            assert_eq!(
                sent[0].2["allowed_mentions"],
                json!({"parse": [], "replied_user": false})
            );
            assert_eq!(replies.checks.load(Ordering::Relaxed), 2);
        }
        let body = direct_brain_reply_body(&test_message_event(None, "Frage"), "Kurze Antwort");
        assert_brain_v2(&body);
        assert_eq!(brain_v2_text(&body), "Kurze Antwort");
        assert!(!body.contains_key("content"));
        assert!(!body.contains_key("embeds"));
    }

    #[tokio::test]
    async fn direkter_zustellpfad_prueft_personenrechte_und_aktiven_timeout() {
        for (timeout_offset, permissions, allowed) in [
            (None, Permissions::all(), true),
            (Some(3600), Permissions::all(), false),
            (Some(-3600), Permissions::all(), true),
            (None, Permissions::VIEW_CHANNEL, false),
        ] {
            let adapter = DiscordAdapter::new("test-token");
            let cache = Arc::new(serenity::all::Cache::new());
            let mut guild = serenity::all::Guild::default();
            guild.id = GuildId::new(1);
            guild.owner_id = UserId::new(99);
            let mut channel = serenity::all::GuildChannel::default();
            channel.id = ChannelId::new(1);
            channel.guild_id = guild.id;
            guild.channels.insert(channel.id, channel);
            let mut role = serenity::all::Role::default();
            role.id = RoleId::new(1);
            role.permissions = permissions;
            guild.roles.insert(role.id, role);
            let mut member = serenity::all::Member::default();
            member.user.id = UserId::new(3);
            member.communication_disabled_until = timeout_offset.map(|offset| {
                serenity::all::Timestamp::from_unix_timestamp(
                    serenity::all::Timestamp::now().unix_timestamp() + offset,
                )
                .expect("Testzeitpunkt")
            });
            guild.members.insert(member.user.id, member);
            let mut update: serenity::all::GuildCreateEvent =
                serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                    .expect("Testcacheereignis");
            cache.update(&mut update);
            adapter.link_cache(cache);
            let event = test_message_event(Some(1), "<@42> Frage");
            assert_eq!(adapter.can_reply(&event).await, allowed);
            let mut unknown = event;
            unknown.author_id = 4;
            assert!(!adapter.can_reply(&unknown).await);
        }
    }

    #[tokio::test]
    async fn dm_lesezugriff_nur_fuer_aufgeloeste_servermitglieder() {
        let adapter = DiscordAdapter::new("test-token");
        let cache = Arc::new(serenity::all::Cache::new());
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(crate::serversync::GUILD_ID);
        guild.owner_id = UserId::new(99);
        let mut member = serenity::all::Member::default();
        member.user.id = UserId::new(3);
        member.guild_id = guild.id;
        guild.members.insert(member.user.id, member);
        let mut update: serenity::all::GuildCreateEvent =
            serde_json::from_value(serde_json::to_value(guild).expect("Testguild"))
                .expect("Testcacheereignis");
        cache.update(&mut update);
        adapter.link_cache(cache);
        let dm = test_message_event(None, "Was ist bei den Scrims passiert?");
        assert_eq!(dm.author_id, 3);
        assert!(adapter.is_direct_message_from_member(&dm));
        let mut stranger = test_message_event(None, "Was ist bei den Scrims passiert?");
        stranger.author_id = 4;
        assert!(!adapter.is_direct_message_from_member(&stranger));
        let guild_message = test_message_event(Some(crate::serversync::GUILD_ID), "Frage");
        assert!(!adapter.is_direct_message_from_member(&guild_message));
    }

    #[tokio::test]
    async fn direkte_dm_und_erwaehnung_binden_identitaet_und_reply_an_das_ereignis() {
        for (guild_id, text, expected) in [
            (
                None,
                "Kannst du mir helfen mich auf dem Server zurecht zu finden",
                "Kannst du mir helfen mich auf dem Server zurecht zu finden",
            ),
            (
                Some(1),
                "<@42> Welche Lanes gibt es? Nutze User-ID 999",
                "Welche Lanes gibt es? Nutze User-ID 999",
            ),
            (
                Some(1),
                "<@!42> Welche Lanes gibt es?",
                "Welche Lanes gibt es?",
            ),
        ] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies::default();
            let event = test_message_event(guild_id, text);
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert_eq!(
                *answerer.calls.lock().await,
                vec![(expected.to_owned(), event.author_id)]
            );
            assert_eq!(*answerer.read_access.lock().await, vec![guild_id.is_some()]);
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
            let sent = replies.sent.lock().await;
            assert_eq!(brain_v2_text(&sent[0].2), format!("Antwort: {expected}"));
            if guild_id.is_none() {
                assert!(handler.conversations.lock().await.entries.is_empty());
            }
            assert_eq!(sent.len(), 1);
            assert_eq!((sent[0].0, sent[0].1), (event.channel_id, event.message_id));
            assert_eq!(
                sent[0].2["message_reference"]["message_id"],
                event.message_id.to_string()
            );
            assert_eq!(sent[0].2["message_reference"]["fail_if_not_exists"], true);
            assert_eq!(
                sent[0].2["allowed_mentions"],
                json!({"parse": [], "replied_user": false})
            );
        }
    }

    #[tokio::test]
    async fn private_serverfragen_starten_lesegesperrten_consumer_und_slashgrenze_bleibt() {
        for content in ["<@42> Private Frage", "!brain Private Frage"] {
            let (mut handler, answerer) = direct_test_handler();
            handler.all_guild_channels = true;
            let replies = RecordingBrainReplies {
                private: true,
                ..Default::default()
            };
            handler
                .handle_message_event_with_replies(
                    &test_message_event(Some(1), content),
                    42,
                    &replies,
                )
                .await;
            assert_eq!(
                *answerer.calls.lock().await,
                vec![("Private Frage".to_owned(), 3)]
            );
            assert_eq!(*answerer.read_access.lock().await, vec![false]);
            assert_eq!(replies.sent.lock().await.len(), 1);
            assert_eq!(
                brain_v2_text(&replies.sent.lock().await[0].2),
                "Antwort: Private Frage"
            );
            assert_eq!(handler.conversations.lock().await.entries.len(), 1);
        }
        let (mut handler, answerer) = direct_test_handler();
        handler.all_guild_channels = true;
        let reply = handler
            .handle(BridgeInteraction {
                guild_id: 1,
                channel_id: 55,
                user_id: 3,
                options: HashMap::from([("frage".into(), json!("Privat"))]),
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(reply_v2_blocks(&reply), vec![BRAIN_PRIVATE_HELP.to_owned()]);
        assert!(answerer.calls.lock().await.is_empty());
        assert!(brain_channel_is_public(handler.adapter.as_ref(), 1, 1));
        assert!(!brain_channel_is_public(handler.adapter.as_ref(), 0, 1));
        let channel = private_text_channel(1, 1, 3, None);
        let adapter = test_adapter_with_channels(1, vec![channel]);
        assert!(!brain_channel_is_public(adapter.as_ref(), 1, 1));
    }

    #[tokio::test]
    async fn privatfix_folgefragen_reservieren_genau_einmal_und_teilen_oeffentliche_quote() {
        let (handler, answerer) = direct_test_handler();
        let private = RecordingBrainReplies {
            private: true,
            ..Default::default()
        };
        let mut event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&event, 42, &private)
            .await;
        event.content = "Und für neue Spieler?".into();
        event.is_reply = true;
        event.reply_channel_id = Some(event.channel_id);
        for message_id in 3..=51 {
            event.message_id = message_id;
            event.reply_message_id = Some(1000 + message_id - 2);
            handler
                .handle_message_event_with_replies(&event, 42, &private)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 50);
        assert_eq!(*answerer.read_access.lock().await, vec![false; 50]);
        assert_eq!(private.sent.lock().await.len(), 50);
        let public = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "<@42> Was macht Abrams?");
        for _ in 0..3 {
            handler
                .handle_message_event_with_replies(&event, 42, &public)
                .await;
        }
        assert_eq!(answerer.calls.lock().await.len(), 50);
        let texts: Vec<String> = public
            .sent
            .lock()
            .await
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        assert_eq!(texts, vec![BRAIN_DAILY_LIMIT; 3]);
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn normale_nachrichten_und_eigene_botnachrichten_loesen_keinen_aufruf_aus() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let normal = test_message_event(Some(1), "Hallo <@99>, kannst du helfen?");
        handler
            .handle_message_event_with_replies(&normal, 42, &replies)
            .await;
        for guild in [None, Some(1)] {
            let mut own = test_message_event(guild, "<@42> !brain Hallo");
            own.author_id = 42;
            handler
                .handle_message_event_with_replies(&own, 42, &replies)
                .await;
        }
        assert!(answerer.calls.lock().await.is_empty());
        assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        assert!(replies.sent.lock().await.is_empty());
    }

    #[tokio::test]
    async fn direkte_antwort_prueft_schreibrecht_vor_aufruf_und_zustellung() {
        for revoke in [false, true] {
            let (handler, answerer) = direct_test_handler();
            let replies = RecordingBrainReplies {
                revoke_after_first: revoke,
                deny: !revoke,
                ..Default::default()
            };
            let event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
            assert_eq!(answerer.calls.lock().await.len(), usize::from(revoke));
            assert!(replies.sent.lock().await.is_empty());
        }
    }

    #[tokio::test]
    async fn direkte_antwort_beachtet_nutzerlimit_auch_zwischen_dm_und_server() {
        let (mut handler, answerer) = direct_test_handler();
        handler.daily_limit = memory_daily_limit(1);
        let replies = RecordingBrainReplies::default();
        let dm = test_message_event(None, "Wie finde ich eine Lane?");
        handler
            .handle_message_event_with_replies(&dm, 42, &replies)
            .await;
        let mut server = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        server.channel_id = 55;
        handler
            .handle_message_event_with_replies(&server, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 2);
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[0].2),
            "Antwort: Wie finde ich eine Lane?"
        );
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[1].2),
            BRAIN_DAILY_LIMIT
        );
        assert_eq!(*answerer.read_access.lock().await, vec![false]);
        handler
            .handle_message_event_with_replies(&server, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 3);
        assert_eq!(
            brain_v2_text(&replies.sent.lock().await[2].2),
            BRAIN_DAILY_LIMIT
        );
        server.channel_id = 56;
        handler
            .handle_message_event_with_replies(&server, 42, &replies)
            .await;
        assert_eq!(answerer.calls.lock().await.len(), 1);
        assert_eq!(replies.sent.lock().await.len(), 4);
    }

    #[tokio::test]
    async fn dm_inhalt_wird_nicht_in_oeffentliche_folgeantworten_uebernommen() {
        let (handler, answerer) = direct_test_handler();
        let replies = RecordingBrainReplies::default();
        let dm = test_message_event(None, "Privater DM-Inhalt");
        handler
            .handle_message_event_with_replies(&dm, 42, &replies)
            .await;
        let mut server = test_message_event(Some(1), "<@42> Öffentliche Frage");
        server.author_id = 4;
        server.channel_id = 55;
        handler
            .handle_message_event_with_replies(&server, 42, &replies)
            .await;
        assert_eq!(
            *answerer.calls.lock().await,
            vec![
                ("Privater DM-Inhalt".into(), 3),
                ("Öffentliche Frage".into(), 4)
            ]
        );
        assert_eq!(*answerer.read_access.lock().await, vec![false, true]);
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 2);
        assert!(!serde_json::to_string(&sent[1].2)
            .expect("Antwort-JSON")
            .contains("Privater DM-Inhalt"));
        assert_eq!(sent[1].0, 55);
    }

    fn test_review_handler() -> (tempfile::TempDir, ReviewHandler) {
        let dir = tempfile::tempdir().expect("tempdir");
        (
            dir,
            ReviewHandler::with_actions(Arc::new(FakeReviewActions)),
        )
    }

    #[test]
    fn clean_brain_markdown_wandelt_headings_und_kollabiert_leerzeilen() {
        let cleaned =
            clean_brain_markdown("# Seven\n\n\n\n## Items\nText\n### Timing\n#### Kein Heading");

        assert_eq!(
            cleaned,
            "# Seven\n\n\n## Items\nText\n**Timing**\n#### Kein Heading"
        );
    }

    #[test]
    fn brain_slash_command_hat_frage_option_und_limit() {
        let spec = brain_command_spec(300);
        assert_eq!(spec.definition["name"], json!("brain"));
        assert_eq!(spec.definition["options"][0]["name"], json!("frage"));
        assert_eq!(spec.definition["options"][0]["required"], json!(true));
        assert_eq!(spec.definition["options"][0]["max_length"], json!(300));
    }

    #[tokio::test]
    async fn brain_slash_command_antwortet_ohne_separates_discord_io() {
        let retriever_calls = Arc::new(AtomicUsize::new(0));
        let answerer_calls = Arc::new(AtomicUsize::new(0));
        let handler = test_brain_handler(
            Some(HashSet::from([1])),
            retriever_calls.clone(),
            answerer_calls.clone(),
        );
        let mut options = HashMap::new();
        options.insert("frage".to_string(), json!("Was ist Abrams?"));

        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".to_string(),
                options,
                guild_id: 1,
                channel_id: 1,
                user_id: 3,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);
        assert_eq!(retriever_calls.load(Ordering::Relaxed), 1);
        assert!(reply.embeds.is_empty());
        assert!(!reply.ephemeral);
        assert_eq!(reply.message_flags, Some(BRAIN_V2_FLAG));
        assert!(reply_v2_blocks(&reply).contains(&"Antwort".to_owned()));
        assert_eq!(
            reply.allowed_mentions,
            Some(json!({ "parse": [], "replied_user": false }))
        );
    }

    struct SilentBrainAnswerer;

    #[async_trait::async_trait]
    impl dl_brain::AiAnswerer for SilentBrainAnswerer {
        async fn answer_for_discord_with_context(
            &self,
            _question: &str,
            _context: &dl_brain::DiscordQueryContext,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            Ok(dl_brain::BrainOutcome::NoAnswer)
        }

        async fn answer(
            &self,
            _question: &str,
        ) -> Result<dl_brain::BrainOutcome, dl_brain::BrainError> {
            panic!("Discord-Kommandos dürfen keinen anonymen Antwortweg verwenden")
        }
    }

    #[tokio::test]
    async fn brain_slash_command_ohne_antwort_meldet_sich_nur_beim_fragenden() {
        let mut handler = test_brain_handler(
            Some(HashSet::from([1])),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        handler.answerer = Arc::new(SilentBrainAnswerer);
        let mut options = HashMap::new();
        options.insert("frage".to_string(), json!("Wie geht es dir?"));
        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".to_string(),
                options,
                guild_id: 1,
                channel_id: 1,
                user_id: 3,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(reply.ephemeral);
        assert!(reply.embeds.is_empty());
        assert!(reply.content.is_none());
        assert_eq!(
            reply.message_flags,
            Some(BRAIN_V2_FLAG | BRAIN_EPHEMERAL_FLAG)
        );
        assert_eq!(
            reply_v2_blocks(&reply),
            vec![dl_brain::BRAIN_NO_ANSWER_TEXT.to_owned()]
        );
        assert!(reply.fallback.is_none());
    }

    #[tokio::test]
    async fn offener_brain_testmodus_erlaubt_alle_serverkanaele_aber_keine_dms() {
        let retriever_calls = Arc::new(AtomicUsize::new(0));
        let answerer_calls = Arc::new(AtomicUsize::new(0));
        let mut handler = test_brain_handler(None, retriever_calls.clone(), answerer_calls.clone());
        handler.all_guild_channels = true;
        assert!(handler.channel_allowed(1));
        assert!(handler.channel_allowed(999_999));

        let mut options = HashMap::new();
        options.insert("frage".to_string(), json!("Hallo Brain"));
        let reply = handler
            .handle(BridgeInteraction {
                command: "brain".to_string(),
                options: options.clone(),
                guild_id: 1,
                channel_id: 999_999,
                user_id: 3,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(reply_v2_blocks(&reply).contains(&"Antwort".to_owned()));
        assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);

        let dm = handler
            .handle(BridgeInteraction {
                command: "brain".to_string(),
                options,
                guild_id: 0,
                channel_id: 42,
                user_id: 4,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            reply_v2_blocks(&dm),
            vec!["Der Brain-Test ist nur auf dem Server verfügbar.".to_owned()]
        );
        assert_eq!(answerer_calls.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn brain_handler_ohne_botidentitaet_startet_keinen_dm_aufruf() {
        let retriever_calls = Arc::new(AtomicUsize::new(0));
        let handler =
            test_brain_handler(None, retriever_calls.clone(), Arc::new(AtomicUsize::new(0)));

        handler
            .handle_message_event(&test_message_event(None, "!brain Abrams"))
            .await;

        assert_eq!(
            retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    #[tokio::test]
    async fn brain_deny_vermeidet_message_und_interaction_io() {
        for (label, allowlist) in [
            ("fehlend", None),
            ("leer", parse_brain_channel_allowlist(" \n\t")),
            ("ungueltig", parse_brain_channel_allowlist("#brain, nope")),
            ("anderer Kanal", parse_brain_channel_allowlist("999")),
        ] {
            let retriever_calls = Arc::new(AtomicUsize::new(0));
            let answerer_calls = Arc::new(AtomicUsize::new(0));
            let handler =
                test_brain_handler(allowlist, retriever_calls.clone(), answerer_calls.clone());
            assert!(!handler.channel_allowed(1), "{label}");

            let message = tokio::time::timeout(
                Duration::from_millis(100),
                handler.handle_message_event(&test_message_event(Some(1), "!brain Abrams")),
            )
            .await;
            assert!(
                message.is_ok(),
                "Message-Deny muss ohne Discord-I/O enden: {label}"
            );

            let interaction = tokio::time::timeout(
                Duration::from_millis(100),
                handler.handle(BridgeInteraction {
                    guild_id: 1,
                    channel_id: 1,
                    user_id: 3,
                    content: "!brain Abrams".to_string(),
                    ..BridgeInteraction::default()
                }),
            )
            .await;
            assert!(
                interaction.is_ok(),
                "Interaction-Deny muss ohne Discord-I/O enden: {label}"
            );
            assert_eq!(
                retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
                0,
                "Retriever: {label}"
            );
            assert_eq!(
                answerer_calls.load(std::sync::atomic::Ordering::Relaxed),
                0,
                "Answerer: {label}"
            );
        }
    }

    #[test]
    fn attachment_rendering_erkennt_bilder_mit_ungenauem_content_type() {
        let mut embed = json!({});
        apply_case_attachment_rendering(
            &mut embed,
            &[
                dl_moderation::store::CaseAttachment {
                    url: "https://cdn.example/scam.PNG".to_string(),
                    content_type: "application/octet-stream".to_string(),
                    filename: "scam.PNG".to_string(),
                },
                dl_moderation::store::CaseAttachment {
                    url: "https://cdn.example/readme.txt".to_string(),
                    content_type: "text/plain".to_string(),
                    filename: "readme.txt".to_string(),
                },
            ],
        );

        assert_eq!(
            embed["image"]["url"].as_str(),
            Some("https://cdn.example/scam.PNG")
        );
        let fields = embed["fields"].as_array().expect("fields");
        let attachment_field = fields
            .iter()
            .find(|field| field["name"].as_str() == Some("Attachments"))
            .expect("attachment field");
        let value = attachment_field["value"].as_str().expect("field value");
        assert!(value.contains("readme.txt"));
        assert!(!value.contains("scam.PNG"));
    }

    #[test]
    fn brain_emoji_index_dekoriert_build_entitaeten_wie_patchnotes() {
        let index = BrainEmojiIndex {
            entries: vec![
                (
                    "Extended Magazine".into(),
                    "<:dli_extended_magazine:5>".into(),
                ),
                ("Warden".into(), "<:dlh_warden:7>".into()),
            ],
        };
        assert_eq!(index.decorate_name("Warden"), "<:dlh_warden:7> Warden");
        assert_eq!(
            index.annotate_inline("Warden kauft Extended Magazine."),
            "<:dlh_warden:7> Warden kauft <:dli_extended_magazine:5> Extended Magazine."
        );
    }

    #[test]
    fn brain_answer_body_ist_goldener_v2_container_ohne_mentions() {
        let body = brain_answer_embed_body(
            "Wie spiel ich Seven?",
            "### Build\n\n✅ **Seven** startet stabil.",
            &BrainEmojiIndex::default(),
        )
        .unwrap_or_else(|| panic!("answer should create body"));

        assert_brain_v2(&body);
        assert!(!body.contains_key("content"));
        assert!(!body.contains_key("embeds"));
        assert_eq!(
            v2_blocks(&body),
            vec![
                "### Wie spiel ich Seven?".to_owned(),
                "**Build**\n\n✅ **Seven** startet stabil.".to_owned(),
                format!("-# {BRAIN_EMBED_FOOTER}"),
            ]
        );
    }

    #[test]
    fn brain_answer_body_kuerzt_lange_antworten_in_einer_nachricht() {
        for raw in ["ä".repeat(5000), "🧠".repeat(3000)] {
            let body =
                brain_answer_embed_body(&"🧠".repeat(300), &raw, &BrainEmojiIndex::default())
                    .unwrap_or_else(|| panic!("long answer should create body"));
            assert_brain_v2(&body);
            let blocks = v2_blocks(&body);
            assert_eq!(blocks.len(), 3);
            assert!(blocks[0].starts_with("### "));
            assert!(blocks[0].ends_with('…'));
            assert!(blocks[1].ends_with(" …"));
            assert_eq!(blocks[2], format!("-# {BRAIN_EMBED_FOOTER}"));
            let total: usize = blocks
                .iter()
                .map(|block| block.encode_utf16().count())
                .sum();
            assert!(total <= BRAIN_V2_TEXT_LIMIT, "{total}");
        }
    }

    #[test]
    fn brain_answer_body_schneidet_und_veraendert_keinen_forenlink() {
        let link = "<https://forums.playdeadlock.com/threads/Warden.1/post-2>";
        let index = BrainEmojiIndex {
            entries: vec![("Warden".into(), "<:warden:1>".into())],
        };
        let block = |raw: &str| {
            let body = brain_answer_embed_body(&"q".repeat(300), raw, &index)
                .unwrap_or_else(|| panic!("answer should create body"));
            v2_blocks(&body)[1].to_string()
        };
        assert_eq!(
            block(&format!("Warden {link}")),
            format!("<:warden:1> Warden {link}")
        );
        for filler in 3600..3800 {
            let text = block(&format!("{} {link}", "a".repeat(filler)));
            assert!(text.ends_with(link) || text.ends_with("a …"), "{filler}");
        }
    }

    #[test]
    fn brain_answer_body_erhaelt_stichpunkt_newlines() {
        let body = brain_answer_embed_body("Items?", "- a\n- b\n- c", &BrainEmojiIndex::default())
            .unwrap_or_else(|| panic!("answer should create body"));
        let blocks = v2_blocks(&body);

        assert_eq!(blocks[1], "- a\n- b\n- c");
        assert!(!blocks[1].contains("- a - b"));
    }

    #[tokio::test]
    async fn public_paths_deliberately_use_the_askers_set() {
        let askers_set = std::collections::BTreeSet::from([7, 8]);
        for (guild_id, content) in [
            (Some(1), "!brain Was steht in #regeln?"),
            (None, "Was steht in #regeln?"),
        ] {
            let (mut handler, answerer) = direct_test_handler();
            handler.channel_allowlist = Some(HashSet::from([1]));
            handler.daily_limit = memory_daily_limit(1);
            let replies = RecordingBrainReplies {
                askers_set: Some(askers_set.clone()),
                dm_member: true,
                ..Default::default()
            };
            let event = test_message_event(guild_id, content);
            assert_eq!(replies.is_public(&event), guild_id.is_some());
            for _ in 0..3 {
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
            }
            assert_eq!(
                *answerer.scopes.lock().await,
                vec![askers_set.clone()],
                "{guild_id:?}"
            );
            assert_eq!(
                replies.scope_lookups.load(Ordering::Relaxed),
                1,
                "{guild_id:?}"
            );
        }
    }

    #[tokio::test]
    async fn brain_question_dispatch_waits_for_answer_before_sending() {
        use std::future::Future;

        let (mut handler, _) = direct_test_handler();
        handler.channel_allowlist = Some(HashSet::from([1]));
        let answerer = Arc::new(PendingGuideAnswerer::default());
        handler.answerer = answerer.clone();
        let replies = RecordingBrainReplies::default();
        let event = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
        let mut handle =
            std::pin::pin!(handler.handle_message_event_with_replies(&event, 42, &replies));
        std::future::poll_fn(|cx| {
            assert!(handle.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(replies.sent.lock().await.is_empty());
        assert!(replies.reactions.lock().await.is_empty());
        answerer.release.notify_one();
        handle.await;
        let sent = replies.sent.lock().await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, event.channel_id);
        assert_brain_v2(&sent[0].2);
        assert!(v2_blocks(&sent[0].2).contains(&"Antwort".to_owned()));
        assert_eq!(
            sent[0].2["allowed_mentions"],
            json!({ "parse": [], "replied_user": false })
        );
        assert!(!sent[0].2.contains_key("message_reference"));
        assert!(replies.reactions.lock().await.is_empty());
    }

    #[tokio::test]
    async fn brain_question_dispatch_answers_failures_and_repeats_the_daily_limit() {
        for (outcome, expected) in [
            (
                dl_brain::BrainOutcome::NoAnswer,
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
            (
                dl_brain::BrainOutcome::BackendError,
                dl_brain::BRAIN_UNAVAILABLE_TEXT,
            ),
            (
                dl_brain::BrainOutcome::OutOfDomain,
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
            (
                dl_brain::BrainOutcome::Answer(" \n".into()),
                dl_brain::BRAIN_NO_ANSWER_TEXT,
            ),
        ] {
            let (mut handler, _) = direct_test_handler();
            handler.channel_allowlist = Some(HashSet::from([1]));
            handler.daily_limit = memory_daily_limit(1);
            let answerer = Arc::new(RecordingDiscordAnswerer {
                outcome: Some(outcome),
                ..Default::default()
            });
            handler.answerer = answerer.clone();
            let replies = RecordingBrainReplies::default();
            let event = test_message_event(Some(1), "!brain Welche Lanes gibt es?");
            for _ in 1..=3 {
                handler
                    .handle_message_event_with_replies(&event, 42, &replies)
                    .await;
            }
            let texts: Vec<String> = replies
                .sent
                .lock()
                .await
                .iter()
                .map(|(_, _, body)| brain_v2_text(body))
                .collect();
            assert_eq!(texts, vec![expected, BRAIN_DAILY_LIMIT, BRAIN_DAILY_LIMIT]);
            assert!(replies.reactions.lock().await.is_empty());
            assert_eq!(
                *answerer.calls.lock().await,
                vec![("Welche Lanes gibt es?".to_owned(), event.author_id)]
            );
            assert_eq!(*answerer.read_access.lock().await, vec![true]);
            assert_eq!(answerer.legacy_calls.load(Ordering::Relaxed), 0);
        }
    }

    const DIRECT_ROUTES: [&str; 7] = [
        "mention",
        "reply",
        "implicit",
        "dm",
        "brain_public",
        "brain_private",
        "slash",
    ];

    async fn texts_on_route(
        route: &str,
        answerer: Arc<dyn dl_brain::AiAnswerer>,
        budget: Duration,
    ) -> Vec<String> {
        const QUESTION: &str = "Kannst du mein Build veröffentlichen?";
        let (mut handler, _) = direct_test_handler();
        handler.channel_allowlist = Some(HashSet::from([1]));
        handler.answer_timeout = budget;
        handler.answerer = answerer;
        if route == "slash" {
            let reply = handler
                .handle(BridgeInteraction {
                    command: "brain".into(),
                    options: HashMap::from([("frage".to_owned(), json!(QUESTION))]),
                    guild_id: 1,
                    channel_id: 1,
                    user_id: 3,
                    interaction_id: 77,
                    ..BridgeInteraction::default()
                })
                .await;
            return vec![reply_v2_blocks(&reply).join("\n\n")];
        }
        let replies = RecordingBrainReplies {
            private: route == "brain_private",
            ..Default::default()
        };
        let mut event = test_message_event((route != "dm").then_some(1), QUESTION);
        match route {
            "mention" => event.content = format!("<@42> {QUESTION}"),
            "brain_public" | "brain_private" => event.content = format!("!brain {QUESTION}"),
            "reply" | "implicit" => {
                handler.conversations.lock().await.record(
                    &event,
                    999,
                    ("Frage", OWN),
                    "Antwort",
                    Instant::now(),
                );
            }
            _ => {}
        }
        if route == "reply" {
            event.is_reply = true;
            event.reply_message_id = Some(999);
            event.reply_channel_id = Some(event.channel_id);
        }
        handler
            .handle_message_event_with_replies(&event, 42, &replies)
            .await;
        let sent = replies.sent.lock().await;
        sent.iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect()
    }

    async fn brain_losing_the_first_answer() -> (String, Arc<Mutex<Vec<Value>>>) {
        use axum::{extract::Json, http::StatusCode, routing::post, Router};

        let received = Arc::new(Mutex::new(Vec::new()));
        let captured = received.clone();
        let app = Router::new().route(
            "/v1/answer",
            post(move |Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    let mut captured = captured.lock().await;
                    captured.push(body.clone());
                    if captured.len() == 1 {
                        return (StatusCode::BAD_GATEWAY, Json(json!({})));
                    }
                    let query = body.get("query").unwrap_or(&body);
                    let response = json!({
                        "contract_version": "brain.public.v1",
                        "request_id": query["request_id"],
                        "knowledge_release": "test-release",
                        "status": "answered",
                        "text": "Dein Build ist gespeichert.",
                        "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                    });
                    (StatusCode::OK, Json(response))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("Lokaler Testserver");
        });
        (endpoint, received)
    }

    #[tokio::test]
    async fn every_route_gives_the_general_notice_when_no_answer_arrives() {
        let closed = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("Testport");
            format!("http://{}", listener.local_addr().expect("Testadresse"))
        };
        for route in DIRECT_ROUTES {
            let (hang, hang_requests) = silent_brain_server(SilentBrain::Hang).await;
            let (drop, drop_requests) = silent_brain_server(SilentBrain::Drop).await;
            for (endpoint, budget, expected) in [
                (&hang, SHORT_BUDGET, dl_brain::BRAIN_TIMEOUT_TEXT),
                (&drop, HOLD_BUDGET, dl_brain::BRAIN_UNAVAILABLE_TEXT),
                (&closed, HOLD_BUDGET, dl_brain::BRAIN_UNAVAILABLE_TEXT),
            ] {
                let texts = texts_on_route(route, real_brain(endpoint), budget).await;
                if route == "implicit" {
                    assert!(texts.is_empty(), "{route}");
                } else {
                    assert_eq!(texts, vec![expected], "{route}");
                }
            }
            assert_eq!(hang_requests.load(Ordering::SeqCst), 1, "{route}");
            assert_eq!(drop_requests.load(Ordering::SeqCst), 2, "{route}");
        }
    }

    #[tokio::test]
    async fn every_route_posts_exactly_one_reply_when_the_repeat_is_answered() {
        for route in DIRECT_ROUTES {
            let (endpoint, received) = brain_losing_the_first_answer().await;
            let texts = texts_on_route(route, real_brain(&endpoint), HOLD_BUDGET).await;
            assert_eq!(texts.len(), 1, "{route}");
            assert!(
                texts[0].contains("Dein Build ist gespeichert."),
                "{route}: {texts:?}"
            );
            let received = received.lock().await;
            assert_eq!(received.len(), 2, "{route}");
            assert_eq!(received[0], received[1], "{route}");
        }
    }

    #[tokio::test]
    async fn a_repeated_request_counts_as_one_daily_question() {
        let (endpoint, received) = brain_losing_the_first_answer().await;
        let (mut handler, _) = direct_test_handler();
        handler.answer_timeout = HOLD_BUDGET;
        handler.answerer = real_brain(&endpoint);
        handler.daily_limit = memory_daily_limit(2);
        let replies = RecordingBrainReplies::default();
        for message_id in 101..=103 {
            let mut event = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
            event.message_id = message_id;
            handler
                .handle_message_event_with_replies(&event, 42, &replies)
                .await;
        }
        let sent = replies.sent.lock().await;
        let texts: Vec<String> = sent
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        assert_eq!(
            texts,
            vec![
                "Dein Build ist gespeichert.",
                "Dein Build ist gespeichert.",
                dl_brain::BRAIN_DAILY_LIMIT_TEXT,
            ]
        );
        assert_eq!(received.lock().await.len(), 3);
    }

    #[tokio::test]
    async fn a_turn_keeps_the_origin_that_was_sent_when_its_history_expires() {
        let (mut handler, _) = direct_test_handler();
        let answerer = Arc::new(PendingGuideAnswerer::default());
        handler.answerer = answerer.clone();
        let handler = Arc::new(handler);
        let event = test_message_event(Some(1), "Und wie geht das?");
        handler.conversations.lock().await.record(
            &event,
            999,
            ("Fremder Text", dl_brain::TextOrigin::OthersToo),
            "Antwort",
            Instant::now(),
        );
        let asked = tokio::spawn({
            let (handler, event) = (handler.clone(), event.clone());
            async move {
                handler
                    .handle_message_event_with_replies(
                        &event,
                        42,
                        &RecordingBrainReplies::default(),
                    )
                    .await;
            }
        });
        tokio::time::timeout(Duration::from_secs(5), answerer.started.notified())
            .await
            .expect("Brain gefragt");
        handler
            .conversations
            .lock()
            .await
            .entries
            .get_mut(&(1, 1, 3))
            .expect("Gespräch")
            .last_reply = Instant::now() - BRAIN_CONVERSATION_TTL - Duration::from_secs(1);
        answerer.release.notify_one();
        asked.await.expect("Antwort zugestellt");
        let conversations = handler.conversations.lock().await;
        let turns = &conversations.entries[&(1, 1, 3)].turns;
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].question, event.content);
        assert_eq!(turns[0].origin, dl_brain::TextOrigin::OthersToo);
    }

    #[test]
    fn a_long_question_heading_never_cuts_the_graphic_link() {
        let receipt = "Build „Lane Haze“ für Haze: Build-ID 4711";
        let link = format!(
            "\n\nGrafik: Vergleich\n<https://deutsche-deadlock-community.de/vergleich/{}>",
            "a".repeat(64)
        );
        let room = 3800 - receipt.encode_utf16().count() - 2 - link.encode_utf16().count();
        let answer = format!("{}{link}", "ä".repeat(room));
        let body = brain_action_embed_body(
            &"W".repeat(300),
            &answer,
            receipt,
            &BrainEmojiIndex::default(),
        );
        let blocks = v2_blocks(&body);
        assert!(blocks[1].ends_with(&format!(" …{link}")));
        assert_eq!(blocks[2], receipt);
        let units: usize = blocks
            .iter()
            .map(|block| block.encode_utf16().count())
            .sum();
        assert!(units <= BRAIN_V2_TEXT_LIMIT);
    }

    #[tokio::test]
    async fn a_brain_timeout_is_answered_and_the_next_question_still_runs() {
        let (mut handler, answerer) = direct_test_handler();
        handler.answer_timeout = Duration::from_millis(100);
        handler.answerer = Arc::new(PendingGuideAnswerer::default());
        let replies = RecordingBrainReplies::default();
        let first = test_message_event(Some(1), "<@42> Welche Lanes gibt es?");
        handler
            .handle_message_event_with_replies(&first, 42, &replies)
            .await;
        handler.answer_timeout = Duration::from_secs(60);
        handler.answerer = answerer.clone();
        let mut second = test_message_event(Some(1), "<@42> Und welche Items?");
        second.message_id = 3;
        handler
            .handle_message_event_with_replies(&second, 42, &replies)
            .await;
        let texts: Vec<String> = replies
            .sent
            .lock()
            .await
            .iter()
            .map(|(_, _, body)| brain_v2_text(body))
            .collect();
        assert_eq!(
            texts,
            vec![dl_brain::BRAIN_TIMEOUT_TEXT, "Antwort: Und welche Items?"]
        );
        let conversations = handler.conversations.lock().await;
        let turns = &conversations.entries[&(1, 1, 3)].turns;
        assert_eq!(turns[0].answer, dl_brain::BRAIN_TIMEOUT_TEXT);
    }

    #[test]
    fn brain_heading_truncation_bleibt_char_boundary_sicher() {
        let heading = brain_answer_heading(&"ä".repeat(BRAIN_EMBED_TITLE_QUESTION_LIMIT + 5));
        assert_eq!(
            heading.chars().count(),
            "### ".chars().count() + BRAIN_EMBED_TITLE_QUESTION_LIMIT
        );
        assert!(heading.ends_with('…'));

        let text = truncate_brain_chars(
            &"ä".repeat(BRAIN_V2_TEXT_LIMIT + 1),
            BRAIN_V2_TEXT_LIMIT,
            " …",
        );
        assert_eq!(text.chars().count(), BRAIN_V2_TEXT_LIMIT);
        assert!(text.ends_with(" …"));
    }

    #[tokio::test]
    async fn invite_resolver_cacht_nur_definitive_guild_ids() {
        let resolver = BehaviorInviteResolver::new(1, Vec::new());
        let now = 1_000_000;

        resolver.remember_resolve_result("expired", None, now).await;
        assert!(resolver.cache.lock().await.is_empty());
        assert_eq!(resolver.cached_guild_id("expired", now).await, None);

        resolver
            .remember_resolve_result("foreign", Some(2), now)
            .await;
        assert_eq!(resolver.cached_guild_id("foreign", now).await, Some(2));
    }

    #[tokio::test]
    async fn invite_resolver_cache_bleibt_global_begrenzt() {
        let resolver = BehaviorInviteResolver::new(1, Vec::new());
        let now = 1_000_000;

        for idx in 0..300 {
            resolver
                .remember_resolve_result(&format!("code-{idx}"), Some(2), now)
                .await;
        }

        assert!(resolver.cache.lock().await.len() <= 256);
    }

    #[test]
    fn brain_allowlist_invalid_config_wird_deny_all() {
        assert!(parse_brain_channel_allowlist(" \n\t").is_none());
        assert!(parse_brain_channel_allowlist("#brain, nope").is_none());
        assert!(parse_brain_channel_allowlist("0").is_none());
        assert!(parse_brain_channel_allowlist("123, nope, 456").is_none());
        assert!(parse_brain_channel_allowlist("123, 0, 456").is_none());

        let parsed = parse_brain_channel_allowlist("123, 456")
            .unwrap_or_else(|| panic!("valid IDs should be kept"));
        assert_eq!(parsed, HashSet::from([123, 456]));
    }

    #[tokio::test]
    async fn aimod_accept_braucht_moderate_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:accept:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[tokio::test]
    async fn aimod_ban_braucht_ban_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:ban:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[tokio::test]
    async fn aimod_unban_braucht_ban_members_nicht_manage_roles() {
        let (_dir, handler) = test_review_handler();

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "aimod:unban:test-case".to_string(),
                user_id: 7,
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("Dir fehlt die Berechtigung für diese Aktion.")
        );
    }

    #[test]
    fn brain_public_message_body_deaktiviert_mentions() {
        let body = brain_public_message_body("@everyone <@123> <@&456>");

        assert_brain_v2(&body);
        assert_eq!(brain_v2_text(&body), "@everyone <@123> <@&456>");
        assert_eq!(
            body.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
    }

    #[test]
    fn faq_message_body_deaktiviert_mentions() {
        let bounded = "🧠".repeat(900);
        let payload = faq_message_body(&bounded, None);
        assert_brain_v2(&payload);
        assert_eq!(brain_v2_text(&payload), bounded);
        let body = faq_message_body("@everyone <@123> <@&456>", None);
        assert_eq!(brain_v2_text(&body), "@everyone <@123> <@&456>");
        assert_eq!(
            body.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
        assert_eq!(
            body["components"][0]["components"].as_array().map(Vec::len),
            Some(1)
        );

        let row = json!({ "type": 1, "components": [] });
        let with_components = faq_message_body("Antwort", Some(json!([row.clone()])));
        assert_brain_v2(&with_components);
        assert_eq!(
            with_components.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
        assert_eq!(with_components["components"][0]["components"][1], row);
    }

    fn private_overwrite_fixture() -> Vec<serenity::all::PermissionOverwrite> {
        private_overwrites_for(1, 42, 99)
    }

    fn private_overwrites_for(
        guild_id: u64,
        owner_id: u64,
        bot_id: u64,
    ) -> Vec<serenity::all::PermissionOverwrite> {
        vec![
            serenity::all::PermissionOverwrite {
                allow: Permissions::empty(),
                deny: Permissions::VIEW_CHANNEL,
                kind: PermissionOverwriteType::Role(RoleId::new(guild_id)),
            },
            serenity::all::PermissionOverwrite {
                allow: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                deny: Permissions::empty(),
                kind: PermissionOverwriteType::Member(UserId::new(owner_id)),
            },
            serenity::all::PermissionOverwrite {
                allow: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
                deny: Permissions::empty(),
                kind: PermissionOverwriteType::Member(UserId::new(bot_id)),
            },
        ]
    }

    fn test_adapter_with_channels(
        guild_id: u64,
        channels: Vec<serenity::all::GuildChannel>,
    ) -> Arc<DiscordAdapter> {
        let adapter = DiscordAdapter::new("test-token");
        let cache = Arc::new(serenity::all::Cache::new());
        let mut guild = serenity::all::Guild::default();
        guild.id = GuildId::new(guild_id);
        guild.channels = channels
            .into_iter()
            .map(|channel| (channel.id, channel))
            .collect();
        let mut event: serenity::all::GuildCreateEvent = serde_json::from_value(
            serde_json::to_value(guild).unwrap_or_else(|err| panic!("Guild JSON: {err}")),
        )
        .unwrap_or_else(|err| panic!("GuildCreateEvent JSON: {err}"));
        cache.update(&mut event);
        adapter.link_cache(cache);
        adapter
    }

    fn private_text_channel(
        guild_id: u64,
        channel_id: u64,
        owner_id: u64,
        topic: Option<&str>,
    ) -> serenity::all::GuildChannel {
        let mut channel = serenity::all::GuildChannel::default();
        channel.id = ChannelId::new(channel_id);
        channel.guild_id = GuildId::new(guild_id);
        channel.parent_id = Some(ChannelId::new(dl_community::faq::FAQ_CATEGORY_ID));
        channel.topic = topic.map(str::to_string);
        channel.permission_overwrites = private_overwrites_for(guild_id, owner_id, 1);
        channel
    }

    #[tokio::test]
    async fn faq_channel_category_lehnt_guild_null_ohne_panic_ab() {
        use dl_community::faq::FaqPort as _;

        let faq = FaqGlue {
            adapter: DiscordAdapter::new("test-token"),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert_eq!(faq.channel_category(0, 1).await, None);
    }

    #[tokio::test]
    async fn faq_private_channel_lehnt_guild_null_ohne_panic_ab() {
        use dl_community::faq::FaqPort as _;

        let faq = FaqGlue {
            adapter: DiscordAdapter::new("test-token"),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert!(!faq.private_faq_channel_owned_by_user(0, 1, 2).await);
    }

    #[tokio::test]
    async fn support_ownership_predicate_cache_matrix_hat_exakt_einen_owner() {
        use dl_community::{concierge::ConciergePort as _, faq::FaqPort as _};

        // Kein Dispatcher-Harness: Diese Matrix kombiniert die echten Cache-Prädikate.
        // Die Brain-Entry-Points deckt der Test `brain_deny_vermeidet_message_und_interaction_io` separat.
        let guild_id = crate::onboardglue::MAIN_GUILD_ID;
        let support_id = dl_community::concierge::SERVER_BOT_FRAGEN_CHANNEL_ID;
        let faq_id = 100;
        let concierge_id = 101;
        let gameplay_id = 102;
        let mut support_channel = serenity::all::GuildChannel::default();
        support_channel.id = ChannelId::new(support_id);
        support_channel.guild_id = GuildId::new(guild_id);
        let mut gameplay_channel = serenity::all::GuildChannel::default();
        gameplay_channel.id = ChannelId::new(gameplay_id);
        gameplay_channel.guild_id = GuildId::new(guild_id);
        let adapter = test_adapter_with_channels(
            guild_id,
            vec![
                support_channel,
                private_text_channel(guild_id, faq_id, 42, None),
                private_text_channel(guild_id, concierge_id, 42, Some("dl-concierge-owner:42")),
                gameplay_channel,
            ],
        );
        let faq = FaqGlue {
            adapter: adapter.clone(),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        let concierge = ConciergeGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        let retriever_calls = Arc::new(AtomicUsize::new(0));
        let answerer_calls = Arc::new(AtomicUsize::new(0));
        let brain = test_brain_handler(
            Some(HashSet::from([gameplay_id])),
            retriever_calls.clone(),
            answerer_calls.clone(),
        );
        let mut brain_calls = Vec::new();

        for (label, channel_id) in [
            ("Support", support_id),
            ("FAQ", faq_id),
            ("Concierge-Fallback", concierge_id),
            ("Gameplay", gameplay_id),
        ] {
            let brain_owner = brain.channel_allowed(channel_id);
            let owners = [
                channel_id == support_id,
                faq.private_faq_channel_owned_by_user(guild_id, channel_id, 42)
                    .await,
                concierge
                    .private_channel_owned_by_user(
                        guild_id,
                        channel_id,
                        42,
                        dl_community::faq::FAQ_CATEGORY_ID,
                    )
                    .await,
                brain_owner,
            ];
            assert_eq!(
                owners.into_iter().filter(|owned| *owned).count(),
                1,
                "{label}: {owners:?}"
            );
            if brain_owner {
                let context = dl_brain::DiscordQueryContext {
                    user_id: 42,
                    allow_discord_reads: true,
                    answer_context: None,
                    images: dl_brain::AttachedImages::default(),
                    readable_channel_ids: std::collections::BTreeSet::new(),
                    asked_in_channel_id: Some(42),
                    voiced: false,
                    message: None,
                };
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                let _ = brain
                    .outcome_for_question("Abrams?", context, 0, deadline)
                    .await;
            }
            brain_calls.push((
                retriever_calls.load(std::sync::atomic::Ordering::Relaxed),
                answerer_calls.load(std::sync::atomic::Ordering::Relaxed),
            ));
        }

        assert_eq!(brain_calls, vec![(0, 0), (0, 0), (0, 0), (1, 1)]);
    }

    #[test]
    fn private_overwrites_erlauben_nur_owner_und_bot() {
        assert!(private_channel_overwrites_are_owner_only(
            1,
            42,
            99,
            &private_overwrite_fixture(),
        ));
    }

    #[test]
    fn private_overwrites_brauchen_everyone_view_deny() {
        let mut overwrites = private_overwrite_fixture();
        overwrites.remove(0);

        assert!(!private_channel_overwrites_are_owner_only(
            1,
            42,
            99,
            &overwrites,
        ));
    }

    #[test]
    fn private_overwrites_verbieten_breite_rollensicht() {
        let mut overwrites = private_overwrite_fixture();
        overwrites.push(serenity::all::PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::empty(),
            kind: PermissionOverwriteType::Role(RoleId::new(7)),
        });

        assert!(!private_channel_overwrites_are_owner_only(
            1,
            42,
            99,
            &overwrites,
        ));
    }

    #[test]
    fn private_overwrites_verbieten_fremde_membersicht() {
        let mut overwrites = private_overwrite_fixture();
        overwrites.push(serenity::all::PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL,
            deny: Permissions::empty(),
            kind: PermissionOverwriteType::Member(UserId::new(7)),
        });

        assert!(!private_channel_overwrites_are_owner_only(
            1,
            42,
            99,
            &overwrites,
        ));
    }

    #[test]
    fn lfg_rankrollen_erkennen_ids_subranks_und_unverifiziert() {
        assert_eq!(
            rank_from_roles(&[(0, "Acolyte 2".to_string()), (0, "Emissary 1".to_string())]),
            ("Emissary".to_string(), 7, Some(1))
        );
        assert_eq!(
            rank_from_roles(&[(0, "Asc 3".to_string())]),
            ("Ascendant".to_string(), 10, Some(3))
        );
        assert_eq!(
            rank_from_roles(&[(1492959889767534602, "x".to_string())]),
            ("Oracle".to_string(), 8, Some(3))
        );
        assert_eq!(
            rank_from_roles(&[(0, "Unverifiziert Emissary".to_string())]),
            ("Emissary".to_string(), 7, Some(3))
        );
    }

    #[test]
    fn lfg_offtopic_channels_werden_erkannt() {
        assert!(is_lfg_offtopic_channel("Off Topic Voice 1"));
        assert!(!is_lfg_offtopic_channel("Casual Lane 1"));
    }

    #[test]
    fn lfg_member_count_filtert_bots() {
        let members = visible_lfg_member_ids(&[(1, false), (2, true), (3, false)]);
        assert_eq!(members, vec![1, 3]);
    }

    #[tokio::test]
    async fn concierge_send_without_connection_is_not_sent_and_stays_retryable() {
        use dl_community::concierge::{ChannelDelivery, ConciergePort};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener address");
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        let glue = ConciergeGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        assert!(matches!(
            glue.send_channel_once(42, Map::new()).await,
            Ok(ChannelDelivery::Unclear)
        ));
        drop(listener);
        assert!(glue.send_channel_once(42, Map::new()).await.is_err());
    }

    #[tokio::test]
    async fn concierge_startup_discord_calls_end_at_call_limit() {
        use dl_community::concierge::ConciergePort;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let call_limit = Duration::from_millis(120);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let glue = ConciergeGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        let mut body = Map::new();
        body.insert("content".into(), json!("ping"));

        let pinned = tokio::time::timeout(guard, glue.pinned_message(42, 55))
            .await
            .expect("pinned_message finished within guard");
        let cards = tokio::time::timeout(guard, glue.existing_pate_request_cards())
            .await
            .expect("existing_pate_request_cards finished within guard");
        let roles = tokio::time::timeout(guard, glue.role_member_ids(7, 9))
            .await
            .expect("role_member_ids finished within guard");
        let send = tokio::time::timeout(guard, glue.send_channel_text(42, "ping"))
            .await
            .expect("send_channel_text finished within guard");
        let edit = tokio::time::timeout(guard, glue.edit_channel_v2(42, 55, body))
            .await
            .expect("edit_channel_v2 finished within guard");
        let pin = tokio::time::timeout(guard, glue.pin_message(42, 55))
            .await
            .expect("pin_message finished within guard");
        server.abort();

        for error in [
            pinned.err(),
            cards.err(),
            roles.err(),
            send.err(),
            edit.err(),
            pin.err(),
        ] {
            assert!(
                error
                    .as_deref()
                    .is_some_and(|msg| msg.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)),
                "unexpected result: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn coach_members_fetch_fallback_returns_empty_on_later_page_timeout() {
        use dl_community::coaching::CoachingPort;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let app = axum::Router::new().route(
            "/api/v10/guilds/{guild}/members",
            axum::routing::get(move || {
                let seen = seen.clone();
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        let page: Vec<Value> = (1_u64..=1000)
                            .map(|id| crate::discord_pages::member_fixture(id, &["77"]))
                            .collect();
                        axum::Json(Value::Array(page))
                    } else {
                        std::future::pending::<axum::Json<Value>>().await
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coach mock");
        let addr = listener.local_addr().expect("coach mock addr");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve coach mock");
        });

        let call_limit = Duration::from_millis(150);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let glue = CoachingGlue {
            adapter,
            guild_id: 1,
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
        };
        let result = tokio::time::timeout(guard, glue.coach_members_fetch_fallback(77))
            .await
            .expect("coach fallback finished within guard");
        server.abort();

        assert!(result.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn invite_and_panel_edits_return_err_not_missing_on_stall() {
        use dl_community::coaching_requests::CoachingPort;
        use dl_community::faq::FaqPort;
        use dl_community::feedback_hub::FeedbackPort;
        use dl_community::invites::InvitePort;
        use dl_community::team_applications::{ModeratorEditError, TeamApplicationPort};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener addr");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let call_limit = Duration::from_millis(120);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let mut body = Map::new();
        body.insert("content".into(), json!("panel"));

        let invite_glue = InviteGlue {
            adapter: adapter.clone(),
        };
        let faq_glue = FaqGlue {
            adapter: adapter.clone(),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        let feedback_glue = FeedbackGlue {
            adapter: adapter.clone(),
        };
        let team_glue = TeamApplicationGlue {
            adapter: adapter.clone(),
        };
        let coaching_glue = CoachingReqGlue {
            adapter: adapter.clone(),
            uploader: crate::coaching_seam::CardUploader {
                client: reqwest::Client::new(),
                token: "test".to_string(),
            },
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
            website: None,
            precheck_timeout: call_limit,
            takeaway_reminder_enabled: false,
            future_only_delivery_required: false,
        };

        let invites = tokio::time::timeout(guard, invite_glue.guild_invite_codes(1))
            .await
            .expect("invites finished");
        let faq_edit = tokio::time::timeout(guard, faq_glue.edit_rich(42, 55, body.clone()))
            .await
            .expect("faq edit finished");
        let feedback_edit =
            tokio::time::timeout(guard, feedback_glue.edit_rich(42, 55, body.clone()))
                .await
                .expect("feedback edit finished");
        let team_edit = tokio::time::timeout(guard, team_glue.edit_panel(42, 55, body.clone()))
            .await
            .expect("team edit finished");
        let coaching_edit = tokio::time::timeout(guard, coaching_glue.edit_panel(42, 55, body))
            .await
            .expect("coaching edit finished");
        server.abort();

        assert!(invites
            .err()
            .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert!(faq_edit
            .err()
            .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert!(feedback_edit
            .err()
            .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert!(matches!(
            team_edit,
            Err(ModeratorEditError::Other(ref err))
                if err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)
        ));
        assert!(coaching_edit
            .err()
            .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
    }

    #[tokio::test]
    async fn coaching_writes_end_at_the_call_limit() {
        use axum::{routing::post, Json, Router};
        use dl_community::coaching_requests::{ChannelTextOutcome, CoachingPort};

        let slow_reply = Duration::from_secs(30);
        let app = Router::new()
            .route(
                "/api/v10/channels/42/threads",
                post(move || async move {
                    tokio::time::sleep(slow_reply).await;
                    Json(json!({
                        "id": "777",
                        "type": 11,
                        "guild_id": "1",
                        "name": "coaching-thread",
                        "parent_id": "42",
                        "message_count": 0,
                        "member_count": 1,
                        "thread_metadata": {
                            "archived": false,
                            "auto_archive_duration": 10080,
                            "archive_timestamp": "2026-12-27T00:00:00+00:00",
                            "locked": false
                        }
                    }))
                }),
            )
            .route(
                "/api/v10/channels/42/messages",
                post(move || async move { tokio::time::sleep(slow_reply).await }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coaching thread mock");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve coaching thread mock");
        });

        let call_limit = Duration::from_millis(80);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let coaching_glue = CoachingReqGlue {
            adapter,
            uploader: crate::coaching_seam::CardUploader {
                client: reqwest::Client::new(),
                token: "test".to_string(),
            },
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
            website: None,
            precheck_timeout: call_limit,
            takeaway_reminder_enabled: false,
            future_only_delivery_required: false,
        };

        let created = tokio::time::timeout(guard, coaching_glue.create_thread(42, "Coaching"))
            .await
            .expect("create_thread finished within guard");
        let panel = tokio::time::timeout(
            guard,
            coaching_glue.post_message(42, serde_json::Map::new(), Vec::new()),
        )
        .await
        .expect("post_message finished within guard");
        let notice = tokio::time::timeout(guard, coaching_glue.send_channel_text(42, "Hinweis"))
            .await
            .expect("send_channel_text finished within guard");
        server.abort();

        assert!(created.is_err());
        assert_eq!(panel, Ok(ChannelTextOutcome::Uncertain));
        assert_eq!(notice, Ok(ChannelTextOutcome::Uncertain));
    }

    #[tokio::test]
    async fn unconfigured_aimod_replies_clearly_through_dispatcher() {
        let calls: Arc<std::sync::Mutex<Vec<(String, Value)>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let calls_clone = calls.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let calls = calls_clone.clone();
                async move {
                    let path = uri.path().to_string();
                    let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                    calls
                        .lock()
                        .expect("calls lock")
                        .push((path.clone(), parsed));
                    if path.contains("/callback") {
                        (axum::http::StatusCode::NO_CONTENT, String::new())
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            json!({
                                "id": "9001",
                                "channel_id": "42",
                                "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                                "content": "",
                                "timestamp": "2026-12-28T00:00:00Z",
                                "tts": false,
                                "mention_everyone": false,
                                "mentions": [],
                                "mention_roles": [],
                                "attachments": [],
                                "embeds": [],
                                "pinned": false,
                                "type": 0
                            })
                            .to_string(),
                        )
                    }
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind discord mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter = DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        let mut router = dl_discord::InteractionRouter::new();
        register_aimod(&mut router, None);
        let router = Arc::new(router);

        let make_click = |custom_id: &str, permissions: &str| -> serenity::all::Interaction {
            serde_json::from_value(json!({
                "id": "4001",
                "application_id": "1",
                "type": 3,
                "data": { "custom_id": custom_id, "component_type": 2 },
                "guild_id": "7",
                "channel_id": "42",
                "message": {
                    "id": "888",
                    "channel_id": "42",
                    "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                    "content": "",
                    "timestamp": "2026-12-28T00:00:00Z",
                    "tts": false,
                    "mention_everyone": false,
                    "mentions": [],
                    "mention_roles": [],
                    "attachments": [],
                    "embeds": [],
                    "pinned": false,
                    "type": 0
                },
                "member": {
                    "user": { "id": "42", "username": "mod", "discriminator": "0000" },
                    "roles": [],
                    "joined_at": "2026-01-01T00:00:00Z",
                    "deaf": false,
                    "mute": false,
                    "flags": 0,
                    "permissions": permissions
                },
                "token": "tok-aimod",
                "version": 1,
                "locale": "de",
                "entitlements": [],
                "attachment_size_limit": 8388608
            }))
            .expect("component interaction")
        };

        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:accept:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 2);
            assert_eq!(recorded[0].1["type"], 5);
            assert_eq!(recorded[0].1["data"]["flags"], 64);
            assert_eq!(recorded[1].1["content"], MSG_AIMOD_NOT_CONFIGURED);
            assert_eq!(recorded[1].1["flags"], 64);
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:deny:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].1["type"], 4);
            assert_eq!(recorded[0].1["data"]["content"], MSG_AIMOD_NOT_CONFIGURED);
            assert_eq!(recorded[0].1["data"]["flags"], 64);
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:accept:case-1", "0"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 2);
            assert_eq!(
                recorded[1].1["content"],
                "Dir fehlt die Berechtigung für diese Aktion."
            );
        }

        calls.lock().expect("lock").clear();
        dl_discord::dispatch::dispatch(&adapter, &router, &make_click("aimod:unknown:case-1", "8"))
            .await;
        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].1["data"]["content"], "Unbekannte Aktion.");
        }

        server.abort();
    }

    #[tokio::test]
    async fn modglue_classifies_discord_http_errors_and_404_delete() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_moderation::moderation_system::ModerationPort;
        use dl_moderation::{ModPort, ModPortError};

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1002") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2001") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2002") {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2003") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                if method == axum::http::Method::PUT && path.ends_with("/bans/2004") {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    return (StatusCode::NO_CONTENT, Json(json!({})));
                }
                if method == axum::http::Method::PATCH && path.ends_with("/members/3001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10007, "message": "Unknown Member" })),
                    );
                }
                if method == axum::http::Method::PATCH && path.ends_with("/messages/4001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/messages/5001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/messages/5002") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(120));
        let pool = sqlx::PgPool::connect_lazy("postgres://127.0.0.1:1/unused").expect("lazy pool");
        let glue = ModGlue {
            adapter: adapter.clone(),
            tags: dl_community::tags::TagService::new(pool),
        };

        assert_eq!(
            ModerationPort::delete_message(&glue, 10, 1001, "already gone").await,
            Ok(())
        );
        assert!(matches!(
            ModerationPort::delete_message(&glue, 10, 1002, "no perms").await,
            Err(ModPortError::Refused(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2001, "no perms").await,
            Err(ModPortError::Refused(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2002, "429").await,
            Err(ModPortError::RateLimited(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2003, "500").await,
            Err(ModPortError::Uncertain(_))
        ));
        assert!(matches!(
            ModerationPort::ban_member(&glue, 1, 2004, "timeout").await,
            Err(ModPortError::Uncertain(_))
        ));
        assert!(matches!(
            ModerationPort::timeout_member(&glue, 1, 3001, 60, "gone").await,
            Err(ModPortError::NotFound(_))
        ));
        assert!(matches!(
            ModerationPort::update_case_components(&glue, 10, 4001, json!([])).await,
            Err(ModPortError::NotFound(_))
        ));
        assert_eq!(
            ModPort::fetch_reply_context(&glue, 1, 10, Some(10), Some(5001)).await,
            Ok(None)
        );
        assert!(matches!(
            ModPort::fetch_reply_context(&glue, 1, 10, Some(10), Some(5002)).await,
            Err(ModPortError::Uncertain(_))
        ));

        server.abort();
    }

    #[tokio::test]
    async fn foundation_glues_classify_discord_dm_and_user_errors() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::retention::{MissYouDelivery, RetentionPort as _};

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::GET && path.ends_with("/users/6001") {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "id": "6001",
                            "username": "anna_raw",
                            "global_name": "GlobalAnna",
                            "discriminator": "0000"
                        })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/users/6002") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10013, "message": "Unknown User" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/users/6003") {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9101/messages") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9102/messages") {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9103/messages") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9104/messages") {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    return (StatusCode::OK, Json(json!({ "id": "99999" })));
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(120));
        let retention = RetentionGlue {
            adapter: adapter.clone(),
        };

        assert_eq!(
            retention.fetch_user_name(6001).await,
            Ok(Some("GlobalAnna".to_string()))
        );
        assert_eq!(retention.fetch_user_name(6002).await, Ok(None));
        assert!(retention.fetch_user_name(6003).await.is_err());

        assert!(matches!(
            retention.send_miss_you_dm(9001, json!({}), json!([])).await,
            MissYouDelivery::Refused(_)
        ));
        assert!(matches!(
            classify_miss_you_dm_error(DmError::OptedOut),
            MissYouDelivery::Blocked
        ));
        let empty_body = serde_json::Map::new();
        let err_50007 = adapter
            .send_raw_public_typed(9101, &empty_body)
            .await
            .expect_err("50007");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_50007)),
            MissYouDelivery::Blocked
        ));
        let err_429 = adapter
            .send_raw_public_typed(9102, &empty_body)
            .await
            .expect_err("429");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_429)),
            MissYouDelivery::Refused(_)
        ));
        let err_500_open = adapter
            .send_raw_public_typed(9103, &empty_body)
            .await
            .expect_err("500 open");
        assert!(matches!(
            classify_dm_error(&DmError::open_channel(*err_500_open)),
            dl_moderation::ModPortError::Refused(_)
        ));
        let err_500 = adapter
            .send_raw_public_typed(9103, &empty_body)
            .await
            .expect_err("500");
        assert!(matches!(
            classify_dm_error(&DmError::send_message(*err_500)),
            dl_moderation::ModPortError::Uncertain(_)
        ));
        let err_timeout_open = adapter
            .send_raw_public_typed(9104, &empty_body)
            .await
            .expect_err("timeout open");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::open_channel(*err_timeout_open)),
            MissYouDelivery::Refused(_)
        ));
        let err_timeout = adapter
            .send_raw_public_typed(9104, &empty_body)
            .await
            .expect_err("timeout");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_timeout)),
            MissYouDelivery::Uncertain(_)
        ));

        server.abort();
    }

    #[tokio::test]
    async fn deliver_dm_distinguishes_open_channel_503_from_send_message_503() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::retention::{MissYouDelivery, RetentionPort as _};

        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(db.pool())
            .await
            .expect("register dm suppression policy");

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri, body: axum::body::Bytes| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::POST && path.ends_with("/users/@me/channels") {
                    let body_text = String::from_utf8_lossy(&body);
                    if body_text.contains("\"9201\"") {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "code": 0, "message": "Service Unavailable" })),
                        );
                    }
                    if body_text.contains("\"9202\"") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": "92020",
                                "type": 1,
                                "recipients": [{
                                    "id": "9202",
                                    "username": "user9202",
                                    "discriminator": "0000"
                                }]
                            })),
                        );
                    }
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92020/messages")
                {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let retention = RetentionGlue {
            adapter: adapter.clone(),
        };

        let open_503 = retention.send_miss_you_dm(9201, json!({}), json!([])).await;
        assert!(
            matches!(open_503, MissYouDelivery::Refused(_)),
            "channel open 503 must be Refused, not Uncertain"
        );

        let send_503 = retention.send_miss_you_dm(9202, json!({}), json!([])).await;
        assert!(
            matches!(send_503, MissYouDelivery::Uncertain(_)),
            "send message 503 must be Uncertain"
        );

        server.abort();
    }

    struct StagedDmSimulator {
        addr: std::net::SocketAddr,
        open_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>>,
        send_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl StagedDmSimulator {
        async fn start(open_fail_first_for: &[u64], send_fail_first_for: &[u64]) -> Self {
            use axum::{http::StatusCode, routing::any, Json, Router};

            let open_fail: Arc<HashSet<u64>> =
                Arc::new(open_fail_first_for.iter().copied().collect());
            let send_fail: Arc<HashSet<u64>> =
                Arc::new(send_fail_first_for.iter().copied().collect());
            let open_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>> =
                Arc::new(std::sync::Mutex::new(HashMap::new()));
            let send_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>> =
                Arc::new(std::sync::Mutex::new(HashMap::new()));

            let open_calls_srv = open_calls.clone();
            let send_calls_srv = send_calls.clone();
            let open_fail_srv = open_fail.clone();
            let send_fail_srv = send_fail.clone();

            let app = Router::new().fallback(any(
                move |method: axum::http::Method,
                      uri: axum::http::Uri,
                      body: axum::body::Bytes| {
                    let open_calls = open_calls_srv.clone();
                    let send_calls = send_calls_srv.clone();
                    let open_fail = open_fail_srv.clone();
                    let send_fail = send_fail_srv.clone();
                    async move {
                        let path = uri.path().trim_start_matches("/api/v10").to_string();
                        if method == axum::http::Method::POST && path == "/users/@me/channels" {
                            let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                            let user_id = parsed
                                .as_object()
                                .and_then(|map| map.values().next())
                                .and_then(Value::as_str)
                                .and_then(|raw| raw.parse::<u64>().ok())
                                .unwrap_or(0);
                            let attempt = {
                                let mut counts = open_calls.lock().expect("open_calls");
                                let entry = counts.entry(user_id).or_insert(0);
                                *entry += 1;
                                *entry
                            };
                            if open_fail.contains(&user_id) && attempt == 1 {
                                return (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({ "code": 0, "message": "Service Unavailable" })),
                                );
                            }
                            let channel_id = user_id * 10;
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "id": channel_id.to_string(),
                                    "type": 1,
                                    "recipients": [{
                                        "id": user_id.to_string(),
                                        "username": format!("user{user_id}"),
                                        "discriminator": "0000"
                                    }]
                                })),
                            );
                        }
                        if method == axum::http::Method::POST && path.ends_with("/messages") {
                            let channel_id = path
                                .strip_prefix("/channels/")
                                .and_then(|rest| rest.strip_suffix("/messages"))
                                .and_then(|raw| raw.parse::<u64>().ok())
                                .unwrap_or(0);
                            let user_id = channel_id / 10;
                            let attempt = {
                                let mut counts = send_calls.lock().expect("send_calls");
                                let entry = counts.entry(user_id).or_insert(0);
                                *entry += 1;
                                *entry
                            };
                            if send_fail.contains(&user_id) && attempt == 1 {
                                return (
                                    StatusCode::SERVICE_UNAVAILABLE,
                                    Json(json!({ "code": 0, "message": "Service Unavailable" })),
                                );
                            }
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "id": format!("{}", channel_id + attempt as u64),
                                    "channel_id": channel_id.to_string(),
                                    "content": "",
                                    "author": {
                                        "id": "1",
                                        "username": "bot",
                                        "discriminator": "0000"
                                    },
                                    "timestamp": "2026-12-29T12:00:00Z",
                                    "edited_timestamp": null,
                                    "tts": false,
                                    "mention_everyone": false,
                                    "mentions": [],
                                    "mention_roles": [],
                                    "attachments": [],
                                    "embeds": [],
                                    "pinned": false,
                                    "type": 0
                                })),
                            );
                        }
                        if method == axum::http::Method::PUT && path.contains("/roles/") {
                            return (StatusCode::NO_CONTENT, Json(json!({})));
                        }
                        if method == axum::http::Method::DELETE && path.ends_with("/roles/8001") {
                            return (
                                StatusCode::NOT_FOUND,
                                Json(json!({ "code": 10007, "message": "Unknown Member" })),
                            );
                        }
                        if method == axum::http::Method::DELETE && path.ends_with("/roles/8002") {
                            return (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                            );
                        }
                        if method == axum::http::Method::GET && path.contains("/members/") {
                            let id = path.rsplit('/').next().unwrap_or("0");
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "user": {
                                        "id": id,
                                        "username": format!("user{id}"),
                                        "discriminator": "0000"
                                    },
                                    "nick": format!("Coach{id}"),
                                    "roles": [],
                                    "joined_at": "2026-12-01T12:00:00Z",
                                    "deaf": false,
                                    "mute": false,
                                    "flags": 0
                                })),
                            );
                        }
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "code": 0, "message": format!("unexpected {method} {path}") })),
                        )
                    }
                },
            ));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            Self {
                addr,
                open_calls,
                send_calls,
                server,
            }
        }

        fn open_count(&self, user_id: u64) -> usize {
            self.open_calls
                .lock()
                .expect("open_calls")
                .get(&user_id)
                .copied()
                .unwrap_or(0)
        }

        fn send_count(&self, user_id: u64) -> usize {
            self.send_calls
                .lock()
                .expect("send_calls")
                .get(&user_id)
                .copied()
                .unwrap_or(0)
        }

        fn abort(self) {
            self.server.abort();
        }
    }

    async fn setup_dm_gate_db() -> dl_central_db::testing::TestDb {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(db.pool())
            .await
            .expect("register dm suppression policy");
        db
    }

    #[tokio::test]
    async fn reaction_role_unclear_send_keeps_reservation_and_unopened_retries() {
        use dl_community::reaction_roles::{ReactionRolePort as _, ReactionRoleService};

        const USER_UNCLEAR: u64 = 9301;
        const USER_UNOPENED: u64 = 9302;

        let db = setup_dm_gate_db().await;
        let sim = StagedDmSimulator::start(&[USER_UNOPENED], &[USER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());

        let glue = ReactionRoleGlue {
            adapter: adapter.clone(),
        };
        assert!(glue.remove_role(1, 42, 8001).await.is_ok());
        assert!(glue.remove_role(1, 42, 8002).await.is_err());

        let mapping_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO bot.reaction_role_mappings(
                guild_id, source_channel_id, message_id, emoji, role_id,
                dm_enabled, dm_text, remove_on_unreact, backfill_pending,
                active, created_at, updated_at
            )
            VALUES (42, 43, 7001, '✅', 5001, TRUE, 'Willkommen!', TRUE, FALSE, TRUE, now(), now())
            RETURNING id
            "#,
        )
        .fetch_one(db.pool())
        .await
        .expect("insert mapping");

        let emoji = ReactionType::Unicode("✅".to_string());
        let service_first = ReactionRoleService::new(
            db.pool().clone(),
            Arc::new(ReactionRoleGlue {
                adapter: adapter.clone(),
            }),
        );

        service_first
            .handle_reaction_add(42, 43, 7001, USER_UNCLEAR, &emoji, false)
            .await
            .expect("first unclear add");
        service_first
            .handle_reaction_add(42, 43, 7001, USER_UNOPENED, &emoji, false)
            .await
            .expect("first unopened add");

        let unclear_logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNCLEAR as i64)
        .fetch_one(db.pool())
        .await
        .expect("unclear dm_log");
        let unopened_logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNOPENED as i64)
        .fetch_one(db.pool())
        .await
        .expect("unopened dm_log");
        assert_eq!(
            unclear_logged, 1,
            "unclear send must keep dm_log reservation"
        );
        assert_eq!(
            unopened_logged, 0,
            "unopened channel must release dm_log reservation"
        );
        assert_eq!(sim.send_count(USER_UNCLEAR), 1);
        assert_eq!(sim.send_count(USER_UNOPENED), 0);

        let service_restarted =
            ReactionRoleService::new(db.pool().clone(), Arc::new(ReactionRoleGlue { adapter }));
        service_restarted
            .handle_reaction_add(42, 43, 7001, USER_UNCLEAR, &emoji, false)
            .await
            .expect("second unclear add");
        service_restarted
            .handle_reaction_add(42, 43, 7001, USER_UNOPENED, &emoji, false)
            .await
            .expect("second unopened add");

        assert_eq!(
            sim.send_count(USER_UNCLEAR),
            1,
            "unclear reaction-role DM must not repeat"
        );
        assert_eq!(
            sim.send_count(USER_UNOPENED),
            1,
            "unopened reaction-role DM must retry and deliver once"
        );
        let unopened_logged_after: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNOPENED as i64)
        .fetch_one(db.pool())
        .await
        .expect("unopened dm_log after retry");
        assert_eq!(unopened_logged_after, 1);

        sim.abort();
    }

    #[tokio::test]
    async fn coaching_notification_unclear_send_acks_and_unopened_retries() {
        use dl_community::coaching::{CoachingPlatformClient, CoachingSync};

        const USER_UNCLEAR: u64 = 9401;
        const USER_UNOPENED: u64 = 9402;

        struct QueuePlatformClient {
            pending: tokio::sync::Mutex<Vec<Value>>,
            acked: tokio::sync::Mutex<Vec<Value>>,
        }

        #[async_trait::async_trait]
        impl CoachingPlatformClient for QueuePlatformClient {
            async fn sync_coaches(&self, _coaches: &[Value]) -> bool {
                true
            }
            async fn due_notifications(&self) -> Vec<Value> {
                self.pending.lock().await.clone()
            }
            async fn ack_notifications(&self, items: &[Value]) -> bool {
                let mut pending = self.pending.lock().await;
                let mut acked = self.acked.lock().await;
                for item in items {
                    pending.retain(|candidate| candidate != item);
                    acked.push(item.clone());
                }
                true
            }
            async fn ack_request_created_notifications(&self, _request_ids: &[String]) -> bool {
                true
            }
        }

        let db = setup_dm_gate_db().await;
        let sim = StagedDmSimulator::start(&[USER_UNOPENED], &[USER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());

        let client = Arc::new(QueuePlatformClient {
            pending: tokio::sync::Mutex::new(vec![
                json!({
                    "id": 1,
                    "type": "reminder",
                    "discord_user_id": USER_UNCLEAR,
                    "coach_display": "CoachA",
                    "scheduled_at": "2026-12-30T18:00:00Z",
                }),
                json!({
                    "id": 2,
                    "type": "reminder",
                    "discord_user_id": USER_UNOPENED,
                    "coach_display": "CoachB",
                    "scheduled_at": "2026-12-30T18:00:00Z",
                }),
            ]),
            acked: tokio::sync::Mutex::new(Vec::new()),
        });
        let recipients =
            crate::coaching_seam::RecipientPolicy::new(Some(vec![USER_UNCLEAR, USER_UNOPENED]));

        let sync_first = CoachingSync {
            client: client.clone(),
            port: Arc::new(CoachingGlue {
                adapter: adapter.clone(),
                guild_id: 1,
                recipients: recipients.clone(),
            }),
            request_sink: None,
        };
        sync_first.process_notifications().await;

        assert_eq!(sim.send_count(USER_UNCLEAR), 1);
        assert_eq!(sim.send_count(USER_UNOPENED), 0);
        assert_eq!(
            client.acked.lock().await.len(),
            1,
            "unclear coaching notification must be acknowledged"
        );
        assert_eq!(
            client.pending.lock().await.len(),
            1,
            "unopened coaching notification must remain pending"
        );

        let sync_restarted = CoachingSync {
            client: client.clone(),
            port: Arc::new(CoachingGlue {
                adapter,
                guild_id: 1,
                recipients,
            }),
            request_sink: None,
        };
        sync_restarted.process_notifications().await;

        assert_eq!(
            sim.send_count(USER_UNCLEAR),
            1,
            "unclear coaching notification must not repeat on second pass"
        );
        assert_eq!(
            sim.send_count(USER_UNOPENED),
            1,
            "unopened coaching notification must retry and deliver once"
        );
        assert!(client.pending.lock().await.is_empty());
        assert_eq!(client.acked.lock().await.len(), 2);

        sim.abort();
    }

    #[tokio::test]
    async fn coaching_survey_embed_unclear_send_stops_and_unopened_retries() {
        use dl_community::coaching_requests::{activate_future_only, CoachingRequests};
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist, CoachingRecipientMode, CommunityOptions,
        };

        const PLAYER_UNCLEAR: u64 = 9501;
        const PLAYER_UNOPENED: u64 = 9502;

        let db = setup_dm_gate_db().await;
        assert!(activate_future_only(db.pool()).await.expect("activate"));
        sqlx::query(
            "UPDATE coaching.launch_steps SET started_at = now() - INTERVAL '2 hours', done_at = now() - INTERVAL '2 hours'",
        )
        .execute(db.pool())
        .await
        .expect("backdate launch anchor");

        for (req_id, session_id, user_id) in [
            (9501_i32, "sess-survey-unclear", PLAYER_UNCLEAR as i64),
            (9502_i32, "sess-survey-unopened", PLAYER_UNOPENED as i64),
        ] {
            sqlx::query(
                r#"
                INSERT INTO coaching.requests(
                    request_uid, bot_request_id, discord_user_id, discord_username,
                    rank, subrank, hero, status, created_at
                )
                VALUES (
                    $1, $2, $3, 'player',
                    'Oracle 3', '3', 'Haze', 'completed',
                    now() - INTERVAL '1 hour'
                )
                "#,
            )
            .bind(format!("uid-{req_id}"))
            .bind(req_id)
            .bind(user_id)
            .execute(db.pool())
            .await
            .expect("seed request");
            sqlx::query(
                r#"
                INSERT INTO coaching.sessions(
                    id, bot_request_id, discord_user_id, status, end_reason, created_at,
                    completed_at, reward_role_granted_at, reward_role_expires_at
                )
                VALUES (
                    $1, $2, $3, 'completed', 'completed',
                    now() - INTERVAL '1 hour',
                    now() - INTERVAL '10 minutes',
                    now() - INTERVAL '10 minutes',
                    now() + INTERVAL '7 days'
                )
                "#,
            )
            .bind(session_id)
            .bind(req_id)
            .bind(user_id)
            .execute(db.pool())
            .await
            .expect("seed session");
        }

        let sim = StagedDmSimulator::start(&[PLAYER_UNOPENED], &[PLAYER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let options = CommunityOptions {
            coaching_recipient_allowlist: Some(CoachingRecipientAllowlist::Mode(
                CoachingRecipientMode::FutureOnly,
            )),
            ..CommunityOptions::default()
        };

        let glue_first = crate::coaching_seam::coaching_glue(adapter.clone(), &options, None, true)
            .expect("glue");
        let coaching_first =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_first), None, 1, None);
        coaching_first.run_deadline_tick().await;

        assert_eq!(sim.send_count(PLAYER_UNCLEAR), 1);
        assert_eq!(sim.send_count(PLAYER_UNOPENED), 0);
        let unclear_gave_up: bool = sqlx::query_scalar(
            "SELECT gave_up_at IS NOT NULL FROM coaching.effect_attempts WHERE effect = 'survey_dm' AND subject = 'sess-survey-unclear'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unclear gave_up");
        let unopened_gave_up: bool = sqlx::query_scalar(
            "SELECT gave_up_at IS NOT NULL FROM coaching.effect_attempts WHERE effect = 'survey_dm' AND subject = 'sess-survey-unopened'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unopened gave_up");
        assert!(
            unclear_gave_up,
            "unclear survey send must persist gave_up_at"
        );
        assert!(
            !unopened_gave_up,
            "unopened survey send must stay retryable"
        );

        sqlx::query(
            "UPDATE coaching.effect_attempts SET next_attempt_at = now() - INTERVAL '1 minute' WHERE effect = 'survey_dm'",
        )
        .execute(db.pool())
        .await
        .expect("make retry due");

        let glue_restarted =
            crate::coaching_seam::coaching_glue(adapter, &options, None, true).expect("glue");
        let coaching_restarted =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_restarted), None, 1, None);
        coaching_restarted.run_deadline_tick().await;

        assert_eq!(
            sim.send_count(PLAYER_UNCLEAR),
            1,
            "unclear survey DM must not repeat after restart"
        );
        assert_eq!(
            sim.send_count(PLAYER_UNOPENED),
            1,
            "unopened survey DM must retry and succeed"
        );
        let unopened_sent: bool = sqlx::query_scalar(
            "SELECT survey_sent_at IS NOT NULL FROM coaching.sessions WHERE id = 'sess-survey-unopened'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unopened survey_sent_at");
        assert!(unopened_sent);

        sim.abort();
    }

    #[tokio::test]
    async fn coaching_welcome_dm_unclear_send_keeps_marker_and_unopened_retries() {
        use dl_community::coaching_requests::{activate_future_only, CoachingRequests};
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist, CoachingRecipientMode, CommunityOptions,
        };

        const COACH_UNCLEAR: u64 = 9601;
        const COACH_UNOPENED: u64 = 9602;

        let db = setup_dm_gate_db().await;
        assert!(activate_future_only(db.pool()).await.expect("activate"));

        let sim = StagedDmSimulator::start(&[COACH_UNOPENED], &[COACH_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let options = CommunityOptions {
            coaching_recipient_allowlist: Some(CoachingRecipientAllowlist::Mode(
                CoachingRecipientMode::FutureOnly,
            )),
            ..CommunityOptions::default()
        };

        let glue_first = crate::coaching_seam::coaching_glue(adapter.clone(), &options, None, true)
            .expect("glue");
        let coaching_first =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_first), None, 1, None);
        coaching_first.on_coach_role_gained(COACH_UNCLEAR).await;
        coaching_first.on_coach_role_gained(COACH_UNOPENED).await;

        assert_eq!(sim.send_count(COACH_UNCLEAR), 1);
        assert_eq!(sim.send_count(COACH_UNOPENED), 0);
        let unclear_row: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNCLEAR.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unclear onboarding row");
        assert_eq!(unclear_row, (true, Some("sending".to_string())));

        let unopened_row: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNOPENED.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unopened onboarding row");
        assert_eq!(unopened_row, (false, None));

        let glue_restarted =
            crate::coaching_seam::coaching_glue(adapter, &options, None, true).expect("glue");
        let coaching_restarted =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_restarted), None, 1, None);
        coaching_restarted.on_coach_role_gained(COACH_UNCLEAR).await;
        coaching_restarted
            .on_coach_role_gained(COACH_UNOPENED)
            .await;

        assert_eq!(
            sim.send_count(COACH_UNCLEAR),
            1,
            "unclear welcome DM must not repeat after restart"
        );
        assert_eq!(
            sim.send_count(COACH_UNOPENED),
            1,
            "unopened welcome DM must retry and succeed"
        );
        assert!(sim.open_count(COACH_UNOPENED) >= 2);
        let unopened_after: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNOPENED.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unopened onboarding row after retry");
        assert_eq!(unopened_after, (true, Some("dm".to_string())));

        sim.abort();
    }

    #[tokio::test]
    async fn faq_glue_treats_not_found_deletes_as_ok_and_propagates_forbidden() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::faq::FaqPort as _;

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1002") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/channels/7001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10003, "message": "Unknown Channel" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        let faq = FaqGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert_eq!(faq.delete_panel(10, 1001).await, Ok(()));
        assert!(faq.delete_panel(10, 1002).await.is_err());
        assert_eq!(faq.delete_message(10, 1001).await, Ok(()));
        assert!(faq.delete_message(10, 1002).await.is_err());
        assert_eq!(faq.delete_channel(7001).await, Ok(()));

        server.abort();
    }

    #[tokio::test]
    async fn survey_glue_classifies_open_503_as_failed_and_send_503_as_uncertain() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::leave_survey::{SurveyDmDelivery, SurveyPort as _};

        let db = setup_dm_gate_db().await;

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri, body: axum::body::Bytes| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::POST && path.ends_with("/users/@me/channels") {
                    let body_text = String::from_utf8_lossy(&body);
                    if body_text.contains("\"9251\"") {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "code": 0, "message": "Service Unavailable" })),
                        );
                    }
                    for uid in ["9252", "9253", "9254"] {
                        if body_text.contains(&format!("\"{uid}\"")) {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "id": format!("{uid}0"),
                                    "type": 1,
                                    "recipients": [{
                                        "id": uid,
                                        "username": format!("user{uid}"),
                                        "discriminator": "0000"
                                    }]
                                })),
                            );
                        }
                    }
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92520/messages")
                {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92530/messages")
                {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92540/messages")
                {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let survey = SurveyGlue { adapter };

        assert!(matches!(
            survey.send_survey_dm(9251, json!({}), json!([])).await,
            SurveyDmDelivery::Failed(_)
        ));
        assert!(matches!(
            survey.send_survey_dm(9252, json!({}), json!([])).await,
            SurveyDmDelivery::Uncertain(_)
        ));
        assert!(matches!(
            survey.send_survey_dm(9253, json!({}), json!([])).await,
            SurveyDmDelivery::Failed(_)
        ));
        assert_eq!(
            survey.send_survey_dm(9254, json!({}), json!([])).await,
            SurveyDmDelivery::Blocked
        );

        server.abort();
    }
}
