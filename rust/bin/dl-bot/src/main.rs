//! dl-bot — der künftige Discord-Prozess.
//!
//! Phase-2-Stand: Master-Broker (:8770) und Changelog-Empfänger (:8899)
//! sind voll implementiert (REST-Aktionen brauchen kein Gateway, nur den
//! Bot-Token). Das Gateway selbst ist user-gated (DL_BOT_GATEWAY=1) —
//! bis zum koordinierten Cutover hält der Python-Bot die Discord-Session,
//! deshalb sind die Standard-Ports hier erst nach Freigabe zu übernehmen.

mod aiglue;
mod asker_scope;
mod brain_emoji_sync;
mod brain_names;
mod build_publisher;
mod clip_studio;
mod coaching_launch;
mod coaching_seam;
mod dev_access;
mod discord_pages;
mod gateway_watchdog;
mod journeyglue;
mod master;
mod mcp;
mod onboardglue;
mod pugglue;
mod retired_buttons;
mod runtime_assets;
mod scrim_adapter;
mod scrimglue;
mod serversync;
mod supporter;
mod turnierglue;
mod turnierlobby;
mod twitch_invite_sync;
mod twitch_invites;
mod vanity;
mod wiring;

use anyhow::Context;
use dl_core::runtime_config::lookup as operating_value;
use dl_webcore::WebConfig;
use std::sync::Arc;
use wiring::activity;
use wiring::brain;
use wiring::community;
use wiring::env;
use wiring::env_bool_default;
use wiring::moderation;
use wiring::modules;
use wiring::steam;
use wiring::voice;
use wiring::Shared;

