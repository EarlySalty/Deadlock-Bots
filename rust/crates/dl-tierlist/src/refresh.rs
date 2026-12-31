//! Snapshot-Refresh gegen api.deadlock-api.com — Logik wie refresh_once()
//! im Python-Original inkl. der toleranten Stats-Normalisierung.

use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};

use crate::error::Result as TierlistResult;
use crate::heroes::take_over_new_heroes;
use crate::settings::{
    read_settings, BUCKETS, GAME_PATCH_WORDS, OTHER_MODE_WORDS, SNAPSHOT_RETENTION_PER_BUCKET,
};
use crate::util::{coerce_float, coerce_int, now_ts, parse_unix_or_iso, py_round4, unix_to_utc};
use crate::SharedApp;

const HERO_INSERT_CHUNK: usize = 500;

#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    /// Upstream-Probleme (Timeout, 5xx, Netzfehler) — nächster Tick darf es
    /// erneut versuchen; manueller Refresh antwortet 502.
    #[error("{0}")]
    Retryable(String),
    /// Alles andere (4xx, kaputtes Payload, DB-Fehler) — wird geloggt bzw. 500.
    #[error("{0}")]
    Fatal(String),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct HeroStats {
    pub(crate) hero_id: i64,
    pub(crate) matches: i64,
    wins: i64,
    losses: i64,
    pub(crate) winrate: f64,
}

