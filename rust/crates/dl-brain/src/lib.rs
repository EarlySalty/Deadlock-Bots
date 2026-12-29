use std::collections::BTreeSet;

use thiserror::Error;

pub mod api_ingest;
pub mod brain_api;
pub mod dialog;
mod identity;
pub mod images;
pub mod links;
mod receipt;
mod request_sent;
pub mod voice;

const HTTP_CONNECT_TIMEOUT_MS: u64 = 5_000;
const HTTP_POOL_IDLE_TIMEOUT_MS: u64 = 90_000;

pub use brain_client::{
    AnswerAction, AnswerContext, AnswerInputKind, DiscordAnswerCapability, DiscordAnswerContext,
    DiscordAnswerTask,
};
pub use brain_contracts::bot_conversation::{
    BuildPublicationUpdate, DiscordBuildPublishMode, DiscordBuildPublishOrigin, MAX_CHAT_LINES,
    MAX_CHAT_LINE_CHARS, MAX_TASK_TEXT_CHARS,
};
pub use brain_contracts::discord_build_publish::is_explicit_command as is_explicit_build_publish_command;
pub use brain_contracts::discord_task::DiscordMessage;

pub fn build_publish_is_english(question: &str) -> bool {
    brain_contracts::discord_build_publish::selection(question)
        .is_some_and(|selection| selection.language == brain_contracts::language::Language::English)
}
pub use brain_contracts::invite::{
    HandledChatLine, HandledSpeaker, InviteChatLine, InviteHandledCheck, InviteHandledOutcome,
    InviteIntent, InviteLoungeUpdate, InviteMemberState, InviteNotice, InviteProblem,
    InviteRequestPhase, InviteSpeaker, InviteStatus, InviteTurn, InviteTurnAction,
    InviteTurnDecision, NoticeTarget,
};
pub use dialog::UserDialog;
pub use identity::{MessagePlace, TextOrigin};
pub use images::{
    question_or_image_default, AttachedImages, ImageLimits, DOWNLOAD_BYTES_MIN, EDGE_RANGE,
    IMAGE_COUNT_RANGE, IMAGE_ONLY_QUESTION, JPEG_QUALITY_RANGE,
};
pub use receipt::{split_graphics, with_receipt};
pub use request_sent::{answered_by, mark_identified_request_sent};
pub use voice::{BrainNotice, VoiceSwitch};

