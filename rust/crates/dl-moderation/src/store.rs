//! Persistenz: moderation.ai_moderation_cases + moderation.ai_moderation_ragebait_hits.

use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgRow, Decode, PgPool, Postgres, Row, Transaction, Type};

use crate::action_policy::MemberTrustProfile;
use crate::case_facts::{CaseFacts, FactState};
use crate::image_hash::ScamImageHashRecord;

const RAGEBAIT_HITS_ID_LOCK_KEY: i64 = 0x5241_4745_4241_4954;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseAttachment {
    pub url: String,
    pub content_type: String,
    pub filename: String,
}

#[derive(Debug, Clone)]
pub struct CaseDraft {
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub user_tag: String,
    pub content: String,
    pub category: String,
    pub confidence: f64,
    pub reason: String,
    pub action: String,
    pub source: String,
    pub trigger_type: Option<String>,
    pub attachments: Vec<CaseAttachment>,
    pub ai_raw_json: String,
    pub timeout_minutes: Option<i64>,
    pub escalated_with_context: bool,
    pub facts: CaseFacts,
}

#[derive(Debug, Clone)]
pub struct CaseRecord {
    pub case_id: String,
    pub guild_id: u64,
    pub channel_id: u64,
    pub message_id: u64,
    pub user_id: u64,
    pub user_tag: String,
    pub category: String,
    pub confidence: f64,
    pub reason: String,
    pub action: String,
    pub timeout_minutes: Option<i64>,
    pub trigger_type: Option<String>,
    pub wave_messages: Vec<(u64, u64)>,
    pub image_urls: Vec<String>,
    pub mod_review_message_id: Option<u64>,
    pub matched_hash_id: Option<i64>,
    pub facts: Option<CaseFacts>,
}

impl CaseRecord {
    pub fn effective_facts(&self) -> CaseFacts {
        self.facts
            .unwrap_or_else(|| CaseFacts::from_legacy_action(&self.action))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScamImageHash {
    pub hash_version: i16,
    pub sha256: String,
    pub phash: u64,
    pub dhash: u64,
    pub case_id: String,
    pub category: String,
    pub source: String,
}

#[derive(Clone)]
pub struct ModerationStore {
    pub pool: PgPool,
}

impl ModerationStore {
    pub async fn ensure_schema(&self) -> Result<(), sqlx::Error> {
        sqlx::query!(
            r#"
            SELECT 1 AS "ok!"
            FROM moderation.ai_moderation_cases
            LIMIT 0
            "#
        )
        .fetch_optional(&self.pool)
        .await?;

        sqlx::query!(
            r#"
            SELECT 1 AS "ok!"
            FROM moderation.ai_moderation_ragebait_hits
            LIMIT 0
            "#
        )
        .fetch_optional(&self.pool)
        .await?;

        Ok(())
    }

    /// Case anlegen -> case_id nur bei erfolgreicher Persistenz.
    pub async fn insert_case(&self, draft: CaseDraft) -> Option<String> {
        let case_id = format!("{}-{}", draft.message_id, chrono::Utc::now().timestamp());
        let guild_id = discord_id_to_i64(draft.guild_id, "guild_id")?;
        let channel_id = discord_id_to_i64(draft.channel_id, "channel_id")?;
        let message_id = discord_id_to_i64(draft.message_id, "message_id")?;
        let user_id = discord_id_to_i64(draft.user_id, "user_id")?;
        let attachments_json =
            serde_json::to_string(&draft.attachments).unwrap_or_else(|_| "[]".to_string());
        let ai_raw_json = jsonb_text_or_string(&draft.ai_raw_json);

        let result = sqlx::query(
            r#"
            INSERT INTO moderation.ai_moderation_cases(
                case_id, guild_id, channel_id, message_id, user_id, user_tag,
                original_content, attachments, ai_category, ai_confidence,
                ai_reason, ai_raw, escalated_with_context, action, source, trigger_type,
                messages_fact, ban_fact, timeout_fact, created_at
            )
            VALUES(
                $1, $2, $3, $4, $5, $6,
                $7, $8::text::jsonb, $9, $10,
                $11, $12::text::jsonb, $13, $14, $15, $16,
                $17, $18, $19, now()
            )
            "#,
        )
        .bind(&case_id)
        .bind(guild_id)
        .bind(channel_id)
        .bind(message_id)
        .bind(user_id)
        .bind(draft.user_tag)
        .bind(draft.content)
        .bind(attachments_json)
        .bind(draft.category)
        .bind(draft.confidence)
        .bind(draft.reason)
        .bind(ai_raw_json)
        .bind(draft.escalated_with_context)
        .bind(draft.action)
        .bind(draft.source)
        .bind(draft.trigger_type)
        .bind(draft.facts.messages.as_str())
        .bind(draft.facts.ban.as_str())
        .bind(draft.facts.timeout.as_str())
        .execute(&self.pool)
        .await;

        match result {
            Ok(_) => Some(case_id),
            Err(err) => {
                tracing::warn!(%err, "Moderation: Case-Insert fehlgeschlagen");
                None
            }
        }
    }

    pub async fn set_review_message(&self, case_id: &str, message_id: u64) -> Result<(), String> {
        let Some(message_id) = discord_id_to_i64(message_id, "mod_review_message_id") else {
            return Err("invalid mod_review_message_id".to_string());
        };
        let done = sqlx::query!(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET mod_review_message_id = $1
            WHERE case_id = $2
            "#,
            message_id,
            case_id,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, "Moderation: Review-Message konnte nicht gespeichert werden");
            err.to_string()
        })?;
        ensure_row_updated(done.rows_affected(), case_id, "set_review_message")
    }

