use crate::router::{ROUTER_TEXT_CHANNEL_ID, ROUTER_VC_ID};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceSurface {
    ManageChannel,
    RouterVcChat,
    LaneChats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceMaintainer {
    Serversync,
    BotOpenPanel,
    BotLanePanels,
    Nobody,
}

impl VoiceSurface {
    pub const ALL: [Self; 3] = [Self::ManageChannel, Self::RouterVcChat, Self::LaneChats];

    pub const fn maintainer(self, lane_panel_enabled: bool) -> SurfaceMaintainer {
        match (self, lane_panel_enabled) {
            (Self::ManageChannel, false) => SurfaceMaintainer::Serversync,
            (Self::ManageChannel, true) => SurfaceMaintainer::BotOpenPanel,
            (Self::RouterVcChat, _) => SurfaceMaintainer::Serversync,
            (Self::LaneChats, false) => SurfaceMaintainer::Nobody,
            (Self::LaneChats, true) => SurfaceMaintainer::BotLanePanels,
        }
    }

    pub const fn fixed_channel_id(self) -> Option<u64> {
        match self {
            Self::ManageChannel => Some(ROUTER_TEXT_CHANNEL_ID),
            Self::RouterVcChat => Some(ROUTER_VC_ID),
            Self::LaneChats => None,
        }
    }

    pub fn of_channel(channel_id: u64) -> Self {
        Self::ALL
            .into_iter()
            .find(|surface| surface.fixed_channel_id() == Some(channel_id))
            .unwrap_or(Self::LaneChats)
    }
}

pub fn serversync_channel_ids(lane_panel_enabled: bool) -> Vec<u64> {
    VoiceSurface::ALL
        .into_iter()
        .filter(|surface| surface.maintainer(lane_panel_enabled) == SurfaceMaintainer::Serversync)
        .filter_map(VoiceSurface::fixed_channel_id)
        .collect()
}

pub fn describes_lane_panels(clicked_channel_id: u64, lane_panel_enabled: bool) -> bool {
    lane_panel_enabled
        && VoiceSurface::of_channel(clicked_channel_id).maintainer(lane_panel_enabled)
            != SurfaceMaintainer::Serversync
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_surface_has_the_declared_maintainer_in_both_states() {
        use SurfaceMaintainer::{BotLanePanels, BotOpenPanel, Nobody, Serversync};
        let table =
            VoiceSurface::ALL.map(|surface| (surface.maintainer(false), surface.maintainer(true)));
        assert_eq!(
            table,
            [
                (Serversync, BotOpenPanel),
                (Serversync, Serversync),
                (Nobody, BotLanePanels),
            ]
        );
        assert_eq!(
            serversync_channel_ids(false),
            vec![ROUTER_TEXT_CHANNEL_ID, ROUTER_VC_ID]
        );
        assert_eq!(serversync_channel_ids(true), vec![ROUTER_VC_ID]);
    }

    #[test]
    fn guide_follows_the_panel_the_click_came_from() {
        assert!(!describes_lane_panels(ROUTER_VC_ID, true));
        assert!(describes_lane_panels(ROUTER_TEXT_CHANNEL_ID, true));
        assert!(describes_lane_panels(5000, true));
        assert!(!describes_lane_panels(ROUTER_TEXT_CHANNEL_ID, false));
    }
}
