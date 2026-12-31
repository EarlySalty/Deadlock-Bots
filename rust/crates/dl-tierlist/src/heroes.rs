use std::collections::HashSet;

use dl_central_db::REMOVED_HEROES_KV_NS;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;

use crate::refresh::fetch_json;
use crate::SharedApp;

#[derive(Debug, Deserialize)]
struct AssetHero {
    id: i64,
    name: String,
    player_selectable: bool,
    disabled: bool,
}

fn playable_heroes(payload: &Value) -> Vec<AssetHero> {
    let Some(entries) = payload.as_array() else {
        return Vec::new();
    };
    let mut unreadable = 0;
    let mut playable = Vec::new();
    for entry in entries {
        match AssetHero::deserialize(entry) {
            Ok(mut hero) if hero.player_selectable && !hero.disabled => {
                hero.name = hero.name.trim().to_string();
                if !hero.name.is_empty() {
                    playable.push(hero);
                }
            }
            Ok(_) => {}
            Err(_) => unreadable += 1,
        }
    }
    if unreadable > 0 {
        tracing::warn!(
            unreadable,
            "Tierlist: unlesbare Einträge in der Heldenliste"
        );
    }
    playable
}

async fn fetch_playable_heroes(app: &SharedApp) -> Result<Vec<AssetHero>, String> {
    let url = format!("{}/v1/assets/heroes", app.api_base);
    let payload = fetch_json(app, &url, &[])
        .await
        .map_err(|e| e.to_string())?;
    let playable = playable_heroes(&payload);
    if playable.is_empty() {
        return Err("keine spielbaren Helden in der Antwort".to_string());
    }
    Ok(playable)
}

async fn stored_hero_ids(pool: &PgPool) -> Result<HashSet<i64>, sqlx::Error> {
    let ids: Vec<i64> = sqlx::query_scalar("SELECT hero_id FROM tierlist.deadlock_heroes")
        .fetch_all(pool)
        .await?;
    Ok(ids.into_iter().collect())
}

async fn insert_heroes(pool: &PgPool, heroes: &[AssetHero]) -> Result<HashSet<i64>, sqlx::Error> {
    let settled: Vec<(i64, bool)> = sqlx::query_as(
        r#"
        WITH candidate AS (
            SELECT hero.hero_id, hero.name
              FROM UNNEST($1::BIGINT[], $2::TEXT[]) AS hero(hero_id, name)
        ),
        removed AS (
            SELECT candidate.hero_id
              FROM candidate
              JOIN bot.kv_store AS marker
                ON marker.ns = $3 AND marker.k = candidate.hero_id::TEXT
        ),
        inserted AS (
            INSERT INTO tierlist.deadlock_heroes (hero_id, name, is_active)
            SELECT hero_id, name, TRUE
              FROM candidate
             WHERE hero_id NOT IN (SELECT hero_id FROM removed)
            ON CONFLICT DO NOTHING
            RETURNING hero_id
        )
        SELECT hero_id, TRUE FROM inserted
        UNION ALL
        SELECT hero_id, FALSE FROM removed
        "#,
    )
    .bind(heroes.iter().map(|h| h.id).collect::<Vec<_>>())
    .bind(heroes.iter().map(|h| h.name.as_str()).collect::<Vec<_>>())
    .bind(REMOVED_HEROES_KV_NS)
    .fetch_all(pool)
    .await?;
    for (hero_id, _) in settled.iter().filter(|(_, inserted)| *inserted) {
        if let Some(hero) = heroes.iter().find(|h| h.id == *hero_id) {
            tracing::info!(hero_id, name = %hero.name, "Tierlist: neuen Helden übernommen");
        }
    }
    Ok(settled.into_iter().map(|(hero_id, _)| hero_id).collect())
}

