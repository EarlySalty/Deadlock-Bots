use super::author_is_admin;
use super::brain::BrainAnswers;
use super::brain_answer_timeout;
use super::cached_member_is_admin;
use super::chat_text_generator;
use super::env;
use super::env_bool_default;
use super::env_u64_default;
use super::find_own_marked_message;
use super::is_channel_not_found;
use super::is_discord_cannot_send_messages;
use super::is_message_not_found;
use super::is_thread_kind;
use super::private_channel_overwrites_are_owner_only;
use super::voice::TempVoiceServices;
use super::Shared;
use crate::aiglue;
use crate::build_publisher;
use crate::clip_studio;
use crate::coaching_seam;
use crate::pugglue;
use crate::scrim_adapter;
use crate::scrimglue;
use crate::turnierglue;
use crate::turnierlobby;
use anyhow::Context;
use dl_community::concierge::CONCIERGE_OWNER_TOPIC_PREFIX;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::dm_gate::attach_optout_button;
use dl_discord::dm_gate::DmError;
use dl_discord::dm_gate::DmFailureKind;
use dl_discord::dm_gate::DmIntent;
use dl_discord::DiscordAdapter;
use serde_json::json;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::MessageId;
use serenity::all::PermissionOverwriteType;
use serenity::all::Permissions;
use serenity::all::ReactionType;
use serenity::all::RoleId;
use serenity::all::UserId;
use serenity::builder::GetMessages;
use serenity::http::HttpError;
use std::collections::HashSet;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct Coaching<'a> {
    coaching_website: Option<Arc<dl_community::coaching::WebsiteClient>>,
    coaching_options: &'a dl_core::runtime_config::CommunityOptions,
    coaching_future_only: bool,
    coaching_requests: Arc<dl_community::coaching_requests::CoachingRequests>,
}

pub(crate) fn build_scrim_signup(
    shared: &Shared,
    reaction_role_port: Arc<dyn dl_community::reaction_roles::ReactionRolePort>,
) -> Arc<dl_community::scrim_signup::ScrimSignup> {
    let Shared { central_pool, .. } = shared;
    dl_community::scrim_signup::ScrimSignup::new(central_pool.clone(), reaction_role_port)
}

pub(crate) fn register_tournaments(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) -> Arc<turnierglue::TurnierProposalService> {
    let Shared { adapter, .. } = shared;
    // Modellwahl bleibt bei TURNIER_AI_MODEL; der Weg zum Modell laeuft jetzt
    // ueber das Compliance-Gate statt am Gate vorbei.
    let turnier_model = model_from_lookup(env, "TURNIER_AI_MODEL", dl_ai::DEFAULT_OPENAI_MODEL);
    let turnier_generator = chat_text_generator(dl_ai::LlmUseCase::TurnierVorschlag, false);
    let turnier_proposals = Arc::new(turnierglue::TurnierProposalService::from_env(
        adapter.clone(),
        turnier_generator,
        turnier_model,
        operating_value,
    ));
    turnierglue::register(router, turnier_proposals.clone());
    turnierlobby::register(
        router,
        Arc::new(turnierlobby::TurnierLobbyHandler::from_env(operating_value)),
    );
    match pugglue::PugService::from_env(operating_value) {
        Ok(pug) => {
            pug.register(router);
            pug.spawn_sync(adapter.clone());
        }
        Err(error) => tracing::error!(%error, "PUG-Bedienung nicht gestartet"),
    }
    turnier_proposals
}

pub(crate) fn register_scrims(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    scrim_signup: Arc<dl_community::scrim_signup::ScrimSignup>,
) -> scrim_adapter::ScrimRuntimeGate {
    let Shared { central_pool, .. } = shared;
    dl_community::scrim_signup::register(router, scrim_signup);
    let scrim_runtime_gate =
        scrim_adapter::ScrimRuntimeGate::with_default_ttl(central_pool.clone());
    let scrim_relay_handler = scrim_adapter::relay_handler(central_pool.clone(), operating_value);
    tracing::info!("Scrim-Ownership wird ueber scrim.runtime_control entschieden");
    scrimglue::register(
        router,
        central_pool.clone(),
        scrim_runtime_gate.clone(),
        scrim_relay_handler,
    );
    scrim_runtime_gate
}

pub(crate) fn build_concierge_config(
    shared: &Shared,
    router_lobby_fill_enabled: bool,
) -> (
    dl_community::concierge::ConciergeConfig,
    Option<dl_community::concierge::ConciergeStore>,
) {
    let Shared {
        adapter,
        central_pool,
        operating,
        ..
    } = shared;
    let mut concierge_config = dl_community::concierge::ConciergeConfig::from_env(operating_value);
    concierge_config.bot_user_id = adapter.bot_user_id_cell();
    concierge_config.answer_timeout = brain_answer_timeout(&operating.runtime.ai);
    concierge_config.router_lobby_fill_enabled = router_lobby_fill_enabled;
    let concierge_memory_store = concierge_config
        .enabled
        .then(|| dl_community::concierge::ConciergeStore::new(central_pool.clone()));
    (concierge_config, concierge_memory_store)
}

pub(crate) async fn register_coaching<'a>(
    shared: &'a Shared,
    router: &mut dl_discord::InteractionRouter,
) -> anyhow::Result<Coaching<'a>> {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        operating,
        ..
    } = shared;
    // Coaching (7): Panel postet nur noch einen Link zur Website. Die frühere
    // Discord-Anfrageaufnahme samt KI-Analyse/Rollen-/Stale-Recovery bleibt im
    // Rust-Cutover bewusst aus (Website-driven intake, #17/#18 dropped).
    // Der Website-Client wird weiter für CoachingSync (Roster/Termin-DMs)
    // geteilt. None = kein interner Token → Sync inaktiv.
    let coaching_website = dl_community::coaching::WebsiteClient::from_env(operating_value);
    let coaching_options = &operating.runtime.community;
    let coaching_future_only = dl_community::coaching_requests::future_only_active(central_pool)
        .await
        .map_err(anyhow::Error::msg)?;
    let coaching_requests = dl_community::coaching_requests::CoachingRequests::new(
        central_pool.clone(),
        Arc::new(
            coaching_seam::coaching_glue(
                adapter.clone(),
                coaching_options,
                coaching_website.clone(),
                coaching_future_only,
            )
            .context("HTTP-Client für Coaching-Karten")?,
        ),
        chat_text_generator(dl_ai::LlmUseCase::CoachingAnfrage, false),
        1289721245281292288,
        coaching_website
            .clone()
            .map(|client| client as Arc<dyn dl_community::coaching::CoachingWebsiteSyncClient>),
    );
    dl_community::coaching_requests::register(router, coaching_requests.clone());
    coaching_seam::spawn_coach_role_hook(coaching_requests.clone(), dispatcher);
    coaching_requests.ensure_panel().await;
    Ok(Coaching {
        coaching_website,
        coaching_options,
        coaching_future_only,
        coaching_requests,
    })
}

pub(crate) fn register_concierge(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &BrainAnswers,
    concierge_config: &dl_community::concierge::ConciergeConfig,
    concierge_twitch_link: impl dl_community::concierge_community::TwitchLinkSource + 'static,
) -> Arc<dl_community::concierge::Concierge> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let BrainAnswers {
        community_brain,
        brain_privacy_notices,
        brain_daily_limit,
        ..
    } = brain_answers;
    let asker_scope = brain_answers.asker_scope;
    let concierge_port = Arc::new(ConciergeGlue {
        adapter: adapter.clone(),
        asker_scope,
    });
    let concierge = dl_community::concierge::Concierge::brain_only(
        central_pool.clone(),
        concierge_port,
        concierge_config.clone(),
        community_brain.clone(),
    );
    concierge.install_twitch_link_source(Arc::new(concierge_twitch_link));
    concierge.install_daily_limit(brain_daily_limit.clone());
    concierge.install_privacy_notices(brain_privacy_notices.clone());
    dl_community::concierge::register(router, concierge.clone());
    concierge
}

