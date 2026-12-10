use std::collections::{BTreeSet, HashSet};

use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::cipher::{
    content_aad, ArchiveCipherError, ArchiveKeyring, ArchivedContent, SealedContent,
};
use crate::db::{discord_id_to_i64, i64_to_i32, ActivityDbError};

#[derive(Debug, thiserror::Error)]
pub enum MessageArchiveError {
    #[error(transparent)]
    Db(#[from] ActivityDbError),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
    #[error(transparent)]
    Cipher(#[from] ArchiveCipherError),
    #[error("Discord-Abruf fehlgeschlagen: {0}")]
    Discord(String),
}

pub type MessageArchiveResult<T> = Result<T, MessageArchiveError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveSource {
    Live,
    Backfill,
    Edit,
}

impl ArchiveSource {
    fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Backfill => "backfill",
            Self::Edit => "edit",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArchivedMessageInput {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
    pub content: ArchivedContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RevisionOutcome {
    Stored(i32),
    Created,
    Unchanged,
    OptedOut,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct BackfillMessage {
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub created_at: DateTime<Utc>,
    pub edited_at: Option<DateTime<Utc>>,
    pub content: String,
    pub attachments: Vec<dl_discord::MessageAttachment>,
    pub is_reply: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PageOutcome {
    pub archived: u64,
    pub metadata_inserted: u64,
    pub opted_out: u64,
}

async fn is_opted_out_tx(
    tx: &mut Transaction<'_, Postgres>,
    user_id: i64,
) -> Result<bool, sqlx::Error> {
    dl_central_db::lock_user_privacy_and_is_opted_out(tx, user_id).await
}

async fn insert_version_tx(
    tx: &mut Transaction<'_, Postgres>,
    keyring: &ArchiveKeyring,
    ids: (i64, i64),
    version: i32,
    kind: &str,
    recorded_at: DateTime<Utc>,
    content: &ArchivedContent,
) -> MessageArchiveResult<()> {
    let (guild_id, message_id) = ids;
    let sealed = keyring.seal(content, &content_aad(guild_id, message_id, version))?;
    sqlx::query(
        r#"
        INSERT INTO activity.message_archive_versions(
            guild_id, message_id, version, kind, recorded_at, key_id, nonce, ciphertext
        )
        VALUES($1, $2, $3, $4, $5, $6, $7, $8)
        "#,
    )
    .bind(guild_id)
    .bind(message_id)
    .bind(version)
    .bind(kind)
    .bind(recorded_at)
    .bind(&sealed.key_id)
    .bind(&sealed.nonce)
    .bind(&sealed.ciphertext)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn archive_message_tx(
    tx: &mut Transaction<'_, Postgres>,
    keyring: &ArchiveKeyring,
    input: &ArchivedMessageInput,
    source: ArchiveSource,
) -> MessageArchiveResult<bool> {
    let guild_id = discord_id_to_i64(input.guild_id, "message_archive.guild_id")?;
    let message_id = discord_id_to_i64(input.message_id, "message_archive.message_id")?;
    let channel_id = discord_id_to_i64(input.channel_id, "message_archive.channel_id")?;
    let user_id = discord_id_to_i64(input.user_id, "message_archive.user_id")?;
    let inserted = sqlx::query(
        r#"
        INSERT INTO activity.message_archive(
            guild_id, message_id, channel_id, user_id, created_at, source
        )
        VALUES($1, $2, $3, $4, $5, $6)
        ON CONFLICT (guild_id, message_id) DO NOTHING
        "#,
    )
    .bind(guild_id)
    .bind(message_id)
    .bind(channel_id)
    .bind(user_id)
    .bind(input.created_at)
    .bind(source.as_str())
    .execute(&mut **tx)
    .await?
    .rows_affected()
        > 0;
    if !inserted {
        return Ok(false);
    }
    let (kind, recorded_at) = match input.edited_at {
        Some(edited_at) => ("snapshot", edited_at),
        None => ("original", input.created_at),
    };
    insert_version_tx(
        tx,
        keyring,
        (guild_id, message_id),
        0,
        kind,
        recorded_at,
        &input.content,
    )
    .await?;
    Ok(true)
}

pub async fn record_live_message(
    pool: &PgPool,
    keyring: &ArchiveKeyring,
    event: &dl_discord::MessageEvent,
) -> MessageArchiveResult<bool> {
    let Some(guild_id) = event.guild_id else {
        return Ok(false);
    };
    let user_id = discord_id_to_i64(event.author_id, "message_archive.user_id")?;
    let mut tx = pool.begin().await?;
    if is_opted_out_tx(&mut tx, user_id).await? {
        tx.commit().await?;
        return Ok(false);
    }
    let input = ArchivedMessageInput {
        guild_id,
        channel_id: event.channel_id,
        message_id: event.message_id,
        user_id: event.author_id,
        created_at: event.message_created_at,
        edited_at: None,
        content: ArchivedContent::from_discord(&event.content, &event.attachments),
    };
    let inserted = archive_message_tx(&mut tx, keyring, &input, ArchiveSource::Live).await?;
    tx.commit().await?;
    Ok(inserted)
}

pub async fn load_version(
    pool: &PgPool,
    keyring: &ArchiveKeyring,
    guild_id: u64,
    message_id: u64,
    version: i32,
) -> MessageArchiveResult<Option<ArchivedContent>> {
    let guild_id = discord_id_to_i64(guild_id, "message_archive.guild_id")?;
    let message_id = discord_id_to_i64(message_id, "message_archive.message_id")?;
    let row = sqlx::query(
        r#"
        SELECT key_id, nonce, ciphertext
          FROM activity.message_archive_versions
         WHERE guild_id = $1 AND message_id = $2 AND version = $3
        "#,
    )
    .bind(guild_id)
    .bind(message_id)
    .bind(version)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let sealed = SealedContent {
        key_id: row.try_get("key_id")?,
        nonce: row.try_get("nonce")?,
        ciphertext: row.try_get("ciphertext")?,
    };
    Ok(Some(keyring.open(
        &sealed,
        &content_aad(guild_id, message_id, version),
    )?))
}

async fn latest_version_tx(
    tx: &mut Transaction<'_, Postgres>,
    keyring: &ArchiveKeyring,
    ids: (i64, i64),
) -> MessageArchiveResult<Option<(i32, ArchivedContent)>> {
    let (guild_id, message_id) = ids;
    let row = sqlx::query(
        r#"
        SELECT version, key_id, nonce, ciphertext
          FROM activity.message_archive_versions
         WHERE guild_id = $1 AND message_id = $2
         ORDER BY version DESC
         LIMIT 1
        "#,
    )
    .bind(guild_id)
    .bind(message_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let version: i32 = row.try_get("version")?;
    let sealed = SealedContent {
        key_id: row.try_get("key_id")?,
        nonce: row.try_get("nonce")?,
        ciphertext: row.try_get("ciphertext")?,
    };
    let content = keyring.open(&sealed, &content_aad(guild_id, message_id, version))?;
    Ok(Some((version, content)))
}

fn revised_content(
    current: &ArchivedContent,
    event: &dl_discord::MessageRevisionEvent,
) -> ArchivedContent {
    let content = event
        .content
        .clone()
        .unwrap_or_else(|| current.content.clone());
    let attachments = match &event.attachments {
        Some(attachments) => ArchivedContent::from_discord("", attachments).attachments,
        None => current.attachments.clone(),
    };
    ArchivedContent {
        content,
        attachments,
    }
}

async fn create_from_revision_tx(
    tx: &mut Transaction<'_, Postgres>,
    keyring: &ArchiveKeyring,
    event: &dl_discord::MessageRevisionEvent,
) -> MessageArchiveResult<RevisionOutcome> {
    let (Some(user_id), Some(created_at), Some(content)) =
        (event.author_id, event.created_at, event.content.as_deref())
    else {
        return Ok(RevisionOutcome::Unknown);
    };
    let input = ArchivedMessageInput {
        guild_id: event.guild_id,
        channel_id: event.channel_id,
        message_id: event.message_id,
        user_id,
        created_at,
        edited_at: Some(event.edited_at),
        content: ArchivedContent::from_discord(
            content,
            event.attachments.as_deref().unwrap_or_default(),
        ),
    };
    if archive_message_tx(tx, keyring, &input, ArchiveSource::Edit).await? {
        Ok(RevisionOutcome::Created)
    } else {
        Ok(RevisionOutcome::Unchanged)
    }
}

pub async fn record_revision(
    pool: &PgPool,
    keyring: &ArchiveKeyring,
    event: &dl_discord::MessageRevisionEvent,
) -> MessageArchiveResult<RevisionOutcome> {
    let guild_id = discord_id_to_i64(event.guild_id, "message_archive.guild_id")?;
    let message_id = discord_id_to_i64(event.message_id, "message_archive.message_id")?;
    let stored_author: Option<i64> = sqlx::query_scalar(
        "SELECT user_id FROM activity.message_archive WHERE guild_id = $1 AND message_id = $2",
    )
    .bind(guild_id)
    .bind(message_id)
    .fetch_optional(pool)
    .await?;
    let author = match (stored_author, event.author_id) {
        (Some(author), _) => author,
        (None, Some(author)) => discord_id_to_i64(author, "message_archive.user_id")?,
        (None, None) => return Ok(RevisionOutcome::Unknown),
    };
    let mut tx = pool.begin().await?;
    if is_opted_out_tx(&mut tx, author).await? {
        tx.commit().await?;
        return Ok(RevisionOutcome::OptedOut);
    }
    let locked: Option<i64> = sqlx::query_scalar(
        r#"
        SELECT user_id FROM activity.message_archive
         WHERE guild_id = $1 AND message_id = $2
         FOR UPDATE
        "#,
    )
    .bind(guild_id)
    .bind(message_id)
    .fetch_optional(&mut *tx)
    .await?;
    let outcome = match locked {
        None => create_from_revision_tx(&mut tx, keyring, event).await?,
        Some(_) => store_edit_tx(&mut tx, keyring, (guild_id, message_id), event).await?,
    };
    tx.commit().await?;
    Ok(outcome)
}

async fn store_edit_tx(
    tx: &mut Transaction<'_, Postgres>,
    keyring: &ArchiveKeyring,
    ids: (i64, i64),
    event: &dl_discord::MessageRevisionEvent,
) -> MessageArchiveResult<RevisionOutcome> {
    let Some((version, current)) = latest_version_tx(tx, keyring, ids).await? else {
        let Some(content) = event.content.as_deref() else {
            return Ok(RevisionOutcome::Unknown);
        };
        let first = ArchivedContent::from_discord(
            content,
            event.attachments.as_deref().unwrap_or_default(),
        );
        insert_version_tx(tx, keyring, ids, 0, "snapshot", event.edited_at, &first).await?;
        return Ok(RevisionOutcome::Stored(0));
    };
    let next = revised_content(&current, event);
    if next == current {
        return Ok(RevisionOutcome::Unchanged);
    }
    let next_version = version + 1;
    insert_version_tx(
        tx,
        keyring,
        ids,
        next_version,
        "edit",
        event.edited_at,
        &next,
    )
    .await?;
    Ok(RevisionOutcome::Stored(next_version))
}

pub async fn mark_deleted(
    pool: &PgPool,
    event: &dl_discord::MessageDeleteEvent,
) -> MessageArchiveResult<u64> {
    let guild_id = discord_id_to_i64(event.guild_id, "message_archive.guild_id")?;
    let message_ids = event
        .message_ids
        .iter()
        .map(|id| discord_id_to_i64(*id, "message_archive.message_id"))
        .collect::<Result<Vec<_>, _>>()?;
    let updated = sqlx::query(
        r#"
        UPDATE activity.message_archive
           SET deleted_at = $3
         WHERE guild_id = $1
           AND message_id = ANY($2)
           AND deleted_at IS NULL
        "#,
    )
    .bind(guild_id)
    .bind(&message_ids)
    .bind(event.deleted_at)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(updated)
}

async fn insert_metadata_tx(
    tx: &mut Transaction<'_, Postgres>,
    guild_id: i64,
    message: &BackfillMessage,
) -> MessageArchiveResult<bool> {
    let message_length = i64_to_i32(
        i64::try_from(message.content.chars().count()).unwrap_or(i64::MAX),
        "message_length",
    )?;
    let attachment_count = i64_to_i32(
        i64::try_from(message.attachments.len()).unwrap_or(i64::MAX),
        "attachment_count",
    )?;
    let inserted = sqlx::query(
        r#"
        INSERT INTO activity.message_metadata_events(
            user_id, guild_id, channel_id, message_id, occurred_at,
            message_length, has_attachment, attachment_count, is_reply
        )
        VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9)
        ON CONFLICT (guild_id, channel_id, message_id) DO NOTHING
        "#,
    )
    .bind(discord_id_to_i64(
        message.user_id,
        "message_metadata_events.user_id",
    )?)
    .bind(guild_id)
    .bind(discord_id_to_i64(
        message.channel_id,
        "message_metadata_events.channel_id",
    )?)
    .bind(discord_id_to_i64(
        message.message_id,
        "message_metadata_events.message_id",
    )?)
    .bind(message.created_at)
    .bind(message_length)
    .bind(attachment_count > 0)
    .bind(attachment_count)
    .bind(message.is_reply)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        > 0;
    Ok(inserted)
}

pub async fn store_backfill_page(
    pool: &PgPool,
    keyring: &ArchiveKeyring,
    guild_id: u64,
    messages: &[BackfillMessage],
) -> MessageArchiveResult<PageOutcome> {
    let guild = discord_id_to_i64(guild_id, "message_archive.guild_id")?;
    let authors = messages
        .iter()
        .map(|message| discord_id_to_i64(message.user_id, "message_archive.user_id"))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut tx = pool.begin().await?;
    let mut hidden = HashSet::new();
    for author in authors {
        if is_opted_out_tx(&mut tx, author).await? {
            hidden.insert(author);
        }
    }
    let mut outcome = PageOutcome::default();
    for message in messages {
        let author = discord_id_to_i64(message.user_id, "message_archive.user_id")?;
        if hidden.contains(&author) {
            outcome.opted_out += 1;
            continue;
        }
        if insert_metadata_tx(&mut tx, guild, message).await? {
            outcome.metadata_inserted += 1;
        }
        let input = ArchivedMessageInput {
            guild_id,
            channel_id: message.channel_id,
            message_id: message.message_id,
            user_id: message.user_id,
            created_at: message.created_at,
            edited_at: message.edited_at,
            content: ArchivedContent::from_discord(&message.content, &message.attachments),
        };
        if archive_message_tx(&mut tx, keyring, &input, ArchiveSource::Backfill).await? {
            outcome.archived += 1;
        }
    }
    tx.commit().await?;
    Ok(outcome)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelProgress {
    pub channel_id: u64,
    pub before_message_id: Option<u64>,
    pub newest_message_id: Option<u64>,
    pub completed: bool,
}

pub async fn register_channel(
    pool: &PgPool,
    guild_id: u64,
    channel_id: u64,
    parent_id: Option<u64>,
) -> MessageArchiveResult<()> {
    let parent_id = parent_id
        .map(|id| discord_id_to_i64(id, "message_archive_backfill.parent_id"))
        .transpose()?;
    sqlx::query(
        r#"
        INSERT INTO activity.message_archive_backfill(channel_id, guild_id, parent_id)
        VALUES($1, $2, $3)
        ON CONFLICT (channel_id) DO NOTHING
        "#,
    )
    .bind(discord_id_to_i64(
        channel_id,
        "message_archive_backfill.channel_id",
    )?)
    .bind(discord_id_to_i64(
        guild_id,
        "message_archive_backfill.guild_id",
    )?)
    .bind(parent_id)
    .execute(pool)
    .await?;
    Ok(())
}

fn positive_id(value: Option<i64>) -> Option<u64> {
    value.and_then(|id| u64::try_from(id).ok())
}

pub async fn channel_progress(
    pool: &PgPool,
    guild_id: u64,
) -> MessageArchiveResult<Vec<ChannelProgress>> {
    let rows = sqlx::query(
        r#"
        SELECT channel_id, before_message_id, newest_message_id, completed_at IS NOT NULL AS completed
          FROM activity.message_archive_backfill
         WHERE guild_id = $1
         ORDER BY channel_id
        "#,
    )
    .bind(discord_id_to_i64(
        guild_id,
        "message_archive_backfill.guild_id",
    )?)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            let channel_id: i64 = row.try_get("channel_id")?;
            Ok(ChannelProgress {
                channel_id: positive_id(Some(channel_id)).unwrap_or_default(),
                before_message_id: positive_id(row.try_get("before_message_id")?),
                newest_message_id: positive_id(row.try_get("newest_message_id")?),
                completed: row.try_get("completed")?,
            })
        })
        .collect()
}

pub async fn record_backward_page(
    pool: &PgPool,
    channel_id: u64,
    oldest: Option<u64>,
    newest: Option<u64>,
    count: u64,
    done: bool,
) -> MessageArchiveResult<()> {
    sqlx::query(
        r#"
        UPDATE activity.message_archive_backfill
           SET before_message_id = COALESCE($2, before_message_id),
               newest_message_id = COALESCE(newest_message_id, $3),
               messages_seen = messages_seen + $4,
               completed_at = CASE WHEN $5 THEN now() ELSE completed_at END,
               last_error = NULL,
               updated_at = now()
         WHERE channel_id = $1
        "#,
    )
    .bind(discord_id_to_i64(
        channel_id,
        "message_archive_backfill.channel_id",
    )?)
    .bind(
        oldest
            .map(|id| discord_id_to_i64(id, "message_archive_backfill.before_message_id"))
            .transpose()?,
    )
    .bind(
        newest
            .map(|id| discord_id_to_i64(id, "message_archive_backfill.newest_message_id"))
            .transpose()?,
    )
    .bind(i64::try_from(count).unwrap_or(i64::MAX))
    .bind(done)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_forward_page(
    pool: &PgPool,
    channel_id: u64,
    newest: u64,
    count: u64,
) -> MessageArchiveResult<()> {
    sqlx::query(
        r#"
        UPDATE activity.message_archive_backfill
           SET newest_message_id = GREATEST(COALESCE(newest_message_id, 0), $2),
               messages_seen = messages_seen + $3,
               last_error = NULL,
               updated_at = now()
         WHERE channel_id = $1
        "#,
    )
    .bind(discord_id_to_i64(
        channel_id,
        "message_archive_backfill.channel_id",
    )?)
    .bind(discord_id_to_i64(
        newest,
        "message_archive_backfill.newest_message_id",
    )?)
    .bind(i64::try_from(count).unwrap_or(i64::MAX))
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn record_channel_error(
    pool: &PgPool,
    channel_id: u64,
    error: &str,
    complete: bool,
) -> MessageArchiveResult<()> {
    sqlx::query(
        r#"
        UPDATE activity.message_archive_backfill
           SET last_error = $2,
               completed_at = CASE WHEN $3 THEN COALESCE(completed_at, now()) ELSE completed_at END,
               updated_at = now()
         WHERE channel_id = $1
        "#,
    )
    .bind(discord_id_to_i64(
        channel_id,
        "message_archive_backfill.channel_id",
    )?)
    .bind(error)
    .bind(complete)
    .execute(pool)
    .await?;
    Ok(())
}
