//! Leave-Survey — Port von `cogs/leave_survey.py`.
//!
//! Wer den Server verlässt (nicht gebannt, kein Opt-out, max. alle 30 Tage),
//! bekommt eine Exit-Umfrage per DM — mit Fragen je Nutzer-Typ:
//! **A** (< 2 Tage, nie im Voice, < 3 Nachrichten), **B** (≥ 14 Tage und
//! aktiv: ≥ 0,5 Sessions/Woche ODER ≥ 30 Nachrichten ODER > 1 h Voice),
//! sonst **C**. Grund-Auswahl (Select, custom_ids
//! `leave_survey:reason:{bucket}` — bestehende DMs überleben den Umstieg)
//! → Nachfrage-Modal → alles in `member_leave_surveys` (+ Web-Link mit
//! Einmal-Token für ausführliches Feedback).

use dl_discord::{FeatureKey, Scope};
use std::sync::Arc;

use dl_discord::interactions::{ModalField, ModalSpec};
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::{advisory_lock, i64_to_i32, u64_to_i64, CommunityDbResult};

pub const LOGS_CHANNEL_ID: u64 = 1374364800817303632;
pub const SURVEY_BASE_URL: &str = "https://deutsche-deadlock-community.de/survey";
pub const MIN_DAYS_BETWEEN_SURVEYS: i64 = 30;
pub const BUCKET_A_MAX_DAYS: i64 = 2;
pub const BUCKET_A_MAX_MESSAGES: i64 = 3;
pub const BUCKET_B_MIN_DAYS: i64 = 14;
pub const BUCKET_B_MIN_WEEKLY_SESSIONS: f64 = 0.5;
pub const BUCKET_B_MIN_MESSAGES: i64 = 30;
pub const BUCKET_B_MIN_VOICE_SECONDS: i64 = 3600;
const MEMBER_LEAVE_SURVEYS_ID_LOCK: i64 = 0x4451_0008_0010_0001;

pub fn reason_options(bucket: &str) -> &'static [(&'static str, &'static str)] {
    match bucket {
        "A" => &[
            (
                "Verifizierung/Onboarding hat nicht geklappt",
                "onboarding_failed",
            ),
            ("Server war unübersichtlich", "confusing"),
            ("Hab nicht gefunden wonach ich gesucht hab", "not_found"),
            ("War aus Versehen / falscher Server", "wrong_server"),
            ("Technisches Problem (Bot, Links, Channels)", "technical"),
            ("Anderer Grund", "other"),
        ],
        "B" => &[
            ("Stimmung/Community hat sich verändert", "mood_changed"),
            ("Konflikt oder Ärger mit jemandem", "conflict"),
            ("Zu wenig los / keine Mitspieler mehr", "inactive_server"),
            ("Spiele Deadlock kaum/nicht mehr", "stopped_playing"),
            ("Moderation / Regeln", "moderation"),
            ("Persönliche Gründe / keine Zeit", "personal"),
            ("Anderer Grund", "other"),
        ],
        _ => &[
            ("War nie richtig warm geworden", "never_warmed_up"),
            ("Zu wenig Aktivität / Mitspieler", "low_activity"),
            ("Spiele Deadlock nicht mehr", "stopped_playing"),
            ("Keine Zeit / Discord aufgeräumt", "no_time"),
            ("Hat mir nicht gefallen", "disliked"),
            ("Anderer Grund", "other"),
        ],
    }
}

pub fn follow_up_question(reason_code: &str) -> &'static str {
    match reason_code {
        "onboarding_failed" => "An welchem Schritt hing es genau?",
        "confusing" => "Was hast du gesucht und nicht gefunden?",
        "technical" => "Welcher Bot/Link/Channel und was ist passiert?",
        "conflict" => "Magst du sagen was vorgefallen ist? Bleibt vertraulich.",
        "mood_changed" => "Was hat sich verändert und seit wann fühlte es sich anders an?",
        "moderation" => "Welche Entscheidung oder Regel war das Problem?",
        "stopped_playing" => "Was müsste passieren damit du wieder Deadlock spielst?",
        "inactive_server" | "low_activity" => "Was hätte mehr los gemacht für dich?",
        "personal" | "no_time" => {
            "Alles gut - magst du trotzdem kurz sagen ob etwas am Server lag?"
        }
        "never_warmed_up" => "Was hätte dir geholfen anzukommen?",
        "not_found" => "Wonach hast du gesucht?",
        "wrong_server" => "Kein Problem - alles gut.",
        "disliked" => "Was genau hat dir nicht gefallen?",
        _ => "Erzähl gern in eigenen Worten.",
    }
}

