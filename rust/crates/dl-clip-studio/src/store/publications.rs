use super::{audit, cas_miss, outbox, page, usable_clip};
use crate::model::{outbox_kind, Lane, Page, Publication, PublicationItem, PublicationState};
use crate::{retention, voting, Error, Result, PAGE_SIZE};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};

const COLUMNS: &str = "id, project_id, video_id, state, publish_at, public_at, final_path,
    final_delete_after, vote_closes_at, vote_result_posted_at, ended_at, created_at, revision,
    failure_reason";

#[derive(Debug, Clone, sqlx::FromRow)]
struct Binding {
    position: i32,
    clip_id: i64,
    clip_sha256: Option<Vec<u8>>,
    consent_id: Option<i64>,
    license_version: Option<String>,
    credit_name: String,
    credit_hidden: bool,
    profile_url: Option<String>,
}

#[derive(sqlx::FromRow)]
struct BoundRow {
    #[sqlx(flatten)]
    binding: Binding,
    usable: bool,
}

fn content_hash(rows: &[Binding]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    for row in rows {
        hasher.update(row.position.to_be_bytes());
        hasher.update(row.clip_id.to_be_bytes());
        hasher.update(row.clip_sha256.as_deref().unwrap_or_default());
        hasher.update(row.consent_id.unwrap_or_default().to_be_bytes());
        for text in [
            row.license_version.as_deref(),
            Some(row.credit_name.as_str()),
            row.profile_url.as_deref(),
            Some(if row.credit_hidden { "hidden" } else { "named" }),
        ] {
            let text = text.unwrap_or_default();
            hasher.update(u64::try_from(text.len()).unwrap_or(u64::MAX).to_be_bytes());
            hasher.update(text.as_bytes());
        }
    }
    hasher.finalize().to_vec()
}

pub async fn create(
    pool: &PgPool,
    project_id: i64,
    expected_project_revision: i64,
    final_path: &str,
    actor_id: i64,
) -> Result<Publication> {
    let mut tx = pool.begin().await?;
    let touched = sqlx::query(
        "UPDATE clip_studio.projects SET revision = revision + 1, updated_at = now()
          WHERE id = $1 AND revision = $2 AND state = 'completed'",
    )
    .bind(project_id)
    .bind(expected_project_revision)
    .execute(&mut *tx)
    .await?;
    if touched.rows_affected() == 0 {
        return Err(cas_miss(&mut *tx, "projects", project_id).await?);
    }
    let current = current_bindings(&mut tx, "project_items", "project_id", project_id).await?;
    if current.is_empty() {
        return Err(Error::Invalid("project has no clips"));
    }
    let unusable: Vec<i64> = current
        .iter()
        .filter(|(_, usable)| !usable)
        .map(|(row, _)| row.clip_id)
        .collect();
    if !unusable.is_empty() {
        return Err(Error::Unusable(unusable));
    }
    let bindings: Vec<Binding> = current.into_iter().map(|(row, _)| row).collect();
    let sql = format!(
        "INSERT INTO clip_studio.publications (project_id, final_path, content_hash)
         VALUES ($1, $2, $3) RETURNING {COLUMNS}"
    );
    let publication: Publication = sqlx::query_as(&sql)
        .bind(project_id)
        .bind(final_path)
        .bind(content_hash(&bindings))
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO clip_studio.publication_items (publication_id, position, clip_id,
             creator_discord_id, broadcaster_id, credit_name, credit_hidden, profile_url,
             consent_id, license_version, clip_sha256)
         SELECT $1, i.position, c.id, c.creator_discord_id, c.broadcaster_id, c.credit_name,
                c.credit_hidden, c.profile_url, c.consent_id, k.license_version, c.sha256
           FROM clip_studio.project_items i
           JOIN clip_studio.clips c ON c.id = i.clip_id
           JOIN clip_studio.consents k ON k.id = c.consent_id
          WHERE i.project_id = $2",
    )
    .bind(publication.id)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    audit::record(
        &mut *tx,
        Some(actor_id),
        "publication_created",
        &format!("publication:{}", publication.id),
        &serde_json::json!({ "project_id": project_id }),
    )
    .await?;
    outbox::enqueue_now(&mut *tx, outbox_kind::PUBLISH_UPLOAD, publication.id).await?;
    tx.commit().await?;
    Ok(publication)
}

