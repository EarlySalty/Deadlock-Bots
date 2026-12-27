use super::{brain_channel_is_public_for_everyone, own_addressed_build_command, BrainHandler};
use dl_brain::{BuildPublicationUpdate as Update, ConversationReply, DiscordConversation};
use dl_community::brain_privacy::BrainPrivacyGate;
use dl_discord::{DiscordAdapter, MessageEvent};
use serde_json::{json, Map, Value};
use serenity::all::{
    Channel, ChannelId, GuildId, Member, MessageId, Permissions, RoleId, Timestamp, UserId,
};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

const ATTEMPT_BUDGET: Duration = Duration::from_secs(12);
const DB_STEP_BUDGET: Duration = Duration::from_secs(2);

#[derive(Debug, sqlx::FromRow)]
struct Receipt {
    guild_id: i64,
    channel_id: i64,
    original_message_id: i64,
    author_id: i64,
    reply_message_id: i64,
    english: bool,
    origin_sha256: Vec<u8>,
    attempt: i32,
}

pub(super) fn pending_text(english: bool) -> &'static str {
    if english {
        "No build ID from Steam yet. Do not start a new publication."
    } else {
        "Steam hat noch keine Build-ID bestätigt. Bitte starte keine zweite Veröffentlichung."
    }
}

fn terminal_text(update: Update, english: bool) -> Option<String> {
    match (update, english) {
        (Update::Pending, _) => None,
        (Update::Published { build_id }, true) => {
            Some(format!("Published in-game. Build ID: {build_id}."))
        }
        (Update::Published { build_id }, false) => {
            Some(format!("Im Spiel veröffentlicht. Build-ID: {build_id}."))
        }
        (Update::NotPublished, true) => Some("Steam did not publish this build.".to_owned()),
        (Update::NotPublished, false) => {
            Some("Steam hat dieses Build nicht veröffentlicht.".to_owned())
        }
    }
}

fn status_body(text: &str) -> Map<String, Value> {
    Map::from_iter([
        ("content".to_owned(), Value::from(text)),
        (
            "allowed_mentions".to_owned(),
            json!({"parse": [], "replied_user": false}),
        ),
    ])
}

pub(super) fn acknowledgement(event: &MessageEvent, text: &str) -> Map<String, Value> {
    let mut body = status_body(text);
    body.insert(
        "message_reference".to_owned(),
        super::direct_brain_message_reference(event),
    );
    body
}

fn origin_digest(content: &str) -> Vec<u8> {
    Sha256::digest(content.as_bytes()).to_vec()
}

async fn within_db_budget<T>(
    step: impl std::future::Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    tokio::time::timeout(DB_STEP_BUDGET, step)
        .await
        .map_err(|_| sqlx::Error::PoolTimedOut)?
}

pub(super) async fn enqueue(
    pool: &PgPool,
    event: &MessageEvent,
    reply_id: u64,
    english: bool,
) -> Result<(), sqlx::Error> {
    let (Some(guild_id), Ok(channel_id), Ok(message_id), Ok(author_id), Ok(reply_id)) = (
        event.guild_id.and_then(|id| i64::try_from(id).ok()),
        i64::try_from(event.channel_id),
        i64::try_from(event.message_id),
        i64::try_from(event.author_id),
        i64::try_from(reply_id),
    ) else {
        return Ok(());
    };
    let write = async {
        let mut tx = pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, author_id).await? {
            return tx.commit().await;
        }
        sqlx::query(
            "INSERT INTO bot.brain_build_receipt_followup \
               (guild_id,channel_id,original_message_id,author_id,reply_message_id,english,origin_sha256,expires_at) \
             SELECT $1,$2,$3,$4,$5,$6,$7, \
                    least(clock_timestamp()+interval '9 minutes',$8::timestamptz+interval '10 minutes') \
              WHERE $8::timestamptz+interval '10 minutes'>clock_timestamp() \
             ON CONFLICT (guild_id, channel_id, original_message_id) DO NOTHING",
        )
        .bind(guild_id)
        .bind(channel_id)
        .bind(message_id)
        .bind(author_id)
        .bind(reply_id)
        .bind(english)
        .bind(origin_digest(&event.content))
        .bind(event.message_created_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    };
    within_db_budget(write).await
}

