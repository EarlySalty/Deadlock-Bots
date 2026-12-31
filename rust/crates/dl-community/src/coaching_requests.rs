//! Coaching-Anfragen — Website-getriebener Einstieg mit Resten aus dem
//! früheren `cogs/coaching_panel.py`/`cogs/coaching_request.py`-Port.
//!
//! Das Panel verweist inzwischen per Link-Button auf die Coaching-Website.
//! Der Discord-interne Anfrage-/Analyse-/Rollen-Flow wird für neue Anfragen
//! bewusst nicht mehr gestartet.
//!
//! Die Feedback-Umfrage (`coaching_survey`) ist hier mit portiert: ein
//! 60-s-Poll plus ein Voice-Event-Listener erkennen das Ende einer Session
//! (User + Coach nicht mehr im selben Coaching-VC), vergeben die Reward-Rolle,
//! nehmen die Active-Rolle weg und schicken die Survey-DM.
//!
//! Dokumentierte Lücken: Website-Spiegelung der Sessions und der
//! Rollen-Ablauf-Manager (coaching_role_manager) — laufen vorerst in Python
//! weiter. Die beiden Owner-only-Slash-Befehle des Survey-Cogs
//! (`coaching-survey-senden`, `coaching-session-beenden`) sind manuelle
//! Overrides des Automatik-Flows und bleiben vorerst aus.

use dl_discord::{FeatureKey, Scope};
use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike};
use chrono_tz::Europe::Berlin;
use dl_ai::TextGenerator;
use dl_bridges::card_action::{ActionClaim, ActionGuardState};
use dl_central_db::kv;
use dl_discord::{
    BridgeInteraction, BridgeReply, CommandSpec, InteractionHandler, InteractionRouter,
};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::db::{
    advisory_lock, i64_to_i32, pg_i64_to_u64, u64_to_i64, unix_from_utc, utc_from_unix,
};

mod claim;
mod coach_followups;
mod completion;
mod deadline_runner;
mod effect_attempts;
mod erasure;
mod flow;
mod future_only;
mod launch;
mod reconcile;
mod thread_card;

pub use future_only::{activate_future_only, future_only_active, FUTURE_ONLY_STEP};
pub use launch::{launch_shadow, LaunchStepOutcome, LAUNCH_STEPS};

use crate::coaching_rework::suggestion_log::COACH_DISCORD_ID_SQL;
use coach_followups::{after_launch_sql, new_flow_sql};
use flow::{card_components, CardLocation};

pub const COACHING_PANEL_CHANNEL_ID: u64 = 1494373349944459355;
pub const COACH_ROLE_ID: u64 = 1494372744286965941;
pub const COACHING_ACTIVE_ROLE_ID: u64 = 1371929762913587292;
pub const COACHING_REWARD_ROLE_ID: u64 = 1500793970714873927;
pub const REQUEST_CHANNEL_ID: u64 = 1461682293105229979;
pub const COACH_CHAT_CHANNEL_ID: u64 = 1500821907031724193;
pub const COACHING_REQUESTS_CHANNEL_ID: u64 = 1576601921542688828;
/// Kategorie der Coaching-Voice-Channels (`settings.coaching_voice_category_id`).
pub const COACHING_VOICE_CATEGORY_ID: u64 = 1459526231686119600;
/// Feedback-Kanal, auf den die Survey-DM verlinkt (`coaching_feedback_channel_id`).
pub const COACHING_FEEDBACK_CHANNEL_ID: u64 = 1494756126644895885;
/// Reward-Rolle gilt 5 Tage (wie Python: `5 * 24 * 60 * 60`).
pub const REWARD_ROLE_DURATION_SECS: i64 = 5 * 24 * 60 * 60;
pub const OWNER_EXCLUDE_ID: u64 = 662995601738170389;
pub const CLAIM_RESERVATION_HOURS: i64 = 24;
pub const ROLE_EXPIRY_HOURS: i64 = 168;
const VOICE_SEPARATION_SECS: i64 = 600;
pub const COACHING_WEBSITE_URL: &str = "https://deutsche-deadlock-community.de/coaching";
pub const COACHING_WEBSITE_CTA_TEXT: &str = "👉 **Bereit loszulegen?** Stell deine Coaching-Anfrage direkt über den Button unten auf unserer Website — dort füllst du in einer Minute alles aus, der Rest läuft von selbst.";
pub const COACHING_WEBSITE_BUTTON_LABEL: &str = "Coaching-Anfrage starten";
pub const COACHING_WEBSITE_OPEN_BUTTON_LABEL: &str = "Auf der Website öffnen";
const PANEL_KV_NS: &str = "coaching";
const PANEL_KV_KEY: &str = "panel_message_id";
const PANEL_PENDING_KV_KEY: &str = "panel_post_pending_since";
const COACHING_REQUESTS_ID_LOCK: i64 = 0x4451_0008_0004_0002;

// ── Pure Bausteine ─────────────────────────────────────────────────────────

pub fn normalize_inline(value: &str, fallback: &str, limit: usize) -> String {
    let cleaned: String = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = if cleaned.is_empty() {
        fallback
    } else {
        &cleaned
    };
    if base.chars().count() <= limit {
        base.to_string()
    } else {
        let cut: String = base.chars().take(limit.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

const MAX_SLOT_LINES: usize = 8;
const MAX_SLOT_CHARS: usize = 700;
const MAX_SLOT_NOTE_CHARS: usize = 80;

async fn new_flow_request_settled(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    website_request_id: &str,
) -> Result<bool, String> {
    let settled = sqlx::query_scalar::<_, bool>(
        r#"
        SELECT deadline_start_at IS NOT NULL
               AND (claimed_at IS NOT NULL
                    OR COALESCE(status, '') NOT IN ('pending', 'analyzed'))
          FROM coaching.requests
         WHERE website_request_id = $1
        "#,
    )
    .bind(website_request_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|err| err.to_string())?;
    Ok(settled.unwrap_or(false))
}

fn berlin_unix(date: NaiveDate, time: NaiveTime) -> Option<i64> {
    Berlin
        .from_local_datetime(&date.and_time(time))
        .earliest()
        .map(|moment| moment.timestamp())
}

fn parse_german_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%d.%m.%Y").ok()
}

fn parse_clock(value: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(value.trim(), "%H:%M").ok()
}

fn date_tag(date: NaiveDate) -> Option<String> {
    let noon = NaiveTime::from_hms_opt(12, 0, 0)?;
    berlin_unix(date, noon).map(|ts| format!("<t:{ts}:D>"))
}

fn split_note(value: &str) -> (&str, String) {
    match value.find(" (") {
        Some(index) if value.ends_with(')') => {
            let note =
                normalize_inline(&value[index + 2..value.len() - 1], "", MAX_SLOT_NOTE_CHARS);
            let note = if note.is_empty() {
                String::new()
            } else {
                format!(" ({note})")
            };
            (&value[..index], note)
        }
        _ => (value, String::new()),
    }
}

fn iso_slot(value: &str) -> Option<String> {
    ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|format| NaiveDateTime::parse_from_str(value, format).ok())
        .and_then(|slot| berlin_unix(slot.date(), slot.time().with_second(0)?))
        .map(|ts| format!("<t:{ts}:F>"))
}

fn window_slot(value: &str) -> Option<SlotPart> {
    let (date, times) = value.split_once(", ")?;
    let date = parse_german_date(date)?;
    let (from, to) = times.strip_suffix(" Uhr")?.split_once(" bis ")?;
    let start = berlin_unix(date, parse_clock(from)?)?;
    let end = berlin_unix(date, parse_clock(to)?)?;
    Some(SlotPart::Window {
        date,
        text: format!("<t:{start}:F> bis <t:{end}:t>"),
    })
}

fn day_slot(value: &str) -> Option<SlotPart> {
    let (dates, note) = split_note(value);
    let (first, last) = match dates.split_once(" bis ") {
        Some((first, last)) => (parse_german_date(first)?, parse_german_date(last)?),
        None => {
            let date = parse_german_date(dates)?;
            (date, date)
        }
    };
    let range = if first == last {
        date_tag(first)?
    } else {
        format!("{} bis {}", date_tag(first)?, date_tag(last)?)
    };
    Some(SlotPart::Day {
        first,
        last,
        text: format!("{range}{note}"),
    })
}

enum SlotPart {
    Window {
        date: NaiveDate,
        text: String,
    },
    Day {
        first: NaiveDate,
        last: NaiveDate,
        text: String,
    },
    Other(String),
}

impl SlotPart {
    fn text(&self) -> &str {
        match self {
            SlotPart::Window { text, .. } | SlotPart::Day { text, .. } | SlotPart::Other(text) => {
                text
            }
        }
    }

    fn is_covered_by(&self, windows: &BTreeSet<NaiveDate>) -> bool {
        match self {
            SlotPart::Day { first, last, .. } => {
                first <= last
                    && first
                        .iter_days()
                        .take_while(|day| day <= last)
                        .all(|day| windows.contains(&day))
            }
            SlotPart::Window { .. } | SlotPart::Other(_) => false,
        }
    }
}

fn classify_slot(part: &str) -> SlotPart {
    if let Some(text) = iso_slot(part) {
        return SlotPart::Other(text);
    }
    if let Some(window) = window_slot(part) {
        return window;
    }
    if let Some(day) = day_slot(part) {
        return day;
    }
    SlotPart::Other(normalize_inline(part, "", 160))
}

struct SlotSelection<'a> {
    lines: Vec<&'a str>,
    hidden: usize,
    windows: BTreeSet<NaiveDate>,
}

fn overflow_line(hidden: usize) -> String {
    format!("… und {hidden} weitere")
}

fn select_slot_lines<'a>(
    parts: &'a [SlotPart],
    covered: &BTreeSet<NaiveDate>,
) -> SlotSelection<'a> {
    let candidates: Vec<&SlotPart> = parts
        .iter()
        .filter(|part| !part.is_covered_by(covered))
        .collect();
    let reserve = overflow_line(candidates.len()).chars().count() + 1;
    let mut lines = Vec::new();
    let mut windows = BTreeSet::new();
    let mut used = 0;
    for (index, part) in candidates.iter().enumerate() {
        let text = part.text();
        let length = text.chars().count() + 1;
        let is_last = index + 1 == candidates.len();
        let needed = if is_last { length } else { length + reserve };
        if lines.len() >= MAX_SLOT_LINES || used + needed > MAX_SLOT_CHARS {
            break;
        }
        used += length;
        lines.push(text);
        if let SlotPart::Window { date, .. } = part {
            windows.insert(*date);
        }
    }
    SlotSelection {
        hidden: candidates.len() - lines.len(),
        lines,
        windows,
    }
}

fn render_slot_selection(selection: &SlotSelection<'_>) -> String {
    let mut lines: Vec<String> = selection
        .lines
        .iter()
        .map(|line| line.to_string())
        .collect();
    if selection.hidden > 0 {
        lines.push(overflow_line(selection.hidden));
    }
    lines.join("\n")
}

pub fn format_scheduled_slot_for_embed(value: &str) -> String {
    let parts: Vec<SlotPart> = value
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(classify_slot)
        .collect();
    let mut covered: BTreeSet<NaiveDate> = parts
        .iter()
        .filter_map(|part| match part {
            SlotPart::Window { date, .. } => Some(*date),
            SlotPart::Day { .. } | SlotPart::Other(_) => None,
        })
        .collect();
    for _ in 0..parts.len() {
        let selection = select_slot_lines(&parts, &covered);
        if selection.windows == covered {
            return render_slot_selection(&selection);
        }
        covered = selection.windows;
    }
    render_slot_selection(&select_slot_lines(&parts, &BTreeSet::new()))
}

fn slot_block(scheduled_slot: &str) -> String {
    let lines = format_scheduled_slot_for_embed(scheduled_slot);
    if lines.is_empty() {
        "📅 **Bevorzugter Slot** Nicht angegeben".to_string()
    } else if lines.contains('\n') {
        let bullets: Vec<String> = lines.lines().map(|line| format!("• {line}")).collect();
        format!("📅 **Bevorzugter Slot**\n{}", bullets.join("\n"))
    } else {
        format!("📅 **Bevorzugter Slot** {lines}")
    }
}

pub fn format_ai_summary(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return "Keine Analyse verfügbar.".to_string();
    }
    if trimmed.chars().count() <= 1024 {
        trimmed.to_string()
    } else {
        let cut: String = trimmed.chars().take(1023).collect();
        format!("{cut}…")
    }
}

fn combine_rank(rank: &str, subrank: &str) -> String {
    let rank = rank.trim();
    let subrank = subrank.trim();
    match (rank.is_empty(), subrank.is_empty()) {
        (true, true) => String::new(),
        (false, true) => rank.to_string(),
        (true, false) => subrank.to_string(),
        (false, false) => {
            if rank.split_whitespace().last() == Some(subrank) {
                rank.to_string()
            } else {
                format!("{rank} {subrank}")
            }
        }
    }
}

fn combine_games_hours(games_played: &str, hours_played: &str) -> String {
    let games_played = games_played.trim();
    let hours_played = hours_played.trim();
    match (games_played.is_empty(), hours_played.is_empty()) {
        (true, true) => String::new(),
        (false, true) => games_played.to_string(),
        (true, false) => hours_played.to_string(),
        (false, false) => format!("{games_played} / {hours_played}"),
    }
}

