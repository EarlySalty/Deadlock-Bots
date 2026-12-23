use super::{audit, cas_miss, page, settings, usable_clip, USABLE_CONSENT};
use crate::export::{Bundle, BundleClip};
use crate::model::{Page, Project, ProjectItem};
use crate::{Error, Result, PAGE_SIZE};
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};

const COLUMNS: &str =
    "id, guild_id, title, intro, state, assignee_id, created_at, updated_at, completed_at, revision";

pub async fn create(
    pool: &PgPool,
    guild_id: i64,
    title: &str,
    intro: Option<&str>,
    actor_id: i64,
) -> Result<Project> {
    if title.trim().is_empty() {
        return Err(Error::Invalid("title required"));
    }
    let mut tx = pool.begin().await?;
    let sql = format!(
        "INSERT INTO clip_studio.projects (guild_id, title, intro, assignee_id)
         VALUES ($1, $2, $3, $4) RETURNING {COLUMNS}"
    );
    let project: Project = sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(title.trim())
        .bind(intro)
        .bind(actor_id)
        .fetch_one(&mut *tx)
        .await?;
    audit::record(
        &mut *tx,
        Some(actor_id),
        "project_created",
        &format!("project:{}", project.id),
        &serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(project)
}

pub async fn update(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    title: &str,
    intro: Option<&str>,
    assignee_id: Option<i64>,
) -> Result<Project> {
    if title.trim().is_empty() {
        return Err(Error::Invalid("title required"));
    }
    let sql = format!(
        "UPDATE clip_studio.projects SET title = $3, intro = $4, assignee_id = $5,
             updated_at = now(), revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'open'
          RETURNING {COLUMNS}"
    );
    let row = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .bind(title.trim())
        .bind(intro)
        .bind(assignee_id)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(project) => Ok(project),
        None => Err(cas_miss(pool, "projects", id).await?),
    }
}

pub async fn set_items(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    clip_ids: &[i64],
) -> Result<Project> {
    let mut tx = pool.begin().await?;
    let project = bump(&mut tx, id, expected_revision).await?;
    let unusable: Vec<i64> = sqlx::query_scalar(&format!(
        "SELECT wanted.id FROM unnest($1::bigint[]) AS wanted(id)
           LEFT JOIN clip_studio.clips c ON c.id = wanted.id AND c.guild_id = $2
          WHERE c.id IS NULL
             OR (NOT {usable} AND NOT EXISTS (
                 SELECT 1 FROM clip_studio.project_items i
                  WHERE i.project_id = $3 AND i.clip_id = wanted.id))",
        usable = usable_clip()
    ))
    .bind(clip_ids)
    .bind(project.guild_id)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if !unusable.is_empty() {
        return Err(Error::Unusable(unusable));
    }
    sqlx::query("DELETE FROM clip_studio.project_items WHERE project_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO clip_studio.project_items (project_id, clip_id, position)
         SELECT $1, clip_id, position::integer
           FROM unnest($2::bigint[]) WITH ORDINALITY AS t(clip_id, position)",
    )
    .bind(id)
    .bind(clip_ids)
    .execute(&mut *tx)
    .await
    .map_err(|err| match err {
        sqlx::Error::Database(db) if db.code().as_deref() == Some("23505") => {
            Error::Invalid("clip listed twice")
        }
        other => other.into(),
    })?;
    tx.commit().await?;
    Ok(project)
}

async fn bump(
    tx: &mut Transaction<'_, Postgres>,
    id: i64,
    expected_revision: i64,
) -> Result<Project> {
    let sql = format!(
        "UPDATE clip_studio.projects SET updated_at = now(), revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'open'
          RETURNING {COLUMNS}"
    );
    let row = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .fetch_optional(&mut **tx)
        .await?;
    match row {
        Some(project) => Ok(project),
        None => Err(cas_miss(&mut **tx, "projects", id).await?),
    }
}

