//! Retention-Tracking — Daten-Layer (Port von `cogs/user_retention.py`).
//!
//! Schreibt `user_retention_tracking`: bei Voice-Join `last_active_at` +
//! `total_active_days` (nur ein neuer Tag zählt), und alle 30 min
//! `avg_weekly_sessions` aus `voice_session_log`. **Cutover-kritisch:** die
//! Leave-Survey-Einstufung (Bucket A/B/C, [`crate::leave_survey`]) LIEST
//! `avg_weekly_sessions` hier — ohne diesen Schreiber veraltet die Quelle.
//!
//! Die „Wir-vermissen-dich"-DM (`daily_retention_check`) ist hier mit portiert:
//! ein stündlicher Loop löst genau zur Check-Stunde (12 UTC, max. 1×/Tag) eine
//! Suche nach inaktiven Stamm-Usern aus und schickt ihnen eine Embed-DM mit
//! Link-Buttons + Feedback-Button. Der Feedback-Button öffnet ein Modal, dessen
//! Antwort als `message_type='feedback'` in `user_retention_messages` landet.

use dl_discord::{FeatureKey, Scope};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use dl_central_db::kv;
use dl_discord::interactions::{ModalField, ModalSpec};
use dl_discord::{
    BridgeInteraction, BridgeReply, CommandSpec, InteractionHandler, InteractionRouter,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::{
    advisory_lock, i64_to_i32, i64_to_u64, u64_to_i64, utc_from_unix, CommunityDbResult,
};

const SYNC_INTERVAL: Duration = Duration::from_secs(30 * 60);
const MISS_YOU_LOOP_INTERVAL: Duration = Duration::from_secs(3600);
const MISS_YOU_RETRY_INTERVAL: Duration = Duration::from_secs(10 * 60);
const LOOKBACK_DAYS: i64 = 60;

// ── Miss-You-Konfiguration (Python `RetentionConfig`) ──────────────────────
const MIN_WEEKLY_SESSIONS: f64 = 0.5;
const MIN_TOTAL_ACTIVE_DAYS: i64 = 3;
const INACTIVITY_THRESHOLD_DAYS: i64 = 14;
const MIN_DAYS_BETWEEN_MESSAGES: i64 = 30;
const MAX_MISS_YOU_PER_USER: i64 = 1;
const CHECK_HOUR: u32 = 12;
const MISS_YOU_CANDIDATE_PAGE_SIZE: i64 = 500;
const MAX_MISS_YOU_DELIVERIES_PER_RUN: usize = 50;
// Bewusst grobe Untergrenze gegen leere/halb gefüllte Caches nach Bot-Neustarts, kein Feintuning.
const MIN_PLAUSIBLE_GUILD_CACHE_MEMBERS: usize = 100;
/// Log-Meldung beim Abbruch wegen unvollständigem Guild-Cache. Als Konstante,
/// damit Tests auf die Meldung prüfen können, ohne am Wortlaut zu kleben.
pub const MISS_YOU_CACHE_ABORT_LOG: &str = "⚠️ Miss-You-Lauf abgebrochen: Der Server-Cache ist unvollständig, deshalb wurde heute niemand angeschrieben. Das repariert sich normalerweise von selbst, sobald der Bot durchgelaufen ist.";

/// Bilanz-Zusatz, wenn der Lauf am Tageslimit endete und Kandidaten offen
/// blieben — kein stilles Abschneiden. Leer, wenn alles geprüft wurde.
/// Produktionscode und Tests teilen diese Funktion, damit Textänderungen
/// keine Tests brechen.
pub fn miss_you_remaining_suffix(not_checked: usize) -> String {
    if not_checked == 0 {
        return String::new();
    }
    format!(" Übrig für morgen: {not_checked} Kandidaten, das Tageslimit war erreicht.")
}
const SERVER_LINK: &str = "https://discord.com/channels/1289721245281292288/1289721245281292291";
const VOICE_LINK: &str = "https://discord.com/channels/1289721245281292288/1501089974093873232";
const EXCLUDED_ROLE_IDS: [u64; 2] = [1304416311383818240, 1309741866098491479];
const RETENTION_MESSAGES_ID_LOCK: i64 = 0x4451_0008_0010_0002;
pub const LOG_CHANNEL_ID: u64 = 1374364800817303632;

/// Mitgliedsinfo für die Miss-You-Auswahl (Anzeigename + Rollen).
pub struct RetentionMember {
    pub display_name: String,
    pub role_ids: Vec<u64>,
}

/// Zustellergebnis der Miss-You-DM (→ `delivery_status`).
pub enum MissYouDelivery {
    Sent,
    Blocked,
    Refused(String),
    Uncertain(String),
}

/// Discord-Anbindung der Miss-You-DM (vom Bot über den Cache/HTTP erfüllt).
#[async_trait::async_trait]
pub trait RetentionPort: Send + Sync {
    /// Anzahl der im Guild-Cache vorhandenen Mitglieder; `None`, wenn die Guild fehlt.
    async fn guild_member_count(&self, guild_id: u64) -> Option<usize>;
    /// Ist der User aktuell Mitglied der Guild?
    async fn is_guild_member(&self, guild_id: u64, user_id: u64) -> bool;
    /// Anzeigename + Rollen aus dem Guild-Cache; `None`, wenn kein Mitglied.
    async fn member_info(&self, guild_id: u64, user_id: u64) -> Option<RetentionMember>;
    async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String>;
    /// Guild-Name + optionales Icon (Thumbnail-URL).
    async fn guild_label(&self, guild_id: u64) -> (String, Option<String>);
    /// DM mit Embed + Components senden; meldet den Zustellstatus.
    async fn send_miss_you_dm(
        &self,
        user_id: u64,
        embed: Value,
        components: Value,
    ) -> MissYouDelivery;
    /// Zusammenfassung eines Miss-You-Laufs in den Bot-Log-Channel senden.
    async fn send_log(&self, text: String);
}

#[derive(Clone)]
pub struct RetentionTracker {
    pool: PgPool,
}

#[derive(Default)]
struct MissYouRunStats {
    attempted: usize,
    delivered: usize,
    blocked: usize,
    not_member: usize,
    errors: usize,
    not_checked: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissYouCheckOutcome {
    Skipped,
    Done,
    RetryableBeforeMark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MissYouRetryDecision {
    sleep: Duration,
    log_suffix: &'static str,
}

fn miss_you_retry_decision(
    ended_at: DateTime<Utc>,
    outcome: MissYouCheckOutcome,
) -> MissYouRetryDecision {
    let retry_at = ended_at + chrono::Duration::seconds(MISS_YOU_RETRY_INTERVAL.as_secs() as i64);
    if outcome == MissYouCheckOutcome::RetryableBeforeMark
        && retry_at.date_naive() == ended_at.date_naive()
        && retry_at.hour() == CHECK_HOUR
    {
        MissYouRetryDecision {
            sleep: MISS_YOU_RETRY_INTERVAL,
            log_suffix: "Erneuter Versuch in 10 Minuten.",
        }
    } else {
        MissYouRetryDecision {
            sleep: MISS_YOU_LOOP_INTERVAL,
            log_suffix: "Heute kein weiterer Versuch mehr; nächster Lauf morgen.",
        }
    }
}

fn miss_you_sleep_after_log(
    ended_at: DateTime<Utc>,
    after_log: DateTime<Utc>,
    outcome: MissYouCheckOutcome,
) -> Duration {
    let decision = miss_you_retry_decision(ended_at, outcome);
    if outcome == MissYouCheckOutcome::RetryableBeforeMark
        && decision.sleep == MISS_YOU_RETRY_INTERVAL
    {
        if after_log.date_naive() != ended_at.date_naive() || after_log.hour() != CHECK_HOUR {
            return MISS_YOU_LOOP_INTERVAL;
        }
        let retry_at =
            ended_at + chrono::Duration::seconds(MISS_YOU_RETRY_INTERVAL.as_secs() as i64);
        return (retry_at - after_log).to_std().unwrap_or(Duration::ZERO);
    }
    decision.sleep
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MissYouClaim {
    message_id: i64,
    claimed_at: DateTime<Utc>,
    prev_last_sent_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MissYouClaimResult {
    Claimed(MissYouClaim),
    Skipped,
}

enum MissYouDecision {
    Sent,
    Blocked,
    PermanentFailed,
    TransientFailed,
    UncertainFailed,
    LookupOrClaimFailed,
    Skipped,
}

impl RetentionTracker {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Schema gehört zentral `0010_activity_moderation_content_patchnotes.sql`.
    pub async fn ensure_schema(&self) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r#"
            SELECT to_regclass('activity.user_retention_tracking') IS NOT NULL AS "exists!"
            "#
        )
        .fetch_one(&self.pool)
        .await
        .map(|_| ())
    }

    /// Voice-Join/-Wechsel: `last_active_at` + `total_active_days` (nur ein
    /// neuer UTC-Tag erhöht den Zähler). Gated auf `user_privacy`-Opt-out.
    pub async fn update_user_activity(
        &self,
        user_id: u64,
        guild_id: u64,
        now: i64,
        today: String,
    ) -> CommunityDbResult<()> {
        let user_id = u64_to_i64(user_id, "user_id")?;
        let guild_id = u64_to_i64(guild_id, "guild_id")?;
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tracing::info!(
                writer = "activity.user_retention_tracking",
                user_id,
                "übersprungen wegen Opt-out"
            );
            tx.commit().await?;
            return Ok(());
        }
        let now_dt = utc_from_unix(now)?;
        let row = sqlx::query!(
            r#"
            SELECT last_active_at, total_active_days
              FROM activity.user_retention_tracking
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        match row {
            Some(row) => {
                let last_date = row.last_active_at.format("%Y-%m-%d").to_string();
                let new_total = if last_date != today {
                    row.total_active_days + 1
                } else {
                    row.total_active_days
                };
                sqlx::query!(
                    r#"
                    UPDATE activity.user_retention_tracking
                       SET last_active_at = $1,
                           total_active_days = $2,
                           updated_at = $1
                     WHERE user_id = $3
                    "#,
                    now_dt,
                    new_total,
                    user_id,
                )
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query!(
                    r#"
                    INSERT INTO activity.user_retention_tracking(
                        user_id, guild_id, first_seen_at, last_active_at, total_active_days, updated_at
                    )
                    VALUES ($1, $2, $3, $3, 1, $3)
                    "#,
                    user_id,
                    guild_id,
                    now_dt,
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// 30-min-Lauf: `avg_weekly_sessions` aus `voice_session_log` (letzte 60
    /// Tage). `weeks_active = max(1, (now-first_session)/Woche)`. Gibt die Zahl
    /// aktualisierter User zurück.
    pub async fn sync_activity_data(&self, now: i64) -> CommunityDbResult<usize> {
        let now_dt = utc_from_unix(now)?;
        let cutoff = now_dt - chrono::Duration::days(LOOKBACK_DAYS);
        let agg = sqlx::query!(
            r#"
            SELECT user_id,
                   guild_id,
                   COUNT(DISTINCT (started_at AT TIME ZONE 'UTC')::date)::BIGINT AS "active_days!",
                   COUNT(*)::BIGINT AS "total_sessions!",
                   MIN(started_at) AS "first_at?",
                   MAX(started_at) AS "last_at?"
              FROM activity.voice_session_log
             WHERE started_at > $1
             GROUP BY user_id, guild_id
            "#,
            cutoff,
        )
        .fetch_all(&self.pool)
        .await?;
        let count = agg.len();
        for row in agg {
            let first_at = row.first_at.unwrap_or(now_dt);
            let last_at = row.last_at.unwrap_or(now_dt);
            let weeks =
                ((now_dt.timestamp() - first_at.timestamp()) as f64 / (7.0 * 86400.0)).max(1.0);
            let avg_weekly = row.total_sessions as f64 / weeks;
            let active_days = i64_to_i32(row.active_days, "active_days")?;
            sqlx::query!(
                r#"
                INSERT INTO activity.user_retention_tracking(
                    user_id, guild_id, first_seen_at, last_active_at,
                    total_active_days, avg_weekly_sessions, updated_at
                )
                VALUES ($1, $2, $3, $4, $5, $6, $7)
                ON CONFLICT(user_id) DO UPDATE SET
                  last_active_at = GREATEST(activity.user_retention_tracking.last_active_at, excluded.last_active_at),
                  total_active_days = GREATEST(activity.user_retention_tracking.total_active_days, excluded.total_active_days),
                  avg_weekly_sessions = excluded.avg_weekly_sessions,
                  updated_at = excluded.updated_at
                "#,
                row.user_id,
                row.guild_id,
                first_at,
                last_at,
                active_days,
                avg_weekly,
                now_dt,
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(count)
    }

    /// Opt-out setzen (Python `retention_optout`): legt den Tracking-Eintrag
    /// bei Bedarf an und setzt `opted_out=1`. Der Miss-You-Sender liest die
    /// Spalte bereits (siehe [`Self::find_inactive_users`]).
    pub async fn set_opted_out(&self, user_id: u64, guild_id: u64) -> CommunityDbResult<()> {
        let user_id = u64_to_i64(user_id, "user_id")?;
        let guild_id = u64_to_i64(guild_id, "guild_id")?;
        let now = Utc::now();
        let done = sqlx::query!(
            r#"
            INSERT INTO activity.user_retention_tracking(
                user_id, guild_id, first_seen_at, last_active_at, total_active_days, opted_out, updated_at
            )
            VALUES ($1, $2, $3, $3, 0, TRUE, $3)
            ON CONFLICT(user_id) DO UPDATE SET
              opted_out = TRUE,
              updated_at = excluded.updated_at
            "#,
            user_id,
            guild_id,
            now,
        )
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound.into());
        }
        Ok(())
    }

    pub async fn clear_opted_out(&self, user_id: u64) -> CommunityDbResult<bool> {
        let user_id = u64_to_i64(user_id, "user_id")?;
        let now = Utc::now();
        let done = sqlx::query(
            r#"
            UPDATE activity.user_retention_tracking
               SET opted_out = FALSE,
                   updated_at = $1
             WHERE user_id = $2
               AND opted_out = TRUE
            "#,
        )
        .bind(now)
        .bind(user_id)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() > 0)
    }

    async fn retention_optin_state(&self, user_id: i64) -> CommunityDbResult<RetentionOptInState> {
        let max_per_user = i64_to_i32(MAX_MISS_YOU_PER_USER, "MAX_MISS_YOU_PER_USER")?;
        let row = sqlx::query_as::<_, (bool, bool)>(
            "SELECT opted_out, miss_you_count >= $2
               FROM activity.user_retention_tracking
              WHERE user_id = $1",
        )
        .bind(user_id)
        .bind(max_per_user)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((opted_out, miss_you_cap_reached)) => RetentionOptInState {
                opted_out,
                miss_you_cap_reached,
            },
            None => RetentionOptInState {
                opted_out: false,
                miss_you_cap_reached: false,
            },
        })
    }

    async fn is_privacy_blocked(&self, user_id: i64) -> CommunityDbResult<bool> {
        let sql = format!(
            "SELECT EXISTS(SELECT 1 FROM core.user_privacy WHERE user_id = $1 AND {})",
            dl_central_db::PRIVACY_HIDDEN_PREDICATE
        );
        Ok(sqlx::query_scalar::<_, bool>(&sql)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Inaktive Stamm-User (Python `_find_inactive_regular_users`): regelmäßig
    /// aktiv gewesen, jetzt über der Schwelle inaktiv, nicht opted-out,
    /// Spam-Schutz greift. Liefert `(user_id, guild_id, days_inactive)`.
    async fn find_inactive_users(
        &self,
        now: i64,
        after: Option<(i64, i64)>,
        limit: i64,
    ) -> CommunityDbResult<(Vec<(u64, u64, i64)>, usize)> {
        let now_dt = utc_from_unix(now)?;
        let inactivity_threshold = now_dt - chrono::Duration::days(INACTIVITY_THRESHOLD_DAYS);
        let min_gap = now_dt - chrono::Duration::days(MIN_DAYS_BETWEEN_MESSAGES);
        let (after_days_inactive, after_user_id) = after
            .map(|(days_inactive, user_id)| (Some(days_inactive), Some(user_id)))
            .unwrap_or((None, None));
        let rows = sqlx::query!(
            r#"
            SELECT user_id,
                   guild_id,
                   FLOOR(EXTRACT(EPOCH FROM ($1 - last_active_at)) / 86400)::BIGINT AS "days_inactive!",
                   COUNT(*) OVER() AS "candidate_count!"
              FROM activity.user_retention_tracking
             WHERE avg_weekly_sessions >= $2
               AND total_active_days >= $3
               AND last_active_at < $4
               AND opted_out = FALSE
               AND miss_you_count < $5
               AND (last_miss_you_sent_at IS NULL OR last_miss_you_sent_at < $6)
               AND (
                    $7::BIGINT IS NULL
                    OR FLOOR(EXTRACT(EPOCH FROM ($1 - last_active_at)) / 86400)::BIGINT < $7
                    OR (
                        FLOOR(EXTRACT(EPOCH FROM ($1 - last_active_at)) / 86400)::BIGINT = $7
                        AND user_id > $8
                    )
               )
             ORDER BY 3 DESC, user_id ASC
             LIMIT $9
            "#,
            now_dt,
            MIN_WEEKLY_SESSIONS,
            i64_to_i32(MIN_TOTAL_ACTIVE_DAYS, "MIN_TOTAL_ACTIVE_DAYS").unwrap_or(i32::MAX),
            inactivity_threshold,
            i64_to_i32(MAX_MISS_YOU_PER_USER, "MAX_MISS_YOU_PER_USER").unwrap_or(i32::MAX),
            min_gap,
            after_days_inactive,
            after_user_id,
            limit,
        )
        .fetch_all(&self.pool)
        .await?;
        let candidate_count = rows
            .first()
            .and_then(|row| usize::try_from(row.candidate_count).ok())
            .unwrap_or_default();
        let candidates = rows
            .into_iter()
            .filter_map(|row| {
                Some((
                    i64_to_u64(row.user_id, "user_id")?,
                    i64_to_u64(row.guild_id, "guild_id")?,
                    row.days_inactive,
                ))
            })
            .collect();
        Ok((candidates, candidate_count))
    }

    async fn run_miss_you_step_with_clock<F>(
        &self,
        port: &Arc<dyn RetentionPort>,
        clock: F,
    ) -> Duration
    where
        F: Fn() -> DateTime<Utc>,
    {
        let (outcome, ended_at) = self
            .run_miss_you_check_with_clock(port, &clock, MISS_YOU_CANDIDATE_PAGE_SIZE)
            .await;
        miss_you_sleep_after_log(ended_at, clock(), outcome)
    }

    #[cfg(all(test, feature = "testing"))]
    async fn run_miss_you_step(
        &self,
        port: &Arc<dyn RetentionPort>,
        now_dt: DateTime<Utc>,
    ) -> Duration {
        self.run_miss_you_step_with_clock(port, || now_dt).await
    }

    #[cfg(all(test, feature = "testing"))]
    async fn run_miss_you_check_at(
        &self,
        port: &Arc<dyn RetentionPort>,
        now_dt: DateTime<Utc>,
    ) -> MissYouCheckOutcome {
        self.run_miss_you_check_with_clock(port, &|| now_dt, MISS_YOU_CANDIDATE_PAGE_SIZE)
            .await
            .0
    }

    #[cfg(all(test, feature = "testing"))]
    async fn run_miss_you_check_at_with_page_size(
        &self,
        port: &Arc<dyn RetentionPort>,
        now_dt: DateTime<Utc>,
        page_size: i64,
    ) -> MissYouCheckOutcome {
        self.run_miss_you_check_with_clock(port, &|| now_dt, page_size)
            .await
            .0
    }

    async fn run_miss_you_check_with_clock<F>(
        &self,
        port: &Arc<dyn RetentionPort>,
        clock: &F,
        page_size: i64,
    ) -> (MissYouCheckOutcome, DateTime<Utc>)
    where
        F: Fn() -> DateTime<Utc>,
    {
        let started_at = clock();
        if started_at.hour() != CHECK_HOUR {
            return (MissYouCheckOutcome::Skipped, clock());
        }
        let today = started_at.format("%Y-%m-%d").to_string();
        match kv::get(&self.pool, "retention", "last_check_date").await {
            Ok(Some(date)) if date == today => return (MissYouCheckOutcome::Skipped, clock()),
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(%err, date = %today, "Retention: Check-Datum konnte nicht gelesen werden, Lauf wird übersprungen");
                return (MissYouCheckOutcome::RetryableBeforeMark, clock());
            }
        }

        self.run_miss_you_candidates_internal(port, started_at, clock, page_size, Some(&today))
            .await
    }

    #[cfg(all(test, feature = "testing"))]
    async fn run_miss_you_candidates(
        &self,
        port: &Arc<dyn RetentionPort>,
        now: i64,
    ) -> MissYouCheckOutcome {
        let now_dt = utc_from_unix(now).unwrap_or_else(|_| chrono::Utc::now());
        self.run_miss_you_candidates_internal(
            port,
            now_dt,
            &|| now_dt,
            MISS_YOU_CANDIDATE_PAGE_SIZE,
            None,
        )
        .await
        .0
    }

    #[cfg(all(test, feature = "testing"))]
    async fn run_miss_you_candidates_with_page_size(
        &self,
        port: &Arc<dyn RetentionPort>,
        now: i64,
        page_size: i64,
    ) -> MissYouCheckOutcome {
        let now_dt = utc_from_unix(now).unwrap_or_else(|_| chrono::Utc::now());
        self.run_miss_you_candidates_internal(port, now_dt, &|| now_dt, page_size, None)
            .await
            .0
    }

    async fn run_miss_you_candidates_internal<F>(
        &self,
        port: &Arc<dyn RetentionPort>,
        started_at: DateTime<Utc>,
        clock: &F,
        page_size: i64,
        mark_day: Option<&str>,
    ) -> (MissYouCheckOutcome, DateTime<Utc>)
    where
        F: Fn() -> DateTime<Utc>,
    {
        let now = started_at.timestamp();
        let mut stats = MissYouRunStats::default();
        let mut after = None;
        let mut day_marked = false;
        'pages: loop {
            let (candidates, candidate_count) = match self
                .find_inactive_users(now, after, page_size)
                .await
            {
                Ok(page) => page,
                Err(err) => {
                    tracing::warn!(
                        %err,
                        day_marked,
                        attempted = stats.attempted,
                        delivered = stats.delivered,
                        "Retention: Kandidatenabfrage für Miss-You-Lauf fehlgeschlagen"
                    );
                    if !day_marked {
                        let ended_at = clock();
                        let decision = miss_you_retry_decision(
                            ended_at,
                            MissYouCheckOutcome::RetryableBeforeMark,
                        );
                        port.send_log(format!(
                            "⚠️ Miss-You-Lauf fehlgeschlagen: Kandidaten konnten nicht aus der Datenbank geladen werden, es wurden keine Nachrichten gesendet. {}",
                            decision.log_suffix
                        ))
                        .await;
                        return (MissYouCheckOutcome::RetryableBeforeMark, ended_at);
                    }
                    port.send_log(format!(
                        "⚠️ Miss-You-Lauf nach dem Start unterbrochen: Eine weitere Kandidatenseite konnte nicht geladen werden (versucht: {}, zugestellt: {}, DMs zu: {}, nicht mehr auf dem Server: {}, Fehler: {}). Der Lauf ist für heute abgeschlossen; die übrigen Kandidaten folgen im morgigen Lauf.",
                        stats.attempted,
                        stats.delivered,
                        stats.blocked,
                        stats.not_member,
                        stats.errors
                    ))
                    .await;
                    return (MissYouCheckOutcome::Done, clock());
                }
            };
            if candidates.is_empty() {
                if !day_marked {
                    if let Some(today) = mark_day {
                        if let Err(err) =
                            kv::set(&self.pool, "retention", "last_check_date", today).await
                        {
                            tracing::warn!(%err, date = %today, "Retention: Check-Datum konnte nicht gespeichert werden");
                            let ended_at = clock();
                            let decision = miss_you_retry_decision(
                                ended_at,
                                MissYouCheckOutcome::RetryableBeforeMark,
                            );
                            port.send_log(format!(
                                "⚠️ Miss-You-Lauf fehlgeschlagen: Das Tagesdatum konnte nicht gespeichert werden, es wurden keine Nachrichten gesendet. {}",
                                decision.log_suffix
                            ))
                            .await;
                            return (MissYouCheckOutcome::RetryableBeforeMark, ended_at);
                        }
                    }
                }
                break;
            }
            for &(_, guild_id, _) in &candidates {
                let member_count = port.guild_member_count(guild_id).await;
                if !matches!(
                    member_count,
                    Some(count) if count >= MIN_PLAUSIBLE_GUILD_CACHE_MEMBERS
                ) {
                    tracing::warn!(
                        guild_id,
                        member_count,
                        day_marked,
                        entscheidung = "abgebrochen",
                        grund = "cache_unplausibel",
                        "Miss-You-Lauf abgebrochen"
                    );
                    if !day_marked {
                        port.send_log(MISS_YOU_CACHE_ABORT_LOG.to_string()).await;
                    } else {
                        port.send_log(format!(
                            "⚠️ Miss-You-Lauf nach dem Start abgebrochen: Der Server-Cache war unvollständig (versucht: {}, zugestellt: {}, DMs zu: {}, nicht mehr auf dem Server: {}, Fehler: {}). Der Lauf ist für heute abgeschlossen; die übrigen Kandidaten folgen im morgigen Lauf.",
                            stats.attempted,
                            stats.delivered,
                            stats.blocked,
                            stats.not_member,
                            stats.errors
                        ))
                        .await;
                    }
                    return (MissYouCheckOutcome::Done, clock());
                }
            }

            if !day_marked {
                if let Some(today) = mark_day {
                    if let Err(err) =
                        kv::set(&self.pool, "retention", "last_check_date", today).await
                    {
                        tracing::warn!(
                            %err,
                            date = %today,
                            "Retention: Check-Datum konnte vor Versand nicht gespeichert werden, keine DMs gesendet"
                        );
                        let ended_at = clock();
                        let decision = miss_you_retry_decision(
                            ended_at,
                            MissYouCheckOutcome::RetryableBeforeMark,
                        );
                        port.send_log(format!(
                            "⚠️ Miss-You-Lauf fehlgeschlagen: Das Tagesdatum konnte nicht gespeichert werden, es wurden keine Nachrichten gesendet. {}",
                            decision.log_suffix
                        ))
                        .await;
                        return (MissYouCheckOutcome::RetryableBeforeMark, ended_at);
                    }
                }
                day_marked = true;
            }

            let page_len = candidates.len();
            let next_after = candidates.last().and_then(|(user_id, _, days_inactive)| {
                u64_to_i64(*user_id, "user_id")
                    .ok()
                    .map(|user_id| (*days_inactive, user_id))
            });
            for (index, (user_id, guild_id, days_inactive)) in candidates.into_iter().enumerate() {
                if !port.is_guild_member(guild_id, user_id).await {
                    tracing::info!(
                        user_id,
                        guild_id,
                        entscheidung = "uebersprungen",
                        grund = "cache_unsicher",
                        "Miss-You-Zustellentscheidung"
                    );
                    stats.not_member += 1;
                    continue;
                }

                match self
                    .send_miss_you(port, user_id, guild_id, days_inactive, clock())
                    .await
                {
                    MissYouDecision::Sent => {
                        stats.attempted += 1;
                        stats.delivered += 1;
                    }
                    MissYouDecision::Blocked => {
                        stats.attempted += 1;
                        stats.blocked += 1;
                    }
                    MissYouDecision::PermanentFailed
                    | MissYouDecision::TransientFailed
                    | MissYouDecision::UncertainFailed => {
                        stats.attempted += 1;
                        stats.errors += 1;
                    }
                    MissYouDecision::LookupOrClaimFailed => {
                        stats.errors += 1;
                    }
                    MissYouDecision::Skipped => {}
                }
                if stats.attempted >= MAX_MISS_YOU_DELIVERIES_PER_RUN {
                    stats.not_checked = candidate_count.saturating_sub(index + 1);
                    break 'pages;
                }
            }
            if candidate_count <= page_len {
                break;
            }
            let Some(next_after) = next_after else {
                break;
            };
            after = Some(next_after);
        }
        let (delivery_rate_text, warning) =
            if let Some(delivery_rate) = (stats.delivered * 100).checked_div(stats.attempted) {
                let warning = if delivery_rate < 50 {
                    " ⚠️ WARNUNG: Zustellquote unter 50 %."
                } else {
                    ""
                };
                (format!("{delivery_rate} %"), warning)
            } else if stats.errors > 0 {
                (
                    "keine Versuche".to_string(),
                    " ⚠️ WARNUNG: Fehler vor dem Versand aufgetreten.",
                )
            } else {
                ("keine Versuche".to_string(), "")
            };
        let remaining = miss_you_remaining_suffix(stats.not_checked);
        port.send_log(format!(
            "🔔 Miss-You-Lauf: versucht: {}, zugestellt: {}, DMs zu: {}, nicht mehr auf dem Server: {}, Fehler: {}, Zustellquote: {}.{warning}{remaining}",
            stats.attempted,
            stats.delivered,
            stats.blocked,
            stats.not_member,
            stats.errors,
            delivery_rate_text,
        ))
        .await;
        (MissYouCheckOutcome::Done, clock())
    }

    async fn send_miss_you(
        &self,
        port: &Arc<dyn RetentionPort>,
        user_id: u64,
        guild_id: u64,
        days_inactive: i64,
        claim_at: DateTime<Utc>,
    ) -> MissYouDecision {
        let Ok(user_id_i64) = u64_to_i64(user_id, "user_id") else {
            return MissYouDecision::Skipped;
        };
        let Ok(guild_id_i64) = u64_to_i64(guild_id, "guild_id") else {
            return MissYouDecision::Skipped;
        };
        let opted_out = match crate::privacy::read_opted_out(&self.pool, user_id_i64).await {
            Ok(opted_out) => opted_out,
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    guild_id,
                    entscheidung = "fehler",
                    grund = "privacy_lesefehler",
                    "Miss-You-Zustellentscheidung"
                );
                return MissYouDecision::LookupOrClaimFailed;
            }
        };
        if opted_out {
            tracing::info!(
                writer = "activity.user_retention_messages",
                user_id = user_id_i64,
                entscheidung = "übersprungen",
                grund = "privacy_opt_out",
                "übersprungen wegen Opt-out"
            );
            return MissYouDecision::Skipped;
        }
        let member = port.member_info(guild_id, user_id).await;
        if let Some(m) = &member {
            if m.role_ids.iter().any(|r| EXCLUDED_ROLE_IDS.contains(r)) {
                tracing::info!(
                    user_id,
                    guild_id,
                    entscheidung = "übersprungen",
                    grund = "ausgeschlossene_rolle",
                    "Miss-You-Zustellentscheidung"
                );
                return MissYouDecision::Skipped;
            }
        }
        let display_name = match member.map(|m| m.display_name) {
            Some(name) if !name.trim().is_empty() => name,
            Some(_) | None => match port.fetch_user_name(user_id).await {
                Ok(Some(name)) if !name.trim().is_empty() => name,
                Ok(Some(_)) | Ok(None) => {
                    tracing::warn!(
                        user_id,
                        guild_id,
                        entscheidung = "übersprungen",
                        grund = "nutzername_nicht_gefunden",
                        "Miss-You-Zustellentscheidung"
                    );
                    return MissYouDecision::Skipped;
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        user_id,
                        guild_id,
                        entscheidung = "fehler",
                        grund = "nutzername_lesefehler",
                        "Miss-You-Zustellentscheidung"
                    );
                    return MissYouDecision::LookupOrClaimFailed;
                }
            },
        };
        let (guild_name, icon) = port.guild_label(guild_id).await;

        let claim = match self
            .claim_miss_you(user_id_i64, guild_id_i64, claim_at)
            .await
        {
            Ok(MissYouClaimResult::Claimed(claim)) => claim,
            Ok(MissYouClaimResult::Skipped) => {
                tracing::info!(
                    user_id,
                    guild_id,
                    entscheidung = "übersprungen",
                    grund = "bereits_beansprucht_oder_nicht_berechtigt",
                    "Miss-You-Zustellentscheidung"
                );
                return MissYouDecision::Skipped;
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    guild_id,
                    entscheidung = "fehler",
                    grund = "claim_fehlgeschlagen",
                    "Miss-You-Claim fehlgeschlagen, keine DM gesendet"
                );
                return MissYouDecision::LookupOrClaimFailed;
            }
        };

        let embed = miss_you_embed(&display_name, days_inactive, &guild_name, icon.as_deref());
        let delivery = port
            .send_miss_you_dm(user_id, embed, miss_you_components(guild_id))
            .await;
        let now = chrono::Utc::now();
        match delivery {
            MissYouDelivery::Sent => {
                if let Err(err) = self.confirm_miss_you_sent(user_id_i64, claim, now).await {
                    tracing::warn!(%err, user_id, "Miss-You-Bestätigung konnte nicht gespeichert werden, Claim bleibt bestehen");
                }
                tracing::info!(
                    user_id,
                    guild_id,
                    entscheidung = "zugestellt",
                    grund = "discord_dm_sent",
                    "Miss-You-Zustellentscheidung"
                );
                MissYouDecision::Sent
            }
            MissYouDelivery::Blocked => {
                if let Err(err) = self
                    .finalize_miss_you_terminal(
                        user_id_i64,
                        claim,
                        now,
                        "blocked",
                        Some("DMs disabled".to_string()),
                    )
                    .await
                {
                    tracing::warn!(%err, user_id, "Miss-You-Sperrstatus konnte nicht aktualisiert werden, Claim bleibt bestehen");
                }
                tracing::info!(
                    user_id,
                    guild_id,
                    entscheidung = "blocked",
                    grund = "dms_disabled",
                    "Miss-You-Zustellentscheidung"
                );
                MissYouDecision::Blocked
            }
            MissYouDelivery::Refused(err) => {
                if is_blocked_delivery_error(&err) {
                    if let Err(db_err) = self
                        .finalize_miss_you_terminal(
                            user_id_i64,
                            claim,
                            now,
                            "blocked",
                            Some(err.clone()),
                        )
                        .await
                    {
                        tracing::warn!(%db_err, user_id, "Miss-You-Sperrstatus konnte nicht aktualisiert werden, Claim bleibt bestehen");
                    }
                    tracing::info!(
                        user_id,
                        guild_id,
                        entscheidung = "blocked",
                        grund = %err,
                        "Miss-You-Zustellentscheidung"
                    );
                    return MissYouDecision::Blocked;
                }

                let permanent = is_permanent_delivery_error(&err);
                if permanent {
                    if let Err(db_err) = self
                        .finalize_miss_you_terminal(
                            user_id_i64,
                            claim,
                            now,
                            "failed",
                            Some(err.clone()),
                        )
                        .await
                    {
                        tracing::warn!(%db_err, user_id, "Miss-You-Sperrstatus konnte nicht aktualisiert werden, Claim bleibt bestehen");
                    }
                } else if let Err(db_err) = self
                    .release_miss_you_claim(user_id_i64, claim, now, Some(err.clone()))
                    .await
                {
                    tracing::warn!(%db_err, user_id, "Miss-You-Claim konnte nach Ablehnung nicht freigegeben werden");
                }
                if permanent {
                    tracing::warn!(
                        user_id,
                        guild_id,
                        entscheidung = "permanent_failed",
                        grund = %err,
                        "Miss-You-Zustellentscheidung"
                    );
                    MissYouDecision::PermanentFailed
                } else {
                    tracing::warn!(
                        user_id,
                        guild_id,
                        entscheidung = "transient_failed",
                        grund = %err,
                        "Miss-You-Zustellentscheidung"
                    );
                    MissYouDecision::TransientFailed
                }
            }
            MissYouDelivery::Uncertain(err) => {
                if let Err(db_err) = self
                    .record_miss_you_uncertain(user_id_i64, claim, now, err.clone())
                    .await
                {
                    tracing::warn!(%db_err, user_id, "Miss-You-Unklarstatus konnte nicht protokolliert werden");
                }
                tracing::warn!(
                    user_id,
                    guild_id,
                    entscheidung = "uncertain_failed",
                    grund = %err,
                    "Miss-You-Ausgang unklar, Claim bleibt bestehen"
                );
                MissYouDecision::UncertainFailed
            }
        }
    }

    async fn claim_miss_you(
        &self,
        user_id: i64,
        guild_id: i64,
        claim_at: DateTime<Utc>,
    ) -> CommunityDbResult<MissYouClaimResult> {
        let max_per_user = i64_to_i32(MAX_MISS_YOU_PER_USER, "MAX_MISS_YOU_PER_USER")?;
        let min_gap_cutoff = claim_at - chrono::Duration::days(MIN_DAYS_BETWEEN_MESSAGES);
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tracing::info!(
                writer = "activity.user_retention_tracking.miss_you",
                user_id,
                "übersprungen wegen Opt-out"
            );
            tx.commit().await?;
            return Ok(MissYouClaimResult::Skipped);
        }
        let claimed: Option<(Option<DateTime<Utc>>,)> = sqlx::query_as(
            r#"
            UPDATE activity.user_retention_tracking AS urt
               SET miss_you_count = urt.miss_you_count + 1,
                   last_miss_you_sent_at = $1,
                   updated_at = $1
              FROM (
                   SELECT user_id, last_miss_you_sent_at
                     FROM activity.user_retention_tracking
                    WHERE user_id = $2
                      FOR UPDATE
              ) AS prev
             WHERE urt.user_id = prev.user_id
               AND urt.opted_out = FALSE
               AND urt.miss_you_count < $3
               AND (urt.last_miss_you_sent_at IS NULL OR urt.last_miss_you_sent_at < $4)
            RETURNING prev.last_miss_you_sent_at
            "#,
        )
        .bind(claim_at)
        .bind(user_id)
        .bind(max_per_user)
        .bind(min_gap_cutoff)
        .fetch_optional(&mut *tx)
        .await?;
        let Some((prev_last_sent_at,)) = claimed else {
            tx.commit().await?;
            return Ok(MissYouClaimResult::Skipped);
        };
        advisory_lock(&mut tx, RETENTION_MESSAGES_ID_LOCK).await?;
        let message_id: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(id), 0) + 1 FROM activity.user_retention_messages",
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO activity.user_retention_messages(
                id, user_id, guild_id, message_type, sent_at, delivery_status, error_message
            )
            VALUES ($1, $2, $3, 'miss_you', $4, 'uncertain', NULL)
            "#,
        )
        .bind(message_id)
        .bind(user_id)
        .bind(guild_id)
        .bind(claim_at)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(MissYouClaimResult::Claimed(MissYouClaim {
            message_id,
            claimed_at: claim_at,
            prev_last_sent_at,
        }))
    }

    async fn confirm_miss_you_sent(
        &self,
        user_id: i64,
        claim: MissYouClaim,
        sent_at: DateTime<Utc>,
    ) -> CommunityDbResult<()> {
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tx.commit().await?;
            return Ok(());
        }
        sqlx::query(
            r#"
            UPDATE activity.user_retention_tracking
               SET last_miss_you_sent_at = $1,
                   updated_at = $1
             WHERE user_id = $2
               AND last_miss_you_sent_at = $3
            "#,
        )
        .bind(sent_at)
        .bind(user_id)
        .bind(claim.claimed_at)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE activity.user_retention_messages
               SET sent_at = $1,
                   delivery_status = 'sent',
                   error_message = NULL
             WHERE id = $2
               AND user_id = $3
            "#,
        )
        .bind(sent_at)
        .bind(claim.message_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn finalize_miss_you_terminal(
        &self,
        user_id: i64,
        claim: MissYouClaim,
        now: DateTime<Utc>,
        delivery_status: &str,
        error_message: Option<String>,
    ) -> CommunityDbResult<()> {
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tx.commit().await?;
            return Ok(());
        }
        sqlx::query(
            r#"
            UPDATE activity.user_retention_tracking
               SET last_miss_you_sent_at = $1,
                   updated_at = $2
             WHERE user_id = $3
               AND last_miss_you_sent_at = $4
            "#,
        )
        .bind(claim.prev_last_sent_at)
        .bind(now)
        .bind(user_id)
        .bind(claim.claimed_at)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE activity.user_retention_messages
               SET sent_at = $1,
                   delivery_status = $2,
                   error_message = $3
             WHERE id = $4
               AND user_id = $5
            "#,
        )
        .bind(now)
        .bind(delivery_status)
        .bind(error_message)
        .bind(claim.message_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn release_miss_you_claim(
        &self,
        user_id: i64,
        claim: MissYouClaim,
        now: DateTime<Utc>,
        error_message: Option<String>,
    ) -> CommunityDbResult<()> {
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tx.commit().await?;
            return Ok(());
        }
        sqlx::query(
            r#"
            UPDATE activity.user_retention_tracking
               SET miss_you_count = GREATEST(miss_you_count - 1, 0),
                   last_miss_you_sent_at = $1,
                   updated_at = $2
             WHERE user_id = $3
               AND last_miss_you_sent_at = $4
            "#,
        )
        .bind(claim.prev_last_sent_at)
        .bind(now)
        .bind(user_id)
        .bind(claim.claimed_at)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            UPDATE activity.user_retention_messages
               SET sent_at = $1,
                   delivery_status = 'failed',
                   error_message = $2
             WHERE id = $3
               AND user_id = $4
            "#,
        )
        .bind(now)
        .bind(error_message)
        .bind(claim.message_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn record_miss_you_uncertain(
        &self,
        user_id: i64,
        claim: MissYouClaim,
        now: DateTime<Utc>,
        error_message: String,
    ) -> CommunityDbResult<()> {
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tx.commit().await?;
            return Ok(());
        }
        sqlx::query(
            r#"
            UPDATE activity.user_retention_messages
               SET sent_at = $1,
                   error_message = $2
             WHERE id = $3
               AND user_id = $4
               AND delivery_status = 'uncertain'
            "#,
        )
        .bind(now)
        .bind(error_message)
        .bind(claim.message_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn insert_retention_message(
        &self,
        user_id: i64,
        guild_id: i64,
        message_type: &str,
        sent_at: DateTime<Utc>,
        delivery_status: &str,
        error_message: Option<String>,
    ) -> CommunityDbResult<i64> {
        let mut tx = self.pool.begin().await?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
            tracing::info!(
                writer = "activity.user_retention_messages",
                user_id,
                "übersprungen wegen Opt-out"
            );
            tx.commit().await?;
            return Ok(0);
        }
        advisory_lock(&mut tx, RETENTION_MESSAGES_ID_LOCK).await?;
        let next_id = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(MAX(id), 0) + 1 AS "next_id!: i64"
              FROM activity.user_retention_messages
            "#
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query!(
            r#"
            INSERT INTO activity.user_retention_messages(
                id, user_id, guild_id, message_type, sent_at, delivery_status, error_message
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            "#,
            next_id,
            user_id,
            guild_id,
            message_type,
            sent_at,
            delivery_status,
            error_message,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(next_id)
    }
}

fn is_blocked_delivery_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("dms disabled")
        || (error.contains("50007") && !error.contains("no mutual guild"))
}

fn is_permanent_delivery_error(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("no mutual guild") || error.contains("cannot send messages to this user")
}

/// Miss-You-Embed (Python `_send_miss_you_message`): blau, optional Guild-Icon.
fn miss_you_embed(
    display_name: &str,
    days_inactive: i64,
    guild_name: &str,
    icon: Option<&str>,
) -> Value {
    let mut embed = json!({
        "title": format!("Hey {display_name}, wir vermissen dich! :("),
        "description": format!(
            "Dir ist bestimmt aufgefallen, dass du schon **{days_inactive} Tage** \
             nicht mehr aktiv in der **{guild_name}** warst.\n\n\
             Wir würden uns freuen, dich mal wieder im Voice oder Chat zu sehen.\n\n\
             Falls dich etwas stört oder du Feedback hast, lass es uns bitte wissen \
             - wir wollen den Server für dich besser machen."
        ),
        // discord.Color.blue()
        "color": 0x3498DB,
    });
    if let Some(url) = icon {
        embed["thumbnail"] = json!({ "url": url });
    }
    embed
}

/// Action-Row der Miss-You-DM: Link-Buttons (Server/Voice) + Feedback-Button.
/// Die `guild_id` reist in der `custom_id` mit, weil der Button in einer DM
/// geklickt wird (dort gäbe es sonst keinen Guild-Kontext).
fn miss_you_components(guild_id: u64) -> Value {
    json!([{
        "type": 1,
        "components": [
            { "type": 2, "style": 5, "label": "Zum Server", "emoji": { "name": "🏠" }, "url": SERVER_LINK },
            { "type": 2, "style": 5, "label": "Zum Voice", "emoji": { "name": "🎧" }, "url": VOICE_LINK },
            { "type": 2, "style": 1, "label": "Feedback geben", "emoji": { "name": "💬" }, "custom_id": format!("{FEEDBACK_BTN_PREFIX}{guild_id}") },
        ],
    }])
}

const FEEDBACK_BTN_PREFIX: &str = "retention_feedback:";
const FEEDBACK_MODAL_PREFIX: &str = "retention_feedback_modal:";

struct FeedbackHandler {
    pool: PgPool,
    port: Arc<dyn RetentionPort>,
}

#[async_trait::async_trait]
impl InteractionHandler for FeedbackHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        // Modal-Submit → Feedback in user_retention_messages ablegen.
        if let Some(gid) = interaction.custom_id.strip_prefix(FEEDBACK_MODAL_PREFIX) {
            let guild_id = gid.parse::<u64>().unwrap_or(0);
            let text = interaction
                .options
                .get("feedback")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (Ok(user_id), Ok(guild_id_i64)) = (
                u64_to_i64(interaction.user_id, "interaction.user_id"),
                u64_to_i64(guild_id, "guild_id"),
            ) else {
                return BridgeReply::ephemeral_text(
                    "Diese Discord-ID kann nicht verarbeitet werden.",
                );
            };
            let tracker = RetentionTracker::new(self.pool.clone());
            match tracker
                .insert_retention_message(
                    user_id,
                    guild_id_i64,
                    "feedback",
                    Utc::now(),
                    "received",
                    Some(text),
                )
                .await
            {
                Ok(0) => {
                    return BridgeReply::ephemeral_text(
                        "Dein Feedback wurde nicht gespeichert, weil deine Datenschutzeinstellung das Speichern sperrt.",
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%err, user_id, guild_id, "Retention: Feedback konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "Dein Feedback konnte gerade nicht gespeichert werden. Bitte versuch es gleich noch einmal.",
                    );
                }
            }
            let (guild_name, _) = self.port.guild_label(guild_id).await;
            return BridgeReply::ephemeral_text(format!(
                "Danke für dein Feedback! Wir werden es uns anschauen und versuchen, \
                 **{guild_name}** für dich zu verbessern."
            ));
        }

        // Feedback-Button → Modal öffnen (guild_id wandert in die Modal-custom_id).
        if let Some(gid) = interaction.custom_id.strip_prefix(FEEDBACK_BTN_PREFIX) {
            return BridgeReply {
                modal: Some(ModalSpec {
                    custom_id: format!("{FEEDBACK_MODAL_PREFIX}{gid}"),
                    title: "Feedback geben".to_string(),
                    fields: vec![ModalField {
                        custom_id: "feedback".to_string(),
                        label: "Was können wir verbessern?".to_string(),
                        placeholder:
                            "Erzähl uns, was dich stört oder was wir besser machen können..."
                                .to_string(),
                        value: None,
                        required: true,
                        min_length: 0,
                        max_length: 1000,
                        paragraph: true,
                    }],
                }),
                ..BridgeReply::default()
            };
        }

        BridgeReply::ephemeral_text("Unbekannte Aktion.")
    }
}