/// uuid4-Format aus Zufallsbytes (wie str(uuid.uuid4())).
pub fn new_session_id() -> String {
    let bytes: [u8; 16] = rand::random();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-4{:01x}{:02x}-{:01x}{:01x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6] & 0x0f,
        bytes[7],
        8 + (bytes[8] & 0x03),
        bytes[8] & 0x0f,
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

#[derive(sqlx::FromRow)]
struct ExpiringRole {
    bot_request_id: i32,
    discord_user_id: i64,
}

/// Parameter für `mirror_to_website` (entspricht den Keyword-Args von
/// Python `_mirror_to_website`). Nur `request_id` ist Pflicht; die Rest-Felder
/// kommen je nach Lebenszyklus-Punkt dazu (Claim/Cancel/Survey).
#[derive(Default)]
struct MirrorOpts {
    request_id: i64,
    assigned_coach_username: Option<String>,
    coach_discord_id: Option<u64>,
    coach_username: Option<String>,
    session_status: Option<String>,
    bot_session_id: Option<String>,
}

/// Roh-Zeile aus `coaching_requests` für die Website-Spiegelung.
struct MirrorRow {
    id: i64,
    website_request_id: Option<String>,
    discord_user_id: i64,
    discord_username: String,
    rank: String,
    subrank: String,
    hero: Option<String>,
    games_played: Option<String>,
    hours_played: Option<String>,
    availability: Option<String>,
    current_problems: Option<String>,
    ai_summary: String,
    status: String,
    assigned_coach_id: Option<String>,
    reserved_until: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct RequestData {
    pub id: i64,
    pub user_id: u64,
    pub username: String,
    pub rank: String,
    pub hero: String,
    pub games_played: String,
    pub scheduled_slot: String,
    pub current_problems: String,
    pub ai_summary: String,
}

#[derive(Debug, Clone)]
struct RequestCreatedNotification {
    website_request_id: String,
    coachee_id: String,
    discord_user_id: u64,
    discord_username: String,
    rank: String,
    subrank: String,
    hero: Option<String>,
    games_played: Option<String>,
    hours_played: Option<String>,
    availability: Option<String>,
    current_problems: Option<String>,
    preferred_coach_id: Option<String>,
    experience_key: Option<String>,
    time_keys: Option<Vec<String>>,
    steam_linked: Option<bool>,
}

struct RequestCreatedUpsert {
    local_request_id: i64,
    already_posted: bool,
}

impl RequestCreatedNotification {
    fn from_item(item: &Value) -> Result<Self, String> {
        Ok(Self {
            website_request_id: required_string(item, "request_id")?,
            coachee_id: required_string(item, "coachee_id")?,
            discord_user_id: required_u64(item, "discord_user_id")?,
            discord_username: optional_string(item, "discord_username").unwrap_or_default(),
            rank: optional_string(item, "rank").unwrap_or_default(),
            subrank: optional_string(item, "subrank").unwrap_or_default(),
            hero: optional_string(item, "hero"),
            games_played: optional_string(item, "games_played"),
            hours_played: optional_string(item, "hours_played"),
            availability: optional_string(item, "availability"),
            current_problems: optional_string(item, "current_problems"),
            preferred_coach_id: optional_string(item, "preferred_coach_id"),
            experience_key: optional_string(item, "experience_key"),
            time_keys: optional_string_list(item, "time_keys"),
            steam_linked: item.get("steam_linked").and_then(Value::as_bool),
        })
    }
}

fn required_string(item: &Value, key: &str) -> Result<String, String> {
    optional_string(item, key).ok_or_else(|| format!("Notification ohne {key}"))
}

fn optional_string(item: &Value, key: &str) -> Option<String> {
    let value = item.get(key)?;
    let raw = match value {
        Value::Null => return None,
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        _ => return None,
    };
    let trimmed = raw.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn optional_string_list(item: &Value, key: &str) -> Option<Vec<String>> {
    let values = item.get(key)?.as_array()?;
    Some(
        values
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

fn required_u64(item: &Value, key: &str) -> Result<u64, String> {
    let Some(value) = item.get(key) else {
        return Err(format!("Notification ohne {key}"));
    };
    if let Some(value) = value.as_u64() {
        return Ok(value);
    }
    if let Some(value) = value.as_i64() {
        if value >= 0 {
            return Ok(value as u64);
        }
    }
    if let Some(value) = value.as_str().and_then(|raw| raw.trim().parse().ok()) {
        return Ok(value);
    }
    Err(format!("Notification-Feld {key} ist keine Discord-ID"))
}

/// Components V2 (`IS_COMPONENTS_V2`): Die Anfrage-Nachricht besteht komplett
/// aus Komponenten, `content`/`embeds` müssen dann leer sein.
pub const COACHING_COMPONENTS_V2_FLAG: u64 = 1 << 15;
/// Offen — jeder Coach darf claimen.
pub const COACHING_ACCENT_OPEN: u64 = 0x3498DB;
/// Läuft — geclaimt bzw. für einen Coach reserviert (Brand-Gold).
pub const COACHING_ACCENT_ACTIVE: u64 = 0xC8A86B;
/// Abgeschlossen.
pub const COACHING_ACCENT_DONE: u64 = 0x2ECC71;
/// Abgebrochen.
pub const COACHING_ACCENT_CANCELLED: u64 = 0xE74C3C;

/// Gold-COACHING-Banner oben auf jeder Anfrage-Karte. Dateiname beim
/// Multipart-Upload (`files[0]`), Bytes kommen aus `assets/welcome-banners/`
/// und sind in das Binary einkompiliert.
pub const REQUEST_BANNER_FILENAME: &str = "coaching-anfrage.png";
pub const REQUEST_BANNER_BYTES: &[u8] =
    include_bytes!("../../../../assets/welcome-banners/divider-coaching.png");

pub fn rank_emoji(rank: &str) -> Option<(&'static str, &'static str)> {
    let word = rank.split_whitespace().next()?;
    dl_core::ranks::by_name(word).map(|rank| (rank.key, rank.emoji_id))
}

/// Banner-Datei einer Anfrage-Karte als Multipart-Upload. Muss bei jedem
/// Senden UND Editieren mitgeschickt werden, sonst wirft Discord die Referenz
/// `attachment://…` aus den Komponenten.
pub fn request_banner_attachments() -> Vec<RequestAttachment> {
    vec![RequestAttachment {
        filename: REQUEST_BANNER_FILENAME.to_string(),
        bytes: REQUEST_BANNER_BYTES.to_vec(),
    }]
}

/// Lokale Datei, die zusammen mit dem Components-V2-Body hochgeladen wird.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachingDmIntent {
    CoachDuty,
    Regular,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmOutcome {
    Sent,
    Closed,
    OptedOut,
    Suppressed,
    Uncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelTextOutcome {
    Sent,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrecheckSummary {
    pub matches: u32,
    pub win_rate: f64,
    pub avg_kda: String,
    pub top_heroes: Vec<String>,
}

pub trait Clock: Send + Sync {
    fn now(&self) -> chrono::DateTime<chrono::Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }
}

#[cfg(any(test, feature = "testing"))]
pub struct ManualClock(std::sync::Mutex<chrono::DateTime<chrono::Utc>>);

#[cfg(any(test, feature = "testing"))]
impl ManualClock {
    pub fn new(now: chrono::DateTime<chrono::Utc>) -> Arc<Self> {
        Arc::new(Self(std::sync::Mutex::new(now)))
    }

    pub fn set(&self, now: chrono::DateTime<chrono::Utc>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = now;
    }

    pub fn advance(&self, by: chrono::Duration) {
        let mut now = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now += by;
    }
}

#[cfg(any(test, feature = "testing"))]
impl Clock for ManualClock {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub struct RequestAttachment {
    pub filename: String,
    pub bytes: Vec<u8>,
}

/// Sichtbarer Zustand einer Anfrage-Nachricht.
pub struct RequestView<'a> {
    /// Überschrift im Container, z. B. "Neue Coaching-Anfrage".
    pub headline: &'a str,
    /// Statuszeile darunter, z. B. "🟢 offen für alle Coaches".
    pub status_line: String,
    /// Farbstreifen des Containers — trägt den Zustand auf einen Blick.
    pub accent: u64,
    pub include_ai: bool,
    /// (Coach, Claim-Deadline) — nur solange die Reservierung läuft.
    pub reserved: Option<(u64, i64)>,
    pub unavailable: &'a [u64],
    /// Action-Rows; leeres Array = keine Buttons mehr (Endzustand).
    pub components: Value,
}

fn text_display(content: String) -> Value {
    json!({ "type": 10, "content": content })
}

fn separator() -> Value {
    json!({ "type": 14, "divider": true, "spacing": 1 })
}

fn media_gallery(filename: &str) -> Value {
    json!({
        "type": 12,
        "items": [{ "media": { "url": format!("attachment://{filename}") } }]
    })
}

fn unavailable_line(coaches: &[u64]) -> Option<String> {
    if coaches.is_empty() {
        return None;
    }
    let mentions = coaches
        .iter()
        .map(|coach_id| format!("<@{coach_id}>"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("⏸️ **Keine Zeit** {mentions}"))
}

fn card_mentions(requester: u64, view: &RequestView) -> Value {
    let users: std::collections::BTreeSet<u64> = std::iter::once(requester)
        .chain(view.reserved.map(|(coach, _)| coach))
        .chain(view.unavailable.iter().copied())
        .filter(|user_id| *user_id > 0)
        .collect();
    let users: Vec<String> = users.iter().map(u64::to_string).collect();
    json!({ "parse": [], "users": users })
}

fn rank_line(request: &RequestData) -> String {
    let rank = normalize_inline(&request.rank, "N/A", 256);
    match rank_emoji(&request.rank) {
        Some((emoji_name, emoji_id)) => format!("<:{emoji_name}:{emoji_id}> **Rang** {rank}"),
        None => format!("🏅 **Rang** {rank}"),
    }
}

fn profile_block(request: &RequestData) -> String {
    [
        format!(
            "🦸 **Hero** {}",
            normalize_inline(&request.hero, "Nicht angegeben", 256)
        ),
        format!(
            "🎮 **Games / Stunden** {}",
            normalize_inline(&request.games_played, "N/A", 256)
        ),
        slot_block(&request.scheduled_slot),
    ]
    .join("\n")
}

fn problems_block(request: &RequestData) -> String {
    format!(
        "📝 **Probleme**\n{}",
        normalize_inline(&request.current_problems, "Keine Beschreibung", 1024)
    )
}

fn request_attachment_refs() -> Value {
    json!([{ "id": 0, "filename": REQUEST_BANNER_FILENAME }])
}

/// Baut die komplette Anfrage-Nachricht als Components-V2-Body zum **Senden**.
///
/// Enthält bewusst weder `content` noch `embeds`: Discord lehnt einen
/// Create-Request mit `IS_COMPONENTS_V2` ab, sobald eins der beiden Felder
/// überhaupt mitgeschickt wird. Zum Editieren siehe [`request_edit_body_v2`].
///
/// Die Karte referenziert den COACHING-Banner per `attachment://`, der
/// Aufrufer lädt ihn über [`request_banner_attachments`] als Multipart-Datei
/// mit hoch.
pub fn request_body_v2(request: &RequestData, view: &RequestView) -> Map<String, Value> {
    let mut detail_lines = vec![problems_block(request)];
    if view.include_ai {
        detail_lines.push(format!(
            "🤖 **AI-Analyse**\n{}",
            format_ai_summary(&request.ai_summary)
        ));
    }
    if let Some((coach, until)) = view.reserved {
        detail_lines.push(format!(
            "🎯 **Reserviert für** <@{coach}> – claim bis <t:{until}:R>"
        ));
    }

    let mut header_lines = vec![
        format!("## {}", view.headline),
        format!("**{}** · <@{}>", request.username, request.user_id),
        view.status_line.clone(),
    ];
    if let Some(line) = unavailable_line(view.unavailable) {
        header_lines.push(line);
    }
    let mut container = vec![
        media_gallery(REQUEST_BANNER_FILENAME),
        text_display(header_lines.join("\n")),
        separator(),
        text_display(rank_line(request)),
        separator(),
        text_display(profile_block(request)),
        separator(),
        text_display(detail_lines.join("\n\n")),
    ];
    if view
        .components
        .as_array()
        .is_some_and(|rows| !rows.is_empty())
    {
        container.push(separator());
        if let Some(rows) = view.components.as_array() {
            container.extend(rows.iter().cloned());
        }
    }

    let mut body = Map::new();
    body.insert("flags".into(), json!(COACHING_COMPONENTS_V2_FLAG));
    body.insert(
        "allowed_mentions".into(),
        card_mentions(request.user_id, view),
    );
    body.insert(
        "components".into(),
        json!([{
            "type": 17,
            "accent_color": view.accent,
            "components": container,
        }]),
    );
    body.insert("attachments".into(), request_attachment_refs());
    body
}

/// Wie [`request_body_v2`], aber zum **Editieren**: `content` und `embeds`
/// werden explizit geleert. Ohne das übernimmt Discord das V2-Flag nicht und
/// Nachrichten aus der Embed-Zeit bleiben im alten Format hängen.
pub fn request_edit_body_v2(request: &RequestData, view: &RequestView) -> Map<String, Value> {
    let mut body = request_body_v2(request, view);
    body.insert("content".into(), Value::Null);
    body.insert("embeds".into(), json!([]));
    body
}

fn claim_button_id(request_id: i64) -> String {
    format!("coach_claim_{request_id}")
}

fn claim_action_buttons(request_id: i64, author_id: u64) -> Vec<Value> {
    vec![
        json!({
            "type": 2,
            "style": 3,
            "label": "Coaching übernehmen",
            "custom_id": claim_button_id(request_id)
        }),
        json!({
            "type": 2,
            "style": 2,
            "label": "Keine Zeit",
            "emoji": { "name": "⏸️" },
            "custom_id": format!("coach_notime_{request_id}")
        }),
        json!({
            "type": 2,
            "style": 2,
            "label": "Freigeben",
            "custom_id": format!("coach_release_{request_id}_{author_id}")
        }),
    ]
}

pub fn claim_components(request_id: i64, author_id: u64) -> Value {
    json!([{ "type": 1, "components": claim_action_buttons(request_id, author_id) }])
}

pub fn open_request_components(request_id: i64, author_id: u64, coachee_id: Option<&str>) -> Value {
    match coachee_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(coachee_id) => claim_components_with_website_link(request_id, author_id, coachee_id),
        None => claim_components(request_id, author_id),
    }
}

fn location_components(
    location: CardLocation,
    request: &RequestData,
    coachee_id: Option<&str>,
) -> Value {
    match location {
        CardLocation::Card { .. } => card_components(request.id),
        CardLocation::Legacy { .. } => {
            open_request_components(request.id, request.user_id, coachee_id)
        }
    }
}

pub fn coachee_website_url(coachee_id: &str) -> String {
    let coachee_id = coachee_id.trim().trim_matches('/');
    format!("{COACHING_WEBSITE_URL}/coachees/{coachee_id}")
}

pub fn claim_components_with_website_link(
    request_id: i64,
    author_id: u64,
    coachee_id: &str,
) -> Value {
    let mut buttons = claim_action_buttons(request_id, author_id);
    buttons.push(json!({
        "type": 2,
        "style": 5,
        "label": COACHING_WEBSITE_OPEN_BUTTON_LABEL,
        "url": coachee_website_url(coachee_id),
    }));
    json!([{ "type": 1, "components": buttons }])
}

pub fn active_session_components(session_id: &str, request_id: i64, author_id: u64) -> Value {
    json!([{ "type": 1, "components": [
        claimed_release_button(request_id, author_id),
        { "type": 2, "style": 3, "label": "Coaching abgeschlossen",
          "custom_id": format!("coaching_complete_{request_id}") },
        { "type": 2, "style": 2, "label": "Abbrechen (User meldet sich nicht)",
          "custom_id": format!("coach_cancel_{session_id}_{author_id}") },
    ]}])
}

fn claimed_release_button(request_id: i64, author_id: u64) -> Value {
    json!({
        "type": 2,
        "style": 1,
        "label": "Coaching freigeben",
        "emoji": { "name": "🔓" },
        "custom_id": format!("coach_release_{request_id}_{author_id}")
    })
}

pub fn cancel_components(session_id: &str, author_id: u64) -> Value {
    json!([{ "type": 1, "components": [{
        "type": 2, "style": 4, "label": "Abbrechen (User meldet sich nicht)",
        "custom_id": format!("coach_cancel_{session_id}_{author_id}"),
    }]}])
}

pub fn build_panel_embed() -> Value {
    json!({
        "title": "🎮  Deadlock Coaching",
        "description": format!(
            "Du willst besser werden? Unsere Coaches helfen dir, dein Spiel gezielt zu verbessern.\n\n\
             **⚠️ Wichtige Regeln:**\n\
             • Die Kommunikation findet **ausschließlich** im Coaching-Chat statt.\n\
             • Bitte sende **keine** Freundschaftsanfragen (FAs) oder DMs an die Coaches.\n\
             • Sei bereit zu antworten, wenn sich ein Coach meldet.\n\n\
             {COACHING_WEBSITE_CTA_TEXT}"
        ),
        "color": 0x3498DB,
        "fields": [
            {
                "name": "📋 Ablauf",
                "value": "1. Formular ausfüllen\n2. Du bekommst die Coaching-Rolle\n3. Ein Coach meldet sich bei dir",
                "inline": false,
            },
            {
                "name": "❓ Fragen nach dem Coaching?",
                "value": "Hau sie einfach in <#1426220702054355077> raus statt per DM an deinen Coach. Dann sehen alle die Antwort und andere mit dem gleichen Thema lesen direkt mit.",
                "inline": false,
            },
        ],
    })
}

pub fn panel_components() -> Value {
    json!([{ "type": 1, "components": [{
        "type": 2,
        "style": 5,
        "label": COACHING_WEBSITE_BUTTON_LABEL,
        "url": COACHING_WEBSITE_URL,
    }]}])
}

fn panel_body() -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("embeds".into(), json!([build_panel_embed()]));
    body.insert("components".into(), panel_components());
    body
}

fn website_cta_reply() -> BridgeReply {
    BridgeReply {
        content: Some(COACHING_WEBSITE_CTA_TEXT.to_string()),
        components: Some(panel_components()),
        ephemeral: true,
        ..BridgeReply::default()
    }
}

// ── Discord-Seite ──────────────────────────────────────────────────────────

#[async_trait::async_trait]
pub trait CoachingPort: Send + Sync {
    async fn post_panel(&self, channel_id: u64, body: Map<String, Value>) -> Result<u64, String>;
    async fn edit_panel(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
    ) -> Result<bool, String>;
    async fn coach_member_ids(&self, guild_id: u64) -> Result<Vec<u64>, String>;
    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String>;
    async fn member_display_name(&self, guild_id: u64, user_id: u64) -> String;
    async fn member_is_admin(&self, guild_id: u64, user_id: u64) -> bool;
    async fn edit_request_message(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
        files: Vec<RequestAttachment>,
    ) -> Result<(), String>;
    async fn send_channel_text(
        &self,
        channel_id: u64,
        content: &str,
    ) -> Result<ChannelTextOutcome, String>;
    async fn send_dm(&self, user_id: u64, content: &str) -> Result<DmOutcome, String>;
    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String>;
    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String>;
    async fn voice_state_known(&self, guild_id: u64) -> bool;
    async fn member_voice_channel_in_category(
        &self,
        guild_id: u64,
        user_id: u64,
        category_id: u64,
    ) -> Option<u64>;
    async fn send_dm_embed(&self, user_id: u64, embed: Value) -> Result<DmOutcome, String>;
    async fn post_card(
        &self,
        channel_id: u64,
        request_id: i32,
        cycle: i32,
        body: Map<String, Value>,
        files: Vec<RequestAttachment>,
        mention_users: Vec<u64>,
    ) -> Result<(u64, u64), String>;
    async fn edit_card(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
        files: Vec<RequestAttachment>,
    ) -> Result<(), String>;
    async fn post_message(
        &self,
        channel_id: u64,
        body: Map<String, Value>,
        files: Vec<RequestAttachment>,
        mention_users: Vec<u64>,
    ) -> Result<ChannelTextOutcome, String>;
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<u64>, String>;
    async fn find_created_threads(
        &self,
        guild_id: u64,
        parent_id: u64,
        name: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<u64>, String>;
    async fn edit_message(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
        mention_users: Vec<u64>,
    ) -> Result<(), String>;
    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String>;
    async fn create_thread(&self, channel_id: u64, name: &str) -> Result<u64, String>;
    async fn thread_exists(&self, thread_id: u64) -> Result<bool, String>;
    async fn lock_and_archive_thread(&self, thread_id: u64) -> Result<(), String>;
    async fn unarchive_thread(&self, thread_id: u64) -> Result<(), String>;
    async fn send_dm_message(
        &self,
        user_id: u64,
        intent: CoachingDmIntent,
        body: Map<String, Value>,
    ) -> Result<DmOutcome, String>;
    async fn member_name(&self, guild_id: u64, user_id: u64) -> Result<Option<String>, String>;
    async fn precheck(&self, bot_request_id: i32) -> Option<PrecheckSummary>;
    fn takeaway_reminder_enabled(&self) -> bool {
        false
    }
    fn future_only_delivery_required(&self) -> bool {
        false
    }
    async fn delete_thread(&self, thread_id: u64) -> Result<(), String>;
}

const REQUEST_MESSAGE_LOCKS: usize = 32;
const UNCLEAR_NOTIME_TTL: std::time::Duration = std::time::Duration::from_secs(3600);

fn request_message_stripe(request_id: i64) -> usize {
    (request_id.unsigned_abs() % (REQUEST_MESSAGE_LOCKS as u64)) as usize
}

fn session_reward_stripe(session_id: &str) -> usize {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in session_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    (hash % (REQUEST_MESSAGE_LOCKS as u64)) as usize
}

#[derive(Debug, PartialEq, Eq)]
pub enum DbWriteError {
    Refused(String),
    Unknown(String),
}

#[derive(Debug, PartialEq, Eq)]
enum ToggleUnavailableError {
    Refused(String),
    Unknown { detail: String, intended: bool },
}

pub(super) enum ActiveRoleRemoval {
    Removed,
    Kept,
    CheckFailed(String),
    Failed(String),
}

const ROLE_CHECK_FAILED_NOTE: &str = " ⚠️ Die Coaching-Rolle bleibt vorerst bestehen, weil ich nicht prüfen konnte, ob noch ein anderes Coaching offen ist.";
const ROLE_REMOVE_FAILED_NOTE: &str = " ⚠️ Die Coaching-Rolle konnte ich gerade nicht entfernen.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionCompletionState {
    Completed,
    StillActive,
    NotActive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LegacyFollowupMarker {
    ClaimPlayerDm,
    ClaimChannelNotice,
    CancelPlayerDm,
    CancelChannelNotice,
}

impl LegacyFollowupMarker {
    fn column(self) -> &'static str {
        match self {
            Self::ClaimPlayerDm => "claim_player_dm_at",
            Self::ClaimChannelNotice => "claim_channel_notice_at",
            Self::CancelPlayerDm => "cancel_player_dm_at",
            Self::CancelChannelNotice => "cancel_channel_notice_at",
        }
    }

    fn unclear_column(self) -> &'static str {
        match self {
            Self::ClaimPlayerDm => "claim_player_dm_unclear_at",
            Self::ClaimChannelNotice => "claim_channel_notice_unclear_at",
            Self::CancelPlayerDm => "cancel_player_dm_unclear_at",
            Self::CancelChannelNotice => "cancel_channel_notice_unclear_at",
        }
    }
}

const LEGACY_CLAIM_DM_FAILED: &str = " (DM an User fehlgeschlagen – bitte im Channel anpingen.)";

const LEGACY_CLAIM_DM_UNCLEAR: &str =
    " (DM-Zustellung an den Spieler ist unklar, bitte im Channel kurz nachhaken.)";
const LEGACY_CLAIM_DM_UNREAD: &str =
    " (Ob die DM an den Spieler ankam, konnte nicht geprüft werden, bitte im Channel kurz nachhaken.)";
const LEGACY_CANCEL_DM_UNCLEAR: &str =
    " Ob die DM an den Spieler ankam, ist unklar, bitte im Channel kurz nachhaken.";
const LEGACY_CANCEL_DM_UNREAD: &str =
    " Ob die DM an den Spieler ankam, konnte nicht geprüft werden, bitte im Channel kurz nachhaken.";

const LEGACY_CHANNEL_NOTICE_FAILED: &str = "Hinweis im Channel kam nicht an";
const LEGACY_CHANNEL_NOTICE_UNCLEAR: &str =
    "ob der Hinweis im Channel ankam, ist unklar, bitte kurz nachsehen";
const LEGACY_CHANNEL_NOTICE_UNREAD: &str =
    "ob der Hinweis im Channel ankam, konnte nicht geprüft werden, bitte kurz nachsehen";

struct LegacyChannelNotice {
    attempted: bool,
    note: Option<&'static str>,
}

enum LegacyClaimCommit {
    Claimed {
        session_id: String,
        assigned_at: chrono::DateTime<chrono::Utc>,
    },
    NotClaimed,
}

enum LegacyCancelCommit {
    Cancelled,
    AlreadyCancelled,
    NotActive,
}

struct LegacyClaimSession {
    id: String,
    coach_id: Option<u64>,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[cfg(test)]
#[derive(Default)]
struct TestFaults {
    drop_next_claim_completion_reply: std::sync::atomic::AtomicBool,
    drop_next_open_to_all_reply: std::sync::atomic::AtomicBool,
    drop_next_toggle_unavailable_reply: std::sync::atomic::AtomicBool,
    drop_next_legacy_claim_reply: std::sync::atomic::AtomicBool,
    drop_next_legacy_cancel_reply: std::sync::atomic::AtomicBool,
    drop_next_reopen_legacy_reply: std::sync::atomic::AtomicBool,
    drop_next_new_flow_claim_reply: std::sync::atomic::AtomicBool,
    fail_next_unknown_verify_read: std::sync::atomic::AtomicBool,
}

pub(super) fn classify_write_error(err: sqlx::Error) -> DbWriteError {
    match &err {
        sqlx::Error::Database(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::Configuration(_)
        | sqlx::Error::Encode(_) => DbWriteError::Refused(err.to_string()),
        _ => DbWriteError::Unknown(err.to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenToAllOutcome {
    Opened { card_updated: bool },
    NotOpen,
}

type LoadedRequest = (
    RequestData,
    String,
    Option<u64>,
    Option<i64>,
    Option<u64>,
    Option<i64>,
);

pub struct CoachingRequests {
    pub pool: PgPool,
    pub port: Arc<dyn CoachingPort>,
    pub ai: Option<Arc<dyn TextGenerator>>,
    pub guild_id: u64,
    message_locks: [tokio::sync::Mutex<()>; REQUEST_MESSAGE_LOCKS],
    close_cleanup_locks: [tokio::sync::Mutex<()>; REQUEST_MESSAGE_LOCKS],
    session_reward_locks: [tokio::sync::Mutex<()>; REQUEST_MESSAGE_LOCKS],
    legacy_followup_locks: [tokio::sync::Mutex<()>; REQUEST_MESSAGE_LOCKS],
    pub website: Option<Arc<dyn crate::coaching::CoachingWebsiteSyncClient>>,
    pub clock: Arc<dyn Clock>,
    handoff_lock: tokio::sync::Mutex<()>,
    notime_guard: Arc<ActionGuardState<(i64, u64), ()>>,
    unclear_notime:
        tokio::sync::Mutex<std::collections::HashMap<(i64, u64), (bool, std::time::Instant)>>,
    legacy_cards_redrawn: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    test_faults: TestFaults,
}

impl CoachingRequests {
    pub fn new(
        pool: PgPool,
        port: Arc<dyn CoachingPort>,
        ai: Option<Arc<dyn TextGenerator>>,
        guild_id: u64,
        website: Option<Arc<dyn crate::coaching::CoachingWebsiteSyncClient>>,
    ) -> Arc<Self> {
        Self::new_with_clock(pool, port, ai, guild_id, website, Arc::new(SystemClock))
    }

    pub fn new_with_clock(
        pool: PgPool,
        port: Arc<dyn CoachingPort>,
        ai: Option<Arc<dyn TextGenerator>>,
        guild_id: u64,
        website: Option<Arc<dyn crate::coaching::CoachingWebsiteSyncClient>>,
        clock: Arc<dyn Clock>,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            port,
            ai,
            guild_id,
            website,
            clock,
            message_locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            close_cleanup_locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            session_reward_locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            legacy_followup_locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            handoff_lock: tokio::sync::Mutex::new(()),
            notime_guard: ActionGuardState::new(),
            unclear_notime: tokio::sync::Mutex::new(std::collections::HashMap::new()),
            legacy_cards_redrawn: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            test_faults: TestFaults::default(),
        })
    }

    pub fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.now()
    }

    pub async fn on_coach_role_gained(&self, user_id: u64) {
        if let Err(err) = self.onboard_new_coach(user_id).await {
            tracing::warn!(%err, user_id, "Coach-Onboarding fehlgeschlagen");
        }
    }

    pub async fn ensure_panel(&self) {
        if let Err(err) = self.try_ensure_panel().await {
            tracing::warn!(%err, "Coaching-Panel nicht sichergestellt, der nächste Start prüft erneut");
        }
    }

    async fn try_ensure_panel(&self) -> Result<(), String> {
        let body = panel_body();
        if let Some(message_id) = self.panel_message_id().await? {
            if self
                .port
                .edit_panel(COACHING_PANEL_CHANNEL_ID, message_id, body.clone())
                .await?
            {
                return self.clear_panel_pending().await;
            }
            tracing::info!(message_id, "Coaching-Panel nicht mehr vorhanden");
        }
        if let Some(since) = self.panel_pending_since().await? {
            let found = self
                .port
                .find_own_message(COACHING_PANEL_CHANNEL_ID, COACHING_WEBSITE_URL, Some(since))
                .await?;
            if let Some(message_id) = found {
                if !self
                    .port
                    .edit_panel(COACHING_PANEL_CHANNEL_ID, message_id, body)
                    .await?
                {
                    return Err(format!("Gefundenes Coaching-Panel {message_id} fehlt"));
                }
                return self.store_panel_id(message_id).await;
            }
        }
        kv::set_if_absent(
            &self.pool,
            PANEL_KV_NS,
            PANEL_PENDING_KV_KEY,
            &self.now().to_rfc3339(),
        )
        .await
        .map_err(|err| err.to_string())?;
        let message_id = self
            .port
            .post_panel(COACHING_PANEL_CHANNEL_ID, body)
            .await?;
        self.store_panel_id(message_id).await
    }

    async fn store_panel_id(&self, message_id: u64) -> Result<(), String> {
        kv::set(
            &self.pool,
            PANEL_KV_NS,
            PANEL_KV_KEY,
            &message_id.to_string(),
        )
        .await
        .map_err(|err| err.to_string())?;
        self.clear_panel_pending().await
    }

    async fn clear_panel_pending(&self) -> Result<(), String> {
        kv::delete(&self.pool, PANEL_KV_NS, PANEL_PENDING_KV_KEY)
            .await
            .map_err(|err| err.to_string())
    }

    async fn panel_pending_since(&self) -> Result<Option<chrono::DateTime<chrono::Utc>>, String> {
        let raw = kv::get(&self.pool, PANEL_KV_NS, PANEL_PENDING_KV_KEY)
            .await
            .map_err(|err| err.to_string())?;
        raw.map(|value| {
            chrono::DateTime::parse_from_rfc3339(value.trim())
                .map(|since| since.with_timezone(&chrono::Utc))
                .map_err(|err| format!("Ungültige Panel-Notiz '{value}': {err}"))
        })
        .transpose()
    }

    async fn panel_message_id(&self) -> Result<Option<u64>, String> {
        let raw = kv::get(&self.pool, PANEL_KV_NS, PANEL_KV_KEY)
            .await
            .map_err(|err| err.to_string())?;
        match raw {
            None => Ok(None),
            Some(value) => value
                .trim()
                .parse::<u64>()
                .map(Some)
                .map_err(|err| format!("Ungültige Coaching-Panel-ID '{value}': {err}")),
        }
    }

    /// Spiegelt den aktuellen Anfrage-/Session-Stand best-effort an die Website
    /// (Port von `_mirror_to_website`). Liest die `coaching_requests`-Zeile,
    /// füllt das EXAKTE Payload-Schema und feuert den POST in einem
    /// `tokio::spawn`, damit der Discord-Flow nie blockiert. Fehler nur
    /// `tracing`. Ohne Website-Client (kein Token) ein No-op.
    fn mirror_to_website(&self, opts: MirrorOpts) {
        let Some(client) = self.website.clone() else {
            return;
        };
        let pool = self.pool.clone();
        tokio::spawn(async move {
            let request_id = opts.request_id;
            let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
                tracing::warn!(
                    request_id,
                    "Coaching-Mirror: request_id passt nicht in INTEGER"
                );
                return;
            };
            let fetched = sqlx::query!(
                r#"
                SELECT bot_request_id AS "id!: i32",
                       website_request_id,
                       discord_user_id,
                       COALESCE(discord_username, '') AS "discord_username!",
                       rank,
                       subrank,
                       hero,
                       games_played,
                       hours_played,
                       availability,
                       current_problems,
                       COALESCE(ai_summary, '') AS "ai_summary!",
                       COALESCE(status, '') AS "status!",
                       assigned_coach_id,
                       reserved_until
                  FROM coaching.requests
                 WHERE bot_request_id = $1
                "#,
                request_id_i32,
            )
            .fetch_optional(&pool)
            .await;
            let row = match fetched {
                Ok(Some(r)) => MirrorRow {
                    id: i64::from(r.id),
                    website_request_id: r.website_request_id,
                    discord_user_id: r.discord_user_id,
                    discord_username: r.discord_username,
                    rank: r.rank,
                    subrank: r.subrank,
                    hero: r.hero,
                    games_played: r.games_played,
                    hours_played: r.hours_played,
                    availability: r.availability,
                    current_problems: r.current_problems,
                    ai_summary: r.ai_summary,
                    status: r.status,
                    assigned_coach_id: r.assigned_coach_id,
                    reserved_until: r.reserved_until.map(unix_from_utc),
                },
                Ok(None) => {
                    tracing::debug!(
                        request_id,
                        "Coaching-Mirror: Zeile nicht gefunden (ignoriert)"
                    );
                    return;
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        request_id,
                        "Coaching-Mirror: Anfrage konnte nicht geladen werden"
                    );
                    return;
                }
            };
            // assigned_coach_id ist TEXT in der DB — wie Python int(assigned) → numerisch.
            let assigned = row
                .assigned_coach_id
                .as_deref()
                .and_then(|s| s.parse::<i64>().ok());
            let mut payload = json!({
                "bot_request_id": row.id,
                "discord_user_id": row.discord_user_id,
                "discord_username": row.discord_username,
                "rank": row.rank,
                "subrank": row.subrank,
                "hero": row.hero,
                "games_played": row.games_played,
                "hours_played": row.hours_played,
                "availability": row.availability,
                "current_problems": row.current_problems,
                "ai_summary": row.ai_summary,
                "status": row.status,
                "assigned_coach_discord_id": assigned,
                "assigned_coach_username": opts.assigned_coach_username,
                "reserved_until": row.reserved_until,
            });
            if let Some(website_request_id) = row.website_request_id {
                if let Some(map) = payload.as_object_mut() {
                    map.insert("website_request_id".into(), json!(website_request_id));
                }
            }
            // Getrennte Gates: session_status muss auch ohne aufgeloeste
            // Coach-Discord-ID raus (Reconcile-Pfad kennt den Coach oft
            // nicht), sonst erfaehrt die Website nie, dass eine Anfrage zu
            // ist, deren Coach nicht aufgeloest werden konnte.
            if let Some(session_status) = opts.session_status.as_ref() {
                if let Some(map) = payload.as_object_mut() {
                    map.insert("session_status".into(), json!(session_status));
                }
            }
            if let Some(coach_id) = opts.coach_discord_id {
                if let Some(map) = payload.as_object_mut() {
                    map.insert("coach_discord_id".into(), json!(coach_id));
                    map.insert("coach_username".into(), json!(opts.coach_username));
                }
            }
            if let Some(session_id) = opts.bot_session_id {
                if let Some(map) = payload.as_object_mut() {
                    map.insert("bot_session_id".into(), json!(session_id));
                }
            }
            client.sync_coaching(&payload).await;
        });
    }

    pub(super) async fn mirror_request_from_db(&self, request_id: i64) {
        if self.website.is_none() {
            return;
        }
        let status = match self.load_request(request_id).await {
            Ok(Some((_, status, _, _, _, _))) => status,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(%err, request_id, "Website-Mirror nach unklarem Stand nicht lesbar");
                return;
            }
        };
        let opts = match status.as_str() {
            "matched" => {
                let active = match i64_to_i32(request_id, "request_id") {
                    Ok(id) => match self.active_session(id).await {
                        Ok(session) => session,
                        Err(err) => {
                            tracing::warn!(%err, request_id, "Aktive Session für Website-Mirror nicht lesbar");
                            None
                        }
                    },
                    Err(_) => None,
                };
                let coach_discord_id = active.as_ref().and_then(|s| s.coach_id);
                let coach_username = match coach_discord_id {
                    Some(cid) => Some(self.port.member_display_name(self.guild_id, cid).await),
                    None => None,
                };
                MirrorOpts {
                    request_id,
                    coach_discord_id,
                    coach_username,
                    session_status: Some("active".to_string()),
                    bot_session_id: active.map(|s| s.id),
                    ..MirrorOpts::default()
                }
            }
            "completed" | "cancelled" => MirrorOpts {
                request_id,
                session_status: Some(status),
                ..MirrorOpts::default()
            },
            _ => MirrorOpts {
                request_id,
                ..MirrorOpts::default()
            },
        };
        self.mirror_to_website(opts);
    }

    async fn load_request(&self, request_id: i64) -> Result<Option<LoadedRequest>, String> {
        let mut conn = self.pool.acquire().await.map_err(|err| err.to_string())?;
        Self::load_request_on(&mut conn, request_id).await
    }

    async fn load_request_on(
        conn: &mut PgConnection,
        request_id: i64,
    ) -> Result<Option<LoadedRequest>, String> {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return Ok(None);
        };
        let Some(row) = sqlx::query!(
            r#"
            SELECT bot_request_id AS "id!: i32",
                   discord_user_id,
                   COALESCE(discord_username, '') AS "discord_username!",
                   rank,
                   COALESCE(subrank, '') AS "subrank!",
                   COALESCE(hero, '') AS "hero!",
                   COALESCE(games_played, '') AS "games_played!",
                   COALESCE(hours_played, '') AS "hours_played!",
                   COALESCE(NULLIF(scheduled_slot, ''), availability, '') AS "scheduled_slot!",
                   COALESCE(current_problems, '') AS "current_problems!",
                   COALESCE(ai_summary, '') AS "ai_summary!",
                   COALESCE(status, '') AS "status!",
                   assigned_coach_id,
                   reserved_until,
                   message_id,
                   role_expires_at
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
            request_id_i32,
        )
        .fetch_optional(&mut *conn)
        .await
        .map_err(|err| err.to_string())?
        else {
            return Ok(None);
        };
        let user_id =
            pg_i64_to_u64(row.discord_user_id, "discord_user_id").map_err(|err| err.to_string())?;
        let message_id = row
            .message_id
            .map(|value| pg_i64_to_u64(value, "message_id"))
            .transpose()
            .map_err(|err| err.to_string())?;
        let rank = combine_rank(&row.rank, &row.subrank);
        let games_played = combine_games_hours(&row.games_played, &row.hours_played);
        Ok(Some((
            RequestData {
                id: i64::from(row.id),
                user_id,
                username: row.discord_username,
                rank,
                hero: row.hero,
                games_played,
                scheduled_slot: row.scheduled_slot,
                current_problems: row.current_problems,
                ai_summary: row.ai_summary,
            },
            row.status,
            row.assigned_coach_id
                .and_then(|raw| raw.parse::<u64>().ok()),
            row.reserved_until.map(unix_from_utc),
            message_id,
            row.role_expires_at.map(unix_from_utc),
        )))
    }

    async fn coachee_id(&self, request_id: i64) -> Result<Option<String>, String> {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return Ok(None);
        };
        let value = sqlx::query_scalar::<_, Option<String>>(
            r#"
            SELECT coachee_id
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id_i32)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        Ok(value.flatten().filter(|id| !id.trim().is_empty()))
    }

    async fn unavailable_coaches(&self, request_id: i64) -> Result<Vec<u64>, String> {
        let mut conn = self.pool.acquire().await.map_err(|err| err.to_string())?;
        Self::unavailable_coaches_on(&mut conn, request_id).await
    }

    async fn unavailable_coaches_on(
        conn: &mut PgConnection,
        request_id: i64,
    ) -> Result<Vec<u64>, String> {
        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"
            SELECT coach_discord_id
              FROM coaching.request_opt_outs
             WHERE bot_request_id = $1
             ORDER BY created_at ASC, coach_discord_id ASC
            "#,
        )
        .bind(request_id_i32)
        .fetch_all(&mut *conn)
        .await
        .map_err(|err| err.to_string())?;
        let mut coaches = Vec::with_capacity(rows.len());
        for row in rows {
            let raw: i64 = row
                .try_get("coach_discord_id")
                .map_err(|err| err.to_string())?;
            coaches.push(pg_i64_to_u64(raw, "coach_discord_id").map_err(|err| err.to_string())?);
        }
        Ok(coaches)
    }

    async fn remember_unclear_notime(&self, request_id: i64, coach_id: u64, intended: bool) {
        let now = std::time::Instant::now();
        let mut map = self.unclear_notime.lock().await;
        map.retain(|_, (_, recorded_at)| now.duration_since(*recorded_at) < UNCLEAR_NOTIME_TTL);
        map.insert((request_id, coach_id), (intended, now));
    }

    async fn pending_unclear_notime(&self, request_id: i64, coach_id: u64) -> Option<bool> {
        let now = std::time::Instant::now();
        let mut map = self.unclear_notime.lock().await;
        map.retain(|_, (_, recorded_at)| now.duration_since(*recorded_at) < UNCLEAR_NOTIME_TTL);
        map.get(&(request_id, coach_id))
            .map(|(intended, _)| *intended)
    }

    async fn clear_unclear_notime(&self, request_id: i64, coach_id: u64) {
        self.unclear_notime
            .lock()
            .await
            .remove(&(request_id, coach_id));
    }

    async fn verify_opt_out_present(
        &self,
        request_id_i32: i32,
        coach_id_i64: i64,
    ) -> Result<bool, String> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("simulated opt-out verify read failure".to_string());
        }
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.request_opt_outs
                 WHERE bot_request_id = $1
                   AND coach_discord_id = $2
            )
            "#,
        )
        .bind(request_id_i32)
        .bind(coach_id_i64)
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    async fn ensure_unavailable(
        &self,
        request_id: i64,
        coach_id: u64,
        intended: bool,
    ) -> Result<bool, ToggleUnavailableError> {
        let request_id_i32 = i64_to_i32(request_id, "request_id")
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
        let coach_id_i64 = u64_to_i64(coach_id, "coach_id")
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
        let write_result = if intended {
            sqlx::query(
                r#"
                INSERT INTO coaching.request_opt_outs(
                    bot_request_id, coach_discord_id, created_at
                )
                VALUES ($1, $2, $3)
                ON CONFLICT DO NOTHING
                "#,
            )
            .bind(request_id_i32)
            .bind(coach_id_i64)
            .bind(chrono::Utc::now())
            .execute(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"
                DELETE FROM coaching.request_opt_outs
                 WHERE bot_request_id = $1
                   AND coach_discord_id = $2
                "#,
            )
            .bind(request_id_i32)
            .bind(coach_id_i64)
            .execute(&self.pool)
            .await
        };
        let Err(err) = write_result else {
            return Ok(intended);
        };
        match classify_write_error(err) {
            DbWriteError::Refused(detail) => Err(ToggleUnavailableError::Refused(detail)),
            DbWriteError::Unknown(detail) => {
                match self
                    .verify_opt_out_present(request_id_i32, coach_id_i64)
                    .await
                {
                    Ok(present) if present == intended => Ok(intended),
                    Ok(_) => Err(ToggleUnavailableError::Refused(detail)),
                    Err(verify_err) => {
                        tracing::warn!(%verify_err, request_id, "Opt-out-Prüfung nach unbestätigtem Update fehlgeschlagen");
                        Err(ToggleUnavailableError::Unknown { detail, intended })
                    }
                }
            }
        }
    }

    async fn toggle_unavailable(
        &self,
        request_id: i64,
        coach_id: u64,
    ) -> Result<bool, ToggleUnavailableError> {
        let request_id_i32 = i64_to_i32(request_id, "request_id")
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
        let coach_id_i64 = u64_to_i64(coach_id, "coach_id")
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
        let deleted = sqlx::query(
            r#"
            DELETE FROM coaching.request_opt_outs
             WHERE bot_request_id = $1
               AND coach_discord_id = $2
            "#,
        )
        .bind(request_id_i32)
        .bind(coach_id_i64)
        .execute(&mut *tx)
        .await
        .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?
        .rows_affected();
        let opted_out = if deleted == 0 {
            sqlx::query(
                r#"
                INSERT INTO coaching.request_opt_outs(
                    bot_request_id, coach_discord_id, created_at
                )
                VALUES ($1, $2, $3)
                ON CONFLICT DO NOTHING
                "#,
            )
            .bind(request_id_i32)
            .bind(coach_id_i64)
            .bind(chrono::Utc::now())
            .execute(&mut *tx)
            .await
            .map_err(|err| ToggleUnavailableError::Refused(err.to_string()))?;
            true
        } else {
            false
        };
        let commit_err: Option<DbWriteError> = match tx.commit().await {
            Ok(()) => {
                #[cfg(test)]
                {
                    if self
                        .test_faults
                        .drop_next_toggle_unavailable_reply
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        Some(DbWriteError::Unknown(
                            "simulated lost toggle unavailable reply".to_string(),
                        ))
                    } else {
                        None
                    }
                }
                #[cfg(not(test))]
                {
                    None
                }
            }
            Err(err) => Some(classify_write_error(err)),
        };
        if let Some(classified) = commit_err {
            match classified {
                DbWriteError::Refused(detail) => {
                    return Err(ToggleUnavailableError::Refused(detail));
                }
                DbWriteError::Unknown(detail) => {
                    match self
                        .verify_opt_out_present(request_id_i32, coach_id_i64)
                        .await
                    {
                        Ok(present) if present == opted_out => return Ok(opted_out),
                        Ok(_) => return Err(ToggleUnavailableError::Refused(detail)),
                        Err(verify_err) => {
                            tracing::warn!(%verify_err, request_id, "Opt-out-Prüfung nach Commit-Fehler fehlgeschlagen");
                            return Err(ToggleUnavailableError::Unknown {
                                detail,
                                intended: opted_out,
                            });
                        }
                    }
                }
            }
        }
        Ok(opted_out)
    }

    async fn clear_own_reservation(
        &self,
        request_id: i64,
        coach_id: u64,
    ) -> Result<bool, DbWriteError> {
        let request_id_i32 = i64_to_i32(request_id, "request_id")
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let coach_key = coach_id.to_string();
        match sqlx::query(
            r#"
            UPDATE coaching.requests
               SET assigned_coach_id = NULL,
                   reserved_until = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2
               AND status = 'analyzed'
               AND assigned_coach_id = $3
            "#,
        )
        .bind(chrono::Utc::now())
        .bind(request_id_i32)
        .bind(&coach_key)
        .execute(&self.pool)
        .await
        {
            Ok(result) => Ok(result.rows_affected() > 0),
            Err(err) => {
                let classified = classify_write_error(err);
                if let DbWriteError::Unknown(detail) = classified {
                    match sqlx::query_as::<_, (String, Option<String>)>(
                        r#"
                        SELECT COALESCE(status, ''), assigned_coach_id
                          FROM coaching.requests
                         WHERE bot_request_id = $1
                        "#,
                    )
                    .bind(request_id_i32)
                    .fetch_optional(&self.pool)
                    .await
                    {
                        Ok(Some((status, None))) if status == "analyzed" => return Ok(true),
                        Ok(Some((status, Some(assigned))))
                            if status == "analyzed" && assigned == coach_key =>
                        {
                            return Err(DbWriteError::Refused(detail));
                        }
                        Ok(_) => return Ok(false),
                        Err(verify_err) => {
                            tracing::warn!(%verify_err, request_id, "Reservierungs-Prüfung nach unbestätigtem Update fehlgeschlagen");
                            return Err(DbWriteError::Unknown(detail));
                        }
                    }
                }
                Err(classified)
            }
        }
    }

    async fn refresh_open_request_message(&self, request_id: i64) -> Result<(), String> {
        let _message_guard = self.lock_request_message(request_id).await;
        let Some((request, status, assigned, reserved_until, _, _)) =
            self.load_request(request_id).await?
        else {
            return Ok(());
        };
        if status != "analyzed" {
            return Ok(());
        }
        let Some(location) = self.card_location(request_id).await? else {
            return Ok(());
        };
        let unavailable = self.unavailable_coaches(request_id).await?;
        let now = self.now().timestamp();
        let reserved = match (assigned, reserved_until) {
            (Some(coach), Some(until)) if now < until => Some((coach, until)),
            _ => None,
        };
        let coachee_id = self.coachee_id(request_id).await?;
        let status_line = if reserved.is_some() {
            "🎯 reserviert".to_string()
        } else {
            "🟢 offen für alle Coaches".to_string()
        };
        let body = request_edit_body_v2(
            &request,
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line,
                accent: COACHING_ACCENT_OPEN,
                include_ai: !request.ai_summary.trim().is_empty(),
                reserved,
                unavailable: &unavailable,
                components: location_components(location, &request, coachee_id.as_deref()),
            },
        );
        self.write_card(location, body).await
    }

    async fn upsert_request_created_notification(
        &self,
        data: &RequestCreatedNotification,
    ) -> Result<RequestCreatedUpsert, String> {
        let website_request_id = data.website_request_id.clone();
        let coachee_id = data.coachee_id.clone();
        let discord_user_id = data.discord_user_id;
        let discord_username = data.discord_username.clone();
        let rank = data.rank.clone();
        let subrank = data.subrank.clone();
        let hero = data.hero.clone();
        let games_played = data.games_played.clone();
        let hours_played = data.hours_played.clone();
        let availability = data.availability.clone();
        let scheduled_slot = data.availability.clone();
        let current_problems = data.current_problems.clone();
        let preferred_coach_id = data.preferred_coach_id.clone();
        let discord_user_id =
            u64_to_i64(discord_user_id, "discord_user_id").map_err(|err| err.to_string())?;
        let active_ban = sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            r#"
            SELECT expires_at
              FROM coaching.bans
             WHERE discord_user_id = $1 AND expires_at > now()
             LIMIT 1
            "#,
        )
        .bind(discord_user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        if active_ban.is_some() {
            return Err(
                "Du bist aktuell für Coaching-Anfragen gesperrt und kannst derzeit keine neue Anfrage stellen."
                    .to_string(),
            );
        }
        let now = chrono::Utc::now();
        let mut tx = self.pool.begin().await.map_err(|err| err.to_string())?;
        advisory_lock(&mut tx, COACHING_REQUESTS_ID_LOCK)
            .await
            .map_err(|err| err.to_string())?;
        let existing = sqlx::query!(
            r#"
            SELECT bot_request_id AS "bot_request_id?: i32", message_id
              FROM coaching.requests
             WHERE website_request_id = $1
            "#,
            website_request_id,
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
        if let Some(existing) = existing {
            let local_request_id = if let Some(local_request_id) = existing.bot_request_id {
                local_request_id
            } else {
                sqlx::query_scalar!(
                    r#"
                    SELECT COALESCE(MAX(bot_request_id), 0) + 1 AS "next_id!: i32"
                      FROM coaching.requests
                    "#
                )
                .fetch_one(&mut *tx)
                .await
                .map_err(|err| err.to_string())?
            };
            sqlx::query!(
                r#"
                UPDATE coaching.requests
                   SET bot_request_id = $1,
                       coachee_id = $2,
                       discord_user_id = $3,
                       discord_username = $4,
                       rank = $5,
                       subrank = $6,
                       hero = $7,
                       games_played = $8,
                       hours_played = $9,
                       availability = $10,
                       scheduled_slot = $11,
                       current_problems = $12,
                       preferred_coach_id = $13,
                       updated_at = $14
                 WHERE website_request_id = $15
                "#,
                local_request_id,
                coachee_id,
                discord_user_id,
                discord_username,
                rank,
                subrank,
                hero,
                games_played,
                hours_played,
                availability,
                scheduled_slot,
                current_problems,
                preferred_coach_id,
                now,
                website_request_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
            let settled = new_flow_request_settled(&mut tx, &website_request_id).await?;
            tx.commit().await.map_err(|err| err.to_string())?;
            return Ok(RequestCreatedUpsert {
                local_request_id: i64::from(local_request_id),
                already_posted: existing.message_id.is_some() || settled,
            });
        }

        let next_id = sqlx::query_scalar!(
            r#"
            SELECT COALESCE(MAX(bot_request_id), 0) + 1 AS "next_id!: i32"
              FROM coaching.requests
            "#
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
        let request_uid = format!("website:{website_request_id}");
        sqlx::query!(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, coachee_id,
                discord_user_id, discord_username, rank, subrank, hero, games_played,
                hours_played, availability, scheduled_slot, current_problems,
                preferred_coach_id, ai_summary, status, created_at, updated_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                    $11, $12, $13, $14, $15, '', 'pending', $16, $16)
            "#,
            request_uid,
            next_id,
            website_request_id,
            coachee_id,
            discord_user_id,
            discord_username,
            rank,
            subrank,
            hero,
            games_played,
            hours_played,
            availability,
            scheduled_slot,
            current_problems,
            preferred_coach_id,
            now,
        )
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;
        tx.commit().await.map_err(|err| err.to_string())?;
        Ok(RequestCreatedUpsert {
            local_request_id: i64::from(next_id),
            already_posted: false,
        })
    }

    pub async fn post_request_created_notification(&self, item: &Value) -> Result<(), String> {
        let data = RequestCreatedNotification::from_item(item)?;
        let upsert = self.upsert_request_created_notification(&data).await?;
        if upsert.already_posted {
            return Ok(());
        }
        let request_id =
            i64_to_i32(upsert.local_request_id, "request_id").map_err(|err| err.to_string())?;
        self.start_new_request(
            request_id,
            data.discord_user_id,
            data.experience_key,
            data.time_keys,
            data.steam_linked,
        )
        .await
    }

    async fn lock_request_message(&self, request_id: i64) -> tokio::sync::MutexGuard<'_, ()> {
        self.message_locks[request_message_stripe(request_id)]
            .lock()
            .await
    }

    pub(super) async fn lock_close_cleanup(
        &self,
        request_id: i64,
    ) -> tokio::sync::MutexGuard<'_, ()> {
        self.close_cleanup_locks[request_message_stripe(request_id)]
            .lock()
            .await
    }

    async fn lock_legacy_followup(&self, request_id: i64) -> tokio::sync::MutexGuard<'_, ()> {
        self.legacy_followup_locks[request_message_stripe(request_id)]
            .lock()
            .await
    }

    async fn lock_session_reward(&self, session_id: &str) -> tokio::sync::MutexGuard<'_, ()> {
        self.session_reward_locks[session_reward_stripe(session_id)]
            .lock()
            .await
    }

    async fn verify_open_to_all_after_unknown(
        &self,
        request_id_i32: i32,
    ) -> Result<Option<(String, Option<String>)>, String> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("simulated release verify read failure".to_string());
        }
        sqlx::query_as::<_, (String, Option<String>)>(
            r#"
            SELECT COALESCE(status, ''), assigned_coach_id
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id_i32)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    pub async fn open_request_to_all(
        &self,
        request_id: i64,
        reason: &str,
    ) -> Result<OpenToAllOutcome, DbWriteError> {
        let now = chrono::Utc::now();
        let request_id_i32 = i64_to_i32(request_id, "request_id")
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let _message_guard = self.lock_request_message(request_id).await;
        let write_result = match sqlx::query!(
            r#"
            UPDATE coaching.requests
               SET assigned_coach_id = NULL,
                   reserved_until = NULL,
                   updated_at = $1
             WHERE bot_request_id = $2 AND status = 'analyzed'
            "#,
            now,
            request_id_i32,
        )
        .execute(&self.pool)
        .await
        {
            Ok(res) => {
                #[cfg(test)]
                {
                    if self
                        .test_faults
                        .drop_next_open_to_all_reply
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        Err(DbWriteError::Unknown(
                            "simulated lost open_request_to_all reply".to_string(),
                        ))
                    } else {
                        Ok(res.rows_affected())
                    }
                }
                #[cfg(not(test))]
                {
                    Ok(res.rows_affected())
                }
            }
            Err(err) => Err(classify_write_error(err)),
        };
        let opened = match write_result {
            Ok(rows) => rows > 0,
            Err(DbWriteError::Refused(detail)) => return Err(DbWriteError::Refused(detail)),
            Err(DbWriteError::Unknown(detail)) => {
                match self.verify_open_to_all_after_unknown(request_id_i32).await {
                    Ok(Some((status, None))) if status == "analyzed" => true,
                    Ok(Some((status, Some(_)))) if status == "analyzed" => {
                        return Err(DbWriteError::Refused(detail));
                    }
                    Ok(_) => false,
                    Err(verify_err) => {
                        tracing::warn!(%verify_err, request_id, "Freigabe-Prüfung nach unbestätigtem Update fehlgeschlagen");
                        return Err(DbWriteError::Unknown(detail));
                    }
                }
            }
        };
        if !opened {
            return Ok(OpenToAllOutcome::NotOpen);
        }
        let card_updated = match self.refresh_released_card_locked(request_id, reason).await {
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
        Ok(OpenToAllOutcome::Opened { card_updated })
    }

    pub(super) async fn redraw_card_from_db(&self, request_id: i64) -> bool {
        let Ok(Some((_, status, _, _, _, _))) = self.load_request(request_id).await else {
            return false;
        };
        match status.as_str() {
            "analyzed" => {
                let Ok(new_flow) = self.uses_new_flow(request_id).await else {
                    return false;
                };
                if new_flow {
                    let Ok(location) = self.card_location(request_id).await else {
                        return false;
                    };
                    if location.is_none() {
                        let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
                            return false;
                        };
                        return self.post_card_for(request_id_i32).await.is_ok();
                    }
                }
                self.refresh_open_request_message(request_id).await.is_ok()
            }
            "matched" => {
                let Ok(new_flow) = self.uses_new_flow(request_id).await else {
                    return false;
                };
                if new_flow {
                    let _message_guard = self.lock_request_message(request_id).await;
                    let Ok(Some((_, current_status, _, _, _, _))) =
                        self.load_request(request_id).await
                    else {
                        return false;
                    };
                    if current_status != "matched" {
                        return false;
                    }
                    return self.delete_card_locked(request_id).await.is_ok();
                }
                let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") else {
                    return false;
                };
                let _message_guard = self.lock_request_message(request_id).await;
                let Ok(Some((current_request, current_status, _, _, Some(current_message_id), _))) =
                    self.load_request(request_id).await
                else {
                    return false;
                };
                if current_status != "matched" {
                    return false;
                }
                let Ok(Some(session)) = self.active_session(request_id_i32).await else {
                    return false;
                };
                let Some(coach_id) = session.coach_id else {
                    return false;
                };
                self.write_legacy_running_card(
                    &current_request,
                    &session.id,
                    coach_id,
                    current_message_id,
                )
                .await
                .is_ok()
            }
            "completed" => self
                .update_request_message_terminal(
                    request_id,
                    "✅ Coaching abgeschlossen",
                    "✅ abgeschlossen",
                    COACHING_ACCENT_DONE,
                )
                .await
                .is_ok(),
            "cancelled" => self
                .update_request_message_terminal(
                    request_id,
                    "🚫 Coaching abgebrochen",
                    "🚫 abgebrochen",
                    COACHING_ACCENT_CANCELLED,
                )
                .await
                .is_ok(),
            _ => false,
        }
    }

    async fn refresh_released_card_locked(
        &self,
        request_id: i64,
        reason: &str,
    ) -> Result<(), String> {
        let Some((request, status, _, _, _, _)) = self.load_request(request_id).await? else {
            return Ok(());
        };
        if status != "analyzed" {
            return Ok(());
        }
        let Some(location) = self.card_location(request_id).await? else {
            return Ok(());
        };
        let prefix = if reason == "expired" {
            "⏰ Reservierung abgelaufen – "
        } else {
            "🟢 Freigegeben – "
        };
        let unavailable = self.unavailable_coaches(request_id).await?;
        let coachee_id = self.coachee_id(request_id).await?;
        let body = request_edit_body_v2(
            &request,
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line: format!("{prefix}jetzt für alle Coaches offen"),
                accent: COACHING_ACCENT_OPEN,
                include_ai: !request.ai_summary.trim().is_empty(),
                reserved: None,
                unavailable: &unavailable,
                components: location_components(location, &request, coachee_id.as_deref()),
            },
        );
        self.write_card(location, body).await
    }

    async fn update_request_message_terminal(
        &self,
        request_id: i64,
        headline: &str,
        status_line: &str,
        accent: u64,
    ) -> Result<(), String> {
        let _message_guard = self.lock_request_message(request_id).await;
        let Some((request, _, _, _, _, _)) = self.load_request(request_id).await? else {
            return Ok(());
        };
        let Some(location) = self.card_location(request_id).await? else {
            return Ok(());
        };
        if let CardLocation::Card { .. } = location {
            return self.delete_card_locked(request_id).await;
        }
        let body = request_edit_body_v2(
            &request,
            &RequestView {
                headline,
                status_line: status_line.to_string(),
                accent,
                include_ai: !request.ai_summary.trim().is_empty(),
                reserved: None,
                unavailable: &[],
                components: json!([]),
            },
        );
        self.write_card(location, body).await
    }

    pub async fn expire_roles(&self) {
        let now = chrono::Utc::now();
        let guild_id = self.guild_id;

        let active = match sqlx::query_as::<_, ExpiringRole>(&format!(
            r#"
            SELECT bot_request_id, discord_user_id
              FROM coaching.requests
             WHERE role_removed_at IS NULL
               AND role_expires_at IS NOT NULL
               AND role_expires_at < $1
               AND deadline_start_at IS NULL
               AND {}
            "#,
            after_launch_sql("created_at")
        ))
        .bind(now)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "Abgelaufene Coaching-Aktiv-Rollen konnten nicht geladen werden");
                Vec::new()
            }
        };
        for row in active {
            let user_id = match pg_i64_to_u64(row.discord_user_id, "discord_user_id") {
                Ok(id) => id,
                Err(err) => {
                    tracing::warn!(%err, request_id = row.bot_request_id, "Ungültige discord_user_id bei Rollen-Ablauf");
                    continue;
                }
            };
            if !matches!(
                self.drop_active_role_if_unused(
                    user_id,
                    i64::from(row.bot_request_id),
                    "Coaching-Rolle abgelaufen (48h)",
                )
                .await,
                ActiveRoleRemoval::Removed
            ) {
                continue;
            }
            if let Err(err) = sqlx::query!(
                r#"
                UPDATE coaching.requests
                   SET role_removed_at = $1,
                       updated_at = $1
                 WHERE bot_request_id = $2
                "#,
                now,
                row.bot_request_id,
            )
            .execute(&self.pool)
            .await
            {
                tracing::warn!(%err, request_id = row.bot_request_id, "role_removed_at konnte nicht gespeichert werden");
                continue;
            }
            match sqlx::query_scalar!(
                r#"
                SELECT discord_thread_id
                  FROM coaching.sessions
                 WHERE bot_request_id = $1
                   AND status IN ('active', 'waiting_survey')
                 ORDER BY created_at DESC
                 LIMIT 1
                "#,
                row.bot_request_id,
            )
            .fetch_optional(&self.pool)
            .await
            {
                Ok(Some(Some(id))) => match pg_i64_to_u64(id, "discord_thread_id") {
                    Ok(tid) => {
                        let body = thread_card::notice_card(
                            COACHING_ACCENT_CANCELLED,
                            "⏰ Die 48h Coaching-Phase ist abgelaufen. Falls ihr noch keine \
                             Voice-Session hattet, müsst ihr eine neue Anfrage stellen."
                                .to_string(),
                            None,
                        );
                        match self.post_thread_card(tid, body, Vec::new()).await {
                            Ok(ChannelTextOutcome::Sent) => {}
                            Ok(ChannelTextOutcome::Uncertain) => {
                                tracing::warn!(request_id = row.bot_request_id, thread_id = tid, "Ablaufhinweis im Thread: Zustellung unklar, wird nicht wiederholt");
                            }
                            Err(err) => {
                                tracing::warn!(%err, request_id = row.bot_request_id, thread_id = tid, "Ablaufhinweis konnte nicht im Thread gesendet werden");
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(%err, request_id = row.bot_request_id, "Ungültige discord_thread_id bei Rollen-Ablauf");
                    }
                },
                Ok(_) => {}
                Err(err) => {
                    tracing::warn!(%err, request_id = row.bot_request_id, "Coaching-Thread für Ablaufhinweis konnte nicht geladen werden");
                }
            }
        }

        let reward = match sqlx::query_as::<_, (String, Option<i64>)>(&format!(
            r#"
            SELECT id, discord_user_id
              FROM coaching.sessions
             WHERE reward_role_removed_at IS NULL
               AND reward_role_expires_at IS NOT NULL
               AND reward_role_expires_at < $1
               AND {}
            "#,
            after_launch_sql("completed_at")
        ))
        .bind(now)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "Abgelaufene Coaching-Reward-Rollen konnten nicht geladen werden");
                Vec::new()
            }
        };
        for (session_id, discord_user_id) in reward {
            let Some(user_id_i64) = discord_user_id else {
                continue;
            };
            let user_id = match pg_i64_to_u64(user_id_i64, "discord_user_id") {
                Ok(id) => id,
                Err(err) => {
                    tracing::warn!(%err, %session_id, "Ungültige discord_user_id bei Reward-Ablauf");
                    continue;
                }
            };
            let newer_reward = match self
                .other_reward_window_open(&session_id, user_id_i64, now)
                .await
            {
                Ok(open) => open,
                Err(err) => {
                    tracing::warn!(%err, %session_id, "Reward-Rolle bleibt, neuere Sessions unklar");
                    continue;
                }
            };
            if !newer_reward
                && !self
                    .remove_role_logged(
                        guild_id,
                        user_id,
                        COACHING_REWARD_ROLE_ID,
                        "Coaching Reward-Rolle abgelaufen (5 Tage)",
                    )
                    .await
            {
                continue;
            }
            if let Err(err) = sqlx::query!(
                r#"
                UPDATE coaching.sessions
                   SET reward_role_removed_at = $1
                 WHERE id = $2
                "#,
                now,
                session_id,
            )
            .execute(&self.pool)
            .await
            {
                tracing::warn!(%err, %session_id, "reward_role_removed_at konnte nicht gespeichert werden");
            }
        }
    }

    async fn other_reward_window_open(
        &self,
        session_id: &str,
        user_id: i64,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.sessions
                 WHERE discord_user_id = $1
                   AND id <> $2
                   AND reward_role_removed_at IS NULL
                   AND reward_role_expires_at >= $3
            )
            "#,
        )
        .bind(user_id)
        .bind(session_id)
        .bind(now)
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    /// Survey-Poll (Python `_scan_active_sessions`, 60-s-Loop): alle aktiven
    /// Sessions ohne gesendete Umfrage prüfen.
    pub async fn scan_survey_sessions(&self) {
        self.reconcile_terminal_requests().await;
        for session in self.load_survey_sessions(None).await {
            self.process_survey_session(session).await;
        }
    }

    /// Offene Anfragen nachziehen, deren Session schon fertig ist.
    /// Der Dienst schliesst den Zustand selbst, statt ihn in der Tabelle
    /// hängen zu lassen.
    pub async fn reconcile_terminal_requests(&self) {
        let rows = match sqlx::query(&format!(
            r#"
            SELECT DISTINCT ON (r.bot_request_id)
                   r.bot_request_id AS bot_request_id,
                   r.discord_user_id AS discord_user_id,
                   s.id AS session_id,
                   s.status AS session_status,
                   {COACH_DISCORD_ID_SQL} AS coach_discord_id
              FROM coaching.requests r
              JOIN coaching.sessions s
                ON s.bot_request_id = r.bot_request_id
                OR (
                    s.website_request_id IS NOT NULL
                    AND r.website_request_id IS NOT NULL
                    AND s.website_request_id = r.website_request_id
                )
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
             WHERE r.bot_request_id IS NOT NULL
               AND ({request_created_after_launch} OR {request_after_launch} OR {session_completed_after_launch})
               AND COALESCE(r.status, '') NOT IN ('completed', 'cancelled', 'invalid')
               AND s.status IN ('completed', 'cancelled')
               AND NOT EXISTS (
                   SELECT 1
                     FROM coaching.sessions s2
                    WHERE (
                        s2.bot_request_id = r.bot_request_id
                        OR (
                            s2.website_request_id IS NOT NULL
                            AND r.website_request_id IS NOT NULL
                            AND s2.website_request_id = r.website_request_id
                        )
                    )
                    AND s2.status = 'active'
               )
             ORDER BY r.bot_request_id,
                      s.completed_at DESC NULLS LAST,
                      s.created_at DESC NULLS LAST
             LIMIT 25
            "#,
            request_after_launch = new_flow_sql("r.deadline_start_at"),
            request_created_after_launch = after_launch_sql("r.created_at"),
            session_completed_after_launch = after_launch_sql("s.completed_at"),
        ))
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "Abzuschließende Coaching-Anfragen konnten nicht geladen werden");
                return;
            }
        };

        for row in rows {
            let request_id = match row.try_get::<Option<i32>, _>("bot_request_id") {
                Ok(Some(id)) => i64::from(id),
                Ok(None) => continue,
                Err(err) => {
                    tracing::warn!(%err, "Reconcile: bot_request_id nicht lesbar");
                    continue;
                }
            };
            let session_status = match row.try_get::<String, _>("session_status") {
                Ok(status) => status,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Reconcile: session_status nicht lesbar");
                    continue;
                }
            };
            let session_id = match row.try_get::<String, _>("session_id") {
                Ok(id) => Some(id),
                Err(err) => {
                    tracing::warn!(%err, request_id, "Reconcile: session_id nicht lesbar");
                    None
                }
            };
            let coach_id = match row.try_get::<Option<i64>, _>("coach_discord_id") {
                Ok(Some(value)) => match pg_i64_to_u64(value, "coach_discord_id") {
                    Ok(id) => Some(id),
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Reconcile: coach_discord_id ungültig");
                        None
                    }
                },
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Reconcile: coach_discord_id nicht lesbar");
                    None
                }
            };
            let user_id = match row.try_get::<Option<i64>, _>("discord_user_id") {
                Ok(Some(value)) => match pg_i64_to_u64(value, "discord_user_id") {
                    Ok(id) => Some(id),
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Reconcile: discord_user_id ungültig");
                        None
                    }
                },
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Reconcile: discord_user_id nicht lesbar");
                    None
                }
            };
            if self
                .sync_request_to_session_terminal(
                    request_id,
                    &session_status,
                    coach_id,
                    session_id.as_deref(),
                    user_id,
                    false,
                )
                .await
                .is_ok()
            {
                if let Some(uid) = user_id {
                    match self.uses_new_flow(request_id).await {
                        Ok(true) => self.clean_up_terminal(request_id, uid).await,
                        Ok(false) => {}
                        Err(err) => {
                            tracing::warn!(%err, request_id, "Coaching-Ablauf beim Reconcile nicht prüfbar");
                        }
                    }
                }
            }
        }
    }

    async fn sync_request_to_session_terminal(
        &self,
        request_id: i64,
        session_status: &str,
        coach_id: Option<u64>,
        session_id: Option<&str>,
        user_id: Option<u64>,
        role_already_removed: bool,
    ) -> Result<(), String> {
        let now = chrono::Utc::now();
        let (request_status, headline, status_line, accent) = if session_status == "cancelled" {
            (
                "cancelled",
                "🚫 Coaching abgebrochen",
                "🚫 abgebrochen",
                COACHING_ACCENT_CANCELLED,
            )
        } else {
            (
                "completed",
                "✅ Coaching abgeschlossen",
                "✅ abgeschlossen",
                COACHING_ACCENT_DONE,
            )
        };
        // Aktiv-Rolle wirklich entfernen, nicht nur role_removed_at setzen:
        // complete_session raeumt die Rolle vor genau diesem Aufruf weg (und
        // meldet das ueber role_already_removed durch, statt hier ein
        // zweites Mal zu pruefen — die Rolle ist zu diesem Zeitpunkt schon
        // weg, der Guard unten wuerde sie sonst faelschlich stehen lassen und
        // role_removed_at nie setzen). Der Reconcile-Pfad (Session endete
        // ausserhalb des Claim-Buttons) hatte weder Vorab-Entfernung noch
        // User-Kontext und liess die Rolle stehen, wodurch expire_roles sie
        // nie wieder sah (Filter role_removed_at IS NULL).
        // Die Rolle ist global pro Guild, kein Per-Request-Objekt: fuer den
        // Reconcile-Fall erst pruefen, ob derselbe Nutzer noch eine andere
        // offene Anfrage oder aktive Session hat, sonst reisst der
        // 60s-Reconcile-Tick einer alten Anfrage die Rolle mitten aus einer
        // neuen, laufenden Session.
        let mut role_actually_removed = role_already_removed;
        if !role_already_removed {
            if let Some(user_id) = user_id {
                role_actually_removed = matches!(
                    self.drop_active_role_if_unused(
                        user_id,
                        request_id,
                        "Coaching-Anfrage automatisch geschlossen",
                    )
                    .await,
                    ActiveRoleRemoval::Removed
                );
            }
        }
        let request_id_i32 = match i64_to_i32(request_id, "request_id") {
            Ok(id) => id,
            Err(err) => {
                tracing::warn!(%err, request_id, "Ungültige request_id beim Abschluss-Abgleich");
                return Err(err.to_string());
            }
        };
        let role_removed_value = role_actually_removed.then_some(now);
        if let Err(err) = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = $1,
                   role_removed_at = COALESCE(role_removed_at, $2),
                   updated_at = $3
             WHERE bot_request_id = $4
               AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid')
            "#,
        )
        .bind(request_status)
        .bind(role_removed_value)
        .bind(now)
        .bind(request_id_i32)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%err, request_id, "Anfrage-Endzustand konnte nicht gespeichert werden");
            return Err(err.to_string());
        }
        if let Err(err) = self
            .update_request_message_terminal(request_id, headline, status_line, accent)
            .await
        {
            tracing::warn!(%err, request_id, "Coaching-Karte im Endzustand nicht aktualisiert");
        }
        let coach_name = match coach_id {
            Some(coach_id) => self.port.member_display_name(self.guild_id, coach_id).await,
            None => String::new(),
        };
        self.mirror_to_website(MirrorOpts {
            request_id,
            coach_discord_id: coach_id,
            coach_username: (!coach_name.is_empty()).then_some(coach_name),
            session_status: Some(request_status.to_string()),
            bot_session_id: session_id.map(str::to_string),
            ..MirrorOpts::default()
        });
        Ok(())
    }

    /// Voice-getriggerte Prüfung (Python `on_voice_state_update`): nur die
    /// Sessions, an denen dieses Mitglied als User oder Coach beteiligt ist.
    pub async fn survey_sessions_for_member(&self, member_id: u64) {
        for session in self.load_survey_sessions(Some(member_id)).await {
            self.process_survey_session(session).await;
        }
    }

    async fn load_survey_sessions(&self, member: Option<u64>) -> Vec<SurveySession> {
        let member_i64 = match member {
            Some(value) => match u64_to_i64(value, "member_id") {
                Ok(id) => Some(id),
                Err(err) => {
                    tracing::warn!(%err, member_id = value, "Ungültige member_id beim Survey-Scan");
                    return Vec::new();
                }
            },
            None => None,
        };
        let rows = match sqlx::query(&format!(
            r#"
            SELECT DISTINCT ON (s.id)
                   s.id, {COACH_DISCORD_ID_SQL} AS coach_discord_id,
                   s.discord_user_id, s.voice_started_at, s.voice_last_seen_at,
                   COALESCE(s.bot_request_id, r.bot_request_id) AS bot_request_id,
                   COALESCE({session_after_launch} OR {request_new_flow} OR {voice_after_launch}, false)
                       AS completion_allowed
              FROM coaching.sessions s
              LEFT JOIN coaching.coaches c ON c.id = s.coach_id
              LEFT JOIN coaching.requests r
                ON r.bot_request_id = s.bot_request_id
                OR (
                    s.website_request_id IS NOT NULL
                    AND r.website_request_id IS NOT NULL
                    AND s.website_request_id = r.website_request_id
                )
             WHERE s.status = 'active'
               AND s.survey_sent_at IS NULL
               AND ({session_after_launch} OR {request_new_flow} OR {voice_tracked} OR ({future_only}))
               AND (NOT $2 OR ({future_only}))
               AND (
                    $1::bigint IS NULL
                    OR s.discord_user_id = $1
                    OR {COACH_DISCORD_ID_SQL} = $1
               )
             ORDER BY s.id
            "#,
            session_after_launch = after_launch_sql("s.created_at"),
            future_only = future_only::future_only_sql(),
            request_new_flow = new_flow_sql("r.deadline_start_at"),
            voice_tracked = new_flow_sql("s.voice_started_at"),
            voice_after_launch =
                after_launch_sql("COALESCE(s.voice_last_seen_at, s.voice_started_at)"),
        ))
        .bind(member_i64)
        .bind(self.port.future_only_delivery_required())
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(err) => {
                tracing::warn!(%err, "Aktive Coaching-Sessions konnten nicht geladen werden");
                return Vec::new();
            }
        };
        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            match parse_survey_session_row(&row) {
                Ok(Some(session)) => sessions.push(session),
                Ok(None) => {}
                Err(err) => tracing::warn!(%err, "Aktive Coaching-Session nicht lesbar"),
            }
        }
        sessions
    }

    async fn process_survey_session(&self, session: SurveySession) {
        let guild = self.guild_id;
        let Some(coach_id) = session.coach_id else {
            tracing::warn!(
                session_id = %session.id,
                "Coaching-Survey: aktive Session ohne gueltige coach_id uebersprungen"
            );
            return;
        };
        let user_vc = self
            .port
            .member_voice_channel_in_category(guild, session.user_id, COACHING_VOICE_CATEGORY_ID)
            .await;
        let coach_vc = self
            .port
            .member_voice_channel_in_category(guild, coach_id, COACHING_VOICE_CATEGORY_ID)
            .await;
        let now = self.now();

        if let Some(vc_u64) = user_vc.filter(|_| user_vc == coach_vc) {
            let vc = match u64_to_i64(vc_u64, "voice_channel_id") {
                Ok(vc) => vc,
                Err(err) => {
                    tracing::warn!(%err, session_id = %session.id, "Ungültige Voice-Channel-ID");
                    return;
                }
            };
            if let Err(err) = sqlx::query!(
                r#"
                UPDATE coaching.sessions
                   SET voice_channel_id = $1,
                       voice_started_at = COALESCE(voice_started_at, $2),
                       voice_last_seen_at = $2
                 WHERE id = $3
                "#,
                vc,
                now,
                session.id,
            )
            .execute(&self.pool)
            .await
            {
                tracing::warn!(%err, session_id = %session.id, "Voice-Tracking der Coaching-Session konnte nicht gespeichert werden");
            }
            return;
        }

        if session.voice_started_at.is_none() || !session.completion_allowed {
            return;
        }
        if user_vc.is_none() && coach_vc.is_none() && !self.port.voice_state_known(guild).await {
            return;
        }

        let separated_since = session.voice_last_seen_at.or(session.voice_started_at);
        if separated_since.is_some_and(|since| now.timestamp() - since < VOICE_SEPARATION_SECS) {
            return;
        }

        if let Err(err) = self.complete_session(session, coach_id).await {
            tracing::warn!(
                ?err,
                "Automatisches Abschließen der Coaching-Session fehlgeschlagen"
            );
        }
    }

    async fn claim_session_completion(&self, session_id: &str) -> Result<bool, DbWriteError> {
        let now = self.now();
        let reward_expiry = now + chrono::Duration::seconds(REWARD_ROLE_DURATION_SECS);
        let claimed = sqlx::query(
            r#"
            UPDATE coaching.sessions
               SET status = 'completed',
                   end_reason = 'completed',
                   completed_at = $1,
                   reward_role_expires_at = $2,
                   voice_last_seen_at = $1
             WHERE id = $3 AND status = 'active' AND survey_sent_at IS NULL
            "#,
        )
        .bind(now)
        .bind(reward_expiry)
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(classify_write_error)?
        .rows_affected();
        #[cfg(test)]
        if self
            .test_faults
            .drop_next_claim_completion_reply
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(DbWriteError::Unknown(
                "simulated lost claim completion reply".to_string(),
            ));
        }
        Ok(claimed > 0)
    }

    async fn verify_session_completion_after_unknown(
        &self,
        session_id: &str,
    ) -> Result<SessionCompletionState, String> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err("simulated verify read failure".to_string());
        }
        let status = sqlx::query_scalar::<_, Option<String>>(
            "SELECT status FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?
        .flatten();
        Ok(match status.as_deref() {
            Some("completed") => SessionCompletionState::Completed,
            Some("active") => SessionCompletionState::StillActive,
            _ => SessionCompletionState::NotActive,
        })
    }

    async fn spawn_session_completion(
        self: &Arc<Self>,
        session: SurveySession,
        coach_id: u64,
    ) -> &'static str {
        let role_needed = self
            .active_role_still_needed(session.user_id, session.request_id)
            .await;
        let note = if role_needed.is_err() {
            ROLE_CHECK_FAILED_NOTE
        } else {
            ""
        };
        let runner = self.clone();
        tokio::spawn(async move {
            runner
                .finish_session_completion(session, coach_id, role_needed)
                .await;
        });
        note
    }

    async fn completion_rewards_open(&self, session_id: &str) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"
            SELECT EXISTS (
                SELECT 1
                  FROM coaching.sessions
                 WHERE id = $1
                   AND end_reason = 'completed'
                   AND reward_role_expires_at > $2
            )
            "#,
        )
        .bind(session_id)
        .bind(self.now())
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    async fn deliver_completion_rewards(&self, session: &SurveySession, coach_name: &str) {
        if let Err(err) = self.grant_reward_role(&session.id, session.user_id).await {
            tracing::warn!(%err, user_id = session.user_id, "Feedback-Rolle nicht vergeben, der Tick versucht es erneut");
        }
        if let Err(err) = self
            .send_survey(&session.id, session.user_id, coach_name)
            .await
        {
            tracing::warn!(%err, user_id = session.user_id, "Coaching-Survey-DM nicht zugestellt, der Tick versucht es erneut");
        }
    }

    async fn finish_session_completion(
        &self,
        session: SurveySession,
        coach_id: u64,
        role_needed: Result<bool, String>,
    ) {
        let role_removed = matches!(
            self.drop_active_role_after_check(
                role_needed,
                session.user_id,
                "Coaching Session beendet",
            )
            .await,
            ActiveRoleRemoval::Removed
        );
        let coach_name = self.port.member_display_name(self.guild_id, coach_id).await;
        match self.completion_rewards_open(&session.id).await {
            Ok(true) => self.deliver_completion_rewards(&session, &coach_name).await,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%err, session_id = session.id, "Feedback-Zeitraum nicht lesbar, der Tick versucht es erneut");
            }
        }

        let rid = session.request_id;
        if self
            .sync_request_to_session_terminal(
                rid,
                "completed",
                Some(coach_id),
                Some(session.id.as_str()),
                Some(session.user_id),
                role_removed,
            )
            .await
            .is_err()
        {
            return;
        }
        match self.uses_new_flow(rid).await {
            Ok(true) => self.clean_up_terminal(rid, session.user_id).await,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(%err, request_id = rid, "Coaching-Ablauf beim Abschluss nicht prüfbar");
            }
        }
    }

    async fn complete_session(
        &self,
        session: SurveySession,
        coach_id: u64,
    ) -> Result<bool, DbWriteError> {
        let claimed = match self.claim_session_completion(&session.id).await {
            Ok(claimed) => claimed,
            Err(DbWriteError::Refused(err)) => return Err(DbWriteError::Refused(err)),
            Err(DbWriteError::Unknown(detail)) => {
                match self
                    .verify_session_completion_after_unknown(&session.id)
                    .await
                {
                    Ok(SessionCompletionState::Completed) => true,
                    Ok(SessionCompletionState::StillActive) => {
                        return Err(DbWriteError::Refused(detail));
                    }
                    Ok(SessionCompletionState::NotActive) => false,
                    Err(verify_err) => {
                        tracing::warn!(
                            %verify_err,
                            session_id = %session.id,
                            "Abschluss-Prüfung nach unbestätigtem Update fehlgeschlagen"
                        );
                        return Err(DbWriteError::Unknown(detail));
                    }
                }
            }
        };
        if !claimed {
            return Ok(false);
        }
        let role_needed = self
            .active_role_still_needed(session.user_id, session.request_id)
            .await;
        self.finish_session_completion(session, coach_id, role_needed)
            .await;
        Ok(true)
    }

    pub(super) async fn grant_reward_role(
        &self,
        session_id: &str,
        user_id: u64,
    ) -> Result<(), String> {
        let _reward_guard = self.lock_session_reward(session_id).await;
        self.attempt_effect(
            effect_attempts::EFFECT_REWARD_ROLE,
            session_id,
            self.grant_reward_role_once(session_id, user_id),
        )
        .await
    }

    async fn grant_reward_role_once(
        &self,
        session_id: &str,
        user_id: u64,
    ) -> Result<effect_attempts::Attempt, String> {
        let already_handled = sqlx::query_scalar::<_, bool>(
            "SELECT reward_role_granted_at IS NOT NULL OR reward_role_removed_at IS NOT NULL FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        match already_handled {
            Some(true) => return Ok(effect_attempts::Attempt::Done),
            None => return Ok(effect_attempts::Attempt::Permanent),
            Some(false) => {}
        }
        self.add_role_if_missing(
            self.guild_id,
            user_id,
            COACHING_REWARD_ROLE_ID,
            "Coaching abgeschlossen - Feedback-Berechtigung",
        )
        .await?;
        sqlx::query(
            "UPDATE coaching.sessions SET reward_role_granted_at = COALESCE(reward_role_granted_at, $1) WHERE id = $2",
        )
        .bind(self.now())
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        Ok(effect_attempts::Attempt::Done)
    }

    pub(super) async fn send_survey(
        &self,
        session_id: &str,
        user_id: u64,
        coach_name: &str,
    ) -> Result<(), String> {
        let _reward_guard = self.lock_session_reward(session_id).await;
        self.attempt_effect(
            effect_attempts::EFFECT_SURVEY_DM,
            session_id,
            self.send_survey_once(session_id, user_id, coach_name),
        )
        .await
    }

    async fn send_survey_once(
        &self,
        session_id: &str,
        user_id: u64,
        coach_name: &str,
    ) -> Result<effect_attempts::Attempt, String> {
        let already_sent = sqlx::query_scalar::<_, bool>(
            "SELECT survey_sent_at IS NOT NULL FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        match already_sent {
            Some(true) => return Ok(effect_attempts::Attempt::Done),
            None => return Ok(effect_attempts::Attempt::Permanent),
            Some(false) => {}
        }
        if !self.session_delivery_allowed(session_id).await? {
            return Ok(effect_attempts::Attempt::Permanent);
        }
        let outcome = self
            .send_claimed(
                effect_attempts::EFFECT_SURVEY_DM,
                session_id,
                self.port
                    .send_dm_embed(user_id, survey_embed(coach_name, self.guild_id)),
            )
            .await?;
        match outcome {
            DmOutcome::Sent => {}
            DmOutcome::Uncertain => {
                tracing::warn!(
                    session_id,
                    user_id,
                    "Coaching-Survey-DM: Zustellung unklar, wird nicht wiederholt"
                );
                return Ok(effect_attempts::Attempt::Permanent);
            }
            DmOutcome::Closed | DmOutcome::OptedOut | DmOutcome::Suppressed => {
                return Ok(effect_attempts::Attempt::Permanent);
            }
        }
        sqlx::query(
            "UPDATE coaching.sessions SET survey_sent_at = COALESCE(survey_sent_at, $1) WHERE id = $2",
        )
        .bind(self.now())
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        Ok(effect_attempts::Attempt::Done)
    }

    async fn member_has_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<bool, String> {
        Ok(self
            .port
            .member_role_ids(guild_id, user_id)
            .await?
            .contains(&role_id))
    }

    async fn add_role_if_missing(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        if self.member_has_role(guild_id, user_id, role_id).await? {
            return Ok(());
        }
        self.port.add_role(guild_id, user_id, role_id, reason).await
    }

    async fn remove_role_if_present(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        if !self.member_has_role(guild_id, user_id, role_id).await? {
            return Ok(());
        }
        self.port
            .remove_role(guild_id, user_id, role_id, reason)
            .await
    }

    async fn grant_legacy_session_role(
        &self,
        guild_id: u64,
        user_id: u64,
        session_id: &str,
        assigned_at: chrono::DateTime<chrono::Utc>,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), String> {
        let _reward_guard = self.lock_session_reward(session_id).await;
        let already_assigned = sqlx::query_scalar::<_, bool>(
            "SELECT role_assigned_at IS NOT NULL FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| err.to_string())?;
        if already_assigned == Some(true) {
            return Ok(());
        }
        if let Err(err) = self
            .add_role_if_missing(
                guild_id,
                user_id,
                COACHING_ACTIVE_ROLE_ID,
                "Coaching Session gestartet",
            )
            .await
        {
            tracing::warn!(%err, user_id, "Coaching-Rolle konnte nicht vergeben werden");
            return Err(err);
        }
        if let Err(err) = sqlx::query(
            "UPDATE coaching.sessions SET role_assigned_at = COALESCE(role_assigned_at, $1), role_expires_at = COALESCE(role_expires_at, $2) WHERE id = $3",
        )
        .bind(assigned_at)
        .bind(expires_at)
        .bind(session_id)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(%err, session_id, "Rollen-Zeitpunkt der Session nicht gespeichert");
        }
        Ok(())
    }

    async fn claim_legacy_followup(
        &self,
        session_id: &str,
        marker: LegacyFollowupMarker,
    ) -> Result<bool, String> {
        let col = marker.column();
        let unclear = marker.unclear_column();
        let rows = sqlx::query(&format!(
            "UPDATE coaching.sessions SET {col} = $1, {unclear} = $1 WHERE id = $2 AND {col} IS NULL"
        ))
        .bind(self.now())
        .bind(session_id)
        .execute(&self.pool)
        .await
        .map_err(|err| err.to_string())?
        .rows_affected();
        Ok(rows > 0)
    }

    async fn release_legacy_followup(&self, session_id: &str, marker: LegacyFollowupMarker) {
        let col = marker.column();
        let unclear = marker.unclear_column();
        if let Err(err) = sqlx::query(&format!(
            "UPDATE coaching.sessions SET {col} = NULL, {unclear} = NULL WHERE id = $1"
        ))
        .bind(session_id)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(
                %err,
                session_id,
                marker = col,
                "Follow-up-Marker konnte nach Fehler nicht freigegeben werden"
            );
        }
    }

    async fn confirm_legacy_followup(&self, session_id: &str, marker: LegacyFollowupMarker) {
        let unclear = marker.unclear_column();
        if let Err(err) = sqlx::query(&format!(
            "UPDATE coaching.sessions SET {unclear} = NULL WHERE id = $1"
        ))
        .bind(session_id)
        .execute(&self.pool)
        .await
        {
            tracing::warn!(
                %err,
                session_id,
                marker = marker.column(),
                "Zustellung nicht als bestätigt speicherbar, gilt weiter als unklar"
            );
        }
    }

    async fn legacy_send_unclear(
        &self,
        session_id: &str,
        marker: LegacyFollowupMarker,
    ) -> Result<bool, String> {
        let unclear = marker.unclear_column();
        sqlx::query_scalar::<_, bool>(&format!(
            "SELECT {unclear} IS NOT NULL FROM coaching.sessions WHERE id = $1"
        ))
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .map_err(|err| err.to_string())
    }

    async fn is_session_thread(&self, session_id: &str, channel_id: u64) -> bool {
        match claim::recorded_thread_id(&self.pool, session_id).await {
            Ok(thread_id) => thread_id.and_then(|id| u64::try_from(id).ok()) == Some(channel_id),
            Err(err) => {
                tracing::warn!(%err, session_id, channel_id, "Coaching-Thread nicht lesbar, Abbruch-Hinweis geht als Text raus");
                false
            }
        }
    }

    async fn send_cancel_notice(
        &self,
        session_id: &str,
        channel_id: u64,
        text: String,
    ) -> Result<ChannelTextOutcome, String> {
        if !self.is_session_thread(session_id, channel_id).await {
            return self.port.send_channel_text(channel_id, &text).await;
        }
        let body = thread_card::notice_card(COACHING_ACCENT_CANCELLED, text, None);
        self.post_thread_card(channel_id, body, Vec::new()).await
    }

    async fn send_legacy_channel_notice<F>(
        &self,
        session_id: &str,
        marker: LegacyFollowupMarker,
        send: F,
    ) -> LegacyChannelNotice
    where
        F: std::future::Future<Output = Result<ChannelTextOutcome, String>>,
    {
        match self.claim_legacy_followup(session_id, marker).await {
            Ok(true) => LegacyChannelNotice {
                attempted: true,
                note: match send.await {
                    Ok(ChannelTextOutcome::Sent) => {
                        self.confirm_legacy_followup(session_id, marker).await;
                        None
                    }
                    Ok(ChannelTextOutcome::Uncertain) => Some(LEGACY_CHANNEL_NOTICE_UNCLEAR),
                    Err(err) => {
                        self.release_legacy_followup(session_id, marker).await;
                        tracing::warn!(%err, session_id, marker = marker.column(), "Channel-Hinweis fehlgeschlagen");
                        Some(LEGACY_CHANNEL_NOTICE_FAILED)
                    }
                },
            },
            Ok(false) => LegacyChannelNotice {
                attempted: false,
                note: match self.legacy_send_unclear(session_id, marker).await {
                    Ok(true) => Some(LEGACY_CHANNEL_NOTICE_UNCLEAR),
                    Ok(false) => None,
                    Err(err) => {
                        tracing::warn!(%err, session_id, marker = marker.column(), "Stand des Channel-Hinweises nicht lesbar");
                        Some(LEGACY_CHANNEL_NOTICE_UNREAD)
                    }
                },
            },
            Err(err) => {
                tracing::warn!(%err, session_id, marker = marker.column(), "Channel-Marker nicht speicherbar");
                LegacyChannelNotice {
                    attempted: false,
                    note: Some(LEGACY_CHANNEL_NOTICE_FAILED),
                }
            }
        }
    }

    async fn active_legacy_claim_session(
        &self,
        request_id: i32,
    ) -> Result<Option<LegacyClaimSession>, String> {
        let row = sqlx::query(&format!(
            r#"
            SELECT s.id, {COACH_DISCORD_ID_SQL} AS coach_discord_id, s.created_at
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
        .map_err(|err| err.to_string())?;
        let Some(row) = row else {
            return Ok(None);
        };
        let coach_id = match row
            .try_get::<Option<i64>, _>("coach_discord_id")
            .map_err(|err| err.to_string())?
        {
            Some(value) => {
                Some(pg_i64_to_u64(value, "coach_discord_id").map_err(|err| err.to_string())?)
            }
            None => None,
        };
        Ok(Some(LegacyClaimSession {
            id: row.try_get("id").map_err(|err| err.to_string())?,
            coach_id,
            created_at: row.try_get("created_at").map_err(|err| err.to_string())?,
        }))
    }

    async fn commit_legacy_claim(
        &self,
        request: &RequestData,
        request_id_i32: i32,
        uid: i64,
        channel_id: i64,
        coach_id: u64,
        is_owner: bool,
    ) -> Result<LegacyClaimCommit, DbWriteError> {
        let session_id = new_session_id();
        let assigned_at = self.now();
        let coach_id_str = coach_id.to_string();
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        let updated = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   updated_at = $1
             WHERE bot_request_id = $2
               AND status = 'analyzed'
               AND (
                 $3
                 OR assigned_coach_id IS NULL
                 OR assigned_coach_id = $4
                 OR reserved_until IS NULL
                 OR reserved_until <= $1
               )
            "#,
        )
        .bind(assigned_at)
        .bind(request_id_i32)
        .bind(is_owner)
        .bind(&coach_id_str)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?
        .rows_affected();
        if updated == 0 {
            tx.rollback()
                .await
                .map_err(|err| DbWriteError::Refused(err.to_string()))?;
            return Ok(LegacyClaimCommit::NotClaimed);
        }
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ($1, $2, $3, $4, $5, $6, 'active', $7)
            "#,
        )
        .bind(&session_id)
        .bind(request_id_i32)
        .bind(&coach_id_str)
        .bind(uid)
        .bind(request.username.clone())
        .bind(channel_id)
        .bind(assigned_at)
        .execute(&mut *tx)
        .await
        .map_err(|err| DbWriteError::Refused(err.to_string()))?;
        if let Err(err) = tx.commit().await {
            let classified = classify_write_error(err);
            if let DbWriteError::Unknown(detail) = classified {
                return self
                    .verify_legacy_claim_after_unknown(request.id, &session_id, assigned_at, detail)
                    .await;
            }
            return Err(classified);
        }
        #[cfg(test)]
        if self
            .test_faults
            .drop_next_legacy_claim_reply
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return self
                .verify_legacy_claim_after_unknown(
                    request.id,
                    &session_id,
                    assigned_at,
                    "simulated lost legacy claim commit reply".to_string(),
                )
                .await;
        }
        Ok(LegacyClaimCommit::Claimed {
            session_id,
            assigned_at,
        })
    }

    async fn verify_legacy_claim_after_unknown(
        &self,
        request_id: i64,
        session_id: &str,
        assigned_at: chrono::DateTime<chrono::Utc>,
        detail: String,
    ) -> Result<LegacyClaimCommit, DbWriteError> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            tracing::warn!(
                request_id,
                "Claim-Prüfung nach Commit-Fehler fehlgeschlagen"
            );
            return Err(DbWriteError::Unknown(detail));
        }
        match sqlx::query_scalar::<_, i32>("SELECT 1 FROM coaching.sessions WHERE id = $1")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
        {
            Ok(Some(_)) => Ok(LegacyClaimCommit::Claimed {
                session_id: session_id.to_string(),
                assigned_at,
            }),
            Ok(None) => Err(DbWriteError::Refused(detail)),
            Err(verify_err) => {
                tracing::warn!(%verify_err, request_id, "Claim-Prüfung nach Commit-Fehler fehlgeschlagen");
                Err(DbWriteError::Unknown(detail))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_legacy_claim_followups(
        &self,
        request: &RequestData,
        session_id: &str,
        coach_id: u64,
        coach_name: &str,
        guild_id: u64,
        channel_id: u64,
        message_id: Option<u64>,
        assigned_at: chrono::DateTime<chrono::Utc>,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> BridgeReply {
        let mut failed_notes: Vec<&'static str> = Vec::new();
        if self
            .grant_legacy_session_role(
                guild_id,
                request.user_id,
                session_id,
                assigned_at,
                expires_at,
            )
            .await
            .is_err()
        {
            failed_notes.push("Coaching-Rolle konnte nicht vergeben werden");
        }
        let _followup_guard = self.lock_legacy_followup(request.id).await;
        let dm_note = match self
            .claim_legacy_followup(session_id, LegacyFollowupMarker::ClaimPlayerDm)
            .await
        {
            Ok(true) => match self.request_delivery_allowed(request.id).await {
                Ok(true) => match self
                    .port
                    .send_dm(
                        request.user_id,
                        &format!(
                            "🎉 Ein Coach hat sich für deine Anfrage gemeldet!\n\n**Coach:** {coach_name}\n\nSchau in den Coaching-Channel um euch abzustimmen und das Coaching innerhalb der nächsten **7 Tage** durchzuführen."
                        ),
                    )
                    .await
                {
                    Ok(DmOutcome::Sent) => {
                        self.confirm_legacy_followup(
                            session_id,
                            LegacyFollowupMarker::ClaimPlayerDm,
                        )
                        .await;
                        ""
                    }
                    Ok(DmOutcome::Uncertain) => LEGACY_CLAIM_DM_UNCLEAR,
                    Ok(DmOutcome::Closed | DmOutcome::OptedOut | DmOutcome::Suppressed)
                    | Err(_) => {
                        self.release_legacy_followup(
                            session_id,
                            LegacyFollowupMarker::ClaimPlayerDm,
                        )
                        .await;
                        LEGACY_CLAIM_DM_FAILED
                    }
                },
                Ok(false) => {
                    self.release_legacy_followup(session_id, LegacyFollowupMarker::ClaimPlayerDm)
                        .await;
                    " (Keine automatische DM für diese Anfrage. Bitte im Channel mit dem Spieler abstimmen.)"
                }
                Err(err) => {
                    self.release_legacy_followup(session_id, LegacyFollowupMarker::ClaimPlayerDm)
                        .await;
                    tracing::warn!(%err, request_id = request.id, "DM-Freigabe nach Claim nicht prüfbar");
                    " (DM-Freigabe konnte nicht geprüft werden, bitte im Channel anpingen.)"
                }
            },
            Ok(false) => match self
                .legacy_send_unclear(session_id, LegacyFollowupMarker::ClaimPlayerDm)
                .await
            {
                Ok(true) => LEGACY_CLAIM_DM_UNCLEAR,
                Ok(false) => "",
                Err(err) => {
                    tracing::warn!(%err, session_id, "DM-Stand nach Claim nicht lesbar");
                    LEGACY_CLAIM_DM_UNREAD
                }
            },
            Err(err) => {
                tracing::warn!(%err, session_id, "DM-Marker nach Claim nicht speicherbar");
                LEGACY_CLAIM_DM_FAILED
            }
        };
        let claim_text = format!(
            "✅ <@{}> – **{coach_name}** ist jetzt dein Coach! Stimmt euch hier ab.",
            request.user_id
        );
        let notice = self
            .send_legacy_channel_notice(
                session_id,
                LegacyFollowupMarker::ClaimChannelNotice,
                self.port.send_channel_text(channel_id, &claim_text),
            )
            .await;
        failed_notes.extend(notice.note);
        if let Some(message_id) = message_id {
            let _message_guard = self.lock_request_message(request.id).await;
            if let Err(err) = self
                .write_legacy_running_card(request, session_id, coach_id, message_id)
                .await
            {
                tracing::warn!(%err, request_id = request.id, "Coaching-Karte nach Claim nicht aktualisiert");
                failed_notes.push("Coaching-Karte konnte nicht aktualisiert werden");
            }
        }
        self.mirror_to_website(MirrorOpts {
            request_id: request.id,
            coach_discord_id: Some(coach_id),
            coach_username: Some(coach_name.to_string()),
            session_status: Some("active".to_string()),
            ..MirrorOpts::default()
        });
        let extra = if failed_notes.is_empty() {
            String::new()
        } else {
            format!(" Hinweis: {}.", failed_notes.join(", "))
        };
        BridgeReply::ephemeral_text(format!(
            "✅ Session mit {} gestartet!{dm_note}{extra}",
            request.username
        ))
    }

    async fn mark_request_cancelled(&self, request_id_i32: i32) -> bool {
        let updated = sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'cancelled',
                   updated_at = $1
             WHERE bot_request_id = $2
               AND COALESCE(status, '') NOT IN ('completed', 'cancelled', 'invalid')
               AND NOT EXISTS (
                   SELECT 1
                     FROM coaching.sessions
                    WHERE bot_request_id = $2
                      AND status = 'active'
               )
            "#,
        )
        .bind(self.now())
        .bind(request_id_i32)
        .execute(&self.pool)
        .await;
        if let Err(err) = updated {
            tracing::warn!(%err, request_id = request_id_i32, "Anfrage-Status nach Abbruch nicht gespeichert, der Abgleich holt ihn nach");
            return false;
        }
        true
    }

    async fn cancel_legacy_session(
        &self,
        session_id: &str,
        now_dt: chrono::DateTime<chrono::Utc>,
    ) -> Result<LegacyCancelCommit, DbWriteError> {
        let cancelled = match sqlx::query(
            r#"
            UPDATE coaching.sessions
               SET status = 'cancelled',
                   end_reason = 'no_show',
                   completed_at = $1
             WHERE id = $2
               AND status = 'active'
            "#,
        )
        .bind(now_dt)
        .bind(session_id)
        .execute(&self.pool)
        .await
        {
            Ok(result) => result.rows_affected(),
            Err(err) => {
                let classified = classify_write_error(err);
                if let DbWriteError::Unknown(detail) = classified {
                    return self
                        .verify_legacy_cancel_after_unknown(session_id, detail)
                        .await;
                }
                return Err(classified);
            }
        };
        if cancelled == 0 {
            let status = sqlx::query_scalar::<_, Option<String>>(
                "SELECT status FROM coaching.sessions WHERE id = $1",
            )
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|err| DbWriteError::Refused(err.to_string()))?
            .flatten();
            return Ok(if status.as_deref() == Some("cancelled") {
                LegacyCancelCommit::AlreadyCancelled
            } else {
                LegacyCancelCommit::NotActive
            });
        }
        #[cfg(test)]
        if self
            .test_faults
            .drop_next_legacy_cancel_reply
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return self
                .verify_legacy_cancel_after_unknown(
                    session_id,
                    "simulated lost legacy cancel commit reply".to_string(),
                )
                .await;
        }
        Ok(LegacyCancelCommit::Cancelled)
    }

    async fn verify_legacy_cancel_after_unknown(
        &self,
        session_id: &str,
        detail: String,
    ) -> Result<LegacyCancelCommit, DbWriteError> {
        #[cfg(test)]
        if self
            .test_faults
            .fail_next_unknown_verify_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            tracing::warn!(%session_id, "Abbruch-Prüfung nach unklarem Speichern fehlgeschlagen");
            return Err(DbWriteError::Unknown(detail));
        }
        match sqlx::query_scalar::<_, Option<String>>(
            "SELECT status FROM coaching.sessions WHERE id = $1",
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(Some(status))) if status == "cancelled" => Ok(LegacyCancelCommit::Cancelled),
            Ok(Some(_)) => Err(DbWriteError::Refused(detail)),
            Ok(None) => Err(DbWriteError::Unknown(detail)),
            Err(verify_err) => {
                tracing::warn!(%verify_err, %session_id, "Abbruch-Prüfung nach unklarem Speichern fehlgeschlagen");
                Err(DbWriteError::Unknown(detail))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_legacy_cancel_followups(
        &self,
        session_id: &str,
        request_id: i64,
        request_id_i32: i32,
        author_id: u64,
        actor_id: u64,
        guild_id: u64,
        channel_id: u64,
        committed_now: bool,
    ) -> BridgeReply {
        let mut failed_notes: Vec<&'static str> = Vec::new();
        let mut did_catchup = committed_now;
        let mut unclear_note = "";
        let mut role_note = "";
        let request_marked = self.mark_request_cancelled(request_id_i32).await;
        if !request_marked {
            failed_notes.push("Status der Anfrage konnte nicht gespeichert werden");
        }
        match self
            .drop_active_role_if_unused(author_id, request_id, "Coaching abgebrochen")
            .await
        {
            ActiveRoleRemoval::Removed | ActiveRoleRemoval::Kept => {}
            ActiveRoleRemoval::CheckFailed(_) => role_note = ROLE_CHECK_FAILED_NOTE,
            ActiveRoleRemoval::Failed(_) => {
                failed_notes.push("Coaching-Rolle konnte nicht entfernt werden");
            }
        }
        let coach_name = self.port.member_display_name(guild_id, actor_id).await;
        let _followup_guard = self.lock_legacy_followup(request_id).await;
        match self
            .claim_legacy_followup(session_id, LegacyFollowupMarker::CancelPlayerDm)
            .await
        {
            Ok(true) => {
                did_catchup = true;
                match self.session_delivery_allowed(session_id).await {
                    Ok(true) => match self
                        .port
                        .send_dm(
                            author_id,
                            "❌ Dein Coaching wurde vom Coach abgebrochen (z.B. weil du dich nicht gemeldet hast).\n\
                             Du kannst jederzeit eine neue Anfrage stellen.",
                        )
                        .await
                    {
                        Ok(DmOutcome::Sent) => {
                            self.confirm_legacy_followup(
                                session_id,
                                LegacyFollowupMarker::CancelPlayerDm,
                            )
                            .await;
                        }
                        Ok(DmOutcome::Uncertain) => unclear_note = LEGACY_CANCEL_DM_UNCLEAR,
                        Ok(DmOutcome::Closed | DmOutcome::OptedOut | DmOutcome::Suppressed)
                        | Err(_) => {
                            self.release_legacy_followup(
                                session_id,
                                LegacyFollowupMarker::CancelPlayerDm,
                            )
                            .await;
                            failed_notes.push("DM an den Spieler kam nicht an");
                        }
                    },
                    Ok(false) => {
                        self.confirm_legacy_followup(
                            session_id,
                            LegacyFollowupMarker::CancelPlayerDm,
                        )
                        .await;
                    }
                    Err(err) => {
                        self.release_legacy_followup(
                            session_id,
                            LegacyFollowupMarker::CancelPlayerDm,
                        )
                        .await;
                        tracing::warn!(%err, %session_id, "DM-Freigabe bei Abbruch nicht prüfbar");
                        failed_notes.push("DM an den Spieler konnte nicht geprüft werden");
                    }
                }
            }
            Ok(false) => match self
                .legacy_send_unclear(session_id, LegacyFollowupMarker::CancelPlayerDm)
                .await
            {
                Ok(true) => unclear_note = LEGACY_CANCEL_DM_UNCLEAR,
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(%err, %session_id, "DM-Stand bei Abbruch nicht lesbar");
                    unclear_note = LEGACY_CANCEL_DM_UNREAD;
                }
            },
            Err(err) => {
                tracing::warn!(%err, %session_id, "DM-Marker bei Abbruch nicht speicherbar");
                failed_notes.push("DM an den Spieler kam nicht an");
            }
        }
        let notice = self
            .send_legacy_channel_notice(
                session_id,
                LegacyFollowupMarker::CancelChannelNotice,
                self.send_cancel_notice(
                    session_id,
                    channel_id,
                    format!(
                        "⚠️ Das Coaching für <@{author_id}> wurde von {coach_name} abgebrochen."
                    ),
                ),
            )
            .await;
        did_catchup |= notice.attempted;
        failed_notes.extend(notice.note);
        if let Err(err) = self
            .update_request_message_terminal(
                request_id,
                "🚫 Coaching abgebrochen",
                "🚫 abgebrochen",
                COACHING_ACCENT_CANCELLED,
            )
            .await
        {
            tracing::warn!(%err, request_id, "Coaching-Karte bei Abbruch nicht aktualisiert");
            failed_notes.push("Coaching-Karte konnte nicht aktualisiert werden");
        }
        if request_marked {
            self.mirror_to_website(MirrorOpts {
                request_id,
                coach_discord_id: Some(actor_id),
                coach_username: Some(coach_name),
                session_status: Some("cancelled".to_string()),
                ..MirrorOpts::default()
            });
        }
        match self.uses_new_flow(request_id).await {
            Ok(true) => self.clean_up_terminal(request_id, author_id).await,
            Ok(false) => self.close_request_thread(request_id_i32).await,
            Err(err) => {
                tracing::warn!(%err, request_id, "Thread-Aufräumen bei Abbruch nicht prüfbar");
                failed_notes.push("Thread konnte nicht aufgeräumt werden");
            }
        }
        if !failed_notes.is_empty() {
            return BridgeReply::ephemeral_text(format!(
                "✅ Coaching abgebrochen, aber nicht alles hat geklappt: {}.{unclear_note}{role_note}",
                failed_notes.join(", ")
            ));
        }
        if did_catchup || !unclear_note.is_empty() || !role_note.is_empty() {
            return BridgeReply::ephemeral_text(format!(
                "✅ Coaching erfolgreich abgebrochen.{unclear_note}{role_note}"
            ));
        }
        BridgeReply::ephemeral_text(crate::coaching_rework::texts::session_not_active())
    }

    async fn remove_role_logged(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> bool {
        match self
            .remove_role_if_present(guild_id, user_id, role_id, reason)
            .await
        {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(%err, user_id, role_id, "Coaching-Rolle konnte nicht entfernt werden");
                false
            }
        }
    }
}

