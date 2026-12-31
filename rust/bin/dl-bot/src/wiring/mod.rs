pub(crate) mod activity;
pub(crate) mod brain;
pub(crate) mod community;
pub(crate) mod moderation;
pub(crate) mod modules;
pub(crate) mod steam;
pub(crate) mod voice;

use crate::clip_studio;
use crate::dev_access;
use crate::gateway_watchdog;
use crate::master;
use crate::mcp;
use crate::serversync;
use crate::supporter;
use crate::turnierglue;
use crate::twitch_invite_sync;
use crate::twitch_invites;
use crate::vanity;
use anyhow::Context;
use brain::BrainAnswers;
use community::ReactionRoleGatewayGlue;
use dl_core::bot_config::BotConfig;
use dl_core::runtime_config::lookup as operating_value;
use dl_core::runtime_config::token_by_names;
use dl_core::runtime_config::BROKER_TOKEN_NAMES;
use dl_core::runtime_config::TWITCH_TOKEN_NAME;
use dl_discord::DiscordAdapter;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::PermissionOverwriteType;
use serenity::all::Permissions;
use serenity::all::RoleId;
use serenity::all::UserId;
use serenity::http::HttpError;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use voice::ScrimRecording;
use voice::TempVoiceServices;

pub(crate) struct Shared {
    pub(crate) adapter: Arc<DiscordAdapter>,
    pub(crate) central_pool: sqlx::PgPool,
    pub(crate) dispatcher: Arc<dl_discord::Dispatcher>,
    pub(crate) operating: Arc<BotConfig>,
    pub(crate) repository_root: std::path::PathBuf,
    pub(crate) discord_token: String,
    pub(crate) our_guild_id: u64,
    pub(crate) owner_id: Option<u64>,
    pub(crate) voice_lane_panel_enabled: bool,
}

pub(crate) struct ServerSyncServices {
    pub(crate) serversync_concrete: Arc<serversync::ServerSyncService>,
    pub(crate) serversync_service: serversync::SharedServerSync,
}

pub(crate) struct BrokerBinding {
    pub(crate) broker_token: String,
    pub(crate) twitch_invites: Arc<twitch_invites::TwitchInvites>,
    pub(crate) coaching_wake: Arc<tokio::sync::Notify>,
    pub(crate) broker_addr: String,
    pub(crate) broker_listener: tokio::net::TcpListener,
    pub(crate) lagebild_token: String,
}

pub(crate) struct GatewaySetup {
    main_gateway_link: Arc<gateway_watchdog::GatewayLink>,
    worker_gateway_link: Arc<gateway_watchdog::GatewayLink>,
    voice_worker_token: String,
    presence_intent_enabled: bool,
}

pub(crate) struct GatewayClients {
    client: serenity::Client,
    voice_worker_client: serenity::Client,
}

pub(crate) async fn connect_central_pool() -> anyhow::Result<sqlx::PgPool> {
    let central_dsn = dl_core::token_snapshot::value("DEADLOCK_CENTRAL_DSN")
        .context("Zentraler DB-Zugang fehlt im privaten Infisical-Snapshot.")?;
    let central_pool =
        dl_central_db::connect_pool_profile(central_dsn, &dl_central_db::PoolProfile::BOT)
            .await
            .map_err(|_| anyhow::anyhow!("Zentrale Datenbankverbindung fehlgeschlagen."))?;
    dl_ai::usage::initialize(central_pool.clone(), "dl-bot").map_err(anyhow::Error::msg)?;
    tracing::info!("Zentrale DB verbunden");
    Ok(central_pool)
}

pub(crate) async fn start_dm_suppression(
    adapter: &Arc<DiscordAdapter>,
    central_pool: &sqlx::PgPool,
) {
    match dl_core::token_snapshot::value("CCS_DM_SUPPRESSION_KEYS") {
        Some(value) => {
            if let Err(error) =
                dl_central_db::dm_optout::start_suppression_authority(central_pool, value).await
            {
                tracing::error!(%error, "DM suppression authority not registered; proactive DMs denied until registration succeeds");
            }
        }
        None => tracing::error!("CCS_DM_SUPPRESSION_KEYS missing; proactive DMs denied"),
    }
    let privacy_backfill_pool = central_pool.clone();
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(60));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if dl_central_db::dm_optout::register_suppression_policy(&privacy_backfill_pool)
                .await
                .is_err()
            {
                tracing::warn!("DM suppression policy registration pending");
            }
            if dl_central_db::dm_optout::backfill_batch(&privacy_backfill_pool, 100)
                .await
                .is_err()
            {
                tracing::warn!("DM suppression backfill pending");
            }
        }
    });
    adapter.link_dm_gate(central_pool.clone());
    // Application-ID auf dem REST-Http-Client setzen — sonst scheitern
    // Interaction-Followups nach einem Defer (POST /webhooks/{app_id}/{token})
    // mit „Application id was expected but missing", und der User sieht nichts.
    if let Err(err) = adapter.init_application_id().await {
        tracing::error!(%err, "Application-ID nicht setzbar — Interaction-Followups schlagen fehl");
    }
}

pub(crate) fn start_audit_log_poller(
    adapter: &Arc<DiscordAdapter>,
    central_pool: &sqlx::PgPool,
) -> tokio::task::JoinHandle<()> {
    dl_discord::audit_log::spawn(
        central_pool.clone(),
        adapter.clone(),
        dl_server_as_code::DEFAULT_GUILD_ID,
    )
}