struct RetentionOptInState {
    opted_out: bool,
    miss_you_cap_reached: bool,
}

struct OptOutHandler {
    tracker: RetentionTracker,
    opt_out: bool,
}

#[async_trait::async_trait]
impl InteractionHandler for OptOutHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if self.opt_out {
            if let Err(err) = self
                .tracker
                .set_opted_out(interaction.user_id, interaction.guild_id)
                .await
            {
                tracing::warn!(
                    %err,
                    user_id = interaction.user_id,
                    guild_id = interaction.guild_id,
                    "Retention: Opt-out konnte nicht gespeichert werden"
                );
                return BridgeReply::ephemeral_text(
                    "Deine Abmeldung konnte gerade nicht gespeichert werden. Bitte versuch es gleich noch einmal.",
                );
            }
            BridgeReply::ephemeral_text(
                "✅ Du erhältst ab jetzt keine 'Wir vermissen dich'-Nachrichten mehr.",
            )
        } else {
            self.handle_opt_in(interaction.user_id).await
        }
    }
}

impl OptOutHandler {
    async fn handle_opt_in(&self, user_id: u64) -> BridgeReply {
        let Ok(user_id_i64) = u64_to_i64(user_id, "interaction.user_id") else {
            return BridgeReply::ephemeral_text("Diese Discord-ID kann nicht verarbeitet werden.");
        };
        let privacy_blocked = match self.tracker.is_privacy_blocked(user_id_i64).await {
            Ok(blocked) => blocked,
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    "Retention: Datenschutzstatus für Opt-in konnte nicht gelesen werden"
                );
                return BridgeReply::ephemeral_text(
                    "Dein Abmeldestatus konnte gerade nicht geprüft werden. Bitte versuch es gleich noch einmal.",
                );
            }
        };
        if privacy_blocked {
            let state = match self.tracker.retention_optin_state(user_id_i64).await {
                Ok(state) => state,
                Err(err) => {
                    tracing::warn!(
                        %err,
                        user_id,
                        "Retention: Retention-Abmeldestatus für Opt-in konnte nicht gelesen werden"
                    );
                    return BridgeReply::ephemeral_text(
                        "Dein Abmeldestatus konnte gerade nicht geprüft werden. Bitte versuch es gleich noch einmal.",
                    );
                }
            };
            let global_dm_blocked = match dl_central_db::is_global_dm_opted_out(
                &self.tracker.pool,
                user_id,
            )
            .await
            {
                Ok(blocked) => blocked,
                Err(err) => {
                    tracing::warn!(
                        %err,
                        user_id,
                        "Retention: Globaler DM-Status für Opt-in konnte nicht gelesen werden"
                    );
                    return BridgeReply::ephemeral_text(
                        "Dein Abmeldestatus konnte gerade nicht geprüft werden. Bitte versuch es gleich noch einmal.",
                    );
                }
            };
            let base = match (state.opted_out, global_dm_blocked) {
                (true, true) => {
                    "Dein globaler Datenschutz-Opt-out, deine globale Sperre für Bot-DMs und deine Abmeldung für 'Wir vermissen dich'-Nachrichten sind noch aktiv. Heb zuerst mit `/datenschutz-optin` den Datenschutz-Opt-out auf und führ danach `/retention-optin` erneut aus."
                }
                (true, false) => {
                    "Dein globaler Datenschutz-Opt-out und deine Abmeldung für 'Wir vermissen dich'-Nachrichten sind noch aktiv. Heb zuerst mit `/datenschutz-optin` den Datenschutz-Opt-out auf und führ danach `/retention-optin` erneut aus."
                }
                (false, true) => {
                    "Für 'Wir vermissen dich'-Nachrichten war keine eigene Abmeldung gespeichert, aber dein globaler Datenschutz-Opt-out und deine globale Sperre für Bot-DMs sind aktiv. Heb zuerst mit `/datenschutz-optin` den Datenschutz-Opt-out auf und führ danach `/retention-optin` erneut aus."
                }
                (false, false) => {
                    "Für 'Wir vermissen dich'-Nachrichten war keine eigene Abmeldung gespeichert, aber dein globaler Datenschutz-Opt-out ist aktiv. Mit `/datenschutz-optin` hebst du ihn auf."
                }
            };
            let cap_note = if state.miss_you_cap_reached {
                " Das Limit von einer 'Wir vermissen dich'-Nachricht pro Mitglied ist für deinen Account außerdem bereits erreicht, daher wird keine weitere mehr gesendet."
            } else {
                ""
            };
            return BridgeReply::ephemeral_text(format!("{base}{cap_note}"));
        }

        let cleared_retention = match self.tracker.clear_opted_out(user_id).await {
            Ok(cleared) => cleared,
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    "Retention: Opt-in konnte nicht gespeichert werden"
                );
                return BridgeReply::ephemeral_text(
                    "Deine Anmeldung konnte gerade nicht gespeichert werden. Bitte versuch es gleich noch einmal.",
                );
            }
        };

        let state = match self.tracker.retention_optin_state(user_id_i64).await {
            Ok(state) => state,
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    cleared_retention,
                    "Retention: Retention-Status nach Opt-in konnte nicht gelesen werden"
                );
                return BridgeReply::ephemeral_text(if cleared_retention {
                    "Deine Abmeldung für 'Wir vermissen dich'-Nachrichten wurde aufgehoben, aber dein übriger Status konnte gerade nicht vollständig geprüft werden. Bitte führ `/retention-optin` gleich noch einmal aus."
                } else {
                    "Dein Abmeldestatus konnte gerade nicht vollständig geprüft werden. Bitte versuch es gleich noch einmal."
                });
            }
        };

        let global_dm_blocked = match dl_central_db::is_global_dm_opted_out(
            &self.tracker.pool,
            user_id,
        )
        .await
        {
            Ok(blocked) => blocked,
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    cleared_retention,
                    "Retention: Globaler DM-Status nach Opt-in konnte nicht gelesen werden"
                );
                return BridgeReply::ephemeral_text(if cleared_retention {
                    "Deine Abmeldung für 'Wir vermissen dich'-Nachrichten wurde aufgehoben, aber wir konnten gerade nicht prüfen, ob eine globale Sperre für Bot-DMs aktiv ist. Bitte führ `/retention-optin` gleich noch einmal aus."
                } else {
                    "Dein Abmeldestatus konnte gerade nicht vollständig geprüft werden. Bitte versuch es gleich noch einmal."
                });
            }
        };

        let cap_note = if state.miss_you_cap_reached {
            " Das Limit von einer 'Wir vermissen dich'-Nachricht pro Mitglied ist für deinen Account bereits erreicht, daher wird keine weitere mehr gesendet."
        } else {
            ""
        };

        if !global_dm_blocked {
            return if cleared_retention {
                BridgeReply::ephemeral_text(format!(
                    "✅ Deine Abmeldung für 'Wir vermissen dich'-Nachrichten wurde aufgehoben.{cap_note}"
                ))
            } else {
                BridgeReply::ephemeral_text(format!(
                    "Für dich war keine Abmeldung gespeichert; es wurde nichts geändert.{cap_note}"
                ))
            };
        }

        let lead = if cleared_retention {
            "Deine Abmeldung für 'Wir vermissen dich'-Nachrichten wurde aufgehoben."
        } else {
            "Für 'Wir vermissen dich'-Nachrichten war keine eigene Abmeldung gespeichert."
        };

        match dl_central_db::dm_optout::consent_generation(&self.tracker.pool, user_id).await {
            Ok(Some(generation)) => {
                let text = format!(
                    "{lead} Deine globale Sperre für Bot-DMs ist aber noch aktiv. Klick unten auf „Doch wieder Nachrichten erhalten“, um sie aufzuheben.{cap_note}"
                );
                BridgeReply {
                    components: Some(json!([dl_discord::dm_gate::optin_button_row(&generation)])),
                    ..BridgeReply::ephemeral_text(text)
                }
            }
            Ok(None) => BridgeReply::ephemeral_text(format!(
                "{lead} Deine globale Sperre für Bot-DMs ist aber noch aktiv (zum Beispiel aus einer anderen Bot-Abmeldung). Heb zuerst deine übrigen Bot-Abmeldungen auf oder melde dich in <#1459628609705738539>.{cap_note}"
            )),
            Err(err) => {
                tracing::warn!(
                    %err,
                    user_id,
                    "Retention: Freigabe-Generation für globalen DM-Opt-out konnte nicht gelesen werden"
                );
                BridgeReply::ephemeral_text(format!(
                    "{lead} Deine globale Sperre für Bot-DMs ist aber noch aktiv, und der Freigabe-Knopf konnte gerade nicht geladen werden. Bitte führ `/retention-optin` gleich noch einmal aus.{cap_note}"
                ))
            }
        }
    }
}

