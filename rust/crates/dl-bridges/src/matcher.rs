//! Streamer-Link-Matcher — Port von `cogs/twitch/streamer_link_matcher.py`.
//!
//! Gleicht unverknüpfte Twitch-Streamer gegen die Discord-Memberliste ab:
//! Namens-Normalisierung + Fuzzy-Match (difflib-Algorithmus nachgebaut),
//! Score-Entscheidung Auto-Link / Review-Vorschlag (Buttons) / kein Treffer.
//!
//! Bewusste Lücke bis Phase 6: Das AI-Scoring (MiniMax via AIConnector) hängt
//! an dl-ai — bis dahin läuft der Heuristik-Modus, exakt wie das Original
//! ohne verfügbaren AIConnector (nur eindeutige Exakt-Treffer erreichen den
//! Auto-Bereich).

use dl_discord::Scope;
use std::collections::HashMap;
use std::sync::Arc;

use dl_discord::{
    BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter, ModalField, ModalSpec,
};
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::card_action::{
    sanitize_code_span, ActionClaim, ActionGuardState, MSG_CARD_UPDATE_FAILED, MSG_NOT_CONFIGURED,
    MSG_UNAUTHORIZED,
};
pub use crate::matcher_store::{
    Bucket, Change, Claim, LinkState, LinkStore, MemberPrivacy, PgLinkStore, StoreError,
};
use crate::twitch::{DiscordProfileLinkOutcome, LinkResolver, TwitchApiClient};

const MSG_SLM_STATE_UNAVAILABLE: &str =
    "Der gespeicherte Stand ist gerade nicht erreichbar. Es wurde nichts geändert. Bitte versuch es gleich noch einmal.";
const MSG_SCAN_STATE_UNAVAILABLE: &str =
    "Streamer-Abgleich abgebrochen: Der gespeicherte Stand ist nicht erreichbar.";
const MSG_SLM_NOT_TAKEN_OVER: &str =
    "Der alte Stand des Streamer-Abgleichs ist noch nicht übernommen. Es wurde nichts geändert.";
const MSG_SCAN_NOT_TAKEN_OVER: &str =
    "Streamer-Abgleich abgebrochen: Der alte Stand ist noch nicht übernommen.";
const MSG_SLM_LINKED_UNSAVED: &str = "⚠️ Die Verknüpfung steht, aber der Stand konnte nicht gespeichert werden. Der Streamer kann beim nächsten Lauf noch einmal auftauchen.";
const MSG_SLM_OPTED_OUT: &str =
    "Für diese Person ist der Datenschutz-Opt-out aktiv, deshalb wurde nichts verknüpft.";
const CARD_WRITE_ATTEMPTS: u64 = 3;
const MSG_SLM_INVALID_BUTTON: &str = "Dieser Button ist ungültig. Es wurde nichts geändert.";
const MSG_SLM_INVALID_PROPOSAL: &str = "Dieser Vorschlag ist ungültig. Es wurde nichts geändert.";
const MSG_SLM_INVALID_MODAL: &str = "Dieses Formular ist ungültig. Es wurde nichts geändert.";
const MSG_SLM_PROPOSAL_IN_FLIGHT: &str = "Dieser Vorschlag wird bereits bearbeitet.";
const MSG_SLM_PROPOSAL_ALREADY_DONE: &str = "Dieser Vorschlag wurde bereits bearbeitet.";
const MSG_SLM_MANUAL_IN_FLIGHT: &str = "Diese manuelle Verknüpfung läuft bereits.";
const MSG_SLM_MANUAL_ALREADY_DONE: &str = "Dieser Streamer wurde bereits manuell verknüpft.";
const MSG_SLM_MISSING_INPUT: &str =
    "Bitte gib einen Discord-Namen oder eine numerische Discord-ID ein.";
const MSG_SLM_MEMBERS_UNAVAILABLE: &str = "Die Mitgliederliste des Servers konnte gerade nicht geladen werden. Es wurde nichts geändert. Bitte versuch es gleich noch einmal.";
const MSG_SLM_NOT_FOUND: &str =
    "Dieser Streamer wurde im Twitch-Bot nicht gefunden. Es wurde nichts verknüpft.";
const MSG_SLM_REJECTED: &str =
    "Die Verknüpfung wurde vom Twitch-Bot abgelehnt. Es wurde nichts geändert.";
const MSG_SLM_UNKNOWN: &str = "Ob die Verknüpfung geklappt hat, ist nicht bekannt. Der Twitch-Bot hat nicht rechtzeitig oder nicht lesbar geantwortet. Bitte prüfe den Streamer im Dashboard, bevor du es noch einmal versuchst.";

fn state_message(err: &StoreError) -> &'static str {
    match err {
        StoreError::NotTakenOver => MSG_SLM_NOT_TAKEN_OVER,
        _ => MSG_SLM_STATE_UNAVAILABLE,
    }
}

fn scan_state_message(err: &StoreError) -> &'static str {
    match err {
        StoreError::NotTakenOver => MSG_SCAN_NOT_TAKEN_OVER,
        _ => MSG_SCAN_STATE_UNAVAILABLE,
    }
}

fn manual_guard_key(login_key: &str) -> String {
    format!("manual:{login_key}")
}

#[derive(Debug, Clone)]
struct MatcherCompleted {
    member_id: Option<u64>,
    channel_id: Option<u64>,
    message_id: Option<u64>,
    status: String,
    color: u32,
}

pub const DEFAULT_NOTIFY_CHANNEL_ID: u64 = 1374364800817303632;
pub const DEFAULT_STREAMER_ROLE_ID: u64 = 1313624729466441769;
pub const DEFAULT_GUILD_ID: u64 = 1289721245281292288;
pub const REVIEW_PREFIX: &str = "slm:";

// ── Pure Funktionen (Referenzwerte aus CPython in den Tests) ───────────────

fn leet(ch: char) -> char {
    match ch {
        '0' => 'o',
        '1' => 'i',
        '3' => 'e',
        '4' => 'a',
        '5' => 's',
        '7' => 't',
        '$' => 's',
        '@' => 'a',
        '8' => 'b',
        other => other,
    }
}

fn deaccent(value: &str) -> String {
    // NFKD + ASCII-Filter wie `unicodedata.normalize("NFKD", …).encode("ascii","ignore")`
    value.nfkd().filter(char::is_ascii).collect()
}

fn tokens(value: &str) -> Vec<String> {
    let base: String = deaccent(value).to_lowercase().chars().map(leet).collect();
    let raw: Vec<String> = base
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    let kept: Vec<String> = raw
        .iter()
        .filter(|t| !PY_AFFIXES.contains(&t.as_str()))
        .cloned()
        .collect();
    if kept.is_empty() {
        raw
    } else {
        kept
    }
}

/// Affixe EXAKT wie das Python-Set (ohne die x/xx-Erweiterung oben — siehe Test).
const PY_AFFIXES: [&str; 16] = [
    "ttv", "live", "twitch", "stream", "streams", "streamer", "yt", "youtube", "tv", "official",
    "real", "the", "its", "im", "iam", "gg",
];

/// Normalisiert einen Namen zum Vergleichs-Schlüssel.
pub fn norm_key(value: &str) -> String {
    tokens(value).join("")
}

/// difflib `SequenceMatcher.ratio()` (Ratcliff/Obershelp): 2·M / (len(a)+len(b)).
pub fn similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    let matches = matched_len(a.as_bytes(), b.as_bytes());
    2.0 * matches as f64 / (a.len() + b.len()) as f64
}

fn matched_len(a: &[u8], b: &[u8]) -> usize {
    if a.is_empty() || b.is_empty() {
        return 0;
    }
    let (i, j, k) = longest_match(a, b);
    if k == 0 {
        return 0;
    }
    k + matched_len(&a[..i], &b[..j]) + matched_len(&a[i + k..], &b[j + k..])
}

fn longest_match(a: &[u8], b: &[u8]) -> (usize, usize, usize) {
    let mut best = (0usize, 0usize, 0usize);
    let mut j2len = vec![0usize; b.len() + 1];
    for (i, &byte_a) in a.iter().enumerate() {
        let mut new = vec![0usize; b.len() + 1];
        for (j, &byte_b) in b.iter().enumerate() {
            if byte_a == byte_b {
                let k = j2len[j] + 1;
                new[j + 1] = k;
                if k > best.2 {
                    best = (i + 1 - k, j + 1 - k, k);
                }
            }
        }
        j2len = new;
    }
    best
}

/// Konservativer Score ohne AI (nur exakte Unikate erreichen Auto-Bereich).
pub fn fallback_score(ratio: f64, exact_unique: bool) -> i64 {
    if exact_unique && ratio >= 0.999 {
        return 92;
    }
    if ratio >= 0.93 {
        return 80;
    }
    if ratio >= 0.82 {
        return 72;
    }
    dl_core::pyfloat::py_round(ratio * 70.0, 0) as i64
}

/// `{"score":..,"reason":..}` aus der AI-Antwort (inkl. <think>-Strip).
pub fn parse_ai_score(text: Option<&str>) -> (Option<i64>, String) {
    let Some(text) = text else {
        return (None, String::new());
    };
    // <think>…</think> entfernen (case-insensitive)
    let lower = text.to_lowercase();
    let cleaned = match (lower.find("<think>"), lower.find("</think>")) {
        (Some(start), Some(end)) if end > start => {
            format!("{}{}", &text[..start], &text[end + "</think>".len()..])
        }
        _ => text.to_string(),
    };
    // erstes minimales {…}
    let Some(open) = cleaned.find('{') else {
        return (None, String::new());
    };
    let Some(close_rel) = cleaned[open..].find('}') else {
        return (None, String::new());
    };
    let candidate = &cleaned[open..=open + close_rel];
    let Ok(data) = serde_json::from_str::<Value>(candidate) else {
        return (None, String::new());
    };
    let reason: String = data
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .chars()
        .take(300)
        .collect();
    let score = data.get("score").and_then(|raw| match raw {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    });
    match score {
        Some(score) => (
            Some((dl_core::pyfloat::py_round(score, 0) as i64).clamp(0, 100)),
            reason,
        ),
        None => (None, reason),
    }
}

// ── Ports (testbar ohne Discord) ───────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct MemberLite {
    pub user_id: u64,
    pub name: String,
    pub global_name: Option<String>,
    pub nick: Option<String>,
    pub is_bot: bool,
}

impl MemberLite {
    pub fn display(&self) -> &str {
        self.global_name.as_deref().unwrap_or(&self.name)
    }
}

#[async_trait::async_trait]
pub trait GuildPort: Send + Sync {
    /// Alle Member der Guild (gechunkt) — None wenn Guild unbekannt.
    async fn members(&self, guild_id: u64) -> Option<Vec<MemberLite>>;
}

#[async_trait::async_trait]
pub trait Notifier: Send + Sync {
    /// Embed (+ optionale Components) in den Ops-Kanal → (channel_id, message_id).
    async fn notify(&self, embed: Value, components: Option<Value>) -> Option<(u64, u64)>;
    async fn finalize_review(
        &self,
        channel_id: u64,
        message_id: u64,
        status: String,
        color: u32,
    ) -> bool;
    /// Klartext-Antwort (für die !twitch_link_*-Kommandos).
    async fn send_text(&self, channel_id: u64, text: String);
}

/// AI-Bewertung — bis dl-ai (Phase 6) liefert der Default None → Heuristik.
#[async_trait::async_trait]
pub trait AiScorer: Send + Sync {
    fn is_available(&self) -> bool {
        true
    }

    async fn score(&self, login: &str, member: &MemberLite, ratio: f64) -> (Option<i64>, String);
}

pub struct NoAi;

#[async_trait::async_trait]
impl AiScorer for NoAi {
    fn is_available(&self) -> bool {
        false
    }

    async fn score(
        &self,
        _login: &str,
        _member: &MemberLite,
        _ratio: f64,
    ) -> (Option<i64>, String) {
        (None, String::new())
    }
}

// ── Matcher ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct MatcherConfig {
    pub enabled: bool,
    pub notify_channel_id: u64,
    pub role_id: u64,
    pub guild_id: u64,
    pub auto_threshold: i64,
    pub review_threshold: i64,
    pub fuzzy_floor: f64,
    pub max_ai_per_scan: u64,
    pub scan_interval_hours: u64,
    pub ai_provider: String,
}

