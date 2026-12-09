use super::{audit, cas_miss, page};
use crate::model::{Clip, ClipState, MediaFacts, NewClip, Page, PoolFilter, SubjectKind};
use crate::{privacy, Error, Result, PAGE_SIZE};
use sqlx::PgPool;

const COLUMNS: &str = "id, guild_id, source_kind, source_url, external_id, creator_discord_id,
    broadcaster_id, credit_name, profile_url, consent_id, state, width, height, duration_ms,
    media_path, note, tags, submitted_at, media_delete_after, revision";

pub const MIN_SHORT_EDGE: i32 = 720;

pub fn meets_minimum(facts: &MediaFacts) -> bool {
    facts.width.min(facts.height) >= MIN_SHORT_EDGE && facts.duration_ms > 0
}

pub async fn insert(pool: &PgPool, clip: &NewClip) -> Result<i64> {
    let mut subjects = Vec::new();
    if let Some(id) = clip.creator_discord_id {
        subjects.push((SubjectKind::Discord, id.to_string()));
    }
    if let Some(id) = &clip.broadcaster_id {
        subjects.push((SubjectKind::Twitch, id.clone()));
    }
    let mut tx = pool.begin().await?;
    if privacy::import_blocked(&mut tx, &subjects).await? {
        return Err(Error::ImportBlocked);
    }
    let inserted: std::result::Result<Option<i64>, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO clip_studio.clips (guild_id, source_kind, source_url, external_id,
             creator_discord_id, broadcaster_id, credit_name, profile_url, consent_id, state)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, c.id, 'processing'
           FROM clip_studio.consents c
          WHERE c.id = $9 AND c.revoked_at IS NULL
            AND ((c.subject_kind = 'discord' AND c.subject_id = $5::text)
              OR (c.subject_kind = 'twitch' AND c.subject_id = $6))
         RETURNING id",
    )
    .bind(clip.guild_id)
    .bind(clip.source_kind.as_str())
    .bind(&clip.source_url)
    .bind(&clip.external_id)
    .bind(clip.creator_discord_id)
    .bind(&clip.broadcaster_id)
    .bind(&clip.credit_name)
    .bind(&clip.profile_url)
    .bind(clip.consent_id)
    .fetch_optional(&mut *tx)
    .await;
    let id = match inserted {
        Ok(Some(id)) => id,
        Ok(None) => return Err(Error::NoConsent),
        Err(sqlx::Error::Database(db)) if db.code().as_deref() == Some("23505") => {
            return Err(Error::Duplicate)
        }
        Err(err) => return Err(err.into()),
    };
    tx.commit().await?;
    Ok(id)
}

pub async fn set_media(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    facts: &MediaFacts,
    state: ClipState,
) -> Result<Clip> {
    if !matches!(state, ClipState::Ready | ClipState::Quarantine) {
        return Err(Error::Invalid("scan result must be ready or quarantine"));
    }
    if !meets_minimum(facts) {
        return Err(Error::Invalid("clip below 720p"));
    }
    let sql = format!(
        "UPDATE clip_studio.clips SET width = $3, height = $4, duration_ms = $5, sha256 = $6,
             media_path = $7, state = $8, revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'processing'
          RETURNING {COLUMNS}"
    );
    let row = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(facts.width)
        .bind(facts.height)
        .bind(facts.duration_ms)
        .bind(facts.sha256.as_slice())
        .bind(&facts.media_path)
        .bind(state.as_str())
        .fetch_optional(pool)
        .await?;
    match row {
        Some(clip) => Ok(clip),
        None => Err(cas_miss(pool, "clips", id).await?),
    }
}

