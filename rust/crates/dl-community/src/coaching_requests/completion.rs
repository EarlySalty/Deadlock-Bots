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

    pub(super) async fn close_request_thread(&self, request_id: i32) {
        let thread_id = match self.request_thread_id(request_id).await {
            Ok(Some(thread_id)) => thread_id,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, request_id, "Coaching-Thread konnte nicht geladen werden");
                return;
            }
        };
        if let Err(err) = self.port.lock_and_archive_thread(thread_id).await {
            tracing::warn!(%err, request_id, thread_id, "Coaching-Thread konnte nicht geschlossen werden");
        }
    }

    async fn post_dashboard_and_close_thread(&self, request_id: i32, player_id: u64) {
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
        if let Err(err) = self.port.lock_and_archive_thread(thread_id).await {
            tracing::warn!(%err, request_id, thread_id, "Coaching-Thread konnte nicht geschlossen werden");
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
        self.post_dashboard_and_close_thread(request_id_i32, player_id)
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

    async fn user_has_other_open_activity(&self, user_id: i64, request_id: i32) -> bool {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.requests
                 WHERE discord_user_id = $1
                   AND bot_request_id IS DISTINCT FROM $2
                   AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid', 'closed')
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
        .unwrap_or(true)
    }

    async fn close_request_row(&self, request_id: i32) -> Result<Option<i64>, String> {
        let now = self.now();
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let user_id = sqlx::query_scalar::<_, i64>(
            r#"
            UPDATE coaching.requests
               SET status = 'closed',
                   silent_closed_at = $1,
                   assigned_coach_id = NULL,
                   reserved_until = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid', 'closed')
            RETURNING discord_user_id
            "#,
        )
        .bind(now)
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        if user_id.is_some() {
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
        }
        tx.commit().await.map_err(db_err)?;
        Ok(user_id)
    }

    pub async fn silent_close(&self, request_id: i32) -> Result<bool, String> {
        let request_id_i64 = i64::from(request_id);
        let user_id = {
            let _guard = self.lock_request_message(request_id_i64).await;
            let Some(user_id) = self.close_request_row(request_id).await? else {
                return Ok(false);
            };
            if let Err(err) = self.delete_card_locked(request_id_i64).await {
                tracing::warn!(%err, request_id, "Karte beim stillen Schließen nicht gelöscht");
            }
            user_id
        };
        if !self.user_has_other_open_activity(user_id, request_id).await {
            if let Ok(user) = pg_i64_to_u64(user_id, "discord_user_id") {
                self.remove_role_if_present(
                    self.guild_id,
                    user,
                    COACHING_ACTIVE_ROLE_ID,
                    "Coaching-Anfrage still geschlossen",
                )
                .await;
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
            }
        }
        self.close_request_thread(request_id).await;
        self.mirror_to_website(MirrorOpts {
            request_id: request_id_i64,
            ..MirrorOpts::default()
        });
        Ok(true)
    }
}
