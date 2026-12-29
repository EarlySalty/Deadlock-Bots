use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use dl_core::pyfloat::py_round;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::ranks::{detect_lane, LANES, RANK_ORDER};
use crate::timeutil::{hour, isoformat, utc_naive, weekday_mon0};

pub struct RankResolver<'c> {
    pool: &'c PgPool,
    cache: HashMap<i64, Option<&'static str>>,
}

impl<'c> RankResolver<'c> {
    pub fn new(pool: &'c PgPool) -> Self {
        Self {
            pool,
            cache: HashMap::new(),
        }
    }

    pub async fn rank_of(&mut self, user_id: i64) -> Result<Option<&'static str>, sqlx::Error> {
        if let Some(cached) = self.cache.get(&user_id) {
            return Ok(*cached);
        }
        let raw = sqlx::query!(
            r#"
            SELECT deadlock_rank_name
            FROM core.steam_links
            WHERE discord_id = $1
              AND verified = TRUE
              AND deadlock_rank_name IS NOT NULL
            ORDER BY primary_account DESC, deadlock_rank_updated_at DESC NULLS LAST
            LIMIT 1
            "#,
            user_id,
        )
        .fetch_optional(self.pool)
        .await?
        .and_then(|row| row.deadlock_rank_name);
        let resolved = raw
            .map(|s| s.to_lowercase())
            .and_then(|name| RANK_ORDER.iter().find(|r| **r == name).copied());
        self.cache.insert(user_id, resolved);
        Ok(resolved)
    }
}

pub(super) async fn activity_heatmap_payload(
    pool: &PgPool,
    now: NaiveDateTime,
    now_utc: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let cutoff = now_utc - Duration::days(14);
    let rows = sqlx::query!(
        r#"
        SELECT started_at, user_id
        FROM activity.voice_session_log
        WHERE started_at >= $1
        ORDER BY started_at
        "#,
        cutoff,
    )
    .fetch_all(pool)
    .await?;

    let mut resolver = RankResolver::new(pool);
    let mut counts: HashMap<&str, [[i64; 24]; 7]> =
        RANK_ORDER.iter().map(|r| (*r, [[0; 24]; 7])).collect();
    for row in rows {
        let started = utc_naive(&row.started_at);
        let rank = resolver.rank_of(row.user_id).await?;
        let Some(rank) = rank else {
            continue;
        };
        if let Some(grid) = counts.get_mut(rank) {
            grid[weekday_mon0(&started)][hour(&started)] += 1;
        }
    }

    let mut heatmap = Map::new();
    for rank in RANK_ORDER {
        let grid = counts.get(rank).expect("alle Ränge initialisiert");
        let mut entries = Vec::with_capacity(7 * 24);
        for (day, row) in grid.iter().enumerate() {
            for (h, count) in row.iter().enumerate() {
                entries.push(json!({ "day": day, "hour": h, "count": count }));
            }
        }
        heatmap.insert(rank.to_string(), Value::Array(entries));
    }

    Ok(json!({
        "heatmap": heatmap,
        "rank_order": RANK_ORDER,
        "generated_at": isoformat(now),
    }))
}

