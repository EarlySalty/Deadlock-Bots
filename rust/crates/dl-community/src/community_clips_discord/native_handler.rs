use super::dispatch_adapter::{dispatch, Response, SettingsPort};
use super::{Actor, PANEL_ID};
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use std::sync::Arc;

pub struct NativeHandler<S> {
    pub settings: S,
}

#[async_trait::async_trait]
impl<S: SettingsPort> InteractionHandler for NativeHandler<S> {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let actor = Actor::from(&interaction);
        match dispatch(&actor, &interaction.custom_id, &self.settings).await {
            Response::Ephemeral(text) => BridgeReply::ephemeral_text(text),
            Response::NotHandled => {
                BridgeReply::ephemeral_text("Dieses Formular ist nicht verfügbar.")
            }
        }
    }
}

pub fn register<S: SettingsPort + 'static>(router: &mut InteractionRouter, settings: S) {
    router.on_custom_id(PANEL_ID, Arc::new(NativeHandler { settings }));
}