#[async_trait::async_trait]
impl crate::coaching::RequestNotificationSink for CoachingRequests {
    async fn post_request_created_notification(&self, item: &Value) -> Result<(), String> {
        CoachingRequests::post_request_created_notification(self, item).await
    }
}

struct SurveySession {
    id: String,
    coach_id: Option<u64>,
    user_id: u64,
    voice_started_at: Option<i64>,
    voice_last_seen_at: Option<i64>,
    request_id: i64,
    completion_allowed: bool,
}

fn parse_survey_session_row(row: &sqlx::postgres::PgRow) -> Result<Option<SurveySession>, String> {
    let id: String = row.try_get("id").map_err(|err| err.to_string())?;
    let coach_id = match row
        .try_get::<Option<i64>, _>("coach_discord_id")
        .map_err(|err| err.to_string())?
    {
        Some(value) => {
            Some(pg_i64_to_u64(value, "coach_discord_id").map_err(|err| err.to_string())?)
        }
        None => None,
    };
    let Some(user_id_raw) = row
        .try_get::<Option<i64>, _>("discord_user_id")
        .map_err(|err| err.to_string())?
    else {
        return Ok(None);
    };
    let user_id = pg_i64_to_u64(user_id_raw, "discord_user_id").map_err(|err| err.to_string())?;
    let Some(request_id_raw) = row
        .try_get::<Option<i32>, _>("bot_request_id")
        .map_err(|err| err.to_string())?
    else {
        return Ok(None);
    };
    let voice_started_at = row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("voice_started_at")
        .map_err(|err| err.to_string())?
        .map(unix_from_utc);
    let voice_last_seen_at = row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("voice_last_seen_at")
        .map_err(|err| err.to_string())?
        .map(unix_from_utc);
    let completion_allowed: bool = row
        .try_get("completion_allowed")
        .map_err(|err| err.to_string())?;
    Ok(Some(SurveySession {
        id,
        coach_id,
        user_id,
        voice_started_at,
        voice_last_seen_at,
        request_id: i64::from(request_id_raw),
        completion_allowed,
    }))
}