pub(crate) fn build_supporter(
    operating: &BotConfig,
) -> anyhow::Result<(
    supporter::SupporterConfig,
    Arc<supporter::links::HttpSupporterLinks>,
)> {
    let supporter_config = supporter::SupporterConfig::new(
        &operating.runtime.community,
        &operating.services.steam_api_url,
        operating_value,
    );
    supporter_config.log_effective();
    let supporter_links = supporter::links::HttpSupporterLinks::new(&supporter_config)
        .context("HTTP-Client für die Unterstützer-Knöpfe")?;
    Ok((supporter_config, supporter_links))
}

pub(crate) fn build_serversync(
    adapter: &Arc<DiscordAdapter>,
    central_pool: &sqlx::PgPool,
    discord_token: &str,
    supporter_links: &Arc<supporter::links::HttpSupporterLinks>,
    voice_lane_panel_enabled: bool,
) -> anyhow::Result<ServerSyncServices> {
    let serversync_concrete = serversync::ServerSyncService::new(
        central_pool.clone(),
        adapter.clone(),
        discord_token.to_owned(),
        serversync::GUILD_ID,
        supporter_links.clone(),
        voice_lane_panel_enabled,
    )
    .context("HTTP-Client für Discord-Aufrufe der Serversync")?;
    let serversync_service: serversync::SharedServerSync = serversync_concrete.clone();
    Ok(ServerSyncServices {
        serversync_concrete,
        serversync_service,
    })
}

pub(crate) fn register_home_commands(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    changelog: &dl_changelog::SharedChangelog,
    serversync_services: &ServerSyncServices,
    supporter_config: &supporter::SupporterConfig,
    supporter_links: Arc<supporter::links::HttpSupporterLinks>,
    cfg: &dl_core::Config,
) -> impl dl_community::concierge_community::TwitchLinkSource + 'static {
    let owner_id = shared.owner_id;
    let ServerSyncServices {
        serversync_concrete,
        serversync_service,
    } = serversync_services;
    router.on_command_with_defer(
        "changelog post",
        changelog_command_spec(),
        dl_discord::ImmediateDefer::Ephemeral,
        Arc::new(ChangelogPostCommand {
            state: changelog.clone(),
        }),
    );
    serversync::register_commands(router, serversync_service.clone(), owner_id);
    serversync::register_regelwerk_components(router);
    serversync::register_faq_components(router);
    serversync::register_welcome_components(router, serversync_concrete.clone());
    supporter::register(router, supporter_links, supporter_config);
    serversync::register_twitch_link_components(
        router,
        format!("http://127.0.0.1:{}", cfg.ports.dashboard),
        broker_token_chain(),
    )
}

pub(crate) fn register_dev_access(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &brain::BrainAnswers,
) -> Option<Arc<dev_access::DevAccess>> {
    let Shared {
        adapter,
        central_pool,
        operating,
        repository_root,
        ..
    } = shared;
    let BrainAnswers {
        brain_privacy_gate, ..
    } = brain_answers;
    let brain_privacy_budget = brain_answers.brain_privacy_budget;
    let dev_access = build_dev_access(
        repository_root,
        adapter.clone(),
        central_pool.clone(),
        operating.gateway_watchdog.clone(),
        dev_access::PrivacyCheck {
            gate: brain_privacy_gate.clone(),
            budget: brain_privacy_budget,
        },
    );
    dev_access::register(router, dev_access.clone());
    dev_access
}

pub(crate) fn build_command_sync(
    shared: &Shared,
    router: &Arc<dl_discord::InteractionRouter>,
) -> (
    master::CommandSyncStartupConfig,
    Arc<master::DiscordCommandSync>,
) {
    let Shared { adapter, .. } = shared;
    let command_sync_config = master::CommandSyncStartupConfig::from_lookup(operating_value);
    let command_sync = Arc::new(master::DiscordCommandSync::new(
        adapter.clone(),
        router.clone(),
        command_sync_config.guild_id,
    ));
    (command_sync_config, command_sync)
}

pub(crate) async fn bind_broker(
    shared: &Shared,
    cfg: &dl_core::Config,
    turnier_proposals: Arc<turnierglue::TurnierProposalService>,
) -> anyhow::Result<(BrokerBinding, axum::Router)> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let broker_token = broker_token_chain()
        .with_context(|| format!("Broker-Token fehlt ({})", BROKER_TOKEN_NAMES.join("/")))?;
    let twitch_invites = twitch_invites::TwitchInvites::new(
        central_pool.clone(),
        adapter.clone(),
        &dl_core::config::process_bot_config()?.snapshot(),
    );
    twitch_invites.reset_voice_clock().await?;
    let broker = dl_broker::BrokerState::new_with_channel_info(
        adapter.clone(),
        Arc::new(BrokerChannelInfoGlue {
            adapter: adapter.clone(),
        }),
        broker_token.clone(),
        operating_value,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    let coaching_wake = broker.coaching_wake.clone();
    let broker_host =
        operating_value("MASTER_BROKER_HOST").unwrap_or_else(|| "127.0.0.1".to_string());
    let broker_addr = format!("{broker_host}:{}", cfg.ports.master_broker);
    let broker_listener = tokio::net::TcpListener::bind(&broker_addr)
        .await
        .with_context(|| format!("Broker-Port binden: {broker_addr}"))?;
    tracing::info!(addr = %broker_addr, "Master-Broker gebunden");
    let lagebild_token = env("TURNIER_INTERNAL_API_TOKEN").unwrap_or_default();
    warn_if_lagebild_token_empty(&lagebild_token);
    let broker_app = dl_broker::router(broker.clone())
        .merge(dl_broker::twitch_invites::router(
            broker.clone(),
            twitch_invites.clone(),
        ))
        .merge(dl_broker::twitch_links_router(Arc::new(
            CentralTwitchLinks {
                pool: central_pool.clone(),
            },
        )))
        .merge(turnierglue::publisher_router(
            turnier_proposals,
            broker_token.clone(),
        ));
    Ok((
        BrokerBinding {
            broker_token,
            twitch_invites,
            coaching_wake,
            broker_addr,
            broker_listener,
            lagebild_token,
        },
        broker_app,
    ))
}

