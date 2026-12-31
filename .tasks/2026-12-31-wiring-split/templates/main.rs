//@head
#[tokio::main]
async fn main() -> anyhow::Result<std::process::ExitCode> {
//@block main_top
    let central_pool = wiring::connect_central_pool().await?;
//@block main_adapter
    wiring::start_dm_suppression(&adapter, &central_pool).await;
    let _audit_log_poller = wiring::start_audit_log_poller(&adapter, &central_pool);
    let (transparency_config, _transparency_log) = brain::start_transparency(&adapter);
//@block main_changelog
    let (supporter_config, supporter_links) = wiring::build_supporter(&operating)?;
//@block main_lane_panel
    let serversync_services = wiring::build_serversync(
        &adapter,
        &central_pool,
        &discord_token,
        &supporter_links,
        voice_lane_panel_enabled,
    )?;
//@block main_dispatcher
    let shared = Shared {
        adapter,
        central_pool,
        dispatcher,
        operating,
        repository_root,
        discord_token,
        our_guild_id,
        owner_id,
        voice_lane_panel_enabled,
    };
    let (reaction_roles, reaction_role_port) = community::build_reaction_roles(&shared);
    let scrim_signup = modules::build_scrim_signup(&shared, reaction_role_port);
//@block main_router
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
//@block main_lobby_fill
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
    let scrim_recording = voice::register_scrim_recording(&shared, &mut router, &voice_state).await?;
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
//@block main_retired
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
    let brain_handler =
        brain::register_command(&shared, &mut router, &brain_answers, &dev_access)?;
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
    let community_services =
        community::register_feedback(&shared, &mut router, &twitch_services);
    let moderator =
        moderation::register_moderator(&shared, &mut router, &moderation_setup, &tag_service);
//@block main_router_arc
    let (command_sync_config, command_sync) = wiring::build_command_sync(&shared, &router);
//@block main_actions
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
//@block main_broker_server
    let changelog_listener = wiring::bind_changelog(&cfg).await?;
//@block main_changelog_server
    let (serversync_token, serversync_listener) = wiring::bind_serversync().await?;
//@block main_serversync_server
    let (mcp_state, mcp_listener) = wiring::bind_mcp(&shared, &tempvoice_services).await?;
//@block main_mcp_server
    let mut scrim_match_driver = modules::start_scrim_matches(
        &shared,
        &tempvoice_services,
        scrim_runtime_gate,
        scrim_lagebild_enabled,
        scrim_lagebild_ai,
    );
//@block main_gateway_if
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
        wiring::run_gateway_clients(
            gateway_clients,
            scrim_recording.recording_main_readiness,
            scrim_recording.recording_worker_readiness,
        )
//@block main_end
}
