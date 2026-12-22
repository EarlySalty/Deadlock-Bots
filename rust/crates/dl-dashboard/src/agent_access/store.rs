use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{postgres::PgRow, PgConnection, PgExecutor, PgPool, Postgres, Row, Transaction};

use super::event::{Event, Kind};
use super::{MAX_LIVE_SESSIONS, SESSION_SECONDS};

type Result<T> = std::result::Result<T, sqlx::Error>;

macro_rules! session_columns {
    () => {
        "session_id, label, target, code_expires_at, redeemed_at, expires_at, end_reason"
    };
}

macro_rules! end_open_sessions {
    ($reason:literal, $filter:literal) => {
        concat!(
            "UPDATE core.agent_access_sessions SET \
             ended_at = LEAST($1, COALESCE(expires_at, code_expires_at)), \
             end_reason = CASE WHEN COALESCE(expires_at, code_expires_at) <= $1 THEN 'expired' ELSE '",
            $reason,
            "' END WHERE ended_at IS NULL AND ",
            $filter,
            " RETURNING ",
            session_columns!()
        )
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EndReason {
    Finished,
    Killed,
    Expired,
}

impl EndReason {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Killed => "killed",
            Self::Expired => "expired",
        }
    }

    fn event_kind(self) -> Kind {
        match self {
            Self::Finished => Kind::Finish,
            Self::Killed => Kind::Kill,
            Self::Expired => Kind::Expire,
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(super) struct Session {
    pub session_id: String,
    pub label: String,
    pub target: String,
    pub code_expires_at: DateTime<Utc>,
    pub redeemed_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    end_reason: Option<String>,
}

impl Session {
    pub(super) fn end_reason(&self, now: DateTime<Utc>) -> Option<EndReason> {
        match self.end_reason.as_deref() {
            Some("finished") => Some(EndReason::Finished),
            Some("killed") => Some(EndReason::Killed),
            Some(_) => Some(EndReason::Expired),
            None => {
                let deadline = self.expires_at.unwrap_or(self.code_expires_at);
                (deadline <= now).then_some(EndReason::Expired)
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct Switch {
    pub enabled: bool,
    pub changed_at: DateTime<Utc>,
    pub changed_by: String,
}

pub(super) struct NewSession<'a> {
    pub session_id: &'a str,
    pub label: &'a str,
    pub target: &'a str,
    pub code_hash: &'a str,
    pub code_expires_at: DateTime<Utc>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum IssueError {
    #[error("agent access is switched off")]
    SwitchedOff,
    #[error("too many live agent sessions")]
    TooMany,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Debug, Default, Serialize, sqlx::FromRow)]
pub(super) struct ResetCounts {
    pub open: i64,
    pub restored: i64,
    pub superseded: i64,
    pub failed: i64,
}

pub(super) async fn issue(
    pool: &PgPool,
    new: NewSession<'_>,
    now: DateTime<Utc>,
) -> std::result::Result<(), IssueError> {
    let mut tx = pool.begin().await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM core.agent_access_switch WHERE singleton FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !enabled {
        return Err(IssueError::SwitchedOff);
    }
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM core.agent_access_sessions \
         WHERE ended_at IS NULL AND COALESCE(expires_at, code_expires_at) > $1",
    )
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    if live >= MAX_LIVE_SESSIONS {
        return Err(IssueError::TooMany);
    }
    sqlx::query(
        "INSERT INTO core.agent_access_sessions \
         (session_id, label, target, code_hash, created_at, code_expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(new.session_id)
    .bind(new.label)
    .bind(new.target)
    .bind(new.code_hash)
    .bind(now)
    .bind(new.code_expires_at)
    .execute(&mut *tx)
    .await?;
    let mut event = Event::issuer(Kind::Issue, Some(new.session_id), now);
    event.agent_label = Some(new.label.to_string());
    event.target = Some(new.target.to_string());
    insert_event(&mut *tx, &event).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn redeem(
    pool: &PgPool,
    code_hash: &str,
    token_hash: &str,
    now: DateTime<Utc>,
) -> Result<Option<Session>> {
    let mut tx = pool.begin().await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM core.agent_access_switch WHERE singleton FOR SHARE",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !enabled {
        return Ok(None);
    }
    let session: Option<Session> = sqlx::query_as(concat!(
        "UPDATE core.agent_access_sessions \
         SET redeemed_at = $3, expires_at = $4, token_hash = $2 \
         WHERE code_hash = $1 AND redeemed_at IS NULL AND ended_at IS NULL AND code_expires_at > $3 \
         RETURNING ",
        session_columns!()
    ))
    .bind(code_hash)
    .bind(token_hash)
    .bind(now)
    .bind(now + Duration::seconds(SESSION_SECONDS))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(session) = session else {
        return Ok(None);
    };
    record_session_event(&mut tx, Kind::Redeem, &session, now).await?;
    tx.commit().await?;
    Ok(Some(session))
}

pub(super) async fn find_by_token(pool: &PgPool, token_hash: &str) -> Result<Option<Session>> {
    sqlx::query_as(concat!(
        "SELECT ",
        session_columns!(),
        " FROM core.agent_access_sessions WHERE token_hash = $1"
    ))
    .bind(token_hash)
    .fetch_optional(pool)
    .await
}

pub(super) async fn find_many(pool: &PgPool, session_ids: &[String]) -> Result<Vec<Session>> {
    sqlx::query_as(concat!(
        "SELECT ",
        session_columns!(),
        " FROM core.agent_access_sessions WHERE session_id = ANY($1)"
    ))
    .bind(session_ids)
    .fetch_all(pool)
    .await
}

pub(super) async fn find(pool: &PgPool, session_id: &str) -> Result<Option<Session>> {
    Ok(find_many(pool, &[session_id.to_string()]).await?.pop())
}

pub(super) async fn finish(
    pool: &PgPool,
    session_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<Session>> {
    let mut tx = pool.begin().await?;
    let ended: Option<Session> = sqlx::query_as(end_open_sessions!("finished", "session_id = $2"))
        .bind(now)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(session) = ended else {
        tx.rollback().await?;
        return find(pool, session_id).await;
    };
    record_end(&mut tx, &session, now).await?;
    tx.commit().await?;
    Ok(Some(session))
}

pub(super) async fn sweep_expired(pool: &PgPool, now: DateTime<Utc>) -> Result<usize> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM core.agent_access_switch WHERE singleton FOR SHARE")
        .execute(&mut *tx)
        .await?;
    let ended: Vec<Session> = sqlx::query_as(end_open_sessions!(
        "expired",
        "COALESCE(expires_at, code_expires_at) <= $1"
    ))
    .bind(now)
    .fetch_all(&mut *tx)
    .await?;
    for session in &ended {
        record_end(&mut tx, session, now).await?;
    }
    tx.commit().await?;
    Ok(ended.len())
}

pub(super) async fn purge_old_rejections(
    pool: &PgPool,
    now: DateTime<Utc>,
    retention_days: u32,
) -> Result<u64> {
    let cutoff = now - Duration::days(i64::from(retention_days.max(1)));
    let result = sqlx::query(
        "DELETE FROM core.agent_access_events \
         WHERE kind IN ('redeem_rejected', 'validate_rejected', 'reject') AND at < $1",
    )
    .bind(cutoff)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

pub(super) async fn switch<'e>(executor: impl PgExecutor<'e>) -> Result<Switch> {
    let row = sqlx::query(
        "SELECT enabled, changed_at, changed_by FROM core.agent_access_switch WHERE singleton",
    )
    .fetch_one(executor)
    .await?;
    Ok(Switch {
        enabled: row.try_get("enabled")?,
        changed_at: row.try_get("changed_at")?,
        changed_by: row.try_get("changed_by")?,
    })
}

pub(super) async fn set_switch(
    pool: &PgPool,
    enabled: bool,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<Switch> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE core.agent_access_switch \
         SET enabled = $1, changed_at = $2, changed_by = $3 WHERE singleton",
    )
    .bind(enabled)
    .bind(now)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    let kind = if enabled { Kind::SwitchOn } else { Kind::Kill };
    let mut event = Event::issuer(kind, None, now);
    event.target = Some(actor.to_string());
    insert_event(&mut *tx, &event).await?;
    if !enabled {
        kill_all(&mut tx, now).await?;
    }
    let state = switch(&mut *tx).await?;
    tx.commit().await?;
    Ok(state)
}

async fn kill_all(tx: &mut Transaction<'_, Postgres>, now: DateTime<Utc>) -> Result<()> {
    let ended: Vec<Session> = sqlx::query_as(end_open_sessions!("killed", "TRUE"))
        .bind(now)
        .fetch_all(&mut **tx)
        .await?;
    for session in &ended {
        record_end(tx, session, now).await?;
    }
    Ok(())
}

async fn record_end(
    tx: &mut Transaction<'_, Postgres>,
    session: &Session,
    now: DateTime<Utc>,
) -> Result<()> {
    let reason = session.end_reason(now).unwrap_or(EndReason::Expired);
    record_session_event(tx, reason.event_kind(), session, now).await
}

async fn record_session_event(
    tx: &mut PgConnection,
    kind: Kind,
    session: &Session,
    now: DateTime<Utc>,
) -> Result<()> {
    let mut event = Event::issuer(kind, Some(&session.session_id), now);
    event.agent_label = Some(session.label.clone());
    insert_event(tx, &event).await
}

fn without_nul(value: &Option<String>) -> Option<String> {
    value.as_ref().map(|text| text.replace('\0', ""))
}

pub(super) async fn insert_event<'e>(executor: impl PgExecutor<'e>, event: &Event) -> Result<()> {
    sqlx::query(
        "INSERT INTO core.agent_access_events \
         (event_id, session_id, agent_label, service, kind, at, method, route, target, setting, \
          old_value, new_value, result, category, entry_id, occurrences) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) \
         ON CONFLICT (event_id) DO NOTHING",
    )
    .bind(&event.event_id)
    .bind(&event.session_id)
    .bind(&event.agent_label)
    .bind(&event.service)
    .bind(event.kind.as_str())
    .bind(event.at)
    .bind(without_nul(&event.method))
    .bind(without_nul(&event.route))
    .bind(without_nul(&event.target))
    .bind(without_nul(&event.setting))
    .bind(event.old_value.as_ref().map(Value::to_string))
    .bind(event.new_value.as_ref().map(Value::to_string))
    .bind(without_nul(&event.result))
    .bind(without_nul(&event.category))
    .bind(without_nul(&event.entry_id))
    .bind(event.occurrences)
    .execute(executor)
    .await?;
    Ok(())
}

pub(super) async fn insert_service_events(
    pool: &PgPool,
    events: &[Event],
    labels: &BTreeMap<String, String>,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    for event in events {
        let mut event = event.clone();
        event.agent_label = event
            .session_id
            .as_ref()
            .and_then(|id| labels.get(id).cloned());
        insert_event(&mut *tx, &event).await?;
    }
    tx.commit().await
}

fn stored_value(row: &PgRow, column: &str) -> Result<Option<Value>> {
    let text: Option<String> = row.try_get(column)?;
    Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
}

fn stored_event(row: &PgRow) -> Result<Event> {
    let kind: String = row.try_get("kind")?;
    let kind = Kind::parse(&kind)
        .ok_or_else(|| sqlx::Error::Decode("unknown agent access event kind".into()))?;
    Ok(Event {
        event_id: row.try_get("event_id")?,
        session_id: row.try_get("session_id")?,
        agent_label: row.try_get("agent_label")?,
        service: row.try_get("service")?,
        kind,
        at: row.try_get("at")?,
        method: row.try_get("method")?,
        route: row.try_get("route")?,
        target: row.try_get("target")?,
        setting: row.try_get("setting")?,
        old_value: stored_value(row, "old_value")?,
        new_value: stored_value(row, "new_value")?,
        result: row.try_get("result")?,
        category: row.try_get("category")?,
        entry_id: row.try_get("entry_id")?,
        occurrences: row.try_get("occurrences")?,
    })
}

pub(super) async fn list_events(
    pool: &PgPool,
    limit: i64,
    before: Option<i64>,
    session_id: Option<&str>,
) -> Result<(Vec<Event>, Option<i64>)> {
    let rows = sqlx::query(
        "SELECT seq, event_id, session_id, agent_label, service, kind, at, method, route, target, \
                setting, old_value, new_value, result, category, entry_id, occurrences \
         FROM core.agent_access_events \
         WHERE ($1::bigint IS NULL OR seq < $1) AND ($2::text IS NULL OR session_id = $2) \
         ORDER BY seq DESC LIMIT $3",
    )
    .bind(before)
    .bind(session_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let full_page = i64::try_from(rows.len()).is_ok_and(|len| len == limit);
    let next_before = match rows.last() {
        Some(row) if full_page => Some(row.try_get("seq")?),
        _ => None,
    };
    let events = rows.iter().map(stored_event).collect::<Result<Vec<_>>>()?;
    Ok((events, next_before))
}

pub(super) async fn reset_summary(
    pool: &PgPool,
    session_id: &str,
) -> Result<BTreeMap<String, ResetCounts>> {
    let rows = sqlx::query(
        "WITH entries AS ( \
             SELECT service, entry_id, \
                    bool_or(COALESCE(result, '') = 'restored') AS restored, \
                    bool_or(COALESCE(result, '') = 'superseded') AS superseded, \
                    bool_or(COALESCE(result, '') = 'failed') AS failed \
             FROM core.agent_access_events \
             WHERE session_id = $1 AND kind IN ('write', 'reset') AND entry_id IS NOT NULL \
             GROUP BY service, entry_id) \
         SELECT service, \
                count(*) FILTER (WHERE NOT restored AND NOT superseded) AS open, \
                count(*) FILTER (WHERE restored) AS restored, \
                count(*) FILTER (WHERE superseded AND NOT restored) AS superseded, \
                count(*) FILTER (WHERE failed AND NOT restored AND NOT superseded) AS failed \
         FROM entries GROUP BY service",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let counts = ResetCounts {
                open: row.try_get("open")?,
                restored: row.try_get("restored")?,
                superseded: row.try_get("superseded")?,
                failed: row.try_get("failed")?,
            };
            Ok((row.try_get("service")?, counts))
        })
        .collect()
}
