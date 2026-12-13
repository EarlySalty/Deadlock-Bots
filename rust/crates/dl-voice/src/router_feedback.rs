use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use dl_discord::dm_gate::{optin_button_row, DM_OPTOUT_CONFIRMATION, DM_OPTOUT_FAILED};
use dl_discord::{BridgeAttachment, BridgeInteraction, BridgeReply, ModalField, ModalSpec};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::db::u64_to_i64;
use crate::feedback::FORWARD_USER_ID;
use crate::router::{
    dm_headline, dm_width_attachments, dm_width_divider, RouterPort, DM_WIDTH_IMAGE,
    DM_WIDTH_IMAGE_BYTES, ROUTER_ACCENT_GOLD, ROUTER_COMPONENTS_V2_FLAG, ROUTER_EMOJI_CASUAL,
};

pub const ROUTER_FEEDBACK_START_CUSTOM_ID: &str = "router_automove_feedback:start";
pub const ROUTER_FEEDBACK_MODAL_CUSTOM_ID: &str = "router_automove_feedback:modal";
pub const ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID: &str = "router_automove_feedback:dm_optout:global";
pub const ROUTER_FEEDBACK_FORWARD_USER_ID: u64 = FORWARD_USER_ID;
pub const ROUTER_PENDING_FEEDBACK_TTL: Duration = Duration::from_secs(12 * 3600);
const ROUTER_PENDING_FEEDBACK_MAX_ENTRIES: usize = 4096;
const MAX_ANSWER_CHARS: usize = 400;
const MAX_FORWARD_CHARS: usize = 1950;

pub const ROUTER_FEEDBACK_BUTTON_LABEL: &str = "Feedback ausfüllen";
pub const ROUTER_FEEDBACK_OPTOUT_LABEL: &str = "Nicht mehr fragen";
pub const ROUTER_FEEDBACK_CLOSED_TEXT: &str =
    "Diese Feedback-Anfrage ist nicht mehr offen. Trotzdem danke!";
pub const ROUTER_FEEDBACK_ALREADY_RESPONDED_TEXT: &str =
    "Du hast mir dazu schon geantwortet, alles gut. Danke dir!";
pub const ROUTER_FEEDBACK_ACK_TEXT: &str =
    "Danke dir, dein Feedback ist angekommen und hilft uns beim Feinschliff der Lobby-Findung.";
pub const ROUTER_FEEDBACK_ERROR_TEXT: &str =
    "Dein Feedback konnte gerade nicht gespeichert werden. Probier es gleich nochmal.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAutoMoveFeedback {
    pub guild_id: u64,
    pub lane_id: u64,
    pub mode: String,
    pub move_reason: String,
    pub moved_at_utc: DateTime<Utc>,
    pub moved_at_mono: Instant,
}

#[derive(Default)]
pub struct PendingFeedbackTracker {
    entries: HashMap<u64, PendingAutoMoveFeedback>,
}

impl PendingFeedbackTracker {
    pub fn record(&mut self, user_id: u64, entry: PendingAutoMoveFeedback) {
        let now = entry.moved_at_mono;
        self.prune(now);
        if self.entries.len() >= ROUTER_PENDING_FEEDBACK_MAX_ENTRIES {
            if let Some(oldest_user) = self
                .entries
                .iter()
                .min_by_key(|(_, item)| item.moved_at_mono)
                .map(|(uid, _)| *uid)
            {
                self.entries.remove(&oldest_user);
            }
        }
        self.entries.insert(user_id, entry);
    }

    pub fn take_if_fresh(&mut self, user_id: u64, now: Instant) -> Option<PendingAutoMoveFeedback> {
        self.prune(now);
        let entry = self.entries.remove(&user_id)?;
        (now.saturating_duration_since(entry.moved_at_mono) <= ROUTER_PENDING_FEEDBACK_TTL)
            .then_some(entry)
    }

    fn prune(&mut self, now: Instant) {
        self.entries.retain(|_, item| {
            now.saturating_duration_since(item.moved_at_mono) <= ROUTER_PENDING_FEEDBACK_TTL
        });
    }
}

