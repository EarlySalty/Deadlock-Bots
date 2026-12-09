use crate::retention::{evidence_until, Plan, Snapshot};
use crate::Result;
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;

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

pub async fn confirm_clip_deleted(pool: &PgPool, clip_id: i64, now: DateTime<Utc>) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let consent_id: Option<Option<i64>> =
        sqlx::query_scalar("DELETE FROM clip_studio.clips WHERE id = $1 RETURNING consent_id")
            .bind(clip_id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(consent_id) = consent_id else {
        return Ok(false);
    };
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
    tx.commit().await?;
    Ok(true)
}

pub async fn confirm_final_deleted(pool: &PgPool, publication_id: i64) -> Result<bool> {
    let done = sqlx::query(
        "UPDATE clip_studio.publications SET final_path = NULL, revision = revision + 1
          WHERE id = $1 AND final_path IS NOT NULL",
    )
    .bind(publication_id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Applied {
    pub projects: u64,
    pub publications: u64,
    pub consents: u64,
    pub erasures: u64,
}

pub async fn apply_rows(pool: &PgPool, plan: &Plan) -> Result<Applied> {
    let mut tx = pool.begin().await?;
    let projects = sqlx::query(
        "DELETE FROM clip_studio.projects
          WHERE id = ANY($1) AND state IN ('completed', 'published')",
    )
    .bind(&plan.projects)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let publications = sqlx::query(
        "DELETE FROM clip_studio.publications
          WHERE id = ANY($1) AND final_path IS NULL",
    )
    .bind(&plan.publications)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let consents = sqlx::query(
        "DELETE FROM clip_studio.consents k
          WHERE k.id = ANY($1) AND k.revoked_at IS NOT NULL
            AND NOT EXISTS(SELECT 1 FROM clip_studio.clips c WHERE c.consent_id = k.id)
            AND NOT EXISTS(SELECT 1 FROM clip_studio.publication_items i
                            WHERE i.consent_id = k.id)",
    )
    .bind(&plan.consents)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let erasures = sqlx::query("DELETE FROM clip_studio.erasures WHERE id = ANY($1)")
        .bind(&plan.erasures)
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