pub(crate) async fn start_clip_studio(
    shared: &Shared,
    mut broker_app: axum::Router,
    broker_addr: &str,
    broker_token: &str,
) -> axum::Router {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        operating,
        ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    match clip_studio::start(
        clip_studio::Deps {
            pool: central_pool.clone(),
            adapter: adapter.clone(),
            options: operating.runtime.clip_studio.clone(),
            default_guild: our_guild_id,
            broker_base: format!("http://{broker_addr}"),
            internal_token: broker_token.to_owned(),
        },
        dispatcher,
    )
    .await
    {
        Ok(Some(router)) => broker_app = broker_app.merge(router),
        Ok(None) => {}
        Err(error) => tracing::error!(error = %format!("{error:#}"), "Clip Studio nicht gestartet"),
    }
    broker_app
}

pub(crate) async fn bind_changelog(
    cfg: &dl_core::Config,
) -> anyhow::Result<tokio::net::TcpListener> {
    // Changelog-Empfänger :8899
    let changelog_addr = format!("127.0.0.1:{}", cfg.ports.changelog_api);
    let changelog_listener = tokio::net::TcpListener::bind(&changelog_addr)
        .await
        .with_context(|| format!("Changelog-Port binden: {changelog_addr}"))?;
    tracing::info!(addr = %changelog_addr, "Changelog-Empfänger gebunden");
    Ok(changelog_listener)
}

pub(crate) async fn bind_serversync() -> anyhow::Result<(Option<String>, tokio::net::TcpListener)> {
    // Server-Sync-Orchestrator :8901 — loopback-only plus X-Internal-Token.
    let serversync_token = env("SERVERSYNC_INTERNAL_TOKEN").or_else(broker_token_chain);
    if serversync_token.is_none() {
        tracing::warn!(
            "Kein interner Token (SERVERSYNC_INTERNAL_TOKEN/{}), Server-Sync-HTTP-Routen liefern 403",
            BROKER_TOKEN_NAMES.join("/")
        );
    }
    let serversync_addr = format!("127.0.0.1:{}", serversync::PORT);
    let serversync_listener = tokio::net::TcpListener::bind(&serversync_addr)
        .await
        .with_context(|| format!("Server-Sync-Port binden: {serversync_addr}"))?;
    tracing::info!(addr = %serversync_addr, "Server-Sync-API gebunden");
    Ok((serversync_token, serversync_listener))
}

pub(crate) async fn bind_mcp(
    shared: &Shared,
    tempvoice_services: &voice::TempVoiceServices,
) -> anyhow::Result<(Arc<mcp::McpState>, tokio::net::TcpListener)> {
    let Shared {
        adapter,
        central_pool,
        operating,
        discord_token,
        ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    let voice_lane_panel_enabled = shared.voice_lane_panel_enabled;
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    // MCP-Connector :8890 — TOML-Betriebswerte, bestehender Infisical-Token,
    // feste Loopback-Bindung. Ohne internen Token startet kein offener Endpunkt.
    let mcp_token = dl_core::runtime_config::secret_value(TWITCH_TOKEN_NAME);
    let mcp_state = Arc::new(
        mcp::McpState::from_config(discord_token.clone(), mcp_token, &operating.runtime.start)
            .context("MCP-Connector-State")?
            .with_public_source(adapter.clone(), central_pool.clone(), our_guild_id)
            .with_public_access(
                dl_core::runtime_config::secret_value("DISCORD_PUBLIC_FACTS_TOKEN"),
                tempvoice.clone(),
                voice_lane_panel_enabled,
            )?,
    );
    let mcp_addr = mcp::McpState::bind_addr(&operating.runtime.start);
    let mcp_listener = tokio::net::TcpListener::bind(&mcp_addr)
        .await
        .with_context(|| format!("MCP-Connector-Port binden: {mcp_addr}"))?;
    tracing::info!(addr = %mcp_addr, "MCP-Connector gebunden");
    Ok((mcp_state, mcp_listener))
}

pub(crate) fn prepare_gateway(
    shared: &Shared,
    master_action_tx: &tokio::sync::mpsc::UnboundedSender<master::MasterAction>,
) -> anyhow::Result<GatewaySetup> {
    let Shared {
        central_pool,
        operating,
        discord_token,
        ..
    } = shared;
    let main_gateway_link = gateway_watchdog::GatewayLink::new("main");
    let worker_gateway_link = gateway_watchdog::GatewayLink::new("voice_worker");
    gateway_watchdog::spawn(
        operating.gateway_watchdog.clone(),
        central_pool.clone(),
        [main_gateway_link.clone(), worker_gateway_link.clone()],
        master_action_tx.clone(),
    );
    let voice_worker_token = env("DISCORD_TOKEN_RANKED");
    let voice_worker_token =
        validate_voice_worker_token(discord_token, voice_worker_token.as_deref())
            .map(str::to_owned)
            .map_err(anyhow::Error::msg)?;
    let presence_intent_enabled = operating.runtime.start.presence_intent.unwrap_or(false);
    if presence_intent_enabled {
        tracing::info!("GUILD_PRESENCES-Intent aktiviert via DL_ENABLE_PRESENCE_INTENT");
    }
    Ok(GatewaySetup {
        main_gateway_link,
        worker_gateway_link,
        voice_worker_token,
        presence_intent_enabled,
    })
}

pub(crate) fn start_home_control(
    shared: &Shared,
    serversync_services: &ServerSyncServices,
    supporter_config: &supporter::SupporterConfig,
    command_sync: &Arc<master::DiscordCommandSync>,
    router: &Arc<dl_discord::InteractionRouter>,
    startup_text: &str,
    master_action_tx: &tokio::sync::mpsc::UnboundedSender<master::MasterAction>,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let owner_id = shared.owner_id;
    let ServerSyncServices {
        serversync_concrete,
        ..
    } = serversync_services;
    supporter::SupporterSync::new(
        central_pool.clone(),
        adapter.http.clone(),
        serversync::GUILD_ID,
        serversync_concrete.clone(),
        supporter_config.clone(),
    )
    .spawn();
    master::spawn_control(
        dispatcher,
        adapter.clone(),
        command_sync.clone(),
        Arc::new(master::DiscordStatusPort::new(
            adapter.clone(),
            router.clone(),
            startup_text.to_owned(),
        )),
        owner_id,
        master_action_tx.clone(),
    );
}

pub(crate) fn start_twitch_invites(
    shared: &Shared,
    twitch_invites: &Arc<twitch_invites::TwitchInvites>,
) -> anyhow::Result<()> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let _qualified_invites = twitch_invites.clone().spawn();
    let _twitch_invite_sync = twitch_invite_sync::spawn(
        central_pool.clone(),
        adapter.clone(),
        &dl_core::config::process_bot_config()?.snapshot(),
    );
    Ok(())
}

