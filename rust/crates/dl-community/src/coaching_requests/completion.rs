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

    async fn post_dashboard_to_thread(&self, request_id: i32, player_id: u64) {
        let thread_id = match self.request_thread_id(request_id).await {
            Ok(Some(thread_id)) => thread_id,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, request_id, "Coaching-Thread konnte nicht geladen werden");
                return;
            }
        };
        let dashboard = text_body(
            texts::player_dashboard_thread(&format!("<@{player_id}>")),
            None,
        );
        if let Err(err) = self
            .port
            .post_message(thread_id, dashboard, vec![player_id])
            .await
        {
            tracing::warn!(%err, request_id, "Dashboard-Link im Coaching-Thread fehlgeschlagen");
        }
    }

    pub(super) async fn finish_new_flow_session(
        &self,
        session_id: &str,
        request_id: i64,
        coach_id: u64,
        player_id: u64,
        coach_name: &str,
    ) {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return;
        };
        if !self.uses_new_flow(request_id).await {
            return;
        }
        self.post_dashboard_to_thread(request_id_i32, player_id)
            .await;
        let player_name = self
            .port
            .member_display_name(self.guild_id, player_id)
            .await;
        let takeaway = text_body(texts::takeaway_link_dm(&player_name, session_id), None);
        let takeaway_sent = match self
            .send_dm_with_fallback(coach_id, CoachingDmIntent::Regular, takeaway)
            .await
        {
            Ok(outcome) => outcome != DmOutcome::Suppressed,
            Err(err) => {
                tracing::warn!(%err, request_id, "Takeaway-Link an Coach fehlgeschlagen");
                false
            }
        };
        let player_dm = text_body(texts::player_dashboard_dm(coach_name), None);
        if let Err(err) = self
            .port
            .send_dm_message(player_id, CoachingDmIntent::Regular, player_dm)
            .await
        {
            tracing::warn!(%err, request_id, "Dashboard-DM an Spieler fehlgeschlagen");
        }
        if takeaway_sent {
            if let Err(err) = sqlx::query(
                r#"
                UPDATE coaching.sessions
                   SET takeaway_link_sent_at = COALESCE(takeaway_link_sent_at, $1)
                 WHERE id = $2
                "#,
            )
            .bind(self.now())
            .bind(session_id)
            .execute(&self.pool)
            .await
            {
                tracing::warn!(%err, session_id, "takeaway_link_sent_at konnte nicht gesetzt werden");
            }
        }
    }

    async fn user_has_other_open_activity(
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
        if !role_pending
            || self
                .user_has_other_open_activity(user_id, request_id)
                .await?
        {
            return Ok(());
        }
        let user = pg_i64_to_u64(user_id, "discord_user_id").map_err(db_err)?;
        self.remove_role_if_present(
            self.guild_id,
            user,
            COACHING_ACTIVE_ROLE_ID,
            "Coaching-Anfrage still geschlossen",
        )
        .await?;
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
        let card = {
            let _guard = self.lock_request_message(i64::from(request_id)).await;
            self.delete_card_locked(i64::from(request_id)).await
        };
        let role = self.release_role_after_close(user_id, request_id).await;
        let thread = self.lock_request_thread(request_id).await;
        card.and(role).and(thread)?;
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

enum CloseState {
    ClosedNow(i64),
    ClosedBefore(i64),
    NotSilent,
}
