//! Changelog-Empfänger — Rust-Port von `cogs/changelog_publisher.py`.
//!
//! Interner HTTP-Dienst auf 127.0.0.1:8899: nimmt Changelog-Posts entgegen
//! (einfach + mehrseitig), Highlight-Clips und eine lokale Message-Lese-API.
//! Auth: `token`-Feld im Body gegen CHANGELOG_API_TOKEN (wie das Original —
//! bewusst simpel, der Port ist loopback-only).

// Frühe HTTP-Fehlerantworten als Err(Response) — axum-idiomatisch.
#![allow(clippy::result_large_err)]

use std::path::Path;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Map, Value};

pub const DEV_UPDATES_CHANNEL_ID: u64 = 1492910851483504821;
pub const TWITCH_BOT_CHANNEL_ID: u64 = 1318329964713611385;
pub const MAX_FILE_BYTES: u64 = 24 * 1024 * 1024;
/// Gold der Community-Marke (gleicher Ton wie Voice-Panel und Willkommens-Karten).
const EMBED_COLOR: u32 = 0xC8A86B;
const CHANGELOG_FOOTER: &str = "Deutsche Deadlock Community";
pub const SCAM_REVOKE_PREFIX: &str = "scam-revoke:";
pub const SPAM_LEARNING_PREFIX: &str = "spam-learning:";
const EMBED_DESCRIPTION_LIMIT: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum ChangelogError {
    #[error("{0}")]
    BadRequest(String),
    #[error("channel {0} not found")]
    ChannelNotFound(u64),
    #[error("{0}")]
    Discord(String),
}

/// Discord-Zugriff des Changelog-Dienstes — implementiert von dl-discord.
#[async_trait::async_trait]
pub trait ChangelogDiscord: Send + Sync {
    /// → message_id
    async fn send(
        &self,
        channel_id: u64,
        content: Option<&str>,
        embeds: &[Value],
        mention_roles: bool,
        components: Option<&Value>,
    ) -> Result<u64, ChangelogError>;
    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), ChangelogError>;
    async fn edit_message(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[Value],
        components: &Value,
    ) -> Result<(), ChangelogError>;
    async fn send_file(
        &self,
        channel_id: u64,
        content: &str,
        path: &Path,
    ) -> Result<(), ChangelogError>;
    async fn fetch_message(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<Value, ChangelogError>;
    async fn fetch_history(
        &self,
        channel_id: u64,
        limit: u8,
        before_id: Option<u64>,
    ) -> Result<Vec<Value>, ChangelogError>;
}

pub struct ChangelogState {
    pub discord: Arc<dyn ChangelogDiscord>,
    pub token: String,
}

pub type SharedChangelog = Arc<ChangelogState>;

impl ChangelogState {
    /// Token wie das Original: CHANGELOG_API_TOKEN, Default "changeme-local".
    pub fn new(discord: Arc<dyn ChangelogDiscord>, token: Option<String>) -> SharedChangelog {
        Arc::new(Self {
            discord,
            token: token
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "changeme-local".to_string()),
        })
    }
}

/// Referenz auf ein vom Twitch-Judge gelerntes Spam-Muster (Payload v2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedSpamRef {
    pub id: i64,
    pub pattern: String,
}

/// `spam_learning`-Payload v2 des Twitch-Bots. Der Judge entscheidet und lernt
/// selbst; die Buttons korrigieren nur in die Gegenrichtung. Die Row-ID bzw.
/// das kurze Fallback-Muster reist in der custom_id, ohne serverseitigen Zustand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpamLearningV2 {
    /// "spam" | "safe" | "error" | "skipped"
    pub verdict: String,
    pub ai_reason: String,
    pub learned: Vec<LearnedSpamRef>,
    pub review_id: Option<i64>,
    /// Muster-Vorschlag für „Als Spam korrigieren" (≤ 78 Zeichen, vom
    /// Twitch-Bot mention-bereinigt) — None, wenn zu kurz.
    pub learn_pattern: Option<String>,
    /// Kanonischer Volltext-Fallback für „Als harmlos korrigieren" bei
    /// `verdict=spam`, wenn die AI-Spam-Row keine ID besitzt. Nur gesetzt,
    /// wenn der vollständige Text in die Discord-custom_id passt.
    pub safe_feedback_pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CrewRadar {
    login: String,
    chatter_id: String,
    notify_only: bool,
}

fn trim_text(value: Option<&Value>, limit: usize) -> String {
    let raw = match value {
        Some(Value::String(value)) => value.as_str(),
        Some(Value::Null) | None => "",
        Some(value) => {
            return value
                .to_string()
                .replace(['\r', '\n'], " ")
                .trim()
                .chars()
                .take(limit)
                .collect();
        }
    };
    raw.replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(limit)
        .collect()
}

/// Parst die `spam_learning`-Payload v2. Payloads ohne `v: 2` (altes Format
/// oder fremde Absender) werden ignoriert → keine Buttons. Enthält das
/// `learned`-Array auch nur einen unbrauchbaren Eintrag (fremde Tabelle,
/// String-ID), wird die GESAMTE Payload verworfen — sonst entstünde aus einem
/// halb kaputten Spam-Urteil fälschlich ein „Als Spam korrigieren"-Button.
pub fn parse_spam_learning(raw: Option<&Value>) -> Option<SpamLearningV2> {
    let obj = raw?.as_object()?;
    if obj.get("v").and_then(Value::as_i64) != Some(2) {
        return None;
    }
    let raw_entries = obj
        .get("learned")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let learned = raw_entries
        .iter()
        .filter_map(|entry| {
            let entry = entry.as_object()?;
            if trim_text(entry.get("table"), 10) != "spam" {
                return None;
            }
            let id = entry.get("id").and_then(Value::as_i64)?;
            (id > 0).then(|| LearnedSpamRef {
                id,
                pattern: trim_text(entry.get("pattern"), 200),
            })
        })
        .collect::<Vec<_>>();
    if learned.len() != raw_entries.len() {
        return None;
    }
    let review_id = parse_review_id(obj.get("review_id"))?;
    let learn_pattern =
        Some(trim_text(obj.get("learn_pattern"), 78)).filter(|p| p.chars().count() >= 4);
    let safe_feedback_pattern = match obj.get("safe_feedback_pattern") {
        Some(Value::String(value)) => {
            let value = value.replace(['\r', '\n'], " ").trim().to_string();
            (value.chars().count() >= 4 && value.chars().count() <= 78).then_some(value)
        }
        Some(Value::Null) | None => None,
        Some(_) => None,
    };
    Some(SpamLearningV2 {
        verdict: trim_text(obj.get("verdict"), 20),
        ai_reason: trim_text(obj.get("ai_reason"), 200),
        learned,
        review_id,
        learn_pattern,
        safe_feedback_pattern,
    })
}