impl MatcherConfig {
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let get = |key: &str| {
            lookup(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let int = |key: &str, default: i64| {
            get(key)
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(default)
        };
        Self {
            enabled: get("STREAMER_LINK_ENABLED")
                .map(|v| matches!(v.to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
                .unwrap_or(true),
            notify_channel_id: int(
                "STREAMER_LINK_NOTIFY_CHANNEL_ID",
                DEFAULT_NOTIFY_CHANNEL_ID as i64,
            ) as u64,
            role_id: int("STREAMER_ROLE_ID", DEFAULT_STREAMER_ROLE_ID as i64) as u64,
            guild_id: get("STREAMER_GUILD_ID")
                .or_else(|| get("MAIN_GUILD_ID"))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(DEFAULT_GUILD_ID),
            auto_threshold: int("STREAMER_LINK_AUTO_THRESHOLD", 90),
            review_threshold: int("STREAMER_LINK_REVIEW_THRESHOLD", 70),
            fuzzy_floor: get("STREAMER_LINK_FUZZY_FLOOR")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.62),
            max_ai_per_scan: int("STREAMER_LINK_MAX_AI_PER_SCAN", 40).max(0) as u64,
            scan_interval_hours: int("STREAMER_LINK_SCAN_INTERVAL_HOURS", 6).max(0) as u64,
            ai_provider: get("STREAMER_LINK_AI_PROVIDER")
                .unwrap_or_else(|| "minimax".to_string())
                .to_ascii_lowercase(),
        }
    }
}

type ExactIndex<'m> = HashMap<String, Vec<&'m MemberLite>>;
type BucketIndex<'m> = HashMap<String, Vec<(String, &'m MemberLite)>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOutcome {
    AutoLinked { discord_user_id: u64 },
    Review { discord_user_id: u64 },
    NoMatch,
    Failed,
    SendFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardResult {
    Posted,
    SendFailed,
    Skipped,
    StoreFailed,
}

fn set_outcome(stats: &mut ScanStats, outcome: ScanOutcome) {
    if let Some(entry) = stats.new_streamers.last_mut() {
        entry.outcome = outcome;
    }
}

fn drop_entry(stats: &mut ScanStats) {
    stats.checked = stats.checked.saturating_sub(1);
    stats.new_streamers.pop();
}

fn apply_card(stats: &mut ScanStats, card: CardResult, posted: ScanOutcome) -> bool {
    match card {
        CardResult::Posted => {
            if posted == ScanOutcome::NoMatch {
                stats.skipped += 1;
            } else {
                stats.review += 1;
            }
            set_outcome(stats, posted);
        }
        CardResult::SendFailed => {
            stats.errors += 1;
            set_outcome(stats, ScanOutcome::SendFailed);
        }
        CardResult::Skipped => drop_entry(stats),
        CardResult::StoreFailed => {
            stats.errors += 1;
            drop_entry(stats);
            return false;
        }
    }
    true
}

/// Ein in diesem Lauf erstmals geprüfter Streamer samt Ergebnis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntryResult {
    pub login: String,
    pub outcome: ScanOutcome,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ScanStats {
    pub checked: u64,
    pub auto: u64,
    pub review: u64,
    pub skipped: u64,
    pub errors: u64,
    pub ai_calls: u64,
    /// Alle in diesem Lauf erstmals geprüften Streamer mit Ausgang (Summary-Embed).
    pub new_streamers: Vec<ScanEntryResult>,
}

pub struct Matcher {
    pub config: MatcherConfig,
    pub client: Arc<TwitchApiClient>,
    pub guild: Arc<dyn GuildPort>,
    pub notifier: Arc<dyn Notifier>,
    pub scorer: Arc<dyn AiScorer>,
    store: Arc<dyn LinkStore>,
    intents: Arc<dyn LinkResolver>,
    scan_lock: tokio::sync::Mutex<()>,
    action_guard: Arc<ActionGuardState<String, MatcherCompleted>>,
}

impl Matcher {
    pub fn new(
        config: MatcherConfig,
        client: Arc<TwitchApiClient>,
        guild: Arc<dyn GuildPort>,
        notifier: Arc<dyn Notifier>,
        scorer: Arc<dyn AiScorer>,
        store: Arc<dyn LinkStore>,
        intents: Arc<dyn LinkResolver>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            client,
            guild,
            notifier,
            scorer,
            store,
            intents,
            scan_lock: tokio::sync::Mutex::new(()),
            action_guard: ActionGuardState::new(),
        })
    }

    pub async fn log_loaded_state(&self) {
        if let Ok(state) = self.load_state().await {
            tracing::info!(
                processed = state.processed.len(),
                pending = state.pending.len(),
                manual_pending = state.manual_pending.len(),
                "Matcher: gespeicherter Stand geladen"
            );
        }
    }

    async fn load_state(&self) -> Result<LinkState, StoreError> {
        self.store.load().await.inspect_err(|err| match err {
            StoreError::NotTakenOver => tracing::warn!(
                "Matcher: alter Stand noch nicht übernommen, es wird nichts verarbeitet (dl-central-migrate --import-streamer-link-state <Datei> oder --init-streamer-link-state)"
            ),
            err => tracing::error!(%err, "Matcher: gespeicherter Stand nicht lesbar"),
        })
    }

    async fn persist(&self, changes: &[Change]) -> bool {
        self.store
            .apply(changes)
            .await
            .inspect_err(
                |err| tracing::error!(%err, "Matcher: Stand konnte nicht gespeichert werden"),
            )
            .is_ok()
    }

    async fn claim(&self, login: &str, changes: &[Change]) -> Result<Claim, StoreError> {
        self.store.claim(login, changes).await.inspect_err(
            |err| tracing::error!(%err, "Matcher: Stand konnte nicht gespeichert werden"),
        )
    }

    async fn reopen_login(&self, login: &str) -> Result<(), StoreError> {
        self.store.reopen(login).await.inspect_err(
            |err| tracing::error!(%err, "Matcher: Streamer konnte nicht wieder geöffnet werden"),
        )
    }

    async fn remember_card(&self, bucket: Bucket, key: &str, channel_id: u64, message_id: u64) {
        for attempt in 1..=CARD_WRITE_ATTEMPTS {
            let Err(err) = self
                .store
                .set_card(bucket, key, channel_id, message_id)
                .await
            else {
                return;
            };
            tracing::error!(%err, attempt, "Matcher: Karten-ID konnte nicht gespeichert werden");
            if attempt < CARD_WRITE_ATTEMPTS {
                tokio::time::sleep(std::time::Duration::from_millis(100 * attempt)).await;
            }
        }
    }

    async fn opted_out(&self, user_id: u64) -> Result<bool, StoreError> {
        let hidden = self
            .store
            .hidden_members(&[user_id])
            .await
            .inspect_err(|err| tracing::error!(%err, "Matcher: Privacy-Stand nicht lesbar"))?;
        Ok(hidden.contains(&user_id))
    }

    async fn still_open(&self, login: &str, user_id: u64) -> Result<bool, StoreError> {
        if self.load_state().await?.is_handled(login) {
            return Ok(false);
        }
        Ok(!self.opted_out(user_id).await?)
    }

    pub fn scan_running(&self) -> bool {
        self.scan_lock.try_lock().is_err()
    }

    /// Member-Index: exakte Schlüssel + 2-Zeichen-Buckets fürs Fuzzy-Matching.
    fn build_index(members: &[MemberLite]) -> (ExactIndex<'_>, BucketIndex<'_>) {
        let mut exact: HashMap<String, Vec<&MemberLite>> = HashMap::new();
        let mut bucket: HashMap<String, Vec<(String, &MemberLite)>> = HashMap::new();
        for member in members.iter().filter(|m| !m.is_bot) {
            let mut keys: Vec<String> = vec![
                norm_key(&member.name),
                norm_key(member.global_name.as_deref().unwrap_or("")),
                norm_key(member.nick.as_deref().unwrap_or("")),
            ];
            keys.sort();
            keys.dedup();
            for key in keys.into_iter().filter(|k| !k.is_empty()) {
                let prefix: String = key.chars().take(2).collect();
                exact.entry(key.clone()).or_default().push(member);
                bucket.entry(prefix).or_default().push((key, member));
            }
        }
        (exact, bucket)
    }

