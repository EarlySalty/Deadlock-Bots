use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serenity::all::{ChannelId, ChannelType, GuildChannel, GuildId, Message, ThreadsData};
use serenity::http::{Http, HttpError, LightMethod, MessagePagination, Request, Route};
use sqlx::PgPool;

use super::cipher::ArchiveKeyring;
use super::store::{
    channel_progress, record_backward_page, record_channel_error, record_forward_page,
    register_channel, store_backfill_page, BackfillMessage, ChannelProgress, MessageArchiveError,
    MessageArchiveResult, PageOutcome,
};

const PAGE_SIZE: u8 = 100;
const PAGE_PAUSE: Duration = Duration::from_millis(250);
const START_DELAY: Duration = Duration::from_secs(90);
const RETRY_DELAY: Duration = Duration::from_secs(30);
const MAX_ATTEMPTS: u32 = 5;
const RUN_RETRY_DELAY: Duration = Duration::from_secs(5 * 60);
const MAX_RUN_RETRY_DELAY: Duration = Duration::from_secs(60 * 60);
const MAX_RUNS: u32 = 12;

#[derive(Debug, Clone, Copy, Default)]
pub struct BackfillSummary {
    pub channels: usize,
    pub pages: u64,
    pub archived: u64,
    pub metadata_inserted: u64,
    pub opted_out: u64,
    pub skipped_channels: usize,
    pub transient_failures: usize,
}

impl BackfillSummary {
    fn add(&mut self, outcome: PageOutcome) {
        self.pages += 1;
        self.archived += outcome.archived;
        self.metadata_inserted += outcome.metadata_inserted;
        self.opted_out += outcome.opted_out;
    }
}

enum FetchFailure {
    Forbidden,
    Gone,
    Other(String),
}

fn classify(err: &serenity::Error) -> FetchFailure {
    if let serenity::Error::Http(HttpError::UnsuccessfulRequest(response)) = err {
        match response.status_code.as_u16() {
            403 => return FetchFailure::Forbidden,
            404 => return FetchFailure::Gone,
            _ => {}
        }
    }
    FetchFailure::Other(err.to_string())
}

fn discord_error(label: &str, failure: FetchFailure) -> MessageArchiveError {
    let reason = match failure {
        FetchFailure::Forbidden => "forbidden".to_owned(),
        FetchFailure::Gone => "not_found".to_owned(),
        FetchFailure::Other(message) => message,
    };
    MessageArchiveError::Discord(format!("{label}: {reason}"))
}

async fn with_retry<T, F, Fut>(
    label: &'static str,
    channel_id: u64,
    call: F,
) -> Result<T, FetchFailure>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T, serenity::Error>>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        match call().await {
            Ok(value) => return Ok(value),
            Err(err) => match classify(&err) {
                FetchFailure::Other(message) if attempt < MAX_ATTEMPTS => {
                    tracing::warn!(label, channel_id, attempt, error = %message, "Nachrichtenarchiv: Discord-Abruf wird wiederholt");
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                failure => return Err(failure),
            },
        }
    }
}

fn readable_messages(kind: ChannelType) -> bool {
    matches!(
        kind,
        ChannelType::Text
            | ChannelType::News
            | ChannelType::Voice
            | ChannelType::Stage
            | ChannelType::PublicThread
            | ChannelType::PrivateThread
            | ChannelType::NewsThread
    )
}

fn holds_threads(kind: ChannelType) -> bool {
    matches!(
        kind,
        ChannelType::Text | ChannelType::News | ChannelType::Forum
    ) || u8::from(kind) == 16
}

pub fn backfill_message(message: &Message) -> Option<BackfillMessage> {
    if !dl_discord::gateway::is_user_message(message) {
        return None;
    }
    Some(BackfillMessage {
        channel_id: message.channel_id.get(),
        message_id: message.id.get(),
        user_id: message.author.id.get(),
        created_at: dl_discord::gateway::timestamp_utc(message.timestamp)?,
        edited_at: message
            .edited_timestamp
            .and_then(dl_discord::gateway::timestamp_utc),
        content: message.content.clone(),
        attachments: dl_discord::gateway::message_attachments(&message.attachments),
        is_reply: message.message_reference.is_some(),
    })
}

fn archived_thread_request(
    channel_id: ChannelId,
    private: bool,
    before: Option<&str>,
) -> Request<'static> {
    let route = if private {
        Route::ChannelArchivedPrivateThreads { channel_id }
    } else {
        Route::ChannelArchivedPublicThreads { channel_id }
    };
    let mut params = vec![("limit", "100".to_owned())];
    if let Some(before) = before {
        params.push(("before", before.to_owned()));
    }
    Request::new(route, LightMethod::Get).params(Some(params))
}