fn parse_review_id(raw: Option<&Value>) -> Option<Option<i64>> {
    match raw {
        None | Some(Value::Null) => Some(None),
        Some(value) => value.as_i64().filter(|id| *id > 0).map(Some),
    }
}

fn correct_custom_id(pattern_id: i64, review_id: Option<i64>) -> String {
    match review_id {
        Some(review_id) => format!("spam-learning:correct:spam:{pattern_id}:{review_id}"),
        None => format!("spam-learning:correct:spam:{pattern_id}"),
    }
}

fn parse_crew_radar(raw: Option<&Value>) -> Option<CrewRadar> {
    let obj = raw?.as_object()?;
    if obj.get("v").and_then(Value::as_i64) != Some(1) {
        return None;
    }
    Some(CrewRadar {
        login: trim_text(obj.get("login"), usize::MAX),
        chatter_id: trim_text(obj.get("chatter_id"), usize::MAX),
        notify_only: obj
            .get("notify_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn crew_radar_components(payload: &CrewRadar) -> Option<Value> {
    if payload.notify_only || payload.chatter_id.is_empty() {
        return None;
    }
    let prefix = format!("crew_ban:{}:", payload.chatter_id);
    let login_limit = 100usize.checked_sub(prefix.chars().count())?;
    let login: String = payload.login.chars().take(login_limit).collect();
    Some(json!([{
        "type": 1,
        "components": [{
            "type": 2,
            "style": 4,
            "label": "Auf globale Banliste",
            "custom_id": format!("{prefix}{login}"),
        }],
    }]))
}

fn spam_correction_button(payload: &SpamLearningV2) -> Option<Value> {
    let custom_id = match (payload.learned.first(), payload.review_id) {
        (Some(learned), review_id) => correct_custom_id(learned.id, review_id),
        (None, Some(review_id)) => format!("spam-learning:safe-review:{review_id}"),
        (None, None) => format!(
            "spam-learning:safe:{}",
            payload.safe_feedback_pattern.as_ref()?
        ),
    };
    Some(harmless_button(custom_id))
}

fn harmless_button(custom_id: String) -> Value {
    json!({
        "type": 2,
        "style": 3,
        "label": "Als harmlos korrigieren",
        "custom_id": custom_id,
    })
}

fn spam_learn_button(payload: &SpamLearningV2) -> Option<Value> {
    let custom_id = match payload.review_id {
        Some(review_id) => format!("spam-learning:learn-review:{review_id}"),
        None => format!(
            "spam-learning:learn:{}",
            payload
                .learn_pattern
                .as_ref()
                .or(payload.safe_feedback_pattern.as_ref())?
        ),
    };
    Some(json!({
        "type": 2,
        "style": 4,
        "label": "Als Spam korrigieren",
        "custom_id": custom_id,
    }))
}

fn spam_learning_components(data: &Map<String, Value>) -> Option<Value> {
    let payload = parse_spam_learning(data.get("spam_learning"))?;
    if payload.learned.len() > 1 {
        tracing::warn!(
            anzahl = payload.learned.len(),
            "spam_learning: mehrere gelernte Muster gemeldet — nur das erste bekommt einen Button"
        );
    }
    let buttons: Vec<Value> = if payload.verdict == "spam" {
        spam_correction_button(&payload).into_iter().collect()
    } else {
        let lift = payload
            .learned
            .first()
            .map(|learned| harmless_button(correct_custom_id(learned.id, payload.review_id)));
        spam_learn_button(&payload)
            .into_iter()
            .chain(lift)
            .collect()
    };
    (!buttons.is_empty()).then(|| json!([{ "type": 1, "components": buttons }]))
}

pub fn router(state: SharedChangelog) -> Router {
    Router::new()
        .route("/changelog", post(handle_changelog))
        .route("/changelog/append", post(handle_append))
        .route("/changelog/rich", post(handle_rich))
        .route("/highlight-clips", post(handle_highlights))
        .route("/discord/messages", post(handle_fetch_messages))
        .route("/alert", post(handle_alert))
        .with_state(state)
}

fn err(status: u16, message: &str) -> Response {
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        Json(json!({ "ok": false, "error": message })),
    )
        .into_response()
}

fn parse_body(
    state: &ChangelogState,
    body: Option<&Json<Value>>,
) -> Result<Map<String, Value>, Response> {
    let data = body
        .and_then(|Json(v)| v.as_object().cloned())
        .ok_or_else(|| err(400, "invalid JSON"))?;
    let token = data
        .get("token")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if token != state.token {
        return Err(err(401, "unauthorized"));
    }
    Ok(data)
}

fn utc_now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn build_embed(title: &str, content: &str, target: &str) -> Value {
    json!({
        "title": title,
        "description": content,
        "color": EMBED_COLOR,
        "timestamp": utc_now_iso(),
        "footer": { "text": if target == "twitch" { "Twitch Bot" } else { CHANGELOG_FOOTER } },
    })
}

fn channel_for_target(target: &str) -> Result<u64, ChangelogError> {
    match target {
        "all" => Ok(DEV_UPDATES_CHANNEL_ID),
        "twitch" => Ok(TWITCH_BOT_CHANNEL_ID),
        _ => Err(ChangelogError::BadRequest(
            "target must be one of {'all', 'twitch'}".to_string(),
        )),
    }
}

pub async fn publish_changelog(
    state: &ChangelogState,
    title: &str,
    content: &str,
    target: &str,
) -> Result<u64, ChangelogError> {
    let title = title.trim();
    let content = content.trim();
    let target = target.trim();
    if title.is_empty() || content.is_empty() {
        return Err(ChangelogError::BadRequest(
            "title and content required".to_string(),
        ));
    }
    let channel_id = channel_for_target(if target.is_empty() { "all" } else { target })?;
    let embed = build_embed(title, content, target);
    state
        .discord
        .send(channel_id, None, &[embed], false, None)
        .await?;
    Ok(channel_id)
}

fn parse_channel_id(raw: Option<&Value>) -> Result<Option<u64>, Response> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.as_u64().unwrap_or(0) > 0 => Ok(n.as_u64()),
        Some(Value::String(s)) if !s.trim().is_empty() => s
            .trim()
            .parse::<u64>()
            .map(Some)
            .map_err(|_| err(400, "channel_id must be an integer")),
        Some(Value::Number(_)) => Err(err(400, "channel_id must be an integer")),
        // Falsy Werte (0, "", false) zählen wie in Python als "nicht gesetzt"
        Some(Value::Bool(false)) => Ok(None),
        Some(_) => Err(err(400, "channel_id must be an integer")),
    }
}

