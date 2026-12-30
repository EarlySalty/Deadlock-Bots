//! Lesende Analytics-Routen (`/api/...`) — Port der Dashboard-Reads.
//!
//! Reine DB-Reads, session-gegatet über [`DashboardApp::guard_read`].
//! Discord-IDs bleiben JSON-Strings; Namen stammen aus dem aktuellen
//! Broker-Cache und der gespeicherten Namenshistorie.

use std::collections::{HashMap, HashSet};

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Duration, Utc};
use dl_central_db::PRIVACY_HIDDEN_PREDICATE;
use dl_core::pyfloat::py_round;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::{i64_to_i32, DashboardDbResult};
use crate::names::{
    discord_id_json, display_name_or_default, resolve_with_history, search_users, NameResolver,
};
use crate::web::{err_text, invalid_input, ok_json, DashboardApp};

// ── Parameter-Helfer (Fehlertexte wortgleich) ───────────────────────────────

fn parse_limit(params: &HashMap<String, String>, default: i64, max: i64) -> Result<i64, Response> {
    match params.get("limit").map(|s| s.trim()) {
        None | Some("") => Ok(default),
        Some(raw) => match raw.parse::<i64>() {
            Ok(n) if n > 0 => Ok(n.min(max)),
            _ => Err(invalid_input(&format!(
                "limit must be a positive integer (max {max})"
            ))),
        },
    }
}

/// `guild_id`-Parameter → Filter. Fehlt/leer/0 ⇒ kein Filter (wie Pythons
/// `guild_id if guild_id else None`).
fn parse_guild_filter(params: &HashMap<String, String>) -> Result<Option<i64>, Response> {
    match params.get("guild_id").map(|s| s.trim()) {
        None | Some("") => Ok(None),
        Some(raw) => raw
            .parse::<i64>()
            .map(|v| (v != 0).then_some(v))
            .map_err(|_| invalid_input("guild_id must be an integer")),
    }
}

pub(crate) fn main_guild() -> i64 {
    dl_squads::lagebild::MAIN_GUILD_ID as i64
}

pub(crate) fn server_guild(params: &HashMap<String, String>) -> Result<i64, Response> {
    Ok(parse_guild_filter(params)?.unwrap_or_else(main_guild))
}

const DEFAULT_VOICE_RANGE_DAYS: i64 = 14;

// ── /api/member-events ──────────────────────────────────────────────────────

pub(crate) async fn load_member_events(
    pool: &PgPool,
    guild: Option<i64>,
    event_filter: Option<&str>,
    limit: i64,
) -> DashboardDbResult<Value> {
    let rows = sqlx::query!(
            r#"
            SELECT id, user_id, guild_id, event_type,
                   to_char(occurred_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "timestamp?",
                   display_name,
                   to_char(account_created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "account_created_at?",
                   join_position,
                   metadata::text AS "metadata?"
              FROM activity.member_events
             WHERE ($1::BIGINT IS NULL OR guild_id = $1)
               AND ($2::TEXT IS NULL OR event_type = $2)
             ORDER BY occurred_at DESC NULLS LAST
             LIMIT $3
            "#,
            guild,
            event_filter,
            limit,
        )
        .fetch_all(pool);
    let count_rows = sqlx::query!(
        r#"
            SELECT event_type, COUNT(*) AS "count!"
              FROM activity.member_events
             WHERE ($1::BIGINT IS NULL OR guild_id = $1)
               AND ($2::TEXT IS NULL OR event_type = $2)
             GROUP BY event_type
             ORDER BY COUNT(*) DESC
            "#,
        guild,
        event_filter,
    )
    .fetch_all(pool);
    let (rows, count_rows) = tokio::try_join!(rows, count_rows)?;
    let events: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.id,
                "user_id": discord_id_json(row.user_id),
                "guild_id": discord_id_json(row.guild_id),
                "event_type": row.event_type,
                "timestamp": row.timestamp,
                "display_name": row.display_name,
                "account_created_at": row.account_created_at,
                "join_position": row.join_position,
                "metadata": row.metadata,
            })
        })
        .collect();

    let mut counts = Map::new();
    for row in count_rows {
        counts.insert(row.event_type, json!(row.count));
    }

    let cutoff = Utc::now() - Duration::days(7);
    let recent_joins = sqlx::query_scalar!(
        r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.member_events
             WHERE event_type = 'join'
               AND occurred_at >= $2
               AND ($1::BIGINT IS NULL OR guild_id = $1)
            "#,
        guild,
        cutoff,
    )
    .fetch_one(pool);
    let recent_leaves = sqlx::query_scalar!(
        r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.member_events
             WHERE event_type = 'leave'
               AND occurred_at >= $2
               AND ($1::BIGINT IS NULL OR guild_id = $1)
            "#,
        guild,
        cutoff,
    )
    .fetch_one(pool);
    let (recent_joins, recent_leaves) = tokio::try_join!(recent_joins, recent_leaves)?;

    Ok(json!({
        "events": events,
        "summary": {
            "total_events": events.len(),
            "event_counts": counts,
            "recent_joins_7d": recent_joins,
            "recent_leaves_7d": recent_leaves,
        },
    }))
}

pub async fn member_events(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let limit = match parse_limit(&params, 50, 200) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let event_filter = params
        .get("type")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let result = load_member_events(app.pool(), Some(guild), event_filter.as_deref(), limit).await;

    match result {
        Ok(payload) => ok_json(payload),
        Err(err) => {
            tracing::error!(%err, "member_events fehlgeschlagen");
            err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            )
        }
    }
}

// ── /api/message-activity ───────────────────────────────────────────────────

struct MaRow {
    user_id: i64,
    guild_id: Option<i64>,
    channel_id: Option<i64>,
    message_count: i64,
    last_message_at: Option<String>,
    first_message_at: Option<String>,
}

struct MaSummary {
    total_users: i64,
    total_messages: Option<i64>,
    avg: Option<f64>,
}

pub async fn message_activity(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    message_activity_data(&app, params, app.names().as_ref()).await
}

pub(crate) async fn message_activity_data(
    app: &DashboardApp,
    params: HashMap<String, String>,
    names: &dyn NameResolver,
) -> Response {
    let limit = match parse_limit(&params, 20, 100) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let days = match parse_capped(
        &params,
        "days",
        0,
        CHAT_WINDOW_MAX_DAYS,
        "Der Zeitraum muss eine Zahl ab 1 sein.",
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };

    let read: DashboardDbResult<(Vec<MaRow>, MaSummary)> = async {
        if days > 0 {
            let cutoff = Utc::now() - Duration::days(days);
            return Ok(load_windowed_chat(app.pool(), guild, cutoff, limit).await?);
        }
        let rows = sqlx::query!(
            r#"
            SELECT user_id, guild_id, channel_id, COALESCE(message_count, 0)::BIGINT AS "message_count!",
                   to_char(last_message_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_message_at?",
                   to_char(first_message_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "first_message_at?"
              FROM activity.message_activity
             WHERE ($1::BIGINT IS NULL OR guild_id = $1)
             ORDER BY message_count DESC
             LIMIT $2
            "#,
            Some(guild),
            limit,
        )
        .fetch_all(app.pool());

        let summary = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "total_users!",
                   SUM(message_count)::BIGINT AS "total_messages?",
                   AVG(message_count)::DOUBLE PRECISION AS "avg?"
              FROM activity.message_activity
             WHERE ($1::BIGINT IS NULL OR guild_id = $1)
            "#,
            Some(guild),
        )
        .fetch_one(app.pool());
        let (rows, summary) = tokio::try_join!(rows, summary)?;
        let rows = rows
            .into_iter()
            .map(|row| MaRow {
                user_id: row.user_id,
                guild_id: Some(row.guild_id),
                channel_id: row.channel_id,
                message_count: row.message_count,
                last_message_at: row.last_message_at,
                first_message_at: row.first_message_at,
            })
            .collect::<Vec<_>>();
        Ok((
            rows,
            MaSummary {
                total_users: summary.total_users,
                total_messages: summary.total_messages,
                avg: summary.avg,
            },
        ))
    }
    .await;

    let (rows, summary) = match read {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(%err, "message_activity fehlgeschlagen");
            return err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            );
        }
    };

    let ids: Vec<u64> = rows
        .iter()
        .filter_map(|r| u64::try_from(r.user_id).ok())
        .collect();
    let names = resolve_with_history(app.pool(), names, Some(guild), &ids).await;

    let users: Vec<Value> = rows
        .iter()
        .map(|r| {
            let uid = u64::try_from(r.user_id).unwrap_or(0);
            json!({
                "user_id": discord_id_json(r.user_id),
                "display_name": display_name_or_default(&names, uid),
                "guild_id": r.guild_id.map(discord_id_json),
                "channel_id": r.channel_id.map(discord_id_json),
                "message_count": r.message_count,
                "last_message_at": r.last_message_at,
                "first_message_at": r.first_message_at,
            })
        })
        .collect();

    // avg_per_user: round(avg, 1), aber 0 (Integer) wenn leer/0 — wie Python.
    let avg_value = match summary.avg {
        Some(a) if a != 0.0 => json!(py_round(a, 1)),
        _ => json!(0),
    };

    ok_json(json!({
        "top_users": users,
        "summary": {
            "total_users": summary.total_users,
            "total_messages": summary.total_messages,
            "avg_per_user": avg_value,
        },
    }))
}