pub(crate) async fn prepare_concierge(
    shared: &Shared,
    concierge: &Arc<dl_community::concierge::Concierge>,
) -> anyhow::Result<()> {
    let Shared {
        repository_root, ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    if concierge.enabled() {
        concierge
            .import_legacy_pate_requests()
            .await
            .map_err(anyhow::Error::msg)
            .context("Alte Patenanfragen vor dem Bot-Start importieren")?;
        concierge.ensure_pate_leitfaden(repository_root).await;
        concierge.ensure_pate_panel(repository_root).await;
        let paten_inventar = concierge.paten_inventar(our_guild_id).await;
        tracing::info!("{}", aiglue::paten_inventory_line(&paten_inventar));
    }
    Ok(())
}

pub(crate) fn build_scrim_lagebild() -> (bool, Option<Arc<dyn dl_ai::ChatProvider>>) {
    let scrim_lagebild_enabled = dl_squads::lagebild::enabled(env);
    if !scrim_lagebild_enabled {
        tracing::info!("Scrim-Lagebild deaktiviert (DL_SCRIM_LAGEBILD_ENABLED)");
    }
    let scrim_lagebild_ai = match dl_ai::LlmProviderConfig::from_env(operating_value) {
        _ if !scrim_lagebild_enabled => None,
        Ok(cfg) => {
            match cfg.build_provider_for_env(dl_ai::LlmUseCase::ScrimLagebild, operating_value) {
                Ok(provider) => Some(provider),
                Err(err) => {
                    tracing::warn!(%err, "Scrim-Lagebild-AI im Bot inaktiv");
                    None
                }
            }
        }
        Err(err) => {
            tracing::warn!(%err, "Scrim-Lagebild-AI-Konfiguration im Bot ungueltig");
            None
        }
    };
    (scrim_lagebild_enabled, scrim_lagebild_ai)
}

pub(crate) async fn mount_broker_routes(
    shared: &Shared,
    mut broker_app: axum::Router,
    scrim_lagebild_enabled: bool,
    scrim_lagebild_ai: &Option<Arc<dyn dl_ai::ChatProvider>>,
    lagebild_token: String,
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
    if scrim_lagebild_enabled {
        broker_app = broker_app.merge(scrim_adapter::lagebild_router(
            scrim_adapter::LagebildApiState {
                provider: scrim_lagebild_ai.clone(),
                channel_history: Some(Arc::new(scrim_adapter::DiscordChannelHistory::new(
                    adapter.as_ref(),
                ))),
                token: lagebild_token,
                pool: central_pool.clone(),
            },
        ));
    }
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

pub(crate) fn start_scrim_matches(
    shared: &Shared,
    tempvoice_services: &TempVoiceServices,
    scrim_runtime_gate: scrim_adapter::ScrimRuntimeGate,
    scrim_lagebild_enabled: bool,
    scrim_lagebild_ai: Option<Arc<dyn dl_ai::ChatProvider>>,
) -> tokio::task::JoinHandle<()> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    let scrim_voice_config = scrimglue::ScrimVoiceConfig {
        enabled: env_bool_default("DL_SCRIM_VISIBLE_VCS_ENABLED", false),
        category_id: NonZeroU64::new(env_u64_default("DL_SCRIM_VISIBLE_VCS_CATEGORY_ID", 0))
            .map(NonZeroU64::get),
    };
    scrimglue::spawn(
        central_pool.clone(),
        adapter.clone(),
        tempvoice.clone(),
        scrim_voice_config,
        scrim_runtime_gate,
        scrimglue::ScrimLagebildSettings {
            enabled: scrim_lagebild_enabled,
            ai: scrim_lagebild_ai,
        },
        scrimglue::scrim_lobby_timeouts(operating_value),
    )
}

pub(crate) fn start_coaching_sync(
    shared: &Shared,
    coaching: &Coaching<'_>,
    coaching_wake: &Arc<tokio::sync::Notify>,
) {
    let Shared {
        adapter,
        dispatcher,
        ..
    } = shared;
    let Coaching {
        coaching_website,
        coaching_options,
        coaching_requests,
        ..
    } = coaching;
    let coaching_future_only = coaching.coaching_future_only;
    // Coaching-Plattform-Brücke (7): Rollen-Sync 10min + Notifications 60s
    // + Roster-Resync bei Coach-Rollen-Änderung (Debounce). Teilt sich den
    // oben gebauten Website-Client mit CoachingRequests.
    match coaching_website.clone() {
        Some(client) => {
            let sync = Arc::new(dl_community::coaching::CoachingSync {
                client,
                port: Arc::new(CoachingGlue {
                    adapter: adapter.clone(),
                    guild_id: 1289721245281292288,
                    recipients: coaching_seam::RecipientPolicy::for_launch(
                        if coaching_future_only {
                            None
                        } else {
                            coaching_options.coaching_recipient_allowlist.clone()
                        },
                        false,
                    ),
                }),
                request_sink: Some(coaching_requests.clone()),
            });
            dl_community::coaching::spawn(sync, dispatcher, coaching_wake.clone());
        }
        None => tracing::info!("Coaching-Sync inaktiv (kein interner Token)"),
    }
}

pub(crate) fn start_concierge(
    shared: &Shared,
    concierge: &Arc<dl_community::concierge::Concierge>,
    brain_answers: &BrainAnswers,
) {
    let Shared { dispatcher, .. } = shared;
    let BrainAnswers {
        brain_reply_owners, ..
    } = brain_answers;
    let _concierge_tasks =
        dl_community::concierge::spawn(concierge.clone(), dispatcher, brain_reply_owners.clone());
}

pub(crate) fn start_build_publisher(shared: &Shared) {
    let Shared { central_pool, .. } = shared;
    // Build-Publisher (#23): DB-only Queue-Steuerlogik fuer BUILD_PUBLISH.
    // Gateway-gated, damit dormant Rust-Starts nicht parallel zum Python-Cog
    // dieselbe steam_tasks-Queue befuellen.
    let _build_publisher_tasks = build_publisher::spawn(central_pool.clone());
}

pub(crate) fn start_coaching_requests(shared: &Shared, coaching: &Coaching<'_>) {
    let Shared { dispatcher, .. } = shared;
    let Coaching {
        coaching_requests, ..
    } = coaching;
    // Coaching-Survey: Poll + Voice-Ende-Listener. Der Discord-Intake bleibt
    // website-driven (#17/#18), aber abgeschlossene Sessions muessen wie in
    // Python Reward-Rolle + Feedback-DM bekommen.
    let _coaching_request_tasks =
        dl_community::coaching_requests::spawn(coaching_requests.clone(), dispatcher);
}

/// Modellwahl aus dem geprüften Betriebssnapshot. Der Anbieter kommt aus dem Gate,
/// das bestehende Modell wandert als `GenerateRequest::model`
/// bis in die Anfrage.
fn model_from_lookup(
    lookup: impl Fn(&str) -> Option<String>,
    key: &str,
    default_model: &str,
) -> String {
    lookup(key)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default_model.to_string())
}

// ── Coaching-Plattform-Anbindung ───────────────────────────────────────────

pub struct CoachingGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub guild_id: u64,
    pub recipients: crate::coaching_seam::RecipientPolicy,
}

fn coach_member_tuple(member: &serenity::all::Member) -> (u64, String, String, String) {
    let avatar = member
        .user
        .avatar_url()
        .unwrap_or_else(|| member.user.default_avatar_url());
    let avatar = if avatar.contains('?') {
        format!("{avatar}&size=256")
    } else {
        format!("{avatar}?size=256")
    };
    (
        member.user.id.get(),
        member.user.name.to_string(),
        member.display_name().to_string(),
        avatar,
    )
}