pub const SERVER_ALERT_CHANNEL_ID: u64 = 1374364800817303632;
pub const SERVER_ALERT_PING_USER_ID: u64 = 662995601738170389;

/// `POST /alert` — Server-Health-Warnung vom Monitor (memwatch):
/// {token, title, content, level: warn|crit|ok}; warn/crit pingen den Admin.
async fn handle_alert(State(state): State<SharedChangelog>, body: Option<Json<Value>>) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(data) => data,
        Err(response) => return response,
    };
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let content = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let level = data
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("warn")
        .trim();
    let (icon, color) = match level {
        "warn" => ("⚠️", 0xFFA500),
        "crit" => ("🚨", 0xED4245),
        "ok" => ("✅", 0x57F287),
        _ => {
            return err(400, "level must be one of {'warn', 'crit', 'ok'}");
        }
    };
    if title.is_empty() || content.is_empty() {
        return err(400, "title and content required");
    }
    let description: String = content.chars().take(4096).collect();
    let embed = json!({
        "title": format!("{icon} {title}"),
        "description": description,
        "color": color,
        "timestamp": utc_now_iso(),
        "footer": { "text": "Server-Monitor" },
    });
    // warn/crit pingen den Admin (User-Mentions pingen ohne allowed_mentions per Default)
    let ping = matches!(level, "warn" | "crit").then(|| format!("<@{SERVER_ALERT_PING_USER_ID}>"));
    match state
        .discord
        .send(
            SERVER_ALERT_CHANNEL_ID,
            ping.as_deref(),
            &[embed],
            false,
            None,
        )
        .await
    {
        Ok(_) => Json(json!({ "ok": true, "channel_id": SERVER_ALERT_CHANNEL_ID })).into_response(),
        Err(ChangelogError::ChannelNotFound(channel_id)) => {
            err(404, &format!("channel {channel_id} not found"))
        }
        Err(error) => {
            tracing::warn!(
                %error,
                channel_id = SERVER_ALERT_CHANNEL_ID,
                "Server-Alert-Post fehlgeschlagen"
            );
            err(500, &error.to_string())
        }
    }
}

/// `POST /changelog` — {token, title, content, target|channel_id}.
async fn handle_changelog(
    State(state): State<SharedChangelog>,
    body: Option<Json<Value>>,
) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let title = data
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let mut content = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let target = data
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("all")
        .trim();
    if title.is_empty() || content.is_empty() {
        return err(400, "title and content required");
    }

    let crew_radar = parse_crew_radar(data.get("crew_radar"));
    if crew_radar
        .as_ref()
        .is_some_and(|payload| payload.chatter_id.is_empty())
    {
        content.push_str("\n\n_(Keine Twitch-ID aufgelöst, Ban nur manuell möglich.)_");
    }

    let direct = match parse_channel_id(data.get("channel_id")) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let channel_id = match direct {
        Some(id) => id,
        None => match publish_changelog(&state, title, &content, target).await {
            Ok(channel_id) => {
                return Json(json!({ "ok": true, "channel_id": channel_id })).into_response();
            }
            Err(ChangelogError::BadRequest(message)) => return err(400, &message),
            Err(e) => {
                tracing::warn!(%e, "Changelog-Post fehlgeschlagen");
                return err(500, &e.to_string());
            }
        },
    };

    let embed = build_embed(title, &content, target);
    let components = match &crew_radar {
        Some(payload) => crew_radar_components(payload),
        None => spam_learning_components(&data),
    };
    match state
        .discord
        .send(channel_id, None, &[embed], false, components.as_ref())
        .await
    {
        Ok(message_id) => Json(json!({
            "ok": true,
            "channel_id": channel_id,
            "message_id": message_id,
        }))
        .into_response(),
        Err(e) => {
            tracing::warn!(%e, channel_id, "Changelog-Post fehlgeschlagen");
            err(500, &e.to_string())
        }
    }
}

struct CardAppend<'a> {
    channel_id: u64,
    message_id: u64,
    title: &'a str,
    content: &'a str,
    scam_verdict_id: i64,
    learn_review_id: Option<i64>,
}

fn parse_card_append(data: &Map<String, Value>) -> Option<CardAppend<'_>> {
    let snowflake = |key: &str| data.get(key)?.as_u64().filter(|id| *id > 0);
    Some(CardAppend {
        channel_id: snowflake("channel_id")?,
        message_id: snowflake("message_id")?,
        title: Some(data.get("title")?.as_str()?.trim()).filter(|t| !t.is_empty())?,
        content: data.get("content")?.as_str()?.trim(),
        scam_verdict_id: data.get("scam_verdict_id")?.as_i64().filter(|id| *id > 0)?,
        learn_review_id: parse_review_id(data.get("learn_review_id"))?,
    })
}

