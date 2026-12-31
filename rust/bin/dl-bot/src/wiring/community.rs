use super::author_is_admin;
use super::brain::BrainAnswers;
use super::brain_answer_timeout;
use super::brain_v2_body;
use super::cached_channel_place;
use super::find_own_marked_message;
use super::is_channel_not_found;
use super::is_discord_cannot_send_messages;
use super::is_message_not_found;
use super::private_channel_overwrites_are_owner_only;
use super::steam::TwitchServices;
use super::voice::TempVoiceServices;
use super::Shared;
use crate::onboardglue;
use dl_community::concierge::CONCIERGE_OWNER_TOPIC_PREFIX;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::dm_gate::attach_optout_button;
use dl_discord::dm_gate::DmError;
use dl_discord::dm_gate::DmFailureKind;
use dl_discord::dm_gate::DmIntent;
use dl_discord::DiscordAdapter;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::MessageId;
use serenity::all::ReactionType;
use serenity::all::RoleId;
use serenity::all::UserId;
use serenity::http::HttpError;
use std::sync::Arc;

pub(crate) struct CommunityServices {
    feedback_hub: Arc<dl_community::feedback_hub::FeedbackHub>,
    streamer_suggestions: Arc<dl_community::streamer_suggest::StreamerSuggestions>,
    leave_survey: Arc<dl_community::leave_survey::LeaveSurvey>,
    retention_port: Arc<dyn dl_community::retention::RetentionPort>,
}

pub(crate) fn build_reaction_roles(
    shared: &Shared,
) -> (
    Arc<dl_community::reaction_roles::ReactionRoleService>,
    Arc<dyn dl_community::reaction_roles::ReactionRolePort>,
) {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let reaction_role_port: Arc<dyn dl_community::reaction_roles::ReactionRolePort> =
        Arc::new(ReactionRoleGlue {
            adapter: adapter.clone(),
        });
    let reaction_roles = dl_community::reaction_roles::ReactionRoleService::new(
        central_pool.clone(),
        reaction_role_port.clone(),
    );
    (reaction_roles, reaction_role_port)
}

pub(crate) fn register_tags(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) -> Arc<dl_community::tags::TagService> {
    let Shared { central_pool, .. } = shared;
    // Tag-System (6/7): Single Source of Truth, von TempVoice-Filtern genutzt
    let tag_service = dl_community::tags::TagService::new(central_pool.clone());
    // /meine-tags-Selbstverwaltung (Slash + Select/Reset-Komponenten).
    dl_community::tags_ui::register(router, tag_service.clone());
    tag_service
}

pub(crate) async fn register_team_applications(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
) {
    let Shared {
        adapter,
        central_pool,
        repository_root,
        ..
    } = shared;
    let our_guild_id = shared.our_guild_id;
    // Team-Bewerbungen: öffentliches Components-V2-Panel, Modal-Aufnahme und
    // interne Beiträge in moderator-only. Der Streamer-Weg bleibt ein Website-Link.
    let team_applications = dl_community::team_applications::TeamApplications::new(
        central_pool.clone(),
        Arc::new(TeamApplicationGlue {
            adapter: adapter.clone(),
        }),
        our_guild_id,
        repository_root,
    );
    dl_community::team_applications::register(router, team_applications.clone());
    team_applications.ensure_panel().await;
    tokio::spawn(team_applications.clone().run_maintenance_loop());
}

pub(crate) fn register_faq(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    brain_answers: &BrainAnswers,
) -> Arc<dl_community::faq::FaqChat> {
    let Shared {
        adapter,
        central_pool,
        operating,
        ..
    } = shared;
    let BrainAnswers {
        community_brain, ..
    } = brain_answers;
    let asker_scope = brain_answers.asker_scope;
    let faq_port = Arc::new(FaqGlue {
        adapter: adapter.clone(),
        asker_scope,
    });
    let faq = dl_community::faq::FaqChat::brain_only(
        central_pool.clone(),
        faq_port,
        community_brain.clone(),
        brain_answer_timeout(&operating.runtime.ai),
    );
    dl_community::faq::register(router, faq.clone());
    faq
}

pub(crate) fn register_privacy(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge: &Arc<dl_community::concierge::Concierge>,
    twitch_services: &TwitchServices,
) -> Option<Arc<dl_community::scout_privacy::ReceiptKeys>> {
    let Shared { central_pool, .. } = shared;
    let TwitchServices { twitch_client, .. } = twitch_services;
    // Privacy-Oberflaeche: /datenschutz + /datenschutz-optin (Loeschung/Opt-in).
    // Nach erfolgreicher Loeschung wird auch der fluechtige Concierge-Zustand entfernt.
    let scout_receipt_keys = dl_core::token_snapshot::value("CCS_SCOUT_ACK_KEYS")
        .and_then(|value| {
            dl_community::scout_privacy::ReceiptKeys::from_protected_snapshot(value).ok()
        })
        .map(Arc::new);
    if scout_receipt_keys.is_none() {
        tracing::warn!("Scout receipt key unavailable; pending delivery retained");
    }
    dl_community::privacy_ui::register_with_scout_receipts(
        router,
        central_pool.clone(),
        shared.gate.home(),
        {
            let concierge = concierge.clone();
            Arc::new(move |user_id| concierge.clear_user_runtime(user_id))
        },
        twitch_client.clone(),
        scout_receipt_keys.clone(),
    );
    scout_receipt_keys
}

