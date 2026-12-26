use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use regex::Regex;

pub const WINDOW_SECONDS: i64 = 3600;
pub const BURST_WINDOW_SECONDS: i64 = 60;
pub const CHANNEL_THRESHOLD: usize = 3;
pub const MESSAGE_THRESHOLD: usize = 3;
pub const NEW_ACCOUNT_MAX_AGE_HOURS: i64 = 720;
pub const NEW_MEMBER_MAX_JOIN_HOURS: i64 = 168;
pub const IMAGE_CHANNEL_THRESHOLD: usize = 2;
pub const IMAGE_MULTICHANNEL_WINDOW_SECONDS: i64 = 300;
pub const TAKEOVER_WINDOW_SECONDS: i64 = 30;
pub const TAKEOVER_IMAGE_CHANNELS: usize = 2;
pub const TAKEOVER_HEURISTIC_IMAGE_CHANNELS: usize = 3;
pub const TAKEOVER_WAVE_SECONDS: i64 = 120;
pub const TAKEOVER_CLEANUP_SECONDS: i64 = 120;
pub const TIMEOUT_MINUTES: i64 = 1440;
pub const PROPOSAL_TIMEOUT_MINUTES: i64 = 60;
pub const CASE_COOLDOWN_SECONDS: i64 = 600;
pub const HISTORY_MAX: usize = 20;
pub const HISTORY_USER_MAX: usize = 128;
const HISTORY_PRUNE_INTERVAL_SECONDS: i64 = 60;
pub const SUPPRESSED_USER_MAX: usize = 512;
pub const EVIDENCE_IMAGE_LIMIT: usize = 10;