async fn claim(pool: &PgPool) -> Result<Option<Receipt>, sqlx::Error> {
    sqlx::query_as(
        "WITH claimable AS ( \
             SELECT guild_id,channel_id,original_message_id \
               FROM bot.brain_build_receipt_followup \
              WHERE next_check_at<=clock_timestamp() AND expires_at>clock_timestamp() \
              ORDER BY next_check_at LIMIT 1 FOR UPDATE SKIP LOCKED \
         ) UPDATE bot.brain_build_receipt_followup r \
              SET next_check_at=clock_timestamp()+interval '20 seconds',attempt=r.attempt+1 \
             FROM claimable c \
            WHERE r.guild_id=c.guild_id AND r.channel_id=c.channel_id \
              AND r.original_message_id=c.original_message_id \
         RETURNING r.guild_id,r.channel_id,r.original_message_id,r.author_id,r.reply_message_id, \
                   r.english,r.origin_sha256,r.attempt",
    )
    .fetch_optional(pool)
    .await
}

async fn prune(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH expired AS ( \
             SELECT guild_id,channel_id,original_message_id \
               FROM bot.brain_build_receipt_followup \
              WHERE expires_at<=clock_timestamp() ORDER BY expires_at LIMIT 100 FOR UPDATE SKIP LOCKED \
         ) DELETE FROM bot.brain_build_receipt_followup r USING expired e \
            WHERE r.guild_id=e.guild_id AND r.channel_id=e.channel_id \
              AND r.original_message_id=e.original_message_id",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn discard(pool: &PgPool, r: &Receipt) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM bot.brain_build_receipt_followup \
          WHERE guild_id=$1 AND channel_id=$2 AND original_message_id=$3 AND attempt=$4",
    )
    .bind(r.guild_id)
    .bind(r.channel_id)
    .bind(r.original_message_id)
    .bind(r.attempt)
    .execute(pool)
    .await?;
    Ok(())
}

async fn still_claimed(pool: &PgPool, r: &Receipt) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bot.brain_build_receipt_followup \
          WHERE guild_id=$1 AND channel_id=$2 AND original_message_id=$3 AND attempt=$4 \
            AND clock_timestamp() < least(expires_at,next_check_at))",
    )
    .bind(r.guild_id)
    .bind(r.channel_id)
    .bind(r.original_message_id)
    .bind(r.attempt)
    .fetch_one(pool)
    .await
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cause {
    StillPending,
    BotIdentityUnknown,
    Discord(Option<u16>),
    Database(String),
    Privacy(String),
    Lookup(String),
    UnexpectedReply(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Next {
    Retry(Cause),
    Refused(u16),
    Discard,
}

fn reply_kind(reply: &ConversationReply) -> &'static str {
    match reply {
        ConversationReply::Answered { .. } => "answered",
        ConversationReply::BuildPublication { .. } => "build_publication",
        ConversationReply::Silent => "silent",
        ConversationReply::Delivered { .. } => "delivered",
        ConversationReply::Decided { .. } => "decided",
        ConversationReply::Judged { .. } => "judged",
        ConversationReply::Rejected => "rejected",
    }
}

#[async_trait::async_trait]
trait ReceiptPort: Send + Sync {
    async fn authorized(&self, receipt: &Receipt) -> Result<(), Next>;
    async fn status(&self, receipt: &Receipt) -> Result<Update, Next>;
    async fn current_claim(&self, receipt: &Receipt) -> Result<(), Next>;
    async fn edit_pending_acknowledgement(&self, receipt: &Receipt, text: &str)
        -> Result<(), Next>;
}

async fn advance(port: &impl ReceiptPort, receipt: &Receipt) -> Result<(), Next> {
    port.authorized(receipt).await?;
    let Some(text) = terminal_text(port.status(receipt).await?, receipt.english) else {
        return Err(Next::Retry(Cause::StillPending));
    };
    port.authorized(receipt).await?;
    port.current_claim(receipt).await?;
    port.edit_pending_acknowledgement(receipt, &text).await
}

struct DiscordReceiptPort<'a> {
    handler: &'a BrainHandler,
    pool: &'a PgPool,
    privacy: &'a dyn BrainPrivacyGate,
}

