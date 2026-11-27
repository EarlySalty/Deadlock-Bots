//! Integration adapter to the existing DiscordAdapter, global DM gate and A's
//! durable receipt/authorization backend. Register only after A's wiring review.
//! This file is deliberately not included in the independent test harness.
use super::{Actor, Candidate, Claim, DeliveryPort, Effect, Error, Outcome, is_submission_button};
use async_trait::async_trait;
use dl_discord::dm_gate::{DmError, DmIntent};
use dl_discord::{BridgeInteraction, DiscordAdapter};
use serde_json::Map;
use serde_json::Value;
use serenity::all::{
    ChannelId, ChannelType, GuildChannel, MessageId, PermissionOverwriteType, Permissions,
};
use sqlx::PgPool;
use std::sync::Arc;

impl From<&BridgeInteraction> for Actor {
    fn from(value: &BridgeInteraction) -> Self {
        Self {
            guild_id: value.guild_id.to_string(),
            channel_id: value.channel_id.to_string(),
            discord_user_id: value.user_id.to_string(),
            interaction_id: value.interaction_id.to_string(),
            member_present: value.member_present,
        }
    }
}

/// Existing A backend must implement this against its transactional receipt
/// ledger, settings, publication state and authoritative account links.
/// Never implement with a process-local map. No shared schema changes here.
#[async_trait]
pub trait Authority: Send + Sync {
    async fn claim(
        &self,
        guild: &str,
        key: &str,
        target: &str,
        body: &Value,
    ) -> Result<Claim, Error>;
    async fn finish(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        outcome: &Outcome,
    ) -> Result<(), Error>;
    async fn public_matches(
        &self,
        guild: &str,
        publication: &str,
        url: &str,
    ) -> Result<bool, Error>;
    async fn resolve_candidates(
        &self,
        guild: &str,
        publication: &str,
        clip_ids: &[String],
    ) -> Result<Vec<Candidate>, Error>;
    async fn linked_discord(&self, guild: &str, creator: &str) -> Result<Option<String>, Error>;

    /// Immediately before send: check current guild settings, tenant, lease,
    /// target, and publication/creator eligibility. For panel additionally
    /// verify read-only permission configuration, serialize revisions per guild
    /// and load the stable existing panel ID. Only a definitively absent prior
    /// panel permits creation; uncertain prior create requires reconciliation.
    async fn authorize(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        effect: &Effect,
        target: &str,
        body: &Value,
    ) -> Result<Authorized, Error>;
    async fn recheck(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        effect: &Effect,
        target: &str,
        body: &Value,
    ) -> Result<(), Error>;
}

pub struct Authorized {
    pub existing_panel_id: Option<u64>,
    pub nonce: String,
}

/// Require explicit deny for @everyone and no non-bot write allow.
/// Owners/Discord Administrator inherently bypass channel overwrites; no role
/// or permission changes are made here. A's owner configuration remains mandatory.
pub fn panel_readonly(channel: &GuildChannel, bot: u64) -> bool {
    let write = Permissions::SEND_MESSAGES
        | Permissions::SEND_MESSAGES_IN_THREADS
        | Permissions::CREATE_PUBLIC_THREADS
        | Permissions::CREATE_PRIVATE_THREADS;
    let deny_all = channel.permission_overwrites.iter().any(|o| {
        matches!(o.kind,PermissionOverwriteType::Role(id) if id.get()==channel.guild_id.get())
            && o.deny.contains(write)
            && !o.allow.intersects(write)
    });
    deny_all
        && channel.permission_overwrites.iter().all(|o| {
            !o.allow.intersects(write)
                || matches!(o.kind,PermissionOverwriteType::Member(id) if id.get()==bot)
        })
}

/// Owner-configured channel must not be public to the guild's everyone role.
pub fn team_private(channel: &GuildChannel) -> bool {
    channel.kind == ChannelType::Text
        && channel.permission_overwrites.iter().any(|o| {
            matches!(o.kind,PermissionOverwriteType::Role(id) if id.get()==channel.guild_id.get())
                && o.deny.contains(Permissions::VIEW_CHANNEL)
                && !o.allow.contains(Permissions::VIEW_CHANNEL)
        })
}