pub fn router_automove_feedback_dm_body() -> Value {
    let headline = dm_headline(ROUTER_EMOJI_CASUAL, "Kurzes Feedback zur Lobby-Findung");
    let text = format!(
        "Hey, ich habe dich vorhin beim Einstieg direkt in eine offene Voice-Lane gesetzt, damit bestehende Runden zuerst voll werden. Wie fandest du das? Mit einem Klick kannst du uns in vier kurzen Fragen sagen, wie Lobby-Findung, Mitspieler und Community-Feeling für dich waren. Diese Frage kommt nur einmalig.\n\nMit „{ROUTER_FEEDBACK_OPTOUT_LABEL}“ schaltest du alle Nachrichten ab, die der Bot dir von sich aus schickt."
    );
    json!({
        "flags": ROUTER_COMPONENTS_V2_FLAG,
        "allowed_mentions": { "parse": [] },
        "attachments": dm_width_attachments(),
        "components": [{
            "type": 17,
            "accent_color": ROUTER_ACCENT_GOLD,
            "components": [
                dm_width_divider(),
                { "type": 10, "content": headline },
                { "type": 14, "divider": true, "spacing": 2 },
                { "type": 10, "content": text },
                { "type": 14, "divider": false, "spacing": 2 },
                {
                    "type": 1,
                    "components": [
                        {
                            "type": 2,
                            "style": 1,
                            "label": ROUTER_FEEDBACK_BUTTON_LABEL,
                            "custom_id": ROUTER_FEEDBACK_START_CUSTOM_ID,
                            "emoji": { "name": "📝" }
                        },
                        {
                            "type": 2,
                            "style": 2,
                            "label": ROUTER_FEEDBACK_OPTOUT_LABEL,
                            "custom_id": ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID
                        }
                    ]
                }
            ]
        }]
    })
}

pub fn router_automove_feedback_modal() -> ModalSpec {
    let field = |custom_id: &str, label: &str, placeholder: &str, required: bool| ModalField {
        custom_id: custom_id.to_string(),
        label: label.to_string(),
        placeholder: placeholder.to_string(),
        value: None,
        required,
        min_length: 0,
        max_length: MAX_ANSWER_CHARS as u16,
        paragraph: true,
    };
    ModalSpec {
        custom_id: ROUTER_FEEDBACK_MODAL_CUSTOM_ID.to_string(),
        title: "Feedback zur Lobby-Findung".to_string(),
        fields: vec![
            field(
                "q_lobby",
                "Wie fandest du das automatische Reinpacken?",
                "War es gut, direkt in eine offene Lane zu kommen, oder hättest du lieber eine eigene gewollt?",
                true,
            ),
            field(
                "q_mates",
                "Wie lief es mit den Mitspielern?",
                "Hast du bekannte Leute getroffen oder neue kennengelernt? Wie war der Umgang?",
                false,
            ),
            field(
                "q_community",
                "Wie war das Community-Feeling dabei?",
                "Fühlte sich der Einstieg einladend und lebendig an?",
                false,
            ),
            field(
                "q_improve",
                "Was sollen wir verbessern?",
                "Ideen, Wünsche oder Dinge, die gestört haben",
                false,
            ),
        ],
    }
}

fn sanitize_answer(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_ANSWER_CHARS).collect())
}

fn move_reason_label(move_reason: &str) -> &'static str {
    match move_reason {
        "affinity" => "Bekannte Mitspieler",
        _ => "Offene Lane gefüllt",
    }
}

fn format_answer(value: &Option<String>) -> &str {
    value
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("keine Angabe")
}

pub fn format_router_feedback_forward(
    author_name: &str,
    user_id: u64,
    lane_id: u64,
    mode: &str,
    move_reason: &str,
    answers: [&Option<String>; 4],
) -> String {
    let text = format!(
        "Neues Router-Lobby-Fill-Feedback\nVon: {author_name} ({user_id})\nModus: {mode} | Grund: {} | Lane-ID: {lane_id}\n\n1) Automatisches Reinpacken / Lobby-Findung:\n{}\n\n2) Mitspieler / Personen:\n{}\n\n3) Community-Feeling:\n{}\n\n4) Verbesserungswünsche:\n{}",
        move_reason_label(move_reason),
        format_answer(answers[0]),
        format_answer(answers[1]),
        format_answer(answers[2]),
        format_answer(answers[3]),
    );
    if text.chars().count() <= MAX_FORWARD_CHARS {
        text
    } else {
        let truncated: String = text.chars().take(MAX_FORWARD_CHARS - 3).collect();
        format!("{truncated}...")
    }
}

