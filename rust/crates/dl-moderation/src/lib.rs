//! dl-moderation — Moderationslogik fuer Discord-Faelle.
//!
//! Legacy-Pipeline: Nachricht im Scan-Kanal → Text-Klassifikation
//! (System-Prompt wortgleich) → Schwellen-Routing:
//! - `delete` + Auto-Kategorie + confidence ≥ 0.90 → Auto-Delete + Case
//! - `delete`/`propose` + confidence ≥ 0.78 → Mod-Review-Case (Buttons
//!   `aimod:accept|ban|deny:{case_id}` — custom_ids unverändert)
//! - `ragebait_ok` → Fenster-Zählung (4 Treffer / 120 min → Eskalation
//!   als `persistent_ragebait`-Vorschlag)
//! - `needs_context`/`ok` → nichts
//!
//! Der neue aktive Scanner sitzt in den sprechenden Modulen
//! `content_analyzer`, `content_verifier`, `behavior_detector`,
//! `moderation_verdict`, `action_policy`, `case_embed` und
//! `moderation_system`.
//!
//! Der Ragebaiter-Free-Warnhinweis ist portiert: in Kanälen mit
//! `required_tone_tag = "ragebaiter_free"` (aus `tempvoice_lane_tag_filter`)
//! bekommt ein `ragebait_ok`-Treffer mit Confidence 0.40–0.78 eine
//! niederschwellige Verwarn-DM; ein zweiter Treffer innerhalb von 30 min
//! eskaliert stattdessen zum Mod-Vorschlag.
//!
//! Bild-only-Nachrichten (Original: `image_attachments`) laufen über die
//! Vision-Klassifikation (`generate_multimodal`, gleicher System-Prompt,
//! Temperatur 0.2): leerer Text wird nur dann übersprungen, wenn auch keine
//! Bild-Anhänge vorliegen oder kein Vision-Generator verdrahtet ist.
//!
//! Kontext-Backfill-Eskalation (12 Nachrichten bei `needs_context` oder
//! 0.55–0.78) und der reichere Prompt-Payload sind portiert. Der Staff-Skip
//! nutzt die Dispatcher-Rechte fuer Admins/`manage_messages`.

use std::fmt;

use serde_json::Value;

pub mod action_policy;
pub mod behavior_detector;
pub mod case_embed;
pub mod case_facts;
pub mod content_analyzer;
pub mod content_verifier;
pub mod image_hash;
pub mod moderation_channel;
pub mod moderation_system;
pub mod moderation_verdict;
pub mod store;

pub use moderation_system::ModerationSystem;

pub const SCAN_CHANNEL_IDS: [u64; 1] = [1289721245281292291];
pub const MOD_REVIEW_CHANNEL_ID: u64 = 1315684135175716978;
pub const LOG_CHANNEL_ID: u64 = 1374364800817303632;
pub const TIMEOUT_MINUTES: i64 = 1440;
pub const RAGEBAIT_WINDOW_MINUTES: i64 = 120;
pub const RAGEBAIT_ESCALATE_THRESHOLD: i64 = 4;
pub const AUTO_DELETE_CONFIDENCE: f64 = 0.90;
pub const PROPOSE_CONFIDENCE: f64 = 0.78;
pub const CONTEXT_ESCALATE_LOWER: f64 = 0.55;
pub const CONTEXT_ESCALATE_UPPER: f64 = 0.78;
pub const CONTEXT_BACKFILL_MESSAGES: usize = 12;
pub const PER_USER_COOLDOWN_SECONDS: f64 = 2.0;
pub const MAX_PROMPT_CHARS: usize = 4000;
/// Niederschwellige Confidence-Untergrenze für die Ragebaiter-Free-Warnung
/// (Original: RAGEBAITER_FREE_PROPOSE_CONFIDENCE).
pub const RAGEBAITER_FREE_PROPOSE_CONFIDENCE: f64 = 0.40;
/// Fenster, in dem nicht erneut gewarnt, sondern eskaliert wird (30 min).
pub const RAGEBAITER_FREE_WARNING_WINDOW_SECONDS: i64 = 1800;

pub const AUTO_DELETE_CATEGORIES: [&str; 5] =
    ["nsfw_explicit", "csam", "raping", "epstein_child", "scam"];
pub const DISABLED_CATEGORIES: [&str; 1] = ["racism"];