async fn current_bindings(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    key: &str,
    id: i64,
) -> Result<Vec<(Binding, bool)>> {
    let sql = format!(
        "SELECT i.position, i.clip_id, c.sha256 AS clip_sha256, c.consent_id,
                k.license_version, COALESCE(c.credit_name, '') AS credit_name,
                COALESCE(c.credit_hidden, false) AS credit_hidden, c.profile_url,
                COALESCE({usable}, false) AS usable
           FROM clip_studio.{table} i
           LEFT JOIN clip_studio.clips c ON c.id = i.clip_id
           LEFT JOIN clip_studio.consents k ON k.id = c.consent_id
          WHERE i.{key} = $1 ORDER BY i.position",
        usable = usable_clip()
    );
    let rows: Vec<BoundRow> = sqlx::query_as(&sql).bind(id).fetch_all(&mut **tx).await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.binding, row.usable))
        .collect())
}

pub async fn regate(pool: &PgPool, id: i64) -> Result<()> {
    let mut tx = pool.begin().await?;
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT content_hash FROM clip_studio.publications WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
    let current = current_bindings(&mut tx, "publication_items", "publication_id", id).await?;
    let unusable: Vec<i64> = current
        .iter()
        .filter(|(_, usable)| !usable)
        .map(|(row, _)| row.clip_id)
        .collect();
    if !unusable.is_empty() {
        return Err(Error::Unusable(unusable));
    }
    let bindings: Vec<Binding> = current.into_iter().map(|(row, _)| row).collect();
    if stored.as_deref() != Some(content_hash(&bindings).as_slice()) {
        return Err(Error::Conflict);
    }
    tx.commit().await?;
    Ok(())
}

enum PublishAt {
    Keep,
    Set(DateTime<Utc>),
    Clear,
}

enum Failure<'a> {
    Keep,
    Set(&'a str),
    Clear,
}

struct Change<'a> {
    from: &'a [PublicationState],
    to: PublicationState,
    video_id: Option<&'a str>,
    publish_at: PublishAt,
    failure: Failure<'a>,
    follow_up: Option<&'static str>,
}

async fn transition(
    pool: &PgPool,
    (id, expected_revision): (i64, i64),
    change: Change<'_>,
) -> Result<Publication> {
    let from: Vec<&str> = change.from.iter().map(|state| state.as_str()).collect();
    let (mode, at) = match change.publish_at {
        PublishAt::Keep => (0_i32, None),
        PublishAt::Set(at) => (1, Some(at)),
        PublishAt::Clear => (2, None),
    };
    let (failure_mode, reason) = match change.failure {
        Failure::Keep => (0_i32, None),
        Failure::Set(reason) => (1, Some(reason)),
        Failure::Clear => (2, None),
    };
    let sql = format!(
        "UPDATE clip_studio.publications SET state = $4, revision = revision + 1,
             video_id = COALESCE($5, video_id),
             publish_at = CASE $6 WHEN 0 THEN publish_at WHEN 1 THEN $7 ELSE NULL END,
             failure_reason = CASE $8 WHEN 0 THEN failure_reason WHEN 1 THEN $9 ELSE NULL END
          WHERE id = $1 AND revision = $2 AND state = ANY($3)
          RETURNING {COLUMNS}"
    );
    let mut tx = pool.begin().await?;
    let row: Option<Publication> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(&from)
        .bind(change.to.as_str())
        .bind(change.video_id)
        .bind(mode)
        .bind(at)
        .bind(failure_mode)
        .bind(reason)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(publication) = row else {
        return Err(cas_miss(&mut *tx, "publications", id).await?);
    };
    if let Some(kind) = change.follow_up {
        outbox::enqueue_now(&mut *tx, kind, id).await?;
    }
    tx.commit().await?;
    Ok(publication)
}

pub async fn set_uploaded(pool: &PgPool, id: i64, rev: i64, video_id: &str) -> Result<Publication> {
    use PublicationState::{Private, Uploading};
    let change = Change {
        from: &[Uploading],
        to: Private,
        video_id: Some(video_id),
        publish_at: PublishAt::Keep,
        failure: Failure::Clear,
        follow_up: None,
    };
    transition(pool, (id, rev), change).await
}