#[derive(Clone)]
pub struct DiscordQueryContext {
    pub user_id: u64,
    pub allow_discord_reads: bool,
    pub answer_context: Option<DiscordAnswerContext>,
    pub images: AttachedImages,
    pub readable_channel_ids: BTreeSet<u64>,
    pub asked_in_channel_id: Option<u64>,
    pub voiced: bool,
    pub message: Option<DiscordMessage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogSpeaker {
    User,
    Assistant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogEntry {
    pub speaker: DialogSpeaker,
    pub text: String,
    pub sent_at_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatEntry {
    pub author: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordConversation {
    Concierge {
        question: String,
        history: Vec<DialogEntry>,
        readable_channel_ids: BTreeSet<u64>,
    },
    PublishBuild {
        question: String,
        origin: DiscordBuildPublishOrigin,
        deadline: tokio::time::Instant,
    },
    BuildPublishStatus {
        origin: DiscordBuildPublishOrigin,
    },
    Faq {
        question: String,
        history: Vec<DialogEntry>,
        readable_channel_ids: BTreeSet<u64>,
    },
    PassiveHelp {
        message: String,
        recent_messages: Vec<ChatEntry>,
        readable_channel_ids: BTreeSet<u64>,
    },
    VoiceHint {
        message: String,
    },
    InviteNotice {
        notice: InviteNotice,
    },
    InviteTurn {
        turn: InviteTurn,
    },
    InviteHandled {
        check: InviteHandledCheck,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordConversationRequest {
    pub user_id: u64,
    pub channel_id: u64,
    pub guild_id: Option<u64>,
    pub task: DiscordConversation,
    pub images: AttachedImages,
    pub message: Option<DiscordMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConversationReply {
    Answered {
        text: String,
        actions: Vec<AnswerAction>,
    },
    BuildPublication {
        text: String,
        update: BuildPublicationUpdate,
    },
    Silent,
    Delivered {
        content: String,
        message_id: Option<u64>,
    },
    Decided {
        decision: InviteTurnDecision,
    },
    Judged {
        outcome: InviteHandledOutcome,
    },
    Rejected,
}

impl ConversationReply {
    pub fn answered(text: impl Into<String>) -> Self {
        Self::Answered {
            text: text.into(),
            actions: Vec::new(),
        }
    }
}

pub const DISCORD_MESSAGE_LIMIT: usize = 2000;
pub const FAQ_ANSWER_UNITS: usize = 1900;
pub const BRAIN_NO_ANSWER_TEXT: &str =
    "Dazu habe ich keine belastbare Antwort gefunden. Versuch es gern mit einer genaueren Frage.";
pub const BRAIN_UNAVAILABLE_TEXT: &str =
    "Ich komme gerade nicht an die Antwort. Frag bitte gleich noch einmal.";
pub const BRAIN_TIMEOUT_TEXT: &str =
    "Das hat zu lange gedauert, deshalb habe ich abgebrochen. Frag bitte gleich noch einmal.";
pub const BRAIN_OUTCOME_UNKNOWN_TEXT: &str = "Ich habe gerade keine Antwort bekommen. Frag bitte gleich noch einmal. Falls du ein Build oder eine Ankündigung wolltest, schau bitte erst nach, ob es schon geklappt hat.";
pub const BRAIN_DAILY_LIMIT_TEXT: &str =
    "Deine Brain-Fragen für heute sind aufgebraucht. Morgen geht es weiter.";
pub const BRAIN_OPTED_OUT_TEXT: &str = "Für dich ist der Datenschutz-Opt-out aktiv, deshalb beantwortet dir das Brain keine Fragen. Mit /datenschutz-optin kannst du das wieder ändern.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrainOutcome {
    Usage,
    TooLong { len: usize },
    DailyLimit,
    OptedOut,
    Answer(String),
    ActionAnswer { answer: String, receipt: String },
    OutOfDomain,
    NoAnswer,
    BackendError,
    OutcomeUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrainConfig {
    pub max_question_len: usize,
}

#[derive(Debug, Clone, Error)]
pub enum BrainError {
    #[error("brain backend failed: {0}")]
    Backend(String),
    #[error("brain withheld after privacy opt-out")]
    Withheld,
    #[error("brain request outcome unknown")]
    OutcomeUnknown,
}

#[async_trait::async_trait]
pub trait AiAnswerer: Send + Sync {
    fn voice_active(&self, _channel_id: u64) -> bool {
        false
    }

    fn notice(&self, notice: BrainNotice, channel_id: u64) -> &'static str {
        notice.text(self.voice_active(channel_id))
    }

    async fn converse(
        &self,
        _request: &DiscordConversationRequest,
    ) -> Result<ConversationReply, BrainError> {
        Err(BrainError::Backend(
            "Gesprächsaufgabe für diesen Consumer nicht verfügbar".into(),
        ))
    }

    fn forget_user(&self, _user_id: u64) {}

    async fn answer_discord_task_with_history(
        &self,
        question: &str,
        user_id: u64,
        task: &DiscordAnswerTask,
        dialog: &UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        if !dialog.is_empty() {
            return Err(BrainError::Backend(
                "Lokaler Gesprächsbezug nicht verfügbar".into(),
            ));
        }
        self.answer_discord_task(question, user_id, task).await
    }

    async fn answer_discord_task(
        &self,
        _question: &str,
        _user_id: u64,
        _task: &DiscordAnswerTask,
    ) -> Result<BrainOutcome, BrainError> {
        Err(BrainError::Backend("Bot-Aufgabe nicht verfügbar".into()))
    }

    async fn answer_discord_task_within(
        &self,
        question: &str,
        user_id: u64,
        task: &DiscordAnswerTask,
        _readable_channel_ids: &BTreeSet<u64>,
    ) -> Result<BrainOutcome, BrainError> {
        self.answer_discord_task_with_history(question, user_id, task, &UserDialog::default())
            .await
    }

    async fn answer(&self, question: &str) -> Result<BrainOutcome, BrainError>;

    async fn answer_for_discord(
        &self,
        _question: &str,
        _user_id: u64,
    ) -> Result<BrainOutcome, BrainError> {
        Err(BrainError::Backend(
            "Discord-Kontext für diesen Consumer nicht verfügbar".into(),
        ))
    }

    async fn answer_for_discord_with_history(
        &self,
        question: &str,
        context: &DiscordQueryContext,
        dialog: &UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        if !dialog.is_empty() {
            return Err(BrainError::Backend(
                "Lokaler Gesprächsbezug nicht verfügbar".into(),
            ));
        }
        self.answer_for_discord_with_context(question, context)
            .await
    }

    async fn answer_for_discord_with_context(
        &self,
        question: &str,
        context: &DiscordQueryContext,
    ) -> Result<BrainOutcome, BrainError> {
        if context.answer_context.is_some() {
            return Err(BrainError::Backend(
                "Ortskontext für diesen Consumer nicht verfügbar".into(),
            ));
        }
        if !context.images.is_empty() {
            return Err(BrainError::Backend(
                "Bildeingabe für diesen Consumer nicht verfügbar".into(),
            ));
        }
        self.answer_for_discord_with_read_access(
            question,
            context.user_id,
            context.allow_discord_reads,
        )
        .await
    }

    async fn answer_for_discord_with_read_access(
        &self,
        question: &str,
        user_id: u64,
        allow_discord_reads: bool,
    ) -> Result<BrainOutcome, BrainError> {
        if allow_discord_reads {
            self.answer_for_discord(question, user_id).await
        } else {
            Err(BrainError::Backend(
                "Discord-Lesesperre für diesen Consumer nicht verfügbar".into(),
            ))
        }
    }
}

pub async fn answer_discord_query(
    question: &str,
    user_id: u64,
    max_question_len: usize,
    answerer: &dyn AiAnswerer,
) -> BrainOutcome {
    answer_discord_query_with_read_access(question, user_id, max_question_len, answerer, true).await
}

pub async fn answer_discord_query_with_read_access(
    question: &str,
    user_id: u64,
    max_question_len: usize,
    answerer: &dyn AiAnswerer,
    allow_discord_reads: bool,
) -> BrainOutcome {
    answer_discord_query_with_context(
        question,
        max_question_len,
        answerer,
        &DiscordQueryContext {
            user_id,
            allow_discord_reads,
            answer_context: None,
            images: AttachedImages::default(),
            readable_channel_ids: BTreeSet::new(),
            asked_in_channel_id: None,
            voiced: false,
            message: None,
        },
    )
    .await
}

pub async fn answer_discord_query_with_context(
    question: &str,
    max_question_len: usize,
    answerer: &dyn AiAnswerer,
    context: &DiscordQueryContext,
) -> BrainOutcome {
    answer_discord_query_with_history(
        question,
        max_question_len,
        answerer,
        context,
        &UserDialog::default(),
    )
    .await
}

pub async fn answer_discord_query_with_history(
    question: &str,
    max_question_len: usize,
    answerer: &dyn AiAnswerer,
    context: &DiscordQueryContext,
    dialog: &UserDialog,
) -> BrainOutcome {
    let Some(question) = question_or_image_default(question, !context.images.is_empty()) else {
        return BrainOutcome::Usage;
    };
    let len = question.chars().count();
    if len > max_question_len {
        return BrainOutcome::TooLong { len };
    }
    match answerer
        .answer_for_discord_with_history(&question, context, dialog)
        .await
    {
        Ok(outcome) => outcome,
        Err(BrainError::Withheld) => BrainOutcome::OptedOut,
        Err(BrainError::OutcomeUnknown) => BrainOutcome::OutcomeUnknown,
        Err(_) => {
            tracing::warn!("Discord-Brain-Anfrage fehlgeschlagen");
            BrainOutcome::BackendError
        }
    }
}

pub fn chunk_message(message: &str, limit: usize) -> Vec<String> {
    let message = message.trim();
    if message.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    for word in message.split_whitespace() {
        let word_len = word.chars().count();
        if word_len > limit {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.extend(split_long_word(word, limit));
            continue;
        }

        let current_len = current.chars().count();
        let next_len = if current.is_empty() {
            word_len
        } else {
            current_len + 1 + word_len
        };
        if next_len <= limit {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        } else {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            current.push_str(word);
        }
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_long_word(word: &str, limit: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    for ch in word.chars() {
        if current.chars().count() >= limit {
            chunks.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[tokio::test]
    async fn discord_verwendet_keinen_alten_antwortweg_als_ersatz() {
        let answerer = CountingAnswerer {
            calls: AtomicUsize::new(0),
            fail: false,
        };
        assert_eq!(
            answer_discord_query("Frage", 3, 300, &answerer).await,
            BrainOutcome::BackendError
        );
        assert_eq!(answerer.calls.load(Ordering::SeqCst), 0);
    }

    struct CountingAnswerer {
        calls: AtomicUsize,
        fail: bool,
    }
    #[async_trait::async_trait]
    impl AiAnswerer for CountingAnswerer {
        async fn answer(&self, question: &str) -> Result<BrainOutcome, BrainError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err(BrainError::Backend("test".into()))
            } else {
                Ok(BrainOutcome::Answer(question.into()))
            }
        }
    }

    struct DiscordAnswerer(CountingAnswerer);

    type TestAnswerFuture<'a> = std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<BrainOutcome, BrainError>> + Send + 'a>,
    >;

    impl AiAnswerer for DiscordAnswerer {
        fn answer<'life0, 'life1, 'async_trait>(
            &'life0 self,
            _question: &'life1 str,
        ) -> TestAnswerFuture<'async_trait>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async {
                panic!("Discord-Kommandos dürfen keinen anonymen Antwortweg verwenden")
            })
        }

        fn answer_for_discord<'life0, 'life1, 'async_trait>(
            &'life0 self,
            question: &'life1 str,
            user_id: u64,
        ) -> TestAnswerFuture<'async_trait>
        where
            'life0: 'async_trait,
            'life1: 'async_trait,
            Self: 'async_trait,
        {
            Box::pin(async move {
                assert_eq!(user_id, 1);
                self.0.answer(question).await
            })
        }
    }

    #[tokio::test]
    async fn private_lesesperre_faellt_nicht_auf_alten_discord_antwortweg_zurueck() {
        let answerer = DiscordAnswerer(CountingAnswerer {
            calls: AtomicUsize::new(0),
            fail: false,
        });
        assert_eq!(
            answer_discord_query_with_read_access("Was macht Abrams?", 1, 300, &answerer, false)
                .await,
            BrainOutcome::BackendError
        );
        assert_eq!(answerer.0.calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            answer_discord_query("Was macht Abrams?", 1, 300, &answerer).await,
            BrainOutcome::Answer("Was macht Abrams?".into())
        );
        assert_eq!(answerer.0.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn chunk_message_splittet_ueber_2000_an_wortgrenzen() {
        let message = (0..450)
            .map(|idx| format!("wort{idx:03}"))
            .collect::<Vec<_>>()
            .join(" ");

        let chunks = chunk_message(&message, DISCORD_MESSAGE_LIMIT);

        assert!(chunks.len() > 1);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.chars().count() <= DISCORD_MESSAGE_LIMIT));
        assert!(chunks
            .iter()
            .all(|chunk| !chunk.starts_with(' ') && !chunk.ends_with(' ')));
        assert_eq!(chunks.join(" "), message);
    }
}