pub const ALLOWED_VERDICTS: [&str; 4] = ["ok", "delete", "propose", "needs_context"];
pub const ALLOWED_CATEGORIES: [&str; 11] = [
    "nsfw_explicit",
    "csam",
    "raping",
    "epstein_child",
    "racism",
    "harassment",
    "hate_speech",
    "ragebait_ok",
    "game_related_ok",
    "scam",
    "other",
];

/// System-Prompt wortgleich zum Original (MODERATION_SYSTEM_PROMPT).
pub const MODERATION_SYSTEM_PROMPT: &str = r#"Du bist ein Discord-Moderations-Klassifikator fuer einen kompetitiven Gaming-Server zu Deadlock.
Deine Aufgabe: Bewerte die letzte Nachricht eines Users. Antworte ausschliesslich mit gueltigem JSON und ohne weiteren Text.

WICHTIG — Standardmaessig ist der Ton auf diesem Server rau und direkt. Sei NICHT ueberempfindlich.

Klare Lösch-Faelle (verdict="delete", hohe confidence):
- NSFW explizit, Pornografie, sexuelle Gewalt, Raping, CSAM, Minderjaehrigen-Sexualisierung, Epstein-Anspielungen.
- Crypto-Scam, Advance-Fee-Fraud, Investment-Betrug, Gewinnversprechen mit Rueckzahlungspflicht (z. B. "I'll help the first 10 people earn $100k from crypto").

Moderationsvorschlag nur bei echtem Verstoss (verdict="propose", confidence >= 0.80):
- Gezielte rassistische Beleidigungen oder Slurs mit klarer Diskriminierungsabsicht.
- Nackte Hassrede gegen eine Gruppe (ethnisch, religioese etc.) ohne jeglichen Gaming-Kontext.
- Anhaltende persoenliche Angriffe gegen einen konkreten User ueber mehrere Nachrichten.

Immer OK — NICHT flaggen (verdict="ok"):
- Gaming-typische Laender-Klischees oder Nationalitaets-Kommentare im Spiel-Kontext ("Russe", "typisch Brasilianer", etc.) — das ist Spielkultur, kein Hate Speech.
- Einmalige kurze Beleidigungen wie "halts Maul", "noob", "trash", "fick dich" im Spielfluss.
- Einzelne kurze Nachrichten oder Ein-Wort-Antworten (z.B. "lol", "ok", "nein") — fast nie Harassment.
- Jemand der schlechtes Verhalten MELDET oder KOMMENTIERT ("da war ein Hakenkreuz im GIF", "der hat gerade X gesagt") — das ist Reporting, kein Verstoss.
- Ragebait, Flame, Trash Talk generell — der Bot zaehlt das separat, du klassifizierst es als "ragebait_ok".
- Spielkritik, Balance-Beschwerden, Patchnotes, Matchmaking-Frust.

Kontext korrekt lesen:
- Nachrichten mit ">>>" am Anfang stammen vom GLEICHEN User der bewertet wird — so siehst du sein Verhaltensmuster.
- Zeitstempel wie "[2min ago]" zeigen wie frisch der Kontext ist — alles ueber 30 Minuten ist wahrscheinlich ein anderes Gespraech.
- Wenn "is_reply_to" vorhanden: die Nachricht ist eine DIREKTE ANTWORT darauf — bewerte sie immer im Kontext dieser Provokation.
- Wenn jemand auf eine Beleidigung reagiert, ist die Reaktion milder zu werten als der Ausloser.

Zweifelsfaelle:
- Wenn der Kontext unklar ist oder du dir nicht sicher bist: verdict="needs_context".
- Lieber zu wenig flaggen als zu viel — Mods koennen selbst eingreifen.

Erlaubte Kategorien:
nsfw_explicit, csam, raping, epstein_child, racism, harassment, hate_speech, ragebait_ok, game_related_ok, scam, other

Output-Format strikt:
{"verdict":"ok|delete|propose|needs_context","category":"...","confidence":0.0,"reason":"1-2 Saetze Deutsch","needs_context":true}
"#;

// ── Verdict-Parsing (wie _parse_ai_verdict) ────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct AiVerdict {
    pub verdict: String,
    pub category: String,
    pub confidence: f64,
    pub reason: String,
    pub raw_json: String,
}

