use dl_discord::components_v2 as kit;
use serde_json::{json, Map, Value};

use super::{
    RouterApplyOutput, RouterInterface, RouterPanelMessage, ROUTER_PANEL_MESSAGE_KEY,
    ROUTER_PAYLOAD_FORMAT, ROUTER_TEXT_CHANNEL_ID, ROUTER_VC_ID,
};
use crate::tempvoice::interface::looks_missing_message;
use crate::tempvoice::lane_panel::my_lane::MY_LANE_CUSTOM_ID;

pub fn open_panel_components() -> Vec<Value> {
    let modes = super::router_modes()
        .iter()
        .map(|mode| {
            let mut button = secondary(mode.label, &format!("router_spawn_{}", mode.id));
            button["emoji"] = json!({ "name": mode.emoji.0, "id": mode.emoji.1 });
            button
        })
        .collect();
    vec![kit::container(vec![
        kit::text(format!(
            "### Sprachkanal öffnen\nGeh in <#{ROUTER_VC_ID}>. Sitzt du schon in Voice, reicht ein Klick."
        )),
        kit::action_row(modes),
        kit::separator(),
        kit::action_row(vec![
            secondary("Voreinstellungen", "tv_prefs_open"),
            secondary("Anleitung", "voice:guide:detail"),
            secondary("Mein Kanal", MY_LANE_CUSTOM_ID),
        ]),
    ])]
}

pub fn open_panel_body() -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("flags".to_string(), json!(kit::COMPONENTS_V2_FLAG));
    body.insert(
        "components".to_string(),
        Value::Array(open_panel_components()),
    );
    body.insert("allowed_mentions".to_string(), json!({ "parse": [] }));
    body.insert("attachments".to_string(), json!([]));
    body
}

fn secondary(label: &str, custom_id: &str) -> Value {
    kit::button(kit::ButtonStyle::Secondary, label, custom_id)
}

fn open_panel_candidates(messages: &[RouterPanelMessage]) -> Vec<u64> {
    let mut candidates: Vec<u64> = messages
        .iter()
        .filter(|message| {
            !message.has_embeds
                && message.has_components
                && message.custom_ids.iter().any(|custom_id| {
                    custom_id.starts_with("router_spawn_")
                        || custom_id.starts_with("tv_")
                        || custom_id == "voice:guide:detail"
                })
        })
        .map(|message| message.message_id)
        .collect();
    candidates.sort_unstable();
    candidates
}

impl RouterInterface {
    pub(super) async fn apply_open_panel(
        &self,
        confirm: bool,
    ) -> Result<RouterApplyOutput, String> {
        let history = self
            .port
            .recent_bot_messages(ROUTER_TEXT_CHANNEL_ID, 15)
            .await;
        let candidates = history
            .as_deref()
            .map(open_panel_candidates)
            .unwrap_or_default();
        let kv_message_id = self.panel_message_id(ROUTER_PANEL_MESSAGE_KEY).await;
        let target = kv_message_id
            .filter(|stored| candidates.contains(stored))
            .or_else(|| candidates.first().copied())
            .or(kv_message_id);
        let body = open_panel_body();
        let mut output = RouterApplyOutput {
            guild_id: self.guild_id(),
            channel_id: ROUTER_TEXT_CHANNEL_ID,
            dry_run: !confirm,
            payload_format: ROUTER_PAYLOAD_FORMAT.to_string(),
            stored_payload_format: self.panel_payload_format().await,
            stored_message_id: kv_message_id,
            action: if target.is_some() {
                "planned_edit"
            } else {
                "planned_post"
            }
            .to_string(),
            message_id: target,
            warnings: candidates
                .iter()
                .filter(|candidate| Some(**candidate) != target)
                .map(|surplus| {
                    format!("Offenes Panel: überzählige Nachricht {surplus} wird nicht gelöscht.")
                })
                .collect(),
            payload: Value::Object(body.clone()),
        };
        if !confirm {
            return Ok(output);
        }
        for warning in &output.warnings {
            tracing::warn!("{warning}");
        }
        if let Some(message_id) = target {
            match self
                .port
                .edit_rich(ROUTER_TEXT_CHANNEL_ID, message_id, body.clone(), &[])
                .await
            {
                Ok(()) => {
                    self.store_panel_metadata(message_id).await;
                    output.action = "edited".to_string();
                    return Ok(output);
                }
                Err(err)
                    if looks_missing_message(&err) && history.is_ok() && candidates.is_empty() => {}
                Err(err) => {
                    return Err(format!(
                        "Offenes Panel {message_id} konnte nicht editiert werden: {err}"
                    ));
                }
            }
        }
        if let Err(err) = history {
            return Err(format!(
                "Offenes Panel wird ohne Kanalverlauf nicht gepostet: {err}"
            ));
        }
        let message_id = self
            .port
            .post_rich(ROUTER_TEXT_CHANNEL_ID, body, &[])
            .await
            .map_err(|err| format!("Offenes Panel konnte nicht gepostet werden: {err}"))?;
        self.store_panel_metadata(message_id).await;
        output.action = "posted".to_string();
        output.message_id = Some(message_id);
        Ok(output)
    }
}
