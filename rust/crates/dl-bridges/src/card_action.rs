use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex};

use dl_discord::{BridgeInteraction, DiscordAdapter};
use reqwest::StatusCode;
use serde_json::{json, Value};

use crate::twitch::TWITCH_INTERNAL_API_BASE_PATH;

pub const MAX_COMPLETED_ENTRIES: usize = 4_096;
pub const MSG_NOT_CONFIGURED: &str =
    "Die Verbindung zum Twitch-Bot ist gerade nicht eingerichtet. Bitte melde das einem Admin.";
pub const MSG_UNAUTHORIZED: &str =
    "Die interne Anmeldung am Twitch-Bot wurde abgelehnt. Bitte melde das einem Admin.";
pub const MSG_CARD_UPDATE_FAILED: &str =
    "Hinweis: Der Button an der Karte konnte nicht deaktiviert werden.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwitchWriteHttpResult {
    OkBody(String),
    NotFound,
    Unauthorized,
    Rejected { status: u16, detail: String },
    ServiceUnavailable,
    Unknown { detail: String },
}

pub async fn post_internal_json(
    http: &reqwest::Client,
    base_url: &str,
    token: &str,
    path: &str,
    payload: &Value,
) -> TwitchWriteHttpResult {
    let url = format!("{base_url}{TWITCH_INTERNAL_API_BASE_PATH}{path}");
    let response = match http
        .post(&url)
        .header("X-Internal-Token", token)
        .json(payload)
        .send()
        .await
    {
        Ok(response) => response,
        Err(err) => {
            return TwitchWriteHttpResult::Unknown {
                detail: err.to_string(),
            };
        }
    };

    let status = response.status();
    if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        return TwitchWriteHttpResult::Unauthorized;
    }
    if status == StatusCode::NOT_FOUND {
        return TwitchWriteHttpResult::NotFound;
    }
    if status == StatusCode::SERVICE_UNAVAILABLE {
        return TwitchWriteHttpResult::ServiceUnavailable;
    }
    if status.is_client_error() {
        let detail = response
            .text()
            .await
            .map(|text| text.chars().take(200).collect())
            .unwrap_or_default();
        return TwitchWriteHttpResult::Rejected {
            status: status.as_u16(),
            detail,
        };
    }
    if !status.is_success() {
        return TwitchWriteHttpResult::Unknown {
            detail: format!("HTTP {}", status.as_u16()),
        };
    }

    match response.text().await {
        Ok(body) => TwitchWriteHttpResult::OkBody(body),
        Err(err) => TwitchWriteHttpResult::Unknown {
            detail: err.to_string(),
        },
    }
}

#[async_trait::async_trait]
pub trait CardEditor: Send + Sync {
    async fn update_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), String>;
}

#[async_trait::async_trait]
impl CardEditor for DiscordAdapter {
    async fn update_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), String> {
        self.edit_message_components(channel_id, message_id, components)
            .await
    }
}

pub fn disabled_button_components(style: u8, label: &str, custom_id: &str) -> Value {
    json!([{
        "type": 1,
        "components": [{
            "type": 2,
            "style": style,
            "label": label,
            "custom_id": custom_id,
            "disabled": true,
        }],
    }])
}

pub fn sanitize_code_span(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control() && *ch != '`')
        .collect::<String>()
        .trim()
        .to_string()
}