/// Survey-Embed wie Python `send_survey_dm` (grün, Link in den Feedback-Kanal).
fn survey_embed(coach_name: &str, guild_id: u64) -> Value {
    let url = format!("https://discord.com/channels/{guild_id}/{COACHING_FEEDBACK_CHANNEL_ID}");
    json!({
        "title": "🎮 Coaching abgeschlossen!",
        "description": format!(
            "Deine Coaching-Session mit **{coach_name}** ist beendet. \
             Wir hoffen, es hat dir geholfen!"
        ),
        // discord.Color.green()
        "color": 0x2ECC71,
        "fields": [{
            "name": "⭐ Gib uns Feedback",
            "value": format!(
                "Du hast nun für **5 Tage** Zugriff auf unseren Feedback-Kanal. \
                 Bitte teile deine Erfahrungen dort mit uns:\n\n\
                 👉 [**HIER FEEDBACK ABGEBEN**]({url})\n\n\
                 Dein Feedback hilft uns die Qualität der Coaches sicherzustellen!"
            ),
            "inline": false,
        }],
    })
}

// ── Interaction-Handler ────────────────────────────────────────────────────

struct CoachingHandler {
    coaching: Arc<CoachingRequests>,
}

#[async_trait::async_trait]
impl InteractionHandler for CoachingHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let c = &self.coaching;
        let now_ts = chrono::Utc::now().timestamp();

        if interaction.command == "coaching-status" {
            let user_id = match u64_to_i64(interaction.user_id, "interaction.user_id") {
                Ok(user_id) => user_id,
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "Ungültige User-ID bei /coaching-status");
                    return BridgeReply::ephemeral_text("❌ Die Nutzer-ID ist ungültig.");
                }
            };
            let status = match sqlx::query_scalar!(
                r#"
                    SELECT status
                      FROM coaching.requests
                     WHERE discord_user_id = $1
                     ORDER BY created_at DESC
                     LIMIT 1
                    "#,
                user_id,
            )
            .fetch_optional(&c.pool)
            .await
            {
                Ok(status) => status.flatten(),
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "Coaching-Status konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Dein Coaching-Status konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                    );
                }
            };
            let msg = match status.as_deref() {
                None => "Du hast keine Coaching-Anfrage gestellt.".to_string(),
                Some("pending") => {
                    "⏳ Deine Anfrage wird gerade analysiert. Bitte warte.".to_string()
                }
                Some("analyzed") => {
                    "✅ Deine Anfrage wurde analysiert und wartet auf einen Coach.".to_string()
                }
                Some("matched") => {
                    "🎉 Ein Coach hat sich für dich gemeldet. Check deine DMs.".to_string()
                }
                Some("active") => "🎮 Deine Coaching-Session läuft gerade.".to_string(),
                Some("completed") => "✅ Deine letzte Session ist abgeschlossen.".to_string(),
                Some("cancelled") => "❌ Deine Anfrage wurde abgebrochen.".to_string(),
                Some(other) => {
                    tracing::warn!(status = other, "Unbekannter Status einer Coaching-Anfrage");
                    "Den Stand deiner Anfrage kann ich gerade nicht anzeigen. Frag bitte im Coaching-Channel nach.".to_string()
                }
            };
            return BridgeReply::ephemeral_text(msg);
        }

        if interaction.custom_id == "coaching_panel_start"
            || interaction.command == "coaching-anfrage"
        {
            return website_cta_reply();
        }

        if interaction.custom_id == "coaching_request_modal" {
            return website_cta_reply();
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_handoff_claim_") {
            let Ok(request_id) = rest.parse::<i64>() else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            return c.claim_handoff(request_id, interaction.user_id).await;
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_handoff_notime_") {
            let Ok(request_id) = rest.parse::<i64>() else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            return c.decline_handoff(request_id, interaction.user_id).await;
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_notime_") {
            let Ok(request_id) = rest.parse::<i64>() else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            match c.interaction_is_coach(&interaction).await {
                Ok(true) => {}
                Ok(false) => {
                    return BridgeReply::ephemeral_text(
                        "❌ Nur Coaches können eine Anfrage abgeben.",
                    );
                }
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "Coach-Rolle nicht lesbar");
                    return BridgeReply::ephemeral_text(
                        "❌ Deine Coach-Rolle konnte gerade nicht geprüft werden. Bitte versuch es gleich nochmal.",
                    );
                }
            }
            let _in_flight = match c.notime_guard.try_claim((request_id, interaction.user_id)) {
                ActionClaim::Acquired(guard) => guard,
                ActionClaim::AlreadyInFlight | ActionClaim::AlreadyCompleted(_) => {
                    return BridgeReply::ephemeral_text(
                        "⏳ Deine Auswahl wird gerade noch verarbeitet. Bitte warte kurz.",
                    );
                }
            };
            let (_, status, assigned, _, _, _) = match c.load_request(request_id).await {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return BridgeReply::ephemeral_text("❌ Diese Anfrage wurde nicht gefunden.")
                }
                Err(err) => {
                    tracing::warn!(%err, request_id, "Coaching-Anfrage konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                    );
                }
            };
            if status != "analyzed" {
                return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.");
            }
            let pending_intended = c
                .pending_unclear_notime(request_id, interaction.user_id)
                .await;
            let opt_out_result = match pending_intended {
                Some(intended) => {
                    c.ensure_unavailable(request_id, interaction.user_id, intended)
                        .await
                }
                None => c.toggle_unavailable(request_id, interaction.user_id).await,
            };
            let opted_out = match opt_out_result {
                Ok(value) => {
                    c.clear_unclear_notime(request_id, interaction.user_id)
                        .await;
                    value
                }
                Err(ToggleUnavailableError::Refused(err)) => {
                    tracing::warn!(
                        %err,
                        request_id,
                        "Coaching-Opt-out konnte nicht gespeichert werden"
                    );
                    return BridgeReply::ephemeral_text(
                        "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                    );
                }
                Err(ToggleUnavailableError::Unknown {
                    detail: err,
                    intended,
                }) => {
                    tracing::warn!(
                        %err,
                        request_id,
                        "Coaching-Opt-out blieb ohne Bestätigung"
                    );
                    let card_ok = c.redraw_card_from_db(request_id).await;
                    if card_ok {
                        c.clear_unclear_notime(request_id, interaction.user_id)
                            .await;
                        return BridgeReply::ephemeral_text(
                            "⚠️ Ich konnte nicht sicher prüfen, ob deine Auswahl gespeichert wurde. Schau bitte kurz im Coaching-Channel nach.",
                        );
                    }
                    c.remember_unclear_notime(request_id, interaction.user_id, intended)
                        .await;
                    return BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob deine Auswahl gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                    );
                }
            };
            c.set_no_time_reaction(request_id, interaction.user_id, opted_out)
                .await;
            let mut release_refused = false;
            let mut release_unknown = false;
            let released = if opted_out && assigned == Some(interaction.user_id) {
                match c
                    .clear_own_reservation(request_id, interaction.user_id)
                    .await
                {
                    Ok(value) => value,
                    Err(DbWriteError::Refused(err)) => {
                        tracing::warn!(
                            %err,
                            request_id,
                            "Coaching-Reservierung konnte nicht aufgehoben werden"
                        );
                        release_refused = true;
                        false
                    }
                    Err(DbWriteError::Unknown(err)) => {
                        tracing::warn!(
                            %err,
                            request_id,
                            "Coaching-Reservierung blieb ohne Bestätigung"
                        );
                        release_unknown = true;
                        false
                    }
                }
            } else {
                false
            };
            let card_ok = match c.refresh_open_request_message(request_id).await {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Coaching-Karte nach Keine Zeit nicht aktualisiert");
                    false
                }
            };
            if release_unknown {
                if card_ok {
                    return BridgeReply::ephemeral_text(
                        "Du stehst als keine Zeit auf der Anfrage. Ob die Reservierung aufgehoben wurde, konnte ich gerade nicht sicher prüfen. Schau bitte kurz im Coaching-Channel nach.",
                    );
                }
                return BridgeReply::ephemeral_text(
                    "Du stehst als keine Zeit auf der Anfrage. Ob die Reservierung aufgehoben wurde, konnte ich gerade nicht sicher prüfen, und die Coaching-Karte konnte gerade nicht aktualisiert werden.",
                );
            }
            let base = if !opted_out {
                "Du stehst nicht mehr als keine Zeit auf der Anfrage."
            } else if release_refused {
                "Du stehst als keine Zeit auf der Anfrage. Die Reservierung ist noch da. Drück auf Freigeben, damit andere übernehmen können."
            } else if released {
                "Du stehst als keine Zeit auf der Anfrage. Die Reservierung ist aufgehoben, andere Coaches können übernehmen."
            } else {
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            };
            let message = if card_ok {
                base.to_string()
            } else {
                format!("{base} Die Coaching-Karte konnte gerade nicht aktualisiert werden.")
            };
            return BridgeReply::ephemeral_text(message);
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_claim_") {
            let Ok(request_id) = rest.parse::<i64>() else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            match c.interaction_is_coach(&interaction).await {
                Ok(true) => {}
                Ok(false) => {
                    return BridgeReply::ephemeral_text(
                        "❌ Nur Coaches können sich für Sessions melden!",
                    );
                }
                Err(err) => {
                    tracing::warn!(%err, user_id = interaction.user_id, "Coach-Rolle nicht lesbar");
                    return BridgeReply::ephemeral_text(
                        "❌ Deine Coach-Rolle konnte gerade nicht geprüft werden. Bitte versuch es gleich nochmal.",
                    );
                }
            }
            let new_flow = match c.uses_new_flow(request_id).await {
                Ok(value) => value,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Coaching-Ablauf konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                    );
                }
            };
            if new_flow {
                let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                    || c.port
                        .member_is_admin(c.interaction_guild(&interaction), interaction.user_id)
                        .await;
                return c
                    .claim_new_flow(request_id, interaction.user_id, is_owner)
                    .await;
            }
            let (request, status, assigned, reserved_until, message_id, role_expires) = match c
                .load_request(request_id)
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return BridgeReply::ephemeral_text("❌ Diese Anfrage wurde nicht gefunden.")
                }
                Err(err) => {
                    tracing::warn!(%err, request_id, "Coaching-Anfrage konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                            "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                        );
                }
            };
            let request_id_i32 = match i64_to_i32(request_id, "request_id") {
                Ok(value) => value,
                Err(_) => {
                    return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.")
                }
            };
            let guild_id = c.interaction_guild(&interaction);
            let expires_at = role_expires.unwrap_or(now_ts + ROLE_EXPIRY_HOURS * 3600);
            let expires_at_dt = match utc_from_unix(expires_at) {
                Ok(value) => value,
                Err(_) => return BridgeReply::ephemeral_text("❌ Ablaufzeit ungültig."),
            };
            if status == "matched" {
                match c.active_legacy_claim_session(request_id_i32).await {
                    Ok(Some(session)) if session.coach_id == Some(interaction.user_id) => {
                        let coach_name = c
                            .port
                            .member_display_name(guild_id, interaction.user_id)
                            .await;
                        let assigned_at = session.created_at.unwrap_or_else(|| c.now());
                        return c
                            .run_legacy_claim_followups(
                                &request,
                                &session.id,
                                interaction.user_id,
                                &coach_name,
                                guild_id,
                                interaction.channel_id,
                                message_id,
                                assigned_at,
                                expires_at_dt,
                            )
                            .await;
                    }
                    Ok(_) => {
                        return BridgeReply::ephemeral_text(
                            "❌ Diese Anfrage wurde bereits von einem Coach geclaimt.",
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar");
                        return BridgeReply::ephemeral_text(
                            "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                        );
                    }
                }
            }
            if status != "analyzed" {
                return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.");
            }
            let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                || c.port.member_is_admin(guild_id, interaction.user_id).await;
            if let (Some(coach), Some(until)) = (assigned, reserved_until) {
                if now_ts < until && coach != interaction.user_id && !is_owner {
                    return BridgeReply::ephemeral_text(format!(
                        "⏳ Dieses Coaching ist noch für <@{coach}> reserviert (bis <t:{until}:R>). Danach kannst du es übernehmen."
                    ));
                }
            }
            let coach_name = c
                .port
                .member_display_name(guild_id, interaction.user_id)
                .await;
            let uid = match u64_to_i64(request.user_id, "request.user_id") {
                Ok(value) => value,
                Err(_) => return BridgeReply::ephemeral_text("❌ Die Nutzer-ID ist ungültig."),
            };
            let channel_id = match u64_to_i64(interaction.channel_id, "interaction.channel_id") {
                Ok(value) => value,
                Err(_) => return BridgeReply::ephemeral_text("❌ Channel-ID ungültig."),
            };
            match c
                .commit_legacy_claim(
                    &request,
                    request_id_i32,
                    uid,
                    channel_id,
                    interaction.user_id,
                    is_owner,
                )
                .await
            {
                Ok(LegacyClaimCommit::Claimed {
                    session_id,
                    assigned_at,
                }) => {
                    return c
                        .run_legacy_claim_followups(
                            &request,
                            &session_id,
                            interaction.user_id,
                            &coach_name,
                            guild_id,
                            interaction.channel_id,
                            message_id,
                            assigned_at,
                            expires_at_dt,
                        )
                        .await;
                }
                Ok(LegacyClaimCommit::NotClaimed) => {
                    match c.active_legacy_claim_session(request_id_i32).await {
                        Ok(Some(session)) if session.coach_id == Some(interaction.user_id) => {
                            let assigned_at = session.created_at.unwrap_or_else(|| c.now());
                            return c
                                .run_legacy_claim_followups(
                                    &request,
                                    &session.id,
                                    interaction.user_id,
                                    &coach_name,
                                    guild_id,
                                    interaction.channel_id,
                                    message_id,
                                    assigned_at,
                                    expires_at_dt,
                                )
                                .await;
                        }
                        Ok(_) => {
                            return BridgeReply::ephemeral_text(
                                "❌ Diese Anfrage wurde bereits von einem Coach geclaimt.",
                            );
                        }
                        Err(err) => {
                            tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar");
                            return BridgeReply::ephemeral_text(
                                "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                            );
                        }
                    }
                }
                Err(DbWriteError::Refused(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Claim konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Der Claim konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut.",
                    );
                }
                Err(DbWriteError::Unknown(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Claim blieb ohne Bestätigung");
                    return BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob deine Übernahme gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand.",
                    );
                }
            }
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coaching_complete_") {
            let Ok(request_id) = rest.parse::<i64>() else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            let request_id_i32 = match i64_to_i32(request_id, "request_id") {
                Ok(value) => value,
                Err(_) => {
                    return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.")
                }
            };
            let row = match sqlx::query(&format!(
                r#"
                SELECT s.id, {COACH_DISCORD_ID_SQL} AS coach_discord_id,
                       s.discord_user_id, s.voice_started_at, COALESCE(s.status, '') AS status
                  FROM coaching.sessions s
                  LEFT JOIN coaching.coaches c ON c.id = s.coach_id
                 WHERE s.bot_request_id = $1 AND s.status IN ('active', 'completed')
                 ORDER BY CASE WHEN s.status = 'active' THEN 0 ELSE 1 END,
                          s.completed_at DESC NULLS LAST,
                          s.created_at DESC
                 LIMIT 1
                "#
            ))
            .bind(request_id_i32)
            .fetch_optional(&c.pool)
            .await
            {
                Ok(row) => row,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Aktive Coaching-Session konnte nicht geladen werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                    );
                }
            };
            let Some(row) = row else {
                match c.load_request(request_id).await {
                    Ok(Some((_, status, _, _, _, _))) if status == "completed" => {
                        let c = c.clone();
                        tokio::spawn(async move {
                            if let Err(err) = c
                                .update_request_message_terminal(
                                    request_id,
                                    "✅ Coaching abgeschlossen",
                                    "✅ abgeschlossen",
                                    COACHING_ACCENT_DONE,
                                )
                                .await
                            {
                                tracing::warn!(%err, request_id, "Abgeschlossene Coaching-Karte nicht aktualisiert");
                            }
                            c.mirror_request_from_db(request_id).await;
                        });
                        return BridgeReply::ephemeral_text(
                            "ℹ️ Dieses Coaching wurde bereits abgeschlossen.",
                        );
                    }
                    Ok(_) => {
                        return BridgeReply::ephemeral_text(
                            "⚠️ Keine aktive Session mehr für diese Anfrage gefunden.",
                        );
                    }
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Coaching-Anfrage konnte beim Abschluss nicht geladen werden");
                        return BridgeReply::ephemeral_text(
                            "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                        );
                    }
                }
            };
            let decoded: Result<(SurveySession, String), String> = (|| {
                let id: String = row.try_get("id").map_err(|err| err.to_string())?;
                let session_status: String =
                    row.try_get("status").map_err(|err| err.to_string())?;
                let coach_id = match row
                    .try_get::<Option<i64>, _>("coach_discord_id")
                    .map_err(|err| err.to_string())?
                {
                    Some(value) => Some(
                        pg_i64_to_u64(value, "coach_discord_id").map_err(|err| err.to_string())?,
                    ),
                    None => None,
                };
                let user_id_raw = row
                    .try_get::<Option<i64>, _>("discord_user_id")
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "discord_user_id fehlt".to_string())?;
                let user_id =
                    pg_i64_to_u64(user_id_raw, "discord_user_id").map_err(|err| err.to_string())?;
                let voice_started_at = row
                    .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("voice_started_at")
                    .map_err(|err| err.to_string())?
                    .map(unix_from_utc);
                Ok((
                    SurveySession {
                        id,
                        coach_id,
                        user_id,
                        voice_started_at,
                        voice_last_seen_at: None,
                        request_id,
                        completion_allowed: true,
                    },
                    session_status,
                ))
            })();
            let (session, session_status) = match decoded {
                Ok(decoded) => decoded,
                Err(err) => {
                    tracing::warn!(%err, request_id, "Aktive Coaching-Session nicht lesbar");
                    return BridgeReply::ephemeral_text(
                        "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                    );
                }
            };
            let guild_id = c.interaction_guild(&interaction);
            let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                || c.port.member_is_admin(guild_id, interaction.user_id).await;
            let Some(coach_id) = session.coach_id else {
                if is_owner {
                    return BridgeReply::ephemeral_text(
                        "❌ Diese Session hat keinen verknüpften Discord-Coach und kann hier nicht abgeschlossen werden.",
                    );
                }
                return BridgeReply::ephemeral_text(
                    "❌ Nur der zugewiesene Coach kann dieses Coaching abschließen.",
                );
            };
            if coach_id != interaction.user_id && !is_owner {
                return BridgeReply::ephemeral_text(
                    "❌ Nur der zugewiesene Coach kann dieses Coaching abschließen.",
                );
            }
            if session_status == "completed" {
                let note = c.spawn_session_completion(session, coach_id).await;
                return BridgeReply::ephemeral_text(format!(
                    "ℹ️ Dieses Coaching wurde bereits abgeschlossen.{note}"
                ));
            }
            match c.claim_session_completion(&session.id).await {
                Ok(true) => {
                    let note = c.spawn_session_completion(session, coach_id).await;
                    return BridgeReply::ephemeral_text(format!(
                        "✅ Coaching als abgeschlossen markiert.{note}"
                    ));
                }
                Ok(false) => {
                    match sqlx::query_scalar::<_, Option<String>>(
                        "SELECT status FROM coaching.sessions WHERE id = $1",
                    )
                    .bind(&session.id)
                    .fetch_optional(&c.pool)
                    .await
                    {
                        Ok(Some(Some(status))) if status == "completed" => {
                            let note = c.spawn_session_completion(session, coach_id).await;
                            return BridgeReply::ephemeral_text(format!(
                                "ℹ️ Dieses Coaching wurde bereits abgeschlossen.{note}"
                            ));
                        }
                        Ok(_) => {
                            return BridgeReply::ephemeral_text(
                                crate::coaching_rework::texts::session_not_active(),
                            );
                        }
                        Err(err) => {
                            tracing::warn!(%err, request_id, "Session-Status nach Abschlussversuch nicht lesbar");
                            if c.redraw_card_from_db(request_id).await {
                                return BridgeReply::ephemeral_text(
                                    "⚠️ Ich konnte nicht sicher prüfen, ob das Coaching abgeschlossen wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand.",
                                );
                            }
                            return BridgeReply::ephemeral_text(
                                "⚠️ Ich konnte nicht sicher prüfen, ob das Coaching abgeschlossen wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                            );
                        }
                    }
                }
                Err(DbWriteError::Refused(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Abschluss konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Der Abschluss konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal.",
                    );
                }
                Err(DbWriteError::Unknown(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Abschluss blieb ohne Bestätigung");
                    match c.verify_session_completion_after_unknown(&session.id).await {
                        Ok(SessionCompletionState::Completed) => {
                            let note = c.spawn_session_completion(session, coach_id).await;
                            return BridgeReply::ephemeral_text(format!(
                                "✅ Coaching als abgeschlossen markiert.{note}"
                            ));
                        }
                        Ok(SessionCompletionState::StillActive) => {
                            return BridgeReply::ephemeral_text(
                                "❌ Der Abschluss konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal.",
                            );
                        }
                        Ok(SessionCompletionState::NotActive) => {
                            return BridgeReply::ephemeral_text(
                                crate::coaching_rework::texts::session_not_active(),
                            );
                        }
                        Err(verify_err) => {
                            tracing::warn!(%verify_err, request_id, "Session-Status nach unbestätigtem Abschluss nicht lesbar");
                            if c.redraw_card_from_db(request_id).await {
                                return BridgeReply::ephemeral_text(
                                    "⚠️ Ich konnte nicht sicher prüfen, ob der Abschluss gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand.",
                                );
                            }
                            return BridgeReply::ephemeral_text(
                                "⚠️ Ich konnte nicht sicher prüfen, ob der Abschluss gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                            );
                        }
                    }
                }
            }
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_release_") {
            let Some(request_id) = rest.split('_').next().and_then(|r| r.parse::<i64>().ok())
            else {
                return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.");
            };
            let (request, status, assigned, _, _, _) = match c.load_request(request_id).await {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return BridgeReply::ephemeral_text("❌ Diese Anfrage wurde nicht gefunden.")
                }
                Err(err) => {
                    tracing::warn!(%err, request_id, "Coaching-Anfrage für Freigabe nicht lesbar");
                    return BridgeReply::ephemeral_text(
                        "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                    );
                }
            };
            if status == "matched" {
                let new_flow = match c.uses_new_flow(request_id).await {
                    Ok(value) => value,
                    Err(err) => {
                        tracing::warn!(%err, request_id, "Coaching-Ablauf für Freigabe nicht lesbar");
                        return BridgeReply::ephemeral_text(
                            "❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.",
                        );
                    }
                };
                let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                    || c.port
                        .member_is_admin(c.interaction_guild(&interaction), interaction.user_id)
                        .await;
                if new_flow {
                    return c
                        .release_after_claim(request_id, interaction.user_id, is_owner)
                        .await;
                }
                return c
                    .release_legacy_claim(request_id, interaction.user_id, is_owner)
                    .await;
            }
            if status != "analyzed" {
                return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.");
            }
            let Some(assigned) = assigned else {
                let mut role_note = "";
                if let Ok(request_id_i32) = i64_to_i32(request_id, "request_id") {
                    match c.uses_new_flow(request_id).await {
                        Ok(false) => {
                            match c.latest_session_was_legacy_release(request_id_i32).await {
                                Ok(true) => {
                                    role_note = c
                                        .drop_legacy_session_role(request_id_i32, request.user_id)
                                        .await;
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    tracing::warn!(%err, request_id, "Letzte Coaching-Session nach Freigabe nicht lesbar");
                                }
                            }
                        }
                        Ok(true) => {}
                        Err(err) => {
                            tracing::warn!(%err, request_id, "Coaching-Ablauf nach Freigabe nicht lesbar");
                        }
                    }
                }
                c.mirror_to_website(MirrorOpts {
                    request_id,
                    ..MirrorOpts::default()
                });
                if c.redraw_card_from_db(request_id).await {
                    return BridgeReply::ephemeral_text(format!(
                        "ℹ️ Dieses Coaching ist bereits für alle offen.{role_note}"
                    ));
                }
                return BridgeReply::ephemeral_text(format!(
                    "ℹ️ Dieses Coaching ist bereits für alle offen. Die Coaching-Karte konnte gerade nicht aktualisiert werden.{role_note}"
                ));
            };
            let guild_id = c.interaction_guild(&interaction);
            let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                || c.port.member_is_admin(guild_id, interaction.user_id).await;
            if assigned != interaction.user_id && !is_owner {
                return BridgeReply::ephemeral_text(
                    "❌ Nur der reservierte Coach oder ein Admin kann freigeben.",
                );
            }
            match c.open_request_to_all(request_id, "manual").await {
                Ok(OpenToAllOutcome::Opened { card_updated: true }) => {
                    return BridgeReply::ephemeral_text(
                        "✅ Coaching freigegeben, jetzt für alle Coaches offen.",
                    );
                }
                Ok(OpenToAllOutcome::Opened {
                    card_updated: false,
                }) => {
                    return BridgeReply::ephemeral_text(
                        "✅ Coaching freigegeben, jetzt für alle Coaches offen. Die Coaching-Karte konnte gerade nicht aktualisiert werden.",
                    );
                }
                Ok(OpenToAllOutcome::NotOpen) => {
                    return BridgeReply::ephemeral_text("ℹ️ Diese Anfrage ist nicht mehr offen.");
                }
                Err(DbWriteError::Refused(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Freigabe konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Die Freigabe konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal.",
                    );
                }
                Err(DbWriteError::Unknown(err)) => {
                    tracing::warn!(%err, request_id, "Coaching-Freigabe blieb ohne Bestätigung");
                    c.mirror_request_from_db(request_id).await;
                    if c.redraw_card_from_db(request_id).await {
                        return BridgeReply::ephemeral_text(
                            "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde. Schau bitte kurz im Coaching-Channel nach.",
                        );
                    }
                    return BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal.",
                    );
                }
            }
        }

        if let Some(rest) = interaction.custom_id.strip_prefix("coach_cancel_") {
            let session_id = match rest.rsplit_once('_') {
                Some((sid, aid)) if aid.parse::<u64>().is_ok() => sid.to_string(),
                _ => rest.to_string(),
            };
            let row = match sqlx::query(&format!(
                r#"
                SELECT {COACH_DISCORD_ID_SQL} AS coach_discord_id,
                       s.bot_request_id, s.discord_user_id, COALESCE(s.status, '') AS status
                  FROM coaching.sessions s
                  LEFT JOIN coaching.coaches c ON c.id = s.coach_id
                 WHERE s.id = $1
                "#
            ))
            .bind(&session_id)
            .fetch_optional(&c.pool)
            .await
            {
                Ok(Some(row)) => row,
                Ok(None) => return BridgeReply::ephemeral_text("❌ Session nicht gefunden."),
                Err(err) => {
                    tracing::warn!(%err, %session_id, "Coaching-Session für Abbruch nicht lesbar");
                    return BridgeReply::ephemeral_text(
                        "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                    );
                }
            };
            let decoded: Result<(Option<u64>, i64, u64, String), String> = (|| {
                let coach_id = match row
                    .try_get::<Option<i64>, _>("coach_discord_id")
                    .map_err(|err| err.to_string())?
                {
                    Some(value) => Some(
                        pg_i64_to_u64(value, "coach_discord_id").map_err(|err| err.to_string())?,
                    ),
                    None => None,
                };
                let request_id = row
                    .try_get::<Option<i32>, _>("bot_request_id")
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "bot_request_id fehlt".to_string())?;
                let author_raw = row
                    .try_get::<Option<i64>, _>("discord_user_id")
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "discord_user_id fehlt".to_string())?;
                let author_id =
                    pg_i64_to_u64(author_raw, "discord_user_id").map_err(|err| err.to_string())?;
                let session_status: String =
                    row.try_get("status").map_err(|err| err.to_string())?;
                Ok((coach_id, i64::from(request_id), author_id, session_status))
            })();
            let (coach_id, request_id, author_id, session_status) = match decoded {
                Ok(tuple) => tuple,
                Err(err) => {
                    tracing::warn!(%err, %session_id, "Coaching-Session-Daten für Abbruch ungültig");
                    return BridgeReply::ephemeral_text(
                        "❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.",
                    );
                }
            };
            let guild_id = c.interaction_guild(&interaction);
            let is_owner = interaction.user_id == OWNER_EXCLUDE_ID
                || c.port.member_is_admin(guild_id, interaction.user_id).await;
            if coach_id != Some(interaction.user_id) && !is_owner {
                return BridgeReply::ephemeral_text(
                    "❌ Nur der zugewiesene Coach oder ein Admin kann abbrechen.",
                );
            }
            let request_id_i32 = match i64_to_i32(request_id, "request_id") {
                Ok(value) => value,
                Err(_) => {
                    return BridgeReply::ephemeral_text("❌ Die Anfrage-Nummer ist ungültig.")
                }
            };
            if session_status == "cancelled" {
                return c
                    .run_legacy_cancel_followups(
                        &session_id,
                        request_id,
                        request_id_i32,
                        author_id,
                        interaction.user_id,
                        guild_id,
                        interaction.channel_id,
                        false,
                    )
                    .await;
            }
            if session_status != "active" {
                return BridgeReply::ephemeral_text(
                    crate::coaching_rework::texts::session_not_active(),
                );
            }
            match c.cancel_legacy_session(&session_id, c.now()).await {
                Ok(LegacyCancelCommit::Cancelled) => {
                    return c
                        .run_legacy_cancel_followups(
                            &session_id,
                            request_id,
                            request_id_i32,
                            author_id,
                            interaction.user_id,
                            guild_id,
                            interaction.channel_id,
                            true,
                        )
                        .await;
                }
                Ok(LegacyCancelCommit::AlreadyCancelled) => {
                    return c
                        .run_legacy_cancel_followups(
                            &session_id,
                            request_id,
                            request_id_i32,
                            author_id,
                            interaction.user_id,
                            guild_id,
                            interaction.channel_id,
                            false,
                        )
                        .await;
                }
                Ok(LegacyCancelCommit::NotActive) => {
                    return BridgeReply::ephemeral_text(
                        crate::coaching_rework::texts::session_not_active(),
                    );
                }
                Err(DbWriteError::Refused(err)) => {
                    tracing::warn!(%err, %session_id, "Coaching-Abbruch konnte nicht gespeichert werden");
                    return BridgeReply::ephemeral_text(
                        "❌ Der Abbruch konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal.",
                    );
                }
                Err(DbWriteError::Unknown(err)) => {
                    tracing::warn!(%err, %session_id, "Coaching-Abbruch blieb ohne Bestätigung");
                    return BridgeReply::ephemeral_text(
                        "⚠️ Ich konnte nicht sicher prüfen, ob der Abbruch gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand.",
                    );
                }
            }
        }

        BridgeReply::ephemeral_text("Unbekannte Aktion.")
    }
}