const CHAT_WINDOW_MAX_DAYS: i64 = 90;

async fn load_windowed_chat(
    pool: &PgPool,
    guild: i64,
    cutoff: DateTime<Utc>,
    limit: i64,
) -> sqlx::Result<(Vec<MaRow>, MaSummary)> {
    let sql = format!(
        "WITH per_user AS ( \
             SELECT m.user_id, m.guild_id, COUNT(*) AS message_count, \
                    MIN(m.occurred_at) AS first_at, MAX(m.occurred_at) AS last_at \
               FROM activity.message_metadata_events m \
              WHERE m.occurred_at >= $1 AND m.guild_id = $2 \
                AND NOT EXISTS (SELECT 1 FROM core.user_privacy \
                                 WHERE user_id = m.user_id AND {PRIVACY_HIDDEN_PREDICATE}) \
                AND NOT EXISTS (SELECT 1 FROM activity.guild_member_directory d \
                                 WHERE d.guild_id = m.guild_id AND d.user_id = m.user_id AND d.is_bot) \
              GROUP BY m.user_id, m.guild_id \
         ) \
         SELECT user_id, guild_id, message_count, \
                to_char(last_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), \
                to_char(first_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), \
                COUNT(*) OVER (), (SUM(message_count) OVER ())::BIGINT \
           FROM per_user \
          ORDER BY message_count DESC, user_id \
          LIMIT $3"
    );
    let found =
        sqlx::query_as::<_, (i64, i64, i64, Option<String>, Option<String>, i64, i64)>(&sql)
            .bind(cutoff)
            .bind(guild)
            .bind(limit)
            .fetch_all(pool)
            .await?;
    let total_users = found.first().map_or(0, |row| row.5);
    let total_messages = found.first().map(|row| row.6);
    let summary = MaSummary {
        total_users,
        total_messages,
        avg: total_messages
            .filter(|_| total_users > 0)
            .map(|total| total as f64 / total_users as f64),
    };
    let rows = found
        .into_iter()
        .map(|row| MaRow {
            user_id: row.0,
            guild_id: Some(row.1),
            channel_id: None,
            message_count: row.2,
            last_message_at: row.3,
            first_message_at: row.4,
        })
        .collect();
    Ok((rows, summary))
}

const LEAVE_WINDOW_DAYS: i64 = 30;

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct LeaveTiming {
    total: i64,
    never_active: i64,
    under_day: i64,
    under_month: i64,
    under_half_year: i64,
    under_year: i64,
    over_year: i64,
    unknown: i64,
}

async fn load_leave_timing(
    pool: &PgPool,
    guild: i64,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<LeaveTiming> {
    let sql = format!(
        "WITH leavers AS ( \
             SELECT l.occurred_at - COALESCE( \
                        (SELECT MAX(j.occurred_at) FROM activity.member_events j \
                          WHERE j.user_id = l.user_id AND j.guild_id = l.guild_id \
                            AND j.event_type = 'join' AND j.occurred_at <= l.occurred_at), \
                        (SELECT d.joined_at FROM activity.guild_member_directory d \
                          WHERE d.guild_id = l.guild_id AND d.user_id = l.user_id \
                            AND d.joined_at <= l.occurred_at)) AS stayed, \
                    NOT EXISTS (SELECT 1 FROM activity.message_activity m \
                                 WHERE m.user_id = l.user_id AND m.guild_id = l.guild_id) \
                    AND NOT EXISTS (SELECT 1 FROM activity.message_metadata_events e \
                                     WHERE e.user_id = l.user_id AND e.guild_id = l.guild_id) \
                    AND NOT EXISTS (SELECT 1 FROM activity.voice_session_log v \
                                     WHERE v.user_id = l.user_id AND v.guild_id = l.guild_id) \
                    AND NOT EXISTS (SELECT 1 FROM activity.voice_metadata_events w \
                                     WHERE w.user_id = l.user_id AND w.guild_id = l.guild_id) \
                    AND NOT EXISTS (SELECT 1 FROM activity.journey_user_state s \
                                     WHERE s.user_id = l.user_id AND s.guild_id = l.guild_id \
                                       AND (s.first_voice_at IS NOT NULL OR s.first_message_at IS NOT NULL)) AS silent \
               FROM activity.member_events l \
              WHERE l.guild_id = $1 AND l.event_type = 'leave' AND l.occurred_at >= $2 \
                AND NOT EXISTS (SELECT 1 FROM core.user_privacy \
                                 WHERE user_id = l.user_id AND {PRIVACY_HIDDEN_PREDICATE}) \
                AND NOT EXISTS (SELECT 1 FROM activity.guild_member_directory b \
                                 WHERE b.guild_id = l.guild_id AND b.user_id = l.user_id AND b.is_bot) \
         ) \
         SELECT COUNT(*) AS total, \
                COUNT(*) FILTER (WHERE silent) AS never_active, \
                COUNT(*) FILTER (WHERE stayed < interval '1 day') AS under_day, \
                COUNT(*) FILTER (WHERE stayed >= interval '1 day' AND stayed < interval '30 days') AS under_month, \
                COUNT(*) FILTER (WHERE stayed >= interval '30 days' AND stayed < interval '180 days') AS under_half_year, \
                COUNT(*) FILTER (WHERE stayed >= interval '180 days' AND stayed < interval '365 days') AS under_year, \
                COUNT(*) FILTER (WHERE stayed >= interval '365 days') AS over_year, \
                COUNT(*) FILTER (WHERE stayed IS NULL) AS unknown \
           FROM leavers"
    );
    sqlx::query_as::<_, LeaveTiming>(&sql)
        .bind(guild)
        .bind(cutoff)
        .fetch_one(pool)
        .await
}

pub async fn leave_timing(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    leave_timing_data(&app, params).await
}

pub(crate) async fn leave_timing_data(
    app: &DashboardApp,
    params: HashMap<String, String>,
) -> Response {
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let cutoff = Utc::now() - Duration::days(LEAVE_WINDOW_DAYS);
    match load_leave_timing(app.pool(), guild, cutoff).await {
        Ok(timing) => ok_json(json!({
            "days": LEAVE_WINDOW_DAYS,
            "total": timing.total,
            "never_active": timing.never_active,
            "stayed": {
                "under_day": timing.under_day,
                "under_month": timing.under_month,
                "under_half_year": timing.under_half_year,
                "under_year": timing.under_year,
                "over_year": timing.over_year,
                "unknown": timing.unknown,
            },
        })),
        Err(err) => {
            tracing::error!(%err, "leave_timing fehlgeschlagen");
            err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            )
        }
    }
}

// ── /api/leave-surveys (Admin-Übersicht) ────────────────────────────────────

/// Parst `web_payload` wie `_parse_leave_survey_json`: JSON → Wert, sonst Null.
fn parse_survey_json(raw: Option<String>) -> Value {
    match raw {
        None => Value::Null,
        Some(text) if text.trim().is_empty() => Value::Null,
        Some(text) => serde_json::from_str::<Value>(&text).unwrap_or(Value::Null),
    }
}

