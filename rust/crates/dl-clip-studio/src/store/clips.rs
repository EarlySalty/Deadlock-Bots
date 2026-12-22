use super::{audit, cas_miss, outbox, page};
use crate::model::{
    outbox_kind, BroadcasterClip, BroadcasterPage, Clip, ClipCursor, ClipState, ClipUsage,
    MediaFacts, NewClip, Page, PoolCounts, PoolFilter, Rejection, SubjectKind,
};
use crate::{privacy, Error, Result, PAGE_SIZE};
use sqlx::PgPool;
use std::collections::HashMap;

const COLUMNS: &str = "id, guild_id, source_kind, source_url, external_id, creator_discord_id,
    broadcaster_id, title, credit_name, credit_hidden, profile_url, consent_id, state, width, height,
    duration_ms, media_path, note, tags, submitted_at, media_delete_after, revision";

pub const MIN_SHORT_EDGE: i32 = 720;

pub fn meets_minimum(facts: &MediaFacts) -> bool {
    facts.width.min(facts.height) >= MIN_SHORT_EDGE && facts.duration_ms > 0
}

pub async fn insert(pool: &PgPool, clip: &NewClip) -> Result<i64> {
    insert_with(pool, clip, |_| async { Ok(()) }).await
}

pub async fn insert_with<F, Fut>(pool: &PgPool, clip: &NewClip, stage: F) -> Result<i64>
where
    F: FnOnce(i64) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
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
             creator_discord_id, broadcaster_id, credit_name, profile_url, consent_id, state,
             source_created_at, credit_hidden)
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, c.id, 'processing', $10, $11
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
    .bind(clip.source_created_at)
    .bind(clip.credit_hidden)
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
    stage(id).await?;
    outbox::enqueue_now(&mut *tx, outbox_kind::MEDIA_PROCESS, id).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn set_title(pool: &PgPool, id: i64, title: &str) -> Result<()> {
    sqlx::query("UPDATE clip_studio.clips SET title = $2 WHERE id = $1 AND state = 'processing'")
        .bind(id)
        .bind(title)
        .execute(pool)
        .await?;
    Ok(())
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
    let mut tx = pool.begin().await?;
    let row: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(facts.width)
        .bind(facts.height)
        .bind(facts.duration_ms)
        .bind(facts.sha256.as_slice())
        .bind(&facts.media_path)
        .bind(state.as_str())
        .fetch_optional(&mut *tx)
        .await?;
    let Some(clip) = row else {
        return Err(cas_miss(&mut *tx, "clips", id).await?);
    };
    outbox::enqueue_now(&mut *tx, outbox_kind::TEAM_NOTIFY, id).await?;
    tx.commit().await?;
    Ok(clip)
}

#[derive(Debug, Clone, Copy)]
pub enum Decision<'a> {
    Approve,
    Reject(&'a str),
}

impl Decision<'_> {
    fn record(self) -> Result<(ClipState, serde_json::Value)> {
        match self {
            Self::Approve => {
                let state = ClipState::Ready;
                Ok((state, serde_json::json!({ "state": state.as_str() })))
            }
            Self::Reject(reason) => {
                let reason = reason.trim();
                if reason.is_empty() {
                    return Err(Error::Invalid("a rejection needs a reason"));
                }
                let state = ClipState::Blocked;
                Ok((
                    state,
                    serde_json::json!({ "state": state.as_str(), "reason": reason }),
                ))
            }
        }
    }
}

pub async fn moderate(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    decision: Decision<'_>,
    actor_id: i64,
) -> Result<Clip> {
    let (state, detail) = decision.record()?;
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.clips SET state = $3, revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state IN ('ready', 'blocked', 'quarantine')
            AND ($3 <> 'ready' OR media_path IS NOT NULL)
          RETURNING {COLUMNS}"
    );
    let row: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(state.as_str())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| match err {
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23505") => Error::Duplicate,
            other => other.into(),
        })?;
    let Some(clip) = row else {
        return Err(cas_miss(&mut *tx, "clips", id).await?);
    };
    audit::record(
        &mut *tx,
        Some(actor_id),
        "clip_moderated",
        &format!("clip:{id}"),
        &detail,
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

pub async fn withdraw_by_broadcaster(pool: &PgPool, id: i64, broadcaster_id: &str) -> Result<Clip> {
    let sql = format!(
        "UPDATE clip_studio.clips SET state = 'withdrawn', revision = revision + 1
          WHERE id = $1 AND broadcaster_id = $2
            AND state IN ('processing', 'quarantine', 'ready', 'blocked')
          RETURNING {COLUMNS}"
    );
    let updated: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(broadcaster_id)
        .fetch_optional(pool)
        .await?;
    if let Some(clip) = updated {
        return Ok(clip);
    }
    let sql =
        format!("SELECT {COLUMNS} FROM clip_studio.clips WHERE id = $1 AND broadcaster_id = $2");
    let current: Option<Clip> = sqlx::query_as(&sql)
        .bind(id)
        .bind(broadcaster_id)
        .fetch_optional(pool)
        .await?;
    match current {
        None => Err(Error::NotFound),
        Some(clip) if clip.state == ClipState::Withdrawn.as_str() => Ok(clip),
        Some(_) => Err(Error::Conflict),
    }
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
            AND NOT ($6 AND state = 'quarantine')
          ORDER BY id DESC LIMIT $5"
    );
    let rows = sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(filter.state.map(ClipState::as_str))
        .bind(filter.source_kind.map(|kind| kind.as_str()))
        .bind(filter.before_id)
        .bind(PAGE_SIZE + 1)
        .bind(filter.hide_waiting)
        .fetch_all(pool)
        .await?;
    Ok(page(rows, |clip: &Clip| clip.id))
}

