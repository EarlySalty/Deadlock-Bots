use super::effect_attempts::EFFECT_SUGGESTIONS;
use super::*;
use crate::coaching_rework::matching::{select_suggestions, RecipientKind, RequestFacts};
use crate::coaching_rework::suggestion_log::{self, DeliveryChannel, LogKind, NewLogEntry};
use crate::coaching_rework::texts;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardLocation {
    Card { channel_id: u64, message_id: u64 },
    Legacy { channel_id: u64, message_id: u64 },
}

fn parse_text_id(value: Option<String>) -> Option<u64> {
    value.and_then(|raw| raw.trim().parse::<u64>().ok())
}

fn db_err(err: impl std::fmt::Display) -> String {
    err.to_string()
}

const CARD_LOCK_NAMESPACE: i64 = 0x6361_7264;

fn card_lock_key(request_id: i32) -> i64 {
    (CARD_LOCK_NAMESPACE << 32) | i64::from(request_id as u32)
}

pub(super) fn card_components(request_id: i64) -> Value {
    let mut buttons = claim_action_buttons(request_id, 0);
    buttons.truncate(2);
    buttons.push(json!({
        "type": 2,
        "style": 5,
        "label": COACHING_WEBSITE_OPEN_BUTTON_LABEL,
        "url": texts::request_link(i32::try_from(request_id).unwrap_or_default()),
    }));
    json!([{ "type": 1, "components": buttons }])
}

pub(super) fn dm_buttons(request_id: i64) -> Value {
    let mut buttons = claim_action_buttons(request_id, 0);
    buttons.truncate(2);
    json!([{ "type": 1, "components": buttons }])
}

pub(super) fn text_body(content: String, components: Option<Value>) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".into(), json!(content));
    if let Some(components) = components {
        body.insert("components".into(), components);
    }
    body
}

fn precheck_for_text(summary: PrecheckSummary) -> texts::PrecheckSummary {
    let win_rate_percent = if summary.win_rate <= 1.0 {
        summary.win_rate * 100.0
    } else {
        summary.win_rate
    };
    texts::PrecheckSummary {
        matches: summary.matches,
        win_rate_percent,
        avg_kda: summary.avg_kda,
        top_heroes: summary.top_heroes,
    }
}

pub(super) struct SuggestionFacts {
    pub(super) player: String,
    pub(super) hero: Option<String>,
    rank_word: String,
    pub(super) rank: String,
    pub(super) experience_key: Option<String>,
    pub(super) time_keys: Vec<String>,
    preferred_coach_id: Option<String>,
    cycle: i32,
}

impl CoachingRequests {
    pub(crate) async fn card_location(
        &self,
        request_id: i64,
    ) -> Result<Option<CardLocation>, String> {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(
            r#"
            SELECT card_channel_id, card_message_id, channel_id, message_id,
                   deadline_start_at IS NOT NULL AS "new_flow"
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id_i32)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        else {
            return Ok(None);
        };
        let card_channel = parse_text_id(row.try_get("card_channel_id").map_err(db_err)?);
        let card_message = parse_text_id(row.try_get("card_message_id").map_err(db_err)?);
        if let (Some(channel_id), Some(message_id)) = (card_channel, card_message) {
            return Ok(Some(CardLocation::Card {
                channel_id,
                message_id,
            }));
        }
        if row.try_get::<bool, _>("new_flow").map_err(db_err)? {
            return Ok(None);
        }
        let Some(legacy_message_raw) = row
            .try_get::<Option<i64>, _>("message_id")
            .map_err(db_err)?
        else {
            return Ok(None);
        };
        let legacy_message = pg_i64_to_u64(legacy_message_raw, "message_id").map_err(db_err)?;
        let legacy_channel = match row
            .try_get::<Option<i64>, _>("channel_id")
            .map_err(db_err)?
        {
            Some(value) => pg_i64_to_u64(value, "channel_id").map_err(db_err)?,
            None => REQUEST_CHANNEL_ID,
        };
        Ok(Some(CardLocation::Legacy {
            channel_id: legacy_channel,
            message_id: legacy_message,
        }))
    }

