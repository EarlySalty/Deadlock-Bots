use super::*;
use crate::coaching_rework::cycle;
use crate::coaching_rework::suggestion_log::LogKind;
use crate::coaching_rework::texts;
use std::sync::atomic::Ordering;

const RELEASED_END_REASON: &str = "released";

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

const PANEL_LOCK_NAMESPACE: i64 = 0x7061_6e6c;
const THREAD_CREATE_LOCK_KEY: i64 = 0x7468_7265_6164;

fn panel_lock_key(request_id: i32) -> i64 {
    (PANEL_LOCK_NAMESPACE << 32) | i64::from(request_id as u32)
}

fn panel_cancel_button_id(session_id: &str, player_id: u64) -> String {
    format!("coach_cancel_{session_id}_{player_id}")
}

pub(super) fn thread_panel_components(session_id: &str, request_id: i64, player_id: u64) -> Value {
    json!([{ "type": 1, "components": [
        claimed_release_button(request_id, player_id),
        { "type": 2, "style": 3, "label": "Coaching abgeschlossen",
          "custom_id": format!("coaching_complete_{request_id}") },
        { "type": 2, "style": 2, "label": "Abbrechen (User meldet sich nicht)",
          "custom_id": panel_cancel_button_id(session_id, player_id) },
    ]}])
}

#[derive(Clone, Copy)]
enum TakeMode {
    Click { is_owner: bool },
    Transfer,
}

pub(super) struct ActiveSession {
    pub(super) id: String,
    pub(super) coach_id: Option<u64>,
    pub(super) thread_id: Option<u64>,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
}

struct ThreadFacts {
    status: String,
    thread_id: Option<u64>,
    player_id: u64,
    player: String,
    hero: Option<String>,
}

pub(super) async fn recorded_thread_id<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    session_id: &str,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT discord_thread_id FROM coaching.sessions WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(executor)
    .await
}

impl CoachingRequests {
    pub(super) fn interaction_guild(&self, interaction: &BridgeInteraction) -> u64 {
        if interaction.guild_id == 0 {
            self.guild_id
        } else {
            interaction.guild_id
        }
    }

    pub(super) async fn interaction_is_coach(
        &self,
        interaction: &BridgeInteraction,
    ) -> Result<bool, String> {
        if interaction.guild_id != 0 && interaction.role_ids.contains(&COACH_ROLE_ID) {
            return Ok(true);
        }
        self.port
            .member_role_ids(self.interaction_guild(interaction), interaction.user_id)
            .await
            .map(|roles| roles.contains(&COACH_ROLE_ID))
    }