pub(crate) fn register_feedback(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    twitch_services: &TwitchServices,
) -> CommunityServices {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    let TwitchServices { twitch_client, .. } = twitch_services;
    // Anonymes Feedback (6) — Button + Modal; DM an den Empfänger.
    // !fhub-Panel-Post folgt mit der Prefix-Dispatch-Infra; persistente
    // custom_ids halten ein bereits gepostetes Panel über den Cutover hinweg.
    let feedback_hub = Arc::new(dl_community::feedback_hub::FeedbackHub {
        port: Arc::new(FeedbackGlue {
            adapter: adapter.clone(),
        }),
        pool: central_pool.clone(),
    });
    dl_community::feedback_hub::register(router, feedback_hub.clone());

    // Streamer vorschlagen (Paket F): Knopf am Clip-Panel, Weitergabe an den
    // Twitch-Bot über den vorhandenen internen API-Client; ohne Token wird nur
    // gespeichert und der Retry-Loop holt die Weitergabe später nach.
    let streamer_suggestions = dl_community::streamer_suggest::StreamerSuggestions::new(
        central_pool.clone(),
        twitch_client
            .clone()
            .map(|client| client as Arc<dyn dl_community::streamer_suggest::SuggestionForwarder>),
    );
    dl_community::streamer_suggest::register(router, streamer_suggestions.clone());

    // Leave-Survey (6) — Select/Modal brauchen den Router, Trigger ist gateway-gated
    let leave_survey = dl_community::leave_survey::LeaveSurvey::new(
        central_pool.clone(),
        Arc::new(SurveyGlue {
            adapter: adapter.clone(),
        }),
        "Deutsche Deadlock Community",
    );
    dl_community::leave_survey::register(router, leave_survey.clone());

    // Retention-Miss-You: Feedback-Button + -Modal der „Wir-vermissen-dich"-DM.
    // Der Port versorgt sowohl die Buttons als auch den gateway-gated Loop.
    let retention_port: Arc<dyn dl_community::retention::RetentionPort> = Arc::new(RetentionGlue {
        adapter: adapter.clone(),
    });
    dl_community::retention::register(router, central_pool.clone(), retention_port.clone());

    // Alt-Buttons bleiben klickbar (kein Rollen-Grant). Steam-Login bleibt.
    onboardglue::register(
        router,
        dl_bridges::steam::SteamBotClient::from_env(operating_value),
    );
    CommunityServices {
        feedback_hub,
        streamer_suggestions,
        leave_survey,
        retention_port,
    }
}

pub(crate) async fn start_tags(
    tag_service: &Arc<dl_community::tags::TagService>,
    tempvoice_services: &TempVoiceServices,
) {
    let TempVoiceServices { tempvoice, .. } = tempvoice_services;
    // Tag-Filter: Dienst anbinden + Ragebaiter-Sofort-Durchsetzung
    if let Err(err) = tag_service.rehydrate().await {
        tracing::warn!(%err, "Tags nicht lesbar, neuer Versuch folgt");
        tokio::spawn({
            let tags = tag_service.clone();
            let tempvoice = tempvoice.clone();
            async move {
                tags.load_until_ready().await;
                tempvoice.set_tag_service(tags).await;
                tempvoice.recheck_tag_filters().await;
            }
        });
    } else {
        tempvoice.set_tag_service(tag_service.clone()).await;
    }
    dl_community::tags::spawn_cleanup(tag_service.clone());
    dl_voice::tempvoice::engine::spawn_tag_listener(tempvoice.clone(), tag_service.clone());
}

pub(crate) fn start_website_invites(shared: &Shared) {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    // Website-Invites (5): permanente Codes je Unterseite sicherstellen
    let website_invites = dl_community::invites::WebsiteInvites {
        store: dl_community::invites::InviteStore {
            pool: central_pool.clone(),
        },
        port: Arc::new(InviteGlue {
            adapter: adapter.clone(),
        }),
        guild_id: 1289721245281292288,
        welcome_channel_id: dl_community::invites::DEFAULT_WELCOME_CHANNEL_ID,
    };
    tokio::spawn(async move {
        // kurz warten bis das Gateway steht (Invite-Liste braucht REST)
        tokio::time::sleep(std::time::Duration::from_secs(20)).await;
        website_invites.ensure_invites().await;
    });
}

pub(crate) fn start_retentions(shared: &Shared) {
    let Shared { central_pool, .. } = shared;
    let _rollback_artifact_retention =
        dl_community::privacy::spawn_rollback_artifact_retention(central_pool.clone());
    let _build_receipt_retention =
        dl_community::privacy::spawn_build_receipt_retention(central_pool.clone());
    let _moderation_content_retention =
        dl_community::privacy::spawn_moderation_content_retention(central_pool.clone());
}

pub(crate) fn start_community(
    shared: &Shared,
    community_services: &CommunityServices,
    twitch_services: &TwitchServices,
    scout_receipt_keys: &Option<Arc<dl_community::scout_privacy::ReceiptKeys>>,
    faq: &Arc<dl_community::faq::FaqChat>,
    brain_answers: &BrainAnswers,
) {
    let Shared {
        central_pool,
        dispatcher,
        ..
    } = shared;
    let CommunityServices {
        streamer_suggestions,
        leave_survey,
        retention_port,
        ..
    } = community_services;
    let TwitchServices { twitch_client, .. } = twitch_services;
    let BrainAnswers {
        brain_reply_owners, ..
    } = brain_answers;
    // Retention-Tracking (Daten-Layer): Voice-Join → user_retention_tracking
    // + 30-min avg_weekly_sessions-Sync (Quelle der Leave-Survey-Einstufung)
    // + stündlicher Miss-You-Check (Embed-DM an inaktive Stamm-User).
    dl_community::retention::spawn(
        dl_community::retention::RetentionTracker::new(central_pool.clone()),
        retention_port.clone(),
        dispatcher,
    );
    dl_community::leave_survey::spawn(leave_survey.clone(), dispatcher);
    let _streamer_suggest_retry = dl_community::streamer_suggest::spawn_with_privacy_receipts(
        streamer_suggestions.clone(),
        twitch_client.clone(),
        scout_receipt_keys.clone(),
    );
    dl_community::faq::spawn(faq.clone(), dispatcher, brain_reply_owners.clone());
}