fn optout_command_spec(name: &str, description: &str) -> CommandSpec {
    CommandSpec {
        definition: json!({
            "name": name,
            "description": description,
            "type": 1,
        }),
    }
}

/// Registriert den Feedback-Button + das Feedback-Modal der Miss-You-DM sowie
/// die Opt-out-/Opt-in-Slash-Commands.
pub fn register(router: &mut InteractionRouter, pool: PgPool, port: Arc<dyn RetentionPort>) {
    let tracker = RetentionTracker::new(pool.clone());
    router.on_command(
        "retention-optout",
        Scope::Feature(FeatureKey::MissYou),
        optout_command_spec(
            "retention-optout",
            "Deaktiviere 'Wir vermissen dich'-Nachrichten",
        ),
        Arc::new(OptOutHandler {
            tracker: tracker.clone(),
            opt_out: true,
        }),
    );
    router.on_command(
        "retention-optin",
        Scope::Feature(FeatureKey::MissYou),
        optout_command_spec(
            "retention-optin",
            "Hebt deine Abmeldung für 'Wir vermissen dich'-Nachrichten auf",
        ),
        Arc::new(OptOutHandler {
            tracker,
            opt_out: false,
        }),
    );

    let handler = Arc::new(FeedbackHandler { pool, port });
    router.on_prefix(
        FEEDBACK_BTN_PREFIX,
        Scope::Feature(FeatureKey::MissYou),
        handler.clone(),
    );
    router.on_prefix(
        FEEDBACK_MODAL_PREFIX,
        Scope::Feature(FeatureKey::MissYou),
        handler,
    );
}