pub async fn note_video_id(pool: &PgPool, id: i64, video_id: &str) -> Result<()> {
    sqlx::query(
        "UPDATE clip_studio.publications SET video_id = $2
          WHERE id = $1 AND video_id IS NULL AND state IN ('uploading', 'failed')",
    )
    .bind(id)
    .bind(video_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn schedule(
    pool: &PgPool,
    id: i64,
    rev: i64,
    publish_at: DateTime<Utc>,
) -> Result<Publication> {
    use PublicationState::{Private, Scheduled};
    let change = Change {
        from: &[Private, Scheduled],
        to: Scheduled,
        video_id: None,
        publish_at: PublishAt::Set(publish_at),
        failure: Failure::Clear,
        follow_up: None,
    };
    transition(pool, (id, rev), change).await
}

pub async fn unschedule(pool: &PgPool, id: i64, rev: i64) -> Result<Publication> {
    use PublicationState::{Private, Scheduled};
    let change = Change {
        from: &[Scheduled],
        to: Private,
        video_id: None,
        publish_at: PublishAt::Clear,
        failure: Failure::Clear,
        follow_up: None,
    };
    transition(pool, (id, rev), change).await
}

pub async fn mark_failed(pool: &PgPool, id: i64, rev: i64, reason: &str) -> Result<Publication> {
    use PublicationState::{Failed, GoingPublic, Private, Scheduled, Uploading};
    let change = Change {
        from: &[Uploading, Private, Scheduled, GoingPublic],
        to: Failed,
        video_id: None,
        publish_at: PublishAt::Clear,
        failure: Failure::Set(reason),
        follow_up: Some(outbox_kind::PUBLISH_CLEANUP),
    };
    transition(pool, (id, rev), change).await
}

pub async fn begin_public(pool: &PgPool, id: i64, rev: i64) -> Result<Publication> {
    use PublicationState::{GoingPublic, Scheduled};
    let change = Change {
        from: &[Scheduled],
        to: GoingPublic,
        video_id: None,
        publish_at: PublishAt::Keep,
        failure: Failure::Clear,
        follow_up: Some(outbox_kind::PUBLISH_VISIBILITY),
    };
    transition(pool, (id, rev), change).await
}

pub async fn back_to_private(
    pool: &PgPool,
    id: i64,
    rev: i64,
    reason: &str,
) -> Result<Publication> {
    use PublicationState::{GoingPublic, Private};
    let change = Change {
        from: &[GoingPublic],
        to: Private,
        video_id: None,
        publish_at: PublishAt::Clear,
        failure: Failure::Set(reason),
        follow_up: None,
    };
    transition(pool, (id, rev), change).await
}

pub async fn mark_cleaned(pool: &PgPool, id: i64, rev: i64) -> Result<Publication> {
    use PublicationState::{Cleaned, Failed};
    let change = Change {
        from: &[Failed],
        to: Cleaned,
        video_id: None,
        publish_at: PublishAt::Keep,
        failure: Failure::Keep,
        follow_up: None,
    };
    transition(pool, (id, rev), change).await
}

async fn record_unusable_at_public(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: i64,
) -> Result<()> {
    let unusable: Vec<(i64, Option<String>)> = sqlx::query_as(
        "SELECT i.clip_id, c.state FROM clip_studio.publication_items i
           LEFT JOIN clip_studio.clips c ON c.id = i.clip_id
          WHERE i.publication_id = $1
            AND (c.id IS NULL OR c.state NOT IN ('ready', 'published'))
          ORDER BY i.position",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    if unusable.is_empty() {
        return Ok(());
    }
    let clips: Vec<serde_json::Value> = unusable
        .iter()
        .map(|(clip_id, state)| serde_json::json!({ "clip_id": clip_id, "state": state }))
        .collect();
    audit::record(
        &mut **tx,
        None,
        "publication_public_with_unusable_clips",
        &format!("publication:{id}"),
        &serde_json::json!({ "clips": clips }),
    )
    .await?;
    Ok(())
}

pub async fn mark_public(pool: &PgPool, id: i64, public_at: DateTime<Utc>) -> Result<Publication> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.publications SET state = 'public', public_at = $2,
             vote_closes_at = $3, final_delete_after = $4, revision = revision + 1,
             failure_reason = NULL
          WHERE id = $1 AND state = 'going_public'
          RETURNING {COLUMNS}"
    );
    let row: Option<Publication> = sqlx::query_as(&sql)
        .bind(id)
        .bind(public_at)
        .bind(voting::closes_at(public_at))
        .bind(retention::final_video_due(public_at))
        .fetch_optional(&mut *tx)
        .await?;
    let Some(publication) = row else {
        return Err(cas_miss(&mut *tx, "publications", id).await?);
    };
    sqlx::query(
        "UPDATE clip_studio.clips c SET state = 'published', media_delete_after = $2,
             revision = c.revision + 1
           FROM clip_studio.publication_items i
          WHERE i.publication_id = $1 AND i.clip_id = c.id
            AND c.state IN ('ready', 'published')",
    )
    .bind(id)
    .bind(retention::used_original_due(public_at))
    .execute(&mut *tx)
    .await?;
    record_unusable_at_public(&mut tx, id).await?;
    sqlx::query(
        "UPDATE clip_studio.projects SET state = 'published', revision = revision + 1
          WHERE id = $1 AND state = 'completed'",
    )
    .bind(publication.project_id)
    .execute(&mut *tx)
    .await?;
    outbox::enqueue(&mut *tx, Lane::Fast, outbox_kind::ANNOUNCE, id, public_at).await?;
    outbox::enqueue(
        &mut *tx,
        Lane::Fast,
        outbox_kind::CREATOR_NOTIFY,
        id,
        public_at,
    )
    .await?;
    if let Some(closes_at) = publication.vote_closes_at {
        outbox::enqueue(&mut *tx, Lane::Fast, outbox_kind::VOTE_CLOSE, id, closes_at).await?;
    }
    tx.commit().await?;
    Ok(publication)
}

