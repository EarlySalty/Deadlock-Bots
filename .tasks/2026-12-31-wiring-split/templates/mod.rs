pub(crate) mod activity;
pub(crate) mod brain;
pub(crate) mod community;
pub(crate) mod moderation;
pub(crate) mod modules;
pub(crate) mod steam;
pub(crate) mod voice;

//@imports
//@step2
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
//@block connect_pool
    Ok(central_pool)
}

pub(crate) async fn start_dm_suppression(adapter: &Arc<DiscordAdapter>, central_pool: &sqlx::PgPool) {
//@block dm_suppression
}

pub(crate) fn start_audit_log_poller(
    adapter: &Arc<DiscordAdapter>,
    central_pool: &sqlx::PgPool,
) -> tokio::task::JoinHandle<()> {
//@tail audit_log
}

pub(crate) fn build_supporter(
    operating: &BotConfig,
) -> anyhow::Result<(
    supporter::SupporterConfig,
    Arc<supporter::links::HttpSupporterLinks>,
)> {
//@block supporter
    Ok((supporter_config, supporter_links))
}

pub(crate) fn build_serversync(
    adapter: &Arc<DiscordAdapter>,
    central_pool: &sqlx::PgPool,
    discord_token: &str,
    supporter_links: &Arc<supporter::links::HttpSupporterLinks>,
    voice_lane_panel_enabled: bool,
) -> anyhow::Result<ServerSyncServices> {
//@block serversync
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
//@bind Shared shared
//@bind ServerSyncServices serversync_services
//@tail home_commands
}

pub(crate) fn register_dev_access(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &brain::BrainAnswers,
) -> Option<Arc<dev_access::DevAccess>> {
//@bind Shared shared
//@bind brain::BrainAnswers brain_answers
//@block dev_access
    dev_access
}

pub(crate) fn build_command_sync(
    shared: &Shared,
    router: &Arc<dl_discord::InteractionRouter>,
) -> (
    master::CommandSyncStartupConfig,
    Arc<master::DiscordCommandSync>,
) {
//@bind Shared shared
//@block command_sync
    (command_sync_config, command_sync)
}

pub(crate) async fn bind_broker(
    shared: &Shared,
    cfg: &dl_core::Config,
    turnier_proposals: Arc<turnierglue::TurnierProposalService>,
) -> anyhow::Result<(BrokerBinding, axum::Router)> {
//@bind Shared shared
//@block broker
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
//@bind Shared shared
//@block clip_studio
    broker_app
}

pub(crate) async fn bind_changelog(
    cfg: &dl_core::Config,
) -> anyhow::Result<tokio::net::TcpListener> {
//@block changelog_bind
    Ok(changelog_listener)
}

pub(crate) async fn bind_serversync(
) -> anyhow::Result<(Option<String>, tokio::net::TcpListener)> {
//@block serversync_bind
    Ok((serversync_token, serversync_listener))
}

pub(crate) async fn bind_mcp(
    shared: &Shared,
    tempvoice_services: &voice::TempVoiceServices,
) -> anyhow::Result<(Arc<mcp::McpState>, tokio::net::TcpListener)> {
//@bind Shared shared
//@bind voice::TempVoiceServices tempvoice_services
//@block mcp_bind
    Ok((mcp_state, mcp_listener))
}

pub(crate) fn prepare_gateway(
    shared: &Shared,
    master_action_tx: &tokio::sync::mpsc::UnboundedSender<master::MasterAction>,
) -> anyhow::Result<GatewaySetup> {
//@bind Shared shared
//@block gateway_prepare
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
//@bind Shared shared
//@bind ServerSyncServices serversync_services
//@block home_control
}

pub(crate) fn start_twitch_invites(
    shared: &Shared,
    twitch_invites: &Arc<twitch_invites::TwitchInvites>,
) -> anyhow::Result<()> {
//@bind Shared shared
//@block twitch_invites
    Ok(())
}

pub(crate) async fn sync_commands(
    command_sync_config: &master::CommandSyncStartupConfig,
    command_sync: &Arc<master::DiscordCommandSync>,
) {
//@block commands
}

pub(crate) async fn build_gateway_clients(
    shared: &Shared,
    router: &Arc<dl_discord::InteractionRouter>,
    reaction_roles: &Arc<dl_community::reaction_roles::ReactionRoleService>,
    scrim_recording: &voice::ScrimRecording,
    gateway_setup: &GatewaySetup,
) -> anyhow::Result<GatewayClients> {
//@bind Shared shared
//@bind voice::ScrimRecording scrim_recording
//@bind GatewaySetup gateway_setup
//@block gateway_clients
    Ok(GatewayClients {
        client,
        voice_worker_client,
    })
}

pub(crate) fn start_vanity(shared: &Shared) {
//@bind Shared shared
//@block vanity
}

pub(crate) fn run_gateway_clients(
    gateway_clients: GatewayClients,
    recording_main_readiness: Arc<AtomicBool>,
    recording_worker_readiness: Arc<AtomicBool>,
) -> Option<tokio::task::JoinHandle<serenity::Result<()>>> {
//@move GatewayClients gateway_clients client,voice_worker_client
//@block gateway_run
}
//@end
//@items
//@tests