/// Spawnt den Voice-Join-Subscriber, den 30-min-Sync-Loop und den stündlichen
/// Miss-You-Check.
pub fn spawn(
    tracker: RetentionTracker,
    port: Arc<dyn RetentionPort>,
    dispatcher: &dl_discord::Dispatcher,
) {
    {
        let tracker = tracker.clone();
        tokio::spawn(async move {
            if let Err(err) = tracker.ensure_schema().await {
                tracing::warn!(%err, "Retention: Schema-Prüfung fehlgeschlagen");
            }
            loop {
                let now = chrono::Utc::now().timestamp();
                if let Err(e) = tracker.sync_activity_data(now).await {
                    tracing::warn!(%e, "retention-sync fehlgeschlagen");
                }
                tokio::time::sleep(SYNC_INTERVAL).await;
            }
        });
    }

    {
        let tracker = tracker.clone();
        tokio::spawn(async move {
            loop {
                let sleep_for = tracker
                    .run_miss_you_step_with_clock(&port, chrono::Utc::now)
                    .await;
                tokio::time::sleep(sleep_for).await;
            }
        });
    }

    let mut events = dispatcher.subscribe_voice(Scope::Feature(FeatureKey::ActivityStats));
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                // Join (aus dem Nichts) ODER Kanalwechsel zählt als Aktivität.
                Ok(dl_discord::VoiceEvent::Join {
                    guild_id, user_id, ..
                })
                | Ok(dl_discord::VoiceEvent::Move {
                    guild_id, user_id, ..
                }) => {
                    let now = chrono::Utc::now();
                    if let Err(err) = tracker
                        .update_user_activity(
                            user_id,
                            guild_id,
                            now.timestamp(),
                            now.format("%Y-%m-%d").to_string(),
                        )
                        .await
                    {
                        tracing::warn!(
                            %err,
                            user_id,
                            guild_id,
                            "Retention: Nutzeraktivität konnte nicht gespeichert werden"
                        );
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;
    use dl_central_db::testing::{test_pool, TestDb};
    use std::collections::{HashSet, VecDeque};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct MockRetentionPort {
        guild_member: bool,
        guild_members: Option<HashSet<u64>>,
        guild_member_count: Option<usize>,
        member_info_present: bool,
        fetched_name: tokio::sync::Mutex<Result<Option<String>, String>>,
        deliveries: tokio::sync::Mutex<VecDeque<MissYouDelivery>>,
        send_calls: AtomicUsize,
        member_checks: tokio::sync::Mutex<Vec<u64>>,
        logs: tokio::sync::Mutex<Vec<String>>,
    }

    impl MockRetentionPort {
        fn new(
            guild_member: bool,
            guild_member_count: Option<usize>,
            deliveries: impl IntoIterator<Item = MissYouDelivery>,
        ) -> Self {
            Self {
                guild_member,
                guild_members: None,
                guild_member_count,
                member_info_present: true,
                fetched_name: tokio::sync::Mutex::new(Ok(Some("Test".to_string()))),
                deliveries: tokio::sync::Mutex::new(deliveries.into_iter().collect()),
                send_calls: AtomicUsize::new(0),
                member_checks: tokio::sync::Mutex::new(Vec::new()),
                logs: tokio::sync::Mutex::new(Vec::new()),
            }
        }

        fn with_guild_members(mut self, guild_members: impl IntoIterator<Item = u64>) -> Self {
            self.guild_members = Some(guild_members.into_iter().collect());
            self
        }

        fn is_member(&self, user_id: u64) -> bool {
            self.guild_members
                .as_ref()
                .map_or(self.guild_member, |members| members.contains(&user_id))
        }
    }

    #[async_trait::async_trait]
    impl RetentionPort for MockRetentionPort {
        async fn guild_member_count(&self, _guild_id: u64) -> Option<usize> {
            self.guild_member_count
        }

        async fn is_guild_member(&self, _guild_id: u64, user_id: u64) -> bool {
            self.member_checks.lock().await.push(user_id);
            self.is_member(user_id)
        }

        async fn member_info(&self, _guild_id: u64, user_id: u64) -> Option<RetentionMember> {
            (self.member_info_present && self.is_member(user_id)).then(|| RetentionMember {
                display_name: "Test".to_string(),
                role_ids: Vec::new(),
            })
        }

        async fn fetch_user_name(&self, _user_id: u64) -> Result<Option<String>, String> {
            self.fetched_name.lock().await.clone()
        }

        async fn guild_label(&self, _guild_id: u64) -> (String, Option<String>) {
            ("Test-Guild".to_string(), None)
        }

        async fn send_miss_you_dm(
            &self,
            _user_id: u64,
            _embed: Value,
            _components: Value,
        ) -> MissYouDelivery {
            self.send_calls.fetch_add(1, Ordering::SeqCst);
            self.deliveries
                .lock()
                .await
                .pop_front()
                .unwrap_or_else(|| MissYouDelivery::Uncertain("keine Testzustellung".to_string()))
        }

        async fn send_log(&self, text: String) {
            self.logs.lock().await.push(text);
        }
    }

    async fn mk() -> (TestDb, RetentionTracker) {
        let db = test_pool().await.expect("test_pool");
        let tracker = RetentionTracker::new(db.pool().clone());
        tracker.ensure_schema().await.expect("schema");
        (db, tracker)
    }

    async fn enable_dm_suppression(db: &TestDb) {
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(db.pool())
            .await
            .expect("register dm suppression policy");
    }

    fn day(ts: i64) -> String {
        chrono::DateTime::from_timestamp(ts, 0)
            .expect("timestamp")
            .format("%Y-%m-%d")
            .to_string()
    }

    async fn insert_inactive_candidate(db: &TestDb, user_id: i64, now: DateTime<Utc>) {
        insert_inactive_candidates(db, &[user_id], now, 20).await;
    }

    async fn insert_inactive_candidates(
        db: &TestDb,
        user_ids: &[i64],
        now: DateTime<Utc>,
        days_inactive: i64,
    ) {
        let inactive = now - chrono::Duration::days(days_inactive);
        sqlx::query(
            r#"
            INSERT INTO activity.user_retention_tracking(
                user_id, guild_id, first_seen_at, last_active_at, total_active_days,
                avg_weekly_sessions, miss_you_count, opted_out, updated_at
            )
            SELECT user_id, 1, $2, $2, 5, 1.0, 0, FALSE, $3
              FROM UNNEST($1::BIGINT[]) AS candidate(user_id)
            "#,
        )
        .bind(user_ids)
        .bind(inactive)
        .bind(now)
        .execute(db.pool())
        .await
        .expect("insert candidate");
    }

    #[tokio::test]
    async fn update_zaehlt_nur_neuen_tag() {
        let (db, tracker) = mk().await;
        let d1a = 1_780_000_000_i64;
        let d1b = d1a + 3600;
        let d2 = d1a + 86400;
        tracker
            .update_user_activity(5, 1, d1a, day(d1a))
            .await
            .expect("update");
        tracker
            .update_user_activity(5, 1, d1b, day(d1b))
            .await
            .expect("update");
        tracker
            .update_user_activity(5, 1, d2, day(d2))
            .await
            .expect("update");
        let total = sqlx::query_scalar!(
            "SELECT total_active_days FROM activity.user_retention_tracking WHERE user_id = 5"
        )
        .fetch_one(db.pool())
        .await
        .expect("total");
        assert_eq!(total, 2);
    }

    #[tokio::test]
    async fn update_respektiert_opt_out() {
        let (db, tracker) = mk().await;
        sqlx::query!(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (9, TRUE, now())"
        )
        .execute(db.pool())
        .await
        .expect("privacy");
        tracker
            .update_user_activity(9, 1, 1000, "2026-06-01".into())
            .await
            .expect("update");
        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) AS \"count!\" FROM activity.user_retention_tracking WHERE user_id = 9"
        )
        .fetch_one(db.pool())
        .await
        .expect("count");
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn privacy_lock_blockiert_retention_refill_nach_loeschung() {
        let (db, tracker) = mk().await;
        let pool = db.pool().clone();
        let mut erase_tx = pool.begin().await.expect("erase tx");
        dl_central_db::lock_user_privacy(&mut erase_tx, 9)
            .await
            .expect("privacy lock");
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at)
             VALUES(9, TRUE, now())",
        )
        .execute(&mut *erase_tx)
        .await
        .expect("privacy tombstone");

        let write_tracker = tracker.clone();
        let write = tokio::spawn(async move {
            write_tracker
                .update_user_activity(9, 1, 1_780_000_000, day(1_780_000_000))
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        erase_tx.commit().await.expect("erase commit");
        write.await.expect("writer task").expect("writer result");

        tracker
            .insert_retention_message(9, 1, "miss_you", Utc::now(), "sent", None)
            .await
            .expect("message writer");
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT
                (SELECT COUNT(*) FROM activity.user_retention_tracking WHERE user_id = 9) +
                (SELECT COUNT(*) FROM activity.user_retention_messages WHERE user_id = 9)",
        )
        .fetch_one(&pool)
        .await
        .expect("retention refill count");
        assert_eq!(count, 0, "Löschung darf Retention-Profil nicht neu anlegen");
    }

    #[tokio::test]
    async fn sync_berechnet_avg_weekly_utc_bucket() {
        let (db, tracker) = mk().await;
        let started1 = chrono::DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        let started2 = chrono::DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        sqlx::query!(
            r#"
            INSERT INTO activity.voice_session_log(
                id, user_id, guild_id, started_at, ended_at, duration_seconds, points
            )
            VALUES (1, 7, 1, $1, $1, 600, 1),
                   (2, 7, 1, $2, $2, 600, 1)
            "#,
            started1,
            started2,
        )
        .execute(db.pool())
        .await
        .expect("voice sessions");
        let now = chrono::DateTime::parse_from_rfc3339("2026-06-01T13:00:00Z")
            .expect("dt")
            .timestamp();
        let updated = tracker.sync_activity_data(now).await.expect("sync");
        assert_eq!(updated, 1);
        let avg = sqlx::query_scalar!(
            "SELECT avg_weekly_sessions FROM activity.user_retention_tracking WHERE user_id = 7"
        )
        .fetch_one(db.pool())
        .await
        .expect("avg")
        .unwrap_or_default();
        assert!((avg - 2.0).abs() < 0.01, "avg_weekly = {avg}");
    }

    #[tokio::test]
    async fn optout_legt_an_und_optin_setzt_zurueck() {
        let (db, tracker) = mk().await;
        tracker.set_opted_out(42, 7).await.expect("optout");
        let row = sqlx::query!(
            "SELECT guild_id, opted_out FROM activity.user_retention_tracking WHERE user_id = 42"
        )
        .fetch_one(db.pool())
        .await
        .expect("row");
        assert_eq!(row.guild_id, 7);
        assert!(row.opted_out);

        tracker.clear_opted_out(42).await.expect("optin");
        let opted = sqlx::query_scalar!(
            "SELECT opted_out FROM activity.user_retention_tracking WHERE user_id = 42"
        )
        .fetch_one(db.pool())
        .await
        .expect("opted");
        assert!(!opted);
    }

    #[tokio::test]
    async fn optin_ohne_eintrag_legt_nichts_an() {
        let (db, tracker) = mk().await;
        tracker.clear_opted_out(999).await.expect("optin");
        let count = sqlx::query_scalar!(
            "SELECT COUNT(*) AS \"count!\" FROM activity.user_retention_tracking WHERE user_id = 999"
        )
        .fetch_one(db.pool())
        .await
        .expect("count");
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn find_inactive_filtert_jede_bedingung() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        let inactive = now - chrono::Duration::days(20);
        let recent = now - chrono::Duration::days(2);
        let recent_msg = now - chrono::Duration::days(5);
        for (user_id, last_active, active_days, avg, opted_out, miss_count, last_sent) in [
            (1_i64, inactive, 5, 1.0, false, 0, None),
            (2, inactive, 5, 1.0, true, 0, None),
            (3, inactive, 5, 1.0, false, 1, None),
            (4, recent, 5, 1.0, false, 0, None),
            (5, inactive, 1, 1.0, false, 0, None),
            (6, inactive, 5, 0.1, false, 0, None),
            (7, inactive, 5, 1.0, false, 0, Some(recent_msg)),
        ] {
            sqlx::query!(
                r#"
                INSERT INTO activity.user_retention_tracking(
                    user_id, guild_id, first_seen_at, last_active_at, total_active_days,
                    avg_weekly_sessions, last_miss_you_sent_at, miss_you_count, opted_out, updated_at
                )
                VALUES ($1, 1, $2, $2, $3, $4, $5, $6, $7, $8)
                "#,
                user_id,
                last_active,
                active_days,
                avg,
                last_sent,
                miss_count,
                opted_out,
                now,
            )
            .execute(db.pool())
            .await
            .expect("insert tracking");
        }
        let found: Vec<u64> = tracker
            .find_inactive_users(now.timestamp(), None, MISS_YOU_CANDIDATE_PAGE_SIZE)
            .await
            .expect("find_inactive_users")
            .0
            .into_iter()
            .map(|(user_id, _, _)| user_id)
            .collect();
        assert_eq!(found, vec![1]);
    }

    #[tokio::test]
    async fn pagination_erreicht_mitglieder_hinter_einem_vollen_block_nicht_mitglieder() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        let non_members: Vec<i64> = (1_000..1_004).collect();
        let members = [2_000];
        insert_inactive_candidates(&db, &non_members, now, 30).await;
        insert_inactive_candidates(&db, &members, now, 20).await;
        let mock = Arc::new(
            MockRetentionPort::new(false, Some(100), [MissYouDelivery::Sent])
                .with_guild_members(members.iter().map(|&id| id as u64)),
        );
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates_with_page_size(&port, now.timestamp(), 3)
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn pagination_laesst_keinen_kandidaten_aus_und_prueft_keinen_doppelt() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidates(&db, &[8_000, 2_000, 5_000, 1_000, 3_000], now, 20).await;
        let mock = Arc::new(MockRetentionPort::new(false, Some(100), []));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates_with_page_size(&port, now.timestamp(), 2)
            .await;

        assert_eq!(
            *mock.member_checks.lock().await,
            vec![1_000, 2_000, 3_000, 5_000, 8_000]
        );
    }

    #[tokio::test]
    async fn laufbilanz_zaehlt_per_cache_uebersprungene_nicht_mitglieder() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidates(&db, &[3_000, 3_001, 3_002], now, 30).await;
        insert_inactive_candidate(&db, 4_000, now).await;
        let mock = Arc::new(
            MockRetentionPort::new(false, Some(100), [MissYouDelivery::Sent])
                .with_guild_members([4_000]),
        );
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        let logs = mock.logs.lock().await;
        assert!(
            logs.last()
                .is_some_and(|log| log.contains("nicht mehr auf dem Server: 3")),
            "Laufbilanz: {logs:?}"
        );
    }

    #[tokio::test]
    async fn sendelimit_stoppt_nach_50_versuchen_und_bilanziert_offene_kandidaten() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        let candidates: Vec<i64> = (5_000..5_053).collect();
        insert_inactive_candidates(&db, &candidates, now, 20).await;
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            std::iter::repeat_with(|| MissYouDelivery::Sent).take(53),
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates_with_page_size(&port, now.timestamp(), 10)
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 50);
        let logs = mock.logs.lock().await;
        let expected = miss_you_remaining_suffix(3);
        assert!(!expected.is_empty());
        assert!(
            logs.iter().any(|log| log.ends_with(&expected)),
            "Laufbilanz: {logs:?}"
        );
    }

    #[tokio::test]
    async fn cache_miss_veraendert_zaehler_nicht_und_bleibt_kandidat() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 10, now).await;
        let mock = Arc::new(MockRetentionPort::new(false, Some(100), []));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 10",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 0);
        assert!(
            !tracker
                .find_inactive_users(
                    (now + chrono::Duration::days(1)).timestamp(),
                    None,
                    MISS_YOU_CANDIDATE_PAGE_SIZE,
                )
                .await
                .expect("find_inactive_users")
                .0
                .is_empty(),
            "Cache-Miss muss am Folgetag erneut Kandidat sein"
        );
        let message_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM activity.user_retention_messages WHERE user_id = 10",
        )
        .fetch_one(db.pool())
        .await
        .expect("message count");
        assert_eq!(message_count, 0);
    }

    #[tokio::test]
    async fn permanenter_fehler_verhindert_folgeversuch() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 11, now).await;
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [
                MissYouDelivery::Refused(
                    "Cannot send messages to this user due to having no mutual guilds".to_string(),
                ),
                MissYouDelivery::Sent,
            ],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;
        tracker
            .run_miss_you_candidates(&port, (now + chrono::Duration::days(1)).timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 11",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 1);
    }

    #[tokio::test]
    async fn transienter_fehler_erlaubt_folgeversuch() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 12, now).await;
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [
                MissYouDelivery::Refused("HTTP 429 Too Many Requests".to_string()),
                MissYouDelivery::Sent,
            ],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;
        tracker
            .run_miss_you_candidates(&port, (now + chrono::Duration::days(1)).timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 2);
        let statuses = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 12 ORDER BY id",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses");
        assert_eq!(statuses, vec!["failed", "sent"]);
    }

    #[tokio::test]
    async fn blocked_wird_als_blocked_statt_failed_protokolliert() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 13, now).await;
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Refused(
                "Discord API 50007: Cannot send messages to this user (DMs disabled)".to_string(),
            )],
        ));
        let port: Arc<dyn RetentionPort> = mock;

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        let statuses = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 13",
        )
        .fetch_all(db.pool())
        .await
        .expect("delivery statuses");
        assert_eq!(statuses, vec!["blocked"]);
    }

    #[tokio::test]
    async fn fehlende_guild_im_cache_bricht_lauf_ohne_aenderungen_ab() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 14, now).await;
        let mock = Arc::new(MockRetentionPort::new(true, None, [MissYouDelivery::Sent]));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 14",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 0);
        let logs = mock.logs.lock().await;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0], MISS_YOU_CACHE_ABORT_LOG);
    }

    #[tokio::test]
    async fn zu_kleiner_guild_cache_bricht_lauf_ohne_aenderungen_ab() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 15, now).await;
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(99),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 15",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 0);
        let logs = mock.logs.lock().await;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0], MISS_YOU_CACHE_ABORT_LOG);
    }

    #[tokio::test]
    async fn fehlgeschlagener_namensabruf_sendet_nichts_und_bleibt_fuer_naechsten_lauf_offen() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 16, now).await;
        let mut raw = MockRetentionPort::new(true, Some(100), [MissYouDelivery::Sent]);
        raw.member_info_present = false;
        *raw.fetched_name.get_mut() = Err("Discord HTTP 503".to_string());
        let mock = Arc::new(raw);
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        assert!(mock.logs.lock().await.last().is_some_and(|log| {
            log.contains("Fehler: 1")
                && log.contains("keine Versuche")
                && log.contains("WARNUNG")
                && !log.contains("Zustellquote: 100 %")
        }));
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 16",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 0);

        *mock.fetched_name.lock().await = Ok(Some("Anna".to_string()));
        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 16",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 1);
    }

    #[tokio::test]
    async fn optout_optin_und_feedback_melden_schreibfehler() {
        let (db, tracker) = mk().await;
        let port: Arc<dyn RetentionPort> = Arc::new(MockRetentionPort::new(true, Some(100), []));
        let optout_handler = OptOutHandler {
            tracker: tracker.clone(),
            opt_out: true,
        };
        let optin_handler = OptOutHandler {
            tracker: tracker.clone(),
            opt_out: false,
        };
        let feedback_handler = FeedbackHandler {
            pool: db.pool().clone(),
            port,
        };
        db.pool().close().await;

        let optout_reply = optout_handler
            .handle(BridgeInteraction {
                user_id: 42,
                guild_id: 1,
                command: "retention-optout".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let optout_text = optout_reply.content.as_deref().unwrap_or("");
        assert!(optout_text.contains("konnte gerade nicht gespeichert werden"));
        assert!(!optout_text.contains("✅"));

        let optin_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 42,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let optin_text = optin_reply.content.as_deref().unwrap_or("");
        assert!(optin_text.contains("konnte gerade nicht geprüft werden"));
        assert!(!optin_text.contains("✅"));
        assert!(!optin_text.contains("keine Abmeldung gespeichert"));

        let mut options = std::collections::HashMap::new();
        options.insert(
            "feedback".to_string(),
            Value::String("Mehr Voice".to_string()),
        );
        let feedback_reply = feedback_handler
            .handle(BridgeInteraction {
                user_id: 42,
                guild_id: 1,
                custom_id: format!("{FEEDBACK_MODAL_PREFIX}1"),
                options,
                ..BridgeInteraction::default()
            })
            .await;
        let feedback_text = feedback_reply.content.as_deref().unwrap_or("");
        assert!(feedback_text.contains("konnte gerade nicht gespeichert werden"));
        assert!(!feedback_text.contains("Danke"));
    }

    #[tokio::test]
    async fn fehlgeschlagener_last_check_date_read_sendet_nichts() {
        let (db, tracker) = mk().await;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:05:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 17, now).await;
        db.pool().close().await;

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        let sleep = tracker.run_miss_you_step(&port, now).await;

        assert_eq!(sleep, MISS_YOU_RETRY_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        assert!(mock.logs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn fehlgeschlagene_kandidatenabfrage_meldet_fehler_und_laesst_tag_wiederholbar() {
        let (db, tracker) = mk().await;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:05:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 18, now).await;
        kv::set(db.pool(), "retention", "last_check_date", "2026-12-27")
            .await
            .expect("seed kv");
        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking RENAME TO user_retention_tracking_broken",
        )
        .execute(db.pool())
        .await
        .expect("rename table");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent, MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker.run_miss_you_check_at(&port, now).await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        let logs = mock.logs.lock().await;
        assert!(logs
            .last()
            .is_some_and(|log| log.contains("fehlgeschlagen")
                && log.contains("Erneuter Versuch in 10 Minuten.")));
        drop(logs);
        assert_eq!(
            kv::get(db.pool(), "retention", "last_check_date")
                .await
                .expect("read kv")
                .as_deref(),
            Some("2026-12-27")
        );

        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking_broken RENAME TO user_retention_tracking",
        )
        .execute(db.pool())
        .await
        .expect("restore table");

        let retry_time = now + chrono::Duration::seconds(MISS_YOU_RETRY_INTERVAL.as_secs() as i64);
        let after_retry_sleep = tracker.run_miss_you_step(&port, retry_time).await;
        assert_eq!(after_retry_sleep, MISS_YOU_LOOP_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            kv::get(db.pool(), "retention", "last_check_date")
                .await
                .expect("read kv")
                .as_deref(),
            Some("2026-12-28")
        );

        let next_tick = retry_time + chrono::Duration::seconds(after_retry_sleep.as_secs() as i64);
        let _ = tracker.run_miss_you_step(&port, next_tick).await;
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn miss_you_loop_retries_after_10_minutes_inside_check_hour_and_never_promises_impossible_retry(
    ) {
        let (db, tracker) = mk().await;
        let t_early = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:05:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 19, t_early).await;
        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking RENAME TO user_retention_tracking_missing",
        )
        .execute(db.pool())
        .await
        .expect("break table");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        let sleep_1 = tracker.run_miss_you_step(&port, t_early).await;
        assert_eq!(sleep_1, MISS_YOU_RETRY_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        assert!(mock
            .logs
            .lock()
            .await
            .last()
            .is_some_and(|l| l.contains("Erneuter Versuch in 10 Minuten.")));

        let t_late = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:55:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        let sleep_late = tracker.run_miss_you_step(&port, t_late).await;
        assert_eq!(sleep_late, MISS_YOU_LOOP_INTERVAL);
        assert!(mock
            .logs
            .lock()
            .await
            .last()
            .is_some_and(|l| !l.contains("Erneuter Versuch")
                && l.contains("Heute kein weiterer Versuch mehr")));

        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking_missing RENAME TO user_retention_tracking",
        )
        .execute(db.pool())
        .await
        .expect("restore table");

        let t_retry = t_early + chrono::Duration::seconds(sleep_1.as_secs() as i64);
        assert_eq!(t_retry.hour(), CHECK_HOUR);
        let sleep_2 = tracker.run_miss_you_step(&port, t_retry).await;
        assert_eq!(sleep_2, MISS_YOU_LOOP_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);

        let t_after = t_retry + chrono::Duration::seconds(sleep_2.as_secs() as i64);
        let _ = tracker.run_miss_you_step(&port, t_after).await;
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn miss_you_mark_write_failure_sends_nothing_and_retries() {
        let (db, tracker) = mk().await;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:05:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 20, now).await;
        sqlx::query(
            r#"
            CREATE OR REPLACE FUNCTION reject_retention_kv_write() RETURNS trigger AS $$
            BEGIN
                IF NEW.ns = 'retention' AND NEW.k = 'last_check_date' THEN
                    RAISE EXCEPTION 'simulated kv write failure';
                END IF;
                RETURN NEW;
            END;
            $$ LANGUAGE plpgsql;
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create trigger fn");
        sqlx::query(
            r#"
            CREATE TRIGGER trg_reject_retention_kv_write
            BEFORE INSERT OR UPDATE ON bot.kv_store
            FOR EACH ROW EXECUTE FUNCTION reject_retention_kv_write();
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create trigger");

        kv::set(db.pool(), "retention", "unrelated_key", "ok")
            .await
            .expect("other kv keys must still write while trigger targets last_check_date");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        let sleep = tracker.run_miss_you_step(&port, now).await;
        assert_eq!(sleep, MISS_YOU_RETRY_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        assert!(mock
            .logs
            .lock()
            .await
            .last()
            .is_some_and(|l| l.contains("Tagesdatum konnte nicht gespeichert werden")
                && l.contains("Erneuter Versuch in 10 Minuten.")));

        sqlx::query("DROP TRIGGER trg_reject_retention_kv_write ON bot.kv_store")
            .execute(db.pool())
            .await
            .expect("drop trigger");
        let retry_time = now + chrono::Duration::seconds(sleep.as_secs() as i64);
        let sleep_after = tracker.run_miss_you_step(&port, retry_time).await;
        assert_eq!(sleep_after, MISS_YOU_LOOP_INTERVAL);
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn miss_you_later_page_failure_keeps_day_marked_and_does_not_repeat_today() {
        let (db, tracker) = mk().await;
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:05:00Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 21, now).await;
        insert_inactive_candidate(&db, 22, now).await;

        struct DropTableAfterFirstDmPort {
            pool: PgPool,
            sent: AtomicUsize,
            logs: tokio::sync::Mutex<Vec<String>>,
        }

        #[async_trait::async_trait]
        impl RetentionPort for DropTableAfterFirstDmPort {
            async fn guild_member_count(&self, _guild_id: u64) -> Option<usize> {
                Some(100)
            }
            async fn is_guild_member(&self, _guild_id: u64, _user_id: u64) -> bool {
                true
            }
            async fn member_info(&self, _guild_id: u64, user_id: u64) -> Option<RetentionMember> {
                Some(RetentionMember {
                    display_name: format!("User-{user_id}"),
                    role_ids: Vec::new(),
                })
            }
            async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String> {
                Ok(Some(format!("User-{user_id}")))
            }
            async fn guild_label(&self, _guild_id: u64) -> (String, Option<String>) {
                ("Test Guild".to_string(), None)
            }
            async fn send_miss_you_dm(
                &self,
                _user_id: u64,
                _embed: Value,
                _components: Value,
            ) -> MissYouDelivery {
                let count = self.sent.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    let _ = sqlx::query(
                        "ALTER TABLE activity.user_retention_tracking RENAME TO user_retention_tracking_midrun",
                    )
                    .execute(&self.pool)
                    .await;
                }
                MissYouDelivery::Sent
            }
            async fn send_log(&self, text: String) {
                self.logs.lock().await.push(text);
            }
        }

        let port_impl = Arc::new(DropTableAfterFirstDmPort {
            pool: db.pool().clone(),
            sent: AtomicUsize::new(0),
            logs: tokio::sync::Mutex::new(Vec::new()),
        });
        let port: Arc<dyn RetentionPort> = port_impl.clone();

        let outcome = tracker
            .run_miss_you_check_at_with_page_size(&port, now, 1)
            .await;
        assert_eq!(outcome, MissYouCheckOutcome::Done);
        assert_eq!(
            miss_you_retry_decision(now, outcome).sleep,
            MISS_YOU_LOOP_INTERVAL
        );
        assert_eq!(port_impl.sent.load(Ordering::SeqCst), 1);
        assert_eq!(
            kv::get(db.pool(), "retention", "last_check_date")
                .await
                .expect("read kv")
                .as_deref(),
            Some("2026-12-28")
        );
        let last_log = port_impl
            .logs
            .lock()
            .await
            .last()
            .cloned()
            .expect("log present");
        assert!(last_log.contains("zugestellt: 1"), "log: {last_log}");
        assert!(last_log.contains("morgigen Lauf"), "log: {last_log}");

        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking_midrun RENAME TO user_retention_tracking",
        )
        .execute(db.pool())
        .await
        .expect("restore table");

        let later_same_hour = now + chrono::Duration::minutes(10);
        let second_outcome = tracker
            .run_miss_you_check_at_with_page_size(&port, later_same_hour, 1)
            .await;
        assert_eq!(second_outcome, MissYouCheckOutcome::Skipped);
        assert_eq!(port_impl.sent.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn privacy_optout_feedback_and_empty_optin_do_not_claim_stored() {
        let (db, tracker) = mk().await;
        enable_dm_suppression(&db).await;
        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (4201, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("seed privacy opt-out");

        let port: Arc<dyn RetentionPort> = Arc::new(MockRetentionPort::new(true, Some(100), []));
        let feedback_handler = FeedbackHandler {
            pool: db.pool().clone(),
            port,
        };
        let mut options = std::collections::HashMap::new();
        options.insert(
            "feedback".to_string(),
            Value::String("Guter Server".to_string()),
        );
        let reply = feedback_handler
            .handle(BridgeInteraction {
                user_id: 4201,
                guild_id: 1,
                custom_id: format!("{FEEDBACK_MODAL_PREFIX}1"),
                options,
                ..BridgeInteraction::default()
            })
            .await;
        let text = reply.content.as_deref().unwrap_or("");
        assert!(text.contains("Datenschutzeinstellung"), "text: {text}");
        assert!(text.contains("nicht gespeichert"), "text: {text}");
        assert!(!text.contains("Danke"), "text: {text}");

        let optin_handler = OptOutHandler {
            tracker,
            opt_out: false,
        };
        let optin_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 4202,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let optin_text = optin_reply.content.as_deref().unwrap_or("");
        assert!(
            optin_text.contains("keine Abmeldung gespeichert"),
            "text: {optin_text}"
        );
        assert!(!optin_text.contains("✅"), "text: {optin_text}");
    }

    #[tokio::test]
    async fn miss_you_claim_write_failure_sends_no_dm_and_counts_error() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 30, now).await;
        sqlx::query(
            r#"
            CREATE OR REPLACE FUNCTION reject_miss_you_claim() RETURNS trigger AS $$
            BEGIN
                RAISE EXCEPTION 'simulated claim write failure';
            END;
            $$ LANGUAGE plpgsql;
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create fn");
        sqlx::query(
            r#"
            CREATE TRIGGER trg_reject_miss_you_claim
            BEFORE UPDATE ON activity.user_retention_tracking
            FOR EACH ROW EXECUTE FUNCTION reject_miss_you_claim();
            "#,
        )
        .execute(db.pool())
        .await
        .expect("create trigger");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        assert!(mock.logs.lock().await.last().is_some_and(|log| {
            log.contains("Fehler: 1")
                && log.contains("keine Versuche")
                && log.contains("WARNUNG")
                && !log.contains("Zustellquote: 100 %")
        }));
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 30",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 0);
    }

    #[tokio::test]
    async fn miss_you_privacy_read_failure_counts_as_lookup_error_and_sends_nothing() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();
        db.pool().close().await;

        let decision = tracker.send_miss_you(&port, 30, 1, 30, now).await;

        assert!(matches!(decision, MissYouDecision::LookupOrClaimFailed));
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn miss_you_confirm_write_failure_never_sends_second_dm_next_day() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 31, now).await;

        struct FailConfirmAfterSendPort {
            pool: PgPool,
            send_calls: AtomicUsize,
            logs: tokio::sync::Mutex<Vec<String>>,
        }

        #[async_trait::async_trait]
        impl RetentionPort for FailConfirmAfterSendPort {
            async fn guild_member_count(&self, _guild_id: u64) -> Option<usize> {
                Some(100)
            }
            async fn is_guild_member(&self, _guild_id: u64, _user_id: u64) -> bool {
                true
            }
            async fn member_info(&self, _guild_id: u64, user_id: u64) -> Option<RetentionMember> {
                Some(RetentionMember {
                    display_name: format!("User-{user_id}"),
                    role_ids: Vec::new(),
                })
            }
            async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String> {
                Ok(Some(format!("User-{user_id}")))
            }
            async fn guild_label(&self, _guild_id: u64) -> (String, Option<String>) {
                ("Test Guild".to_string(), None)
            }
            async fn send_miss_you_dm(
                &self,
                _user_id: u64,
                _embed: Value,
                _components: Value,
            ) -> MissYouDelivery {
                self.send_calls.fetch_add(1, Ordering::SeqCst);
                sqlx::query(
                    r#"
                    CREATE OR REPLACE FUNCTION reject_miss_you_confirm() RETURNS trigger AS $$
                    BEGIN
                        RAISE EXCEPTION 'simulated confirm write failure';
                    END;
                    $$ LANGUAGE plpgsql;
                    "#,
                )
                .execute(&self.pool)
                .await
                .expect("create confirm fn");
                sqlx::query(
                    r#"
                    CREATE TRIGGER trg_reject_miss_you_confirm_tracking
                    BEFORE UPDATE ON activity.user_retention_tracking
                    FOR EACH ROW EXECUTE FUNCTION reject_miss_you_confirm();
                    "#,
                )
                .execute(&self.pool)
                .await
                .expect("create tracking trigger");
                sqlx::query(
                    r#"
                    CREATE TRIGGER trg_reject_miss_you_confirm_msg
                    BEFORE INSERT OR UPDATE ON activity.user_retention_messages
                    FOR EACH ROW EXECUTE FUNCTION reject_miss_you_confirm();
                    "#,
                )
                .execute(&self.pool)
                .await
                .expect("create msg trigger");
                MissYouDelivery::Sent
            }
            async fn send_log(&self, text: String) {
                self.logs.lock().await.push(text);
            }
        }

        let port_impl = Arc::new(FailConfirmAfterSendPort {
            pool: db.pool().clone(),
            send_calls: AtomicUsize::new(0),
            logs: tokio::sync::Mutex::new(Vec::new()),
        });
        let port: Arc<dyn RetentionPort> = port_impl.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;
        assert_eq!(port_impl.send_calls.load(Ordering::SeqCst), 1);

        sqlx::query(
            "DROP TRIGGER trg_reject_miss_you_confirm_tracking ON activity.user_retention_tracking",
        )
        .execute(db.pool())
        .await
        .expect("drop tracking trigger");
        sqlx::query(
            "DROP TRIGGER trg_reject_miss_you_confirm_msg ON activity.user_retention_messages",
        )
        .execute(db.pool())
        .await
        .expect("drop msg trigger");

        let next_day = now + chrono::Duration::days(1);
        tracker
            .run_miss_you_candidates(&port, next_day.timestamp())
            .await;
        assert_eq!(port_impl.send_calls.load(Ordering::SeqCst), 1);

        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 31",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 1);
        let statuses = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 31",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses");
        assert_eq!(statuses, vec!["uncertain"]);
    }

    #[tokio::test]
    async fn miss_you_restart_between_claim_and_send_never_sends_second_dm() {
        let (db, tracker_before_restart) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 32, now).await;

        let claimed = tracker_before_restart
            .claim_miss_you(32, 1, now)
            .await
            .expect("claim ok");
        assert!(matches!(claimed, MissYouClaimResult::Claimed(_)));
        let statuses_before_restart = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 32",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses before restart");
        assert_eq!(statuses_before_restart, vec!["uncertain"]);
        drop(tracker_before_restart);

        let tracker_after_restart = RetentionTracker::new(db.pool().clone());
        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker_after_restart
            .run_miss_you_candidates(&port, (now + chrono::Duration::days(1)).timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 0);
        let statuses_after_restart = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 32",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses after restart");
        assert_eq!(statuses_after_restart, vec!["uncertain"]);
    }

    #[tokio::test]
    async fn miss_you_two_parallel_runs_send_at_most_one_dm() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 33, now).await;

        struct SlowSendPort {
            send_calls: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl RetentionPort for SlowSendPort {
            async fn guild_member_count(&self, _guild_id: u64) -> Option<usize> {
                Some(100)
            }
            async fn is_guild_member(&self, _guild_id: u64, _user_id: u64) -> bool {
                true
            }
            async fn member_info(&self, _guild_id: u64, user_id: u64) -> Option<RetentionMember> {
                Some(RetentionMember {
                    display_name: format!("User-{user_id}"),
                    role_ids: Vec::new(),
                })
            }
            async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String> {
                Ok(Some(format!("User-{user_id}")))
            }
            async fn guild_label(&self, _guild_id: u64) -> (String, Option<String>) {
                ("Test Guild".to_string(), None)
            }
            async fn send_miss_you_dm(
                &self,
                _user_id: u64,
                _embed: Value,
                _components: Value,
            ) -> MissYouDelivery {
                tokio::time::sleep(Duration::from_millis(50)).await;
                self.send_calls.fetch_add(1, Ordering::SeqCst);
                MissYouDelivery::Sent
            }
            async fn send_log(&self, _text: String) {}
        }

        let slow_port = Arc::new(SlowSendPort {
            send_calls: AtomicUsize::new(0),
        });
        let port: Arc<dyn RetentionPort> = slow_port.clone();
        let tracker_a = tracker.clone();
        let tracker_b = tracker.clone();

        let _ = tokio::join!(
            tracker_a.run_miss_you_candidates(&port, now.timestamp()),
            tracker_b.run_miss_you_candidates(&port, now.timestamp()),
        );

        assert_eq!(slow_port.send_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn miss_you_uncertain_outcome_keeps_claim_and_prevents_second_dm() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 34, now).await;

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [
                MissYouDelivery::Uncertain("HTTP 503 Service Unavailable".to_string()),
                MissYouDelivery::Sent,
            ],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;
        tracker
            .run_miss_you_candidates(&port, (now + chrono::Duration::days(1)).timestamp())
            .await;

        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
        let miss_you_count = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 34",
        )
        .fetch_one(db.pool())
        .await
        .expect("miss_you_count");
        assert_eq!(miss_you_count, 1);
        let statuses = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 34",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses");
        assert_eq!(statuses, vec!["uncertain"]);
    }

    #[tokio::test]
    async fn miss_you_slow_failure_across_1250_uses_run_end_time_for_log_and_sleep() {
        let (db, tracker) = mk().await;
        let started_at = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:49:55Z")
            .expect("dt")
            .with_timezone(&Utc);
        let ended_at = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:50:05Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 35, started_at).await;
        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking RENAME TO user_retention_tracking_slow_fail",
        )
        .execute(db.pool())
        .await
        .expect("break table");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();
        let tick = AtomicUsize::new(0);
        let sleep = tracker
            .run_miss_you_step_with_clock(&port, || {
                if tick.fetch_add(1, Ordering::SeqCst) == 0 {
                    started_at
                } else {
                    ended_at
                }
            })
            .await;

        assert_eq!(sleep, MISS_YOU_LOOP_INTERVAL);
        assert!(mock.logs.lock().await.last().is_some_and(|log| {
            !log.contains("Erneuter Versuch in 10 Minuten.")
                && log.contains("Heute kein weiterer Versuch mehr; nächster Lauf morgen.")
        }));
    }

    #[tokio::test]
    async fn miss_you_retry_sleep_subtracts_send_log_delay_to_stay_in_check_hour() {
        let (db, tracker) = mk().await;
        let started_at = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:49:50Z")
            .expect("dt")
            .with_timezone(&Utc);
        let ended_at = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:49:55Z")
            .expect("dt")
            .with_timezone(&Utc);
        let after_log = chrono::DateTime::parse_from_rfc3339("2026-12-28T12:50:05Z")
            .expect("dt")
            .with_timezone(&Utc);
        insert_inactive_candidate(&db, 36, started_at).await;
        sqlx::query(
            "ALTER TABLE activity.user_retention_tracking RENAME TO user_retention_tracking_slow_log",
        )
        .execute(db.pool())
        .await
        .expect("break table");

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [MissYouDelivery::Sent],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();
        let tick = AtomicUsize::new(0);
        let sleep = tracker
            .run_miss_you_step_with_clock(&port, || match tick.fetch_add(1, Ordering::SeqCst) {
                0 => started_at,
                1 => ended_at,
                _ => after_log,
            })
            .await;

        assert_eq!(sleep, Duration::from_secs(590));
        let wakeup = after_log + chrono::Duration::seconds(sleep.as_secs() as i64);
        assert_eq!(wakeup.hour(), CHECK_HOUR);
        assert!(mock
            .logs
            .lock()
            .await
            .last()
            .is_some_and(|log| log.contains("Erneuter Versuch in 10 Minuten.")));
    }

    #[tokio::test]
    async fn miss_you_refused_before_send_releases_claim_and_next_run_sends_once() {
        let (db, tracker) = mk().await;
        let now = utc_from_unix(2_000_000_000).expect("now");
        insert_inactive_candidate(&db, 37, now).await;

        let mock = Arc::new(MockRetentionPort::new(
            true,
            Some(100),
            [
                MissYouDelivery::Refused("HTTP 503 (Code 0): Service Unavailable".to_string()),
                MissYouDelivery::Sent,
            ],
        ));
        let port: Arc<dyn RetentionPort> = mock.clone();

        tracker
            .run_miss_you_candidates(&port, now.timestamp())
            .await;
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 1);
        let count_after_refusal = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 37",
        )
        .fetch_one(db.pool())
        .await
        .expect("count after refusal");
        assert_eq!(count_after_refusal, 0);
        let statuses_after_refusal = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 37 ORDER BY id",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses after refusal");
        assert_eq!(statuses_after_refusal, vec!["failed"]);

        tracker
            .run_miss_you_candidates(&port, (now + chrono::Duration::days(1)).timestamp())
            .await;
        assert_eq!(mock.send_calls.load(Ordering::SeqCst), 2);
        let count_after_retry = sqlx::query_scalar::<_, i32>(
            "SELECT miss_you_count FROM activity.user_retention_tracking WHERE user_id = 37",
        )
        .fetch_one(db.pool())
        .await
        .expect("count after retry");
        assert_eq!(count_after_retry, 1);
        let statuses_after_retry = sqlx::query_scalar::<_, String>(
            "SELECT delivery_status FROM activity.user_retention_messages WHERE user_id = 37 ORDER BY id",
        )
        .fetch_all(db.pool())
        .await
        .expect("statuses after retry");
        assert_eq!(statuses_after_retry, vec!["failed", "sent"]);
    }

    #[tokio::test]
    async fn retention_optin_reports_global_dm_and_privacy_blocks_without_silent_lift() {
        let (db, tracker) = mk().await;
        enable_dm_suppression(&db).await;

        let optin_handler = OptOutHandler {
            tracker: tracker.clone(),
            opt_out: false,
        };

        dl_central_db::set_dm_opted_out(db.pool(), 5001, "dm_optout_button")
            .await
            .expect("seed global dm optout");
        let global_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 5001,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let global_text = global_reply.content.as_deref().unwrap_or("");
        assert!(!global_text.contains("✅"), "text: {global_text}");
        assert!(
            global_text.contains("globale Sperre für Bot-DMs"),
            "text: {global_text}"
        );
        assert!(
            global_reply
                .components
                .as_ref()
                .is_some_and(|c| c.to_string().contains("dm_optout:undo:")),
            "components: {:?}",
            global_reply.components
        );
        assert!(
            dl_central_db::is_dm_opted_out(db.pool(), 5001)
                .await
                .expect("still opted out"),
            "global dm opt-out must not be lifted silently"
        );

        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (5002, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("seed privacy optout");
        let privacy_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 5002,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let privacy_text = privacy_reply.content.as_deref().unwrap_or("");
        assert!(!privacy_text.contains("✅"), "text: {privacy_text}");
        assert!(
            !privacy_text.contains("es wurde nichts geändert"),
            "text: {privacy_text}"
        );
        assert!(
            privacy_text.contains("/datenschutz-optin"),
            "text: {privacy_text}"
        );

        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (5003, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("seed privacy optout");
        dl_central_db::set_dm_opted_out(db.pool(), 5003, "dm_optout_button")
            .await
            .expect("seed global dm optout");
        let both_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 5003,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let both_text = both_reply.content.as_deref().unwrap_or("");
        assert!(
            both_text.contains("/datenschutz-optin"),
            "text: {both_text}"
        );
        assert!(
            both_text.contains("globale Sperre für Bot-DMs"),
            "text: {both_text}"
        );

        tracker
            .set_opted_out(5004, 1)
            .await
            .expect("retention optout");
        let after_retention_optout = optin_handler
            .handle(BridgeInteraction {
                user_id: 5004,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let after_text = after_retention_optout.content.as_deref().unwrap_or("");
        assert!(!after_text.contains("✅"), "text: {after_text}");
        assert!(
            after_text.contains("aufgehoben") && after_text.contains("globale Sperre für Bot-DMs"),
            "text: {after_text}"
        );
        assert!(
            after_retention_optout
                .components
                .as_ref()
                .is_some_and(|c| c.to_string().contains("dm_optout:undo:")),
            "components: {:?}",
            after_retention_optout.components
        );
    }

    #[tokio::test]
    async fn retention_optin_never_promises_another_dm_when_cap_is_reached() {
        let (db, tracker) = mk().await;
        enable_dm_suppression(&db).await;

        let optin_handler = OptOutHandler {
            tracker: tracker.clone(),
            opt_out: false,
        };

        for (user_id, delivery_status) in [
            (5101_u64, "sent"),
            (5102_u64, "blocked"),
            (5103_u64, "failed"),
            (5104_u64, "uncertain"),
        ] {
            sqlx::query(
                "INSERT INTO activity.user_retention_tracking \
                 (user_id, guild_id, first_seen_at, last_active_at, total_active_days, avg_weekly_sessions, last_miss_you_sent_at, miss_you_count, opted_out, updated_at) \
                 VALUES ($1, 1, now() - INTERVAL '30 days', now() - INTERVAL '20 days', 10, 2.0, now() - INTERVAL '1 day', 1, TRUE, now())",
            )
            .bind(user_id as i64)
            .execute(db.pool())
            .await
            .expect("seed cap-reached tracking");
            sqlx::query(
                "INSERT INTO activity.user_retention_messages \
                 (id, user_id, guild_id, message_type, sent_at, delivery_status, error_message) \
                 VALUES ($1, $1, 1, 'miss_you', now() - INTERVAL '1 day', $2, NULL)",
            )
            .bind(user_id as i64)
            .bind(delivery_status)
            .execute(db.pool())
            .await
            .expect("seed attempt row");

            let reply = optin_handler
                .handle(BridgeInteraction {
                    user_id,
                    guild_id: 1,
                    command: "retention-optin".to_string(),
                    ..BridgeInteraction::default()
                })
                .await;
            let text = reply.content.as_deref().unwrap_or("");
            assert!(
                text.contains("aufgehoben") && text.contains("Limit von einer"),
                "status {delivery_status}: {text}"
            );
            assert!(
                !text.contains("erhältst wieder") && !text.contains("noch nicht wieder"),
                "status {delivery_status}: {text}"
            );
            let remaining: (bool, i32) = sqlx::query_as(
                "SELECT opted_out, miss_you_count FROM activity.user_retention_tracking WHERE user_id = $1",
            )
            .bind(user_id as i64)
            .fetch_one(db.pool())
            .await
            .expect("check row");
            assert_eq!(remaining, (false, 1));
        }

        sqlx::query(
            "INSERT INTO activity.user_retention_tracking \
             (user_id, guild_id, first_seen_at, last_active_at, total_active_days, avg_weekly_sessions, last_miss_you_sent_at, miss_you_count, opted_out, updated_at) \
             VALUES (5105, 1, now() - INTERVAL '30 days', now() - INTERVAL '20 days', 10, 2.0, now() - INTERVAL '1 day', 1, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("seed global+cap");
        dl_central_db::set_dm_opted_out(db.pool(), 5105, "dm_optout_button")
            .await
            .expect("seed global dm optout");
        let global_cap_reply = optin_handler
            .handle(BridgeInteraction {
                user_id: 5105,
                guild_id: 1,
                command: "retention-optin".to_string(),
                ..BridgeInteraction::default()
            })
            .await;
        let global_cap_text = global_cap_reply.content.as_deref().unwrap_or("");
        assert!(
            global_cap_text.contains("aufgehoben")
                && global_cap_text.contains("globale Sperre für Bot-DMs")
                && global_cap_text.contains("Limit von einer"),
            "text: {global_cap_text}"
        );
        assert!(
            !global_cap_text.contains("noch nicht wieder"),
            "text: {global_cap_text}"
        );
    }
}