    pub async fn set_log_message(&self, case_id: &str, message_id: u64) -> Result<(), String> {
        let Some(message_id) = discord_id_to_i64(message_id, "log_message_id") else {
            return Err("invalid log_message_id".to_string());
        };
        let done = sqlx::query!(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET log_message_id = $1
            WHERE case_id = $2
            "#,
            message_id,
            case_id,
        )
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, "Moderation: Log-Message konnte nicht gespeichert werden");
            err.to_string()
        })?;
        ensure_row_updated(done.rows_affected(), case_id, "set_log_message")
    }

    pub async fn update_case_facts(&self, case_id: &str, facts: CaseFacts) -> Result<(), String> {
        let done = sqlx::query(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET messages_fact = $1,
                ban_fact = $2,
                timeout_fact = $3
            WHERE case_id = $4
            "#,
        )
        .bind(facts.messages.as_str())
        .bind(facts.ban.as_str())
        .bind(facts.timeout.as_str())
        .bind(case_id)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, "Moderation: Case-Facts konnten nicht aktualisiert werden");
            err.to_string()
        })?;
        ensure_row_updated(done.rows_affected(), case_id, "update_case_facts")
    }

    pub async fn update_case_state(
        &self,
        case_id: &str,
        action: &str,
        facts: CaseFacts,
    ) -> Result<(), String> {
        let done = sqlx::query(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET action = $1,
                messages_fact = $2,
                ban_fact = $3,
                timeout_fact = $4
            WHERE case_id = $5
            "#,
        )
        .bind(action)
        .bind(facts.messages.as_str())
        .bind(facts.ban.as_str())
        .bind(facts.timeout.as_str())
        .bind(case_id)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, action, "Moderation: Case-Status konnte nicht aktualisiert werden");
            err.to_string()
        })?;
        ensure_row_updated(done.rows_affected(), case_id, "update_case_state")
    }

    pub async fn resolve_case_with_facts(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        facts: CaseFacts,
    ) -> Result<(), String> {
        let Some(mod_id) = discord_id_to_i64(mod_id, "mod_id") else {
            return Err("invalid mod_id".to_string());
        };
        let done = sqlx::query(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET action = $1,
                mod_id = $2,
                mod_action_at = now(),
                messages_fact = $3,
                ban_fact = $4,
                timeout_fact = $5
            WHERE case_id = $6
            "#,
        )
        .bind(action)
        .bind(mod_id)
        .bind(facts.messages.as_str())
        .bind(facts.ban.as_str())
        .bind(facts.timeout.as_str())
        .bind(case_id)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, action, "Moderation: Case konnte nicht resolved werden");
            err.to_string()
        })?;
        ensure_row_updated(done.rows_affected(), case_id, "resolve_case_with_facts")
    }

    pub async fn resolve_case_denied_with_facts(
        &self,
        case_id: &str,
        action: &str,
        mod_id: u64,
        reason: &str,
        facts: CaseFacts,
    ) -> Result<(), String> {
        let Some(mod_id) = discord_id_to_i64(mod_id, "mod_id") else {
            return Err("invalid mod_id".to_string());
        };
        let done = sqlx::query(
            r#"
            UPDATE moderation.ai_moderation_cases
            SET action = $1,
                mod_id = $2,
                mod_action_at = now(),
                mod_deny_reason = $3,
                messages_fact = $4,
                ban_fact = $5,
                timeout_fact = $6
            WHERE case_id = $7
            "#,
        )
        .bind(action)
        .bind(mod_id)
        .bind(reason)
        .bind(facts.messages.as_str())
        .bind(facts.ban.as_str())
        .bind(facts.timeout.as_str())
        .bind(case_id)
        .execute(&self.pool)
        .await
        .map_err(|err| {
            tracing::warn!(%err, case_id, action, "Moderation: Case-Deny konnte nicht gespeichert werden");
            err.to_string()
        })?;
        ensure_row_updated(
            done.rows_affected(),
            case_id,
            "resolve_case_denied_with_facts",
        )
    }

    pub async fn fetch_case(&self, case_id: &str) -> Result<Option<CaseRecord>, String> {
        let row = match sqlx::query(
            r#"
            SELECT
                case_id,
                guild_id,
                channel_id,
                message_id,
                user_id,
                user_tag,
                ai_category,
                ai_confidence,
                ai_reason,
                ai_raw::text AS ai_raw,
                attachments::text AS attachments,
                trigger_type,
                mod_review_message_id,
                action,
                messages_fact,
                ban_fact,
                timeout_fact
            FROM moderation.ai_moderation_cases
            WHERE case_id = $1
            "#,
        )
        .bind(case_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return Ok(None),
            Err(err) => {
                tracing::warn!(%err, case_id, "Moderation: Case konnte nicht geladen werden");
                return Err(err.to_string());
            }
        };

        let decode_err = || format!("Moderation case {case_id} row could not be decoded");
        let case_id: String = row_get(&row, "case_id").ok_or_else(decode_err)?;
        let guild_id = db_id_to_u64(
            row_get::<i64>(&row, "guild_id").ok_or_else(decode_err)?,
            "guild_id",
        )
        .ok_or_else(decode_err)?;
        let channel_id = db_id_to_u64(
            row_get::<i64>(&row, "channel_id").ok_or_else(decode_err)?,
            "channel_id",
        )
        .ok_or_else(decode_err)?;
        let message_id = db_id_to_u64(
            row_get::<i64>(&row, "message_id").ok_or_else(decode_err)?,
            "message_id",
        )
        .ok_or_else(decode_err)?;
        let user_id = db_id_to_u64(
            row_get::<i64>(&row, "user_id").ok_or_else(decode_err)?,
            "user_id",
        )
        .ok_or_else(decode_err)?;
        let ai_raw: Option<String> = row_get(&row, "ai_raw").ok_or_else(decode_err)?;
        let attachments_raw: Option<String> = row_get(&row, "attachments").unwrap_or_default();
        let trigger_type: Option<String> = row_get(&row, "trigger_type").unwrap_or_default();
        let mod_review_message_id = row_get::<Option<i64>>(&row, "mod_review_message_id")
            .flatten()
            .and_then(|value| db_id_to_u64(value, "mod_review_message_id"));
        let wave_messages = wave_messages_from_ai_raw(ai_raw.as_deref(), channel_id, message_id);
        let image_urls = image_urls_from_case_json(ai_raw.as_deref(), attachments_raw.as_deref());
        let matched_hash_id = matched_hash_id_from_ai_raw(ai_raw.as_deref());
        let action = row_get::<Option<String>>(&row, "action")
            .unwrap_or_default()
            .unwrap_or_default();
        let messages_raw =
            row_get::<Option<String>>(&row, "messages_fact").ok_or_else(decode_err)?;
        let ban_raw = row_get::<Option<String>>(&row, "ban_fact").ok_or_else(decode_err)?;
        let timeout_raw = row_get::<Option<String>>(&row, "timeout_fact").ok_or_else(decode_err)?;
        let facts = decode_case_facts(&action, messages_raw, ban_raw, timeout_raw)
            .ok_or_else(decode_err)?;

        Ok(Some(CaseRecord {
            case_id,
            guild_id,
            channel_id,
            message_id,
            user_id,
            user_tag: row_get::<Option<String>>(&row, "user_tag")
                .unwrap_or_default()
                .unwrap_or_default(),
            category: row_get::<Option<String>>(&row, "ai_category")
                .unwrap_or_default()
                .unwrap_or_default(),
            confidence: row_get::<Option<f64>>(&row, "ai_confidence")
                .unwrap_or_default()
                .unwrap_or(0.0),
            reason: row_get::<Option<String>>(&row, "ai_reason")
                .unwrap_or_default()
                .unwrap_or_default(),
            action,
            timeout_minutes: timeout_minutes_from_ai_raw(ai_raw.as_deref()),
            trigger_type,
            wave_messages,
            image_urls,
            mod_review_message_id,
            matched_hash_id,
            facts,
        }))
    }

    pub async fn fetch_member_trust_profile(
        &self,
        guild_id: u64,
        user_id: u64,
        recent_wave_messages: u64,
    ) -> MemberTrustProfile {
        let (Some(guild_id_i64), Some(user_id_i64)) = (
            discord_id_to_i64(guild_id, "guild_id"),
            discord_id_to_i64(user_id, "user_id"),
        ) else {
            return MemberTrustProfile::unknown();
        };
        let wave_messages_i64 = i64::try_from(recent_wave_messages).unwrap_or(i64::MAX);
        let result = sqlx::query(
            r#"
            SELECT
                EXISTS(
                    SELECT 1
                    FROM core.user_privacy
                    WHERE user_id = $2
                      AND (opted_out = TRUE OR deleted_at IS NOT NULL)
                ) AS privacy_hidden,
                GREATEST(
                    COALESCE((SELECT total_messages FROM activity.text_stats WHERE user_id = $2), 0),
                    (
                        SELECT COUNT(*)
                        FROM activity.message_metadata_events
                        WHERE guild_id = $1
                          AND user_id = $2
                          AND occurred_at < now() - interval '2 minutes'
                    ),
                    COALESCE((
                        SELECT CASE
                            WHEN first_message_at IS NOT NULL
                                 AND first_message_at >= now() - interval '2 minutes'
                                THEN 0
                            WHEN last_message_at IS NOT NULL
                                 AND last_message_at >= now() - interval '2 minutes'
                                THEN GREATEST(
                                    COALESCE(message_count, 0) - GREATEST(
                                        (
                                            SELECT COUNT(*)
                                            FROM activity.message_metadata_events
                                            WHERE guild_id = $1
                                              AND user_id = $2
                                              AND occurred_at >= now() - interval '2 minutes'
                                        ),
                                        $3::bigint
                                    ),
                                    0
                                )
                            ELSE COALESCE(message_count, 0)
                        END
                        FROM activity.message_activity
                        WHERE guild_id = $1 AND user_id = $2
                    ), 0)
                )::bigint AS total_messages,
                COALESCE((SELECT total_seconds FROM voice.voice_stats WHERE user_id = $2), 0)::bigint AS voice_seconds,
                (
                    SELECT COUNT(*)
                    FROM moderation.ai_moderation_cases
                    WHERE guild_id = $1
                      AND user_id = $2
                      AND (
                          (
                              action IN ('auto_timeout', 'auto_ban')
                              AND ai_category IN ('scam', 'csam', 'nsfw_explicit')
                              AND COALESCE(source, '') <> 'behavior'
                              AND COALESCE(ai_reason, '') <> 'KI nicht erreichbar, Heuristik entschieden'
                              AND COALESCE(ai_raw->'verification'->>'confirmed', 'false') = 'true'
                          )
                          OR (
                              action IN ('accepted', 'banned')
                              AND (
                                  ai_category IN ('scam', 'csam', 'nsfw_explicit')
                                  OR (
                                      trigger_type = 'account_takeover'
                                      AND COALESCE(ai_category, '') NOT IN (
                                          'harassment', 'hate_speech', 'ragebait_ok', 'game_related_ok'
                                      )
                                  )
                              )
                          )
                      )
                )::bigint AS prior_confirmed_offenses
            "#,
        )
        .bind(guild_id_i64)
        .bind(user_id_i64)
        .bind(wave_messages_i64)
        .fetch_one(&self.pool)
        .await;

        match result {
            Ok(row) => {
                let Some(privacy_hidden) = row_get::<bool>(&row, "privacy_hidden") else {
                    return MemberTrustProfile::unknown();
                };
                let Some(prior_confirmed_offenses) =
                    row_get::<i64>(&row, "prior_confirmed_offenses")
                        .and_then(|v| db_nonnegative_u64(v, "prior_confirmed_offenses"))
                else {
                    return MemberTrustProfile::unknown();
                };
                if privacy_hidden {
                    return MemberTrustProfile::activity_hidden(prior_confirmed_offenses);
                }
                let Some(total_messages) = row_get::<i64>(&row, "total_messages")
                    .and_then(|v| db_nonnegative_u64(v, "total_messages"))
                else {
                    return MemberTrustProfile::unknown();
                };
                let Some(voice_seconds) = row_get::<i64>(&row, "voice_seconds")
                    .and_then(|v| db_nonnegative_u64(v, "voice_seconds"))
                else {
                    return MemberTrustProfile::unknown();
                };
                MemberTrustProfile::known(total_messages, voice_seconds, prior_confirmed_offenses)
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    guild_id,
                    user_id,
                    "Moderation: Member-Aktivitätsprofil konnte nicht geladen werden; fail-safe als aktives Mitglied"
                );
                MemberTrustProfile::unknown()
            }
        }
    }

    pub async fn load_active_scam_image_hashes(
        &self,
        hash_version: i16,
    ) -> Result<Vec<ScamImageHashRecord>, String> {
        let rows = match sqlx::query(
            r#"
            SELECT id, hash_version, sha256, phash, dhash, case_id, category
            FROM moderation.scam_image_hashes
            WHERE active = true AND hash_version = $1
            ORDER BY id ASC
            "#,
        )
        .bind(hash_version)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, hash_version, "Moderation: Scam-Bild-Hashes konnten nicht geladen werden");
                return Err(err.to_string());
            }
        };

        Ok(rows
            .into_iter()
            .filter_map(|row| {
                Some(ScamImageHashRecord {
                    id: row_get::<i64>(&row, "id")?,
                    hash_version: row_get::<i16>(&row, "hash_version")?,
                    sha256: row_get::<String>(&row, "sha256")?,
                    phash: row_get::<i64>(&row, "phash")? as u64,
                    dhash: row_get::<i64>(&row, "dhash")? as u64,
                    case_id: row_get::<String>(&row, "case_id")?,
                    category: row_get::<String>(&row, "category")?,
                })
            })
            .collect())
    }

    pub async fn insert_scam_image_hashes(&self, entries: &[NewScamImageHash]) -> usize {
        let mut inserted = 0usize;
        for entry in entries {
            let result = sqlx::query(
                r#"
                INSERT INTO moderation.scam_image_hashes(
                    hash_version, sha256, phash, dhash, case_id, category, source, active, revoked_at, created_at
                )
                VALUES($1, $2, $3, $4, $5, $6, $7, true, NULL, now())
                ON CONFLICT (hash_version, sha256) DO UPDATE
                SET phash = EXCLUDED.phash,
                    dhash = EXCLUDED.dhash,
                    case_id = EXCLUDED.case_id,
                    category = EXCLUDED.category,
                    source = EXCLUDED.source,
                    active = true,
                    revoked_at = NULL
                WHERE moderation.scam_image_hashes.active = false
                "#,
            )
            .bind(entry.hash_version)
            .bind(&entry.sha256)
            .bind(entry.phash as i64)
            .bind(entry.dhash as i64)
            .bind(&entry.case_id)
            .bind(&entry.category)
            .bind(&entry.source)
            .execute(&self.pool)
            .await;

            match result {
                Ok(done) => {
                    if done.rows_affected() > 0 {
                        inserted += 1;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        case_id = %entry.case_id,
                        sha256 = %entry.sha256,
                        "Moderation: Scam-Bild-Hash konnte nicht gespeichert werden"
                    );
                }
            }
        }
        inserted
    }

    pub async fn record_scam_image_hash_hit(&self, hash_id: i64) {
        if let Err(err) = sqlx::query(
            r#"
            UPDATE moderation.scam_image_hashes
            SET hit_count = hit_count + 1,
                last_matched_at = now()
            WHERE id = $1
            "#,
        )
        .bind(hash_id)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%err, hash_id, "Moderation: Scam-Bild-Hash-Treffer konnte nicht gezählt werden");
        }
    }

    pub async fn revoke_scam_image_hashes_for_case(
        &self,
        case_id: &str,
        matched_hash_id: Option<i64>,
    ) -> Result<usize, String> {
        match sqlx::query(
            r#"
            UPDATE moderation.scam_image_hashes
            SET active = false,
                revoked_at = now()
            WHERE active = true
              AND (case_id = $1 OR ($2::bigint IS NOT NULL AND id = $2))
            "#,
        )
        .bind(case_id)
        .bind(matched_hash_id)
        .execute(&self.pool)
        .await
        {
            Ok(done) => Ok(usize::try_from(done.rows_affected()).unwrap_or(0)),
            Err(err) => {
                tracing::warn!(%err, case_id, ?matched_hash_id, "Moderation: Scam-Bild-Hashes konnten nicht widerrufen werden");
                Err(err.to_string())
            }
        }
    }

    /// Hit zählen → (Anzahl im 120-min-Fenster, Previews ältester→neuester).
    pub async fn insert_ragebait_hit(
        &self,
        guild_id: u64,
        user_id: u64,
        message_id: u64,
        channel_id: u64,
        content: &str,
    ) -> (i64, Vec<String>) {
        let Some(guild_id) = discord_id_to_i64(guild_id, "guild_id") else {
            return (0, Vec::new());
        };
        let Some(user_id) = discord_id_to_i64(user_id, "user_id") else {
            return (0, Vec::new());
        };
        let Some(message_id) = discord_id_to_i64(message_id, "message_id") else {
            return (0, Vec::new());
        };
        let Some(channel_id) = discord_id_to_i64(channel_id, "channel_id") else {
            return (0, Vec::new());
        };
        let Ok(window_minutes) = i32::try_from(super::RAGEBAIT_WINDOW_MINUTES) else {
            tracing::warn!("Moderation: Ragebait-Fenster passt nicht in INTEGER");
            return (0, Vec::new());
        };
        let preview: String = content.chars().take(180).collect();

        let result: Result<(i64, Vec<String>), sqlx::Error> = async {
            let mut tx = self.pool.begin().await?;
            lock_ragebait_hit_ids(&mut tx).await?;
            let hit_id = next_ragebait_hit_id(&mut tx).await?;

            sqlx::query!(
                r#"
                INSERT INTO moderation.ai_moderation_ragebait_hits(
                    id, guild_id, user_id, message_id, channel_id, content_preview, created_at
                )
                VALUES($1, $2, $3, $4, $5, $6, now())
                "#,
                hit_id,
                guild_id,
                user_id,
                message_id,
                channel_id,
                preview,
            )
            .execute(&mut *tx)
            .await?;

            let rows = sqlx::query!(
                r#"
                SELECT content_preview
                FROM moderation.ai_moderation_ragebait_hits
                WHERE user_id = $1
                  AND guild_id = $2
                  AND created_at > now() - make_interval(mins => $3::int)
                ORDER BY created_at ASC, id ASC
                "#,
                user_id,
                guild_id,
                window_minutes,
            )
            .fetch_all(&mut *tx)
            .await?;

            let previews = rows
                .into_iter()
                .map(|row| row.content_preview.unwrap_or_default())
                .collect::<Vec<_>>();
            let count = i64::try_from(previews.len()).unwrap_or(0);
            tx.commit().await?;
            Ok((count, previews))
        }
        .await;

        match result {
            Ok(result) => result,
            Err(err) => {
                tracing::warn!(%err, "Moderation: Ragebait-Hit konnte nicht persistiert werden");
                (0, Vec::new())
            }
        }
    }
}