/// custom_id-Präfixe, die der Coaching-Handler bedient. Jede in den
/// `*_components()`-Buildern erzeugte custom_id muss von genau einem davon
/// gedeckt sein — sonst findet der Dispatcher keinen Handler, antwortet nie
/// und Discord meldet "hat nicht rechtzeitig reagiert".
const COMPONENT_PREFIXES: &[&str] = &["coach_", "coaching_"];

fn register_component_routes(router: &mut InteractionRouter, handler: Arc<dyn InteractionHandler>) {
    for prefix in COMPONENT_PREFIXES {
        router.on_prefix(
            *prefix,
            Scope::Feature(FeatureKey::Coaching),
            handler.clone(),
        );
    }
}

pub fn register(router: &mut InteractionRouter, coaching: Arc<CoachingRequests>) {
    let handler = Arc::new(CoachingHandler { coaching });
    router.on_command(
        "coaching-anfrage",
        Scope::Feature(FeatureKey::Coaching),
        CommandSpec {
            definition: json!({
                "name": "coaching-anfrage",
                "description": "Stelle eine Coaching-Anfrage",
                "type": 1,
            }),
        },
        handler.clone(),
    );
    router.on_command(
        "coaching-status",
        Scope::Feature(FeatureKey::Coaching),
        CommandSpec {
            definition: json!({
                "name": "coaching-status",
                "description": "Pruefe den Status deiner Anfrage",
                "type": 1,
            }),
        },
        handler.clone(),
    );
    register_component_routes(router, handler);
    // Website-driven intake: Der neue Panel-Button ist ein Link-Button ohne
    // Interaction. Der Legacy-custom_id bleibt nur als Redirect-Fallback.
    // #17/#18 entfallen bewusst; Rollen-/Analyse-/Stale-Flows übernimmt die Website.
}

/// Survey-Poll + Voice-Event-Listener starten. Der alte Discord-Intake bleibt
/// im Website-Redesign aus; dieser Worker deckt nur das Python-`coaching_survey`
/// Verhalten ab.
pub fn spawn(
    coaching: Arc<CoachingRequests>,
    dispatcher: &dl_discord::Dispatcher,
) -> Vec<tokio::task::JoinHandle<()>> {
    tracing::info!(
        "Coaching: Survey-Poll und Voice-Ende-Listener aktiv; Discord-Intake bleibt website-driven"
    );
    let poll = coaching.clone();
    let poll_task = tokio::spawn(async move {
        // main.rs startet Gateway-Worker vor `client.start()`. Der erste Scan
        // wartet kurz, damit der Voice-Cache nicht leer als "alle weg" zählt.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        loop {
            poll.scan_survey_sessions().await;
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });

    let ticker = coaching.clone();
    let tick_task = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(45)).await;
        loop {
            ticker.run_coaching_tick().await;
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });

    let mut voice_events = dispatcher.subscribe_voice(Scope::Feature(FeatureKey::Coaching));
    let voice_task = tokio::spawn(async move {
        loop {
            match voice_events.recv().await {
                Ok(event) => {
                    let (guild_id, user_id) = match event {
                        dl_discord::VoiceEvent::Join {
                            guild_id, user_id, ..
                        }
                        | dl_discord::VoiceEvent::Leave {
                            guild_id, user_id, ..
                        }
                        | dl_discord::VoiceEvent::Move {
                            guild_id, user_id, ..
                        } => (guild_id, user_id),
                        dl_discord::VoiceEvent::Update { .. } => continue,
                    };
                    if guild_id == coaching.guild_id {
                        coaching.survey_sessions_for_member(user_id).await;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "Coaching-Survey: Voice-Events verpasst");
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    vec![poll_task, tick_task, voice_task]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sammelt rekursiv alle `custom_id`-Werte aus einem Component-Baum.
    fn collect_custom_ids(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(id) = map.get("custom_id").and_then(Value::as_str) {
                    out.push(id.to_string());
                }
                for nested in map.values() {
                    collect_custom_ids(nested, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_custom_ids(item, out);
                }
            }
            _ => {}
        }
    }

    struct DummyHandler;

    #[async_trait::async_trait]
    impl InteractionHandler for DummyHandler {
        async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
            BridgeReply::ephemeral_text("ok")
        }
    }

    fn demo_request() -> RequestData {
        RequestData {
            id: 7,
            user_id: 4242,
            username: "Fate".to_string(),
            rank: "Arcanist 1".to_string(),
            hero: "Lady Geist".to_string(),
            games_played: "555Std / 555Std".to_string(),
            scheduled_slot: String::new(),
            current_problems: "Midgame und etwas Farm".to_string(),
            ai_summary: String::new(),
        }
    }

    fn v2_text(body: &Map<String, Value>) -> String {
        let mut out: Vec<&str> = Vec::new();
        fn walk<'a>(component: &'a Value, out: &mut Vec<&'a str>) {
            if let Some(content) = component["content"].as_str() {
                out.push(content);
            }
            if let Some(children) = component["components"].as_array() {
                for child in children {
                    walk(child, out);
                }
            }
        }
        if let Some(children) = body["components"][0]["components"].as_array() {
            for child in children {
                walk(child, &mut out);
            }
        }
        out.join("\n")
    }

    #[test]
    fn offene_anfrage_ist_components_v2_mit_buttons() {
        let request = demo_request();
        let body = request_body_v2(
            &request,
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line: "🟢 offen für alle Coaches".to_string(),
                accent: COACHING_ACCENT_OPEN,
                include_ai: false,
                reserved: None,
                unavailable: &[],
                components: claim_components(7, 4242),
            },
        );

        assert_eq!(body["flags"], json!(COACHING_COMPONENTS_V2_FLAG));
        // Create-Request: Discord antwortet mit 400, sobald content oder embeds
        // neben IS_COMPONENTS_V2 ueberhaupt im Body stehen.
        assert!(
            !body.contains_key("content"),
            "content darf beim Senden fehlen"
        );
        assert!(
            !body.contains_key("embeds"),
            "embeds darf beim Senden fehlen"
        );
        assert_eq!(body["components"][0]["type"], 17);
        assert_eq!(body["components"][0]["accent_color"], COACHING_ACCENT_OPEN);

        let text = v2_text(&body);
        assert!(text.contains("## 🎮 Neue Coaching-Anfrage"), "{text}");
        assert!(text.contains("**Fate** · <@4242>"), "{text}");
        assert!(
            text.contains("Arcanist 1") && text.contains("Lady Geist"),
            "{text}"
        );
        assert!(text.contains("Midgame und etwas Farm"), "{text}");

        let serialized = serde_json::to_string(&body).expect("body serialisiert");
        assert!(
            serialized.contains("attachment://coaching-anfrage.png"),
            "{serialized}"
        );
        assert!(!serialized.contains("logo-badge"), "{serialized}");
        assert!(!serialized.contains("\"type\":11"), "{serialized}");
        let edit = request_edit_body_v2(
            &demo_request(),
            &RequestView {
                headline: "x",
                status_line: "x".to_string(),
                accent: COACHING_ACCENT_DONE,
                include_ai: false,
                reserved: None,
                unavailable: &[],
                components: json!([]),
            },
        );
        assert_eq!(
            edit["attachments"],
            json!([{ "id": 0, "filename": REQUEST_BANNER_FILENAME }])
        );
        assert_eq!(request_banner_attachments().len(), 1);

        let rows: Vec<&Value> = body["components"][0]["components"]
            .as_array()
            .expect("container")
            .iter()
            .filter(|c| c["type"] == 1)
            .collect();
        assert_eq!(rows.len(), 1, "genau eine Action-Row");
        assert_eq!(rows[0]["components"][0]["custom_id"], "coach_claim_7");
        assert_eq!(rows[0]["components"][1]["custom_id"], "coach_notime_7");
        assert_eq!(rows[0]["components"][1]["label"], "Keine Zeit");
        assert!(
            !text.contains("Keine Zeit"),
            "ohne Opt-out bleibt die Karte still, {text}"
        );
    }

    #[test]
    fn keine_zeit_steht_im_kopf_der_offenen_karte() {
        let coaches = [111_u64, 222];
        let body = request_body_v2(
            &demo_request(),
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line: "🟢 offen für alle Coaches".to_string(),
                accent: COACHING_ACCENT_OPEN,
                include_ai: false,
                reserved: None,
                unavailable: &coaches,
                components: claim_components(7, 4242),
            },
        );
        let text = v2_text(&body);
        assert!(text.contains("⏸️ **Keine Zeit** <@111>, <@222>"), "{text}");
        assert!(text.contains("🟢 offen für alle Coaches"), "{text}");
        assert_eq!(body["components"][0]["accent_color"], COACHING_ACCENT_OPEN);
    }

    #[test]
    fn karte_pingt_nur_die_gemeinten_ids() {
        let coaches = [333_u64, 222, 333];
        let body = request_body_v2(
            &demo_request(),
            &RequestView {
                headline: "🎮 Neue Coaching-Anfrage",
                status_line: "🟢 offen für alle Coaches".to_string(),
                accent: COACHING_ACCENT_OPEN,
                include_ai: false,
                reserved: Some((111, 0)),
                unavailable: &coaches,
                components: json!([]),
            },
        );
        assert_eq!(
            body["allowed_mentions"],
            json!({ "parse": [], "users": ["111", "222", "333", "4242"] })
        );
    }

    /// Beim Editieren gilt die umgekehrte Regel: nur wenn content und embeds
    /// explizit geleert werden, uebernimmt Discord das V2-Flag fuer eine
    /// Nachricht, die noch aus der Embed-Zeit stammt.
    #[test]
    fn edit_body_leert_content_und_embeds() {
        let view = RequestView {
            headline: "🎓 Coaching läuft",
            status_line: "✅ geclaimt".to_string(),
            accent: COACHING_ACCENT_ACTIVE,
            include_ai: false,
            reserved: None,
            unavailable: &[],
            components: json!([]),
        };
        let send = request_body_v2(&demo_request(), &view);
        let edit = request_edit_body_v2(&demo_request(), &view);

        assert!(!send.contains_key("content") && !send.contains_key("embeds"));
        assert_eq!(edit["content"], Value::Null);
        assert_eq!(edit["embeds"], json!([]));
        assert_eq!(edit["components"], send["components"]);
        assert_eq!(edit["flags"], send["flags"]);
    }

    #[test]
    fn abgeschlossene_anfrage_ist_gruen_und_ohne_buttons() {
        let body = request_body_v2(
            &demo_request(),
            &RequestView {
                headline: "✅ Coaching abgeschlossen",
                status_line: "✅ abgeschlossen".to_string(),
                accent: COACHING_ACCENT_DONE,
                include_ai: false,
                reserved: None,
                unavailable: &[],
                components: json!([]),
            },
        );

        assert_eq!(body["components"][0]["accent_color"], COACHING_ACCENT_DONE);
        let text = v2_text(&body);
        assert!(text.contains("## ✅ Coaching abgeschlossen"), "{text}");
        assert!(text.contains("✅ abgeschlossen"), "{text}");
        assert!(
            !body["components"][0]["components"]
                .as_array()
                .expect("container")
                .iter()
                .any(|c| c["type"] == 1),
            "Endzustand darf keine Buttons mehr tragen"
        );
    }

    /// Regression: `coaching_complete_{id}` wurde von `on_prefix("coach_")`
    /// nicht gematcht — der grüne "Coaching abgeschlossen"-Button lief ohne
    /// Handler ins 3-Sekunden-Timeout von Discord.
    #[test]
    fn jede_button_custom_id_findet_einen_handler() {
        let mut router = InteractionRouter::new();
        register_component_routes(&mut router, Arc::new(DummyHandler));

        let mut ids = vec![
            "coaching_panel_start".to_string(),
            "coaching_request_modal".to_string(),
        ];
        for components in [
            claim_components(42, 7),
            claim_components_with_website_link(42, 7, "abc"),
            active_session_components("sess-abc", 42, 7),
            cancel_components("sess-abc", 7),
            panel_components(),
        ] {
            collect_custom_ids(&components, &mut ids);
        }
        assert!(
            ids.iter().any(|id| id.starts_with("coaching_complete_")),
            "Testdaten decken den Abschluss-Button nicht ab"
        );

        for id in ids {
            assert!(
                router.resolve_component(&id).is_some(),
                "kein Handler für custom_id {id}"
            );
        }
    }

    #[test]
    fn combine_rank_und_games_hours_bleiben_python_kompatibel() {
        assert_eq!(combine_rank("Phantom", "III"), "Phantom III");
        assert_eq!(combine_rank("Phantom III", "III"), "Phantom III");
        assert_eq!(combine_rank("", "IV"), "IV");
        assert_eq!(combine_games_hours("120 games", "300h"), "120 games / 300h");
        assert_eq!(combine_games_hours("", "300h"), "300h");
    }

    #[test]
    fn rank_emoji_findet_rangwort_gross_klein_unabhaengig() {
        let (name, id) = rank_emoji("Seeker").expect("Seeker hat Emoji");
        assert_eq!(name, "seeker");
        assert_eq!(id, "1546480757155827752");
        assert!(rank_emoji("eternus 6").is_some(), "Subrank bleibt hängen");
        assert_eq!(
            rank_emoji("ARCANIST 1").map(|emoji| emoji.0),
            Some("sentinel")
        );
        assert!(rank_emoji("").is_none());
        assert!(rank_emoji("N/A").is_none());
    }

    #[test]
    fn survey_dm_text_entspricht_python_verbatim() {
        let embed = survey_embed("CoachName", 1);
        assert_eq!(embed["title"], "🎮 Coaching abgeschlossen!");
        assert_eq!(
            embed["description"],
            "Deine Coaching-Session mit **CoachName** ist beendet. Wir hoffen, es hat dir geholfen!"
        );
        assert_eq!(embed["fields"][0]["name"], "⭐ Gib uns Feedback");
        assert_eq!(
            embed["fields"][0]["value"],
            "Du hast nun für **5 Tage** Zugriff auf unseren Feedback-Kanal. Bitte teile deine Erfahrungen dort mit uns:\n\n👉 [**HIER FEEDBACK ABGEBEN**](https://discord.com/channels/1/1494756126644895885)\n\nDein Feedback hilft uns die Qualität der Coaches sicherzustellen!"
        );
        assert_eq!(embed["fields"][0]["inline"], false);
    }

    #[test]
    fn scheduled_slot_formatiert_datetime_local_fuer_discord() {
        assert_eq!(
            format_scheduled_slot_for_embed("2026-07-17T21:52"),
            "<t:1784317920:F>"
        );
        assert_eq!(
            format_scheduled_slot_for_embed("2026-07-17T21:52:13"),
            "<t:1784317920:F>"
        );
    }

    #[test]
    fn scheduled_slot_behaelt_wochenende_bei_einzelnem_zeitfenster() {
        let raw = "31.10.2026 bis 01.11.2026 (Wochenende, Uhrzeit nach Absprache); 31.10.2026, 18:00 bis 20:00 Uhr";
        let rendered = format_scheduled_slot_for_embed(raw);
        assert_eq!(
            rendered,
            "<t:1793444400:D> bis <t:1793530800:D> (Wochenende, Uhrzeit nach Absprache)\n<t:1793466000:F> bis <t:1793473200:t>"
        );
    }

    #[test]
    fn scheduled_slot_begrenzt_lange_notiz() {
        let raw = format!("28.10.2026 ({})", "sehr lange Notiz ".repeat(60));
        let rendered = format_scheduled_slot_for_embed(&raw);
        assert!(rendered.starts_with("<t:1793185200:D> (sehr lange Notiz"));
        assert!(rendered.ends_with("…)"));
        assert!(rendered.chars().count() <= "<t:1793185200:D> ()".len() + MAX_SLOT_NOTE_CHARS);
    }

    #[test]
    fn scheduled_slot_kuerzt_viele_eintraege_mit_hinweiszeile() {
        let note = "x".repeat(200);
        let raw: Vec<String> = (1..=20)
            .map(|day| format!("{day:02}.11.2026 ({note})"))
            .collect();
        let rendered = format_scheduled_slot_for_embed(&raw.join("; "));
        let lines: Vec<&str> = rendered.lines().collect();
        let last = lines.last().copied().unwrap_or_default();
        assert_eq!(last, format!("… und {} weitere", 21 - lines.len()));
        assert!(lines.len() <= MAX_SLOT_LINES + 1);
        assert!(rendered.chars().count() <= MAX_SLOT_CHARS);
        assert!(lines[..lines.len() - 1]
            .iter()
            .all(|line| line.starts_with("<t:") && line.ends_with("…)")));

        let windows: Vec<String> = (1..=12)
            .map(|day| format!("{day:02}.11.2026, 18:00 bis 20:00 Uhr"))
            .collect();
        let rendered = format_scheduled_slot_for_embed(&windows.join("; "));
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), MAX_SLOT_LINES + 1);
        assert_eq!(lines[MAX_SLOT_LINES], "… und 4 weitere");
    }

    #[test]
    fn scheduled_slot_unterdrueckt_tag_nur_bei_sichtbarem_zeitfenster() {
        let mut parts: Vec<String> = (1..=8)
            .map(|day| format!("{day:02}.11.2026, 18:00 bis 20:00 Uhr"))
            .collect();
        parts.insert(0, "20.11.2026 (Uhrzeit nach Absprache)".to_string());
        parts.push("20.11.2026, 18:00 bis 20:00 Uhr".to_string());
        let rendered = format_scheduled_slot_for_embed(&parts.join("; "));
        let lines: Vec<&str> = rendered.lines().collect();
        assert!(lines[0].ends_with("(Uhrzeit nach Absprache)"));
        assert_eq!(lines.last().copied(), Some("… und 2 weitere"));
    }

    #[test]
    fn scheduled_slot_zeigt_website_zeitfenster_als_discord_zeitstempel() {
        let raw = "27.10.2026 (heute Abend, Uhrzeit nach Absprache); 28.10.2026 (Uhrzeit nach Absprache); 27.10.2026, 19:30 bis 22:00 Uhr; 28.10.2026, 19:30 bis 22:00 Uhr";
        assert_eq!(
            format_scheduled_slot_for_embed(raw),
            "<t:1793125800:F> bis <t:1793134800:t>\n<t:1793212200:F> bis <t:1793221200:t>"
        );
        assert_eq!(
            format_scheduled_slot_for_embed(
                "31.10.2026 bis 01.11.2026 (Wochenende, Uhrzeit nach Absprache)"
            ),
            "<t:1793444400:D> bis <t:1793530800:D> (Wochenende, Uhrzeit nach Absprache)"
        );
        assert_eq!(
            slot_block("28.10.2026 (Uhrzeit nach Absprache)"),
            "📅 **Bevorzugter Slot** <t:1793185200:D> (Uhrzeit nach Absprache)"
        );
        assert_eq!(slot_block(""), "📅 **Bevorzugter Slot** Nicht angegeben");
    }

    #[test]
    fn scheduled_slot_laesst_freitext_unveraendert() {
        assert_eq!(
            format_scheduled_slot_for_embed("morgen Abend nach Scrim"),
            "morgen Abend nach Scrim"
        );
    }

    #[test]
    fn laufende_karte_bietet_freigeben_vor_abschluss() {
        let components = active_session_components("sess-1", 7, 42);

        assert_eq!(
            components[0]["components"][0]["custom_id"],
            "coach_release_7_42"
        );
        assert_eq!(components[0]["components"][0]["style"], 1);
        assert_eq!(
            components[0]["components"][1]["custom_id"],
            "coaching_complete_7"
        );
    }

    #[test]
    fn classify_write_error_distinguishes_refused_and_unknown() {
        assert!(matches!(
            classify_write_error(sqlx::Error::PoolClosed),
            DbWriteError::Refused(_)
        ));
        assert!(matches!(
            classify_write_error(sqlx::Error::PoolTimedOut),
            DbWriteError::Refused(_)
        ));
        assert!(matches!(
            classify_write_error(sqlx::Error::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                "reset",
            ))),
            DbWriteError::Unknown(_)
        ));
        assert!(matches!(
            classify_write_error(sqlx::Error::Protocol("eof".to_string())),
            DbWriteError::Unknown(_)
        ));
    }
}