#[async_trait::async_trait]
impl dl_community::coaching::CoachingPort for CoachingGlue {
    async fn coach_members(&self, role_id: u64) -> Vec<(u64, String, String, String)> {
        let Some(guild) = self.adapter.cache().guild(GuildId::new(self.guild_id)) else {
            return Vec::new();
        };
        let role = serenity::all::RoleId::new(role_id);
        guild
            .members
            .values()
            .filter(|member| member.roles.contains(&role))
            .map(coach_member_tuple)
            .collect()
    }

    async fn coach_members_fetch_fallback(
        &self,
        role_id: u64,
    ) -> Vec<(u64, String, String, String)> {
        let role = serenity::all::RoleId::new(role_id);
        let guild_id = GuildId::new(self.guild_id);
        let mut after = None;
        let mut coaches = Vec::new();
        loop {
            let page = match self
                .adapter
                .rest(|http| http.get_guild_members(guild_id, Some(1000), after))
                .await
            {
                Ok(page) => page,
                Err(err) => {
                    tracing::warn!(%err, guild_id = self.guild_id, "Coach-Member-Fetch-Fallback fehlgeschlagen");
                    return Vec::new();
                }
            };
            if page.is_empty() {
                break;
            }
            let next = page.last().map(|member| member.user.id.get());
            if next <= after {
                tracing::warn!(
                    guild_id = self.guild_id,
                    "Coach-Member-Fetch-Fallback: Cursor bleibt stehen"
                );
                return Vec::new();
            }
            after = next;
            coaches.extend(
                page.iter()
                    .filter(|member| member.roles.contains(&role))
                    .map(coach_member_tuple),
            );
            if page.len() < 1000 {
                break;
            }
        }
        coaches
    }

    async fn send_dm(
        &self,
        user_id: u64,
        text: String,
    ) -> Result<dl_community::coaching::CoachingDmOutcome, String> {
        use dl_community::coaching::CoachingDmOutcome;
        if !self.recipients.dm_allowed(user_id) {
            tracing::warn!(
                user_id,
                "Coaching-Benachrichtigung verworfen: Empfänger nicht freigegeben"
            );
            return Ok(CoachingDmOutcome::Blocked);
        }
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Proactive("coaching_notification"), &body)
            .await
        {
            Ok(_) => Ok(CoachingDmOutcome::Sent),
            Err(DmError::OptedOut) => Ok(CoachingDmOutcome::Blocked),
            Err(err) if err.discord().is_some_and(is_discord_cannot_send_messages) => {
                Ok(CoachingDmOutcome::Blocked)
            }
            Err(err) => match err.failure_kind() {
                DmFailureKind::Unclear => Ok(CoachingDmOutcome::Uncertain(err.to_string())),
                DmFailureKind::NotSent => Err(err.to_string()),
            },
        }
    }
}

// ── Concierge-Onboarding-Anbindung ─────────────────────────────────────────

pub struct ConciergeGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
}

