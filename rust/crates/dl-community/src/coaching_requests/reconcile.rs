use super::coach_followups::{after_launch_sql, new_flow_sql};
use super::effect_attempts::{
    cycle_subject, effect_open_sql, Attempt, CYCLE_SUBJECT_SQL, EFFECT_ACTIVE_ROLE,
    EFFECT_CARD_DELETE, EFFECT_CARD_POST, EFFECT_REWARD_ROLE, EFFECT_SUGGESTIONS, EFFECT_SURVEY_DM,
};
use super::*;

const RECONCILE_BATCH: i64 = 50;
const COMPLETION_RETRY_GRACE_SECS: i64 = 120;

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl CoachingRequests {
    pub(super) async fn grant_active_role(
        &self,
        request_id: i32,
        user_id: u64,
    ) -> Result<(), String> {
        self.attempt_effect(
            EFFECT_ACTIVE_ROLE,
            &request_id.to_string(),
            self.grant_active_role_once(request_id, user_id),
        )
        .await
    }

    async fn grant_active_role_once(
        &self,
        request_id: i32,
        user_id: u64,
    ) -> Result<Attempt, String> {
        self.add_role_if_missing(
            self.guild_id,
            user_id,
            COACHING_ACTIVE_ROLE_ID,
            "Coaching-Anfrage analysiert",
        )
        .await?;
        let marked = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET role_assigned_at = COALESCE(role_assigned_at, $1)
             WHERE bot_request_id = $2
               AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid')
            "#,
        )
        .bind(self.now())
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?
        .rows_affected();
        if marked > 0 {
            return Ok(Attempt::Done);
        }
        match self
            .drop_active_role_if_unused(
                user_id,
                i64::from(request_id),
                "Coaching-Anfrage bereits geschlossen",
            )
            .await
        {
            ActiveRoleRemoval::Removed | ActiveRoleRemoval::Kept => Ok(Attempt::Done),
            ActiveRoleRemoval::CheckFailed(err) | ActiveRoleRemoval::Failed(err) => Err(err),
        }
    }

    pub(super) async fn reconcile_active_roles(&self) {
        let pending = sqlx::query_as::<_, (i32, i64)>(&format!(
            r#"
            SELECT r.bot_request_id, r.discord_user_id
              FROM coaching.requests r
             WHERE {}
               AND NOT COALESCE(r.is_legacy, false)
               AND r.role_assigned_at IS NULL
               AND r.status IN ('analyzed', 'matched')
               AND r.discord_user_id IS NOT NULL
               AND r.bot_request_id IS NOT NULL
               AND {}
             ORDER BY r.bot_request_id
             LIMIT $2
            "#,
            new_flow_sql("r.deadline_start_at"),
            effect_open_sql(EFFECT_ACTIVE_ROLE, "r.bot_request_id::text", "$1")
        ))
        .bind(self.now())
        .bind(RECONCILE_BATCH)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Rollen ohne Vergabe nicht lesbar");
                return;
            }
        };
        for (request_id, user_id) in pending {
            let Ok(user_id) = pg_i64_to_u64(user_id, "discord_user_id") else {
                continue;
            };
            if let Err(err) = self.grant_active_role(request_id, user_id).await {
                tracing::warn!(%err, request_id, "Coaching-Rolle weiter nicht vergeben");
            }
        }
    }

    pub(super) async fn reconcile_completion_rewards(&self) {
        let now = self.now();
        let role_due = format!(
            "(s.reward_role_granted_at IS NULL AND s.reward_role_removed_at IS NULL AND {})",
            effect_open_sql(EFFECT_REWARD_ROLE, "s.id", "$2")
        );
        let survey_due = format!(
            "(s.survey_sent_at IS NULL AND {})",
            effect_open_sql(EFFECT_SURVEY_DM, "s.id", "$2")
        );
        let pending = sqlx::query_as::<_, (String, i64, Option<i64>, bool, bool)>(&format!(
            r#"
            SELECT s.id, s.discord_user_id, {COACH_DISCORD_ID_SQL},
                   {role_due},
                   {survey_due}
              FROM coaching.sessions s
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE s.status = 'completed'
               AND s.end_reason = 'completed'
               AND s.discord_user_id IS NOT NULL
               AND s.completed_at < $1
               AND s.reward_role_expires_at > $2
               AND {after_launch}
               AND ({role_due} OR {survey_due})
             ORDER BY s.completed_at
             LIMIT $3
            "#,
            after_launch = after_launch_sql("s.completed_at"),
        ))
        .bind(now - chrono::Duration::seconds(COMPLETION_RETRY_GRACE_SECS))
        .bind(now)
        .bind(RECONCILE_BATCH)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Offene Feedback-Rollen und Surveys nicht lesbar");
                return;
            }
        };
        for (session_id, user_id, coach_id, role_due, survey_due) in pending {
            let Ok(user_id) = pg_i64_to_u64(user_id, "discord_user_id") else {
                continue;
            };
            if role_due {
                if let Err(err) = self.grant_reward_role(&session_id, user_id).await {
                    tracing::warn!(%err, session_id, "Feedback-Rolle weiter nicht vergeben");
                }
            }
            if survey_due {
                let coach_name = match coach_id.and_then(|id| u64::try_from(id).ok()) {
                    Some(coach) => self.port.member_display_name(self.guild_id, coach).await,
                    None => String::from("deinem Coach"),
                };
                if let Err(err) = self.send_survey(&session_id, user_id, &coach_name).await {
                    tracing::warn!(%err, session_id, "Coaching-Survey-DM weiter nicht zugestellt");
                }
            }
        }
    }

    pub(super) async fn reconcile_cards(&self) {
        let pending = sqlx::query_as::<_, (i32, i32, bool)>(&format!(
            r#"
            SELECT r.bot_request_id, r.cycle, r.status = 'matched'
              FROM coaching.requests r
             WHERE {}
               AND r.bot_request_id IS NOT NULL
               AND (
                    (r.status IN ('pending', 'analyzed') AND r.claimed_at IS NULL
                     AND r.card_message_id IS NULL AND {})
                    OR (r.status = 'matched' AND r.card_message_id IS NOT NULL AND {})
               )
             ORDER BY r.bot_request_id
             LIMIT $2
            "#,
            new_flow_sql("r.deadline_start_at"),
            effect_open_sql(EFFECT_CARD_POST, CYCLE_SUBJECT_SQL, "$1"),
            effect_open_sql(EFFECT_CARD_DELETE, CYCLE_SUBJECT_SQL, "$1"),
        ))
        .bind(self.now())
        .bind(RECONCILE_BATCH)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Karten zum Abgleich nicht lesbar");
                return;
            }
        };
        for (request_id, cycle, claimed) in pending {
            let subject = cycle_subject(request_id, cycle);
            let result = if claimed {
                self.attempt_effect(EFFECT_CARD_DELETE, &subject, async {
                    let _guard = self.lock_request_message(i64::from(request_id)).await;
                    self.delete_card_locked(i64::from(request_id))
                        .await
                        .map(|()| Attempt::Done)
                })
                .await
            } else {
                self.attempt_effect(EFFECT_CARD_POST, &subject, async {
                    self.post_card_for(request_id).await.map(|_| Attempt::Done)
                })
                .await
            };
            if let Err(err) = result {
                tracing::warn!(%err, request_id, "Coaching-Karte weiter nicht abgeglichen");
            }
        }
    }

    pub(super) async fn reconcile_suggestions(&self) {
        let pending = sqlx::query_as::<_, (i32, String)>(&format!(
            r#"
            SELECT r.bot_request_id, ea.subject
              FROM coaching.requests r
              JOIN coaching.effect_attempts ea
                ON ea.effect = '{EFFECT_SUGGESTIONS}' AND ea.subject = {CYCLE_SUBJECT_SQL}
             WHERE {}
               AND r.status = 'analyzed'
               AND r.claimed_at IS NULL
               AND r.card_message_id IS NOT NULL
               AND ea.gave_up_at IS NULL
               AND (ea.next_attempt_at IS NULL OR ea.next_attempt_at <= $1)
             ORDER BY r.bot_request_id
             LIMIT $2
            "#,
            new_flow_sql("r.deadline_start_at"),
        ))
        .bind(self.now())
        .bind(RECONCILE_BATCH)
        .fetch_all(&self.pool)
        .await;
        let pending = match pending {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(%err, "Coaching-Vorschläge zum Nachholen nicht lesbar");
                return;
            }
        };
        for (request_id, subject) in pending {
            let result = self
                .attempt_effect(EFFECT_SUGGESTIONS, &subject, async {
                    self.send_suggestions(request_id, None)
                        .await
                        .map(|()| Attempt::Done)
                })
                .await;
            if let Err(err) = result {
                tracing::warn!(%err, request_id, "Coaching-Vorschläge weiter nicht zugestellt");
            }
        }
    }
}
