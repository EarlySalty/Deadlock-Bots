use super::direct::event_images;
use super::direct::BrainDirectReplyPort;
use std::collections::HashMap;
use std::time::Duration;
use std::time::Instant;

pub(super) const BRAIN_CONVERSATION_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct BrainConversations {
    pub(super) entries: HashMap<(u64, u64, u64), BrainConversation>,
}

pub(super) struct BrainTurn {
    pub(super) reply_id: u64,
    pub(super) question: String,
    quoted_author_id: Option<u64>,
    pub(super) answer: String,
    pub(super) origin: dl_brain::TextOrigin,
}

pub(super) struct BrainQuestion {
    pub(super) text: String,
    pub(super) images: dl_brain::AttachedImages,
    pub(super) origin: dl_brain::TextOrigin,
    pub(super) quoted_author_id: Option<u64>,
}

impl BrainQuestion {
    pub(super) fn own(event: &dl_discord::MessageEvent, text: &str) -> Self {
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

pub(super) struct BrainConversation {
    pub(super) turns: Vec<BrainTurn>,
    pub(super) last_reply: Instant,
    pub(super) bare_mention_suppressed: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ConversationQuestion {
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

    pub(super) fn bare_mention_suppressed(&mut self, key: (u64, u64, u64), now: Instant) -> bool {
        self.prune(now);
        self.entries
            .get(&key)
            .is_some_and(|conversation| conversation.bare_mention_suppressed)
    }

    pub(super) fn clear_bare_mention_suppressed(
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

    pub(super) fn history(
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

    pub(super) fn question(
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
    pub(super) fn record(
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
    pub(super) fn record_turn(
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
pub(super) enum BrainAsk {
    Addressed,
    Implicit,
    Proactive,
}

impl BrainAsk {
    pub(super) fn addressed(self) -> bool {
        self == Self::Addressed
    }

    pub(super) fn proactive(self) -> bool {
        self == Self::Proactive
    }

    pub(super) fn member_message(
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
