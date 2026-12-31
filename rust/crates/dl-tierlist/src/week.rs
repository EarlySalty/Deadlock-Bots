use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::refresh::{fetch_hero_stats, HeroStats};
use crate::settings::{BUCKETS, WEEK_CACHE_TTL, WEEK_FAILURE_CACHE_TTL, WEEK_SECONDS};
use crate::util::now_ts;
use crate::SharedApp;

pub(crate) type HeroWindow = HashMap<i64, HeroStats>;

pub(crate) struct Week {
    pub(crate) to: i64,
    pub(crate) current: HeroWindow,
    pub(crate) previous: HeroWindow,
}

struct Cached {
    expires_at: Instant,
    week: Option<Arc<Week>>,
}

pub(crate) struct WeekCache {
    slots: HashMap<&'static str, Mutex<Option<Cached>>>,
}

impl Default for WeekCache {
    fn default() -> Self {
        Self {
            slots: BUCKETS
                .iter()
                .map(|(name, _, _)| (*name, Mutex::new(None)))
                .collect(),
        }
    }
}

pub(crate) async fn week_for(app: &SharedApp, bucket: &str, limit: Duration) -> Option<Arc<Week>> {
    let (_, min_badge, max_badge) = BUCKETS.iter().find(|(name, _, _)| *name == bucket)?;
    let mut cached = app.week_cache.slots.get(bucket)?.lock().await;
    if let Some(entry) = cached
        .as_ref()
        .filter(|entry| Instant::now() < entry.expires_at)
    {
        return entry.week.clone();
    }
    let week = fetch_week(app, *min_badge, *max_badge, limit)
        .await
        .map(Arc::new);
    let ttl = if week.is_some() {
        WEEK_CACHE_TTL
    } else {
        WEEK_FAILURE_CACHE_TTL
    };
    *cached = Some(Cached {
        expires_at: Instant::now() + ttl,
        week: week.clone(),
    });
    week
}

async fn fetch_week(
    app: &SharedApp,
    min_badge: i64,
    max_badge: i64,
    limit: Duration,
) -> Option<Week> {
    let to = now_ts();
    let middle = to - WEEK_SECONDS;
    let start = middle - WEEK_SECONDS;
    let requests = async {
        tokio::try_join!(
            fetch_hero_stats(app, min_badge, max_badge, middle, Some(to)),
            fetch_hero_stats(app, min_badge, max_badge, start, Some(middle)),
        )
    };
    match tokio::time::timeout(limit, requests).await {
        Ok(Ok((current, previous))) if !current.is_empty() && !previous.is_empty() => Some(Week {
            to,
            current: by_hero(current),
            previous: by_hero(previous),
        }),
        Ok(Ok(_)) => {
            tracing::warn!("Tierlist: Wochenwerte ohne Helden vom Upstream");
            None
        }
        Ok(Err(err)) => {
            tracing::warn!(%err, "Tierlist: Wochenwerte nicht abrufbar");
            None
        }
        Err(_) => {
            tracing::warn!("Tierlist: Wochenwerte nach Zeitlimit abgebrochen");
            None
        }
    }
}

fn by_hero(stats: Vec<HeroStats>) -> HeroWindow {
    stats.into_iter().map(|s| (s.hero_id, s)).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::{Json, Router};
    use dl_webcore::DashboardClient;
    use serde_json::json;
    use sqlx::postgres::PgPoolOptions;

    use super::*;
    use crate::TierlistApp;

    const LIMIT: Duration = Duration::from_secs(1);

    async fn upstream(status: StatusCode, delay: Duration) -> (SharedApp, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let router = Router::new().route(
            "/v1/analytics/hero-stats",
            get(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(delay).await;
                    let body = json!([{"hero_id": 1, "wins": 3, "losses": 1}]);
                    (status, Json(body)).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move { axum::serve(listener, router).await });
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://127.0.0.1:1/unreachable")
            .expect("lazy pool");
        let dashboard = DashboardClient::new(
            "http://127.0.0.1:1".to_string(),
            None,
            None,
            Duration::from_secs(1),
        );
        (TierlistApp::new(pool, dashboard, base), calls)
    }

    #[tokio::test]
    async fn parallel_calls_share_one_fetch_of_both_weeks() {
        let (app, calls) = upstream(StatusCode::OK, Duration::from_millis(100)).await;

        let (first, second, third) = tokio::join!(
            week_for(&app, "all", LIMIT),
            week_for(&app, "all", LIMIT),
            week_for(&app, "all", LIMIT)
        );

        assert!(first.is_some() && second.is_some() && third.is_some());
        assert!(week_for(&app, "all", LIMIT).await.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(week_for(&app, "eternus", LIMIT).await.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn upstream_failure_is_shared_but_only_cached_briefly() {
        let (app, calls) = upstream(StatusCode::INTERNAL_SERVER_ERROR, Duration::ZERO).await;

        let (first, second) =
            tokio::join!(week_for(&app, "all", LIMIT), week_for(&app, "all", LIMIT));

        assert!(first.is_none() && second.is_none());
        let after_first = calls.load(Ordering::SeqCst);
        assert!((1..=2).contains(&after_first));
        let slot = &app.week_cache.slots["all"];
        let expires_at = slot.lock().await.as_ref().map(|entry| entry.expires_at);
        assert!(expires_at.is_some_and(|at| at <= Instant::now() + WEEK_FAILURE_CACHE_TTL));
        if let Some(entry) = slot.lock().await.as_mut() {
            entry.expires_at = Instant::now();
        }
        assert!(week_for(&app, "all", LIMIT).await.is_none());
        assert!(calls.load(Ordering::SeqCst) > after_first);
    }

    #[tokio::test]
    async fn hanging_upstream_is_given_up_after_the_limit() {
        let (app, _) = upstream(StatusCode::OK, Duration::from_secs(60)).await;
        let started = Instant::now();

        assert!(week_for(&app, "all", LIMIT).await.is_none());

        assert!(started.elapsed() < LIMIT + Duration::from_secs(2));
    }
}