pub(crate) async fn sync_commands(
    command_sync_config: &master::CommandSyncStartupConfig,
    command_sync: &Arc<master::DiscordCommandSync>,
) {
    // Slash-Commands syncen: Python-Default ist on + guild-scope.
    if command_sync_config.enabled {
        let summary = command_sync.sync_scope(command_sync_config.scope).await;
        match summary.status.as_str() {
            "synced" => tracing::info!(
                scope = summary.scope.as_str(),
                global = summary.global_count,
                guilds = summary.guild_counts.len(),
                "Slash-Commands synchronisiert"
            ),
            "partial" => tracing::warn!(
                scope = summary.scope.as_str(),
                global = summary.global_count,
                guilds = summary.guild_counts.len(),
                errors = summary.errors.len(),
                "Slash-Command-Sync teilweise fehlgeschlagen"
            ),
            _ => tracing::error!(
                scope = summary.scope.as_str(),
                errors = summary.errors.len(),
                "Slash-Command-Sync fehlgeschlagen"
            ),
        }
    } else {
        tracing::info!(
                scope = command_sync_config.scope.as_str(),
                "Startup app-command sync disabled via DL_BOT_COMMAND_SYNC; registering missing commands only."
            );
        let missing_sync = command_sync.clone();
        let scope = command_sync_config.scope;
        tokio::spawn(async move { missing_sync.register_missing(scope).await });
    }
}

pub(crate) async fn build_gateway_clients(
    shared: &Shared,
    router: &Arc<dl_discord::InteractionRouter>,
    reaction_roles: &Arc<dl_community::reaction_roles::ReactionRoleService>,
    scrim_recording: &voice::ScrimRecording,
    gateway_setup: &GatewaySetup,
) -> anyhow::Result<GatewayClients> {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        discord_token,
        ..
    } = shared;
    let ScrimRecording {
        recording_main_manager,
        recording_worker_manager,
        recording_main_readiness,
        recording_worker_readiness,
        ..
    } = scrim_recording;
    let GatewaySetup {
        main_gateway_link,
        worker_gateway_link,
        voice_worker_token,
        ..
    } = gateway_setup;
    let presence_intent_enabled = gateway_setup.presence_intent_enabled;
    dl_discord::guild_gate::GuildGate::new(
        central_pool.clone(),
        adapter.guild_scope().home(),
        adapter.application_id(),
    )
    .start(dl_guild_settings::cache::SettingsCache::new(
        central_pool.clone(),
    ))
    .await;
    let client = dl_discord::gateway::build_client(
        discord_token,
        adapter.clone(),
        dispatcher.clone(),
        router.clone(),
        dl_discord::gateway::GatewayClientOptions {
            reaction_roles: Some(Arc::new(ReactionRoleGatewayGlue {
                service: reaction_roles.clone(),
            })),
            pool: central_pool.clone(),
            presence_status: operating_value("DL_BOT_PRESENCE_STATUS")
                .unwrap_or_else(|| dl_discord::gateway::DEFAULT_PRESENCE_STATUS.to_string()),
            enable_presence_intent: presence_intent_enabled,
            recording_readiness: recording_main_readiness.clone(),
            recording_guild_id: dl_server_as_code::DEFAULT_GUILD_ID,
        },
        recording_main_manager.clone(),
    )
    .await
    .context("Gateway-Client bauen")?;
    main_gateway_link.connect(client.shard_manager.clone());
    // KRITISCH: serenity legt beim Build einen EIGENEN Cache an. Ohne diese
    // Kopplung läse die gesamte Glue aus einem leeren Adapter-Cache (alle
    // Voice-/Channel-/Member-Lookups None → TempVoice baut keine Lanes usw.).
    adapter.link_cache(client.cache.clone());
    let voice_worker_client = dl_discord::gateway::build_voice_worker_client(
        voice_worker_token,
        recording_worker_manager.clone(),
        recording_worker_readiness.clone(),
        dl_server_as_code::DEFAULT_GUILD_ID,
    )
    .await
    .context("Scrim-Record-Voice-Worker bauen")?;
    worker_gateway_link.connect(voice_worker_client.shard_manager.clone());
    Ok(GatewayClients {
        client,
        voice_worker_client,
    })
}