#[tokio::main]
async fn main() -> anyhow::Result<std::process::ExitCode> {
    #[cfg(feature = "ccs-preview")]
    if clip_studio::preview::requested() {
        return clip_studio::preview::run()
            .await
            .map(|()| std::process::ExitCode::SUCCESS);
    }
    let cfg = dl_core::Config::from_env().context("Konfiguration laden")?;
    let repository_root = runtime_assets::validated_release_root()?;
    let operating = dl_core::config::process_bot_config()?.snapshot();
    dl_core::token_snapshot::load(dl_core::config::process_bot_config()?.source())
        .map_err(anyhow::Error::msg)?;
    dl_core::observability::init_tracing(
        operating
            .runtime
            .start
            .log_filter
            .as_deref()
            .unwrap_or("info"),
    );
    tracing::info!(
        config_fingerprint = dl_core::config::process_bot_config()?.fingerprint(),
        "Betriebskonfiguration geladen"
    );
    if let Some(command) = coaching_launch::requested(std::env::args().skip(1)) {
        return coaching_launch::run(command, &operating.runtime.community).await;
    }
    if gateway_watchdog::test_mail_requested(std::env::args().skip(1)) {
        return gateway_watchdog::send_test_mail(&operating.gateway_watchdog).await;
    }
    let _pid_lock = master::PidLock::acquire_default().context("Single-Instance-PID-Lock")?;
    let startup_text = master::startup_text_now();

    let _web_cfg = WebConfig::from_env();
    let central_pool = wiring::connect_central_pool().await?;
    // Discord-Adapter (REST sofort, Cache erst mit Gateway)
    let Some(discord_token) = env("DISCORD_TOKEN") else {
        anyhow::bail!("DISCORD_TOKEN fehlt — dl-bot kann ohne Bot-Token nichts ausrichten");
    };
    let our_guild_id = env("OUR_GUILD_ID")
        .or_else(|| env("MAIN_GUILD_ID"))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(onboardglue::MAIN_GUILD_ID);
    let adapter = dl_discord::DiscordAdapter::scoped(
        &discord_token,
        dl_discord::GuildScope::new(our_guild_id, []),
    );
    wiring::start_dm_suppression(&adapter, &central_pool).await;
    let _audit_log_poller = wiring::start_audit_log_poller(&adapter, &central_pool);
    let (transparency_config, _transparency_log) = brain::start_transparency(&adapter);
    let changelog = dl_changelog::ChangelogState::new(adapter.clone(), env("CHANGELOG_API_TOKEN"));
    let owner_id = master::owner_id_from_lookup(operating_value);
    if owner_id.is_none() {
        tracing::warn!("OWNER_ID fehlt — Owner-Commands bleiben gesperrt");
    }
    let (supporter_config, supporter_links) = wiring::build_supporter(&operating)?;
    let voice_lane_panel_enabled = operating
        .runtime
        .community
        .voice_lane_panel_enabled
        .unwrap_or(false);
    let serversync_services = wiring::build_serversync(
        &adapter,
        &central_pool,
        &discord_token,
        &supporter_links,
        voice_lane_panel_enabled,
    )?;
    let gate = dl_discord::GuildGate::new(
        central_pool.clone(),
        adapter.guild_scope().home(),
        adapter.application_id(),
    );
    let dispatcher = Arc::new(dl_discord::Dispatcher::gated(gate.clone()));
    let shared = Shared {
        adapter,
        central_pool,
        dispatcher,
        gate,
        operating,
        repository_root,
        discord_token,
        our_guild_id,
        owner_id,
        voice_lane_panel_enabled,
    };
    let (reaction_roles, reaction_role_port) = community::build_reaction_roles(&shared);
    let scrim_signup = modules::build_scrim_signup(&shared, reaction_role_port);
    // Interaction-Routing: Steam-Bridge + Twitch-Live-Bridge
    let mut router = dl_discord::InteractionRouter::gated(shared.gate.clone());
    dl_discord::dm_gate::register(&mut router, shared.central_pool.clone());
    let turnier_proposals = modules::register_tournaments(&shared, &mut router);
    let steam_client = steam::register_steam(&shared, &mut router);
    let concierge_twitch_link = wiring::register_home_commands(
        &shared,
        &mut router,
        &changelog,
        &serversync_services,
        &supporter_config,
        supporter_links,
        &cfg,
    );
    let scrim_runtime_gate = modules::register_scrims(&shared, &mut router, scrim_signup);
    let (twitch_registry, twitch_client) = steam::build_twitch_clients();
    moderation::register_scam_revoke(&shared, &mut router, &twitch_client);
    let twitch_services =
        steam::register_twitch(&shared, &mut router, twitch_registry, twitch_client).await;
    let router_lobby_fill_enabled = env_bool_default("DL_ROUTER_LOBBY_FILL_ENABLED", false);
    let (concierge_config, concierge_memory_store) =
        modules::build_concierge_config(&shared, router_lobby_fill_enabled);
    brain::log_ai_inventory(&transparency_config, &concierge_config);
    let voice_nudge = voice::register_nudge(
        &shared,
        &mut router,
        &concierge_memory_store,
        &concierge_config,
    );
    let voice_state = voice::build_voice_state(&shared, &twitch_services);
    let scrim_recording =
        voice::register_scrim_recording(&shared, &mut router, &voice_state).await?;
    let (tempvoice_services, lfg_channels) = voice::register_tempvoice(
        &shared,
        &mut router,
        &voice_state,
        router_lobby_fill_enabled,
    );
    let activity = activity::build_analyzer(&shared);
    let lane_routing = voice::register_lane_router(
        &shared,
        &mut router,
        &tempvoice_services,
        &activity,
        router_lobby_fill_enabled,
    );
    retired_buttons::register(&mut router, shared.central_pool.clone());
    let lfg_panel_interface = voice::register_lfg_panel(
        &shared,
        &mut router,
        &lane_routing,
        &tempvoice_services,
        lfg_channels,
        &serversync_services,
    )
    .await;
    let voice_feedback = voice::register_voice_feedback(
        &shared,
        &mut router,
        &concierge_memory_store,
        &concierge_config,
    );
    let (_outbox_dispatcher, _survey_pulse) =
        activity::start_survey_pulse(&shared, &mut router, &concierge_config)?;
    let tag_service = community::register_tags(&shared, &mut router);
    let moderation_setup = moderation::prepare(&shared).await;
    let brain_answers = brain::build_answers(&shared);
    let dev_access = wiring::register_dev_access(&shared, &mut router, &brain_answers);
    let brain_handler = brain::register_command(&shared, &mut router, &brain_answers, &dev_access)?;
    let coaching = modules::register_coaching(&shared, &mut router).await?;
    community::register_team_applications(&shared, &mut router).await;
    let faq = community::register_faq(&shared, &mut router, &brain_answers);
    let concierge = modules::register_concierge(
        &shared,
        &mut router,
        &brain_answers,
        &concierge_config,
        concierge_twitch_link,
    );
    let brain_responders =
        brain::install_reply_owners(&shared, &brain_answers, &faq, &concierge, &brain_handler)?;
    modules::prepare_concierge(&shared, &concierge).await?;
    let scout_receipt_keys =
        community::register_privacy(&shared, &mut router, &concierge, &twitch_services);
    let community_services = community::register_feedback(&shared, &mut router, &twitch_services);
    let moderator =
        moderation::register_moderator(&shared, &mut router, &moderation_setup, &tag_service);
    let router = Arc::new(router);
    let (command_sync_config, command_sync) = wiring::build_command_sync(&shared, &router);
    let (master_action_tx, mut master_action_rx) =
        tokio::sync::mpsc::unbounded_channel::<master::MasterAction>();
    let (_member_listener, _admin_listener) = steam::start_listeners(&shared, &steam_client);
    let (scrim_lagebild_enabled, scrim_lagebild_ai) = modules::build_scrim_lagebild();
    let (broker_binding, broker_app) =
        wiring::bind_broker(&shared, &cfg, turnier_proposals).await?;
    let wiring::BrokerBinding {
        broker_token,
        twitch_invites,
        coaching_wake,
        broker_addr,
        broker_listener,
        lagebild_token,
    } = broker_binding;
    let broker_app = modules::mount_lagebild_routes(
        &shared,
        broker_app,
        scrim_lagebild_enabled,
        &scrim_lagebild_ai,
        lagebild_token,
    );
    let broker_app =
        wiring::start_clip_studio(&shared, broker_app, &broker_addr, &broker_token).await;
    let broker_server = axum::serve(
        broker_listener,
        broker_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    );
    let changelog_listener = wiring::bind_changelog(&cfg).await?;
    let changelog_server = axum::serve(
        changelog_listener,
        dl_changelog::router(changelog)
            .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    );
    let (serversync_token, serversync_listener) = wiring::bind_serversync().await?;
    let serversync_server = axum::serve(
        serversync_listener,
        serversync::router(
            serversync_services.serversync_service.clone(),
            serversync_token,
        )
        .into_make_service_with_connect_info::<std::net::SocketAddr>(),
    );
    let (mcp_state, mcp_listener) = wiring::bind_mcp(&shared, &tempvoice_services).await?;
    let mcp_server = axum::serve(mcp_listener, mcp::router(mcp_state));
    let mut scrim_match_driver = modules::start_scrim_matches(
        &shared,
        &tempvoice_services,
        scrim_runtime_gate,
        scrim_lagebild_enabled,
        scrim_lagebild_ai,
    );
    // Gateway: user-gated — Python hält die Session bis zum Cutover
    let gateway_enabled = operating_value("DL_BOT_GATEWAY").as_deref() == Some("1");
    let mut gateway_task = if gateway_enabled {
        let gateway_setup = wiring::prepare_gateway(&shared, &master_action_tx)?;
        steam::start_twitch(&shared, &twitch_services);
        wiring::start_home_control(
            &shared,
            &serversync_services,
            &supporter_config,
            &command_sync,
            &router,
            &startup_text,
            &master_action_tx,
        );
        brain::start_command(&shared, &brain_handler);
        voice::start_voice(
            &shared,
            &voice_state,
            &scrim_recording,
            &tempvoice_services,
            &voice_feedback,
            &twitch_invites,
        )
        .await;
        community::start_tags(&tag_service, &tempvoice_services).await;
        voice::start_ranks_and_dms(
            &shared,
            &voice_state,
            &tempvoice_services,
            &voice_nudge,
            &voice_feedback,
        );
        activity::start_player_search(&shared);
        community::start_website_invites(&shared);
        modules::start_coaching_sync(&shared, &coaching, &coaching_wake);
        moderation::start(&shared, &moderator).await;
        activity::start_analyzer(&activity);
        wiring::start_twitch_invites(&shared, &twitch_invites)?;
        activity::start_member_tracking(&shared);
        community::start_retentions(&shared);
        activity::start_journey_events(&shared);
        modules::start_concierge(&shared, &concierge, &brain_answers);
        activity::start_statistics(&shared, &tag_service).await;
        modules::start_build_publisher(&shared);
        community::start_community(
            &shared,
            &community_services,
            &twitch_services,
            &scout_receipt_keys,
            &faq,
            &brain_answers,
        );
        brain::start_passive_help(&shared, &brain_responders);
        community::start_invite_lounge(&shared, &steam_client, &brain_answers);
        brain::start_voice_change_hint(&shared, &brain_responders);
        modules::start_coaching_requests(&shared, &coaching);
        community::start_feedback_hub(&shared, &community_services);
        activity::start_lfg_responder(&shared, tempvoice_services.lfg_cutover_active);
        voice::start_lanes(
            &shared,
            &voice_state,
            &tempvoice_services,
            &lane_routing,
            &lfg_panel_interface,
        )
        .await;
        wiring::sync_commands(&command_sync_config, &command_sync).await;
        let gateway_clients = wiring::build_gateway_clients(
            &shared,
            &router,
            &reaction_roles,
            &scrim_recording,
            &gateway_setup,
        )
        .await?;
        wiring::start_vanity(&shared);
        voice::start_panel_refresh(&shared, &tempvoice_services, &lane_routing);
        steam::start_panel_restore(&shared, &steam_client);
        community::start_reaction_backfill(&reaction_roles);
        dl_discord::log_scope_registrations(&shared.dispatcher, &router);
        wiring::run_gateway_clients(
            gateway_clients,
            scrim_recording.recording_main_readiness,
            scrim_recording.recording_worker_readiness,
        )
    } else {
        tracing::info!("Gateway inaktiv (DL_BOT_GATEWAY != 1) — nur REST/Broker/Changelog");
        None
    };

    tracing::info!("dl-bot läuft — beenden mit Ctrl+C");
    let mut restart_requested = false;
    let mut terminate_signal =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .context("SIGTERM-Handler fuer kontrollierten Shutdown registrieren")?;
    let run_result: anyhow::Result<()> = tokio::select! {
        result = broker_server => result.context("Broker-Server"),
        result = changelog_server => result.context("Changelog-Server"),
        result = serversync_server => result.context("Server-Sync-Server"),
        result = mcp_server => result.context("MCP-Connector-Server"),
        result = async {
            match gateway_task.as_mut() {
                Some(task) => task.await,
                None => std::future::pending::<
                    Result<serenity::Result<()>, tokio::task::JoinError>,
                >().await,
            }
        } => {
            match result.context("Gateway-Task").and_then(|result| result.context("Gateway-Clients")) {
                Ok(()) => Err(anyhow::anyhow!("Gateway-Clients unerwartet beendet")),
                Err(err) => Err(err),
            }
        },
        result = &mut scrim_match_driver => {
            match result.context("Scrim-Match-Treiber") {
                Ok(()) => Err(anyhow::anyhow!("Scrim-Match-Treiber beendet")),
                Err(err) => Err(err),
            }
        },
        action = master_action_rx.recv() => {
            match action {
                Some(master::MasterAction::Restart) => {
                    restart_requested = true;
                    tracing::info!("Restart angefordert — Prozess beendet sich fuer systemd");
                }
                None => {
                    tracing::debug!("Master-Control-Kanal geschlossen");
                }
            }
            Ok(())
        },
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("dl-bot beendet");
            Ok(())
        },
        _ = terminate_signal.recv() => {
            tracing::info!("dl-bot per SIGTERM beendet");
            Ok(())
        },
    };
    scrim_recording.scrim_recorder.shutdown().await;
    scrim_match_driver.abort();
    if let Some(task) = gateway_task {
        task.abort();
    }
    run_result?;
    if restart_requested {
        // Kein process::exit: normaler Return laesst PidLock::drop laufen,
        // der Non-Zero-Code triggert systemd Restart=on-failure.
        return Ok(master::restart_exit_code());
    }
    Ok(std::process::ExitCode::SUCCESS)
}