pub fn bucket_description(bucket: &str, display_name: &str) -> String {
    match bucket {
        "A" => "Hey, du warst nur kurz bei uns - schade! Woran lag es?".to_string(),
        "B" => format!(
            "Hey {display_name}, du warst eine Weile aktiv dabei - schade dass du gegangen bist. Ehrliches Feedback hilft uns wirklich."
        ),
        _ => "Schade dass du gegangen bist. Magst du kurz sagen warum?".to_string(),
    }
}

pub fn truncate_label(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit - 3).collect();
    format!("{}...", cut.trim_end())
}

/// Bucket-Klassifikation (pure, wie `_classify`).
pub fn classify(
    days_on_server: i64,
    voice_sessions: i64,
    message_count: i64,
    avg_weekly_sessions: f64,
    voice_total_seconds: i64,
) -> &'static str {
    if days_on_server < BUCKET_A_MAX_DAYS
        && voice_sessions == 0
        && message_count < BUCKET_A_MAX_MESSAGES
    {
        return "A";
    }
    if days_on_server >= BUCKET_B_MIN_DAYS
        && (avg_weekly_sessions >= BUCKET_B_MIN_WEEKLY_SESSIONS
            || message_count >= BUCKET_B_MIN_MESSAGES
            || voice_total_seconds > BUCKET_B_MIN_VOICE_SECONDS)
    {
        return "B";
    }
    "C"
}

// ── Discord-Seite ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurveyDmDelivery {
    Sent,
    Blocked,
    Failed(String),
    Uncertain(String),
}

impl SurveyDmDelivery {
    fn status(&self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Blocked => "blocked",
            Self::Failed(_) => "failed",
            Self::Uncertain(_) => "uncertain",
        }
    }

    fn log_fragment(&self) -> String {
        match self {
            Self::Sent => "sent".to_string(),
            Self::Blocked => "blocked — erwartet, kein gemeinsamer Server mehr".to_string(),
            Self::Failed(err) => format!("failed — {}", short_log_error(err)),
            Self::Uncertain(err) => format!("uncertain — {}", short_log_error(err)),
        }
    }
}

fn short_log_error(err: &str) -> String {
    let cleaned = err.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return "unbekannter Fehler".to_string();
    }
    if cleaned.chars().count() <= 180 {
        return cleaned;
    }
    format!("{}…", cleaned.chars().take(179).collect::<String>())
}

#[async_trait::async_trait]
pub trait SurveyPort: Send + Sync {
    /// DM mit Embed + Bucket-Select → "sent" | "blocked" | "failed".
    async fn send_survey_dm(
        &self,
        user_id: u64,
        embed: Value,
        components: Value,
    ) -> SurveyDmDelivery;
    async fn post_log(&self, text: String) -> Result<(), String>;
    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String>;
}

pub struct LeaveSurvey {
    pub pool: PgPool,
    pub port: Arc<dyn SurveyPort>,
    pub guild_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MemberRemoveOutcome {
    LookupFailed,
    Skipped,
    Dispatched,
}

impl MemberRemoveOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::LookupFailed => "lookup_failed",
            Self::Skipped => "skipped",
            Self::Dispatched => "dispatched",
        }
    }
}