    fn best_member<'m>(
        login_key: &str,
        exact: &ExactIndex<'m>,
        bucket: &BucketIndex<'m>,
    ) -> (Option<&'m MemberLite>, f64, bool) {
        if let Some(members) = exact.get(login_key) {
            return (members.first().copied(), 1.0, members.len() == 1);
        }
        let prefix: String = login_key.chars().take(2).collect();
        let mut best: (Option<&MemberLite>, f64) = (None, 0.0);
        if let Some(candidates) = bucket.get(&prefix) {
            for (key, member) in candidates {
                let ratio = similarity(login_key, key);
                if ratio > best.1 {
                    best = (Some(member), ratio);
                }
            }
        }
        (best.0, best.1, false)
    }

    pub async fn run_scan(self: &Arc<Self>, trigger: &str) -> ScanStats {
        self.run_scan_inner(trigger, false).await
    }

    /// Wie [`Self::run_scan`], schweigt aber bei einem Lauf ohne neuen Streamer
    /// und ohne Fehler (der 6h-Loop soll den Kanal nicht mit Nullen fluten).
    pub async fn run_scan_quiet(self: &Arc<Self>, trigger: &str) -> ScanStats {
        self.run_scan_inner(trigger, true).await
    }

    async fn run_scan_inner(self: &Arc<Self>, trigger: &str, quiet_when_empty: bool) -> ScanStats {
        let _guard = self.scan_lock.lock().await;
        let mut stats = ScanStats::default();
        if !self.config.enabled {
            return stats;
        }

        let Some(members) = self.guild.members(self.config.guild_id).await else {
            self.notifier
                .notify(
                    error_embed("Keine Guild gefunden – Abgleich abgebrochen."),
                    None,
                )
                .await;
            return stats;
        };

        let candidates = match self.client.link_candidates().await {
            Ok(candidates) => candidates,
            Err(err) => {
                tracing::error!(%err, "Matcher: Kandidaten-Abruf fehlgeschlagen");
                self.notifier
                    .notify(
                        error_embed("Konnte unverknüpfte Streamer nicht laden (interne API)."),
                        None,
                    )
                    .await;
                stats.errors += 1;
                return stats;
            }
        };

        if let Err(err) = self.load_state().await {
            self.notifier
                .notify(error_embed(scan_state_message(&err)), None)
                .await;
            stats.errors += 1;
            return stats;
        }
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

        let (exact, bucket) = Self::build_index(&members);
        let mut used_member_ids: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let ai_available = self.scorer.is_available();

        for entry in &candidates {
            let login = entry
                .get("twitch_login")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_lowercase();
            if login.is_empty() || !seen.insert(login.clone()) {
                continue;
            }
            match self.load_state().await {
                Ok(state) if state.is_handled(&login) => continue,
                Ok(_) => {}
                Err(_) => {
                    stats.errors += 1;
                    break;
                }
            }
            stats.checked += 1;
            stats.new_streamers.push(ScanEntryResult {
                login: login.clone(),
                outcome: ScanOutcome::NoMatch,
            });
            let is_monitored = entry
                .get("is_monitored_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let login_key = norm_key(&login);
            if login_key.is_empty() {
                if !self
                    .mark_no_match(&mut stats, &login, "leerer Schlüssel")
                    .await
                {
                    break;
                }
                continue;
            }

            let (member, ratio, exact_unique) = Self::best_member(&login_key, &exact, &bucket);
            let Some(member) = member.filter(|_| ratio >= self.config.fuzzy_floor) else {
                let reason = format!("kein Member (beste Ähnlichkeit {ratio:.2})");
                let card = self.post_manual_link_prompt(&login, &reason).await;
                if !apply_card(&mut stats, card, ScanOutcome::NoMatch) {
                    break;
                }
                continue;
            };
            if used_member_ids.contains(&member.user_id) {
                if !self
                    .mark_no_match(&mut stats, &login, "Member-Kollision im Lauf")
                    .await
                {
                    break;
                }
                continue;
            }

            if ai_available && stats.ai_calls >= self.config.max_ai_per_scan {
                drop_entry(&mut stats);
                break;
            }

            match self.opted_out(member.user_id).await {
                Ok(false) => {}
                Ok(true) => {
                    let card = self.post_manual_link_prompt(&login, "kein Member").await;
                    if !apply_card(&mut stats, card, ScanOutcome::NoMatch) {
                        break;
                    }
                    continue;
                }
                Err(_) => {
                    drop_entry(&mut stats);
                    stats.errors += 1;
                    break;
                }
            }

            let (ai_score, ai_reason) = if ai_available {
                self.scorer.score(&login, member, ratio).await
            } else {
                (None, String::new())
            };
            if ai_score.is_some() {
                stats.ai_calls += 1;
            }
            let (score, reason) = match ai_score {
                Some(score) => (score, ai_reason),
                None => (
                    fallback_score(ratio, exact_unique),
                    if ai_reason.is_empty() {
                        format!("Heuristik (Ähnlichkeit {ratio:.2})")
                    } else {
                        ai_reason
                    },
                ),
            };

            match self.still_open(&login, member.user_id).await {
                Ok(true) => {}
                Ok(false) => {
                    drop_entry(&mut stats);
                    continue;
                }
                Err(_) => {
                    drop_entry(&mut stats);
                    stats.errors += 1;
                    break;
                }
            }

            let can_auto = score >= self.config.auto_threshold && !is_monitored;
            if can_auto {
                let Some((linked, saved)) = self.auto_link(&login, member, score, &reason).await
                else {
                    drop_entry(&mut stats);
                    continue;
                };
                if linked {
                    used_member_ids.insert(member.user_id);
                    stats.auto += 1;
                    set_outcome(
                        &mut stats,
                        ScanOutcome::AutoLinked {
                            discord_user_id: member.user_id,
                        },
                    );
                } else {
                    stats.errors += 1;
                    set_outcome(&mut stats, ScanOutcome::Failed);
                }
                if !saved {
                    stats.errors += 1;
                    break;
                }
            } else if score >= self.config.review_threshold {
                let card = self
                    .post_review(&login, entry, member, score, &reason, is_monitored)
                    .await;
                if card == CardResult::Posted {
                    used_member_ids.insert(member.user_id);
                }
                let posted = ScanOutcome::Review {
                    discord_user_id: member.user_id,
                };
                if !apply_card(&mut stats, card, posted) {
                    break;
                }
            } else {
                let reason = format!("Score {score} < {}", self.config.review_threshold);
                let card = self.post_manual_link_prompt(&login, &reason).await;
                if !apply_card(&mut stats, card, ScanOutcome::NoMatch) {
                    break;
                }
            }
        }

        let nothing_happened = stats.new_streamers.is_empty() && stats.errors == 0;
        if !(quiet_when_empty && nothing_happened) {
            self.notifier
                .notify(summary_embed(&stats, trigger), None)
                .await;
        }
        stats
    }

    async fn mark_no_match(&self, stats: &mut ScanStats, login: &str, reason: &str) -> bool {
        let mark = Change::mark(login, "no_match", json!({ "reason": reason }));
        match self.claim(login, &[mark]).await {
            Ok(Claim::Stored) => stats.skipped += 1,
            Ok(Claim::Handled | Claim::MemberHidden) => drop_entry(stats),
            Err(_) => {
                drop_entry(stats);
                stats.errors += 1;
                return false;
            }
        }
        true
    }

    async fn auto_link(
        &self,
        login: &str,
        member: &MemberLite,
        score: i64,
        reason: &str,
    ) -> Option<(bool, bool)> {
        let (outcome, _) = self
            .client
            .link_discord_profile_checked(
                self.store.as_ref(),
                self.intents.as_ref(),
                login,
                member.user_id,
                member.display(),
                chrono::Utc::now().timestamp(),
            )
            .await;
        match outcome {
            DiscordProfileLinkOutcome::Done => {}
            DiscordProfileLinkOutcome::OptedOut => {
                tracing::warn!(
                    login,
                    "Matcher: Auto-Link wegen Datenschutz nicht ausgeführt"
                );
                return None;
            }
            DiscordProfileLinkOutcome::PrivacyUnavailable { detail } => {
                tracing::error!(%detail, login, "Matcher: Privacy-Stand nicht lesbar");
                return Some((false, true));
            }
            outcome => {
                tracing::error!(
                    ?outcome,
                    login,
                    user_id = member.user_id,
                    "Matcher: Auto-Link fehlgeschlagen"
                );
                let text = match outcome {
                    DiscordProfileLinkOutcome::NotFound => format!(
                        "Auto-Link für **{login}** → <@{}> nicht ausgeführt: Streamer im Twitch-Bot nicht gefunden.",
                        member.user_id
                    ),
                    DiscordProfileLinkOutcome::Unauthorized => format!(
                        "Auto-Link für **{login}** → <@{}> fehlgeschlagen: interne Anmeldung am Twitch-Bot abgelehnt.",
                        member.user_id
                    ),
                    DiscordProfileLinkOutcome::Rejected { .. } => format!(
                        "Auto-Link für **{login}** → <@{}> wurde vom Twitch-Bot abgelehnt.",
                        member.user_id
                    ),
                    DiscordProfileLinkOutcome::Unknown { .. }
                    | DiscordProfileLinkOutcome::Done
                    | DiscordProfileLinkOutcome::OptedOut
                    | DiscordProfileLinkOutcome::PrivacyUnavailable { .. } => format!(
                        "Auto-Link für **{login}** → <@{}>: Ausgang unbekannt (Twitch-Bot hat nicht rechtzeitig oder nicht lesbar geantwortet). Bitte im Dashboard prüfen.",
                        member.user_id
                    ),
                };
                self.notifier.notify(error_embed(&text), None).await;
                return Some((false, true));
            }
        }
        let role_note = "Die Streamer-Rolle folgt automatisch deiner Bot-Einbindung.";
        let mark = Change::mark(
            login,
            "auto_linked",
            json!({"discord_user_id": member.user_id.to_string(), "score": score}),
        );
        let saved = self.claim(login, &[mark]).await.is_ok();
        let hint = if saved {
            String::new()
        } else {
            format!("\n{MSG_SLM_LINKED_UNSAVED}")
        };
        let embed = json!({
            "title": "✅ Auto-verknüpft",
            "description": format!(
                "**Twitch:** `{login}`\n**Discord:** <@{}> (`{}`)\n**Wahrscheinlichkeit:** {score}%\n**Grund:** {reason}\n{role_note}{hint}",
                member.user_id, member.name
            ),
            "color": 0x2ECC71,
        });
        self.notifier.notify(embed, None).await;
        Some((true, saved))
    }

    async fn post_review(
        &self,
        login: &str,
        entry: &Value,
        member: &MemberLite,
        score: i64,
        reason: &str,
        monitored: bool,
    ) -> CardResult {
        let token = hex::encode(rand::random::<[u8; 8]>());
        let note = if monitored {
            "\n*(nur überwachter Kanal – nie automatisch)*"
        } else {
            ""
        };
        let embed = json!({
            "title": "❓ Möglicher Streamer-Match",
            "description": format!(
                "**Twitch:** `{login}`\n**Discord:** <@{}> (`{}`)\n**Wahrscheinlichkeit:** {score}%\n**Grund:** {reason}{note}",
                member.user_id, member.name
            ),
            "color": 0xF1C40F,
        });
        let components = json!([{ "type": 1, "components": [
            { "type": 2, "style": 3, "label": "Verknüpfen", "custom_id": format!("slm:link:{token}") },
            { "type": 2, "style": 4, "label": "Ablehnen", "custom_id": format!("slm:reject:{token}") },
        ]}]);
        let mut record = Map::new();
        record.insert("login".into(), json!(login));
        record.insert(
            "twitch_user_id".into(),
            json!(entry
                .get("twitch_user_id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default()),
        );
        record.insert("discord_user_id".into(), json!(member.user_id.to_string()));
        record.insert(
            "discord_display_name".into(),
            json!(member.display().to_string()),
        );
        record.insert("score".into(), json!(score));
        record.insert("reason".into(), json!(reason));
        record.insert("message_id".into(), Value::Null);
        record.insert("channel_id".into(), Value::Null);

        let _claim = self.action_guard.try_claim(format!("pending:{token}"));
        let proposal = Change::Put {
            bucket: Bucket::Pending,
            key: token.clone(),
            record: Value::Object(record),
        };
        match self.claim(login, &[proposal]).await {
            Ok(Claim::Stored) => {}
            Ok(Claim::Handled | Claim::MemberHidden) => return CardResult::Skipped,
            Err(_) => return CardResult::StoreFailed,
        }
        let Some((channel_id, message_id)) = self.notifier.notify(embed, Some(components)).await
        else {
            return CardResult::SendFailed;
        };
        self.remember_card(Bucket::Pending, &token, channel_id, message_id)
            .await;
        CardResult::Posted
    }

    async fn finalize_completed_card(&self, key: &str, completed: &MatcherCompleted) -> bool {
        if let Some(member_id) = completed.member_id {
            if !matches!(self.opted_out(member_id).await, Ok(false)) {
                return false;
            }
        }
        let Some((channel_id, message_id)) = completed.channel_id.zip(completed.message_id) else {
            return false;
        };
        let ok = self
            .notifier
            .finalize_review(
                channel_id,
                message_id,
                completed.status.clone(),
                completed.color,
            )
            .await;
        if ok {
            self.action_guard
                .mark_card_updated(&key.to_string(), Some(message_id));
        }
        ok
    }

    pub async fn confirm_pending(
        &self,
        token: &str,
        approve: bool,
        moderator: &str,
    ) -> BridgeReply {
        let token = token.trim();
        if token.is_empty() {
            return BridgeReply::ephemeral_text(MSG_SLM_INVALID_BUTTON);
        }
        let guard_key = format!("pending:{token}");
        let mut guard = match self.action_guard.try_claim(guard_key.clone()) {
            ActionClaim::Acquired(guard) => guard,
            ActionClaim::AlreadyInFlight => {
                return BridgeReply::ephemeral_text(MSG_SLM_PROPOSAL_IN_FLIGHT);
            }
            ActionClaim::AlreadyCompleted(done) => {
                let mut text = MSG_SLM_PROPOSAL_ALREADY_DONE.to_string();
                if done.needs_card_update(done.value.message_id)
                    && !self.finalize_completed_card(&guard_key, &done.value).await
                {
                    text.push('\n');
                    text.push_str(MSG_CARD_UPDATE_FAILED);
                }
                return BridgeReply::ephemeral_text(text);
            }
        };

        let state = match self.load_state().await {
            Ok(state) => state,
            Err(err) => return BridgeReply::ephemeral_text(state_message(&err)),
        };
        let Some(record) = state.pending.get(token).cloned() else {
            return BridgeReply::ephemeral_text("Dieser Vorschlag ist nicht mehr offen.");
        };
        let login = record
            .get("login")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let Some(login) = login else {
            return BridgeReply::ephemeral_text(MSG_SLM_INVALID_PROPOSAL);
        };
        let channel_id = record.get("channel_id").and_then(Value::as_u64);
        let message_id = record.get("message_id").and_then(Value::as_u64);

        if !approve {
            let status = format!("❌ Abgelehnt von {moderator} – **{login}**");
            let completed = MatcherCompleted {
                member_id: None,
                channel_id,
                message_id,
                status,
                color: 0x95A5A6,
            };
            let changes = [
                Change::Delete {
                    bucket: Bucket::Pending,
                    key: token.to_string(),
                },
                Change::mark(&login, "rejected", json!({"by": moderator})),
            ];
            if !self.persist(&changes).await {
                return BridgeReply::ephemeral_text(MSG_SLM_STATE_UNAVAILABLE);
            }
            guard.mark_completed(completed.clone());
            let mut text = format!("Abgelehnt: {login}");
            if !self.finalize_completed_card(&guard_key, &completed).await {
                text.push('\n');
                text.push_str(MSG_CARD_UPDATE_FAILED);
            }
            return BridgeReply::ephemeral_text(text);
        }

        let Some(user_id) = record
            .get("discord_user_id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|id| *id > 0)
        else {
            return BridgeReply::ephemeral_text(MSG_SLM_INVALID_PROPOSAL);
        };
        let display_name = record
            .get("discord_display_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        match self.opted_out(user_id).await {
            Ok(false) => {}
            Ok(true) => return BridgeReply::ephemeral_text(MSG_SLM_OPTED_OUT),
            Err(err) => return BridgeReply::ephemeral_text(state_message(&err)),
        }

        let (outcome, _) = self
            .client
            .link_discord_profile_checked(
                self.store.as_ref(),
                self.intents.as_ref(),
                &login,
                user_id,
                &display_name,
                chrono::Utc::now().timestamp(),
            )
            .await;
        match outcome {
            DiscordProfileLinkOutcome::OptedOut => {
                return BridgeReply::ephemeral_text(MSG_SLM_OPTED_OUT);
            }
            DiscordProfileLinkOutcome::PrivacyUnavailable { detail } => {
                tracing::error!(%detail, "Matcher: Privacy-Stand nicht lesbar");
                return BridgeReply::ephemeral_text(MSG_SLM_STATE_UNAVAILABLE);
            }
            DiscordProfileLinkOutcome::Done => {}
            DiscordProfileLinkOutcome::NotFound => {
                tracing::warn!(login = %login, user_id, result = "not_found", "Matcher: Streamer im Twitch-Bot nicht gefunden");
                return BridgeReply::ephemeral_text(MSG_SLM_NOT_FOUND);
            }
            DiscordProfileLinkOutcome::Unauthorized => {
                tracing::error!(login = %login, user_id, result = "unauthorized", "Matcher: Twitch-API-Anmeldung abgelehnt");
                return BridgeReply::ephemeral_text(MSG_UNAUTHORIZED);
            }
            DiscordProfileLinkOutcome::Rejected { status, detail } => {
                tracing::warn!(login = %login, user_id, status, %detail, result = "rejected", "Matcher: Verknüpfung abgelehnt");
                return BridgeReply::ephemeral_text(MSG_SLM_REJECTED);
            }
            DiscordProfileLinkOutcome::Unknown { detail } => {
                tracing::warn!(login = %login, user_id, %detail, result = "unknown", "Matcher: Ausgang der Verknüpfung unbekannt");
                return BridgeReply::ephemeral_text(MSG_SLM_UNKNOWN);
            }
        }

        let role_note = "Die Streamer-Rolle folgt automatisch deiner Bot-Einbindung.";
        let status =
            format!("✅ Bestätigt von {moderator} – **{login}** → <@{user_id}>. {role_note}");
        let completed = MatcherCompleted {
            member_id: Some(user_id),
            channel_id,
            message_id,
            status,
            color: 0x2ECC71,
        };
        guard.mark_completed(completed.clone());
        let saved = self
            .persist(&[
                Change::Delete {
                    bucket: Bucket::Pending,
                    key: token.to_string(),
                },
                Change::mark(
                    &login,
                    "linked",
                    json!({"discord_user_id": user_id.to_string(), "by": moderator}),
                ),
            ])
            .await;
        let mut text = format!("Verknüpft: {login}");
        if !saved {
            text.push('\n');
            text.push_str(MSG_SLM_LINKED_UNSAVED);
        }
        if !self.finalize_completed_card(&guard_key, &completed).await {
            text.push('\n');
            text.push_str(MSG_CARD_UPDATE_FAILED);
        }
        BridgeReply::ephemeral_text(text)
    }

    async fn post_manual_link_prompt(self: &Arc<Self>, login: &str, reason: &str) -> CardResult {
        let embed = json!({
            "title": "🔗 Kein Discord-Match",
            "description": format!(
                "**Twitch:** `{login}`\nKein Discord-Account automatisch gefunden.\nDiscord-Name oder numerische ID eingeben, um manuell zu verknüpfen."
            ),
            "color": 0xE67E22u32,
        });
        let components = json!([{ "type": 1, "components": [{
            "type": 2,
            "style": 1,
            "label": "Discord eingeben",
            "custom_id": format!("slm:manual:{login}"),
        }]}]);
        let key = login.to_lowercase();
        let changes = [
            Change::mark(login, "no_match", json!({ "reason": reason })),
            Change::Put {
                bucket: Bucket::ManualPending,
                key: key.clone(),
                record: json!({"login": login, "message_id": null, "channel_id": null}),
            },
        ];
        match self.claim(login, &changes).await {
            Ok(Claim::Stored) => {}
            Ok(Claim::Handled | Claim::MemberHidden) => return CardResult::Skipped,
            Err(_) => return CardResult::StoreFailed,
        }
        let guard_key = manual_guard_key(&key);
        self.action_guard.forget_completed(&guard_key);
        let _claim = self.action_guard.try_claim(guard_key);
        let Some((channel_id, message_id)) = self.notifier.notify(embed, Some(components)).await
        else {
            return CardResult::SendFailed;
        };
        self.remember_card(Bucket::ManualPending, &key, channel_id, message_id)
            .await;
        CardResult::Posted
    }

    pub async fn handle_manual_submit(
        self: &Arc<Self>,
        login: &str,
        interaction: &BridgeInteraction,
    ) -> BridgeReply {
        if !interaction.author_can_manage_roles {
            return BridgeReply::ephemeral_text("Nur Mods mit Rollen-Rechten.");
        }
        let login = login.trim();
        if login.is_empty() {
            return BridgeReply::ephemeral_text(MSG_SLM_INVALID_MODAL);
        }
        let value = interaction
            .options
            .get("discord_input")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if value.is_empty() {
            return BridgeReply::ephemeral_text(MSG_SLM_MISSING_INPUT);
        }

        let login_key = login.to_lowercase();
        let guard_key = manual_guard_key(&login_key);
        let mut guard = match self.action_guard.try_claim(guard_key.clone()) {
            ActionClaim::Acquired(guard) => guard,
            ActionClaim::AlreadyInFlight => {
                return BridgeReply::ephemeral_text(MSG_SLM_MANUAL_IN_FLIGHT);
            }
            ActionClaim::AlreadyCompleted(done) => {
                let mut text = MSG_SLM_MANUAL_ALREADY_DONE.to_string();
                if done.needs_card_update(done.value.message_id)
                    && !self.finalize_completed_card(&guard_key, &done.value).await
                {
                    text.push('\n');
                    text.push_str(MSG_CARD_UPDATE_FAILED);
                }
                return BridgeReply::ephemeral_text(text);
            }
        };

        let Some(members) = self.guild.members(self.config.guild_id).await else {
            return BridgeReply::ephemeral_text(MSG_SLM_MEMBERS_UNAVAILABLE);
        };

        let member = if value.chars().all(|c| c.is_ascii_digit()) {
            value
                .parse::<u64>()
                .ok()
                .filter(|id| *id > 0)
                .and_then(|id| members.iter().find(|m| m.user_id == id).cloned())
        } else {
            let vl = value.to_lowercase();
            members
                .iter()
                .find(|m| {
                    !m.is_bot
                        && (m.name.to_lowercase() == vl
                            || m.global_name
                                .as_deref()
                                .map(|n| n.to_lowercase() == vl)
                                .unwrap_or(false)
                            || m.nick
                                .as_deref()
                                .map(|n| n.to_lowercase() == vl)
                                .unwrap_or(false))
                })
                .cloned()
        };

        let Some(member) = member else {
            let safe_value = sanitize_code_span(&value);
            return BridgeReply::ephemeral_text(if safe_value.is_empty() {
                "Kein Mitglied für diese Eingabe gefunden. Bitte gib eine numerische Discord-ID ein."
                    .to_string()
            } else {
                format!(
                    "Kein Mitglied für `{safe_value}` gefunden. Bitte gib eine numerische Discord-ID ein."
                )
            });
        };

        let display = member.display().to_string();
        let user_id = member.user_id;

        let state = match self.load_state().await {
            Ok(state) => state,
            Err(err) => return BridgeReply::ephemeral_text(state_message(&err)),
        };
        let (channel_id, message_id) = {
            let rec = state.manual_pending.get(&login_key);
            (
                rec.and_then(|r| r.get("channel_id"))
                    .and_then(Value::as_u64),
                rec.and_then(|r| r.get("message_id"))
                    .and_then(Value::as_u64),
            )
        };

        match self.opted_out(user_id).await {
            Ok(false) => {}
            Ok(true) => return BridgeReply::ephemeral_text(MSG_SLM_OPTED_OUT),
            Err(err) => return BridgeReply::ephemeral_text(state_message(&err)),
        }

        let (outcome, _) = self
            .client
            .link_discord_profile_checked(
                self.store.as_ref(),
                self.intents.as_ref(),
                login,
                user_id,
                &display,
                chrono::Utc::now().timestamp(),
            )
            .await;
        match outcome {
            DiscordProfileLinkOutcome::OptedOut => {
                return BridgeReply::ephemeral_text(MSG_SLM_OPTED_OUT);
            }
            DiscordProfileLinkOutcome::PrivacyUnavailable { detail } => {
                tracing::error!(%detail, "Matcher: Privacy-Stand nicht lesbar");
                return BridgeReply::ephemeral_text(MSG_SLM_STATE_UNAVAILABLE);
            }
            DiscordProfileLinkOutcome::Done => {}
            DiscordProfileLinkOutcome::NotFound => {
                tracing::warn!(login = %login, user_id, result = "not_found", "Matcher: Manueller Link nicht gefunden");
                return BridgeReply::ephemeral_text(MSG_SLM_NOT_FOUND);
            }
            DiscordProfileLinkOutcome::Unauthorized => {
                tracing::error!(login = %login, user_id, result = "unauthorized", "Matcher: Twitch-API-Anmeldung abgelehnt");
                return BridgeReply::ephemeral_text(MSG_UNAUTHORIZED);
            }
            DiscordProfileLinkOutcome::Rejected { status, detail } => {
                tracing::warn!(login = %login, user_id, status, %detail, result = "rejected", "Matcher: Manueller Link abgelehnt");
                return BridgeReply::ephemeral_text(MSG_SLM_REJECTED);
            }
            DiscordProfileLinkOutcome::Unknown { detail } => {
                tracing::warn!(login = %login, user_id, %detail, result = "unknown", "Matcher: Ausgang des manuellen Links unbekannt");
                return BridgeReply::ephemeral_text(MSG_SLM_UNKNOWN);
            }
        }

        let role_note = "Die Streamer-Rolle folgt automatisch deiner Bot-Einbindung.";
        let moderator = format!("<@{}>", interaction.user_id);
        let status = format!("Manuell verknüpft von {moderator} → <@{user_id}>. {role_note}");
        let completed = MatcherCompleted {
            member_id: Some(user_id),
            channel_id,
            message_id,
            status,
            color: 0x2ECC71,
        };
        guard.mark_completed(completed.clone());
        let saved = self
            .persist(&[
                Change::mark(
                    &login_key,
                    "linked",
                    json!({"discord_user_id": user_id.to_string(), "by": moderator}),
                ),
                Change::Delete {
                    bucket: Bucket::ManualPending,
                    key: login_key.clone(),
                },
            ])
            .await;

        let mut text = format!("✅ **{login}** → <@{user_id}> verknüpft. {role_note}");
        if !saved {
            text.push('\n');
            text.push_str(MSG_SLM_LINKED_UNSAVED);
        }
        if !self.finalize_completed_card(&guard_key, &completed).await {
            text.push('\n');
            text.push_str(MSG_CARD_UPDATE_FAILED);
        }
        BridgeReply::ephemeral_text(text)
    }
}

fn new_streamers_text(stats: &ScanStats) -> String {
    if stats.new_streamers.is_empty() {
        return String::new();
    }
    const MAX_SHOWN: usize = 10;
    let mut lines: Vec<String> = stats
        .new_streamers
        .iter()
        .take(MAX_SHOWN)
        .map(|entry| {
            let link = format!("[{}](https://twitch.tv/{})", entry.login, entry.login);
            match &entry.outcome {
                ScanOutcome::AutoLinked { discord_user_id } => {
                    format!("✅ {link} → <@{discord_user_id}>")
                }
                ScanOutcome::Review { discord_user_id } => {
                    format!("❓ {link} → <@{discord_user_id}> (Vorschlag, bitte bestätigen)")
                }
                ScanOutcome::NoMatch => format!("❌ {link} (kein Discord-Treffer)"),
                ScanOutcome::Failed => format!("⚠️ {link} (Verknüpfung fehlgeschlagen)"),
                ScanOutcome::SendFailed => {
                    format!("⚠️ {link} (Karte nicht gesendet, neuer Versuch beim nächsten Lauf)")
                }
            }
        })
        .collect();
    let rest = stats.new_streamers.len().saturating_sub(MAX_SHOWN);
    if rest > 0 {
        lines.push(format!("… +{rest} weitere"));
    }
    format!("\n\n**Neue Streamer:**\n{}", lines.join("\n"))
}

fn summary_embed(stats: &ScanStats, trigger: &str) -> Value {
    let logins_text = new_streamers_text(stats);
    json!({
        "title": "📊 Streamer-Abgleich gelaufen",
        "description": format!(
            "**Auslöser:** {trigger}\n**Geprüft:** {}\n**Auto-verknüpft:** {}\n**Vorschläge:** {}\n**Ohne Treffer:** {}\n**AI-Aufrufe:** {}\n**Fehler:** {}{}",
            stats.checked,
            stats.auto,
            stats.review,
            stats.skipped,
            stats.ai_calls,
            stats.errors,
            logins_text
        ),
        "color": 0x3498DB,
    })
}

fn error_embed(text: &str) -> Value {
    json!({ "title": "⚠️ Streamer-Abgleich", "description": text, "color": 0xE74C3C })
}

// ── Router-Anbindung + Listener + Loop ─────────────────────────────────────

struct ReviewHandler {
    matcher: Option<Arc<Matcher>>,
}

#[async_trait::async_trait]
impl InteractionHandler for ReviewHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if !interaction.author_can_manage_roles {
            return BridgeReply::ephemeral_text(
                "Nur Mods mit Rollen-Rechten können das bestätigen.",
            );
        }
        let Some(matcher) = &self.matcher else {
            tracing::error!(
                actor_id = interaction.user_id,
                custom_id = %interaction.custom_id,
                result = "not_configured",
                "Streamer-Matcher-Klick ohne Twitch-API-Client"
            );
            return BridgeReply::ephemeral_text(MSG_NOT_CONFIGURED);
        };
        let moderator = format!("<@{}>", interaction.user_id);
        let rest = interaction
            .custom_id
            .strip_prefix(REVIEW_PREFIX)
            .unwrap_or_default();
        let (action, token) = rest.split_once(':').unwrap_or(("", ""));
        match action {
            "link" => matcher.confirm_pending(token, true, &moderator).await,
            "reject" => matcher.confirm_pending(token, false, &moderator).await,
            "manual" => {
                if token.trim().is_empty() {
                    return BridgeReply::ephemeral_text(MSG_SLM_INVALID_BUTTON);
                }
                BridgeReply {
                    modal: Some(ModalSpec {
                        custom_id: format!("slm:manual_submit:{token}"),
                        title: "Discord-Account verknüpfen".to_string(),
                        fields: vec![ModalField {
                            custom_id: "discord_input".to_string(),
                            label: "Discord-Name oder ID".to_string(),
                            placeholder: "z.B. username oder 123456789012345678".to_string(),
                            value: None,
                            required: true,
                            min_length: 2,
                            max_length: 100,
                            paragraph: false,
                        }],
                    }),
                    ..BridgeReply::default()
                }
            }
            "manual_submit" => {
                // token = login; Modaleingabe verarbeiten
                matcher.handle_manual_submit(token, &interaction).await
            }
            _ => BridgeReply::ephemeral_text("Unbekannte Aktion."),
        }
    }
}

pub fn register(router: &mut InteractionRouter, matcher: Option<Arc<Matcher>>) {
    router.on_prefix(
        REVIEW_PREFIX,
        Scope::HomeOnly,
        Arc::new(ReviewHandler { matcher }),
    );
}

/// 6h-Loop (erste Iteration wird übersprungen — Backfill nur manuell).
pub fn spawn_scan_loop(matcher: Arc<Matcher>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let hours = matcher.config.scan_interval_hours;
        if !matcher.config.enabled || hours == 0 {
            return;
        }
        let interval = std::time::Duration::from_secs(hours * 3600);
        loop {
            tokio::time::sleep(interval).await;
            let _ = matcher.run_scan_quiet("Auto-Scan (neue Streamer)").await;
        }
    })
}