pub async fn leave_surveys(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let result: DashboardDbResult<Value> = async {
        let totals = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "total!",
                   COALESCE(SUM(CASE WHEN responded_at IS NOT NULL THEN 1 ELSE 0 END), 0)::BIGINT AS "responded!",
                   COALESCE(SUM(CASE WHEN web_submitted_at IS NOT NULL THEN 1 ELSE 0 END), 0)::BIGINT AS "web!"
              FROM activity.member_leave_surveys
             WHERE guild_id = $1
            "#,
            guild
        )
        .fetch_one(app.pool());

        let user_bucket_rows = sqlx::query!(
            r#"
            SELECT COALESCE(NULLIF(user_bucket, ''), 'unknown') AS "bucket!",
                   COUNT(*) AS "count!"
              FROM activity.member_leave_surveys
             WHERE guild_id = $1
             GROUP BY COALESCE(NULLIF(user_bucket, ''), 'unknown')
             ORDER BY 1 ASC
            "#,
            guild
        )
        .fetch_all(app.pool());

        let dm_rows = sqlx::query!(
            r#"
            SELECT COALESCE(NULLIF(dm_status, ''), 'unknown') AS "status!",
                   COUNT(*) AS "count!"
              FROM activity.member_leave_surveys
             WHERE guild_id = $1
             GROUP BY COALESCE(NULLIF(dm_status, ''), 'unknown')
             ORDER BY 1 ASC
            "#,
            guild
        )
        .fetch_all(app.pool());
        let (totals, user_bucket_rows, dm_rows) =
            tokio::try_join!(totals, user_bucket_rows, dm_rows)?;
        let mut by_user_bucket = Map::new();
        for row in user_bucket_rows {
            by_user_bucket.insert(row.bucket, json!(row.count));
        }
        let mut by_dm_status = Map::new();
        for row in dm_rows {
            by_dm_status.insert(row.status, json!(row.count));
        }

        let by_reason = sqlx::query!(
            r#"
            SELECT COALESCE(NULLIF(reason_code, ''), 'unknown') AS "reason_code!",
                   COUNT(*) AS "count!"
              FROM activity.member_leave_surveys
             WHERE guild_id = $1
             GROUP BY COALESCE(NULLIF(reason_code, ''), 'unknown')
             ORDER BY COUNT(*) DESC, 1 ASC
            "#,
            guild
        )
        .fetch_all(app.pool());

        let recent = sqlx::query!(
            r#"
            SELECT display_name, survey_token, user_bucket, reason_code,
                   follow_up_question, follow_up_text, extra_text,
                   EXTRACT(EPOCH FROM web_submitted_at)::BIGINT AS "web_submitted_at?",
                   web_payload::text AS "web_payload?",
                   EXTRACT(EPOCH FROM left_at)::BIGINT AS "left_at!",
                   EXTRACT(EPOCH FROM responded_at)::BIGINT AS "responded_at?"
              FROM activity.member_leave_surveys
             WHERE guild_id = $1
               AND (responded_at IS NOT NULL OR web_submitted_at IS NOT NULL)
             ORDER BY COALESCE(web_submitted_at, responded_at) DESC, id DESC
             LIMIT 30
            "#,
            guild
        )
        .fetch_all(app.pool());
        let (by_reason, recent) = tokio::try_join!(by_reason, recent)?;
        let by_reason = by_reason
            .into_iter()
            .map(|row| json!({ "reason_code": row.reason_code, "count": row.count }))
            .collect::<Vec<_>>();
        let recent = recent
            .into_iter()
            .map(|row| {
                json!({
                    "display_name": row.display_name,
                    "survey_token": row.survey_token,
                    "user_bucket": row.user_bucket,
                    "reason_code": row.reason_code,
                    "follow_up_question": row.follow_up_question,
                    "follow_up_text": row.follow_up_text,
                    "extra_text": row.extra_text,
                    "web_submitted_at": row.web_submitted_at,
                    "web_payload": parse_survey_json(row.web_payload),
                    "left_at": row.left_at,
                    "responded_at": row.responded_at,
                })
            })
            .collect::<Vec<_>>();

            let total = totals.total;
            let responded = totals.responded;
            let web = totals.web;
            let rate = |count: i64| -> Value {
                if total > 0 {
                    json!(count as f64 / total as f64)
                } else {
                    json!(0)
                }
            };

            Ok(json!({
                "totals": {
                    "total": total,
                    "by_user_bucket": by_user_bucket,
                    "by_dm_status": by_dm_status,
                },
                "response_rate": {
                    "dm": { "count": responded, "rate": rate(responded) },
                    "web": { "count": web, "rate": rate(web) },
                },
                "by_reason": by_reason,
                "recent": recent,
            }))
    }
    .await;

    match result {
        Ok(payload) => ok_json(payload),
        Err(err) => {
            tracing::error!(%err, "leave_surveys fehlgeschlagen");
            err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            )
        }
    }
}

// ── /api/co-player-network ──────────────────────────────────────────────────

/// Überschneidungen abgeschlossener Voice-Aufenthalte im selben Kanal.
/// `range_agg` vereinigt doppelte/überlappende Aufzeichnungen eines Paars,
/// sodass weder bidirektionale Einträge noch doppelte Logs Zeit aufblasen.
const CO_PLAYER_SQL: &str = r#"
WITH windowed AS (
    SELECT user_id, guild_id, channel_id,
           GREATEST(started_at, $1) AS started_at,
           LEAST(ended_at, $2) AS ended_at
      FROM activity.voice_session_log
     WHERE ended_at > $1 AND started_at < $2 AND ended_at > started_at
       AND guild_id IS NOT NULL AND channel_id IS NOT NULL
), recent AS MATERIALIZED (
    SELECT windowed.*, bucket
      FROM windowed
      CROSS JOIN LATERAL generate_series(
          date_trunc('day', started_at AT TIME ZONE 'UTC'),
          (ended_at AT TIME ZONE 'UTC') - interval '1 microsecond', interval '1 day'
      ) AS bucket
), paired AS (
    SELECT a.user_id AS source, b.user_id AS target,
           range_agg(tstzrange(GREATEST(a.started_at, b.started_at),
                              LEAST(a.ended_at, b.ended_at), '[)')) AS shared_intervals
      FROM recent a
      JOIN recent b ON a.guild_id = b.guild_id AND a.channel_id = b.channel_id
                   AND a.bucket = b.bucket
                   AND a.user_id < b.user_id
                   AND a.started_at < b.ended_at AND b.started_at < a.ended_at
     WHERE ($3::BIGINT IS NULL OR a.user_id = $3 OR b.user_id = $3)
     GROUP BY a.user_id, b.user_id
)
SELECT source, target,
       SUM(EXTRACT(EPOCH FROM (upper(span) - lower(span))))::BIGINT AS shared_seconds,
       to_char(MAX(upper(span)) AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"') AS last_played
  FROM paired CROSS JOIN LATERAL unnest(shared_intervals) AS span
 GROUP BY source, target
 ORDER BY shared_seconds DESC, source, target
 LIMIT $4
"#;

fn parse_user_filter(params: &HashMap<String, String>) -> Result<Option<i64>, Response> {
    match params
        .get("user_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        None => Ok(None),
        Some(raw) => match raw.parse::<i64>() {
            Ok(id) if id > 0 => Ok(Some(id)),
            _ => Err(err_text(400, "Bitte eine gültige Discord-ID auswählen.")),
        },
    }
}

pub async fn co_player_network(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let limit = match parse_limit(&params, 50, 200) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let days = match parse_capped(&params, "range", 30, 90, "Zeitraum: 1 bis 90 Tage.") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let user_id = match parse_user_filter(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let now = Utc::now();
    let rows = match sqlx::query_as::<_, (i64, i64, i64, String)>(CO_PLAYER_SQL)
        .bind(now - Duration::days(days))
        .bind(now)
        .bind(user_id)
        .bind(limit)
        .fetch_all(app.pool())
        .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "Gemeinsame Voice-Zeit konnte nicht geladen werden");
            return err_text(500, "Gemeinsame Voice-Zeit ist gerade nicht verfügbar.");
        }
    };
    let mut ids: Vec<u64> = rows
        .iter()
        .flat_map(|(a, b, _, _)| [*a, *b])
        .filter_map(|id| u64::try_from(id).ok())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let names = resolve_with_history(app.pool(), app.names().as_ref(), None, &ids).await;
    let nodes: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "id": id.to_string(), "name": display_name_or_default(&names, *id),
            })
        })
        .collect();
    let links: Vec<Value> = rows
        .into_iter()
        .map(|(source, target, seconds, last_played)| {
            json!({
                "source": discord_id_json(source), "target": discord_id_json(target),
                "shared_seconds": seconds, "minutes": seconds as f64 / 60.0,
                "last_played": last_played,
            })
        })
        .collect();
    ok_json(json!({
        "nodes": nodes, "links": links,
        "meta": {
            "range_days": days, "generated_at": now.to_rfc3339(),
            "returned_edges": links.len(), "total_nodes": ids.len(),
            "source": "voice_session_log", "completed_sessions_only": true,
        },
    }))
}

// ── /api/voice-history ──────────────────────────────────────────────────────

const WEEKDAYS_DE: [&str; 7] = [
    "Sonntag",
    "Montag",
    "Dienstag",
    "Mittwoch",
    "Donnerstag",
    "Freitag",
    "Samstag",
];

fn parse_capped(
    params: &HashMap<String, String>,
    key: &str,
    default: i64,
    max: i64,
    err: &str,
) -> Result<i64, Response> {
    match params.get(key).map(|s| s.trim()) {
        None | Some("") => Ok(default),
        Some(raw) => match raw.parse::<i64>() {
            Ok(n) if n > 0 => Ok(n.min(max)),
            _ => Err(err_text(400, err)),
        },
    }
}

/// `num/den` als Float, sonst Integer-`0` — wie die avg-Felder im Original
/// ( KEIN Runden).
fn div_or_zero(num: i64, den: i64) -> Value {
    if den > 0 {
        json!(num as f64 / den as f64)
    } else {
        json!(0)
    }
}

struct VhDaily {
    day: Option<String>,
    total_seconds: i64,
    sessions: i64,
    users: i64,
}
struct VhTop {
    user_id: i64,
    display_name: Option<String>,
    total_seconds: i64,
    total_points: i64,
    sessions: i64,
}
struct VhBucket {
    bucket: Option<String>,
    total_seconds: i64,
    sessions: i64,
    sum_peak: i64,
}
struct VhRange {
    total_seconds: i64,
    total_points: i64,
    sessions: i64,
    sum_peak: i64,
    active_days: i64,
    last_session: Option<String>,
}
struct VhLifetime {
    total_seconds: i64,
    total_points: i64,
    last_update: Option<String>,
}
struct VhRecent {
    id: i64,
    guild_id: Option<i64>,
    channel_id: Option<i64>,
    channel_name: Option<String>,
    started_at: Option<String>,
    ended_at: Option<String>,
    duration_seconds: i64,
    points: i64,
    peak_users: i64,
    co_player_ids: Option<String>,
}
struct VhUserData {
    range: VhRange,
    lifetime: Option<VhLifetime>,
    lifetime_sessions: i64,
    lifetime_last_session: Option<String>,
    recent: Vec<VhRecent>,
}
struct VhData {
    daily: Vec<VhDaily>,
    top: Vec<VhTop>,
    buckets: Vec<VhBucket>,
    user: Option<VhUserData>,
}

