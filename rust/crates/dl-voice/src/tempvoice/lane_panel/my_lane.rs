use dl_discord::{FeatureKey, Scope};
use std::sync::Arc;

use dl_discord::interactions::{
    BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter,
};

use super::service::{LanePanels, PostOutcome};
use crate::router::MY_LANE_CUSTOM_ID;
use crate::tempvoice::engine::TempVoiceEngine;

const NOT_IN_LANE: &str = "Du musst dafür in einem Sprachkanal sein.";
const NO_PANEL: &str = "Für diesen Kanal gibt es kein Panel.";
const POST_FAILED: &str = "### Das hat nicht geklappt\nVersuch es gleich nochmal.";

struct MyLaneHandler {
    engine: Arc<TempVoiceEngine>,
    panels: Option<Arc<LanePanels>>,
}

#[async_trait::async_trait]
impl InteractionHandler for MyLaneHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        let Some(panels) = &self.panels else {
            return BridgeReply::ephemeral_text(NO_PANEL);
        };
        let lane = self
            .engine
            .port
            .member_voice_channel(interaction.guild_id, interaction.user_id)
            .await;
        let Some(lane) = lane else {
            return BridgeReply::ephemeral_text(NOT_IN_LANE);
        };
        if lane == crate::router::ROUTER_VC_ID
            || self.engine.config.fixed_lane_ids.contains(&lane)
            || self.engine.config.staging_channels.contains(&lane)
        {
            return BridgeReply::ephemeral_text(NO_PANEL);
        }
        let guild_id = interaction.guild_id;
        let link =
            |message: u64| format!("https://discord.com/channels/{guild_id}/{lane}/{message}");
        BridgeReply::ephemeral_text(match panels.show_my_lane(guild_id, lane).await {
            PostOutcome::Posted(message) => {
                format!("Das Panel steht jetzt in deinem Kanal: {}", link(message))
            }
            PostOutcome::Existing(message) => {
                format!("Das Panel gibt es schon: {}", link(message))
            }
            PostOutcome::NotEligible => NO_PANEL.to_string(),
            PostOutcome::Failed => POST_FAILED.to_string(),
        })
    }
}

pub fn register(
    router: &mut InteractionRouter,
    engine: Arc<TempVoiceEngine>,
    panels: Option<Arc<LanePanels>>,
) {
    router.on_custom_id(
        MY_LANE_CUSTOM_ID,
        Scope::Feature(FeatureKey::VoiceLanes),
        Arc::new(MyLaneHandler { engine, panels }),
    );
}