pub async fn moderate(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    state: ClipState,
    actor_id: i64,
) -> Result<Clip> {
    if !matches!(state, ClipState::Ready | ClipState::Blocked) {
        return Err(Error::Invalid("moderation sets ready or blocked"));
    }
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.clips SET state = $3, revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state IN ('ready', 'blocked', 'quarantine')
          RETURNING {COLUMNS}"
    );
    let row: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(state.as_str())
        .fetch_optional(&mut *tx)
        .await?;
    let Some(clip) = row else {
        return Err(cas_miss(&mut *tx, "clips", id).await?);
    };
    audit::record(
        &mut *tx,
        Some(actor_id),
        "clip_moderated",
        &format!("clip:{id}"),
        &serde_json::json!({ "state": state.as_str() }),
    )
    .await?;
    tx.commit().await?;
    Ok(clip)
}

pub async fn update_notes(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    note: Option<&str>,
    tags: &[String],
) -> Result<Clip> {
    let sql = format!(
        "UPDATE clip_studio.clips SET note = $3, tags = $4, revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state <> 'erased'
          RETURNING {COLUMNS}"
    );
    let row = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(note)
        .bind(tags)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(clip) => Ok(clip),
        None => Err(cas_miss(pool, "clips", id).await?),
    }
}

pub async fn withdraw(pool: &PgPool, id: i64, creator_discord_id: i64) -> Result<Clip> {
    let sql = format!(
        "UPDATE clip_studio.clips SET state = 'withdrawn', revision = revision + 1
          WHERE id = $1 AND creator_discord_id = $2
            AND state IN ('processing', 'quarantine', 'ready', 'blocked')
          RETURNING {COLUMNS}"
    );
    sqlx::query_as(&sql)
        .bind(id)
        .bind(creator_discord_id)
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)
}

pub async fn get(pool: &PgPool, id: i64) -> Result<Clip> {
    let sql = format!("SELECT {COLUMNS} FROM clip_studio.clips WHERE id = $1");
    sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)
}

pub async fn list_pool(pool: &PgPool, guild_id: i64, filter: &PoolFilter) -> Result<Page<Clip>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.clips
          WHERE guild_id = $1 AND state <> 'erased'
            AND ($2::text IS NULL OR state = $2)
            AND ($3::text IS NULL OR source_kind = $3)
            AND ($4::bigint IS NULL OR id < $4)
          ORDER BY id DESC LIMIT $5"
    );
    let rows = sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(filter.state.map(ClipState::as_str))
        .bind(filter.source_kind.map(|kind| kind.as_str()))
        .bind(filter.before_id)
        .bind(PAGE_SIZE + 1)
        .fetch_all(pool)
        .await?;
    Ok(page(rows, |clip: &Clip| clip.id))
}

pub async fn list_by_creator(
    pool: &PgPool,
    creator_discord_id: i64,
    before_id: Option<i64>,
) -> Result<Page<Clip>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.clips
          WHERE creator_discord_id = $1 AND ($2::bigint IS NULL OR id < $2)
          ORDER BY id DESC LIMIT $3"
    );
    let rows = sqlx::query_as(&sql)
        .bind(creator_discord_id)
        .bind(before_id)
        .bind(PAGE_SIZE + 1)
        .fetch_all(pool)
        .await?;
    Ok(page(rows, |clip: &Clip| clip.id))
}

pub async fn reject_processing(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    reason: &str,
) -> Result<Clip> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.clips SET state = 'blocked', media_delete_after = now(),
             revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'processing'
          RETURNING {COLUMNS}"
    );
    let row: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(clip) = row else {
        return Err(cas_miss(&mut *tx, "clips", id).await?);
    };
    audit::record(
        &mut *tx,
        None,
        "clip_rejected",
        &format!("clip:{id}"),
        &serde_json::json!({ "reason": reason }),
    )
    .await?;
    tx.commit().await?;
    Ok(clip)
}

pub async fn processing_ids(pool: &PgPool) -> Result<Vec<(i64, String)>> {
    Ok(sqlx::query_as(
        "SELECT id, source_kind FROM clip_studio.clips WHERE state = 'processing' ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}