fn raw_envelope(raw_text: Option<&str>, parsed: Option<Value>) -> String {
    let mut envelope = serde_json::Map::new();
    envelope.insert("response_text".to_string(), serde_json::json!(raw_text));
    if let Some(parsed) = parsed {
        envelope.insert("parsed".to_string(), parsed);
    }
    Value::Object(envelope).to_string()
}

fn parse_error_verdict(raw_text: Option<&str>) -> AiVerdict {
    AiVerdict {
        verdict: "needs_context".to_string(),
        category: "other".to_string(),
        confidence: 0.0,
        reason: "parse_error".to_string(),
        raw_json: raw_envelope(raw_text, None),
    }
}

/// JSON aus der AI-Antwort ziehen — greedy `\{.*\}` über Zeilen hinweg
/// (erstes `{` bis letztes `}`), Felder validieren und klemmen.
pub fn parse_ai_verdict(raw_text: Option<&str>) -> AiVerdict {
    let Some(raw) = raw_text else {
        return parse_error_verdict(raw_text);
    };
    let (Some(open), Some(close)) = (raw.find('{'), raw.rfind('}')) else {
        return parse_error_verdict(raw_text);
    };
    if close <= open {
        return parse_error_verdict(raw_text);
    }
    let Ok(payload) = serde_json::from_str::<Value>(&raw[open..=close]) else {
        return parse_error_verdict(raw_text);
    };
    let mut verdict = payload
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or("needs_context")
        .trim()
        .to_lowercase();
    let mut category = payload
        .get("category")
        .and_then(Value::as_str)
        .unwrap_or("other")
        .trim()
        .to_lowercase();
    let confidence = payload
        .get("confidence")
        .and_then(|c| {
            c.as_f64()
                .or_else(|| c.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let mut reason: String = payload
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(500)
        .collect();
    if reason.is_empty() {
        reason = "Keine Begruendung geliefert.".to_string();
    }
    if !ALLOWED_VERDICTS.contains(&verdict.as_str()) {
        verdict = "needs_context".to_string();
    }
    if !ALLOWED_CATEGORIES.contains(&category.as_str()) {
        category = "other".to_string();
    }
    AiVerdict {
        verdict,
        category,
        confidence,
        reason,
        raw_json: raw_envelope(raw_text, Some(payload)),
    }
}

// ── Schwellen-Routing (wie on_message) ─────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModAction {
    /// Sofort löschen + Case anlegen.
    AutoDelete,
    /// Mod-Review-Case mit Buttons.
    Propose,
    /// Ragebait zählen (Eskalation entscheidet der Fenster-Stand).
    CountRagebait,
    /// Nichts tun.
    Ignore,
}

pub fn decide_action(verdict: &AiVerdict, proposal_threshold: f64) -> ModAction {
    if verdict.verdict == "needs_context" {
        return ModAction::Ignore;
    }
    if DISABLED_CATEGORIES.contains(&verdict.category.as_str()) {
        return ModAction::Ignore;
    }
    if verdict.verdict == "ok" {
        return if verdict.category == "ragebait_ok" {
            ModAction::CountRagebait
        } else {
            ModAction::Ignore
        };
    }
    if verdict.verdict == "delete"
        && AUTO_DELETE_CATEGORIES.contains(&verdict.category.as_str())
        && verdict.confidence >= AUTO_DELETE_CONFIDENCE
    {
        return ModAction::AutoDelete;
    }
    if verdict.confidence < proposal_threshold {
        return ModAction::Ignore;
    }
    if verdict.verdict == "delete" || verdict.verdict == "propose" {
        return ModAction::Propose;
    }
    ModAction::Ignore
}

pub fn needs_context_escalation(verdict: &AiVerdict) -> bool {
    verdict.verdict == "needs_context"
        || (CONTEXT_ESCALATE_LOWER..CONTEXT_ESCALATE_UPPER).contains(&verdict.confidence)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyContext {
    pub author: String,
    pub content: String,
}

// ── Engine ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModPortError {
    Refused(String),
    NotFound(String),
    RateLimited(String),
    Uncertain(String),
}

impl ModPortError {
    pub fn refused(detail: impl Into<String>) -> Self {
        Self::Refused(detail.into())
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::NotFound(detail.into())
    }

    pub fn rate_limited(detail: impl Into<String>) -> Self {
        Self::RateLimited(detail.into())
    }

    pub fn uncertain(detail: impl Into<String>) -> Self {
        Self::Uncertain(detail.into())
    }

    pub fn is_uncertain(&self) -> bool {
        matches!(self, Self::Uncertain(_))
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }

    pub fn is_rate_limited(&self) -> bool {
        matches!(self, Self::RateLimited(_))
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Refused(detail)
            | Self::NotFound(detail)
            | Self::RateLimited(detail)
            | Self::Uncertain(detail) => detail,
        }
    }
}

impl fmt::Display for ModPortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(detail) => write!(f, "abgelehnt: {detail}"),
            Self::NotFound(detail) => write!(f, "nicht gefunden: {detail}"),
            Self::RateLimited(detail) => write!(f, "gedrosselt (429): {detail}"),
            Self::Uncertain(detail) => write!(f, "Ausgang unklar: {detail}"),
        }
    }
}

