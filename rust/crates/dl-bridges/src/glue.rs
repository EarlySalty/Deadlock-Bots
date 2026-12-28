//! serenity-Anbindung der Matcher-Ports an den DiscordAdapter.

use std::sync::Arc;

use dl_discord::DiscordAdapter;
use serde_json::{json, Map, Value};
use serenity::all::{ChannelId, GuildId, MessageId};

use crate::matcher::{GuildPort, MemberLite, Notifier};

pub struct AdapterGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub notify_channel_id: u64,
}

const REVIEW_STATUS_FIELD: &str = "Status";

fn finalized_embed(mut embed: Map<String, Value>, status: &str, color: u32) -> Map<String, Value> {
    embed.insert("color".into(), json!(color));
    let mut fields = embed
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    fields.retain(|field| field.get("name").and_then(Value::as_str) != Some(REVIEW_STATUS_FIELD));
    fields.push(json!({ "name": REVIEW_STATUS_FIELD, "value": status, "inline": false }));
    embed.insert("fields".into(), json!(fields));
    embed
}

#[async_trait::async_trait]
impl GuildPort for AdapterGlue {
    async fn members(&self, guild_id: u64) -> Option<Vec<MemberLite>> {
        let guild = self.adapter.cache().guild(GuildId::new(guild_id))?;
        Some(
            guild
                .members
                .values()
                .map(|member| MemberLite {
                    user_id: member.user.id.get(),
                    name: member.user.name.to_string(),
                    global_name: member.user.global_name.as_ref().map(|n| n.to_string()),
                    nick: member.nick.as_ref().map(|n| n.to_string()),
                    is_bot: member.user.bot,
                })
                .collect(),
        )
    }
}

#[async_trait::async_trait]
impl Notifier for AdapterGlue {
    async fn notify(&self, embed: Value, components: Option<Value>) -> Option<(u64, u64)> {
        let mut body = Map::new();
        body.insert("embeds".into(), json!([embed]));
        if let Some(components) = components {
            body.insert("components".into(), components);
        }
        match self
            .adapter
            .send_raw_public(self.notify_channel_id, &body)
            .await
        {
            Ok(message_id) => Some((self.notify_channel_id, message_id)),
            Err(err) => {
                tracing::warn!(%err, "Matcher: Notify fehlgeschlagen");
                None
            }
        }
    }

    async fn finalize_review(
        &self,
        channel_id: u64,
        message_id: u64,
        status: String,
        color: u32,
    ) -> bool {
        let original = self
            .adapter
            .rest(|http| http.get_message(ChannelId::new(channel_id), MessageId::new(message_id)))
            .await;
        let original_embed = match original {
            Ok(message) => match message.embeds.first().map(serde_json::to_value) {
                None => Map::new(),
                Some(Ok(Value::Object(embed))) => embed,
                Some(_) => {
                    tracing::warn!(
                        channel_id,
                        message_id,
                        "Matcher: Original-Review-Karte nicht lesbar"
                    );
                    return false;
                }
            },
            Err(err) => {
                tracing::warn!(%err, channel_id, message_id, "Matcher: Original-Review-Nachricht nicht lesbar");
                return false;
            }
        };
        let embed = finalized_embed(original_embed, &status, color);
        let body = json!({ "embeds": [embed], "components": [] });
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => true,
            Err(err) => {
                tracing::warn!(%err, channel_id, message_id, "Matcher: Review-Finalisierung fehlgeschlagen");
                false
            }
        }
    }

    async fn send_text(&self, channel_id: u64, text: String) {
        let mut body = Map::new();
        body.insert("content".into(), json!(text));
        if let Err(err) = self.adapter.send_raw_public(channel_id, &body).await {
            tracing::warn!(%err, channel_id, "Matcher: Text-Antwort fehlgeschlagen");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn an_unreadable_review_card_is_not_overwritten() {
        let methods = Arc::new(Mutex::new(Vec::new()));
        let recorded = methods.clone();
        let app = axum::Router::new().fallback(move |method: axum::http::Method| {
            recorded.lock().expect("lock").push(method.to_string());
            async { axum::http::StatusCode::NOT_FOUND }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let glue = AdapterGlue {
            adapter: DiscordAdapter::local_simulator(addr),
            notify_channel_id: 1,
        };

        let updated = glue
            .finalize_review(1, 2, "Verknüpft".to_string(), 0x00ff00)
            .await;

        assert!(!updated);
        assert_eq!(*methods.lock().expect("lock"), vec!["GET".to_string()]);
        server.abort();
    }

    #[test]
    fn finalizing_twice_keeps_the_content_and_one_status_field() {
        let original = json!({
            "title": "Vorschlag",
            "fields": [{ "name": "Twitch", "value": "nani", "inline": true }],
        })
        .as_object()
        .cloned()
        .expect("embed");

        let once = finalized_embed(original, "Verknüpft", 1);
        let twice = finalized_embed(once.clone(), "Verknüpft", 1);

        assert_eq!(once, twice);
        assert_eq!(twice["title"], "Vorschlag");
        assert_eq!(
            twice["fields"],
            json!([
                { "name": "Twitch", "value": "nani", "inline": true },
                { "name": "Status", "value": "Verknüpft", "inline": false },
            ])
        );
    }
}