pub(crate) fn start_invite_lounge(
    shared: &Shared,
    steam_client: &Arc<dl_bridges::steam::SteamBotClient>,
    brain_answers: &BrainAnswers,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let BrainAnswers {
        community_brain,
        brain_reply_owners,
        ..
    } = brain_answers;
    let _invite_lounge_watcher = dl_community::invite_lounge::spawn(
        central_pool.clone(),
        adapter.clone(),
        steam_client.clone(),
        community_brain.clone(),
        onboardglue::MAIN_GUILD_ID,
        dispatcher,
        brain_reply_owners.clone(),
    );
}

pub(crate) fn start_feedback_hub(shared: &Shared, community_services: &CommunityServices) {
    let Shared { dispatcher, .. } = shared;
    let CommunityServices { feedback_hub, .. } = community_services;
    // !fhub-Panel-Listener (Admin postet/editiert das Feedback-Panel)
    dl_community::feedback_hub::spawn(feedback_hub.clone(), dispatcher);
}

pub(crate) fn start_reaction_backfill(
    reaction_roles: &Arc<dl_community::reaction_roles::ReactionRoleService>,
) {
    let reaction_backfill = reaction_roles.clone();
    tokio::spawn(async move {
        if let Err(err) = reaction_backfill.run_pending_backfills().await {
            tracing::warn!(%err, "Reaction-Role-Backfill fehlgeschlagen");
        }
    });
}

fn is_user_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404 || response.error.code == 10013
    )
}

fn is_member_or_role_not_found(err: &serenity::Error) -> bool {
    matches!(
        err,
        serenity::Error::Http(HttpError::UnsuccessfulRequest(response))
            if response.status_code.as_u16() == 404
                || matches!(response.error.code, 10007 | 10011)
    )
}

pub struct InviteGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::invites::InvitePort for InviteGlue {
    async fn guild_invite_codes(&self, guild_id: u64) -> Result<Vec<String>, String> {
        self.adapter
            .rest(|http| http.get_guild_invites(GuildId::new(guild_id)))
            .await
            .map(|invites| invites.into_iter().map(|i| i.code).collect())
            .map_err(|err| err.to_string())
    }

    async fn create_permanent_invite(
        &self,
        channel_id: u64,
        reason: &str,
    ) -> Result<String, String> {
        let body = json!({ "max_age": 0, "max_uses": 0, "unique": true });
        self.adapter
            .http
            .create_invite(ChannelId::new(channel_id), &body, Some(reason))
            .await
            .map(|invite| invite.code)
            .map_err(|e| e.to_string())
    }
}

// ── Leave-Survey-Anbindung ─────────────────────────────────────────────────

pub struct SurveyGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn classify_survey_dm_error(
    user_id: u64,
    err: DmError,
) -> dl_community::leave_survey::SurveyDmDelivery {
    use dl_community::leave_survey::SurveyDmDelivery;
    let kind = err.failure_kind();
    match err {
        DmError::OptedOut => SurveyDmDelivery::Blocked,
        DmError::GateUnavailable(msg) => SurveyDmDelivery::Failed(msg),
        DmError::Discord { ref source, .. } if is_discord_cannot_send_messages(source) => {
            SurveyDmDelivery::Blocked
        }
        other => {
            let error = other.to_string();
            match kind {
                DmFailureKind::Unclear => {
                    tracing::warn!(user_id, %error, "Leave-Survey-DM-Zustellung unklar");
                    SurveyDmDelivery::Uncertain(error)
                }
                DmFailureKind::NotSent => {
                    tracing::warn!(user_id, %error, "Leave-Survey-DM fehlgeschlagen");
                    SurveyDmDelivery::Failed(error)
                }
            }
        }
    }
}

#[async_trait::async_trait]
impl dl_community::leave_survey::SurveyPort for SurveyGlue {
    async fn send_survey_dm(
        &self,
        user_id: u64,
        embed: serde_json::Value,
        components: serde_json::Value,
    ) -> dl_community::leave_survey::SurveyDmDelivery {
        use dl_community::leave_survey::SurveyDmDelivery;

        let channel = match self
            .adapter
            .open_dm_channel(user_id, DmIntent::Proactive("leave_survey"))
            .await
        {
            Ok(channel) => channel,
            Err(err) => return classify_survey_dm_error(user_id, err),
        };
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        attach_optout_button(&mut body);
        let _claim = match self
            .adapter
            .claim_dm_dispatch(user_id, DmIntent::Proactive("leave_survey"))
            .await
        {
            Ok(claim) => claim,
            Err(err) => return classify_survey_dm_error(user_id, err),
        };
        match self
            .adapter
            .send_raw_bounded_typed(channel.get(), &body)
            .await
        {
            Ok(_) => SurveyDmDelivery::Sent,
            Err(err) => classify_survey_dm_error(user_id, DmError::send_message(*err)),
        }
    }

    async fn post_log(&self, text: String) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        self.adapter
            .send_raw_bounded(dl_community::leave_survey::LOGS_CHANNEL_ID, &body)
            .await
            .map(|_| ())
    }

    async fn display_name(&self, guild_id: u64, user_id: u64) -> Option<String> {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))?
            .members
            .get(&UserId::new(user_id))
            .map(|m| m.display_name().to_string())
    }
}

