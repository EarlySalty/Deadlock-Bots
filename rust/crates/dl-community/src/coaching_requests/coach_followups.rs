use super::effect_attempts::{effect_open_sql, Attempt, EFFECT_TAKEAWAY_REMINDER};
use super::flow::text_body;
use super::*;
use crate::coaching_rework::matching::profile_complete;
use crate::coaching_rework::suggestion_log::{self, COACH_DISCORD_ID_SQL};
use crate::coaching_rework::texts;
use chrono::{DateTime, Duration, Utc};

pub(crate) const WELCOME_EXISTING_STEP: &str = "welcome_existing_coaches";
pub(crate) const LAUNCH_ANCHOR_STEP: &str = "launch";
pub(crate) const ONBOARDING_SEED_STEP: &str = "coach_onboarding_seed";

const TAKEAWAY_REMINDER_AFTER_DAYS: i64 = 3;
const ONBOARDING_REMINDER_AFTER_DAYS: i64 = 7;
const RECONCILE_BATCH: i64 = 50;
const MAX_ONBOARDING_REMINDER_ATTEMPTS: i32 = 5;

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

pub(crate) fn launch_anchor_set_sql() -> String {
    format!(
        "EXISTS (SELECT 1 FROM coaching.launch_steps la WHERE la.step = '{LAUNCH_ANCHOR_STEP}' AND la.done_at IS NOT NULL)"
    )
}

pub(crate) fn new_flow_sql(column: &str) -> String {
    format!(
        "({column} IS NOT NULL AND {} AND (NOT ({}) OR {}))",
        launch_anchor_set_sql(),
        super::future_only::future_only_sql(),
        after_launch_sql(column)
    )
}

pub(crate) fn after_launch_sql(column: &str) -> String {
    format!(
        "{column} >= (SELECT la.started_at FROM coaching.launch_steps la WHERE la.step = '{LAUNCH_ANCHOR_STEP}' AND la.done_at IS NOT NULL)"
    )
}

struct TakeawayDue {
    session_id: String,
    coach_id: u64,
    player_id: u64,
}

