//! Read-only Discord verification for durable uncertain effects. No repost,
//! delete, message edit, channel create, or DM open. Owner identity must come
//! from the authenticated A admin context; SQL rechecks it at commit.
use super::repo_bridge::{parse_id, wire_body};
use super::{is_submission_button, Effect, Error};
use dl_discord::DiscordAdapter;
use serde_json::Value;
use serenity::all::{Channel, ChannelId, ChannelType, MessageId};
use sqlx::{PgPool, Row};

fn db(_: sqlx::Error) -> Error {
    Error::Backend
}
fn effect(key: &str) -> Result<Effect, Error> {
    match key.split_once(':').map(|(kind, _)| kind) {
        Some("panel") => Ok(Effect::Panel),
        Some("announce" | "team") => Ok(Effect::Announcement),
        Some("poll") => Ok(Effect::Poll),
        Some("dm") => Ok(Effect::Dm),
        _ => Err(Error::Invalid),
    }
}
fn buttons(v: &Value) -> Vec<&Value> {
    v.as_array()
        .into_iter()
        .flatten()
        .flat_map(|r| r["components"].as_array().into_iter().flatten())
        .collect()
}
fn panel_matches(actual: &Value, expected: &Value) -> bool {
    let actual = buttons(actual);
    let expected = buttons(expected);
    actual.len() == expected.len()
        && actual.iter().zip(expected).all(|(a, e)| {
            ["type", "custom_id", "label", "style", "url"]
                .iter()
                .all(|field| a[*field] == e[*field])
                && a["disabled"].as_bool() != Some(true)
        })
}
fn poll_matches(actual: &Value, expected: &Value) -> bool {
    let Some(a) = actual["answers"].as_array() else {
        return false;
    };
    let Some(e) = expected["answers"].as_array() else {
        return false;
    };
    actual["question"]["text"] == expected["question"]["text"]
        && actual["allow_multiselect"] == expected["allow_multiselect"]
        && actual["layout_type"] == expected["layout_type"]
        && a.len() == e.len()
        && a.iter()
            .zip(e)
            .all(|(a, e)| a["poll_media"]["text"] == e["poll_media"]["text"])
}

/// Verify exact sender, target, operation reference and relevant message body.
/// Never rely solely on Discord nonce (not reliably returned by later GET).
pub(crate) fn matches_observed(
    effect: &Effect,
    body: &Value,
    nonce: &str,
    message: &Value,
    bot_id: &str,
    channel_id: &str,
) -> bool {
    let Ok(wire) = wire_body(body.clone(), nonce, false) else {
        return false;
    };
    if message["author"]["id"].as_str() != Some(bot_id)
        || message["channel_id"].as_str() != Some(channel_id)
        || message["content"] != wire["content"]
    {
        return false;
    }
    match effect {
        Effect::Panel => panel_matches(&message["components"], &body["components"]),
        Effect::Poll => poll_matches(&message["poll"], &body["poll"]),
        Effect::Announcement | Effect::Dm => message["poll"].is_null(),
    }
}