impl LeaveSurvey {
    pub fn new(
        pool: PgPool,
        port: Arc<dyn SurveyPort>,
        guild_name: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            port,
            guild_name: guild_name.into(),
        })
    }

    pub async fn on_member_remove(self: &Arc<Self>, guild_id: u64, user_id: u64) {
        let outcome = self.process_member_remove(guild_id, user_id).await;
        tracing::debug!(
            guild_id,
            user_id,
            outcome = outcome.as_str(),
            "Leave-Survey: Member-Remove abgeschlossen"
        );
    }

    async fn process_member_remove(
        self: &Arc<Self>,
        guild_id: u64,
        user_id: u64,
    ) -> MemberRemoveOutcome {
        let (Ok(guild_id_i64), Ok(user_id_i64)) = (
            u64_to_i64(guild_id, "guild_id"),
            u64_to_i64(user_id, "user_id"),
        ) else {
            return MemberRemoveOutcome::Skipped;
        };
        let opted_out = match crate::privacy::read_opted_out(&self.pool, user_id_i64).await {
            Ok(opted_out) => opted_out,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Leave-Survey: Datenschutz-Prüfung fehlgeschlagen, kein Versand");
                return MemberRemoveOutcome::LookupFailed;
            }
        };
        if opted_out {
            return MemberRemoveOutcome::Skipped;
        }
        let recent_ban = match sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1
                  FROM activity.member_events
                 WHERE user_id = $1
                   AND guild_id = $2
                   AND event_type = 'ban'
                   AND occurred_at >= now() - INTERVAL '15 seconds'
            ) AS "exists!"
            "#,
            user_id_i64,
            guild_id_i64,
        )
        .fetch_one(&self.pool)
        .await
        {
            Ok(exists) => exists,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Leave-Survey: Bann-Prüfung fehlgeschlagen, kein Versand");
                return MemberRemoveOutcome::LookupFailed;
            }
        };
        let min_created = chrono::Utc::now() - chrono::Duration::days(MIN_DAYS_BETWEEN_SURVEYS);
        let recent_survey = match sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1
                  FROM activity.member_leave_surveys
                 WHERE user_id = $1
                   AND created_at >= $2
            ) AS "exists!"
            "#,
            user_id_i64,
            min_created,
        )
        .fetch_one(&self.pool)
        .await
        {
            Ok(exists) => exists,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Leave-Survey: Sperrprüfung fehlgeschlagen, kein Versand");
                return MemberRemoveOutcome::LookupFailed;
            }
        };
        if recent_ban || recent_survey {
            return MemberRemoveOutcome::Skipped;
        }

        let (days, bucket) = match self.classify_user(guild_id, user_id).await {
            Ok(classified) => classified,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Leave-Survey: Einstufung fehlgeschlagen, kein Versand");
                return MemberRemoveOutcome::LookupFailed;
            }
        };
        let token = {
            // urlsafe base64 ohne Padding aus 16 Zufallsbytes (wie token_urlsafe(16))
            use base64::Engine;
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>())
        };
        let display = self
            .port
            .display_name(guild_id, user_id)
            .await
            .unwrap_or_else(|| format!("User {user_id}"));

        let survey_id = match self
            .insert_survey(
                user_id_i64,
                guild_id_i64,
                display.clone(),
                bucket.to_string(),
                days,
                token.clone(),
            )
            .await
        {
            Ok(Some(survey_id)) => survey_id,
            Ok(None) => {
                tracing::warn!(
                    guild_id,
                    user_id,
                    "Leave-Survey: Doppelter Survey-Token, kein Versand"
                );
                return MemberRemoveOutcome::Skipped;
            }
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Leave-Survey: Survey konnte nicht gespeichert werden, kein Versand");
                return MemberRemoveOutcome::LookupFailed;
            }
        };

        let description = bucket_description(bucket, &display);
        let survey_url = format!("{SURVEY_BASE_URL}?t={token}");
        let embed = json!({
            "title": format!("Feedback zu {}", self.guild_name),
            "description": format!(
                "{description}\n\nBitte wähle unten den passendsten Grund aus.\n\n\
        Wenn du ausführlicher Feedback geben magst (auch mit Bildern): {survey_url}"
            ),
            "color": 0x5865F2,
        });
        let options: Vec<Value> = reason_options(bucket)
            .iter()
            .map(|(label, code)| json!({ "label": truncate_label(label, 45), "value": code }))
            .collect();
        let components = json!([{ "type": 1, "components": [{
            "type": 3, "custom_id": format!("leave_survey:reason:{bucket}"),
            "placeholder": "Grund auswählen …",
            "options": options, "min_values": 1, "max_values": 1,
        }]}]);

        let delivery = self.port.send_survey_dm(user_id, embed, components).await;
        let status = delivery.status();
        if let Err(err) = sqlx::query!(
            r#"
            UPDATE activity.member_leave_surveys
               SET dm_status = $1
             WHERE id = $2
            "#,
            status,
            survey_id,
        )
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%err, survey_id, status, "Leave-Survey: DM-Status konnte nicht gespeichert werden");
        }
        let dm_log = delivery.log_fragment();
        if let Err(err) = self
            .port
            .post_log(format!(
                "👋 Leave-Survey für <@{user_id}> (Bucket {bucket}, {days} Tage, DM: {dm_log})"
            ))
            .await
        {
            tracing::warn!(%err, survey_id, user_id, "Leave-Survey: Log konnte nicht gesendet werden");
        }
        MemberRemoveOutcome::Dispatched
    }

    async fn insert_survey(
        &self,
        user_id: i64,
        guild_id: i64,
        display_name: String,
        user_bucket: String,
        days_on_server: i64,
        survey_token: String,
    ) -> CommunityDbResult<Option<i64>> {
        let days_on_server = i64_to_i32(days_on_server, "days_on_server")?;
        let mut tx = self.pool.begin().await?;
        advisory_lock(&mut tx, MEMBER_LEAVE_SURVEYS_ID_LOCK).await?;
        let duplicate = sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM activity.member_leave_surveys WHERE survey_token = $1
            ) AS "exists!"
            "#,
            survey_token,
        )
        .fetch_one(&mut *tx)
        .await?;
        if duplicate {
            return Ok(None);
        }
        let next_id = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(MAX(id), 0) + 1 AS "next_id!: i64"
              FROM activity.member_leave_surveys
            "#
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            r#"
            INSERT INTO activity.member_leave_surveys(
                id, user_id, guild_id, left_at, display_name, user_bucket,
                days_on_server, survey_token, dm_status, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'uncertain', $4)
            "#,
        )
        .bind(next_id)
        .bind(user_id)
        .bind(guild_id)
        .bind(chrono::Utc::now())
        .bind(display_name)
        .bind(user_bucket)
        .bind(days_on_server)
        .bind(survey_token)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Some(next_id))
    }

    async fn classify_user(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> CommunityDbResult<(i64, &'static str)> {
        let guild_id = u64_to_i64(guild_id, "guild_id")?;
        let user_id = u64_to_i64(user_id, "user_id")?;
        let join_at = sqlx::query_scalar!(
            r#"
            SELECT MIN(occurred_at) AS "join_at?"
              FROM activity.member_events
             WHERE user_id = $1 AND guild_id = $2 AND event_type = 'join'
            "#,
            user_id,
            guild_id,
        )
        .fetch_one(&self.pool)
        .await?;
        let voice_sessions = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.voice_session_log
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_one(&self.pool)
        .await?;
        let message_count = sqlx::query_scalar!(
            r#"
            SELECT message_count
              FROM activity.message_activity
             WHERE user_id = $1 AND guild_id = $2
            "#,
            user_id,
            guild_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .flatten()
        .unwrap_or(0);
        let avg_weekly = sqlx::query_scalar!(
            r#"
            SELECT avg_weekly_sessions
              FROM activity.user_retention_tracking
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .flatten()
        .unwrap_or(0.0);
        let voice_seconds = sqlx::query_scalar!(
            r#"
            SELECT total_seconds
              FROM voice.voice_stats
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(0);
        let days = join_at
            .map(|dt| ((chrono::Utc::now().timestamp() - dt.timestamp()) / 86400).max(0))
            .unwrap_or(0);
        Ok((
            days,
            classify(
                days,
                voice_sessions,
                message_count,
                avg_weekly,
                voice_seconds,
            ),
        ))
    }
}

// ── Interaction-Handler ────────────────────────────────────────────────────

struct SurveyHandler {
    survey: Arc<LeaveSurvey>,
}

#[async_trait::async_trait]
impl InteractionHandler for SurveyHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        // Grund gewählt → reason persistieren + Nachfrage-Modal
        if interaction.custom_id.starts_with("leave_survey:reason:") {
            let Some(reason_code) = interaction.values.first().cloned() else {
                return BridgeReply::ephemeral_text("Keine Auswahl.");
            };
            let Ok(user_id) = u64_to_i64(interaction.user_id, "interaction.user_id") else {
                return BridgeReply::ephemeral_text(
                    "Diese Discord-ID kann nicht verarbeitet werden.",
                );
            };
            let survey_id = match sqlx::query_scalar!(
                r#"
                SELECT id
                  FROM activity.member_leave_surveys
                 WHERE user_id = $1 AND responded_at IS NULL
                 ORDER BY id DESC
                 LIMIT 1
                "#,
                user_id,
            )
            .fetch_optional(&self.survey.pool)
            .await
            {
                Ok(Some(id)) => id,
                Ok(None) => {
                    return BridgeReply::ephemeral_text(
                        "Zu dieser Auswahl wurde kein offener Survey gefunden.",
                    );
                }
                Err(err) => {
                    tracing::warn!(%err, user_id, "Leave-Survey: Offener Survey konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                        "Deine Auswahl konnte gerade nicht geladen werden. Bitte versuch es gleich noch einmal.",
                    );
                }
            };
            let reason_updated = match sqlx::query!(
                r#"
                UPDATE activity.member_leave_surveys
                   SET reason_code = $1
                 WHERE id = $2 AND user_id = $3
                "#,
                &reason_code,
                survey_id,
                user_id,
            )
            .execute(&self.survey.pool)
            .await
            {
                Ok(done) => done.rows_affected(),
                Err(err) => {
                    tracing::warn!(%err, survey_id, user_id, "Leave-Survey: Grund konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "Deine Auswahl konnte gerade nicht gespeichert werden. Bitte versuch es gleich noch einmal.",
                    );
                }
            };
            if reason_updated == 0 {
                tracing::warn!(
                    survey_id,
                    user_id,
                    "Leave-Survey: Survey-Eintrag vor Grund-Speicherung nicht mehr vorhanden"
                );
                return BridgeReply::ephemeral_text(
                    "Zu dieser Auswahl wurde kein offener Survey gefunden.",
                );
            }
            let question = follow_up_question(&reason_code);
            return BridgeReply {
                modal: Some(ModalSpec {
                    custom_id: format!("leave_survey:modal:{survey_id}:{reason_code}"),
                    title: "Kurzes Feedback".to_string(),
                    fields: vec![
                        ModalField {
                            custom_id: "follow_up".to_string(),
                            label: truncate_label(question, 45),
                            placeholder: String::new(),
                            value: None,
                            required: false,
                            min_length: 0,
                            max_length: 1000,
                            paragraph: true,
                        },
                        ModalField {
                            custom_id: "extra".to_string(),
                            label: "Möchtest du noch etwas loswerden?".to_string(),
                            placeholder: String::new(),
                            value: None,
                            required: false,
                            min_length: 0,
                            max_length: 1000,
                            paragraph: true,
                        },
                    ],
                }),
                ..BridgeReply::default()
            };
        }

        // Modal-Submit: leave_survey:modal:{id}:{reason}
        let parts: Vec<&str> = interaction.custom_id.split(':').collect();
        let survey_id: i64 = parts.get(2).and_then(|raw| raw.parse().ok()).unwrap_or(0);
        let reason_code = parts.get(3).copied().unwrap_or("other").to_string();
        let question = follow_up_question(&reason_code).to_string();
        let get_field = |key: &str| {
            interaction
                .options
                .get(key)
                .and_then(|v| v.as_str())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let follow_up = get_field("follow_up");
        let extra = get_field("extra");
        let Ok(user_id) = u64_to_i64(interaction.user_id, "interaction.user_id") else {
            return BridgeReply::ephemeral_text("Diese Discord-ID kann nicht verarbeitet werden.");
        };
        let updated_rows = match sqlx::query!(
            r#"
            UPDATE activity.member_leave_surveys
               SET follow_up_question = $1,
                   follow_up_text = $2,
                   extra_text = $3,
                   responded_at = $4
             WHERE id = $5 AND user_id = $6
            "#,
            question,
            follow_up,
            extra,
            chrono::Utc::now(),
            survey_id,
            user_id,
        )
        .execute(&self.survey.pool)
        .await
        {
            Ok(done) => done.rows_affected(),
            Err(err) => {
                tracing::warn!(%err, survey_id, user_id, "Leave-Survey: Antwort konnte nicht gespeichert werden");
                return BridgeReply::ephemeral_text(
                    "Dein Feedback konnte gerade nicht gespeichert werden. Bitte versuch es gleich noch einmal.",
                );
            }
        };
        let log_posted = match self
            .survey
            .port
            .post_log(format!(
                "📝 Leave-Survey-Antwort von <@{user_id}> (Survey {survey_id}, Grund {reason_code}):\n{}\n{}",
                get_field("follow_up").unwrap_or_else(|| "—".to_string()),
                get_field("extra").unwrap_or_else(|| "—".to_string()),
            ))
            .await
        {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(%err, survey_id, user_id, "Leave-Survey: Antwort-Log konnte nicht gesendet werden");
                false
            }
        };
        if updated_rows == 0 {
            tracing::warn!(
                survey_id,
                user_id,
                log_posted,
                "Leave-Survey: Survey-Eintrag für Modal-Antwort nicht gefunden"
            );
            return if log_posted {
                BridgeReply::ephemeral_text(
                    "Die zugehörige Umfrage war nicht mehr vorhanden, daher wurde deine Antwort nicht in der Datenbank gespeichert, aber ans Team weitergeleitet.",
                )
            } else {
                BridgeReply::ephemeral_text(
                    "Die zugehörige Umfrage war nicht mehr vorhanden. Deine Antwort konnte nicht gespeichert werden, und ich kann nicht bestätigen, dass sie beim Team angekommen ist.",
                )
            };
        }
        BridgeReply::ephemeral_text("Danke für dein ehrliches Feedback.")
    }
}

pub fn register(router: &mut InteractionRouter, survey: Arc<LeaveSurvey>) {
    let handler = Arc::new(SurveyHandler { survey });
    router.on_prefix(
        "leave_survey:reason:",
        Scope::Feature(FeatureKey::LeaveSurvey),
        handler.clone(),
    );
    router.on_prefix(
        "leave_survey:modal:",
        Scope::Feature(FeatureKey::LeaveSurvey),
        handler,
    );
}

/// Member-Remove-Subscriber.
pub fn spawn(
    survey: Arc<LeaveSurvey>,
    dispatcher: &dl_discord::Dispatcher,
) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_members(Scope::Feature(FeatureKey::LeaveSurvey));
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(dl_discord::MemberEvent::Remove {
                    guild_id, user_id, ..
                }) => {
                    survey.on_member_remove(guild_id, user_id).await;
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn klassifikation_wie_python() {
        // A: < 2 Tage, nie Voice, < 3 Nachrichten
        assert_eq!(classify(1, 0, 2, 0.0, 0), "A");
        assert_eq!(classify(1, 1, 2, 0.0, 0), "C"); // war im Voice → kein A
        assert_eq!(classify(1, 0, 5, 0.0, 0), "C"); // zu viele Nachrichten
                                                    // B: ≥ 14 Tage UND aktiv (eine der drei Bedingungen)
        assert_eq!(classify(20, 0, 0, 0.6, 0), "B");
        assert_eq!(classify(20, 0, 35, 0.0, 0), "B");
        assert_eq!(classify(20, 0, 0, 0.0, 4000), "B");
        assert_eq!(classify(20, 0, 0, 0.0, 0), "C"); // alt aber inaktiv
        assert_eq!(classify(5, 3, 50, 1.0, 9999), "C"); // aktiv aber zu kurz
    }

    #[test]
    fn texte_und_labels() {
        assert!(bucket_description("B", "Anna").contains("Hey Anna,"));
        assert!(!bucket_description("A", "Anna").contains("Anna"));
        assert_eq!(
            follow_up_question("inactive_server"),
            "Was hätte mehr los gemacht für dich?"
        );
        assert_eq!(
            follow_up_question("unbekannt"),
            "Erzähl gern in eigenen Worten."
        );
        assert_eq!(truncate_label("kurz", 45), "kurz");
        let long = "Dies ist eine sehr lange Beschriftung die gekuerzt werden muss";
        let cut = truncate_label(long, 45);
        assert!(cut.chars().count() <= 45);
        assert!(cut.ends_with("..."));
        assert_eq!(reason_options("A").len(), 6);
        assert_eq!(reason_options("B").len(), 7);
        assert_eq!(reason_options("C").len(), 6);
    }

    #[test]
    fn survey_dm_delivery_logtexte() {
        assert_eq!(SurveyDmDelivery::Sent.status(), "sent");
        assert_eq!(SurveyDmDelivery::Blocked.status(), "blocked");
        assert_eq!(
            SurveyDmDelivery::Failed("kaputt".to_string()).status(),
            "failed"
        );
        assert_eq!(
            SurveyDmDelivery::Blocked.log_fragment(),
            "blocked — erwartet, kein gemeinsamer Server mehr"
        );
        assert_eq!(
            SurveyDmDelivery::Failed("  Discord\nFehler  ".to_string()).log_fragment(),
            "failed — Discord Fehler"
        );
        assert_eq!(
            SurveyDmDelivery::Uncertain("HTTP 503".to_string()).status(),
            "uncertain"
        );
        assert_eq!(
            SurveyDmDelivery::Uncertain("  HTTP\n503  ".to_string()).log_fragment(),
            "uncertain — HTTP 503"
        );
    }
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;
    use dl_central_db::testing::test_pool;
    use std::sync::{Arc, Mutex};

    struct MockSurveyPort {
        dm_calls: std::sync::atomic::AtomicUsize,
        log_calls: std::sync::atomic::AtomicUsize,
        fail_log: std::sync::atomic::AtomicBool,
        delivery: Mutex<SurveyDmDelivery>,
        logs: Mutex<Vec<String>>,
    }

    impl MockSurveyPort {
        fn new() -> Self {
            Self {
                dm_calls: std::sync::atomic::AtomicUsize::new(0),
                log_calls: std::sync::atomic::AtomicUsize::new(0),
                fail_log: std::sync::atomic::AtomicBool::new(false),
                delivery: Mutex::new(SurveyDmDelivery::Sent),
                logs: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl SurveyPort for MockSurveyPort {
        async fn send_survey_dm(
            &self,
            _user_id: u64,
            _embed: Value,
            _components: Value,
        ) -> SurveyDmDelivery {
            self.dm_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.delivery.lock().expect("delivery lock").clone()
        }

        async fn post_log(&self, text: String) -> Result<(), String> {
            self.log_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.logs.lock().expect("logs lock").push(text);
            if self.fail_log.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("simulated log failure".to_string());
            }
            Ok(())
        }

        async fn display_name(&self, _guild_id: u64, _user_id: u64) -> Option<String> {
            Some("Tester".to_string())
        }
    }

    #[tokio::test]
    async fn insert_survey_blockiert_doppelten_survey_token() {
        let db = test_pool().await.expect("test_pool");
        let survey = LeaveSurvey::new(
            db.pool().clone(),
            Arc::new(MockSurveyPort::new()),
            "Test Guild",
        );

        let token = "leave-survey-dupe-token".to_string();
        let first = survey
            .insert_survey(
                7001,
                1,
                "Tester One".to_string(),
                "A".to_string(),
                1,
                token.clone(),
            )
            .await;
        let second = survey
            .insert_survey(
                7002,
                1,
                "Tester Two".to_string(),
                "B".to_string(),
                14,
                token.clone(),
            )
            .await;

        assert_eq!(first.expect("first insert"), Some(1));
        assert_eq!(second.expect("second insert"), None);
        let rows = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM activity.member_leave_surveys
             WHERE survey_token = $1
            "#,
            token,
        )
        .fetch_one(db.pool())
        .await
        .expect("survey token row count");
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn fehlgeschlagene_einstufung_sendet_keine_dm_und_speichert_keinen_survey() {
        let db = test_pool().await.expect("test_pool");
        sqlx::query("DROP TABLE voice.voice_stats")
            .execute(db.pool())
            .await
            .expect("drop voice_stats");
        let mock = Arc::new(MockSurveyPort::new());
        let survey = LeaveSurvey::new(db.pool().clone(), mock.clone(), "Test Guild");

        assert!(survey.classify_user(1, 7099).await.is_err());
        survey.on_member_remove(1, 7099).await;

        assert_eq!(mock.dm_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(mock.log_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let rows = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM activity.member_leave_surveys WHERE user_id = 7099",
        )
        .fetch_one(db.pool())
        .await
        .expect("survey count");
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn modal_ohne_passende_zeile_meldet_wahrheitsgemaess_mit_und_ohne_log() {
        let db = test_pool().await.expect("test_pool");
        let mock = Arc::new(MockSurveyPort::new());
        let survey = LeaveSurvey::new(db.pool().clone(), mock.clone(), "Test Guild");
        let handler = SurveyHandler { survey };

        let mut options = std::collections::HashMap::new();
        options.insert(
            "follow_up".to_string(),
            Value::String("Zu laut".to_string()),
        );
        let forwarded = handler
            .handle(BridgeInteraction {
                user_id: 7111,
                custom_id: "leave_survey:modal:99999:other".to_string(),
                options: options.clone(),
                ..BridgeInteraction::default()
            })
            .await;
        let forwarded_text = forwarded.content.as_deref().unwrap_or("");
        assert!(
            forwarded_text.contains("nicht in der Datenbank gespeichert"),
            "text: {forwarded_text}"
        );
        assert!(
            forwarded_text.contains("ans Team weitergeleitet"),
            "text: {forwarded_text}"
        );
        assert!(!forwarded_text.contains("Danke"), "text: {forwarded_text}");

        mock.fail_log
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let failed = handler
            .handle(BridgeInteraction {
                user_id: 7111,
                custom_id: "leave_survey:modal:99999:other".to_string(),
                options,
                ..BridgeInteraction::default()
            })
            .await;
        let failed_text = failed.content.as_deref().unwrap_or("");
        assert!(
            failed_text.contains("nicht bestätigen, dass sie beim Team angekommen ist"),
            "text: {failed_text}"
        );
        assert!(!failed_text.contains("Danke"), "text: {failed_text}");
    }

    #[tokio::test]
    async fn uncertain_survey_dm_persists_uncertain_status_and_team_log() {
        let db = test_pool().await.expect("test_pool");
        let mock = Arc::new(MockSurveyPort::new());
        *mock.delivery.lock().expect("delivery lock") =
            SurveyDmDelivery::Uncertain("HTTP 503".to_string());
        let survey = LeaveSurvey::new(db.pool().clone(), mock.clone(), "Test Guild");

        survey.on_member_remove(1, 7122).await;

        let dm_status: Option<String> = sqlx::query_scalar(
            "SELECT dm_status FROM activity.member_leave_surveys WHERE user_id = 7122",
        )
        .fetch_one(db.pool())
        .await
        .expect("dm_status");
        assert_eq!(dm_status.as_deref(), Some("uncertain"));
        let logs = mock.logs.lock().expect("logs lock");
        assert_eq!(logs.len(), 1);
        assert!(
            logs[0].contains("DM: uncertain — HTTP 503"),
            "log: {}",
            logs[0]
        );
    }

    #[tokio::test]
    async fn fehlgeschlagene_datenschutzpruefung_ueberspringt_und_erlaubt_spaeteren_versuch() {
        let db = test_pool().await.expect("test_pool");
        let mock = Arc::new(MockSurveyPort::new());
        let survey = LeaveSurvey::new(db.pool().clone(), mock.clone(), "Test Guild");

        sqlx::query("ALTER TABLE core.user_privacy RENAME TO user_privacy_unavailable")
            .execute(db.pool())
            .await
            .expect("rename user_privacy");

        assert!(crate::privacy::read_opted_out(db.pool(), 7133)
            .await
            .is_err());
        assert_eq!(
            survey.process_member_remove(1, 7133).await,
            MemberRemoveOutcome::LookupFailed
        );

        assert_eq!(mock.dm_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(mock.log_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        let rows_before = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM activity.member_leave_surveys WHERE user_id = 7133",
        )
        .fetch_one(db.pool())
        .await
        .expect("survey count before restore");
        assert_eq!(rows_before, 0);

        sqlx::query("ALTER TABLE core.user_privacy_unavailable RENAME TO user_privacy")
            .execute(db.pool())
            .await
            .expect("restore user_privacy");

        sqlx::query(
            "INSERT INTO core.user_privacy(user_id, opted_out, updated_at) VALUES (7134, TRUE, now())",
        )
        .execute(db.pool())
        .await
        .expect("seed opt-out");
        assert_eq!(
            survey.process_member_remove(1, 7134).await,
            MemberRemoveOutcome::Skipped
        );
        assert_eq!(mock.dm_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        assert_eq!(
            survey.process_member_remove(1, 7133).await,
            MemberRemoveOutcome::Dispatched
        );
        assert_eq!(mock.dm_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(mock.log_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        let rows_after = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM activity.member_leave_surveys WHERE user_id = 7133",
        )
        .fetch_one(db.pool())
        .await
        .expect("survey count after restore");
        assert_eq!(rows_after, 1);
    }
}
