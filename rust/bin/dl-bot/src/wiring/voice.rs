use dl_core::runtime_config::lookup as operating_value;
use std::num::NonZeroU64;

pub(crate) fn lfg_panel_channel_id_from_env() -> (Option<u64>, Option<String>) {
    lfg_panel_channel_id_from_value(operating_value("DL_LFG_PANEL_CHANNEL_ID").as_deref())
}

pub(crate) fn lfg_forum_channel_id_from_env() -> (Option<u64>, Option<String>) {
    lfg_forum_channel_id_from_value(operating_value("DL_LFG_FORUM_CHANNEL_ID").as_deref())
}

fn lfg_panel_channel_id_from_value(raw: Option<&str>) -> (Option<u64>, Option<String>) {
    lfg_channel_id_from_value("DL_LFG_PANEL_CHANNEL_ID", raw)
}

fn lfg_forum_channel_id_from_value(raw: Option<&str>) -> (Option<u64>, Option<String>) {
    lfg_channel_id_from_value("DL_LFG_FORUM_CHANNEL_ID", raw)
}

fn lfg_channel_id_from_value(name: &str, raw: Option<&str>) -> (Option<u64>, Option<String>) {
    let Some(raw) = raw else {
        return (None, Some(format!("{name} ist nicht gesetzt")));
    };
    let value = raw.trim();
    if value.is_empty() {
        return (None, Some(format!("{name} ist leer")));
    }
    match value.parse::<u64>() {
        Ok(0) => (None, Some(format!("{name} darf nicht 0 sein"))),
        Ok(id) => (
            Some(NonZeroU64::new(id).expect("checked non-zero").get()),
            None,
        ),
        Err(_) => (
            None,
            Some(format!("{name} ist keine gueltige positive Discord-ID")),
        ),
    }
}

pub(crate) fn lfg_cutover_active(
    lfg_forum_cutover_enabled: bool,
    lfg_forum_channel_id: Option<u64>,
) -> bool {
    lfg_forum_cutover_enabled && lfg_forum_channel_id.is_some()
}