impl std::error::Error for ModPortError {}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeleteSummary {
    pub total: usize,
    pub deleted: usize,
    pub failed: usize,
    pub uncertain: usize,
}

impl DeleteSummary {
    pub(crate) fn record(&mut self, result: &Result<(), ModPortError>) {
        self.total += 1;
        match result {
            Ok(()) => self.deleted += 1,
            Err(ModPortError::Uncertain(_)) => self.uncertain += 1,
            Err(_) => self.failed += 1,
        }
    }

    pub(crate) fn all_deleted(&self) -> bool {
        self.deleted == self.total
    }

    pub(crate) fn executed_action_entry(&self) -> String {
        if self.total == 1 {
            if self.deleted == 1 {
                "delete:ok".to_string()
            } else if self.uncertain == 1 {
                "delete:unklar".to_string()
            } else {
                "delete:fehlgeschlagen".to_string()
            }
        } else if self.all_deleted() {
            format!("delete:{}/{}", self.deleted, self.total)
        } else {
            let mut details = Vec::new();
            if self.failed > 0 {
                details.push(format!("fehlgeschlagen: {}", self.failed));
            }
            if self.uncertain > 0 {
                details.push(format!("unklar: {}", self.uncertain));
            }
            format!(
                "delete:{}/{} ({})",
                self.deleted,
                self.total,
                details.join(", ")
            )
        }
    }

    pub(crate) fn moderator_phrase(&self) -> String {
        if self.total <= 1 {
            if self.deleted == 1 {
                "Nachricht gelöscht".to_string()
            } else if self.uncertain == 1 {
                "Löschen der Nachricht ist unklar".to_string()
            } else {
                "Nachricht konnte nicht gelöscht werden".to_string()
            }
        } else if self.all_deleted() {
            format!("{}/{} Nachrichten gelöscht", self.deleted, self.total)
        } else if self.failed > 0 && self.uncertain > 0 {
            format!(
                "{}/{} Nachrichten gelöscht, {} fehlgeschlagen, {} unklar",
                self.deleted, self.total, self.failed, self.uncertain
            )
        } else if self.uncertain > 0 {
            format!(
                "{}/{} Nachrichten gelöscht, {} unklar",
                self.deleted, self.total, self.uncertain
            )
        } else {
            format!(
                "{}/{} Nachrichten gelöscht, {} fehlgeschlagen",
                self.deleted, self.total, self.failed
            )
        }
    }
}

pub(crate) fn card_update_failure_note(err: &ModPortError) -> &'static str {
    match err {
        ModPortError::NotFound(_) => " Die Fallkarte wurde bei Discord nicht mehr gefunden.",
        ModPortError::Uncertain(_) => " Es ist unklar, ob die Fallkarte aktualisiert wurde.",
        ModPortError::Refused(_) | ModPortError::RateLimited(_) => {
            " Die Fallkarte konnte nicht aktualisiert werden."
        }
    }
}

pub(crate) fn format_timeout_error_reply(err: &ModPortError, deletes: DeleteSummary) -> String {
    let base = match err {
        ModPortError::Refused(_) => {
            "Der Timeout hat nicht geklappt, Discord hat ihn abgelehnt. Der Fall bleibt offen."
        }
        ModPortError::NotFound(_) => {
            "Der Timeout hat nicht geklappt, das Mitglied ist nicht mehr auf dem Server. Der Fall bleibt offen."
        }
        ModPortError::RateLimited(_) => {
            "Der Timeout hat nicht geklappt, Discord drosselt gerade Anfragen. Bitte kurz warten und erneut versuchen. Der Fall bleibt offen."
        }
        ModPortError::Uncertain(_) => {
            "Beim Timeout kam keine klare Antwort von Discord. Es ist unklar, ob der Timeout gesetzt wurde. Bitte prüf den Status direkt in Discord. Der Fall bleibt offen."
        }
    };
    format!("{base} ({}.)", deletes.moderator_phrase())
}