async fn archived_threads(
    http: &Http,
    channel_id: ChannelId,
    private: bool,
) -> Result<Vec<GuildChannel>, FetchFailure> {
    let mut threads = Vec::new();
    let mut before: Option<String> = None;
    loop {
        let page: ThreadsData = with_retry("archived_threads", channel_id.get(), || {
            http.fire(archived_thread_request(
                channel_id,
                private,
                before.as_deref(),
            ))
        })
        .await?;
        let cursor = page
            .threads
            .last()
            .and_then(|thread| thread.thread_metadata)
            .and_then(|metadata| metadata.archive_timestamp)
            .map(|timestamp| timestamp.to_string());
        let more = page.has_more;
        threads.extend(page.threads);
        match cursor {
            Some(cursor) if more => before = Some(cursor),
            _ => return Ok(threads),
        }
        tokio::time::sleep(PAGE_PAUSE).await;
    }
}

async fn discover(pool: &PgPool, http: &Http, guild_id: u64) -> MessageArchiveResult<usize> {
    let guild = GuildId::new(guild_id);
    let channels = with_retry("channels", 0, || http.get_channels(guild))
        .await
        .map_err(|failure| discord_error("channels", failure))?;
    let mut registered = 0;
    for channel in &channels {
        if readable_messages(channel.kind) {
            register_channel(pool, guild_id, channel.id.get(), None).await?;
            registered += 1;
        }
        if !holds_threads(channel.kind) {
            continue;
        }
        for private in [false, true] {
            if private && channel.kind != ChannelType::Text {
                continue;
            }
            match archived_threads(http, channel.id, private).await {
                Ok(threads) => {
                    for thread in threads {
                        register_channel(pool, guild_id, thread.id.get(), Some(channel.id.get()))
                            .await?;
                        registered += 1;
                    }
                }
                Err(FetchFailure::Forbidden | FetchFailure::Gone) => {}
                Err(failure) => return Err(discord_error("archived_threads", failure)),
            }
        }
    }
    let active = with_retry("active_threads", 0, || http.get_guild_active_threads(guild))
        .await
        .map_err(|failure| discord_error("active_threads", failure))?;
    for thread in active.threads {
        register_channel(
            pool,
            guild_id,
            thread.id.get(),
            thread.parent_id.map(|id| id.get()),
        )
        .await?;
        registered += 1;
    }
    Ok(registered)
}

async fn fetch_page(
    http: &Http,
    channel_id: u64,
    target: Option<MessagePagination>,
) -> Result<Vec<Message>, FetchFailure> {
    with_retry("messages", channel_id, || {
        http.get_messages(ChannelId::new(channel_id), target, Some(PAGE_SIZE))
    })
    .await
}

async fn store_page(
    pool: &PgPool,
    keyring: &ArchiveKeyring,
    guild_id: u64,
    page: &[Message],
    summary: &mut BackfillSummary,
) -> MessageArchiveResult<()> {
    let messages: Vec<BackfillMessage> = page.iter().filter_map(backfill_message).collect();
    let outcome = store_backfill_page(pool, keyring, guild_id, &messages).await?;
    summary.add(outcome);
    Ok(())
}

async fn note_failure(
    pool: &PgPool,
    channel_id: u64,
    failure: FetchFailure,
    summary: &mut BackfillSummary,
) -> MessageArchiveResult<()> {
    summary.skipped_channels += 1;
    match failure {
        FetchFailure::Forbidden => record_channel_error(pool, channel_id, "forbidden", false).await,
        FetchFailure::Gone => record_channel_error(pool, channel_id, "unknown_channel", true).await,
        FetchFailure::Other(message) => {
            summary.transient_failures += 1;
            tracing::warn!(channel_id, error = %message, "Nachrichtenarchiv: Kanal vorerst übersprungen");
            record_channel_error(pool, channel_id, "fetch_failed", false).await
        }
    }
}