fn discord_failure(error: serenity::Error) -> Next {
    let status = match &error {
        serenity::Error::Http(error) => error.status_code().map(|code| code.as_u16()),
        _ => None,
    };
    match status {
        Some(refused @ (401 | 403 | 404)) => Next::Refused(refused),
        other => Next::Retry(Cause::Discord(other)),
    }
}

fn can_read_and_reply(member: &Member, permissions: Permissions) -> bool {
    !member
        .communication_disabled_until
        .is_some_and(|until| until > Timestamp::now())
        && permissions.contains(
            Permissions::VIEW_CHANNEL
                | Permissions::READ_MESSAGE_HISTORY
                | Permissions::SEND_MESSAGES,
        )
}

async fn before_disclosure(
    adapter: &DiscordAdapter,
    receipt: &Receipt,
    bot_id: UserId,
) -> Result<(), Next> {
    let guild_id = GuildId::new(receipt.guild_id as u64);
    let channel_id = ChannelId::new(receipt.channel_id as u64);
    let author_id = UserId::new(receipt.author_id as u64);
    let source_id = MessageId::new(receipt.original_message_id as u64);
    let reply_id = MessageId::new(receipt.reply_message_id as u64);
    let http = &adapter.http;
    let (guild, channel, author, bot, original, reply) = tokio::try_join!(
        http.get_guild(guild_id),
        http.get_channel(channel_id),
        http.get_member(guild_id, author_id),
        http.get_member(guild_id, bot_id),
        http.get_message(channel_id, source_id),
        http.get_message(channel_id, reply_id),
    )
    .map_err(discord_failure)?;

    let Channel::Guild(channel) = channel else {
        return Err(Next::Discard);
    };
    if guild.id != guild_id
        || channel.guild_id != guild_id
        || channel.id != channel_id
        || author.user.bot
        || author.user.id != author_id
        || bot.user.id != bot_id
        || !bot.user.bot
        || !can_read_and_reply(&author, guild.user_permissions_in(&channel, &author))
        || !can_read_and_reply(&bot, guild.user_permissions_in(&channel, &bot))
    {
        return Err(Next::Discard);
    }
    let everybody = RoleId::new(guild_id.get());
    let visible = brain_channel_is_public_for_everyone(
        &channel,
        everybody,
        guild.roles.get(&everybody).map(|role| role.permissions),
    );

    let explicit = [
        format!("<@{}>", bot_id.get()),
        format!("<@!{}>", bot_id.get()),
    ]
    .iter()
    .find_map(|prefix| original.content.trim_start().strip_prefix(prefix.as_str()))
    .map(str::trim)
    .is_some_and(|question| own_addressed_build_command(&original.content, bot_id.get(), question));
    if !visible
        || !explicit
        || original.id != source_id
        || original.channel_id != channel_id
        || original.guild_id.is_some_and(|id| id != guild_id)
        || original.author.id != author_id
        || original.author.bot
        || original.webhook_id.is_some()
        || !original.attachments.is_empty()
        || origin_digest(&original.content) != receipt.origin_sha256
        || reply.id != reply_id
        || reply.channel_id != channel_id
        || reply.guild_id.is_some_and(|id| id != guild_id)
        || reply.author.id != bot_id
        || !reply.author.bot
        || reply.webhook_id.is_some()
        || reply.content != pending_text(receipt.english)
        || !reply.components.is_empty()
        || !reply.embeds.is_empty()
        || !reply.attachments.is_empty()
        || !reply.message_reference.as_ref().is_some_and(|reference| {
            reference.message_id == Some(source_id)
                && reference.channel_id == channel_id
                && reference.guild_id.is_none_or(|id| id == guild_id)
        })
    {
        return Err(Next::Discard);
    }
    Ok(())
}

pub(super) fn status_request(
    guild_id: u64,
    channel_id: u64,
    user_id: u64,
    message_id: u64,
) -> dl_brain::DiscordConversationRequest {
    dl_brain::DiscordConversationRequest {
        guild_id: Some(guild_id),
        channel_id,
        user_id,
        task: DiscordConversation::BuildPublishStatus {
            origin: dl_brain::DiscordBuildPublishOrigin {
                message_id,
                channel_id,
                user_id,
                mode: dl_brain::DiscordBuildPublishMode::StatusOnly,
            },
        },
        images: Default::default(),
        message: None,
    }
}