pub const KEYWORDS: [&str; 15] = [
    "telegram",
    "dm me",
    "pm me",
    "friend request",
    "how to start earning",
    "100k",
    "usdt",
    "withdrawal",
    "payout",
    "profit",
    "woamax",
    "promo code",
    "bonus",
    "first 10 people",
    "earning $",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentMessage {
    pub channel_id: u64,
    pub message_id: u64,
    pub created_at: i64,
    pub content: String,
    pub attachment_count: u32,
    pub image_count: u32,
    pub image_urls: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BehaviorTriggerType {
    AccountTakeover,
    BurstRate,
    YoungAccountBurst,
    ImageMultichannel,
    ForeignInvite,
    Keyword,
}

impl BehaviorTriggerType {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::AccountTakeover => "account_takeover",
            Self::BurstRate => "burst_rate",
            Self::YoungAccountBurst => "young_account_burst",
            Self::ImageMultichannel => "image_multichannel",
            Self::ForeignInvite => "foreign_invite",
            Self::Keyword => "keyword",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BehaviorSeverity {
    Suspicious,
    Critical,
}

impl BehaviorSeverity {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Suspicious => "suspicious",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BehaviorActionHint {
    Ban,
    Timeout,
    Proposal,
}

impl BehaviorActionHint {
    pub fn as_label(self) -> &'static str {
        match self {
            Self::Ban => "ban",
            Self::Timeout => "timeout",
            Self::Proposal => "proposal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehaviorEvidence {
    pub window_seconds: i64,
    pub channel_ids: Vec<u64>,
    pub message_ids: Vec<u64>,
    pub message_count: usize,
    pub attachment_count: u32,
    pub image_count: u32,
    pub keyword_hit: bool,
    pub account_age_hours: i64,
    pub join_age_hours: Option<i64>,
    pub invite_code: Option<String>,
    pub image_urls: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehaviorSignal {
    pub trigger_type: BehaviorTriggerType,
    pub severity: BehaviorSeverity,
    pub action_hint: BehaviorActionHint,
    pub reason_code: String,
    pub account_is_new: bool,
    pub evidence: BehaviorEvidence,
    pub messages: Vec<RecentMessage>,
}

impl BehaviorSignal {
    pub fn source_label(&self) -> &'static str {
        "behavior"
    }

    pub fn trigger_label(&self) -> &'static str {
        self.trigger_type.as_label()
    }

    pub fn is_strong_takeover(&self) -> bool {
        self.trigger_type == BehaviorTriggerType::AccountTakeover
            && self
                .messages
                .iter()
                .map(|message| message.created_at)
                .max()
                .is_some_and(|latest| {
                    takeover_image_channels(&self.messages, latest)
                        >= TAKEOVER_HEURISTIC_IMAGE_CHANNELS
                })
    }

    fn suppression_level(&self) -> SuppressionLevel {
        if self.is_strong_takeover() {
            SuppressionLevel::StrongTakeover
        } else if self.trigger_type == BehaviorTriggerType::AccountTakeover {
            SuppressionLevel::Takeover
        } else {
            SuppressionLevel::Behavior
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SuppressionLevel {
    Behavior,
    Takeover,
    StrongTakeover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectOutcome {
    Ignore,
    Signal(Box<BehaviorSignal>),
    Cleanup,
}

impl DetectOutcome {
    pub fn into_signal(self) -> Option<BehaviorSignal> {
        match self {
            DetectOutcome::Signal(signal) => Some(*signal),
            DetectOutcome::Ignore | DetectOutcome::Cleanup => None,
        }
    }
}

#[async_trait::async_trait]
pub trait BehaviorDetectorPort: Send + Sync {
    async fn resolve_invite_guild(&self, code: &str) -> Option<u64>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BehaviorDetectorConfig {
    pub case_cooldown_seconds: i64,
}

impl Default for BehaviorDetectorConfig {
    fn default() -> Self {
        Self {
            case_cooldown_seconds: CASE_COOLDOWN_SECONDS,
        }
    }
}

#[derive(Default)]
struct DetectorState {
    history: HashMap<u64, VecDeque<RecentMessage>>,
    history_clock: i64,
    history_pruned_at: i64,
    active: HashSet<u64>,
    suppressed_until: HashMap<u64, (i64, SuppressionLevel)>,
    cleanup_until: HashMap<u64, i64>,
    cleanup_deleted: HashMap<u64, u32>,
}

impl DetectorState {
    fn expire_history(&mut self, user_id: u64, now: i64) {
        let cutoff = now - WINDOW_SECONDS;
        if let Some(messages) = self.history.get_mut(&user_id) {
            messages.retain(|message| message.created_at >= cutoff);
            if messages.is_empty() {
                self.history.remove(&user_id);
            }
        }
        let needs_slot =
            self.history.len() >= HISTORY_USER_MAX && !self.history.contains_key(&user_id);
        let prune_due = now < self.history_clock
            || now - self.history_pruned_at >= HISTORY_PRUNE_INTERVAL_SECONDS;
        if needs_slot || prune_due {
            prune_history(&mut self.history, now.max(self.history_clock), user_id);
            self.history_pruned_at = now;
        }
        self.history_clock = now;
    }

    fn record_recent(
        &mut self,
        event: &dl_discord::MessageEvent,
        now: i64,
        is_edit: bool,
    ) -> Vec<RecentMessage> {
        self.expire_history(event.author_id, now);
        let history = &mut self.history;
        let recent = {
            let entry = history.entry(event.author_id).or_default();
            match entry
                .iter_mut()
                .find(|known| known.message_id == event.message_id)
            {
                Some(known) => {
                    let created_at = message_time(event, Some(known), is_edit, now);
                    *known = event_to_recent(event, created_at);
                }
                None => entry.push_back(event_to_recent(
                    event,
                    message_time(event, None, is_edit, now),
                )),
            }
            while entry.len() > HISTORY_MAX {
                entry.pop_front();
            }
            let cutoff = now - WINDOW_SECONDS;
            entry.retain(|message| message.created_at >= cutoff);
            entry.iter().cloned().collect()
        };
        while history.len() > HISTORY_USER_MAX {
            if !evict_oldest_history(history, event.author_id) {
                break;
            }
        }
        recent
    }

    fn suppressed_level(&mut self, user_id: u64, now: i64) -> Option<SuppressionLevel> {
        let (until, level) = *self.suppressed_until.get(&user_id)?;
        if until > now {
            return Some(level);
        }
        self.suppressed_until.remove(&user_id);
        None
    }

    fn in_cleanup(&mut self, user_id: u64, now: i64) -> bool {
        let Some(until) = self.cleanup_until.get(&user_id) else {
            return false;
        };
        if *until > now {
            return true;
        }
        self.cleanup_until.remove(&user_id);
        false
    }
}

struct ActiveClaim<'a> {
    detector: &'a BehaviorDetector,
    user_id: u64,
}

impl Drop for ActiveClaim<'_> {
    fn drop(&mut self) {
        self.detector.state().active.remove(&self.user_id);
    }
}

pub struct BehaviorDetector {
    port: Arc<dyn BehaviorDetectorPort>,
    config: BehaviorDetectorConfig,
    state: Mutex<DetectorState>,
}

impl BehaviorDetector {
    pub fn new(port: Arc<dyn BehaviorDetectorPort>) -> Arc<Self> {
        Self::new_with_config(port, BehaviorDetectorConfig::default())
    }

    pub fn new_with_config(
        port: Arc<dyn BehaviorDetectorPort>,
        config: BehaviorDetectorConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            port,
            config,
            state: Mutex::new(DetectorState::default()),
        })
    }

    fn state(&self) -> MutexGuard<'_, DetectorState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub async fn detect(
        self: &Arc<Self>,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        is_edit: bool,
    ) -> DetectOutcome {
        self.detect_at(guild_id, event, is_edit, chrono::Utc::now().timestamp())
            .await
    }

    async fn detect_at(
        self: &Arc<Self>,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        is_edit: bool,
        wall: i64,
    ) -> DetectOutcome {
        if !event.author_staff_status_known || event.author_is_staff {
            return DetectOutcome::Ignore;
        }
        let (recent, suppressed) = {
            let mut state = self.state();
            if state.in_cleanup(event.author_id, wall) {
                return DetectOutcome::Cleanup;
            }
            let recent = state.record_recent(event, wall, is_edit);
            (recent, state.suppressed_level(event.author_id, wall))
        };
        let clock = event_clock(&recent);
        let Some(claim) = self.try_claim(event.author_id) else {
            return DetectOutcome::Ignore;
        };
        let signal = match suppressed {
            None => self.run_detection(guild_id, event, &recent, clock).await,
            Some(level) => takeover_signal(event, &recent, clock)
                .filter(|signal| signal.suppression_level() > level),
        };
        drop(claim);
        match signal {
            Some(signal) => {
                self.suppress_user(event.author_id, wall, signal.suppression_level());
                DetectOutcome::Signal(Box::new(signal))
            }
            None => DetectOutcome::Ignore,
        }
    }

    fn try_claim(&self, user_id: u64) -> Option<ActiveClaim<'_>> {
        self.state().active.insert(user_id).then(|| ActiveClaim {
            detector: self,
            user_id,
        })
    }

    fn suppress_user(&self, user_id: u64, now: i64, level: SuppressionLevel) {
        let mut state = self.state();
        let suppressed = &mut state.suppressed_until;
        suppressed.retain(|_, (until, _)| *until > now);
        suppressed.insert(user_id, (now + self.config.case_cooldown_seconds, level));
        while suppressed.len() > SUPPRESSED_USER_MAX {
            let Some(victim) = suppressed
                .iter()
                .min_by_key(|(user_id, (until, _))| (*until, *user_id))
                .map(|(user_id, _)| *user_id)
            else {
                break;
            };
            suppressed.remove(&victim);
        }
    }

    pub async fn arm_takeover_cleanup(&self, user_id: u64) {
        let now = chrono::Utc::now().timestamp();
        let mut state = self.state();
        let DetectorState {
            cleanup_until: cleanup,
            cleanup_deleted: deleted,
            ..
        } = &mut *state;
        cleanup.retain(|_, until| *until > now);
        cleanup.insert(user_id, now + TAKEOVER_CLEANUP_SECONDS);
        while cleanup.len() > SUPPRESSED_USER_MAX {
            let Some(victim) = cleanup
                .iter()
                .min_by_key(|(user_id, until)| (*until, *user_id))
                .map(|(user_id, _)| *user_id)
            else {
                break;
            };
            cleanup.remove(&victim);
        }
        deleted.retain(|user, _| cleanup.contains_key(user));
        deleted.insert(user_id, 0);
    }

    pub async fn note_cleanup_delete(&self, user_id: u64, deleted_ok: bool) -> u32 {
        let mut state = self.state();
        let entry = state.cleanup_deleted.entry(user_id).or_insert(0);
        if deleted_ok {
            *entry = entry.saturating_add(1);
        }
        *entry
    }

    pub async fn recent_message_count(&self, user_id: u64, window_seconds: i64) -> u64 {
        let state = self.state();
        let Some(messages) = state.history.get(&user_id) else {
            return 0;
        };
        let expired_before = state.history_clock - WINDOW_SECONDS;
        let live = || {
            messages
                .iter()
                .filter(move |message| message.created_at >= expired_before)
        };
        let now = live()
            .map(|message| message.created_at)
            .max()
            .unwrap_or_else(|| chrono::Utc::now().timestamp());
        let cutoff = now - window_seconds;
        live()
            .filter(|message| message.created_at >= cutoff)
            .count() as u64
    }

    pub async fn clear_user_after_moderator_reversal(&self, user_id: u64) {
        let mut state = self.state();
        state.history.remove(&user_id);
        state.active.remove(&user_id);
        state.suppressed_until.remove(&user_id);
        state.cleanup_until.remove(&user_id);
        state.cleanup_deleted.remove(&user_id);
    }

    #[cfg(test)]
    pub async fn cleanup_armed(&self, user_id: u64) -> bool {
        let now = chrono::Utc::now().timestamp();
        self.state()
            .cleanup_until
            .get(&user_id)
            .is_some_and(|until| *until > now)
    }

    async fn foreign_invite_code(&self, guild_id: u64, content: &str) -> Option<String> {
        for code in extract_invite_codes(content) {
            match self.port.resolve_invite_guild(&code).await {
                Some(invite_guild_id) if invite_guild_id == guild_id => {}
                Some(_) => return Some(code),
                None => {
                    tracing::debug!(
                        guild_id,
                        %code,
                        "BehaviorDetector: invite unresolved; not treated as foreign"
                    );
                }
            }
        }
        None
    }

    async fn run_detection(
        &self,
        guild_id: u64,
        event: &dl_discord::MessageEvent,
        recent: &[RecentMessage],
        now: i64,
    ) -> Option<BehaviorSignal> {
        if let Some(signal) = takeover_signal(event, recent, now) {
            return Some(signal);
        }

        if let Some(code) = self.foreign_invite_code(guild_id, &event.content).await {
            return Some(build_signal(
                event,
                now,
                BehaviorTriggerType::ForeignInvite,
                BehaviorSeverity::Suspicious,
                BehaviorActionHint::Proposal,
                "behavior:foreign_invite",
                WINDOW_SECONDS,
                vec![event_to_recent(event, now)],
                Some(code),
            ));
        }

        if should_trigger(recent, now).is_some() {
            let burst_cutoff = now - BURST_WINDOW_SECONDS;
            let burst_window: Vec<RecentMessage> = recent
                .iter()
                .filter(|message| message.created_at >= burst_cutoff)
                .cloned()
                .collect();
            let trigger = if is_new_account(event.author_created_at, event.author_joined_at, now) {
                BehaviorTriggerType::YoungAccountBurst
            } else {
                BehaviorTriggerType::BurstRate
            };
            return Some(build_signal(
                event,
                now,
                trigger,
                BehaviorSeverity::Suspicious,
                BehaviorActionHint::Proposal,
                "behavior:burst_rate",
                BURST_WINDOW_SECONDS,
                burst_window,
                None,
            ));
        }

        if is_image_multi_channel(recent, now) {
            let cutoff = now - IMAGE_MULTICHANNEL_WINDOW_SECONDS;
            let image_window: Vec<RecentMessage> = recent
                .iter()
                .filter(|message| message.image_count > 0 && message.created_at >= cutoff)
                .cloned()
                .collect();
            return Some(build_signal(
                event,
                now,
                BehaviorTriggerType::ImageMultichannel,
                BehaviorSeverity::Suspicious,
                BehaviorActionHint::Proposal,
                "behavior:image_multichannel",
                IMAGE_MULTICHANNEL_WINDOW_SECONDS,
                image_window,
                None,
            ));
        }

        if contains_suspicious_text(&event.content) {
            return Some(build_signal(
                event,
                now,
                BehaviorTriggerType::Keyword,
                BehaviorSeverity::Suspicious,
                BehaviorActionHint::Proposal,
                "behavior:keyword",
                WINDOW_SECONDS,
                vec![event_to_recent(event, now)],
                None,
            ));
        }

        None
    }
}

fn takeover_signal(
    event: &dl_discord::MessageEvent,
    recent: &[RecentMessage],
    now: i64,
) -> Option<BehaviorSignal> {
    let (_reason, wave) = detect_takeover(recent, now)?;
    Some(build_signal(
        event,
        now,
        BehaviorTriggerType::AccountTakeover,
        BehaviorSeverity::Critical,
        takeover_action_hint(event.author_created_at, event.author_joined_at, now),
        "behavior:account_takeover",
        TAKEOVER_WINDOW_SECONDS,
        wave,
        None,
    ))
}

const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

pub(crate) fn attachment_key(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}

fn attachment_uploaded_at(url: &str) -> Option<i64> {
    let mut segments = attachment_key(url).split('/');
    segments.find(|segment| *segment == "attachments")?;
    segments.next()?;
    let id: u64 = segments.next()?.parse().ok()?;
    i64::try_from(((id >> 22) + DISCORD_EPOCH_MS) / 1000).ok()
}

fn newest_upload<'a>(urls: impl IntoIterator<Item = &'a String>) -> Option<i64> {
    let mut newest = None;
    for url in urls {
        newest = newest.max(Some(attachment_uploaded_at(url)?));
    }
    newest
}

fn message_time(
    event: &dl_discord::MessageEvent,
    known: Option<&RecentMessage>,
    is_edit: bool,
    wall: i64,
) -> i64 {
    let posted_at = event.message_created_at.timestamp();
    if !is_edit {
        return posted_at;
    }
    let previous = known.map_or(posted_at, |known| known.created_at);
    let known_urls = known.map_or(&[][..], |known| known.image_urls.as_slice());
    let new_images: Vec<&String> = event
        .image_attachment_urls
        .iter()
        .filter(|url| {
            !known_urls
                .iter()
                .any(|seen| attachment_key(seen) == attachment_key(url))
        })
        .collect();
    let more_images = known.is_some_and(|known| event.image_attachment_count > known.image_count);
    if new_images.is_empty() {
        return if more_images { wall } else { previous };
    }
    let unparsed = if known.is_some() { wall } else { posted_at };
    newest_upload(new_images).map_or(unparsed, |uploaded| uploaded.max(previous))
}

fn event_clock(recent: &[RecentMessage]) -> i64 {
    recent
        .iter()
        .map(|message| message.created_at)
        .max()
        .unwrap_or_else(|| chrono::Utc::now().timestamp())
}

fn event_to_recent(event: &dl_discord::MessageEvent, created_at: i64) -> RecentMessage {
    RecentMessage {
        channel_id: event.channel_id,
        message_id: event.message_id,
        created_at,
        content: event.content.clone(),
        attachment_count: event.attachment_count,
        image_count: event.image_attachment_count,
        image_urls: event.image_attachment_urls.clone(),
    }
}

fn prune_history(
    history: &mut HashMap<u64, VecDeque<RecentMessage>>,
    now: i64,
    protected_user_id: u64,
) {
    let cutoff = now - WINDOW_SECONDS;
    history.retain(|_, messages| {
        messages.retain(|message| message.created_at >= cutoff);
        !messages.is_empty()
    });
    while history.len() >= HISTORY_USER_MAX && !history.contains_key(&protected_user_id) {
        if !evict_oldest_history(history, protected_user_id) {
            break;
        }
    }
}

fn evict_oldest_history(
    history: &mut HashMap<u64, VecDeque<RecentMessage>>,
    protected_user_id: u64,
) -> bool {
    let victim = history
        .iter()
        .filter(|(user_id, _)| **user_id != protected_user_id)
        .min_by_key(|(user_id, messages)| {
            (
                messages
                    .back()
                    .map(|message| message.created_at)
                    .unwrap_or(i64::MIN),
                **user_id,
            )
        })
        .map(|(user_id, _)| *user_id);
    if let Some(user_id) = victim {
        history.remove(&user_id);
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn build_signal(
    event: &dl_discord::MessageEvent,
    now: i64,
    trigger_type: BehaviorTriggerType,
    severity: BehaviorSeverity,
    action_hint: BehaviorActionHint,
    reason_code: &str,
    window_seconds: i64,
    messages: Vec<RecentMessage>,
    invite_code: Option<String>,
) -> BehaviorSignal {
    let account_age_hours = ((now - event.author_created_at).max(0)) / 3600;
    let join_age_hours = event
        .author_joined_at
        .map(|joined_at| ((now - joined_at).max(0)) / 3600);
    BehaviorSignal {
        trigger_type,
        severity,
        action_hint,
        reason_code: reason_code.to_string(),
        account_is_new: is_new_account(event.author_created_at, event.author_joined_at, now),
        evidence: build_evidence(
            window_seconds,
            &messages,
            event.message_id,
            account_age_hours,
            join_age_hours,
            invite_code,
        ),
        messages,
    }
}

fn build_evidence(
    window_seconds: i64,
    messages: &[RecentMessage],
    event_message_id: u64,
    account_age_hours: i64,
    join_age_hours: Option<i64>,
    invite_code: Option<String>,
) -> BehaviorEvidence {
    let mut channel_ids = messages
        .iter()
        .map(|message| message.channel_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    channel_ids.sort_unstable();
    let message_ids = messages
        .iter()
        .map(|message| message.message_id)
        .collect::<Vec<_>>();
    let attachment_count = messages
        .iter()
        .map(|message| message.attachment_count)
        .sum();
    let image_count = messages.iter().map(|message| message.image_count).sum();
    let keyword_hit = messages
        .iter()
        .any(|message| contains_suspicious_text(&message.content));
    let image_urls = single_message_image_urls(messages, event_message_id);

    BehaviorEvidence {
        window_seconds,
        channel_ids,
        message_ids,
        message_count: messages.len(),
        attachment_count,
        image_count,
        keyword_hit,
        account_age_hours,
        join_age_hours,
        invite_code,
        image_urls,
    }
}

fn single_message_image_urls(messages: &[RecentMessage], event_message_id: u64) -> Vec<String> {
    let chosen = messages
        .iter()
        .find(|message| message.message_id == event_message_id && !message.image_urls.is_empty())
        .or_else(|| {
            messages
                .iter()
                .filter(|message| !message.image_urls.is_empty())
                .max_by_key(|message| message.image_urls.len())
        });
    let Some(message) = chosen else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    message
        .image_urls
        .iter()
        .filter(|url| seen.insert((*url).clone()))
        .take(EVIDENCE_IMAGE_LIMIT)
        .cloned()
        .collect()
}

fn takeover_action_hint(created_at: i64, joined_at: Option<i64>, now: i64) -> BehaviorActionHint {
    if is_new_account(created_at, joined_at, now) {
        BehaviorActionHint::Ban
    } else {
        BehaviorActionHint::Timeout
    }
}

pub fn contains_suspicious_text(text: &str) -> bool {
    static KEYWORD_RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = KEYWORD_RE.get_or_init(|| {
        let alternatives = KEYWORDS
            .iter()
            .map(|keyword| regex::escape(keyword))
            .collect::<Vec<_>>()
            .join("|");
        Regex::new(&format!("(?i)({alternatives})")).ok()
    });
    if let Some(re) = re {
        return re.is_match(text);
    }
    let lower = text.to_lowercase();
    KEYWORDS.iter().any(|keyword| lower.contains(keyword))
}

pub fn extract_invite_codes(text: &str) -> Vec<String> {
    static INVITE_RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = INVITE_RE.get_or_init(|| {
        Regex::new(
            r"(?ix)
            (?:^|[^A-Z0-9_.-])
            (?:https?://)?
            (?:(?:ptb|canary)\.)?
            (?:
                discord\.gg/
                |
                discord(?:app)?\.com/invite/
            )
            ([A-Z0-9-]+)
            ",
        )
        .ok()
    });
    let Some(re) = re else {
        tracing::warn!("BehaviorDetector: invite regex unavailable");
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut codes = Vec::new();
    for caps in re.captures_iter(text) {
        let Some(code) = caps.get(1).map(|m| m.as_str().to_string()) else {
            continue;
        };
        if seen.insert(code.clone()) {
            codes.push(code);
        }
    }
    codes
}

pub fn detect_takeover(
    messages: &[RecentMessage],
    now: i64,
) -> Option<(String, Vec<RecentMessage>)> {
    let trigger_cutoff = now - TAKEOVER_WINDOW_SECONDS;
    let image_count: u32 = messages
        .iter()
        .filter(|message| message.created_at >= trigger_cutoff)
        .map(|message| message.image_count)
        .sum();
    let image_channels = takeover_image_channels(messages, now);
    if image_channels < TAKEOVER_IMAGE_CHANNELS {
        return None;
    }
    let wave_cutoff = now - TAKEOVER_WAVE_SECONDS;
    let wave = messages
        .iter()
        .filter(|message| message.created_at >= wave_cutoff)
        .cloned()
        .collect::<Vec<_>>();
    Some((
        format!("account_takeover:{image_count}:{image_channels}:{TAKEOVER_WINDOW_SECONDS}"),
        wave,
    ))
}

fn takeover_image_channels(messages: &[RecentMessage], now: i64) -> usize {
    let trigger_cutoff = now - TAKEOVER_WINDOW_SECONDS;
    messages
        .iter()
        .filter(|message| message.created_at >= trigger_cutoff && message.image_count > 0)
        .map(|message| message.channel_id)
        .collect::<HashSet<_>>()
        .len()
}

pub fn should_trigger(messages: &[RecentMessage], now: i64) -> Option<(String, [i64; 4])> {
    let cutoff = now - BURST_WINDOW_SECONDS;
    let windowed: Vec<&RecentMessage> = messages
        .iter()
        .filter(|message| message.created_at >= cutoff)
        .collect();
    if windowed.is_empty() {
        return None;
    }
    let unique_channels = windowed
        .iter()
        .map(|message| message.channel_id)
        .collect::<HashSet<_>>();
    let total = windowed.len();
    let attachment_count = windowed
        .iter()
        .filter(|message| message.attachment_count > 0)
        .count();
    let attachment_channels = windowed
        .iter()
        .filter(|message| message.attachment_count > 0)
        .map(|message| message.channel_id)
        .collect::<HashSet<_>>();
    let keyword_hit = windowed
        .iter()
        .any(|message| contains_suspicious_text(&message.content));

    let multi_channel_burst =
        unique_channels.len() >= CHANNEL_THRESHOLD && total >= MESSAGE_THRESHOLD;
    let two_channel_sus =
        unique_channels.len() >= 2 && total >= 2 && (keyword_hit || attachment_count > 0);
    let attachment_multi_channel = attachment_channels.len() >= 2;

    if !(multi_channel_burst || two_channel_sus || attachment_multi_channel) {
        return None;
    }

    Some((
        "behavior:burst_rate".to_string(),
        [
            unique_channels.len() as i64,
            total as i64,
            attachment_count as i64,
            i64::from(keyword_hit),
        ],
    ))
}

pub fn is_image_multi_channel(messages: &[RecentMessage], now: i64) -> bool {
    let cutoff = now - IMAGE_MULTICHANNEL_WINDOW_SECONDS;
    let channels_with_images = messages
        .iter()
        .filter(|message| message.image_count > 0 && message.created_at >= cutoff)
        .map(|message| message.channel_id)
        .collect::<HashSet<_>>();
    channels_with_images.len() >= IMAGE_CHANNEL_THRESHOLD
}

pub fn is_new_account(created_at: i64, joined_at: Option<i64>, now: i64) -> bool {
    let account_new = now - created_at < NEW_ACCOUNT_MAX_AGE_HOURS * 3600;
    let joined_new = joined_at
        .map(|joined| now - joined < NEW_MEMBER_MAX_JOIN_HOURS * 3600)
        .unwrap_or(false);
    account_new && joined_new
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use tokio::sync::Mutex;

    fn recent(
        channel_id: u64,
        message_id: u64,
        secs_ago: i64,
        content: &str,
        images: u32,
    ) -> RecentMessage {
        RecentMessage {
            channel_id,
            message_id,
            created_at: 1_000_000 - secs_ago,
            content: content.to_string(),
            attachment_count: images,
            image_count: images,
            image_urls: (0..images)
                .map(|idx| format!("https://img/{message_id}-{idx}.png"))
                .collect(),
        }
    }

    fn event(
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        content: &str,
        created_at: i64,
        joined_at: Option<i64>,
    ) -> dl_discord::MessageEvent {
        dl_discord::MessageEvent {
            guild_id: Some(1),
            channel_id,
            message_id,
            author_id: user_id,
            author_display_name: format!("user-{user_id}"),
            author_is_admin: false,
            author_can_manage_messages: false,
            author_can_manage_guild: false,
            author_is_staff: false,
            author_staff_status_known: true,
            content: content.to_string(),
            message_created_at: chrono::Utc::now(),
            is_reply: false,
            reply_message_id: None,
            reply_channel_id: None,
            attachment_count: 0,
            image_attachment_count: 0,
            image_attachment_urls: Vec::new(),
            attachments: Vec::new(),
            author_created_at: created_at,
            author_joined_at: joined_at,
        }
    }

    fn image_event(
        user_id: u64,
        channel_id: u64,
        message_id: u64,
        created_at: i64,
        joined_at: Option<i64>,
    ) -> dl_discord::MessageEvent {
        let mut event = event(user_id, channel_id, message_id, "", created_at, joined_at);
        event.attachment_count = 1;
        event.image_attachment_count = 1;
        event.image_attachment_urls = vec![format!("https://img/{message_id}.png")];
        event
    }

    #[derive(Default)]
    struct FakePort {
        resolves: Mutex<HashMap<String, Option<u64>>>,
    }

    #[async_trait::async_trait]
    impl BehaviorDetectorPort for FakePort {
        async fn resolve_invite_guild(&self, code: &str) -> Option<u64> {
            self.resolves.lock().await.get(code).copied().flatten()
        }
    }

    #[test]
    fn invite_extraction_detects_real_invite_urls_only() {
        let text = "\
            discord.gg/Vanity-Code \
            https://discord.com/invite/AbC123?utm=1 \
            http://discordapp.com/invite/oldCode. \
            https://ptb.discord.com/invite/PTB \
            https://canary.discord.com/invite/CANARY \
            https://discord.com/channels/1/2/3 \
            https://discord.com/users/42";

        assert_eq!(
            extract_invite_codes(text),
            vec!["Vanity-Code", "AbC123", "oldCode", "PTB", "CANARY"]
        );
        assert!(extract_invite_codes("https://discord.com/channels/1/2/3").is_empty());
    }

    #[test]
    fn takeover_detection_requires_images_in_two_channels_within_30s() {
        let now = 1_000_000;
        assert!(
            detect_takeover(&[recent(1, 10, 10, "", 1), recent(2, 11, 5, "", 1)], now).is_some()
        );
        assert!(
            detect_takeover(&[recent(1, 10, 10, "", 1), recent(1, 11, 5, "", 2)], now).is_none()
        );
        assert!(
            detect_takeover(&[recent(1, 10, 60, "", 1), recent(2, 11, 5, "", 1)], now).is_none()
        );
    }

    #[test]
    fn burst_trigger_keeps_channel_message_attachment_keyword_meta() {
        let now = 1_000_000;
        let messages = vec![
            recent(1, 10, 30, "join my telegram", 0),
            recent(2, 11, 20, "hi", 0),
        ];
        let (_reason, meta) = should_trigger(&messages, now).expect("trigger");

        assert_eq!(meta, [2, 2, 0, 1]);
        assert!(should_trigger(
            &[recent(1, 10, 30, "hi", 0), recent(2, 11, 20, "ho", 0)],
            now
        )
        .is_none());
    }

    #[test]
    fn image_multichannel_uses_five_minute_window() {
        let now = 1_000_000;
        assert!(is_image_multi_channel(
            &[recent(1, 10, 30, "", 1), recent(2, 11, 10, "", 1)],
            now
        ));
        assert!(!is_image_multi_channel(
            &[recent(1, 10, 301, "", 1), recent(2, 11, 10, "", 1)],
            now
        ));
    }

    #[test]
    fn should_trigger_ignores_activity_spread_beyond_burst_window() {
        let now = 1_000_000;
        assert!(should_trigger(
            &[
                recent(1, 10, 200, "hi", 0),
                recent(2, 11, 120, "ho", 0),
                recent(3, 12, 0, "he", 0),
            ],
            now
        )
        .is_none());
        assert!(should_trigger(
            &[
                recent(1, 10, 40, "hi", 0),
                recent(2, 11, 20, "ho", 0),
                recent(3, 12, 0, "he", 0),
            ],
            now
        )
        .is_some());
    }

    #[test]
    fn should_trigger_attachment_multichannel_respects_burst_window() {
        let now = 1_000_000;
        assert!(
            should_trigger(&[recent(1, 10, 200, "", 1), recent(2, 11, 0, "", 1)], now).is_none()
        );
        assert!(
            should_trigger(&[recent(1, 10, 40, "", 1), recent(2, 11, 0, "", 1)], now).is_some()
        );
    }

    #[tokio::test]
    async fn detector_returns_takeover_signal_once_and_suppresses_followups() {
        let now = chrono::Utc::now().timestamp();
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 3600);

        assert_eq!(
            detector
                .detect(1, &image_event(100, 10, 1000, created_at, joined_at), false)
                .await,
            DetectOutcome::Ignore
        );
        let signal = detector
            .detect(1, &image_event(100, 11, 1001, created_at, joined_at), false)
            .await
            .into_signal()
            .expect("takeover signal");

        assert_eq!(signal.trigger_type, BehaviorTriggerType::AccountTakeover);
        assert_eq!(signal.severity, BehaviorSeverity::Critical);
        assert_eq!(signal.action_hint, BehaviorActionHint::Ban);
        assert_eq!(signal.evidence.channel_ids, vec![10, 11]);
        assert_eq!(signal.evidence.image_count, 2);
        assert!(!signal.is_strong_takeover());
        let escalated = detector
            .detect(1, &image_event(100, 12, 1002, created_at, joined_at), false)
            .await
            .into_signal()
            .expect("escalated takeover signal");
        assert!(escalated.is_strong_takeover());
        assert_eq!(escalated.evidence.message_ids, vec![1000, 1001, 1002]);
        assert_eq!(
            detector
                .detect(1, &image_event(100, 13, 1003, created_at, joined_at), false)
                .await,
            DetectOutcome::Ignore
        );
        detector.arm_takeover_cleanup(100).await;
        assert_eq!(
            detector
                .detect(1, &image_event(100, 14, 1004, created_at, joined_at), false)
                .await,
            DetectOutcome::Cleanup
        );
    }

    #[tokio::test]
    async fn edit_adding_images_updates_the_recorded_message_and_escalates_after_a_burst() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 400 * 24 * 3600;
        let joined_at = Some(now - 300 * 24 * 3600);
        let mut outcomes = Vec::new();
        for index in 0..3u64 {
            let mut plain = image_event(200, 20 + index, 2000 + index, created_at, joined_at);
            plain.content = ".".to_string();
            plain.attachment_count = 0;
            plain.image_attachment_count = 0;
            plain.image_attachment_urls.clear();
            plain.attachments.clear();
            outcomes.push(detector.detect(1, &plain, false).await);
        }
        let burst = outcomes
            .pop()
            .and_then(DetectOutcome::into_signal)
            .expect("burst signal");
        assert_eq!(burst.trigger_type, BehaviorTriggerType::BurstRate);
        assert_eq!(
            detector
                .detect(1, &image_event(200, 20, 2000, created_at, joined_at), false)
                .await,
            DetectOutcome::Ignore
        );
        let takeover = detector
            .detect(1, &image_event(200, 21, 2001, created_at, joined_at), false)
            .await
            .into_signal()
            .expect("takeover after edits");
        assert_eq!(takeover.trigger_type, BehaviorTriggerType::AccountTakeover);
        assert_eq!(takeover.evidence.message_ids, vec![2000, 2001, 2002]);
        assert_eq!(takeover.evidence.image_count, 2);
    }

    fn discord_image_url(channel_id: u64, uploaded_at: i64, seq: u64, query: &str) -> String {
        let millis = u64::try_from(uploaded_at * 1000).expect("positive time") - DISCORD_EPOCH_MS;
        let id = (millis << 22) | seq;
        format!("https://cdn.discordapp.com/attachments/{channel_id}/{id}/image.png?{query}")
    }

    fn discord_image_event(
        message_id: u64,
        posted_at: i64,
        uploaded_at: i64,
    ) -> dl_discord::MessageEvent {
        let mut event = image_event(message_id, message_id, message_id, 0, None);
        event.message_created_at =
            chrono::DateTime::from_timestamp(posted_at, 0).expect("timestamp");
        event.image_attachment_urls = vec![discord_image_url(message_id, uploaded_at, 1, "hm=a")];
        event
    }

    #[test]
    fn attachment_identity_ignores_the_signed_query() {
        let url = discord_image_url(30, 1_700_000_000, 5, "ex=1&hm=a");
        assert_eq!(
            attachment_key(&url),
            attachment_key(&discord_image_url(30, 1_700_000_000, 5, "ex=2&hm=b"))
        );
        assert_ne!(
            attachment_key(&url),
            attachment_key(&discord_image_url(30, 1_700_000_000, 6, "ex=1&hm=a"))
        );
        assert_eq!(attachment_uploaded_at(&url), Some(1_700_000_000));
        assert_eq!(attachment_uploaded_at("https://img/1.png"), None);
    }

    #[tokio::test]
    async fn message_times_come_from_discord_not_from_processing() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let posted = discord_image_event(3000, now - 600, now - 600);
        detector.state().record_recent(&posted, now, false);

        let mut typo_fix = posted.clone();
        typo_fix.content = "Slot frei".to_string();
        typo_fix.image_attachment_urls = vec![discord_image_url(3000, now - 600, 1, "hm=b")];
        let recent = detector.state().record_recent(&typo_fix, now, true);
        assert_eq!(recent[0].created_at, now - 600);
        assert_eq!(recent[0].content, "Slot frei");

        let mut more_images = typo_fix.clone();
        more_images
            .image_attachment_urls
            .push(discord_image_url(3000, now - 150, 2, "hm=c"));
        more_images.image_attachment_count = 2;
        let recent = detector.state().record_recent(&more_images, now, true);
        assert_eq!(recent[0].created_at, now - 150);

        let mut swapped = more_images.clone();
        swapped.image_attachment_urls = vec![discord_image_url(3000, now - 140, 3, "hm=d")];
        swapped.image_attachment_count = 1;
        let recent = detector.state().record_recent(&swapped, now, true);
        assert_eq!(recent[0].created_at, now - 140);

        let mut unparsed_added = swapped.clone();
        unparsed_added
            .image_attachment_urls
            .push("https://img/added.png".to_string());
        unparsed_added.image_attachment_count = 2;
        let recent = detector.state().record_recent(&unparsed_added, now, true);
        assert_eq!(recent[0].created_at, now);

        let old_unknown = discord_image_event(3100, now - 1800, now - 1800);
        let mut old_unknown_text = old_unknown.clone();
        old_unknown_text.image_attachment_count = 0;
        old_unknown_text.image_attachment_urls.clear();
        let recent = detector.state().record_recent(&old_unknown_text, now, true);
        assert_eq!(recent[0].created_at, now - 1800);
        let recent = detector.state().record_recent(&old_unknown, now, true);
        assert_eq!(recent[0].created_at, now - 1800);

        let pruned_dot_images = discord_image_event(3400, now - 2 * 3600, now - 90);
        let recent = detector
            .state()
            .record_recent(&pruned_dot_images, now, true);
        let stored = recent.iter().find(|message| message.message_id == 3400);
        assert_eq!(stored.map(|message| message.created_at), Some(now - 90));

        let mut unparsed_unknown = image_event(3500, 35, 3500, 0, None);
        unparsed_unknown.message_created_at =
            chrono::DateTime::from_timestamp(now - 50, 0).expect("timestamp");
        let recent = detector.state().record_recent(&unparsed_unknown, now, true);
        assert_eq!(recent[0].created_at, now - 50);

        let delayed_create = discord_image_event(3300, now - 200, now - 200);
        let recent = detector.state().record_recent(&delayed_create, now, false);
        assert_eq!(recent[0].created_at, now - 200);
    }

    #[tokio::test]
    async fn edit_wave_processed_late_still_reaches_the_strong_takeover() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let start = chrono::Utc::now().timestamp() - 300;
        let mut dots = Vec::new();
        for idx in 0..7_u64 {
            let posted_at = start + idx as i64;
            let mut dot = event(
                700,
                70 + idx,
                7000 + idx,
                ".",
                start - 400 * 24 * 3600,
                None,
            );
            dot.message_created_at =
                chrono::DateTime::from_timestamp(posted_at, 0).expect("timestamp");
            detector.detect_at(1, &dot, false, posted_at).await;
            dots.push(dot);
        }
        let mut strongest = None;
        for (idx, dot) in dots.iter().enumerate() {
            let mut edit = dot.clone();
            edit.content.clear();
            edit.attachment_count = 4;
            edit.image_attachment_count = 4;
            edit.image_attachment_urls = (0..4)
                .map(|seq| discord_image_url(dot.channel_id, start + 20 + idx as i64, seq, "hm=a"))
                .collect();
            let processed_at = start + 150 + 40 * idx as i64;
            if let Some(signal) = detector
                .detect_at(1, &edit, true, processed_at)
                .await
                .into_signal()
            {
                strongest = Some(signal);
            }
        }
        let signal = strongest.expect("takeover signal for the late edit wave");
        assert!(signal.is_strong_takeover());
    }

    #[tokio::test]
    async fn backlog_drained_at_once_keeps_the_real_spacing_of_posts() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let wall = chrono::Utc::now().timestamp();
        let mut outcomes = Vec::new();
        for (idx, posted_at) in [wall - 100, wall - 65, wall - 30].into_iter().enumerate() {
            let mut post = image_event(
                710,
                80 + idx as u64,
                7100 + idx as u64,
                wall - 400 * 24 * 3600,
                None,
            );
            post.message_created_at =
                chrono::DateTime::from_timestamp(posted_at, 0).expect("timestamp");
            outcomes.push(detector.detect_at(1, &post, false, wall).await);
        }
        assert!(outcomes
            .into_iter()
            .filter_map(DetectOutcome::into_signal)
            .all(|signal| !signal.is_strong_takeover()));
    }

    #[tokio::test]
    async fn established_account_fast_multichannel_burst_triggers_burst_rate() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 67508 * 3600;
        let joined_at = Some(now - 6317 * 3600);
        let channels = [10, 11, 12];
        let mut last = DetectOutcome::Ignore;

        for (idx, channel_id) in channels.into_iter().enumerate() {
            last = detector
                .detect(
                    1,
                    &event(
                        300,
                        channel_id,
                        4000 + idx as u64,
                        "hello everyone",
                        created_at,
                        joined_at,
                    ),
                    false,
                )
                .await;
        }

        let sig = last
            .into_signal()
            .expect("established account fast multichannel burst signal");
        assert_eq!(sig.trigger_type, BehaviorTriggerType::BurstRate);
    }

    #[tokio::test]
    async fn new_account_plain_multichannel_burst_still_triggers_young_burst() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 10 * 3600;
        let joined_at = Some(now - 2 * 3600);
        let channels = [10, 11, 12];
        let mut last = DetectOutcome::Ignore;

        for (idx, channel_id) in channels.into_iter().enumerate() {
            last = detector
                .detect(
                    1,
                    &event(
                        200,
                        channel_id,
                        3000 + idx as u64,
                        "hello everyone",
                        created_at,
                        joined_at,
                    ),
                    false,
                )
                .await;
        }

        let sig = last
            .into_signal()
            .expect("new account plain multichannel burst signal");
        assert_eq!(sig.trigger_type, BehaviorTriggerType::YoungAccountBurst);
    }

    #[tokio::test]
    async fn detector_history_stays_bounded_for_many_one_shot_users() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 90 * 24 * 3600;
        let joined_at = Some(now - 30 * 24 * 3600);

        for idx in 0..160 {
            detector
                .detect(
                    1,
                    &event(
                        10_000 + idx,
                        20,
                        30_000 + idx,
                        "normale nachricht",
                        created_at,
                        joined_at,
                    ),
                    false,
                )
                .await;
        }

        assert!(detector.state().history.len() <= 128);
    }

    #[tokio::test]
    async fn expired_history_is_not_counted_between_full_prunes() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let start = 1_800_000_000;
        for (user_id, posted_at) in [
            (1_u64, start),
            (2, start + WINDOW_SECONDS - 10),
            (3, start + WINDOW_SECONDS + 1),
        ] {
            let mut post = event(user_id, 20, 40_000 + user_id, "hallo", 0, None);
            post.message_created_at =
                chrono::DateTime::from_timestamp(posted_at, 0).expect("timestamp");
            detector.detect_at(1, &post, false, posted_at).await;
        }
        assert!(detector.state().history.contains_key(&1));
        assert_eq!(detector.recent_message_count(1, 120).await, 0);
        assert_eq!(detector.recent_message_count(2, 120).await, 1);
    }

    #[tokio::test]
    async fn cancelled_detection_releases_the_user_claim() {
        let port = Arc::new(FakePort::default());
        let detector = BehaviorDetector::new(port.clone());
        let post = event(1, 20, 50_000, "telegram https://discord.gg/abc", 0, None);
        let blocked = port.resolves.lock().await;
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_millis(20),
            detector.detect(1, &post, false),
        )
        .await;
        assert!(cancelled.is_err());
        drop(blocked);
        let signal = detector
            .detect(1, &post, false)
            .await
            .into_signal()
            .expect("signal after cancelled detection");
        assert_eq!(signal.trigger_type, BehaviorTriggerType::Keyword);
    }

    #[tokio::test]
    async fn image_multichannel_signal_excludes_unrelated_text_and_older_messages() {
        let detector = BehaviorDetector::new(Arc::new(FakePort::default()));
        let now = chrono::Utc::now().timestamp();
        let created_at = now - 90 * 24 * 3600;
        let joined_at = Some(now - 30 * 24 * 3600);

        let mut old_chat = event(555, 1, 1001, "normale nachricht", created_at, joined_at);
        old_chat.message_created_at = chrono::DateTime::from_timestamp(now - 1200, 0).expect("ts");
        let mut recent_chat = event(555, 2, 1002, "auch normal", created_at, joined_at);
        recent_chat.message_created_at =
            chrono::DateTime::from_timestamp(now - 200, 0).expect("ts");
        let mut img_a = event(555, 10, 1003, "", created_at, joined_at);
        img_a.message_created_at = chrono::DateTime::from_timestamp(now - 120, 0).expect("ts");
        img_a.attachment_count = 1;
        img_a.image_attachment_count = 1;
        img_a.image_attachment_urls = vec!["https://img/a.png".to_string()];
        let mut img_b = event(555, 11, 1004, "", created_at, joined_at);
        img_b.message_created_at = chrono::DateTime::from_timestamp(now, 0).expect("ts");
        img_b.attachment_count = 1;
        img_b.image_attachment_count = 1;
        img_b.image_attachment_urls = vec!["https://img/b.png".to_string()];

        assert!(detector
            .detect(1, &old_chat, false)
            .await
            .into_signal()
            .is_none());
        assert!(detector
            .detect(1, &recent_chat, false)
            .await
            .into_signal()
            .is_none());
        assert!(detector
            .detect(1, &img_a, false)
            .await
            .into_signal()
            .is_none());
        let sig = detector
            .detect(1, &img_b, false)
            .await
            .into_signal()
            .expect("image multichannel signal");
        assert_eq!(sig.trigger_type, BehaviorTriggerType::ImageMultichannel);
        let ids: Vec<(u64, u64)> = sig
            .messages
            .iter()
            .map(|m| (m.channel_id, m.message_id))
            .collect();
        assert_eq!(ids, vec![(10, 1003), (11, 1004)]);
    }
}