pub(super) async fn rank_distribution_payload(
    pool: &PgPool,
    weeks: i64,
    now: NaiveDateTime,
    now_utc: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT lower(deadlock_rank_name) AS "rank!", COUNT(*) AS "cnt!"
        FROM core.steam_links
        WHERE verified = TRUE
          AND deadlock_rank_name IS NOT NULL
        GROUP BY deadlock_rank_name
        "#
    )
    .fetch_all(pool)
    .await?;

    let mut distribution: Map<String, Value> = RANK_ORDER
        .iter()
        .map(|r| (r.to_string(), json!(0)))
        .collect();
    for row in rows {
        if distribution.contains_key(&row.rank) {
            distribution.insert(row.rank, json!(row.cnt));
        }
    }

    let mut resolver = RankResolver::new(pool);
    let mut weekly = Vec::new();
    for week in 0..weeks {
        let week_start = now_utc - Duration::weeks(week + 1);
        let week_end = now_utc - Duration::weeks(week);
        let user_rows = sqlx::query!(
            r#"
            SELECT user_id
            FROM activity.voice_session_log
            WHERE started_at >= $1
              AND started_at < $2
            "#,
            week_start,
            week_end,
        )
        .fetch_all(pool)
        .await?;

        let mut week_data: HashMap<&str, i64> = RANK_ORDER.iter().map(|r| (*r, 0)).collect();
        let mut seen: HashSet<i64> = HashSet::new();
        for row in user_rows {
            if seen.contains(&row.user_id) {
                continue;
            }
            let rank = resolver.rank_of(row.user_id).await?;
            if let Some(rank) = rank {
                *week_data.get_mut(rank).expect("init") += 1;
                seen.insert(row.user_id);
            }
        }
        let data: Map<String, Value> = RANK_ORDER
            .iter()
            .map(|r| (r.to_string(), json!(week_data[*r])))
            .collect();
        weekly.push(json!({ "week": week + 1, "data": data }));
    }
    weekly.reverse();

    Ok(json!({
        "distribution": distribution,
        "rank_order": RANK_ORDER,
        "weekly_trend": weekly,
        "generated_at": isoformat(now),
    }))
}

pub(super) async fn lane_preferences_payload(
    pool: &PgPool,
    now: NaiveDateTime,
    now_utc: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let cutoff = now_utc - Duration::days(30);
    let rows = sqlx::query!(
        r#"
        SELECT user_id, channel_name
        FROM activity.voice_session_log
        WHERE started_at >= $1
        "#,
        cutoff,
    )
    .fetch_all(pool)
    .await?;

    let mut resolver = RankResolver::new(pool);
    let mut data: HashMap<&str, HashMap<&str, i64>> = RANK_ORDER
        .iter()
        .map(|r| (*r, LANES.iter().map(|l| (*l, 0)).collect()))
        .collect();
    let mut seen_per_lane: HashMap<&str, HashSet<i64>> =
        LANES.iter().map(|l| (*l, HashSet::new())).collect();

    for row in rows {
        let lane = detect_lane(row.channel_name.as_deref()).unwrap_or("unknown");
        let seen = seen_per_lane.get_mut(lane).expect("init");
        if seen.contains(&row.user_id) {
            continue;
        }
        let rank = resolver.rank_of(row.user_id).await?;
        if let Some(rank) = rank {
            *data
                .get_mut(rank)
                .expect("init")
                .get_mut(lane)
                .expect("init") += 1;
            seen.insert(row.user_id);
        }
    }

    let preferences: Map<String, Value> = RANK_ORDER
        .iter()
        .map(|r| {
            let lanes: Map<String, Value> = LANES
                .iter()
                .map(|l| (l.to_string(), json!(data[*r][*l])))
                .collect();
            (r.to_string(), Value::Object(lanes))
        })
        .collect();

    Ok(json!({
        "preferences": preferences,
        "rank_order": RANK_ORDER,
        "lanes": LANES,
        "generated_at": isoformat(now),
    }))
}