pub struct Reconciler<'a> {
    pub pool: &'a PgPool,
    pub discord: &'a DiscordAdapter,
}
impl Reconciler<'_> {
    async fn channel_matches(
        &self,
        guild: &str,
        target: &str,
        effect: &Effect,
        channel: u64,
    ) -> Result<bool, Error> {
        let ch = self
            .discord
            .http
            .get_channel(ChannelId::new(channel))
            .await
            .map_err(|_| Error::Retry)?;
        Ok(match (effect, ch) {
            (Effect::Dm, Channel::Private(ch)) => {
                ch.id.get() == channel && ch.recipient.id.get() == parse_id(target)?
            }
            (Effect::Panel | Effect::Announcement | Effect::Poll, Channel::Guild(ch)) => {
                ch.id.get() == channel
                    && channel == parse_id(target)?
                    && ch.guild_id.get() == parse_id(guild)?
                    && ch.kind == ChannelType::Text
            }
            _ => false,
        })
    }

    /// Input message/channel IDs come from a confirmed operator investigation.
    /// A missing message is not proof of no external effect. Remains uncertain.
    pub async fn confirm_sent(
        &self,
        guild: &str,
        owner: &str,
        key: &str,
        generation: i64,
        channel: u64,
        message: u64,
    ) -> Result<bool, Error> {
        if channel == 0 || message == 0 || generation < 1 {
            return Err(Error::Invalid);
        }
        let effect = effect(key)?;
        let r=sqlx::query("SELECT d.target,d.expected_body,d.state,d.message_id,community_clips.discord_nonce(d.guild_id,d.operation) AS nonce FROM community_clips.discord_effects d JOIN community_clips.guild_settings s USING(guild_id) WHERE d.guild_id=$1 AND s.owner_id=$2 AND d.operation=$3 AND d.generation=$4 AND (d.state IN ('uncertain','sent') OR (d.state='sending' AND d.lease_until<=clock_timestamp()))")
          .bind(guild).bind(owner).bind(key).bind(generation).fetch_optional(self.pool).await.map_err(db)?.ok_or(Error::Forbidden)?;
        let target: String = r.try_get("target").map_err(db)?;
        let body: Value = r.try_get("expected_body").map_err(db)?;
        let nonce: String = r.try_get("nonce").map_err(db)?;
        let state: String = r.try_get("state").map_err(db)?;
        if state == "sent" {
            return Ok(r
                .try_get::<Option<String>, _>("message_id")
                .map_err(db)?
                .as_deref()
                == Some(message.to_string().as_str()));
        }
        if !self
            .channel_matches(guild, &target, &effect, channel)
            .await?
        {
            return Err(Error::Forbidden);
        }
        let bot = self
            .discord
            .bot_user_id_cell()
            .get()
            .copied()
            .ok_or(Error::Retry)?;
        let observed = self
            .discord
            .http
            .get_message(ChannelId::new(channel), MessageId::new(message))
            .await
            .map_err(|_| Error::Uncertain)?;
        if observed.id.get() != message
            || !matches_observed(
                &effect,
                &body,
                &nonce,
                &serde_json::to_value(&observed).map_err(|_| Error::Backend)?,
                &bot.to_string(),
                &channel.to_string(),
            )
        {
            return Err(Error::Uncertain);
        }
        sqlx::query_scalar("SELECT community_clips.discord_reconcile_sent($1,$2,$3,$4,$5,$6,$7)")
            .bind(guild)
            .bind(key)
            .bind(generation)
            .bind(&target)
            .bind(&body)
            .bind(message.to_string())
            .bind(owner)
            .fetch_one(self.pool)
            .await
            .map_err(db)
    }

    /// Channel change is explicit: owner retires old panel outside this adapter,
    /// then verify exact pointer is either disabled/removed or Unknown Message.
    /// Old channel must still be verifiably in the same guild. Never deletes it.
    pub async fn confirm_retired_panel(&self, guild: &str, owner: &str) -> Result<bool, Error> {
        let r=sqlx::query("SELECT p.channel_id,p.message_id FROM community_clips.discord_panels p JOIN community_clips.guild_settings s USING(guild_id) JOIN community_clips.discord_config c USING(guild_id) WHERE p.guild_id=$1 AND s.owner_id=$2 AND p.channel_id<>c.submit_channel_id")
          .bind(guild).bind(owner).fetch_optional(self.pool).await.map_err(db)?.ok_or(Error::Forbidden)?;
        let channel: String = r.try_get("channel_id").map_err(db)?;
        let message: String = r.try_get("message_id").map_err(db)?;
        let ch = parse_id(&channel)?;
        let msg = parse_id(&message)?;
        if !self
            .channel_matches(guild, &channel, &Effect::Panel, ch)
            .await?
        {
            return Err(Error::Forbidden);
        }
        let bot = self
            .discord
            .bot_user_id_cell()
            .get()
            .copied()
            .ok_or(Error::Retry)?;
        match self
            .discord
            .http
            .get_message(ChannelId::new(ch), MessageId::new(msg))
            .await
        {
            Ok(observed) => {
                if observed.id.get() != msg
                    || observed.channel_id.get() != ch
                    || observed.author.id.get() != bot
                {
                    return Err(Error::Uncertain);
                }
                let components =
                    serde_json::to_value(&observed.components).map_err(|_| Error::Backend)?;
                if buttons(&components)
                    .iter()
                    .any(|b| is_submission_button(b) && b["disabled"].as_bool() != Some(true))
                {
                    return Err(Error::Uncertain);
                }
            }
            Err(serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)))
                if resp.status_code.as_u16() == 404 && resp.error.code == 10008 => {}
            Err(_) => return Err(Error::Uncertain),
        }
        sqlx::query_scalar("SELECT community_clips.discord_retire_pointer($1,$2,$3,$4)")
            .bind(guild)
            .bind(&channel)
            .bind(&message)
            .bind(owner)
            .fetch_one(self.pool)
            .await
            .map_err(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const NONCE: &str = "0123456789abcdef012345678";
    #[test]
    fn correlation_requires_author_destination_reference_and_poll_shape() {
        let body = json!({"content":"video","poll":{"question":{"text":"Vote"},"answers":[{"poll_media":{"text":"Clip #1"}},{"poll_media":{"text":"Clip #2"}}],"layout_type":1,"allow_multiselect":false}});
        let wire = wire_body(body.clone(), NONCE, true).unwrap();
        assert_eq!(wire["nonce"], NONCE);
        assert_eq!(wire["enforce_nonce"], true);
        let mut message = json!({"author":{"id":"42"},"channel_id":"123","content":wire["content"],"poll":body["poll"]});
        assert!(matches_observed(
            &Effect::Poll,
            &body,
            NONCE,
            &message,
            "42",
            "123"
        ));
        assert!(!matches_observed(
            &Effect::Poll,
            &body,
            NONCE,
            &message,
            "43",
            "123"
        ));
        assert!(!matches_observed(
            &Effect::Poll,
            &body,
            NONCE,
            &message,
            "42",
            "124"
        ));
        message["poll"]["answers"][1]["poll_media"]["text"] = json!("Clip #3");
        assert!(!matches_observed(
            &Effect::Poll,
            &body,
            NONCE,
            &message,
            "42",
            "123"
        ));
        message["poll"] = body["poll"].clone();
        message["content"] = json!("video");
        assert!(!matches_observed(
            &Effect::Poll,
            &body,
            NONCE,
            &message,
            "42",
            "123"
        ));
    }
}
