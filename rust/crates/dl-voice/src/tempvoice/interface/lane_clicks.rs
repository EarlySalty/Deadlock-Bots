use dl_discord::interactions::{
    BridgeInteraction, BridgeReply, InteractionHandler, ModalField, ModalSpec,
};
use serde_json::Value;

use super::{failed_reply, PanelHandler, MODERATION_PREFIX, NOT_OWNER};
use crate::tempvoice::lane_panel::{
    escape_markdown, lane_action_id, parse_lane_action, ACTION_RENAME, LANE_ACTION_PREFIX,
};

const RENAME_MODAL: &str = "tv_lane_rename_modal";
const NOT_IN_THIS_LANE: &str = "Du musst dafür in diesem Sprachkanal sein.";
const RENAME_FAILED: &str = "#### Das hat nicht geklappt\nVersuch es gleich nochmal.";
const RENAME_THROTTLED: &str = "#### Das hat nicht geklappt\nDiscord bremst Umbenennungen gerade. Versuch es in ein paar Minuten nochmal.";

tokio::task_local! {
    static CLICKED_LANE: u64;
}

pub(super) fn leaves_clicked_lane(channel_id: u64) -> bool {
    CLICKED_LANE
        .try_with(|lane| *lane != channel_id)
        .unwrap_or(false)
}

impl PanelHandler {
    pub(super) async fn handle_lane_click(
        &self,
        mut interaction: BridgeInteraction,
    ) -> BridgeReply {
        let Some((lane, action)) = parse_lane_action(&interaction.custom_id) else {
            return BridgeReply::ephemeral_text("Unbekannte Aktion.");
        };
        if self.lane_of(&interaction).await != Some(lane) {
            return BridgeReply::ephemeral_text(NOT_IN_THIS_LANE);
        }
        interaction.custom_id = action.to_string();
        match interaction.custom_id.as_str() {
            ACTION_RENAME => self.lane_rename_dialog(&interaction, lane).await,
            RENAME_MODAL => self.lane_rename(&interaction, lane).await,
            crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID => {
                self.lane_publish(interaction, lane).await
            }
            _ => {
                let mut reply = CLICKED_LANE.scope(lane, self.handle(interaction)).await;
                bind_reply(&mut reply, lane);
                reply
            }
        }
    }

    async fn lane_publish(&self, interaction: BridgeInteraction, lane: u64) -> BridgeReply {
        if !self.can_manage_lane(&interaction, lane).await {
            return BridgeReply::ephemeral_text(NOT_OWNER);
        }
        let Some(lfg) = &self.lfg else {
            return BridgeReply::ephemeral_text(
                crate::lfg_panel::LFG_ERR_ERSTELLUNG_FEHLGESCHLAGEN,
            );
        };
        lfg.handle_publish_from_lane_panel(interaction, lane).await
    }

    async fn lane_rename_dialog(&self, interaction: &BridgeInteraction, lane: u64) -> BridgeReply {
        if !self.can_manage_lane(interaction, lane).await {
            return BridgeReply::ephemeral_text(NOT_OWNER);
        }
        BridgeReply {
            modal: Some(ModalSpec {
                custom_id: lane_action_id(lane, RENAME_MODAL),
                title: "Kanal umbenennen".to_string(),
                fields: vec![ModalField {
                    custom_id: "name".to_string(),
                    label: "Neuer Name".to_string(),
                    placeholder: "Abendrunde".to_string(),
                    value: None,
                    required: true,
                    min_length: 1,
                    max_length: 90,
                    paragraph: false,
                }],
            }),
            ..BridgeReply::default()
        }
    }

    async fn lane_rename(&self, interaction: &BridgeInteraction, lane: u64) -> BridgeReply {
        if !self.can_manage_lane(interaction, lane).await {
            return BridgeReply::ephemeral_text(NOT_OWNER);
        }
        let Some(name) = interaction
            .options
            .get("name")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return BridgeReply::ephemeral_text("Bitte einen Namen eingeben.");
        };
        if crate::rename_queue::is_throttled(&self.engine.store.pool, lane).await {
            return BridgeReply::ephemeral_text(RENAME_THROTTLED);
        }
        match self
            .engine
            .port
            .rename_channel(lane, name, "TempVoice: Owner-Rename")
            .await
        {
            Ok(()) => {
                self.engine.set_base_name(lane, name).await;
                BridgeReply::ephemeral_text(format!(
                    "#### Name geändert\nDein Kanal heißt jetzt **{}**.",
                    escape_markdown(name)
                ))
            }
            Err(err) => failed_reply(err, interaction, RENAME_FAILED),
        }
    }
}

fn bind_reply(reply: &mut BridgeReply, lane: u64) {
    if let Some(modal) = reply.modal.as_mut() {
        if belongs_to_panel(&modal.custom_id) {
            modal.custom_id = lane_action_id(lane, &modal.custom_id);
        }
    }
    if let Some(components) = reply.components.as_mut() {
        bind_components(components, lane);
    }
}

fn belongs_to_panel(custom_id: &str) -> bool {
    custom_id.starts_with("tv_")
        && !custom_id.starts_with(MODERATION_PREFIX)
        && !custom_id.starts_with(LANE_ACTION_PREFIX)
}

fn bind_components(value: &mut Value, lane: u64) {
    match value {
        Value::Array(items) => {
            for item in items {
                bind_components(item, lane);
            }
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                match item {
                    Value::String(custom_id)
                        if key == "custom_id" && belongs_to_panel(custom_id) =>
                    {
                        *custom_id = lane_action_id(lane, custom_id);
                    }
                    _ => bind_components(item, lane),
                }
            }
        }
        _ => {}
    }
}