/// No raw token or custom HTTP client; existing bot adapter supplies auth,
/// rate limits, Discord API and the global DM opt-out button.
pub struct RepoDelivery<A> {
    pub authority: Arc<A>,
    pub discord: Arc<DiscordAdapter>,
    pub pool: PgPool,
}

fn status(err: &serenity::Error) -> Option<u16> {
    match err {
        serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)) => {
            Some(resp.status_code.as_u16())
        }
        _ => None,
    }
}
fn classify(err: &serenity::Error, dm: bool) -> Outcome {
    match status(err) {
        Some(429) => Outcome::Retry,
        Some(403 | 404) if dm => Outcome::Skipped,
        // Do not blindly retry a create when Discord may have accepted it.
        // Permanent channel errors also require operator review.
        _ => Outcome::Uncertain,
    }
}
pub(crate) fn map_body(body: Value) -> Result<Map<String, Value>, Error> {
    match body {
        Value::Object(m) => Ok(m),
        _ => Err(Error::Invalid),
    }
}

/// Add a durable, non-secret operation reference; Discord nonce enforcement is
/// supplemental (time-limited), never the basis for replaying unknown sends.
pub(crate) fn wire_body(
    body: Value,
    nonce: &str,
    create: bool,
) -> Result<Map<String, Value>, Error> {
    if nonce.len() != 25 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Backend);
    }
    let mut m = map_body(body)?;
    let base = m.get("content").and_then(Value::as_str).unwrap_or_default();
    let content = format!(
        "{base}{}-# Studio-Referenz: {nonce}",
        if base.is_empty() { "" } else { "\n" }
    );
    if content.chars().count() > 2000 {
        return Err(Error::Invalid);
    }
    m.insert("content".into(), Value::String(content));
    if create {
        m.insert("nonce".into(), Value::String(nonce.into()));
        m.insert("enforce_nonce".into(), Value::Bool(true));
    }
    Ok(m)
}

pub(crate) fn parse_id(value: &str) -> Result<u64, Error> {
    let n: u64 = value.parse().map_err(|_| Error::Invalid)?;
    if n == 0 || n.to_string() != value {
        return Err(Error::Invalid);
    }
    Ok(n)
}