pub async fn end(
    pool: &PgPool,
    id: i64,
    ended_at: DateTime<Utc>,
    actor_id: i64,
) -> Result<Publication> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.publications SET ended_at = $2, revision = revision + 1
          WHERE id = $1 AND state = 'public' AND ended_at IS NULL
          RETURNING {COLUMNS}"
    );
    let publication: Publication = sqlx::query_as(&sql)
        .bind(id)
        .bind(ended_at)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
    audit::record(
        &mut *tx,
        Some(actor_id),
        "publication_ended",
        &format!("publication:{id}"),
        &serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(publication)
}

pub async fn get(pool: &PgPool, id: i64) -> Result<(Publication, Vec<PublicationItem>)> {
    let sql = format!("SELECT {COLUMNS} FROM clip_studio.publications WHERE id = $1");
    let publication = sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)?;
    let items = sqlx::query_as(
        "SELECT position, clip_id, creator_discord_id, broadcaster_id, credit_name,
                credit_hidden, profile_url
           FROM clip_studio.publication_items WHERE publication_id = $1 ORDER BY position",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok((publication, items))
}

pub async fn due_scheduled(pool: &PgPool, now: DateTime<Utc>) -> Result<Vec<Publication>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.publications
          WHERE state = 'scheduled' AND publish_at <= $1 ORDER BY publish_at, id"
    );
    Ok(sqlx::query_as(&sql).bind(now).fetch_all(pool).await?)
}

pub async fn list_public(pool: &PgPool, before_id: Option<i64>) -> Result<Page<Publication>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.publications
          WHERE state = 'public'
            AND ($1::bigint IS NULL OR (public_at, id) < (
                SELECT b.public_at, b.id FROM clip_studio.publications b WHERE b.id = $1))
          ORDER BY public_at DESC, id DESC LIMIT $2"
    );
    let rows = sqlx::query_as(&sql)
        .bind(before_id)
        .bind(PAGE_SIZE + 1)
        .fetch_all(pool)
        .await?;
    Ok(page(rows, |publication: &Publication| publication.id))
}

pub async fn latest_for_project(pool: &PgPool, project_id: i64) -> Result<Option<Publication>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.publications
          WHERE project_id = $1 ORDER BY id DESC LIMIT 1"
    );
    Ok(sqlx::query_as(&sql)
        .bind(project_id)
        .fetch_optional(pool)
        .await?)
}