async fn backward(
    pool: &PgPool,
    http: &Http,
    keyring: &ArchiveKeyring,
    guild_id: u64,
    progress: ChannelProgress,
    summary: &mut BackfillSummary,
) -> MessageArchiveResult<()> {
    let channel_id = progress.channel_id;
    let mut before = progress.before_message_id;
    loop {
        let target = before.map(|id| MessagePagination::Before(id.into()));
        let page = match fetch_page(http, channel_id, target).await {
            Ok(page) => page,
            Err(failure) => return note_failure(pool, channel_id, failure, summary).await,
        };
        store_page(pool, keyring, guild_id, &page, summary).await?;
        let oldest = page.iter().map(|message| message.id.get()).min();
        let newest = page.iter().map(|message| message.id.get()).max();
        let done = page.len() < usize::from(PAGE_SIZE);
        record_backward_page(pool, channel_id, oldest, newest, page.len() as u64, done).await?;
        if done {
            return Ok(());
        }
        before = oldest;
        tokio::time::sleep(PAGE_PAUSE).await;
    }
}

async fn forward(
    pool: &PgPool,
    http: &Http,
    keyring: &ArchiveKeyring,
    guild_id: u64,
    progress: ChannelProgress,
    summary: &mut BackfillSummary,
) -> MessageArchiveResult<()> {
    let channel_id = progress.channel_id;
    let mut after = progress.newest_message_id.unwrap_or(0);
    loop {
        let target = Some(MessagePagination::After(after.max(1).into()));
        let page = match fetch_page(http, channel_id, target).await {
            Ok(page) => page,
            Err(failure) => return note_failure(pool, channel_id, failure, summary).await,
        };
        let Some(newest) = page.iter().map(|message| message.id.get()).max() else {
            return Ok(());
        };
        store_page(pool, keyring, guild_id, &page, summary).await?;
        record_forward_page(pool, channel_id, newest, page.len() as u64).await?;
        if page.len() < usize::from(PAGE_SIZE) {
            return Ok(());
        }
        after = newest;
        tokio::time::sleep(PAGE_PAUSE).await;
    }
}

pub async fn run_backfill(
    pool: &PgPool,
    http: &Http,
    keyring: &ArchiveKeyring,
    guild_id: u64,
) -> MessageArchiveResult<BackfillSummary> {
    let mut summary = BackfillSummary {
        channels: discover(pool, http, guild_id).await?,
        ..BackfillSummary::default()
    };
    for progress in channel_progress(pool, guild_id).await? {
        if !progress.completed {
            backward(pool, http, keyring, guild_id, progress, &mut summary).await?;
        }
    }
    for progress in channel_progress(pool, guild_id).await? {
        if progress.completed {
            forward(pool, http, keyring, guild_id, progress, &mut summary).await?;
        }
    }
    Ok(summary)
}

fn run_retry_delay(run: u32) -> Duration {
    RUN_RETRY_DELAY.saturating_mul(run).min(MAX_RUN_RETRY_DELAY)
}

async fn backfill_until_settled(
    pool: &PgPool,
    http: &Http,
    keyring: &ArchiveKeyring,
    guild_id: u64,
) {
    for run in 1..=MAX_RUNS {
        tracing::info!(guild_id, run, "Nachrichtenarchiv: Nachholen gestartet");
        match run_backfill(pool, http, keyring, guild_id).await {
            Ok(summary) => {
                tracing::info!(
                    guild_id,
                    run,
                    channels = summary.channels,
                    pages = summary.pages,
                    archived = summary.archived,
                    metadata = summary.metadata_inserted,
                    opted_out = summary.opted_out,
                    skipped = summary.skipped_channels,
                    transient = summary.transient_failures,
                    "Nachrichtenarchiv: Nachhollauf beendet"
                );
                if summary.transient_failures == 0 {
                    return;
                }
            }
            Err(err) => {
                tracing::warn!(guild_id, run, %err, "Nachrichtenarchiv: Nachhollauf abgebrochen");
            }
        }
        if run < MAX_RUNS {
            tokio::time::sleep(run_retry_delay(run)).await;
        }
    }
    tracing::error!(
        guild_id,
        runs = MAX_RUNS,
        "Nachrichtenarchiv: Nachholen nach allen Versuchen unvollständig, nächster Versuch beim nächsten Start"
    );
}

pub fn spawn_backfill(
    pool: PgPool,
    http: Arc<Http>,
    keyring: Arc<ArchiveKeyring>,
    guild_id: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::time::sleep(START_DELAY).await;
        backfill_until_settled(&pool, &http, &keyring, guild_id).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_retry_delay_grows_and_is_capped() {
        assert_eq!(run_retry_delay(1), Duration::from_secs(300));
        assert_eq!(run_retry_delay(3), Duration::from_secs(900));
        assert_eq!(run_retry_delay(MAX_RUNS), MAX_RUN_RETRY_DELAY);
    }
}