    pub(super) async fn uses_new_flow(&self, request_id: i64) -> Result<bool, String> {
        let Ok(request_id) = i64_to_i32(request_id, "request_id") else {
            return Ok(false);
        };
        if !self.request_delivery_allowed(i64::from(request_id)).await? {
            return Ok(false);
        }
        let row = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT deadline_start_at IS NOT NULL OR message_id IS NULL
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.unwrap_or(false))
    }

    pub(super) async fn active_session(
        &self,
        request_id: i32,
    ) -> Result<Option<ActiveSession>, String> {
        let row = sqlx::query(&format!(
            r#"
            SELECT s.id, {COACH_DISCORD_ID_SQL} AS coach_discord_id, s.discord_thread_id,
                   s.created_at
              FROM coaching.sessions s
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE s.bot_request_id = $1 AND s.status = 'active'
             ORDER BY s.created_at DESC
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
        let to_u64 = |column: &str| -> Result<Option<u64>, String> {
            match row.try_get::<Option<i64>, _>(column).map_err(db_err)? {
                Some(value) => pg_i64_to_u64(value, "coaching.sessions")
                    .map(Some)
                    .map_err(db_err),
                None => Ok(None),
            }
        };
        Ok(Some(ActiveSession {
            id: row.try_get("id").map_err(db_err)?,
            coach_id: to_u64("coach_discord_id")?,
            thread_id: to_u64("discord_thread_id")?,
            created_at: row.try_get("created_at").map_err(db_err)?,
        }))
    }

    async fn take_request(
        &self,
        request_id: i32,
        coach_id: u64,
        mode: TakeMode,
    ) -> Result<Option<i32>, DbWriteError> {
        let now = self.now();
        let coach = coach_id.to_string();
        let session_id = new_session_id();
        let channel_id = u64_to_i64(REQUEST_CHANNEL_ID, "REQUEST_CHANNEL_ID")
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let (status_filter, is_owner) = match mode {
            TakeMode::Click { is_owner } => ("status = 'analyzed'", is_owner),
            TakeMode::Transfer => {
                if !abort_unstarted_sessions(&mut tx, request_id, now)
                    .await
                    .map_err(DbWriteError::Refused)?
                {
                    tx.rollback()
                        .await
                        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
                    return Ok(None);
                }
                ("status IN ('analyzed', 'matched')", true)
            }
        };
        let cycle = sqlx::query_scalar::<_, i32>(&format!(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   assigned_coach_id = $4,
                   reserved_until = NULL,
                   claimed_at = $1,
                   first_claimed_at = CASE
                       WHEN first_claimed_at IS NULL
                         OR (status = 'analyzed' AND first_claimed_at < deadline_start_at)
                       THEN $1
                       ELSE first_claimed_at
                   END,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND {status_filter}
               AND (
                 $3
                 OR assigned_coach_id IS NULL
                 OR assigned_coach_id = $4
                 OR reserved_until IS NULL
                 OR reserved_until <= $1
               )
            RETURNING cycle
            "#
        ))
        .bind(now)
        .bind(request_id)
        .bind(is_owner)
        .bind(&coach)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let Some(cycle) = cycle else {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(None);
        };
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            SELECT $1, bot_request_id, $2, discord_user_id, discord_username,
                   $3, 'active', $4
              FROM coaching.requests
             WHERE bot_request_id = $5
            "#,
        )
        .bind(&session_id)
        .bind(&coach)
        .bind(channel_id)
        .bind(now)
        .bind(request_id)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        if let Err(err) = tx.commit().await {
            let classified = classify_write_error(err);
            if let DbWriteError::Unknown(detail) = classified {
                return self
                    .verify_take_request_after_unknown(request_id, &session_id, detail)
                    .await;
            }
            return Err(classified);
        }
        #[cfg(test)]
        if self
            .test_faults
            .drop_next_new_flow_claim_reply
            .swap(false, Ordering::SeqCst)
        {
            return self
                .verify_take_request_after_unknown(
                    request_id,
                    &session_id,
                    "simulated lost take_request commit reply".to_string(),
                )
                .await;
        }
        Ok(Some(cycle))
    }

    async fn verify_take_request_after_unknown(
        &self,
        request_id: i32,
        session_id: &str,
        detail: String,
    ) -> Result<Option<i32>, DbWriteError> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, Ordering::SeqCst)
        {
            tracing::warn!(
                request_id,
                "Claim-Prüfung nach Commit-Fehler fehlgeschlagen"
            );
            return Err(DbWriteError::Unknown(detail));
        }
        match sqlx::query_scalar::<_, i32>(
            r#"
            SELECT r.cycle
              FROM coaching.sessions s
              JOIN coaching.requests r ON r.bot_request_id = s.bot_request_id
             WHERE s.id = $1
            "#,
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(committed_cycle)) => Ok(Some(committed_cycle)),
            Ok(None) => Err(DbWriteError::Refused(detail)),
            Err(verify_err) => {
                tracing::warn!(%verify_err, request_id, "Claim-Prüfung nach Commit-Fehler fehlgeschlagen");
                Err(DbWriteError::Unknown(detail))
            }
        }
    }

    async fn after_take(&self, request_id: i32, coach_id: u64, coach_name: String) -> Option<u64> {
        let request_key = i64::from(request_id);
        {
            let _message_guard = self.lock_request_message(request_key).await;
            if let Err(err) = self.delete_card_locked(request_key).await {
                tracing::warn!(%err, request_id, "Coaching-Karte konnte nicht entfernt werden");
            }
        }
        let thread = match self.ensure_thread_for_claimed(request_id).await {
            Ok(thread) => thread,
            Err(err) => {
                tracing::warn!(%err, request_id, "Coaching-Thread konnte nicht vorbereitet werden");
                None
            }
        };
        self.mirror_to_website(MirrorOpts {
            request_id: request_key,
            coach_discord_id: Some(coach_id),
            coach_username: Some(coach_name),
            session_status: Some("active".to_string()),
            ..MirrorOpts::default()
        });
        thread
    }

    pub(super) async fn lost_claim_reply(&self, request_id: i32, coach_id: u64) -> BridgeReply {
        match self.own_claim_thread(request_id, coach_id).await {
            Ok(Some(thread)) => BridgeReply::ephemeral_text(texts::claim_success(thread)),
            Ok(None) => BridgeReply::ephemeral_text(texts::already_claimed()),
            Err(err) => {
                tracing::warn!(%err, request_id, "Eigener Coaching-Claim nicht prüfbar");
                BridgeReply::ephemeral_text(
                    "❌ Das konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                )
            }
        }
    }

    async fn own_claim_thread(
        &self,
        request_id: i32,
        coach_id: u64,
    ) -> Result<Option<Option<u64>>, String> {
        let Some(session) = self.active_session(request_id).await? else {
            return Ok(None);
        };
        if session.coach_id != Some(coach_id) {
            return Ok(None);
        }
        if session.thread_id.is_some() {
            return Ok(Some(session.thread_id));
        }
        let facts = self.thread_facts(request_id).await?;
        Ok(Some(facts.and_then(|facts| facts.thread_id)))
    }

    pub(super) async fn claim_new_flow(
        &self,
        request_id: i64,
        coach_id: u64,
        is_owner: bool,
    ) -> BridgeReply {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
        };
        let coach_name = self.port.member_display_name(self.guild_id, coach_id).await;
        let cycle = match self
            .take_request(request_id_i32, coach_id, TakeMode::Click { is_owner })
            .await
        {
            Ok(Some(cycle)) => cycle,
            Ok(None) => return self.lost_claim_reply(request_id_i32, coach_id).await,
            Err(DbWriteError::Refused(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Claim konnte nicht gespeichert werden");
                return BridgeReply::ephemeral_text(
                    "❌ Der Claim konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                );
            }
            Err(DbWriteError::Unknown(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Claim blieb ohne Bestätigung");
                self.mirror_request_from_db(request_id).await;
                if self.redraw_card_from_db(request_id).await {
                    return BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob deine Übernahme gespeichert wurde. Schau bitte kurz im Coaching-Channel nach, bevor du es nochmal versuchst.",
                    );
                }
                return BridgeReply::ephemeral_text(
                    "⚠️ Ich konnte nicht sicher prüfen, ob deine Übernahme gespeichert wurde, und der Coaching-Channel konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                );
            }
        };
        if let Err(err) =
            cycle::mark_claimed(&self.pool, request_id_i32, coach_id, cycle, self.now()).await
        {
            tracing::warn!(%err, request_id, "Coaching-Claim im Vorschlagslog fehlt");
        }
        let thread = self.after_take(request_id_i32, coach_id, coach_name).await;
        BridgeReply::ephemeral_text(texts::claim_success(thread))
    }

    pub(super) async fn transfer_to_coach_checked(
        &self,
        request_id: i32,
        coach_id: u64,
        kind: LogKind,
    ) -> Result<Option<Option<u64>>, DbWriteError> {
        if let Some(session) = self
            .active_session(request_id)
            .await
            .map_err(DbWriteError::Refused)?
        {
            if session.coach_id == Some(coach_id) {
                return Ok(None);
            }
        }
        let coach_name = self.port.member_display_name(self.guild_id, coach_id).await;
        let Some(cycle) = self
            .take_request(request_id, coach_id, TakeMode::Transfer)
            .await?
        else {
            return Ok(None);
        };
        if let Err(err) =
            cycle::mark_claimed_kind(&self.pool, request_id, coach_id, kind, cycle, self.now())
                .await
        {
            tracing::warn!(%err, request_id, "Weitergabe-Claim im Vorschlagslog fehlt");
        }
        let thread = self.after_take(request_id, coach_id, coach_name).await;
        Ok(Some(thread))
    }

    pub(super) async fn set_no_time_reaction(&self, request_id: i64, coach_id: u64, on: bool) {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return;
        };
        let result = async {
            let cycle = cycle::current_cycle(&self.pool, request_id_i32).await?;
            cycle::set_no_time(&self.pool, request_id_i32, coach_id, cycle, on, self.now()).await
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(%err, request_id, "Keine Zeit im Vorschlagslog fehlt");
        }
    }

    async fn thread_facts(&self, request_id: i32) -> Result<Option<ThreadFacts>, String> {
        let row = sqlx::query(
            r#"
            SELECT COALESCE(status, '') AS status,
                   thread_id,
                   discord_user_id,
                   COALESCE(discord_username, '') AS discord_username,
                   hero
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let player_raw: i64 = row.try_get("discord_user_id").map_err(db_err)?;
        let player_id = pg_i64_to_u64(player_raw, "discord_user_id").map_err(db_err)?;
        let username: String = row.try_get("discord_username").map_err(db_err)?;
        Ok(Some(ThreadFacts {
            status: row.try_get("status").map_err(db_err)?,
            thread_id: row
                .try_get::<Option<String>, _>("thread_id")
                .map_err(db_err)?
                .and_then(|raw| raw.trim().parse::<u64>().ok()),
            player_id,
            player: normalize_inline(&username, &format!("Player{player_id}"), 80),
            hero: row
                .try_get::<Option<String>, _>("hero")
                .map_err(db_err)?
                .filter(|hero| !hero.trim().is_empty()),
        }))
    }

    async fn usable_thread(
        &self,
        request_id: i32,
        facts: &ThreadFacts,
        claim_began: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<u64, String> {
        if let Some(thread_id) = facts.thread_id {
            if self.port.thread_exists(thread_id).await? {
                self.port.unarchive_thread(thread_id).await?;
                return Ok(thread_id);
            }
        }
        let name = texts::thread_name(&facts.player, facts.hero.as_deref());
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        advisory_lock(&mut tx, THREAD_CREATE_LOCK_KEY)
            .await
            .map_err(db_err)?;
        let recorded = sqlx::query_scalar::<_, Option<String>>(
            "SELECT thread_id FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .flatten()
        .and_then(|raw| raw.trim().parse::<u64>().ok());
        if let Some(thread_id) = recorded.filter(|id| Some(*id) != facts.thread_id) {
            if self.port.thread_exists(thread_id).await? {
                tx.commit().await.map_err(db_err)?;
                self.port.unarchive_thread(thread_id).await?;
                return Ok(thread_id);
            }
        }
        let thread_id = match self.lost_thread(&mut tx, &name, claim_began).await? {
            Some(thread_id) => thread_id,
            None => match self.port.create_thread(REQUEST_CHANNEL_ID, &name).await {
                Ok(thread_id) => thread_id,
                Err(err) => self
                    .lost_thread(&mut tx, &name, claim_began)
                    .await?
                    .ok_or(err)?,
            },
        };
        let stored = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET thread_id = $1,
                   updated_at = $2
             WHERE bot_request_id = $3
            "#,
        )
        .bind(thread_id.to_string())
        .bind(self.now())
        .bind(request_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?
        .rows_affected();
        tx.commit().await.map_err(db_err)?;
        if stored == 0 {
            self.queue_discord_erasure("thread", thread_id, 0).await?;
            return Err(format!("Coaching-Anfrage {request_id} nicht gefunden"));
        }
        Ok(thread_id)
    }

    async fn lost_thread(
        &self,
        conn: &mut PgConnection,
        name: &str,
        claim_began: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<u64>, String> {
        let candidates = self
            .port
            .find_created_threads(self.guild_id, REQUEST_CHANNEL_ID, name, claim_began)
            .await?
            .into_iter()
            .map(|thread_id| u64_to_i64(thread_id, "thread_id").map_err(db_err))
            .collect::<Result<Vec<_>, _>>()?;
        if candidates.is_empty() {
            return Ok(None);
        }
        let unrecorded = sqlx::query_scalar::<_, i64>(
            r#"
            SELECT candidate
              FROM unnest($1::bigint[]) AS candidate
             WHERE NOT EXISTS (
                       SELECT 1 FROM coaching.requests
                        WHERE btrim(thread_id) = candidate::text
                   )
               AND NOT EXISTS (
                       SELECT 1 FROM coaching.sessions
                        WHERE discord_thread_id = candidate
                   )
            "#,
        )
        .bind(&candidates)
        .fetch_all(conn)
        .await
        .map_err(db_err)?;
        match unrecorded.as_slice() {
            [] => Ok(None),
            [thread_id] => pg_i64_to_u64(*thread_id, "thread_id")
                .map(Some)
                .map_err(db_err),
            _ => Err(format!(
                "Mehrere Coaching-Threads '{name}' ohne Zuordnung, keiner neu angelegt"
            )),
        }
    }

    pub(crate) async fn ensure_thread_for_claimed(
        &self,
        request_id: i32,
    ) -> Result<Option<u64>, String> {
        let _thread_guard = self.lock_request_message(i64::from(request_id)).await;
        let Some(facts) = self.thread_facts(request_id).await? else {
            return Ok(None);
        };
        if facts.status != "matched" {
            return Ok(facts.thread_id);
        }
        let Some(session) = self.active_session(request_id).await? else {
            return Ok(facts.thread_id);
        };
        let thread_id = self
            .usable_thread(request_id, &facts, session.created_at)
            .await?;
        if session.thread_id == Some(thread_id) {
            return Ok(Some(thread_id));
        }
        let Some(coach_id) = session.coach_id else {
            return Ok(Some(thread_id));
        };
        self.ensure_thread_panel(request_id, thread_id, coach_id, facts.player_id, &session)
            .await?;
        Ok(Some(thread_id))
    }

    async fn ensure_thread_panel(
        &self,
        request_id: i32,
        thread_id: u64,
        coach_id: u64,
        player_id: u64,
        session: &ActiveSession,
    ) -> Result<(), String> {
        let session_id = session.id.as_str();
        let Some((request, ..)) = self.load_request(i64::from(request_id)).await? else {
            return Err(format!("Coaching-Anfrage {request_id} fehlt"));
        };
        let thread_i64 = u64_to_i64(thread_id, "thread_id").map_err(db_err)?;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        advisory_lock(&mut tx, panel_lock_key(request_id))
            .await
            .map_err(db_err)?;
        let recorded = recorded_thread_id(&mut *tx, session_id)
            .await
            .map_err(db_err)?;
        if recorded == Some(thread_i64) {
            return Ok(());
        }
        let button = panel_cancel_button_id(session_id, player_id);
        if self
            .port
            .find_own_message(thread_id, &button, session.created_at)
            .await?
            .is_none()
        {
            self.post_thread_panel(&request, thread_id, coach_id, player_id, session)
                .await?;
        }
        sqlx::query("UPDATE coaching.sessions SET discord_thread_id = $1 WHERE id = $2")
            .bind(thread_i64)
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        tx.commit().await.map_err(db_err)
    }

    async fn post_thread_panel(
        &self,
        request: &RequestData,
        thread_id: u64,
        coach_id: u64,
        player_id: u64,
        session: &ActiveSession,
    ) -> Result<(), String> {
        let session_id = session.id.as_str();
        let body = thread_card::opening_card(
            request,
            coach_id,
            thread_panel_components(session_id, request.id, player_id),
        );
        let sent = self
            .post_thread_card(thread_id, body, vec![coach_id, player_id])
            .await?;
        if sent == ChannelTextOutcome::Sent {
            return Ok(());
        }
        tracing::warn!(
            request_id = request.id,
            thread_id,
            "Coaching-Thread-Panel: Zustellung unklar, Thread wird gelesen"
        );
        let button = panel_cancel_button_id(session_id, player_id);
        match self
            .port
            .find_own_message(thread_id, &button, session.created_at)
            .await?
        {
            Some(_) => Ok(()),
            None => Err("Thread-Panel nach unklarem Versand nicht im Thread".to_string()),
        }
    }

    pub(super) async fn release_after_claim(
        &self,
        request_id: i64,
        user_id: u64,
        is_owner: bool,
    ) -> BridgeReply {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
        };
        let session = match self.active_session(request_id_i32).await {
            Ok(Some(session)) => session,
            Ok(None) => {
                return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.")
            }
            Err(err) => {
                tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar");
                return BridgeReply::ephemeral_text(
                    "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                );
            }
        };
        let Some(coach_id) = session.coach_id else {
            return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.");
        };
        if coach_id != user_id && !is_owner {
            return BridgeReply::ephemeral_text(
                "❌ Nur der reservierte Coach oder ein Admin kann freigeben.",
            );
        }
        match self
            .reopen_released(request_id_i32, &session.id, coach_id)
            .await
        {
            Ok(Some(new_cycle)) => {
                if let Err(err) = cycle::mark_released(
                    &self.pool,
                    request_id_i32,
                    coach_id,
                    new_cycle - 1,
                    self.now(),
                )
                .await
                {
                    tracing::warn!(%err, request_id, "Freigabe im Vorschlagslog fehlt");
                }
                let card_ok = match self.post_card_for(request_id_i32).await {
                    Ok(_) => true,
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Coaching-Karte nach Freigabe fehlt");
                        false
                    }
                };
                self.mirror_to_website(MirrorOpts {
                    request_id,
                    ..MirrorOpts::default()
                });
                if card_ok {
                    BridgeReply::ephemeral_text(texts::released_after_claim())
                } else {
                    BridgeReply::ephemeral_text(format!(
                        "{} Die neue Coaching-Karte konnte ich gerade nicht bestätigen, ich prüfe das gleich nochmal.",
                        texts::released_after_claim()
                    ))
                }
            }
            Ok(None) => BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen."),
            Err(DbWriteError::Refused(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Freigabe konnte nicht gespeichert werden");
                BridgeReply::ephemeral_text(
                    "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                )
            }
            Err(DbWriteError::Unknown(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Freigabe blieb ohne Bestätigung");
                self.mirror_request_from_db(request_id).await;
                if self.redraw_card_from_db(request_id).await {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde. Schau bitte kurz im Coaching-Channel nach.",
                    )
                } else {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde, und der Coaching-Channel konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                    )
                }
            }
        }
    }

    pub(super) async fn write_legacy_running_card(
        &self,
        request: &RequestData,
        session_id: &str,
        coach_id: u64,
        message_id: u64,
    ) -> Result<(), String> {
        let body = request_edit_body_v2(
            request,
            &RequestView {
                headline: "🎓 Coaching läuft",
                status_line: format!("✅ geclaimt von <@{coach_id}>"),
                accent: COACHING_ACCENT_ACTIVE,
                include_ai: !request.ai_summary.trim().is_empty(),
                reserved: None,
                unavailable: &[],
                components: active_session_components(session_id, request.id, request.user_id),
            },
        );
        self.port
            .edit_request_message(
                REQUEST_CHANNEL_ID,
                message_id,
                body,
                request_banner_attachments(),
            )
            .await
    }

    pub(super) async fn redraw_legacy_running_cards(&self) {
        if self.legacy_cards_redrawn.swap(true, Ordering::SeqCst) {
            return;
        }
        let requests: Result<Vec<i32>, sqlx::Error> = sqlx::query_scalar(
            r#"
            SELECT r.bot_request_id
              FROM coaching.requests r
             WHERE r.status = 'matched'
               AND r.deadline_start_at IS NULL
               AND r.message_id IS NOT NULL
               AND r.bot_request_id IS NOT NULL
             ORDER BY r.bot_request_id
            "#,
        )
        .fetch_all(&self.pool)
        .await;
        match requests {
            Ok(requests) => {
                for request_id in requests {
                    self.redraw_legacy_running_card(request_id).await;
                }
            }
            Err(err) => {
                tracing::warn!(%err, "Laufende Coaching-Karten nicht lesbar");
                self.legacy_cards_redrawn.store(false, Ordering::SeqCst);
            }
        }
    }

    async fn redraw_legacy_running_card(&self, request_id: i32) {
        let key = i64::from(request_id);
        let _message_guard = self.lock_request_message(key).await;
        let (request, status, message_id) = match self.load_request(key).await {
            Ok(Some((request, status, _, _, Some(message_id), _))) => (request, status, message_id),
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(%err, request_id, "Coaching-Anfrage für Karten-Redraw nicht lesbar");
                return;
            }
        };
        if status != "matched" {
            return;
        }
        match self.active_session(request_id).await {
            Ok(Some(session)) => {
                if let Some(coach_id) = session.coach_id {
                    if let Err(err) = self
                        .write_legacy_running_card(&request, &session.id, coach_id, message_id)
                        .await
                    {
                        tracing::warn!(%err, request_id, "Laufende Coaching-Karte konnte nicht aktualisiert werden");
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar")
            }
        }
    }

    pub(super) async fn release_legacy_claim(
        &self,
        request_id: i64,
        user_id: u64,
        is_owner: bool,
    ) -> BridgeReply {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
        };
        let session = match self.active_session(request_id_i32).await {
            Ok(Some(session)) => session,
            Ok(None) => {
                return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.")
            }
            Err(err) => {
                tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar");
                return BridgeReply::ephemeral_text(
                    "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                );
            }
        };
        if session.coach_id != Some(user_id) && !is_owner {
            return BridgeReply::ephemeral_text(
                "❌ Nur der reservierte Coach oder ein Admin kann freigeben.",
            );
        }
        match self.reopen_legacy(request_id_i32, &session.id).await {
            Ok(Some(player_id)) => {
                let (card_ok, role_note) = self
                    .run_legacy_release_followups(request_id, request_id_i32, player_id)
                    .await;
                if card_ok {
                    BridgeReply::ephemeral_text(format!(
                        "✅ Coaching freigegeben, die Anfrage ist wieder für alle Coaches offen.{role_note}"
                    ))
                } else {
                    BridgeReply::ephemeral_text(format!(
                        "✅ Coaching freigegeben, die Anfrage ist wieder für alle Coaches offen. Die Coaching-Karte konnte gerade nicht aktualisiert werden.{role_note}"
                    ))
                }
            }
            Ok(None) => BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen."),
            Err(DbWriteError::Refused(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Freigabe konnte nicht gespeichert werden");
                BridgeReply::ephemeral_text(
                    "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                )
            }
            Err(DbWriteError::Unknown(err)) => {
                tracing::warn!(%err, request_id, "Coaching-Freigabe blieb ohne Bestätigung");
                self.mirror_request_from_db(request_id).await;
                if self.redraw_card_from_db(request_id).await {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde. Schau bitte kurz im Coaching-Channel nach.",
                    )
                } else {
                    BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                    )
                }
            }
        }
    }

    pub(super) async fn run_legacy_release_followups(
        &self,
        request_id: i64,
        request_id_i32: i32,
        player_id: u64,
    ) -> (bool, &'static str) {
        let role_note = self
            .drop_legacy_session_role(request_id_i32, player_id)
            .await;
        let card_ok = match self.refresh_open_request_message(request_id).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(%err, request_id, "Coaching-Karte nach Freigabe nicht aktualisiert");
                false
            }
        };
        self.mirror_to_website(MirrorOpts {
            request_id,
            ..MirrorOpts::default()
        });
        (card_ok, role_note)
    }

    pub(super) async fn latest_session_was_legacy_release(
        &self,
        request_id: i32,
    ) -> Result<bool, String> {
        let released = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT status = 'aborted' AND end_reason = $2
              FROM coaching.sessions
             WHERE bot_request_id = $1
             ORDER BY completed_at DESC NULLS LAST, created_at DESC
             LIMIT 1
            "#,
        )
        .bind(request_id)
        .bind(RELEASED_END_REASON)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(released.unwrap_or(false))
    }

    async fn reopen_legacy(
        &self,
        request_id: i32,
        session_id: &str,
    ) -> Result<Option<u64>, DbWriteError> {
        let now = self.now();
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let player_id: Option<i64> = sqlx::query_scalar(
            r#"
            UPDATE coaching.sessions
               SET status = 'aborted',
                   end_reason = $3,
                   completed_at = $1
             WHERE id = $2
               AND status = 'active'
            RETURNING discord_user_id
            "#,
        )
        .bind(now)
        .bind(session_id)
        .bind(RELEASED_END_REASON)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let Some(player_id) = player_id else {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(None);
        };
        let reopened = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   assigned_coach_id = NULL,
                   reserved_until = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND status = 'matched'
            "#,
        )
        .bind(now)
        .bind(request_id)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?
        .rows_affected();
        if reopened == 0 {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(None);
        }
        if let Err(err) = tx.commit().await {
            let classified = classify_write_error(err);
            if let DbWriteError::Unknown(detail) = classified {
                return self
                    .verify_reopen_legacy_after_unknown(session_id, player_id, detail)
                    .await;
            }
            return Err(classified);
        }
        #[cfg(test)]
        if self
            .test_faults
            .drop_next_reopen_legacy_reply
            .swap(false, Ordering::SeqCst)
        {
            return self
                .verify_reopen_legacy_after_unknown(
                    session_id,
                    player_id,
                    "simulated lost reopen_legacy commit reply".to_string(),
                )
                .await;
        }
        pg_i64_to_u64(player_id, "discord_user_id")
            .map(Some)
            .map_err(|err| DbWriteError::Refused(err.to_string()))
    }

    async fn verify_reopen_legacy_after_unknown(
        &self,
        session_id: &str,
        player_id: i64,
        detail: String,
    ) -> Result<Option<u64>, DbWriteError> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, Ordering::SeqCst)
        {
            tracing::warn!(%session_id, "Freigabe-Prüfung nach Commit-Fehler fehlgeschlagen");
            return Err(DbWriteError::Unknown(detail));
        }
        match sqlx::query_scalar::<_, Option<String>>(
            "SELECT status FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(Some(status))) if status == "aborted" => {
                pg_i64_to_u64(player_id, "discord_user_id")
                    .map(Some)
                    .map_err(|err| DbWriteError::Unknown(err.to_string()))
            }
            Ok(Some(_)) | Ok(None) => Err(DbWriteError::Refused(detail)),
            Err(verify_err) => {
                tracing::warn!(%verify_err, %session_id, "Freigabe-Prüfung nach Commit-Fehler fehlgeschlagen");
                Err(DbWriteError::Unknown(detail))
            }
        }
    }

    pub(super) async fn drop_legacy_session_role(
        &self,
        request_id: i32,
        player_id: u64,
    ) -> &'static str {
        match self
            .drop_active_role_if_unused(player_id, i64::from(request_id), "Coaching freigegeben")
            .await
        {
            ActiveRoleRemoval::CheckFailed(_) => ROLE_CHECK_FAILED_NOTE,
            ActiveRoleRemoval::Failed(_) => ROLE_REMOVE_FAILED_NOTE,
            ActiveRoleRemoval::Removed | ActiveRoleRemoval::Kept => "",
        }
    }

    async fn reopen_released(
        &self,
        request_id: i32,
        session_id: &str,
        coach_id: u64,
    ) -> Result<Option<i32>, DbWriteError> {
        let now = self.now();
        let coach_i64 = u64_to_i64(coach_id, "coach_id")
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let ended = sqlx::query(
            r#"
            UPDATE coaching.sessions
               SET status = 'aborted',
                   end_reason = $3,
                   completed_at = $1
             WHERE id = $2
               AND status = 'active'
            "#,
        )
        .bind(now)
        .bind(session_id)
        .bind(RELEASED_END_REASON)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?
        .rows_affected();
        if ended == 0 {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(None);
        }
        let Some(new_cycle) = cycle::reopen_after_release(&mut tx, request_id, now)
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?
        else {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(None);
        };
        sqlx::query(
            r#"
            INSERT INTO coaching.request_opt_outs(bot_request_id, coach_discord_id, created_at)
            VALUES ($1, $2, $3)
            ON CONFLICT DO NOTHING
            "#,
        )
        .bind(request_id)
        .bind(coach_i64)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        if let Err(err) = tx.commit().await {
            let classified = classify_write_error(err);
            if let DbWriteError::Unknown(detail) = classified {
                match sqlx::query_scalar::<_, Option<String>>(
                    "SELECT status FROM coaching.sessions WHERE id = $1",
                )
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                {
                    Ok(Some(Some(status))) if status == "aborted" => return Ok(Some(new_cycle)),
                    Ok(Some(_)) | Ok(None) => return Err(DbWriteError::Refused(detail)),
                    Err(verify_err) => {
                        tracing::warn!(%verify_err, %session_id, "Freigabe-Prüfung nach Commit-Fehler fehlgeschlagen");
                        return Err(DbWriteError::Unknown(detail));
                    }
                }
            }
            return Err(classified);
        }
        Ok(Some(new_cycle))
    }
}

async fn abort_unstarted_sessions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request_id: i32,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<bool, String> {
    let voice_started: Vec<bool> = sqlx::query_scalar(
        r#"
        SELECT voice_started_at IS NOT NULL
          FROM coaching.sessions
         WHERE bot_request_id = $1
           AND status = 'active'
         FOR UPDATE
        "#,
    )
    .bind(request_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;
    if voice_started.iter().any(|started| *started) {
        return Ok(false);
    }
    sqlx::query(
        r#"
        UPDATE coaching.sessions
           SET status = 'aborted',
               end_reason = $3,
               completed_at = $1
         WHERE bot_request_id = $2
           AND status = 'active'
        "#,
    )
    .bind(now)
    .bind(request_id)
    .bind(RELEASED_END_REASON)
    .execute(&mut **tx)
    .await
    .map_err(db_err)?;
    Ok(true)
}