// ── FAQ-Chat-Anbindung ─────────────────────────────────────────────────────

fn faq_message_body(content: &str, components: Option<serde_json::Value>) -> Map<String, Value> {
    let rows = match components {
        Some(Value::Array(rows)) => rows,
        Some(row) => vec![row],
        None => Vec::new(),
    };
    brain_v2_body(&[content.to_owned()], rows)
}

pub struct FaqGlue {
    pub adapter: Arc<DiscordAdapter>,
    pub asker_scope: crate::asker_scope::AskerScopeLimits,
}

#[async_trait::async_trait]
impl dl_community::faq::FaqPort for FaqGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    fn author_is_admin(&self, guild_id: Option<u64>, user_id: u64) -> bool {
        author_is_admin(&self.adapter, guild_id, user_id)
    }

    async fn create_faq_channel(
        &self,
        guild_id: u64,
        user_id: u64,
        channel_name: &str,
    ) -> Result<u64, String> {
        let bot_id = self.adapter.cache().current_user().id.get();
        // VIEW=1024, SEND=2048, HISTORY=65536, MANAGE_CHANNELS=16
        let body = json!({
            "name": channel_name,
            "type": 0,
            "parent_id": dl_community::faq::FAQ_CATEGORY_ID.to_string(),
            "permission_overwrites": [
                { "id": guild_id.to_string(), "type": 0, "deny": "1024" },
                { "id": user_id.to_string(), "type": 1, "allow": "68608" },
                { "id": bot_id.to_string(), "type": 1, "allow": "68624" },
            ],
        });
        let Some(body) = body.as_object() else {
            return Err("invalid faq channel body".to_string());
        };
        self.adapter
            .rest(|http| http.create_channel(GuildId::new(guild_id), body, Some("FAQ Chat")))
            .await
            .map(|c| c.id.get())
            .map_err(|e| e.to_string())
    }

    async fn send_message(
        &self,
        channel_id: u64,
        content: &str,
        components: Option<serde_json::Value>,
    ) -> Result<u64, String> {
        let body = faq_message_body(content, components);
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn channel_category(&self, guild_id: u64, channel_id: u64) -> Option<u64> {
        cached_channel_place(&self.adapter, guild_id, channel_id)
            .filter(|place| place.thread_parent.is_none())
            .and_then(|place| place.category)
    }

    async fn private_faq_channel_owned_by_user(
        &self,
        guild_id: u64,
        channel_id: u64,
        user_id: u64,
    ) -> bool {
        if guild_id == 0 {
            return false;
        }
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return false;
        };
        let Some(channel) = guild.channels.get(&ChannelId::new(channel_id)) else {
            return false;
        };
        let bot_id = self.adapter.cache().current_user().id.get();
        channel.parent_id == Some(ChannelId::new(dl_community::faq::FAQ_CATEGORY_ID))
            && !channel
                .topic
                .as_deref()
                .is_some_and(|topic| topic.starts_with(CONCIERGE_OWNER_TOPIC_PREFIX))
            && private_channel_overwrites_are_owner_only(
                guild_id,
                user_id,
                bot_id,
                &channel.permission_overwrites,
            )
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

    async fn user_name(&self, user_id: u64) -> String {
        self.adapter
            .cache()
            .user(UserId::new(user_id))
            .map(|u| u.name.to_string())
            .unwrap_or_else(|| format!("user-{user_id}"))
    }

    async fn delete_channel(&self, channel_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_channel(
                    ChannelId::new(channel_id),
                    Some("FAQ-Transaktion fehlgeschlagen"),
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
                    Some("FAQ-Transaktion fehlgeschlagen"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn post_rich(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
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

    async fn delete_panel(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("FAQ: Duplikat-Panel aufräumen"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_message_not_found(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

// ── Anonymes-Feedback-Anbindung ────────────────────────────────────────────

pub struct FeedbackGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::feedback_hub::FeedbackPort for FeedbackGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn send_dm_text(&self, user_id: u64, text: String) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Internal, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) if err.discord().is_some_and(is_discord_cannot_send_messages) => Ok(()),
            Err(err) => match err.failure_kind() {
                DmFailureKind::Unclear => {
                    tracing::warn!(%err, user_id, "Feedback-DM-Zustellung unklar");
                    Ok(())
                }
                DmFailureKind::NotSent => Err(err.to_string()),
            },
        }
    }

    async fn post_rich(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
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
}

// ── Reaction-Roles-Anbindung ───────────────────────────────────────────────

pub struct ReactionRoleGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn reaction_role_port_err(err: serenity::Error) -> dl_community::reaction_roles::PortErr {
    dl_community::reaction_roles::PortErr::Discord(err.to_string())
}

fn reaction_role_dm_err(err: DmError) -> dl_community::reaction_roles::DmErr {
    let kind = err.failure_kind();
    let text = err.to_string();
    match (kind, err) {
        (DmFailureKind::Unclear, _) => dl_community::reaction_roles::DmErr::Uncertain(text),
        (DmFailureKind::NotSent, DmError::Discord { source, .. }) => {
            let permanent = matches!(
                source.as_ref(),
                serenity::Error::Http(HttpError::UnsuccessfulRequest(resp))
                    if resp.status_code.as_u16() == 403
                        || resp.status_code.as_u16() == 404
                        || matches!(resp.error.code, 50007 | 10013)
            );
            if permanent {
                dl_community::reaction_roles::DmErr::Permanent(text)
            } else {
                dl_community::reaction_roles::DmErr::Transient(text)
            }
        }
        (DmFailureKind::NotSent, _) => dl_community::reaction_roles::DmErr::Permanent(text),
    }
}

#[async_trait::async_trait]
impl dl_community::reaction_roles::ReactionRolePort for ReactionRoleGlue {
    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some("reaction-role:add"),
                )
            })
            .await
            .map_err(reaction_role_port_err)
    }

    async fn grant_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
            .map_err(reaction_role_port_err)
    }

    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
    ) -> Result<(), dl_community::reaction_roles::PortErr> {
        match self
            .adapter
            .rest(|http| {
                http.remove_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    RoleId::new(role_id),
                    Some("reaction-role:remove"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_member_or_role_not_found(&err) => Ok(()),
            Err(err) => Err(reaction_role_port_err(err)),
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        content: &str,
    ) -> Result<(), dl_community::reaction_roles::DmErr> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Reply, &body)
            .await
        {
            Ok(_) => Ok(()),
            Err(err) => Err(reaction_role_dm_err(err)),
        }
    }

    async fn reaction_users(
        &self,
        channel_id: u64,
        message_id: u64,
        emoji: &ReactionType,
        after: Option<u64>,
    ) -> Result<Vec<dl_community::reaction_roles::ReactedUser>, dl_community::reaction_roles::PortErr>
    {
        let users = self
            .adapter
            .reaction_users(channel_id, message_id, emoji, after)
            .await
            .map_err(|err| reaction_role_port_err(*err))?;
        Ok(users
            .into_iter()
            .map(|user| dl_community::reaction_roles::ReactedUser {
                id: user.id,
                is_bot: user.is_bot,
            })
            .collect())
    }
}