pub async fn send_post_automove_feedback_dm(
    pool: &PgPool,
    port: &dyn RouterPort,
    user_id: u64,
    pending: PendingAutoMoveFeedback,
    dm_wait: Duration,
) {
    let Ok(db_user_id) = u64_to_i64("router_automove_feedback.user_id", user_id) else {
        return;
    };
    let Ok(db_guild_id) = u64_to_i64("router_automove_feedback.guild_id", pending.guild_id) else {
        return;
    };
    let Ok(db_lane_id) = u64_to_i64("router_automove_feedback.lane_id", pending.lane_id) else {
        return;
    };

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Transaktion nicht startbar");
            return;
        }
    };
    if let Err(err) = dl_community::privacy::lock_user_privacy(&mut tx, db_user_id).await {
        tracing::warn!(%err, user_id, "Router-Feedback: Privacy-Lock fehlgeschlagen");
        return;
    }
    let privacy_blocked = match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(
            SELECT 1
              FROM core.user_privacy
             WHERE user_id = $1
               AND (opted_out OR deleted_at IS NOT NULL)
         )",
    )
    .bind(db_user_id)
    .fetch_one(&mut *tx)
    .await
    {
        Ok(blocked) => blocked,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Privacy-Status nicht lesbar");
            return;
        }
    };
    if privacy_blocked {
        tracing::debug!(user_id, "Router-Feedback: übersprungen (Privacy-Opt-out)");
        return;
    }

    match dl_central_db::dm_optout::lookup_dm_in_transaction(&mut tx, db_user_id).await {
        Ok(true) => {
            tracing::debug!(
                user_id,
                "Router-Feedback: übersprungen (globaler DM-Opt-out)"
            );
            return;
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: DM-Opt-out-Prüfung fehlgeschlagen");
            return;
        }
    }

    let claimed = match sqlx::query(
        "INSERT INTO voice.router_automove_feedback (
            user_id, guild_id, lane_id, mode, move_reason, status, moved_at
         )
         VALUES ($1, $2, $3, $4, $5, 'claimed', $6)
         ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(db_user_id)
    .bind(db_guild_id)
    .bind(db_lane_id)
    .bind(&pending.mode)
    .bind(&pending.move_reason)
    .bind(pending.moved_at_utc)
    .execute(&mut *tx)
    .await
    {
        Ok(result) => result.rows_affected() > 0,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Claim fehlgeschlagen");
            return;
        }
    };
    if let Err(err) = tx.commit().await {
        tracing::warn!(%err, user_id, "Router-Feedback: Claim-Commit fehlgeschlagen");
        return;
    }
    if !claimed {
        tracing::debug!(
            user_id,
            "Router-Feedback: bereits einmalig angefragt oder gesperrt"
        );
        return;
    }

    let body = router_automove_feedback_dm_body();
    let delivery = tokio::time::timeout(dm_wait, port.send_feedback_dm(user_id, body)).await;

    let (next_status, dm_channel_id, dm_message_id) = match delivery {
        Ok(Ok((channel_id, message_id))) => {
            let ch = u64_to_i64("router_automove_feedback.dm_channel_id", channel_id).ok();
            let msg = u64_to_i64("router_automove_feedback.dm_message_id", message_id).ok();
            tracing::info!(
                user_id,
                lane_id = pending.lane_id,
                "Router-Feedback: DM zugestellt"
            );
            ("sent", ch, msg)
        }
        Ok(Err(err)) => {
            tracing::warn!(%err, user_id, "Router-Feedback: DM-Versand fehlgeschlagen, Wiederholung gesperrt");
            ("uncertain", None, None)
        }
        Err(_) => {
            tracing::warn!(
                user_id,
                "Router-Feedback: DM-Versand-Timeout, Wiederholung gesperrt"
            );
            ("uncertain", None, None)
        }
    };

    match pool.begin().await {
        Ok(mut update_tx) => {
            if let Err(err) =
                dl_community::privacy::lock_user_privacy(&mut update_tx, db_user_id).await
            {
                tracing::warn!(%err, user_id, next_status, "Router-Feedback: Privacy-Lock für Status-Update fehlgeschlagen");
            } else if let Err(err) = sqlx::query(
                "UPDATE voice.router_automove_feedback
                    SET status = $2,
                        dm_channel_id = $3,
                        dm_message_id = $4,
                        sent_at = NOW()
                  WHERE user_id = $1
                    AND status = 'claimed'",
            )
            .bind(db_user_id)
            .bind(next_status)
            .bind(dm_channel_id)
            .bind(dm_message_id)
            .execute(&mut *update_tx)
            .await
            {
                tracing::warn!(%err, user_id, next_status, "Router-Feedback: Status-Update fehlgeschlagen");
            } else if let Err(err) = update_tx.commit().await {
                tracing::warn!(%err, user_id, next_status, "Router-Feedback: Status-Commit fehlgeschlagen");
            }
        }
        Err(err) => {
            tracing::warn!(%err, user_id, next_status, "Router-Feedback: Update-Transaktion nicht startbar");
        }
    }
}

