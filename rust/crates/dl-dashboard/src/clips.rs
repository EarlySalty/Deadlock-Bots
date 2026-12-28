use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Serialize;
use serde_json::json;
use sqlx::PgPool;

use crate::db::DashboardDbResult;
use crate::operating_config::no_store;
use crate::web::{err_text, ok_json, DashboardApp};

const FAILED_WINDOW_DAYS: i32 = 30;

#[derive(Debug, PartialEq, Serialize, sqlx::FromRow)]
pub(crate) struct ClipCounts {
    waiting: i64,
    ready: i64,
    open_projects: i64,
    failed_tasks: i64,
}

pub(crate) async fn load_counts(pool: &PgPool) -> DashboardDbResult<ClipCounts> {
    Ok(sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM clip_studio.clips WHERE state = 'quarantine') AS waiting,
            (SELECT count(*) FROM clip_studio.clips WHERE state = 'ready') AS ready,
            (SELECT count(*) FROM clip_studio.projects WHERE state = 'open') AS open_projects,
            (SELECT count(*) FROM clip_studio.outbox
              WHERE failed_at >= now() - make_interval(days => $1)) AS failed_tasks",
    )
    .bind(FAILED_WINDOW_DAYS)
    .fetch_one(pool)
    .await?)
}

pub async fn overview(State(app): State<DashboardApp>, headers: HeaderMap) -> Response {
    if let Err(response) = app.guard_full(&headers).await {
        return no_store(response);
    }
    no_store(match load_counts(app.pool()).await {
        Ok(counts) => ok_json(json!(counts)),
        Err(err) => {
            tracing::error!(%err, "Clip-Zahlen laden fehlgeschlagen");
            err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            )
        }
    })
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn counts_come_from_the_studio_and_a_missing_table_is_an_error() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        for statement in [
            "INSERT INTO clip_studio.settings (guild_id) VALUES (1) ON CONFLICT DO NOTHING",
            "INSERT INTO clip_studio.clips (guild_id, source_kind, credit_name, state)
             VALUES (1, 'file', 'a', 'quarantine'), (1, 'file', 'b', 'quarantine'),
                    (1, 'file', 'c', 'ready'), (1, 'file', 'd', 'blocked')",
            "INSERT INTO clip_studio.projects (guild_id, title, state)
             VALUES (1, 'offen', 'open'), (1, 'fertig', 'completed')",
            "INSERT INTO clip_studio.outbox
                (lane, kind, ref_id, first_due_at, scheduled_at, done_at, failed_at)
             VALUES ('fast', 'x', 1, now(), now(), now(), now() - interval '2 days'),
                    ('fast', 'x', 2, now(), now(), now(), now() - interval '40 days'),
                    ('fast', 'x', 3, now(), now(), NULL, NULL)",
        ] {
            sqlx::query(statement)
                .execute(db.pool())
                .await
                .expect(statement);
        }
        assert_eq!(
            load_counts(db.pool()).await.expect("counts"),
            ClipCounts {
                waiting: 2,
                ready: 1,
                open_projects: 1,
                failed_tasks: 1,
            }
        );
        sqlx::query("ALTER TABLE clip_studio.outbox RENAME TO outbox_gone")
            .execute(db.pool())
            .await
            .expect("rename");
        assert!(load_counts(db.pool()).await.is_err());
    }
}