pub async fn complete(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    actor_id: i64,
) -> Result<Project> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.projects SET state = 'completed', completed_at = now(),
             updated_at = now(), revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'open'
            AND EXISTS (SELECT 1 FROM clip_studio.project_items WHERE project_id = $1)
          RETURNING {COLUMNS}"
    );
    let row: Option<Project> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(project) = row else {
        return Err(cas_miss(&mut *tx, "projects", id).await?);
    };
    let unusable: Vec<i64> = sqlx::query_scalar(&format!(
        "SELECT c.id FROM clip_studio.project_items i
           JOIN clip_studio.clips c ON c.id = i.clip_id
          WHERE i.project_id = $1 AND NOT {usable}
          ORDER BY i.position",
        usable = usable_clip()
    ))
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    if !unusable.is_empty() {
        return Err(Error::Unusable(unusable));
    }
    if needs_recut(&mut *tx, id).await? {
        return Err(Error::RecutNeeded);
    }
    audit::record(
        &mut *tx,
        Some(actor_id),
        "project_completed",
        &format!("project:{id}"),
        &serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(project)
}

pub async fn reopen(
    pool: &PgPool,
    id: i64,
    expected_revision: i64,
    actor_id: i64,
) -> Result<Project> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        "UPDATE clip_studio.projects SET state = 'open', completed_at = NULL,
             updated_at = now(), revision = revision + 1
          WHERE id = $1 AND revision = $2 AND state = 'completed'
            AND NOT EXISTS (SELECT 1 FROM clip_studio.publications p
                             WHERE p.project_id = $1 AND p.state NOT IN ('failed', 'cleaned'))
          RETURNING {COLUMNS}"
    );
    let row: Option<Project> = sqlx::query_as(&sql)
        .bind(id)
        .bind(expected_revision)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(project) = row else {
        return Err(cas_miss(&mut *tx, "projects", id).await?);
    };
    audit::record(
        &mut *tx,
        Some(actor_id),
        "project_reopened",
        &format!("project:{id}"),
        &serde_json::json!({}),
    )
    .await?;
    tx.commit().await?;
    Ok(project)
}

pub async fn get(pool: &PgPool, id: i64) -> Result<(Project, Vec<ProjectItem>)> {
    let sql = format!("SELECT {COLUMNS} FROM clip_studio.projects WHERE id = $1");
    let project: Project = sqlx::query_as(&sql)
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or(Error::NotFound)?;
    let items = sqlx::query_as(&format!(
        "SELECT i.position, c.id AS clip_id, c.credit_name, c.credit_hidden, c.state, c.duration_ms, c.note,
                {USABLE_CONSENT} AS consent_active, {usable} AS usable,
                c.media_path IS NOT NULL AS has_media
           FROM clip_studio.project_items i
           JOIN clip_studio.clips c ON c.id = i.clip_id
          WHERE i.project_id = $1 ORDER BY i.position",
        usable = usable_clip()
    ))
    .bind(id)
    .fetch_all(pool)
    .await?;
    Ok((project, items))
}

pub(super) async fn clip_deleted(
    tx: &mut Transaction<'_, Postgres>,
    project_ids: &[i64],
) -> Result<Vec<(i64, i64)>> {
    let touched: Vec<(i64, i64)> = sqlx::query_as(
        "WITH held AS (
             SELECT j.id, j.state = 'completed' AND NOT EXISTS (
                        SELECT 1 FROM clip_studio.publications p
                         WHERE p.project_id = j.id
                           AND p.state NOT IN ('failed', 'cleaned')) AS reopen
               FROM clip_studio.projects j
              WHERE j.id = ANY($1) AND j.state IN ('open', 'completed'))
         UPDATE clip_studio.projects j
            SET state = CASE WHEN held.reopen THEN 'open' ELSE j.state END,
                completed_at = CASE WHEN held.reopen THEN NULL ELSE j.completed_at END,
                updated_at = CASE WHEN held.reopen THEN now() ELSE j.updated_at END,
                revision = j.revision + 1
           FROM held WHERE j.id = held.id
          RETURNING j.id, j.revision",
    )
    .bind(project_ids)
    .fetch_all(&mut **tx)
    .await?;
    for (id, _) in &touched {
        audit::record(
            &mut **tx,
            None,
            "project_clip_deleted",
            &format!("project:{id}"),
            &serde_json::json!({}),
        )
        .await?;
    }
    Ok(touched)
}

