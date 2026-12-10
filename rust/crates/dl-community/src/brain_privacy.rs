use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use dl_brain::{
    AiAnswerer, BrainError, BrainOutcome, ConversationReply, DiscordAnswerTask,
    DiscordConversationRequest, DiscordQueryContext, UserDialog,
};
use sqlx::PgPool;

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
}

impl PrivacyGatedAnswerer {
    pub fn wrap(
        inner: Arc<dyn AiAnswerer>,
        gate: Arc<dyn BrainPrivacyGate>,
    ) -> Arc<dyn AiAnswerer> {
        Arc::new(Self { inner, gate })
    }

    async fn admit(&self, user_id: u64) -> Result<(), BrainError> {
        match self.gate.withheld(user_id).await {
            Ok(false) => Ok(()),
            Ok(true) => {
                tracing::info!(user_id, "brain_privacy_withheld");
                Err(BrainError::Withheld)
            }
            Err(error) => {
                tracing::warn!(user_id, %error, "brain_privacy_unreadable_answering_anyway");
                Ok(())
            }
        }
    }
}

#[async_trait]
impl AiAnswerer for PrivacyGatedAnswerer {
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