/// !twitch_link_scan + !twitch_link_rescan_login (Admin, via Message-Listener).
pub fn spawn_command_listener(
    dispatcher: &dl_discord::Dispatcher,
    matcher: Arc<Matcher>,
) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_messages(Scope::HomeOnly);
    tokio::spawn(async move {
        loop {
            let event = match events.recv().await {
                Ok(event) => event,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            };
            let content = event.content.trim();
            if !content.starts_with("!twitch_link_") || !event.author_is_admin {
                continue;
            }
            let mut parts = content.split_whitespace();
            match parts.next() {
                Some("!twitch_link_scan") => {
                    if !matcher.config.enabled {
                        matcher
                            .notifier
                            .send_text(
                                event.channel_id,
                                "Matcher ist inaktiv (kein interner API-Token?).".to_string(),
                            )
                            .await;
                        continue;
                    }
                    if matcher.scan_running() {
                        matcher
                            .notifier
                            .send_text(
                                event.channel_id,
                                "Es läuft bereits ein Abgleich.".to_string(),
                            )
                            .await;
                        continue;
                    }
                    matcher
                        .notifier
                        .send_text(
                            event.channel_id,
                            "Starte vollständigen Streamer-Abgleich … Ergebnisse landen im Ops-Kanal."
                                .to_string(),
                        )
                        .await;
                    let stats = matcher
                        .run_scan(&format!("Manuell ({})", event.author_display_name))
                        .await;
                    matcher
                        .notifier
                        .send_text(
                            event.channel_id,
                            format!(
                                "Fertig: {} auto, {} Vorschläge, {} ohne Treffer, {} Fehler.",
                                stats.auto, stats.review, stats.skipped, stats.errors
                            ),
                        )
                        .await;
                }
                Some("!twitch_link_rescan_login") => {
                    let Some(login) = parts.next() else { continue };
                    let key = login.trim().to_lowercase();
                    let text = match matcher.reopen_login(&key).await {
                        Ok(()) => format!("`{key}` ist wieder offen für den nächsten Abgleich."),
                        Err(err) => state_message(&err).to_string(),
                    };
                    matcher.notifier.send_text(event.channel_id, text).await;
                }
                _ => {}
            }
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::matcher_store::MemoryLinkStore;
    use crate::twitch::LinkResolution;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    // Referenzwerte aus CPython (cogs/twitch/streamer_link_matcher.py)
    #[test]
    fn norm_key_wie_python() {
        assert_eq!(norm_key("DragSkope"), "dragskope");
        assert_eq!(norm_key("drag_skope | TTV"), "dragskope");
        assert_eq!(norm_key("Müller LIVE"), "muller");
        assert_eq!(norm_key("N4ni"), "nani");
        assert_eq!(norm_key("xX_n0ob_Xx"), "xxnoobxx");
        assert_eq!(norm_key("ttv"), "ttv"); // nur Affixe → raw-Fallback
        assert_eq!(norm_key("🔥Flame🔥"), "flame");
    }

    #[test]
    fn similarity_wie_difflib() {
        assert_eq!(similarity("dragskope", "dragskope"), 1.0);
        assert!((similarity("dragskope", "dragscope") - 0.888_888_888_888_888_8).abs() < 1e-12);
        assert!((similarity("nani", "nani2003") - 0.666_666_666_666_666_6).abs() < 1e-12);
        assert!((similarity("gabelogan", "newell") - 0.266_666_666_666_666_66).abs() < 1e-12);
        assert!((similarity("abcdef", "abdcef") - 0.833_333_333_333_333_4).abs() < 1e-12);
        assert_eq!(similarity("", "x"), 0.0);
    }

    #[test]
    fn fallback_scores_wie_python() {
        assert_eq!(fallback_score(1.0, true), 92);
        assert_eq!(fallback_score(1.0, false), 80);
        assert_eq!(fallback_score(0.95, false), 80);
        assert_eq!(fallback_score(0.85, false), 72);
        assert_eq!(fallback_score(0.5, false), 35);
    }

    #[test]
    fn ai_score_parsing_wie_python() {
        assert_eq!(
            parse_ai_score(Some(
                "<think>blah</think> {\"score\": 87.6, \"reason\": \"passt\"}"
            )),
            (Some(88), "passt".to_string())
        );
        assert_eq!(parse_ai_score(Some("kein json")), (None, String::new()));
        assert_eq!(
            parse_ai_score(Some("{\"score\": 150, \"reason\": \"x\"}")),
            (Some(100), "x".to_string())
        );
        assert_eq!(
            parse_ai_score(Some("{\"score\": \"nope\", \"reason\": \"y\"}")),
            (None, "y".to_string())
        );
        assert_eq!(parse_ai_score(None), (None, String::new()));
    }

    #[test]
    fn config_und_summary_ai_budget_wie_python() {
        let cfg = MatcherConfig::from_env(|key| match key {
            "STREAMER_LINK_MAX_AI_PER_SCAN" => Some("7".to_string()),
            "STREAMER_LINK_AI_PROVIDER" => Some("openai".to_string()),
            _ => None,
        });
        assert_eq!(cfg.max_ai_per_scan, 7);
        assert_eq!(cfg.ai_provider, "openai");
        let stats = ScanStats {
            checked: 3,
            ai_calls: 2,
            errors: 1,
            ..ScanStats::default()
        };
        let embed = summary_embed(&stats, "Test");
        let desc = embed["description"].as_str().expect("description");
        assert!(desc.contains("**AI-Aufrufe:** 2"));
        assert!(desc.contains("**Fehler:** 1"));
    }

    #[test]
    fn summary_nennt_neue_streamer_mit_namen_und_ausgang() {
        let stats = ScanStats {
            checked: 3,
            auto: 1,
            review: 1,
            skipped: 1,
            new_streamers: vec![
                ScanEntryResult {
                    login: "neuerstreamer".into(),
                    outcome: ScanOutcome::AutoLinked {
                        discord_user_id: 42,
                    },
                },
                ScanEntryResult {
                    login: "unklar".into(),
                    outcome: ScanOutcome::Review {
                        discord_user_id: 43,
                    },
                },
                ScanEntryResult {
                    login: "ohnetreffer".into(),
                    outcome: ScanOutcome::NoMatch,
                },
            ],
            ..ScanStats::default()
        };
        let embed = summary_embed(&stats, "Test");
        let desc = embed["description"].as_str().expect("description");
        assert!(desc.contains("**Neue Streamer:**"));
        assert!(desc.contains("✅ [neuerstreamer](https://twitch.tv/neuerstreamer) → <@42>"));
        assert!(desc.contains("❓ [unklar](https://twitch.tv/unklar) → <@43>"));
        assert!(desc.contains("❌ [ohnetreffer](https://twitch.tv/ohnetreffer)"));
    }

    #[test]
    fn summary_ohne_neue_streamer_bleibt_ohne_liste() {
        let embed = summary_embed(&ScanStats::default(), "Test");
        let desc = embed["description"].as_str().expect("description");
        assert!(!desc.contains("Neue Streamer"));
    }

    struct UntrackedIntents;

    #[async_trait::async_trait]
    impl LinkResolver for UntrackedIntents {
        async fn resolve_link(
            &self,
            _outcome: &DiscordProfileLinkOutcome,
            _discord_user_id: u64,
            _login: &str,
            _now: i64,
        ) -> LinkResolution {
            LinkResolution::Untouched
        }
    }

    struct MockGuild {
        members: Vec<MemberLite>,
    }

    #[async_trait::async_trait]
    impl GuildPort for MockGuild {
        async fn members(&self, _guild_id: u64) -> Option<Vec<MemberLite>> {
            Some(self.members.clone())
        }
    }

    struct MockNotifier {
        embeds: Mutex<Vec<Value>>,
        statuses: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl Notifier for MockNotifier {
        async fn notify(&self, embed: Value, _components: Option<Value>) -> Option<(u64, u64)> {
            self.embeds.lock().expect("lock").push(embed);
            Some((10, 20))
        }

        async fn finalize_review(
            &self,
            _channel_id: u64,
            _message_id: u64,
            _status: String,
            _color: u32,
        ) -> bool {
            self.statuses.lock().expect("lock").push(_status);
            true
        }

        async fn send_text(&self, _channel_id: u64, _text: String) {}
    }

    struct CountingAi {
        calls: Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl AiScorer for CountingAi {
        async fn score(
            &self,
            login: &str,
            _member: &MemberLite,
            _ratio: f64,
        ) -> (Option<i64>, String) {
            self.calls.lock().expect("lock").push(login.to_string());
            (Some(50), "AI".to_string())
        }
    }

    async fn mock_link_candidates(entries: Value) -> (String, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new().route(
            "/internal/twitch/v1/streamers/link-candidates",
            axum::routing::get(move || {
                let entries = entries.clone();
                async move { axum::Json(json!({ "entries": entries })) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn ai_budget_cap_bricht_scan_mit_checked_korrektur_ab() {
        let entries = json!([
            { "twitch_login": "alice" },
            { "twitch_login": "bob" },
            { "twitch_login": "carol" }
        ]);
        let (url, server) = mock_link_candidates(entries).await;
        let config = MatcherConfig {
            enabled: true,
            notify_channel_id: DEFAULT_NOTIFY_CHANNEL_ID,
            role_id: DEFAULT_STREAMER_ROLE_ID,
            guild_id: DEFAULT_GUILD_ID,
            auto_threshold: 90,
            review_threshold: 70,
            fuzzy_floor: 0.62,
            max_ai_per_scan: 2,
            scan_interval_hours: 6,
            ai_provider: "minimax".to_string(),
        };
        let guild = Arc::new(MockGuild {
            members: vec![
                MemberLite {
                    user_id: 1,
                    name: "alice".to_string(),
                    ..MemberLite::default()
                },
                MemberLite {
                    user_id: 2,
                    name: "bob".to_string(),
                    ..MemberLite::default()
                },
                MemberLite {
                    user_id: 3,
                    name: "carol".to_string(),
                    ..MemberLite::default()
                },
            ],
        });
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let scorer = Arc::new(CountingAi {
            calls: Mutex::new(Vec::new()),
        });
        let matcher = Matcher::new(
            config,
            TwitchApiClient::new(url, "tok", std::time::Duration::from_secs(2)),
            guild,
            notifier.clone(),
            scorer.clone(),
            Arc::new(MemoryLinkStore::default()),
            Arc::new(UntrackedIntents),
        );

        let stats = matcher.run_scan("Test").await;
        assert_eq!(stats.checked, 2);
        assert_eq!(stats.ai_calls, 2);
        assert_eq!(stats.skipped, 2);
        assert_eq!(
            scorer.calls.lock().expect("lock").clone(),
            vec!["alice".to_string(), "bob".to_string()]
        );
        let embeds = notifier.embeds.lock().expect("lock");
        let summary = embeds.last().expect("summary");
        assert!(summary["description"]
            .as_str()
            .expect("description")
            .contains("**AI-Aufrufe:** 2"));
        server.abort();
    }

    #[tokio::test]
    async fn review_status_verwendet_moderator_mention() {
        let store = Arc::new(MemoryLinkStore::default());
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let matcher = Matcher::new(
            MatcherConfig {
                enabled: true,
                notify_channel_id: DEFAULT_NOTIFY_CHANNEL_ID,
                role_id: DEFAULT_STREAMER_ROLE_ID,
                guild_id: DEFAULT_GUILD_ID,
                auto_threshold: 90,
                review_threshold: 70,
                fuzzy_floor: 0.62,
                max_ai_per_scan: 40,
                scan_interval_hours: 6,
                ai_provider: "minimax".to_string(),
            },
            TwitchApiClient::new(
                "http://127.0.0.1:9",
                "tok",
                std::time::Duration::from_secs(1),
            ),
            Arc::new(MockGuild {
                members: Vec::new(),
            }),
            notifier.clone(),
            Arc::new(NoAi),
            store.clone(),
            Arc::new(UntrackedIntents),
        );
        put_pending(
            &store,
            "tok",
            json!({
                "login": "dragskope",
                "channel_id": 10,
                "message_id": 20,
            }),
        )
        .await;
        let handler = ReviewHandler {
            matcher: Some(matcher.clone()),
        };
        let _ = handler
            .handle(BridgeInteraction {
                custom_id: "slm:reject:tok".to_string(),
                user_id: 99,
                author_name: "Moderator".to_string(),
                author_can_manage_roles: true,
                ..BridgeInteraction::default()
            })
            .await;

        let statuses = notifier.statuses.lock().expect("lock");
        assert!(statuses[0].contains("<@99>"));
        assert!(!statuses[0].contains("Moderator"));
    }

    pub(crate) async fn put_pending(store: &MemoryLinkStore, token: &str, record: Value) {
        store
            .apply(&[Change::Put {
                bucket: Bucket::Pending,
                key: token.to_string(),
                record,
            }])
            .await
            .expect("pending");
    }

    #[test]
    fn handled_covers_processed_and_pending() {
        let mut state = LinkState::default();
        assert!(!state.is_handled("nani"));
        state.apply(&Change::mark("Nani", "auto_linked", json!({})));
        state.apply(&Change::Put {
            bucket: Bucket::Pending,
            key: "tok1".into(),
            record: json!({"login": "other", "message_id": 20}),
        });
        assert!(state.is_handled("NANI"));
        assert!(state.is_handled("other"));
        assert!(!state.is_handled("dritter"));
    }

    #[test]
    fn an_undelivered_card_does_not_count_as_handled() {
        let prompt = |message_id: Value| Change::Put {
            bucket: Bucket::ManualPending,
            key: "nani".into(),
            record: json!({"login": "nani", "message_id": message_id}),
        };
        let mut state = LinkState::default();
        state.apply(&Change::Put {
            bucket: Bucket::Pending,
            key: "tok".into(),
            record: json!({"login": "nani", "message_id": null}),
        });
        assert!(!state.is_handled("nani"));
        state.apply(&Change::mark("nani", "no_match", json!({})));
        assert!(state.is_handled("nani"));
        state.apply(&prompt(Value::Null));
        assert!(!state.is_handled("nani"));
        state.apply(&prompt(json!(20)));
        assert!(state.is_handled("nani"));
        state.apply(&prompt(Value::Null));
        state.apply(&Change::mark("nani", "rejected", json!({})));
        assert!(state.is_handled("nani"));
    }

    struct FlakyNotifier {
        cards_fail: std::sync::atomic::AtomicBool,
        finalize_fails: std::sync::atomic::AtomicBool,
        statuses: Mutex<Vec<String>>,
        embeds: Mutex<Vec<Value>>,
    }

    #[async_trait::async_trait]
    impl Notifier for FlakyNotifier {
        async fn notify(&self, embed: Value, components: Option<Value>) -> Option<(u64, u64)> {
            self.embeds.lock().expect("lock").push(embed);
            let card_fails =
                components.is_some() && self.cards_fail.load(std::sync::atomic::Ordering::SeqCst);
            (!card_fails).then_some((10, 20))
        }

        async fn finalize_review(
            &self,
            _channel_id: u64,
            _message_id: u64,
            status: String,
            _color: u32,
        ) -> bool {
            self.statuses.lock().expect("lock").push(status);
            !self
                .finalize_fails
                .load(std::sync::atomic::Ordering::SeqCst)
        }

        async fn send_text(&self, _channel_id: u64, _text: String) {}
    }

    #[tokio::test]
    async fn a_failed_card_send_counts_as_error_and_is_retried_next_run() {
        let (url, server) = mock_link_candidates(json!([
            { "twitch_login": "alice" },
            { "twitch_login": "bob" }
        ]))
        .await;
        let notifier = Arc::new(FlakyNotifier {
            cards_fail: true.into(),
            finalize_fails: false.into(),
            statuses: Mutex::new(Vec::new()),
            embeds: Mutex::new(Vec::new()),
        });
        let (_store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            vec![MemberLite {
                user_id: 1,
                name: "alicee".to_string(),
                ..MemberLite::default()
            }],
            notifier.clone(),
        );

        let failed = matcher.run_scan("Test").await;
        assert_eq!(
            (failed.checked, failed.errors, failed.review, failed.skipped),
            (2, 2, 0, 0)
        );
        assert!(failed
            .new_streamers
            .iter()
            .all(|entry| entry.outcome == ScanOutcome::SendFailed));
        assert!(notifier
            .embeds
            .lock()
            .expect("lock")
            .last()
            .and_then(|embed| embed["description"].as_str())
            .is_some_and(|text| text.contains("neuer Versuch beim nächsten Lauf")));

        notifier
            .cards_fail
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let retried = matcher.run_scan("Test").await;
        assert_eq!(
            (
                retried.checked,
                retried.errors,
                retried.review,
                retried.skipped
            ),
            (2, 0, 1, 1)
        );
        assert_eq!(matcher.run_scan("Test").await.checked, 0);
        server.abort();
    }

    #[tokio::test]
    async fn a_state_that_is_not_taken_over_refuses_every_entry() {
        let (url, server) = mock_link_candidates(json!([{ "twitch_login": "alice" }])).await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            vec![MemberLite {
                user_id: 42,
                name: "drag".to_string(),
                ..MemberLite::default()
            }],
            notifier.clone(),
        );
        put_pending(&store, "tok", json!({"login": "bob"})).await;
        store
            .not_taken_over
            .store(true, std::sync::atomic::Ordering::SeqCst);

        assert_eq!(matcher.run_scan("Test").await.errors, 1);
        assert_eq!(notifier.embeds.lock().expect("lock").len(), 1);
        let button = matcher.confirm_pending("tok", false, "<@99>").await;
        assert_eq!(button.content.as_deref(), Some(MSG_SLM_NOT_TAKEN_OVER));
        let submit = BridgeInteraction {
            user_id: 7,
            author_can_manage_roles: true,
            options: std::collections::HashMap::from([("discord_input".to_string(), json!("42"))]),
            ..BridgeInteraction::default()
        };
        let modal = matcher.handle_manual_submit("alice", &submit).await;
        assert_eq!(modal.content.as_deref(), Some(MSG_SLM_NOT_TAKEN_OVER));
        assert!(matches!(
            matcher.reopen_login("alice").await,
            Err(StoreError::NotTakenOver)
        ));
        assert!(store.snapshot().processed.is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn opted_out_members_are_neither_proposed_nor_linked() {
        let (url, server) = mock_link_candidates(json!([{ "twitch_login": "alice" }])).await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            vec![MemberLite {
                user_id: 1,
                name: "alice".to_string(),
                ..MemberLite::default()
            }],
            notifier,
        );
        store.hidden.lock().expect("lock").insert(1);

        let stats = matcher.run_scan("Test").await;
        assert_eq!((stats.auto, stats.review, stats.skipped), (0, 0, 1));
        assert!(store.snapshot().pending.is_empty());
        server.abort();
    }

    async fn mock_twitch_counting_links(
        entries: Value,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let links = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = links.clone();
        let app = axum::Router::new()
            .route(
                "/internal/twitch/v1/streamers/link-candidates",
                axum::routing::get(move || {
                    let entries = entries.clone();
                    async move { axum::Json(json!({ "entries": entries })) }
                }),
            )
            .route(
                "/internal/twitch/v1/streamers/{login}/discord-profile",
                axum::routing::post(move || {
                    let counter = counter.clone();
                    async move {
                        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        axum::Json(json!({ "ok": true }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{addr}"), links, server)
    }

    pub(crate) fn member(user_id: u64, name: &str) -> MemberLite {
        MemberLite {
            user_id,
            name: name.to_string(),
            ..MemberLite::default()
        }
    }

    pub(crate) fn submit_of(input: &str) -> BridgeInteraction {
        BridgeInteraction {
            user_id: 7,
            author_can_manage_roles: true,
            options: std::collections::HashMap::from([("discord_input".to_string(), json!(input))]),
            ..BridgeInteraction::default()
        }
    }

    fn silent_notifier() -> Arc<MockNotifier> {
        Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        })
    }

    #[tokio::test]
    async fn a_name_shared_with_an_opted_out_member_is_never_auto_linked() {
        use std::sync::atomic::Ordering::SeqCst;
        for hidden_first in [true, false] {
            let (url, links, server) =
                mock_twitch_counting_links(json!([{ "twitch_login": "alice" }])).await;
            let mut members = vec![member(1, "alice"), member(2, "Alice_TTV")];
            if !hidden_first {
                members.reverse();
            }
            let (store, matcher) = matcher_for_test(
                url,
                std::time::Duration::from_secs(2),
                members,
                silent_notifier(),
            );
            store.hidden.lock().expect("lock").insert(1);

            let stats = matcher.run_scan("Test").await;
            let state = store.snapshot();
            assert_eq!(links.load(SeqCst), 0, "hidden_first={hidden_first}");
            assert_eq!(stats.auto, 0, "hidden_first={hidden_first}");
            if hidden_first {
                assert_eq!((stats.review, stats.skipped), (0, 1));
                assert!(state.pending.is_empty());
                assert_eq!(state.processed["alice"]["reason"], "kein Member");
            } else {
                assert_eq!((stats.review, stats.skipped), (1, 0));
                assert!(state
                    .pending
                    .values()
                    .all(|record| record["discord_user_id"] == "2"));
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn an_opted_out_member_never_reaches_the_ai_scorer() {
        let (url, _links, server) =
            mock_twitch_counting_links(json!([{ "twitch_login": "alice" }])).await;
        let store = Arc::new(MemoryLinkStore::default());
        store.hidden.lock().expect("lock").insert(1);
        let scorer = Arc::new(CountingAi {
            calls: Mutex::new(Vec::new()),
        });
        let matcher = Matcher::new(
            test_config(),
            TwitchApiClient::new(url, "tok", std::time::Duration::from_secs(2)),
            Arc::new(MockGuild {
                members: vec![member(1, "alice")],
            }),
            silent_notifier(),
            scorer.clone(),
            store,
            Arc::new(UntrackedIntents),
        );

        let stats = matcher.run_scan("Test").await;
        assert_eq!((stats.ai_calls, stats.skipped), (0, 1));
        assert!(scorer.calls.lock().expect("lock").is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn button_and_modal_refuse_an_opted_out_member_and_change_nothing() {
        use std::sync::atomic::Ordering::SeqCst;
        for check_fails in [false, true] {
            let (url, links, server) = mock_twitch_counting_links(json!([])).await;
            let notifier = silent_notifier();
            let (store, matcher) = matcher_for_test(
                url,
                std::time::Duration::from_secs(2),
                vec![member(1, "alice"), member(2, "alice")],
                notifier.clone(),
            );
            put_pending(
                &store,
                "tok",
                json!({"login": "bob", "discord_user_id": "1", "channel_id": 10, "message_id": 20}),
            )
            .await;
            store.hidden.lock().expect("lock").insert(1);
            store.fail_hidden.store(check_fails, SeqCst);
            let expected = if check_fails {
                MSG_SLM_STATE_UNAVAILABLE
            } else {
                MSG_SLM_OPTED_OUT
            };

            for _ in 0..2 {
                let button = matcher.confirm_pending("tok", true, "<@99>").await;
                assert_eq!(button.content.as_deref(), Some(expected));
                for input in ["1", "alice"] {
                    let modal = matcher
                        .handle_manual_submit("carol", &submit_of(input))
                        .await;
                    assert_eq!(modal.content.as_deref(), Some(expected));
                }
            }
            assert_eq!(links.load(SeqCst), 0, "check_fails={check_fails}");
            assert!(store.snapshot().pending.contains_key("tok"));
            assert!(store.snapshot().processed.is_empty());
            assert!(notifier.statuses.lock().expect("lock").is_empty());
            server.abort();
        }
    }

    #[tokio::test]
    async fn a_failed_opt_out_read_stops_the_scan_before_scorer_and_link() {
        use std::sync::atomic::Ordering::SeqCst;
        let (url, links, server) =
            mock_twitch_counting_links(json!([{ "twitch_login": "alice" }])).await;
        let (store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            vec![member(1, "alice")],
            silent_notifier(),
        );
        store.fail_hidden.store(true, SeqCst);

        let stats = matcher.run_scan("Test").await;
        assert_eq!((stats.errors, stats.checked), (1, 0));
        assert_eq!(links.load(SeqCst), 0);
        assert!(store.snapshot().processed.is_empty());
        assert!(store.snapshot().pending.is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn a_card_retry_does_not_name_a_member_who_opted_out_meanwhile() {
        use std::sync::atomic::Ordering::SeqCst;
        let (url, links, server) = mock_twitch_counting_links(json!([])).await;
        let notifier = Arc::new(FlakyNotifier {
            cards_fail: false.into(),
            finalize_fails: true.into(),
            statuses: Mutex::new(Vec::new()),
            embeds: Mutex::new(Vec::new()),
        });
        let (store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            Vec::new(),
            notifier.clone(),
        );
        put_pending(
            &store,
            "tok",
            json!({"login": "bob", "discord_user_id": "1", "channel_id": 10, "message_id": 20}),
        )
        .await;
        matcher.confirm_pending("tok", true, "<@99>").await;
        store.hidden.lock().expect("lock").insert(1);

        let again = matcher.confirm_pending("tok", true, "<@99>").await;
        assert!(again
            .content
            .expect("content")
            .contains(MSG_CARD_UPDATE_FAILED));
        assert_eq!(notifier.statuses.lock().expect("lock").len(), 1);
        assert_eq!(links.load(SeqCst), 1);
        server.abort();
    }

    #[tokio::test]
    async fn a_lost_card_id_keeps_the_card_posted_and_shows_the_card_hint() {
        let (url, server) = mock_link_candidates(json!([{ "twitch_login": "alice" }])).await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (store, matcher) = matcher_for_test(
            url,
            std::time::Duration::from_secs(2),
            vec![MemberLite {
                user_id: 1,
                name: "alicee".to_string(),
                ..MemberLite::default()
            }],
            notifier,
        );
        store
            .fail_set_card
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let stats = matcher.run_scan("Test").await;
        assert_eq!((stats.review, stats.errors), (1, 0));
        let token = store
            .snapshot()
            .pending
            .keys()
            .next()
            .cloned()
            .expect("token");
        let reply = matcher.confirm_pending(&token, false, "<@99>").await;
        assert!(reply
            .content
            .expect("content")
            .contains(MSG_CARD_UPDATE_FAILED));
        server.abort();
    }

    #[tokio::test]
    async fn an_unavailable_store_stops_scan_and_buttons_before_anything_is_sent() {
        use std::sync::atomic::Ordering::SeqCst;
        for fail_load in [true, false] {
            let (url, server) = mock_link_candidates(json!([{ "twitch_login": "alice" }])).await;
            let notifier = Arc::new(MockNotifier {
                embeds: Mutex::new(Vec::new()),
                statuses: Mutex::new(Vec::new()),
            });
            let (store, matcher) = matcher_for_test(
                url,
                std::time::Duration::from_secs(2),
                Vec::new(),
                notifier.clone(),
            );
            put_pending(&store, "tok", json!({"login": "bob"})).await;
            store.fail_load.store(fail_load, SeqCst);
            store.fail_apply.store(true, SeqCst);

            let stats = matcher.run_scan("Test").await;
            assert_eq!(stats.errors, 1, "fail_load={fail_load}");
            assert!(!notifier
                .embeds
                .lock()
                .expect("lock")
                .iter()
                .any(|embed| embed["title"] == "🔗 Kein Discord-Match"));

            let reply = matcher.confirm_pending("tok", false, "<@99>").await;
            assert_eq!(reply.content.as_deref(), Some(MSG_SLM_STATE_UNAVAILABLE));
            assert!(store.snapshot().pending.contains_key("tok"));
            assert!(store.snapshot().processed.is_empty());
            server.abort();
        }
    }

    #[derive(Debug, Clone)]
    struct DiscordCall {
        path: String,
        body: Value,
    }

    async fn mock_discord_api() -> (
        Arc<dl_discord::DiscordAdapter>,
        Arc<Mutex<Vec<DiscordCall>>>,
        Arc<tokio::sync::Notify>,
        tokio::task::JoinHandle<()>,
    ) {
        let calls: Arc<Mutex<Vec<DiscordCall>>> = Arc::new(Mutex::new(Vec::new()));
        let calls_clone = calls.clone();
        let notify = Arc::new(tokio::sync::Notify::new());
        let notify_clone = notify.clone();
        let app =
            axum::Router::new().fallback(move |uri: axum::http::Uri, body: axum::body::Bytes| {
                let calls = calls_clone.clone();
                let notify = notify_clone.clone();
                async move {
                    let path = uri.path().to_string();
                    let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                    calls.lock().expect("calls lock").push(DiscordCall {
                        path: path.clone(),
                        body: parsed,
                    });
                    notify.notify_waiters();
                    if path.contains("/callback") {
                        (axum::http::StatusCode::NO_CONTENT, String::new())
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            json!({
                                "id": "9001",
                                "channel_id": "42",
                                "author": {
                                    "id": "1",
                                    "username": "bot",
                                    "discriminator": "0000"
                                },
                                "content": "",
                                "timestamp": "2026-12-28T00:00:00Z",
                                "tts": false,
                                "mention_everyone": false,
                                "mentions": [],
                                "mention_roles": [],
                                "attachments": [],
                                "embeds": [],
                                "pinned": false,
                                "type": 0
                            })
                            .to_string(),
                        )
                    }
                }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind discord mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let adapter = dl_discord::DiscordAdapter::local_simulator(addr);
        adapter
            .http
            .set_application_id(serenity::all::ApplicationId::new(1));
        (adapter, calls, notify, server)
    }

    fn component_interaction(
        custom_id: &str,
        can_manage_roles: bool,
    ) -> serenity::all::Interaction {
        let permissions = if can_manage_roles { "268435456" } else { "0" };
        serde_json::from_value(json!({
            "id": "1010",
            "application_id": "1",
            "type": 3,
            "data": { "custom_id": custom_id, "component_type": 2 },
            "guild_id": "7",
            "channel_id": "42",
            "message": {
                "id": "888",
                "channel_id": "42",
                "author": { "id": "1", "username": "bot", "discriminator": "0000" },
                "content": "",
                "timestamp": "2026-12-28T00:00:00Z",
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            },
            "member": {
                "user": { "id": "99", "username": "mod", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": permissions
            },
            "token": "tok-slm",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("component interaction")
    }

    fn modal_interaction(custom_id: &str, discord_input: &str) -> serenity::all::Interaction {
        serde_json::from_value(json!({
            "id": "1011",
            "application_id": "1",
            "type": 5,
            "data": {
                "custom_id": custom_id,
                "components": [{
                    "type": 1,
                    "components": [{
                        "type": 4,
                        "custom_id": "discord_input",
                        "value": discord_input
                    }]
                }]
            },
            "guild_id": "7",
            "channel_id": "42",
            "member": {
                "user": { "id": "99", "username": "mod", "discriminator": "0000" },
                "roles": [],
                "joined_at": "2026-01-01T00:00:00Z",
                "deaf": false,
                "mute": false,
                "flags": 0,
                "permissions": "268435456"
            },
            "token": "tok-slm-modal",
            "version": 1,
            "locale": "de",
            "entitlements": [],
            "attachment_size_limit": 8388608
        }))
        .expect("modal interaction")
    }

    fn test_config() -> MatcherConfig {
        MatcherConfig {
            enabled: true,
            notify_channel_id: DEFAULT_NOTIFY_CHANNEL_ID,
            role_id: DEFAULT_STREAMER_ROLE_ID,
            guild_id: DEFAULT_GUILD_ID,
            auto_threshold: 90,
            review_threshold: 70,
            fuzzy_floor: 0.62,
            max_ai_per_scan: 40,
            scan_interval_hours: 6,
            ai_provider: "minimax".to_string(),
        }
    }

    fn matcher_for_test(
        url: String,
        timeout: std::time::Duration,
        members: Vec<MemberLite>,
        notifier: Arc<dyn Notifier>,
    ) -> (Arc<MemoryLinkStore>, Arc<Matcher>) {
        let client = TwitchApiClient::new(url, "tok", timeout);
        build_matcher(client, members, notifier, Arc::new(UntrackedIntents))
    }

    fn build_matcher(
        client: Arc<TwitchApiClient>,
        members: Vec<MemberLite>,
        notifier: Arc<dyn Notifier>,
        intents: Arc<dyn LinkResolver>,
    ) -> (Arc<MemoryLinkStore>, Arc<Matcher>) {
        let store = Arc::new(MemoryLinkStore::default());
        let matcher = Matcher::new(
            test_config(),
            client,
            Arc::new(MockGuild { members }),
            notifier,
            Arc::new(NoAi),
            store.clone(),
            intents,
        );
        (store, matcher)
    }

    #[cfg(feature = "testing")]
    pub(crate) fn matcher_with_intents(
        client: Arc<TwitchApiClient>,
        members: Vec<MemberLite>,
        intents: Arc<dyn LinkResolver>,
    ) -> (Arc<MemoryLinkStore>, Arc<Matcher>) {
        build_matcher(client, members, silent_notifier(), intents)
    }

    #[tokio::test]
    async fn an_opt_out_or_failed_privacy_read_at_the_link_call_stores_and_posts_nothing() {
        use std::sync::atomic::Ordering::SeqCst;
        for read_fails in [false, true] {
            let (url, links, server) =
                mock_twitch_counting_links(json!([{ "twitch_login": "alice" }])).await;
            let notifier = silent_notifier();
            let (store, matcher) = matcher_for_test(
                url,
                std::time::Duration::from_secs(2),
                vec![member(1, "alice")],
                notifier.clone(),
            );
            store.clean_reads.store(2, SeqCst);
            if read_fails {
                store.fail_hidden.store(true, SeqCst);
            } else {
                store.hidden.lock().expect("lock").insert(1);
            }

            let stats = matcher.run_scan("Test").await;
            let expected = if read_fails { (0, 1, 1) } else { (0, 0, 0) };
            assert_eq!(
                (stats.auto, stats.errors, stats.checked),
                expected,
                "read_fails={read_fails}"
            );
            assert_eq!(links.load(SeqCst), 0);
            assert!(store.snapshot().processed.is_empty());
            assert!(store.snapshot().pending.is_empty());
            assert_eq!(notifier.embeds.lock().expect("lock").len(), 1);
            server.abort();
        }
    }

    #[tokio::test]
    async fn slm_manual_opens_modal_without_defer_through_dispatcher() {
        let (adapter, calls, _notify, discord_server) = mock_discord_api().await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (_store, matcher) = matcher_for_test(
            "http://127.0.0.1:9".to_string(),
            std::time::Duration::from_secs(1),
            Vec::new(),
            notifier,
        );
        let mut router = InteractionRouter::gated(dl_discord::GuildGate::testing(7, &[]));
        register(&mut router, Some(matcher));
        let router = Arc::new(router);

        dl_discord::dispatch::dispatch(
            &adapter,
            &router,
            &component_interaction("slm:manual:dragskope", true),
        )
        .await;

        let calls = calls.lock().expect("calls lock");
        assert_eq!(calls.len(), 1);
        assert!(calls[0].path.contains("/callback"));
        assert_eq!(calls[0].body["type"], 9);
        assert_eq!(
            calls[0].body["data"]["custom_id"],
            "slm:manual_submit:dragskope"
        );
        discord_server.abort();
    }

    #[tokio::test]
    async fn slm_link_defers_immediately_and_guards_concurrent_clicks_through_dispatcher() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let release_twitch = Arc::new(tokio::sync::Notify::new());
        let twitch_started = Arc::new(tokio::sync::Notify::new());
        let twitch_hits = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new().route(
            "/internal/twitch/v1/streamers/{login}/discord-profile",
            axum::routing::post({
                let release_twitch = release_twitch.clone();
                let twitch_started = twitch_started.clone();
                let twitch_hits = twitch_hits.clone();
                move || {
                    let release_twitch = release_twitch.clone();
                    let twitch_started = twitch_started.clone();
                    let twitch_hits = twitch_hits.clone();
                    async move {
                        twitch_hits.fetch_add(1, Ordering::SeqCst);
                        twitch_started.notify_one();
                        release_twitch.notified().await;
                        axum::Json(
                            json!({ "ok": true, "login": "dragskope", "message": "updated" }),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind twitch mock");
        let twitch_addr = listener.local_addr().expect("addr");
        let twitch_server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (adapter, calls, discord_notify, discord_server) = mock_discord_api().await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (store, matcher) = matcher_for_test(
            format!("http://{twitch_addr}"),
            std::time::Duration::from_secs(5),
            Vec::new(),
            notifier.clone(),
        );
        put_pending(
            &store,
            "tok1",
            json!({
                "login": "dragskope",
                "discord_user_id": "42",
                "discord_display_name": "Drag",
                "channel_id": 10,
                "message_id": 20
            }),
        )
        .await;
        let mut router = InteractionRouter::gated(dl_discord::GuildGate::testing(7, &[]));
        register(&mut router, Some(matcher));
        let router = Arc::new(router);

        let first = tokio::spawn({
            let adapter = adapter.clone();
            let router = router.clone();
            async move {
                dl_discord::dispatch::dispatch(
                    &adapter,
                    &router,
                    &component_interaction("slm:link:tok1", true),
                )
                .await;
            }
        });

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let notified = discord_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if !calls.lock().expect("lock").is_empty() {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("immediate defer before twitch completes");

        {
            let recorded = calls.lock().expect("lock");
            assert_eq!(recorded[0].body["type"], 5);
            assert_eq!(recorded[0].body["data"]["flags"], 64);
        }

        tokio::time::timeout(std::time::Duration::from_secs(2), twitch_started.notified())
            .await
            .expect("twitch post started");

        dl_discord::dispatch::dispatch(
            &adapter,
            &router,
            &component_interaction("slm:reject:tok1", true),
        )
        .await;

        release_twitch.notify_one();
        first.await.expect("first dispatch");

        assert_eq!(twitch_hits.load(Ordering::SeqCst), 1);

        {
            let recorded = calls.lock().expect("lock");
            let followups: Vec<&str> = recorded
                .iter()
                .filter(|call| call.path.contains("/webhooks/"))
                .filter_map(|call| call.body["content"].as_str())
                .collect();
            assert!(
                followups.contains(&MSG_SLM_PROPOSAL_IN_FLIGHT),
                "{followups:?}"
            );
            assert!(followups.contains(&"Verknüpft: dragskope"), "{followups:?}");
        }

        dl_discord::dispatch::dispatch(
            &adapter,
            &router,
            &component_interaction("slm:link:tok1", true),
        )
        .await;
        assert_eq!(twitch_hits.load(Ordering::SeqCst), 1);

        let recorded = calls.lock().expect("lock");
        let last_content = recorded
            .last()
            .and_then(|c| c.body["content"].as_str())
            .expect("last followup");
        assert_eq!(last_content, MSG_SLM_PROPOSAL_ALREADY_DONE);

        twitch_server.abort();
        discord_server.abort();
    }

    #[tokio::test]
    async fn slm_link_distinguishes_refused_certainly_not_done_and_unknown_without_raw_errors() {
        for (status, body, expected) in [
            (
                axum::http::StatusCode::NOT_FOUND,
                r#"{"error":"raw secret sql not found"}"#.to_string(),
                MSG_SLM_NOT_FOUND,
            ),
            (
                axum::http::StatusCode::UNAUTHORIZED,
                r#"{"error":"bad token detail"}"#.to_string(),
                MSG_UNAUTHORIZED,
            ),
            (
                axum::http::StatusCode::BAD_REQUEST,
                r#"{"error":"raw validation stacktrace"}"#.to_string(),
                MSG_SLM_REJECTED,
            ),
            (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"error":"pg deadlock raw"}"#.to_string(),
                MSG_SLM_UNKNOWN,
            ),
            (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "upstream unavailable".to_string(),
                MSG_SLM_UNKNOWN,
            ),
            (
                axum::http::StatusCode::OK,
                "not-json".to_string(),
                MSG_SLM_UNKNOWN,
            ),
        ] {
            let app = axum::Router::new().route(
                "/internal/twitch/v1/streamers/{login}/discord-profile",
                axum::routing::post(move || {
                    let body = body.clone();
                    async move { (status, body) }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let addr = listener.local_addr().expect("addr");
            let server = tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            let notifier = Arc::new(MockNotifier {
                embeds: Mutex::new(Vec::new()),
                statuses: Mutex::new(Vec::new()),
            });
            let (store, matcher) = matcher_for_test(
                format!("http://{addr}"),
                std::time::Duration::from_secs(2),
                Vec::new(),
                notifier,
            );
            put_pending(
                &store,
                "tok",
                json!({
                    "login": "dragskope",
                    "discord_user_id": "42",
                    "discord_display_name": "Drag"
                }),
            )
            .await;

            let reply = matcher.confirm_pending("tok", true, "<@99>").await;
            let content = reply.content.expect("content");
            assert_eq!(content, expected, "status={status}");
            assert!(!content.contains("DB-Write"));
            assert!(!content.contains("raw"));
            assert!(store.snapshot().pending.contains_key("tok"));
            server.abort();
        }
    }

    #[tokio::test]
    async fn slm_manual_submit_defers_and_reports_timeout_as_unknown_through_dispatcher() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalled twitch");
        let addr = listener.local_addr().expect("addr");
        let stalled_server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let (adapter, calls, _notify, discord_server) = mock_discord_api().await;
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (_store, matcher) = matcher_for_test(
            format!("http://{addr}"),
            std::time::Duration::from_millis(120),
            vec![MemberLite {
                user_id: 42,
                name: "drag".to_string(),
                ..MemberLite::default()
            }],
            notifier,
        );
        let mut router = InteractionRouter::gated(dl_discord::GuildGate::testing(7, &[]));
        register(&mut router, Some(matcher));
        let router = Arc::new(router);

        dl_discord::dispatch::dispatch(
            &adapter,
            &router,
            &modal_interaction("slm:manual_submit:dragskope", "42"),
        )
        .await;

        let recorded = calls.lock().expect("lock");
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].body["type"], 5);
        assert_eq!(recorded[0].body["data"]["flags"], 64);
        assert_eq!(recorded[1].body["content"], MSG_SLM_UNKNOWN);
        assert_eq!(recorded[1].body["flags"], 64);

        stalled_server.abort();
        discord_server.abort();
    }

    #[tokio::test]
    async fn a_new_manual_prompt_allows_linking_the_same_streamer_again() {
        let app = axum::Router::new().route(
            "/internal/twitch/v1/streamers/{login}/discord-profile",
            axum::routing::post(|| async {
                axum::Json(json!({ "ok": true, "login": "dragskope", "message": "updated" }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind twitch mock");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let notifier = Arc::new(MockNotifier {
            embeds: Mutex::new(Vec::new()),
            statuses: Mutex::new(Vec::new()),
        });
        let (_store, matcher) = matcher_for_test(
            format!("http://{addr}"),
            std::time::Duration::from_secs(5),
            vec![MemberLite {
                user_id: 42,
                name: "drag".to_string(),
                ..MemberLite::default()
            }],
            notifier,
        );
        let submit = BridgeInteraction {
            user_id: 7,
            author_can_manage_roles: true,
            options: std::collections::HashMap::from([("discord_input".to_string(), json!("42"))]),
            ..BridgeInteraction::default()
        };

        let first = matcher.handle_manual_submit("DragSkope", &submit).await;
        assert!(first.content.expect("first answer").contains("verknüpft."));
        let repeated = matcher.handle_manual_submit("DragSkope", &submit).await;
        assert!(repeated
            .content
            .expect("repeated answer")
            .contains(MSG_SLM_MANUAL_ALREADY_DONE));

        matcher.reopen_login("dragskope").await.expect("reopen");
        assert_eq!(
            matcher
                .post_manual_link_prompt("DragSkope", "kein Member")
                .await,
            CardResult::Posted
        );
        let again = matcher.handle_manual_submit("DragSkope", &submit).await;
        assert!(!again
            .content
            .expect("answer after new prompt")
            .contains(MSG_SLM_MANUAL_ALREADY_DONE));
        server.abort();
    }
}