macro_rules! retention_candidates_cte {
    () => {
        r#"
WITH candidates AS (
    SELECT urt.user_id, urt.guild_id,
           EXTRACT(EPOCH FROM urt.last_active_at)::BIGINT AS last_active_at,
           urt.total_active_days, urt.avg_weekly_sessions,
           GREATEST(FLOOR(EXTRACT(EPOCH FROM ($4 - urt.last_active_at)) / 86400)::BIGINT, 0) AS days_inactive,
           msg.delivery_status AS last_message_status,
           EXTRACT(EPOCH FROM msg.sent_at)::BIGINT AS last_message_at,
           EXTRACT(EPOCH FROM urt.last_miss_you_sent_at)::BIGINT AS last_miss_you_sent_at,
           urt.miss_you_count,
           COALESCE(latest.status, 'unknown') AS membership_status,
           latest.seen_at AS membership_checked_at
      FROM activity.user_retention_tracking urt
      LEFT JOIN LATERAL (
          SELECT delivery_status, sent_at FROM activity.user_retention_messages m
           WHERE m.user_id = urt.user_id AND m.guild_id = urt.guild_id
             AND m.message_type = 'miss_you'
           ORDER BY m.sent_at DESC, m.id DESC LIMIT 1
      ) msg ON TRUE
      LEFT JOIN LATERAL (
          SELECT status, seen_at FROM (
              SELECT CASE WHEN present THEN 'present' ELSE 'left' END AS status, synced_at AS seen_at
                FROM activity.guild_member_directory
               WHERE user_id = urt.user_id AND guild_id = urt.guild_id
              UNION ALL
              SELECT CASE event_type WHEN 'join' THEN 'present' WHEN 'ban' THEN 'banned' ELSE 'left' END,
                     occurred_at
                FROM activity.member_events
               WHERE user_id = urt.user_id AND guild_id = urt.guild_id
                 AND event_type IN ('join', 'leave', 'ban')
          ) evidence ORDER BY seen_at DESC, status LIMIT 1
      ) latest ON TRUE
     WHERE urt.avg_weekly_sessions >= $1 AND urt.total_active_days >= $2
       AND urt.last_active_at <= $3 AND urt.opted_out = FALSE
)"#
    };
}

const RETENTION_CANDIDATES_SQL: &str = concat!(
    retention_candidates_cte!(),
    r#"
SELECT to_jsonb(candidates) || jsonb_build_object(
           'user_id', user_id::text, 'guild_id', guild_id::text,
           'present_candidates', COUNT(*) FILTER (WHERE membership_status = 'present') OVER ()
       )
  FROM candidates
 ORDER BY CASE membership_status WHEN 'present' THEN 0 WHEN 'unknown' THEN 1 ELSE 2 END,
          days_inactive DESC, user_id
 LIMIT 50
"#
);

const RETENTION_RECENTLY_AWAY_SQL: &str = concat!(
    retention_candidates_cte!(),
    r#"
SELECT jsonb_build_object(
           'user_id', user_id::text, 'days_inactive', days_inactive,
           'last_active_at', last_active_at
       )
  FROM candidates
 WHERE membership_status = 'present'
   AND guild_id = $5
   AND NOT EXISTS (SELECT 1 FROM core.user_privacy p
                    WHERE p.user_id = candidates.user_id
                      AND (p.opted_out = TRUE OR p.deleted_at IS NOT NULL))
   AND NOT EXISTS (SELECT 1 FROM activity.guild_member_directory b
                    WHERE b.guild_id = $5 AND b.user_id = candidates.user_id
                      AND b.is_bot)
 ORDER BY days_inactive, last_active_at DESC, user_id
 LIMIT 5
"#
);

struct RetentionData {
    total_tracked: i64,
    opted_out: i64,
    regular_active: i64,
    inactive_candidates: i64,
    miss_you_sent: i64,
    feedback_received: i64,
    candidates: Vec<Value>,
    recently_away: Vec<Value>,
}

struct VoiceStatsData {
    tracked_users: i64,
    total_seconds: i64,
    total_points: i64,
    last_update: Option<String>,
    top_time: Vec<Value>,
    top_points: Vec<Value>,
}

async fn load_daily_voice(
    pool: &PgPool,
    guild: Option<i64>,
    cutoff: DateTime<Utc>,
) -> sqlx::Result<Vec<VhDaily>> {
    let daily = sqlx::query!(
        r#"
            SELECT (started_at AT TIME ZONE 'UTC')::date::text AS "day!",
                   COALESCE(SUM(duration_seconds), 0)::BIGINT AS "total_seconds!",
                   COUNT(*) AS "sessions!",
                   COUNT(DISTINCT user_id) AS "users!"
              FROM activity.voice_session_log
             WHERE started_at >= $1
               AND ($2::BIGINT IS NULL OR guild_id = $2)
             GROUP BY (started_at AT TIME ZONE 'UTC')::date
             ORDER BY (started_at AT TIME ZONE 'UTC')::date DESC
            "#,
        cutoff,
        guild,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| VhDaily {
        day: Some(row.day),
        total_seconds: row.total_seconds,
        sessions: row.sessions,
        users: row.users,
    })
    .collect();
    Ok(daily)
}

fn daily_voice_json(daily: &[VhDaily]) -> Vec<Value> {
    daily
        .iter()
        .map(|d| {
            json!({
                "day": d.day,
                "total_seconds": d.total_seconds,
                "sessions": d.sessions,
                "users": d.users,
            })
        })
        .collect()
}

pub async fn voice_history(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    voice_history_data(&app, params, app.names().as_ref()).await
}