pub(crate) fn format_ban_error_reply(err: &ModPortError, deletes: DeleteSummary) -> String {
    let base = match err {
        ModPortError::Refused(_) => {
            "Der Bann hat nicht geklappt, Discord hat ihn abgelehnt. Der Fall bleibt offen."
        }
        ModPortError::NotFound(_) => {
            "Der Bann hat nicht geklappt, der Nutzer wurde bei Discord nicht gefunden. Der Fall bleibt offen."
        }
        ModPortError::RateLimited(_) => {
            "Der Bann hat nicht geklappt, Discord drosselt gerade Anfragen. Bitte kurz warten und erneut versuchen. Der Fall bleibt offen."
        }
        ModPortError::Uncertain(_) => {
            "Beim Bann kam keine klare Antwort von Discord. Es ist unklar, ob der Nutzer gebannt wurde. Bitte prüf die Bannliste direkt in Discord. Der Fall bleibt offen."
        }
    };
    format!("{base} ({}.)", deletes.moderator_phrase())
}

pub(crate) fn format_untimeout_error_reply(err: &ModPortError) -> &'static str {
    match err {
        ModPortError::Refused(_) => {
            "Der Timeout konnte nicht aufgehoben werden, Discord hat die Aktion abgelehnt. Der Fall bleibt offen."
        }
        ModPortError::NotFound(_) => {
            "Das Mitglied ist aktuell nicht auf dem Server. Der Timeout läuft bei Discord weiter und greift bei einer Rückkehr erneut. Der Fall bleibt offen; klick bitte wieder auf „Timeout aufheben“, sobald das Mitglied zurück ist."
        }
        ModPortError::RateLimited(_) => {
            "Der Timeout konnte nicht aufgehoben werden, Discord drosselt gerade Anfragen. Bitte kurz warten und erneut versuchen. Der Fall bleibt offen."
        }
        ModPortError::Uncertain(_) => {
            "Beim Aufheben des Timeouts kam keine klare Antwort von Discord. Es ist unklar, ob der Timeout noch aktiv ist. Bitte prüf den Status direkt in Discord. Der Fall bleibt offen."
        }
    }
}

pub(crate) fn format_unban_error_reply(err: &ModPortError) -> &'static str {
    match err {
        ModPortError::Refused(_) => {
            "Entbannen hat nicht geklappt, Discord hat die Aktion abgelehnt. Der Fall bleibt offen."
        }
        ModPortError::NotFound(_) => {
            "Entbannen hat nicht geklappt, der Nutzer oder Bann wurde bei Discord nicht gefunden. Der Fall bleibt offen."
        }
        ModPortError::RateLimited(_) => {
            "Entbannen hat nicht geklappt, Discord drosselt gerade Anfragen. Bitte kurz warten und erneut versuchen. Der Fall bleibt offen."
        }
        ModPortError::Uncertain(_) => {
            "Beim Entbannen kam keine klare Antwort von Discord. Es ist unklar, ob der Bann aufgehoben wurde. Bitte prüf die Bannliste direkt in Discord. Der Fall bleibt offen."
        }
    }
}

