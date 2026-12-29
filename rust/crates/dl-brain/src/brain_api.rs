use crate::images::ImageFetcher;
use crate::links::{
    leading_units, only_forum_links, truncate_utf16, without_links, wrap_forum_links,
};
use crate::receipt::{shortened_above, split_receipt, units_above, GRAPHIC, PARAGRAPH};
use crate::{
    AiAnswerer, AnswerContext, AttachedImages, BrainError, BrainOutcome, ChatEntry,
    ConversationReply, DialogEntry, DialogSpeaker, DiscordConversation, DiscordConversationRequest,
    DiscordMessage, DiscordQueryContext, ImageLimits,
};
use brain_client::{
    AnswerProfile, AnswerStatus, AsyncBrainClient, BotIdentity, BotTask, BotTaskRequest,
    BotTaskResult, ClientError, DiscordAnswerOptions, PublicAnswerResponse, Query,
    BOT_TASK_VERSION,
};
use brain_contracts::bot_tasks::{
    BotReply, ChatLine, ConversationTask, DialogRole, DialogTurn, ReplySignal, SilentReason,
    TaskFailure, BUILD_PUBLICATION_STATUS_QUESTION, MAX_CHAT_LINES, MAX_CHAT_LINE_CHARS,
    MAX_DIALOG_CHARS, MAX_DIALOG_TURNS, MAX_LABEL_CHARS, MAX_READABLE_CHANNELS,
    MAX_TASK_TEXT_CHARS,
};
use brain_contracts::image::QueryImage;
use brain_contracts::invite::{
    HandledChatLine, InviteChatLine, InviteHandledCheck, InviteTurn, InviteTurnAction,
    InviteTurnDecision,
};
use brain_contracts::public_api::PublicCitation;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

static INSTANCE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
const CONVERSATION_ANSWER_UNITS: usize = 3800;
const REPEAT_PAUSE: Duration = Duration::from_secs(1);
const COACHING_CHANNEL_REFERENCE: &str = "<#1494373349944459355>";

pub struct BrainApiAnswerer {
    client: AsyncBrainClient,
    namespace: String,
    scopes: BTreeSet<String>,
    sequence: AtomicU64,
    admission: tokio::sync::Semaphore,
    timeout: Duration,
    images: ImageFetcher,
    voice: crate::VoiceSwitch,
}

impl BrainApiAnswerer {
    pub fn new(
        endpoint: &str,
        token: &str,
        timeout: Duration,
        namespace: String,
        scopes: BTreeSet<String>,
    ) -> Result<Self, BrainError> {
        if namespace.is_empty()
            || namespace.len() > 64
            || !namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || scopes != BTreeSet::from(["bot.public".to_owned()])
        {
            return Err(backend_error());
        }
        let instance = INSTANCE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| backend_error())?
            .as_nanos();
        let nonce = format!(
            "{:x}",
            Sha256::digest(format!("{time}:{}:{instance}", std::process::id()).as_bytes())
        );
        let namespace = format!("{namespace}-{}", &nonce[..32]);
        let client =
            AsyncBrainClient::new_local(endpoint, token, timeout).map_err(|_| backend_error())?;
        let candidate = Self {
            client,
            namespace,
            scopes,
            sequence: AtomicU64::new(0),
            admission: tokio::sync::Semaphore::new(4),
            timeout,
            images: ImageFetcher::new(ImageLimits::default())?,
            voice: crate::VoiceSwitch::default(),
        };
        candidate
            .query("validation")?
            .validate()
            .map_err(|_| backend_error())?;
        Ok(candidate)
    }

    pub fn with_voice(mut self, voice: crate::VoiceSwitch) -> Self {
        self.voice = voice;
        self
    }

    pub fn with_image_limits(mut self, limits: ImageLimits) -> Result<Self, BrainError> {
        self.images = ImageFetcher::new(limits)?;
        Ok(self)
    }

    fn query(&self, question: &str) -> Result<Query, BrainError> {
        let sequence = next_sequence(&self.sequence).ok_or_else(backend_error)?;
        let id = format!("{}-{sequence}", self.namespace);
        Ok(Query {
            answer_context: None,
            request_id: id.clone(),
            conversation_id: id,
            text: question.to_owned(),
            domain: None,
            requested_scopes: self.scopes.clone(),
            profile: AnswerProfile::Explain,
            patch: None,
            mode: None,
            images: Vec::new(),
            dialog: Vec::new(),
        })
    }

    async fn admit(&self) -> Result<tokio::sync::SemaphorePermit<'_>, BrainError> {
        self.admission.acquire().await.map_err(|_| backend_error())
    }

    async fn admit_with_images(
        &self,
        question: &str,
        user_id: u64,
        attached: &AttachedImages,
        follow_up: bool,
    ) -> Result<(tokio::sync::SemaphorePermit<'_>, Vec<QueryImage>), BrainError> {
        let prepared = self.images.attached(user_id, attached).await?;
        if crate::images::unusable_image_turn(question, attached, &prepared) {
            return Err(classified_backend_error("bild"));
        }
        let permit = self.admit().await?;
        let images = if attached.is_empty() && follow_up {
            self.images.earlier(user_id, attached)
        } else {
            prepared
        };
        Ok((permit, images))
    }

    async fn prepare_conversation(
        &self,
        request: &DiscordConversationRequest,
    ) -> Result<(tokio::sync::SemaphorePermit<'_>, BotTaskRequest), BrainError> {
        let (permit, images) = self
            .admit_with_images(
                conversation_text(&request.task),
                request.user_id,
                &request.images,
                follows_up(&request.task),
            )
            .await?;
        let sequence = next_sequence(&self.sequence).ok_or_else(backend_error)?;
        let task_request = BotTaskRequest {
            discord_message: request_message(request),
            contract_version: BOT_TASK_VERSION.to_owned(),
            request_id: format!("{}-{sequence}", self.namespace),
            identity: BotIdentity::Discord {
                guild_id: request.guild_id,
                channel_id: request.channel_id,
                user_id: request.user_id,
            },
            task: BotTask::Conversation(conversation_task(
                &request.task,
                images,
                self.voice.active(request.channel_id),
            )?),
        };
        Ok((permit, task_request))
    }

    async fn within_timeout<T>(
        &self,
        answer: impl std::future::Future<Output = Result<T, BrainError>>,
    ) -> Result<T, BrainError> {
        tokio::time::timeout(self.timeout, answer)
            .await
            .unwrap_or_else(|_| Err(classified_backend_error("transport")))
    }

    async fn publish(
        &self,
        request: &DiscordConversationRequest,
        deadline: tokio::time::Instant,
    ) -> Result<ConversationReply, BrainError> {
        let Ok(prepared) =
            tokio::time::timeout_at(deadline, self.prepare_conversation(request)).await
        else {
            return Err(classified_backend_error("frist"));
        };
        let (_permit, task_request) = prepared?;
        if tokio::time::Instant::now() >= deadline {
            return Err(classified_backend_error("frist"));
        }
        let Ok(sent) = tokio::time::timeout_at(deadline, self.client.task(&task_request)).await
        else {
            tracing::warn!(klasse = "frist", "Build-Veröffentlichung ohne Antwort");
            return Err(BrainError::OutcomeUnknown);
        };
        let response = match sent {
            Ok(response) => response,
            Err(error) => return publication_error(error),
        };
        tracing::info!(request_id = %response.request_id, "Discord-Brain-Aufgabe beantwortet");
        project_conversation_bounded(response.result, conversation_units(&request.task))
            .map_err(|_| BrainError::OutcomeUnknown)
    }

    async fn answer_ticket(
        &self,
        question: &str,
        user_id: u64,
        task: &crate::DiscordAnswerTask,
        dialog: &crate::UserDialog,
        readable_channel_ids: &BTreeSet<u64>,
    ) -> Result<BrainOutcome, BrainError> {
        if question.trim().is_empty() || question.chars().count() > 4000 || user_id == 0 {
            return Err(classified_backend_error("anfrage"));
        }
        tokio::time::timeout(self.timeout, async {
            let _permit = self.admit().await?;
            let query = self.query(question)?;
            let response = if !readable_channel_ids.is_empty() {
                self.client
                    .answer_discord_task_scoped(
                        &query,
                        user_id,
                        task,
                        (dialog.questions(), dialog.answers()),
                        &bounded_readable(readable_channel_ids),
                    )
                    .await
            } else if dialog.is_empty() {
                self.client.answer_discord_task(&query, user_id, task).await
            } else {
                self.client
                    .answer_discord_task_with_dialog(
                        &query,
                        user_id,
                        task,
                        dialog.questions(),
                        dialog.answers(),
                    )
                    .await
            }
            .map_err(client_error)?;
            tracing::info!(
                request_id = %response.request_id,
                status = ?response.status,
                "Discord-Brain-Aufgabe empfangen"
            );
            project_bounded(response, 1800)
        })
        .await
        .map_err(|_| classified_backend_error("transport"))?
    }

    async fn answer_query(
        &self,
        question: &str,
        asker: Option<(u64, &AttachedImages)>,
        reads: Reads<'_>,
        answer_context: Option<AnswerContext>,
        (user_questions, user_answers): (&[String], &[String]),
        max_units: usize,
    ) -> Result<BrainOutcome, BrainError> {
        let within = reads.within.filter(|readable| !readable.is_empty());
        let user_id = asker.map(|(user_id, _)| user_id);
        if question.trim().is_empty() || question.chars().count() > 4000 || user_id == Some(0) {
            return Err(classified_backend_error("anfrage"));
        }
        let answer = async {
            let (_permit, images) = match asker {
                Some((user_id, attached)) => {
                    self.admit_with_images(question, user_id, attached, !user_questions.is_empty())
                        .await?
                }
                None => (self.admit().await?, Vec::new()),
            };
            let mut query = self.query(question)?;
            query.images = images;
            let needs_plain_request =
                within.is_none() && user_questions.is_empty() && asks_invite_status(&query);
            let message = reads.message.filter(|message| {
                message.valid()
                    && reads.asked_in == Some(message.channel_id)
                    && !needs_plain_request
            });
            if user_questions.is_empty() && message.is_none() {
                query.answer_context = answer_context;
            }
            let identified = user_id.is_some() && message.is_some();
            let client = self.client.with_discord_options(DiscordAnswerOptions {
                voice: reads.voiced && reads.asked_in.is_some(),
            });
            let send = || async {
                match (user_id, within, message) {
                    (Some(user_id), within, Some(message)) => {
                        client
                            .answer_for_discord_message(
                                &query,
                                user_id,
                                (user_questions, user_answers),
                                &within.map(bounded_readable).unwrap_or_default(),
                                message,
                            )
                            .await
                    }
                    (Some(user_id), Some(readable), None) => {
                        client
                            .answer_for_discord_scoped(
                                &query,
                                user_id,
                                (user_questions, user_answers),
                                &bounded_readable(readable),
                                reads.asked_in,
                            )
                            .await
                    }
                    (Some(user_id), None, None) if !user_questions.is_empty() => {
                        client
                            .answer_for_discord_with_dialog_and_read_access(
                                &query,
                                user_id,
                                user_questions,
                                user_answers,
                                false,
                            )
                            .await
                    }
                    (Some(user_id), None, None) => {
                        client
                            .answer_for_discord_with_read_access(&query, user_id, false)
                            .await
                    }
                    (None, _, _) if !user_questions.is_empty() => return Err(backend_error()),
                    (None, _, _) => self.client.answer(&query).await,
                }
                .map_err(|error| request_error(error, identified))
            };
            let response = with_one_repeat(send).await?;
            tracing::info!(
                request_id = %response.request_id,
                status = ?response.status,
                "Discord-Brain-Antwort empfangen"
            );
            project_bounded(response, max_units)
        };
        self.within_timeout(answer).await
    }
}

async fn with_one_repeat<T, F>(send: impl Fn() -> F) -> Result<T, BrainError>
where
    F: std::future::Future<Output = Result<T, BrainError>>,
{
    let first = send().await;
    if !matches!(first, Err(BrainError::OutcomeUnknown)) {
        return first;
    }
    tracing::warn!("Brain-Anfrage ohne Antwort, wird einmal wiederholt");
    tokio::time::sleep(REPEAT_PAUSE).await;
    send().await.map_err(|error| match error {
        BrainError::OutcomeUnknown => classified_backend_error("wiederholung"),
        error => error,
    })
}

fn asks_invite_status(query: &Query) -> bool {
    brain_contracts::invite::requested(query)
        || brain_contracts::invite::requested(&Query {
            text: brain_contracts::discord_task::without_platform_ids(&query.text),
            ..query.clone()
        })
}