async fn take_over(app: &SharedApp) -> Result<HashSet<i64>, String> {
    let mut missing = fetch_playable_heroes(app).await?;
    let stored = stored_hero_ids(&app.pool)
        .await
        .map_err(|e| e.to_string())?;
    missing.retain(|hero| !stored.contains(&hero.id));
    if missing.is_empty() {
        return Ok(HashSet::new());
    }
    let settled = insert_heroes(&app.pool, &missing)
        .await
        .map_err(|e| e.to_string())?;
    missing.retain(|hero| !settled.contains(&hero.id));
    for hero in &missing {
        tracing::warn!(hero_id = hero.id, name = %hero.name, "Tierlist: Held nicht angelegt");
    }
    Ok(missing.into_iter().map(|hero| hero.id).collect())
}

pub(crate) async fn take_over_new_heroes(app: &SharedApp) -> HashSet<i64> {
    take_over(app).await.unwrap_or_else(|err| {
        tracing::warn!(%err, "Tierlist: Heldenliste nicht übernommen, bekannte Helden bleiben");
        HashSet::new()
    })
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;
    use crate::refresh::refresh_once;
    use crate::TierlistApp;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type StoredHero = (i64, String, bool, chrono::DateTime<chrono::Utc>);

    async fn app_with_heroes(
        pool: &PgPool,
        status: StatusCode,
        heroes: Value,
    ) -> Result<SharedApp, std::io::Error> {
        let router = Router::new()
            .route(
                "/v2/patches",
                get(|| async {
                    Json(json!([{
                        "source": "forum",
                        "title": "Update",
                        "pub_date": "2025-11-30T15:23:43Z"
                    }]))
                }),
            )
            .route(
                "/v1/analytics/hero-stats",
                get(|| async {
                    Json(json!([
                        {"hero_id": 1, "wins": 3, "losses": 1},
                        {"hero_id": 84, "wins": 5, "losses": 5},
                        {"hero_id": 86, "wins": 2, "losses": 2}
                    ]))
                }),
            )
            .route(
                "/v1/assets/heroes",
                get(move || async move { (status, Json(heroes)) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, router).await });
        let dashboard = dl_webcore::DashboardClient::new(
            "http://127.0.0.1:1".to_string(),
            None,
            None,
            std::time::Duration::from_secs(1),
        );
        Ok(TierlistApp::new(pool.clone(), dashboard, base))
    }

    fn asset(id: i64, name: &str, player_selectable: bool, disabled: bool) -> Value {
        json!({
            "id": id,
            "name": name,
            "player_selectable": player_selectable,
            "disabled": disabled,
            "in_development": true
        })
    }

    async fn seed(
        pool: &PgPool,
        hero_id: i64,
        name: &str,
        active: bool,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO tierlist.deadlock_heroes (hero_id, name, is_active) VALUES ($1, $2, $3)",
        )
        .bind(hero_id)
        .bind(name)
        .bind(active)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn stored(pool: &PgPool) -> Result<Vec<StoredHero>, sqlx::Error> {
        sqlx::query_as(
            "SELECT hero_id, name, is_active, updated_at \
             FROM tierlist.deadlock_heroes ORDER BY hero_id",
        )
        .fetch_all(pool)
        .await
    }

    async fn names(pool: &PgPool) -> Result<Vec<(i64, String, bool)>, sqlx::Error> {
        Ok(stored(pool)
            .await?
            .into_iter()
            .map(|(id, name, active, _)| (id, name, active))
            .collect())
    }

    async fn delete_by_hand(pool: &PgPool, hero_id: i64) -> Result<(), sqlx::Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("DELETE FROM tierlist.deadlock_heroes WHERE hero_id = $1")
            .bind(hero_id)
            .execute(&mut *tx)
            .await?;
        dl_central_db::mark_hero_removed(&mut tx, hero_id).await?;
        tx.commit().await
    }

    async fn snapshot_hero_ids(pool: &PgPool) -> Result<Vec<i64>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT DISTINCT hero_id FROM tierlist.tierlist_snapshot_heroes ORDER BY hero_id",
        )
        .fetch_all(pool)
        .await
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn missing_hero_is_inserted_and_counted_in_the_same_run() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 1, "Infernus", true).await?;
        let list = json!([
            asset(1, "Infernus", true, false),
            asset(84, "Rat King", true, false),
            asset(86, "Violet", true, false),
        ]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        refresh_once(&app).await?;
        let first = stored(pool).await?;
        refresh_once(&app).await?;

        assert_eq!(first, stored(pool).await?);
        assert_eq!(
            names(pool).await?,
            [
                (1, "Infernus".to_string(), true),
                (84, "Rat King".to_string(), true),
                (86, "Violet".to_string(), true),
            ]
        );
        assert_eq!(snapshot_hero_ids(pool).await?, [1, 84, 86]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn existing_rows_stay_untouched() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 1, "Eigener Name", true).await?;
        seed(pool, 84, "Rat King", false).await?;
        let before = stored(pool).await?;
        let list = json!([
            asset(1, "Infernus", true, false),
            asset(84, "Rat King Neu", true, false),
        ]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        refresh_once(&app).await?;

        assert_eq!(stored(pool).await?, before);
        assert_eq!(snapshot_hero_ids(pool).await?, [1]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn name_conflict_skips_only_that_hero() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 999, "Rat King", true).await?;
        let list = json!([
            asset(84, "Rat King", true, false),
            asset(86, "Violet", true, false),
        ]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        assert_eq!(take_over_new_heroes(&app).await, HashSet::from([84]));
        refresh_once(&app).await?;

        assert_eq!(
            names(pool).await?,
            [
                (86, "Violet".to_string(), true),
                (999, "Rat King".to_string(), true),
            ]
        );
        assert_eq!(snapshot_hero_ids(pool).await?, [86]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unplayable_heroes_are_ignored() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let list = json!([
            asset(1, "Infernus", true, false),
            asset(84, "Rat King", false, false),
            asset(86, "Violet", true, true),
        ]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        assert!(take_over_new_heroes(&app).await.is_empty());

        assert_eq!(names(pool).await?, [(1, "Infernus".to_string(), true)]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn failed_or_empty_list_keeps_the_refresh_alive() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 1, "Infernus", true).await?;
        let before = stored(pool).await?;
        for (status, list) in [
            (StatusCode::INTERNAL_SERVER_ERROR, json!([])),
            (StatusCode::NOT_FOUND, json!([])),
            (StatusCode::OK, json!([])),
            (StatusCode::OK, json!({"error": "x"})),
            (StatusCode::OK, json!([{"id": 84}])),
        ] {
            let app = app_with_heroes(pool, status, list.clone()).await?;

            let result = refresh_once(&app).await?;

            assert_eq!(result["snapshots"][0]["heroes"], 1, "{status} {list}");
            assert_eq!(stored(pool).await?, before, "{status} {list}");
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn deleted_hero_stays_away() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 1, "Infernus", true).await?;
        seed(pool, 84, "Rat King", true).await?;
        delete_by_hand(pool, 84).await?;
        let list = json!([
            asset(1, "Infernus", true, false),
            asset(84, "Rat King", true, false),
            asset(86, "Violet", true, false),
        ]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        for _ in 0..2 {
            assert!(take_over_new_heroes(&app).await.is_empty());
            refresh_once(&app).await?;

            assert_eq!(
                names(pool).await?,
                [
                    (1, "Infernus".to_string(), true),
                    (86, "Violet".to_string(), true),
                ]
            );
        }
        assert_eq!(snapshot_hero_ids(pool).await?, [1, 86]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn unreadable_removal_markers_take_nothing_over() -> TestResult {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        seed(pool, 1, "Infernus", true).await?;
        sqlx::query("ALTER TABLE bot.kv_store RENAME TO kv_store_away")
            .execute(pool)
            .await?;
        let list = json!([asset(84, "Rat King", true, false)]);
        let app = app_with_heroes(pool, StatusCode::OK, list).await?;

        let result = refresh_once(&app).await?;

        assert_eq!(result["snapshots"][0]["heroes"], 1);
        assert_eq!(names(pool).await?, [(1, "Infernus".to_string(), true)]);
        Ok(())
    }
}