pub async fn pool_counts(pool: &PgPool, guild_id: i64) -> Result<PoolCounts> {
    Ok(sqlx::query_as(
        "SELECT count(*) AS total, count(*) FILTER (WHERE state = 'quarantine') AS waiting
           FROM clip_studio.clips WHERE guild_id = $1 AND state <> 'erased'",
    )
    .bind(guild_id)
    .fetch_one(pool)
    .await?)
}

pub async fn list_waiting(pool: &PgPool, guild_id: i64, limit: i64) -> Result<Vec<Clip>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.clips
          WHERE guild_id = $1 AND state = 'quarantine'
          ORDER BY submitted_at, id LIMIT $2"
    );
    Ok(sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(limit)
        .fetch_all(pool)
        .await?)
}

pub async fn rejections(pool: &PgPool, clip_ids: &[i64]) -> Result<HashMap<i64, Rejection>> {
    let rows: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT c.id, a.reason, a.automatic
           FROM clip_studio.clips c
          CROSS JOIN LATERAL (
                SELECT detail->>'reason' AS reason, action = 'clip_rejected' AS automatic
                  FROM clip_studio.audit
                 WHERE target = 'clip:' || c.id AND action IN ('clip_rejected', 'clip_moderated')
                 ORDER BY id DESC LIMIT 1) a
          WHERE c.id = ANY($1) AND c.state = 'blocked' AND a.reason IS NOT NULL",
    )
    .bind(clip_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, reason, automatic)| {
            let rejection = if automatic {
                Rejection::Automatic(reason)
            } else {
                Rejection::Team(reason)
            };
            (id, rejection)
        })
        .collect())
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

pub async fn list_by_broadcaster(
    pool: &PgPool,
    broadcaster_id: &str,
    before: Option<ClipCursor>,
) -> Result<BroadcasterPage> {
    let mut rows: Vec<BroadcasterClip> = sqlx::query_as(
        "SELECT c.id, c.source_url,
                COALESCE(c.source_created_at, c.submitted_at) AS created_at,
                c.submitted_at AS imported_at, c.state,
                CASE WHEN c.state = 'blocked' THEN
                    (SELECT a.detail->>'reason' FROM clip_studio.audit a
                      WHERE a.action = 'clip_rejected' AND a.target = 'clip:' || c.id
                      ORDER BY a.id DESC LIMIT 1)
                END AS state_reason
           FROM clip_studio.clips c
          WHERE c.broadcaster_id = $1 AND c.state <> 'erased'
            AND ($2::timestamptz IS NULL
              OR (COALESCE(c.source_created_at, c.submitted_at), c.id) < ($2, $3))
          ORDER BY COALESCE(c.source_created_at, c.submitted_at) DESC, c.id DESC
          LIMIT $4",
    )
    .bind(broadcaster_id)
    .bind(before.map(|cursor| cursor.created_at))
    .bind(before.map_or(0, |cursor| cursor.id))
    .bind(PAGE_SIZE + 1)
    .fetch_all(pool)
    .await?;
    let limit = usize::try_from(PAGE_SIZE).unwrap_or(50);
    let next = if rows.len() > limit {
        rows.truncate(limit);
        rows.last().map(|clip| ClipCursor {
            created_at: clip.created_at,
            id: clip.id,
        })
    } else {
        None
    };
    let ids: Vec<i64> = rows.iter().map(|clip| clip.id).collect();
    let usages: Vec<ClipUsage> = sqlx::query_as(
        "SELECT i.clip_id, p.id AS publication_id, pr.title, p.state, p.video_id
           FROM clip_studio.publication_items i
           JOIN clip_studio.publications p ON p.id = i.publication_id
           LEFT JOIN clip_studio.projects pr ON pr.id = p.project_id
          WHERE i.clip_id = ANY($1)
          ORDER BY p.id DESC",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    for usage in usages {
        if let Some(clip) = rows.iter_mut().find(|clip| clip.id == usage.clip_id) {
            clip.usages.push(usage);
        }
    }
    Ok(BroadcasterPage { clips: rows, next })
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
