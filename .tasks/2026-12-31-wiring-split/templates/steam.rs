//@imports
//@step2
pub(crate) struct TwitchServices {
    pub(crate) twitch_registry: Arc<dl_bridges::twitch::TrackingRegistry>,
    pub(crate) twitch_client: Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
    streamer_intents: dl_bridges::streamer_intent::StreamerIntents,
    matcher: Option<Arc<dl_bridges::matcher::Matcher>>,
}

pub(crate) fn register_steam(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) -> Arc<dl_bridges::steam::SteamBotClient> {
//@bind Shared shared
//@block steam
    steam_client
}

pub(crate) fn build_twitch_clients() -> (
    Arc<dl_bridges::twitch::TrackingRegistry>,
    Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
) {
//@block twitch_clients
    (twitch_registry, twitch_client)
}

pub(crate) async fn register_twitch(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    twitch_registry: Arc<dl_bridges::twitch::TrackingRegistry>,
    twitch_client: Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
) -> TwitchServices {
//@bind Shared shared
//@block twitch
    TwitchServices {
        twitch_registry,
        twitch_client,
        streamer_intents,
        matcher,
    }
}

pub(crate) fn start_listeners(
    shared: &Shared,
    steam_client: &Arc<dl_bridges::steam::SteamBotClient>,
) -> (tokio::task::JoinHandle<()>, tokio::task::JoinHandle<()>) {
//@bind Shared shared
//@block steam_listeners
    (_member_listener, _admin_listener)
}

pub(crate) fn start_twitch(shared: &Shared, twitch_services: &TwitchServices) {
//@bind Shared shared
//@bind TwitchServices twitch_services
//@block twitch_start
}

pub(crate) fn start_panel_restore(
    shared: &Shared,
    steam_client: &Arc<dl_bridges::steam::SteamBotClient>,
) {
//@bind Shared shared
//@block steam_panel
}
//@end
//@items
//@tests