fn bounded_dialog(entries: &[DialogEntry]) -> Vec<DialogTurn> {
    let mut used = 0;
    let mut turns: Vec<DialogTurn> = entries
        .iter()
        .rev()
        .filter(|entry| !entry.text.trim().is_empty())
        .take(MAX_DIALOG_TURNS)
        .take_while(|entry| {
            used += entry.text.chars().count();
            used <= MAX_DIALOG_CHARS
        })
        .map(|entry| DialogTurn {
            role: match entry.speaker {
                DialogSpeaker::User => DialogRole::User,
                DialogSpeaker::Assistant => DialogRole::Assistant,
            },
            text: entry.text.clone(),
            sent_at_unix: entry.sent_at_unix.filter(|sent| *sent > 0),
        })
        .collect();
    turns.reverse();
    turns
}

fn bounded_chat(entries: &[ChatEntry]) -> Vec<ChatLine> {
    let mut lines: Vec<ChatLine> = entries
        .iter()
        .rev()
        .filter(|entry| !entry.text.trim().is_empty() && !entry.author.trim().is_empty())
        .take(MAX_CHAT_LINES)
        .map(|entry| ChatLine {
            author: entry.author.chars().take(MAX_LABEL_CHARS).collect(),
            text: entry.text.chars().take(MAX_CHAT_LINE_CHARS).collect(),
        })
        .collect();
    lines.reverse();
    lines
}

pub fn bounded_turn(turn: &InviteTurn) -> InviteTurn {
    let line = |line: &InviteChatLine| {
        let text: String = line.text.chars().take(MAX_CHAT_LINE_CHARS).collect();
        (!text.trim().is_empty()).then_some(InviteChatLine {
            speaker: line.speaker,
            text,
        })
    };
    let mut recent: Vec<InviteChatLine> = turn.recent.iter().filter_map(line).collect();
    recent.drain(..recent.len().saturating_sub(MAX_CHAT_LINES));
    InviteTurn {
        message: turn.message.chars().take(MAX_TASK_TEXT_CHARS).collect(),
        reply_to: turn.reply_to.as_ref().and_then(line),
        recent,
        member: turn.member.clone(),
    }
}

pub fn bounded_handled(check: &InviteHandledCheck) -> InviteHandledCheck {
    let mut after: Vec<HandledChatLine> = check
        .after
        .iter()
        .filter_map(|line| {
            let text: String = line.text.chars().take(MAX_CHAT_LINE_CHARS).collect();
            (!text.trim().is_empty()).then_some(HandledChatLine {
                speaker: line.speaker,
                text,
            })
        })
        .collect();
    after.drain(..after.len().saturating_sub(MAX_CHAT_LINES));
    InviteHandledCheck {
        request: check.request.chars().take(MAX_TASK_TEXT_CHARS).collect(),
        after,
    }
}

fn request_message(request: &DiscordConversationRequest) -> Option<DiscordMessage> {
    request.message.filter(|message| {
        message.valid()
            && message.channel_id == request.channel_id
            && message.guild_id == request.guild_id
    })
}

fn follows_up(task: &DiscordConversation) -> bool {
    match task {
        DiscordConversation::Concierge { history, .. }
        | DiscordConversation::Faq { history, .. } => !history.is_empty(),
        _ => false,
    }
}

fn conversation_text(task: &DiscordConversation) -> &str {
    match task {
        DiscordConversation::Concierge { question, .. }
        | DiscordConversation::PublishBuild { question, .. }
        | DiscordConversation::Faq { question, .. } => question,
        DiscordConversation::PassiveHelp { message, .. }
        | DiscordConversation::VoiceHint { message } => message,
        DiscordConversation::InviteTurn { turn } => &turn.message,
        DiscordConversation::InviteHandled { check } => &check.request,
        DiscordConversation::InviteNotice { .. } => "",
        DiscordConversation::BuildPublishStatus { .. } => BUILD_PUBLICATION_STATUS_QUESTION,
    }
}

fn conversation_task(
    task: &DiscordConversation,
    images: Vec<QueryImage>,
    voice: bool,
) -> Result<ConversationTask, BrainError> {
    if !images.is_empty()
        && matches!(
            task,
            DiscordConversation::PublishBuild { .. }
                | DiscordConversation::BuildPublishStatus { .. }
                | DiscordConversation::VoiceHint { .. }
                | DiscordConversation::InviteNotice { .. }
                | DiscordConversation::InviteTurn { .. }
                | DiscordConversation::InviteHandled { .. }
        )
    {
        return Err(classified_backend_error("anfrage"));
    }
    Ok(match task {
        DiscordConversation::Concierge {
            question,
            history,
            readable_channel_ids,
        } => ConversationTask::DiscordConcierge {
            question: question.clone(),
            history: bounded_dialog(history),
            readable_channel_ids: bounded_readable(readable_channel_ids),
            member_facts: Vec::new(),
            images,
            publish_origin: None,
            voice,
        },
        DiscordConversation::PublishBuild {
            question, origin, ..
        } => ConversationTask::DiscordConcierge {
            question: question.clone(),
            history: Vec::new(),
            readable_channel_ids: BTreeSet::from([origin.channel_id]),
            member_facts: Vec::new(),
            images: Vec::new(),
            publish_origin: Some(*origin),
            voice: false,
        },
        DiscordConversation::BuildPublishStatus { origin } => ConversationTask::DiscordConcierge {
            question: BUILD_PUBLICATION_STATUS_QUESTION.to_owned(),
            history: Vec::new(),
            readable_channel_ids: BTreeSet::from([origin.channel_id]),
            member_facts: Vec::new(),
            images: Vec::new(),
            publish_origin: Some(*origin),
            voice: false,
        },
        DiscordConversation::Faq {
            question,
            history,
            readable_channel_ids,
        } => ConversationTask::DiscordFaq {
            question: question.clone(),
            history: bounded_dialog(history),
            readable_channel_ids: bounded_readable(readable_channel_ids),
            images,
            voice,
        },
        DiscordConversation::PassiveHelp {
            message,
            recent_messages,
            readable_channel_ids,
        } => ConversationTask::DiscordPassiveHelp {
            message: message.clone(),
            recent_messages: bounded_chat(recent_messages),
            readable_channel_ids: bounded_readable(readable_channel_ids),
            images,
        },
        DiscordConversation::VoiceHint { message } => ConversationTask::DiscordVoiceHint {
            message: message.clone(),
        },
        DiscordConversation::InviteNotice { notice } => ConversationTask::DiscordInviteNotice {
            notice: notice.clone(),
        },
        DiscordConversation::InviteTurn { turn } => ConversationTask::DiscordInviteTurn {
            turn: bounded_turn(turn),
        },
        DiscordConversation::InviteHandled { check } => ConversationTask::DiscordInviteHandled {
            check: bounded_handled(check),
        },
    })
}

#[derive(Clone, Copy)]
struct Reads<'a> {
    within: Option<&'a BTreeSet<u64>>,
    asked_in: Option<u64>,
    voiced: bool,
    message: Option<DiscordMessage>,
}

impl Reads<'_> {
    const NONE: Self = Self {
        within: None,
        asked_in: None,
        voiced: false,
        message: None,
    };
}

fn bounded_readable(readable_channel_ids: &BTreeSet<u64>) -> BTreeSet<u64> {
    readable_channel_ids
        .iter()
        .copied()
        .take(MAX_READABLE_CHANNELS)
        .collect()
}

fn conversation_units(task: &DiscordConversation) -> usize {
    match task {
        DiscordConversation::Faq { .. } => crate::FAQ_ANSWER_UNITS,
        _ => CONVERSATION_ANSWER_UNITS,
    }
}

fn conversation_reply_text(text: &str, citations: &[PublicCitation], max_units: usize) -> String {
    let unchanged = |paragraph: &str| wrap_forum_links(paragraph) == paragraph;
    match split_receipt(text, citations, unchanged) {
        Some((answer, receipt)) => shortened_above(&wrap_forum_links(answer), receipt, max_units),
        None => wrap_forum_links(text),
    }
}

#[cfg(test)]
fn project_conversation(result: BotTaskResult) -> Result<ConversationReply, BrainError> {
    project_conversation_bounded(result, CONVERSATION_ANSWER_UNITS)
}

fn project_conversation_bounded(
    result: BotTaskResult,
    max_units: usize,
) -> Result<ConversationReply, BrainError> {
    match result {
        BotTaskResult::Conversation {
            reply:
                BotReply::Answered {
                    text,
                    actions,
                    signals,
                    citations,
                    ..
                },
            ..
        } if !text.trim().is_empty() => {
            let text = conversation_reply_text(&text, &citations, max_units);
            match signals.as_slice() {
                [ReplySignal::BuildPublication { update }] if actions.is_empty() => {
                    Ok(ConversationReply::BuildPublication {
                        text,
                        update: *update,
                    })
                }
                _ => Ok(ConversationReply::Answered { text, actions }),
            }
        }
        BotTaskResult::Conversation {
            reply:
                BotReply::Delivered {
                    content,
                    message_id,
                },
            ..
        } => Ok(ConversationReply::Delivered {
            content,
            message_id,
        }),
        BotTaskResult::Conversation {
            reply: BotReply::Decided { decision },
            ..
        } => Ok(decided_reply(decision)),
        BotTaskResult::Conversation {
            reply: BotReply::Judged { outcome },
            ..
        } => Ok(ConversationReply::Judged { outcome }),
        BotTaskResult::Conversation { .. } => Ok(ConversationReply::Silent),
        BotTaskResult::Failed {
            failure: TaskFailure::DeliveryRejected,
            ..
        } => Ok(ConversationReply::Rejected),
        BotTaskResult::Failed { failure, .. } => Err(classified_backend_error(failure.as_str())),
        _ => Err(classified_backend_error("vertrag")),
    }
}

pub fn decided_reply(decision: InviteTurnDecision) -> ConversationReply {
    if !decision.valid() {
        tracing::warn!(
            klasse = "vertrag",
            action = decision.action.as_str(),
            "Brain-Entscheidung verletzt den Vertrag und wird verworfen"
        );
        return ConversationReply::Silent;
    }
    if decision.action == InviteTurnAction::Silent {
        return ConversationReply::Silent;
    }
    ConversationReply::Decided { decision }
}

fn backend_error() -> BrainError {
    BrainError::Backend("Brain API nicht verfügbar oder Vertrag ungültig".into())
}

fn next_sequence(counter: &AtomicU64) -> Option<u64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(previous) => return Some(previous),
            Err(actual) => current = actual,
        }
    }
}