pub(crate) fn start_vanity(shared: &Shared) {
    let Shared {
        central_pool,
        dispatcher,
        discord_token,
        ..
    } = shared;
    let _vanity_snapshots =
        vanity::spawn_vanity_snapshots(central_pool.clone(), discord_token.clone(), dispatcher);
    let _member_directory_sweep = vanity::spawn_member_directory_sweep(
        central_pool.clone(),
        discord_token.clone(),
        dispatcher,
    );
}

pub(crate) fn run_gateway_clients(
    gateway_clients: GatewayClients,
    recording_main_readiness: Arc<AtomicBool>,
    recording_worker_readiness: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<serenity::Result<()>>> {
    let GatewayClients {
        mut client,
        mut voice_worker_client,
    } = gateway_clients;
    tracing::warn!("Gateway AKTIV — sicherstellen, dass der Python-Bot die Events abgegeben hat");
    Some(tokio::spawn(async move {
        let _main_readiness_reset = ReadinessReset(recording_main_readiness);
        let _worker_readiness_reset = ReadinessReset(recording_worker_readiness);
        tokio::select! {
            result = client.start() => result,
            result = voice_worker_client.start() => result,
        }
    }))
}

pub(crate) fn env(name: &str) -> Option<String> {
    token_by_names(operating_value, &[name])
}

fn broker_token_chain() -> Option<String> {
    token_by_names(operating_value, &BROKER_TOKEN_NAMES)
}

fn warn_if_lagebild_token_empty(token: &str) {
    if token.is_empty() {
        tracing::warn!(
            "TURNIER_INTERNAL_API_TOKEN is empty; Lagebild endpoint will reject every request with 401"
        );
    }
}

pub(crate) fn env_bool_default(name: &str, default: bool) -> bool {
    env(name)
        .map(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(default)
}

fn validate_voice_worker_token<'a>(
    main_token: &str,
    worker_token: Option<&'a str>,
) -> Result<&'a str, &'static str> {
    let worker_token = worker_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or("DISCORD_TOKEN_RANKED fehlt oder ist leer")?;
    if worker_token == main_token {
        return Err("DISCORD_TOKEN_RANKED darf nicht der Main-Bot-Token sein");
    }
    Ok(worker_token)
}

struct ReadinessReset(Arc<AtomicBool>);

impl Drop for ReadinessReset {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn env_u64_default(name: &str, default: u64) -> u64 {
    env(name)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
}

fn env_i64_default(name: &str, default: i64) -> i64 {
    env(name)
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(default)
}

fn env_f64_default(name: &str, default: f64) -> f64 {
    env(name)
        .and_then(|value| value.parse::<f64>().ok())
        .map(|value| value.clamp(0.0, 1.0))
        .unwrap_or(default)
}

fn build_dev_access(
    release_root: &std::path::Path,
    adapter: Arc<dl_discord::DiscordAdapter>,
    pool: sqlx::PgPool,
    mail_config: dl_core::bot_config::GatewayWatchdogConfig,
    privacy: dev_access::PrivacyCheck,
) -> Option<Arc<dev_access::DevAccess>> {
    let config = match dev_access::DevAccessConfig::load(release_root) {
        Ok(config) => Arc::new(config),
        Err(error) => {
            tracing::warn!(%error, "Dev-Zugang deaktiviert: Konfiguration fehlt oder ist ungültig");
            return None;
        }
    };
    let timeout = config.http_timeout();
    let github = dl_core::runtime_config::secret_value(
        dl_core::runtime_config::DEV_ACCESS_GITHUB_TOKEN_NAME,
    )
    .and_then(|token| {
        dev_access::GithubHttp::new(
            dev_access::GITHUB_API_BASE,
            &config.github.owner,
            &config.github.permission,
            token,
            timeout,
        )
        .map_err(|error| tracing::warn!(%error, "Dev-Zugang: GitHub-Client nicht gebaut"))
        .ok()
    });
    let tailscale = dl_core::runtime_config::secret_value(
        dl_core::runtime_config::DEV_ACCESS_TAILSCALE_TOKEN_NAME,
    )
    .and_then(|token| {
        dev_access::TailscaleHttp::new(
            dev_access::TAILSCALE_API_BASE,
            &config.tailscale.tailnet,
            token,
            timeout,
        )
        .map_err(|error| tracing::warn!(%error, "Dev-Zugang: Tailscale-Client nicht gebaut"))
        .ok()
    });
    tracing::info!(
        github = github.is_some(),
        tailscale = tailscale.is_some(),
        "Dev-Zugang angeschlossen"
    );
    let store = dev_access::PgDevAccessStore::new(pool);
    dev_access::TokenReminder::new(
        config.reminder.clone(),
        tailscale.clone().map(|client| client as Arc<_>),
        dev_access::GatewayMailer::new(mail_config),
        store.clone(),
    )
    .spawn();
    let intent = chat_text_generator(dl_ai::LlmUseCase::BrainAntwort, true)
        .map(|generator| dev_access::AiIntentExtractor::new(generator) as Arc<_>);
    let dev_access = dev_access::DevAccess::new(
        config,
        dev_access::DiscordAccess::new(adapter),
        github.map(|client| client as Arc<_>),
        tailscale.map(|client| client as Arc<_>),
        intent,
        store,
        privacy,
    );
    dev_access.spawn_recovery();
    Some(dev_access)
}

/// Einziger Weg vom Bot zum Sprachmodell: Anbieterwahl und Compliance-Gate aus
/// dl-ai, danach die TextGenerator-Bruecke. Jeder Ausgang wird geloggt, damit
/// ein stiller Ausfall nicht wie "Feature aus" aussieht.
fn chat_text_generator(
    use_case: dl_ai::LlmUseCase,
    json_mode: bool,
) -> Option<Arc<dyn dl_ai::TextGenerator>> {
    chat_text_generator_with(use_case, json_mode, operating_value)
}

fn chat_text_generator_with(
    use_case: dl_ai::LlmUseCase,
    json_mode: bool,
    lookup: impl Fn(&str) -> Option<String> + Copy,
) -> Option<Arc<dyn dl_ai::TextGenerator>> {
    let config = match dl_ai::LlmProviderConfig::from_env(lookup) {
        Ok(config) => config,
        Err(error) => {
            tracing::warn!(
                use_case = use_case.as_str(),
                %error,
                "LLM-Anbieterkonfiguration abgelehnt — Feature laeuft ohne KI"
            );
            return None;
        }
    };
    match config.build_provider_for_env(use_case, lookup) {
        Ok(provider) => {
            tracing::info!(
                use_case = use_case.as_str(),
                json_mode,
                "LLM ueber den geprueften Anbieterweg verdrahtet"
            );
            Some(if json_mode {
                dl_ai::ChatTextGenerator::new_json(provider, use_case)
                    as Arc<dyn dl_ai::TextGenerator>
            } else {
                dl_ai::ChatTextGenerator::new(provider, use_case) as Arc<dyn dl_ai::TextGenerator>
            })
        }
        Err(error) => {
            tracing::warn!(
                use_case = use_case.as_str(),
                %error,
                "LLM-Anbieter nicht verfuegbar — Feature laeuft ohne KI"
            );
            None
        }
    }
}

fn brain_answer_timeout(options: &dl_core::runtime_config::AiOptions) -> std::time::Duration {
    std::time::Duration::from_millis(
        options
            .brain_api_timeout_ms
            .unwrap_or(dl_core::runtime_config::BRAIN_API_DEFAULT_TIMEOUT_MS),
    )
}

/// Liest `core.discord_platform_connections` fuer den Broker-Endpunkt
/// `twitch-links`.
struct CentralTwitchLinks {
    pool: sqlx::PgPool,
}

#[async_trait::async_trait]
impl dl_broker::TwitchLinkSource for CentralTwitchLinks {
    async fn twitch_links(&self) -> Result<Vec<dl_broker::TwitchLinkEntry>, String> {
        let links = dl_central_db::list_twitch_links(&self.pool)
            .await
            .map_err(|err| err.to_string())?;
        Ok(links
            .into_iter()
            .filter_map(|link| {
                Some(dl_broker::TwitchLinkEntry {
                    discord_id: u64::try_from(link.discord_id).ok()?,
                    twitch_user_id: link.twitch_user_id,
                    twitch_login: link.twitch_login,
                    verified: link.verified,
                    updated_at: link.updated_at,
                })
            })
            .collect())
    }
}

struct BrokerChannelInfoGlue {
    adapter: Arc<dl_discord::DiscordAdapter>,
}

fn cached_channel_info(channel: &serenity::all::GuildChannel) -> dl_broker::port::ChannelInfo {
    dl_broker::port::ChannelInfo {
        channel_id: channel.id.get(),
        name: channel.name.clone(),
        parent_id: channel.parent_id.map(|id| id.get()),
        last_message_id: channel.last_message_id.map(|id| id.get()),
    }
}

#[async_trait::async_trait]
impl dl_broker::ChannelInfoPort for BrokerChannelInfoGlue {
    async fn channel_info(
        &self,
        guild_id: Option<u64>,
        channel_id: u64,
    ) -> Result<dl_broker::port::ChannelInfo, dl_broker::PortError> {
        if channel_id == 0 {
            return Err(dl_broker::PortError::ChannelNotFound);
        }
        let cache = self.adapter.cache();
        let preferred_guild_id = match guild_id {
            Some(id) => serenity::all::GuildId::new(id),
            None => self.adapter.home_guild(),
        };
        {
            let Some(guild) = cache.guild(preferred_guild_id) else {
                return Err(dl_broker::PortError::GuildNotFound);
            };
            if let Some(channel) = guild
                .channels
                .get(&serenity::all::ChannelId::new(channel_id))
            {
                return Ok(cached_channel_info(channel));
            }
        }
        for candidate_guild_id in self.adapter.scoped_guild_ids() {
            let Some(guild) = cache.guild(candidate_guild_id) else {
                continue;
            };
            if let Some(channel) = guild
                .channels
                .get(&serenity::all::ChannelId::new(channel_id))
            {
                return Ok(cached_channel_info(channel));
            }
        }
        Err(dl_broker::PortError::ChannelNotFound)
    }
}

const BRD10_CHANGELOG_COMMAND_DESC: &str = "Changelog-Eintrag in Discord posten";

const BRD10_CHANGELOG_POST_DESC: &str = "Changelog-Eintrag in Discord posten";

const BRD10_CHANGELOG_TITLE_OPTION_DESC: &str = "Überschrift des Eintrags";

const BRD10_CHANGELOG_CONTENT_OPTION_DESC: &str =
    "Inhalt als Markdown (z. B. '- Feature A\n- Bug gefixt')";

const BRD10_CHANGELOG_TARGET_OPTION_DESC: &str =
    "Zielkanal: 'all' für alle Bots, 'twitch' für den Twitch-Bot";

const BRD10_CHANGELOG_TARGET_ALL_CHOICE: &str = "Alle Bots (Dev Updates)";

const BRD10_CHANGELOG_TARGET_TWITCH_CHOICE: &str = "Twitch Bot";

const BRD10_CHANGELOG_NO_PERMISSION_MSG: &str = "Keine Berechtigung.";

const BRD10_CHANGELOG_POSTED_MSG: &str = "✅ Changelog gepostet.";

const BRD10_CHANGELOG_FAILED_MSG: &str = "❌ Changelog konnte nicht gepostet werden.";

fn changelog_command_spec() -> dl_discord::CommandSpec {
    dl_discord::CommandSpec {
        definition: serde_json::json!({
            "name": "changelog",
            "description": BRD10_CHANGELOG_COMMAND_DESC,
            "options": [{
                "type": 1,
                "name": "post",
                "description": BRD10_CHANGELOG_POST_DESC,
                "options": [
                    {
                        "type": 3,
                        "name": "title",
                        "description": BRD10_CHANGELOG_TITLE_OPTION_DESC,
                        "required": true
                    },
                    {
                        "type": 3,
                        "name": "content",
                        "description": BRD10_CHANGELOG_CONTENT_OPTION_DESC,
                        "required": true
                    },
                    {
                        "type": 3,
                        "name": "target",
                        "description": BRD10_CHANGELOG_TARGET_OPTION_DESC,
                        "required": false,
                        "choices": [
                            { "name": BRD10_CHANGELOG_TARGET_ALL_CHOICE, "value": "all" },
                            { "name": BRD10_CHANGELOG_TARGET_TWITCH_CHOICE, "value": "twitch" }
                        ]
                    }
                ]
            }],
        }),
    }
}

struct ChangelogPostCommand {
    state: dl_changelog::SharedChangelog,
}

#[async_trait::async_trait]
impl dl_discord::InteractionHandler for ChangelogPostCommand {
    async fn handle(&self, interaction: dl_discord::BridgeInteraction) -> dl_discord::BridgeReply {
        if !interaction.author_can_manage_guild {
            return dl_discord::BridgeReply::ephemeral_text(BRD10_CHANGELOG_NO_PERMISSION_MSG);
        }
        let get = |key: &str| {
            interaction
                .options
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let title = get("title");
        let content = get("content");
        let target = {
            let value = get("target");
            if value.is_empty() {
                "all".to_string()
            } else {
                value
            }
        };
        match dl_changelog::publish_changelog(&self.state, &title, &content, &target).await {
            Ok(channel_id) => {
                tracing::info!(channel_id, "Changelog per Slash-Command gepostet");
                dl_discord::BridgeReply::ephemeral_text(BRD10_CHANGELOG_POSTED_MSG)
            }
            Err(err) => {
                tracing::warn!(%err, "Changelog Slash-Command fehlgeschlagen");
                dl_discord::BridgeReply::ephemeral_text(BRD10_CHANGELOG_FAILED_MSG)
            }
        }
    }
}

const BRAIN_V2_FLAG: u64 = 1 << 15;

const BRAIN_V2_TEXT_LIMIT: usize = 4000;

fn private_channel_overwrites_are_owner_only(
    guild_id: u64,
    owner_id: u64,
    bot_id: u64,
    overwrites: &[serenity::all::PermissionOverwrite],
) -> bool {
    let mut everyone_denied = false;
    let mut owner_allowed = false;
    let mut bot_allowed = false;

    for overwrite in overwrites {
        match overwrite.kind {
            PermissionOverwriteType::Role(role_id) if role_id == RoleId::new(guild_id) => {
                if overwrite.allow.contains(Permissions::VIEW_CHANNEL) {
                    return false;
                }
                everyone_denied |= overwrite.deny.contains(Permissions::VIEW_CHANNEL);
            }
            PermissionOverwriteType::Role(_) => {
                if overwrite.allow.contains(Permissions::VIEW_CHANNEL) {
                    return false;
                }
            }
            PermissionOverwriteType::Member(member_id) => {
                let member_id = member_id.get();
                if member_id != owner_id
                    && member_id != bot_id
                    && overwrite.allow.contains(Permissions::VIEW_CHANNEL)
                {
                    return false;
                }
                let required = Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES;
                if member_id == owner_id {
                    if overwrite.deny.intersects(required) {
                        return false;
                    }
                    owner_allowed |= overwrite.allow.contains(required);
                }
                if member_id == bot_id {
                    if overwrite.deny.intersects(required) {
                        return false;
                    }
                    bot_allowed |= overwrite.allow.contains(required);
                }
            }
            _ => {}
        }
    }

    everyone_denied && owner_allowed && bot_allowed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChannelPlace {
    thread_parent: Option<u64>,
    category: Option<u64>,
}

fn cached_member_is_admin(adapter: &DiscordAdapter, guild_id: u64, user_id: u64) -> bool {
    let Some(guild) = adapter.cache().guild(GuildId::new(guild_id)) else {
        return false;
    };
    if guild.owner_id.get() == user_id {
        return true;
    }
    guild
        .members
        .get(&UserId::new(user_id))
        .is_some_and(|member| {
            member.roles.iter().any(|role| {
                guild
                    .roles
                    .get(role)
                    .is_some_and(|role| role.permissions.administrator())
            })
        })
}

fn author_is_admin(adapter: &DiscordAdapter, guild_id: Option<u64>, user_id: u64) -> bool {
    let main_guild = crate::serversync::GUILD_ID;
    user_id != 0
        && guild_id.is_none_or(|guild_id| guild_id == main_guild)
        && cached_member_is_admin(adapter, main_guild, user_id)
}

fn is_thread_kind(kind: serenity::all::ChannelType) -> bool {
    matches!(
        kind,
        serenity::all::ChannelType::PublicThread
            | serenity::all::ChannelType::PrivateThread
            | serenity::all::ChannelType::NewsThread
    )
}

fn cached_channel_place(
    adapter: &DiscordAdapter,
    guild_id: u64,
    channel_id: u64,
) -> Option<ChannelPlace> {
    if guild_id == 0 {
        return None;
    }
    let guild = adapter.cache().guild(GuildId::new(guild_id))?;
    let id = ChannelId::new(channel_id);
    let channel = guild
        .channels
        .get(&id)
        .or_else(|| guild.threads.iter().find(|thread| thread.id == id))?;
    if !is_thread_kind(channel.kind) {
        return Some(ChannelPlace {
            thread_parent: None,
            category: channel.parent_id.map(|parent| parent.get()),
        });
    }
    let parent = guild.channels.get(&channel.parent_id?)?;
    Some(ChannelPlace {
        thread_parent: Some(parent.id.get()),
        category: parent.parent_id.map(|category| category.get()),
    })
}

fn brain_v2_body(blocks: &[String], rows: Vec<Value>) -> Map<String, Value> {
    let mut remaining = BRAIN_V2_TEXT_LIMIT;
    let mut components = Vec::new();
    for block in blocks {
        let block = block.trim();
        if block.is_empty() || remaining <= " …".encode_utf16().count() {
            continue;
        }
        let text = truncate_brain_chars(block, remaining, " …");
        remaining = remaining.saturating_sub(text.encode_utf16().count());
        components.push(json!({ "type": 10, "content": text }));
    }
    components.extend(rows);
    let mut body = Map::new();
    body.insert("flags".into(), json!(BRAIN_V2_FLAG));
    body.insert(
        "allowed_mentions".into(),
        json!({ "parse": [], "replied_user": false }),
    );
    body.insert(
        "components".into(),
        json!([{
            "type": 17,
            "accent_color": dl_community::concierge::CONCIERGE_ACCENT_GOLD,
            "components": components,
        }]),
    );
    body
}

fn truncate_brain_chars(value: &str, max_chars: usize, suffix: &str) -> String {
    if value.encode_utf16().count() <= max_chars {
        return value.to_string();
    }

    let budget = max_chars.saturating_sub(suffix.encode_utf16().count());
    let kept = dl_brain::links::truncate_utf16(value, budget).trim_end();
    format!("{kept}{suffix}")
}

// ── Moderation-Hilfen ──────────────────────────────────────────────────────

fn normalize_text(value: &str) -> String {
    value
        .replace(['\r', '\n'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_discord_mention(candidate: &str) -> bool {
    let Some(first) = candidate.chars().next() else {
        return false;
    };
    if first != '@' && first != '#' {
        return false;
    }
    let rest = &candidate[first.len_utf8()..];
    let rest = rest
        .strip_prefix('!')
        .or_else(|| rest.strip_prefix('&'))
        .unwrap_or(rest);
    !rest.is_empty() && rest.chars().all(|ch| ch.is_ascii_digit())
}

fn strip_mentions(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('>') else {
            out.push_str(&rest[open..]);
            return normalize_text(&out);
        };
        let candidate = &after_open[..close];
        if !is_discord_mention(candidate) {
            out.push('<');
            out.push_str(candidate);
            out.push('>');
        }
        rest = &after_open[close + 1..];
    }
    out.push_str(rest);
    normalize_text(&out)
}

fn category_label(category: &str) -> &'static str {
    match category {
        "nsfw_explicit" => "NSFW",
        "csam" => "CSAM",
        "raping" => "Raping",
        "epstein_child" => "Epstein/Child",
        "racism" => "Racism",
        "harassment" => "Harassment",
        "hate_speech" => "Hate Speech",
        "ragebait_ok" => "Ragebait OK",
        "game_related_ok" => "Game Related OK",
        "scam" => "Scam",
        "persistent_ragebait" => "Persistent Ragebait",
        _ => "Other",
    }
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    value.chars().take(limit).collect()
}

// ── Website-Invite-Anbindung ───────────────────────────────────────────────

fn is_message_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10008
    )
}

fn is_channel_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10003
    )
}

fn is_discord_cannot_send_messages(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) if resp.error.code == 50007
    )
}