pub async fn needs_recut<'e>(executor: impl PgExecutor<'e>, project_id: i64) -> Result<bool> {
    let latest: Option<String> = sqlx::query_scalar(
        "SELECT action FROM clip_studio.audit
          WHERE target = $1 AND action IN ('project_clip_deleted', 'project_exported')
          ORDER BY id DESC LIMIT 1",
    )
    .bind(format!("project:{project_id}"))
    .fetch_optional(executor)
    .await?;
    Ok(latest.as_deref() == Some("project_clip_deleted"))
}

pub async fn record_export(
    pool: &PgPool,
    project_id: i64,
    clip_ids: &[i64],
    actor_id: i64,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT id FROM clip_studio.projects WHERE id = $1 FOR UPDATE")
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    let current: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM unnest($1::bigint[]) AS packed(id)
                             WHERE NOT EXISTS (SELECT 1 FROM clip_studio.clips c
                                                WHERE c.id = packed.id))",
    )
    .bind(clip_ids)
    .fetch_one(&mut *tx)
    .await?;
    if !current {
        return Ok(false);
    }
    audit::record(
        &mut *tx,
        Some(actor_id),
        "project_exported",
        &format!("project:{project_id}"),
        &serde_json::json!({ "clip_ids": clip_ids }),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub async fn exported(pool: &PgPool, project_id: i64, items: &[ProjectItem]) -> Result<bool> {
    let clip_ids: Vec<i64> = items.iter().map(|item| item.clip_id).collect();
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM clip_studio.audit
                        WHERE action = 'project_exported' AND target = $1
                          AND detail->'clip_ids' = $2::text::jsonb)",
    )
    .bind(format!("project:{project_id}"))
    .bind(serde_json::json!(clip_ids).to_string())
    .fetch_one(pool)
    .await?)
}

pub async fn list(pool: &PgPool, guild_id: i64, before_id: Option<i64>) -> Result<Page<Project>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM clip_studio.projects
          WHERE guild_id = $1 AND ($2::bigint IS NULL OR id < $2)
          ORDER BY id DESC LIMIT $3"
    );
    let rows = sqlx::query_as(&sql)
        .bind(guild_id)
        .bind(before_id)
        .bind(PAGE_SIZE + 1)
        .fetch_all(pool)
        .await?;
    Ok(page(rows, |project: &Project| project.id))
}

pub async fn load_export(pool: &PgPool, id: i64) -> Result<Bundle> {
    let (project, _) = get(pool, id).await?;
    let settings = settings::load(pool, project.guild_id)
        .await?
        .ok_or(Error::NotFound)?;
    let clips: Vec<BundleClip> = sqlx::query_as(&format!(
        "SELECT i.position, c.id AS clip_id, c.source_kind, c.source_url, c.credit_name,
                c.credit_hidden, c.profile_url, c.duration_ms, c.note, c.tags, c.media_path,
                encode(c.sha256, 'hex') AS sha256_hex,
                k.license_version,
                {usable} AS usable
           FROM clip_studio.project_items i
           JOIN clip_studio.clips c ON c.id = i.clip_id
           LEFT JOIN clip_studio.consents k ON k.id = c.consent_id
          WHERE i.project_id = $1 ORDER BY i.position",
        usable = usable_clip()
    ))
    .bind(id)
    .fetch_all(pool)
    .await?;
    let unusable: Vec<i64> = clips
        .iter()
        .filter(|clip| !clip.usable)
        .map(|clip| clip.clip_id)
        .collect();
    if !unusable.is_empty() {
        return Err(Error::Unusable(unusable));
    }
    if clips.is_empty() {
        return Err(Error::Invalid("project has no clips"));
    }
    Ok(Bundle {
        project,
        settings,
        clips,
    })
}
