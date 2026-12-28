use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::NaiveDate;
use dl_brain::{
    AiAnswerer, BrainError, BrainOutcome, ConversationReply, DiscordAnswerTask,
    DiscordConversationRequest, DiscordQueryContext, UserDialog,
};
use dl_core::runtime_config::{self, AiOptions};
use sqlx::PgPool;

pub fn privacy_check_budget(options: &AiOptions) -> Duration {
    Duration::from_millis(
        options
            .brain_privacy_check_timeout_ms
            .unwrap_or(runtime_config::BRAIN_PRIVACY_CHECK_DEFAULT_TIMEOUT_MS),
    )
}

pub struct PrivacyNotices {
    sent: Mutex<HashMap<u64, NaiveDate>>,
    dm_timeout: Duration,
}

impl Default for PrivacyNotices {
    fn default() -> Self {
        Self::from_options(&AiOptions::default())
    }
}

impl PrivacyNotices {
    pub fn from_options(options: &AiOptions) -> Self {
        Self {
            sent: Mutex::default(),
            dm_timeout: Duration::from_millis(
                options
                    .brain_notice_dm_timeout_ms
                    .unwrap_or(runtime_config::BRAIN_NOTICE_DM_DEFAULT_TIMEOUT_MS),
            ),
        }
    }

    pub fn dm_timeout(&self) -> Duration {
        self.dm_timeout
    }

    pub fn claim_today(&self, user_id: u64) -> bool {
        self.claim(
            user_id,
            dl_central_db::brain_usage::usage_day(chrono::Utc::now()),
        )
    }

    pub fn claim(&self, user_id: u64, day: NaiveDate) -> bool {
        let mut sent = self
            .sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sent.retain(|_, sent_day| *sent_day == day);
        sent.insert(user_id, day).is_none()
    }
}

#[async_trait]
pub trait BrainPrivacyGate: Send + Sync {
    async fn withheld(&self, user_id: u64) -> Result<bool, String>;
}

pub struct PgBrainPrivacyGate {
    pool: PgPool,
}

impl PgBrainPrivacyGate {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl BrainPrivacyGate for PgBrainPrivacyGate {
    async fn withheld(&self, user_id: u64) -> Result<bool, String> {
        dl_central_db::brain_usage::brain_withheld(&self.pool, user_id)
            .await
            .map_err(|error| error.to_string())
    }
}

pub struct PrivacyGatedAnswerer {
    inner: Arc<dyn AiAnswerer>,
    gate: Arc<dyn BrainPrivacyGate>,
    check_budget: Duration,
}

impl PrivacyGatedAnswerer {
    pub fn wrap(
        inner: Arc<dyn AiAnswerer>,
        gate: Arc<dyn BrainPrivacyGate>,
        check_budget: Duration,
    ) -> Arc<dyn AiAnswerer> {
        Arc::new(Self {
            inner,
            gate,
            check_budget,
        })
    }

    async fn admit(&self, user_id: u64) -> Result<(), BrainError> {
        let checked = tokio::time::timeout(self.check_budget, self.gate.withheld(user_id))
            .await
            .unwrap_or_else(|_| Err("Frist für die Datenschutzprüfung abgelaufen".into()));
        match checked {
            Ok(false) => Ok(()),
            Ok(true) => {
                tracing::info!(user_id, "brain_privacy_withheld");
                Err(BrainError::Withheld)
            }
            Err(error) => {
                tracing::warn!(user_id, %error, "brain_privacy_unreadable_not_answering");
                Err(BrainError::Backend(
                    "Datenschutzstatus nicht lesbar, Brain nicht gefragt".into(),
                ))
            }
        }
    }
}

#[async_trait]
impl AiAnswerer for PrivacyGatedAnswerer {
    fn voice_active(&self, channel_id: u64) -> bool {
        self.inner.voice_active(channel_id)
    }

    async fn converse(
        &self,
        request: &DiscordConversationRequest,
    ) -> Result<ConversationReply, BrainError> {
        self.admit(request.user_id).await?;
        self.inner.converse(request).await
    }

    fn forget_user(&self, user_id: u64) {
        self.inner.forget_user(user_id);
    }

    async fn answer_discord_task_with_history(
        &self,
        question: &str,
        user_id: u64,
        task: &DiscordAnswerTask,
        dialog: &UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(user_id).await?;
        self.inner
            .answer_discord_task_with_history(question, user_id, task, dialog)
            .await
    }

    async fn answer_discord_task(
        &self,
        question: &str,
        user_id: u64,
        task: &DiscordAnswerTask,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(user_id).await?;
        self.inner
            .answer_discord_task(question, user_id, task)
            .await
    }

    async fn answer_discord_task_within(
        &self,
        question: &str,
        user_id: u64,
        task: &DiscordAnswerTask,
        readable_channel_ids: &BTreeSet<u64>,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(user_id).await?;
        self.inner
            .answer_discord_task_within(question, user_id, task, readable_channel_ids)
            .await
    }

    async fn answer(&self, question: &str) -> Result<BrainOutcome, BrainError> {
        self.inner.answer(question).await
    }

    async fn answer_for_discord(
        &self,
        question: &str,
        user_id: u64,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(user_id).await?;
        self.inner.answer_for_discord(question, user_id).await
    }

    async fn answer_for_discord_with_history(
        &self,
        question: &str,
        context: &DiscordQueryContext,
        dialog: &UserDialog,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(context.user_id).await?;
        self.inner
            .answer_for_discord_with_history(question, context, dialog)
            .await
    }

