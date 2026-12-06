//! Community Clip Studio v1: isolated Discord adapter. No registration or live effects.
//! Trusted gateway context and durable backend ports are mandatory.
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use url::Url;

pub const PANEL_ID: &str = "ccs:v1:submit";
pub const WEB_SUBMISSION_URL: &str =
    "https://deutsche-deadlock-community.de/community-clips/submit";
pub const WEB_SUBMISSION_NOTICE: &str = "Manuelle Clip-Einreichungen erfolgen über die Website: https://deutsche-deadlock-community.de/community-clips/submit";
pub fn is_submission_button(button: &Value) -> bool {
    button["type"] == 2
        && (button["custom_id"] == PANEL_ID
            || (button["style"] == 5 && button["url"] == WEB_SUBMISSION_URL))
}
pub const MAX_POLL_OPTIONS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Forbidden,
    Disabled,
    Invalid,
    StaleLicense,
    Retry,
    Uncertain,
    Backend,
}

pub(crate) fn snowflake(s: &str) -> bool {
    s.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == s)
}
pub(crate) fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn https(s: &str) -> bool {
    s.len() <= 2048
        && !s.chars().any(char::is_whitespace)
        && Url::parse(s).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.username().is_empty()
                && u.password().is_none()
        })
}
fn bounded(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.chars().count() <= n && !s.chars().any(char::is_control)
}
fn safe_mentions() -> Value {
    json!({"parse":[],"replied_user":false})
}

/// Provided by authoritative tenant settings. Never derive from component payload.
#[derive(Debug, Clone)]
pub struct Settings {
    pub guild_id: String,
    pub enabled: bool,
    pub submit_channel_id: String,
    pub announce_channel_id: String,
    pub license_version: String,
    pub license_url: String,
    pub legally_approved: bool,
    pub poll_hours: u16,
    pub max_upload_bytes: u64,
}
impl Settings {
    fn check(&self, guild: &str) -> Result<(), Error> {
        if !snowflake(guild) || guild != self.guild_id {
            return Err(Error::Forbidden);
        }
        if !self.enabled {
            return Err(Error::Disabled);
        }
        Ok(())
    }
    fn submission_gate(&self, guild: &str) -> Result<(), Error> {
        self.check(guild)?;
        if !self.legally_approved
            || !bounded(&self.license_version, 40)
            || !self
                .license_version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            || !https(&self.license_url)
            || !snowflake(&self.submit_channel_id)
        {
            return Err(Error::Disabled);
        }
        Ok(())
    }
}