pub(super) async fn timeline_payload(
    pool: &PgPool,
    metric: &str,
    days: i64,
    now: NaiveDateTime,
    now_utc: DateTime<Utc>,
) -> Result<Value, sqlx::Error> {
    let cutoff = now_utc - Duration::days(days);
    let hours_metric = metric == "hours";
    let rows = sqlx::query!(
        r#"
        SELECT started_at, user_id, duration_seconds
        FROM activity.voice_session_log
        WHERE started_at >= $1
        ORDER BY started_at
        "#,
        cutoff,
    )
    .fetch_all(pool)
    .await?;

    let mut resolver = RankResolver::new(pool);
    let mut counts: HashMap<&str, [i64; 24]> = RANK_ORDER.iter().map(|r| (*r, [0; 24])).collect();
    let mut hours_sum: HashMap<&str, [f64; 24]> =
        RANK_ORDER.iter().map(|r| (*r, [0.0; 24])).collect();
    for row in rows {
        let started = utc_naive(&row.started_at);
        let h = hour(&started);
        let rank = resolver.rank_of(row.user_id).await?;
        if let Some(rank) = rank {
            counts.get_mut(rank).expect("init")[h] += 1;
            hours_sum.get_mut(rank).expect("init")[h] += row.duration_seconds as f64 / 3600.0;
        }
    }

    let timeline: Vec<Value> = (0..24)
        .map(|h| {
            let ranks: Map<String, Value> = RANK_ORDER
                .iter()
                .map(|r| {
                    let value = if hours_metric {
                        json!(py_round(hours_sum[*r][h], 2))
                    } else {
                        json!(counts[*r][h])
                    };
                    (r.to_string(), value)
                })
                .collect();
            json!({ "hour": h, "ranks": ranks })
        })
        .collect();

    let mut peak_times = Map::new();
    for rank in RANK_ORDER {
        let entries: Vec<Value> = if hours_metric {
            let mut peaks: Vec<(usize, f64)> =
                hours_sum[rank].iter().copied().enumerate().collect();
            peaks.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            peaks
                .iter()
                .take(3)
                .filter(|(_, c)| *c > 0.0)
                .map(|(h, c)| json!({ "hour": h, "count": py_round(*c, 2) }))
                .collect()
        } else {
            let mut peaks: Vec<(usize, i64)> = counts[rank].iter().copied().enumerate().collect();
            peaks.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
            peaks
                .iter()
                .take(3)
                .filter(|(_, c)| *c > 0)
                .map(|(h, c)| json!({ "hour": h, "count": c }))
                .collect()
        };
        peak_times.insert(rank.to_string(), Value::Array(entries));
    }

    Ok(json!({
        "timeline": timeline,
        "peak_times": peak_times,
        "rank_order": RANK_ORDER,
        "metric": metric,
        "generated_at": isoformat(now),
    }))
}

pub(super) async fn best_times_payload(
    pool: &PgPool,
    rank: &str,
    now_utc: DateTime<Utc>,
    generated_at: impl Fn() -> NaiveDateTime,
) -> Result<Value, sqlx::Error> {
    let cutoff = now_utc - Duration::days(7);
    let rows = sqlx::query!(
        r#"
        SELECT started_at, user_id
        FROM activity.voice_session_log
        WHERE started_at >= $1
        ORDER BY started_at
        "#,
        cutoff,
    )
    .fetch_all(pool)
    .await?;

    let mut resolver = RankResolver::new(pool);
    let mut hourly = [0i64; 24];
    let mut day_hour = [[0i64; 24]; 7];
    for row in rows {
        let started = utc_naive(&row.started_at);
        let resolved = resolver.rank_of(row.user_id).await?;
        if resolved == Some(rank) {
            hourly[hour(&started)] += 1;
            day_hour[weekday_mon0(&started)][hour(&started)] += 1;
        }
    }

    let mut peaks: Vec<(usize, i64)> = hourly.iter().copied().enumerate().collect();
    peaks.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
    let peak_hours: Vec<Value> = peaks
        .iter()
        .take(3)
        .filter(|(_, c)| *c > 0)
        .map(|(h, c)| json!({ "hour": h, "count": c }))
        .collect();

    let day_distribution: Vec<Value> = day_hour
        .iter()
        .enumerate()
        .map(|(d, row)| json!({ "day": d, "count": row.iter().sum::<i64>() }))
        .collect();

    Ok(json!({
        "rank": rank,
        "peak_hours": peak_hours,
        "day_distribution": day_distribution,
        "generated_at": isoformat(generated_at()),
    }))
}