pub(crate) async fn voice_history_data(
    app: &DashboardApp,
    params: HashMap<String, String>,
    names: &dyn NameResolver,
) -> Response {
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if let Some(query) = params.get("search") {
        if query.chars().count() > 100 {
            return err_text(400, "Bitte höchstens 100 Zeichen für die Suche eingeben.");
        }
        return match search_users(app.pool(), names, query).await {
            Ok(users) => ok_json(json!({ "users": users, "query": query.trim() })),
            Err(err) => {
                tracing::error!(%err, "Discord-Namenssuche fehlgeschlagen");
                err_text(500, "Die Namenssuche ist gerade nicht verfügbar.")
            }
        };
    }
    let days = match parse_capped(
        &params,
        "range",
        DEFAULT_VOICE_RANGE_DAYS,
        90,
        "Zeitraum: 1 bis 90 Tage.",
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let top_days = match parse_capped(&params, "top_range", days, 90, "Zeitraum: 1 bis 90 Tage.") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let top_limit = match parse_capped(&params, "top", 10, 50, "Anzahl der Plätze: 1 bis 50.") {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let recent_limit = match parse_capped(
        &params,
        "sessions",
        12,
        50,
        "Anzahl der Sitzungen: 1 bis 50.",
    ) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mode = params
        .get("mode")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "hour".to_string());
    if !matches!(mode.as_str(), "hour" | "day" | "week" | "month") {
        return invalid_input("mode must be one of hour, day, week, month");
    }
    let user_id = match parse_user_filter(&params) {
        Ok(value) => value,
        Err(resp) => return resp,
    };
    let scope = user_id.is_none().then_some(guild);
    let now = Utc::now();
    let cutoff = now - Duration::days(days);
    let top_cutoff = now - Duration::days(top_days);
    let mode_sql = mode.clone();

    let read: DashboardDbResult<VhData> = async {
        let daily = load_daily_voice(app.pool(), scope, cutoff);

        let top = sqlx::query!(
            r#"
            SELECT user_id, MAX(display_name) AS "display_name?",
                   COALESCE(SUM(duration_seconds), 0)::BIGINT AS "total_seconds!",
                   COALESCE(SUM(points), 0)::BIGINT AS "total_points!",
                   COUNT(*) AS "sessions!"
              FROM activity.voice_session_log
             WHERE started_at >= $1
               AND ($2::BIGINT IS NULL OR user_id = $2)
               AND ($4::BIGINT IS NULL OR guild_id = $4)
               AND NOT EXISTS (SELECT 1 FROM core.user_privacy p
                                WHERE p.user_id = voice_session_log.user_id
                                  AND (p.opted_out = TRUE OR p.deleted_at IS NOT NULL))
               AND NOT EXISTS (SELECT 1 FROM activity.guild_member_directory b
                                WHERE b.guild_id = voice_session_log.guild_id
                                  AND b.user_id = voice_session_log.user_id AND b.is_bot)
             GROUP BY user_id
             ORDER BY SUM(duration_seconds) DESC, SUM(points) DESC
             LIMIT $3
            "#,
            top_cutoff,
            user_id,
            top_limit,
            scope,
        )
        .fetch_all(app.pool());

        let buckets = sqlx::query!(
            r#"
            WITH source AS (
                SELECT started_at AT TIME ZONE 'UTC' AS utc_started,
                       duration_seconds,
                       COALESCE(peak_users, 0) AS peak_users
                  FROM activity.voice_session_log
                 WHERE started_at >= $2
                   AND ($3::BIGINT IS NULL OR user_id = $3)
                   AND ($4::BIGINT IS NULL OR guild_id = $4)
            ),
            grouped AS (
                SELECT CASE
                        WHEN $1 = 'hour' THEN to_char(utc_started, 'HH24')
                        WHEN $1 = 'day' THEN EXTRACT(DOW FROM utc_started)::INT::TEXT
                        WHEN $1 = 'week' THEN to_char(utc_started, 'IYYY-IW')
                        ELSE to_char(utc_started, 'YYYY-MM')
                       END AS bucket,
                       duration_seconds,
                       peak_users
                  FROM source
            )
            SELECT bucket AS "bucket!",
                   COALESCE(SUM(duration_seconds), 0)::BIGINT AS "total_seconds!",
                   COUNT(*) AS "sessions!",
                   COALESCE(SUM(peak_users), 0)::BIGINT AS "sum_peak!"
              FROM grouped
             GROUP BY bucket
             ORDER BY bucket
            "#,
            mode_sql,
            cutoff,
            user_id,
            scope,
        )
        .fetch_all(app.pool());
        let (daily, top, buckets) = tokio::try_join!(daily, top, buckets)?;
        let top = top
            .into_iter()
            .map(|row| VhTop {
                user_id: row.user_id,
                display_name: row.display_name,
                total_seconds: row.total_seconds,
                total_points: row.total_points,
                sessions: row.sessions,
            })
            .collect();
        let buckets = buckets
            .into_iter()
            .map(|row| VhBucket {
                bucket: Some(row.bucket),
                total_seconds: row.total_seconds,
                sessions: row.sessions,
                sum_peak: row.sum_peak,
            })
            .collect();

        let user = if let Some(uid) = user_id {
            let range_row = sqlx::query!(
                r#"
                SELECT COALESCE(SUM(duration_seconds), 0)::BIGINT AS "total_seconds!",
                       COALESCE(SUM(points), 0)::BIGINT AS "total_points!",
                       COUNT(*) AS "sessions!",
                       COALESCE(SUM(COALESCE(peak_users, 0)), 0)::BIGINT AS "sum_peak!",
                       COUNT(DISTINCT (started_at AT TIME ZONE 'UTC')::date) AS "active_days!",
                       to_char(MAX(ended_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_session?"
                  FROM activity.voice_session_log
                 WHERE started_at >= $1
                   AND user_id = $2
                "#,
                cutoff,
                uid,
            )
            .fetch_one(app.pool());
            let lifetime = sqlx::query!(
                r#"
                SELECT total_seconds, total_points,
                       to_char(last_update AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_update?"
                  FROM voice.voice_stats
                 WHERE user_id = $1
                "#,
                uid,
            )
            .fetch_optional(app.pool());
            let (range_row, lifetime) = tokio::try_join!(range_row, lifetime)?;
            let range = VhRange {
                total_seconds: range_row.total_seconds,
                total_points: range_row.total_points,
                sessions: range_row.sessions,
                sum_peak: range_row.sum_peak,
                active_days: range_row.active_days,
                last_session: range_row.last_session,
            };
            let lifetime = lifetime
                .map(|row| VhLifetime {
                    total_seconds: row.total_seconds,
                    total_points: row.total_points,
                    last_update: row.last_update,
                });
            let lifetime_row = sqlx::query!(
                r#"
                SELECT COUNT(*) AS "sessions!",
                       to_char(MAX(ended_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_session?"
                  FROM activity.voice_session_log
                 WHERE user_id = $1
                "#,
                uid,
            )
            .fetch_one(app.pool());
            let recent = sqlx::query!(
                r#"
                SELECT id, guild_id, channel_id, channel_name,
                       to_char(started_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "started_at?",
                       to_char(ended_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "ended_at?",
                       duration_seconds,
                       points::BIGINT AS "points!",
                       COALESCE(peak_users, 0)::BIGINT AS "peak_users!",
                       co_player_ids::text AS "co_player_ids?"
                  FROM activity.voice_session_log
                 WHERE user_id = $1
                 ORDER BY ended_at DESC, id DESC
                 LIMIT $2
                "#,
                uid,
                recent_limit,
            )
            .fetch_all(app.pool());
            let (lifetime_row, recent) = tokio::try_join!(lifetime_row, recent)?;
            let recent = recent
                .into_iter()
                .map(|row| VhRecent {
                    id: row.id,
                    guild_id: row.guild_id,
                    channel_id: row.channel_id,
                    channel_name: row.channel_name,
                    started_at: row.started_at,
                    ended_at: row.ended_at,
                    duration_seconds: row.duration_seconds,
                    points: row.points,
                    peak_users: row.peak_users,
                    co_player_ids: row.co_player_ids,
                })
                .collect();
            Some(VhUserData {
                range,
                lifetime,
                lifetime_sessions: lifetime_row.sessions,
                lifetime_last_session: lifetime_row.last_session,
                recent,
            })
        } else {
            None
        };

        Ok(VhData {
            daily,
            top,
            buckets,
            user,
        })
    }
    .await;

    let data = match read {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(%err, "voice_history fehlgeschlagen");
            return err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            );
        }
    };

    // Namen: Top-User-IDs (+ ggf. der gefragte User) über den Broker.
    let mut name_ids: Vec<u64> = data
        .top
        .iter()
        .filter_map(|t| u64::try_from(t.user_id).ok())
        .collect();
    if let Some(uid) = user_id.filter(|v| *v != 0) {
        if let Ok(u) = u64::try_from(uid) {
            name_ids.push(u);
        }
    }
    let name_map = resolve_with_history(app.pool(), names, scope, &name_ids).await;

    // buckets bauen + nach mode auffüllen.
    let mut raw_buckets: Vec<(String, Value, i64, i64)> = data
        .buckets
        .iter()
        .map(|b| {
            let label = b.bucket.clone().unwrap_or_default();
            (
                label,
                div_or_zero(b.sum_peak, b.sessions),
                b.total_seconds,
                b.sessions,
            )
        })
        .collect();
    let buckets_json: Vec<Value> = match mode.as_str() {
        "hour" => {
            let existing: HashMap<String, (Value, i64, i64)> = raw_buckets
                .drain(..)
                .map(|(label, avg, secs, sess)| (label, (avg, secs, sess)))
                .collect();
            (0..24)
                .map(|h| {
                    let key = format!("{h:02}");
                    match existing.get(&key) {
                        Some((avg, secs, sess)) => json!({
                            "label": key, "total_seconds": secs, "sessions": sess, "avg_peak": avg,
                        }),
                        None => json!({
                            "label": key, "total_seconds": 0, "sessions": 0, "avg_peak": 0,
                        }),
                    }
                })
                .collect()
        }
        "day" => {
            let existing: HashMap<String, (Value, i64, i64)> = raw_buckets
                .drain(..)
                .map(|(label, avg, secs, sess)| (label, (avg, secs, sess)))
                .collect();
            (0..7)
                .map(|d| {
                    let key = d.to_string();
                    let (avg, secs, sess) = existing.get(&key).cloned().unwrap_or((json!(0), 0, 0));
                    json!({
                        "label": WEEKDAYS_DE[d as usize],
                        "total_seconds": secs,
                        "sessions": sess,
                        "avg_peak": avg,
                    })
                })
                .collect()
        }
        _ => raw_buckets
            .iter()
            .map(|(label, avg, secs, sess)| {
                json!({
                    "label": label, "total_seconds": secs, "sessions": sess, "avg_peak": avg,
                })
            })
            .collect(),
    };

    let daily = daily_voice_json(&data.daily);

    let top_users: Vec<Value> = data
        .top
        .iter()
        .map(|t| {
            let name = u64::try_from(t.user_id)
                .ok()
                .and_then(|id| name_map.get(&id).cloned())
                .or_else(|| t.display_name.clone().filter(|name| !name.is_empty()))
                .unwrap_or_else(|| format!("Mitglied {}", t.user_id));
            json!({
                "user_id": discord_id_json(t.user_id),
                "display_name": name,
                "total_seconds": t.total_seconds,
                "total_points": t.total_points,
                "sessions": t.sessions,
            })
        })
        .collect();

    // user-Feld + user_summary + recent_sessions (nur bei truthy user_id).
    let user_field = user_id.filter(|v| *v != 0).map(|uid| {
        let name = u64::try_from(uid)
            .map(|u| display_name_or_default(&name_map, u))
            .unwrap_or_else(|_| format!("Mitglied {uid}"));
        json!({ "user_id": discord_id_json(uid), "display_name": name })
    });

    let (user_summary, recent_sessions) = match (user_id, data.user) {
        (Some(uid), Some(u)) => {
            // Co-Player-IDs je Session parsen + Namen auflösen.
            let mut per_session: Vec<Vec<i64>> = Vec::with_capacity(u.recent.len());
            let mut all_co: Vec<u64> = Vec::new();
            for row in &u.recent {
                let mut ids = Vec::new();
                let mut seen = HashSet::new();
                if let Some(raw) = &row.co_player_ids {
                    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(raw) {
                        for v in arr {
                            let co = v
                                .as_i64()
                                .or_else(|| v.as_str().and_then(|s| s.parse().ok()));
                            if let Some(co) = co {
                                if co > 0 && co != uid && seen.insert(co) {
                                    ids.push(co);
                                    if let Ok(c) = u64::try_from(co) {
                                        all_co.push(c);
                                    }
                                }
                            }
                        }
                    }
                }
                per_session.push(ids);
            }
            let co_names = if all_co.is_empty() {
                HashMap::new()
            } else {
                resolve_with_history(app.pool(), names, scope, &all_co).await
            };

            let recent: Vec<Value> = u
                .recent
                .iter()
                .enumerate()
                .map(|(idx, row)| {
                    let co_ids = per_session.get(idx).cloned().unwrap_or_default();
                    let co_players: Vec<Value> = co_ids
                        .iter()
                        .map(|co| {
                            let name = u64::try_from(*co)
                                .map(|c| display_name_or_default(&co_names, c))
                                .unwrap_or_else(|_| format!("Mitglied {co}"));
                            json!({ "user_id": discord_id_json(*co), "display_name": name })
                        })
                        .collect();
                    json!({
                        "id": row.id,
                        "guild_id": row.guild_id.filter(|v| *v != 0).map(discord_id_json),
                        "channel_id": row.channel_id.filter(|v| *v != 0).map(discord_id_json),
                        "channel_name": row.channel_name.clone().filter(|s| !s.is_empty()),
                        "started_at": row.started_at,
                        "ended_at": row.ended_at,
                        "duration_seconds": row.duration_seconds,
                        "points": row.points,
                        "peak_users": row.peak_users,
                        "co_player_count": co_ids.len(),
                        "co_players": co_players,
                    })
                })
                .collect();

            let last_session = u
                .range
                .last_session
                .clone()
                .filter(|s| !s.is_empty())
                .or(u.lifetime_last_session.clone());
            let display = u64::try_from(uid)
                .map(|u2| display_name_or_default(&name_map, u2))
                .unwrap_or_else(|_| format!("Mitglied {uid}"));
            let summary = json!({
                "user_id": discord_id_json(uid),
                "display_name": display,
                "range_seconds": u.range.total_seconds,
                "range_points": u.range.total_points,
                "range_sessions": u.range.sessions,
                "range_days": u.range.active_days,
                "range_avg_session_seconds": div_or_zero(u.range.total_seconds, u.range.sessions),
                "range_avg_peak": div_or_zero(u.range.sum_peak, u.range.sessions),
                "lifetime_seconds": u.lifetime.as_ref().map(|l| l.total_seconds).unwrap_or(0),
                "lifetime_points": u.lifetime.as_ref().map(|l| l.total_points).unwrap_or(0),
                "lifetime_sessions": u.lifetime_sessions,
                "lifetime_last_update": u.lifetime.as_ref().and_then(|l| l.last_update.clone()),
                "last_session": last_session,
            });
            (summary, recent)
        }
        _ => (Value::Null, Vec::new()),
    };

    ok_json(json!({
        "range_days": days,
        "mode": mode,
        "user": user_field,
        "daily": daily,
        "top_users": top_users,
        "buckets": buckets_json,
        "user_summary": user_summary,
        "recent_sessions_limit": recent_limit,
        "recent_sessions": recent_sessions,
    }))
}

/// `GET /api/user-retention` — inaktive Stammnutzer mit Mitgliedschaftsstatus.
/// Die Übersicht folgt dem Aktivitätszeitraum, unabhängig vom DM-Sendebudget.
pub async fn user_retention(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    user_retention_data(&app, params, app.names().as_ref()).await
}

async fn name_retention_rows(
    pool: &PgPool,
    names: &dyn NameResolver,
    guild: Option<i64>,
    rows: &mut [Value],
) {
    let ids: Vec<u64> = rows
        .iter()
        .filter_map(|row| {
            row["user_id"]
                .as_str()
                .and_then(|id| id.parse::<u64>().ok())
        })
        .collect();
    let names = resolve_with_history(pool, names, guild, &ids).await;
    for row in rows {
        let uid = row["user_id"]
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .unwrap_or(0);
        row["display_name"] = json!(display_name_or_default(&names, uid));
    }
}

pub(crate) async fn user_retention_data(
    app: &DashboardApp,
    params: HashMap<String, String>,
    names: &dyn NameResolver,
) -> Response {
    let guild = match server_guild(&params) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    const MIN_WEEKLY: f64 = 0.5;
    const MIN_DAYS: i64 = 3;
    const INACTIVITY: i64 = 14;

    let data: DashboardDbResult<RetentionData> = async {
        let min_days = i64_to_i32(MIN_DAYS, "MIN_DAYS")?;
        let now = Utc::now();
        let inactive_cutoff = now - Duration::days(INACTIVITY);

        let total_tracked = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.user_retention_tracking
            "#
        )
        .fetch_one(app.pool());
        let opted_out = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.user_retention_tracking
             WHERE opted_out = TRUE
            "#
        )
        .fetch_one(app.pool());
        let regular_active = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.user_retention_tracking
             WHERE avg_weekly_sessions >= $1
               AND total_active_days >= $2
            "#,
            MIN_WEEKLY,
            min_days,
        )
        .fetch_one(app.pool());
        let (total_tracked, opted_out, regular_active) =
            tokio::try_join!(total_tracked, opted_out, regular_active)?;
        let miss_you_sent = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.user_retention_messages
             WHERE message_type = 'miss_you'
            "#
        )
        .fetch_one(app.pool());
        let feedback_received = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.user_retention_messages
             WHERE message_type = 'feedback'
            "#
        )
        .fetch_one(app.pool());
        let cands = sqlx::query_scalar::<_, Value>(RETENTION_CANDIDATES_SQL)
            .bind(MIN_WEEKLY)
            .bind(min_days)
            .bind(inactive_cutoff)
            .bind(now)
            .fetch_all(app.pool());
        let recently_away = sqlx::query_scalar::<_, Value>(RETENTION_RECENTLY_AWAY_SQL)
            .bind(MIN_WEEKLY)
            .bind(min_days)
            .bind(inactive_cutoff)
            .bind(now)
            .bind(guild)
            .fetch_all(app.pool());
        let (miss_you_sent, feedback_received, mut cands, recently_away) =
            tokio::try_join!(miss_you_sent, feedback_received, cands, recently_away)?;
        let inactive_candidates = cands
            .first()
            .and_then(|c| c["present_candidates"].as_i64())
            .unwrap_or(0);
        for candidate in &mut cands {
            if let Some(object) = candidate.as_object_mut() {
                object.remove("present_candidates");
            }
        }

        Ok(RetentionData {
            total_tracked,
            opted_out,
            regular_active,
            inactive_candidates,
            miss_you_sent,
            feedback_received,
            candidates: cands,
            recently_away,
        })
    }
    .await;

    let mut data = match data {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(%err, "user_retention fehlgeschlagen");
            return err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            );
        }
    };

    name_retention_rows(app.pool(), names, None, &mut data.candidates).await;
    name_retention_rows(app.pool(), names, Some(guild), &mut data.recently_away).await;
    let recent = data.candidates.clone();

    ok_json(json!({
        "summary": {
            "total_tracked": data.total_tracked,
            "opted_out": data.opted_out,
            "regular_active": data.regular_active,
            "inactive_candidates": data.inactive_candidates,
            "miss_you_sent": data.miss_you_sent,
            "feedback_received": data.feedback_received,
        },
        "candidates": data.candidates,
        "recent": recent,
        "recently_away": data.recently_away,
    }))
}

