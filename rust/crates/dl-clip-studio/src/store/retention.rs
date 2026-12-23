use crate::retention::{
    evidence_until, Plan, Snapshot, ACTIVE_PROJECT_DAYS, EVIDENCE_MONTHS, FINAL_VIDEO_DAYS,
    PROJECT_INFO_DAYS, UNUSED_ORIGINAL_DAYS,
};
use crate::store::{audit, projects};
use crate::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};

pub async fn load_snapshot(pool: &PgPool) -> Result<Snapshot> {
    let clips = sqlx::query_as(
        "SELECT c.id, c.state, c.submitted_at, c.media_delete_after, c.media_path,
                (SELECT max(p.updated_at) FROM clip_studio.project_items pi
                   JOIN clip_studio.projects p ON p.id = pi.project_id
                  WHERE pi.clip_id = c.id AND p.state = 'open') AS active_project_edited_at,
                EXISTS(SELECT 1 FROM clip_studio.publication_items i
                         JOIN clip_studio.publications p ON p.id = i.publication_id
                        WHERE i.clip_id = c.id
                          AND p.state IN ('uploading', 'private', 'scheduled', 'going_public'))
                OR EXISTS(SELECT 1 FROM clip_studio.project_items pi
                            JOIN clip_studio.projects p ON p.id = pi.project_id
                           WHERE pi.clip_id = c.id AND p.state = 'completed')
                  AS pending_publication
           FROM clip_studio.clips c ORDER BY c.id",
    )
    .fetch_all(pool)
    .await?;
    let publications = sqlx::query_as(
        "SELECT id, state, final_path, final_delete_after, public_at, ended_at, created_at
           FROM clip_studio.publications ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let projects = sqlx::query_as(
        "SELECT id, state, completed_at FROM clip_studio.projects
          WHERE state IN ('completed', 'published') ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    let ended_consents = sqlx::query_as(
        "SELECT k.id, k.keep_until FROM clip_studio.consents k
          WHERE k.revoked_at IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM clip_studio.clips c WHERE c.consent_id = k.id)
            AND NOT EXISTS(SELECT 1 FROM clip_studio.publication_items i
                            WHERE i.consent_id = k.id)
          ORDER BY k.id",
    )
    .fetch_all(pool)
    .await?;
    let erasures = sqlx::query_as(
        "SELECT id, keep_until FROM clip_studio.erasures
          WHERE keep_until IS NOT NULL ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    Ok(Snapshot {
        clips,
        publications,
        projects,
        ended_consents,
        erasures,
    })
}

const CLIP_DUE: &str = "(c.state IN ('withdrawn', 'erased') OR (
    NOT EXISTS(SELECT 1 FROM clip_studio.publication_items i
                 JOIN clip_studio.publications p ON p.id = i.publication_id
                WHERE i.clip_id = c.id
                  AND p.state IN ('uploading', 'private', 'scheduled', 'going_public'))
    AND NOT EXISTS(SELECT 1 FROM clip_studio.project_items pi
                     JOIN clip_studio.projects p ON p.id = pi.project_id
                    WHERE pi.clip_id = c.id AND p.state = 'completed')
    AND CASE WHEN c.media_delete_after IS NULL AND c.state = 'published' THEN a.until
             ELSE GREATEST(COALESCE(c.media_delete_after,
                                    c.submitted_at + make_interval(days => $3)), a.until)
        END <= $2))";

pub struct Deletion {
    tx: Transaction<'static, Postgres>,
    pub path: Option<String>,
    pub reopened: Vec<(i64, i64)>,
}

impl Deletion {
    pub async fn commit(self) -> Result<()> {
        self.tx.commit().await?;
        Ok(())
    }
}