#[async_trait::async_trait]
impl dl_community::concierge::ConciergePort for ConciergeGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn send_channel_once(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<dl_community::concierge::ChannelDelivery, String> {
        use dl_community::concierge::ChannelDelivery;
        match self.adapter.send_raw_bounded_typed(channel_id, &body).await {
            Ok(_) => Ok(ChannelDelivery::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Concierge: Channel-Nachricht unklar zugestellt");
                        Ok(ChannelDelivery::Unclear)
                    }
                }
            }
        }
    }

    fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool {
        author_is_admin(&self.adapter, guild_id, user_id)
    }

    async fn readable_channel_ids(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> std::collections::BTreeSet<u64> {
        crate::asker_scope::askers_readable_channels(
            &self.adapter,
            self.asker_scope,
            guild_id,
            user_id,
        )
        .await
    }

    async fn send_dm_v2(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> dl_community::concierge::ConciergeDmDelivery {
        use dl_community::concierge::ConciergeDmDelivery;

        let channel = match self
            .adapter
            .open_dm_channel(user_id, DmIntent::Proactive("concierge"))
            .await
        {
            Ok(channel) => channel,
            Err(DmError::Discord { source, .. }) if is_discord_cannot_send_messages(&source) => {
                return ConciergeDmDelivery::CannotSend50007;
            }
            Err(DmError::OptedOut) => return ConciergeDmDelivery::OptedOut,
            Err(err) => return ConciergeDmDelivery::Failed(err.to_string()),
        };
        let mut body = body;
        attach_optout_button(&mut body);
        let _claim = match self
            .adapter
            .claim_dm_dispatch(user_id, DmIntent::Proactive("concierge"))
            .await
        {
            Ok(claim) => claim,
            Err(DmError::OptedOut) => return ConciergeDmDelivery::OptedOut,
            Err(_) => return ConciergeDmDelivery::Failed("DM suppression unavailable".into()),
        };
        match self
            .adapter
            .send_raw_bounded_typed(channel.get(), &body)
            .await
        {
            Ok(message_id) => ConciergeDmDelivery::Sent {
                channel_id: channel.get(),
                message_id,
            },
            Err(err) if is_discord_cannot_send_messages(&err) => {
                ConciergeDmDelivery::CannotSend50007
            }
            Err(err) => ConciergeDmDelivery::Failed(err.to_string()),
        }
    }

    async fn send_privacy_notice_dm(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> dl_community::concierge::ConciergeDmDelivery {
        use dl_community::concierge::ConciergeDmDelivery;

        match self
            .adapter
            .deliver_requested_reply_dm(user_id, &body)
            .await
        {
            Ok(delivery) => ConciergeDmDelivery::Sent {
                channel_id: delivery.channel_id,
                message_id: delivery.message_id,
            },
            Err(DmError::OptedOut) => ConciergeDmDelivery::OptedOut,
            Err(DmError::Discord { source, .. }) if is_discord_cannot_send_messages(&source) => {
                ConciergeDmDelivery::CannotSend50007
            }
            Err(err) => ConciergeDmDelivery::Failed(err.to_string()),
        }
    }

    async fn create_private_channel(
        &self,
        guild_id: u64,
        user_id: u64,
        extra_user_id: Option<u64>,
        category_id: u64,
        name: &str,
    ) -> Result<u64, String> {
        let bot_id = self.adapter.cache().current_user().id.get();
        let mut overwrites = vec![
            json!({ "id": guild_id.to_string(), "type": 0, "deny": "1024" }),
            json!({ "id": user_id.to_string(), "type": 1, "allow": "68608" }),
            json!({ "id": bot_id.to_string(), "type": 1, "allow": "68624" }),
        ];
        if let Some(extra_user_id) = extra_user_id.filter(|id| *id != user_id) {
            overwrites.insert(
                2,
                json!({ "id": extra_user_id.to_string(), "type": 1, "allow": "68608" }),
            );
        }
        let body = json!({
            "name": name,
            "type": 0,
            "parent_id": category_id.to_string(),
            "topic": if extra_user_id.is_none() {
                Some(format!("{CONCIERGE_OWNER_TOPIC_PREFIX}{user_id}"))
            } else {
                None
            },
            "permission_overwrites": overwrites,
        });
        let Some(body) = body.as_object() else {
            return Err("invalid channel body".to_string());
        };
        self.adapter
            .rest(|http| {
                http.create_channel(GuildId::new(guild_id), body, Some("Concierge Fallback"))
            })
            .await
            .map(|channel| channel.id.get())
            .map_err(|err| err.to_string())
    }

    async fn role_member_ids(&self, guild_id: u64, role_id: u64) -> Result<Vec<u64>, String> {
        let guild = GuildId::new(guild_id);
        let role = RoleId::new(role_id);
        if let Some(cached) = self.adapter.cache().guild(guild) {
            let ids = cached
                .members
                .values()
                .filter(|member| member.roles.contains(&role))
                .map(|member| member.user.id.get())
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                return Ok(ids);
            }
        }

        let mut after = None;
        let mut ids = Vec::new();
        loop {
            let page = self
                .adapter
                .rest(|http| http.get_guild_members(guild, Some(1000), after))
                .await
                .map_err(|err| err.to_string())?;
            if page.is_empty() {
                break;
            }
            let next = page.last().map(|member| member.user.id.get());
            if next <= after {
                return Err("Discord-Mitgliederliste bewegt sich nicht weiter".to_string());
            }
            after = next;
            let page_len = page.len();
            ids.extend(
                page.into_iter()
                    .filter(|member| member.roles.contains(&role))
                    .map(|member| member.user.id.get()),
            );
            if page_len < 1000 {
                break;
            }
        }
        Ok(ids)
    }

    async fn private_channel_owned_by_user(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
        category_id: u64,
    ) -> bool {
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return false;
        };
        let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
            return false;
        };
        let bot_id = self.adapter.cache().current_user().id.get();
        let expected_topic = format!("{CONCIERGE_OWNER_TOPIC_PREFIX}{user_id}");
        channel.parent_id == Some(ChannelId::new(category_id))
            && channel.topic.as_deref() == Some(expected_topic.as_str())
            && private_channel_overwrites_are_owner_only(
                guild_id,
                user_id,
                bot_id,
                &channel.permission_overwrites,
            )
    }

    async fn send_channel_v2(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn set_channel_read_only(
        &self,
        channel_id: u64,
        member_ids: &[u64],
    ) -> Result<(), String> {
        let channel = ChannelId::new(channel_id);
        for member_id in member_ids {
            self.adapter
                .rest(|http| {
                    channel.create_permission(
                        http,
                        serenity::all::PermissionOverwrite {
                            allow: Permissions::from_bits_truncate(1024 | 65536),
                            deny: Permissions::from_bits_truncate(2048 | (1 << 38)),
                            kind: PermissionOverwriteType::Member(UserId::new(*member_id)),
                        },
                    )
                })
                .await
                .map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    async fn send_channel_text(&self, channel_id: u64, content: &str) -> Result<u64, String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn delete_channel(&self, channel_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_channel(
                    ChannelId::new(channel_id),
                    Some("Concierge-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_channel_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("Concierge-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn add_reaction(&self, channel_id: u64, message_id: u64, emoji: &str) {
        let reaction = ReactionType::Unicode(emoji.to_string());
        if let Err(err) = self
            .adapter
            .rest(|http| {
                http.create_reaction(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &reaction,
                )
            })
            .await
        {
            tracing::warn!(%err, channel_id, message_id, emoji, "Concierge-Reaktion fehlgeschlagen");
        }
    }

    async fn remove_reaction(&self, channel_id: u64, message_id: u64, emoji: &str) {
        let reaction = ReactionType::Unicode(emoji.to_string());
        match self
            .adapter
            .rest(|http| {
                http.delete_reaction_me(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &reaction,
                )
            })
            .await
        {
            Ok(()) => {}
            Err(err) if is_message_not_found(&err) => {}
            Err(err) => {
                tracing::warn!(%err, channel_id, message_id, emoji, "Concierge-Reaktion konnte nicht entfernt werden");
            }
        }
    }

    async fn send_typing(&self, channel_id: u64) {
        if let Err(err) = self
            .adapter
            .rest(|http| http.broadcast_typing(ChannelId::new(channel_id)))
            .await
        {
            tracing::debug!(%err, channel_id, "Concierge-Tippanzeige fehlgeschlagen");
        }
    }

    async fn reply_to_message(
        &self,
        channel_id: u64,
        message_id: u64,
        content: &str,
        allowed_role_id: Option<u64>,
    ) -> Result<u64, String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert(
            "message_reference".into(),
            json!({ "channel_id": channel_id.to_string(), "message_id": message_id.to_string() }),
        );
        body.insert(
            "allowed_mentions".into(),
            allowed_role_id.map_or_else(
                || json!({ "parse": [], "replied_user": false }),
                |role_id| {
                    json!({
                        "parse": [],
                        "roles": [role_id.to_string()],
                        "replied_user": false
                    })
                },
            ),
        );
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_channel_v2(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn pin_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.pin_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("Paten-Leitfaden"),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn pinned_message(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<Option<bool>, String> {
        match self
            .adapter
            .rest(|http| ChannelId::new(channel_id).message(http, MessageId::new(message_id)))
            .await
        {
            Ok(message) => Ok(Some(message.pinned)),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Ok(None)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn existing_pate_request_cards(
        &self,
    ) -> Result<Vec<dl_community::concierge::LegacyPateRequestMessage>, String> {
        fn collect_user_ids(value: &Value, user_ids: &mut HashSet<u64>) {
            match value {
                Value::Object(object) => {
                    if let Some(custom_id) = object.get("custom_id").and_then(Value::as_str) {
                        if let Some(raw_user_id) = custom_id.strip_prefix("concierge:pate:claim:") {
                            if let Ok(user_id) = raw_user_id.parse() {
                                user_ids.insert(user_id);
                            }
                        }
                    }
                    for child in object.values() {
                        collect_user_ids(child, user_ids);
                    }
                }
                Value::Array(array) => {
                    for child in array {
                        collect_user_ids(child, user_ids);
                    }
                }
                _ => {}
            }
        }

        let mut before = None;
        let mut requests = Vec::new();
        loop {
            let mut pagination = GetMessages::new().limit(100);
            if let Some(message_id) = before {
                pagination = pagination.before(MessageId::new(message_id));
            }
            let messages = self
                .adapter
                .rest(|http| {
                    ChannelId::new(dl_community::concierge::PATE_REQUEST_CHANNEL_ID)
                        .messages(http, pagination)
                })
                .await
                .map_err(|err| err.to_string())?;
            if messages.is_empty() {
                break;
            }
            for message in &messages {
                let components =
                    serde_json::to_value(&message.components).map_err(|err| err.to_string())?;
                let mut user_ids = HashSet::new();
                collect_user_ids(&components, &mut user_ids);
                let Some(created_at) =
                    chrono::DateTime::from_timestamp(message.timestamp.unix_timestamp(), 0)
                else {
                    continue;
                };
                for user_id in user_ids {
                    requests.push(dl_community::concierge::LegacyPateRequestMessage {
                        user_id,
                        message_id: message.id.get(),
                        created_at,
                    });
                }
            }
            let oldest = messages.iter().map(|message| message.id.get()).min();
            if oldest == before {
                return Err("Discord-Verlauf im Patenkanal bewegt sich nicht weiter".to_string());
            }
            before = oldest;
            if messages.len() < 100 {
                break;
            }
        }
        Ok(requests)
    }
}

fn coach_ids_of<'a>(members: impl Iterator<Item = &'a serenity::all::Member>) -> Vec<u64> {
    use dl_community::coaching_requests::{COACH_ROLE_ID, OWNER_EXCLUDE_ID};
    members
        .filter(|m| {
            !m.user.bot
                && m.user.id.get() != OWNER_EXCLUDE_ID
                && m.roles.iter().any(|r| r.get() == COACH_ROLE_ID)
        })
        .map(|m| m.user.id.get())
        .collect()
}

fn member_cache_complete(cached: usize, member_count: u64) -> bool {
    member_count > 0 && u64::try_from(cached).is_ok_and(|cached| cached >= member_count)
}

fn unknown_member_as_done(err: serenity::Error) -> Result<(), String> {
    if crate::coaching_seam::discord_code(&err) == Some(crate::coaching_seam::UNKNOWN_MEMBER) {
        return Ok(());
    }
    Err(err.to_string())
}

pub struct CoachingReqGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub uploader: crate::coaching_seam::CardUploader,
    pub recipients: crate::coaching_seam::RecipientPolicy,
    pub website: Option<Arc<dl_community::coaching::WebsiteClient>>,
    pub precheck_timeout: Duration,
    pub takeaway_reminder_enabled: bool,
    pub future_only_delivery_required: bool,
}

#[async_trait::async_trait]
impl dl_community::coaching_requests::CoachingPort for CoachingReqGlue {
    fn takeaway_reminder_enabled(&self) -> bool {
        self.takeaway_reminder_enabled
    }

    fn future_only_delivery_required(&self) -> bool {
        self.future_only_delivery_required
    }

    async fn post_panel(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.recipients.posts_allowed()?;
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_panel(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        self.recipients.posts_allowed()?;
        match self
            .adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
        {
            Ok(_) => Ok(true),
            Err(err) if is_message_not_found(&err) => Ok(false),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn coach_member_ids(&self, guild_id: u64) -> Result<Vec<u64>, String> {
        let cached: Option<Vec<u64>> = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .filter(|g| member_cache_complete(g.members.len(), g.member_count))
            .map(|g| coach_ids_of(g.members.values()));
        if let Some(ids) = cached {
            return Ok(ids);
        }
        let members = crate::discord_pages::fetch_all_guild_members(
            &self.adapter.http,
            GuildId::new(guild_id),
            crate::discord_pages::discord_call_timeout(),
        )
        .await?;
        Ok(coach_ids_of(members.iter()))
    }

    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String> {
        let cached: Option<Vec<u64>> =
            self.adapter
                .cache()
                .guild(GuildId::new(guild_id))
                .and_then(|g| {
                    g.members
                        .get(&UserId::new(user_id))
                        .map(|m| m.roles.iter().map(|r| r.get()).collect())
                });
        if let Some(roles) = cached {
            return Ok(roles);
        }
        match self
            .adapter
            .rest(|http| http.get_member(GuildId::new(guild_id), UserId::new(user_id)))
            .await
        {
            Ok(member) => Ok(member.roles.iter().map(|r| r.get()).collect()),
            Err(err) => unknown_member_as_done(err).map(|()| Vec::new()),
        }
    }

    async fn member_display_name(&self, guild_id: u64, user_id: u64) -> String {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members
                    .get(&UserId::new(user_id))
                    .map(|m| m.display_name().to_string())
            })
            .unwrap_or_else(|| format!("User {user_id}"))
    }

    async fn member_is_admin(&self, guild_id: u64, user_id: u64) -> bool {
        cached_member_is_admin(&self.adapter, guild_id, user_id)
    }

    async fn edit_request_message(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.restrict_legacy(&mut body);
        self.uploader
            .edit(channel_id, message_id, &body, files)
            .await
    }

    async fn send_channel_text(
        &self,
        channel_id: u64,
        content: &str,
    ) -> Result<dl_community::coaching_requests::ChannelTextOutcome, String> {
        use dl_community::coaching_requests::ChannelTextOutcome;
        self.recipients.posts_allowed()?;
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
        self.recipients.restrict_legacy(&mut body);
        match self.adapter.send_raw_bounded_typed(channel_id, &body).await {
            Ok(_) => Ok(ChannelTextOutcome::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Coaching: Channel-Hinweis unklar zugestellt");
                        Ok(ChannelTextOutcome::Uncertain)
                    }
                }
            }
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        content: &str,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        let outcome = crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, DmIntent::Proactive("coaching_request"), &body)
                .await,
        );
        if let Err(err) = &outcome {
            tracing::warn!(%err, user_id, "Coaching: DM konnte nicht zugestellt werden");
        }
        outcome
    }

    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => unknown_member_as_done(err),
        }
    }

    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.remove_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) => unknown_member_as_done(err),
        }
    }

    async fn voice_state_known(&self, guild_id: u64) -> bool {
        self.adapter.voice_cache_ready(guild_id)
    }

    async fn member_voice_channel_in_category(
        &self,
        guild_id: u64,
        user_id: u64,
        category_id: u64,
    ) -> Option<u64> {
        let guild = self.adapter.cache().guild(GuildId::new(guild_id))?;
        let channel_id = guild.voice_states.get(&UserId::new(user_id))?.channel_id?;
        let parent = guild.channels.get(&channel_id)?.parent_id?;
        (parent.get() == category_id).then(|| channel_id.get())
    }

    async fn send_dm_embed(
        &self,
        user_id: u64,
        embed: serde_json::Value,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, DmIntent::Proactive("coaching_survey"), &body)
                .await,
        )
    }

    async fn post_card(
        &self,
        channel_id: u64,
        request_id: i32,
        cycle: i32,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
        mention_users: Vec<u64>,
    ) -> Result<(u64, u64), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        let body = crate::coaching_seam::with_card_nonce(
            body,
            crate::coaching_seam::card_nonce(request_id, cycle),
        );
        let message_id = self.uploader.post(channel_id, &body, files).await?;
        Ok((channel_id, message_id))
    }

    async fn edit_card(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &[]);
        self.uploader
            .edit(channel_id, message_id, &body, files)
            .await
    }

    async fn post_message(
        &self,
        channel_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        files: Vec<dl_community::coaching_requests::RequestAttachment>,
        mention_users: Vec<u64>,
    ) -> Result<dl_community::coaching_requests::ChannelTextOutcome, String> {
        use dl_community::coaching_requests::ChannelTextOutcome;
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        let mut files = files.into_iter();
        let file = files.next();
        if files.next().is_some() {
            return Err("Coaching: Channel-Nachricht mit mehr als einer Datei".to_string());
        }
        let sent = match file {
            Some(file) => {
                let attachment =
                    serenity::builder::CreateAttachment::bytes(file.bytes, file.filename);
                self.adapter
                    .send_raw_with_file_typed(channel_id, &body, attachment)
                    .await
            }
            None => self.adapter.send_raw_bounded_typed(channel_id, &body).await,
        };
        match sent {
            Ok(_) => Ok(ChannelTextOutcome::Sent),
            Err(err) => {
                let err = DmError::send_message(*err);
                match err.failure_kind() {
                    DmFailureKind::NotSent => Err(err.to_string()),
                    DmFailureKind::Unclear => {
                        tracing::warn!(%err, channel_id, "Coaching: Channel-Nachricht unklar zugestellt");
                        Ok(ChannelTextOutcome::Uncertain)
                    }
                }
            }
        }
    }

    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, not_before).await
    }

    async fn find_created_threads(
        &self,
        guild_id: u64,
        parent_id: u64,
        name: &str,
        not_before: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Vec<u64>, String> {
        let bot_id = self.adapter.resolve_bot_user_id().await?;
        let request = serenity::http::Request::new(
            serenity::http::Route::GuildThreadsActive {
                guild_id: GuildId::new(guild_id),
            },
            serenity::http::LightMethod::Get,
        );
        let active: serde_json::Value = self
            .adapter
            .rest(|http| http.fire(request))
            .await
            .map_err(|err| format!("Aktive Threads nicht lesbar: {err}"))?;
        crate::coaching_seam::own_threads_named(
            &active,
            bot_id,
            parent_id,
            name,
            crate::coaching_seam::snowflake_floor(not_before),
        )
    }

    async fn edit_message(
        &self,
        channel_id: u64,
        message_id: u64,
        mut body: serde_json::Map<String, serde_json::Value>,
        mention_users: Vec<u64>,
    ) -> Result<(), String> {
        self.recipients.posts_allowed()?;
        self.recipients.apply_mentions(&mut body, &mention_users);
        self.adapter
            .rest(|http| {
                http.edit_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    &body,
                    Vec::new(),
                )
            })
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(ChannelId::new(channel_id), MessageId::new(message_id), None)
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(
                    crate::coaching_seam::discord_code(&err),
                    Some(
                        crate::coaching_seam::UNKNOWN_MESSAGE
                            | crate::coaching_seam::UNKNOWN_CHANNEL
                    )
                ) =>
            {
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn delete_thread(&self, thread_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| http.get_channel(ChannelId::new(thread_id)))
            .await
        {
            Ok(serenity::all::Channel::Guild(channel)) if is_thread_kind(channel.kind) => {}
            Ok(_) => {
                tracing::error!(thread_id, "Löschziel ist kein Thread und bleibt bestehen");
                return Ok(());
            }
            Err(err) if is_channel_not_found(&err) => return Ok(()),
            Err(err) => return Err(err.to_string()),
        }
        match self
            .adapter
            .rest(|http| {
                http.delete_channel(ChannelId::new(thread_id), Some("Datenlöschung Coaching"))
            })
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if is_channel_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn create_thread(&self, channel_id: u64, name: &str) -> Result<u64, String> {
        self.recipients.posts_allowed()?;
        let body = json!({ "name": name, "type": 11, "auto_archive_duration": 10080 });
        self.adapter
            .rest(|http| http.create_thread(ChannelId::new(channel_id), &body, None))
            .await
            .map(|thread| thread.id.get())
            .map_err(|err| err.to_string())
    }

    async fn thread_exists(&self, thread_id: u64) -> Result<bool, String> {
        match self
            .adapter
            .rest(|http| http.get_channel(ChannelId::new(thread_id)))
            .await
        {
            Ok(serenity::all::Channel::Guild(channel)) => Ok(channel.thread_metadata.is_some()),
            Ok(_) => Ok(false),
            Err(err)
                if crate::coaching_seam::discord_code(&err)
                    == Some(crate::coaching_seam::UNKNOWN_CHANNEL) =>
            {
                Ok(false)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn lock_and_archive_thread(&self, thread_id: u64) -> Result<(), String> {
        let body = json!({ "archived": true, "locked": true });
        match self
            .adapter
            .rest(|http| http.edit_thread(ChannelId::new(thread_id), &body, None))
            .await
        {
            Ok(_) => Ok(()),
            Err(err)
                if crate::coaching_seam::discord_code(&err)
                    == Some(crate::coaching_seam::UNKNOWN_CHANNEL) =>
            {
                Ok(())
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn unarchive_thread(&self, thread_id: u64) -> Result<(), String> {
        let body = json!({ "archived": false, "locked": false });
        self.adapter
            .rest(|http| http.edit_thread(ChannelId::new(thread_id), &body, None))
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn send_dm_message(
        &self,
        user_id: u64,
        intent: dl_community::coaching_requests::CoachingDmIntent,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<dl_community::coaching_requests::DmOutcome, String> {
        if !self.recipients.dm_allowed(user_id) {
            return Ok(dl_community::coaching_requests::DmOutcome::Suppressed);
        }
        crate::coaching_seam::dm_outcome(
            self.adapter
                .deliver_dm(user_id, crate::coaching_seam::gate_intent(intent), &body)
                .await,
        )
    }

    async fn member_name(&self, guild_id: u64, user_id: u64) -> Result<Option<String>, String> {
        let cached = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members
                    .get(&UserId::new(user_id))
                    .map(|m| m.display_name().to_string())
            });
        if cached.is_some() {
            return Ok(cached);
        }
        match self
            .adapter
            .rest(|http| http.get_member(GuildId::new(guild_id), UserId::new(user_id)))
            .await
        {
            Ok(member) => Ok(Some(member.display_name().to_string())),
            Err(err)
                if matches!(
                    crate::coaching_seam::discord_code(&err),
                    Some(crate::coaching_seam::UNKNOWN_MEMBER | crate::coaching_seam::UNKNOWN_USER)
                ) =>
            {
                Ok(None)
            }
            Err(err) => Err(err.to_string()),
        }
    }

    async fn precheck(
        &self,
        bot_request_id: i32,
    ) -> Option<dl_community::coaching_requests::PrecheckSummary> {
        self.website
            .as_ref()?
            .precheck(bot_request_id, self.precheck_timeout)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::member_cache_complete;
    use super::model_from_lookup;
    use super::CoachingGlue;
    use super::CoachingReqGlue;
    use super::ConciergeGlue;
    use crate::wiring::tests::setup_dm_gate_db;
    use crate::wiring::tests::StagedDmSimulator;
    use dl_discord::DiscordAdapter;
    use serde_json::json;
    use serde_json::Map;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn modellwahl_bleibt_an_der_bisherigen_env() {
        let vars = HashMap::from([
            (
                "TURNIER_AI_MODEL".to_string(),
                "gpt-eigenes-turniermodell".to_string(),
            ),
            ("MOD_TEXT_ANALYZE_MODEL".to_string(), "  ".to_string()),
        ]);
        let lookup = |key: &str| vars.get(key).cloned();

        assert_eq!(
            model_from_lookup(lookup, "TURNIER_AI_MODEL", dl_ai::DEFAULT_OPENAI_MODEL),
            "gpt-eigenes-turniermodell"
        );
        assert_eq!(
            model_from_lookup(
                lookup,
                "MOD_TEXT_ANALYZE_MODEL",
                dl_ai::DEFAULT_FIREWORKS_MODEL
            ),
            dl_ai::DEFAULT_FIREWORKS_MODEL,
            "leere Werte dürfen nicht als Modellname durchgehen"
        );
        assert_eq!(
            model_from_lookup(lookup, "MOD_VERIFY_MODEL", dl_ai::DEFAULT_OPENAI_MODEL),
            dl_ai::DEFAULT_OPENAI_MODEL
        );
    }

    #[test]
    fn coach_member_cache_counts_only_when_complete() {
        assert!(member_cache_complete(10, 10));
        assert!(!member_cache_complete(3, 10));
        assert!(!member_cache_complete(0, 0));
    }

    #[tokio::test]
    async fn concierge_send_without_connection_is_not_sent_and_stays_retryable() {
        use dl_community::concierge::{ChannelDelivery, ConciergePort};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener address");
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        let glue = ConciergeGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        assert!(matches!(
            glue.send_channel_once(42, Map::new()).await,
            Ok(ChannelDelivery::Unclear)
        ));
        drop(listener);
        assert!(glue.send_channel_once(42, Map::new()).await.is_err());
    }

    #[tokio::test]
    async fn concierge_startup_discord_calls_end_at_call_limit() {
        use dl_community::concierge::ConciergePort;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind stalling listener");
        let addr = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });

        let call_limit = Duration::from_millis(120);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let glue = ConciergeGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };
        let mut body = Map::new();
        body.insert("content".into(), json!("ping"));

        let pinned = tokio::time::timeout(guard, glue.pinned_message(42, 55))
            .await
            .expect("pinned_message finished within guard");
        let cards = tokio::time::timeout(guard, glue.existing_pate_request_cards())
            .await
            .expect("existing_pate_request_cards finished within guard");
        let roles = tokio::time::timeout(guard, glue.role_member_ids(7, 9))
            .await
            .expect("role_member_ids finished within guard");
        let send = tokio::time::timeout(guard, glue.send_channel_text(42, "ping"))
            .await
            .expect("send_channel_text finished within guard");
        let edit = tokio::time::timeout(guard, glue.edit_channel_v2(42, 55, body))
            .await
            .expect("edit_channel_v2 finished within guard");
        let pin = tokio::time::timeout(guard, glue.pin_message(42, 55))
            .await
            .expect("pin_message finished within guard");
        server.abort();

        for error in [
            pinned.err(),
            cards.err(),
            roles.err(),
            send.err(),
            edit.err(),
            pin.err(),
        ] {
            assert!(
                error
                    .as_deref()
                    .is_some_and(|msg| msg.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)),
                "unexpected result: {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn coach_members_fetch_fallback_returns_empty_on_later_page_timeout() {
        use dl_community::coaching::CoachingPort;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let app = axum::Router::new().route(
            "/api/v10/guilds/{guild}/members",
            axum::routing::get(move || {
                let seen = seen.clone();
                async move {
                    if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                        let page: Vec<Value> = (1_u64..=1000)
                            .map(|id| crate::discord_pages::member_fixture(id, &["77"]))
                            .collect();
                        axum::Json(Value::Array(page))
                    } else {
                        std::future::pending::<axum::Json<Value>>().await
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coach mock");
        let addr = listener.local_addr().expect("coach mock addr");
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("serve coach mock");
        });

        let call_limit = Duration::from_millis(150);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let glue = CoachingGlue {
            adapter,
            guild_id: 1,
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
        };
        let result = tokio::time::timeout(guard, glue.coach_members_fetch_fallback(77))
            .await
            .expect("coach fallback finished within guard");
        server.abort();

        assert!(result.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn coaching_writes_end_at_the_call_limit() {
        use axum::{routing::post, Json, Router};
        use dl_community::coaching_requests::{ChannelTextOutcome, CoachingPort};

        let slow_reply = Duration::from_secs(30);
        let app = Router::new()
            .route(
                "/api/v10/channels/42/threads",
                post(move || async move {
                    tokio::time::sleep(slow_reply).await;
                    Json(json!({
                        "id": "777",
                        "type": 11,
                        "guild_id": "1",
                        "name": "coaching-thread",
                        "parent_id": "42",
                        "message_count": 0,
                        "member_count": 1,
                        "thread_metadata": {
                            "archived": false,
                            "auto_archive_duration": 10080,
                            "archive_timestamp": "2026-12-27T00:00:00+00:00",
                            "locked": false
                        }
                    }))
                }),
            )
            .route(
                "/api/v10/channels/42/messages",
                post(move || async move { tokio::time::sleep(slow_reply).await }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coaching thread mock");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve coaching thread mock");
        });

        let call_limit = Duration::from_millis(80);
        let guard = Duration::from_secs(5);
        let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
        let coaching_glue = CoachingReqGlue {
            adapter,
            uploader: crate::coaching_seam::CardUploader {
                client: reqwest::Client::new(),
                token: "test".to_string(),
            },
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
            website: None,
            precheck_timeout: call_limit,
            takeaway_reminder_enabled: false,
            future_only_delivery_required: false,
        };

        let created = tokio::time::timeout(guard, coaching_glue.create_thread(42, "Coaching"))
            .await
            .expect("create_thread finished within guard");
        let panel = tokio::time::timeout(
            guard,
            coaching_glue.post_message(42, serde_json::Map::new(), Vec::new(), Vec::new()),
        )
        .await
        .expect("post_message finished within guard");
        let card = tokio::time::timeout(
            guard,
            coaching_glue.post_message(
                42,
                serde_json::Map::new(),
                dl_community::coaching_requests::request_banner_attachments(),
                Vec::new(),
            ),
        )
        .await
        .expect("post_message with file finished within guard");
        let notice = tokio::time::timeout(guard, coaching_glue.send_channel_text(42, "Hinweis"))
            .await
            .expect("send_channel_text finished within guard");
        server.abort();

        assert!(created.is_err());
        assert_eq!(panel, Ok(ChannelTextOutcome::Uncertain));
        assert_eq!(card, Ok(ChannelTextOutcome::Uncertain));
        assert_eq!(notice, Ok(ChannelTextOutcome::Uncertain));
    }

    #[tokio::test]
    async fn coaching_card_upload_names_the_file_like_its_reference() {
        use dl_community::coaching_requests::CoachingPort;
        let bodies: Arc<std::sync::Mutex<Vec<Vec<u8>>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let seen = seen.clone();
            async move {
                seen.lock().expect("bodies lock").push(body.to_vec());
                (
                    axum::http::StatusCode::FORBIDDEN,
                    axum::Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                )
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind coaching card mock");
        let addr = listener.local_addr().expect("local addr");
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("serve coaching card mock");
        });
        let limit = Duration::from_secs(5);
        let glue = CoachingReqGlue {
            adapter: DiscordAdapter::local_simulator_with_timeout(addr, limit),
            uploader: crate::coaching_seam::CardUploader {
                client: reqwest::Client::new(),
                token: "test".to_string(),
            },
            recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
            website: None,
            precheck_timeout: limit,
            takeaway_reminder_enabled: false,
            future_only_delivery_required: false,
        };
        let mut body = serde_json::Map::new();
        body.insert("flags".into(), json!(32768));

        let refused = glue
            .post_message(
                42,
                body,
                dl_community::coaching_requests::request_banner_attachments(),
                Vec::new(),
            )
            .await;
        server.abort();

        assert!(refused.is_err(), "{refused:?}");
        let bodies = bodies.lock().expect("bodies lock");
        assert_eq!(bodies.len(), 1);
        let wire = String::from_utf8_lossy(&bodies[0]);
        assert!(wire.contains("name=\"files[0]\""));
        assert!(wire.contains(dl_community::coaching_requests::REQUEST_BANNER_FILENAME));
        assert!(wire.contains("name=\"payload_json\""));
        assert!(wire.contains("32768"));
    }

    #[tokio::test]
    async fn coaching_notification_unclear_send_acks_and_unopened_retries() {
        use dl_community::coaching::{CoachingPlatformClient, CoachingSync};

        const USER_UNCLEAR: u64 = 9401;
        const USER_UNOPENED: u64 = 9402;

        struct QueuePlatformClient {
            pending: tokio::sync::Mutex<Vec<Value>>,
            acked: tokio::sync::Mutex<Vec<Value>>,
        }

        #[async_trait::async_trait]
        impl CoachingPlatformClient for QueuePlatformClient {
            async fn sync_coaches(&self, _coaches: &[Value]) -> bool {
                true
            }
            async fn due_notifications(&self) -> Vec<Value> {
                self.pending.lock().await.clone()
            }
            async fn ack_notifications(&self, items: &[Value]) -> bool {
                let mut pending = self.pending.lock().await;
                let mut acked = self.acked.lock().await;
                for item in items {
                    pending.retain(|candidate| candidate != item);
                    acked.push(item.clone());
                }
                true
            }
            async fn ack_request_created_notifications(&self, _request_ids: &[String]) -> bool {
                true
            }
        }

        let db = setup_dm_gate_db().await;
        let sim = StagedDmSimulator::start(&[USER_UNOPENED], &[USER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());

        let client = Arc::new(QueuePlatformClient {
            pending: tokio::sync::Mutex::new(vec![
                json!({
                    "id": 1,
                    "type": "reminder",
                    "discord_user_id": USER_UNCLEAR,
                    "coach_display": "CoachA",
                    "scheduled_at": "2026-12-30T18:00:00Z",
                }),
                json!({
                    "id": 2,
                    "type": "reminder",
                    "discord_user_id": USER_UNOPENED,
                    "coach_display": "CoachB",
                    "scheduled_at": "2026-12-30T18:00:00Z",
                }),
            ]),
            acked: tokio::sync::Mutex::new(Vec::new()),
        });
        let recipients =
            crate::coaching_seam::RecipientPolicy::new(Some(vec![USER_UNCLEAR, USER_UNOPENED]));

        let sync_first = CoachingSync {
            client: client.clone(),
            port: Arc::new(CoachingGlue {
                adapter: adapter.clone(),
                guild_id: 1,
                recipients: recipients.clone(),
            }),
            request_sink: None,
        };
        sync_first.process_notifications().await;

        assert_eq!(sim.send_count(USER_UNCLEAR), 1);
        assert_eq!(sim.send_count(USER_UNOPENED), 0);
        assert_eq!(
            client.acked.lock().await.len(),
            1,
            "unclear coaching notification must be acknowledged"
        );
        assert_eq!(
            client.pending.lock().await.len(),
            1,
            "unopened coaching notification must remain pending"
        );

        let sync_restarted = CoachingSync {
            client: client.clone(),
            port: Arc::new(CoachingGlue {
                adapter,
                guild_id: 1,
                recipients,
            }),
            request_sink: None,
        };
        sync_restarted.process_notifications().await;

        assert_eq!(
            sim.send_count(USER_UNCLEAR),
            1,
            "unclear coaching notification must not repeat on second pass"
        );
        assert_eq!(
            sim.send_count(USER_UNOPENED),
            1,
            "unopened coaching notification must retry and deliver once"
        );
        assert!(client.pending.lock().await.is_empty());
        assert_eq!(client.acked.lock().await.len(), 2);

        sim.abort();
    }

    #[tokio::test]
    async fn coaching_survey_embed_unclear_send_stops_and_unopened_retries() {
        use dl_community::coaching_requests::{activate_future_only, CoachingRequests};
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist, CoachingRecipientMode, CommunityOptions,
        };

        const PLAYER_UNCLEAR: u64 = 9501;
        const PLAYER_UNOPENED: u64 = 9502;

        let db = setup_dm_gate_db().await;
        assert!(activate_future_only(db.pool()).await.expect("activate"));
        sqlx::query(
            "UPDATE coaching.launch_steps SET started_at = now() - INTERVAL '2 hours', done_at = now() - INTERVAL '2 hours'",
        )
        .execute(db.pool())
        .await
        .expect("backdate launch anchor");

        for (req_id, session_id, user_id) in [
            (9501_i32, "sess-survey-unclear", PLAYER_UNCLEAR as i64),
            (9502_i32, "sess-survey-unopened", PLAYER_UNOPENED as i64),
        ] {
            sqlx::query(
                r#"
                INSERT INTO coaching.requests(
                    request_uid, bot_request_id, discord_user_id, discord_username,
                    rank, subrank, hero, status, created_at
                )
                VALUES (
                    $1, $2, $3, 'player',
                    'Oracle 3', '3', 'Haze', 'completed',
                    now() - INTERVAL '1 hour'
                )
                "#,
            )
            .bind(format!("uid-{req_id}"))
            .bind(req_id)
            .bind(user_id)
            .execute(db.pool())
            .await
            .expect("seed request");
            sqlx::query(
                r#"
                INSERT INTO coaching.sessions(
                    id, bot_request_id, discord_user_id, status, end_reason, created_at,
                    completed_at, reward_role_granted_at, reward_role_expires_at
                )
                VALUES (
                    $1, $2, $3, 'completed', 'completed',
                    now() - INTERVAL '1 hour',
                    now() - INTERVAL '10 minutes',
                    now() - INTERVAL '10 minutes',
                    now() + INTERVAL '7 days'
                )
                "#,
            )
            .bind(session_id)
            .bind(req_id)
            .bind(user_id)
            .execute(db.pool())
            .await
            .expect("seed session");
        }

        let sim = StagedDmSimulator::start(&[PLAYER_UNOPENED], &[PLAYER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let options = CommunityOptions {
            coaching_recipient_allowlist: Some(CoachingRecipientAllowlist::Mode(
                CoachingRecipientMode::FutureOnly,
            )),
            ..CommunityOptions::default()
        };

        let glue_first = crate::coaching_seam::coaching_glue(adapter.clone(), &options, None, true)
            .expect("glue");
        let coaching_first =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_first), None, 1, None);
        coaching_first.run_deadline_tick().await;

        assert_eq!(sim.send_count(PLAYER_UNCLEAR), 1);
        assert_eq!(sim.send_count(PLAYER_UNOPENED), 0);
        let unclear_gave_up: bool = sqlx::query_scalar(
            "SELECT gave_up_at IS NOT NULL FROM coaching.effect_attempts WHERE effect = 'survey_dm' AND subject = 'sess-survey-unclear'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unclear gave_up");
        let unopened_gave_up: bool = sqlx::query_scalar(
            "SELECT gave_up_at IS NOT NULL FROM coaching.effect_attempts WHERE effect = 'survey_dm' AND subject = 'sess-survey-unopened'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unopened gave_up");
        assert!(
            unclear_gave_up,
            "unclear survey send must persist gave_up_at"
        );
        assert!(
            !unopened_gave_up,
            "unopened survey send must stay retryable"
        );

        sqlx::query(
            "UPDATE coaching.effect_attempts SET next_attempt_at = now() - INTERVAL '1 minute' WHERE effect = 'survey_dm'",
        )
        .execute(db.pool())
        .await
        .expect("make retry due");

        let glue_restarted =
            crate::coaching_seam::coaching_glue(adapter, &options, None, true).expect("glue");
        let coaching_restarted =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_restarted), None, 1, None);
        coaching_restarted.run_deadline_tick().await;

        assert_eq!(
            sim.send_count(PLAYER_UNCLEAR),
            1,
            "unclear survey DM must not repeat after restart"
        );
        assert_eq!(
            sim.send_count(PLAYER_UNOPENED),
            1,
            "unopened survey DM must retry and succeed"
        );
        let unopened_sent: bool = sqlx::query_scalar(
            "SELECT survey_sent_at IS NOT NULL FROM coaching.sessions WHERE id = 'sess-survey-unopened'",
        )
        .fetch_one(db.pool())
        .await
        .expect("unopened survey_sent_at");
        assert!(unopened_sent);

        sim.abort();
    }

    #[tokio::test]
    async fn coaching_welcome_dm_unclear_send_keeps_marker_and_unopened_retries() {
        use dl_community::coaching_requests::{activate_future_only, CoachingRequests};
        use dl_core::runtime_config::{
            CoachingRecipientAllowlist, CoachingRecipientMode, CommunityOptions,
        };

        const COACH_UNCLEAR: u64 = 9601;
        const COACH_UNOPENED: u64 = 9602;

        let db = setup_dm_gate_db().await;
        assert!(activate_future_only(db.pool()).await.expect("activate"));

        let sim = StagedDmSimulator::start(&[COACH_UNOPENED], &[COACH_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let options = CommunityOptions {
            coaching_recipient_allowlist: Some(CoachingRecipientAllowlist::Mode(
                CoachingRecipientMode::FutureOnly,
            )),
            ..CommunityOptions::default()
        };

        let glue_first = crate::coaching_seam::coaching_glue(adapter.clone(), &options, None, true)
            .expect("glue");
        let coaching_first =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_first), None, 1, None);
        coaching_first.on_coach_role_gained(COACH_UNCLEAR).await;
        coaching_first.on_coach_role_gained(COACH_UNOPENED).await;

        assert_eq!(sim.send_count(COACH_UNCLEAR), 1);
        assert_eq!(sim.send_count(COACH_UNOPENED), 0);
        let unclear_row: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNCLEAR.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unclear onboarding row");
        assert_eq!(unclear_row, (true, Some("sending".to_string())));

        let unopened_row: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNOPENED.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unopened onboarding row");
        assert_eq!(unopened_row, (false, None));

        let glue_restarted =
            crate::coaching_seam::coaching_glue(adapter, &options, None, true).expect("glue");
        let coaching_restarted =
            CoachingRequests::new(db.pool().clone(), Arc::new(glue_restarted), None, 1, None);
        coaching_restarted.on_coach_role_gained(COACH_UNCLEAR).await;
        coaching_restarted
            .on_coach_role_gained(COACH_UNOPENED)
            .await;

        assert_eq!(
            sim.send_count(COACH_UNCLEAR),
            1,
            "unclear welcome DM must not repeat after restart"
        );
        assert_eq!(
            sim.send_count(COACH_UNOPENED),
            1,
            "unopened welcome DM must retry and succeed"
        );
        assert!(sim.open_count(COACH_UNOPENED) >= 2);
        let unopened_after: (bool, Option<String>) = sqlx::query_as(
            "SELECT welcome_sent_at IS NOT NULL, welcome_channel FROM coaching.coach_onboarding WHERE coach_discord_id = $1",
        )
        .bind(COACH_UNOPENED.to_string())
        .fetch_one(db.pool())
        .await
        .expect("unopened onboarding row after retry");
        assert_eq!(unopened_after, (true, Some("dm".to_string())));

        sim.abort();
    }
}