/// Construct ONLY from authenticated Discord interaction, never request JSON.
#[derive(Debug, Clone)]
pub struct Actor {
    pub guild_id: String,
    pub channel_id: String,
    pub discord_user_id: String,
    pub interaction_id: String,
    pub member_present: bool,
}
impl Actor {
    pub(crate) fn authorize(&self, s: &Settings) -> Result<(), Error> {
        s.submission_gate(&self.guild_id)?;
        if !self.member_present
            || self.channel_id != s.submit_channel_id
            || !snowflake(&self.discord_user_id)
            || !snowflake(&self.interaction_id)
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}

pub fn website_panel(s: &Settings) -> Result<Value, Error> {
    s.submission_gate(&s.guild_id)?;
    Ok(
        json!({"content":"**Community Clip Studio**\nReiche Deadlock-Clips in nativen mindestens 720p ein. Eigene oder ausdrücklich erlaubte fremde Clips sind möglich. Credits werden berücksichtigt. Manuelle Einreichungen erfolgen ausschließlich auf der Website. Bitte lies dort die Nutzungsbedingungen.",
        "allowed_mentions":safe_mentions(),
        "components":[{"type":1,"components":[
            {"type":2,"style":5,"label":"Clip einsenden","url":WEB_SUBMISSION_URL},
            {"type":2,"style":5,"label":"Nutzungsbedingungen","url":s.license_url}
        ]}]}),
    )
}
#[derive(Debug, Clone, Deserialize)]
pub struct Envelope<T> {
    pub version: u32,
    pub event_id: String,
    pub request_id: String,
    pub guild_id: String,
    pub occurred_at: String,
    pub payload: T,
}
impl<T> Envelope<T> {
    fn check(&self, s: &Settings) -> Result<(), Error> {
        s.check(&self.guild_id)?;
        if self.version != 1
            || !bounded(&self.event_id, 128)
            || !bounded(&self.request_id, 128)
            || !bounded(&self.occurred_at, 64)
            || !chrono::DateTime::parse_from_rfc3339(&self.occurred_at)
                .is_ok_and(|dt| dt.offset().local_minus_utc() == 0)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Deserialize)]
pub struct Candidate {
    pub clip_id: String,
    pub clip_number: u32,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Announce {
    pub publication_id: String,
    pub public_url: String,
    pub poll_candidates: Vec<String>,
}
#[derive(Debug, Clone, Deserialize)]
pub struct Notify {
    pub publication_id: String,
    pub creator_id: String,
    pub discord_user_id: Option<String>,
    pub public_url: String,
    pub clip_numbers: Vec<u32>,
}

/// One native poll per publication. >10 requires owner-approved nomination; no silent truncation.
/// Zero/one candidate does not warrant a poll. No votes aggregated or rewards claimed.
pub fn poll(s: &Settings, candidates: &[Candidate]) -> Result<Option<Value>, Error> {
    let mut ids = HashSet::new();
    let mut numbers = HashSet::new();
    if candidates.len() > MAX_POLL_OPTIONS
        || candidates.iter().any(|c| {
            !uuid(&c.clip_id)
                || c.clip_number == 0
                || !ids.insert(c.clip_id.to_ascii_lowercase())
                || !numbers.insert(c.clip_number)
        })
    {
        return Err(Error::Invalid);
    }
    if candidates.len() < 2 {
        return Ok(None);
    }
    if !(1..=768).contains(&s.poll_hours) {
        return Err(Error::Invalid);
    }
    let answers: Vec<_> = candidates
        .iter()
        .map(|c| json!({"poll_media":{"text":format!("Clip #{}",c.clip_number)}}))
        .collect();
    Ok(Some(
        json!({"poll":{"question":{"text":"Welcher Clip gefällt dir am besten?"},
        "answers":answers,"duration":s.poll_hours,"allow_multiselect":false,"layout_type":1},
        "allowed_mentions":safe_mentions()}),
    ))
}
/// Persistent receipt keyed by (guild, operation) rather than event ID alone.
/// Claim must be atomic and check active guild config/lease; never auto-resend
/// an expired in-flight claim unless transport proves no external effect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    Acquired(String),
    Complete,
    Skipped,
    Busy,
    NeedsReconcile,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Panel,
    Announcement,
    Poll,
    Dm,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent(String),
    Retry,
    Uncertain,
    Skipped,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    Done,
    Retry,
    NeedsReconcile,
    Skipped,
}
#[async_trait]
pub trait DeliveryPort: Send + Sync {
    /// Claim binds payload fingerprint and target, rejecting changed inputs under same operation.
    async fn claim(
        &self,
        guild: &str,
        key: &str,
        target: &str,
        body: &Value,
    ) -> Result<Claim, Error>;
    /// Recheck current tenant, lease, channel ownership, panel ownership / public publication before side effect.
    async fn deliver(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        effect: Effect,
        target: &str,
        body: Value,
    ) -> Outcome;
    /// Compare-and-set lease; persist message ID or definitive no-effect / uncertain state.
    async fn finish(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        outcome: &Outcome,
    ) -> Result<(), Error>;
    /// Verify publication is actually public and exact URL matches persisted ledger, not just event claim.
    async fn public_matches(
        &self,
        guild: &str,
        publication: &str,
        url: &str,
    ) -> Result<bool, Error>;
    /// Resolve nominated clip UUIDs to their actual numbered positions in the immutable publication manifest. Reject any foreign/unincluded UUID.
    async fn resolve_candidates(
        &self,
        guild: &str,
        publication: &str,
        clip_ids: &[String],
    ) -> Result<Vec<Candidate>, Error>;
    /// Fresh authoritative linkage, not merely event hint.
    async fn linked_discord(&self, guild: &str, creator: &str) -> Result<Option<String>, Error>;
    /// Existing dl_central_db::is_dm_opted_out (plus existing DM gate); errors fail closed.
    async fn dm_opted_out(&self, discord_id: &str) -> Result<bool, Error>;
}

async fn deliver(
    port: &impl DeliveryPort,
    guild: &str,
    key: &str,
    effect: Effect,
    target: &str,
    body: Value,
) -> Result<Delivery, Error> {
    match port.claim(guild, key, target, &body).await? {
        Claim::Complete => Ok(Delivery::Done),
        Claim::Skipped => Ok(Delivery::Skipped),
        Claim::Busy => Ok(Delivery::Retry),
        Claim::NeedsReconcile => Ok(Delivery::NeedsReconcile),
        Claim::Acquired(lease) => {
            let result = port.deliver(guild, key, &lease, effect, target, body).await;
            if port.finish(guild, key, &lease, &result).await.is_err() {
                return Ok(Delivery::NeedsReconcile);
            }
            Ok(match result {
                Outcome::Sent(_) => Delivery::Done,
                Outcome::Retry => Delivery::Retry,
                Outcome::Uncertain => Delivery::NeedsReconcile,
                Outcome::Skipped => Delivery::Skipped,
            })
        }
    }
}
/// Upsert stable panel in configured read-only channel; transport must revalidate bot ownership
/// and use edit rather than repost, including for newer license/config revisions.
/// Only the integrated readiness/owner control may select website mode.
/// Configuration revision must be bumped on transition; old receipt keys
/// and expected bodies remain unchanged.
pub async fn publish_panel_mode(
    s: &Settings,
    port: &impl DeliveryPort,
    config_revision: u64,
    web_ready: bool,
) -> Result<Delivery, Error> {
    if !web_ready {
        return Err(Error::Disabled);
    }
    let body = website_panel(s)?;
    deliver(
        port,
        &s.guild_id,
        &format!("panel:{config_revision}"),
        Effect::Panel,
        &s.submit_channel_id,
        body,
    )
    .await
}

/// Only opaque alert correlation in external messages, never creator data.
pub async fn team_notify(
    guild: &str,
    alert: &str,
    target: &str,
    port: &impl DeliveryPort,
) -> Result<Delivery, Error> {
    if !snowflake(guild) || !snowflake(target) || !uuid(alert) {
        return Err(Error::Invalid);
    }
    deliver(port,guild,&format!("team:{alert}"),Effect::Announcement,target,
        serde_json::json!({"content":"Community Clip Studio: Eine Sicherheits- oder Betriebsmeldung wartet in der privaten Team-Inbox.","allowed_mentions":{"parse":[]}})).await
}

pub async fn announce(
    s: &Settings,
    e: &Envelope<Announce>,
    port: &impl DeliveryPort,
) -> Result<(Delivery, Option<Delivery>), Error> {
    e.check(s)?;
    let p = &e.payload;
    if !uuid(&p.publication_id)
        || !https(&p.public_url)
        || !snowflake(&s.announce_channel_id)
        || !port
            .public_matches(&s.guild_id, &p.publication_id, &p.public_url)
            .await?
    {
        return Err(Error::Forbidden);
    }
    let body = json!({"content":format!("Neue Community-Highlights sind online!\n{}\nStimme in der Discord-Umfrage ab (falls vorhanden). Kommentare auf YouTube sind freiwillig.",p.public_url),
        "allowed_mentions":safe_mentions(),"flags":4});
    let a = deliver(
        port,
        &s.guild_id,
        &format!("announce:{}", p.publication_id.to_ascii_lowercase()),
        Effect::Announcement,
        &s.announce_channel_id,
        body,
    )
    .await?;
    if a != Delivery::Done {
        return Ok((a, None));
    }
    let mut nominated = HashSet::new();
    if p.poll_candidates.len() > MAX_POLL_OPTIONS
        || p.poll_candidates
            .iter()
            .any(|id| !uuid(id) || !nominated.insert(id.to_ascii_lowercase()))
    {
        return Err(Error::Invalid);
    }
    if p.poll_candidates.len() < 2 {
        return Ok((a, None));
    }
    let candidates = port
        .resolve_candidates(&s.guild_id, &p.publication_id, &p.poll_candidates)
        .await?;
    if candidates.len() != p.poll_candidates.len()
        || candidates
            .iter()
            .zip(&p.poll_candidates)
            .any(|(c, id)| !c.clip_id.eq_ignore_ascii_case(id))
    {
        return Err(Error::Invalid);
    }
    let Some(mut body) = poll(s, &candidates)? else {
        return Ok((a, None));
    };
    body["content"] = json!(format!("Abstimmung zu diesem Video: {}", p.public_url));
    let v = deliver(
        port,
        &s.guild_id,
        &format!("poll:{}", p.publication_id.to_ascii_lowercase()),
        Effect::Poll,
        &s.announce_channel_id,
        body,
    )
    .await?;
    Ok((a, Some(v)))
}
/// Stable body across retries. The website locates a contest by the confirmed
/// publication ID; it may show no contest when policy/rights do not allow one.
pub fn website_announcement_body(p: &Announce) -> Result<Value, Error> {
    if !uuid(&p.publication_id) || !https(&p.public_url) {
        return Err(Error::Invalid);
    }
    Ok(
        json!({"content":format!("Neue Community-Highlights sind online!\n{}\nAbstimmung (falls verfügbar): https://deutsche-deadlock-community.de/community-clips/vote/?publication={}\nKommentare auf YouTube sind freiwillig.",p.public_url,p.publication_id.to_ascii_lowercase()),"allowed_mentions":safe_mentions(),"flags":4}),
    )
}
pub async fn announce_website(
    s: &Settings,
    e: &Envelope<Announce>,
    port: &impl DeliveryPort,
) -> Result<Delivery, Error> {
    e.check(s)?;
    let p = &e.payload;
    let body = website_announcement_body(p)?;
    if !snowflake(&s.announce_channel_id)
        || !port
            .public_matches(&s.guild_id, &p.publication_id, &p.public_url)
            .await?
    {
        return Err(Error::Forbidden);
    }
    deliver(
        port,
        &s.guild_id,
        &format!("announce:{}", p.publication_id.to_ascii_lowercase()),
        Effect::Announcement,
        &s.announce_channel_id,
        body,
    )
    .await
}
pub async fn notify(
    s: &Settings,
    e: &Envelope<Notify>,
    port: &impl DeliveryPort,
) -> Result<Delivery, Error> {
    e.check(s)?;
    let p = &e.payload;
    if !uuid(&p.publication_id)
        || !bounded(&p.creator_id, 128)
        || !https(&p.public_url)
        || p.clip_numbers.is_empty()
        || p.clip_numbers.len() > 100
        || p.clip_numbers.contains(&0)
        || !port
            .public_matches(&s.guild_id, &p.publication_id, &p.public_url)
            .await?
    {
        return Err(Error::Invalid);
    }
    let Some(id) = port.linked_discord(&s.guild_id, &p.creator_id).await? else {
        return Ok(Delivery::Skipped);
    };
    if !snowflake(&id) || p.discord_user_id.as_ref().is_some_and(|hint| hint != &id) {
        return Ok(Delivery::Skipped);
    }
    if port.dm_opted_out(&id).await? {
        return Ok(Delivery::Skipped);
    }
    let mut nums = p.clip_numbers.clone();
    nums.sort_unstable();
    nums.dedup();
    let body = json!({"content":format!("Dein Clip ist in den Community-Highlights! Clips: {}.\n{}",nums.iter().map(u32::to_string).collect::<Vec<_>>().join(", "),p.public_url),
        "allowed_mentions":safe_mentions(),"flags":4});
    deliver(
        port,
        &s.guild_id,
        &format!(
            "dm:{}:{}",
            p.publication_id.to_ascii_lowercase(),
            p.creator_id
        ),
        Effect::Dm,
        &id,
        body,
    )
    .await
}

#[path = "dispatch_adapter.rs"]
pub mod dispatch_adapter;

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