    pub(super) async fn write_card(
        &self,
        location: CardLocation,
        body: Map<String, Value>,
    ) -> Result<(), String> {
        match location {
            CardLocation::Card {
                channel_id,
                message_id,
            } => {
                self.port
                    .edit_card(channel_id, message_id, body, request_banner_attachments())
                    .await
            }
            CardLocation::Legacy {
                channel_id,
                message_id,
            } => {
                self.port
                    .edit_request_message(
                        channel_id,
                        message_id,
                        body,
                        request_banner_attachments(),
                    )
                    .await
            }
        }
    }

    pub(super) async fn delete_card_locked(&self, request_id: i64) -> Result<(), String> {
        let Some(CardLocation::Card {
            channel_id,
            message_id,
        }) = self.card_location(request_id).await?
        else {
            return Ok(());
        };
        self.port.delete_message(channel_id, message_id).await?;
        let request_id_i32 = i64_to_i32(request_id, "request_id").map_err(db_err)?;
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET card_channel_id = NULL,
                   card_message_id = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND card_message_id = $3
            "#,
        )
        .bind(self.now())
        .bind(request_id_i32)
        .bind(message_id.to_string())
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    async fn open_card_body(
        conn: &mut PgConnection,
        request_id: i64,
    ) -> Result<Option<Map<String, Value>>, String> {
        let Some((request, _, _, _, _, _)) = Self::load_request_on(conn, request_id).await? else {
            return Ok(None);
        };
        let unavailable = Self::unavailable_coaches_on(conn, request_id).await?;
        Ok(Some(request_body_v2(
            &request,
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line: "🟢 offen für alle Coaches".to_string(),
                accent: COACHING_ACCENT_OPEN,
                include_ai: !request.ai_summary.trim().is_empty(),
                reserved: None,
                unavailable: &unavailable,
                components: card_components(request.id),
            },
        )))
    }

    pub(crate) async fn post_card_for(&self, request_id: i32) -> Result<bool, String> {
        let request_key = i64::from(request_id);
        let _message_guard = self.lock_request_message(request_key).await;
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        advisory_lock(&mut tx, card_lock_key(request_id))
            .await
            .map_err(db_err)?;
        let row = sqlx::query(
            r#"
            SELECT COALESCE(status, '') AS status,
                   claimed_at IS NULL AS unclaimed,
                   card_message_id,
                   cycle,
                   created_at
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or_else(|| format!("Coaching-Anfrage {request_id} nicht gefunden"))?;
        let status: String = row.try_get("status").map_err(db_err)?;
        let unclaimed: bool = row.try_get("unclaimed").map_err(db_err)?;
        let card_message: Option<String> = row.try_get("card_message_id").map_err(db_err)?;
        let cycle: i32 = row.try_get("cycle").map_err(db_err)?;
        let requested_at: Option<chrono::DateTime<chrono::Utc>> =
            row.try_get("created_at").map_err(db_err)?;
        if card_message.is_some()
            || !unclaimed
            || !matches!(status.as_str(), "pending" | "analyzed")
        {
            return Ok(false);
        }
        let body = Self::open_card_body(&mut tx, request_key)
            .await?
            .ok_or_else(|| format!("Coaching-Anfrage {request_id} nicht lesbar"))?;
        let existing = self
            .port
            .find_own_message(
                COACHING_REQUESTS_CHANNEL_ID,
                &claim_button_id(request_key),
                requested_at,
            )
            .await?;
        let (channel_id, message_id) = match existing {
            Some(message_id) => {
                self.port
                    .edit_card(
                        COACHING_REQUESTS_CHANNEL_ID,
                        message_id,
                        body,
                        request_banner_attachments(),
                    )
                    .await?;
                (COACHING_REQUESTS_CHANNEL_ID, message_id)
            }
            None => {
                self.port
                    .post_card(
                        COACHING_REQUESTS_CHANNEL_ID,
                        request_id,
                        cycle,
                        body,
                        request_banner_attachments(),
                        Vec::new(),
                    )
                    .await?
            }
        };
        let stored = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET card_channel_id = $1,
                   card_message_id = $2,
                   status = 'analyzed',
                   updated_at = $3
             WHERE bot_request_id = $4
               AND card_message_id IS NULL
            "#,
        )
        .bind(channel_id.to_string())
        .bind(message_id.to_string())
        .bind(self.now())
        .bind(request_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?
        .rows_affected();
        tx.commit().await.map_err(db_err)?;
        if stored == 0 {
            self.queue_discord_erasure("message", channel_id, message_id)
                .await?;
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) async fn start_new_request(
        &self,
        request_id: i32,
        user_id: u64,
        experience_key: Option<String>,
        time_keys: Option<Vec<String>>,
        steam_linked: Option<bool>,
    ) -> Result<(), String> {
        if !self.request_delivery_allowed(i64::from(request_id)).await? {
            tracing::info!(request_id, "Coaching-Altanfrage ohne Nachrichten belassen");
            return Ok(());
        }
        let now = self.now();
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET experience_key = COALESCE($1, experience_key),
                   time_keys = COALESCE($2, time_keys),
                   deadline_start_at = COALESCE(deadline_start_at, $3),
                   updated_at = $3
             WHERE bot_request_id = $4
            "#,
        )
        .bind(experience_key)
        .bind(time_keys)
        .bind(now)
        .bind(request_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        let suggestions = self.mark_suggestions_due(request_id).await?;
        if let Err(err) = self.post_card_for(request_id).await {
            tracing::warn!(%err, request_id, "Coaching-Karte nicht gepostet, der Tick versucht es erneut");
        }
        let open = self.awaiting_claim(request_id).await?;
        if open {
            if let Err(err) = self.grant_active_role(request_id, user_id).await {
                tracing::warn!(%err, request_id, "Coaching-Rolle nicht vergeben, der Tick versucht es erneut");
            }
        }
        self.mirror_to_website(MirrorOpts {
            request_id: i64::from(request_id),
            ..MirrorOpts::default()
        });
        self.send_suggestions(request_id, steam_linked).await?;
        if open {
            self.clear_effect(EFFECT_SUGGESTIONS, &suggestions).await?;
        }
        Ok(())
    }

    async fn awaiting_claim(&self, request_id: i32) -> Result<bool, String> {
        let awaiting = sqlx::query_scalar::<_, bool>(
            r#"
            SELECT status = 'analyzed' AND claimed_at IS NULL
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(awaiting.unwrap_or(false))
    }

    pub(super) async fn suggestion_facts(
        &self,
        request_id: i32,
    ) -> Result<SuggestionFacts, String> {
        let row = sqlx::query(
            r#"
            SELECT discord_user_id,
                   COALESCE(discord_username, '') AS discord_username,
                   hero,
                   COALESCE(rank, '') AS rank,
                   COALESCE(subrank, '') AS subrank,
                   experience_key,
                   COALESCE(time_keys, '{}'::text[]) AS time_keys,
                   preferred_coach_id,
                   cycle
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| format!("Coaching-Anfrage {request_id} nicht gefunden"))?;
        let user_id: i64 = row.try_get("discord_user_id").map_err(db_err)?;
        let username: String = row.try_get("discord_username").map_err(db_err)?;
        let rank_word: String = row.try_get("rank").map_err(db_err)?;
        let subrank: String = row.try_get("subrank").map_err(db_err)?;
        Ok(SuggestionFacts {
            player: normalize_inline(&username, &format!("<@{user_id}>"), 100),
            hero: row
                .try_get::<Option<String>, _>("hero")
                .map_err(db_err)?
                .filter(|hero| !hero.trim().is_empty()),
            rank: combine_rank(&rank_word, &subrank),
            rank_word,
            experience_key: row.try_get("experience_key").map_err(db_err)?,
            time_keys: row.try_get("time_keys").map_err(db_err)?,
            preferred_coach_id: row.try_get("preferred_coach_id").map_err(db_err)?,
            cycle: row.try_get("cycle").map_err(db_err)?,
        })
    }

    async fn resolve_preferred_coach(
        &self,
        preferred: Option<&str>,
    ) -> Result<Option<u64>, String> {
        let Some(preferred) = preferred.map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let discord_id = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT discord_user_id FROM coaching.coaches WHERE id = $1",
        )
        .bind(preferred)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .flatten()
        .and_then(|value| pg_i64_to_u64(value, "coaching.coaches.discord_user_id").ok());
        Ok(discord_id.or_else(|| preferred.parse::<u64>().ok()))
    }

    pub(super) async fn send_suggestions(
        &self,
        request_id: i32,
        steam_linked: Option<bool>,
    ) -> Result<(), String> {
        if !self.awaiting_claim(request_id).await? {
            return Ok(());
        }
        let facts = self.suggestion_facts(request_id).await?;
        let preferred_coach = self
            .resolve_preferred_coach(facts.preferred_coach_id.as_deref())
            .await?;
        let profiles = suggestion_log::load_coach_profiles(&self.pool)
            .await
            .map_err(db_err)?;
        let now = self.now();
        let today = now.with_timezone(&Berlin).date_naive();
        let recipients = select_suggestions(
            &RequestFacts {
                hero: facts.hero.clone(),
                rank: facts.rank_word.clone(),
                preferred_coach,
            },
            &profiles,
            today,
            OWNER_EXCLUDE_ID,
        );
        if recipients.is_empty() {
            return Ok(());
        }
        let precheck = if steam_linked == Some(false) {
            None
        } else {
            self.port.precheck(request_id).await.map(precheck_for_text)
        };
        let details = texts::RequestDetails {
            bot_request_id: request_id,
            player: &facts.player,
            hero: facts.hero.as_deref(),
            rank: &facts.rank,
            experience_key: facts.experience_key.as_deref(),
            time_keys: &facts.time_keys,
        };
        let mut failure = None;
        for recipient in recipients {
            let (kind, content) = match recipient.kind {
                RecipientKind::Wish => (LogKind::Wish, texts::wish_dm(&details, precheck.as_ref())),
                RecipientKind::Suggestion => (
                    LogKind::Suggestion,
                    texts::suggestion_dm(&details, recipient.reason, precheck.as_ref()),
                ),
            };
            let entry = NewLogEntry {
                bot_request_id: request_id,
                coach_discord_id: recipient.discord_id,
                kind,
                cycle: facts.cycle,
                sent_at: now,
                channel: DeliveryChannel::Dm,
                reason: Some(recipient.reason),
                respond_by: None,
            };
            if !suggestion_log::insert_entry(&self.pool, &entry)
                .await
                .map_err(db_err)?
            {
                continue;
            }
            let body = text_body(content, Some(dm_buttons(i64::from(request_id))));
            let outcome = self.send_coach_duty_dm(recipient.discord_id, body).await;
            let cleanup = match outcome {
                Ok(DmOutcome::Sent) => Ok(()),
                Ok(DmOutcome::Uncertain) => {
                    tracing::warn!(
                        request_id,
                        coach_id = recipient.discord_id,
                        "Coaching-Vorschlag: Zustellung unklar, wird nicht wiederholt"
                    );
                    Ok(())
                }
                Ok(DmOutcome::Closed) => {
                    suggestion_log::mark_mention(
                        &self.pool,
                        request_id,
                        recipient.discord_id,
                        kind,
                        facts.cycle,
                    )
                    .await
                }
                Ok(DmOutcome::OptedOut | DmOutcome::Suppressed) => {
                    suggestion_log::delete_entry(
                        &self.pool,
                        request_id,
                        recipient.discord_id,
                        kind,
                        facts.cycle,
                    )
                    .await
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        request_id,
                        coach_id = recipient.discord_id,
                        "Coaching-Vorschlag konnte nicht zugestellt werden"
                    );
                    failure = Some(err);
                    suggestion_log::delete_entry(
                        &self.pool,
                        request_id,
                        recipient.discord_id,
                        kind,
                        facts.cycle,
                    )
                    .await
                }
            };
            cleanup.map_err(db_err)?;
        }
        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub(super) async fn send_dm_with_fallback(
        &self,
        user_id: u64,
        intent: CoachingDmIntent,
        body: Map<String, Value>,
    ) -> Result<DmOutcome, String> {
        let outcome = self
            .port
            .send_dm_message(user_id, intent, body.clone())
            .await?;
        if outcome == DmOutcome::Closed {
            let content = body
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let fallback = text_body(
                texts::coach_chat_fallback(&format!("<@{user_id}>"), content),
                body.get("components").cloned(),
            );
            let sent = self
                .port
                .post_message(COACH_CHAT_CHANNEL_ID, fallback, Vec::new(), vec![user_id])
                .await?;
            if sent == ChannelTextOutcome::Uncertain {
                tracing::warn!(
                    user_id,
                    "Coaching-Ersatznachricht im Coach-Chat: Zustellung unklar, wird nicht wiederholt"
                );
                return Ok(DmOutcome::Uncertain);
            }
        }
        Ok(outcome)
    }

    pub(crate) async fn send_coach_duty_dm(
        &self,
        coach_id: u64,
        body: Map<String, Value>,
    ) -> Result<DmOutcome, String> {
        self.send_dm_with_fallback(coach_id, CoachingDmIntent::CoachDuty, body)
            .await
    }
}
