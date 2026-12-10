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

#[derive(Debug, Clone, Copy, Default)]
pub struct BackfillSummary {
    pub channels: usize,
    pub pages: u64,
    pub archived: u64,
    pub metadata_inserted: u64,
    pub opted_out: u64,
    pub skipped_channels: usize,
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

async fn archived_threads(
    http: &Http,
    channel_id: ChannelId,
    private: bool,
) -> Result<Vec<GuildChannel>, FetchFailure> {
    let mut threads = Vec::new();
    let mut before: Option<String> = None;
    loop {
        let route = if private {
            Route::ChannelArchivedPrivateThreads { channel_id }
        } else {
            Route::ChannelArchivedPublicThreads { channel_id }
        };
        let mut params = vec![("limit", "100".to_owned())];
        if let Some(before) = &before {
            params.push(("before", before.clone()));
        }
        let page: ThreadsData = http
            .fire(Request::new(route, LightMethod::Get).params(Some(params)))
            .await
            .map_err(|err| classify(&err))?;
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
    let channels = http
        .get_channels(guild)
        .await
        .map_err(|err| MessageArchiveError::Discord(err.to_string()))?;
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
                Err(FetchFailure::Other(message)) => {
                    tracing::warn!(channel_id = channel.id.get(), private, error = %message, "Nachrichtenarchiv: archivierte Threads nicht lesbar");
                }
            }
        }
    }
    let active = http
        .get_guild_active_threads(guild)
        .await
        .map_err(|err| MessageArchiveError::Discord(err.to_string()))?;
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
    let mut attempt = 0;
    loop {
        attempt += 1;
        match http
            .get_messages(ChannelId::new(channel_id), target, Some(PAGE_SIZE))
            .await
        {
            Ok(messages) => return Ok(messages),
            Err(err) => match classify(&err) {
                FetchFailure::Other(message) if attempt < MAX_ATTEMPTS => {
                    tracing::warn!(channel_id, attempt, error = %message, "Nachrichtenarchiv: Seite wird erneut abgerufen");
                    tokio::time::sleep(RETRY_DELAY).await;
                }
                failure => return Err(failure),
            },
        }
    }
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
            tracing::warn!(channel_id, error = %message, "Nachrichtenarchiv: Kanal übersprungen");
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

pub fn spawn_backfill(
    pool: PgPool,
    http: Arc<Http>,
    keyring: Arc<ArchiveKeyring>,
    guild_id: u64,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        tokio::time::sleep(START_DELAY).await;
        tracing::info!(guild_id, "Nachrichtenarchiv: Nachholen gestartet");
        match run_backfill(&pool, &http, &keyring, guild_id).await {
            Ok(summary) => tracing::info!(
                guild_id,
                channels = summary.channels,
                pages = summary.pages,
                archived = summary.archived,
                metadata = summary.metadata_inserted,
                opted_out = summary.opted_out,
                skipped = summary.skipped_channels,
                "Nachrichtenarchiv: Nachholen abgeschlossen"
            ),
            Err(err) => tracing::error!(guild_id, %err, "Nachrichtenarchiv: Nachholen abgebrochen"),
        }
    })
}