fn append_section(existing: &str, title: &str, content: &str) -> String {
    let section: String = format!("**{title}**\n{content}")
        .chars()
        .take(EMBED_DESCRIPTION_LIMIT)
        .collect();
    let room = EMBED_DESCRIPTION_LIMIT.saturating_sub(section.chars().count() + 2);
    if existing.is_empty() || room == 0 {
        return section;
    }
    if existing.chars().count() <= room {
        return format!("{existing}\n\n{section}");
    }
    let kept: String = existing.chars().take(room - 1).collect();
    format!("{kept}…\n\n{section}")
}

fn joined_card_components(scam_verdict_id: i64, learn_review_id: Option<i64>) -> Value {
    let mut buttons = vec![json!({
        "type": 2,
        "style": 4,
        "label": "Rückgängig",
        "custom_id": format!("{SCAM_REVOKE_PREFIX}{scam_verdict_id}"),
    })];
    if let Some(review_id) = learn_review_id {
        buttons.push(json!({
            "type": 2,
            "style": 4,
            "label": "Als Spam korrigieren",
            "custom_id": format!("{SPAM_LEARNING_PREFIX}learn-review:{review_id}:{scam_verdict_id}"),
        }));
    }
    json!([{ "type": 1, "components": buttons }])
}

async fn append_to_card(
    state: &ChangelogState,
    card: &CardAppend<'_>,
) -> Result<(), ChangelogError> {
    let mut message = state
        .discord
        .fetch_message(card.channel_id, card.message_id)
        .await?;
    let no_embed = || ChangelogError::Discord("message has no embed".to_string());
    let embeds = message
        .get_mut("embeds")
        .and_then(Value::as_array_mut)
        .ok_or_else(no_embed)?;
    let first = embeds
        .first_mut()
        .and_then(Value::as_object_mut)
        .ok_or_else(no_embed)?;
    let existing = first
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let description = append_section(existing, card.title, card.content);
    first.insert("description".into(), Value::String(description));
    let components = joined_card_components(card.scam_verdict_id, card.learn_review_id);
    state
        .discord
        .edit_message(card.channel_id, card.message_id, embeds, &components)
        .await
}

async fn handle_append(
    State(state): State<SharedChangelog>,
    body: Option<Json<Value>>,
) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(data) => data,
        Err(response) => return response,
    };
    let Some(card) = parse_card_append(&data) else {
        return err(
            400,
            "channel_id, message_id, title, content, scam_verdict_id required",
        );
    };
    match append_to_card(&state, &card).await {
        Ok(()) => Json(json!({
            "ok": true,
            "channel_id": card.channel_id,
            "message_id": card.message_id,
        }))
        .into_response(),
        Err(e) => {
            tracing::warn!(%e, channel_id = card.channel_id, message_id = card.message_id,
                "Kartenergänzung fehlgeschlagen");
            err(500, &e.to_string())
        }
    }
}

/// `POST /changelog/rich` — mehrere Embeds in EINER Nachricht.
async fn handle_rich(State(state): State<SharedChangelog>, body: Option<Json<Value>>) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let Some(sections) = data
        .get("sections")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
    else {
        return err(400, "sections required");
    };
    if sections.len() > 10 {
        return err(400, "max 10 sections");
    }
    let target = data
        .get("target")
        .and_then(Value::as_str)
        .unwrap_or("all")
        .trim();
    let channel_id = match parse_channel_id(data.get("channel_id")) {
        Ok(Some(id)) => id,
        Ok(None) => {
            if target == "twitch" {
                TWITCH_BOT_CHANNEL_ID
            } else {
                DEV_UPDATES_CHANNEL_ID
            }
        }
        Err(resp) => return resp,
    };

    // Alte Nachricht ersetzen (best effort, wie das Original)
    if let Some(replace_id) = data
        .get("replace_message_id")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .filter(|v| *v > 0)
    {
        if let Err(e) = state.discord.delete_message(channel_id, replace_id).await {
            tracing::warn!(%e, replace_id, "rich-changelog: alte Nachricht nicht löschbar");
        }
    }

    let footer = if target == "twitch" {
        "Twitch Bot"
    } else {
        CHANGELOG_FOOTER
    };
    let mut embeds = Vec::new();
    let valid_sections: Vec<(&str, String)> = sections
        .iter()
        .filter_map(|sec| {
            let title = sec
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            let content = sec
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            (!content.is_empty()).then_some((title, content))
        })
        .collect();
    for (i, (title, content)) in valid_sections.iter().enumerate() {
        let mut embed = Map::new();
        if !title.is_empty() {
            embed.insert("title".into(), json!(title));
        }
        let description: String = content.chars().take(4096).collect();
        embed.insert("description".into(), json!(description));
        embed.insert("color".into(), json!(EMBED_COLOR));
        if i == valid_sections.len() - 1 {
            embed.insert("footer".into(), json!({ "text": footer }));
            embed.insert("timestamp".into(), json!(utc_now_iso()));
        }
        embeds.push(Value::Object(embed));
    }
    if embeds.is_empty() {
        return err(400, "no valid sections");
    }

    let role_ping = data
        .get("role_ping_id")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .filter(|v| *v > 0);
    let content = role_ping.map(|id| format!("<@&{id}>"));

    match state
        .discord
        .send(
            channel_id,
            content.as_deref(),
            &embeds,
            role_ping.is_some(),
            None,
        )
        .await
    {
        Ok(message_id) => Json(json!({
            "ok": true,
            "channel_id": channel_id,
            "message_id": message_id,
        }))
        .into_response(),
        Err(ChangelogError::ChannelNotFound(id)) => err(404, &format!("channel {id} not found")),
        Err(e) => {
            tracing::warn!(%e, channel_id, "rich-changelog fehlgeschlagen");
            err(500, &e.to_string())
        }
    }
}