pub struct ReactionRoleGatewayGlue {
    pub service: Arc<dl_community::reaction_roles::ReactionRoleService>,
}

#[async_trait::async_trait]
impl dl_discord::gateway::ReactionRoleGatewayPort for ReactionRoleGatewayGlue {
    async fn reaction_add(&self, event: dl_discord::gateway::ReactionRoleAddEvent) {
        if let Err(err) = self
            .service
            .handle_reaction_add_with_display_name(
                event.guild_id,
                event.message_id,
                event.user_id,
                event.display_name.as_deref(),
                &event.emoji,
                event.is_bot,
            )
            .await
        {
            tracing::warn!(
                %err,
                guild_id = event.guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.user_id,
                "Reaction-Role-Add fehlgeschlagen"
            );
        }
    }

    async fn reaction_remove(
        &self,
        guild_id: u64,
        channel_id: u64,
        message_id: u64,
        user_id: u64,
        emoji: ReactionType,
        is_bot: bool,
    ) {
        if let Err(err) = self
            .service
            .handle_reaction_remove(guild_id, channel_id, message_id, user_id, &emoji, is_bot)
            .await
        {
            tracing::warn!(
                %err,
                guild_id,
                channel_id,
                message_id,
                user_id,
                "Reaction-Role-Remove fehlgeschlagen"
            );
        }
    }
}

// ── Team-Bewerbungen-Anbindung ─────────────────────────────────────────────

