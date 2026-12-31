mod api;
mod handler;
mod render;
mod sync;
#[cfg(test)]
mod tests;

use dl_discord::{FeatureKey, Scope};
use std::sync::Arc;
use std::time::Duration;

use dl_discord::{CommandSpec, DiscordAdapter, ImmediateDefer, InteractionRouter};
use serde_json::{json, Map, Value};
use serenity::all::{ChannelId, MessageId};
use serenity::http::{HttpError, LightMethod, Request, Route};
use tokio::sync::Notify;

use api::PugClient;
use handler::{PugHandler, COMMAND, PREFIX};
use sync::{DiscordPort, PortError, Syncer};

const DEFAULT_PUG_API_TIMEOUT_SECONDS: u64 = 10;
const UNKNOWN_MESSAGE: isize = 10_008;
const MARKER_SCAN_LIMIT: &str = "50";

pub struct PugService {
    client: PugClient,
    wake: Arc<Notify>,
}

impl PugService {
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let seconds = lookup("TURNIER_PUG_API_TIMEOUT_SECONDS")
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(DEFAULT_PUG_API_TIMEOUT_SECONDS);
        let (base_url, token) = crate::turnierglue::internal_api_target(lookup);
        Ok(Self {
            client: PugClient::new(base_url, token, Duration::from_secs(seconds))?,
            wake: Arc::new(Notify::new()),
        })
    }

    pub fn register(&self, router: &mut InteractionRouter) {
        let handler = Arc::new(PugHandler {
            client: self.client.clone(),
            wake: self.wake.clone(),
        });
        router.on_prefix(PREFIX, Scope::Feature(FeatureKey::Pugs), handler.clone());
        router.on_command_with_defer(
            COMMAND,
            Scope::Feature(FeatureKey::Pugs),
            command_spec(),
            ImmediateDefer::Ephemeral,
            handler,
        );
    }

    pub fn spawn_sync(&self, adapter: Arc<DiscordAdapter>) -> Option<tokio::task::JoinHandle<()>> {
        if !self.client.has_token() {
            tracing::warn!("PUG-Spiegel aus: kein Token für die Turnier-API");
            return None;
        }
        let syncer = Arc::new(Syncer::new(
            Arc::new(self.client.clone()),
            Arc::new(AdapterPort { adapter }),
        ));
        Some(sync::spawn(syncer, self.wake.clone()))
    }
}

fn command_spec() -> CommandSpec {
    CommandSpec {
        definition: json!({
            "name": "pug",
            "description": "PUGs anfragen und spielen",
            "contexts": [0],
            "options": [{
                "type": 1,
                "name": "anfragen",
                "description": "Ein PUG mit Vorlage und Startzeit bei der Orga anfragen",
            }],
        }),
    }
}

struct AdapterPort {
    adapter: Arc<DiscordAdapter>,
}

fn port_error(error: &serenity::Error) -> PortError {
    match error {
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == UNKNOWN_MESSAGE =>
        {
            PortError::NotFound
        }
        other => PortError::Other(other.to_string()),
    }
}

#[async_trait::async_trait]
impl DiscordPort for AdapterPort {
    async fn send(&self, channel_id: u64, body: &Map<String, Value>) -> Result<u64, PortError> {
        self.adapter
            .send_raw_public_typed(channel_id, body)
            .await
            .map_err(|error| port_error(&error))
    }

    async fn edit(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), PortError> {
        self.adapter
            .edit_raw_public(channel_id, message_id, body)
            .await
            .map_err(|error| port_error(&error))
    }

    async fn delete(&self, channel_id: u64, message_id: u64) -> Result<(), PortError> {
        self.adapter
            .http
            .delete_message(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                Some("PUG-Spiegel: Eintrag entfernt"),
            )
            .await
            .map_err(|error| port_error(&error))
    }

    async fn find_marker(&self, channel_id: u64, marker: &str) -> Result<Option<u64>, PortError> {
        let Some(bot_id) = self.adapter.bot_user_id_cell().get().copied() else {
            return Err(PortError::Other("Bot-ID noch unbekannt".to_string()));
        };
        let messages: Vec<Value> = self
            .adapter
            .http
            .fire(
                Request::new(
                    Route::ChannelMessages {
                        channel_id: ChannelId::new(channel_id),
                    },
                    LightMethod::Get,
                )
                .params(Some(vec![("limit", MARKER_SCAN_LIMIT.to_string())])),
            )
            .await
            .map_err(|error| port_error(&error))?;
        Ok(find_marked(&messages, bot_id, marker))
    }
}

fn find_marked(messages: &[Value], bot_id: u64, marker: &str) -> Option<u64> {
    let bot_id = bot_id.to_string();
    messages
        .iter()
        .filter(|message| message["author"]["id"].as_str() == Some(bot_id.as_str()))
        .find(|message| render::contains_marker(message, marker))
        .and_then(|message| message["id"].as_str())
        .and_then(|id| id.parse().ok())
}