#[cfg(all(test, feature = "testing"))]
mod pg_tests {
    use super::*;
    use dl_central_db::testing::{test_pool, TestDb};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// Sichtbarer Text aller TextDisplays im V2-Container, inklusive Blöcken
    /// in Sections (Typ 9).
    fn container_text(body: &Map<String, Value>) -> String {
        let mut out: Vec<&str> = Vec::new();
        fn walk<'a>(component: &'a Value, out: &mut Vec<&'a str>) {
            if let Some(content) = component["content"].as_str() {
                out.push(content);
            }
            if let Some(children) = component["components"].as_array() {
                for child in children {
                    walk(child, out);
                }
            }
        }
        if let Some(children) = body["components"][0]["components"].as_array() {
            for child in children {
                walk(child, &mut out);
            }
        }
        out.join("\n")
    }

    fn message_text(body: &Map<String, Value>) -> String {
        body.get("content")
            .and_then(Value::as_str)
            .map_or_else(|| container_text(body), str::to_string)
    }

    /// Buttons im Container (leer = Endzustand ohne Aktionen).
    fn container_buttons(body: &Map<String, Value>) -> Vec<Value> {
        body["components"][0]["components"]
            .as_array()
            .expect("container components")
            .iter()
            .filter(|c| c["type"] == 1)
            .flat_map(|row| row["components"].as_array().cloned().unwrap_or_default())
            .collect()
    }

    fn container_accent(body: &Map<String, Value>) -> u64 {
        body["components"][0]["accent_color"]
            .as_u64()
            .expect("accent_color")
    }

    #[derive(Debug, Clone)]
    struct RequestMessageEdit {
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
    }

    #[derive(Default)]
    struct MockWebsiteSync {
        payloads: Mutex<Vec<Value>>,
    }

    #[async_trait::async_trait]
    impl crate::coaching::CoachingWebsiteSyncClient for MockWebsiteSync {
        async fn sync_coaching(&self, payload: &Value) -> bool {
            self.payloads
                .lock()
                .expect("website payloads lock")
                .push(payload.clone());
            true
        }
    }

    #[derive(Default)]
    struct MockCoachingPort {
        coach_ids: Mutex<Vec<u64>>,
        request_edits: Mutex<Vec<RequestMessageEdit>>,
        request_edit_notify: tokio::sync::Notify,
        block_next_edit: std::sync::atomic::AtomicBool,
        edit_arrived: tokio::sync::Notify,
        edit_release: tokio::sync::Notify,
        role_ids: Mutex<Vec<(u64, Vec<u64>)>>,
        channel_texts: Mutex<Vec<(u64, String)>>,
        dm_texts: Mutex<Vec<(u64, String)>>,
        dm_embeds: Mutex<Vec<(u64, Value)>>,
        dm_embed_attempts: std::sync::atomic::AtomicUsize,
        added_roles: Mutex<Vec<(u64, u64, u64, String)>>,
        removed_roles: Mutex<Vec<(u64, u64, u64, String)>>,
        display_name_barrier: Mutex<Option<Arc<tokio::sync::Barrier>>>,
        next_id: std::sync::atomic::AtomicU64,
        cards: Mutex<Vec<CardCall>>,
        card_edits: Mutex<Vec<RequestMessageEdit>>,
        posted: Mutex<Vec<PostedCall>>,
        message_edits: Mutex<Vec<PostedCall>>,
        deleted: Mutex<Vec<(u64, u64)>>,
        deleted_threads: Mutex<Vec<u64>>,
        threads_created: Mutex<Vec<(u64, String)>>,
        existing_threads: Mutex<BTreeSet<u64>>,
        locked_threads: Mutex<Vec<u64>>,
        failing_thread_locks: Mutex<BTreeSet<u64>>,
        unarchived_threads: Mutex<Vec<u64>>,
        dm_messages: Mutex<Vec<DmCall>>,
        dm_outcomes: Mutex<std::collections::HashMap<u64, DmOutcome>>,
        member_names: Mutex<std::collections::HashMap<u64, Option<String>>>,
        precheck_result: Mutex<Option<PrecheckSummary>>,
        dm_errors: Mutex<BTreeSet<u64>>,
        events: Mutex<Vec<String>>,
        voice_channels: Mutex<std::collections::HashMap<u64, u64>>,
        role_guilds: Mutex<Vec<u64>>,
        role_errors: Mutex<BTreeSet<u64>>,
        coach_ids_error: std::sync::atomic::AtomicBool,
        voice_cache_missing: std::sync::atomic::AtomicBool,
        thread_create_fails: std::sync::atomic::AtomicBool,
        thread_post_fails: std::sync::atomic::AtomicBool,
        post_unclear_delivered: std::sync::atomic::AtomicBool,
        post_unclear_lost: std::sync::atomic::AtomicBool,
        read_back_fails: std::sync::atomic::AtomicBool,
        own_messages: Mutex<Vec<(u64, u64, Map<String, Value>)>>,
        card_post_fails: std::sync::atomic::AtomicBool,
        delete_fails: std::sync::atomic::AtomicBool,
        regular_dm_opted_out: Mutex<BTreeSet<u64>>,
        block_next_card: std::sync::atomic::AtomicBool,
        card_arrived: tokio::sync::Notify,
        card_release: tokio::sync::Notify,
        takeaway_reminder_on: std::sync::atomic::AtomicBool,
        future_only_required: std::sync::atomic::AtomicBool,
        edit_request_fails: std::sync::atomic::AtomicBool,
        card_edit_fails: std::sync::atomic::AtomicBool,
        channel_text_fails: std::sync::atomic::AtomicBool,
        channel_text_unclear: std::sync::atomic::AtomicBool,
        dm_text_fails: std::sync::atomic::AtomicBool,
        panel_posts: Mutex<Vec<u64>>,
        panel_answer_lost: std::sync::atomic::AtomicBool,
        active_threads: Mutex<Vec<(u64, u64, String)>>,
        thread_answer_lost: std::sync::atomic::AtomicBool,
        block_next_thread: std::sync::atomic::AtomicBool,
        thread_arrived: tokio::sync::Notify,
        thread_release: tokio::sync::Notify,
    }

    impl MockCoachingPort {
        fn role_error(&self, user_id: u64) -> Result<(), String> {
            if self
                .role_errors
                .lock()
                .expect("role_errors lock")
                .contains(&user_id)
            {
                return Err(format!("role call failed for {user_id}"));
            }
            Ok(())
        }
    }

    #[derive(Debug, Clone)]
    struct CardCall {
        channel_id: u64,
        request_id: i32,
        cycle: i32,
        body: Map<String, Value>,
        mention_users: Vec<u64>,
    }

    type DmCall = (u64, CoachingDmIntent, Map<String, Value>);

    #[derive(Debug, Clone)]
    struct PostedCall {
        channel_id: u64,
        body: Map<String, Value>,
        files: Vec<String>,
        mention_users: Vec<u64>,
    }

    impl MockCoachingPort {
        fn fresh_id(&self) -> u64 {
            20_000
                + self
                    .next_id
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl CoachingPort for MockCoachingPort {
        fn takeaway_reminder_enabled(&self) -> bool {
            self.takeaway_reminder_on
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        fn future_only_delivery_required(&self) -> bool {
            self.future_only_required
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        async fn post_panel(
            &self,
            channel_id: u64,
            body: Map<String, Value>,
        ) -> Result<u64, String> {
            self.panel_posts
                .lock()
                .expect("panel_posts lock")
                .push(channel_id);
            if self
                .panel_answer_lost
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                let message_id = self.fresh_id();
                self.own_messages
                    .lock()
                    .expect("own_messages lock")
                    .push((channel_id, message_id, body));
                return Err("panel answer lost".to_string());
            }
            Ok(42)
        }

        async fn edit_panel(
            &self,
            _channel_id: u64,
            _message_id: u64,
            _body: Map<String, Value>,
        ) -> Result<bool, String> {
            Ok(true)
        }

        async fn coach_member_ids(&self, _guild_id: u64) -> Result<Vec<u64>, String> {
            if self
                .coach_ids_error
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("member list failed".to_string());
            }
            Ok(self.coach_ids.lock().expect("coach_ids lock").clone())
        }

        async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
            self.role_guilds
                .lock()
                .expect("role_guilds lock")
                .push(guild_id);
            self.role_error(user_id)?;
            Ok(self
                .role_ids
                .lock()
                .expect("role_ids lock")
                .iter()
                .find_map(|(id, roles)| (*id == user_id).then(|| roles.clone()))
                .unwrap_or_default())
        }

        async fn member_display_name(&self, _guild_id: u64, user_id: u64) -> String {
            let barrier = self
                .display_name_barrier
                .lock()
                .expect("display_name_barrier lock")
                .clone();
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            format!("Coach {user_id}")
        }

        async fn member_is_admin(&self, _guild_id: u64, _user_id: u64) -> bool {
            false
        }

        async fn edit_request_message(
            &self,
            channel_id: u64,
            message_id: u64,
            body: Map<String, Value>,
            _files: Vec<RequestAttachment>,
        ) -> Result<(), String> {
            if self
                .block_next_edit
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.edit_arrived.notify_one();
                self.edit_release.notified().await;
            }
            if self
                .edit_request_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("request edit failed".to_string());
            }
            self.request_edits
                .lock()
                .expect("request_edits lock")
                .push(RequestMessageEdit {
                    channel_id,
                    message_id,
                    body,
                });
            self.request_edit_notify.notify_one();
            Ok(())
        }

        async fn send_channel_text(
            &self,
            channel_id: u64,
            content: &str,
        ) -> Result<ChannelTextOutcome, String> {
            if self
                .channel_text_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("channel text failed".to_string());
            }
            self.channel_texts
                .lock()
                .expect("channel_texts lock")
                .push((channel_id, content.to_string()));
            if self
                .channel_text_unclear
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(ChannelTextOutcome::Uncertain);
            }
            Ok(ChannelTextOutcome::Sent)
        }

        async fn send_dm(&self, user_id: u64, content: &str) -> Result<DmOutcome, String> {
            if self.dm_text_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("dm failed".to_string());
            }
            if self
                .dm_errors
                .lock()
                .expect("dm_errors lock")
                .contains(&user_id)
            {
                return Err("dm failed".to_string());
            }
            let outcome = self
                .dm_outcomes
                .lock()
                .expect("dm_outcomes lock")
                .get(&user_id)
                .copied()
                .unwrap_or(DmOutcome::Sent);
            self.dm_texts
                .lock()
                .expect("dm_texts lock")
                .push((user_id, content.to_string()));
            Ok(outcome)
        }

        async fn add_role(
            &self,
            guild_id: u64,
            user_id: u64,
            role_id: u64,
            reason: &str,
        ) -> Result<(), String> {
            self.role_error(user_id)?;
            self.added_roles.lock().expect("added_roles lock").push((
                guild_id,
                user_id,
                role_id,
                reason.to_string(),
            ));
            Ok(())
        }

        async fn remove_role(
            &self,
            guild_id: u64,
            user_id: u64,
            role_id: u64,
            reason: &str,
        ) -> Result<(), String> {
            self.role_error(user_id)?;
            self.removed_roles
                .lock()
                .expect("removed_roles lock")
                .push((guild_id, user_id, role_id, reason.to_string()));
            Ok(())
        }

        async fn voice_state_known(&self, _guild_id: u64) -> bool {
            !self
                .voice_cache_missing
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        async fn member_voice_channel_in_category(
            &self,
            _guild_id: u64,
            user_id: u64,
            _category_id: u64,
        ) -> Option<u64> {
            self.voice_channels
                .lock()
                .expect("voice_channels lock")
                .get(&user_id)
                .copied()
        }

        async fn send_dm_embed(&self, user_id: u64, embed: Value) -> Result<DmOutcome, String> {
            self.dm_embed_attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self
                .dm_errors
                .lock()
                .expect("dm_errors lock")
                .contains(&user_id)
            {
                return Err("dm kaputt".to_string());
            }
            if let Some(outcome) = self
                .dm_outcomes
                .lock()
                .expect("dm_outcomes lock")
                .get(&user_id)
                .copied()
            {
                return Ok(outcome);
            }
            self.dm_embeds
                .lock()
                .expect("dm_embeds lock")
                .push((user_id, embed));
            Ok(DmOutcome::Sent)
        }

        async fn post_card(
            &self,
            channel_id: u64,
            request_id: i32,
            cycle: i32,
            body: Map<String, Value>,
            _files: Vec<RequestAttachment>,
            mention_users: Vec<u64>,
        ) -> Result<(u64, u64), String> {
            if self
                .card_post_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("card post failed".to_string());
            }
            if self
                .block_next_card
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.card_arrived.notify_one();
                self.card_release.notified().await;
            }
            let message_id = self.fresh_id();
            self.own_messages.lock().expect("own_messages lock").push((
                channel_id,
                message_id,
                body.clone(),
            ));
            self.cards.lock().expect("cards lock").push(CardCall {
                channel_id,
                request_id,
                cycle,
                body,
                mention_users,
            });
            Ok((channel_id, message_id))
        }

        async fn edit_card(
            &self,
            channel_id: u64,
            message_id: u64,
            body: Map<String, Value>,
            _files: Vec<RequestAttachment>,
        ) -> Result<(), String> {
            if self
                .card_edit_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("card edit failed".to_string());
            }
            self.card_edits
                .lock()
                .expect("card_edits lock")
                .push(RequestMessageEdit {
                    channel_id,
                    message_id,
                    body,
                });
            Ok(())
        }

        async fn post_message(
            &self,
            channel_id: u64,
            body: Map<String, Value>,
            files: Vec<RequestAttachment>,
            mention_users: Vec<u64>,
        ) -> Result<ChannelTextOutcome, String> {
            if self
                .thread_post_fails
                .load(std::sync::atomic::Ordering::SeqCst)
                && self
                    .existing_threads
                    .lock()
                    .expect("existing_threads lock")
                    .contains(&channel_id)
            {
                return Err("thread post failed".to_string());
            }
            if self
                .post_unclear_lost
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(ChannelTextOutcome::Uncertain);
            }
            let message_id = self.fresh_id();
            self.own_messages.lock().expect("own_messages lock").push((
                channel_id,
                message_id,
                body.clone(),
            ));
            self.events
                .lock()
                .expect("events lock")
                .push(format!("post:{channel_id}"));
            self.posted.lock().expect("posted lock").push(PostedCall {
                channel_id,
                body,
                files: files.into_iter().map(|file| file.filename).collect(),
                mention_users,
            });
            if self
                .post_unclear_delivered
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Ok(ChannelTextOutcome::Uncertain);
            }
            Ok(ChannelTextOutcome::Sent)
        }

        async fn find_own_message(
            &self,
            channel_id: u64,
            marker: &str,
            _not_before: Option<chrono::DateTime<chrono::Utc>>,
        ) -> Result<Option<u64>, String> {
            if self
                .read_back_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("read back failed".to_string());
            }
            let deleted = self.deleted.lock().expect("deleted lock").clone();
            let needles = [
                format!("\"custom_id\":\"{marker}\""),
                format!("\"url\":\"{marker}\""),
            ];
            Ok(self
                .own_messages
                .lock()
                .expect("own_messages lock")
                .iter()
                .find(|(channel, message, body)| {
                    *channel == channel_id
                        && !deleted.contains(&(*channel, *message))
                        && serde_json::to_string(body)
                            .is_ok_and(|raw| needles.iter().any(|needle| raw.contains(needle)))
                })
                .map(|(_, message, _)| *message))
        }

        async fn edit_message(
            &self,
            channel_id: u64,
            _message_id: u64,
            body: Map<String, Value>,
            mention_users: Vec<u64>,
        ) -> Result<(), String> {
            self.message_edits
                .lock()
                .expect("message_edits lock")
                .push(PostedCall {
                    channel_id,
                    body,
                    files: Vec::new(),
                    mention_users,
                });
            Ok(())
        }

        async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
            if self.delete_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("delete failed".to_string());
            }
            self.deleted
                .lock()
                .expect("deleted lock")
                .push((channel_id, message_id));
            Ok(())
        }

        async fn delete_thread(&self, thread_id: u64) -> Result<(), String> {
            if self.delete_fails.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("delete failed".to_string());
            }
            self.existing_threads
                .lock()
                .expect("existing_threads lock")
                .remove(&thread_id);
            self.deleted_threads
                .lock()
                .expect("deleted_threads lock")
                .push(thread_id);
            Ok(())
        }

        async fn create_thread(&self, channel_id: u64, name: &str) -> Result<u64, String> {
            if self
                .thread_create_fails
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("thread create failed".to_string());
            }
            if self
                .block_next_thread
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                self.thread_arrived.notify_one();
                self.thread_release.notified().await;
            }
            let thread_id = self.fresh_id();
            self.threads_created
                .lock()
                .expect("threads_created lock")
                .push((channel_id, name.to_string()));
            self.existing_threads
                .lock()
                .expect("existing_threads lock")
                .insert(thread_id);
            self.active_threads
                .lock()
                .expect("active_threads lock")
                .push((thread_id, channel_id, name.to_string()));
            if self
                .thread_answer_lost
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("thread answer lost".to_string());
            }
            Ok(thread_id)
        }

        async fn find_created_threads(
            &self,
            _guild_id: u64,
            parent_id: u64,
            name: &str,
            _not_before: Option<chrono::DateTime<chrono::Utc>>,
        ) -> Result<Vec<u64>, String> {
            let existing = self
                .existing_threads
                .lock()
                .expect("existing_threads lock")
                .clone();
            Ok(self
                .active_threads
                .lock()
                .expect("active_threads lock")
                .iter()
                .filter(|(thread, parent, thread_name)| {
                    existing.contains(thread) && *parent == parent_id && thread_name == name
                })
                .map(|(thread, _, _)| *thread)
                .collect())
        }

        async fn thread_exists(&self, thread_id: u64) -> Result<bool, String> {
            Ok(self
                .existing_threads
                .lock()
                .expect("existing_threads lock")
                .contains(&thread_id))
        }

        async fn lock_and_archive_thread(&self, thread_id: u64) -> Result<(), String> {
            if self
                .failing_thread_locks
                .lock()
                .expect("failing_thread_locks lock")
                .contains(&thread_id)
            {
                return Err(format!("lock failed for {thread_id}"));
            }
            self.events
                .lock()
                .expect("events lock")
                .push(format!("lock:{thread_id}"));
            self.locked_threads
                .lock()
                .expect("locked_threads lock")
                .push(thread_id);
            Ok(())
        }

        async fn unarchive_thread(&self, thread_id: u64) -> Result<(), String> {
            self.unarchived_threads
                .lock()
                .expect("unarchived_threads lock")
                .push(thread_id);
            Ok(())
        }

        async fn send_dm_message(
            &self,
            user_id: u64,
            intent: CoachingDmIntent,
            body: Map<String, Value>,
        ) -> Result<DmOutcome, String> {
            self.dm_messages
                .lock()
                .expect("dm_messages lock")
                .push((user_id, intent, body));
            if self
                .dm_errors
                .lock()
                .expect("dm_errors lock")
                .contains(&user_id)
            {
                return Err("dm kaputt".to_string());
            }
            if intent == CoachingDmIntent::Regular
                && self
                    .regular_dm_opted_out
                    .lock()
                    .expect("regular_dm_opted_out lock")
                    .contains(&user_id)
            {
                return Ok(DmOutcome::OptedOut);
            }
            Ok(self
                .dm_outcomes
                .lock()
                .expect("dm_outcomes lock")
                .get(&user_id)
                .copied()
                .unwrap_or(DmOutcome::Sent))
        }

        async fn member_name(
            &self,
            _guild_id: u64,
            user_id: u64,
        ) -> Result<Option<String>, String> {
            Ok(self
                .member_names
                .lock()
                .expect("member_names lock")
                .get(&user_id)
                .cloned()
                .unwrap_or_else(|| Some(format!("Coach {user_id}"))))
        }

        async fn precheck(&self, _bot_request_id: i32) -> Option<PrecheckSummary> {
            self.precheck_result
                .lock()
                .expect("precheck_result lock")
                .clone()
        }
    }

    #[tokio::test]
    async fn mock_port_records_seam_calls_and_scripts_outcomes() {
        let port = MockCoachingPort::default();
        let (channel_id, card_id) = port
            .post_card(
                COACHING_REQUESTS_CHANNEL_ID,
                7,
                1,
                Map::new(),
                Vec::new(),
                vec![5],
            )
            .await
            .expect("card");
        assert_eq!(channel_id, COACHING_REQUESTS_CHANNEL_ID);
        {
            let cards = port.cards.lock().expect("cards lock");
            assert_eq!(
                (cards[0].channel_id, cards[0].request_id, cards[0].cycle),
                (COACHING_REQUESTS_CHANNEL_ID, 7, 1)
            );
            assert!(cards[0].body.is_empty());
            assert_eq!(cards[0].mention_users, vec![5]);
        }
        port.post_message(COACH_CHAT_CHANNEL_ID, Map::new(), Vec::new(), vec![9])
            .await
            .expect("post");
        {
            let posted = port.posted.lock().expect("posted lock");
            assert_eq!(posted[0].channel_id, COACH_CHAT_CHANNEL_ID);
            assert!(posted[0].body.is_empty());
            assert_eq!(posted[0].mention_users, vec![9]);
        }
        let thread_id = port
            .create_thread(COACHING_REQUESTS_CHANNEL_ID, "Coaching")
            .await
            .expect("thread");
        assert_ne!(thread_id, card_id);
        assert_eq!(port.thread_exists(thread_id).await, Ok(true));
        assert_eq!(port.thread_exists(1).await, Ok(false));
        port.dm_outcomes
            .lock()
            .expect("dm_outcomes lock")
            .insert(9, DmOutcome::Closed);
        assert_eq!(
            port.send_dm_message(9, CoachingDmIntent::CoachDuty, Map::new())
                .await,
            Ok(DmOutcome::Closed)
        );
        assert_eq!(
            port.send_dm_message(5, CoachingDmIntent::Regular, Map::new())
                .await,
            Ok(DmOutcome::Sent)
        );
        port.member_names
            .lock()
            .expect("member_names lock")
            .insert(9, None);
        assert_eq!(port.member_name(1, 9).await, Ok(None));
        assert_eq!(port.precheck(7).await, None);
    }

    async fn test_coaching() -> (TestDb, Arc<MockCoachingPort>, Arc<CoachingRequests>) {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        port.coach_ids.lock().expect("coach_ids lock").push(12345);
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((12345, vec![COACH_ROLE_ID]));
        let coaching = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        (db, port, coaching)
    }

    fn notification(website_request_id: &str, user_id: u64) -> RequestCreatedNotification {
        RequestCreatedNotification {
            website_request_id: website_request_id.to_string(),
            coachee_id: format!("coachee-{website_request_id}"),
            discord_user_id: user_id,
            discord_username: format!("Player{user_id}"),
            rank: "Phantom".to_string(),
            subrank: "III".to_string(),
            hero: Some("Ivy".to_string()),
            games_played: Some("120 games".to_string()),
            hours_played: Some("300h".to_string()),
            availability: Some("abends".to_string()),
            current_problems: Some("Laning und Map Movement".to_string()),
            preferred_coach_id: Some("coach-web-1".to_string()),
            experience_key: None,
            time_keys: None,
            steam_linked: None,
        }
    }

    fn request_created_item(website_request_id: &str, user_id: u64) -> Value {
        json!({
            "type": "request_created",
            "request_id": website_request_id,
            "coachee_id": format!("coachee-{website_request_id}"),
            "discord_user_id": user_id.to_string(),
            "discord_username": format!("Player{user_id}"),
            "rank": "Phantom",
            "subrank": "III",
            "hero": "Ivy",
            "games_played": "120 games",
            "hours_played": "300h",
            "availability": "abends",
            "current_problems": "Laning und Map Movement",
        })
    }

    async fn insert_no_show_ban(
        db: &TestDb,
        user_id: u64,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) {
        let user_id = u64_to_i64(user_id, "user_id").expect("user id fits bigint");
        sqlx::query(
            r#"
            INSERT INTO coaching.bans(discord_user_id, banned_at, expires_at, reason)
            VALUES ($1, $2, $3, 'test')
            "#,
        )
        .bind(user_id)
        .bind(expires_at - chrono::Duration::minutes(1))
        .bind(expires_at)
        .execute(db.pool())
        .await
        .expect("ban insert");
    }

    #[tokio::test]
    async fn request_created_notification_lehnt_aktiven_no_show_ban_ab() {
        let (db, _port, coaching) = test_coaching().await;
        let user_id = 4242;
        insert_no_show_ban(
            &db,
            user_id,
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await;

        let err = coaching
            .post_request_created_notification(&request_created_item("banned-50", user_id))
            .await
            .expect_err("active no-show ban must reject website intake");

        assert_eq!(
            err,
            "Du bist aktuell für Coaching-Anfragen gesperrt und kannst derzeit keine neue Anfrage stellen."
        );
        let user_id = u64_to_i64(user_id, "user_id").expect("user id fits bigint");
        let request_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM coaching.requests WHERE discord_user_id = $1",
        )
        .bind(user_id)
        .fetch_one(db.pool())
        .await
        .expect("request count");
        assert_eq!(request_count, 0);
    }

    #[tokio::test]
    async fn request_created_emuliert_bot_id_und_rundet_website_spalten() {
        let (db, _port, coaching) = test_coaching().await;
        let first = notification("web-1", 777);
        let second = notification("web-2", 778);

        let upsert_1 = coaching
            .upsert_request_created_notification(&first)
            .await
            .expect("first upsert");
        let upsert_2 = coaching
            .upsert_request_created_notification(&second)
            .await
            .expect("second upsert");

        assert_eq!(upsert_1.local_request_id, 1);
        assert_eq!(upsert_2.local_request_id, 2);
        assert!(!upsert_1.already_posted);
        assert!(!upsert_2.already_posted);

        let row = sqlx::query!(
            r#"
            SELECT request_uid,
                   bot_request_id AS "bot_request_id!: i32",
                   website_request_id,
                   discord_user_id,
                   rank,
                   subrank,
                   hero,
                   games_played,
                   hours_played,
                   availability,
                   current_problems,
                   preferred_coach_id,
                   COALESCE(status, '') AS "status!"
              FROM coaching.requests
             WHERE website_request_id = 'web-1'
            "#
        )
        .fetch_one(db.pool())
        .await
        .expect("request row");

        assert_eq!(row.request_uid, "website:web-1");
        assert_eq!(row.bot_request_id, 1);
        assert_eq!(row.discord_user_id, 777);
        assert_eq!(row.rank, "Phantom");
        assert_eq!(row.subrank, "III");
        assert_eq!(row.hero.as_deref(), Some("Ivy"));
        assert_eq!(row.games_played.as_deref(), Some("120 games"));
        assert_eq!(row.hours_played.as_deref(), Some("300h"));
        assert_eq!(row.availability.as_deref(), Some("abends"));
        assert_eq!(
            row.current_problems.as_deref(),
            Some("Laning und Map Movement")
        );
        assert_eq!(row.preferred_coach_id.as_deref(), Some("coach-web-1"));
        assert_eq!(row.status, "pending");

        let insights = json!({
            "lane": "mid",
            "focus": ["positioning", "tempo"],
            "score": 7
        });
        sqlx::query!(
            r#"
            UPDATE coaching.requests
               SET ai_insights_json = $1::text::jsonb
             WHERE bot_request_id = $2
            "#,
            insights.to_string(),
            row.bot_request_id,
        )
        .execute(db.pool())
        .await
        .expect("write jsonb insights");
        let json_row = sqlx::query!(
            r#"
            SELECT ai_insights_json AS "ai_insights_json!: serde_json::Value"
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
            row.bot_request_id,
        )
        .fetch_one(db.pool())
        .await
        .expect("read jsonb insights");
        assert_eq!(json_row.ai_insights_json, insights);
    }

    #[tokio::test]
    async fn request_created_duplikat_nutzt_bestehende_id_und_already_posted() {
        let (db, _port, coaching) = test_coaching().await;
        let mut item = notification("web-dupe", 800);
        let inserted = coaching
            .upsert_request_created_notification(&item)
            .await
            .expect("insert");
        let message_id = 55_i64;
        sqlx::query!(
            r#"
            UPDATE coaching.requests
               SET message_id = $1
             WHERE bot_request_id = $2
            "#,
            message_id,
            i32::try_from(inserted.local_request_id).expect("request id fits i32"),
        )
        .execute(db.pool())
        .await
        .expect("mark posted");

        item.discord_username = "UpdatedName".to_string();
        let updated = coaching
            .upsert_request_created_notification(&item)
            .await
            .expect("update");
        assert_eq!(updated.local_request_id, inserted.local_request_id);
        assert!(updated.already_posted);

        let row = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "count!",
                   MAX(discord_username) AS "discord_username?"
              FROM coaching.requests
             WHERE website_request_id = 'web-dupe'
            "#
        )
        .fetch_one(db.pool())
        .await
        .expect("dupe row count");
        assert_eq!(row.count, 1);
        assert_eq!(row.discord_username.as_deref(), Some("UpdatedName"));
    }

    #[tokio::test]
    async fn request_created_vergibt_bot_id_fuer_website_union_zeile() {
        let (db, _port, coaching) = test_coaching().await;
        sqlx::query!(
            r#"
            INSERT INTO coaching.requests(
                request_uid, website_request_id, discord_user_id, discord_username,
                rank, subrank, status, created_at, updated_at
            )
            VALUES ('website-union:seed', 'web-union', 801, 'WebsiteOnly',
                    'Phantom', 'III', 'pending', now(), now())
            "#
        )
        .execute(db.pool())
        .await
        .expect("seed website row");

        let item = notification("web-union", 801);
        let upsert = coaching
            .upsert_request_created_notification(&item)
            .await
            .expect("upsert website union row");
        assert_eq!(upsert.local_request_id, 1);
        assert!(!upsert.already_posted);

        let row = sqlx::query!(
            r#"
            SELECT COUNT(*) AS "count!",
                   MIN(bot_request_id) AS "bot_request_id?",
                   MAX(discord_username) AS "discord_username?"
              FROM coaching.requests
             WHERE website_request_id = 'web-union'
            "#
        )
        .fetch_one(db.pool())
        .await
        .expect("website union row");
        assert_eq!(row.count, 1);
        assert_eq!(row.bot_request_id, Some(1));
        assert_eq!(row.discord_username.as_deref(), Some("Player801"));

        let duplicate_bot_id = sqlx::query_scalar!(
            r#"
            SELECT COUNT(*) AS "count!"
              FROM coaching.requests
             WHERE bot_request_id = $1
            "#,
            i32::try_from(upsert.local_request_id).expect("request id fits i32"),
        )
        .fetch_one(db.pool())
        .await
        .expect("bot id count");
        assert_eq!(duplicate_bot_id, 1);
    }

    #[tokio::test]
    async fn ensure_panel_speichert_message_id_in_kv_store() {
        let (db, _port, coaching) = test_coaching().await;

        coaching.ensure_panel().await;

        let value = dl_central_db::kv::get(db.pool(), PANEL_KV_NS, PANEL_KV_KEY)
            .await
            .expect("kv get");
        assert_eq!(value.as_deref(), Some("42"));
    }

    #[tokio::test]
    async fn voice_abschluss_schliesst_request_post_und_website_status() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((900, vec![COACHING_ACTIVE_ROLE_ID]));
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-complete', 1, 'web-complete', 900,
                'Player900', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                'abends', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8800, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, voice_started_at, created_at
            )
            VALUES ('sess-complete', 1, '12345', 900, 'Player900', 500,
                    'active', $1, $1)
            "#,
        )
        .bind(now - chrono::Duration::minutes(15))
        .execute(db.pool())
        .await
        .expect("session insert");

        coaching
            .process_survey_session(SurveySession {
                id: "sess-complete".to_string(),
                coach_id: Some(12345),
                user_id: 900,
                voice_started_at: Some(now.timestamp() - 900),
                voice_last_seen_at: Some(now.timestamp() - 660),
                request_id: 1,
                completion_allowed: true,
            })
            .await;

        let request_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 1",
        )
        .fetch_one(db.pool())
        .await
        .expect("request status");
        assert_eq!(request_status, "completed");

        let edits = port
            .request_edits
            .lock()
            .expect("request_edits lock")
            .clone();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].channel_id, REQUEST_CHANNEL_ID);
        assert_eq!(edits[0].message_id, 8800);
        let body = &edits[0].body;
        assert!(container_text(body).contains("## ✅ Coaching abgeschlossen"));
        assert_eq!(container_accent(body), COACHING_ACCENT_DONE);
        assert!(
            container_buttons(body).is_empty(),
            "Endzustand ohne Buttons"
        );

        let payload = {
            let mut found = None;
            for _ in 0..20 {
                found = website
                    .payloads
                    .lock()
                    .expect("website payloads lock")
                    .first()
                    .cloned();
                if found.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            found.expect("website payload")
        };
        assert_eq!(payload["website_request_id"], "web-complete");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["session_status"], "completed");
    }

    /// Der Voice-Listener sucht die Sessions eines Mitglieds ueber dessen
    /// Discord-ID. Ohne Aufloesung der Website-Coach-ID findet ein Coach seine
    /// eigene Session nie — die automatische Erkennung des Session-Endes
    /// greift dann bei keiner Website-Session.
    #[tokio::test]
    async fn voice_listener_findet_session_ueber_website_coach_id() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            Arc::new(MockCoachingPort::default()),
            None,
            1,
            None,
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.coaches(id, discord_user_id, display_name, created_at, updated_at)
            VALUES ('zp0rljxYzdGkIv_U', 777, 'Gara', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("coach insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-voice-web', 5, 'zp0rljxYzdGkIv_U', 900, 'Player900', 500,
                    'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let sessions = coaching.load_survey_sessions(Some(777)).await;
        assert_eq!(sessions.len(), 1, "Coach muss seine Session finden");
        assert_eq!(
            sessions[0].coach_id,
            Some(777),
            "coach_id muss auf die Discord-ID aufgeloest sein"
        );

        // Der Coachee findet dieselbe Session ueber seine eigene ID.
        assert_eq!(coaching.load_survey_sessions(Some(900)).await.len(), 1);
        // Unbeteiligte nicht.
        assert!(coaching.load_survey_sessions(Some(4242)).await.is_empty());
    }

    #[tokio::test]
    /// Regression: Sessions aus dem Website-Flow tragen in `coach_id` die
    /// Website-Coach-ID ("krL5LJlcUuB7-mPe"), nicht die Discord-ID. Wer die
    /// Spalte als u64 parst, findet den Coach nie — Auto-Abschluss und Button
    /// liefen dadurch beide ins Leere.
    async fn complete_button_loest_website_coach_id_auf() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((12345, vec![COACH_ROLE_ID]));
        let coaching = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, discord_user_id, discord_username,
                rank, subrank, hero, games_played, hours_played, availability,
                current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES ('website:web-coach-id', 2, 900, 'Player900', 'Phantom', 'III',
                    'Ivy', '120 games', '300h', '2026-07-25T12:30', 'Midgame',
                    '', 'matched', $1, $1, 8802, $2)
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.coaches(id, discord_user_id, display_name, created_at, updated_at)
            VALUES ('krL5LJlcUuB7-mPe', 12345, 'Coach Web', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("coach insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-web-coach', 2, 'krL5LJlcUuB7-mPe', 900, 'Player900', 500,
                    'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let reply = CoachingHandler { coaching }
            .handle(BridgeInteraction {
                custom_id: "coaching_complete_2".to_string(),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("✅ Coaching als abgeschlossen markiert."),
            "der zugewiesene Coach muss ueber die Website-ID gefunden werden"
        );
        // Der Abschluss laeuft in einem tokio::spawn weiter, damit der Button
        // innerhalb der 3-Sekunden-Frist von Discord ackt.
        let mut session_status = String::new();
        for _ in 0..40 {
            session_status = sqlx::query_scalar::<_, String>(
                "SELECT COALESCE(status, '') FROM coaching.sessions WHERE id = 'sess-web-coach'",
            )
            .fetch_one(db.pool())
            .await
            .expect("session status");
            if session_status == "completed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(session_status, "completed");
    }

    #[tokio::test]
    async fn complete_button_schliesst_aktive_session() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((12345, vec![COACH_ROLE_ID]));
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-manual-complete', 1, 'web-manual-complete', 900,
                'Player900', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                '2026-07-17T21:52', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8801, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-manual-complete', 1, '12345', 900, 'Player900', 500,
                    'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let reply = CoachingHandler { coaching }
            .handle(BridgeInteraction {
                custom_id: "coaching_complete_1".to_string(),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("✅ Coaching als abgeschlossen markiert.")
        );
        for _ in 0..20 {
            if !port
                .request_edits
                .lock()
                .expect("request_edits lock")
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let request_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 1",
        )
        .fetch_one(db.pool())
        .await
        .expect("request status");
        assert_eq!(request_status, "completed");
        let session_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.sessions WHERE id = 'sess-manual-complete'",
        )
        .fetch_one(db.pool())
        .await
        .expect("session status");
        assert_eq!(session_status, "completed");

        let edits = port
            .request_edits
            .lock()
            .expect("request_edits lock")
            .clone();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].message_id, 8801);
        let body = &edits[0].body;
        assert!(container_text(body).contains("## ✅ Coaching abgeschlossen"));
        assert_eq!(container_accent(body), COACHING_ACCENT_DONE);
        assert!(
            container_buttons(body).is_empty(),
            "Endzustand ohne Buttons"
        );

        let payload = {
            let mut found = None;
            for _ in 0..20 {
                found = website
                    .payloads
                    .lock()
                    .expect("website payloads lock")
                    .first()
                    .cloned();
                if found.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            found.expect("website payload")
        };
        assert_eq!(payload["website_request_id"], "web-manual-complete");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["session_status"], "completed");
    }

    #[tokio::test]
    async fn complete_button_synct_bereits_abgeschlossene_session_ins_embed() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((12345, vec![COACH_ROLE_ID]));
        let coaching = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-already-complete', 1, 'web-already-complete', 900,
                'Player900', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                '2026-07-17T21:52', 'Laning', '**Analyse:** Tempo', 'completed', $1, $1,
                8802, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, completed_at, created_at
            )
            VALUES ('sess-already-complete', 1, '12345', 900, 'Player900', 500,
                    'completed', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let reply = CoachingHandler { coaching }
            .handle(BridgeInteraction {
                custom_id: "coaching_complete_1".to_string(),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;

        assert_eq!(
            reply.content.as_deref(),
            Some("ℹ️ Dieses Coaching wurde bereits abgeschlossen.")
        );
        for _ in 0..20 {
            if !port
                .request_edits
                .lock()
                .expect("request_edits lock")
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        let edits = port
            .request_edits
            .lock()
            .expect("request_edits lock")
            .clone();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].message_id, 8802);
        let body = &edits[0].body;
        assert!(container_text(body).contains("## ✅ Coaching abgeschlossen"));
        assert_eq!(container_accent(body), COACHING_ACCENT_DONE);
        assert!(
            container_buttons(body).is_empty(),
            "Endzustand ohne Buttons"
        );
    }

    #[tokio::test]
    async fn scan_schliesst_offene_anfrage_wenn_session_schon_fertig_ist() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-stale-open', 4, 'web-stale-open', 900,
                'Player900', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                'abends', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8804, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, completed_at, created_at
            )
            VALUES ('sess-stale-open', 4, 'web-stale-open', '12345', 900, 'Player900',
                    500, 'completed', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        coaching.scan_survey_sessions().await;

        let request_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 4",
        )
        .fetch_one(db.pool())
        .await
        .expect("request status");
        assert_eq!(request_status, "completed");

        let edits = port
            .request_edits
            .lock()
            .expect("request_edits lock")
            .clone();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].message_id, 8804);
        let body = &edits[0].body;
        assert!(container_text(body).contains("## ✅ Coaching abgeschlossen"));
        assert_eq!(container_accent(body), COACHING_ACCENT_DONE);
        assert!(
            container_buttons(body).is_empty(),
            "Endzustand ohne Buttons"
        );

        let payload = {
            let mut found = None;
            for _ in 0..20 {
                found = website
                    .payloads
                    .lock()
                    .expect("website payloads lock")
                    .first()
                    .cloned();
                if found.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            found.expect("website payload")
        };
        assert_eq!(payload["website_request_id"], "web-stale-open");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["session_status"], "completed");
    }

    #[tokio::test]
    async fn reconcile_entfernt_die_rolle_und_meldet_status_ohne_aufloesbaren_coach() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        // Nutzer traegt die Aktiv-Rolle noch, wie waehrend einer laufenden
        // Session — der Reconcile-Pfad muss sie wirklich abnehmen, nicht nur
        // role_removed_at setzen (sonst sieht expire_roles den Nutzer nie
        // wieder, Filter role_removed_at IS NULL).
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((901, vec![COACHING_ACTIVE_ROLE_ID]));
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-stale-open-2', 5, 'web-stale-open-2', 901,
                'Player901', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                'abends', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8805, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        // coach_id bleibt NULL: der Coach ist nicht aufloesbar (z. B. Session
        // ausserhalb des Claim-Buttons beendet) — genau der Fall, in dem
        // mirror_to_website vorher session_status stillschweigend verschluckt
        // hat, weil es an coach_discord_id gekoppelt war.
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, completed_at, created_at
            )
            VALUES ('sess-stale-open-2', 5, 'web-stale-open-2', NULL, 901, 'Player901',
                    500, 'completed', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        coaching.scan_survey_sessions().await;

        let request_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 5",
        )
        .fetch_one(db.pool())
        .await
        .expect("request status");
        assert_eq!(request_status, "completed");

        let removed = port
            .removed_roles
            .lock()
            .expect("removed_roles lock")
            .clone();
        assert!(
            removed
                .iter()
                .any(|(guild_id, user_id, role_id, _reason)| *guild_id == 1
                    && *user_id == 901
                    && *role_id == COACHING_ACTIVE_ROLE_ID),
            "Aktiv-Rolle wurde nicht entfernt: {removed:?}"
        );

        let payload = {
            let mut found = None;
            for _ in 0..20 {
                found = website
                    .payloads
                    .lock()
                    .expect("website payloads lock")
                    .first()
                    .cloned();
                if found.is_some() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
            found.expect("website payload")
        };
        assert_eq!(payload["website_request_id"], "web-stale-open-2");
        assert_eq!(payload["status"], "completed");
        assert_eq!(payload["session_status"], "completed");
        assert!(
            payload.get("coach_discord_id").is_none(),
            "kein aufloesbarer Coach, darf nicht erfunden werden: {payload:?}"
        );
    }

    #[tokio::test]
    async fn reconcile_entfernt_die_rolle_nicht_bei_weiterer_offener_anfrage() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        // Nutzer 902 hat zwei Anfragen: die alte (6) ist fertig und haengt in
        // der Tabelle, die neue (7) laeuft noch. Die globale Aktiv-Rolle darf
        // nicht weg, solange Anfrage 7 offen ist — sonst reisst der
        // Reconcile-Tick der alten Anfrage die Rolle mitten aus der neuen
        // Session.
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((902, vec![COACHING_ACTIVE_ROLE_ID]));
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        for (bot_request_id, website_request_id, status, message_id) in [
            (6i32, "web-stale-old", "matched", 8806i64),
            (7i32, "web-stale-new", "matched", 8807i64),
        ] {
            sqlx::query(
                r#"
                INSERT INTO coaching.requests(
                    request_uid, bot_request_id, website_request_id, discord_user_id,
                    discord_username, rank, subrank, hero, games_played, hours_played,
                    availability, current_problems, ai_summary, status, created_at, updated_at,
                    message_id, channel_id
                )
                VALUES (
                    $1, $2, $3, 902,
                    'Player902', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                    'abends', 'Laning', '**Analyse:** Tempo', $4, $5, $5,
                    $6, $7
                )
                "#,
            )
            .bind(format!("website:{website_request_id}"))
            .bind(bot_request_id)
            .bind(website_request_id)
            .bind(status)
            .bind(now)
            .bind(message_id)
            .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
            .execute(db.pool())
            .await
            .expect("request insert");
        }
        // Nur die alte Anfrage (6) hat eine abgeschlossene Session, die neue
        // (7) laeuft ohne Session-Zeile weiter (z. B. noch nicht gematcht).
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, completed_at, created_at
            )
            VALUES ('sess-stale-old', 6, 'web-stale-old', NULL, 902, 'Player902',
                    500, 'completed', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        coaching.scan_survey_sessions().await;

        let old_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 6",
        )
        .fetch_one(db.pool())
        .await
        .expect("old request status");
        assert_eq!(
            old_status, "completed",
            "die alte Anfrage schliesst trotzdem ab"
        );

        let removed = port
            .removed_roles
            .lock()
            .expect("removed_roles lock")
            .clone();
        assert!(
            removed
                .iter()
                .all(|(_, user_id, role_id, _)| !(*user_id == 902
                    && *role_id == COACHING_ACTIVE_ROLE_ID)),
            "Rolle haette wegen Anfrage 7 nicht entfernt werden duerfen: {removed:?}"
        );
    }

    #[tokio::test]
    async fn reconcile_findet_offene_session_ohne_bot_request_id() {
        // bot_request_id ist in coaching.requests UND coaching.sessions
        // nullable (websiteseitige Sessions werden vor dem Matching nur ueber
        // website_request_id verknuepft). Ein Vergleich mit != statt IS
        // DISTINCT FROM liefert fuer diese Zeile SQL-NULL statt TRUE und
        // faellt aus dem EXISTS heraus — der Guard saehe die offene Session
        // nie und die Rolle wuerde faelschlich entfernt.
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((903, vec![COACHING_ACTIVE_ROLE_ID]));
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-stale-old-2', 8, 'web-stale-old-2', 903,
                'Player903', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                'abends', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8808, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, completed_at, created_at
            )
            VALUES ('sess-stale-old-2', 8, 'web-stale-old-2', NULL, 903, 'Player903',
                    500, 'completed', $1, $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("old session insert");
        // Zweite, aktive Session desselben Nutzers ohne bot_request_id — noch
        // rein websiteseitig, noch nicht mit einer Bot-Anfrage verknuepft.
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, created_at
            )
            VALUES ('sess-website-only', NULL, NULL, NULL, 903, 'Player903',
                    NULL, 'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("website-only session insert");

        coaching.scan_survey_sessions().await;

        let old_status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = 8",
        )
        .fetch_one(db.pool())
        .await
        .expect("old request status");
        assert_eq!(
            old_status, "completed",
            "die alte Anfrage schliesst trotzdem ab"
        );

        let removed = port
            .removed_roles
            .lock()
            .expect("removed_roles lock")
            .clone();
        assert!(
            removed
                .iter()
                .all(|(_, user_id, role_id, _)| !(*user_id == 903 && *role_id == COACHING_ACTIVE_ROLE_ID)),
            "Rolle haette wegen der aktiven website-only Session nicht entfernt werden duerfen: {removed:?}"
        );

        let role_removed_at = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT role_removed_at FROM coaching.requests WHERE bot_request_id = 8",
        )
        .fetch_one(db.pool())
        .await
        .expect("role_removed_at");
        assert!(
            role_removed_at.is_none(),
            "role_removed_at darf nicht gesetzt sein, die Rolle haengt noch am Nutzer"
        );
    }

    #[tokio::test]
    async fn complete_session_keeps_role_while_second_request_is_open() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((904, vec![COACHING_ACTIVE_ROLE_ID]));
        let coaching = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        let now = chrono::Utc::now();

        for (bot_request_id, website_request_id, message_id) in [
            (9i32, "web-complete-1", 8809i64),
            (10i32, "web-complete-2", 8810i64),
        ] {
            sqlx::query(
                r#"
                INSERT INTO coaching.requests(
                    request_uid, bot_request_id, website_request_id, discord_user_id,
                    discord_username, rank, subrank, hero, games_played, hours_played,
                    availability, current_problems, ai_summary, status, created_at, updated_at,
                    message_id, channel_id
                )
                VALUES (
                    $1, $2, $3, 904,
                    'Player904', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                    'abends', 'Laning', '**Analyse:** Tempo', 'matched', $4, $4,
                    $5, $6
                )
                "#,
            )
            .bind(format!("website:{website_request_id}"))
            .bind(bot_request_id)
            .bind(website_request_id)
            .bind(now)
            .bind(message_id)
            .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
            .execute(db.pool())
            .await
            .expect("request insert");
        }
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, website_request_id, coach_id, discord_user_id,
                discord_username, discord_channel_id, status, created_at
            )
            VALUES ('sess-complete-1', 9, 'web-complete-1', '12345', 904, 'Player904',
                    500, 'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let session = SurveySession {
            id: "sess-complete-1".to_string(),
            coach_id: Some(12345),
            user_id: 904,
            voice_started_at: Some(now.timestamp() - 600),
            voice_last_seen_at: None,
            request_id: 9,
            completion_allowed: true,
        };
        let completed = coaching
            .complete_session(session, 12345)
            .await
            .expect("complete_session should not fail");
        assert!(completed, "complete_session sollte greifen");

        let removed = port
            .removed_roles
            .lock()
            .expect("removed_roles lock")
            .clone();
        assert!(
            removed
                .iter()
                .all(|(_, user_id, role_id, _)| *user_id != 904
                    || *role_id != COACHING_ACTIVE_ROLE_ID),
            "{removed:?}"
        );

        let role_removed_at = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
            "SELECT role_removed_at FROM coaching.requests WHERE bot_request_id = 9",
        )
        .fetch_one(db.pool())
        .await
        .expect("role_removed_at");
        assert!(role_removed_at.is_none());
    }

    #[tokio::test]
    async fn complete_button_ackt_bevor_abschlussarbeit_haengt() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((12345, vec![COACH_ROLE_ID]));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        port.display_name_barrier
            .lock()
            .expect("display_name_barrier lock")
            .replace(barrier.clone());
        let coaching = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        let now = chrono::Utc::now();

        sqlx::query(
            r#"
            INSERT INTO coaching.requests(
                request_uid, bot_request_id, website_request_id, discord_user_id,
                discord_username, rank, subrank, hero, games_played, hours_played,
                availability, current_problems, ai_summary, status, created_at, updated_at,
                message_id, channel_id
            )
            VALUES (
                'website:web-slow-complete', 1, 'web-slow-complete', 900,
                'Player900', 'Phantom', 'III', 'Ivy', '120 games', '300h',
                '2026-07-17T21:52', 'Laning', '**Analyse:** Tempo', 'matched', $1, $1,
                8803, $2
            )
            "#,
        )
        .bind(now)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .execute(db.pool())
        .await
        .expect("request insert");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-slow-complete', 1, '12345', 900, 'Player900', 500,
                    'active', $1)
            "#,
        )
        .bind(now)
        .execute(db.pool())
        .await
        .expect("session insert");

        let handler = CoachingHandler { coaching };
        let completion_gate = barrier.wait();
        tokio::pin!(completion_gate);
        let reply = tokio::select! {
            biased;
            reply = handler.handle(BridgeInteraction {
                custom_id: "coaching_complete_1".to_string(),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            }) => reply,
            _ = &mut completion_gate => {
                panic!("button ack should not wait for completion work");
            }
        };

        assert_eq!(
            reply.content.as_deref(),
            Some("✅ Coaching als abgeschlossen markiert.")
        );
        completion_gate.await;
        port.display_name_barrier
            .lock()
            .expect("display_name_barrier lock")
            .take();
        port.request_edit_notify.notified().await;
        assert!(
            !port
                .request_edits
                .lock()
                .expect("request_edits lock")
                .is_empty(),
            "request edit was not synced"
        );
    }

    fn last_request_edit(port: &MockCoachingPort) -> Map<String, Value> {
        port.request_edits
            .lock()
            .expect("request_edits lock")
            .last()
            .expect("request edit")
            .body
            .clone()
    }

    async fn opt_out_count(db: &TestDb, request_id: i32) -> i64 {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM coaching.request_opt_outs WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("opt-out count")
    }

    #[tokio::test]
    async fn keine_zeit_bleibt_auf_der_karte_und_blockiert_den_claim_nicht() {
        let (db, port, coaching) = test_coaching().await;
        let data = notification("notime-1", 100);
        let upsert = coaching
            .upsert_request_created_notification(&data)
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = $1,
                   channel_id = $2,
                   updated_at = now()
             WHERE bot_request_id = $3
            "#,
        )
        .bind(8804_i64)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("mark request analyzed");
        let other_coach = 222_u64;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((other_coach, vec![COACH_ROLE_ID]));
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        let added = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            added.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            )
        );
        assert_eq!(opt_out_count(&db, request_id).await, 1);
        let body = last_request_edit(&port);
        let text = container_text(&body);
        assert!(text.contains("⏸️ **Keine Zeit** <@12345>"), "{text}");
        assert!(text.contains("🟢 offen für alle Coaches"), "{text}");
        let serialized = serde_json::to_string(&body).expect("edit serialisiert");
        assert!(serialized.contains(&format!("coach_notime_{request_id}")));
        assert!(serialized.contains("Auf der Website öffnen"));

        let second = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: other_coach,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            second.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            )
        );
        let text = container_text(&last_request_edit(&port));
        assert!(text.contains("<@12345>"), "{text}");
        assert!(text.contains("<@222>"), "{text}");

        let removed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: other_coach,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            removed.content.as_deref(),
            Some("Du stehst nicht mehr als keine Zeit auf der Anfrage.")
        );
        assert_eq!(opt_out_count(&db, request_id).await, 1);
        let text = container_text(&last_request_edit(&port));
        assert!(text.contains("<@12345>"), "{text}");
        assert!(!text.contains("<@222>"), "{text}");

        let stranger = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 999,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            stranger.content.as_deref(),
            Some("❌ Nur Coaches können eine Anfrage abgeben.")
        );
        assert_eq!(opt_out_count(&db, request_id).await, 1);

        let claimed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            claimed
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("✅ Session mit "),
            "{:?}",
            claimed.content
        );
        let status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("status");
        assert_eq!(status, "matched");

        let closed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            closed.content.as_deref(),
            Some("ℹ️ Diese Anfrage ist nicht mehr offen.")
        );
        assert_eq!(opt_out_count(&db, request_id).await, 1);
    }

    #[tokio::test]
    async fn keine_zeit_des_reservierten_coaches_gibt_die_anfrage_frei() {
        let (db, port, coaching) = test_coaching().await;
        let data = notification("notime-reserved", 101);
        let upsert = coaching
            .upsert_request_created_notification(&data)
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        let reserved_until = chrono::Utc::now() + chrono::Duration::hours(2);
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = $1,
                   channel_id = $2,
                   assigned_coach_id = '12345',
                   reserved_until = $3,
                   updated_at = now()
             WHERE bot_request_id = $4
            "#,
        )
        .bind(8805_i64)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(reserved_until)
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("reserve request");
        let other_coach = 222_u64;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((other_coach, vec![COACH_ROLE_ID]));
        let handler = CoachingHandler { coaching };

        let other = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: other_coach,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            other.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            )
        );
        let text = container_text(&last_request_edit(&port));
        assert!(text.contains("🎯 reserviert"), "{text}");
        assert!(text.contains("**Reserviert für** <@12345>"), "{text}");
        assert!(text.contains("<@222>"), "{text}");
        let still_assigned = sqlx::query_scalar::<_, Option<String>>(
            "SELECT assigned_coach_id FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("assigned coach");
        assert_eq!(still_assigned.as_deref(), Some("12345"));

        let released = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 12345,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            released.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Die Reservierung ist aufgehoben, andere Coaches können übernehmen."
            )
        );
        let text = container_text(&last_request_edit(&port));
        assert!(text.contains("🟢 offen für alle Coaches"), "{text}");
        assert!(text.contains("<@12345>"), "{text}");
        assert!(text.contains("<@222>"), "{text}");
        assert!(!text.contains("Reserviert für"), "{text}");
        let assigned = sqlx::query_scalar::<_, Option<String>>(
            "SELECT assigned_coach_id FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("assigned coach");
        assert_eq!(assigned, None);
        let status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("status");
        assert_eq!(status, "analyzed");
    }

    #[tokio::test]
    async fn opt_out_verschwindet_mit_der_anfrage_und_klebt_nicht_an_der_naechsten_id() {
        let (db, _port, coaching) = test_coaching().await;
        let first = coaching
            .upsert_request_created_notification(&notification("reuse-1", 100))
            .await
            .expect("first request");
        let first_id = i32::try_from(first.local_request_id).expect("request id fits i32");
        sqlx::query(
            "INSERT INTO coaching.request_opt_outs(bot_request_id, coach_discord_id, created_at)
             VALUES ($1, 12345, now())",
        )
        .bind(first_id)
        .execute(db.pool())
        .await
        .expect("opt-out");
        sqlx::query("DELETE FROM coaching.requests WHERE bot_request_id = $1")
            .bind(first_id)
            .execute(db.pool())
            .await
            .expect("delete request");
        assert_eq!(opt_out_count(&db, first_id).await, 0);

        let second = coaching
            .upsert_request_created_notification(&notification("reuse-2", 101))
            .await
            .expect("second request");
        let second_id = i32::try_from(second.local_request_id).expect("request id fits i32");
        assert_eq!(second_id, first_id);
        assert_eq!(opt_out_count(&db, second_id).await, 0);
    }

    #[tokio::test]
    async fn offene_karte_ueberschreibt_den_claim_nicht() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("lock-1", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = $1,
                   channel_id = $2,
                   updated_at = now()
             WHERE bot_request_id = $3
            "#,
        )
        .bind(8810_i64)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("mark request analyzed");
        port.block_next_edit
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let arrived = port.edit_arrived.notified();
        tokio::pin!(arrived);
        let opt_out = CoachingHandler {
            coaching: coaching.clone(),
        };
        let claim = CoachingHandler { coaching };
        let opt_out_task = tokio::spawn(async move {
            opt_out
                .handle(BridgeInteraction {
                    custom_id: format!("coach_notime_{request_id}"),
                    user_id: 12345,
                    guild_id: 1,
                    channel_id: 500,
                    ..BridgeInteraction::default()
                })
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), arrived)
            .await
            .expect("open card edit reached");
        let claim_task = tokio::spawn(async move {
            claim
                .handle(BridgeInteraction {
                    custom_id: format!("coach_claim_{request_id}"),
                    user_id: 12345,
                    guild_id: 1,
                    channel_id: 500,
                    ..BridgeInteraction::default()
                })
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            port.request_edits
                .lock()
                .expect("request_edits lock")
                .is_empty(),
            "claim edited while the open card edit was still in progress"
        );
        port.edit_release.notify_one();
        let opt_out_reply = opt_out_task.await.expect("opt-out task");
        let claim_reply = claim_task.await.expect("claim task");
        assert_eq!(
            opt_out_reply.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            )
        );
        assert!(
            claim_reply
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("✅ Session mit "),
            "{claim_reply:?}"
        );
        let edits = port.request_edits.lock().expect("request_edits lock");
        assert_eq!(edits.len(), 2);
        let last = container_text(&edits[1].body);
        assert!(last.contains("geclaimt"), "{last}");
        assert!(!last.contains("Keine Zeit"), "{last}");
    }

    #[tokio::test]
    async fn parallele_claims_lassen_nur_einen_coach_gewinnen() {
        let (db, port, coaching) = test_coaching().await;
        let data = notification("race-1", 100);
        let upsert = coaching
            .upsert_request_created_notification(&data)
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = $1,
                   channel_id = $2,
                   updated_at = now()
             WHERE bot_request_id = $3
            "#,
        )
        .bind(77_i64)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("mark request analyzed");
        for coach_id in [200, 201] {
            port.role_ids
                .lock()
                .expect("role_ids lock")
                .push((coach_id, vec![COACH_ROLE_ID]));
        }
        port.display_name_barrier
            .lock()
            .expect("display_name_barrier lock")
            .replace(Arc::new(tokio::sync::Barrier::new(2)));

        let handler_a = CoachingHandler {
            coaching: coaching.clone(),
        };
        let handler_b = CoachingHandler { coaching };

        let (reply_a, reply_b) = tokio::join!(
            handler_a.handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            }),
            handler_b.handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 201,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
        );

        let contents = [
            reply_a.content.as_deref().unwrap_or_default(),
            reply_b.content.as_deref().unwrap_or_default(),
        ];
        assert_eq!(
            contents
                .iter()
                .filter(|content| content.starts_with("✅ Session mit "))
                .count(),
            1
        );
        assert_eq!(
            contents
                .iter()
                .filter(|content| {
                    **content == "❌ Diese Anfrage wurde bereits von einem Coach geclaimt."
                })
                .count(),
            1
        );

        let session_count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM coaching.sessions WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("session count");
        assert_eq!(session_count, 1);
        let status = sqlx::query_scalar::<_, String>(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("request status");
        assert_eq!(status, "matched");
    }

    #[tokio::test]
    async fn laufendes_coaching_alter_karte_laesst_sich_freigeben() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-release", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = $1,
                   channel_id = $2,
                   updated_at = now()
             WHERE bot_request_id = $3
            "#,
        )
        .bind(88_i64)
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("mark request analyzed");
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((200, vec![COACH_ROLE_ID]));
        let handler = CoachingHandler { coaching };
        let click = |custom_id: String, user_id: u64| BridgeInteraction {
            custom_id,
            user_id,
            guild_id: 1,
            channel_id: 500,
            ..BridgeInteraction::default()
        };
        handler
            .handle(click(format!("coach_claim_{request_id}"), 200))
            .await;

        let denied = handler
            .handle(click(format!("coach_release_{request_id}_100"), 201))
            .await;
        assert_eq!(
            denied.content.as_deref(),
            Some("❌ Nur der reservierte Coach oder ein Admin kann freigeben.")
        );

        let released = handler
            .handle(click(format!("coach_release_{request_id}_100"), 200))
            .await;
        assert!(
            released
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("✅ Coaching freigegeben"),
            "{released:?}"
        );
        let (status, assigned): (String, Option<String>) = sqlx::query_as(
            "SELECT COALESCE(status, ''), assigned_coach_id::text FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("request row");
        assert_eq!(status, "analyzed");
        assert_eq!(assigned, None);
        let session_status: String =
            sqlx::query_scalar("SELECT status FROM coaching.sessions WHERE bot_request_id = $1")
                .bind(request_id)
                .fetch_one(db.pool())
                .await
                .expect("session row");
        assert_eq!(session_status, "aborted");
    }

    #[tokio::test]
    async fn laufende_alte_karte_wird_nach_neustart_einmal_neu_gezeichnet() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-redraw", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'analyzed', message_id = 88 WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("mark request analyzed");
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((200, vec![COACH_ROLE_ID]));
        let handler = CoachingHandler { coaching };
        handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        port.request_edits
            .lock()
            .expect("request_edits lock")
            .clear();

        let restarted = CoachingRequests::new(db.pool().clone(), port.clone(), None, 1, None);
        restarted.run_deadline_tick().await;
        restarted.run_deadline_tick().await;

        let edits = port.request_edits.lock().expect("request_edits lock");
        assert_eq!(edits.len(), 1, "{edits:?}");
        assert_eq!(edits[0].message_id, 88);
        let body = serde_json::to_string(&edits[0].body).expect("body json");
        assert!(
            body.contains(&format!("coach_release_{request_id}_100")),
            "{body}"
        );
        assert!(body.contains("geclaimt von <@200>"), "{body}");
    }

    async fn closed_pool_coaching() -> (Arc<MockCoachingPort>, CoachingHandler) {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://127.0.0.1:1/none")
            .expect("lazy pool");
        pool.close().await;
        let port = Arc::new(MockCoachingPort::default());
        let coaching = CoachingRequests::new(pool, port.clone(), None, 1, None);
        (port, CoachingHandler { coaching })
    }

    async fn install_write_failure_trigger(pool: &PgPool, table: &str, event: &str) {
        sqlx::query(
            r#"
            CREATE OR REPLACE FUNCTION coaching.test_fail_write()
            RETURNS trigger AS $$
            BEGIN
                RAISE EXCEPTION 'simulated write failure';
            END;
            $$ LANGUAGE plpgsql
            "#,
        )
        .execute(pool)
        .await
        .expect("create trigger function");
        let trigger_name = format!(
            "test_fail_{}_{}",
            table.replace('.', "_"),
            event.to_lowercase()
        );
        sqlx::query(&format!(
            "CREATE TRIGGER {trigger_name} BEFORE {event} ON {table} FOR EACH ROW EXECUTE FUNCTION coaching.test_fail_write()"
        ))
        .execute(pool)
        .await
        .expect("create trigger");
    }

    #[tokio::test]
    async fn failing_store_reads_never_claim_empty_or_not_found() {
        let (port, handler) = closed_pool_coaching().await;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((200, vec![COACH_ROLE_ID]));

        let status_reply = handler
            .handle(BridgeInteraction {
                command: "coaching-status".to_string(),
                user_id: 100,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            status_reply.content.as_deref(),
            Some(
                "❌ Dein Coaching-Status konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal."
            )
        );

        let notime_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_notime_1".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            notime_reply.content.as_deref(),
            Some("❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.")
        );

        let claim_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_claim_1".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            claim_reply.content.as_deref(),
            Some("❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.")
        );

        let release_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_release_1_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            release_reply.content.as_deref(),
            Some("❌ Anfrage konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal.")
        );

        let complete_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coaching_complete_1".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            complete_reply.content.as_deref(),
            Some("❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.")
        );

        let cancel_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-1_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            cancel_reply.content.as_deref(),
            Some("❌ Session konnte nicht geladen werden. Bitte gleich nochmal versuchen.")
        );

        let handoff_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_handoff_claim_1".to_string(),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            handoff_reply.content.as_deref(),
            Some(
                "❌ Die Weitergabe konnte gerade nicht geladen werden. Bitte versuch es gleich nochmal."
            )
        );

        handler.coaching.ensure_panel().await;
        assert!(
            port.panel_posts
                .lock()
                .expect("panel_posts lock")
                .is_empty(),
            "ensure_panel must not post a duplicate panel when kv::get fails"
        );
    }

    #[tokio::test]
    async fn coach_role_lookup_failure_reports_uncheckable_role() {
        let (port, handler) = closed_pool_coaching().await;
        port.role_errors
            .lock()
            .expect("role_errors lock")
            .insert(200);

        let notime = handler
            .handle(BridgeInteraction {
                custom_id: "coach_notime_1".to_string(),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            notime.content.as_deref(),
            Some(
                "❌ Deine Coach-Rolle konnte gerade nicht geprüft werden. Bitte versuch es gleich nochmal."
            )
        );

        let claim = handler
            .handle(BridgeInteraction {
                custom_id: "coach_claim_1".to_string(),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            claim.content.as_deref(),
            Some(
                "❌ Deine Coach-Rolle konnte gerade nicht geprüft werden. Bitte versuch es gleich nochmal."
            )
        );
    }

    #[tokio::test]
    async fn open_request_to_all_reports_failed_write_not_open_and_card_error() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("release-errors", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   assigned_coach_id = '200',
                   reserved_until = now() + interval '1 hour',
                   message_id = 8801,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed reserved request");

        install_write_failure_trigger(db.pool(), "coaching.requests", "UPDATE").await;
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let failed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{request_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            failed.content.as_deref(),
            Some(
                "❌ Die Freigabe konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal."
            )
        );
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        sqlx::query("DROP TRIGGER test_fail_coaching_requests_update ON coaching.requests")
            .execute(db.pool())
            .await
            .expect("drop trigger");
        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let card_failed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{request_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            card_failed.content.as_deref(),
            Some(
                "✅ Coaching freigegeben, jetzt für alle Coaches offen. Die Coaching-Karte konnte gerade nicht aktualisiert werden."
            )
        );

        let already_closed = coaching
            .open_request_to_all(i64::from(request_id + 999), "manual")
            .await;
        assert_eq!(already_closed, Ok(OpenToAllOutcome::NotOpen));
    }

    #[tokio::test]
    async fn complete_button_reports_failed_write_and_missing_discord_coach() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("complete-errors", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   message_id = 8802,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-complete-fail', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");

        install_write_failure_trigger(db.pool(), "coaching.sessions", "UPDATE").await;
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let failed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            failed.content.as_deref(),
            Some(
                "❌ Der Abschluss konnte gerade nicht gespeichert werden. Bitte versuch es gleich nochmal."
            )
        );
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        sqlx::query("DROP TRIGGER test_fail_coaching_sessions_update ON coaching.sessions")
            .execute(db.pool())
            .await
            .expect("drop trigger");
        sqlx::query(
            "UPDATE coaching.sessions SET coach_id = 'website-coach-no-discord' WHERE id = 'sess-complete-fail'",
        )
        .execute(db.pool())
        .await
        .expect("set website coach id");
        let admin_reply = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{request_id}"),
                user_id: OWNER_EXCLUDE_ID,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            admin_reply.content.as_deref(),
            Some(
                "❌ Diese Session hat keinen verknüpften Discord-Coach und kann hier nicht abgeschlossen werden."
            )
        );
    }

    #[tokio::test]
    async fn cancel_with_failed_request_update_is_finished_by_the_reconcile() {
        let (db, port, coaching) = test_coaching().await;
        seed_launch_anchor(db.pool()).await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("cancel-errors", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   message_id = 8803,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-cancel-fail', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");

        install_write_failure_trigger(db.pool(), "coaching.requests", "UPDATE").await;
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        port.dm_text_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        port.channel_text_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let partial = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-fail_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        let text = partial.content.as_deref().unwrap_or_default();
        assert!(
            text.starts_with("✅ Coaching abgebrochen, aber nicht alles hat geklappt:"),
            "{text}"
        );
        assert!(text.contains("DM an den Spieler kam nicht an"), "{text}");
        assert!(text.contains("Hinweis im Channel kam nicht an"), "{text}");
        assert!(
            text.contains("Coaching-Karte konnte nicht aktualisiert werden"),
            "{text}"
        );

        sqlx::query("DROP TRIGGER test_fail_coaching_requests_update ON coaching.requests")
            .execute(db.pool())
            .await
            .expect("drop trigger");
        port.edit_request_fails
            .store(false, std::sync::atomic::Ordering::SeqCst);
        coaching.reconcile_terminal_requests().await;
        let states: (String, String) = sqlx::query_as(
            "SELECT s.status, r.status FROM coaching.sessions s JOIN coaching.requests r ON r.bot_request_id = s.bot_request_id WHERE s.id = 'sess-cancel-fail'",
        )
        .fetch_one(db.pool())
        .await
        .expect("states");
        assert_eq!(states, ("cancelled".to_string(), "cancelled".to_string()));
    }

    #[tokio::test]
    async fn notime_blocks_concurrent_double_click_and_skips_card_overwrite_on_read_error() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("notime-guard", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = 8804,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        port.block_next_edit
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let handler = Arc::new(CoachingHandler {
            coaching: coaching.clone(),
        });
        let first_handler = handler.clone();
        let first_task = tokio::spawn(async move {
            first_handler
                .handle(BridgeInteraction {
                    custom_id: format!("coach_notime_{request_id}"),
                    user_id: 200,
                    guild_id: 1,
                    channel_id: 500,
                    role_ids: vec![COACH_ROLE_ID],
                    ..BridgeInteraction::default()
                })
                .await
        });
        port.edit_arrived.notified().await;

        let second = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            second.content.as_deref(),
            Some("⏳ Deine Auswahl wird gerade noch verarbeitet. Bitte warte kurz.")
        );

        port.edit_release.notify_one();
        let first = first_task.await.expect("first join");
        assert!(
            first
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("Du stehst als keine Zeit auf der Anfrage."),
            "{first:?}"
        );

        port.request_edits.lock().expect("edits lock").clear();
        sqlx::query("DROP TABLE coaching.request_opt_outs")
            .execute(db.pool())
            .await
            .expect("drop opt outs table");
        let refresh = coaching
            .refresh_open_request_message(i64::from(request_id))
            .await;
        assert!(refresh.is_err());
        assert!(
            port.request_edits.lock().expect("edits lock").is_empty(),
            "card must not be overwritten when unavailable_coaches read fails"
        );
    }

    #[tokio::test]
    async fn legacy_claim_reports_discord_failures_after_saved_commit() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("claim-discord-fail", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = 8805,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        port.channel_text_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        port.role_errors
            .lock()
            .expect("role_errors lock")
            .insert(100);

        let handler = CoachingHandler { coaching };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        let text = reply.content.as_deref().unwrap_or_default();
        assert!(text.starts_with("✅ Session mit "), "{text}");
        assert!(
            text.contains("Coaching-Rolle konnte nicht vergeben werden"),
            "{text}"
        );
        assert!(text.contains("Hinweis im Channel kam nicht an"), "{text}");
        assert!(
            text.contains("Coaching-Karte konnte nicht aktualisiert werden"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn handoff_claim_succeeds_when_suggestion_log_update_fails_after_take() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("handoff-claim-log-fail", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   deadline_start_at = now() - interval '22 days',
                   claimed_at = now() - interval '22 days',
                   handoff_21_at = now() - interval '1 hour',
                   cycle = 1
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed handoff request");
        sqlx::query(
            r#"
            INSERT INTO coaching.suggestion_log(
                bot_request_id, coach_discord_id, kind, cycle, sent_at, channel
            )
            VALUES ($1, '200', 'handoff', 1, now(), 'dm')
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed handoff log");

        install_write_failure_trigger(db.pool(), "coaching.suggestion_log", "UPDATE").await;
        let handler = CoachingHandler { coaching };
        let reply = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_handoff_claim_{request_id}"),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            reply
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("Die Anfrage gehört jetzt dir."),
            "{reply:?}"
        );
        assert_eq!(
            port.threads_created
                .lock()
                .expect("threads_created lock")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn handoff_decline_retry_succeeds_after_opt_out_insert_failure() {
        let (db, _port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("handoff-decline-fail", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   deadline_start_at = now() - interval '22 days',
                   claimed_at = now() - interval '22 days',
                   handoff_21_at = now() - interval '1 hour',
                   cycle = 1
             WHERE bot_request_id = $1
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed handoff request");
        sqlx::query(
            r#"
            INSERT INTO coaching.suggestion_log(
                bot_request_id, coach_discord_id, kind, cycle, sent_at, channel
            )
            VALUES ($1, '200', 'handoff', 1, now(), 'dm')
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed handoff log");

        install_write_failure_trigger(db.pool(), "coaching.request_opt_outs", "INSERT").await;
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let failed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_handoff_notime_{request_id}"),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            failed.content.as_deref(),
            Some(
                "❌ Das konnte gerade nicht gespeichert werden. Bitte versuch es in einem Moment erneut."
            )
        );
        let reaction: Option<String> = sqlx::query_scalar(
            "SELECT reaction FROM coaching.suggestion_log WHERE bot_request_id = $1 AND coach_discord_id = '200'",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("reaction");
        assert_eq!(
            reaction, None,
            "suggestion_log reaction must stay NULL when opt-out insert fails"
        );

        sqlx::query(
            "DROP TRIGGER test_fail_coaching_request_opt_outs_insert ON coaching.request_opt_outs",
        )
        .execute(db.pool())
        .await
        .expect("drop trigger");
        let retried = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_handoff_notime_{request_id}"),
                user_id: 200,
                guild_id: 0,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            retried.content.as_deref(),
            Some(crate::coaching_rework::texts::handoff_declined())
        );
    }

    #[tokio::test]
    async fn completion_request_update_failure_retries_via_scan_without_duplicates() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-01T12:00:00Z")
            .expect("valid timestamp")
            .with_timezone(&chrono::Utc);
        let clock = ManualClock::new(now);
        let coaching = CoachingRequests::new_with_clock(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            None,
            clock.clone(),
        );
        let upsert = coaching
            .upsert_request_created_notification(&notification("class-a-retry", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        let thread_id = 9_100_u64;
        port.existing_threads
            .lock()
            .expect("existing_threads lock")
            .insert(thread_id);
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   deadline_start_at = $1,
                   claimed_at = $1,
                   first_claimed_at = $1,
                   thread_id = $2,
                   created_at = $1,
                   updated_at = $1
             WHERE bot_request_id = $3
            "#,
        )
        .bind(now)
        .bind(thread_id.to_string())
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed new-flow request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, discord_thread_id, status, created_at
            )
            VALUES ('sess-class-a-retry', $1, '200', 100, 'Player100', 500, $2, 'active', $3)
            "#,
        )
        .bind(request_id)
        .bind(i64::try_from(thread_id).expect("thread id fits i64"))
        .bind(now)
        .execute(db.pool())
        .await
        .expect("seed active session");

        install_write_failure_trigger(db.pool(), "coaching.requests", "UPDATE").await;
        let session = SurveySession {
            id: "sess-class-a-retry".to_string(),
            coach_id: Some(200),
            user_id: 100,
            voice_started_at: None,
            voice_last_seen_at: None,
            request_id: i64::from(request_id),
            completion_allowed: true,
        };
        assert_eq!(coaching.complete_session(session, 200).await, Ok(true));

        let (sess_status, end_reason): (String, Option<String>) = sqlx::query_as(
            "SELECT status, end_reason FROM coaching.sessions WHERE id = 'sess-class-a-retry'",
        )
        .fetch_one(db.pool())
        .await
        .expect("session state");
        assert_eq!(sess_status, "completed");
        assert_eq!(end_reason.as_deref(), Some("completed"));

        let (req_status, cleanup_done): (String, bool) = sqlx::query_as(
            "SELECT COALESCE(status, ''), close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("request state");
        assert_eq!(req_status, "matched");
        assert!(!cleanup_done);
        assert!(port.posted.lock().expect("posted lock").is_empty());
        assert!(port
            .dm_messages
            .lock()
            .expect("dm_messages lock")
            .is_empty());
        assert!(port
            .locked_threads
            .lock()
            .expect("locked_threads lock")
            .is_empty());

        sqlx::query("DROP TRIGGER test_fail_coaching_requests_update ON coaching.requests")
            .execute(db.pool())
            .await
            .expect("drop trigger");

        clock.advance(chrono::Duration::minutes(3));
        let ((), ()) = tokio::join!(
            coaching.scan_survey_sessions(),
            coaching.run_deadline_tick()
        );
        coaching.scan_survey_sessions().await;
        coaching.run_deadline_tick().await;

        let (req_status, cleanup_done): (String, bool) = sqlx::query_as(
            "SELECT COALESCE(status, ''), close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("request state after scan");
        assert_eq!(req_status, "completed");
        assert!(cleanup_done);

        let posted = port.posted.lock().expect("posted lock").clone();
        assert_eq!(
            posted.len(),
            1,
            "dashboard post must be sent once: {posted:?}"
        );
        let dms = port.dm_messages.lock().expect("dm_messages lock").clone();
        let coach_dms: Vec<_> = dms.iter().filter(|d| d.0 == 200).collect();
        let player_dms: Vec<_> = dms.iter().filter(|d| d.0 == 100).collect();
        assert_eq!(
            coach_dms.len(),
            1,
            "takeaway DM must be sent once: {coach_dms:?}"
        );
        assert_eq!(
            player_dms.len(),
            1,
            "player DM must be sent once: {player_dms:?}"
        );
        let surveys = port.dm_embeds.lock().expect("dm_embeds lock").clone();
        assert_eq!(surveys.len(), 1, "survey DM must be sent once: {surveys:?}");
        let reward_roles: Vec<_> = port
            .added_roles
            .lock()
            .expect("added_roles lock")
            .iter()
            .filter(|(_, uid, rid, _)| *uid == 100 && *rid == COACHING_REWARD_ROLE_ID)
            .cloned()
            .collect();
        assert_eq!(
            reward_roles.len(),
            1,
            "reward role must be granted once: {reward_roles:?}"
        );
        assert!(port
            .locked_threads
            .lock()
            .expect("locked_threads lock")
            .contains(&thread_id));
    }

    #[tokio::test]
    async fn completion_claim_unknown_recovers_via_readback_and_periodic_scan() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        let now = chrono::DateTime::parse_from_rfc3339("2026-07-02T12:00:00Z")
            .expect("valid timestamp")
            .with_timezone(&chrono::Utc);
        let clock = ManualClock::new(now);
        let coaching = CoachingRequests::new_with_clock(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            None,
            clock.clone(),
        );
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        let first = coaching
            .upsert_request_created_notification(&notification("class-a-unknown-1", 101))
            .await
            .expect("upsert 1");
        let req1 = i32::try_from(first.local_request_id).expect("req1 fits i32");
        let thread1 = 9_201_u64;
        port.existing_threads
            .lock()
            .expect("existing_threads lock")
            .insert(thread1);
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   deadline_start_at = $1,
                   claimed_at = $1,
                   first_claimed_at = $1,
                   thread_id = $2,
                   created_at = $1,
                   updated_at = $1
             WHERE bot_request_id = $3
            "#,
        )
        .bind(now)
        .bind(thread1.to_string())
        .bind(req1)
        .execute(db.pool())
        .await
        .expect("seed req1");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, discord_thread_id, status, created_at
            )
            VALUES ('sess-unknown-1', $1, '200', 101, 'Player101', 500, $2, 'active', $3)
            "#,
        )
        .bind(req1)
        .bind(i64::try_from(thread1).expect("thread1 fits i64"))
        .bind(now)
        .execute(db.pool())
        .await
        .expect("seed sess1");

        coaching
            .test_faults
            .drop_next_claim_completion_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let reply1 = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{req1}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            reply1.content.as_deref(),
            Some("✅ Coaching als abgeschlossen markiert.")
        );
        for _ in 0..40 {
            let done: bool = sqlx::query_scalar(
                "SELECT close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
            )
            .bind(req1)
            .fetch_one(db.pool())
            .await
            .expect("cleanup status");
            if done {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let done1: bool = sqlx::query_scalar(
            "SELECT close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(req1)
        .fetch_one(db.pool())
        .await
        .expect("cleanup status 1");
        assert!(
            done1,
            "read-back confirmed completion must finish follow-ups"
        );

        let second = coaching
            .upsert_request_created_notification(&notification("class-a-unknown-2", 102))
            .await
            .expect("upsert 2");
        let req2 = i32::try_from(second.local_request_id).expect("req2 fits i32");
        let thread2 = 9_202_u64;
        port.existing_threads
            .lock()
            .expect("existing_threads lock")
            .insert(thread2);
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   deadline_start_at = $1,
                   claimed_at = $1,
                   first_claimed_at = $1,
                   thread_id = $2,
                   created_at = $1,
                   updated_at = $1
             WHERE bot_request_id = $3
            "#,
        )
        .bind(now)
        .bind(thread2.to_string())
        .bind(req2)
        .execute(db.pool())
        .await
        .expect("seed req2");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, discord_thread_id, status, created_at
            )
            VALUES ('sess-unknown-2', $1, '200', 102, 'Player102', 500, $2, 'active', $3)
            "#,
        )
        .bind(req2)
        .bind(i64::try_from(thread2).expect("thread2 fits i64"))
        .bind(now)
        .execute(db.pool())
        .await
        .expect("seed sess2");

        port.posted.lock().expect("posted lock").clear();
        port.dm_messages.lock().expect("dm_messages lock").clear();
        port.dm_embeds.lock().expect("dm_embeds lock").clear();
        port.added_roles.lock().expect("added_roles lock").clear();
        port.delete_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .drop_next_claim_completion_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let reply2 = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{req2}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            reply2.content.as_deref().unwrap_or_default().starts_with(
                "⚠️ Ich konnte nicht sicher prüfen, ob der Abschluss gespeichert wurde"
            ),
            "{reply2:?}"
        );
        port.delete_fails
            .store(false, std::sync::atomic::Ordering::SeqCst);

        let (s2_status, s2_reason, s2_role, s2_survey): (String, Option<String>, bool, bool) =
            sqlx::query_as(
                "SELECT status, end_reason, reward_role_granted_at IS NOT NULL, survey_sent_at IS NOT NULL FROM coaching.sessions WHERE id = 'sess-unknown-2'",
            )
            .fetch_one(db.pool())
            .await
            .expect("sess2 state");
        assert_eq!(s2_status, "completed");
        assert_eq!(s2_reason.as_deref(), Some("completed"));
        assert!(!s2_role);
        assert!(!s2_survey);

        clock.advance(chrono::Duration::minutes(3));
        coaching.scan_survey_sessions().await;
        coaching.run_deadline_tick().await;
        coaching.scan_survey_sessions().await;
        coaching.run_deadline_tick().await;

        let (r2_status, r2_done): (String, bool) = sqlx::query_as(
            "SELECT COALESCE(status, ''), close_cleanup_done_at IS NOT NULL FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(req2)
        .fetch_one(db.pool())
        .await
        .expect("req2 state");
        assert_eq!(r2_status, "completed");
        assert!(r2_done);

        let posted = port.posted.lock().expect("posted lock").clone();
        assert_eq!(posted.len(), 1, "periodic dashboard post once: {posted:?}");
        let dms = port.dm_messages.lock().expect("dm_messages lock").clone();
        assert_eq!(dms.iter().filter(|d| d.0 == 200).count(), 1);
        assert_eq!(dms.iter().filter(|d| d.0 == 102).count(), 1);
        let surveys = port.dm_embeds.lock().expect("dm_embeds lock").clone();
        assert_eq!(
            surveys.iter().filter(|(uid, _)| *uid == 102).count(),
            1,
            "periodic survey DM once: {surveys:?}"
        );
        let roles = port.added_roles.lock().expect("added_roles lock").clone();
        assert_eq!(
            roles
                .iter()
                .filter(|(_, uid, rid, _)| *uid == 102 && *rid == COACHING_REWARD_ROLE_ID)
                .count(),
            1,
            "periodic reward role once: {roles:?}"
        );
    }

    #[tokio::test]
    async fn release_unknown_verifies_and_second_click_redraws_card() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("class-c-release", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   assigned_coach_id = '200',
                   reserved_until = now() + interval '1 day',
                   message_id = 8810,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed reserved request");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_open_to_all_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let confirmed = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{request_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            confirmed.content.as_deref(),
            Some("✅ Coaching freigegeben, jetzt für alle Coaches offen.")
        );
        assert_eq!(port.request_edits.lock().expect("edits lock").len(), 1);

        sqlx::query(
            "UPDATE coaching.requests SET assigned_coach_id = '200', reserved_until = now() + interval '1 day' WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("re-reserve request");
        port.request_edits.lock().expect("edits lock").clear();
        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .drop_next_open_to_all_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let unclear = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{request_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            unclear.content.as_deref(),
            Some(
                "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal."
            )
        );
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        port.edit_request_fails
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second_click = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{request_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            second_click.content.as_deref(),
            Some("ℹ️ Dieses Coaching ist bereits für alle offen.")
        );
        let edits = port.request_edits.lock().expect("edits lock").clone();
        assert_eq!(edits.len(), 1, "second click must redraw card");
        assert!(container_text(&edits[0].body).contains("🟢 offen für alle Coaches"));
    }

    #[tokio::test]
    async fn notime_unknown_second_click_keeps_saved_opt_out_and_redraws_card() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("class-c-notime", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = 8811,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .drop_next_toggle_unavailable_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let first = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            first.content.as_deref(),
            Some(
                "⚠️ Ich konnte nicht sicher prüfen, ob deine Auswahl gespeichert wurde, und die Coaching-Karte konnte gerade nicht aktualisiert werden. Versuch es gleich nochmal."
            )
        );
        assert_eq!(opt_out_count(&db, request_id).await, 1);
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        port.edit_request_fails
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            second.content.as_deref(),
            Some(
                "Du stehst als keine Zeit auf der Anfrage. Andere sehen das, die Anfrage bleibt offen."
            )
        );
        assert_eq!(
            opt_out_count(&db, request_id).await,
            1,
            "second click after unclear first click must not delete saved opt-out"
        );
        let edits = port.request_edits.lock().expect("edits lock").clone();
        assert_eq!(edits.len(), 1);
        assert!(container_text(&edits[0].body).contains("<@200>"));

        let third = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_notime_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            third.content.as_deref(),
            Some("Du stehst nicht mehr als keine Zeit auf der Anfrage.")
        );
        assert_eq!(opt_out_count(&db, request_id).await, 0);
    }

    async fn wait_website_payload(website: &MockWebsiteSync, expected_len: usize) -> Value {
        for _ in 0..40 {
            let found = {
                let guard = website.payloads.lock().expect("website payloads lock");
                guard.get(expected_len - 1).cloned()
            };
            if let Some(payload) = found {
                return payload;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("expected at least {expected_len} website mirror payloads");
    }

    #[tokio::test]
    async fn legacy_claim_unknown_commit_second_click_completes_followups_and_rejects_other_coach()
    {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-claim-retry", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = 8820,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_legacy_claim_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let first = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            first.content.as_deref(),
            Some(
                "⚠️ Ich konnte nicht sicher prüfen, ob deine Übernahme gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand."
            )
        );
        assert!(port.added_roles.lock().expect("roles lock").is_empty());
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert!(port.request_edits.lock().expect("edits lock").is_empty());
        assert!(website.payloads.lock().expect("payloads lock").is_empty());

        let other = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 201,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            other.content.as_deref(),
            Some("❌ Diese Anfrage wurde bereits von einem Coach geclaimt.")
        );
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        let retry = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            retry.content.as_deref(),
            Some("✅ Session mit Player100 gestartet!")
        );
        assert_eq!(port.added_roles.lock().expect("roles lock").len(), 1);
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
        let edits = port.request_edits.lock().expect("edits lock").clone();
        assert_eq!(edits.len(), 1);
        assert!(container_text(&edits[0].body).contains("geclaimt von <@200>"));
        let mirror = wait_website_payload(&website, 1).await;
        assert_eq!(mirror["status"], "matched");
        assert_eq!(mirror["session_status"], "active");
        assert_eq!(mirror["coach_discord_id"], 200);

        let third = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            third.content.as_deref(),
            Some("✅ Session mit Player100 gestartet!")
        );
        assert_eq!(port.added_roles.lock().expect("roles lock").len(), 1);
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
    }

    #[tokio::test]
    async fn legacy_claim_parallel_second_clicks_send_one_dm_and_one_notice() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-claim-par", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'analyzed',
                   message_id = 8821,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        let handler_a = CoachingHandler {
            coaching: coaching.clone(),
        };
        let handler_b = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_legacy_claim_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let first = handler_a
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{request_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            first
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("⚠️ Ich konnte nicht sicher prüfen"),
            "{first:?}"
        );

        port.display_name_barrier
            .lock()
            .expect("barrier lock")
            .replace(Arc::new(tokio::sync::Barrier::new(2)));
        let click = || BridgeInteraction {
            custom_id: format!("coach_claim_{request_id}"),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            role_ids: vec![COACH_ROLE_ID],
            ..BridgeInteraction::default()
        };
        let (r1, r2) = tokio::join!(handler_a.handle(click()), handler_b.handle(click()));
        assert_eq!(
            r1.content.as_deref(),
            Some("✅ Session mit Player100 gestartet!")
        );
        assert_eq!(
            r2.content.as_deref(),
            Some("✅ Session mit Player100 gestartet!")
        );
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
        assert_eq!(port.added_roles.lock().expect("roles lock").len(), 1);
    }

    #[tokio::test]
    async fn legacy_cancel_with_lost_reply_is_finished_by_the_reconcile() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-retry", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   message_id = 8822,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-cancel-unknown', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_legacy_cancel_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let first = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-unknown_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            first.content.as_deref(),
            Some(
                "⚠️ Ich konnte nicht sicher prüfen, ob der Abbruch gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand."
            )
        );
        assert!(port.removed_roles.lock().expect("roles lock").is_empty());
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert!(port.request_edits.lock().expect("edits lock").is_empty());
        assert!(website.payloads.lock().expect("payloads lock").is_empty());

        coaching.reconcile_terminal_requests().await;
        let request_status: String =
            sqlx::query_scalar("SELECT status FROM coaching.requests WHERE bot_request_id = $1")
                .bind(request_id)
                .fetch_one(db.pool())
                .await
                .expect("request status");
        assert_eq!(request_status, "cancelled");
        assert_eq!(port.removed_roles.lock().expect("roles lock").len(), 1);
        assert!(!port.request_edits.lock().expect("edits lock").is_empty());
    }

    #[tokio::test]
    async fn legacy_cancel_unknown_commit_second_click_completes_followups_and_blocks_stranger() {
        let db = test_pool().await.expect("test pool");
        seed_launch_anchor(db.pool()).await;
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-retry", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   message_id = 8822,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-cancel-unknown', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_legacy_cancel_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let first = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-unknown_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            first.content.as_deref(),
            Some(
                "⚠️ Ich konnte nicht sicher prüfen, ob der Abbruch gespeichert wurde. Klick in einem Moment nochmal auf den Button, dann siehst du den aktuellen Stand."
            )
        );
        assert!(port.removed_roles.lock().expect("roles lock").is_empty());
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert!(port.request_edits.lock().expect("edits lock").is_empty());
        assert!(website.payloads.lock().expect("payloads lock").is_empty());

        let stranger = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-unknown_100".to_string(),
                user_id: 201,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            stranger.content.as_deref(),
            Some("❌ Nur der zugewiesene Coach oder ein Admin kann abbrechen.")
        );
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert!(port.request_edits.lock().expect("edits lock").is_empty());

        let retry = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-unknown_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            retry.content.as_deref(),
            Some("✅ Coaching erfolgreich abgebrochen.")
        );
        assert_eq!(port.removed_roles.lock().expect("roles lock").len(), 1);
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
        let edits = port.request_edits.lock().expect("edits lock").clone();
        assert_eq!(edits.len(), 1);
        assert!(container_text(&edits[0].body).contains("## 🚫 Coaching abgebrochen"));
        assert!(container_buttons(&edits[0].body).is_empty());
        let mirror = wait_website_payload(&website, 1).await;
        assert_eq!(mirror["status"], "cancelled");
        assert_eq!(mirror["session_status"], "cancelled");
        assert_eq!(request_status_of(&db, request_id).await, "cancelled");

        let third = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-unknown_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            third.content.as_deref(),
            Some("Diese Session läuft nicht mehr.")
        );
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);

        coaching.reconcile_terminal_requests().await;
        assert_eq!(request_status_of(&db, request_id).await, "cancelled");
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
    }

    async fn request_status_of(db: &TestDb, request_id: i32) -> String {
        sqlx::query_scalar("SELECT status FROM coaching.requests WHERE bot_request_id = $1")
            .bind(request_id)
            .fetch_one(db.pool())
            .await
            .expect("request status")
    }

    #[tokio::test]
    async fn legacy_cancel_with_failed_request_status_is_repaired_by_the_second_click() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-status", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'matched', message_id = 8823, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-cancel-status', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        sqlx::query(
            "ALTER TABLE coaching.requests ADD CONSTRAINT refuse_cancel CHECK (status <> 'cancelled')",
        )
        .execute(db.pool())
        .await
        .expect("refuse cancelled requests");
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let click = || BridgeInteraction {
            custom_id: "coach_cancel_sess-cancel-status_100".to_string(),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            ..BridgeInteraction::default()
        };

        let first = handler.handle(click()).await;
        assert!(first
            .content
            .as_deref()
            .unwrap_or_default()
            .contains("Status der Anfrage konnte nicht gespeichert werden"));
        assert_eq!(request_status_of(&db, request_id).await, "matched");
        assert!(website.payloads.lock().expect("payloads lock").is_empty());

        sqlx::query("ALTER TABLE coaching.requests DROP CONSTRAINT refuse_cancel")
            .execute(db.pool())
            .await
            .expect("allow cancelled requests");
        handler.handle(click()).await;
        assert_eq!(request_status_of(&db, request_id).await, "cancelled");
        let mirror = wait_website_payload(&website, 1).await;
        assert_eq!(mirror["status"], "cancelled");
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
    }

    #[tokio::test]
    async fn legacy_claim_unclear_dm_is_recorded_and_never_repeated() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-claim-unclear", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'analyzed', message_id = 8831, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        port.dm_outcomes
            .lock()
            .expect("dm_outcomes lock")
            .insert(100, DmOutcome::Uncertain);
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let click = || BridgeInteraction {
            custom_id: format!("coach_claim_{request_id}"),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            role_ids: vec![COACH_ROLE_ID],
            ..BridgeInteraction::default()
        };

        let first = handler.handle(click()).await;
        assert_eq!(
            first.content.as_deref(),
            Some("✅ Session mit Player100 gestartet! (DM-Zustellung an den Spieler ist unklar, bitte im Channel kurz nachhaken.)")
        );
        port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
        let second = handler.handle(click()).await;
        assert_eq!(second.content, first.content);

        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        let (marked, unclear): (bool, bool) = sqlx::query_as(
            "SELECT claim_player_dm_at IS NOT NULL, claim_player_dm_unclear_at IS NOT NULL FROM coaching.sessions WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("markers");
        assert_eq!((marked, unclear), (true, true));
    }

    #[tokio::test]
    async fn legacy_claim_unclear_channel_notice_is_recorded_and_never_repeated() {
        let (db, port, coaching) = test_coaching().await;
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-claim-notice-unclear", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'analyzed', message_id = 8841, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed analyzed request");
        port.channel_text_unclear
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let click = || BridgeInteraction {
            custom_id: format!("coach_claim_{request_id}"),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            role_ids: vec![COACH_ROLE_ID],
            ..BridgeInteraction::default()
        };

        let first = handler.handle(click()).await;
        assert_eq!(
            first.content.as_deref(),
            Some("✅ Session mit Player100 gestartet! Hinweis: ob der Hinweis im Channel ankam, ist unklar, bitte kurz nachsehen.")
        );
        port.channel_text_unclear
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second = handler.handle(click()).await;
        assert_eq!(second.content, first.content);

        assert_eq!(
            port.channel_texts.lock().expect("channel_texts lock").len(),
            1
        );
        let (marked, unclear): (bool, bool) = sqlx::query_as(
            "SELECT claim_channel_notice_at IS NOT NULL, claim_channel_notice_unclear_at IS NOT NULL FROM coaching.sessions WHERE bot_request_id = $1",
        )
        .bind(request_id)
        .fetch_one(db.pool())
        .await
        .expect("markers");
        assert_eq!((marked, unclear), (true, true));
    }

    #[tokio::test]
    async fn legacy_cancel_unclear_dm_is_recorded_and_never_repeated() {
        let (db, port, coaching) = test_coaching().await;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-unclear", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'matched', message_id = 8833, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            "INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, discord_username, discord_channel_id, status, created_at) VALUES ('sess-cancel-unclear', $1, '200', 100, 'Player100', 500, 'active', now())",
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        port.dm_outcomes
            .lock()
            .expect("dm_outcomes lock")
            .insert(100, DmOutcome::Uncertain);
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let click = || BridgeInteraction {
            custom_id: "coach_cancel_sess-cancel-unclear_100".to_string(),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            ..BridgeInteraction::default()
        };

        let first = handler.handle(click()).await;
        let text = first.content.as_deref().unwrap_or_default();
        assert!(
            text.ends_with(
                "Ob die DM an den Spieler ankam, ist unklar, bitte im Channel kurz nachhaken."
            ),
            "{text}"
        );
        assert!(!text.contains("kam nicht an"), "{text}");
        port.dm_outcomes.lock().expect("dm_outcomes lock").clear();
        let second = handler.handle(click()).await;
        assert_eq!(second.content, first.content);

        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        let (marked, unclear): (bool, bool) = sqlx::query_as(
            "SELECT cancel_player_dm_at IS NOT NULL, cancel_player_dm_unclear_at IS NOT NULL FROM coaching.sessions WHERE id = 'sess-cancel-unclear'",
        )
        .fetch_one(db.pool())
        .await
        .expect("markers");
        assert_eq!((marked, unclear), (true, true));
    }

    #[tokio::test]
    async fn legacy_cancel_unclear_channel_notice_is_recorded_and_never_repeated() {
        let (db, port, coaching) = test_coaching().await;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-notice-unclear", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'matched', message_id = 8843, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            "INSERT INTO coaching.sessions(id, bot_request_id, coach_id, discord_user_id, discord_username, discord_channel_id, status, created_at) VALUES ('sess-cancel-unclear', $1, '200', 100, 'Player100', 500, 'active', now())",
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        port.channel_text_unclear
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };
        let click = || BridgeInteraction {
            custom_id: "coach_cancel_sess-cancel-unclear_100".to_string(),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            ..BridgeInteraction::default()
        };

        let first = handler.handle(click()).await;
        let text = first.content.as_deref().unwrap_or_default();
        assert!(
            text.ends_with("ob der Hinweis im Channel ankam, ist unklar, bitte kurz nachsehen."),
            "{text}"
        );
        assert!(!text.contains("kam nicht an"), "{text}");
        port.channel_text_unclear
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let second = handler.handle(click()).await;
        assert_eq!(second.content, first.content);

        assert_eq!(
            port.channel_texts.lock().expect("channel_texts lock").len(),
            1
        );
        let (marked, unclear): (bool, bool) = sqlx::query_as(
            "SELECT cancel_channel_notice_at IS NOT NULL, cancel_channel_notice_unclear_at IS NOT NULL FROM coaching.sessions WHERE id = 'sess-cancel-unclear'",
        )
        .fetch_one(db.pool())
        .await
        .expect("markers");
        assert_eq!((marked, unclear), (true, true));
    }

    #[tokio::test]
    async fn legacy_cancel_parallel_second_clicks_send_one_dm_and_one_notice() {
        let (db, port, coaching) = test_coaching().await;
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        let upsert = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-par", 100))
            .await
            .expect("upsert");
        let request_id = i32::try_from(upsert.local_request_id).expect("request id fits i32");
        sqlx::query(
            r#"
            UPDATE coaching.requests
               SET status = 'matched',
                   message_id = 8823,
                   channel_id = $1
             WHERE bot_request_id = $2
            "#,
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed matched request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-cancel-par', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(request_id)
        .execute(db.pool())
        .await
        .expect("seed active session");
        let handler_a = CoachingHandler {
            coaching: coaching.clone(),
        };
        let handler_b = CoachingHandler {
            coaching: coaching.clone(),
        };

        coaching
            .test_faults
            .drop_next_legacy_cancel_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let first = handler_a
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-par_100".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            first
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with("⚠️ Ich konnte nicht sicher prüfen"),
            "{first:?}"
        );

        port.display_name_barrier
            .lock()
            .expect("barrier lock")
            .replace(Arc::new(tokio::sync::Barrier::new(2)));
        let click = || BridgeInteraction {
            custom_id: "coach_cancel_sess-cancel-par_100".to_string(),
            user_id: 200,
            guild_id: 1,
            channel_id: 500,
            ..BridgeInteraction::default()
        };
        let (_r1, _r2) = tokio::join!(handler_a.handle(click()), handler_b.handle(click()));
        assert_eq!(port.dm_texts.lock().expect("dm lock").len(), 1);
        assert_eq!(port.channel_texts.lock().expect("channel lock").len(), 1);
        assert!(!port.request_edits.lock().expect("edits lock").is_empty());
    }

    #[tokio::test]
    async fn legacy_release_complete_and_backfilled_cancel_retries_stay_consistent() {
        let db = test_pool().await.expect("test pool");
        let port = Arc::new(MockCoachingPort::default());
        let website = Arc::new(MockWebsiteSync::default());
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((100, vec![COACHING_ACTIVE_ROLE_ID]));
        port.role_ids
            .lock()
            .expect("role_ids lock")
            .push((101, vec![COACHING_ACTIVE_ROLE_ID]));
        let coaching = CoachingRequests::new(
            db.pool().clone(),
            port.clone(),
            None,
            1,
            Some(website.clone()),
        );
        let handler = CoachingHandler {
            coaching: coaching.clone(),
        };

        let rel = coaching
            .upsert_request_created_notification(&notification("legacy-rel-retry", 100))
            .await
            .expect("upsert rel");
        let rel_id = i32::try_from(rel.local_request_id).expect("rel id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'matched', message_id = 8824, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(rel_id)
        .execute(db.pool())
        .await
        .expect("seed rel request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-rel-unknown', $1, '200', 100, 'Player100', 500, 'active', now())
            "#,
        )
        .bind(rel_id)
        .execute(db.pool())
        .await
        .expect("seed rel session");
        port.edit_request_fails
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .drop_next_reopen_legacy_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let rel_first = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{rel_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            rel_first
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with(
                    "⚠️ Ich konnte nicht sicher prüfen, ob die Freigabe gespeichert wurde"
                ),
            "{rel_first:?}"
        );
        let rel_mirror_1 = wait_website_payload(&website, 1).await;
        assert_eq!(rel_mirror_1["status"], "analyzed");
        assert!(port.removed_roles.lock().expect("roles lock").is_empty());

        port.edit_request_fails
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let rel_second = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_release_{rel_id}_100"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            rel_second.content.as_deref(),
            Some("ℹ️ Dieses Coaching ist bereits für alle offen.")
        );
        assert_eq!(port.removed_roles.lock().expect("roles lock").len(), 1);
        let rel_mirror_2 = wait_website_payload(&website, 2).await;
        assert_eq!(rel_mirror_2["status"], "analyzed");
        assert_eq!(port.request_edits.lock().expect("edits lock").len(), 1);

        let comp = coaching
            .upsert_request_created_notification(&notification("legacy-comp-retry", 101))
            .await
            .expect("upsert comp");
        let comp_id = i32::try_from(comp.local_request_id).expect("comp id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'matched', message_id = 8825, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(comp_id)
        .execute(db.pool())
        .await
        .expect("seed comp request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, created_at
            )
            VALUES ('sess-comp-unknown', $1, '200', 101, 'Player101', 500, 'active', now())
            "#,
        )
        .bind(comp_id)
        .execute(db.pool())
        .await
        .expect("seed comp session");
        coaching
            .test_faults
            .drop_next_claim_completion_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let comp_first = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{comp_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            comp_first
                .content
                .as_deref()
                .unwrap_or_default()
                .starts_with(
                    "⚠️ Ich konnte nicht sicher prüfen, ob der Abschluss gespeichert wurde"
                ),
            "{comp_first:?}"
        );

        let comp_other = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{comp_id}"),
                user_id: 201,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            comp_other.content.as_deref(),
            Some("❌ Nur der zugewiesene Coach kann dieses Coaching abschließen.")
        );

        let comp_second = handler
            .handle(BridgeInteraction {
                custom_id: format!("coaching_complete_{comp_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            comp_second.content.as_deref(),
            Some("ℹ️ Dieses Coaching wurde bereits abgeschlossen.")
        );
        let comp_mirror = wait_website_payload(&website, 3).await;
        assert_eq!(comp_mirror["status"], "completed");
        assert_eq!(comp_mirror["session_status"], "completed");
        let comp_req_status: String = sqlx::query_scalar(
            "SELECT COALESCE(status, '') FROM coaching.requests WHERE bot_request_id = $1",
        )
        .bind(comp_id)
        .fetch_one(db.pool())
        .await
        .expect("comp req status");
        assert_eq!(comp_req_status, "completed");

        let old_cancel = coaching
            .upsert_request_created_notification(&notification("legacy-cancel-old", 102))
            .await
            .expect("upsert old cancel");
        let old_id = i32::try_from(old_cancel.local_request_id).expect("old id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'cancelled', message_id = 8826, channel_id = $1 WHERE bot_request_id = $2",
        )
        .bind(i64::try_from(REQUEST_CHANNEL_ID).expect("channel id fits bigint"))
        .bind(old_id)
        .execute(db.pool())
        .await
        .expect("seed old cancelled request");
        sqlx::query(
            r#"
            INSERT INTO coaching.sessions(
                id, bot_request_id, coach_id, discord_user_id, discord_username,
                discord_channel_id, status, completed_at, created_at,
                cancel_player_dm_at, cancel_channel_notice_at
            )
            VALUES ('sess-cancel-old', $1, '200', 102, 'Player102', 500, 'cancelled', now(), now(), now(), now())
            "#,
        )
        .bind(old_id)
        .execute(db.pool())
        .await
        .expect("seed old cancelled session");
        port.dm_texts.lock().expect("dm lock").clear();
        port.channel_texts.lock().expect("channel lock").clear();
        port.request_edits.lock().expect("edits lock").clear();
        let old_reply = handler
            .handle(BridgeInteraction {
                custom_id: "coach_cancel_sess-cancel-old_102".to_string(),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                ..BridgeInteraction::default()
            })
            .await;
        assert_eq!(
            old_reply.content.as_deref(),
            Some("Diese Session läuft nicht mehr.")
        );
        assert!(port.dm_texts.lock().expect("dm lock").is_empty());
        assert!(port.channel_texts.lock().expect("channel lock").is_empty());
        assert_eq!(port.request_edits.lock().expect("edits lock").len(), 1);
        let old_mirror = wait_website_payload(&website, 4).await;
        assert_eq!(old_mirror["status"], "cancelled");

        let nf = coaching
            .upsert_request_created_notification(&notification("new-flow-unknown-mirror", 103))
            .await
            .expect("upsert nf");
        let nf_id = i32::try_from(nf.local_request_id).expect("nf id fits i32");
        sqlx::query(
            "UPDATE coaching.requests SET status = 'analyzed', deadline_start_at = now(), created_at = now() WHERE bot_request_id = $1",
        )
        .bind(nf_id)
        .execute(db.pool())
        .await
        .expect("seed new-flow request");
        coaching
            .test_faults
            .drop_next_new_flow_claim_reply
            .store(true, std::sync::atomic::Ordering::SeqCst);
        coaching
            .test_faults
            .fail_next_unknown_verify_read
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let nf_reply = handler
            .handle(BridgeInteraction {
                custom_id: format!("coach_claim_{nf_id}"),
                user_id: 200,
                guild_id: 1,
                channel_id: 500,
                role_ids: vec![COACH_ROLE_ID],
                ..BridgeInteraction::default()
            })
            .await;
        assert!(
            nf_reply.content.as_deref().unwrap_or_default().starts_with(
                "⚠️ Ich konnte nicht sicher prüfen, ob deine Übernahme gespeichert wurde"
            ),
            "{nf_reply:?}"
        );
        let nf_mirror = wait_website_payload(&website, 5).await;
        assert_eq!(nf_mirror["status"], "matched");
        assert_eq!(nf_mirror["session_status"], "active");
        assert_eq!(nf_mirror["coach_discord_id"], 200);
    }

    pub(super) const TEST_LAUNCH_AT: &str = "2026-01-01T00:00:00Z";

    pub(super) async fn seed_launch_anchor(pool: &PgPool) {
        sqlx::query(
            "INSERT INTO coaching.launch_steps(step, started_at, done_at) VALUES ('launch', $1::timestamptz, $1::timestamptz)",
        )
        .bind(TEST_LAUNCH_AT)
        .execute(pool)
        .await
        .expect("launch anchor");
    }

    mod deadline_tests;
    mod flow_tests;
    mod followup_tests;
    mod future_only_onboarding_tests;
    mod launch_tests;
}