/// `GET /api/voice-stats?limit=N` — Voice-Bestenlisten + Summary (Port von
/// `_handle_voice_stats`). Der Live-Sessions-Teil liest im Original den
/// In-Memory-Zustand des Voice-Trackers (dl-bot-Prozess) — ohne Broker-Endpunkt
/// hier eine bewusste v1-Lücke (leer).
pub async fn voice_stats(
    State(app): State<DashboardApp>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = app.guard_read(&headers).await {
        return resp;
    }
    let limit = match parse_limit(&params, 10, 50) {
        Ok(n) => n,
        Err(resp) => return resp,
    };

    let data: DashboardDbResult<VoiceStatsData> = async {
        let summary = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "tracked_users!",
                   COALESCE(SUM(total_seconds), 0)::BIGINT AS "total_seconds!",
                   COALESCE(SUM(total_points), 0)::BIGINT AS "total_points!",
                   to_char(MAX(last_update) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_update?"
              FROM voice.voice_stats
            "#
        )
        .fetch_one(app.pool());
        let top_time = sqlx::query!(
            r#"
            SELECT user_id, total_seconds, total_points,
                   to_char(last_update AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_update?"
              FROM voice.voice_stats
             ORDER BY total_seconds DESC, total_points DESC
             LIMIT $1
            "#,
            limit,
        )
        .fetch_all(app.pool());
        let top_points = sqlx::query!(
            r#"
            SELECT user_id, total_seconds, total_points,
                   to_char(last_update AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS "last_update?"
              FROM voice.voice_stats
             ORDER BY total_points DESC, total_seconds DESC
             LIMIT $1
            "#,
            limit,
        )
        .fetch_all(app.pool());
        let (summary, top_time, top_points) = tokio::try_join!(summary, top_time, top_points)?;
        let top_time = top_time
            .into_iter()
            .map(|r| {
                json!({
                    "user_id": discord_id_json(r.user_id),
                    "total_seconds": r.total_seconds,
                    "total_points": r.total_points,
                    "last_update": r.last_update,
                })
            })
            .collect::<Vec<_>>();
        let top_points = top_points
            .into_iter()
            .map(|r| {
                json!({
                    "user_id": discord_id_json(r.user_id),
                    "total_seconds": r.total_seconds,
                    "total_points": r.total_points,
                    "last_update": r.last_update,
                })
            })
            .collect::<Vec<_>>();
        Ok(VoiceStatsData {
            tracked_users: summary.tracked_users,
            total_seconds: summary.total_seconds,
            total_points: summary.total_points,
            last_update: summary.last_update,
            top_time,
            top_points,
        })
    }
    .await;

    let mut data = match data {
        Ok(v) => v,
        Err(err) => {
            tracing::error!(%err, "voice_stats fehlgeschlagen");
            return err_text(
                500,
                "Die Daten konnten nicht geladen werden. Bitte versuche es später erneut.",
            );
        }
    };

    let ids: Vec<u64> = data
        .top_time
        .iter()
        .chain(data.top_points.iter())
        .filter_map(|c| c["user_id"].as_str().and_then(|id| id.parse::<u64>().ok()))
        .collect();
    let names = resolve_with_history(app.pool(), app.names().as_ref(), None, &ids).await;
    for c in data.top_time.iter_mut().chain(data.top_points.iter_mut()) {
        let uid = c["user_id"]
            .as_str()
            .and_then(|id| id.parse::<u64>().ok())
            .unwrap_or(0);
        c["display_name"] = json!(display_name_or_default(&names, uid));
    }

    let avg = if data.tracked_users > 0 {
        json!(data.total_seconds as f64 / data.tracked_users as f64)
    } else {
        json!(0)
    };

    ok_json(json!({
        "summary": {
            "tracked_users": data.tracked_users,
            "total_seconds": data.total_seconds,
            "total_points": data.total_points,
            "last_update": data.last_update,
            "avg_seconds_per_user": avg,
        },
        "top_by_time": data.top_time,
        "top_by_points": data.top_points,
        "live": { "summary": { "active_sessions": 0, "total_seconds": 0 }, "sessions": [] },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personenfilter_behaelt_snowflake_und_lehnt_namen_als_id_ab() {
        let mut params = HashMap::new();
        assert_eq!(parse_user_filter(&params).expect("gültige Testdaten"), None);
        params.insert("user_id".into(), "1411350229747241010".into());
        assert_eq!(
            parse_user_filter(&params).expect("gültige Testdaten"),
            Some(1_411_350_229_747_241_010)
        );
        for invalid in ["Nani", "0", "-42", "1.411350229747241e18"] {
            params.insert("user_id".into(), invalid.into());
            assert!(parse_user_filter(&params).is_err(), "{invalid}");
        }
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn aktive_mitgliedschaft_kommt_vor_limit_und_alte_syncs_ueberstimmen_keinen_austritt() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        sqlx::query(
            "INSERT INTO activity.user_retention_tracking \
             (user_id,guild_id,first_seen_at,last_active_at,total_active_days,avg_weekly_sessions,updated_at) \
             SELECT id,1,'2026-01-01T00:00:00Z'::timestamptz, \
                    CASE WHEN id=1 THEN '2026-08-01T00:00:00Z'::timestamptz ELSE '2026-02-01T00:00:00Z'::timestamptz END, \
                    10,2,'2026-08-01T00:00:00Z'::timestamptz FROM generate_series(1,61) id",
        ).execute(db.pool()).await.expect("gültige Testdaten");
        sqlx::query(
            "INSERT INTO activity.guild_member_directory(guild_id,user_id,present,synced_at) \
             SELECT 1,id,true,'2026-01-01T00:00:00Z'::timestamptz FROM generate_series(1,61) id",
        )
        .execute(db.pool())
        .await
        .expect("gültige Testdaten");
        sqlx::query(
            "INSERT INTO activity.member_events(id,guild_id,user_id,event_type,occurred_at) \
             SELECT id,1,id,'leave','2026-02-02T00:00:00Z'::timestamptz FROM generate_series(2,61) id",
        ).execute(db.pool()).await.expect("gültige Testdaten");
        let now = chrono::DateTime::parse_from_rfc3339("2026-09-08T00:00:00Z")
            .expect("gültige Testdaten")
            .with_timezone(&Utc);
        let rows = sqlx::query_scalar::<_, Value>(RETENTION_CANDIDATES_SQL)
            .bind(0.5_f64)
            .bind(3_i32)
            .bind(now - Duration::days(14))
            .bind(now)
            .fetch_all(db.pool())
            .await
            .expect("gültige Testdaten");
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0]["user_id"], "1");
        assert_eq!(rows[0]["membership_status"], "present");
        assert_eq!(rows[0]["present_candidates"], 1);
        assert!(rows[1..]
            .iter()
            .all(|row| row["membership_status"] == "left"));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn chat_fenster_laesst_alte_verborgene_und_bot_nachrichten_weg() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .expect("now")
            .with_timezone(&Utc);
        sqlx::query(
            "INSERT INTO activity.message_metadata_events \
             (user_id,guild_id,channel_id,message_id,occurred_at,message_length,has_attachment,is_reply) \
             SELECT u, 1, 5, n, CASE WHEN n <= 6 THEN $1 - interval '1 day' ELSE $1 - interval '40 days' END, \
                    1, false, false \
               FROM (VALUES (101,1),(101,2),(102,3),(103,4),(104,5),(105,6),(102,7),(102,8)) v(u,n)",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Nachrichten");
        sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out) VALUES (103,true)")
            .execute(db.pool())
            .await
            .expect("Opt-out");
        sqlx::query("INSERT INTO core.user_privacy(user_id,deleted_at) VALUES (104,now())")
            .execute(db.pool())
            .await
            .expect("Löschung");
        sqlx::query(
            "INSERT INTO activity.guild_member_directory(guild_id,user_id,present,is_bot,synced_at) \
             VALUES (1,105,true,true,now())",
        )
        .execute(db.pool())
        .await
        .expect("Bot");

        let (rows, summary) = load_windowed_chat(db.pool(), 1, now - Duration::days(30), 5)
            .await
            .expect("Fenster");
        let ranking: Vec<(i64, i64)> = rows
            .iter()
            .map(|row| (row.user_id, row.message_count))
            .collect();
        assert_eq!(ranking, vec![(101, 2), (102, 1)]);
        assert_eq!(summary.total_users, 2);
        assert_eq!(summary.total_messages, Some(3));
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn austritte_zaehlen_dauer_seit_letztem_beitritt_und_stille_mitglieder() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .expect("now")
            .with_timezone(&Utc);
        sqlx::query(
            "INSERT INTO activity.member_events(id,user_id,guild_id,event_type,occurred_at) \
             SELECT row_number() OVER (), u, g, e, $1 - make_interval(hours => h) \
               FROM (VALUES (201,1,'join',9600),(201,1,'leave',9500),(201,1,'join',50),(201,1,'leave',40), \
                            (202,1,'join',480),(202,1,'leave',24),(203,1,'leave',24), \
                            (204,1,'leave',24),(205,1,'leave',24),(206,2,'leave',24), \
                            (207,1,'leave',24),(208,1,'join',9600),(208,1,'leave',24), \
                            (209,1,'leave',24),(210,1,'leave',24),(211,1,'leave',24)) v(u,g,e,h)",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Ereignisse");
        sqlx::query(
            "INSERT INTO activity.guild_member_directory(guild_id,user_id,present,is_bot,joined_at,synced_at) \
             VALUES (1,203,false,false,$1 - interval '100 days',$1),(1,207,false,true,$1 - interval '100 days',$1)",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Verzeichnis");
        sqlx::query("INSERT INTO core.user_privacy(user_id,opted_out) VALUES (204,true)")
            .execute(db.pool())
            .await
            .expect("Opt-out");
        sqlx::query(
            "INSERT INTO activity.message_metadata_events \
             (user_id,guild_id,channel_id,message_id,occurred_at,message_length,has_attachment,is_reply) \
             VALUES (202,1,5,1,$1 - interval '2 days',1,false,false),(203,2,5,2,$1 - interval '2 days',1,false,false)",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Nachrichten");
        sqlx::query(
            "INSERT INTO activity.voice_metadata_events(user_id,guild_id,channel_id,event_type,occurred_at) \
             VALUES (209,1,5,'join',$1 - interval '2 days'),(211,2,5,'join',$1 - interval '2 days')",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Voice-Ereignisse");
        sqlx::query(
            "INSERT INTO activity.journey_user_state(user_id,guild_id,first_voice_at) \
             VALUES (210,1,$1 - interval '2 days'),(211,2,$1 - interval '2 days')",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Werdegang");

        let timing = load_leave_timing(db.pool(), 1, now - Duration::days(30))
            .await
            .expect("Austritte");
        assert_eq!(
            timing,
            LeaveTiming {
                total: 8,
                never_active: 5,
                under_day: 1,
                under_month: 1,
                under_half_year: 1,
                under_year: 0,
                over_year: 1,
                unknown: 4,
            }
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn lange_weg_nimmt_die_kuerzeste_abwesenheit_anwesender_mitglieder() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .expect("now")
            .with_timezone(&Utc);
        sqlx::query(
            "INSERT INTO activity.user_retention_tracking \
             (user_id,guild_id,first_seen_at,last_active_at,total_active_days,avg_weekly_sessions,updated_at) \
             SELECT id, 1, $1 - interval '400 days', $1 - make_interval(days => 10 + id::int), 10, 2, $1 \
               FROM generate_series(1,70) id",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Verlauf");
        sqlx::query(
            "INSERT INTO activity.guild_member_directory(guild_id,user_id,present,synced_at) \
             SELECT 1, id, id <> 5, $1 FROM generate_series(1,70) id",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("Mitglieder");

        let rows = sqlx::query_scalar::<_, Value>(RETENTION_RECENTLY_AWAY_SQL)
            .bind(0.5_f64)
            .bind(3_i32)
            .bind(now - Duration::days(14))
            .bind(now)
            .bind(1_i64)
            .fetch_all(db.pool())
            .await
            .expect("lange weg");
        let ids: Vec<&str> = rows
            .iter()
            .filter_map(|row| row["user_id"].as_str())
            .collect();
        assert_eq!(ids, vec!["4", "6", "7", "8", "9"]);
        assert_eq!(rows[0]["days_inactive"], 14);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn retention_candidates_liest_uncertain_legacy_und_neuesten_versuch() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:00:00Z")
            .expect("now")
            .with_timezone(&Utc);
        let inactive = now - Duration::days(20);
        sqlx::query(
            "INSERT INTO activity.user_retention_tracking \
             (user_id, guild_id, first_seen_at, last_active_at, total_active_days, avg_weekly_sessions, last_miss_you_sent_at, miss_you_count, opted_out, updated_at) \
             VALUES \
             (101, 1, $1, $1, 10, 2.0, $2, 1, FALSE, $2), \
             (102, 1, $1, $1, 10, 2.0, $2, 1, FALSE, $2), \
             (103, 1, $1, $1, 10, 2.0, $2, 1, FALSE, $2)",
        )
        .bind(inactive)
        .bind(now)
        .execute(db.pool())
        .await
        .expect("seed tracking");
        sqlx::query(
            "INSERT INTO activity.user_retention_messages \
             (id, user_id, guild_id, message_type, sent_at, delivery_status, error_message) \
             VALUES \
             (1, 101, 1, 'miss_you', $1, 'uncertain', NULL), \
             (2, 103, 1, 'miss_you', $1, 'failed', 'HTTP 503'), \
             (3, 103, 1, 'miss_you', $1, 'sent', NULL)",
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("seed messages");

        let rows = sqlx::query_scalar::<_, Value>(RETENTION_CANDIDATES_SQL)
            .bind(0.5_f64)
            .bind(3_i32)
            .bind(now - Duration::days(14))
            .bind(now)
            .fetch_all(db.pool())
            .await
            .expect("query candidates");

        let status_of = |uid: &str| {
            rows.iter()
                .find(|r| r["user_id"] == uid)
                .expect("user row")
                .clone()
        };
        let row_101 = status_of("101");
        assert_eq!(row_101["last_message_status"], "uncertain");
        let row_102 = status_of("102");
        assert!(row_102["last_message_status"].is_null());
        assert!(row_102["last_miss_you_sent_at"].is_i64());
        let row_103 = status_of("103");
        assert_eq!(row_103["last_message_status"], "sent");
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn gemeinsame_voice_zeit_zaehlt_duplikate_nicht_und_beachtet_fenster_und_kanal() {
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        sqlx::query(
            r#"INSERT INTO activity.voice_session_log
               (id,user_id,guild_id,channel_id,started_at,ended_at,duration_seconds,points)
               VALUES
               (1,101,1,10,'2026-09-01 10:00Z','2026-09-01 12:00Z',7200,0),
               (2,101,1,10,'2026-09-01 10:00Z','2026-09-01 12:00Z',7200,0),
               (3,202,1,10,'2026-09-01 11:00Z','2026-09-01 13:00Z',7200,0),
               (4,303,1,10,'2026-09-01 11:45Z','2026-09-01 12:15Z',1800,0),
               (5,404,1,99,'2026-09-01 11:00Z','2026-09-01 13:00Z',7200,0),
               (6,505,2,10,'2026-09-01 11:00Z','2026-09-01 13:00Z',7200,0),
               (7,606,1,10,'2026-09-01 09:00Z','2026-09-01 11:30Z',9000,0),
               (8,707,1,10,'2026-09-01 12:30Z','2026-09-01 13:00Z',1800,0)"#,
        )
        .execute(db.pool())
        .await
        .expect("gültige Testdaten");
        let cutoff = chrono::DateTime::parse_from_rfc3339("2026-09-01T11:30:00Z")
            .expect("gültige Testdaten")
            .with_timezone(&Utc);
        let end = chrono::DateTime::parse_from_rfc3339("2026-09-01T12:30:00Z")
            .expect("gültige Testdaten")
            .with_timezone(&Utc);
        let rows = sqlx::query_as::<_, (i64, i64, i64, String)>(CO_PLAYER_SQL)
            .bind(cutoff)
            .bind(end)
            .bind(Some(101_i64))
            .bind(50_i64)
            .fetch_all(db.pool())
            .await
            .expect("gültige Testdaten");
        assert_eq!(
            rows,
            vec![
                (101, 202, 1800, "2026-09-01T12:00:00Z".into()),
                (101, 303, 900, "2026-09-01T12:00:00Z".into()),
            ]
        );
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn mitgliederwerte_zaehlen_alle_server_und_die_startseite_nur_den_gewaehlten() {
        struct Nobody;
        #[async_trait::async_trait]
        impl crate::authority::MemberLookup for Nobody {
            async fn member_access(
                &self,
                _guild_id: Option<u64>,
                _user_id: u64,
            ) -> Option<crate::authority::MemberAccessInfo> {
                None
            }
        }
        #[async_trait::async_trait]
        impl NameResolver for Nobody {
            async fn resolve(&self, _user_ids: &[u64]) -> HashMap<u64, String> {
                HashMap::new()
            }
        }
        async fn body(response: Response) -> Value {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("Antwort");
            serde_json::from_slice(&bytes).expect("JSON")
        }
        let db = crate::db::test_pool().await.expect("Testdatenbank");
        let main = main_guild();
        sqlx::query(
            "INSERT INTO activity.voice_session_log \
             (id,user_id,guild_id,channel_id,started_at,ended_at,duration_seconds,points) \
             VALUES (1,900,$1,10,now() - interval '3 days',now() - interval '3 days' + interval '1 hour',3600,6), \
                    (2,900,2,20,now() - interval '1 day',now() - interval '1 day' + interval '2 hours',7200,12)",
        )
        .bind(main)
        .execute(db.pool())
        .await
        .expect("Sitzungen");
        sqlx::query(
            "INSERT INTO voice.voice_stats(user_id,total_seconds,total_points) VALUES (900,10800,18)",
        )
        .execute(db.pool())
        .await
        .expect("Gesamtwerte");
        let app = DashboardApp::new(
            crate::config::DashboardConfig::from_lookup(|_| None),
            db.pool().clone(),
            std::sync::Arc::new(Nobody),
            std::sync::Arc::new(Nobody),
        )
        .await
        .expect("App");
        let guild = main.to_string();
        let params = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        };

        let member = body(
            voice_history_data(
                &app,
                params(&[("user_id", "900"), ("guild_id", &guild)]),
                &Nobody,
            )
            .await,
        )
        .await;
        let summary = &member["user_summary"];
        assert_eq!(summary["range_seconds"], 10800);
        assert_eq!(summary["lifetime_seconds"], 10800);
        assert_eq!(summary["range_points"], 18);
        assert_eq!(summary["lifetime_points"], 18);
        assert_eq!(summary["range_sessions"], 2);
        assert_eq!(summary["lifetime_sessions"], 2);
        let visits = member["recent_sessions"].as_array().expect("Besuche");
        assert_eq!(visits.len(), 2);
        assert_eq!(summary["last_session"], visits[0]["ended_at"]);
        assert_eq!(visits[0]["guild_id"], "2");
        assert_eq!(member["top_users"][0]["total_seconds"], 10800);

        let start =
            body(voice_history_data(&app, params(&[("guild_id", &guild)]), &Nobody).await).await;
        assert_eq!(start["top_users"][0]["total_seconds"], 3600);
        let daily: i64 = start["daily"]
            .as_array()
            .expect("Tage")
            .iter()
            .filter_map(|day| day["total_seconds"].as_i64())
            .sum();
        assert_eq!(daily, 3600);
    }
}
