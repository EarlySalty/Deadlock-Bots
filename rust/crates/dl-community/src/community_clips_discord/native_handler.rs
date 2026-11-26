//! Requires integration-c/dispatcher.patch + approved Serenity patch.
use super::dispatch_adapter::{dispatch, Response, SettingsPort, FORM_PREFIX};
use super::{Actor, SubmissionPort, PANEL_ID};
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use std::sync::Arc;

pub struct NativeHandler<S, P> {
    pub settings: S,
    pub submissions: P,
}

#[async_trait::async_trait]
impl<S: SettingsPort, P: SubmissionPort> InteractionHandler for NativeHandler<S, P> {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let actor = Actor::from(&interaction);
        match dispatch(
            &actor,
            &interaction.custom_id,
            interaction.native_modal_data.as_ref().map(|d| &d.0),
            &self.settings,
            &self.submissions,
        )
        .await
        {
            Response::Modal(raw) => BridgeReply {
                native_modal: Some(raw),
                ..BridgeReply::default()
            },
            Response::Ephemeral(text) => BridgeReply::ephemeral_text(text),
            Response::NotHandled => {
                BridgeReply::ephemeral_text("Dieses Formular ist nicht verfügbar.")
            }
        }
    }
}

/// C-only exact/prefix routes. Legacy clip_submit_btn_v1 and clip_vote_* never match.
pub fn register<S: SettingsPort + 'static, P: SubmissionPort + 'static>(
    router: &mut InteractionRouter,
    settings: S,
    submissions: P,
) {
    let handler = Arc::new(NativeHandler {
        settings,
        submissions,
    });
    router.on_custom_id(PANEL_ID, handler.clone());
    router.on_prefix(FORM_PREFIX, handler);
}