#[async_trait::async_trait]
impl ReceiptPort for DiscordReceiptPort<'_> {
    async fn authorized(&self, receipt: &Receipt) -> Result<(), Next> {
        if !self.handler.build_publish_enabled {
            return Err(Next::Discard);
        }
        let bot_id = self
            .handler
            .adapter
            .bot_user_id_cell()
            .get()
            .copied()
            .filter(|id| *id != 0)
            .ok_or(Next::Retry(Cause::BotIdentityUnknown))?;
        before_disclosure(&self.handler.adapter, receipt, UserId::new(bot_id)).await?;
        let withheld =
            async { Ok::<_, sqlx::Error>(self.privacy.withheld(receipt.author_id as u64).await) };
        match within_db_budget(withheld).await {
            Ok(Ok(false)) => Ok(()),
            Ok(Ok(true)) => Err(Next::Discard),
            Ok(Err(error)) => Err(Next::Retry(Cause::Privacy(error))),
            Err(error) => Err(Next::Retry(Cause::Privacy(error.to_string()))),
        }
    }

    async fn status(&self, receipt: &Receipt) -> Result<Update, Next> {
        match self
            .handler
            .answerer
            .converse(&status_request(
                receipt.guild_id as u64,
                receipt.channel_id as u64,
                receipt.author_id as u64,
                receipt.original_message_id as u64,
            ))
            .await
        {
            Ok(ConversationReply::BuildPublication { update, .. }) => Ok(update),
            Ok(reply) => Err(Next::Retry(Cause::UnexpectedReply(reply_kind(&reply)))),
            Err(dl_brain::BrainError::Withheld) => Err(Next::Discard),
            Err(error) => Err(Next::Retry(Cause::Lookup(error.to_string()))),
        }
    }

    async fn current_claim(&self, receipt: &Receipt) -> Result<(), Next> {
        match within_db_budget(still_claimed(self.pool, receipt)).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(Next::Discard),
            Err(error) => Err(Next::Retry(Cause::Database(error.to_string()))),
        }
    }

    async fn edit_pending_acknowledgement(
        &self,
        receipt: &Receipt,
        text: &str,
    ) -> Result<(), Next> {
        self.handler
            .adapter
            .http
            .edit_message(
                ChannelId::new(receipt.channel_id as u64),
                MessageId::new(receipt.reply_message_id as u64),
                &status_body(text),
                Vec::new(),
            )
            .await
            .map(|_| ())
            .map_err(discord_failure)
    }
}

fn attempt_closes(receipt: &Receipt, attempted: Option<Result<(), Next>>) -> bool {
    let message_id = receipt.original_message_id;
    let attempt = receipt.attempt;
    match attempted {
        Some(Ok(()) | Err(Next::Discard)) => true,
        Some(Err(Next::Refused(status))) => {
            tracing::warn!(
                message_id,
                attempt,
                status,
                "Discord refused the Brain build acknowledgement, closing it"
            );
            true
        }
        Some(Err(Next::Retry(Cause::StillPending))) => {
            tracing::info!(message_id, attempt, "Brain build publication still pending");
            false
        }
        Some(Err(Next::Retry(cause))) => {
            tracing::warn!(
                message_id,
                attempt,
                ?cause,
                "Brain build acknowledgement attempt failed"
            );
            false
        }
        None => {
            tracing::warn!(
                message_id,
                attempt,
                "Brain build acknowledgement attempt exceeded its budget"
            );
            false
        }
    }
}

