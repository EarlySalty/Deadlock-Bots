use std::collections::HashMap;

use serde_json::{json, Value};

use crate::data::{
    hero_catalog, latest_snapshot, load_builds_by_hero, load_descriptions, load_streamers_by_hero,
    snapshot_hero_rows, HeroEntry, SnapshotMeta,
};
use crate::error::Result;
use crate::refresh::SkippedPost;
use crate::settings::{ranked_tier, read_settings, Settings, WEEK_SECONDS};
use crate::util::{now_ts, py_round2};
use crate::week::{week_for, HeroWindow};
use crate::SharedApp;

#[derive(Clone, Copy)]
struct Played {
    winrate: f64,
    matches: i64,
}

struct Figures {
    winrate: Option<f64>,
    matches: Option<i64>,
    tier: Option<&'static str>,
}

fn figures(played: Option<Played>, settings: &Settings) -> Figures {
    let winrate = played.map(|p| py_round2(p.winrate));
    Figures {
        winrate,
        matches: played.map(|p| p.matches),
        tier: played.zip(winrate).and_then(|(p, winrate)| {
            ranked_tier(
                winrate,
                p.matches,
                settings.min_matches,
                &settings.thresholds,
            )
        }),
    }
}

fn from_window(window: Option<&HeroWindow>, hero_id: i64) -> Option<Played> {
    window.and_then(|w| w.get(&hero_id)).map(|s| Played {
        winrate: s.winrate,
        matches: s.matches,
    })
}

fn sum_of(builds: &[Value], key: &str) -> i64 {
    builds.iter().filter_map(|b| b[key].as_i64()).sum()
}

struct Content {
    descriptions: HashMap<i64, String>,
    builds: HashMap<i64, Vec<Value>>,
    streamers: HashMap<i64, Vec<Value>>,
}

