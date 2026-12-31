use super::chat_text_generator_with;
use super::Shared;
use dl_core::runtime_config::lookup as operating_value;
use dl_core::runtime_config::TWITCH_TOKEN_NAME;
use std::sync::Arc;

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
    let Shared { central_pool, .. } = shared;
    let steam_client = dl_bridges::steam::SteamBotClient::from_env(operating_value);
    dl_bridges::steam::register_with_db(router, steam_client.clone(), central_pool.clone());
    steam_client
}

pub(crate) fn build_twitch_clients() -> (
    Arc<dl_bridges::twitch::TrackingRegistry>,
    Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
) {
    let twitch_registry = dl_bridges::twitch::TrackingRegistry::new();
    let twitch_client = dl_bridges::twitch::TwitchApiClient::from_env(operating_value);
    (twitch_registry, twitch_client)
}

pub(crate) async fn register_twitch(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    twitch_registry: Arc<dl_bridges::twitch::TrackingRegistry>,
    twitch_client: Option<Arc<dl_bridges::twitch::TwitchApiClient>>,
) -> TwitchServices {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let owner_id = shared.owner_id;
    dl_bridges::twitch::register_spam_learning(router, twitch_client.clone(), adapter.clone());
    dl_bridges::twitch::register_crew_ban(router, twitch_client.clone(), adapter.clone(), owner_id);
    dl_bridges::twitch::register(router, twitch_client.clone(), twitch_registry.clone());
    // Streamer-Partner-Verknüpfung (vereinfacht): /streamer verweist auf die
    // Website und merkt sich die Discord-ID im 1-h-Fenster. Der Korrelations-
    // Watcher (mappt neu auftauchende Streamer auf die Absicht) folgt.
    let streamer_intents = dl_bridges::streamer_intent::StreamerIntents::new(central_pool.clone());
    if let Err(err) = streamer_intents.ensure_schema().await {
        tracing::warn!(%err, "streamer_link_intents-Schema konnte nicht angelegt werden");
    }
    dl_bridges::streamer_intent::register(router, streamer_intents.clone());

    let matcher = match &twitch_client {
        Some(twitch_client) => {
            let matcher_config = dl_bridges::matcher::MatcherConfig::from_env(operating_value);
            let glue = Arc::new(dl_bridges::glue::AdapterGlue {
                adapter: adapter.clone(),
                notify_channel_id: matcher_config.notify_channel_id,
            });
            // AI-Scoring: STREAMER_LINK_AI_PROVIDER waehlt weiter den Anbieter,
            // aber ueber das Compliance-Gate statt ueber eigene Clients.
            let scorer: Arc<dyn dl_bridges::matcher::AiScorer> = match matcher_provider_choice(
                operating_value("STREAMER_LINK_AI_PROVIDER"),
            ) {
                MatcherProviderChoice::Off(raw) => {
                    tracing::info!(
                        provider = %raw,
                        "Streamer-Matcher ohne KI-Scoring: STREAMER_LINK_AI_PROVIDER nennt keinen Anbieter des Gates"
                    );
                    Arc::new(dl_bridges::matcher::NoAi)
                }
                MatcherProviderChoice::Gate(override_provider) => {
                    let generator = chat_text_generator_with(
                        dl_ai::LlmUseCase::StreamerMatcher,
                        false,
                        |key| match (key, override_provider.as_deref()) {
                            ("DL_LLM_PROVIDER_STREAMER_MATCHER", Some(provider)) => {
                                operating_value(key).or_else(|| Some(provider.to_string()))
                            }
                            _ => operating_value(key),
                        },
                    );
                    match generator {
                        Some(generator) => Arc::new(dl_ai::MatcherScorer { generator }),
                        None => Arc::new(dl_bridges::matcher::NoAi),
                    }
                }
            };
            let matcher = dl_bridges::matcher::Matcher::new(
                matcher_config,
                twitch_client.clone(),
                glue.clone(),
                glue,
                scorer,
                Arc::new(dl_bridges::matcher::PgLinkStore::new(central_pool.clone())),
                Arc::new(streamer_intents.clone()),
            );
            matcher.log_loaded_state().await;
            Some(matcher)
        }
        None => {
            tracing::warn!("{TWITCH_TOKEN_NAME} fehlt, Twitch-Live-Bridge und Matcher inaktiv");
            None
        }
    };
    dl_bridges::matcher::register(router, matcher.clone());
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
    let Shared {
        adapter,
        dispatcher,
        ..
    } = shared;
    // Listener: member_remove → Steam-Bot, !steam_*-Admin-Kommandos
    let _member_listener =
        dl_bridges::steam::spawn_member_remove_listener(dispatcher, steam_client.clone());
    let _admin_listener = dl_bridges::steam::spawn_admin_command_listener(
        dispatcher,
        steam_client.clone(),
        adapter.clone(),
    );
    (_member_listener, _admin_listener)
}

