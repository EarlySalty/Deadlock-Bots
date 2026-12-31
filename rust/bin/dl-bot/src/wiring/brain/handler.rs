use super::brain_followup;
use super::conversation::BrainAsk;
use super::conversation::BrainConversations;
use super::conversation::BrainQuestion;
use super::conversation::ConversationQuestion;
use super::conversation::BRAIN_CONVERSATION_TTL;
use super::direct::brain_answer_context;
use super::direct::brain_channel_is_public;
use super::direct::direct_brain_question;
use super::direct::event_images;
use super::direct::guide_channel;
use super::direct::guide_question;
use super::direct::reply_question;
use super::direct::unprompted_candidate;
use super::direct::BrainDirectReplyPort;
use super::reply::brain_action_embed_body;
use super::reply::brain_answer_embed_body;
use super::reply::brain_bridge_reply_from_body;
use super::reply::brain_ephemeral_reply;
use super::reply::brain_failure_notice;
use super::reply::brain_public_message_body;
use super::reply::direct_brain_reply_body;
use super::reply::direct_brain_text;
use crate::brain_names::BrainEmojiIndex;
use crate::wiring::author_is_admin;
use dl_community::brain_reply_owner::BrainMessageOwner;
use dl_community::brain_reply_owner::BrainReplier;
use dl_community::brain_reply_owner::BrainReplyOwners;
use dl_discord::BridgeInteraction;
use dl_discord::BridgeReply;
use dl_discord::CommandSpec;
use dl_discord::DiscordAdapter;
use dl_discord::InteractionHandler;
use dl_discord::{FeatureKey, Scope};
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Weak;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Mutex;
use tokio::time::timeout;

const BRAIN_USAGE: &str = "🧠 Nutze `/brain frage:<deine Frage>`. Du kannst dir auch einen Build bauen und im Spiel veröffentlichen lassen.";

#[cfg(test)]
pub(super) const BRAIN_DAILY_LIMIT: &str = dl_brain::BRAIN_DAILY_LIMIT_TEXT;

const BRAIN_OPTED_OUT: &str = dl_brain::BRAIN_OPTED_OUT_TEXT;

const BRAIN_TOO_LONG: &str =
    "Das ist ja ein halber Roman 😅. Pack deine Frage in unter {max} Zeichen.";

pub(super) const BRAIN_PRIVATE_HELP: &str = "Private Fragen kann ich gerade nicht sicher beantworten. Für persönliche Hilfe öffne ein Ticket in <#1459628609705738539>. Allgemeine Fragen zum Server kannst du in <#1426220702054355077> stellen, ohne persönliche Angaben.";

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
    pub(super) handler: Weak<BrainHandler>,
    pub(super) replies: Arc<dyn BrainDirectReplyPort>,
}

impl MentionOwner {
    pub fn new(handler: &Arc<BrainHandler>) -> Arc<Self> {
        Self::with_replies(handler, handler.adapter.clone())
    }

    pub(super) fn with_replies(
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

impl BrainHandler {
    pub(super) async fn conversation_question(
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

    pub(super) fn channel_allowed(&self, channel_id: u64) -> bool {
        self.all_guild_channels
            || self
                .channel_allowlist
                .as_ref()
                .map(|allowlist| allowlist.contains(&channel_id))
                .unwrap_or(false)
    }

    pub(super) fn answer_deadline(&self) -> tokio::time::Instant {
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

    pub(super) async fn outcome_for_question(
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
        let (outcome, actions) = outcome.split_links();
        let mut bodies = match outcome {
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
            | dl_brain::BrainOutcome::BackendError
            | dl_brain::BrainOutcome::Linked { .. } => Vec::new(),
        };
        if let Some(last) = bodies.last_mut() {
            dl_community::concierge_community::append_link_row(last, &actions);
        }
        bodies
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
    pub(super) async fn handle_message_event_with_replies(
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
                let addressed = owner == Some(BrainReplier::Mention)
                    || self
                        .followup_verdict(
                            event,
                            replies,
                            &text,
                            &previous_question,
                            previous_question_quoted_author_id,
                            &brain_reply_ids,
                        )
                        .await
                        == brain_followup::Verdict::ForBrain;
                if addressed {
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

    pub(super) async fn cached_followup_decision(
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
        use brain_followup::Verdict;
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
        let Some(classifier) = self.followup_classifier.as_deref() else {
            return brain_followup::unavailable("not_configured");
        };
        let mut recent_chat = match tokio::time::timeout_at(
            deadline,
            replies.followup_context(event, brain_reply_ids, deadline),
        )
        .await
        {
            Ok(Some(chat)) => chat,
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
        let verdict = brain_followup::is_addressed_to_brain(
            classifier,
            text,
            previous_question,
            &recent_chat,
            deadline,
        )
        .await;
        if verdict != Verdict::Unavailable {
            tracing::info!(
                channel_id = event.channel_id,
                message_id = event.message_id,
                ?verdict,
                "brain_followup_classifier_decided"
            );
        }
        verdict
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

    pub(super) async fn answer_discord_event(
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
        let (outcome, actions) = match outcome.map(dl_brain::BrainOutcome::split_links) {
            Some((outcome, actions)) => (Some(outcome), actions),
            None => (None, Vec::new()),
        };
        let mut failed = matches!(outcome, None | Some(dl_brain::BrainOutcome::BackendError));
        let extend_conversation = !matches!(
            outcome,
            Some(dl_brain::BrainOutcome::DailyLimit | dl_brain::BrainOutcome::OptedOut)
        );
        let voiced = context.voiced;
        let notice = |kind: dl_brain::BrainNotice| kind.text(voiced).to_owned();
        let parts = match &outcome {
            Some(dl_brain::BrainOutcome::Answer(answer)) if !answer.trim().is_empty() => {
                Some((answer.clone(), String::new()))
            }
            Some(dl_brain::BrainOutcome::ActionAnswer { answer, receipt }) => {
                Some((answer.clone(), receipt.clone()))
            }
            _ => None,
        };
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
                | dl_brain::BrainOutcome::Answer(_)
                | dl_brain::BrainOutcome::Linked { .. },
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
            let shown = match &parts {
                Some((answer, receipt)) => direct_brain_text(answer, receipt, &self.emoji_index),
                None => text.clone(),
            };
            let mut body = direct_brain_reply_body(event, &shown);
            dl_community::concierge_community::append_link_row(&mut body, &actions);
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

pub(super) fn parse_brain_question(content: &str) -> Option<String> {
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

pub(super) fn spawn_brain_command_with_replies(
    handler: Arc<BrainHandler>,
    dispatcher: &dl_discord::Dispatcher,
    replies: Arc<dyn BrainDirectReplyPort>,
) -> tokio::task::JoinHandle<()> {
    let mut messages = dispatcher
        .subscribe_messages(Scope::Feature(FeatureKey::Brain))
        .with_direct_messages();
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