fn feedback_optout_card(generation: Option<&str>) -> BridgeReply {
    let mut card = vec![
        dm_width_divider(),
        json!({ "type": 10, "content": DM_OPTOUT_CONFIRMATION }),
    ];
    if let Some(generation) = generation {
        card.push(json!({ "type": 14, "divider": false, "spacing": 2 }));
        card.push(optin_button_row(generation));
    }
    BridgeReply {
        components: Some(json!([{
            "type": 17,
            "accent_color": ROUTER_ACCENT_GOLD,
            "components": card,
        }])),
        attachments: vec![BridgeAttachment {
            filename: DM_WIDTH_IMAGE.to_string(),
            data: DM_WIDTH_IMAGE_BYTES.to_vec(),
        }],
        update_message: true,
        message_flags: Some(ROUTER_COMPONENTS_V2_FLAG),
        allowed_mentions: Some(json!({ "parse": Vec::<String>::new() })),
        ..BridgeReply::default()
    }
}

pub async fn handle_feedback_optout_button(
    pool: &PgPool,
    interaction: &BridgeInteraction,
) -> BridgeReply {
    let user_id = interaction.user_id;
    if let Err(err) =
        dl_central_db::set_dm_opted_out(pool, user_id, "router_automove_feedback").await
    {
        tracing::warn!(%err, user_id, "Router-Feedback: globaler DM-Opt-out fehlgeschlagen");
        return BridgeReply::ephemeral_text(DM_OPTOUT_FAILED);
    }
    tracing::info!(user_id, "Router-Feedback: globaler DM-Opt-out gesetzt");
    let generation = match dl_central_db::dm_optout::consent_generation(pool, user_id).await {
        Ok(generation) => generation,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Rücknahme-Knopf nicht verfügbar");
            None
        }
    };
    feedback_optout_card(generation.as_deref())
}

pub async fn handle_feedback_start_button(
    pool: &PgPool,
    interaction: &BridgeInteraction,
) -> BridgeReply {
    let Ok(db_user_id) = u64_to_i64("router_automove_feedback.user_id", interaction.user_id) else {
        return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_CLOSED_TEXT);
    };
    let status = match sqlx::query_scalar::<_, String>(
        "SELECT status FROM voice.router_automove_feedback WHERE user_id = $1",
    )
    .bind(db_user_id)
    .fetch_optional(pool)
    .await
    {
        Ok(status) => status,
        Err(err) => {
            tracing::warn!(%err, user_id = interaction.user_id, "Router-Feedback: Statusabfrage am Button fehlgeschlagen");
            return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
        }
    };

    match status.as_deref() {
        Some("responded") => BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ALREADY_RESPONDED_TEXT),
        Some("sent" | "claimed" | "uncertain") => BridgeReply {
            modal: Some(router_automove_feedback_modal()),
            ..BridgeReply::default()
        },
        _ => BridgeReply::ephemeral_text(ROUTER_FEEDBACK_CLOSED_TEXT),
    }
}