/// `POST /highlight-clips` — Übersicht-Embed + Clips als Datei-Anhänge.
async fn handle_highlights(
    State(state): State<SharedChangelog>,
    body: Option<Json<Value>>,
) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let channel_id = data
        .get("channel_id")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .unwrap_or(0);
    let streamer = data
        .get("streamer_login")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let match_id = data
        .get("match_id")
        .and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        })
        .unwrap_or(0);
    if channel_id == 0 || streamer.is_empty() || match_id == 0 {
        return err(400, "channel_id, streamer_login, match_id required");
    }
    let empty = Vec::new();
    let events = data
        .get("events")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let clip_paths = data
        .get("clip_paths")
        .and_then(Value::as_array)
        .unwrap_or(&empty);

    let header = json!({
        "title": format!("Highlights — {streamer} (Match #{match_id})"),
        "description": format!("{} Clip(s)", clip_paths.len()),
        "color": 0xE67E22,
        "timestamp": utc_now_iso(),
    });
    if let Err(e) = state
        .discord
        .send(channel_id, None, &[header], false, None)
        .await
    {
        if matches!(e, ChangelogError::ChannelNotFound(_)) {
            return err(404, &format!("channel {channel_id} not found"));
        }
        tracing::warn!(%e, channel_id, "Highlight-Header-Post fehlgeschlagen");
        return err(500, &e.to_string());
    }

    for (event, clip_path) in events.iter().zip(clip_paths.iter()) {
        let Some(path_str) = clip_path.as_str() else {
            continue;
        };
        let path = Path::new(path_str);
        let size_ok = std::fs::metadata(path)
            .map(|m| m.len() <= MAX_FILE_BYTES)
            .unwrap_or(false);
        if !size_ok {
            continue;
        }
        let label = event
            .get("label")
            .or_else(|| event.get("event_type"))
            .and_then(Value::as_str)
            .unwrap_or("Clip");
        if let Err(e) = state
            .discord
            .send_file(channel_id, &format!("**{streamer}** — {label}"), path)
            .await
        {
            tracing::warn!(%e, ?path, "Highlight-Clip-Upload fehlgeschlagen");
        }
    }

    Json(json!({ "ok": true, "clips_sent": clip_paths.len() })).into_response()
}