async fn lock_ragebait_hit_ids(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        SELECT 1 AS "locked!"
        FROM pg_advisory_xact_lock($1)
        "#,
        RAGEBAIT_HITS_ID_LOCK_KEY,
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

async fn next_ragebait_hit_id(tx: &mut Transaction<'_, Postgres>) -> Result<i64, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        SELECT (COALESCE(MAX(id), 0) + 1)::int8 AS "next_id!"
        FROM moderation.ai_moderation_ragebait_hits
        "#
    )
    .fetch_one(&mut **tx)
    .await?;
    Ok(row.next_id)
}

fn ensure_row_updated(rows_affected: u64, case_id: &str, op: &'static str) -> Result<(), String> {
    if rows_affected == 0 {
        tracing::warn!(
            case_id,
            op,
            "Moderation: Case-Zeile beim Update nicht gefunden"
        );
        return Err(format!("Moderation case {case_id} not found during {op}"));
    }
    Ok(())
}

fn decode_case_facts(
    action: &str,
    messages_raw: Option<String>,
    ban_raw: Option<String>,
    timeout_raw: Option<String>,
) -> Option<Option<CaseFacts>> {
    if messages_raw.is_none() && ban_raw.is_none() && timeout_raw.is_none() {
        return Some(None);
    }
    let fallback = CaseFacts::from_legacy_action(action);
    let messages = match messages_raw {
        Some(raw) => FactState::parse(&raw)?,
        None => fallback.messages,
    };
    let ban = match ban_raw {
        Some(raw) => FactState::parse(&raw)?,
        None => fallback.ban,
    };
    let timeout = match timeout_raw {
        Some(raw) => FactState::parse(&raw)?,
        None => fallback.timeout,
    };
    Some(Some(CaseFacts::new(messages, ban, timeout)))
}