fn hero_row(
    hero: &HeroEntry,
    patch: Figures,
    week: Figures,
    previous: Figures,
    content: &Content,
) -> Value {
    let builds = content
        .builds
        .get(&hero.hero_id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    json!({
        "hero_id": hero.hero_id,
        "name": hero.name,
        "slug": hero.slug,
        "image_url": hero.image_url,
        "patch_winrate": patch.winrate,
        "patch_matches": patch.matches,
        "patch_tier": patch.tier,
        "week_winrate": week.winrate,
        "week_matches": week.matches,
        "week_tier": week.tier,
        "previous_week_winrate": previous.winrate,
        "previous_week_matches": previous.matches,
        "builds_active": builds.len(),
        "upvotes": sum_of(builds, "upvotes"),
        "downvotes": sum_of(builds, "downvotes"),
        "has_description": content
            .descriptions
            .get(&hero.hero_id)
            .is_some_and(|text| !text.trim().is_empty()),
        "streamers_active": content.streamers.get(&hero.hero_id).map_or(0, Vec::len),
    })
}

async fn patch_figures(app: &SharedApp, snapshot_id: i64) -> Result<HashMap<i64, Played>> {
    let mut rows = snapshot_hero_rows(&app.pool, &[snapshot_id]).await?;
    Ok(rows
        .remove(&snapshot_id)
        .unwrap_or_default()
        .into_iter()
        .map(|(hero_id, matches, winrate)| (hero_id, Played { winrate, matches }))
        .collect())
}

fn patch_json(latest: Option<&SnapshotMeta>, skipped: Option<&[SkippedPost]>) -> Value {
    json!({
        "id": latest.map(|s| &s.patch_id),
        "unix": latest.map(|s| s.patch_unix),
        "manual": latest.is_some_and(|s| s.patch_manual),
        "skipped": skipped,
    })
}

fn refresh_json(latest: Option<&SnapshotMeta>, interval: i64, now: i64) -> Value {
    let overdue = latest.is_none_or(|s| now - s.fetched_at > interval.saturating_mul(2));
    json!({
        "last_at": latest.map(|s| s.fetched_at),
        "interval_seconds": interval,
        "overdue": overdue,
    })
}

pub(crate) async fn overview_payload(app: &SharedApp, bucket: &str) -> Result<Value> {
    let settings = read_settings(&app.pool).await?;
    let latest = latest_snapshot(&app.pool, bucket).await?;
    let skipped = app.skipped_posts.read().await.clone();
    let patch = match &latest {
        Some(snapshot) => patch_figures(app, snapshot.id).await?,
        None => HashMap::new(),
    };
    let catalog = hero_catalog(&app.pool).await?;
    let content = Content {
        descriptions: load_descriptions(&app.pool).await?,
        builds: load_builds_by_hero(&app.pool).await?,
        streamers: load_streamers_by_hero(&app.pool).await?,
    };

    let week = week_for(app, bucket, settings.week_fetch_limit).await;
    let now = now_ts();
    let generated_at = week.as_ref().map_or(now, |w| w.to);
    let current = week.as_ref().map(|w| &w.current);
    let previous = week.as_ref().map(|w| &w.previous);
    let heroes = catalog
        .iter()
        .map(|hero| {
            hero_row(
                hero,
                figures(patch.get(&hero.hero_id).copied(), &settings),
                figures(from_window(current, hero.hero_id), &settings),
                figures(from_window(previous, hero.hero_id), &settings),
                &content,
            )
        })
        .collect::<Vec<_>>();

    let week_start = generated_at - WEEK_SECONDS;
    Ok(json!({
        "bucket": bucket,
        "generated_at": generated_at,
        "patch": patch_json(latest.as_ref(), skipped.as_deref()),
        "refresh": refresh_json(latest.as_ref(), settings.refresh_interval_seconds, now),
        "thresholds": settings.thresholds,
        "min_matches": settings.min_matches,
        "week": {"from": week_start, "to": generated_at},
        "previous_week": {"from": week_start - WEEK_SECONDS, "to": week_start},
        "week_available": week.is_some(),
        "heroes": heroes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Thresholds;

    fn settings() -> Settings {
        Settings {
            thresholds: Thresholds::default(),
            refresh_interval_seconds: 100,
            week_fetch_limit: std::time::Duration::from_secs(1),
            patch_override_unix: None,
            description_text: String::new(),
            min_matches: 500,
        }
    }

    fn row(played: Option<Played>) -> Value {
        let hero = HeroEntry {
            hero_id: 1,
            name: "Abrams".to_string(),
            slug: "abrams".to_string(),
            image_url: "/heroes/abrams.png".to_string(),
        };
        let content = Content {
            descriptions: HashMap::new(),
            builds: HashMap::new(),
            streamers: HashMap::new(),
        };
        let settings = settings();
        hero_row(
            &hero,
            figures(played, &settings),
            figures(played, &settings),
            figures(None, &settings),
            &content,
        )
    }

    #[test]
    fn tier_needs_the_minimum_and_unknown_values_stay_null() {
        let below = row(Some(Played {
            winrate: 53.456,
            matches: 499,
        }));
        assert_eq!(below["patch_winrate"], json!(53.46));
        assert_eq!(below["patch_matches"], json!(499));
        assert_eq!(below["patch_tier"], Value::Null);
        assert_eq!(below["week_tier"], Value::Null);

        let enough = row(Some(Played {
            winrate: 51.999,
            matches: 500,
        }));
        assert_eq!(enough["patch_tier"], json!("S+"));
        assert_eq!(enough["week_tier"], json!("S+"));

        let unknown = row(None);
        for key in [
            "patch_winrate",
            "patch_matches",
            "patch_tier",
            "week_winrate",
            "week_matches",
            "week_tier",
            "previous_week_winrate",
            "previous_week_matches",
        ] {
            assert_eq!(unknown[key], Value::Null, "{key}");
        }
    }

    #[test]
    fn overdue_starts_after_twice_the_interval() {
        let snapshot = SnapshotMeta {
            id: 1,
            patch_id: "p".to_string(),
            patch_unix: 0,
            patch_manual: false,
            fetched_at: 1_000,
        };
        assert_eq!(
            refresh_json(Some(&snapshot), 100, 1_200)["overdue"],
            json!(false)
        );
        assert_eq!(
            refresh_json(Some(&snapshot), 100, 1_201)["overdue"],
            json!(true)
        );
        assert_eq!(refresh_json(None, 100, 1_201)["last_at"], Value::Null);
    }
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use axum::routing::get;
    use axum::{Json, Router};
    use sqlx::PgPool;

    use super::*;
    use crate::data::tierlist_payload;
    use crate::refresh::refresh_once;
    use crate::settings::set_setting;
    use crate::TierlistApp;

    const FEED_PATCH_UNIX: i64 = 1_764_516_223;

    async fn app_with_upstream(pool: &PgPool) -> std::result::Result<SharedApp, std::io::Error> {
        let router = Router::new()
            .route(
                "/v2/patches",
                get(|| async {
                    Json(json!([{
                        "source": "steam",
                        "title": "Minor Update",
                        "pub_date": "2025-11-30T15:23:43Z"
                    }]))
                }),
            )
            .route(
                "/v1/analytics/hero-stats",
                get(|| async { Json(json!([{"hero_id": 1, "wins": 3, "losses": 1}])) }),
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

    async fn shown_patch(app: &SharedApp) -> Result<(Value, Value)> {
        let patch = overview_payload(app, "all").await?["patch"].take();
        Ok((patch["unix"].clone(), patch["manual"].clone()))
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn manual_flag_describes_the_snapshot_not_the_current_override(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        let app = app_with_upstream(pool).await?;
        let by_hand = 1_760_000_000_i64;

        set_setting(pool, "patch_override_unix", &by_hand.to_string()).await?;
        refresh_once(&app).await?;
        for later in [by_hand.to_string(), "1761000000".to_string(), String::new()] {
            set_setting(pool, "patch_override_unix", &later).await?;
            assert_eq!(
                shown_patch(&app).await?,
                (json!(by_hand), json!(true)),
                "{later}"
            );
        }

        for unset in ["", "0"] {
            set_setting(pool, "patch_override_unix", unset).await?;
            refresh_once(&app).await?;
            for later in [by_hand, FEED_PATCH_UNIX] {
                set_setting(pool, "patch_override_unix", &later.to_string()).await?;
                assert_eq!(
                    shown_patch(&app).await?,
                    (json!(FEED_PATCH_UNIX), json!(false)),
                    "{unset} then {later}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn patch_figures_equal_the_public_list_when_upstream_is_down(
    ) -> std::result::Result<(), Box<dyn std::error::Error>> {
        let db = dl_central_db::testing::test_pool().await?;
        let pool = db.pool();
        sqlx::raw_sql(
            r#"
            INSERT INTO tierlist.deadlock_heroes (hero_id, name, is_active)
            VALUES (1, 'Abrams', TRUE), (2, 'Bebop', TRUE), (3, 'Calico', TRUE);
            INSERT INTO tierlist.deadlock_hero_builds
                (hero_id, build_id, build_name, author_name, is_active, sort_order)
            VALUES (1, 10, 'a', 't', TRUE, 1), (1, 11, 'b', 't', FALSE, 2);
            INSERT INTO tierlist.tierlist_build_votes (build_id, upvotes, downvotes, updated_at)
            VALUES (10, 3, 1, NOW()), (11, 9, 9, NOW());
            WITH snapshot AS (
                INSERT INTO tierlist.tierlist_snapshots (bucket, patch_id, patch_at, fetched_at)
                VALUES ('all', 'p', NOW(), NOW())
                RETURNING id
            )
            INSERT INTO tierlist.tierlist_snapshot_heroes
                (snapshot_id, hero_id, matches, wins, losses, winrate)
            SELECT id, hero.hero_id, hero.matches, 0, 0, hero.winrate
              FROM snapshot,
                   (VALUES (1::BIGINT, 900::BIGINT, 50.5::FLOAT8), (2, 10, 60.0))
                   AS hero(hero_id, matches, winrate);
            "#,
        )
        .execute(pool)
        .await?;
        let dashboard = dl_webcore::DashboardClient::new(
            "http://127.0.0.1:1".to_string(),
            None,
            None,
            std::time::Duration::from_secs(1),
        );
        let app = TierlistApp::new(pool.clone(), dashboard, "http://127.0.0.1:1");

        let overview = overview_payload(&app, "all").await?;
        let public = tierlist_payload(pool, "all", &read_settings(pool).await?).await?;

        assert_eq!(overview["week_available"], json!(false));
        assert_eq!(overview["patch"]["id"], public["patch_id"]);
        assert_eq!(overview["refresh"]["last_at"], public["last_updated"]);
        assert_eq!(overview["refresh"]["overdue"], json!(false));
        let heroes = &overview["heroes"];
        assert_eq!(
            heroes[0]["patch_tier"],
            public["tiers"][1]["heroes"][0]["tier"]
        );
        assert_eq!(
            heroes[0]["patch_winrate"],
            public["tiers"][1]["heroes"][0]["wr"]
        );
        assert_eq!(heroes[0]["builds_active"], json!(1));
        assert_eq!(heroes[0]["upvotes"], json!(3));
        assert_eq!(heroes[1]["patch_winrate"], json!(60.0));
        assert_eq!(heroes[1]["patch_tier"], Value::Null);
        assert_eq!(heroes[2]["patch_matches"], Value::Null);
        assert_eq!(heroes[2]["week_winrate"], Value::Null);
        Ok(())
    }
}
