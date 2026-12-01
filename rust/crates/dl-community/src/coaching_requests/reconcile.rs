use super::*;

const RECONCILE_BATCH: i64 = 50;

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl CoachingRequests {
    pub(super) async fn grant_active_role(
        &self,
        request_id: i32,
        user_id: u64,
    ) -> Result<(), String> {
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
            return Ok(());
        }
        let user_key = u64_to_i64(user_id, "discord_user_id").map_err(db_err)?;
        if self
            .user_has_other_open_activity(user_key, request_id)
            .await?
        {
            return Ok(());
        }
        self.remove_role_if_present(
            self.guild_id,
            user_id,
            COACHING_ACTIVE_ROLE_ID,
            "Coaching-Anfrage bereits geschlossen",
        )
        .await
    }

    pub(super) async fn reconcile_active_roles(&self) {
        let pending = sqlx::query_as::<_, (i32, i64)>(
            r#"
            SELECT bot_request_id, discord_user_id
              FROM coaching.requests
             WHERE deadline_start_at IS NOT NULL
               AND NOT COALESCE(is_legacy, false)
               AND role_assigned_at IS NULL
               AND status IN ('analyzed', 'matched')
               AND discord_user_id IS NOT NULL
               AND bot_request_id IS NOT NULL
             ORDER BY bot_request_id
             LIMIT $1
            "#,
        )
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

    pub(super) async fn reconcile_cards(&self) {
        let pending = sqlx::query_as::<_, (i32, bool)>(
            r#"
            SELECT bot_request_id, status = 'matched'
              FROM coaching.requests
             WHERE deadline_start_at IS NOT NULL
               AND bot_request_id IS NOT NULL
               AND (
                    (status IN ('pending', 'analyzed') AND claimed_at IS NULL AND card_message_id IS NULL)
                    OR (status = 'matched' AND card_message_id IS NOT NULL)
               )
             ORDER BY bot_request_id
             LIMIT $1
            "#,
        )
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
        for (request_id, claimed) in pending {
            let result = if claimed {
                let _guard = self.lock_request_message(i64::from(request_id)).await;
                self.delete_card_locked(i64::from(request_id)).await
            } else {
                self.post_card_for(request_id).await.map(|_| ())
            };
            if let Err(err) = result {
                tracing::warn!(%err, request_id, "Coaching-Karte weiter nicht abgeglichen");
            }
        }
    }
}