fn discord_id_to_i64(value: u64, field: &'static str) -> Option<i64> {
    match i64::try_from(value) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(%err, field, value, "Discord-ID passt nicht in PostgreSQL BIGINT");
            None
        }
    }
}

fn db_id_to_u64(value: i64, field: &'static str) -> Option<u64> {
    match u64::try_from(value) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(%err, field, value, "PostgreSQL BIGINT ist keine gueltige Discord-ID");
            None
        }
    }
}

fn db_nonnegative_u64(value: i64, field: &'static str) -> Option<u64> {
    match u64::try_from(value) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(%err, field, value, "Moderation: Negativer DB-Zaehler");
            None
        }
    }
}

fn jsonb_text_or_string(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .map(|value| value.to_string())
        .unwrap_or_else(|_| serde_json::Value::String(raw.to_string()).to_string())
}

fn row_get<T>(row: &PgRow, field: &'static str) -> Option<T>
where
    for<'r> T: Decode<'r, Postgres> + Type<Postgres>,
{
    match row.try_get(field) {
        Ok(value) => Some(value),
        Err(err) => {
            tracing::warn!(%err, field, "Moderation: Case-Feld konnte nicht gelesen werden");
            None
        }
    }
}

fn timeout_minutes_from_ai_raw(raw: Option<&str>) -> Option<i64> {
    let value = serde_json::from_str::<serde_json::Value>(raw?).ok()?;
    value
        .pointer("/policy/timeout_minutes")
        .and_then(json_i64)
        .filter(|minutes| *minutes > 0)
}

fn json_i64(value: &serde_json::Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse::<i64>().ok()))
}