fn days(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

pub async fn begin_clip_deletion(
    pool: &PgPool,
    clip_id: i64,
    now: DateTime<Utc>,
) -> Result<Option<Deletion>> {
    let mut tx = pool.begin().await?;
    let project_ids: Vec<i64> = sqlx::query_scalar(
        "SELECT p.id FROM clip_studio.projects p
           JOIN clip_studio.project_items pi ON pi.project_id = p.id
          WHERE pi.clip_id = $1 ORDER BY p.id FOR UPDATE OF p",
    )
    .bind(clip_id)
    .fetch_all(&mut *tx)
    .await?;
    let locked: Option<i64> =
        sqlx::query_scalar("SELECT id FROM clip_studio.clips WHERE id = $1 FOR UPDATE")
            .bind(clip_id)
            .fetch_optional(&mut *tx)
            .await?;
    if locked.is_none() {
        return Ok(None);
    }
    let sql = format!(
        "DELETE FROM clip_studio.clips c
          USING (SELECT max(p.updated_at) + make_interval(days => $4) AS until
                   FROM clip_studio.project_items pi
                   JOIN clip_studio.projects p ON p.id = pi.project_id
                  WHERE pi.clip_id = $1 AND p.state = 'open') a
          WHERE c.id = $1 AND {CLIP_DUE}
          RETURNING c.consent_id, c.media_path"
    );
    let deleted: Option<(Option<i64>, Option<String>)> = sqlx::query_as(&sql)
        .bind(clip_id)
        .bind(now)
        .bind(days(UNUSED_ORIGINAL_DAYS))
        .bind(days(ACTIVE_PROJECT_DAYS))
        .fetch_optional(&mut *tx)
        .await?;
    let Some((consent_id, path)) = deleted else {
        return Ok(None);
    };
    audit::remove_reasons(&mut *tx, clip_id).await?;
    if let Some(consent_id) = consent_id {
        sqlx::query(
            "UPDATE clip_studio.consents
                SET keep_until = GREATEST(COALESCE(keep_until, $2), $2)
              WHERE id = $1",
        )
        .bind(consent_id)
        .bind(evidence_until(now))
        .execute(&mut *tx)
        .await?;
    }
    let reopened = projects::clip_deleted(&mut tx, &project_ids).await?;
    Ok(Some(Deletion { tx, path, reopened }))
}

pub async fn begin_final_deletion(
    pool: &PgPool,
    publication_id: i64,
    now: DateTime<Utc>,
) -> Result<Option<Deletion>> {
    let mut tx = pool.begin().await?;
    let path: Option<Option<String>> = sqlx::query_scalar(
        "SELECT final_path FROM clip_studio.publications WHERE id = $1 FOR UPDATE",
    )
    .bind(publication_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(Some(path)) = path else {
        return Ok(None);
    };
    let cleared = sqlx::query(
        "UPDATE clip_studio.publications SET final_path = NULL, revision = revision + 1
          WHERE id = $1 AND final_path IS NOT NULL
            AND CASE WHEN state IN ('failed', 'cleaned')
                     THEN created_at + make_interval(days => $3)
                     ELSE final_delete_after END <= $2",
    )
    .bind(publication_id)
    .bind(now)
    .bind(days(FINAL_VIDEO_DAYS))
    .execute(&mut *tx)
    .await?;
    if cleared.rows_affected() != 1 {
        return Ok(None);
    }
    Ok(Some(Deletion {
        tx,
        path: Some(path),
        reopened: Vec::new(),
    }))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub projects: u64,
    pub publications: u64,
    pub consents: u64,
    pub erasures: u64,
}

pub async fn apply_rows(pool: &PgPool, plan: &Plan, now: DateTime<Utc>) -> Result<Applied> {
    let mut tx = pool.begin().await?;
    let projects = sqlx::query(
        "DELETE FROM clip_studio.projects
          WHERE id = ANY($1) AND state IN ('completed', 'published')
            AND completed_at + make_interval(days => $3) <= $2",
    )
    .bind(&plan.projects)
    .bind(now)
    .bind(days(PROJECT_INFO_DAYS))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let publications = sqlx::query(
        "DELETE FROM clip_studio.publications
          WHERE id = ANY($1) AND final_path IS NULL
            AND CASE WHEN public_at IS NOT NULL
                     THEN ended_at + make_interval(months => $4)
                     WHEN state IN ('failed', 'cleaned')
                     THEN created_at + make_interval(days => $3)
                END <= $2",
    )
    .bind(&plan.publications)
    .bind(now)
    .bind(days(PROJECT_INFO_DAYS))
    .bind(i32::try_from(EVIDENCE_MONTHS).unwrap_or(i32::MAX))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let consents = sqlx::query(
        "DELETE FROM clip_studio.consents k
          WHERE k.id = ANY($1) AND k.revoked_at IS NOT NULL
            AND (k.keep_until IS NULL OR k.keep_until <= $2)
            AND NOT EXISTS(SELECT 1 FROM clip_studio.clips c WHERE c.consent_id = k.id)
            AND NOT EXISTS(SELECT 1 FROM clip_studio.publication_items i
                            WHERE i.consent_id = k.id)",
    )
    .bind(&plan.consents)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let erasures = sqlx::query(
        "DELETE FROM clip_studio.erasures
          WHERE id = ANY($1) AND keep_until IS NOT NULL AND keep_until <= $2",
    )
    .bind(&plan.erasures)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(Applied {
        projects,
        publications,
        consents,
        erasures,
    })
}