pub struct TeamApplicationGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::team_applications::TeamApplicationPort for TeamApplicationGlue {
    async fn find_own_message(
        &self,
        channel_id: u64,
        marker: &str,
        since: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<u64>, String> {
        find_own_marked_message(&self.adapter, channel_id, marker, Some(since)).await
    }

    async fn post_panel(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_panel(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), dl_community::team_applications::ModeratorEditError> {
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
            Ok(_) => Ok(()),
            Err(err) if is_message_not_found(&err) => {
                Err(dl_community::team_applications::ModeratorEditError::NotFound)
            }
            Err(error) => Err(dl_community::team_applications::ModeratorEditError::Other(
                error.to_string(),
            )),
        }
    }

    async fn post_moderator_application(
        &self,
        channel_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<u64, String> {
        self.adapter.send_raw_bounded(channel_id, &body).await
    }

    async fn edit_moderator_application(
        &self,
        channel_id: u64,
        message_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<(), dl_community::team_applications::ModeratorEditError> {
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
            Ok(_) => Ok(()),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Err(dl_community::team_applications::ModeratorEditError::NotFound)
            }
            Err(error) => Err(dl_community::team_applications::ModeratorEditError::Other(
                error.to_string(),
            )),
        }
    }

    async fn delete_moderator_application(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<(), String> {
        match self
            .adapter
            .rest(|http| {
                http.delete_message(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    Some("DSGVO-Löschung einer Team-Bewerbung"),
                )
            })
            .await
        {
            Ok(()) => Ok(()),
            Err(serenity::Error::Http(HttpError::UnsuccessfulRequest(response)))
                if response.status_code.as_u16() == 404 || response.error.code == 10008 =>
            {
                Ok(())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn send_dm(
        &self,
        user_id: u64,
        body: serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        match self
            .adapter
            .deliver_dm(
                user_id,
                DmIntent::Proactive("team_application_status"),
                &body,
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(DmError::OptedOut) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        self.adapter
            .rest(|http| {
                http.add_member_role(
                    GuildId::new(guild_id),
                    UserId::new(user_id),
                    serenity::all::RoleId::new(role_id),
                    Some(reason),
                )
            })
            .await
            .map_err(|err| err.to_string())
    }
}

// ── Retention-Miss-You-Anbindung ───────────────────────────────────────────

fn classify_miss_you_dm_error(err: DmError) -> dl_community::retention::MissYouDelivery {
    use dl_community::retention::MissYouDelivery;
    let kind = err.failure_kind();
    match err {
        DmError::OptedOut => MissYouDelivery::Blocked,
        DmError::GateUnavailable(msg) => MissYouDelivery::Refused(msg),
        DmError::Discord { source, .. } => {
            let detail = match source.as_ref() {
                serenity::Error::Http(HttpError::UnsuccessfulRequest(resp)) => {
                    if resp.error.code == 50007
                        && !resp
                            .error
                            .message
                            .to_ascii_lowercase()
                            .contains("no mutual guild")
                    {
                        return MissYouDelivery::Blocked;
                    }
                    format!(
                        "HTTP {} (Code {}): {}",
                        resp.status_code.as_u16(),
                        resp.error.code,
                        resp.error.message
                    )
                }
                other => other.to_string(),
            };
            match kind {
                DmFailureKind::NotSent => MissYouDelivery::Refused(detail),
                DmFailureKind::Unclear => MissYouDelivery::Uncertain(detail),
            }
        }
    }
}

pub struct RetentionGlue {
    pub adapter: Arc<DiscordAdapter>,
}

#[async_trait::async_trait]
impl dl_community::retention::RetentionPort for RetentionGlue {
    async fn guild_member_count(&self, guild_id: u64) -> Option<usize> {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .map(|guild| guild.members.len())
    }

    async fn is_guild_member(&self, guild_id: u64, user_id: u64) -> bool {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .is_some_and(|guild| guild.members.contains_key(&UserId::new(user_id)))
    }

    async fn member_info(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Option<dl_community::retention::RetentionMember> {
        let guild = self.adapter.cache().guild(GuildId::new(guild_id))?;
        let member = guild.members.get(&UserId::new(user_id))?;
        Some(dl_community::retention::RetentionMember {
            display_name: member.display_name().to_string(),
            role_ids: member.roles.iter().map(|r| r.get()).collect(),
        })
    }

    async fn fetch_user_name(&self, user_id: u64) -> Result<Option<String>, String> {
        let user = match self
            .adapter
            .rest(|http| http.get_user(UserId::new(user_id)))
            .await
        {
            Ok(user) => user,
            Err(err) if is_user_not_found(&err) => return Ok(None),
            Err(err) => {
                tracing::warn!(%err, user_id, "Retention: Nutzername konnte nicht gelesen werden");
                return Err(err.to_string());
            }
        };
        Ok(Some(
            user.global_name
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| user.name.to_string()),
        ))
    }

    async fn guild_label(&self, guild_id: u64) -> (String, Option<String>) {
        match self.adapter.cache().guild(GuildId::new(guild_id)) {
            Some(g) => (g.name.to_string(), g.icon_url()),
            // Python-Fallback, wenn die Gilde nicht im Cache ist.
            None => ("unserem Server".to_string(), None),
        }
    }

    async fn send_miss_you_dm(
        &self,
        user_id: u64,
        embed: serde_json::Value,
        components: serde_json::Value,
    ) -> dl_community::retention::MissYouDelivery {
        use dl_community::retention::MissYouDelivery;
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("components".into(), components);
        match self
            .adapter
            .deliver_dm(user_id, DmIntent::Proactive("retention_miss_you"), &body)
            .await
        {
            Ok(_) => MissYouDelivery::Sent,
            Err(err) => classify_miss_you_dm_error(err),
        }
    }

    async fn send_log(&self, text: String) {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(text));
        if let Err(err) = self
            .adapter
            .send_raw_bounded(dl_community::retention::LOG_CHANNEL_ID, &body)
            .await
        {
            tracing::warn!(
                %err,
                channel_id = dl_community::retention::LOG_CHANNEL_ID,
                "Retention-Log konnte nicht gesendet werden"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::classify_miss_you_dm_error;
    use super::faq_message_body;
    use super::FaqGlue;
    use super::ReactionRoleGlue;
    use super::RetentionGlue;
    use super::SurveyGlue;
    use crate::wiring::moderation::classify_dm_error;
    use crate::wiring::tests::assert_brain_v2;
    use crate::wiring::tests::brain_v2_text;
    use crate::wiring::tests::setup_dm_gate_db;
    use crate::wiring::tests::StagedDmSimulator;
    use dl_discord::dm_gate::DmError;
    use dl_discord::DiscordAdapter;
    use serde_json::json;
    use serenity::all::ReactionType;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn faq_message_body_deaktiviert_mentions() {
        let bounded = "🧠".repeat(900);
        let payload = faq_message_body(&bounded, None);
        assert_brain_v2(&payload);
        assert_eq!(brain_v2_text(&payload), bounded);
        let body = faq_message_body("@everyone <@123> <@&456>", None);
        assert_eq!(brain_v2_text(&body), "@everyone <@123> <@&456>");
        assert_eq!(
            body.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
        assert_eq!(
            body["components"][0]["components"].as_array().map(Vec::len),
            Some(1)
        );

        let row = json!({ "type": 1, "components": [] });
        let with_components = faq_message_body("Antwort", Some(json!([row.clone()])));
        assert_brain_v2(&with_components);
        assert_eq!(
            with_components.get("allowed_mentions"),
            Some(&json!({ "parse": [], "replied_user": false }))
        );
        assert_eq!(with_components["components"][0]["components"][1], row);
    }

    #[tokio::test]
    async fn faq_channel_category_lehnt_guild_null_ohne_panic_ab() {
        use dl_community::faq::FaqPort as _;

        let faq = FaqGlue {
            adapter: DiscordAdapter::new("test-token"),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert_eq!(faq.channel_category(0, 1).await, None);
    }

    #[tokio::test]
    async fn faq_private_channel_lehnt_guild_null_ohne_panic_ab() {
        use dl_community::faq::FaqPort as _;

        let faq = FaqGlue {
            adapter: DiscordAdapter::new("test-token"),
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert!(!faq.private_faq_channel_owned_by_user(0, 1, 2).await);
    }

    #[tokio::test]
    async fn foundation_glues_classify_discord_dm_and_user_errors() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::retention::{MissYouDelivery, RetentionPort as _};

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::GET && path.ends_with("/users/6001") {
                    return (
                        StatusCode::OK,
                        Json(json!({
                            "id": "6001",
                            "username": "anna_raw",
                            "global_name": "GlobalAnna",
                            "discriminator": "0000"
                        })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/users/6002") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10013, "message": "Unknown User" })),
                    );
                }
                if method == axum::http::Method::GET && path.ends_with("/users/6003") {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9101/messages") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9102/messages") {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9103/messages") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "code": 0, "message": "Internal Server Error" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/9104/messages") {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    return (StatusCode::OK, Json(json!({ "id": "99999" })));
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(120));
        let retention = RetentionGlue {
            adapter: adapter.clone(),
        };

        assert_eq!(
            retention.fetch_user_name(6001).await,
            Ok(Some("GlobalAnna".to_string()))
        );
        assert_eq!(retention.fetch_user_name(6002).await, Ok(None));
        assert!(retention.fetch_user_name(6003).await.is_err());

        assert!(matches!(
            retention.send_miss_you_dm(9001, json!({}), json!([])).await,
            MissYouDelivery::Refused(_)
        ));
        assert!(matches!(
            classify_miss_you_dm_error(DmError::OptedOut),
            MissYouDelivery::Blocked
        ));
        let empty_body = serde_json::Map::new();
        let err_50007 = adapter
            .send_raw_public_typed(9101, &empty_body)
            .await
            .expect_err("50007");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_50007)),
            MissYouDelivery::Blocked
        ));
        let err_429 = adapter
            .send_raw_public_typed(9102, &empty_body)
            .await
            .expect_err("429");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_429)),
            MissYouDelivery::Refused(_)
        ));
        let err_500_open = adapter
            .send_raw_public_typed(9103, &empty_body)
            .await
            .expect_err("500 open");
        assert!(matches!(
            classify_dm_error(&DmError::open_channel(*err_500_open)),
            dl_moderation::ModPortError::Refused(_)
        ));
        let err_500 = adapter
            .send_raw_public_typed(9103, &empty_body)
            .await
            .expect_err("500");
        assert!(matches!(
            classify_dm_error(&DmError::send_message(*err_500)),
            dl_moderation::ModPortError::Uncertain(_)
        ));
        let err_timeout_open = adapter
            .send_raw_public_typed(9104, &empty_body)
            .await
            .expect_err("timeout open");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::open_channel(*err_timeout_open)),
            MissYouDelivery::Refused(_)
        ));
        let err_timeout = adapter
            .send_raw_public_typed(9104, &empty_body)
            .await
            .expect_err("timeout");
        assert!(matches!(
            classify_miss_you_dm_error(DmError::send_message(*err_timeout)),
            MissYouDelivery::Uncertain(_)
        ));

        server.abort();
    }