pub(crate) fn start_twitch(shared: &Shared, twitch_services: &TwitchServices) {
    let Shared { dispatcher, .. } = shared;
    let TwitchServices {
        twitch_registry,
        twitch_client,
        streamer_intents,
        matcher,
    } = twitch_services;
    // Aktive Twitch-Live-Ankündigungen rehydrieren (Klick-Routing)
    if let Some(twitch_client) = twitch_client {
        dl_bridges::twitch::spawn_restore(twitch_client.clone(), twitch_registry.clone());
    }
    // Streamer-Link-Matcher: 6h-Scan + Admin-Kommandos (brauchen Gateway-Cache)
    if let Some(matcher) = matcher {
        dl_bridges::matcher::spawn_scan_loop(matcher.clone());
        dl_bridges::matcher::spawn_command_listener(dispatcher, matcher.clone());
        // Streamer-Intent-Watcher: korreliert neu auftauchende Streamer mit
        // offenen /streamer-Absichten (1-h-Fenster) und verknüpft sie.
        dl_bridges::streamer_intent::spawn_watcher(
            streamer_intents.clone(),
            matcher.client.clone(),
        );
    }
}

pub(crate) fn start_panel_restore(
    shared: &Shared,
    steam_client: &Arc<dl_bridges::steam::SteamBotClient>,
) {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    dl_bridges::steam::spawn_panel_restore(
        steam_client.clone(),
        central_pool.clone(),
        adapter.clone(),
    );
}

/// Legacy-Anbieterwahl des Streamer-Matchers.
///
/// Gesetzt und bekannt: der Wert wandert als Gate-Schluessel weiter, das
/// Compliance-Gate entscheidet darueber. Gesetzt und unbekannt (frueher der
/// `_ => NoAi`-Zweig, etwa `gemini` oder `off`): kein KI-Scoring. Nicht
/// gesetzt: es gilt der Standard aus `DL_LLM_PROVIDER_STREAMER_MATCHER`.
enum MatcherProviderChoice {
    Gate(Option<String>),
    Off(String),
}

fn matcher_provider_choice(raw: Option<String>) -> MatcherProviderChoice {
    let Some(raw) = raw
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return MatcherProviderChoice::Gate(None);
    };
    match raw.parse::<dl_ai::LlmProviderKind>() {
        Ok(kind) => MatcherProviderChoice::Gate(Some(kind.as_str().to_string())),
        Err(_) => MatcherProviderChoice::Off(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::matcher_provider_choice;
    use super::MatcherProviderChoice;

    #[test]
    fn matcher_anbieterwahl_bleibt_an_streamer_link_ai_provider() {
        assert!(matches!(
            matcher_provider_choice(Some("openai".to_string())),
            MatcherProviderChoice::Gate(Some(provider)) if provider == "openai"
        ));
        assert!(matches!(
            matcher_provider_choice(Some("MiniMax".to_string())),
            MatcherProviderChoice::Gate(Some(provider)) if provider == "minimax"
        ));
        assert!(matches!(
            matcher_provider_choice(None),
            MatcherProviderChoice::Gate(None)
        ));
        assert!(matches!(
            matcher_provider_choice(Some("   ".to_string())),
            MatcherProviderChoice::Gate(None)
        ));
        // gemini kennt das Gate nicht — frueher der `_ => NoAi`-Zweig.
        assert!(matches!(
            matcher_provider_choice(Some("gemini".to_string())),
            MatcherProviderChoice::Off(raw) if raw == "gemini"
        ));
    }
}