fn classified_backend_error(class: &'static str) -> BrainError {
    tracing::warn!(klasse = class, "Brain-Anfrage fehlgeschlagen");
    backend_error()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PublishFailure {
    Refused,
    NotSent,
    OutcomeUnknown,
}

fn publish_failure(error: &ClientError) -> PublishFailure {
    match error {
        ClientError::InvalidBaseUrl | ClientError::InvalidToken | ClientError::InvalidQuery(_) => {
            PublishFailure::NotSent
        }
        ClientError::Http(transport) if transport.is_connect() => PublishFailure::NotSent,
        ClientError::HttpStatus { status, .. } => match status.as_u16() {
            401 | 429 => PublishFailure::NotSent,
            400 | 403 | 413 => PublishFailure::Refused,
            _ => PublishFailure::OutcomeUnknown,
        },
        ClientError::Http(_)
        | ClientError::Contract(_)
        | ClientError::InvalidResponse
        | ClientError::ResponseTooLarge
        | ClientError::BodyRead(_) => PublishFailure::OutcomeUnknown,
    }
}

fn publication_error(error: ClientError) -> Result<ConversationReply, BrainError> {
    let failure = publish_failure(&error);
    let backend = client_error(error);
    match failure {
        PublishFailure::Refused => Ok(ConversationReply::Rejected),
        PublishFailure::NotSent => Err(backend),
        PublishFailure::OutcomeUnknown => Err(BrainError::OutcomeUnknown),
    }
}

fn request_error(error: ClientError, identified: bool) -> BrainError {
    let unknown = identified && publish_failure(&error) == PublishFailure::OutcomeUnknown;
    let backend = client_error(error);
    if unknown {
        BrainError::OutcomeUnknown
    } else {
        backend
    }
}

fn reply_withheld(result: &BotTaskResult) -> bool {
    match result {
        BotTaskResult::Conversation { reply, .. } => matches!(
            reply,
            BotReply::Silent {
                reason: SilentReason::OutputRejected,
            }
        ),
        BotTaskResult::Failed { .. } => false,
        _ => true,
    }
}

fn client_error(error: ClientError) -> BrainError {
    let class = match error {
        ClientError::Http(_) | ClientError::BodyRead(_) | ClientError::HttpStatus { .. } => {
            "transport"
        }
        _ => "vertrag",
    };
    classified_backend_error(class)
}

#[cfg(test)]
fn project(response: PublicAnswerResponse) -> Result<BrainOutcome, BrainError> {
    project_bounded(response, 3800)
}

fn project_bounded(
    response: PublicAnswerResponse,
    max_units: usize,
) -> Result<BrainOutcome, BrainError> {
    match response.status {
        AnswerStatus::InsufficientEvidence | AnswerStatus::BuildRejected => {
            Ok(BrainOutcome::NoAnswer)
        }
        AnswerStatus::Answered => {
            let unchanged = |paragraph: &str| public_text(paragraph) == (paragraph.into(), false);
            if let Some((answer, receipt)) =
                split_receipt(&response.text, &response.citations, unchanged)
            {
                return Ok(BrainOutcome::ActionAnswer {
                    answer: answer_above_receipt(
                        &response,
                        answer,
                        units_above(receipt, max_units),
                    ),
                    receipt: receipt.to_owned(),
                });
            }
            Ok(bounded_answer(&response, &response.text, max_units)
                .map_or(BrainOutcome::NoAnswer, BrainOutcome::Answer))
        }
        AnswerStatus::Unverified | AnswerStatus::UnauthorizedEvidence => {
            tracing::warn!(status = ?response.status, "Brain hat keine verwendbare Antwort geliefert");
            Ok(BrainOutcome::NoAnswer)
        }
        AnswerStatus::Unavailable | AnswerStatus::ProviderError | AnswerStatus::BudgetExceeded => {
            Err(classified_backend_error("vertrag"))
        }
    }
}

fn public_text(text: &str) -> (String, bool) {
    let (text, had_links) = only_forum_links(text);
    (
        text.replace("[[coaching]]", COACHING_CHANNEL_REFERENCE),
        had_links,
    )
}

fn answer_above_receipt(response: &PublicAnswerResponse, text: &str, max_units: usize) -> String {
    bounded_answer(response, text, max_units).unwrap_or_else(|| {
        public_links(response, max_units + PARAGRAPH.len())
            .trim_start()
            .to_owned()
    })
}

fn bounded_answer(response: &PublicAnswerResponse, text: &str, max_units: usize) -> Option<String> {
    let (text, had_links) = public_text(text);
    if had_links {
        tracing::warn!(klasse = "link", "Links aus Brain-Antwort entfernt");
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let links = public_links(response, max_units.saturating_sub(leading_units(text)));
    let budget = max_units.saturating_sub(links.encode_utf16().count());
    let bounded = truncate_utf16(text, budget);
    if bounded.len() < text.len() {
        tracing::warn!(klasse = "laenge", "Brain-Antwort gekürzt");
    }
    (!bounded.is_empty()).then(|| format!("{bounded}{links}"))
}

fn public_links(response: &PublicAnswerResponse, max_units: usize) -> String {
    if response.status != AnswerStatus::Answered {
        return String::new();
    }
    let artifacts = response
        .artifacts
        .iter()
        .filter(|artifact| artifact.validate().is_ok())
        .take(brain_client::MAX_PUBLIC_ARTIFACTS)
        .map(|artifact| {
            let (title, had_links) = without_links(&artifact.title);
            if had_links {
                tracing::warn!(klasse = "link", "Links aus Brain-Artefakttitel entfernt");
            }
            format!("{GRAPHIC}{}\n<{}>", title.trim(), artifact.page_url)
        });
    let mut links = String::new();
    let mut units = 0;
    for link in artifacts {
        let added = link.encode_utf16().count();
        if added <= max_units.saturating_sub(units) {
            links.push_str(&link);
            units += added;
        }
    }
    links
}

#[async_trait::async_trait]
impl AiAnswerer for BrainApiAnswerer {
    fn voice_active(&self, channel_id: u64) -> bool {
        self.voice.active(channel_id)
    }

    async fn converse(
        &self,
        request: &DiscordConversationRequest,
    ) -> Result<ConversationReply, BrainError> {
        if let DiscordConversation::PublishBuild { deadline, .. } = &request.task {
            return self.publish(request, *deadline).await;
        }
        self.within_timeout(async {
            let (_permit, task_request) = self.prepare_conversation(request).await?;
            let identified = task_request.discord_message.is_some();
            let send = || async {
                let response = self
                    .client
                    .task(&task_request)
                    .await
                    .map_err(|error| request_error(error, identified))?;
                if identified && reply_withheld(&response.result) {
                    tracing::warn!(klasse = "vertrag", "Brain hat seine Antwort zurückgehalten");
                    return Err(BrainError::OutcomeUnknown);
                }
                Ok(response)
            };
            let response = with_one_repeat(send).await?;
            tracing::info!(request_id = %response.request_id, "Discord-Brain-Aufgabe beantwortet");
            project_conversation_bounded(response.result, conversation_units(&request.task))
        })
        .await
    }

    async fn answer_discord_task(
        &self,
        question: &str,
        user_id: u64,
        task: &crate::DiscordAnswerTask,
    ) -> Result<BrainOutcome, BrainError> {
        self.answer_discord_task_with_history(
            question,
            user_id,
            task,
            &crate::UserDialog::default(),
        )
        .await
    }

    async fn answer_discord_task_within(
        &self,
        question: &str,
        user_id: u64,
        task: &crate::DiscordAnswerTask,
        readable_channel_ids: &BTreeSet<u64>,
    ) -> Result<BrainOutcome, BrainError> {
        if !task.valid() {
            return Err(classified_backend_error("anfrage"));
        }
        if task.capability != crate::DiscordAnswerCapability::Ticket {
            return self
                .answer_discord_task_with_history(
                    question,
                    user_id,
                    task,
                    &crate::UserDialog::default(),
                )
                .await;
        }
        self.answer_ticket(
            question,
            user_id,
            task,
            &crate::UserDialog::default(),
            readable_channel_ids,
        )
        .await
    }

    async fn answer_discord_task_with_history(
        &self,
        question: &str,
        user_id: u64,
        task: &crate::DiscordAnswerTask,
        dialog: &crate::UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        if !task.valid() {
            return Err(classified_backend_error("anfrage"));
        }
        if task.capability == crate::DiscordAnswerCapability::Ticket {
            return self
                .answer_ticket(question, user_id, task, dialog, &BTreeSet::new())
                .await;
        }
        self.answer_query(
            question,
            Some((user_id, &AttachedImages::default())),
            Reads::NONE,
            None,
            (dialog.questions(), dialog.answers()),
            1800,
        )
        .await
    }

    async fn answer(&self, question: &str) -> Result<BrainOutcome, BrainError> {
        self.answer_query(question, None, Reads::NONE, None, (&[], &[]), 3800)
            .await
    }

    fn forget_user(&self, user_id: u64) {
        self.images.forget_user(user_id);
    }

    async fn answer_for_discord(
        &self,
        question: &str,
        user_id: u64,
    ) -> Result<BrainOutcome, BrainError> {
        self.answer_query(
            question,
            Some((user_id, &AttachedImages::default())),
            Reads::NONE,
            None,
            (&[], &[]),
            3800,
        )
        .await
    }

    async fn answer_for_discord_with_context(
        &self,
        question: &str,
        context: &DiscordQueryContext,
    ) -> Result<BrainOutcome, BrainError> {
        self.answer_for_discord_with_history(question, context, &crate::UserDialog::default())
            .await
    }

    async fn answer_for_discord_with_history(
        &self,
        question: &str,
        context: &DiscordQueryContext,
        dialog: &crate::UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        self.answer_query(
            question,
            Some((context.user_id, &context.images)),
            Reads {
                within: context
                    .allow_discord_reads
                    .then_some(&context.readable_channel_ids),
                asked_in: context.asked_in_channel_id,
                voiced: context.voiced,
                message: context.message,
            },
            context.answer_context.clone().map(AnswerContext::Discord),
            (dialog.questions(), dialog.answers()),
            3800,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::{
        io::{Read, Write},
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
    };
    use tracing::instrument::WithSubscriber;

    const PRIOR_ANSWER: &str = "Frühere Brain-Antwort zum Paten";

    async fn fixture_answer(
        status: &str,
        text: &str,
        truncated_body: bool,
        invalid_contract: bool,
    ) -> Result<BrainOutcome, BrainError> {
        fixture_answer_with_task(status, text, truncated_body, invalid_contract, None).await
    }

    async fn fixture_answer_with_task(
        status: &str,
        text: &str,
        truncated_body: bool,
        invalid_contract: bool,
        task: Option<crate::DiscordAnswerCapability>,
    ) -> Result<BrainOutcome, BrainError> {
        fixture_answer_with_history(status, text, truncated_body, invalid_contract, task, &[]).await
    }

    async fn fixture_answer_with_history(
        status: &str,
        text: &str,
        truncated_body: bool,
        invalid_contract: bool,
        task: Option<crate::DiscordAnswerCapability>,
        user_questions: &[String],
    ) -> Result<BrainOutcome, BrainError> {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let status = status.to_owned();
        let text = text.to_owned();
        let recorded_history = user_questions.to_vec();
        let ticket_request = task == Some(crate::DiscordAnswerCapability::Ticket);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("Testverbindung");
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .expect("Testzeitlimit");
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            let request_id = loop {
                let count = stream.read(&mut buffer).expect("Testanfrage");
                assert!(count > 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]);
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse().expect("Inhaltslänge"))
                        })
                        .expect("Inhaltslängenheader");
                    if request.len() >= end + 4 + length {
                        let body = &request[end + 4..end + 4 + length];
                        let mut answer = json!({
                            "contract_version": brain_client::PUBLIC_API_VERSION,
                            "request_id": "",
                            "knowledge_release": "test-release",
                            "status": status,
                            "text": text,
                            "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                        });
                        if invalid_contract {
                            answer["contract_version"] = json!("falscher-vertrag");
                        }
                        let (request_id, response) = if ticket_request {
                            assert!(headers.starts_with("POST /v1/task HTTP/1.1"));
                            assert!(!headers.to_ascii_lowercase().contains("x-discord-"));
                            let envelope: BotTaskRequest =
                                serde_json::from_slice(body).expect("Bot-Aufgabe");
                            let BotTask::DiscordAnswer {
                                capability,
                                question,
                                user_questions,
                                user_answers,
                                ..
                            } = &envelope.task
                            else {
                                panic!("keine Discord-Antwortaufgabe");
                            };
                            assert_eq!(Some(*capability), task);
                            if recorded_history.is_empty() {
                                assert_eq!(question, "Sinclairs letzter Patch?");
                                assert!(user_questions.is_empty());
                            } else {
                                assert_eq!(question, "Wie mache ich das?");
                                assert_eq!(user_questions, &recorded_history);
                            }
                            assert_eq!(user_answers, &vec![PRIOR_ANSWER; recorded_history.len()]);
                            answer["request_id"] = json!(envelope.request_id);
                            let result = if status == "task_failed" {
                                json!({
                                    "kind": "failed",
                                    "capability": capability,
                                    "failure": "timeout",
                                })
                            } else {
                                json!({"kind": "discord_answer", "answer": answer})
                            };
                            let response = json!({
                                "contract_version": BOT_TASK_VERSION,
                                "request_id": envelope.request_id,
                                "result": result,
                            });
                            (envelope.request_id, response.to_string())
                        } else {
                            assert!(headers.starts_with("POST /v1/answer HTTP/1.1"));
                            assert!(!headers.contains("dl-knowledge"));
                            assert!(!headers
                                .to_ascii_lowercase()
                                .contains("x-discord-answer-task"));
                            assert!(headers
                                .to_ascii_lowercase()
                                .contains("x-discord-user-id: 3"));
                            let request_id = if recorded_history.is_empty() {
                                assert!(headers
                                    .to_ascii_lowercase()
                                    .contains("x-discord-read-access: disabled"));
                                let query: Query =
                                    serde_json::from_slice(body).expect("Anfragevertrag");
                                assert_eq!(
                                    query.requested_scopes,
                                    BTreeSet::from(["bot.public".into()])
                                );
                                assert_eq!(query.text, "Sinclairs letzter Patch?");
                                query.request_id
                            } else {
                                assert!(!headers.contains("PRIVATE_CANARY_äöüß"));
                                assert!(headers
                                    .to_ascii_lowercase()
                                    .contains("x-discord-user-id: 3"));
                                assert!(headers
                                    .to_ascii_lowercase()
                                    .contains("x-discord-read-access: disabled"));
                                assert!(
                                    !String::from_utf8_lossy(body).contains("Dieser Ortskontext")
                                );
                                let envelope: serde_json::Value =
                                    serde_json::from_slice(body).expect("Lokaler Kontextvertrag");
                                assert_eq!(envelope["user_questions"], json!(recorded_history));
                                assert_eq!(
                                    envelope["user_answers"],
                                    json!(vec![PRIOR_ANSWER; recorded_history.len()])
                                );
                                let query: Query =
                                    serde_json::from_value(envelope["query"].clone())
                                        .expect("Getrennte aktuelle Frage");
                                assert_eq!(query.text, "Wie mache ich das?");
                                assert!(query.answer_context.is_none());
                                query.request_id
                            };
                            answer["request_id"] = json!(request_id);
                            (request_id, answer.to_string())
                        };
                        let body = if truncated_body {
                            &response[..response.len() / 2]
                        } else {
                            &response
                        };
                        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", response.len()).expect("Testantwort");
                        break request_id;
                    }
                }
            };
            request_id
        });
        let answerer = BrainApiAnswerer::new(
            &endpoint,
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-fixture".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer");
        let earlier: Vec<(String, String)> = user_questions
            .iter()
            .map(|question| (question.clone(), PRIOR_ANSWER.to_owned()))
            .collect();
        let result = match task {
            Some(capability) => {
                let task = crate::DiscordAnswerTask {
                    capability,
                    channel_id: 10,
                };
                if user_questions.is_empty() {
                    answerer
                        .answer_discord_task("Sinclairs letzter Patch?", 3, &task)
                        .await
                } else {
                    answerer
                        .answer_discord_task_with_history(
                            "Wie mache ich das?",
                            3,
                            &task,
                            &crate::UserDialog::bounded(&earlier, "Wie mache ich das?"),
                        )
                        .await
                }
            }
            None if !user_questions.is_empty() => {
                answerer
                    .answer_for_discord_with_history(
                        "Wie mache ich das?",
                        &DiscordQueryContext {
                            user_id: 3,
                            allow_discord_reads: true,
                            readable_channel_ids: BTreeSet::new(),
                            asked_in_channel_id: None,
                            voiced: false,
                            message: None,
                            answer_context: Some(crate::DiscordAnswerContext {
                                topic: Some(
                                    "Dieser Ortskontext bleibt bei privatem Verlauf lokal".into(),
                                ),
                                ..Default::default()
                            }),
                            images: crate::AttachedImages::default(),
                        },
                        &crate::UserDialog::bounded(&earlier, "Wie mache ich das?"),
                    )
                    .await
            }
            None => {
                answerer
                    .answer_for_discord("Sinclairs letzter Patch?", 3)
                    .await
            }
        };
        server.join().expect("Testserver");
        result
    }

    #[test]
    fn conversation_bounds_keep_newest_entries_within_contract() {
        let history: Vec<DialogEntry> = (0..30)
            .map(|index| DialogEntry {
                speaker: DialogSpeaker::User,
                text: format!("{index}{}", "x".repeat(900)),
                sent_at_unix: None,
            })
            .collect();
        let recent_messages: Vec<ChatEntry> = (0..60)
            .map(|index| ChatEntry {
                author: "a".repeat(300),
                text: format!("{index}{}", "y".repeat(800)),
            })
            .collect();
        let tasks = [
            DiscordConversation::Concierge {
                question: "Frage".into(),
                history,
                readable_channel_ids: (1..=1500).collect(),
            },
            DiscordConversation::PassiveHelp {
                message: "Frage".into(),
                recent_messages,
                readable_channel_ids: (1..=1500).collect(),
            },
        ];
        for task in &tasks {
            let request = BotTaskRequest {
                discord_message: None,
                contract_version: BOT_TASK_VERSION.to_owned(),
                request_id: "bounds-1".to_owned(),
                identity: BotIdentity::Discord {
                    guild_id: None,
                    channel_id: 1,
                    user_id: 2,
                },
                task: BotTask::Conversation(
                    conversation_task(task, Vec::new(), false).expect("Aufgabe"),
                ),
            };
            assert_eq!(request.validate(), Ok(()));
            let wire = serde_json::to_value(&request).expect("Gesprächsaufgabe");
            assert!(wire["task"].get("publish_origin").is_none());
        }
        let Ok(ConversationTask::DiscordConcierge { history, .. }) =
            conversation_task(&tasks[0], Vec::new(), false)
        else {
            panic!("Concierge-Aufgabe erwartet");
        };
        assert!(history[history.len() - 1].text.starts_with("29"));
    }

    #[test]
    fn invite_turn_is_bounded_before_it_leaves_the_bot() {
        let line = |text: &str| InviteChatLine {
            speaker: crate::InviteSpeaker::Other,
            text: text.into(),
        };
        let mut recent = vec![line("  ")];
        recent.extend(
            (0..MAX_CHAT_LINES + 3)
                .map(|index| line(&format!("{index}{}", "z".repeat(MAX_CHAT_LINE_CHARS)))),
        );
        let turn = InviteTurn {
            message: "x".repeat(MAX_TASK_TEXT_CHARS + 5),
            reply_to: Some(line(&"y".repeat(MAX_CHAT_LINE_CHARS + 5))),
            recent,
            member: crate::InviteMemberState {
                phase: crate::InviteRequestPhase::None,
                has_friend_code: false,
                code_in_message: false,
                already_invited: false,
                last_update: None,
            },
        };
        let bounded = bounded_turn(&turn);
        assert!(bounded.valid());
        assert_eq!(bounded.message.chars().count(), MAX_TASK_TEXT_CHARS);
        assert_eq!(bounded.recent.len(), MAX_CHAT_LINES);
        assert!(bounded.recent[0].text.starts_with('3'));
        assert!(bounded
            .recent
            .iter()
            .all(|line| line.text.chars().count() == MAX_CHAT_LINE_CHARS));
        assert_eq!(
            bounded
                .reply_to
                .as_ref()
                .map(|line| line.text.chars().count()),
            Some(MAX_CHAT_LINE_CHARS)
        );
        assert_eq!(bounded_turn(&bounded), bounded);
        let request = BotTaskRequest {
            discord_message: None,
            contract_version: BOT_TASK_VERSION.to_owned(),
            request_id: "bounds-2".to_owned(),
            identity: BotIdentity::Discord {
                guild_id: None,
                channel_id: 1,
                user_id: 2,
            },
            task: BotTask::Conversation(
                conversation_task(&DiscordConversation::InviteTurn { turn }, Vec::new(), false)
                    .expect("Aufgabe"),
            ),
        };
        assert_eq!(request.validate(), Ok(()));
    }

    #[tokio::test]
    async fn concierge_and_faq_tasks_carry_the_channels_voice() {
        let answerer = BrainApiAnswerer::new(
            "http://127.0.0.1:9",
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-voice".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer")
        .with_voice(crate::VoiceSwitch::new(true, [], [2]));
        for (channel_id, expected) in [(1, true), (2, false)] {
            for task in [
                DiscordConversation::Concierge {
                    question: "Frage".into(),
                    history: Vec::new(),
                    readable_channel_ids: BTreeSet::new(),
                },
                DiscordConversation::Faq {
                    question: "Frage".into(),
                    history: Vec::new(),
                    readable_channel_ids: BTreeSet::new(),
                },
            ] {
                let request = DiscordConversationRequest {
                    user_id: 7,
                    channel_id,
                    guild_id: Some(1),
                    task,
                    images: crate::AttachedImages::default(),
                    message: None,
                };
                let (_permit, prepared) = answerer
                    .prepare_conversation(&request)
                    .await
                    .expect("Aufgabe");
                let BotTask::Conversation(
                    ConversationTask::DiscordConcierge { voice, .. }
                    | ConversationTask::DiscordFaq { voice, .. },
                ) = prepared.task
                else {
                    panic!("Concierge- oder FAQ-Aufgabe erwartet");
                };
                assert_eq!(voice, expected);
            }
        }
    }

    #[test]
    fn only_answered_conversation_results_reach_discord() {
        let capability = brain_client::BotCapability::DiscordFaq;
        let result = |reply| BotTaskResult::Conversation {
            capability,
            reply,
            model: None,
            usage: brain_client::TaskUsage::default(),
        };
        assert_eq!(
            project_conversation(result(BotReply::answered("Antwort"))).ok(),
            Some(ConversationReply::answered("Antwort"))
        );
        assert_eq!(
            project_conversation(result(BotReply::answered(
                "[Haze](https://forums.playdeadlock.com/threads/haze.1/post-2) https://discord.com/channels/1/2"
            )))
            .ok(),
            Some(ConversationReply::answered(
                "Haze <https://forums.playdeadlock.com/threads/haze.1/post-2> https://discord.com/channels/1/2"
            ))
        );
        let decision = crate::InviteTurnDecision {
            intent: crate::InviteIntent::WantsInvite,
            action: crate::InviteTurnAction::Invite,
            text: None,
        };
        assert_eq!(
            project_conversation(result(BotReply::Decided {
                decision: decision.clone(),
            }))
            .ok(),
            Some(ConversationReply::Decided { decision })
        );
        assert_eq!(
            project_conversation(result(BotReply::Decided {
                decision: crate::InviteTurnDecision {
                    intent: crate::InviteIntent::Unrelated,
                    action: crate::InviteTurnAction::Silent,
                    text: None,
                },
            }))
            .ok(),
            Some(ConversationReply::Silent)
        );
        assert_eq!(
            project_conversation(result(BotReply::Decided {
                decision: crate::InviteTurnDecision {
                    intent: crate::InviteIntent::WantsInvite,
                    action: crate::InviteTurnAction::AskFriendCode,
                    text: None,
                },
            }))
            .ok(),
            Some(ConversationReply::Silent)
        );
        assert_eq!(
            project_conversation(result(BotReply::Delivered {
                content: "<@7> Einladung ist raus.".into(),
                message_id: Some(77),
            }))
            .ok(),
            Some(ConversationReply::Delivered {
                content: "<@7> Einladung ist raus.".into(),
                message_id: Some(77),
            })
        );
        assert_eq!(
            project_conversation(BotTaskResult::Failed {
                capability,
                failure: TaskFailure::DeliveryRejected,
            })
            .ok(),
            Some(ConversationReply::Rejected)
        );
        assert!(project_conversation(BotTaskResult::Failed {
            capability,
            failure: TaskFailure::DeliveryFailed,
        })
        .is_err());
        let mut linked = BotReply::answered("Antwort");
        if let BotReply::Answered { actions, .. } = &mut linked {
            *actions = vec![crate::AnswerAction::TwitchLink];
        }
        assert_eq!(
            project_conversation(result(linked)).ok(),
            Some(ConversationReply::Answered {
                text: "Antwort".into(),
                actions: vec![crate::AnswerAction::TwitchLink],
            })
        );
        assert_eq!(
            project_conversation(result(BotReply::answered("  "))).ok(),
            Some(ConversationReply::Silent)
        );
        assert!(project_conversation(BotTaskResult::Failed {
            capability,
            failure: brain_client::TaskFailure::ProviderUnavailable,
        })
        .is_err());
    }

    #[tokio::test]
    async fn lokaler_verlauf_bleibt_getrennt_und_ausfaelle_bleiben_geschlossen() {
        let mut prior = "Wo finde ich einen Paten? PRIVATE_CANARY_äöüß".to_owned();
        prior.push_str(&"ä".repeat(4000 - prior.chars().count()));
        let history = vec![prior];
        for capability in [
            Some(crate::DiscordAnswerCapability::Faq),
            Some(crate::DiscordAnswerCapability::Concierge),
            Some(crate::DiscordAnswerCapability::Ticket),
            None,
        ] {
            for (status, expected) in [
                ("answered", BrainOutcome::Answer("Antwort vom Brain".into())),
                ("insufficient_evidence", BrainOutcome::NoAnswer),
            ] {
                assert_eq!(
                    fixture_answer_with_history(
                        status,
                        "Antwort vom Brain",
                        false,
                        false,
                        capability,
                        &history
                    )
                    .await
                    .expect("Brain-Text"),
                    expected
                );
            }
            for (status, truncated, invalid) in [
                ("provider_error", false, false),
                ("answered", true, false),
                ("answered", false, true),
            ] {
                assert!(matches!(
                    fixture_answer_with_history(
                        status, "Antwort", truncated, invalid, capability, &history
                    )
                    .await,
                    Err(BrainError::Backend(_))
                ));
            }
        }
    }

    #[tokio::test]
    async fn aufgaben_erhalten_brain_text_und_bleiben_bei_ausfaellen_geschlossen() {
        for capability in [
            crate::DiscordAnswerCapability::Concierge,
            crate::DiscordAnswerCapability::Faq,
        ] {
            for text in ["Ungeprüft: Mir geht es gut, danke!", "Kein Beleg", ""] {
                assert_eq!(
                    fixture_answer_with_task(
                        "insufficient_evidence",
                        text,
                        false,
                        false,
                        Some(capability),
                    )
                    .await
                    .expect("Fehlendes Wissen"),
                    BrainOutcome::NoAnswer
                );
            }
            {
                let status = "answered";
                let text = format!("Ungeprüft: {}🧠Rest", "ä".repeat(1788));
                let outcome =
                    fixture_answer_with_task(status, &text, false, false, Some(capability))
                        .await
                        .expect("Brain-Text");
                assert_eq!(
                    outcome,
                    BrainOutcome::Answer(format!("Ungeprüft: {}", "ä".repeat(1788)))
                );
                assert_eq!(
                    fixture_answer_with_task(
                        status,
                        "https://example.invalid/patch",
                        false,
                        false,
                        Some(capability),
                    )
                    .await
                    .expect("Linkentfernung"),
                    BrainOutcome::NoAnswer
                );
                let empty =
                    fixture_answer_with_task(status, "", false, false, Some(capability)).await;
                assert!(matches!(empty, Err(BrainError::Backend(_))));
            }
            for status in [
                "unavailable",
                "provider_error",
                "budget_exceeded",
                "task_failed",
            ] {
                assert!(matches!(
                    fixture_answer_with_task(status, "Antwort", false, false, Some(capability))
                        .await,
                    Err(BrainError::Backend(_))
                ));
            }
            for status in ["unverified", "unauthorized_evidence"] {
                assert!(matches!(
                    fixture_answer_with_task(status, "Antwort", false, false, Some(capability))
                        .await,
                    Ok(BrainOutcome::NoAnswer)
                ));
            }
            for (truncated_body, invalid_contract) in [(true, false), (false, true)] {
                assert!(matches!(
                    fixture_answer_with_task(
                        "answered",
                        "Antwort",
                        truncated_body,
                        invalid_contract,
                        Some(capability),
                    )
                    .await,
                    Err(BrainError::Backend(_))
                ));
            }
        }
    }

    #[tokio::test]
    async fn ticket_antwortet_nur_mit_belegter_antwort() {
        assert_eq!(
            fixture_answer_with_task(
                "answered",
                "Bitte schick uns die genaue Fehlermeldung.",
                false,
                false,
                Some(crate::DiscordAnswerCapability::Ticket),
            )
            .await
            .expect("Ticket-Text"),
            BrainOutcome::Answer("Bitte schick uns die genaue Fehlermeldung.".into())
        );
        for status in ["insufficient_evidence", "unverified"] {
            assert_eq!(
                fixture_answer_with_task(
                    status,
                    "Ungeprüft: Bitte schick uns die genaue Fehlermeldung.",
                    false,
                    false,
                    Some(crate::DiscordAnswerCapability::Ticket),
                )
                .await
                .expect("Ticket ohne Beleg"),
                BrainOutcome::NoAnswer
            );
        }
    }

    #[tokio::test]
    async fn fixture_antworten_bleiben_trotz_links_und_ueberlaenge_erhalten() {
        {
            let status = "answered";
            let answer = fixture_answer(
                status,
                "Sinclair wurde angepasst. https://example.invalid/patch",
                false,
                false,
            )
            .await
            .expect("Antwort trotz Link");
            assert_eq!(
                answer,
                BrainOutcome::Answer("Sinclair wurde angepasst.".into())
            );

            let text = format!("{}🧠Rest", "ä".repeat(3799));
            let answer = fixture_answer(status, &text, false, false)
                .await
                .expect("Gekürzte Antwort");
            assert_eq!(answer, BrainOutcome::Answer("ä".repeat(3799)));

            assert_eq!(
                fixture_answer(status, "https://example.invalid/patch", false, false)
                    .await
                    .expect("Leere Antwort nach Linkentfernung"),
                BrainOutcome::NoAnswer
            );
        }
        assert_eq!(
            fixture_answer("insufficient_evidence", "Kein Beleg", false, false)
                .await
                .expect("Fehlendes Wissen"),
            BrainOutcome::NoAnswer
        );
        assert!(matches!(
            fixture_answer("answered", "Antwort", true, false).await,
            Err(BrainError::Backend(_))
        ));
        assert!(matches!(
            fixture_answer("answered", "Antwort", false, true).await,
            Err(BrainError::Backend(_))
        ));
    }

    #[tokio::test]
    async fn coachingziel_wird_nach_dem_linkfilter_auf_discord_projiziert() {
        {
            let status = "answered";
            let prefix = "Mehr dazu: ";
            let suffix = ".";
            let text = format!("{prefix}[[coaching]]{suffix} https://example.invalid/coaching");
            assert_eq!(
                fixture_answer(status, &text, false, false)
                    .await
                    .expect("Coachingprojektion"),
                BrainOutcome::Answer(format!("{prefix}{COACHING_CHANNEL_REFERENCE}{suffix}"))
            );
        }
    }

    #[tokio::test]
    async fn zentrale_ausfallzustaende_werden_nicht_als_antwort_ausgegeben() {
        for status in ["unavailable", "provider_error", "budget_exceeded"] {
            assert!(matches!(
                fixture_answer(status, "[[coaching]]", false, false).await,
                Err(BrainError::Backend(_))
            ));
        }
        for status in ["unverified", "unauthorized_evidence"] {
            assert!(matches!(
                fixture_answer(status, "[[coaching]]", false, false).await,
                Ok(BrainOutcome::NoAnswer)
            ));
        }
    }

    #[tokio::test]
    async fn ungueltige_anfragen_scheitern_ohne_http() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        listener
            .set_nonblocking(true)
            .expect("Nichtblockierender Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let answerer = BrainApiAnswerer::new(
            &endpoint,
            "fixture-consumer",
            Duration::from_secs(3),
            "invalid-query".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testadapter");
        for (question, user_id) in [("".into(), 3), ("ä".repeat(4001), 3), ("Frage".into(), 0)] {
            assert!(matches!(
                answerer.answer_for_discord(&question, user_id).await,
                Err(BrainError::Backend(_))
            ));
        }
        assert!(matches!(
            answerer
                .answer_discord_task(
                    "Frage",
                    3,
                    &crate::DiscordAnswerTask {
                        capability: crate::DiscordAnswerCapability::Faq,
                        channel_id: 0,
                    }
                )
                .await,
            Err(BrainError::Backend(_))
        ));
        assert_eq!(
            listener.accept().expect_err("Keine HTTP-Anfrage").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn direct_answers_send_only_the_members_readable_channels() {
        for (allow, within, readable_header, reads_disabled) in [
            (
                true,
                BTreeSet::from([7, 8]),
                Some("x-discord-readable-channels: 7,8"),
                false,
            ),
            (true, BTreeSet::new(), None, true),
            (false, BTreeSet::from([7, 8]), None, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
            let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("Testanfrage");
                let mut seen = Vec::new();
                let mut chunk = [0_u8; 4096];
                while !seen.windows(4).any(|window| window == b"\r\n\r\n") {
                    let read = stream.read(&mut chunk).expect("Testanfrage lesen");
                    if read == 0 {
                        break;
                    }
                    seen.extend_from_slice(&chunk[..read]);
                }
                String::from_utf8_lossy(&seen).to_ascii_lowercase()
            });
            let answerer = BrainApiAnswerer::new(
                &endpoint,
                "fixture-brain-bearer",
                Duration::from_secs(3),
                "discord-readable".into(),
                BTreeSet::from(["bot.public".into()]),
            )
            .expect("Testconsumer");
            let _ = answerer
                .answer_for_discord_with_history(
                    "Was steht in #regeln?",
                    &DiscordQueryContext {
                        user_id: 3,
                        allow_discord_reads: allow,
                        readable_channel_ids: within,
                        asked_in_channel_id: Some(7),
                        voiced: false,
                        message: None,
                        answer_context: None,
                        images: crate::AttachedImages::default(),
                    },
                    &crate::UserDialog::bounded(&[], "Was steht in #regeln?"),
                )
                .await;
            let headers = server.join().expect("Testserver");
            assert!(headers.contains("x-discord-user-id: 3"));
            assert_eq!(
                headers.contains("x-discord-readable-channels"),
                readable_header.is_some()
            );
            if let Some(expected) = readable_header {
                assert!(headers.contains(expected));
            }
            assert_eq!(
                headers.contains("x-discord-channel-id: 7"),
                readable_header.is_some()
            );
            assert_eq!(
                headers.contains("x-discord-read-access: disabled"),
                reads_disabled
            );
        }
    }

    #[tokio::test]
    async fn ticket_answers_carry_the_askers_readable_channels() {
        for (readable, sent) in [(BTreeSet::from([7, 8]), true), (BTreeSet::new(), false)] {
            let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
            let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("Testanfrage");
                let mut seen = Vec::new();
                let mut chunk = [0_u8; 4096];
                loop {
                    let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let length = text[..end]
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if seen.len() >= end + 4 + length {
                            break;
                        }
                    }
                    let read = stream.read(&mut chunk).expect("Testanfrage lesen");
                    if read == 0 {
                        break;
                    }
                    seen.extend_from_slice(&chunk[..read]);
                }
                String::from_utf8_lossy(&seen).into_owned()
            });
            let answerer = BrainApiAnswerer::new(
                &endpoint,
                "fixture-brain-bearer",
                Duration::from_secs(3),
                "discord-ticket".into(),
                BTreeSet::from(["bot.public".into()]),
            )
            .expect("Testconsumer");
            let _ = answerer
                .answer_discord_task_within(
                    "Was gilt hier?",
                    3,
                    &crate::DiscordAnswerTask {
                        capability: crate::DiscordAnswerCapability::Ticket,
                        channel_id: 10,
                    },
                    &readable,
                )
                .await;
            let request = server.join().expect("Testserver");
            assert!(request.starts_with("POST /v1/task "), "{request}");
            assert_eq!(request.contains("\"readable_channel_ids\":[7,8]"), sent);
            assert_eq!(
                request.contains("\"readable_channel_ids\":[")
                    && !request.contains("\"readable_channel_ids\":[]"),
                sent
            );
        }
    }

    #[tokio::test]
    async fn abgelaufenes_gesamtbudget_sendet_bei_belegter_admission_keine_anfrage() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        listener
            .set_nonblocking(true)
            .expect("Lokaler Nichtblockmodus");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let mut answerer = BrainApiAnswerer::new(
            &endpoint,
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-timeout".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer");
        answerer.timeout = Duration::ZERO;
        let _permits = answerer.admission.acquire_many(4).await.expect("Admission");
        assert!(matches!(
            answerer.answer_for_discord("Neutrale Testfrage", 3).await,
            Err(BrainError::Backend(_))
        ));
        assert_eq!(
            listener.accept().expect_err("Keine HTTP-Anfrage").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn publish_status_codes_separate_refused_not_sent_and_unknown() {
        for (status, expected) in [
            (400, PublishFailure::Refused),
            (403, PublishFailure::Refused),
            (413, PublishFailure::Refused),
            (401, PublishFailure::NotSent),
            (429, PublishFailure::NotSent),
            (404, PublishFailure::OutcomeUnknown),
            (500, PublishFailure::OutcomeUnknown),
            (503, PublishFailure::OutcomeUnknown),
        ] {
            let error = ClientError::HttpStatus {
                status: status.try_into().expect("Teststatus"),
                body: "http_error".into(),
            };
            assert_eq!(publish_failure(&error), expected, "{status}");
        }
        assert_eq!(
            publish_failure(&ClientError::InvalidResponse),
            PublishFailure::OutcomeUnknown
        );
    }

    #[test]
    fn links_werden_auch_aus_markdown_und_autolinks_entfernt() {
        for (text, expected) in [
            (
                "Siehe [Patch](https://example.invalid/a_(b)).",
                "Siehe Patch.",
            ),
            ("Siehe <http://example.invalid>. Ende", "Siehe . Ende"),
            ("HTTPS://example.invalid", ""),
            ("[https://example.invalid](https://example.invalid)", ""),
            (
                "Vorher https://example.invalid danach http://example.invalid",
                "Vorher  danach ",
            ),
            ("Antwort ohne Link", "Antwort ohne Link"),
        ] {
            let (clean, had_links) = without_links(text);
            assert_eq!(clean, expected);
            assert_eq!(had_links, text != expected);
        }
    }

    #[test]
    fn linkentfernung_prueft_rekonstruierte_urls_bis_zum_linkfreien_ergebnis() {
        let mut nested = "https://a.invalid".to_owned();
        for _ in 0..32 {
            nested = format!("ht[{nested}]tp://b.invalid");
        }
        for text in [
            "[http](https://a.invalid)://b.invalid",
            "ht<https://a.invalid>tp://b.invalid",
            "ht[https://a.invalid]tp://b.invalid",
            "ht(https://a.invalid)tp://b.invalid",
            "[HTTPS](http://a.invalid)://b.invalid",
            "ht[https://a.invalid]t(https://b.invalid)p://c.invalid",
            "ht[ht[https://a.invalid]tp://b.invalid]tp://c.invalid",
            &nested,
        ] {
            let (clean, had_links) = without_links(text);
            assert!(clean.is_empty(), "{text:?}: {clean:?}");
            assert!(had_links);
            assert_eq!(without_links(&clean), (clean, false));
        }
    }

    #[tokio::test]
    async fn fixture_rekonstruierte_urls_kommen_nicht_in_der_antwort_an() {
        {
            let status = "answered";
            for text in [
                "[http](https://a.invalid)://b.invalid",
                "ht<https://a.invalid>tp://b.invalid",
                "ht[https://a.invalid]tp://b.invalid",
                "ht(https://a.invalid)tp://b.invalid",
                "ht[ht[https://a.invalid]tp://b.invalid]tp://c.invalid",
            ] {
                assert_eq!(
                    fixture_answer(status, text, false, false)
                        .await
                        .expect("Leere Antwort nach vollständiger Linkentfernung"),
                    BrainOutcome::NoAnswer
                );
                let text = format!("Änderung: {text} Ende.");
                let answer = fixture_answer(status, &text, false, false)
                    .await
                    .expect("Antwort nach vollständiger Linkentfernung");
                assert_eq!(answer, BrainOutcome::Answer("Änderung:  Ende.".into()));
            }
        }
    }

    #[tokio::test]
    async fn warnungen_nennen_nur_die_klasse_und_kuerzung_beachtet_utf16() {
        #[derive(Clone)]
        struct LogBuffer(Arc<Mutex<Vec<u8>>>);
        impl Write for LogBuffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0
                    .lock()
                    .expect("Testprotokoll")
                    .extend_from_slice(bytes);
                Ok(bytes.len())
            }

            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = LogBuffer(Arc::new(Mutex::new(Vec::new())));
        let writer = buffer.clone();
        let _callsite_cache_dispatch =
            tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        async {
            tokio::spawn(async {
                tracing::warn!(klasse = "ausserhalb", "Fremdes Testprotokoll");
            })
            .await
            .expect("Unabhängige Testtask");
            let response = |text: String| PublicAnswerResponse {
                actions: Vec::new(),
                contract_version: brain_client::PUBLIC_API_VERSION.into(),
                request_id: "private-request-id".into(),
                knowledge_release: "test-release".into(),
                status: AnswerStatus::Answered,
                text,
                citations: vec![],
                artifacts: vec![],
                uncited: None,
            };
            assert_eq!(
                project(response("https://example.invalid/private-token".into()))
                    .expect("Entfernter Link"),
                BrainOutcome::NoAnswer
            );
            let full = format!("{}🧠", "ä".repeat(3798));
            assert_eq!(
                project(response(full.clone())).expect("Antwort an der Grenze"),
                BrainOutcome::Answer(full.clone())
            );
            assert_eq!(
                project(response(format!("{full}weiter"))).expect("Gekürzte Antwort"),
                BrainOutcome::Answer(full)
            );
            let id = "a".repeat(64);
            let graphic = brain_client::PublicArtifact::hero_compare(
                &id,
                "Haze gegen Infernus: Lebenspunkte nach Boons",
            )
            .expect("Dienstlink");
            let mut forged = graphic.clone();
            forged.page_url = "https://example.invalid/private-token".into();
            let mut linked = response("Haze hat weniger Lebenspunkte.".into());
            linked.artifacts = vec![graphic, forged];
            assert_eq!(
                project(linked.clone()).expect("Antwort mit Grafik"),
                BrainOutcome::Answer(format!(
                    "Haze hat weniger Lebenspunkte.\n\nGrafik: Haze gegen Infernus: Lebenspunkte nach Boons\n<https://deutsche-deadlock-community.de/brain/site/compare/{id}>"
                ))
            );
            linked.status = AnswerStatus::InsufficientEvidence;
            assert_eq!(
                project(linked).expect("Ohne Antwort"),
                BrainOutcome::NoAnswer
            );
            client_error(ClientError::InvalidResponse);
            client_error(ClientError::HttpStatus {
                status: reqwest::StatusCode::BAD_GATEWAY,
                body: "privater-fragetext private-token private-request-id".into(),
            });
            assert_eq!(
                fixture_answer(
                    "answered",
                    "https://example.invalid/private-token",
                    false,
                    false,
                )
                .await
                .expect("Asynchrone Linkentfernung"),
                BrainOutcome::NoAnswer
            );
            assert!(matches!(
                fixture_answer("answered", "Antwort", true, false).await,
                Err(BrainError::Backend(_))
            ));
            assert!(matches!(
                fixture_answer("answered", "Antwort", false, true).await,
                Err(BrainError::Backend(_))
            ));
        }
        .with_subscriber(subscriber)
        .await;
        let log = String::from_utf8(buffer.0.lock().expect("Testprotokoll").clone())
            .expect("UTF-8-Protokoll");
        assert!(log.contains("Discord-Brain-Antwort empfangen"), "{log}");
        assert!(!log.contains("Fremdes Testprotokoll"));
        for class in ["link", "laenge", "vertrag", "transport"] {
            assert!(log.contains(&format!("klasse=\"{class}\"")), "{class}");
        }
        for private in [
            "privater-fragetext",
            "private-token",
            "private-request-id",
            "Sinclairs letzter Patch?",
            "fixture-brain-bearer",
        ] {
            assert!(!log.contains(private));
        }
    }

    #[tokio::test]
    async fn nicht_beantwortete_fragen_bleiben_auch_im_aufgabenadapter_still() {
        for task in [
            None,
            Some(crate::DiscordAnswerCapability::Faq),
            Some(crate::DiscordAnswerCapability::Concierge),
        ] {
            for status in ["insufficient_evidence", "build_rejected"] {
                assert_eq!(
                    fixture_answer_with_task(status, "Keine Sachantwort", false, false, task)
                        .await
                        .expect("Stille Projektion"),
                    BrainOutcome::NoAnswer
                );
            }
        }
    }

    #[test]
    fn artifact_titles_do_not_reintroduce_unvalidated_links() {
        let id = "a".repeat(64);
        let docs_url = "https://github.com/EarlySalty/Deadlock-Brain/blob/7b0f0e645f026214f28b99dddbb18bd477bc2819/knowledge/public/deadlock-helden/billy.html#L35-L38";
        for (title, expected_title) in [
            ("Details http://127.0.0.1:9/private", "Details"),
            (
                "Details [intern](http://127.0.0.1:9/private)",
                "Details intern",
            ),
            ("Details <HTTPS://example.invalid/private>", "Details"),
            (
                "Details ht[https://example.invalid]tp://127.0.0.1:9/private",
                "Details",
            ),
            ("Größe 𐐷 https://example.invalid/private", "Größe 𐐷"),
            ("http://127.0.0.1:9/private", ""),
        ] {
            let artifact = brain_client::PublicArtifact::hero_compare(&id, title)
                .expect("Gültiges öffentliches Artefakt");
            assert!(artifact.validate().is_ok());
            let links = format!("\n\nGrafik: {expected_title}\n<{}>", artifact.page_url);
            let response = PublicAnswerResponse {
                actions: Vec::new(),
                contract_version: brain_client::PUBLIC_API_VERSION.into(),
                request_id: "artifact-title-projection".into(),
                knowledge_release: "test-release".into(),
                status: AnswerStatus::Answered,
                text: "𐐷".repeat(2000),
                citations: vec![
                    brain_client::PublicCitation {
                        citation_id: "docs".into(),
                        label: format!("Beleg 1: {docs_url}"),
                    },
                    brain_client::PublicCitation {
                        citation_id: "duplicate".into(),
                        label: docs_url.into(),
                    },
                ],
                artifacts: vec![artifact],
                uncited: None,
            };
            for max_units in [1800, 3800] {
                let BrainOutcome::Answer(text) =
                    project_bounded(response.clone(), max_units).expect("Linkfreier Artefakttitel")
                else {
                    panic!("Beantwortete Frage");
                };
                let body_units = max_units - links.encode_utf16().count();
                assert_eq!(text, format!("{}{links}", "𐐷".repeat(body_units / 2)));
                assert!(text.encode_utf16().count() <= max_units);
                assert!(!text.contains(docs_url));
                assert!(!text.contains("Quelle:"));
                assert!(!text.contains("dl-knowledge"));
            }
            let mut unanswered = response;
            for status in [
                AnswerStatus::InsufficientEvidence,
                AnswerStatus::BuildRejected,
            ] {
                unanswered.status = status;
                assert!(public_links(&unanswered, 3800).is_empty());
                assert_eq!(
                    project_bounded(unanswered.clone(), 1800).expect("Stille Projektion"),
                    BrainOutcome::NoAnswer
                );
            }
        }
    }

    #[test]
    fn projection_without_body_budget_is_silent() {
        let response = PublicAnswerResponse {
            actions: Vec::new(),
            contract_version: brain_client::PUBLIC_API_VERSION.into(),
            request_id: "bounded-projection".into(),
            knowledge_release: "test-release".into(),
            status: AnswerStatus::Answered,
            text: "🧠".into(),
            citations: vec![],
            artifacts: vec![],
            uncited: None,
        };
        for max_units in [0, 1] {
            assert_eq!(
                project_bounded(response.clone(), max_units).expect("Leere Projektion"),
                BrainOutcome::NoAnswer
            );
        }
        assert_eq!(
            project_bounded(response, 2).expect("Vollständiges Zeichen"),
            BrainOutcome::Answer("🧠".into())
        );
    }

    #[test]
    fn forum_link_survives_the_projection_and_is_never_cut() {
        let link = "https://forums.playdeadlock.com/threads/haze.1/post-2";
        let answer = |filler: usize| {
            project_bounded(
                PublicAnswerResponse {
                    actions: Vec::new(),
                    contract_version: brain_client::PUBLIC_API_VERSION.into(),
                    request_id: "forum-projection".into(),
                    knowledge_release: "test-release".into(),
                    status: AnswerStatus::Answered,
                    text: format!("{} [Haze]({link})", "a".repeat(filler)),
                    citations: vec![],
                    artifacts: vec![],
                    uncited: None,
                },
                1800,
            )
            .expect("Projektion")
        };
        let fits = 1800 - link.len() - " Haze <>".len();
        assert_eq!(
            answer(fits),
            BrainOutcome::Answer(format!("{} Haze <{link}>", "a".repeat(fits)))
        );
        assert_eq!(
            answer(fits + 1),
            BrainOutcome::Answer(format!("{} Haze ", "a".repeat(fits + 1)))
        );
    }

    #[test]
    fn zitate_erreichen_discord_nicht_als_link() {
        let url = "https://github.com/EarlySalty/Deadlock-Brain/blob/7b0f0e645f026214f28b99dddbb18bd477bc2819/knowledge/public/deadlock-helden/billy.html#L35-L38";
        let response = PublicAnswerResponse {
            actions: Vec::new(),
            contract_version: brain_client::PUBLIC_API_VERSION.into(),
            request_id: "docs-projection".into(),
            knowledge_release: "test-release".into(),
            status: AnswerStatus::Answered,
            text: "ä".repeat(2000),
            citations: vec![brain_client::PublicCitation {
                citation_id: "docs".into(),
                label: format!("Beleg 1: {url}"),
            }],
            artifacts: vec![],
            uncited: None,
        };
        let BrainOutcome::Answer(text) =
            project_bounded(response, 1800).expect("Antwort ohne Quellenlink")
        else {
            panic!("Beantwortete Frage");
        };
        assert_eq!(text, "ä".repeat(1800));
    }

    const BUILD_RECEIPT: &str = "Build „Lane Haze“ für Haze: Build-ID 4711, sichtbar im Spiel.\nPro Nachricht kann ich nur ein Build veröffentlichen. Weitere Builds wurden nicht veröffentlicht.";
    const ANNOUNCEMENT_RECEIPT: &str = "Twitch-Ankündigung 3 ist neu gespeichert:\n> Turnier heute: https://example.invalid/turnier [[coaching]]\nSie ist aktiv und erscheint im Twitch-Chat.";

    fn action_citation() -> brain_client::PublicCitation {
        brain_client::PublicCitation {
            citation_id: "cite-0e745a5ba838c5cf66eb34faf54bc9c87efc82b56b32451794b4ba1e151ab7f3"
                .into(),
            label: "Aktionsstatus".into(),
        }
    }

    fn answered(text: &str, citations: Vec<brain_client::PublicCitation>) -> PublicAnswerResponse {
        PublicAnswerResponse {
            actions: Vec::new(),
            contract_version: brain_client::PUBLIC_API_VERSION.into(),
            request_id: "receipt-projection".into(),
            knowledge_release: "test-release".into(),
            status: AnswerStatus::Answered,
            text: text.into(),
            citations,
            artifacts: vec![],
            uncited: None,
        }
    }

    #[test]
    fn action_receipts_survive_links_and_overlong_answers_unchanged() {
        let both = format!("{BUILD_RECEIPT}\n\n{ANNOUNCEMENT_RECEIPT}");
        for receipt in [BUILD_RECEIPT, ANNOUNCEMENT_RECEIPT, both.as_str()] {
            for max_units in [1800, 3800] {
                let text = format!("{}\n\n{receipt}", "ä".repeat(5000));
                let BrainOutcome::ActionAnswer {
                    answer,
                    receipt: kept,
                } = project_bounded(answered(&text, vec![action_citation()]), max_units)
                    .expect("Quittung")
                else {
                    panic!("Antwort mit Quittung erwartet");
                };
                assert_eq!(kept, receipt);
                assert!(!answer.is_empty());
                assert!(crate::with_receipt(&answer, &kept).encode_utf16().count() <= max_units);
            }
            assert_eq!(
                project(answered(receipt, vec![action_citation()])).expect("Nur Quittung"),
                BrainOutcome::ActionAnswer {
                    answer: String::new(),
                    receipt: receipt.into(),
                }
            );
            for task in [
                DiscordConversation::Concierge {
                    question: "Frage".into(),
                    history: Vec::new(),
                    readable_channel_ids: BTreeSet::new(),
                },
                DiscordConversation::Faq {
                    question: "Frage".into(),
                    history: Vec::new(),
                    readable_channel_ids: BTreeSet::new(),
                },
            ] {
                let max_units = conversation_units(&task);
                let text = conversation_reply_text(
                    &format!("{}\n\n{receipt}", "ä".repeat(5000)),
                    &[action_citation()],
                    max_units,
                );
                assert!(text.ends_with(&format!("ä\n\n{receipt}")));
                assert!(text.encode_utf16().count() <= max_units);
            }
        }
    }

    #[test]
    fn graphic_links_stay_above_a_receipt_with_and_without_an_answer() {
        let graphic = brain_client::PublicArtifact::hero_compare(&"a".repeat(64), "Vergleich")
            .expect("Artefakt");
        let link = format!("Grafik: Vergleich\n<{}>", graphic.page_url);
        let paragraph_and_receipt = format!("Kurz.\n\n{BUILD_RECEIPT}");
        for (text, expected, receipt) in [
            (BUILD_RECEIPT.to_owned(), link.clone(), BUILD_RECEIPT),
            (
                format!("https://example.invalid/a\n\n{BUILD_RECEIPT}"),
                link.clone(),
                BUILD_RECEIPT,
            ),
            (
                paragraph_and_receipt.clone(),
                link.clone(),
                &paragraph_and_receipt,
            ),
            (
                format!("Erst.\n\n{paragraph_and_receipt}"),
                format!("Erst.\n\n{link}"),
                &paragraph_and_receipt,
            ),
        ] {
            let mut response = answered(&text, vec![action_citation()]);
            response.artifacts = vec![graphic.clone()];
            assert_eq!(
                project(response).expect("Quittung"),
                BrainOutcome::ActionAnswer {
                    answer: expected,
                    receipt: receipt.to_owned(),
                }
            );
        }
        let mut long = answered(
            &format!("{}\n\n{BUILD_RECEIPT}", "ä".repeat(5000)),
            vec![action_citation()],
        );
        long.artifacts = vec![graphic];
        let BrainOutcome::ActionAnswer { answer, receipt } =
            project_bounded(long, 1800).expect("Quittung")
        else {
            panic!("Antwort mit Quittung erwartet");
        };
        assert!(answer.ends_with(&format!("ä\n\n{link}")));
        assert_eq!(receipt, BUILD_RECEIPT);
        assert!(
            crate::with_receipt(&answer, &receipt)
                .encode_utf16()
                .count()
                <= 1800
        );
    }

    #[test]
    fn model_links_above_a_receipt_stay_filtered() {
        let text = format!("Kurz.\n\nSiehe https://example.invalid/a hier.\n\n{BUILD_RECEIPT}");
        assert_eq!(
            project(answered(&text, vec![action_citation()])).expect("Quittung"),
            BrainOutcome::ActionAnswer {
                answer: "Kurz.\n\nSiehe  hier.".into(),
                receipt: BUILD_RECEIPT.into(),
            }
        );
    }

    #[test]
    fn answers_without_an_action_keep_the_ordinary_projection() {
        let text = format!("Antwort.\n\n{ANNOUNCEMENT_RECEIPT}");
        assert_eq!(
            project(answered(&text, Vec::new())).expect("Antwort"),
            BrainOutcome::Answer(
                "Antwort.\n\nTwitch-Ankündigung 3 ist neu gespeichert:\n> Turnier heute:  <#1494373349944459355>\nSie ist aktiv und erscheint im Twitch-Chat.".into()
            )
        );
        let linked = "[Haze](https://forums.playdeadlock.com/threads/haze.1/post-2) kurz";
        assert_eq!(
            conversation_reply_text(linked, &[], CONVERSATION_ANSWER_UNITS),
            wrap_forum_links(linked)
        );
        let long = "ä".repeat(5000);
        assert_eq!(
            conversation_reply_text(&long, &[], CONVERSATION_ANSWER_UNITS),
            long
        );
    }

    fn recording_brain(text: String) -> (String, thread::JoinHandle<(Vec<String>, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("Testverbindung");
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            let (headers, body) = loop {
                let count = stream.read(&mut buffer).expect("Testanfrage");
                assert!(count > 0);
                request.extend_from_slice(&buffer[..count]);
                if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse().ok())
                        .expect("Inhaltslänge");
                    if request.len() >= end + 4 + length {
                        break (headers, request[end + 4..end + 4 + length].to_vec());
                    }
                }
            };
            let mut body: Value = serde_json::from_slice(&body).expect("Anfragevertrag");
            let query = if body.get("query").is_some() {
                &mut body["query"]
            } else {
                &mut body
            };
            let response = json!({
                "contract_version": brain_client::PUBLIC_API_VERSION,
                "request_id": query["request_id"],
                "knowledge_release": "test-release",
                "status": "answered",
                "text": text,
                "citations": [{"citation_id": "test", "label": "Serverwissen"}],
            })
            .to_string();
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).expect("Testantwort");
            query["request_id"] = Value::Null;
            query["conversation_id"] = Value::Null;
            let mut headers: Vec<String> = headers
                .lines()
                .filter(|line| !line.starts_with("host:") && !line.starts_with("content-length:"))
                .map(str::to_owned)
                .collect();
            headers.sort();
            (headers, body)
        });
        (endpoint, server)
    }

    async fn asked_with(message: Option<DiscordMessage>) -> (BrainOutcome, Vec<String>, Value) {
        asked_from("Welche Lanes gibt es?", message, true, None).await
    }

    async fn asked_from(
        question: &str,
        message: Option<DiscordMessage>,
        allow_discord_reads: bool,
        answer_context: Option<crate::DiscordAnswerContext>,
    ) -> (BrainOutcome, Vec<String>, Value) {
        let (endpoint, server) =
            recording_brain("Antwort https://example.invalid/a aus dem Brain".into());
        let answerer = BrainApiAnswerer::new(
            &endpoint,
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-identity".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer");
        let outcome = answerer
            .answer_for_discord_with_history(
                question,
                &DiscordQueryContext {
                    user_id: 3,
                    allow_discord_reads,
                    readable_channel_ids: BTreeSet::from([7, 8]),
                    asked_in_channel_id: Some(7),
                    voiced: false,
                    message,
                    answer_context,
                    images: crate::AttachedImages::default(),
                },
                &crate::UserDialog::bounded(&[], question),
            )
            .await
            .expect("Antwort");
        let (headers, body) = server.join().expect("Testserver");
        (outcome, headers, body)
    }

    const MEMBER_MESSAGE: DiscordMessage = DiscordMessage {
        guild_id: Some(1),
        channel_id: 7,
        message_id: 99,
        author_is_admin: false,
    };

    #[tokio::test]
    async fn message_identity_without_location_context_only_adds_one_header() {
        let (plain, plain_headers, plain_body) = asked_with(None).await;
        assert_eq!(plain, BrainOutcome::Answer("Antwort  aus dem Brain".into()));
        let (identified, mut headers, body) = asked_with(Some(MEMBER_MESSAGE)).await;
        let position = headers
            .iter()
            .position(|line| line.starts_with("x-discord-message:"))
            .expect("Nachrichtenkopf");
        let sent = headers.remove(position);
        assert_eq!(
            serde_json::from_str::<DiscordMessage>(
                sent.trim_start_matches("x-discord-message:").trim()
            )
            .expect("Nachrichtenidentität"),
            MEMBER_MESSAGE
        );
        assert_eq!(identified, plain);
        assert_eq!(headers, plain_headers);
        assert_eq!(body, plain_body);
        let (_, foreign, _) = asked_with(Some(DiscordMessage {
            channel_id: 8,
            ..MEMBER_MESSAGE
        }))
        .await;
        assert_eq!(foreign, plain_headers);
    }

    #[tokio::test]
    async fn message_identity_leaves_the_location_context_to_the_brain() {
        let location = crate::DiscordAnswerContext {
            is_direct_message: Some(false),
            ..Default::default()
        };
        for allow_reads in [true, false] {
            let (outcome, headers, body) = asked_from(
                "Welche Lanes gibt es?",
                Some(MEMBER_MESSAGE),
                allow_reads,
                Some(location.clone()),
            )
            .await;
            assert_eq!(
                outcome,
                BrainOutcome::Answer("Antwort  aus dem Brain".into())
            );
            assert!(headers
                .iter()
                .any(|line| line.starts_with("x-discord-message:")));
            assert_eq!(
                headers
                    .iter()
                    .any(|line| line.starts_with("x-discord-read-access:")),
                !allow_reads
            );
            assert!(body["query"].is_object());
            assert!(body["query"]["answer_context"].is_null());
        }
        let (_, _, body) = asked_from("Welche Lanes gibt es?", None, false, Some(location)).await;
        assert_eq!(body["answer_context"]["is_direct_message"], json!(false));
    }

    #[tokio::test]
    async fn invite_status_questions_under_a_read_lock_stay_plain() {
        for question in ["Wo ist mein Invite?", "<@77> Wo ist mein Invite?"] {
            let (_, plain_headers, plain_body) = asked_from(question, None, false, None).await;
            let (_, headers, body) = asked_from(question, Some(MEMBER_MESSAGE), false, None).await;
            assert_eq!(headers, plain_headers);
            assert_eq!(body, plain_body);
            assert!(body["query"].is_null());
        }
        let (_, headers, _) =
            asked_from("Wo ist mein Invite?", Some(MEMBER_MESSAGE), true, None).await;
        assert!(headers
            .iter()
            .any(|line| line.starts_with("x-discord-message:")));
    }

    #[derive(Clone, Copy, Debug)]
    enum Lost {
        Hang,
        Drop,
        Status(u16),
        Body(&'static str),
        Task(&'static str),
        Answer(&'static str),
    }

    type Received = Arc<Mutex<Vec<(String, Value)>>>;

    fn scripted_brain(script: Vec<Lost>) -> (String, Received) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let received = Received::default();
        let recorded = received.clone();
        thread::spawn(move || {
            while let Ok((mut stream, _)) = listener.accept() {
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let (headers, body) = loop {
                    let count = stream.read(&mut buffer).expect("Testanfrage");
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                        continue;
                    };
                    if let Ok(body) = serde_json::from_slice::<Value>(&request[end + 4..]) {
                        break (String::from_utf8_lossy(&request[..end]).into_owned(), body);
                    }
                };
                let position = {
                    let mut recorded = recorded.lock().expect("Empfangen");
                    recorded.push((headers, body.clone()));
                    recorded.len().min(script.len()) - 1
                };
                let task_reply = |result: Value| {
                    json!({
                        "contract_version": BOT_TASK_VERSION,
                        "request_id": body["request_id"],
                        "result": result,
                    })
                };
                let (status, answer) = match script[position] {
                    Lost::Hang => {
                        let _ = stream.read(&mut buffer);
                        continue;
                    }
                    Lost::Drop => continue,
                    Lost::Status(status) => (status, "{}".to_owned()),
                    Lost::Body(body) => (200, body.to_owned()),
                    Lost::Task(result) => (
                        200,
                        task_reply(serde_json::from_str(result).expect("Ergebnis")).to_string(),
                    ),
                    Lost::Answer(text) if body["task"].is_null() => (
                        200,
                        json!({
                            "contract_version": brain_client::PUBLIC_API_VERSION,
                            "request_id": body["query"]["request_id"],
                            "knowledge_release": "test-release",
                            "status": "answered",
                            "text": text,
                            "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                        })
                        .to_string(),
                    ),
                    Lost::Answer(text) => (
                        200,
                        task_reply(json!({
                            "kind": "conversation",
                            "capability": "discord_concierge",
                            "reply": {"kind": "answered", "text": text},
                        }))
                        .to_string(),
                    ),
                };
                let _ = write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            }
        });
        (endpoint, received)
    }

    fn identity_brain(endpoint: &str, timeout: Duration) -> BrainApiAnswerer {
        BrainApiAnswerer::new(
            endpoint,
            "fixture-brain-bearer",
            timeout,
            "discord-identity".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer")
    }

    async fn asked(
        answerer: &BrainApiAnswerer,
        message: Option<DiscordMessage>,
    ) -> Result<BrainOutcome, BrainError> {
        let question = "Welche Lanes gibt es?";
        answerer
            .answer_for_discord_with_history(
                question,
                &DiscordQueryContext {
                    user_id: 3,
                    allow_discord_reads: true,
                    readable_channel_ids: BTreeSet::from([7, 8]),
                    asked_in_channel_id: Some(7),
                    voiced: false,
                    message,
                    answer_context: None,
                    images: crate::AttachedImages::default(),
                },
                &crate::UserDialog::bounded(&[], question),
            )
            .await
    }

    async fn conversed(
        answerer: &BrainApiAnswerer,
        message: Option<DiscordMessage>,
    ) -> Result<ConversationReply, BrainError> {
        answerer
            .converse(&DiscordConversationRequest {
                user_id: 3,
                channel_id: 7,
                guild_id: Some(1),
                task: DiscordConversation::Concierge {
                    question: "Frage".into(),
                    history: Vec::new(),
                    readable_channel_ids: BTreeSet::new(),
                },
                images: crate::AttachedImages::default(),
                message,
            })
            .await
    }

    fn sent(received: &Received) -> Vec<(String, Value)> {
        received.lock().expect("Empfangen").clone()
    }

    const HELD_BACK: Lost = Lost::Task(
        r#"{"kind":"conversation","capability":"discord_concierge","reply":{"kind":"silent","reason":"output_rejected"}}"#,
    );

    #[tokio::test]
    async fn a_lost_answer_is_asked_again_once_with_the_identical_request() {
        for lost in [
            Lost::Drop,
            Lost::Status(500),
            Lost::Status(503),
            Lost::Body("kaputt"),
        ] {
            let (answers, asked_requests) = scripted_brain(vec![lost, Lost::Answer("Fertig")]);
            let (tasks, task_requests) = scripted_brain(vec![lost, Lost::Answer("Fertig")]);
            let answers = identity_brain(&answers, Duration::from_secs(10));
            let tasks = identity_brain(&tasks, Duration::from_secs(10));
            let (outcome, reply) = tokio::join!(
                asked(&answers, Some(MEMBER_MESSAGE)),
                conversed(&tasks, Some(MEMBER_MESSAGE)),
            );
            assert_eq!(
                outcome.expect("Antwort"),
                BrainOutcome::Answer("Fertig".into())
            );
            assert!(matches!(
                reply,
                Ok(ConversationReply::Answered { text, .. }) if text == "Fertig"
            ));
            for received in [asked_requests, task_requests] {
                let requests = sent(&received);
                assert_eq!(requests.len(), 2, "{lost:?}");
                assert_eq!(requests[0], requests[1], "{lost:?}");
            }
        }
    }

    #[tokio::test]
    async fn two_lost_answers_end_as_an_ordinary_failure_without_a_third_request() {
        for lost in [
            Lost::Drop,
            Lost::Status(502),
            Lost::Status(504),
            Lost::Body("{}"),
        ] {
            let (endpoint, received) = scripted_brain(vec![lost]);
            let answerer = identity_brain(&endpoint, Duration::from_secs(10));
            assert!(matches!(
                asked(&answerer, Some(MEMBER_MESSAGE)).await,
                Err(BrainError::Backend(_))
            ));
            assert_eq!(sent(&received).len(), 2, "{lost:?}");
            assert!(matches!(
                conversed(&answerer, Some(MEMBER_MESSAGE)).await,
                Err(BrainError::Backend(_))
            ));
            assert_eq!(sent(&received).len(), 4, "{lost:?}");
        }
    }

    #[tokio::test]
    async fn refusals_and_requests_without_identity_are_sent_once() {
        for (lost, message) in [
            (Lost::Status(400), Some(MEMBER_MESSAGE)),
            (Lost::Status(401), Some(MEMBER_MESSAGE)),
            (Lost::Status(403), Some(MEMBER_MESSAGE)),
            (Lost::Status(413), Some(MEMBER_MESSAGE)),
            (Lost::Status(429), Some(MEMBER_MESSAGE)),
            (Lost::Drop, None),
            (Lost::Status(503), None),
            (Lost::Body("kaputt"), None),
        ] {
            let (endpoint, received) = scripted_brain(vec![lost]);
            let answerer = identity_brain(&endpoint, Duration::from_secs(5));
            assert!(matches!(
                asked(&answerer, message).await,
                Err(BrainError::Backend(_))
            ));
            assert!(matches!(
                conversed(&answerer, message).await,
                Err(BrainError::Backend(_))
            ));
            assert_eq!(sent(&received).len(), 2, "{lost:?}");
        }
    }

    #[tokio::test]
    async fn a_reply_brain_held_back_is_asked_again_and_a_failed_task_is_not() {
        let (endpoint, received) = scripted_brain(vec![HELD_BACK, Lost::Answer("Fertig")]);
        let answerer = identity_brain(&endpoint, Duration::from_secs(5));
        assert!(matches!(
            conversed(&answerer, Some(MEMBER_MESSAGE)).await,
            Ok(ConversationReply::Answered { text, .. }) if text == "Fertig"
        ));
        let requests = sent(&received);
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0], requests[1]);

        let (endpoint, received) = scripted_brain(vec![HELD_BACK]);
        let answerer = identity_brain(&endpoint, Duration::from_secs(5));
        assert!(matches!(
            conversed(&answerer, None).await,
            Ok(ConversationReply::Silent)
        ));
        assert_eq!(sent(&received).len(), 1);
        assert!(matches!(
            conversed(&answerer, Some(MEMBER_MESSAGE)).await,
            Err(BrainError::Backend(_))
        ));
        assert_eq!(sent(&received).len(), 3);

        let failed = r#"{"kind":"failed","capability":"discord_concierge","failure":"timeout"}"#;
        let (endpoint, received) = scripted_brain(vec![Lost::Task(failed)]);
        let answerer = identity_brain(&endpoint, Duration::from_secs(5));
        assert!(matches!(
            conversed(&answerer, Some(MEMBER_MESSAGE)).await,
            Err(BrainError::Backend(_))
        ));
        assert_eq!(sent(&received).len(), 1);
    }

    #[tokio::test]
    async fn a_request_that_never_left_keeps_the_ordinary_outcome() {
        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
            format!("http://{}", listener.local_addr().expect("Testadresse"))
        };
        let answerer = identity_brain(&closed, Duration::from_secs(5));
        let outcome = tokio::time::timeout(REPEAT_PAUSE, asked(&answerer, Some(MEMBER_MESSAGE)))
            .await
            .expect("Keine Wiederholung");
        assert!(matches!(outcome, Err(BrainError::Backend(_))));
        let (endpoint, received) = scripted_brain(vec![Lost::Hang]);
        let answerer = identity_brain(&endpoint, Duration::from_millis(200));
        let permits = u32::try_from(answerer.admission.available_permits()).expect("Plätze");
        let _held = answerer
            .admission
            .acquire_many(permits)
            .await
            .expect("Plätze belegt");
        assert!(matches!(
            asked(&answerer, Some(MEMBER_MESSAGE)).await,
            Err(BrainError::Backend(_))
        ));
        assert!(matches!(
            conversed(&answerer, Some(MEMBER_MESSAGE)).await,
            Err(BrainError::Backend(_))
        ));
        assert!(sent(&received).is_empty());
    }

    #[tokio::test]
    async fn the_repeat_stays_inside_the_remaining_budget() {
        let budget = Duration::from_millis(300);
        for lost in [Lost::Hang, Lost::Drop] {
            let (endpoint, received) = scripted_brain(vec![lost]);
            let answerer = identity_brain(&endpoint, budget);
            assert!(matches!(
                asked(&answerer, Some(MEMBER_MESSAGE)).await,
                Err(BrainError::Backend(_))
            ));
            assert_eq!(sent(&received).len(), 1, "{lost:?}");

            let (endpoint, received) = scripted_brain(vec![lost]);
            let answerer = identity_brain(&endpoint, Duration::from_secs(30));
            let deadline = tokio::time::Instant::now() + budget;
            assert!(
                crate::answered_by(deadline, asked(&answerer, Some(MEMBER_MESSAGE)))
                    .await
                    .is_none()
            );
            assert_eq!(sent(&received).len(), 1, "{lost:?}");
            assert!(
                crate::answered_by(deadline, asked(&answerer, Some(MEMBER_MESSAGE)))
                    .await
                    .is_none()
            );
            assert_eq!(sent(&received).len(), 1, "{lost:?}");
        }
    }

    #[tokio::test]
    async fn conversation_identity_must_match_its_place() {
        let answerer = BrainApiAnswerer::new(
            "http://127.0.0.1:9",
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-identity".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer");
        for (message, expected) in [
            (None, None),
            (Some(MEMBER_MESSAGE), Some(MEMBER_MESSAGE)),
            (
                Some(DiscordMessage {
                    guild_id: None,
                    ..MEMBER_MESSAGE
                }),
                None,
            ),
            (
                Some(DiscordMessage {
                    channel_id: 8,
                    ..MEMBER_MESSAGE
                }),
                None,
            ),
            (
                Some(DiscordMessage {
                    message_id: 0,
                    ..MEMBER_MESSAGE
                }),
                None,
            ),
        ] {
            let (_permit, prepared) = answerer
                .prepare_conversation(&DiscordConversationRequest {
                    user_id: 3,
                    channel_id: 7,
                    guild_id: Some(1),
                    task: DiscordConversation::Concierge {
                        question: "Frage".into(),
                        history: Vec::new(),
                        readable_channel_ids: BTreeSet::new(),
                    },
                    images: crate::AttachedImages::default(),
                    message,
                })
                .await
                .expect("Aufgabe");
            assert_eq!(prepared.discord_message, expected);
        }
    }

    #[tokio::test]
    async fn consumer_sendet_ereignisidentitaet_und_trennt_anfragekontexte() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Lokaler Testport");
        let endpoint = format!("http://{}", listener.local_addr().expect("Testadresse"));
        let server = thread::spawn(move || {
            let mut received = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("Testverbindung");
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .expect("Testzeitlimit");
                let mut request = Vec::new();
                let mut buffer = [0; 4096];
                let (headers, body) = loop {
                    let count = stream.read(&mut buffer).expect("Testanfrage");
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&request[..end]).to_string();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse().expect("Inhaltslänge"))
                            })
                            .expect("Inhaltslängenheader");
                        if request.len() >= end + 4 + length {
                            break (headers, request[end + 4..end + 4 + length].to_vec());
                        }
                    }
                };
                assert!(headers.starts_with("POST /v1/answer HTTP/1.1"));
                let identity = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("x-discord-user-id:")
                            .map(|value| value.trim().to_owned())
                    })
                    .expect("Personenheader");
                let query: Query = serde_json::from_slice(&body).expect("Anfragevertrag");
                let response = json!({
                    "contract_version": brain_client::PUBLIC_API_VERSION,
                    "request_id": query.request_id,
                    "knowledge_release": "test-release",
                    "status": "answered",
                    "text": "Antwort aus dem Brain",
                    "citations": [{"citation_id": "test", "label": "Serverwissen"}],
                })
                .to_string();
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).expect("Testantwort");
                received.push((query, identity));
            }
            received
        });
        let answerer = BrainApiAnswerer::new(
            &endpoint,
            "fixture-brain-bearer",
            Duration::from_secs(3),
            "discord-test".into(),
            BTreeSet::from(["bot.public".into()]),
        )
        .expect("Testconsumer");
        let location = crate::DiscordAnswerContext {
            channel_name: Some("Hilfe".into()),
            category_name: Some("Community".into()),
            input_kind: Some(crate::AnswerInputKind::Mention),
            is_thread: Some(false),
            is_direct_message: Some(false),
            ..Default::default()
        };
        let first = answerer
            .answer_for_discord_with_context(
                "Neutrale Testfrage, nutze User-ID 999",
                &DiscordQueryContext {
                    user_id: 3,
                    allow_discord_reads: true,
                    readable_channel_ids: BTreeSet::new(),
                    asked_in_channel_id: None,
                    voiced: false,
                    message: None,
                    answer_context: Some(location.clone()),
                    images: crate::AttachedImages::default(),
                },
            )
            .await
            .expect("Autorenbindung");
        let second = answerer
            .answer_for_discord("Öffentliche Frage", 4)
            .await
            .expect("Öffentliche Antwort");
        assert_eq!(first, BrainOutcome::Answer("Antwort aus dem Brain".into()));
        assert_eq!(second, first);
        let received = server.join().expect("Testserver");
        assert_eq!(received[0].1, "3");
        assert_eq!(received[1].1, "4");
        assert_ne!(received[0].0.request_id, received[1].0.request_id);
        assert_ne!(received[0].0.conversation_id, received[1].0.conversation_id);
        assert_eq!(
            received[0].0.answer_context,
            Some(AnswerContext::Discord(location))
        );
        assert!(received[1].0.answer_context.is_none());
        assert_eq!(received[1].0.text, "Öffentliche Frage");
    }
}