/// `POST /discord/messages` — lokale Lese-API.
async fn handle_fetch_messages(
    State(state): State<SharedChangelog>,
    body: Option<Json<Value>>,
) -> Response {
    let data = match parse_body(&state, body.as_ref()) {
        Ok(d) => d,
        Err(resp) => return resp,
    };
    let channel_id = match data.get("channel_id") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => match s.trim().parse::<u64>() {
            Ok(v) => v,
            Err(_) => return err(400, "channel_id must be an integer"),
        },
        _ => 0,
    };
    if channel_id == 0 {
        return err(400, "channel_id required");
    }

    let message_id = data.get("message_id").and_then(|v| match v {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    });

    let result = if let Some(message_id) = message_id {
        state
            .discord
            .fetch_message(channel_id, message_id)
            .await
            .map(|m| vec![m])
    } else {
        let limit = data
            .get("limit")
            .and_then(|v| match v {
                Value::Number(n) => n.as_u64(),
                Value::String(s) => s.trim().parse::<u64>().ok(),
                _ => None,
            })
            .unwrap_or(1)
            .min(100) as u8;
        let before_id = data.get("before_id").and_then(|v| match v {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        });
        state
            .discord
            .fetch_history(channel_id, limit, before_id)
            .await
    };

    match result {
        Ok(messages) => Json(json!({ "ok": true, "messages": messages })).into_response(),
        Err(ChangelogError::ChannelNotFound(id)) => err(404, &format!("channel {id} not found")),
        Err(e) => err(500, &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use std::sync::Mutex;
    use tower::ServiceExt;

    type SentMessage = (u64, Option<String>, Vec<Value>, Option<Value>);

    /// Mock: zeichnet Sends auf, simuliert unbekannte Kanäle.
    type EditedMessage = (u64, u64, Vec<Value>, Value);

    struct MockDiscord {
        sent: Mutex<Vec<SentMessage>>,
        edited: Mutex<Vec<EditedMessage>>,
    }

    #[async_trait::async_trait]
    impl ChangelogDiscord for MockDiscord {
        async fn send(
            &self,
            channel_id: u64,
            content: Option<&str>,
            embeds: &[Value],
            _mention_roles: bool,
            components: Option<&Value>,
        ) -> Result<u64, ChangelogError> {
            if channel_id == 404 {
                return Err(ChangelogError::ChannelNotFound(channel_id));
            }
            self.sent.lock().expect("mock lock").push((
                channel_id,
                content.map(str::to_string),
                embeds.to_vec(),
                components.cloned(),
            ));
            Ok(999)
        }
        async fn delete_message(&self, _c: u64, _m: u64) -> Result<(), ChangelogError> {
            Ok(())
        }
        async fn edit_message(
            &self,
            channel_id: u64,
            message_id: u64,
            embeds: &[Value],
            components: &Value,
        ) -> Result<(), ChangelogError> {
            if message_id == 500 {
                return Err(ChangelogError::Discord("edit failed".to_string()));
            }
            self.edited.lock().expect("mock lock").push((
                channel_id,
                message_id,
                embeds.to_vec(),
                components.clone(),
            ));
            Ok(())
        }
        async fn send_file(&self, _c: u64, _t: &str, _p: &Path) -> Result<(), ChangelogError> {
            Ok(())
        }
        async fn fetch_message(&self, _c: u64, m: u64) -> Result<Value, ChangelogError> {
            if m == 404 {
                return Ok(json!({ "id": m, "embeds": [] }));
            }
            Ok(json!({ "id": m, "embeds": [
                { "title": "Erste Karte", "description": "Alt", "footer": { "text": "F" } },
            ] }))
        }
        async fn fetch_history(
            &self,
            _c: u64,
            limit: u8,
            _b: Option<u64>,
        ) -> Result<Vec<Value>, ChangelogError> {
            Ok(vec![json!({ "id": 1 }); limit as usize])
        }
    }

    fn test_app() -> (Router, Arc<MockDiscord>) {
        let mock = Arc::new(MockDiscord {
            sent: Mutex::new(Vec::new()),
            edited: Mutex::new(Vec::new()),
        });
        let state = ChangelogState::new(mock.clone(), Some("test-token".to_string()));
        (router(state), mock)
    }

    fn test_state() -> (SharedChangelog, Arc<MockDiscord>) {
        let mock = Arc::new(MockDiscord {
            sent: Mutex::new(Vec::new()),
            edited: Mutex::new(Vec::new()),
        });
        (
            ChangelogState::new(mock.clone(), Some("test-token".to_string())),
            mock,
        )
    }

    fn append_body(message_id: u64, learn_review_id: Option<i64>) -> Value {
        json!({
            "token": "test-token",
            "channel_id": 7,
            "message_id": message_id,
            "title": "Scam-Wächter",
            "content": "Gebannt",
            "scam_verdict_id": 1738,
            "learn_review_id": learn_review_id,
        })
    }

    #[tokio::test]
    async fn append_ergaenzt_die_karte_und_setzt_die_buttons() {
        for (learn, ids) in [
            (None, vec!["scam-revoke:1738"]),
            (
                Some(104),
                vec!["scam-revoke:1738", "spam-learning:learn-review:104:1738"],
            ),
        ] {
            let (app, mock) = test_app();
            let (status, _) = post_json(app, "/changelog/append", append_body(3, learn)).await;
            assert_eq!(status, 200);
            let edited = mock.edited.lock().expect("mock lock");
            let (channel_id, message_id, embeds, components) = &edited[0];
            assert_eq!((*channel_id, *message_id), (7, 3));
            assert_eq!(embeds[0]["title"], "Erste Karte");
            assert_eq!(embeds[0]["footer"]["text"], "F");
            assert_eq!(embeds[0]["description"], "Alt\n\n**Scam-Wächter**\nGebannt");
            let got: Vec<&str> = components[0]["components"]
                .as_array()
                .expect("buttons")
                .iter()
                .filter_map(|button| button["custom_id"].as_str())
                .collect();
            assert_eq!(got, ids);
        }
    }

    #[tokio::test]
    async fn append_meldet_fehlschlag_ohne_2xx() {
        for message_id in [404, 500] {
            let (app, mock) = test_app();
            let (status, _) =
                post_json(app, "/changelog/append", append_body(message_id, None)).await;
            assert_eq!(status, 500);
            assert!(mock.edited.lock().expect("mock lock").is_empty());
        }
    }

    #[test]
    fn langer_alttext_wird_gekuerzt_und_der_neue_abschnitt_bleibt() {
        let joined = append_section(&"ä".repeat(4096), "Neu", "Inhalt");
        assert_eq!(joined.chars().count(), EMBED_DESCRIPTION_LIMIT);
        assert!(joined.ends_with("…\n\n**Neu**\nInhalt"));
    }

    async fn post_json(app: Router, path: &str, body: Value) -> (u16, Value) {
        let response = app
            .oneshot(
                Request::post(path)
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    #[tokio::test]
    async fn token_pflicht() {
        let (app, _) = test_app();
        let (status, body) = post_json(
            app,
            "/changelog",
            json!({"token": "falsch", "title": "T", "content": "C"}),
        )
        .await;
        assert_eq!(status, 401);
        assert_eq!(body["error"], "unauthorized");
    }

    #[tokio::test]
    async fn einfacher_changelog_landet_im_dev_kanal() {
        let (app, mock) = test_app();
        let (status, body) = post_json(
            app,
            "/changelog",
            json!({"token": "test-token", "title": "T", "content": "C"}),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        assert_eq!(body["channel_id"], DEV_UPDATES_CHANNEL_ID);
        let sent = mock.sent.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, DEV_UPDATES_CHANNEL_ID);
        assert!(sent[0].3.is_none());
    }

    #[tokio::test]
    async fn changelog_embed_traegt_das_community_branding() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({"token": "test-token", "title": "Titel", "content": "C"}),
        )
        .await;
        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        let embed = &sent[0].2[0];
        assert_eq!(embed["color"], 0xC8A86B, "Gold, nicht Discord-Blurple");
        assert_eq!(embed["title"], "Titel", "kein Unicode-Präfix im Titel");
        assert_eq!(embed["footer"]["text"], "Deutsche Deadlock Community");
    }

    #[tokio::test]
    async fn crew_radar_mit_chatter_id_baut_ban_button() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Crew-Guard",
                "content": "x",
                "crew_radar": {
                    "v": 1,
                    "login": "sieg_deutschland",
                    "chatter_id": "1509530433",
                    "channel": "dehackxas",
                    "style_score": 13,
                    "verdict": "clean",
                    "notify_only": false,
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        let button = &sent[0].3.as_ref().expect("components")[0]["components"][0];
        assert_eq!(button["label"], "Auf globale Banliste");
        assert_eq!(button["style"], 4);
        assert_eq!(button["custom_id"], "crew_ban:1509530433:sieg_deutschland");
    }

    #[tokio::test]
    async fn crew_radar_notify_only_baut_keinen_ban_button() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Crew-Guard",
                "content": "x",
                "crew_radar": {
                    "v": 1,
                    "login": "sieg_deutschland",
                    "chatter_id": "1509530433",
                    "notify_only": true,
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        assert!(sent[0].3.is_none());
    }

    #[tokio::test]
    async fn crew_radar_ohne_chatter_id_baut_hinweis_statt_button() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Crew-Guard",
                "content": "x",
                "crew_radar": {
                    "v": 1,
                    "login": "sieg_deutschland",
                    "chatter_id": "",
                    "channel": "dehackxas",
                    "style_score": 13,
                    "verdict": "clean",
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        assert!(sent[0].3.is_none());
        assert_eq!(
            sent[0].2[0]["description"],
            "x\n\n_(Keine Twitch-ID aufgelöst, Ban nur manuell möglich.)_"
        );
    }

    #[tokio::test]
    async fn crew_radar_custom_id_kuerzt_nur_login_auf_hundert_zeichen() {
        let chatter_id = "1".repeat(40);
        let login = "a".repeat(60);
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Crew-Guard",
                "content": "x",
                "crew_radar": { "v": 1, "login": login, "chatter_id": chatter_id },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        let custom_id = sent[0].3.as_ref().expect("components")[0]["components"][0]["custom_id"]
            .as_str()
            .expect("custom_id");
        assert!(custom_id.chars().count() <= 100);
        assert!(custom_id.starts_with(&format!("crew_ban:{chatter_id}:")));
        assert_eq!(custom_id.chars().count(), 100);
    }

    #[tokio::test]
    async fn spam_learning_v2_mit_gelerntem_muster_baut_korrektur_button() {
        let (app, mock) = test_app();
        let (status, body) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Spam bestätigt",
                "content": "x",
                "spam_learning": {
                    "v": 2,
                    "verdict": "spam",
                    "ai_reason": "Viewer-Bot-Werbung",
                    "learned": [{"table": "spam", "id": 123, "pattern": "eballo.com"}],
                    "learn_pattern": null,
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        assert_eq!(body["ok"], true);
        let sent = mock.sent.lock().expect("lock");
        let components = sent[0].3.as_ref().expect("components");
        let button = &components[0]["components"][0];
        assert_eq!(button["label"], "Als harmlos korrigieren");
        assert_eq!(button["custom_id"], "spam-learning:correct:spam:123");
        assert_eq!(
            components[0]["components"]
                .as_array()
                .expect("spam action row components")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn spam_learning_v2_review_id_reist_im_korrektur_button() {
        for (review_id, expected) in [
            (json!(456), Some("spam-learning:correct:spam:123:456")),
            (json!(null), Some("spam-learning:correct:spam:123")),
            (json!(0), None),
            (json!(-4), None),
            (json!("456"), None),
        ] {
            let (app, mock) = test_app();
            let (status, _) = post_json(
                app,
                "/changelog",
                json!({
                    "token": "test-token",
                    "channel_id": "42",
                    "title": "Spam bestätigt",
                    "content": "x",
                    "spam_learning": {
                        "v": 2,
                        "verdict": "spam",
                        "learned": [{"table": "spam", "id": 123, "pattern": "eballo.com"}],
                        "review_id": review_id,
                    },
                }),
            )
            .await;

            assert_eq!(status, 200);
            let sent = mock.sent.lock().expect("lock");
            let custom_id = sent[0]
                .3
                .as_ref()
                .and_then(|components| components[0]["components"][0]["custom_id"].as_str());
            assert_eq!(custom_id, expected, "review_id {review_id}");
        }
    }

    async fn sent_spam_button(spam_learning: Value) -> Option<String> {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Verdächtige Nachricht",
                "content": "x",
                "spam_learning": spam_learning,
            }),
        )
        .await;
        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        sent[0].3.as_ref().and_then(|components| {
            components[0]["components"][0]["custom_id"]
                .as_str()
                .map(str::to_string)
        })
    }

    #[tokio::test]
    async fn spam_learning_v2_review_id_ersetzt_das_gekuerzte_muster() {
        for (verdict, learned, review_id, pattern, expected) in [
            (
                "safe",
                json!([]),
                Some(456),
                Some("aha, so sammelt man"),
                Some("spam-learning:learn-review:456"),
            ),
            (
                "safe",
                json!([]),
                Some(456),
                None,
                Some("spam-learning:learn-review:456"),
            ),
            (
                "safe",
                json!([]),
                None,
                Some("aha, so sammelt man"),
                Some("spam-learning:learn:aha, so sammelt man"),
            ),
            (
                "spam",
                json!([]),
                Some(456),
                Some("aha, so sammelt man"),
                Some("spam-learning:safe-review:456"),
            ),
            (
                "spam",
                json!([]),
                Some(456),
                None,
                Some("spam-learning:safe-review:456"),
            ),
            (
                "spam",
                json!([]),
                None,
                Some("aha, so sammelt man"),
                Some("spam-learning:safe:aha, so sammelt man"),
            ),
            ("spam", json!([]), None, None, None),
            (
                "spam",
                json!([{ "table": "spam", "id": 123, "pattern": "x" }]),
                Some(456),
                None,
                Some("spam-learning:correct:spam:123:456"),
            ),
        ] {
            let custom_id = sent_spam_button(json!({
                "v": 2,
                "verdict": verdict,
                "learned": learned,
                "review_id": review_id,
                "learn_pattern": pattern.filter(|_| verdict != "spam"),
                "safe_feedback_pattern": pattern.filter(|_| verdict == "spam"),
            }))
            .await;
            assert_eq!(custom_id.as_deref(), expected, "{verdict} {review_id:?}");
        }
    }

    #[test]
    fn spam_learning_harmlos_mit_gelerntem_muster_bietet_beide_richtungen() {
        for (review_id, expected) in [
            (
                Some(456),
                [
                    "spam-learning:learn-review:456",
                    "spam-learning:correct:spam:123:456",
                ],
            ),
            (
                None,
                [
                    "spam-learning:learn:aha, so sammelt man",
                    "spam-learning:correct:spam:123",
                ],
            ),
        ] {
            for verdict in ["safe", "error", "skipped"] {
                let data = json!({"spam_learning": {
                    "v": 2,
                    "verdict": verdict,
                    "learned": [{"table": "spam", "id": 123, "pattern": "x"}],
                    "review_id": review_id,
                    "learn_pattern": "aha, so sammelt man",
                }});
                let components =
                    spam_learning_components(data.as_object().expect("data")).expect("row");
                let ids = [0, 1].map(|index| {
                    components[0]["components"][index]["custom_id"]
                        .as_str()
                        .expect("custom_id")
                        .to_string()
                });
                assert_eq!(ids, expected, "{verdict}");
            }
        }
        let data = json!({"spam_learning": {
            "v": 2,
            "verdict": "safe",
            "learned": [{"table": "spam", "id": 123, "pattern": "x"}],
        }});
        let components = spam_learning_components(data.as_object().expect("data")).expect("row");
        assert_eq!(
            components[0]["components"][0]["custom_id"],
            "spam-learning:correct:spam:123"
        );
        assert!(components[0]["components"][1].is_null());
    }

    #[tokio::test]
    async fn spam_learning_v2_harmlos_baut_spam_korrektur_button() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Verdächtige Nachricht",
                "content": "x",
                "spam_learning": {
                    "v": 2,
                    "verdict": "safe",
                    "ai_reason": "normales Gespräch",
                    "learned": [],
                    "learn_pattern": "aha, so sammelt man also viewer Kappa",
                    "safe_feedback_pattern": null,
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        let components = sent[0].3.as_ref().expect("components");
        let button = &components[0]["components"][0];
        assert_eq!(button["label"], "Als Spam korrigieren");
        assert_eq!(
            button["custom_id"],
            "spam-learning:learn:aha, so sammelt man also viewer Kappa"
        );
    }

    #[tokio::test]
    async fn spam_learning_v2_spam_ohne_row_nutzt_exakten_safe_fallback() {
        let (app, mock) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Verdächtige Nachricht",
                "content": "x",
                "spam_learning": {
                    "v": 2,
                    "verdict": "spam",
                    "learned": [],
                    "learn_pattern": null,
                    "safe_feedback_pattern": "@user viewer kappa x",
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        let components = sent[0].3.as_ref().expect("components");
        let button = &components[0]["components"][0];
        assert_eq!(button["label"], "Als harmlos korrigieren");
        assert_eq!(
            button["custom_id"],
            "spam-learning:safe:@user viewer kappa x"
        );
    }

    #[tokio::test]
    async fn spam_learning_v2_zu_langer_safe_fallback_baut_keinen_button() {
        let (app, mock) = test_app();
        let overlong = "x".repeat(79);
        let (status, _) = post_json(
            app,
            "/changelog",
            json!({
                "token": "test-token",
                "channel_id": "42",
                "title": "Verdächtige Nachricht",
                "content": "x",
                "spam_learning": {
                    "v": 2,
                    "verdict": "spam",
                    "learned": [],
                    "learn_pattern": null,
                    "safe_feedback_pattern": overlong,
                },
            }),
        )
        .await;

        assert_eq!(status, 200);
        let sent = mock.sent.lock().expect("lock");
        assert!(sent[0].3.is_none(), "kein gekürzter Safe-Button erwartet");
    }

    #[tokio::test]
    async fn spam_learning_v1_und_ohne_muster_baut_keine_buttons() {
        // Altes v1-Format (kein v-Feld) → ignorieren; v2 ohne learned und ohne
        // learn_pattern → ebenfalls keine Buttons.
        for spam_learning in [
            json!({"pattern": "abcdef", "pattern_type": "phrase"}),
            json!({"v": 2, "verdict": "skipped", "learned": [], "learn_pattern": null}),
            // Unbrauchbarer learned-Eintrag (String-ID) → GANZE Payload weg,
            // auch wenn ein learn_pattern da wäre (kein Fallback-Button).
            json!({"v": 2, "verdict": "spam",
                   "learned": [{"table": "spam", "id": "123", "pattern": "x"}],
                   "learn_pattern": "eballo.com kaufen"}),
        ] {
            let (app, mock) = test_app();
            let (status, _) = post_json(
                app,
                "/changelog",
                json!({
                    "token": "test-token",
                    "channel_id": "42",
                    "title": "T",
                    "content": "x",
                    "spam_learning": spam_learning,
                }),
            )
            .await;
            assert_eq!(status, 200);
            let sent = mock.sent.lock().expect("lock");
            assert!(sent[0].3.is_none(), "keine Buttons erwartet");
        }
    }

    #[tokio::test]
    async fn twitch_target_und_validierung() {
        let (app, _) = test_app();
        let (status, body) = post_json(
            app.clone(),
            "/changelog",
            json!({"token": "test-token", "title": "T", "content": "C", "target": "twitch"}),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["channel_id"], TWITCH_BOT_CHANNEL_ID);

        let (status, _) = post_json(
            app.clone(),
            "/changelog",
            json!({"token": "test-token", "title": "T", "content": "C", "target": "quatsch"}),
        )
        .await;
        assert_eq!(status, 400);

        let (status, _) = post_json(
            app,
            "/changelog",
            json!({"token": "test-token", "title": "", "content": "C"}),
        )
        .await;
        assert_eq!(status, 400);
    }

    #[tokio::test]
    async fn slash_publish_nutzt_http_changelog_publish_pfad() {
        let (state, mock) = test_state();
        let channel_id = publish_changelog(&state, "T", "C", "twitch")
            .await
            .expect("publish");

        assert_eq!(channel_id, TWITCH_BOT_CHANNEL_ID);
        let sent = mock.sent.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, TWITCH_BOT_CHANNEL_ID);
    }

    #[tokio::test]
    async fn rich_changelog_mit_sections() {
        let (app, mock) = test_app();
        let (status, body) = post_json(
            app,
            "/changelog/rich",
            json!({
                "token": "test-token",
                "sections": [
                    {"title": "A", "content": "Inhalt A"},
                    {"title": "B", "content": ""},
                    {"title": "C", "content": "Inhalt C"},
                ],
                "role_ping_id": 42,
            }),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["message_id"], 999);
        let sent = mock.sent.lock().expect("lock");
        // Leere Section B übersprungen → 2 Embeds, Role-Ping im Content
        assert_eq!(sent[0].2.len(), 2);
        assert_eq!(sent[0].1.as_deref(), Some("<@&42>"));
    }

    #[tokio::test]
    async fn rich_kanal_nicht_gefunden() {
        let (app, _) = test_app();
        let (status, _) = post_json(
            app,
            "/changelog/rich",
            json!({
                "token": "test-token",
                "channel_id": 404,
                "sections": [{"title": "A", "content": "x"}],
            }),
        )
        .await;
        assert_eq!(status, 404);
    }

    #[tokio::test]
    async fn fetch_messages_einzeln_und_history() {
        let (app, _) = test_app();
        let (status, body) = post_json(
            app.clone(),
            "/discord/messages",
            json!({"token": "test-token", "channel_id": 7, "message_id": 123}),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["messages"][0]["id"], 123);

        let (status, body) = post_json(
            app,
            "/discord/messages",
            json!({"token": "test-token", "channel_id": 7, "limit": 3}),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(body["messages"].as_array().map(Vec::len), Some(3));
    }
}
