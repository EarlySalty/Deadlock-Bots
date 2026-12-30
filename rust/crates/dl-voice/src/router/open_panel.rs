use dl_discord::components_v2 as kit;
use serde_json::{json, Map, Value};

use super::{
    is_not_found_error, RouterApplyOutput, RouterInterface, RouterPanelMessage, ROUTER_PANEL_KV_NS,
    ROUTER_PANEL_MESSAGE_KEY, ROUTER_PAYLOAD_FORMAT, ROUTER_TEXT_CHANNEL_ID, ROUTER_VC_ID,
};

pub const MY_LANE_CUSTOM_ID: &str = "tv_panel_post";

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

fn carries_custom_id(message: &RouterPanelMessage, wanted: fn(&str) -> bool) -> bool {
    !message.has_embeds
        && message.has_components
        && message.custom_ids.iter().any(|custom_id| wanted(custom_id))
}

fn is_panel_marker(custom_id: &str) -> bool {
    custom_id.starts_with("router_spawn_")
}

fn is_voice_control(custom_id: &str) -> bool {
    is_panel_marker(custom_id) || custom_id.starts_with("tv_") || custom_id == "voice:guide:detail"
}

fn matching_ids(messages: &[RouterPanelMessage], wanted: fn(&str) -> bool) -> Vec<u64> {
    let mut ids: Vec<u64> = messages
        .iter()
        .filter(|message| carries_custom_id(message, wanted))
        .map(|message| message.message_id)
        .collect();
    ids.sort_unstable();
    ids
}

fn report_surplus(output: &mut RouterApplyOutput, history: &[RouterPanelMessage]) {
    for surplus in matching_ids(history, is_voice_control) {
        if Some(surplus) != output.message_id {
            let warning =
                format!("Offenes Panel: überzählige Nachricht {surplus} wird nicht gelöscht.");
            if !output.dry_run {
                tracing::warn!("{warning}");
            }
            output.warnings.push(warning);
        }
    }
}

impl RouterInterface {
    async fn stored_open_panel_id(&self) -> Result<Option<u64>, String> {
        let stored =
            dl_central_db::kv::get(&self.pool, ROUTER_PANEL_KV_NS, ROUTER_PANEL_MESSAGE_KEY)
                .await
                .map_err(|err| format!("Gespeicherte Panel-ID ist nicht lesbar: {err}"))?;
        Ok(stored.and_then(|value| value.parse::<u64>().ok()))
    }

    async fn write_open_panel(
        &self,
        message_id: u64,
        body: Map<String, Value>,
    ) -> Result<(), String> {
        self.port
            .edit_rich(ROUTER_TEXT_CHANNEL_ID, message_id, body)
            .await?;
        self.store_panel_metadata(message_id).await
    }

    pub(super) async fn apply_open_panel(
        &self,
        confirm: bool,
    ) -> Result<RouterApplyOutput, String> {
        let kv_message_id = self.stored_open_panel_id().await?;
        let history = self
            .port
            .recent_bot_messages(ROUTER_TEXT_CHANNEL_ID, 15)
            .await;
        let body = open_panel_body();
        let adoptable = history
            .as_deref()
            .map(|messages| matching_ids(messages, is_panel_marker))
            .unwrap_or_default();
        let planned = kv_message_id.or_else(|| adoptable.first().copied());
        let history_warning = history
            .as_ref()
            .err()
            .map(|err| format!("Offenes Panel: Kanalverlauf nicht lesbar: {err}"));
        let mut warnings: Vec<String> = history_warning.into_iter().collect();
        let stored_payload_format = match self.panel_payload_format().await {
            Ok(format) => format,
            Err(err) => {
                warnings.push(err);
                None
            }
        };
        let mut output = RouterApplyOutput {
            guild_id: self.guild_id(),
            channel_id: ROUTER_TEXT_CHANNEL_ID,
            dry_run: !confirm,
            payload_format: ROUTER_PAYLOAD_FORMAT.to_string(),
            stored_payload_format,
            stored_message_id: kv_message_id,
            action: if planned.is_some() {
                "planned_edit"
            } else {
                "planned_post"
            }
            .to_string(),
            message_id: planned,
            warnings,
            payload: Value::Object(body.clone()),
        };
        if confirm {
            self.publish_open_panel(&mut output, history.as_ref(), body)
                .await?;
        }
        report_surplus(&mut output, history.as_deref().unwrap_or_default());
        Ok(output)
    }

    async fn publish_open_panel(
        &self,
        output: &mut RouterApplyOutput,
        history: Result<&Vec<RouterPanelMessage>, &String>,
        body: Map<String, Value>,
    ) -> Result<(), String> {
        let stored = output.stored_message_id;
        if let Some(message_id) = stored {
            match self.write_open_panel(message_id, body.clone()).await {
                Ok(()) => {
                    output.action = "edited".to_string();
                    return Ok(());
                }
                Err(err) if is_not_found_error(&err) => {}
                Err(err) => {
                    return Err(format!(
                        "Offenes Panel {message_id} konnte nicht editiert werden: {err}"
                    ));
                }
            }
        }
        let history = history
            .map_err(|err| format!("Offenes Panel wird ohne Kanalverlauf nicht gepostet: {err}"))?;
        let adopted = matching_ids(history, is_panel_marker)
            .into_iter()
            .find(|candidate| Some(*candidate) != stored);
        if let Some(message_id) = adopted {
            self.write_open_panel(message_id, body)
                .await
                .map_err(|err| {
                    format!("Offenes Panel {message_id} konnte nicht editiert werden: {err}")
                })?;
            output.action = "adopted_edit".to_string();
            output.message_id = Some(message_id);
            return Ok(());
        }
        let message_id = self
            .port
            .post_rich(ROUTER_TEXT_CHANNEL_ID, body)
            .await
            .map_err(|err| format!("Offenes Panel konnte nicht gepostet werden: {err}"))?;
        self.store_panel_metadata(message_id)
            .await
            .map_err(|err| format!("Offenes Panel gepostet, aber {err}"))?;
        output.action = "posted".to_string();
        output.message_id = Some(message_id);
        Ok(())
    }
}