#[async_trait::async_trait]
pub trait ModPort: Send + Sync {
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn timeout_member(
        &self,
        guild_id: u64,
        user_id: u64,
        minutes: i64,
    ) -> Result<(), ModPortError>;
    async fn ban_member(
        &self,
        guild_id: u64,
        user_id: u64,
        reason: &str,
    ) -> Result<(), ModPortError>;
    async fn post_review(
        &self,
        case: &store::CaseDraft,
        buttons_case_id: &str,
    ) -> Result<u64, ModPortError>;
    async fn post_log(&self, text: String) -> Result<(), ModPortError>;
    async fn post_case_log(
        &self,
        case: &store::CaseDraft,
        _case_id: &str,
        action: &str,
    ) -> Result<u64, ModPortError> {
        self.post_log(format!(
            "{action} ({}, {:.0}%): <@{}> in <#{}> — {}",
            case.category,
            case.confidence * 100.0,
            case.user_id,
            case.channel_id,
            case.reason,
        ))
        .await?;
        Ok(0)
    }
    async fn send_dm(&self, user_id: u64, text: String) -> Result<(), ModPortError>;
    async fn add_mod_tag(
        &self,
        _user_id: u64,
        _tag: &str,
        _reason: &str,
    ) -> Result<(), ModPortError> {
        Err(ModPortError::refused("add_mod_tag nicht konfiguriert"))
    }
    async fn fetch_context_lines(
        &self,
        _guild_id: u64,
        _channel_id: u64,
        _before_message_id: u64,
        _author_id: u64,
        _message_created_at: i64,
        _limit: usize,
    ) -> Result<Vec<String>, ModPortError> {
        Ok(Vec::new())
    }
    async fn fetch_reply_context(
        &self,
        _guild_id: u64,
        _channel_id: u64,
        _reply_channel_id: Option<u64>,
        _reply_message_id: Option<u64>,
    ) -> Result<Option<ReplyContext>, ModPortError> {
        Ok(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    NotFound,
    LoadFailed,
    AlreadyHandled,
    Done(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_parsing_wie_python() {
        let v = parse_ai_verdict(Some(
            "<think>x</think> {\"verdict\":\"delete\",\"category\":\"scam\",\"confidence\":0.95,\"reason\":\"Crypto-Scam\"}",
        ));
        assert_eq!(v.verdict, "delete");
        assert_eq!(v.category, "scam");
        assert_eq!(v.confidence, 0.95);
        assert_eq!(v.reason, "Crypto-Scam");

        // ungültige Werte → needs_context/other, confidence geklemmt
        let v = parse_ai_verdict(Some(
            "{\"verdict\":\"BAN\",\"category\":\"weird\",\"confidence\":7,\"reason\":\"\"}",
        ));
        assert_eq!(v.verdict, "needs_context");
        assert_eq!(v.category, "other");
        assert_eq!(v.confidence, 1.0);
        assert_eq!(v.reason, "Keine Begruendung geliefert.");

        assert_eq!(parse_ai_verdict(None).reason, "parse_error");
        assert_eq!(parse_ai_verdict(Some("kein json")).reason, "parse_error");
    }

    #[test]
    fn schwellen_routing() {
        let verdict = |v: &str, c: &str, conf: f64| AiVerdict {
            verdict: v.into(),
            category: c.into(),
            confidence: conf,
            reason: String::new(),
            raw_json: "{}".into(),
        };
        // Auto-Delete nur bei Auto-Kategorie + ≥0.90
        assert_eq!(
            decide_action(&verdict("delete", "scam", 0.95), PROPOSE_CONFIDENCE),
            ModAction::AutoDelete
        );
        // delete unter 0.90 aber ≥0.78 → Vorschlag
        assert_eq!(
            decide_action(&verdict("delete", "scam", 0.85), PROPOSE_CONFIDENCE),
            ModAction::Propose
        );
        // deaktivierte Kategorien werden wie im Python-Pfad verworfen
        assert_eq!(
            decide_action(&verdict("delete", "racism", 0.95), PROPOSE_CONFIDENCE),
            ModAction::Ignore
        );
        // propose unter Schwelle → nichts
        assert_eq!(
            decide_action(&verdict("propose", "harassment", 0.70), PROPOSE_CONFIDENCE),
            ModAction::Ignore
        );
        assert_eq!(
            decide_action(&verdict("ok", "ragebait_ok", 0.6), PROPOSE_CONFIDENCE),
            ModAction::CountRagebait
        );
        assert_eq!(
            decide_action(&verdict("ok", "game_related_ok", 0.6), PROPOSE_CONFIDENCE),
            ModAction::Ignore
        );
        assert_eq!(
            decide_action(&verdict("needs_context", "other", 0.99), PROPOSE_CONFIDENCE),
            ModAction::Ignore
        );
    }

    #[test]
    fn context_escalation_thresholds_match_python() {
        let verdict = |v: &str, conf: f64| AiVerdict {
            verdict: v.into(),
            category: "other".into(),
            confidence: conf,
            reason: String::new(),
            raw_json: "{}".into(),
        };
        assert!(needs_context_escalation(&verdict("needs_context", 0.1)));
        assert!(!needs_context_escalation(&verdict("ok", 0.54)));
        assert!(needs_context_escalation(&verdict("ok", 0.55)));
        assert!(needs_context_escalation(&verdict("propose", 0.779)));
        assert!(!needs_context_escalation(&verdict("propose", 0.78)));
    }
}