pub async fn disable_card_components(
    card_editor: &dyn CardEditor,
    interaction: &BridgeInteraction,
    components: Value,
    action_name: &str,
) -> bool {
    let Some(message_id) = interaction.message_id else {
        tracing::warn!(
            action = action_name,
            custom_id = %interaction.custom_id,
            "Karten-Klick ohne message_id"
        );
        return false;
    };
    if interaction.channel_id == 0 {
        tracing::warn!(
            action = action_name,
            custom_id = %interaction.custom_id,
            message_id,
            "Karten-Klick ohne channel_id"
        );
        return false;
    }
    match card_editor
        .update_components(interaction.channel_id, message_id, components)
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!(
                %err,
                action = action_name,
                custom_id = %interaction.custom_id,
                channel_id = interaction.channel_id,
                message_id,
                "Karte konnte nicht aktualisiert werden"
            );
            false
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedAction<C> {
    pub value: C,
    pub updated_message_id: Option<u64>,
}

impl<C> CompletedAction<C> {
    pub fn needs_card_update(&self, message_id: Option<u64>) -> bool {
        match (self.updated_message_id, message_id) {
            (None, _) => true,
            (Some(updated), Some(current)) => updated != current,
            (Some(_), None) => false,
        }
    }
}

struct ActionGuardStateInner<K, C> {
    in_flight: HashSet<K>,
    completed: HashMap<K, CompletedAction<C>>,
    completed_order: VecDeque<K>,
}

impl<K, C> Default for ActionGuardStateInner<K, C> {
    fn default() -> Self {
        Self {
            in_flight: HashSet::new(),
            completed: HashMap::new(),
            completed_order: VecDeque::new(),
        }
    }
}

pub struct ActionGuardState<K, C> {
    inner: Mutex<ActionGuardStateInner<K, C>>,
}

impl<K, C> Default for ActionGuardState<K, C> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(ActionGuardStateInner::default()),
        }
    }
}

pub enum ActionClaim<K: Eq + Hash, C> {
    Acquired(ActionInFlightGuard<K, C>),
    AlreadyInFlight,
    AlreadyCompleted(CompletedAction<C>),
}

pub struct ActionInFlightGuard<K: Eq + Hash, C> {
    state: Arc<ActionGuardState<K, C>>,
    key: K,
    disarmed: bool,
}

impl<K: Eq + Hash + Clone, C> ActionInFlightGuard<K, C> {
    pub fn mark_completed(&mut self, value: C) {
        let mut inner = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.in_flight.remove(&self.key);
        if !inner.completed.contains_key(&self.key) {
            while inner.completed.len() >= MAX_COMPLETED_ENTRIES {
                let Some(oldest) = inner.completed_order.pop_front() else {
                    break;
                };
                inner.completed.remove(&oldest);
            }
            inner.completed_order.push_back(self.key.clone());
        }
        inner.completed.insert(
            self.key.clone(),
            CompletedAction {
                value,
                updated_message_id: None,
            },
        );
        self.disarmed = true;
    }
}

impl<K: Eq + Hash, C> Drop for ActionInFlightGuard<K, C> {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let mut inner = self
            .state
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.in_flight.remove(&self.key);
    }
}

impl<K: Eq + Hash + Clone, C: Clone> ActionGuardState<K, C> {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn try_claim(self: &Arc<Self>, key: K) -> ActionClaim<K, C> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.in_flight.contains(&key) {
            return ActionClaim::AlreadyInFlight;
        }
        if let Some(done) = inner.completed.get(&key).cloned() {
            return ActionClaim::AlreadyCompleted(done);
        }
        inner.in_flight.insert(key.clone());
        ActionClaim::Acquired(ActionInFlightGuard {
            state: Arc::clone(self),
            key,
            disarmed: false,
        })
    }

    #[allow(clippy::type_complexity)]
    pub fn try_claim_over_completed(
        self: &Arc<Self>,
        key: K,
    ) -> Option<(ActionInFlightGuard<K, C>, Option<CompletedAction<C>>)> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !inner.in_flight.insert(key.clone()) {
            return None;
        }
        let previous = inner.completed.get(&key).cloned();
        let guard = ActionInFlightGuard {
            state: Arc::clone(self),
            key,
            disarmed: false,
        };
        Some((guard, previous))
    }

    pub fn mark_card_updated(&self, key: &K, message_id: Option<u64>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = inner.completed.get_mut(key) {
            entry.updated_message_id = message_id;
        }
    }

    pub fn forget_completed(&self, key: &K) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.completed.remove(key).is_some() {
            inner.completed_order.retain(|entry| entry != key);
        }
    }
}
