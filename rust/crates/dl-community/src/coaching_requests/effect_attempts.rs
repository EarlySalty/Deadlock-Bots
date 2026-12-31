use super::*;
use chrono::{DateTime, Utc};

const MAX_EFFECT_ATTEMPTS: i32 = 5;
const EFFECT_BACKOFF_SECS: f64 = 60.0;

pub(super) const EFFECT_ACTIVE_ROLE: &str = "active_role";
pub(super) const EFFECT_REWARD_ROLE: &str = "reward_role";
pub(super) const EFFECT_SURVEY_DM: &str = "survey_dm";
pub(super) const EFFECT_CARD_POST: &str = "card_post";
pub(super) const EFFECT_CARD_DELETE: &str = "card_delete";
pub(super) const EFFECT_SUGGESTIONS: &str = "suggestions";
pub(super) const EFFECT_CLAIMED_THREAD: &str = "claimed_thread";
pub(super) const EFFECT_ASSIGNMENT_CHAIN: &str = "assignment_chain";
pub(super) const EFFECT_HANDOFF_CHAIN: &str = "handoff_chain";
pub(super) const EFFECT_REMINDER_14: &str = "reminder_14";
pub(super) const EFFECT_DASHBOARD_POST: &str = "dashboard_post";
pub(super) const EFFECT_TAKEAWAY_DM: &str = "takeaway_dm";
pub(super) const EFFECT_TAKEAWAY_REMINDER: &str = "takeaway_reminder";
pub(super) const EFFECT_PLAYER_DM: &str = "player_dm";
pub(super) const EFFECT_CLOSE_CARD: &str = "close_card";
pub(super) const EFFECT_CLOSE_ROLE: &str = "close_role";
pub(super) const EFFECT_CLOSE_THREAD: &str = "close_thread";

pub(super) const CLOSE_EFFECTS: [&str; 6] = [
    EFFECT_DASHBOARD_POST,
    EFFECT_TAKEAWAY_DM,
    EFFECT_PLAYER_DM,
    EFFECT_CLOSE_CARD,
    EFFECT_CLOSE_ROLE,
    EFFECT_CLOSE_THREAD,
];

pub(super) const CYCLE_SUBJECT_SQL: &str = "r.bot_request_id::text || ':' || r.cycle::text";

pub(super) enum Attempt {
    Done,
    Permanent,
}

enum EffectState {
    Due,
    Waiting,
    GaveUp,
}

pub(super) fn cycle_subject(request_id: i32, cycle: i32) -> String {
    format!("{request_id}:{cycle}")
}

pub(super) fn effect_open_sql(effect: &str, subject_sql: &str, now_sql: &str) -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM coaching.effect_attempts ea \
         WHERE ea.effect = '{effect}' AND ea.subject = {subject_sql} \
         AND (ea.gave_up_at IS NOT NULL OR ea.next_attempt_at > {now_sql}))"
    )
}