    async fn answer_for_discord_with_context(
        &self,
        question: &str,
        context: &DiscordQueryContext,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(context.user_id).await?;
        self.inner
            .answer_for_discord_with_context(question, context)
            .await
    }

    async fn answer_for_discord_with_read_access(
        &self,
        question: &str,
        user_id: u64,
        allow_discord_reads: bool,
    ) -> Result<BrainOutcome, BrainError> {
        self.admit(user_id).await?;
        self.inner
            .answer_for_discord_with_read_access(question, user_id, allow_discord_reads)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CountingBrain(AtomicUsize);

    #[async_trait]
    impl AiAnswerer for CountingBrain {
        fn voice_active(&self, channel_id: u64) -> bool {
            channel_id == 5
        }

        async fn answer(&self, _question: &str) -> Result<BrainOutcome, BrainError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(BrainOutcome::NoAnswer)
        }

        async fn converse(
            &self,
            _request: &DiscordConversationRequest,
        ) -> Result<ConversationReply, BrainError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(ConversationReply::Silent)
        }

        async fn answer_for_discord(
            &self,
            _question: &str,
            _user_id: u64,
        ) -> Result<BrainOutcome, BrainError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(BrainOutcome::NoAnswer)
        }
    }

    enum Gate {
        Broken,
        Hanging,
        Withheld,
        Open,
    }

    #[async_trait]
    impl BrainPrivacyGate for Gate {
        async fn withheld(&self, _user_id: u64) -> Result<bool, String> {
            match self {
                Self::Broken => Err("Datenbank weg".into()),
                Self::Hanging => std::future::pending().await,
                Self::Withheld => Ok(true),
                Self::Open => Ok(false),
            }
        }
    }

    fn request() -> DiscordConversationRequest {
        DiscordConversationRequest {
            user_id: 7,
            channel_id: 1,
            guild_id: None,
            task: dl_brain::DiscordConversation::Concierge {
                question: "Frage".into(),
                history: Vec::new(),
                readable_channel_ids: BTreeSet::new(),
            },
            images: dl_brain::AttachedImages::default(),
            message: None,
        }
    }

    async fn gated(gate: Gate) -> (Result<ConversationReply, BrainError>, usize) {
        gated_with(gate, &AiOptions::default()).await
    }

    async fn gated_with(
        gate: Gate,
        options: &AiOptions,
    ) -> (Result<ConversationReply, BrainError>, usize) {
        let brain = Arc::new(CountingBrain::default());
        let answerer = PrivacyGatedAnswerer::wrap(
            brain.clone(),
            Arc::new(gate),
            privacy_check_budget(options),
        );
        let result = answerer.converse(&request()).await;
        let direct = answerer.answer_for_discord("Frage", 7).await;
        assert_eq!(result.is_ok(), direct.is_ok());
        (result, brain.0.load(Ordering::SeqCst))
    }

    #[test]
    fn the_privacy_gate_forwards_the_channels_voice_to_answers_and_notices() {
        let answerer = PrivacyGatedAnswerer::wrap(
            Arc::new(CountingBrain::default()),
            Arc::new(Gate::Open),
            privacy_check_budget(&AiOptions::default()),
        );
        assert!(answerer.voice_active(5));
        assert!(!answerer.voice_active(6));
        let notice = dl_brain::BrainNotice::NoAnswer;
        assert_eq!(answerer.notice(notice, 5), notice.text(true));
        assert_eq!(answerer.notice(notice, 6), notice.text(false));
    }

    #[tokio::test]
    async fn unreadable_privacy_never_reaches_the_brain() {
        let (result, calls) = gated(Gate::Broken).await;
        assert!(matches!(result, Err(BrainError::Backend(_))));
        assert_eq!(calls, 0);
    }

    #[tokio::test]
    async fn a_held_privacy_check_fails_closed_within_its_configured_budget() {
        let options = AiOptions {
            brain_privacy_check_timeout_ms: Some(100),
            ..AiOptions::default()
        };
        let started = tokio::time::Instant::now();
        let (result, calls) = gated_with(Gate::Hanging, &options).await;
        assert!(matches!(result, Err(BrainError::Backend(_))));
        assert_eq!(calls, 0);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn budgets_default_to_todays_values() {
        let options = AiOptions::default();
        assert_eq!(privacy_check_budget(&options), Duration::from_secs(2));
        assert_eq!(
            PrivacyNotices::from_options(&options).dm_timeout(),
            Duration::from_secs(3)
        );
    }

    #[tokio::test]
    async fn only_a_positive_not_withheld_result_reaches_the_brain() {
        let (result, calls) = gated(Gate::Withheld).await;
        assert!(matches!(result, Err(BrainError::Withheld)));
        assert_eq!(calls, 0);
        let (result, calls) = gated(Gate::Open).await;
        assert!(result.is_ok());
        assert_eq!(calls, 2);
    }

    #[test]
    fn privacy_notice_goes_out_once_per_member_and_day() {
        let notices = PrivacyNotices::default();
        let day = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap_or_default();
        let next = day.succ_opt().unwrap_or_default();
        assert!(notices.claim(1, day));
        assert!(!notices.claim(1, day));
        assert!(notices.claim(2, day));
        assert!(notices.claim(1, next));
        assert!(!notices.claim(1, next));
    }
}