pub(crate) async fn wait_for_gateway_cache_ready(
    events: &mut tokio::sync::broadcast::Receiver<dl_discord::GatewayEvent>,
    guild_id: u64,
    label: &'static str,
) {
    loop {
        match events.recv().await {
            Ok(dl_discord::GatewayEvent::CacheReady { guild_ids }) => {
                if guild_ids.contains(&guild_id) {
                    tracing::info!(label, guild_id, "Gateway-Cache bereit");
                    return;
                }
            }
            Ok(
                dl_discord::GatewayEvent::Ready { .. }
                | dl_discord::GatewayEvent::GuildReloaded { .. },
            ) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
    }
}

// ── Voice-DM-Anbindung mit Concierge-Gedächtnis ───────────────────────────

async fn record_concierge_system_dm(
    store: &Option<dl_community::concierge::ConciergeStore>,
    guild_id: u64,
    user_id: u64,
    marker: &str,
) {
    if let Some(store) = store {
        if let Err(err) = store.record_system_dm(user_id, guild_id, marker).await {
            tracing::warn!(%err, user_id, "Concierge: System-DM-Marker konnte nicht gespeichert werden");
        }
    }
}

pub struct VoiceNudgeGlue {
    pub inner: dl_voice::glue::NudgeGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::nudge::NudgePort for VoiceNudgeGlue {
    async fn is_in_voice(&self, guild_id: u64, user_id: u64) -> bool {
        dl_voice::nudge::NudgePort::is_in_voice(&self.inner, guild_id, user_id).await
    }

    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
        dl_voice::nudge::NudgePort::member_role_ids(&self.inner, guild_id, user_id).await
    }

    async fn send_dm(
        &self,
        user_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<dl_voice::nudge::NudgeDmOutcome, String> {
        let outcome =
            dl_voice::nudge::NudgePort::send_dm(&self.inner, user_id, embeds, components).await?;
        if matches!(outcome, dl_voice::nudge::NudgeDmOutcome::Sent { .. }) {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::STEAM_NUDGE_MEMORY_MARKER,
            )
            .await;
        }
        Ok(outcome)
    }

    async fn send_log(&self, text: String) {
        dl_voice::nudge::NudgePort::send_log(&self.inner, text).await;
    }

    async fn fetch_steam_link_url(&self, user_id: u64) -> Option<String> {
        dl_voice::nudge::NudgePort::fetch_steam_link_url(&self.inner, user_id).await
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) {
        dl_voice::nudge::NudgePort::delete_message(&self.inner, channel_id, message_id).await;
    }

    async fn refresh_dm(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[serde_json::Value],
        components: &serde_json::Value,
    ) -> Result<bool, String> {
        dl_voice::nudge::NudgePort::refresh_dm(
            &self.inner,
            channel_id,
            message_id,
            embeds,
            components,
        )
        .await
    }
}

pub struct VoiceFeedbackGlue {
    pub inner: dl_voice::glue::FeedbackGlue,
    pub concierge_store: Option<dl_community::concierge::ConciergeStore>,
    pub concierge_guild_id: u64,
}

#[async_trait::async_trait]
impl dl_voice::feedback::FeedbackPort for VoiceFeedbackGlue {
    async fn send_feedback_dm(&self, user_id: u64, text: String) -> (String, Option<u64>) {
        let sent =
            dl_voice::feedback::FeedbackPort::send_feedback_dm(&self.inner, user_id, text).await;
        if sent.0 == "sent" {
            record_concierge_system_dm(
                &self.concierge_store,
                self.concierge_guild_id,
                user_id,
                dl_community::concierge::VOICE_FEEDBACK_MEMORY_MARKER,
            )
            .await;
        }
        sent
    }

    async fn forward_to_owner(&self, owner_id: u64, text: String) {
        dl_voice::feedback::FeedbackPort::forward_to_owner(&self.inner, owner_id, text).await;
    }

    async fn delete_feedback_prompt(&self, user_id: u64, message_id: u64) {
        dl_voice::feedback::FeedbackPort::delete_feedback_prompt(&self.inner, user_id, message_id)
            .await;
    }

    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String> {
        dl_voice::feedback::FeedbackPort::display_name(&self.inner, guild_id, user_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::lfg_cutover_active;
    use super::lfg_forum_channel_id_from_value;
    use super::lfg_panel_channel_id_from_value;
    use crate::wiring::activity::legacy_lfg_responder_enabled;

    #[test]
    fn lfg_panel_channel_id_parst_nur_positive_nonzero_ids() {
        assert_eq!(
            lfg_panel_channel_id_from_value(Some("12345")),
            (Some(12345), None)
        );

        for raw in [None, Some(""), Some("0"), Some("abc")] {
            let (channel_id, reason) = lfg_panel_channel_id_from_value(raw);
            assert_eq!(channel_id, None);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("DL_LFG_PANEL_CHANNEL_ID")),
                "reason fehlt fuer {raw:?}: {reason:?}"
            );
        }
    }

    #[test]
    fn lfg_forum_channel_id_parst_nur_positive_nonzero_ids() {
        assert_eq!(
            lfg_forum_channel_id_from_value(Some("54321")),
            (Some(54321), None)
        );

        for raw in [None, Some(""), Some("0"), Some("abc")] {
            let (channel_id, reason) = lfg_forum_channel_id_from_value(raw);
            assert_eq!(channel_id, None);
            assert!(
                reason
                    .as_deref()
                    .is_some_and(|reason| reason.contains("DL_LFG_FORUM_CHANNEL_ID")),
                "reason fehlt fuer {raw:?}: {reason:?}"
            );
        }
    }

    #[test]
    fn forum_cutover_haengt_an_forum_id_nicht_an_panel_id() {
        assert!(legacy_lfg_responder_enabled(lfg_cutover_active(
            false,
            Some(123)
        )));
        assert!(legacy_lfg_responder_enabled(lfg_cutover_active(true, None)));
        assert!(!legacy_lfg_responder_enabled(lfg_cutover_active(
            true,
            Some(123)
        )));
    }
}