pub(crate) async fn fetch_json(
    app: &SharedApp,
    url: &str,
    params: &[(&str, String)],
) -> Result<Value, RefreshError> {
    let response = app.api.get(url).query(params).send().await.map_err(|e| {
        if e.is_timeout() {
            RefreshError::Retryable("upstream request timed out".to_string())
        } else {
            RefreshError::Retryable(format!("upstream request failed: {e}"))
        }
    })?;
    let status = response.status();
    if status.as_u16() >= 500 {
        let body = response.text().await.unwrap_or_default();
        return Err(RefreshError::Retryable(format!(
            "upstream returned {}: {}",
            status.as_u16(),
            body.chars().take(200).collect::<String>()
        )));
    }
    if status.as_u16() >= 400 {
        let body = response.text().await.unwrap_or_default();
        return Err(RefreshError::Fatal(format!(
            "upstream returned {}: {}",
            status.as_u16(),
            body.chars().take(200).collect::<String>()
        )));
    }
    response
        .json::<Value>()
        .await
        .map_err(|e| RefreshError::Retryable(format!("upstream request failed: {e}")))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub(crate) struct SkippedPost {
    title: String,
    unix: i64,
}

struct CurrentPatch {
    id: String,
    unix: i64,
    skipped: Vec<SkippedPost>,
}

fn post_title(item: &Value) -> &str {
    item["title"].as_str().unwrap_or_default().trim()
}

fn is_game_patch(item: &Value) -> bool {
    match item["source"].as_str() {
        Some("forum") => true,
        Some("steam") => {
            let title = post_title(item).to_lowercase();
            GAME_PATCH_WORDS.iter().any(|word| title.contains(word))
                && !OTHER_MODE_WORDS.iter().any(|word| title.contains(word))
        }
        _ => false,
    }
}

fn select_patch(payload: &Value) -> Result<CurrentPatch, RefreshError> {
    let items = payload
        .as_array()
        .ok_or_else(|| RefreshError::Fatal("unexpected patch payload".to_string()))?;
    let mut posts: Vec<(i64, &Value)> = items
        .iter()
        .filter_map(|item| Some((parse_unix_or_iso(item.get("pub_date"))?, item)))
        .collect();
    posts.sort_by_key(|(unix, _)| std::cmp::Reverse(*unix));
    let position = posts
        .iter()
        .position(|(_, item)| is_game_patch(item))
        .ok_or_else(|| RefreshError::Fatal("could not determine current patch".to_string()))?;
    let (unix, item) = posts[position];
    Ok(CurrentPatch {
        id: value_to_display_string(&item["pub_date"]),
        unix,
        skipped: posts[..position]
            .iter()
            .map(|(unix, item)| SkippedPost {
                title: post_title(item).to_string(),
                unix: *unix,
            })
            .collect(),
    })
}

struct AppliedPatch {
    id: String,
    unix: i64,
    manual: bool,
}

fn apply_override(id: String, fetched_unix: i64, override_unix: Option<i64>) -> AppliedPatch {
    let by_hand = override_unix.filter(|unix| *unix != 0);
    AppliedPatch {
        id,
        unix: by_hand.unwrap_or(fetched_unix),
        manual: by_hand.is_some(),
    }
}

async fn fetch_current_patch(app: &SharedApp) -> Result<CurrentPatch, RefreshError> {
    let payload = fetch_json(app, &format!("{}/v2/patches", app.api_base), &[]).await?;
    select_patch(&payload)
}

fn value_to_display_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Tolerante Normalisierung der hero-stats-Antwort (viele Alias-Felder).
fn normalize_hero_stats(payload: &Value) -> Vec<HeroStats> {
    let raw_rows: Vec<&Value> = match payload {
        Value::Array(items) => items.iter().collect(),
        Value::Object(obj) => [
            "heroes",
            "hero_stats",
            "heroStats",
            "results",
            "data",
            "stats",
        ]
        .iter()
        .find_map(|k| obj.get(*k))
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default(),
        _ => Vec::new(),
    };

    let mut by_hero: std::collections::HashMap<i64, HeroStats> = std::collections::HashMap::new();
    for item in raw_rows {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let pick = |keys: &[&str]| keys.iter().find_map(|k| obj.get(*k));

        let Some(hero_id) = coerce_int(pick(&["hero_id", "heroId", "id"]), None) else {
            continue;
        };
        let mut matches = coerce_int(
            pick(&["matches", "matches_played", "match_count", "games_played"]),
            None,
        );
        let mut wins = coerce_int(pick(&["wins", "win_count"]), None);
        let mut losses = coerce_int(pick(&["losses", "loss_count"]), None);
        let mut winrate = coerce_float(pick(&["winrate", "win_rate", "wr"]), None);

        if matches.is_none() {
            if let (Some(w), Some(l)) = (wins, losses) {
                matches = Some(w + l);
            }
        }
        if losses.is_none() {
            if let (Some(w), Some(m)) = (wins, matches) {
                losses = Some((m - w).max(0));
            }
        }
        if wins.is_none() {
            if let (Some(l), Some(m)) = (losses, matches) {
                wins = Some((m - l).max(0));
            }
        }
        if winrate.is_none() {
            if let (Some(m), Some(w)) = (matches, wins) {
                if m != 0 {
                    winrate = Some((w as f64 / m as f64) * 100.0);
                }
            }
        } else if let Some(wr) = winrate {
            if wr <= 1.0 {
                winrate = Some(wr * 100.0);
            }
        }

        let (Some(matches), Some(wins), Some(losses), Some(winrate)) =
            (matches, wins, losses, winrate)
        else {
            continue;
        };
        if matches < 0 || wins < 0 || losses < 0 {
            continue;
        }
        by_hero.insert(
            hero_id,
            HeroStats {
                hero_id,
                matches,
                wins,
                losses,
                winrate: py_round4(winrate),
            },
        );
    }
    by_hero.into_values().collect()
}

pub(crate) async fn fetch_hero_stats(
    app: &SharedApp,
    min_badge: i64,
    max_badge: i64,
    min_unix: i64,
    max_unix: Option<i64>,
) -> Result<Vec<HeroStats>, RefreshError> {
    let mut params = vec![
        ("min_average_badge", min_badge.to_string()),
        ("max_average_badge", max_badge.to_string()),
        ("min_unix_timestamp", min_unix.to_string()),
        ("game_mode", "normal".to_string()),
    ];
    if let Some(max_unix) = max_unix {
        params.push(("max_unix_timestamp", max_unix.to_string()));
    }
    let url = format!("{}/v1/analytics/hero-stats", app.api_base);
    let payload = fetch_json(app, &url, &params).await?;
    Ok(normalize_hero_stats(&payload))
}

async fn allocate_fetched_at(
    tx: &mut Transaction<'_, Postgres>,
    bucket: &str,
    preferred: i64,
) -> TierlistResult<i64> {
    let mut fetched_at = preferred;
    loop {
        let fetched_at_dt = unix_to_utc(fetched_at)?;
        let exists = sqlx::query!(
            r#"
            SELECT 1 AS "exists!"
              FROM tierlist.tierlist_snapshots
             WHERE bucket = $1 AND fetched_at = $2
             LIMIT 1
            "#,
            bucket,
            fetched_at_dt,
        )
        .fetch_optional(&mut **tx)
        .await?;
        if exists.is_none() {
            return Ok(fetched_at);
        }
        fetched_at += 1;
    }
}

async fn prune_snapshots(tx: &mut Transaction<'_, Postgres>, bucket: &str) -> TierlistResult<()> {
    sqlx::query!(
        r#"
        DELETE FROM tierlist.tierlist_snapshots
         WHERE id IN (
            SELECT id
              FROM tierlist.tierlist_snapshots
             WHERE bucket = $1
             ORDER BY fetched_at DESC, id DESC
             OFFSET $2
         )
        "#,
        bucket,
        SNAPSHOT_RETENTION_PER_BUCKET,
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn insert_snapshot_heroes(
    tx: &mut Transaction<'_, Postgres>,
    snapshot_id: i64,
    stats: &[HeroStats],
) -> TierlistResult<()> {
    for chunk in stats.chunks(HERO_INSERT_CHUNK) {
        sqlx::query(
            r#"
            INSERT INTO tierlist.tierlist_snapshot_heroes
                (snapshot_id, hero_id, matches, wins, losses, winrate)
            SELECT $1::BIGINT, hero.hero_id, hero.matches, hero.wins, hero.losses, hero.winrate
              FROM UNNEST($2::BIGINT[], $3::BIGINT[], $4::BIGINT[], $5::BIGINT[], $6::FLOAT8[])
                AS hero(hero_id, matches, wins, losses, winrate)
            "#,
        )
        .bind(snapshot_id)
        .bind(chunk.iter().map(|s| s.hero_id).collect::<Vec<_>>())
        .bind(chunk.iter().map(|s| s.matches).collect::<Vec<_>>())
        .bind(chunk.iter().map(|s| s.wins).collect::<Vec<_>>())
        .bind(chunk.iter().map(|s| s.losses).collect::<Vec<_>>())
        .bind(chunk.iter().map(|s| s.winrate).collect::<Vec<_>>())
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn insert_snapshot_bundle(
    tx: &mut Transaction<'_, Postgres>,
    bucket: &str,
    patch: &AppliedPatch,
    fetched_at: i64,
    stats: &[HeroStats],
) -> TierlistResult<Value> {
    let snapshot_ts = allocate_fetched_at(tx, bucket, fetched_at).await?;
    let patch_at = unix_to_utc(patch.unix)?;
    let snapshot_at = unix_to_utc(snapshot_ts)?;
    let row = sqlx::query!(
        r#"
        INSERT INTO tierlist.tierlist_snapshots
            (bucket, patch_id, patch_at, fetched_at, patch_manual)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
        bucket,
        patch.id,
        patch_at,
        snapshot_at,
        patch.manual,
    )
    .fetch_one(&mut **tx)
    .await?;
    let snapshot_id = row.id;
    insert_snapshot_heroes(tx, snapshot_id, stats).await?;
    prune_snapshots(tx, bucket).await?;
    Ok(json!({
        "snapshot_id": snapshot_id,
        "bucket": bucket,
        "fetched_at": snapshot_ts,
        "heroes": stats.len(),
    }))
}

#[cfg(all(test, feature = "testing"))]
async fn insert_snapshot_bundle_per_row(
    tx: &mut Transaction<'_, Postgres>,
    bucket: &str,
    patch: &AppliedPatch,
    fetched_at: i64,
    stats: &[HeroStats],
) -> TierlistResult<Value> {
    let snapshot_ts = allocate_fetched_at(tx, bucket, fetched_at).await?;
    let patch_at = unix_to_utc(patch.unix)?;
    let snapshot_at = unix_to_utc(snapshot_ts)?;
    let row = sqlx::query!(
        r#"
        INSERT INTO tierlist.tierlist_snapshots
            (bucket, patch_id, patch_at, fetched_at, patch_manual)
        VALUES ($1, $2, $3, $4, $5)
        RETURNING id
        "#,
        bucket,
        patch.id,
        patch_at,
        snapshot_at,
        patch.manual,
    )
    .fetch_one(&mut **tx)
    .await?;
    let snapshot_id = row.id;
    for s in stats {
        sqlx::query!(
            r#"
            INSERT INTO tierlist.tierlist_snapshot_heroes
                (snapshot_id, hero_id, matches, wins, losses, winrate)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
            snapshot_id,
            s.hero_id,
            s.matches,
            s.wins,
            s.losses,
            s.winrate,
        )
        .execute(&mut **tx)
        .await?;
    }
    prune_snapshots(tx, bucket).await?;
    Ok(json!({
        "snapshot_id": snapshot_id,
        "bucket": bucket,
        "fetched_at": snapshot_ts,
        "heroes": stats.len(),
    }))
}

async fn load_active_hero_ids(pool: &PgPool) -> TierlistResult<std::collections::HashSet<i64>> {
    let rows = sqlx::query!(
        r#"
        SELECT hero_id
          FROM tierlist.deadlock_heroes
         WHERE is_active = TRUE
        "#
    )
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(|row| row.hero_id).collect())
}

async fn insert_refresh_results(
    pool: &PgPool,
    patch: &AppliedPatch,
    fetched_at: i64,
    bucket_results: &[(&str, Vec<HeroStats>)],
) -> TierlistResult<Vec<Value>> {
    let mut tx = pool.begin().await?;
    let mut inserted = Vec::new();
    for (bucket, stats) in bucket_results {
        inserted.push(insert_snapshot_bundle(&mut tx, bucket, patch, fetched_at, stats).await?);
    }
    tx.commit().await?;
    Ok(inserted)
}

pub async fn refresh_once(app: &SharedApp) -> Result<Value, RefreshError> {
    let _guard = app.refresh_lock.lock().await;

    let settings = read_settings(&app.pool)
        .await
        .map_err(|e| RefreshError::Fatal(e.to_string()))?;

    let CurrentPatch {
        id: patch_id,
        unix: fetched_patch_unix,
        skipped,
    } = fetch_current_patch(app).await?;
    let patch = apply_override(patch_id, fetched_patch_unix, settings.patch_override_unix);
    let fetched_at = now_ts();

    let untracked = take_over_new_heroes(app).await;
    let known: std::collections::HashSet<i64> = load_active_hero_ids(&app.pool)
        .await
        .map_err(|e| RefreshError::Fatal(e.to_string()))?;

    let mut bucket_results: Vec<(&str, Vec<HeroStats>)> = Vec::new();
    let mut dropped_ids = std::collections::BTreeSet::new();
    for (bucket, min_badge, max_badge) in BUCKETS {
        let fetched = fetch_hero_stats(app, *min_badge, *max_badge, patch.unix, None).await?;
        dropped_ids.extend(
            fetched
                .iter()
                .map(|s| s.hero_id)
                .filter(|id| untracked.contains(id)),
        );
        let stats: Vec<HeroStats> = fetched
            .into_iter()
            .filter(|s| known.contains(&s.hero_id))
            .collect();
        bucket_results.push((bucket, stats));
    }
    if !dropped_ids.is_empty() {
        tracing::warn!(
            ?dropped_ids,
            "Tierlist: Statistiken spielbarer Helden ohne Eintrag verworfen"
        );
    }

    let inserted = insert_refresh_results(&app.pool, &patch, fetched_at, &bucket_results)
        .await
        .map_err(|e| RefreshError::Fatal(e.to_string()))?;
    *app.skipped_posts.write().await = Some(skipped);

    let AppliedPatch {
        id: patch_id,
        unix: patch_unix,
        ..
    } = patch;
    tracing::info!(%patch_id, patch_unix, buckets = inserted.len(), "Tierlist-Refresh abgeschlossen");
    Ok(json!({
        "ok": true,
        "patch_id": patch_id,
        "patch_unix": patch_unix,
        "fetched_at": fetched_at,
        "snapshots": inserted,
    }))
}

/// Hintergrund-Loop: refresh, dann Intervall aus den Settings schlafen.
pub async fn refresh_loop(app: SharedApp) {
    loop {
        match refresh_once(&app).await {
            Ok(_) => {}
            Err(RefreshError::Retryable(msg)) => {
                tracing::warn!(%msg, "Tierlist-Refresh übersprungen (retryable)");
            }
            Err(RefreshError::Fatal(msg)) => {
                tracing::error!(%msg, "Tierlist-Refresh fehlgeschlagen");
            }
        }
        let interval = read_settings(&app.pool)
            .await
            .map(|s| s.refresh_interval_seconds)
            .unwrap_or(crate::settings::REFRESH_DEFAULT_SECONDS)
            .max(1) as u64;
        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(source: &str, title: &str, pub_date: &str) -> Value {
        json!({"source": source, "title": title, "pub_date": pub_date})
    }

    #[test]
    fn newest_game_patch_wins_over_events_and_other_modes() {
        let feed = json!([
            post("forum", "09-29-2026", "2026-10-15T03:12:00Z"),
            post(
                "steam",
                "Halloween 2026 + Gameplay Update",
                "2026-10-30T20:51:49Z"
            ),
            post(
                "steam",
                " Minor Update - 11-30-2026",
                "2026-11-30T15:23:43Z"
            ),
            post(
                "steam",
                "Holiday Greetings from NYC",
                "2026-12-10T20:23:21Z"
            ),
            post(
                "steam",
                "Street Brawl Hotfix - 12-19-2026",
                "2026-12-20T04:47:53Z"
            ),
        ]);
        let Ok(patch) = select_patch(&feed) else {
            panic!("patch expected");
        };
        assert_eq!(patch.id, "2026-11-30T15:23:43Z");
        let titles: Vec<&str> = patch.skipped.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Street Brawl Hotfix - 12-19-2026",
                "Holiday Greetings from NYC"
            ]
        );
    }

    #[test]
    fn feed_without_a_game_patch_is_an_error() {
        let feed = json!([post("steam", "Holiday Greetings", "2026-12-10T20:23:21Z")]);
        assert!(select_patch(&feed).is_err());
        assert!(select_patch(&json!([])).is_err());
        assert!(select_patch(&json!({"error": "x"})).is_err());
    }

    #[test]
    fn override_sets_date_and_manual_flag_together() {
        for unset in [None, Some(0)] {
            let patch = apply_override("p".to_string(), 100, unset);
            assert_eq!((patch.unix, patch.manual), (100, false), "{unset:?}");
        }
        for by_hand in [50, 100] {
            let patch = apply_override("p".to_string(), 100, Some(by_hand));
            assert_eq!((patch.unix, patch.manual), (by_hand, true));
        }
    }

    #[test]
    fn stats_normalisierung_mit_aliassen_und_ableitungen() {
        let payload = json!({
            "data": [
                {"heroId": 1, "wins": 60, "losses": 40},
                {"hero_id": 2, "matches": 100, "wins": 55, "losses": 45, "winrate": 0.55},
                {"hero_id": 3},
                "kein-objekt"
            ]
        });
        let mut stats = normalize_hero_stats(&payload);
        stats.sort_by_key(|s| s.hero_id);
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].matches, 100);
        assert_eq!(stats[0].winrate, 60.0);
        // winrate <= 1.0 wird als Anteil interpretiert und ×100 genommen
        assert_eq!(stats[1].winrate, 55.0);
    }
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;

    type StoredHero = (i64, i64, i64, i64, i64, f64);

    fn hero_stats(count: i64) -> Vec<HeroStats> {
        (0..count)
            .rev()
            .map(|hero_id| HeroStats {
                hero_id,
                matches: hero_id * 3,
                wins: hero_id,
                losses: hero_id * 2,
                winrate: py_round4(hero_id as f64 / 7.0),
            })
            .collect()
    }

    async fn stored_heroes(pool: &PgPool) -> Result<Vec<StoredHero>, sqlx::Error> {
        sqlx::query_as(
            r#"
            SELECT snapshot_id, hero_id, matches, wins, losses, winrate
              FROM tierlist.tierlist_snapshot_heroes
             ORDER BY snapshot_id, hero_id
            "#,
        )
        .fetch_all(pool)
        .await
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn chunked_snapshot_insert_matches_per_row_oracle(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let batched_db = dl_central_db::testing::test_pool().await?;
        let per_row_db = dl_central_db::testing::test_pool().await?;
        let patch = apply_override("patch".to_string(), 1_767_225_600, None);
        let fetched_at = patch.unix + 60;

        for count in [501, 500, 0, 501] {
            let stats = hero_stats(count);
            let mut batched_tx = batched_db.pool().begin().await?;
            let batched =
                insert_snapshot_bundle(&mut batched_tx, "all", &patch, fetched_at, &stats).await?;
            batched_tx.commit().await?;

            let mut per_row_tx = per_row_db.pool().begin().await?;
            let per_row =
                insert_snapshot_bundle_per_row(&mut per_row_tx, "all", &patch, fetched_at, &stats)
                    .await?;
            per_row_tx.commit().await?;

            assert_eq!(serde_json::to_vec(&batched)?, serde_json::to_vec(&per_row)?);
        }

        let stored = stored_heroes(batched_db.pool()).await?;
        assert_eq!(stored.len(), 1502);
        assert_eq!(stored, stored_heroes(per_row_db.pool()).await?);
        Ok(())
    }
}