    #[tokio::test]
    async fn deliver_dm_distinguishes_open_channel_503_from_send_message_503() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::retention::{MissYouDelivery, RetentionPort as _};

        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "11".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(db.pool())
            .await
            .expect("register dm suppression policy");

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri, body: axum::body::Bytes| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::POST && path.ends_with("/users/@me/channels") {
                    let body_text = String::from_utf8_lossy(&body);
                    if body_text.contains("\"9201\"") {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "code": 0, "message": "Service Unavailable" })),
                        );
                    }
                    if body_text.contains("\"9202\"") {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": "92020",
                                "type": 1,
                                "recipients": [{
                                    "id": "9202",
                                    "username": "user9202",
                                    "discriminator": "0000"
                                }]
                            })),
                        );
                    }
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92020/messages")
                {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let retention = RetentionGlue {
            adapter: adapter.clone(),
        };

        let open_503 = retention.send_miss_you_dm(9201, json!({}), json!([])).await;
        assert!(
            matches!(open_503, MissYouDelivery::Refused(_)),
            "channel open 503 must be Refused, not Uncertain"
        );

        let send_503 = retention.send_miss_you_dm(9202, json!({}), json!([])).await;
        assert!(
            matches!(send_503, MissYouDelivery::Uncertain(_)),
            "send message 503 must be Uncertain"
        );

        server.abort();
    }

    #[tokio::test]
    async fn reaction_role_unclear_send_keeps_reservation_and_unopened_retries() {
        use dl_community::reaction_roles::{ReactionRolePort as _, ReactionRoleService};

        const USER_UNCLEAR: u64 = 9301;
        const USER_UNOPENED: u64 = 9302;

        let db = setup_dm_gate_db().await;
        let sim = StagedDmSimulator::start(&[USER_UNOPENED], &[USER_UNCLEAR]).await;
        let adapter =
            DiscordAdapter::local_simulator_with_timeout(sim.addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());

        let glue = ReactionRoleGlue {
            adapter: adapter.clone(),
        };
        assert!(glue.remove_role(1, 42, 8001).await.is_ok());
        assert!(glue.remove_role(1, 42, 8002).await.is_err());

        let mapping_id: i64 = sqlx::query_scalar(
            r#"
            INSERT INTO bot.reaction_role_mappings(
                guild_id, source_channel_id, message_id, emoji, role_id,
                dm_enabled, dm_text, remove_on_unreact, backfill_pending,
                active, created_at, updated_at
            )
            VALUES (42, 43, 7001, '✅', 5001, TRUE, 'Willkommen!', TRUE, FALSE, TRUE, now(), now())
            RETURNING id
            "#,
        )
        .fetch_one(db.pool())
        .await
        .expect("insert mapping");

        let emoji = ReactionType::Unicode("✅".to_string());
        let service_first = ReactionRoleService::new(
            db.pool().clone(),
            Arc::new(ReactionRoleGlue {
                adapter: adapter.clone(),
            }),
        );

        service_first
            .handle_reaction_add(42, 43, 7001, USER_UNCLEAR, &emoji, false)
            .await
            .expect("first unclear add");
        service_first
            .handle_reaction_add(42, 43, 7001, USER_UNOPENED, &emoji, false)
            .await
            .expect("first unopened add");

        let unclear_logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNCLEAR as i64)
        .fetch_one(db.pool())
        .await
        .expect("unclear dm_log");
        let unopened_logged: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNOPENED as i64)
        .fetch_one(db.pool())
        .await
        .expect("unopened dm_log");
        assert_eq!(
            unclear_logged, 1,
            "unclear send must keep dm_log reservation"
        );
        assert_eq!(
            unopened_logged, 0,
            "unopened channel must release dm_log reservation"
        );
        assert_eq!(sim.send_count(USER_UNCLEAR), 1);
        assert_eq!(sim.send_count(USER_UNOPENED), 0);

        let service_restarted =
            ReactionRoleService::new(db.pool().clone(), Arc::new(ReactionRoleGlue { adapter }));
        service_restarted
            .handle_reaction_add(42, 43, 7001, USER_UNCLEAR, &emoji, false)
            .await
            .expect("second unclear add");
        service_restarted
            .handle_reaction_add(42, 43, 7001, USER_UNOPENED, &emoji, false)
            .await
            .expect("second unopened add");

        assert_eq!(
            sim.send_count(USER_UNCLEAR),
            1,
            "unclear reaction-role DM must not repeat"
        );
        assert_eq!(
            sim.send_count(USER_UNOPENED),
            1,
            "unopened reaction-role DM must retry and deliver once"
        );
        let unopened_logged_after: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM bot.reaction_role_dm_log WHERE mapping_id = $1 AND user_id = $2",
        )
        .bind(mapping_id)
        .bind(USER_UNOPENED as i64)
        .fetch_one(db.pool())
        .await
        .expect("unopened dm_log after retry");
        assert_eq!(unopened_logged_after, 1);

        sim.abort();
    }

    #[tokio::test]
    async fn faq_glue_treats_not_found_deletes_as_ok_and_propagates_forbidden() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::faq::FaqPort as _;

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10008, "message": "Unknown Message" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/messages/1002") {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                    );
                }
                if method == axum::http::Method::DELETE && path.ends_with("/channels/7001") {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "code": 10003, "message": "Unknown Channel" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        let faq = FaqGlue {
            adapter,
            asker_scope: crate::asker_scope::AskerScopeLimits::default(),
        };

        assert_eq!(faq.delete_panel(10, 1001).await, Ok(()));
        assert!(faq.delete_panel(10, 1002).await.is_err());
        assert_eq!(faq.delete_message(10, 1001).await, Ok(()));
        assert!(faq.delete_message(10, 1002).await.is_err());
        assert_eq!(faq.delete_channel(7001).await, Ok(()));

        server.abort();
    }

    #[tokio::test]
    async fn survey_glue_classifies_open_503_as_failed_and_send_503_as_uncertain() {
        use axum::{http::StatusCode, routing::any, Json, Router};
        use dl_community::leave_survey::{SurveyDmDelivery, SurveyPort as _};

        let db = setup_dm_gate_db().await;

        let app = Router::new().fallback(any(
            |method: axum::http::Method, uri: axum::http::Uri, body: axum::body::Bytes| async move {
                let path = uri.path().to_string();
                if method == axum::http::Method::POST && path.ends_with("/users/@me/channels") {
                    let body_text = String::from_utf8_lossy(&body);
                    if body_text.contains("\"9251\"") {
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "code": 0, "message": "Service Unavailable" })),
                        );
                    }
                    for uid in ["9252", "9253", "9254"] {
                        if body_text.contains(&format!("\"{uid}\"")) {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "id": format!("{uid}0"),
                                    "type": 1,
                                    "recipients": [{
                                        "id": uid,
                                        "username": format!("user{uid}"),
                                        "discriminator": "0000"
                                    }]
                                })),
                            );
                        }
                    }
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92520/messages")
                {
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "code": 0, "message": "Service Unavailable" })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92530/messages")
                {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({ "code": 0, "message": "You are being rate limited." })),
                    );
                }
                if method == axum::http::Method::POST && path.ends_with("/channels/92540/messages")
                {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({ "code": 50007, "message": "Cannot send messages to this user" })),
                    );
                }
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "code": 0, "message": "unexpected test path" })),
                )
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let adapter =
            DiscordAdapter::local_simulator_with_timeout(addr, Duration::from_millis(500));
        adapter.link_dm_gate(db.pool().clone());
        let survey = SurveyGlue { adapter };

        assert!(matches!(
            survey.send_survey_dm(9251, json!({}), json!([])).await,
            SurveyDmDelivery::Failed(_)
        ));
        assert!(matches!(
            survey.send_survey_dm(9252, json!({}), json!([])).await,
            SurveyDmDelivery::Uncertain(_)
        ));
        assert!(matches!(
            survey.send_survey_dm(9253, json!({}), json!([])).await,
            SurveyDmDelivery::Failed(_)
        ));
        assert_eq!(
            survey.send_survey_dm(9254, json!({}), json!([])).await,
            SurveyDmDelivery::Blocked
        );

        server.abort();
    }
}
