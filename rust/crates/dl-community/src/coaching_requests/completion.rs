use super::effect_attempts::{
    Attempt, EFFECT_CLOSE_CARD, EFFECT_CLOSE_ROLE, EFFECT_CLOSE_THREAD, EFFECT_DASHBOARD_POST,
    EFFECT_PLAYER_DM, EFFECT_TAKEAWAY_DM,
};
use super::flow::text_body;
use super::*;
use crate::coaching_rework::texts;

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl CoachingRequests {
    async fn request_thread_id(&self, request_id: i32) -> Result<Option<u64>, String> {
        let raw = sqlx::query_scalar::<_, Option<String>>(
            "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .flatten();
        Ok(raw.and_then(|value| value.trim().parse::<u64>().ok()))
    }

    async fn lock_request_thread(&self, request_id: i32) -> Result<(), String> {
        match self.request_thread_id(request_id).await? {
            Some(thread_id) => self.port.lock_and_archive_thread(thread_id).await,
            None => Ok(()),
        }
    }

    pub(super) async fn close_request_thread(&self, request_id: i32) {
        if let Err(err) = self.lock_request_thread(request_id).await {
            tracing::warn!(%err, request_id, "Coaching-Thread konnte nicht geschlossen werden");
        }
    }

    pub(super) async fn clean_up_terminal(&self, request_id: i64, user_id: u64) {
        let (Ok(request_id), Ok(user_id)) = (
            i64_to_i32(request_id, "request_id"),
            u64_to_i64(user_id, "discord_user_id"),
        ) else {
            return;
        };
        if let Err(err) = self.clean_up_closed(request_id, user_id).await {
            tracing::warn!(%err, request_id, "Aufräumen nach Abschluss fehlgeschlagen, der Tick versucht es erneut");
        }
    }

    async fn completed_session_effects(
        &self,
        request_id: i32,
    ) -> Result<Option<CompletionEffects>, String> {
        let row = sqlx::query(&format!(
            r#"
            SELECT s.id, ({COACH_DISCORD_ID_SQL})::text AS coach_id, s.discord_user_id,
                   s.dashboard_posted_at IS NOT NULL AS dashboard_done,
                   s.takeaway_link_sent_at IS NOT NULL AS takeaway_done,
                   s.player_dashboard_dm_at IS NOT NULL AS player_done
              FROM coaching.sessions s
              JOIN coaching.requests r ON r.bot_request_id = s.bot_request_id
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE s.bot_request_id = $1
               AND s.status = 'completed'
               AND s.end_reason = 'completed'
               AND r.status = 'completed'
             ORDER BY s.completed_at DESC NULLS LAST
             LIMIT 1
            "#
        ))
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let session_id: String = row.try_get("id").map_err(db_err)?;
        if !self.session_delivery_allowed(&session_id).await? {
            return Ok(None);
        }
        let coach_raw: Option<String> = row.try_get("coach_id").map_err(db_err)?;
        let player_raw: Option<i64> = row.try_get("discord_user_id").map_err(db_err)?;
        let coach_id = coach_raw.and_then(|value| value.trim().parse::<u64>().ok());
        let player_id = player_raw.and_then(|value| u64::try_from(value).ok());
        Ok(Some(CompletionEffects {
            session_id,
            coach_id,
            player_id,
            dashboard_done: row.try_get("dashboard_done").map_err(db_err)?,
            takeaway_done: row.try_get("takeaway_done").map_err(db_err)?,
            player_done: row.try_get("player_done").map_err(db_err)?,
        }))
    }

    async fn mark_session(&self, session_id: &str, column: &str) -> Result<(), String> {
        sqlx::query(&format!(
            "UPDATE coaching.sessions SET {column} = COALESCE({column}, $1) WHERE id = $2"
        ))
        .bind(self.now())
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn post_completion_dashboard(
        &self,
        request_id: i32,
        effects: &CompletionEffects,
        player_id: u64,
    ) -> Result<Attempt, String> {
        let Some(thread_id) = self.request_thread_id(request_id).await? else {
            return Ok(Attempt::Permanent);
        };
        if !self.port.thread_exists(thread_id).await? {
            return Ok(Attempt::Permanent);
        }
        let dashboard = thread_card::notice_card(
            COACHING_ACCENT_DONE,
            texts::player_dashboard_thread(&format!("<@{player_id}>")),
            None,
        );
        let sent = self
            .send_claimed(
                EFFECT_DASHBOARD_POST,
                &request_id.to_string(),
                self.post_thread_card(thread_id, dashboard, vec![player_id]),
            )
            .await?;
        if sent == ChannelTextOutcome::Uncertain {
            tracing::warn!(
                session_id = %effects.session_id,
                "Coaching-Dashboard im Thread: Zustellung unklar, wird nicht wiederholt"
            );
            return Ok(Attempt::Permanent);
        }
        self.mark_session(&effects.session_id, "dashboard_posted_at")
            .await?;
        Ok(Attempt::Done)
    }

    async fn send_completion_takeaway(
        &self,
        request_id: i32,
        effects: &CompletionEffects,
        coach_id: u64,
        player_id: u64,
    ) -> Result<Attempt, String> {
        let player_name = self
            .port
            .member_display_name(self.guild_id, player_id)
            .await;
        let takeaway = text_body(
            texts::takeaway_link_dm(&player_name, &effects.session_id),
            None,
        );
        let outcome = self
            .send_claimed(
                EFFECT_TAKEAWAY_DM,
                &request_id.to_string(),
                self.send_dm_with_fallback(coach_id, CoachingDmIntent::Regular, takeaway),
            )
            .await?;
        match outcome {
            DmOutcome::Suppressed | DmOutcome::OptedOut => return Ok(Attempt::Permanent),
            DmOutcome::Uncertain => {
                tracing::warn!(
                    session_id = %effects.session_id,
                    coach_id,
                    "Coaching-Takeaway-DM: Zustellung unklar, wird nicht wiederholt"
                );
                if let Err(err) = self
                    .mark_session(&effects.session_id, "takeaway_link_sent_at")
                    .await
                {
                    tracing::warn!(
                        %err,
                        session_id = %effects.session_id,
                        coach_id,
                        "Coaching-Takeaway-DM: Marker nach unklarem Versand konnte nicht gespeichert werden"
                    );
                }
                return Ok(Attempt::Permanent);
            }
            DmOutcome::Sent | DmOutcome::Closed => {}
        }
        self.mark_session(&effects.session_id, "takeaway_link_sent_at")
            .await?;
        Ok(Attempt::Done)
    }

    async fn send_completion_player_dm(
        &self,
        request_id: i32,
        effects: &CompletionEffects,
        coach_id: u64,
        player_id: u64,
    ) -> Result<Attempt, String> {
        let coach_name = self.port.member_display_name(self.guild_id, coach_id).await;
        let player_dm = text_body(texts::player_dashboard_dm(&coach_name), None);
        let outcome = self
            .send_claimed(
                EFFECT_PLAYER_DM,
                &request_id.to_string(),
                self.port
                    .send_dm_message(player_id, CoachingDmIntent::Regular, player_dm),
            )
            .await?;
        match outcome {
            DmOutcome::Sent => {}
            DmOutcome::Uncertain => {
                tracing::warn!(
                    session_id = %effects.session_id,
                    player_id,
                    "Coaching-Spieler-Dashboard-DM: Zustellung unklar, wird nicht wiederholt"
                );
                return Ok(Attempt::Permanent);
            }
            DmOutcome::Closed | DmOutcome::OptedOut | DmOutcome::Suppressed => {
                return Ok(Attempt::Permanent);
            }
        }
        self.mark_session(&effects.session_id, "player_dashboard_dm_at")
            .await?;
        Ok(Attempt::Done)
    }

    pub(super) async fn deliver_completion_effects(&self, request_id: i32) -> Result<(), String> {
        let Some(effects) = self.completed_session_effects(request_id).await? else {
            return Ok(());
        };
        let (Some(coach_id), Some(player_id)) = (effects.coach_id, effects.player_id) else {
            return Ok(());
        };
        let dashboard = if effects.dashboard_done {
            Ok(())
        } else {
            self.close_attempt(
                EFFECT_DASHBOARD_POST,
                request_id,
                self.post_completion_dashboard(request_id, &effects, player_id),
            )
            .await
        };
        let takeaway = if effects.takeaway_done {
            Ok(())
        } else {
            self.close_attempt(
                EFFECT_TAKEAWAY_DM,
                request_id,
                self.send_completion_takeaway(request_id, &effects, coach_id, player_id),
            )
            .await
        };
        let player = if effects.player_done {
            Ok(())
        } else {
            self.close_attempt(
                EFFECT_PLAYER_DM,
                request_id,
                self.send_completion_player_dm(request_id, &effects, coach_id, player_id),
            )
            .await
        };
        dashboard.and(takeaway).and(player)
    }

    async fn close_effect<F>(&self, effect: &str, request_id: i32, run: F) -> Result<(), String>
    where
        F: std::future::Future<Output = Result<(), String>>,
    {
        self.attempt_effect(effect, &request_id.to_string(), async {
            run.await.map(|()| Attempt::Done)
        })
        .await
    }

    async fn close_attempt<F>(&self, effect: &str, request_id: i32, run: F) -> Result<(), String>
    where
        F: std::future::Future<Output = Result<Attempt, String>>,
    {
        self.attempt_effect(effect, &request_id.to_string(), run)
            .await
    }

    pub(super) async fn drop_active_role_if_unused(
        &self,
        user_id: u64,
        request_id: i64,
        reason: &str,
    ) -> ActiveRoleRemoval {
        let needed = self.active_role_still_needed(user_id, request_id).await;
        self.drop_active_role_after_check(needed, user_id, reason)
            .await
    }

    pub(super) async fn active_role_still_needed(
        &self,
        user_id: u64,
        request_id: i64,
    ) -> Result<bool, String> {
        let user = u64_to_i64(user_id, "discord_user_id").map_err(db_err)?;
        let request = i64_to_i32(request_id, "request_id").map_err(db_err)?;
        self.user_has_other_open_activity(user, request).await
    }

    pub(super) async fn drop_active_role_after_check(
        &self,
        needed: Result<bool, String>,
        user_id: u64,
        reason: &str,
    ) -> ActiveRoleRemoval {
        match needed {
            Ok(false) => {}
            Ok(true) => return ActiveRoleRemoval::Kept,
            Err(err) => {
                tracing::warn!(%err, user_id, "Coaching-Rolle bleibt, offene Anfragen unklar");
                return ActiveRoleRemoval::CheckFailed(err);
            }
        }
        match self
            .remove_role_if_present(self.guild_id, user_id, COACHING_ACTIVE_ROLE_ID, reason)
            .await
        {
            Ok(()) => ActiveRoleRemoval::Removed,
            Err(err) => {
                tracing::warn!(%err, user_id, "Coaching-Rolle konnte nicht entfernt werden");
                ActiveRoleRemoval::Failed(err)
            }
        }
    }

    pub(super) async fn user_has_other_open_activity(
        &self,
        user_id: i64,
        request_id: i32,
    ) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.requests
                 WHERE discord_user_id = $1
                   AND bot_request_id IS DISTINCT FROM $2
                   AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid')
            ) OR EXISTS (
                SELECT 1
                  FROM coaching.sessions
                 WHERE discord_user_id = $1
                   AND status = 'active'
                   AND bot_request_id IS DISTINCT FROM $2
            )
            "#,
        )
        .bind(user_id)
        .bind(request_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    async fn close_request_row(&self, request_id: i32) -> Result<CloseState, String> {
        let now = self.now();
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let closed = sqlx::query_scalar::<_, i64>(
            r#"
            UPDATE coaching.requests
               SET status = 'cancelled',
                   silent_closed_at = $1,
                   assigned_coach_id = NULL,
                   reserved_until = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid')
            RETURNING discord_user_id
            "#,
        )
        .bind(now)
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        let Some(user_id) = closed else {
            tx.rollback().await.map_err(db_err)?;
            return self.earlier_close_state(request_id).await;
        };
        sqlx::query(
            r#"
            UPDATE coaching.sessions
               SET status = 'aborted',
                   end_reason = 'silent_close',
                   completed_at = $1
             WHERE bot_request_id = $2
               AND status = 'active'
            "#,
        )
        .bind(now)
        .bind(request_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        Ok(CloseState::ClosedNow(user_id))
    }

    async fn earlier_close_state(&self, request_id: i32) -> Result<CloseState, String> {
        let row = sqlx::query_as::<_, (i64, bool)>(
            r#"
            SELECT discord_user_id,
                   silent_closed_at IS NOT NULL AND close_cleanup_done_at IS NULL
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(match row {
            Some((user_id, true)) => CloseState::ClosedBefore(user_id),
            _ => CloseState::NotSilent,
        })
    }

    async fn release_role_after_close(&self, user_id: i64, request_id: i32) -> Result<(), String> {
        let role_pending = sqlx::query_scalar::<_, bool>(
            "SELECT role_removed_at IS NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        if !role_pending {
            return Ok(());
        }
        let user = pg_i64_to_u64(user_id, "discord_user_id").map_err(db_err)?;
        match self
            .drop_active_role_if_unused(
                user,
                i64::from(request_id),
                "Coaching-Anfrage still geschlossen",
            )
            .await
        {
            ActiveRoleRemoval::Removed => {}
            ActiveRoleRemoval::Kept => return Ok(()),
            ActiveRoleRemoval::CheckFailed(err) | ActiveRoleRemoval::Failed(err) => {
                return Err(err)
            }
        }
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET role_removed_at = COALESCE(role_removed_at, $1)
             WHERE bot_request_id = $2
            "#,
        )
        .bind(self.now())
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub(super) async fn clean_up_closed(
        &self,
        request_id: i32,
        user_id: i64,
    ) -> Result<(), String> {
        let _cleanup_guard = self.lock_close_cleanup(i64::from(request_id)).await;
        let already_done = sqlx::query_scalar::<_, bool>(
            "SELECT close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        if already_done != Some(false) {
            return Ok(());
        }
        let effects = self.deliver_completion_effects(request_id).await;
        let card = self
            .close_effect(EFFECT_CLOSE_CARD, request_id, async {
                let _guard = self.lock_request_message(i64::from(request_id)).await;
                self.delete_card_locked(i64::from(request_id)).await
            })
            .await;
        let role = self
            .close_effect(
                EFFECT_CLOSE_ROLE,
                request_id,
                self.release_role_after_close(user_id, request_id),
            )
            .await;
        effects.and(card).and(role)?;
        self.close_effect(
            EFFECT_CLOSE_THREAD,
            request_id,
            self.lock_request_thread(request_id),
        )
        .await?;
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET close_cleanup_done_at = COALESCE(close_cleanup_done_at, $1)
             WHERE bot_request_id = $2
            "#,
        )
        .bind(self.now())
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub async fn silent_close(&self, request_id: i32) -> Result<bool, String> {
        match self.close_request_row(request_id).await? {
            CloseState::ClosedNow(user_id) => {
                self.mirror_to_website(MirrorOpts {
                    request_id: i64::from(request_id),
                    ..MirrorOpts::default()
                });
                self.clean_up_closed(request_id, user_id).await?;
                Ok(true)
            }
            CloseState::ClosedBefore(user_id) => {
                self.clean_up_closed(request_id, user_id).await?;
                Ok(false)
            }
            CloseState::NotSilent => Ok(false),
        }
    }
}

struct CompletionEffects {
    session_id: String,
    coach_id: Option<u64>,
    player_id: Option<u64>,
    dashboard_done: bool,
    takeaway_done: bool,
    player_done: bool,
}

enum CloseState {
    ClosedNow(i64),
    ClosedBefore(i64),
    NotSilent,
}