fn json_u64(value: &serde_json::Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse::<u64>().ok()))
}

pub(crate) fn matched_hash_id_from_ai_raw(raw: Option<&str>) -> Option<i64> {
    let value = serde_json::from_str::<serde_json::Value>(raw?).ok()?;
    if let Some(id) = value.pointer("/hash_match/hash_id").and_then(json_i64) {
        return Some(id);
    }
    value
        .pointer("/verification/raw")
        .and_then(|v| v.as_str())
        .and_then(|inner| serde_json::from_str::<serde_json::Value>(inner).ok())
        .and_then(|inner| inner.get("hash_id").and_then(json_i64))
}

pub(crate) fn wave_messages_from_ai_raw(
    raw: Option<&str>,
    fallback_channel_id: u64,
    fallback_message_id: u64,
) -> Vec<(u64, u64)> {
    let mut targets = Vec::new();
    if let Some(value) = raw.and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok()) {
        if let Some(messages) = value
            .pointer("/behavior/messages")
            .and_then(|v| v.as_array())
        {
            for item in messages {
                if let (Some(ch), Some(msg)) = (
                    item.get("channel_id").and_then(json_u64),
                    item.get("message_id").and_then(json_u64),
                ) {
                    if !targets.iter().any(|(_, existing)| *existing == msg) {
                        targets.push((ch, msg));
                    }
                }
            }
        }
        if targets.is_empty() {
            let channels = value
                .pointer("/behavior/evidence/channel_ids")
                .and_then(|v| v.as_array());
            let messages = value
                .pointer("/behavior/evidence/message_ids")
                .and_then(|v| v.as_array());
            if let (Some(channels), Some(messages)) = (channels, messages) {
                if channels.len() == 1 {
                    if let Some(single_channel) = json_u64(&channels[0]) {
                        for msg_val in messages {
                            if let Some(msg) = json_u64(msg_val) {
                                if !targets.iter().any(|(_, existing)| *existing == msg) {
                                    targets.push((single_channel, msg));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if !targets
        .iter()
        .any(|(_, existing)| *existing == fallback_message_id)
    {
        targets.push((fallback_channel_id, fallback_message_id));
    }
    targets
}

pub(crate) fn image_urls_from_case_json(
    ai_raw: Option<&str>,
    attachments_raw: Option<&str>,
) -> Vec<String> {
    let mut urls = Vec::new();
    let mut push_unique = |url: &str| {
        if url.trim().is_empty() {
            return;
        }
        let key = crate::behavior_detector::attachment_key(url);
        if !urls
            .iter()
            .any(|seen: &String| crate::behavior_detector::attachment_key(seen) == key)
        {
            urls.push(url.to_string());
        }
    };
    if let Some(value) =
        ai_raw.and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
    {
        if let Some(list) = value
            .pointer("/behavior/evidence/image_urls")
            .and_then(|v| v.as_array())
        {
            for item in list {
                if let Some(url) = item.as_str() {
                    push_unique(url);
                }
            }
        }
    }
    if let Some(attachments) =
        attachments_raw.and_then(|text| serde_json::from_str::<Vec<CaseAttachment>>(text).ok())
    {
        for attachment in attachments {
            if attachment.content_type.starts_with("image/")
                || attachment.filename.ends_with(".png")
                || attachment.filename.ends_with(".jpg")
                || attachment.filename.ends_with(".jpeg")
                || attachment.filename.ends_with(".webp")
                || attachment.filename.ends_with(".gif")
            {
                push_unique(&attachment.url);
            }
        }
    }
    urls
}

#[cfg(all(test, feature = "testing"))]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn store() -> Result<(dl_central_db::TestDb, ModerationStore), Box<dyn std::error::Error>>
    {
        let db = dl_central_db::testing::test_pool().await?;
        let store = ModerationStore {
            pool: db.pool().clone(),
        };
        store.ensure_schema().await?;
        Ok((db, store))
    }

    fn draft() -> CaseDraft {
        CaseDraft {
            guild_id: 1,
            channel_id: 2,
            message_id: 3,
            user_id: 100,
            user_tag: "Anna".into(),
            content: "böse nachricht".into(),
            category: "scam".into(),
            confidence: 0.95,
            reason: "Scam".into(),
            action: "proposed".into(),
            source: "content".into(),
            trigger_type: Some("content".into()),
            attachments: vec![CaseAttachment {
                url: "https://cdn.example/image.png".into(),
                content_type: "image/png".into(),
                filename: "image.png".into(),
            }],
            ai_raw_json: "{\"response_text\":\"raw\"}".into(),
            timeout_minutes: None,
            escalated_with_context: true,
            facts: CaseFacts::default(),
        }
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn case_lifecycle() -> TestResult {
        let (db, store) = store().await?;
        let case_id = store.insert_case(draft()).await.expect("case insert");
        store
            .set_review_message(&case_id, 999)
            .await
            .expect("review msg");
        store
            .update_case_state(
                &case_id,
                "auto_delete_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
            )
            .await
            .expect("update state");
        store
            .resolve_case_with_facts(
                &case_id,
                "accepted",
                777,
                CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
            )
            .await
            .expect("resolve");
        assert!(store.set_review_message("missing-case", 999).await.is_err());
        assert!(store.set_log_message("missing-case", 999).await.is_err());
        assert!(store
            .update_case_state("missing-case", "denied", CaseFacts::default())
            .await
            .is_err());
        assert!(store
            .update_case_facts("missing-case", CaseFacts::default())
            .await
            .is_err());
        assert!(store
            .resolve_case_with_facts("missing-case", "accepted", 777, CaseFacts::default())
            .await
            .is_err());
        assert!(store
            .resolve_case_denied_with_facts(
                "missing-case",
                "denied",
                777,
                "x",
                CaseFacts::default()
            )
            .await
            .is_err());

        let row = sqlx::query!(
            r#"
            SELECT action, mod_id, mod_review_message_id
            FROM moderation.ai_moderation_cases
            WHERE case_id = $1
            "#,
            &case_id,
        )
        .fetch_one(db.pool())
        .await?;
        assert_eq!(row.action.as_deref(), Some("accepted"));
        assert_eq!(row.mod_id, Some(777));
        assert_eq!(row.mod_review_message_id, Some(999));

        let row = sqlx::query!(
            r#"
            SELECT
                attachments::text AS "attachments!",
                ai_raw::text AS "raw!",
                escalated_with_context
            FROM moderation.ai_moderation_cases
            WHERE message_id = $1
            "#,
            3_i64,
        )
        .fetch_one(db.pool())
        .await?;
        assert!(row.attachments.contains("https://cdn.example/image.png"));
        assert_eq!(row.raw, r#"{"response_text": "raw"}"#);
        assert_eq!(row.escalated_with_context, Some(true));

        let duplicate = sqlx::query!(
            r#"
            INSERT INTO moderation.ai_moderation_cases
                (case_id, guild_id, channel_id, message_id, user_id, created_at)
            VALUES ($1, $2, $3, $4, $5, now())
            "#,
            &case_id,
            1_i64,
            2_i64,
            3_i64,
            100_i64,
        )
        .execute(db.pool())
        .await
        .expect_err("case_id primary key must reject duplicates");
        let code = duplicate.as_database_error().and_then(|err| err.code());
        assert_eq!(code.as_deref(), Some("23505"));

        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn fetch_und_deny_mit_grund() -> TestResult {
        let (db, store) = store().await?;
        let mut draft = draft();
        draft.content = "x".into();
        draft.attachments = Vec::new();
        draft.ai_raw_json = "{}".into();
        draft.escalated_with_context = false;

        let case_id = store.insert_case(draft).await.expect("case insert");
        let case = store
            .fetch_case(&case_id)
            .await
            .expect("fetch ok")
            .expect("case");
        assert_eq!(case.action, "proposed");
        assert_eq!(
            (case.channel_id, case.message_id, case.user_id),
            (2, 3, 100)
        );

        store
            .resolve_case_denied_with_facts(
                &case_id,
                "denied",
                777,
                "kein Verstoss",
                CaseFacts::default(),
            )
            .await
            .expect("resolve denied");
        let denied = store
            .fetch_case(&case_id)
            .await
            .expect("fetch ok")
            .expect("case");
        assert_eq!(denied.action, "denied");

        let row = sqlx::query!(
            r#"
            SELECT mod_deny_reason
            FROM moderation.ai_moderation_cases
            WHERE case_id = $1
            "#,
            &case_id,
        )
        .fetch_one(db.pool())
        .await?;
        assert_eq!(row.mod_deny_reason.as_deref(), Some("kein Verstoss"));

        assert!(store
            .fetch_case("gibtsnicht")
            .await
            .expect("fetch ok")
            .is_none());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn legacy_null_fact_rows_derive_facts_for_every_production_action() -> TestResult {
        let (db, store) = store().await?;
        let production_actions = [
            (
                "ignored",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "proposed",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "ragebait_escalated",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "denied",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "auto_timeout",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
            ),
            (
                "auto_delete",
                CaseFacts::new(FactState::Done, FactState::None, FactState::None),
            ),
            (
                "auto_deleted",
                CaseFacts::new(FactState::Done, FactState::None, FactState::None),
            ),
            (
                "auto_ban",
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
            ),
            (
                "accepted",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Done),
            ),
            (
                "banned",
                CaseFacts::new(FactState::Done, FactState::Done, FactState::None),
            ),
            (
                "timeout_reversed",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Lifted),
            ),
            (
                "unbanned",
                CaseFacts::new(FactState::Done, FactState::Lifted, FactState::None),
            ),
            (
                "auto_ban_failed",
                CaseFacts::new(FactState::Uncertain, FactState::Uncertain, FactState::None),
            ),
            (
                "auto_timeout_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::Uncertain),
            ),
            (
                "auto_delete_failed",
                CaseFacts::new(FactState::Uncertain, FactState::None, FactState::None),
            ),
            (
                "auto_execute",
                CaseFacts::new(
                    FactState::Uncertain,
                    FactState::Uncertain,
                    FactState::Uncertain,
                ),
            ),
            (
                "auto_execute_shadow",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "decision_unresolved",
                CaseFacts::new(FactState::None, FactState::None, FactState::None),
            ),
            (
                "untimeout_pending_hash_revoke",
                CaseFacts::new(FactState::Done, FactState::None, FactState::Lifted),
            ),
            (
                "unban_pending_hash_revoke",
                CaseFacts::new(FactState::Done, FactState::Lifted, FactState::None),
            ),
        ];

        for (index, (action, expected)) in production_actions.iter().enumerate() {
            let case_id = format!("legacy-{index}-{action}");
            sqlx::query(
                r#"
                INSERT INTO moderation.ai_moderation_cases(
                    case_id, guild_id, channel_id, message_id, user_id, action, created_at
                )
                VALUES ($1, 1, 2, $2, 100, $3, now())
                "#,
            )
            .bind(&case_id)
            .bind(50_000_i64 + index as i64)
            .bind(*action)
            .execute(db.pool())
            .await?;

            let loaded = store
                .fetch_case(&case_id)
                .await
                .expect("fetch ok")
                .expect("legacy case exists");
            assert_eq!(
                loaded.facts, None,
                "legacy row {action} must have NULL facts"
            );
            assert_eq!(
                loaded.effective_facts(),
                *expected,
                "legacy row {action} derived facts mismatch"
            );
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn ragebait_fenster_zaehlt() -> TestResult {
        let (db, store) = store().await?;
        for i in 0..4 {
            let (count, previews) = store
                .insert_ragebait_hit(1, 100, 1000 + i, 2, &format!("bait {i}"))
                .await;
            assert_eq!(count, i as i64 + 1);
            assert_eq!(previews.len() as i64, count);
        }

        let row = sqlx::query!(
            r#"
            SELECT
                COUNT(*) AS "count!",
                COUNT(DISTINCT id) AS "distinct_count!"
            FROM moderation.ai_moderation_ragebait_hits
            WHERE guild_id = $1 AND user_id = $2
            "#,
            1_i64,
            100_i64,
        )
        .fetch_one(db.pool())
        .await?;
        assert_eq!(row.count, 4);
        assert_eq!(row.distinct_count, 4);

        // anderer User zählt eigenes Fenster
        let (count, _) = store.insert_ragebait_hit(1, 200, 2000, 2, "x").await;
        assert_eq!(count, 1);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn ragebait_fenster_ist_guild_spezifisch() -> TestResult {
        let (_db, store) = store().await?;
        for i in 0..3 {
            let (count, _) = store
                .insert_ragebait_hit(1, 100, 3000 + i, 2, &format!("g1 bait {i}"))
                .await;
            assert_eq!(count, i as i64 + 1);
        }

        let (count, previews) = store.insert_ragebait_hit(2, 100, 4000, 3, "g2 bait").await;
        assert_eq!(count, 1);
        assert_eq!(previews, vec!["g2 bait".to_string()]);
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires CENTRAL_TEST_DSN or DEADLOCK_CENTRAL_DSN"]
    async fn ragebait_fenster_zaehlt_fensterrand_strikt_nicht_mit() -> TestResult {
        let (db, store) = store().await?;
        let window_minutes = i32::try_from(crate::RAGEBAIT_WINDOW_MINUTES)?;

        sqlx::query!(
            r#"
            INSERT INTO moderation.ai_moderation_ragebait_hits(
                id, guild_id, user_id, message_id, channel_id, content_preview, created_at
            )
            VALUES
                ($1, $2, $3, $4, $5, $6, now() - make_interval(mins => $7::int)),
                ($8, $2, $3, $9, $5, $10, now() - make_interval(mins => $7::int) + interval '1 second')
            "#,
            1_i64,
            1_i64,
            100_i64,
            4998_i64,
            2_i64,
            "genau rand",
            window_minutes,
            2_i64,
            4999_i64,
            "knapp drin",
        )
        .execute(db.pool())
        .await?;

        let (count, previews) = store.insert_ragebait_hit(1, 100, 5000, 2, "neu").await;
        assert_eq!(count, 2);
        assert_eq!(previews, vec!["knapp drin".to_string(), "neu".to_string()]);
        Ok(())
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn legacy_multichannel_evidence_never_zips_sorted_channels_with_posting_order_messages() {
        let legacy_raw = serde_json::json!({
            "behavior": {
                "evidence": {
                    "channel_ids": [10, 20],
                    "message_ids": [2001, 1002]
                }
            }
        })
        .to_string();
        assert_eq!(
            wave_messages_from_ai_raw(Some(&legacy_raw), 10, 1002),
            vec![(10, 1002)]
        );
    }

    #[test]
    fn single_channel_legacy_evidence_preserves_all_messages_in_that_channel() {
        let legacy_raw = serde_json::json!({
            "behavior": {
                "evidence": {
                    "channel_ids": [10],
                    "message_ids": [1001, 1002]
                }
            }
        })
        .to_string();
        assert_eq!(
            wave_messages_from_ai_raw(Some(&legacy_raw), 10, 1002),
            vec![(10, 1001), (10, 1002)]
        );
    }

    #[test]
    fn matched_hash_id_is_extracted_from_verification_raw_json() {
        let raw = serde_json::json!({
            "verification": {
                "raw": "{\"hash_id\":42,\"reference_case_id\":\"case-1\"}"
            }
        })
        .to_string();
        assert_eq!(matched_hash_id_from_ai_raw(Some(&raw)), Some(42));
    }
}