#[async_trait]
impl<A: Authority> DeliveryPort for RepoDelivery<A> {
    async fn claim(
        &self,
        guild: &str,
        key: &str,
        target: &str,
        body: &Value,
    ) -> Result<Claim, Error> {
        self.authority.claim(guild, key, target, body).await
    }
    async fn finish(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        outcome: &Outcome,
    ) -> Result<(), Error> {
        self.authority.finish(guild, key, lease, outcome).await
    }
    async fn public_matches(
        &self,
        guild: &str,
        publication: &str,
        url: &str,
    ) -> Result<bool, Error> {
        if !url::Url::parse(url).is_ok_and(|u| {
            u.scheme() == "https"
                && matches!(
                    u.host_str(),
                    Some("www.youtube.com" | "youtube.com" | "youtu.be")
                )
                && u.port().is_none()
                && u.username().is_empty()
                && u.password().is_none()
        }) {
            return Ok(false);
        }
        self.authority.public_matches(guild, publication, url).await
    }
    async fn resolve_candidates(
        &self,
        guild: &str,
        publication: &str,
        clip_ids: &[String],
    ) -> Result<Vec<Candidate>, Error> {
        self.authority
            .resolve_candidates(guild, publication, clip_ids)
            .await
    }
    async fn linked_discord(&self, guild: &str, creator: &str) -> Result<Option<String>, Error> {
        self.authority.linked_discord(guild, creator).await
    }
    async fn dm_opted_out(&self, id: &str) -> Result<bool, Error> {
        dl_central_db::is_dm_opted_out(&self.pool, parse_id(id)?)
            .await
            .map_err(|_| Error::Backend)
    }
    async fn deliver(
        &self,
        guild: &str,
        key: &str,
        lease: &str,
        effect: Effect,
        target: &str,
        body: Value,
    ) -> Outcome {
        let Ok(guild_id) = parse_id(guild) else {
            return Outcome::Skipped;
        };
        let Ok(target_id) = parse_id(target) else {
            return Outcome::Skipped;
        };
        let allowed = match self
            .authority
            .authorize(guild, key, lease, &effect, target, &body)
            .await
        {
            Ok(v) => v,
            Err(Error::Forbidden | Error::Disabled) => return Outcome::Skipped,
            Err(Error::Uncertain) => return Outcome::Uncertain,
            Err(_) => return Outcome::Retry,
        };
        let original = body.clone();
        let Ok(body) = wire_body(body, &allowed.nonce, allowed.existing_panel_id.is_none()) else {
            return Outcome::Skipped;
        };
        if effect == Effect::Dm {
            if let Err(e) = self
                .authority
                .recheck(guild, key, lease, &effect, target, &original)
                .await
            {
                return if e == Error::Forbidden {
                    Outcome::Skipped
                } else {
                    Outcome::Retry
                };
            }
            // The existing gate rechecks opt-out immediately before opening the DM,
            // attaches the global opt-out button, and fails closed on DB errors.
            return match self
                .discord
                .deliver_dm(
                    target_id,
                    DmIntent::Proactive("community_clip_studio"),
                    &body,
                )
                .await
            {
                Ok(v) => Outcome::Sent(v.message_id.to_string()),
                Err(DmError::OptedOut) => Outcome::Skipped,
                Err(DmError::GateUnavailable(_)) => Outcome::Retry,
                Err(DmError::Discord(err)) => classify(&err, true),
            };
        }
        // Cross-tenant channel ID must never be used even with a bad config row.
        let channel = match self
            .discord
            .http
            .get_channel(ChannelId::new(target_id))
            .await
        {
            Ok(ch) => ch.guild(),
            Err(_) => return Outcome::Retry, // read only, no external write yet
        };
        let Some(channel) = channel else {
            return Outcome::Skipped;
        };
        if channel.guild_id.get() != guild_id || channel.kind != ChannelType::Text {
            return Outcome::Skipped;
        }
        if key.starts_with("team:") && !team_private(&channel) {
            return Outcome::Retry;
        }
        if effect == Effect::Panel {
            let Some(bot_id) = self.discord.bot_user_id_cell().get().copied() else {
                return Outcome::Retry;
            };
            if !panel_readonly(&channel, bot_id) {
                return Outcome::Retry;
            }
            if let Some(message_id) = allowed.existing_panel_id {
                let message = match self
                    .discord
                    .http
                    .get_message(ChannelId::new(target_id), MessageId::new(message_id))
                    .await
                {
                    Ok(v) => v,
                    Err(err) if status(&err) == Some(404) => return Outcome::Uncertain,
                    Err(_) => return Outcome::Retry,
                };
                if message.author.id.get() != bot_id || message.channel_id.get() != target_id {
                    return Outcome::Uncertain;
                }
                // Ensure receipt points to our panel, not just an arbitrary bot message.
                if !serde_json::to_value(&message.components).is_ok_and(|rows| {
                    rows.as_array().is_some_and(|rows| {
                        rows.iter().any(|row| {
                            row["components"]
                                .as_array()
                                .is_some_and(|cs| cs.iter().any(is_submission_button))
                        })
                    })
                }) {
                    return Outcome::Uncertain;
                }
                if self
                    .authority
                    .recheck(guild, key, lease, &effect, target, &original)
                    .await
                    .is_err()
                {
                    return Outcome::Retry;
                }
                return match self
                    .discord
                    .edit_raw_public(target_id, message_id, &body)
                    .await
                {
                    Ok(()) => Outcome::Sent(message_id.to_string()),
                    Err(err) => classify(&err, false),
                };
            }
        }
        // Authority owns durable operation receipts and in-flight reconciliation;
        // do not claim exactly-once merely because Discord accepted a POST.
        if self
            .authority
            .recheck(guild, key, lease, &effect, target, &original)
            .await
            .is_err()
        {
            return Outcome::Retry;
        }
        match self.discord.send_raw_public_typed(target_id, &body).await {
            Ok(id) => Outcome::Sent(id.to_string()),
            Err(err) => classify(&err, false),
        }
    }
}