pub async fn handle_feedback_modal_submit(
    pool: &PgPool,
    port: &dyn RouterPort,
    interaction: &BridgeInteraction,
) -> BridgeReply {
    let user_id = interaction.user_id;
    let Ok(db_user_id) = u64_to_i64("router_automove_feedback.user_id", user_id) else {
        return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
    };

    let answer_lobby = sanitize_answer(interaction.options.get("q_lobby").and_then(Value::as_str));
    let answer_mates = sanitize_answer(interaction.options.get("q_mates").and_then(Value::as_str));
    let answer_community = sanitize_answer(
        interaction
            .options
            .get("q_community")
            .and_then(Value::as_str),
    );
    let answer_improve =
        sanitize_answer(interaction.options.get("q_improve").and_then(Value::as_str));

    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Modal-Transaktion nicht startbar");
            return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
        }
    };
    if let Err(err) = dl_community::privacy::lock_user_privacy(&mut tx, db_user_id).await {
        tracing::warn!(%err, user_id, "Router-Feedback: Privacy-Lock im Modal fehlgeschlagen");
        return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
    }
    let existing = match sqlx::query_scalar::<_, String>(
        "SELECT status FROM voice.router_automove_feedback WHERE user_id = $1",
    )
    .bind(db_user_id)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(status) => status,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Statusabfrage im Modal fehlgeschlagen");
            return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
        }
    };
    match existing.as_deref() {
        None => return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_CLOSED_TEXT),
        Some("responded") => {
            return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ALREADY_RESPONDED_TEXT)
        }
        Some(_) => {}
    }

    let updated = match sqlx::query(
        "UPDATE voice.router_automove_feedback
            SET status = 'responded',
                responded_at = NOW(),
                answer_lobby = $2,
                answer_mates = $3,
                answer_community = $4,
                answer_improve = $5
          WHERE user_id = $1
            AND status <> 'responded'
          RETURNING lane_id, mode, move_reason",
    )
    .bind(db_user_id)
    .bind(&answer_lobby)
    .bind(&answer_mates)
    .bind(&answer_community)
    .bind(&answer_improve)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(row) => row,
        Err(err) => {
            tracing::warn!(%err, user_id, "Router-Feedback: Speichern fehlgeschlagen");
            return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
        }
    };
    let Some(row) = updated else {
        return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_CLOSED_TEXT);
    };
    if let Err(err) = tx.commit().await {
        tracing::warn!(%err, user_id, "Router-Feedback: Commit fehlgeschlagen");
        return BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ERROR_TEXT);
    }

    let lane_id = row
        .try_get::<i64, _>("lane_id")
        .ok()
        .and_then(|v| u64::try_from(v).ok())
        .unwrap_or(0);
    let mode = row
        .try_get::<String, _>("mode")
        .unwrap_or_else(|_| "casual".to_string());
    let move_reason = row
        .try_get::<String, _>("move_reason")
        .unwrap_or_else(|_| "fill".to_string());

    let author_name = if interaction.author_name.trim().is_empty() {
        format!("User {user_id}")
    } else {
        interaction.author_name.clone()
    };
    let forward = format_router_feedback_forward(
        &author_name,
        user_id,
        lane_id,
        &mode,
        &move_reason,
        [
            &answer_lobby,
            &answer_mates,
            &answer_community,
            &answer_improve,
        ],
    );
    match port
        .forward_feedback_to_owner(ROUTER_FEEDBACK_FORWARD_USER_ID, forward)
        .await
    {
        Ok(()) => {
            tracing::info!(user_id, lane_id, mode = %mode, "Router-Feedback: Antwort gespeichert und weitergeleitet")
        }
        Err(err) => {
            tracing::warn!(%err, user_id, lane_id, mode = %mode, "Router-Feedback: Antwort gespeichert, Weiterleitung fehlgeschlagen")
        }
    }

    BridgeReply::ephemeral_text(ROUTER_FEEDBACK_ACK_TEXT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    #[derive(Default)]
    struct MockFeedbackPort {
        sent_dms: StdMutex<Vec<(u64, Value)>>,
        forwards: StdMutex<Vec<(u64, String)>>,
    }

    #[async_trait::async_trait]
    impl RouterPort for MockFeedbackPort {
        async fn category_lanes(&self, _guild_id: u64, _category_id: u64) -> Vec<(u64, Vec<u64>)> {
            Vec::new()
        }
        async fn channel_members(&self, _guild_id: u64, _channel_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn member_role_ids(&self, _guild_id: u64, _user_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn member_voice_channel(&self, _guild_id: u64, _user_id: u64) -> Option<u64> {
            None
        }
        async fn move_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _channel_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn send_dm(&self, _user_id: u64, _text: String) {}
        async fn send_dm_components(
            &self,
            user_id: u64,
            body: Value,
        ) -> Result<(u64, u64), String> {
            self.sent_dms.lock().expect("dms").push((user_id, body));
            Ok((9001, 9002))
        }
        async fn delete_dm_message(
            &self,
            _channel_id: u64,
            _message_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn forward_feedback_to_owner(
            &self,
            owner_id: u64,
            text: String,
        ) -> Result<(), String> {
            self.forwards
                .lock()
                .expect("forwards")
                .push((owner_id, text));
            Ok(())
        }
    }

    #[test]
    fn feedback_texts_have_zero_em_dashes_and_valid_v2_structure() {
        let dm = router_automove_feedback_dm_body();
        let dm_json = serde_json::to_string(&dm).expect("json");
        assert!(!dm_json.contains('—'));
        assert!(!dm_json.contains("<#"));
        assert!(dm_json.contains(
            "Mit „Nicht mehr fragen“ schaltest du alle Nachrichten ab, die der Bot dir von sich aus schickt."
        ));
        assert!(dm_json.contains(ROUTER_FEEDBACK_START_CUSTOM_ID));
        assert!(dm_json.contains("attachment://dm-breite.png"));
        let mut delivered = dm.as_object().expect("body").clone();
        dl_discord::dm_gate::attach_optout_button(&mut delivered);
        let buttons = &delivered["components"][0]["components"][5]["components"];
        assert_eq!(buttons[0]["label"], "Feedback ausfüllen");
        assert_eq!(buttons[1]["label"], "Nicht mehr fragen");
        assert_eq!(delivered["components"].as_array().map(Vec::len), Some(1));

        let modal = router_automove_feedback_modal();
        assert_eq!(modal.fields.len(), 4);
        assert!(!modal.title.contains('—'));
        for field in &modal.fields {
            assert!(field.label.chars().count() <= 45);
            assert!(field.placeholder.chars().count() <= 100);
            assert!(!field.label.contains('—'));
            assert!(!field.placeholder.contains('—'));
        }

        let fwd = format_router_feedback_forward(
            "TestUser",
            42,
            555,
            "casual",
            "affinity",
            [
                &Some("Super".to_string()),
                &None,
                &Some("Sehr nett".to_string()),
                &None,
            ],
        );
        assert!(!fwd.contains('—'));
        assert!(fwd.contains("Bekannte Mitspieler"));
        assert!(fwd.contains("Lane-ID: 555"));
        assert!(!fwd.contains("<#"));
        assert!(!ROUTER_FEEDBACK_ACK_TEXT.contains('—'));
        assert!(!ROUTER_FEEDBACK_CLOSED_TEXT.contains('—'));
        assert!(!ROUTER_FEEDBACK_ALREADY_RESPONDED_TEXT.contains('—'));

        let long = Some("x".repeat(MAX_ANSWER_CHARS * 2));
        let bounded = format_router_feedback_forward(
            "LongUser",
            42,
            555,
            "casual",
            "fill",
            [&long, &long, &long, &long],
        );
        assert!(bounded.chars().count() <= MAX_FORWARD_CHARS);
    }

    #[tokio::test]
    async fn one_time_dm_claim_modal_submit_and_owner_forward_roundtrip() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "22".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(pool)
            .await
            .expect("suppression policy");

        let port = MockFeedbackPort::default();
        let pending = PendingAutoMoveFeedback {
            guild_id: 1,
            lane_id: 777,
            mode: "casual".to_string(),
            move_reason: "fill".to_string(),
            moved_at_utc: Utc::now(),
            moved_at_mono: Instant::now(),
        };

        send_post_automove_feedback_dm(pool, &port, 42, pending.clone(), Duration::from_secs(3))
            .await;
        send_post_automove_feedback_dm(pool, &port, 42, pending, Duration::from_secs(3)).await;
        assert_eq!(port.sent_dms.lock().expect("dms").len(), 1);

        let start = BridgeInteraction {
            custom_id: ROUTER_FEEDBACK_START_CUSTOM_ID.to_string(),
            user_id: 42,
            author_name: "Spieler42".to_string(),
            ..BridgeInteraction::default()
        };
        let reply = handle_feedback_start_button(pool, &start).await;
        assert!(reply.modal.is_some());

        let mut options = HashMap::new();
        options.insert("q_lobby".to_string(), json!("Fand ich super"));
        options.insert("q_mates".to_string(), json!("Nette Runde"));
        options.insert("q_community".to_string(), json!("Direkt Anschluss"));
        options.insert("q_improve".to_string(), json!("Nichts"));
        let submit = BridgeInteraction {
            custom_id: ROUTER_FEEDBACK_MODAL_CUSTOM_ID.to_string(),
            user_id: 42,
            author_name: "Spieler42".to_string(),
            options,
            ..BridgeInteraction::default()
        };
        let submit_reply = handle_feedback_modal_submit(pool, &port, &submit).await;
        assert_eq!(
            submit_reply.content.as_deref(),
            Some(ROUTER_FEEDBACK_ACK_TEXT)
        );
        assert_eq!(port.forwards.lock().expect("forwards").len(), 1);
        assert_eq!(
            port.forwards.lock().expect("forwards")[0].0,
            ROUTER_FEEDBACK_FORWARD_USER_ID
        );

        let repeat = handle_feedback_start_button(pool, &start).await;
        assert!(repeat.modal.is_none());
        assert_eq!(
            repeat.content.as_deref(),
            Some(ROUTER_FEEDBACK_ALREADY_RESPONDED_TEXT)
        );
    }

    #[tokio::test]
    async fn optout_button_sets_global_optout_and_updates_card_with_divider() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "55".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(pool)
            .await
            .expect("suppression policy");
        let click = BridgeInteraction {
            custom_id: ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID.to_string(),
            user_id: 61,
            ..BridgeInteraction::default()
        };
        let reply = handle_feedback_optout_button(pool, &click).await;
        assert!(dl_central_db::is_dm_opted_out(pool, 61)
            .await
            .expect("optout"));
        assert!(reply.update_message);
        assert!(reply.content.is_none());
        assert_eq!(reply.message_flags, Some(ROUTER_COMPONENTS_V2_FLAG));
        assert_eq!(reply.attachments[0].filename, DM_WIDTH_IMAGE);
        let card = serde_json::to_string(&reply.components).expect("json");
        assert!(card.contains("attachment://dm-breite.png"));
        assert!(card.contains("dm_optout:undo:"));
        assert!(!card.contains('—'));
    }

    #[tokio::test]
    async fn dm_optout_and_privacy_optout_block_feedback_dm() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool();
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "33".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(pool)
            .await
            .expect("suppression policy");

        dl_central_db::set_dm_opted_out(pool, 51, "dm_optout_button")
            .await
            .expect("dm optout");
        sqlx::query("INSERT INTO core.user_privacy (user_id, opted_out) VALUES (52, TRUE)")
            .execute(pool)
            .await
            .expect("privacy optout");

        let port = MockFeedbackPort::default();
        let pending = PendingAutoMoveFeedback {
            guild_id: 1,
            lane_id: 778,
            mode: "ranked".to_string(),
            move_reason: "affinity".to_string(),
            moved_at_utc: Utc::now(),
            moved_at_mono: Instant::now(),
        };
        send_post_automove_feedback_dm(pool, &port, 51, pending.clone(), Duration::from_secs(3))
            .await;
        send_post_automove_feedback_dm(pool, &port, 52, pending, Duration::from_secs(3)).await;

        assert!(port.sent_dms.lock().expect("dms").is_empty());
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM voice.router_automove_feedback")
            .fetch_one(pool)
            .await
            .expect("count");
        assert_eq!(rows, 0);
    }
}