const OWN_MESSAGE_PAGE_SIZE: usize = 100;

async fn channel_page(
    adapter: &DiscordAdapter,
    channel_id: u64,
    before: Option<u64>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut params = vec![("limit", OWN_MESSAGE_PAGE_SIZE.to_string())];
    if let Some(before) = before {
        params.push(("before", before.to_string()));
    }
    let request = serenity::http::Request::new(
        serenity::http::Route::ChannelMessages {
            channel_id: ChannelId::new(channel_id),
        },
        serenity::http::LightMethod::Get,
    )
    .params(Some(params));
    adapter
        .rest(|http| http.fire(request))
        .await
        .map_err(|err| format!("Channel {channel_id} nicht lesbar: {err}"))
}

async fn find_own_marked_message(
    adapter: &DiscordAdapter,
    channel_id: u64,
    marker: &str,
    not_before: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<Option<u64>, String> {
    let bot_id = adapter.resolve_bot_user_id().await?;
    let floor = crate::coaching_seam::snowflake_floor(not_before);
    let mut before: Option<u64> = None;
    loop {
        let messages = channel_page(adapter, channel_id, before).await?;
        if let Some(found) =
            crate::coaching_seam::own_message_with_marker(&messages, bot_id, marker, floor)?
        {
            return Ok(Some(found));
        }
        let Some(last) = messages.last() else {
            return Ok(None);
        };
        if messages.len() < OWN_MESSAGE_PAGE_SIZE {
            return Ok(None);
        }
        let oldest = crate::coaching_seam::snowflake(&last["id"])?;
        if before.is_some_and(|previous| oldest >= previous) {
            return Err(format!("Channel {channel_id} nicht vollständig lesbar"));
        }
        if oldest < floor {
            return Ok(None);
        }
        before = Some(oldest);
    }
}

#[cfg(test)]
mod tests;