pub(super) fn effects_waiting_sql(effects: &[&str], subject_sql: &str, now_sql: &str) -> String {
    let list = effects
        .iter()
        .map(|effect| format!("'{effect}'"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "EXISTS (SELECT 1 FROM coaching.effect_attempts ea \
         WHERE ea.effect IN ({list}) AND ea.subject = {subject_sql} \
         AND ea.gave_up_at IS NULL AND ea.next_attempt_at > {now_sql})"
    )
}

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl CoachingRequests {
    pub(super) async fn attempt_effect<F>(
        &self,
        effect: &str,
        subject: &str,
        run: F,
    ) -> Result<(), String>
    where
        F: std::future::Future<Output = Result<Attempt, String>>,
    {
        match self.effect_state(effect, subject).await? {
            EffectState::GaveUp => return Ok(()),
            EffectState::Waiting => {
                return Err(format!("{effect} wartet auf den nächsten Versuch"));
            }
            EffectState::Due => {}
        }
        match run.await {
            Ok(Attempt::Done) => self.clear_effect(effect, subject).await,
            Ok(Attempt::Permanent) => {
                self.record_effect_failure(effect, subject, true).await?;
                tracing::warn!(
                    effect,
                    subject,
                    "Coaching-Effekt endgültig abgelehnt, kein weiterer Versuch"
                );
                Ok(())
            }
            Err(err) => {
                if self.record_effect_failure(effect, subject, false).await? {
                    tracing::warn!(%err, effect, subject, "Coaching-Effekt nach der Versuchsgrenze aufgegeben");
                    return Ok(());
                }
                Err(err)
            }
        }
    }

    async fn effect_state(&self, effect: &str, subject: &str) -> Result<EffectState, String> {
        let row = sqlx::query_as::<_, (bool, bool)>(
            r#"
            SELECT gave_up_at IS NOT NULL, COALESCE(next_attempt_at > $3, false)
              FROM coaching.effect_attempts
             WHERE effect = $1 AND subject = $2
            "#,
        )
        .bind(effect)
        .bind(subject)
        .bind(self.now())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(match row {
            Some((true, _)) => EffectState::GaveUp,
            Some((false, true)) => EffectState::Waiting,
            _ => EffectState::Due,
        })
    }

    async fn record_effect_failure(
        &self,
        effect: &str,
        subject: &str,
        permanent: bool,
    ) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            INSERT INTO coaching.effect_attempts AS ea(
                effect, subject, attempts, next_attempt_at, gave_up_at
            )
            VALUES (
                $1, $2, 1, $3 + make_interval(secs => $4),
                CASE WHEN $5 OR 1 >= $6 THEN $3 END
            )
            ON CONFLICT (effect, subject) DO UPDATE
               SET attempts = ea.attempts + 1,
                   next_attempt_at = $3 + make_interval(secs => $4 * power(2, ea.attempts)),
                   gave_up_at = COALESCE(
                       ea.gave_up_at,
                       CASE WHEN $5 OR ea.attempts + 1 >= $6 THEN $3 END
                   )
            RETURNING gave_up_at IS NOT NULL
            "#,
        )
        .bind(effect)
        .bind(subject)
        .bind(self.now())
        .bind(EFFECT_BACKOFF_SECS)
        .bind(permanent)
        .bind(MAX_EFFECT_ATTEMPTS)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    pub(super) async fn claim_effect(
        &self,
        effect: &str,
        subject: &str,
        claimed_at: DateTime<Utc>,
    ) -> Result<(), String> {
        let claimed = sqlx::query(
            r#"
            INSERT INTO coaching.effect_attempts AS ea(effect, subject, gave_up_at)
            VALUES ($1, $2, $3)
            ON CONFLICT (effect, subject) DO UPDATE
               SET gave_up_at = $3
             WHERE ea.gave_up_at IS NULL
            "#,
        )
        .bind(effect)
        .bind(subject)
        .bind(claimed_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if claimed == 0 {
            return Err(format!("{effect} läuft bereits oder ist abgeschlossen"));
        }
        Ok(())
    }

    pub(super) async fn send_claimed<T, F>(
        &self,
        effect: &str,
        subject: &str,
        send: F,
    ) -> Result<T, String>
    where
        F: std::future::Future<Output = Result<T, String>>,
    {
        let claimed_at = self.now();
        self.claim_effect(effect, subject, claimed_at).await?;
        match send.await {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                self.release_effect(effect, subject, claimed_at).await?;
                Err(err)
            }
        }
    }

    pub(super) async fn release_effect(
        &self,
        effect: &str,
        subject: &str,
        claimed_at: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE coaching.effect_attempts
               SET gave_up_at = NULL
             WHERE effect = $1 AND subject = $2 AND gave_up_at = $3
            "#,
        )
        .bind(effect)
        .bind(subject)
        .bind(claimed_at)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub(super) async fn mark_suggestions_due(&self, request_id: i32) -> Result<String, String> {
        let cycle = sqlx::query_scalar::<_, i32>(
            "SELECT cycle FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        let subject = cycle_subject(request_id, cycle);
        sqlx::query(
            "INSERT INTO coaching.effect_attempts(effect, subject) VALUES ($1, $2) \
             ON CONFLICT (effect, subject) DO NOTHING",
        )
        .bind(EFFECT_SUGGESTIONS)
        .bind(&subject)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(subject)
    }

    pub(super) async fn clear_effect(&self, effect: &str, subject: &str) -> Result<(), String> {
        sqlx::query("DELETE FROM coaching.effect_attempts WHERE effect = $1 AND subject = $2")
            .bind(effect)
            .bind(subject)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}