impl CoachingRequests {
    pub(super) async fn run_followups(&self) {
        if self.port.future_only_delivery_required() {
            return;
        }
        match future_only_active(&self.pool).await {
            Ok(false) => {}
            Ok(true) => return,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Followups gesperrt: Launch-Modus nicht lesbar");
                return;
            }
        }
        if self.port.takeaway_reminder_enabled() {
            if let Err(err) = self.send_takeaway_reminders().await {
                tracing::warn!(%err, "Takeaway-Erinnerungen fehlgeschlagen");
            }
        }
        if let Err(err) = self.reconcile_onboarding().await {
            tracing::warn!(%err, "Coach-Onboarding-Abgleich fehlgeschlagen");
        }
        if let Err(err) = self.send_onboarding_reminders().await {
            tracing::warn!(%err, "Onboarding-Erinnerungen fehlgeschlagen");
        }
    }

    async fn takeaway_reminders_due(&self) -> Result<Vec<TakeawayDue>, String> {
        let rows = sqlx::query(&format!(
            r#"
            SELECT s.id, s.discord_user_id, {COACH_DISCORD_ID_SQL} AS coach_discord_id
              FROM coaching.sessions s
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE s.takeaway_link_sent_at IS NOT NULL
               AND s.takeaway_link_sent_at <= $1
               AND s.takeaway_reminder_sent_at IS NULL
               AND {after_launch}
               AND {open}
               AND NOT EXISTS (
                   SELECT 1 FROM coaching.session_notes n
                    WHERE n.session_id = s.id AND n.visibility = 'shared_with_user'
               )
             ORDER BY s.takeaway_link_sent_at, s.id
             LIMIT {RECONCILE_BATCH}
            "#,
            open = effect_open_sql(EFFECT_TAKEAWAY_REMINDER, "s.id", "$2"),
            after_launch = after_launch_sql("s.created_at"),
        ))
        .bind(self.now() - Duration::days(TAKEAWAY_REMINDER_AFTER_DAYS))
        .bind(self.now())
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut due = Vec::with_capacity(rows.len());
        for row in rows {
            let coach: Option<i64> = row.try_get("coach_discord_id").map_err(db_err)?;
            let player: Option<i64> = row.try_get("discord_user_id").map_err(db_err)?;
            let (Some(coach), Some(player)) = (coach, player) else {
                continue;
            };
            due.push(TakeawayDue {
                session_id: row.try_get("id").map_err(db_err)?,
                coach_id: pg_i64_to_u64(coach, "coaching.sessions.coach").map_err(db_err)?,
                player_id: pg_i64_to_u64(player, "coaching.sessions.discord_user_id")
                    .map_err(db_err)?,
            });
        }
        Ok(due)
    }

    async fn send_takeaway_reminders(&self) -> Result<(), String> {
        for due in self.takeaway_reminders_due().await? {
            if let Err(err) = self.send_takeaway_reminder(&due).await {
                tracing::warn!(%err, session_id = due.session_id, "Takeaway-Erinnerung fehlgeschlagen");
            }
        }
        Ok(())
    }

    async fn send_takeaway_reminder(&self, due: &TakeawayDue) -> Result<(), String> {
        self.attempt_effect(
            EFFECT_TAKEAWAY_REMINDER,
            &due.session_id,
            self.send_takeaway_reminder_once(due),
        )
        .await
    }

    async fn send_takeaway_reminder_once(&self, due: &TakeawayDue) -> Result<Attempt, String> {
        let now = self.now();
        self.claim_effect(EFFECT_TAKEAWAY_REMINDER, &due.session_id, now)
            .await?;
        let player = self
            .port
            .member_display_name(self.guild_id, due.player_id)
            .await;
        let body = text_body(texts::takeaway_reminder_dm(&player, &due.session_id), None);
        match self
            .send_dm_with_fallback(due.coach_id, CoachingDmIntent::Regular, body)
            .await
        {
            Ok(DmOutcome::OptedOut | DmOutcome::Suppressed) => Ok(Attempt::Permanent),
            Ok(DmOutcome::Uncertain) => {
                tracing::warn!(
                    session_id = %due.session_id,
                    coach_id = due.coach_id,
                    "Takeaway-Erinnerung: Zustellung unklar, wird nicht wiederholt"
                );
                Ok(Attempt::Permanent)
            }
            Ok(DmOutcome::Sent | DmOutcome::Closed) => {
                self.confirm_takeaway_reminder(&due.session_id, now).await?;
                Ok(Attempt::Done)
            }
            Err(err) => {
                self.release_effect(EFFECT_TAKEAWAY_REMINDER, &due.session_id, now)
                    .await?;
                Err(err)
            }
        }
    }

    async fn confirm_takeaway_reminder(
        &self,
        session_id: &str,
        sent_at: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE coaching.sessions
               SET takeaway_reminder_sent_at = $2
             WHERE id = $1
            "#,
        )
        .bind(session_id)
        .bind(sent_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub(crate) async fn launch_step_done(&self, step: &str) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM coaching.launch_steps WHERE step = $1 AND done_at IS NOT NULL)",
        )
        .bind(step)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    pub(super) async fn onboard_new_coach(&self, user_id: u64) -> Result<(), String> {
        if user_id == OWNER_EXCLUDE_ID {
            return Ok(());
        }
        if future_only_active(&self.pool).await? {
            return self.onboard_after_launch_anchor(user_id).await;
        }
        if self.port.future_only_delivery_required() {
            tracing::warn!(
                user_id,
                "Coach-Onboarding übersprungen: Future-only-Marker fehlt"
            );
            return Ok(());
        }
        let armed = self.launch_step_done(ONBOARDING_SEED_STEP).await?;
        if !armed && !self.launch_step_done(LAUNCH_ANCHOR_STEP).await? {
            return Ok(());
        }
        self.ensure_onboarding_row(user_id, self.now()).await?;
        if !armed || self.held_before_launch(user_id).await? {
            return Ok(());
        }
        self.send_welcome(user_id).await
    }

    async fn onboard_after_launch_anchor(&self, user_id: u64) -> Result<(), String> {
        let gained_at = self.now();
        let after_anchor: bool = sqlx::query_scalar(&format!(
            "SELECT COALESCE({}, FALSE)",
            after_launch_sql("$1::timestamptz")
        ))
        .bind(gained_at)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        if !after_anchor {
            tracing::warn!(
                user_id,
                "Coach-Onboarding übersprungen: Rollenvergabe liegt vor dem Launch-Anker"
            );
            return Ok(());
        }
        self.ensure_onboarding_row(user_id, gained_at).await?;
        self.send_welcome(user_id).await
    }

    async fn held_before_launch(&self, user_id: u64) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT o.role_seen_at <= COALESCE(
                (SELECT started_at FROM coaching.launch_steps WHERE step = $2),
                '-infinity'::timestamptz
            )
              FROM coaching.coach_onboarding o
             WHERE o.coach_discord_id = $1
            "#,
        )
        .bind(user_id.to_string())
        .bind(LAUNCH_ANCHOR_STEP)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)
        .map(|held| held.unwrap_or(false))
    }

    pub(crate) async fn coach_name(&self, user_id: u64) -> String {
        match self.port.member_name(self.guild_id, user_id).await {
            Ok(Some(name)) => name,
            _ => self.port.member_display_name(self.guild_id, user_id).await,
        }
    }

    pub(crate) async fn ensure_onboarding_row(
        &self,
        user_id: u64,
        role_seen_at: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            INSERT INTO coaching.coach_onboarding(coach_discord_id, role_seen_at)
            VALUES ($1, $2)
            ON CONFLICT (coach_discord_id) DO NOTHING
            "#,
        )
        .bind(user_id.to_string())
        .bind(role_seen_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub(crate) async fn send_welcome(&self, user_id: u64) -> Result<(), String> {
        let now = self.now();
        let marked = sqlx::query(
            r#"
            UPDATE coaching.coach_onboarding
               SET welcome_sent_at = $1, welcome_channel = 'sending'
             WHERE coach_discord_id = $2 AND welcome_sent_at IS NULL
            "#,
        )
        .bind(now)
        .bind(user_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked == 0 {
            return self.report_unconfirmed_welcome(user_id).await;
        }
        let name = self.coach_name(user_id).await;
        let body = text_body(
            texts::welcome_dm(&name, &format!("<#{COACHING_REQUESTS_CHANNEL_ID}>")),
            None,
        );
        let outcome = self
            .port
            .send_dm_message(user_id, CoachingDmIntent::Regular, body)
            .await;
        match outcome {
            Ok(DmOutcome::Suppressed) => tracing::warn!(
                user_id,
                "Coach-Begrüßung nicht zugestellt: Empfängerpolitik sperrt die DM"
            ),
            Ok(DmOutcome::Closed) => tracing::warn!(
                user_id,
                "Coach-Begrüßung nicht zugestellt: DMs des Coaches sind geschlossen"
            ),
            Ok(DmOutcome::Uncertain) => tracing::warn!(
                user_id,
                "Coach-Begrüßung: Zustellung unklar, wird nicht wiederholt"
            ),
            _ => {}
        }
        let update = match outcome {
            Ok(DmOutcome::Sent) => Some(
                "UPDATE coaching.coach_onboarding SET welcome_channel = 'dm' WHERE coach_discord_id = $1 AND welcome_sent_at = $2",
            ),
            Ok(DmOutcome::OptedOut) => Some(
                "UPDATE coaching.coach_onboarding SET welcome_channel = 'opted_out' WHERE coach_discord_id = $1 AND welcome_sent_at = $2",
            ),
            Ok(DmOutcome::Uncertain) => None,
            Ok(DmOutcome::Closed | DmOutcome::Suppressed) | Err(_) => Some(
                "UPDATE coaching.coach_onboarding SET welcome_sent_at = NULL, welcome_channel = NULL WHERE coach_discord_id = $1 AND welcome_sent_at = $2",
            ),
        };
        if let Some(update) = update {
            sqlx::query(update)
                .bind(user_id.to_string())
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(db_err)?;
        }
        outcome.map(|_| ())
    }

    async fn report_unconfirmed_welcome(&self, user_id: u64) -> Result<(), String> {
        let unconfirmed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM coaching.coach_onboarding WHERE coach_discord_id = $1 AND welcome_channel = 'sending')",
        )
        .bind(user_id.to_string())
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        if unconfirmed {
            tracing::warn!(
                user_id,
                "Coach-Begrüßung nicht erneut gesendet: Zustellung eines früheren Versuchs ist unbestätigt"
            );
        }
        Ok(())
    }

    async fn known_coaches(&self) -> Result<std::collections::HashSet<u64>, String> {
        let ids: Vec<String> =
            sqlx::query_scalar("SELECT coach_discord_id FROM coaching.coach_onboarding")
                .fetch_all(&self.pool)
                .await
                .map_err(db_err)?;
        Ok(ids
            .iter()
            .filter_map(|id| id.trim().parse::<u64>().ok())
            .collect())
    }

    async fn insert_handled_onboarding_row(&self, user_id: u64) -> Result<(), String> {
        let now = self.now();
        sqlx::query(
            r#"
            INSERT INTO coaching.coach_onboarding(
                coach_discord_id, role_seen_at, welcome_sent_at, reminder_sent_at
            )
            VALUES ($1, $2, $2, $2)
            ON CONFLICT (coach_discord_id) DO NOTHING
            "#,
        )
        .bind(user_id.to_string())
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn reconcile_onboarding(&self) -> Result<(), String> {
        if !self.launch_step_done(ONBOARDING_SEED_STEP).await? {
            return Ok(());
        }
        let known = self.known_coaches().await?;
        for user_id in self.port.coach_member_ids(self.guild_id).await? {
            if user_id == OWNER_EXCLUDE_ID || known.contains(&user_id) {
                continue;
            }
            self.insert_handled_onboarding_row(user_id).await?;
        }
        Ok(())
    }

    async fn onboarding_reminders_due(&self) -> Result<Vec<u64>, String> {
        let ids: Vec<String> = sqlx::query_scalar(&format!(
            r#"
            SELECT coach_discord_id
              FROM coaching.coach_onboarding
             WHERE welcome_sent_at IS NOT NULL
               AND welcome_sent_at <= $1
               AND {}
               AND welcome_channel IS DISTINCT FROM 'opted_out'
               AND reminder_sent_at IS NULL
               AND reminder_given_up_at IS NULL
               AND (reminder_last_attempt_at IS NULL
                    OR reminder_last_attempt_at
                       + make_interval(secs => 60 * power(2, GREATEST(reminder_attempts - 1, 0))) <= $2)
             ORDER BY coach_discord_id
             LIMIT $3
            "#,
            after_launch_sql("welcome_sent_at")
        ))
        .bind(self.now() - Duration::days(ONBOARDING_REMINDER_AFTER_DAYS))
        .bind(self.now())
        .bind(RECONCILE_BATCH)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let complete: std::collections::HashSet<u64> =
            suggestion_log::load_coach_profiles(&self.pool)
                .await
                .map_err(db_err)?
                .iter()
                .filter(|profile| profile_complete(profile))
                .map(|profile| profile.discord_id)
                .collect();
        let members = self.port.coach_member_ids(self.guild_id).await?;
        Ok(ids
            .iter()
            .filter_map(|id| id.trim().parse::<u64>().ok())
            .filter(|id| !complete.contains(id) && members.contains(id))
            .collect())
    }

    async fn send_onboarding_reminders(&self) -> Result<(), String> {
        if !self.launch_step_done(ONBOARDING_SEED_STEP).await? {
            return Ok(());
        }
        for user_id in self.onboarding_reminders_due().await? {
            if let Err(err) = self.send_onboarding_reminder(user_id).await {
                tracing::warn!(%err, user_id, "Onboarding-Erinnerung fehlgeschlagen");
            }
        }
        Ok(())
    }

    async fn send_onboarding_reminder(&self, user_id: u64) -> Result<(), String> {
        let now = self.now();
        let claimed = sqlx::query(
            r#"
            UPDATE coaching.coach_onboarding
               SET reminder_given_up_at = $1, reminder_last_attempt_at = $1
             WHERE coach_discord_id = $2
               AND reminder_sent_at IS NULL
               AND reminder_given_up_at IS NULL
            "#,
        )
        .bind(now)
        .bind(user_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if claimed == 0 {
            return Ok(());
        }
        let name = self.coach_name(user_id).await;
        let body = text_body(texts::onboarding_reminder(&name), None);
        let outcome = self
            .send_dm_with_fallback(user_id, CoachingDmIntent::Regular, body)
            .await;
        match outcome {
            Ok(DmOutcome::OptedOut | DmOutcome::Suppressed) => {
                self.record_onboarding_reminder_failure(user_id, now, true)
                    .await
            }
            Ok(DmOutcome::Uncertain) => {
                tracing::warn!(
                    user_id,
                    "Onboarding-Erinnerung: Zustellung unklar, wird nicht wiederholt"
                );
                self.record_onboarding_reminder_failure(user_id, now, true)
                    .await
            }
            Ok(DmOutcome::Sent | DmOutcome::Closed) => {
                self.confirm_onboarding_reminder(user_id, now).await
            }
            Err(err) => {
                self.record_onboarding_reminder_failure(user_id, now, false)
                    .await?;
                Err(err)
            }
        }
    }

    async fn confirm_onboarding_reminder(
        &self,
        user_id: u64,
        claimed_at: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE coaching.coach_onboarding
               SET reminder_sent_at = $2, reminder_given_up_at = NULL
             WHERE coach_discord_id = $1 AND reminder_given_up_at = $2
            "#,
        )
        .bind(user_id.to_string())
        .bind(claimed_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn record_onboarding_reminder_failure(
        &self,
        user_id: u64,
        claimed_at: DateTime<Utc>,
        permanent: bool,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE coaching.coach_onboarding
               SET reminder_attempts = reminder_attempts + 1,
                   reminder_given_up_at = CASE
                       WHEN $3 OR reminder_attempts + 1 >= $4 THEN $2
                       ELSE NULL
                   END
             WHERE coach_discord_id = $1 AND reminder_given_up_at = $2
            "#,
        )
        .bind(user_id.to_string())
        .bind(claimed_at)
        .bind(permanent)
        .bind(MAX_ONBOARDING_REMINDER_ATTEMPTS)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}
