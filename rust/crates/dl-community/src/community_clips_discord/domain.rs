//! Community Clip Studio v1: isolated Discord adapter. No registration or live effects.
//! Trusted gateway context and durable backend ports are mandatory.
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use url::Url;

pub const PANEL_ID: &str = "ccs:v1:submit";
// The existing DDC user origin is authoritative; never take this URL from a
// Discord component, channel setting or external caller.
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

/// Channel must already be owner-configured and verified as read-only for submitters.
pub fn panel(s: &Settings) -> Result<Value, Error> {
    s.submission_gate(&s.guild_id)?;
    Ok(
        json!({"content":"**Community Clip Studio**\nReiche Deadlock-Clips in nativen mindestens 720p ein. Eigene oder ausdrücklich erlaubte fremde Clips sind möglich. Credits werden berücksichtigt. Bitte lade die Originaldatei hoch. Link-Einreichungen werden derzeit nicht unterstützt. Bitte lies die Nutzungsbedingungen.",
        "allowed_mentions":safe_mentions(),
        "components":[{"type":1,"components":[
            {"type":2,"style":1,"label":"Clip einsenden","custom_id":PANEL_ID},
            {"type":2,"style":5,"label":"Nutzungsbedingungen","url":s.license_url}
        ]}]}),
    )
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
fn label(title: &str, component: Value) -> Value {
    json!({"type":18,"label":title,"component":component})
}
fn input(id: &str, required: bool, max: u16) -> Value {
    json!({"type":4,"custom_id":id,"style":1,"required":required,"max_length":max})
}

/// Native modal (Discord Label, File Upload, Checkbox). One checkbox, never preselected.
/// Version in modal id binds the accepted terms to the shown version; backend rechecks.
pub fn modal(s: &Settings, a: &Actor) -> Result<Value, Error> {
    a.authorize(s)?;
    Ok(json!({"type":9,"data":{
    "custom_id":format!("ccs:v1:form:{}",s.license_version),"title":"Deadlock-Clip einsenden",
    "components":[
        label("Originaldatei hochladen",json!({"type":19,"custom_id":"file","min_values":1,"max_values":1,"required":true})),
        label("Creator / Credit",input("credit",true,100)),
        label("Plattform (z. B. Twitch / YouTube)",input("platform",true,32)),
        {"type":18,"label":"Rechte und Nutzungsbedingungen",
         "description":"Ich habe die nötigen Rechte/Erlaubnis und akzeptiere die verlinkten Nutzungsbedingungen.",
         "component":{"type":22,"custom_id":"rights_confirmation","required":true,"min_values":1,"max_values":1,"options":[{"label":"Ich bestätige","value":"accept","default":false}]}}
    ]}}))
}
/// Trusted policy snapshot for native transition. License wording is
/// immutable at its version; revision is carried in the modal ID.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NativeAssent {
    pub license_version: String,
    pub policy_revision: i64,
    pub wording_hash: String,
    pub adult_confirmed: bool,
    pub rights_confirmed: bool,
    pub third_party_cleared: bool,
    pub music_cleared: bool,
    pub scope_confirmed: bool,
}
#[derive(Debug, Clone)]
pub struct NativePolicy {
    pub license_version: String,
    pub revision: i64,
    pub wording_hash: String,
}
pub fn modal_attested(s: &Settings, a: &Actor, policy: &NativePolicy) -> Result<Value, Error> {
    if policy.license_version != s.license_version || policy.revision <= 0 {
        return Err(Error::StaleLicense);
    }
    let mut v = modal(s, a)?;
    v["data"]["custom_id"] = json!(format!(
        "ccs:v1:form:{}:{}",
        s.license_version, policy.revision
    ));
    v["data"]["components"][3]["description"]=json!("Ich habe die Rechte einschließlich Dritt- und Musikrechten und akzeptiere die Nutzungsbedingungen.");
    let rows = v["data"]["components"]
        .as_array_mut()
        .ok_or(Error::Backend)?;
    rows.push(json!({"type":18,"label":"18+ und Lizenzumfang","description":"Ich bin 18+ und erlaube Bearbeitung, Compilation, Veröffentlichung, Monetarisierung und Credits.","component":{"type":4,"custom_id":"adult_scope","style":1,"required":true,"min_length":2,"max_length":2,"placeholder":"JA"}}));
    Ok(v)
}
pub fn bind_native_assent(form: &mut Form, policy: &NativePolicy) -> Result<(), Error> {
    if form.license_version != policy.license_version
        || form.policy_revision != Some(policy.revision)
    {
        return Err(Error::StaleLicense);
    }
    if !form.confirmed || !form.adult_scope_confirmed {
        return Err(Error::Invalid);
    }
    if policy.wording_hash.len() != 64
        || !policy
            .wording_hash
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(Error::Backend);
    }
    form.attestation = Some(NativeAssent {
        license_version: policy.license_version.clone(),
        policy_revision: policy.revision,
        wording_hash: policy.wording_hash.clone(),
        adult_confirmed: true,
        rights_confirmed: true,
        third_party_cleared: true,
        music_cleared: true,
        scope_confirmed: true,
    });
    Ok(())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Source {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Credit {
    pub name: String,
    pub platform: String,
}
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Submission {
    pub source: Source,
    pub credit: Credit,
    pub rights_confirmation: bool,
    pub license_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attestation: Option<NativeAssent>,
}
/// Attachment metadata comes exclusively from signed/verified Discord interaction resolved data.
/// Do not trust filename, extension, or claimed MIME; media port must quarantine and validate.
#[derive(Clone)]
pub struct Attachment {
    pub id: String,
    pub url: String,
    pub bytes: u64,
}
#[derive(Clone)]
pub struct Form {
    pub license_version: String,
    pub link: Option<String>,
    pub attachment: Option<Attachment>,
    pub credit: String,
    pub platform: String,
    pub confirmed: bool,
    pub policy_revision: Option<i64>,
    pub adult_scope_confirmed: bool,
    pub attestation: Option<NativeAssent>,
}

/// Parse only the authenticated interaction's data object. Reject duplicate or mistyped fields.
pub fn decode_form(data: &Value) -> Result<Form, Error> {
    let version = data["custom_id"]
        .as_str()
        .and_then(|v| v.strip_prefix("ccs:v1:form:"))
        .ok_or(Error::Invalid)?;
    let (version, policy_revision) = match version.rsplit_once(':') {
        Some((v, r)) => (
            v,
            Some(
                r.parse::<i64>()
                    .ok()
                    .filter(|n| *n > 0 && n.to_string() == r)
                    .ok_or(Error::Invalid)?,
            ),
        ),
        None => (version, None),
    };
    let mut seen = HashSet::new();
    let mut form = Form {
        license_version: version.into(),
        link: None,
        attachment: None,
        credit: String::new(),
        platform: String::new(),
        confirmed: false,
        policy_revision,
        adult_scope_confirmed: false,
        attestation: None,
    };
    let rows = data["components"].as_array().ok_or(Error::Invalid)?;
    if rows.len() > 5 {
        return Err(Error::Invalid);
    }
    for row in rows {
        if row["type"] != 18 {
            return Err(Error::Invalid);
        }
        let c = &row["component"];
        let id = c["custom_id"].as_str().ok_or(Error::Invalid)?;
        if !seen.insert(id) {
            return Err(Error::Invalid);
        }
        match id {
            "link" | "credit" | "platform" if c["type"] == 4 => {
                let v = match c["value"].as_str() {
                    Some(v) => v.trim().to_owned(),
                    None if id == "link" && c["value"].is_null() => String::new(),
                    None => return Err(Error::Invalid),
                };
                match id {
                    "link" => {
                        if !v.is_empty() {
                            form.link = Some(v);
                        }
                    }
                    "credit" => form.credit = v,
                    _ => form.platform = v,
                }
            }
            "adult_scope" if c["type"] == 4 => {
                form.adult_scope_confirmed = c["value"].as_str() == Some("JA");
            }
            "rights_confirmation" if c["type"] == 22 => {
                let values = c["values"].as_array().ok_or(Error::Invalid)?;
                match values.as_slice() {
                    [] => form.confirmed = false,
                    [v] if v.as_str() == Some("accept") => form.confirmed = true,
                    _ => return Err(Error::Invalid),
                }
            }
            "file" if c["type"] == 19 => {
                let files = match c["values"].as_array() {
                    Some(v) => v.as_slice(),
                    None if c["values"].is_null() => &[],
                    None => return Err(Error::Invalid),
                };
                if files.len() > 1 {
                    return Err(Error::Invalid);
                }
                if let Some(v) = files.first() {
                    let id = v.as_str().filter(|v| snowflake(v)).ok_or(Error::Invalid)?;
                    let a = &data["resolved"]["attachments"][id];
                    if a["id"].as_str() != Some(id) {
                        return Err(Error::Invalid);
                    }
                    form.attachment = Some(Attachment {
                        id: id.into(),
                        url: a["url"].as_str().ok_or(Error::Invalid)?.into(),
                        bytes: a["size"].as_u64().ok_or(Error::Invalid)?,
                    });
                }
            }
            _ => return Err(Error::Invalid),
        }
    }
    Ok(form)
}

/// E/A own quarantine, authoritative media/source checks and submission idempotency.
/// An identical operation key must return the same upload/submission on retry;
/// differing bodies under same key must conflict. Actor and tenant verified again at backend.
#[async_trait]
pub trait SubmissionPort: Send + Sync {
    async fn import_attachment(
        &self,
        actor: &Actor,
        operation_key: &str,
        attachment: &Attachment,
    ) -> Result<String, Error>;
    async fn submit(
        &self,
        actor: &Actor,
        operation_key: &str,
        submission: Submission,
    ) -> Result<String, Error>;
}

pub async fn submit(
    s: &Settings,
    a: &Actor,
    f: Form,
    port: &impl SubmissionPort,
) -> Result<String, Error> {
    a.authorize(s)?;
    if f.license_version != s.license_version {
        return Err(Error::StaleLicense);
    }
    if !f.confirmed || !bounded(&f.credit, 100) || !bounded(&f.platform, 32) {
        return Err(Error::Invalid);
    }
    let key = format!("discord:submission:{}", a.interaction_id);
    let source = match (f.link, f.attachment) {
        (Some(_), _) => return Err(Error::Invalid),
        (None, Some(attachment)) => {
            if !snowflake(&attachment.id)
                || attachment.bytes == 0
                || attachment.bytes > s.max_upload_bytes
                || !https(&attachment.url)
                || !Url::parse(&attachment.url).is_ok_and(|u| {
                    matches!(u.host_str(), Some("cdn.discordapp.com")) && u.port().is_none()
                })
            {
                return Err(Error::Invalid);
            }
            let id = port.import_attachment(a, &key, &attachment).await?;
            if !uuid(&id) {
                return Err(Error::Backend);
            }
            Source {
                provider: "upload".into(),
                url: None,
                upload_id: Some(id),
            }
        }
        _ => return Err(Error::Invalid),
    };
    let id = port
        .submit(
            a,
            &key,
            Submission {
                source,
                credit: Credit {
                    name: f.credit,
                    platform: f.platform,
                },
                rights_confirmation: true,
                license_version: f.license_version,
                attestation: f.attestation,
            },
        )
        .await?;
    if !uuid(&id) {
        return Err(Error::Backend);
    }
    Ok(id)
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
            // On failed receipt write, do NOT re-send; durable in-flight claim must reconcile.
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
pub async fn publish_panel(
    s: &Settings,
    port: &impl DeliveryPort,
    config_revision: u64,
) -> Result<Delivery, Error> {
    publish_panel_mode(s, port, config_revision, false).await
}
/// Only the integrated readiness/owner control may select website mode.
/// Configuration revision must be bumped on transition; old receipt keys
/// and expected bodies remain unchanged.
pub async fn publish_panel_mode(
    s: &Settings,
    port: &impl DeliveryPort,
    config_revision: u64,
    web_ready: bool,
) -> Result<Delivery, Error> {
    let body = if web_ready {
        website_panel(s)?
    } else {
        panel(s)?
    };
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
    // Announce is independent: oversized poll blocks only poll, not publication/post.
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
    // The publication worker must process DMs as independent jobs, never gate public state.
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