pub(crate) fn spawn(
    pool: PgPool,
    handler: Option<Arc<BrainHandler>>,
    privacy: Arc<dyn BrainPrivacyGate>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let active = handler
            .as_ref()
            .filter(|handler| handler.build_publish_enabled);
        let mut ticks =
            tokio::time::interval(Duration::from_secs(if active.is_some() { 2 } else { 60 }));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut cleanup = tokio::time::Instant::now();
        loop {
            ticks.tick().await;
            if tokio::time::Instant::now() >= cleanup {
                if let Err(error) = within_db_budget(prune(&pool)).await {
                    tracing::warn!(%error, "could not prune expired Brain build acknowledgements");
                }
                cleanup = tokio::time::Instant::now() + Duration::from_secs(60);
            }
            let Some(handler) = active else {
                continue;
            };
            let receipt = match within_db_budget(claim(&pool)).await {
                Ok(Some(row)) => row,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(%error, "could not claim Brain build acknowledgement");
                    continue;
                }
            };
            let port = DiscordReceiptPort {
                handler,
                pool: &pool,
                privacy: privacy.as_ref(),
            };
            let attempted = tokio::time::timeout(ATTEMPT_BUDGET, advance(&port, &receipt)).await;
            if attempt_closes(&receipt, attempted.ok()) {
                if let Err(error) = within_db_budget(discard(&pool, &receipt)).await {
                    tracing::warn!(
                        %error,
                        message_id = receipt.original_message_id,
                        "could not remove closed Brain build acknowledgement"
                    );
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroU64, sync::Mutex};

    #[test]
    fn every_final_build_state_follows_the_command_language() {
        for (update, german, english) in [
            (
                Update::Published {
                    build_id: NonZeroU64::new(7).expect("test setup"),
                },
                "Im Spiel veröffentlicht. Build-ID: 7.",
                "Published in-game. Build ID: 7.",
            ),
            (
                Update::NotPublished,
                "Steam hat dieses Build nicht veröffentlicht.",
                "Steam did not publish this build.",
            ),
        ] {
            assert_eq!(terminal_text(update, false).as_deref(), Some(german));
            assert_eq!(terminal_text(update, true).as_deref(), Some(english));
        }
    }

    type FakeState = (Update, bool, bool, Vec<(i64, String)>);

    struct Fake {
        state: Mutex<FakeState>,
    }

    #[async_trait::async_trait]
    impl ReceiptPort for Fake {
        async fn authorized(&self, _: &Receipt) -> Result<(), Next> {
            if self.state.lock().expect("test setup").1 {
                Ok(())
            } else {
                Err(Next::Discard)
            }
        }

        async fn status(&self, _: &Receipt) -> Result<Update, Next> {
            let mut s = self.state.lock().expect("test setup");
            let update = s.0;
            if s.2 {
                s.1 = false;
            }
            Ok(update)
        }

        async fn current_claim(&self, _: &Receipt) -> Result<(), Next> {
            if self.state.lock().expect("test setup").3.is_empty() {
                Ok(())
            } else {
                Err(Next::Discard)
            }
        }

        async fn edit_pending_acknowledgement(
            &self,
            receipt: &Receipt,
            text: &str,
        ) -> Result<(), Next> {
            self.state
                .lock()
                .expect("test setup")
                .3
                .push((receipt.reply_message_id, text.into()));
            Ok(())
        }
    }

    fn receipt() -> Receipt {
        Receipt {
            guild_id: 1,
            channel_id: 2,
            original_message_id: 3,
            author_id: 4,
            reply_message_id: 5,
            english: false,
            origin_sha256: vec![0; 32],
            attempt: 1,
        }
    }

    #[tokio::test]
    async fn delayed_build_success_edits_only_one_original_acknowledgement() {
        let fake = Fake {
            state: Mutex::new((Update::Pending, true, false, Vec::new())),
        };
        let row = receipt();
        assert_eq!(
            advance(&fake, &row).await,
            Err(Next::Retry(Cause::StillPending))
        );
        assert!(fake.state.lock().expect("test setup").3.is_empty());
        fake.state.lock().expect("test setup").0 = Update::Published {
            build_id: NonZeroU64::new(73).expect("test setup"),
        };
        assert_eq!(advance(&fake, &row).await, Ok(()));
        assert_eq!(advance(&fake, &row).await, Err(Next::Discard));
        assert_eq!(
            fake.state.lock().expect("test setup").3,
            vec![(5, "Im Spiel veröffentlicht. Build-ID: 73.".into())]
        );
    }

    #[tokio::test]
    async fn privilege_revoked_during_receipt_lookup_does_not_disclose_build_id() {
        let published = Update::Published {
            build_id: NonZeroU64::new(73).expect("test setup"),
        };
        let fake = Fake {
            state: Mutex::new((published, true, true, Vec::new())),
        };
        assert_eq!(advance(&fake, &receipt()).await, Err(Next::Discard));
        assert!(fake.state.lock().expect("test setup").3.is_empty());
    }
}
