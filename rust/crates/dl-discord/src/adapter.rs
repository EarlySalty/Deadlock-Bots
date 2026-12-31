//! serenity-Adapter: implementiert die Ports von dl-broker und dl-changelog.
//!
//! REST-Aktionen laufen über `serenity::http::Http` und brauchen KEIN
//! Gateway. Cache-abhängige Lesepfade (Voice-Member, Rollen-Mitglieder,
//! Member-Resolution) nutzen den Gateway-Cache, sobald er verbunden ist —
//! vorher liefern sie einen sauberen Fehler statt stiller Falschdaten.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::dm_gate::{DmError, DmFailureKind, DmIntent};
use crate::guild_scope::GuildScope;
use crate::invite_tracker::{InviteSnapshotHealth, InviteTracker};
use dl_broker::port::{
    ChannelReply, DiscordPort, DmPurpose, GuildMemberInfo, GuildRoles, GuildStats, InviteInfo,
    MemberAccess, MemberInfo, MemberPresence, MessageReaction, PortError, ResolvedUser,
    RichMessage, RoleInfo, RoleMembers, ViewSpec,
};
use dl_changelog::{ChangelogDiscord, ChangelogError};
use dl_core::runtime_config;
use serde_json::{json, Map, Value};
use serenity::all::{
    Cache, ChannelId, ChannelType, GuildId, Http, MessageId, ReactionType, RoleId, UserId,
};
use serenity::builder::CreateAttachment;

const INVALID_FORM_BODY_CODE: isize = 50035;
const UNKNOWN_REPLY_TARGET_CODES: [&str; 2] = [
    "MESSAGE_REFERENCE_UNKNOWN_MESSAGE",
    "REPLIES_UNKNOWN_MESSAGE",
];
pub const DISCORD_CALL_TIMEOUT_MESSAGE: &str = "Discord-Anfrage hat das Zeitlimit überschritten";

pub struct DiscordAdapter {
    guild_scope: GuildScope,
    pub http: Arc<Http>,
    upload_http: Option<Http>,
    /// Gateway-Cache. WICHTIG: serenity erlaubt keine Cache-Injektion und legt
    /// beim Client-Build einen EIGENEN Cache an. Dieser hier wird nach dem Build
    /// via [`Self::link_cache`] an genau diesen serenity-Cache gekoppelt — sonst
    /// läse die gesamte Glue aus einem leeren Cache (alle Lookups None).
    cache: OnceLock<Arc<Cache>>,
    /// Identität dieses Discord-Bots aus dem Gateway-READY-Ereignis.
    bot_user_id: Arc<OnceLock<u64>>,
    /// Vom Gateway-Handler gesetzt, sobald READY empfangen wurde.
    pub gateway_ready: Arc<AtomicBool>,
    pub(crate) community_gateway: crate::community::GatewayFreshness,
    pub(crate) voice_cache_health: crate::voice_cache::VoiceCacheHealth,
    pub(crate) streamer_voice_lock: tokio::sync::Mutex<()>,
    gated_dm_slots: tokio::sync::Semaphore,
    invite_snapshot_health: Arc<InviteSnapshotHealth>,
    invite_tracker: OnceLock<Arc<InviteTracker>>,
    pub(crate) dm_gate: OnceLock<sqlx::PgPool>,
    pub(crate) member_chunks: crate::member_chunks::MemberChunks,
    call_timeout: std::time::Duration,
    upload_timeout: std::time::Duration,
}

const GATED_DM_SLOTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReactedUser {
    pub id: u64,
    pub is_bot: bool,
}

pub(crate) fn build_bounded_http(token: &str) -> Http {
    build_http(
        token,
        Some(Duration::from_millis(
            runtime_config::DISCORD_CLIENT_TIMEOUT_MS,
        )),
    )
}

fn build_upload_http(token: &str) -> Http {
    build_http(token, None)
}

fn build_http(token: &str, request_timeout: Option<Duration>) -> Http {
    let mut client = reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(Duration::from_millis(
            runtime_config::HTTP_CONNECT_TIMEOUT_MS,
        ))
        .pool_idle_timeout(Duration::from_millis(
            runtime_config::HTTP_POOL_IDLE_TIMEOUT_MS,
        ));
    if let Some(request_timeout) = request_timeout {
        client = client.timeout(request_timeout);
    }
    match client.build() {
        Ok(client) => serenity::http::HttpBuilder::new(token)
            .client(client)
            .build(),
        Err(error) => {
            tracing::warn!(%error, "Begrenzter Discord-HTTP-Client konnte nicht gebaut werden");
            Http::new(token)
        }
    }
}

impl DiscordAdapter {
    pub fn new(token: &str) -> Arc<Self> {
        Self::scoped(token, GuildScope::default())
    }
    pub fn scoped(token: &str, guild_scope: GuildScope) -> Arc<Self> {
        Self::from_clients(
            build_bounded_http(token),
            Some(build_upload_http(token)),
            guild_scope,
        )
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn local_simulator(addr: std::net::SocketAddr) -> Arc<Self> {
        assert!(
            addr.ip().is_loopback(),
            "fixture HTTP must stay on loopback"
        );
        Self::from_http(
            serenity::http::HttpBuilder::new("fixture-only-not-a-token")
                .proxy(format!("http://{addr}"))
                .ratelimiter_disabled(true)
                .build(),
        )
    }
    #[cfg(any(test, feature = "testing"))]
    pub fn local_simulator_with_timeout(
        addr: std::net::SocketAddr,
        call_timeout: std::time::Duration,
    ) -> Arc<Self> {
        let mut adapter = Self::local_simulator(addr);
        if let Some(inner) = Arc::get_mut(&mut adapter) {
            inner.call_timeout = call_timeout;
            inner.upload_timeout = call_timeout;
        }
        adapter
    }
    #[cfg(any(test, feature = "testing"))]
    fn from_http(http: Http) -> Arc<Self> {
        Self::from_clients(http, None, GuildScope::default())
    }
    fn from_clients(http: Http, upload_http: Option<Http>, guild_scope: GuildScope) -> Arc<Self> {
        Arc::new(Self {
            guild_scope,
            http: Arc::new(http),
            upload_http,
            cache: OnceLock::new(),
            bot_user_id: Arc::new(OnceLock::new()),
            gateway_ready: Arc::new(AtomicBool::new(false)),
            community_gateway: crate::community::GatewayFreshness::default(),
            voice_cache_health: crate::voice_cache::VoiceCacheHealth::default(),
            streamer_voice_lock: tokio::sync::Mutex::new(()),
            gated_dm_slots: tokio::sync::Semaphore::new(GATED_DM_SLOTS),
            invite_snapshot_health: Arc::new(InviteSnapshotHealth::default()),
            invite_tracker: OnceLock::new(),
            dm_gate: OnceLock::new(),
            member_chunks: crate::member_chunks::MemberChunks::default(),
            call_timeout: std::time::Duration::from_millis(
                dl_core::runtime_config::DISCORD_CALL_TIMEOUT_MS,
            ),
            upload_timeout: std::time::Duration::from_millis(
                dl_core::runtime_config::DISCORD_UPLOAD_TIMEOUT_MS,
            ),
        })
    }

    /// Koppelt den Adapter an serenitys vom Gateway befüllten Client-Cache.
    /// Einmalig direkt nach dem Client-Build aufzurufen.
    pub fn link_cache(&self, cache: Arc<Cache>) {
        let _ = self.cache.set(cache);
    }

    pub fn invite_snapshot_health(&self) -> Arc<InviteSnapshotHealth> {
        self.invite_snapshot_health.clone()
    }

    pub fn link_invite_tracker(&self, tracker: Arc<InviteTracker>) {
        let _ = self.invite_tracker.set(tracker);
    }

    #[allow(clippy::result_large_err)]
    pub async fn rest<'a, F, Fut, T>(&'a self, call: F) -> Result<T, serenity::Error>
    where
        F: FnOnce(&'a Http) -> Fut,
        Fut: std::future::Future<Output = Result<T, serenity::Error>> + Send + 'a,
    {
        tokio::time::timeout(self.call_timeout, call(self.http.as_ref()))
            .await
            .map_err(|_| serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))?
    }

    #[allow(clippy::result_large_err)]
    pub async fn rest_until<'a, F, Fut, T>(
        &'a self,
        deadline: tokio::time::Instant,
        call: F,
    ) -> Result<T, serenity::Error>
    where
        F: FnOnce(&'a Http) -> Fut,
        Fut: std::future::Future<Output = Result<T, serenity::Error>> + Send + 'a,
    {
        let limit = deadline.min(tokio::time::Instant::now() + self.call_timeout);
        tokio::time::timeout_at(limit, call(self.http.as_ref()))
            .await
            .map_err(|_| serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))?
    }

    #[allow(clippy::result_large_err)]
    pub async fn rest_upload<'a, F, Fut, T>(&'a self, call: F) -> Result<T, serenity::Error>
    where
        F: FnOnce(&'a Http) -> Fut,
        Fut: std::future::Future<Output = Result<T, serenity::Error>> + Send + 'a,
    {
        let http = self.upload_http.as_ref().unwrap_or(self.http.as_ref());
        tokio::time::timeout(self.upload_timeout, call(http))
            .await
            .map_err(|_| serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))?
    }

    pub(crate) async fn with_http<'a, F, Fut, T>(&'a self, call: F) -> Result<T, PortError>
    where
        F: FnOnce(&'a Http) -> Fut,
        Fut: std::future::Future<Output = T> + Send + 'a,
    {
        tokio::time::timeout(self.call_timeout, call(self.http.as_ref()))
            .await
            .map_err(|_| {
                PortError::Discord(format!(
                    "Discord call timed out after {} ms",
                    self.call_timeout.as_millis()
                ))
            })
    }

    pub async fn ensure_invite_snapshot_current(&self, guild_id: u64) -> Result<bool, sqlx::Error> {
        if self.invite_snapshot_health.is_current(guild_id).await {
            return Ok(true);
        }
        let Some(tracker) = self.invite_tracker.get() else {
            return Ok(false);
        };
        tracker.prime(&self.http, guild_id).await
    }

    /// Gemeinsame READY-Identität für Komponenten, die vor Gateway-Start
    /// gebaut werden.
    pub fn bot_user_id_cell(&self) -> Arc<OnceLock<u64>> {
        Arc::clone(&self.bot_user_id)
    }

    pub async fn resolve_bot_user_id(&self) -> Result<u64, String> {
        if let Some(user_id) = self.bot_user_id.get() {
            return Ok(*user_id);
        }
        let user = self
            .rest(|http| http.get_current_user())
            .await
            .map_err(|err| format!("Bot-ID nicht lesbar: {err}"))?;
        let user_id = user.id.get();
        self.record_bot_user_id(user_id);
        Ok(user_id)
    }

    pub(crate) fn record_bot_user_id(&self, user_id: u64) {
        if let Err(rejected_id) = self.bot_user_id.set(user_id) {
            if self.bot_user_id.get().copied() != Some(rejected_id) {
                tracing::error!(
                    existing_user_id = ?self.bot_user_id.get(),
                    rejected_id,
                    "Discord-Gateway meldet eine abweichende Bot-ID"
                );
            }
        }
    }

    /// Lädt die Application-ID per REST und setzt sie auf dem Http-Client.
    ///
    /// Nötig für Interaction-Followups: die gehen an
    /// `POST /webhooks/{application_id}/{token}`. Dieser Adapter-`Http` ist eine
    /// EIGENE Instanz, getrennt vom serenity-Client-`Http` (der die ID beim READY
    /// bekommt) — ohne gesetzte ID schlägt jeder Followup nach einem Defer mit
    /// „Application id was expected but missing" fehl, und der User sieht nichts.
    /// Einmalig beim Start aufzurufen; idempotent.
    pub async fn init_application_id(&self) -> Result<(), Box<serenity::Error>> {
        if self.http.application_id().is_some() {
            return Ok(());
        }
        let info = self
            .rest(|http| http.get_current_application_info())
            .await?;
        self.http.set_application_id(info.id);
        if let Some(upload_http) = &self.upload_http {
            upload_http.set_application_id(info.id);
        }
        Ok(())
    }

    pub fn upload_timeout(&self) -> Duration {
        self.upload_timeout
    }

    pub fn application_id(&self) -> Option<u64> {
        self.http.application_id().map(|id| id.get())
    }

    /// Der Gateway-Cache. Vor dem Koppeln ein leerer Fallback (Lookups → None).
    pub fn cache(&self) -> &Cache {
        self.cache.get().map(Arc::as_ref).unwrap_or_else(|| {
            static EMPTY: OnceLock<Cache> = OnceLock::new();
            EMPTY.get_or_init(Cache::new)
        })
    }

    /// Nachrichten einschließlich Antwortbezug, etwa für den Lounge-Verlauf.
    pub async fn channel_message_history(
        &self,
        channel_id: u64,
        before_id: Option<u64>,
    ) -> Result<Vec<serenity::all::Message>, String> {
        let pagination =
            before_id.map(|id| serenity::http::MessagePagination::Before(MessageId::new(id)));
        self.rest(|http| http.get_messages(ChannelId::new(channel_id), pagination, Some(100)))
            .await
            .map_err(|err| err.to_string())
    }

    /// Vollständig geladener und verbundener Guild-Cache, sonst unbekannt.
    pub fn voice_cache_snapshot(
        &self,
        guild_id: u64,
    ) -> Option<crate::voice_cache::GuildVoiceSnapshot> {
        self.voice_cache_health.snapshot(self.cache(), guild_id)
    }

    pub async fn try_member_role_ids_or_fetch(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Result<Vec<u64>, String> {
        let gid = GuildId::new(guild_id);
        let uid = UserId::new(user_id);
        let cached_roles: Vec<u64> = self
            .cache()
            .guild(gid)
            .and_then(|guild| {
                guild
                    .members
                    .get(&uid)
                    .map(|member| member.roles.iter().map(|role_id| role_id.get()).collect())
            })
            .unwrap_or_default();
        if !cached_roles.is_empty() {
            return Ok(cached_roles);
        }

        match self.rest(|http| http.get_member(gid, uid)).await {
            Ok(member) => Ok(member.roles.iter().map(|role_id| role_id.get()).collect()),
            Err(err) => {
                tracing::debug!(
                    %err,
                    guild_id,
                    user_id,
                    "Discord-Memberrollen per REST-Fallback nicht abrufbar"
                );
                Err(err.to_string())
            }
        }
    }

    pub async fn member_role_ids_or_fetch(&self, guild_id: u64, user_id: u64) -> Vec<u64> {
        self.try_member_role_ids_or_fetch(guild_id, user_id)
            .await
            .unwrap_or_default()
    }

    fn cache_ready(&self) -> bool {
        self.gateway_ready.load(Ordering::Relaxed)
    }

    pub fn guild_scope(&self) -> &GuildScope {
        &self.guild_scope
    }

    pub fn home_guild(&self) -> GuildId {
        GuildId::new(self.guild_scope.home())
    }

    pub fn scoped_guild_ids(&self) -> Vec<GuildId> {
        let cached = self.cache().guilds().into_iter().map(GuildId::get);
        self.guild_scope
            .filter(cached)
            .into_iter()
            .map(GuildId::new)
            .collect()
    }

    const STREAMER_PARTNER_BUTTON_LABEL: &str = "Streamer-Partner werden";
    const STREAMER_PARTNER_URL: &str = "https://deutsche-deadlock-community.de/streamer/";

    fn streamer_partner_button() -> Value {
        json!({
            "type": 2,
            "style": 5,
            "label": Self::STREAMER_PARTNER_BUTTON_LABEL,
            "url": Self::STREAMER_PARTNER_URL,
        })
    }

    /// view_spec → Discord-Komponenten (Action-Row).
    ///
    /// Live- und VOD-Buttons bleiben an erster Stelle. Dahinter hängt immer
    /// der statische Streamer-Partner-Link. twitch_live_tracking baut die
    /// custom_id EXAKT wie TwitchLiveTrackingView.build_custom_id — der Klick
    /// wird vom Gateway-Besitzer verarbeitet (Kopplung siehe rust/docs/03-phase2.md).
    fn view_components(spec: &ViewSpec) -> Value {
        match spec {
            ViewSpec::LinkButton { label, url } => json!([{
                "type": 1,
                "components": [{
                    "type": 2,
                    "style": 5,
                    "label": label,
                    "url": url,
                }, Self::streamer_partner_button()],
            }]),
            ViewSpec::TwitchLiveTracking {
                streamer_login,
                tracking_token,
                button_label,
                ..
            } => {
                let login_part: String = streamer_login
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .take(24)
                    .collect();
                let login_part = if login_part.is_empty() {
                    "stream".to_string()
                } else {
                    login_part
                };
                let token_part: String = tracking_token.chars().take(32).collect();
                let token_part = if token_part.is_empty() {
                    "track".to_string()
                } else {
                    token_part
                };
                let label = if button_label.trim().is_empty() {
                    "Auf Twitch ansehen"
                } else {
                    button_label.trim()
                };
                json!([{
                    "type": 1,
                    "components": [{
                        "type": 2,
                        "style": 1,
                        "label": label.chars().take(80).collect::<String>(),
                        "custom_id": format!("twitch-live:{login_part}:{token_part}"),
                    }, Self::streamer_partner_button()],
                }])
            }
            ViewSpec::ScamRevoke { verdict_id, .. } => json!([{
                "type": 1,
                "components": [{
                    "type": 2,
                    "style": 4,
                    "label": "Rückgängig",
                    "custom_id": format!("{}{verdict_id}", crate::interactions::SCAM_REVOKE_PREFIX),
                }],
            }]),
        }
    }

    fn allowed_mentions(user_ids: &[u64], role_ids: &[u64]) -> Value {
        // Wie _build_allowed_mentions: everyone aus, nur explizite IDs.
        json!({
            "parse": [],
            "users": user_ids.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            "roles": role_ids.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            "replied_user": false,
        })
    }

    fn reply_body(channel_id: u64, reply: &ChannelReply, content: &str) -> Map<String, Value> {
        let mut body = Map::new();
        body.insert("content".into(), json!(content));
        body.insert(
            "message_reference".into(),
            json!({
                "message_id": reply.message_id.to_string(),
                "channel_id": channel_id.to_string(),
                "fail_if_not_exists": true,
            }),
        );
        body.insert(
            "allowed_mentions".into(),
            Self::allowed_mentions(&reply.allowed_user_ids, &[]),
        );
        body
    }

    fn rich_body(message: &RichMessage) -> Map<String, Value> {
        let mut body = Map::new();
        if let Some(components) = &message.components {
            let mut component_rows = components.as_array().cloned().unwrap_or_default();
            if let Some(spec) = &message.view_spec {
                let view_components = Self::view_components(spec);
                if let Some(rows) = view_components.as_array() {
                    component_rows.extend(rows.iter().cloned());
                }
            }
            body.insert("flags".into(), json!(1u64 << 15));
            body.insert("components".into(), Value::Array(component_rows));
            body.insert(
                "allowed_mentions".into(),
                Self::allowed_mentions(&message.allowed_user_ids, &message.allowed_role_ids),
            );
            return body;
        }

        body.insert("content".into(), json!(message.content));
        if message
            .embed
            .as_object()
            .is_some_and(|embed| !embed.is_empty())
        {
            body.insert("embeds".into(), json!([message.embed]));
        }
        body.insert(
            "allowed_mentions".into(),
            Self::allowed_mentions(&message.allowed_user_ids, &message.allowed_role_ids),
        );
        if let Some(spec) = &message.view_spec {
            body.insert("components".into(), Self::view_components(spec));
        }
        body
    }

    async fn open_dm(&self, user_id: u64, intent: DmIntent) -> Result<ChannelId, PortError> {
        if let Err(err) = self.rest(|http| http.get_user(UserId::new(user_id))).await {
            if Self::is_http_404(&err) {
                return Err(PortError::UserNotFound);
            }
            return Err(PortError::Discord(err.to_string()));
        }
        self.open_dm_channel(user_id, intent)
            .await
            .map_err(Self::gate_port_error)
    }

    fn gate_port_error(err: DmError) -> PortError {
        match err {
            DmError::OptedOut => PortError::DmOptedOut,
            DmError::GateUnavailable(reason) => PortError::Discord(reason),
            DmError::Discord { source, .. }
                if matches!(
                    source.as_ref(),
                    serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE)
                ) =>
            {
                PortError::Discord(DISCORD_CALL_TIMEOUT_MESSAGE.to_string())
            }
            DmError::Discord { .. } => PortError::DmOpenFailed,
        }
    }

    async fn send_gated_dm(
        &self,
        user_id: u64,
        intent: DmIntent,
        body: &Map<String, Value>,
    ) -> Result<(ChannelId, u64), PortError> {
        let dm_channel = self.open_dm(user_id, intent).await?;
        let _slot = if intent.is_gated() {
            let slot = self.gated_dm_slots.acquire().await;
            Some(slot.map_err(|err| PortError::Discord(err.to_string()))?)
        } else {
            None
        };
        let _claim = self
            .claim_dm_dispatch(user_id, intent)
            .await
            .map_err(Self::gate_port_error)?;
        let mut body = body.clone();
        if intent.is_gated() {
            crate::dm_gate::attach_optout_button(&mut body);
        }
        let message_id = self
            .send_raw(dm_channel.get(), &body)
            .await
            .map_err(|err| PortError::Discord(err.to_string()))?;
        Ok((dm_channel, message_id))
    }

    async fn within_call_limit<T>(
        &self,
        call: impl std::future::Future<Output = T> + Send,
    ) -> Result<T, PortError> {
        tokio::time::timeout(self.call_timeout, call)
            .await
            .map_err(|_| {
                PortError::Discord(format!(
                    "Discord call timed out after {} ms",
                    self.call_timeout.as_millis()
                ))
            })
    }

    async fn send_raw(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
    ) -> Result<u64, Box<serenity::Error>> {
        let message = self
            .http
            .send_message(ChannelId::new(channel_id), Vec::new(), body)
            .await?;
        Ok(message.id.get())
    }

    pub async fn send_raw_bounded(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
    ) -> Result<u64, String> {
        self.send_raw_bounded_typed(channel_id, body)
            .await
            .map_err(|err| describe_send_error(*err))
    }

    pub async fn send_raw_bounded_typed(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
    ) -> Result<u64, Box<serenity::Error>> {
        let message = self
            .rest(|http| http.send_message(ChannelId::new(channel_id), Vec::new(), body))
            .await?;
        Ok(message.id.get())
    }

    pub async fn send_raw_with_file_typed(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
        file: CreateAttachment,
    ) -> Result<u64, Box<serenity::Error>> {
        let message = self
            .rest_upload(|http| http.send_message(ChannelId::new(channel_id), vec![file], body))
            .await?;
        Ok(message.id.get())
    }

    /// Öffentliche Variante für den Interaction-Dispatch (Panel-Posts).
    pub async fn send_raw_public(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
    ) -> Result<u64, String> {
        self.send_raw(channel_id, body)
            .await
            .map_err(|err| err.to_string())
    }

    pub async fn send_raw_dm_public(
        &self,
        recipient_user_id: &str,
        intent: DmIntent,
        body: &Map<String, Value>,
    ) -> Result<(String, String), String> {
        let user_id = recipient_user_id
            .parse::<u64>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| "Discord-DM-Recipient-ID ungueltig".to_string())?;
        let (dm_channel, message_id) = self
            .send_gated_dm(user_id, intent, body)
            .await
            .map_err(|err| format!("Discord-DM fehlgeschlagen: {err}"))?;
        Ok((dm_channel.get().to_string(), message_id.to_string()))
    }

    /// Öffentliche Variante, wenn Aufrufer den typisierten Serenity-Fehler brauchen.
    pub async fn send_raw_public_typed(
        &self,
        channel_id: u64,
        body: &Map<String, Value>,
    ) -> Result<u64, Box<serenity::Error>> {
        self.send_raw(channel_id, body).await
    }

    /// Sendet eine lokale Datei als Attachment und liefert die Discord-Message-ID.
    pub async fn send_attachment_public(
        &self,
        channel_id: u64,
        content: Option<&str>,
        path: &Path,
    ) -> Result<u64, Box<serenity::Error>> {
        let attachment = CreateAttachment::path(path).await?;
        let mut body = Map::new();
        if let Some(content) = content {
            body.insert("content".into(), json!(content));
        }
        let message = self
            .rest_upload(|http| {
                http.send_message(ChannelId::new(channel_id), vec![attachment], &body)
            })
            .await?;
        Ok(message.id.get())
    }

    pub async fn edit_message_components(
        &self,
        channel_id: u64,
        message_id: u64,
        components: Value,
    ) -> Result<(), String> {
        let mut body = Map::new();
        body.insert("components".into(), components);
        self.within_call_limit(self.http.edit_message(
            ChannelId::new(channel_id),
            MessageId::new(message_id),
            &body,
            Vec::new(),
        ))
        .await
        .map_err(|err| err.to_string())?
        .map(|_| ())
        .map_err(|err| err.to_string())
    }

    pub async fn edit_raw_public(
        &self,
        channel_id: u64,
        message_id: u64,
        body: &Map<String, Value>,
    ) -> Result<(), Box<serenity::Error>> {
        self.rest(|http| {
            http.edit_message(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                body,
                Vec::new(),
            )
        })
        .await
        .map(|_| ())
        .map_err(Box::new)
    }

    pub async fn reaction_users(
        &self,
        channel_id: u64,
        message_id: u64,
        emoji: &ReactionType,
        after: Option<u64>,
    ) -> Result<Vec<ReactedUser>, Box<serenity::Error>> {
        let users = self
            .rest(|http| {
                http.get_reaction_users(
                    ChannelId::new(channel_id),
                    MessageId::new(message_id),
                    emoji,
                    100,
                    after,
                )
            })
            .await?;
        Ok(users
            .into_iter()
            .map(|user| ReactedUser {
                id: user.id.get(),
                is_bot: user.bot,
            })
            .collect())
    }

    fn move_voice_channel_precheck(
        channel_guild_id: Option<u64>,
        expected_guild_id: u64,
    ) -> Result<(), PortError> {
        match channel_guild_id {
            Some(guild_id) if guild_id == expected_guild_id => Ok(()),
            _ => Err(PortError::ChannelNotFound),
        }
    }

    fn reaction_emoji(reaction_type: &ReactionType) -> String {
        match reaction_type {
            ReactionType::Unicode(value) => value.clone(),
            ReactionType::Custom { id, name, .. } => {
                format!("{}:{}", name.as_deref().unwrap_or_default(), id.get())
            }
            _ => String::new(),
        }
    }

    fn reaction_type_for_rest(emoji: &str) -> ReactionType {
        ReactionType::Unicode(emoji.to_string())
    }

    fn is_unknown_reply_target(err: &serenity::Error) -> bool {
        let serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)) = err
        else {
            return false;
        };
        let errors = &resp.error.errors;
        resp.status_code.as_u16() == 400
            && resp.error.code == INVALID_FORM_BODY_CODE
            && !errors.is_empty()
            && errors.iter().all(|error| {
                (error.path == "message_reference" || error.path.starts_with("message_reference."))
                    && UNKNOWN_REPLY_TARGET_CODES.contains(&error.code.as_str())
            })
    }

    fn is_unknown_channel(err: &serenity::Error) -> bool {
        // Discord-Fehlercode 10003 = Unknown Channel; 404 generell als
        // "nicht gefunden" werten (wie Pythons get/fetch-Fallbacks).
        if let serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp)) = err {
            return resp.status_code.as_u16() == 404;
        }
        false
    }

    /// REST-404 (Unknown Member / Unknown User) = bestätigt abwesend.
    /// Jeder andere Fehler (Rate-Limit/5xx/Transport) ist NICHT „abwesend".
    pub(crate) fn is_http_404(err: &serenity::Error) -> bool {
        matches!(
            err,
            serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp))
                if resp.status_code.as_u16() == 404
        )
    }

    fn is_unknown_member(err: &serenity::Error) -> bool {
        matches!(
            err,
            serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(resp))
                if Self::is_unknown_member_response(
                    resp.status_code.as_u16(),
                    resp.error.code,
                    &resp.error.message,
                )
        )
    }

    fn is_unknown_member_response(status_code: u16, discord_code: isize, message: &str) -> bool {
        matches!(discord_code, 10007 | 10013) || (status_code == 404 && message == "Unknown Member")
    }
}

#[async_trait::async_trait]
impl DiscordPort for DiscordAdapter {
    async fn is_ready(&self) -> bool {
        self.cache_ready()
    }

    async fn send_channel_message(&self, channel_id: u64, content: &str) -> Result<u64, PortError> {
        let mut body = Map::new();
        body.insert("content".into(), json!(content));
        self.send_raw(channel_id, &body).await.map_err(|err| {
            if Self::is_unknown_channel(&err) {
                PortError::ChannelNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn send_channel_reply(
        &self,
        channel_id: u64,
        reply: &ChannelReply,
        content: &str,
    ) -> Result<u64, PortError> {
        let body = Self::reply_body(channel_id, reply, content);
        self.send_raw(channel_id, &body).await.map_err(|err| {
            if Self::is_unknown_channel(&err) {
                PortError::ChannelNotFound
            } else if Self::is_unknown_reply_target(&err) {
                PortError::MessageNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn send_dm(
        &self,
        user_id: u64,
        content: &str,
        purpose: DmPurpose,
    ) -> Result<(Option<u64>, u64), PortError> {
        let intent = match purpose {
            DmPurpose::Proactive => DmIntent::Proactive("broker"),
            DmPurpose::Moderation => DmIntent::Moderation,
            DmPurpose::Security => DmIntent::Security,
        };
        let mut body = Map::new();
        body.insert("content".into(), json!(content));
        let (dm_channel, message_id) = self.send_gated_dm(user_id, intent, &body).await?;
        Ok((Some(dm_channel.get()), message_id))
    }

    async fn create_text_channel(
        &self,
        category_id: u64,
        name: &str,
        topic: Option<&str>,
    ) -> Result<u64, PortError> {
        let category = self
            .rest(|http| http.get_channel(ChannelId::new(category_id)))
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) || Self::is_http_404(&err) {
                    PortError::CategoryNotFound
                } else {
                    PortError::Discord(err.to_string())
                }
            })?;
        let guild_channel = category.guild().ok_or(PortError::CategoryNotFound)?;
        if guild_channel.kind != ChannelType::Category {
            return Err(PortError::CategoryNotFound);
        }
        let guild_id = guild_channel.guild_id;

        let mut body = Map::new();
        body.insert("name".into(), json!(name));
        body.insert("type".into(), json!(0));
        body.insert("parent_id".into(), json!(category_id.to_string()));
        if let Some(topic) = topic {
            body.insert("topic".into(), json!(topic));
        }
        let created = self
            .http
            .create_channel(guild_id, &body, Some("master-broker:create-channel"))
            .await
            .map_err(|err| PortError::Discord(err.to_string()))?;
        Ok(created.id.get())
    }

    async fn delete_channel(&self, channel_id: u64) -> Result<(), PortError> {
        self.rest(|http| {
            http.delete_channel(
                ChannelId::new(channel_id),
                Some("master-broker:delete-channel"),
            )
        })
        .await
        .map(|_| ())
        .map_err(|err| {
            if Self::is_unknown_channel(&err) {
                PortError::ChannelNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), PortError> {
        self.rest(|http| {
            http.delete_message(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                Some(reason),
            )
        })
        .await
        .map_err(|err| {
            if Self::is_http_404(&err) {
                PortError::MessageNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn fetch_message_reactions(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<Vec<MessageReaction>, PortError> {
        let message = self
            .rest(|http| http.get_message(ChannelId::new(channel_id), MessageId::new(message_id)))
            .await
            .map_err(|err| {
                if Self::is_http_404(&err) {
                    PortError::MessageNotFound
                } else {
                    PortError::Discord(err.to_string())
                }
            })?;
        Ok(message
            .reactions
            .into_iter()
            .map(|reaction| MessageReaction {
                emoji: Self::reaction_emoji(&reaction.reaction_type),
                count: reaction.count,
            })
            .collect())
    }

    async fn add_reaction(
        &self,
        channel_id: u64,
        message_id: u64,
        emoji: &str,
    ) -> Result<(), PortError> {
        let reaction = Self::reaction_type_for_rest(emoji);
        self.rest(|http| {
            http.create_reaction(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                &reaction,
            )
        })
        .await
        .map_err(|err| {
            if Self::is_http_404(&err) {
                PortError::MessageNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn send_rich_message(&self, message: &RichMessage) -> Result<u64, PortError> {
        let body = Self::rich_body(message);
        self.send_raw(message.channel_id, &body)
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    PortError::ChannelNotFound
                } else {
                    PortError::Discord(err.to_string())
                }
            })
    }

    async fn edit_rich_message(
        &self,
        message_id: u64,
        message: &RichMessage,
    ) -> Result<(), PortError> {
        let body = Self::rich_body(message);
        self.with_http(|http| {
            http.edit_message(
                ChannelId::new(message.channel_id),
                MessageId::new(message_id),
                &body,
                Vec::new(),
            )
        })
        .await?
        .map(|_| ())
        .map_err(|err| {
            if Self::is_unknown_channel(&err) {
                PortError::MessageNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn add_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), PortError> {
        self.rest(|http| {
            http.add_member_role(
                GuildId::new(guild_id),
                UserId::new(user_id),
                RoleId::new(role_id),
                Some(reason),
            )
        })
        .await
        .map_err(|err| PortError::Discord(err.to_string()))
    }

    async fn create_role(
        &self,
        guild_id: u64,
        name: &str,
        mentionable: bool,
        reason: &str,
    ) -> Result<u64, PortError> {
        if let Ok(existing) = self.list_roles(Some(guild_id)).await {
            if let Some(role) = existing.roles.iter().find(|r| r.name == name) {
                return Ok(role.id);
            }
        }
        let role = self
            .http
            .create_role(
                GuildId::new(guild_id),
                &json!({ "name": name, "mentionable": mentionable }),
                Some(reason),
            )
            .await
            .map_err(|err| PortError::Discord(err.to_string()))?;
        Ok(role.id.get())
    }

    async fn remove_role(
        &self,
        guild_id: u64,
        user_id: u64,
        role_id: u64,
        reason: &str,
    ) -> Result<(), PortError> {
        self.rest(|http| {
            http.remove_member_role(
                GuildId::new(guild_id),
                UserId::new(user_id),
                RoleId::new(role_id),
                Some(reason),
            )
        })
        .await
        .map_err(|err| {
            if Self::is_unknown_member(&err) {
                PortError::MemberNotFound
            } else {
                PortError::Discord(err.to_string())
            }
        })
    }

    async fn move_voice(
        &self,
        guild_id: u64,
        user_id: u64,
        channel_id: Option<u64>,
    ) -> Result<(), PortError> {
        let gid = GuildId::new(guild_id);
        let uid = UserId::new(user_id);
        let guild_cached = self.cache().guild(gid).is_some();
        if !guild_cached {
            self.rest(|http| http.get_guild(gid)).await.map_err(|err| {
                if Self::is_http_404(&err) {
                    PortError::GuildNotFound
                } else {
                    PortError::Discord(err.to_string())
                }
            })?;
        }

        let member_cached = self
            .cache()
            .guild(gid)
            .map(|guild| guild.members.contains_key(&uid))
            .unwrap_or(false);
        if !member_cached {
            self.rest(|http| http.get_member(gid, uid))
                .await
                .map_err(|err| {
                    if Self::is_http_404(&err) {
                        PortError::MemberNotFound
                    } else {
                        PortError::Discord(err.to_string())
                    }
                })?;
        }

        if let Some(channel_id) = channel_id {
            let cid = ChannelId::new(channel_id);
            let cached_channel_guild_id = self.cache().guild(gid).and_then(|guild| {
                guild
                    .channels
                    .get(&cid)
                    .map(|channel| channel.guild_id.get())
            });
            if cached_channel_guild_id.is_some() {
                Self::move_voice_channel_precheck(cached_channel_guild_id, guild_id)?;
            } else {
                let channel = self
                    .rest(|http| http.get_channel(cid))
                    .await
                    .map_err(|err| {
                        if Self::is_http_404(&err) {
                            PortError::ChannelNotFound
                        } else {
                            PortError::Discord(err.to_string())
                        }
                    })?;
                let channel_guild_id = channel.guild().map(|channel| channel.guild_id.get());
                Self::move_voice_channel_precheck(channel_guild_id, guild_id)?;
            }
        }

        let body = json!({ "channel_id": channel_id.map(|v| v.to_string()) });
        self.rest(|http| http.edit_member(gid, uid, &body, Some("master-broker:move-voice")))
            .await
            .map(|_| ())
            .map_err(|err| PortError::Discord(err.to_string()))
    }

    async fn voice_members(&self, channel_id: u64) -> Result<Vec<MemberInfo>, PortError> {
        if !self.cache_ready() {
            return Err(PortError::Discord(
                "gateway not connected (voice members need the cache)".to_string(),
            ));
        }
        for guild_id in self.scoped_guild_ids() {
            let Some(guild) = self.cache().guild(guild_id) else {
                continue;
            };
            if !guild.channels.contains_key(&ChannelId::new(channel_id)) {
                continue;
            }
            let members = guild
                .voice_states
                .iter()
                .filter(|(_, vs)| vs.channel_id == Some(ChannelId::new(channel_id)))
                .filter_map(|(user_id, _)| {
                    guild.members.get(user_id).map(|m| MemberInfo {
                        user_id: user_id.get(),
                        display_name: m.display_name().to_string(),
                    })
                })
                .collect();
            return Ok(members);
        }
        Err(PortError::ChannelNotFound)
    }

    async fn streamer_voice_invite(
        &self,
        guild_id: u64,
        streamer_id: u64,
        expected_channel_id: u64,
    ) -> Result<Option<dl_broker::port::StreamerVoiceInvite>, PortError> {
        self.within_call_limit(crate::streamer_voice::invite(
            self,
            guild_id,
            streamer_id,
            expected_channel_id,
        ))
        .await?
    }

    async fn streamer_voice_invite_valid(
        &self,
        guild_id: u64,
        streamer_id: u64,
        channel_id: u64,
        invite_url: &str,
    ) -> Result<bool, PortError> {
        self.within_call_limit(crate::streamer_voice::invite_still_valid(
            self,
            guild_id,
            streamer_id,
            channel_id,
            invite_url,
        ))
        .await?
    }

    async fn community_voice_candidates(&self, guild_id: u64) -> Result<Vec<u64>, PortError> {
        crate::community_voice::candidates(self, guild_id)
    }

    async fn community_voice_invite(
        &self,
        guild_id: u64,
        channel_id: u64,
    ) -> Result<Option<dl_broker::port::StreamerVoiceInvite>, PortError> {
        self.within_call_limit(crate::community_voice::invite(self, guild_id, channel_id))
            .await?
    }

    async fn community_voice_invite_valid(
        &self,
        guild_id: u64,
        channel_id: u64,
        invite_url: &str,
    ) -> Result<bool, PortError> {
        self.within_call_limit(crate::community_voice::invite_still_valid(
            self, guild_id, channel_id, invite_url,
        ))
        .await?
    }

    async fn create_invite(&self, channel_id: u64, reason: &str) -> Result<InviteInfo, PortError> {
        let invite = self
            .http
            .create_invite(
                ChannelId::new(channel_id),
                &json!({ "max_age": 0, "max_uses": 0, "temporary": false, "unique": true }),
                Some(reason),
            )
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    PortError::ChannelNotFound
                } else {
                    PortError::Discord(err.to_string())
                }
            })?;
        let guild_id = invite.guild.as_ref().map(|g| g.id.get()).unwrap_or(0);
        Ok(InviteInfo {
            invite_url: format!("https://discord.gg/{}", invite.code),
            code: invite.code,
            guild_id,
        })
    }

    async fn list_roles(&self, guild_id: Option<u64>) -> Result<GuildRoles, PortError> {
        let guild_id = match guild_id {
            Some(id) => GuildId::new(id),
            None => self.home_guild(),
        };
        let Some(guild) = self.cache().guild(guild_id) else {
            return Err(PortError::GuildNotFound);
        };
        // member_count pro Rolle aus dem Member-Cache (chunked vorausgesetzt)
        let mut counts: std::collections::HashMap<RoleId, usize> = std::collections::HashMap::new();
        for member in guild.members.values() {
            for role in &member.roles {
                *counts.entry(*role).or_default() += 1;
            }
        }
        let roles = guild
            .roles
            .values()
            .map(|role| RoleInfo {
                id: role.id.get(),
                name: role.name.clone(),
                position: i64::from(role.position),
                member_count: counts.get(&role.id).copied().unwrap_or(0),
            })
            .collect();
        Ok(GuildRoles {
            guild_id: guild_id.get(),
            chunked: true,
            roles,
        })
    }

    async fn role_members(
        &self,
        guild_id: Option<u64>,
        role_id: u64,
    ) -> Result<RoleMembers, PortError> {
        let guild_id = match guild_id {
            Some(id) => GuildId::new(id),
            None => self.home_guild(),
        };
        let Some(guild) = self.cache().guild(guild_id) else {
            return Err(PortError::GuildNotFound);
        };
        let role = guild
            .roles
            .get(&RoleId::new(role_id))
            .ok_or(PortError::RoleNotFound)?;
        let members = guild
            .members
            .values()
            .filter(|m| m.roles.contains(&RoleId::new(role_id)))
            .map(|m| MemberInfo {
                user_id: m.user.id.get(),
                display_name: m.display_name().to_string(),
            })
            .collect();
        Ok(RoleMembers {
            role_id,
            name: role.name.clone(),
            members,
        })
    }

    async fn live_role_members(
        &self,
        guild_id: u64,
        role_id: u64,
    ) -> Result<RoleMembers, PortError> {
        let gid = GuildId::new(guild_id);
        let rid = RoleId::new(role_id);
        let roles = self
            .rest(|http| http.get_guild_roles(gid))
            .await
            .map_err(|err| PortError::Discord(err.to_string()))?;
        let role = roles
            .iter()
            .find(|role| role.id == rid)
            .ok_or(PortError::RoleNotFound)?;
        let mut members = Vec::new();
        let mut after = None;
        loop {
            let page = self
                .rest(|http| http.get_guild_members(gid, Some(1000), after))
                .await
                .map_err(|err| PortError::Discord(err.to_string()))?;
            let Some(cursor) = page.iter().map(|member| member.user.id.get()).max() else {
                break;
            };
            if after.is_some_and(|previous| cursor <= previous) {
                return Err(PortError::Discord(
                    "member pagination did not advance".into(),
                ));
            }
            members.extend(
                page.iter()
                    .filter(|member| role_id == guild_id || member.roles.contains(&rid))
                    .map(|member| MemberInfo {
                        user_id: member.user.id.get(),
                        display_name: member.display_name().to_string(),
                    }),
            );
            after = Some(cursor);
        }
        Ok(RoleMembers {
            role_id,
            name: role.name.clone(),
            members,
        })
    }

    async fn member_access(
        &self,
        guild_id: Option<u64>,
        user_id: u64,
    ) -> Result<MemberAccess, PortError> {
        let guild_ids: Vec<GuildId> = match guild_id {
            Some(id) if !self.guild_scope.allows(id) => Vec::new(),
            Some(id) => vec![GuildId::new(id)],
            None => vec![self.home_guild()],
        };
        let target = UserId::new(user_id);

        let mut access = MemberAccess {
            user_id,
            ..Default::default()
        };
        for gid in guild_ids {
            let cached = match self.cache().guild(gid) {
                Some(guild) => guild.members.get(&target).cloned(),
                None if guild_id.is_some() => return Err(PortError::GuildUnavailable),
                None => continue,
            };
            let member = match cached {
                Some(member) => member,
                None if guild_id.is_some() => {
                    match self.rest(|http| http.get_member(gid, target)).await {
                        Ok(member) => member,
                        Err(err) if Self::is_unknown_member(&err) => continue,
                        Err(err) => return Err(PortError::Discord(err.to_string())),
                    }
                }
                None => continue,
            };
            let Some(guild) = self.cache().guild(gid) else {
                return Err(PortError::GuildUnavailable);
            };
            if guild.member_permissions(&member).administrator() {
                access.is_administrator = true;
            }
            // Anzeigename + Rollen aus der ersten Gilde mit Treffer
            // (entspricht _fetch_discord_member_role_ids: erste Fundstelle).
            if !access.found {
                access.found = true;
                access.display_name = Some(member.display_name().to_string());
                access.role_ids = member
                    .roles
                    .iter()
                    .map(|role| role.get())
                    .filter(|rid| *rid != gid.get()) // @everyone hat die Gilden-ID
                    .collect();
            }
        }
        Ok(access)
    }

    async fn member_present(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Result<MemberPresence, PortError> {
        let gid = GuildId::new(guild_id);
        let uid = UserId::new(user_id);

        // 1. Cache zuerst (Python: guild.get_member) — kostenlos, kein API-Call.
        if let Some(guild) = self.cache().guild(gid) {
            if guild.members.contains_key(&uid) {
                return Ok(MemberPresence::Present);
            }
        }

        // 2. Cache-Miss → Live-REST (Python: guild.fetch_member). 404 = bestätigt
        //    abwesend, jeder andere Fehler = unbekannt (Rate-Limit/temporär).
        match self.rest(|http| http.get_member(gid, uid)).await {
            Ok(_) => Ok(MemberPresence::Present),
            Err(err) if Self::is_http_404(&err) => Ok(MemberPresence::Absent),
            Err(_) => Ok(MemberPresence::Unknown),
        }
    }

    async fn resolve_names(&self, user_ids: &[u64]) -> Result<Vec<MemberInfo>, PortError> {
        let guild_ids = self.scoped_guild_ids();
        let mut out = Vec::new();
        for &user_id in user_ids {
            let target = UserId::new(user_id);
            for gid in &guild_ids {
                let Some(guild) = self.cache().guild(*gid) else {
                    continue;
                };
                if let Some(member) = guild.members.get(&target) {
                    out.push(MemberInfo {
                        user_id,
                        display_name: member.display_name().to_string(),
                    });
                    break; // erste Fundstelle genügt
                }
            }
        }
        Ok(out)
    }

    async fn resolve_user(&self, user_id: u64) -> Result<Option<ResolvedUser>, PortError> {
        match self.rest(|http| http.get_user(UserId::new(user_id))).await {
            Ok(user) => {
                let name = user.name.to_string();
                let global_name = user.global_name.as_ref().map(ToString::to_string);
                let display_name = Some(global_name.clone().unwrap_or_else(|| name.clone()));
                Ok(Some(ResolvedUser {
                    user_id,
                    name,
                    global_name,
                    display_name,
                }))
            }
            Err(err) if Self::is_http_404(&err) => Ok(None),
            Err(err) => Err(PortError::Discord(err.to_string())),
        }
    }

    async fn list_members(&self) -> Result<Vec<GuildMemberInfo>, PortError> {
        // Wie _handle_list_members: alle nicht-Bot-Mitglieder der Default-Gilde
        // aus dem Gateway-Cache (gechunkt beim Bot-Start, wie resolve_names).
        if !self.cache_ready() {
            return Err(PortError::Discord(
                "gateway not connected (member list needs the cache)".to_string(),
            ));
        }
        let gid = self.home_guild();
        let Some(guild) = self.cache().guild(gid) else {
            return Err(PortError::GuildNotFound);
        };
        let members = guild
            .members
            .iter()
            .filter(|(_, m)| !m.user.bot)
            .map(|(uid, m)| GuildMemberInfo {
                user_id: uid.get(),
                name: m.user.name.to_string(),
                global_name: m.user.global_name.as_ref().map(ToString::to_string),
                nick: m.nick.as_ref().map(ToString::to_string),
            })
            .collect();
        Ok(members)
    }

    async fn community_lobbies(
        &self,
        guild_id: u64,
        user_id: u64,
    ) -> Result<Vec<dl_broker::port::CommunityLobby>, PortError> {
        crate::community::directory(self, guild_id, user_id)
    }

    async fn guild_stats(&self, guild_id: Option<u64>) -> Result<GuildStats, PortError> {
        let gid = match guild_id {
            Some(id) => GuildId::new(id),
            None => self.home_guild(),
        };
        let Some(guild) = self.cache().guild(gid) else {
            return Err(PortError::GuildNotFound);
        };
        // Online: Präsenzen ungleich Offline (nur falsch befüllt ohne
        // GUILD_PRESENCES-Intent — dann 0, wie Pythons Fallback).
        let online_count = guild
            .presences
            .values()
            .filter(|p| p.status != serenity::all::OnlineStatus::Offline)
            .count() as u64;
        // Voice: Nutzer, die in irgendeinem Voice-Kanal sind.
        let voice_count = guild
            .voice_states
            .values()
            .filter(|vs| vs.channel_id.is_some())
            .count() as u64;
        Ok(GuildStats {
            found: true,
            guild_id: gid.get(),
            name: Some(guild.name.clone()),
            member_count: guild.member_count,
            online_count,
            voice_count,
            vanity_url_code: guild.vanity_url_code.clone().filter(|c| !c.is_empty()),
        })
    }
}

#[async_trait::async_trait]
impl crate::interactions::ChannelSender for DiscordAdapter {
    async fn send_to_channel(
        &self,
        channel_id: u64,
        content: Option<&str>,
        embeds: &[Value],
    ) -> Result<u64, String> {
        let mut body = Map::new();
        if let Some(content) = content {
            body.insert("content".into(), json!(content));
        }
        if !embeds.is_empty() {
            body.insert("embeds".into(), json!(embeds));
        }
        body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
        self.send_raw_bounded(channel_id, &body).await
    }
}

#[async_trait::async_trait]
impl ChangelogDiscord for DiscordAdapter {
    async fn send(
        &self,
        channel_id: u64,
        content: Option<&str>,
        embeds: &[Value],
        mention_roles: bool,
        components: Option<&Value>,
    ) -> Result<u64, ChangelogError> {
        let mut body = Map::new();
        if let Some(content) = content {
            body.insert("content".into(), json!(content));
        }
        body.insert("embeds".into(), json!(embeds));
        if let Some(components) = components {
            body.insert("components".into(), components.clone());
        }
        if mention_roles {
            body.insert(
                "allowed_mentions".into(),
                json!({ "parse": ["roles"], "replied_user": false }),
            );
        }
        self.send_raw_bounded_typed(channel_id, &body)
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    ChangelogError::ChannelNotFound(channel_id)
                } else {
                    ChangelogError::Discord(err.to_string())
                }
            })
    }

    async fn delete_message(&self, channel_id: u64, message_id: u64) -> Result<(), ChangelogError> {
        self.rest(|http| {
            http.delete_message(
                ChannelId::new(channel_id),
                MessageId::new(message_id),
                Some("changelog: replace previous post"),
            )
        })
        .await
        .map_err(|err| ChangelogError::Discord(err.to_string()))
    }

    async fn edit_message(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[Value],
        components: &Value,
    ) -> Result<(), ChangelogError> {
        let mut body = Map::new();
        body.insert("embeds".into(), json!(embeds));
        body.insert("components".into(), components.clone());
        self.edit_raw_public(channel_id, message_id, &body)
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    ChangelogError::ChannelNotFound(channel_id)
                } else {
                    ChangelogError::Discord(err.to_string())
                }
            })
    }

    async fn send_file(
        &self,
        channel_id: u64,
        content: &str,
        path: &Path,
    ) -> Result<(), ChangelogError> {
        self.send_attachment_public(channel_id, Some(content), path)
            .await
            .map(|_| ())
            .map_err(|err| ChangelogError::Discord(err.to_string()))
    }

    async fn fetch_message(
        &self,
        channel_id: u64,
        message_id: u64,
    ) -> Result<Value, ChangelogError> {
        let message = self
            .rest(|http| http.get_message(ChannelId::new(channel_id), MessageId::new(message_id)))
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    ChangelogError::ChannelNotFound(channel_id)
                } else {
                    ChangelogError::Discord(err.to_string())
                }
            })?;
        Ok(serialize_message_py(&message))
    }

    async fn fetch_history(
        &self,
        channel_id: u64,
        limit: u8,
        before_id: Option<u64>,
    ) -> Result<Vec<Value>, ChangelogError> {
        let pagination = before_id
            .map(|before| serenity::http::MessagePagination::Before(MessageId::new(before)));
        let messages = self
            .rest(|http| http.get_messages(ChannelId::new(channel_id), pagination, Some(limit)))
            .await
            .map_err(|err| {
                if Self::is_unknown_channel(&err) {
                    ChangelogError::ChannelNotFound(channel_id)
                } else {
                    ChangelogError::Discord(err.to_string())
                }
            })?;
        Ok(messages.iter().map(serialize_message_py).collect())
    }
}

fn describe_send_error(err: serenity::Error) -> String {
    let err = DmError::send_message(err);
    match err.failure_kind() {
        DmFailureKind::NotSent => err.to_string(),
        DmFailureKind::Unclear => format!("Zustellung unklar: {err}"),
    }
}

/// Serialisierung im Format von ChangelogPublisher._serialize_message.
fn serialize_message_py(message: &serenity::all::Message) -> Value {
    let author_name = match message.author.discriminator {
        Some(d) => format!("{}#{:04}", message.author.name, d),
        None => message.author.name.to_string(),
    };
    json!({
        "id": message.id.get(),
        "created_at": message.id.created_at().to_rfc3339(),
        "author": {
            "id": message.author.id.get(),
            "name": author_name,
            "bot": message.author.bot,
        },
        "content": message.content,
        "embeds": message.embeds,
        "attachments": message.attachments.iter().map(|a| json!({
            "filename": a.filename,
            "url": a.url,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stalled_discord_calls_end_at_the_call_limit() -> Result<(), Box<dyn std::error::Error>>
    {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        let mut adapter = DiscordAdapter::from_http(
            serenity::http::HttpBuilder::new("fixture-only-not-a-token")
                .proxy(format!("http://{address}"))
                .ratelimiter_disabled(true)
                .build(),
        );
        let short_limit = std::time::Duration::from_millis(200);
        let inner = Arc::get_mut(&mut adapter).ok_or("adapter is shared")?;
        inner.call_timeout = short_limit;
        inner.upload_timeout = short_limit;
        let message = RichMessage {
            channel_id: 42,
            content: Some("offline".to_string()),
            embed: json!({}),
            components: None,
            allowed_user_ids: Vec::new(),
            allowed_role_ids: Vec::new(),
            view_spec: None,
        };
        let limit = std::time::Duration::from_secs(5);
        let edit = tokio::time::timeout(limit, adapter.edit_rich_message(55, &message)).await?;
        let mut raw_body = Map::new();
        raw_body.insert("content".into(), json!("offline"));
        let send_raw = tokio::time::timeout(limit, adapter.send_raw_bounded(42, &raw_body)).await?;
        let edit_raw =
            tokio::time::timeout(limit, adapter.edit_raw_public(42, 55, &raw_body)).await?;
        let react = tokio::time::timeout(limit, adapter.add_reaction(42, 55, "👀")).await?;
        let history =
            tokio::time::timeout(limit, adapter.channel_message_history(42, None)).await?;
        let rest_call = tokio::time::timeout(
            limit,
            adapter.rest(|http| http.get_message(ChannelId::new(42), MessageId::new(55))),
        )
        .await?;
        let rest_until_call = tokio::time::timeout(
            limit,
            adapter.rest_until(tokio::time::Instant::now() + limit, |http| {
                http.get_message(ChannelId::new(42), MessageId::new(55))
            }),
        )
        .await?;
        let rest_upload = tokio::time::timeout(
            limit,
            adapter.rest_upload(|http| http.get_message(ChannelId::new(42), MessageId::new(55))),
        )
        .await?;
        let dm = tokio::time::timeout(limit, adapter.open_dm_channel(7, DmIntent::Reply)).await?;
        let open_dm_res = tokio::time::timeout(limit, adapter.open_dm(7, DmIntent::Reply)).await?;
        let create_ch_res =
            tokio::time::timeout(limit, adapter.create_text_channel(42, "test", None)).await?;
        let resolve_res = tokio::time::timeout(limit, adapter.resolve_user(7)).await?;
        let roles_res =
            tokio::time::timeout(limit, adapter.try_member_role_ids_or_fetch(1, 7)).await?;
        let held = adapter.streamer_voice_lock.lock().await;
        let streamer = tokio::time::timeout(limit, adapter.streamer_voice_invite(1, 7, 42)).await?;
        let community = tokio::time::timeout(limit, adapter.community_voice_invite(1, 42)).await?;
        let streamer_valid =
            tokio::time::timeout(limit, adapter.streamer_voice_invite_valid(1, 7, 42, "x")).await?;
        let community_valid =
            tokio::time::timeout(limit, adapter.community_voice_invite_valid(1, 42, "x")).await?;
        drop(held);
        server.abort();
        assert!(send_raw
            .err()
            .is_some_and(|err| err.contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert!(edit_raw
            .err()
            .is_some_and(|err| err.to_string().contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert_eq!(
            react.err(),
            Some(PortError::Discord(DISCORD_CALL_TIMEOUT_MESSAGE.to_string()))
        );
        assert_eq!(history.err().as_deref(), Some(DISCORD_CALL_TIMEOUT_MESSAGE));
        assert!(matches!(
            rest_call.err(),
            Some(serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))
        ));
        assert!(matches!(
            rest_until_call.err(),
            Some(serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))
        ));
        assert!(matches!(
            rest_upload.err(),
            Some(serenity::Error::Other(DISCORD_CALL_TIMEOUT_MESSAGE))
        ));
        assert!(dm
            .err()
            .is_some_and(|err| err.to_string().contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert_eq!(
            open_dm_res.err(),
            Some(PortError::Discord(DISCORD_CALL_TIMEOUT_MESSAGE.to_string()))
        );
        assert_eq!(
            create_ch_res.err(),
            Some(PortError::Discord(DISCORD_CALL_TIMEOUT_MESSAGE.to_string()))
        );
        assert_eq!(
            resolve_res.err(),
            Some(PortError::Discord(DISCORD_CALL_TIMEOUT_MESSAGE.to_string()))
        );
        assert!(roles_res
            .err()
            .is_some_and(|err| err.contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        for error in [
            edit.err(),
            streamer.err(),
            community.err(),
            streamer_valid.err(),
            community_valid.err(),
        ] {
            let Some(PortError::Discord(message)) = error else {
                return Err("expected a Discord timeout".into());
            };
            assert_eq!(message, "Discord call timed out after 200 ms");
        }
        Ok(())
    }

    async fn read_http_request_head(
        socket: &mut tokio::net::TcpStream,
    ) -> Result<String, std::io::Error> {
        use tokio::io::AsyncReadExt;
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).await?;
            request.push(byte[0]);
        }
        Ok(String::from_utf8_lossy(&request).into_owned())
    }

    async fn write_json_response(
        socket: &mut tokio::net::TcpStream,
        body: &str,
    ) -> Result<(), std::io::Error> {
        use tokio::io::AsyncWriteExt;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await
    }

    #[tokio::test]
    async fn direct_sends_end_at_the_call_limit() -> Result<(), Box<dyn std::error::Error>> {
        use crate::interactions::ChannelSender;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let Ok(head) = read_http_request_head(&mut socket).await else {
                    held.push(socket);
                    continue;
                };
                if head.starts_with("GET ") && head.contains("/users/7") {
                    let body = json!({
                        "id": "7",
                        "username": "tester",
                        "discriminator": "0",
                        "avatar": null
                    })
                    .to_string();
                    let _ = write_json_response(&mut socket, &body).await;
                } else if head.starts_with("POST ") && head.contains("/users/@me/channels") {
                    let body = json!({
                        "id": "99",
                        "type": 1,
                        "last_message_id": null,
                        "recipients": [{
                            "id": "7",
                            "username": "tester",
                            "discriminator": "0",
                            "avatar": null
                        }]
                    })
                    .to_string();
                    let _ = write_json_response(&mut socket, &body).await;
                } else {
                    held.push(socket);
                }
            }
        });
        let mut adapter = DiscordAdapter::from_http(
            serenity::http::HttpBuilder::new("fixture-only-not-a-token")
                .proxy(format!("http://{address}"))
                .ratelimiter_disabled(true)
                .build(),
        );
        let short_limit = std::time::Duration::from_millis(150);
        let inner = Arc::get_mut(&mut adapter).ok_or("adapter is shared")?;
        inner.call_timeout = short_limit;
        inner.upload_timeout = short_limit;

        let outer_limit = std::time::Duration::from_secs(5);
        let channel_send = tokio::time::timeout(
            outer_limit,
            adapter.send_to_channel(42, Some("offline"), &[]),
        )
        .await?;
        let changelog_send = tokio::time::timeout(
            outer_limit,
            ChangelogDiscord::send(&*adapter, 42, Some("offline"), &[], false, None),
        )
        .await?;
        let mut raw_body = Map::new();
        raw_body.insert("content".into(), json!("offline"));
        let raw_send =
            tokio::time::timeout(outer_limit, adapter.send_raw_bounded(42, &raw_body)).await?;
        server.abort();

        assert!(channel_send
            .err()
            .is_some_and(|err| err.contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        assert!(matches!(
            changelog_send.err(),
            Some(ChangelogError::Discord(ref message)) if message.contains(DISCORD_CALL_TIMEOUT_MESSAGE)
        ));
        assert!(raw_send
            .err()
            .is_some_and(|err| err.contains(DISCORD_CALL_TIMEOUT_MESSAGE)));
        Ok(())
    }

    #[tokio::test]
    async fn broker_write_survives_past_call_limit() -> Result<(), Box<dyn std::error::Error>> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let slow_reply = std::time::Duration::from_millis(250);
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let _ = read_http_request_head(&mut socket).await;
            tokio::time::sleep(slow_reply).await;
            let body = json!({
                "id": "999",
                "channel_id": "42",
                "author": {
                    "id": "1",
                    "username": "bot",
                    "discriminator": "0",
                    "avatar": null
                },
                "content": "broker",
                "timestamp": "2026-12-27T00:00:00Z",
                "edited_timestamp": null,
                "tts": false,
                "mention_everyone": false,
                "mentions": [],
                "mention_roles": [],
                "attachments": [],
                "embeds": [],
                "pinned": false,
                "type": 0
            })
            .to_string();
            let _ = write_json_response(&mut socket, &body).await;
        });
        let mut adapter = DiscordAdapter::from_http(
            serenity::http::HttpBuilder::new("fixture-only-not-a-token")
                .proxy(format!("http://{address}"))
                .ratelimiter_disabled(true)
                .build(),
        );
        let short_limit = std::time::Duration::from_millis(80);
        let inner = Arc::get_mut(&mut adapter).ok_or("adapter is shared")?;
        inner.call_timeout = short_limit;
        inner.upload_timeout = short_limit;

        let outer_limit = std::time::Duration::from_secs(5);
        let result = tokio::time::timeout(
            outer_limit,
            DiscordPort::send_channel_message(&*adapter, 42, "broker"),
        )
        .await?;
        server.abort();

        assert_eq!(result, Ok(999));
        Ok(())
    }

    #[test]
    fn broker_antwort_ohne_zielnachricht_wird_nicht_ohne_bezug_gepostet() {
        let reply = ChannelReply {
            message_id: 55,
            allowed_user_ids: vec![7],
        };
        let body = DiscordAdapter::reply_body(42, &reply, "<@7> Einladung ist raus.");
        assert_eq!(
            body["message_reference"],
            json!({"message_id": "55", "channel_id": "42", "fail_if_not_exists": true})
        );
    }

    async fn discord_error(status: u16, body: &str) -> serenity::Error {
        let response = reqwest::Response::from(
            http::Response::builder()
                .status(status)
                .body(body.to_string())
                .expect("HTTP-Antwort"),
        );
        let error =
            serenity::http::ErrorResponse::from_response(response, reqwest::Method::POST).await;
        serenity::Error::Http(serenity::http::HttpError::UnsuccessfulRequest(error))
    }

    fn invalid_form(errors: &str) -> String {
        format!(r#"{{"code": 50035, "message": "Invalid Form Body", "errors": {errors}}}"#)
    }

    #[tokio::test]
    async fn nur_ein_fehlendes_antwortziel_gilt_als_geloeschte_nachricht() {
        let current = discord_error(
            400,
            &invalid_form(
                r#"{"message_reference": {"_errors": [{"code": "MESSAGE_REFERENCE_UNKNOWN_MESSAGE", "message": "Unknown message"}]}}"#,
            ),
        )
        .await;
        assert!(DiscordAdapter::is_unknown_reply_target(&current));
        let other_reference_error = discord_error(
            400,
            &invalid_form(
                r#"{"message_reference": {"_errors": [{"code": "MESSAGE_REFERENCE_INVALID_CHANNEL", "message": "Invalid channel"}]}}"#,
            ),
        )
        .await;
        assert!(!DiscordAdapter::is_unknown_reply_target(
            &other_reference_error
        ));
        let mixed = discord_error(
            400,
            &invalid_form(
                r#"{"message_reference": {"_errors": [{"code": "REPLIES_UNKNOWN_MESSAGE", "message": "Unknown message"}]}, "content": {"_errors": [{"code": "BASE_TYPE_MAX_LENGTH", "message": "Must be 2000 or fewer in length."}]}}"#,
            ),
        )
        .await;
        assert!(!DiscordAdapter::is_unknown_reply_target(&mixed));
        let wrong_status = discord_error(
            403,
            &invalid_form(
                r#"{"message_reference": {"_errors": [{"code": "REPLIES_UNKNOWN_MESSAGE", "message": "Unknown message"}]}}"#,
            ),
        )
        .await;
        assert!(!DiscordAdapter::is_unknown_reply_target(&wrong_status));
        let unknown_target = discord_error(
            400,
            r#"{"code": 50035, "message": "Invalid Form Body", "errors": {"message_reference": {"_errors": [{"code": "REPLIES_UNKNOWN_MESSAGE", "message": "Unknown message"}]}}}"#,
        )
        .await;
        assert!(DiscordAdapter::is_unknown_reply_target(&unknown_target));
        let too_long = discord_error(
            400,
            r#"{"code": 50035, "message": "Invalid Form Body", "errors": {"content": {"_errors": [{"code": "BASE_TYPE_MAX_LENGTH", "message": "Must be 2000 or fewer in length."}]}}}"#,
        )
        .await;
        assert!(!DiscordAdapter::is_unknown_reply_target(&too_long));
        let unknown_channel =
            discord_error(404, r#"{"code": 10003, "message": "Unknown Channel"}"#).await;
        assert!(!DiscordAdapter::is_unknown_reply_target(&unknown_channel));
        assert!(DiscordAdapter::is_unknown_channel(&unknown_channel));
    }

    #[test]
    fn bot_id_wird_aus_ready_geteilt_und_bleibt_prozessstabil() {
        let adapter = DiscordAdapter::new("test-token");
        let shared_id = adapter.bot_user_id_cell();
        assert_eq!(shared_id.get(), None);

        adapter.record_bot_user_id(42);
        assert_eq!(shared_id.get(), Some(&42));
        adapter.record_bot_user_id(42);
        adapter.record_bot_user_id(43);
        assert_eq!(shared_id.get(), Some(&42));
    }

    fn twitch_tracking_spec() -> ViewSpec {
        ViewSpec::TwitchLiveTracking {
            streamer_login: "DeadlockTV".to_string(),
            referral_url: "https://twitch.tv/deadlocktv".to_string(),
            tracking_token: "token-123".to_string(),
            button_label: "Auf Twitch ansehen".to_string(),
        }
    }

    #[test]
    fn view_components_stellt_partner_link_immer_an_zweite_stelle() {
        let live = DiscordAdapter::view_components(&twitch_tracking_spec());
        let live_buttons = live[0]["components"].as_array().expect("live buttons");
        assert_eq!(live_buttons.len(), 2);
        assert_eq!(live_buttons[0]["style"], 1);
        assert_eq!(live_buttons[1]["style"], 5);
        assert_eq!(
            live_buttons[1]["label"],
            DiscordAdapter::STREAMER_PARTNER_BUTTON_LABEL
        );
        assert_eq!(live_buttons[1]["url"], DiscordAdapter::STREAMER_PARTNER_URL);

        let vod = DiscordAdapter::view_components(&ViewSpec::LinkButton {
            label: "VOD anschauen".to_string(),
            url: "https://www.twitch.tv/videos/1".to_string(),
        });
        let vod_buttons = vod[0]["components"].as_array().expect("vod buttons");
        assert_eq!(vod_buttons.len(), 2);
        assert_eq!(vod_buttons[0]["label"], "VOD anschauen");
        assert_eq!(vod_buttons[0]["url"], "https://www.twitch.tv/videos/1");
        assert_eq!(vod_buttons[0]["style"], 5);
        assert_eq!(
            vod_buttons[1]["label"],
            DiscordAdapter::STREAMER_PARTNER_BUTTON_LABEL
        );
        assert_eq!(vod_buttons[1]["url"], DiscordAdapter::STREAMER_PARTNER_URL);
    }

    #[test]
    fn view_components_rendern_scam_revoke_button_wie_python() {
        let spec = ViewSpec::ScamRevoke {
            verdict_id: 42,
            channel_login: "earlysalty".to_string(),
            chatter_login: "sophiaa_star".to_string(),
            action_taken: "banned".to_string(),
        };

        assert_eq!(
            DiscordAdapter::view_components(&spec),
            json!([{
                "type": 1,
                "components": [{
                    "type": 2,
                    "style": 4,
                    "label": "Rückgängig",
                    "custom_id": "scam-revoke:42",
                }],
            }])
        );
    }

    #[test]
    fn rich_body_components_v2_reicht_components_durch_und_haengt_tracking_button_an() {
        let input_components = json!([{
            "type": 17,
            "accent_color": 0xC8A86B,
            "components": [
                {"type": 10, "content": "LIVE"},
                {"type": 12, "items": [{
                    "media": {"url": "https://example.test/preview.jpg"},
                }]},
            ],
        }]);
        let message = RichMessage {
            channel_id: 123,
            content: Some("legacy content".to_string()),
            embed: json!({"title": "legacy embed"}),
            allowed_user_ids: vec![11],
            allowed_role_ids: vec![22],
            view_spec: Some(twitch_tracking_spec()),
            components: Some(input_components.clone()),
        };

        let body = DiscordAdapter::rich_body(&message);

        assert_eq!(body.get("flags"), Some(&json!(32768)));
        assert!(!body.contains_key("content"));
        assert!(!body.contains_key("embeds"));
        assert_eq!(
            body.get("allowed_mentions"),
            Some(&DiscordAdapter::allowed_mentions(&[11], &[22]))
        );
        let components = body
            .get("components")
            .and_then(Value::as_array)
            .expect("components array");
        let input_array = input_components.as_array().expect("input array");
        assert_eq!(components.len(), input_array.len() + 1);
        assert_eq!(&components[0], &input_array[0]);
        assert_eq!(
            components[1],
            json!({
                "type": 1,
                "components": [{
                    "type": 2,
                    "style": 1,
                    "label": "Auf Twitch ansehen",
                    "custom_id": "twitch-live:deadlocktv:token-123",
                }, {
                    "type": 2,
                    "style": 5,
                    "label": DiscordAdapter::STREAMER_PARTNER_BUTTON_LABEL,
                    "url": DiscordAdapter::STREAMER_PARTNER_URL,
                }],
            })
        );
    }

    #[test]
    fn rich_body_ohne_components_bleibt_v1_payload() {
        let message = RichMessage {
            channel_id: 123,
            content: Some("legacy content".to_string()),
            embed: json!({"title": "legacy embed"}),
            allowed_user_ids: vec![11],
            allowed_role_ids: vec![22],
            view_spec: Some(twitch_tracking_spec()),
            components: None,
        };

        let body = DiscordAdapter::rich_body(&message);

        assert_eq!(
            Value::Object(body),
            json!({
                "content": "legacy content",
                "embeds": [{"title": "legacy embed"}],
                "allowed_mentions": {
                    "parse": [],
                    "users": ["11"],
                    "roles": ["22"],
                    "replied_user": false,
                },
                "components": [{
                    "type": 1,
                    "components": [{
                        "type": 2,
                        "style": 1,
                        "label": "Auf Twitch ansehen",
                        "custom_id": "twitch-live:deadlocktv:token-123",
                    }, {
                        "type": 2,
                        "style": 5,
                        "label": DiscordAdapter::STREAMER_PARTNER_BUTTON_LABEL,
                        "url": DiscordAdapter::STREAMER_PARTNER_URL,
                    }],
                }],
            })
        );
    }

    #[test]
    fn rich_body_haengt_nur_nicht_leere_embeds_an() {
        let mut message = RichMessage {
            channel_id: 123,
            content: Some("content only".to_string()),
            embed: json!({}),
            allowed_user_ids: vec![],
            allowed_role_ids: vec![],
            view_spec: None,
            components: None,
        };

        let body = DiscordAdapter::rich_body(&message);

        assert!(!body.contains_key("embeds"));

        message.embed = json!({"description": "x"});
        let body = DiscordAdapter::rich_body(&message);

        assert_eq!(body.get("embeds"), Some(&json!([{"description": "x"}])));
    }

    #[test]
    fn reaction_type_url_encodes_unicode_for_rest_path() {
        let encoded = DiscordAdapter::reaction_type_for_rest("✅").as_data();

        assert_eq!(encoded, "%E2%9C%85");
        assert!(!encoded.contains('✅'));
    }

    #[test]
    fn move_voice_channel_precheck_liefert_404_semantik() {
        assert_eq!(
            DiscordAdapter::move_voice_channel_precheck(None, 1),
            Err(PortError::ChannelNotFound)
        );
        assert_eq!(
            DiscordAdapter::move_voice_channel_precheck(Some(2), 1),
            Err(PortError::ChannelNotFound)
        );
        assert_eq!(
            DiscordAdapter::move_voice_channel_precheck(Some(1), 1),
            Ok(())
        );
    }

    #[test]
    fn reaction_emoji_maps_unicode_and_custom_values() {
        assert_eq!(
            DiscordAdapter::reaction_emoji(&ReactionType::Unicode("👍".to_string())),
            "👍"
        );
        assert_eq!(
            DiscordAdapter::reaction_emoji(&ReactionType::Custom {
                animated: false,
                id: serenity::all::EmojiId::new(123),
                name: Some("party".to_string()),
            }),
            "party:123"
        );
    }

    #[tokio::test]
    async fn invite_snapshot_without_linked_tracker_is_not_current() {
        let adapter = DiscordAdapter::new("test-token");

        assert!(matches!(
            adapter.ensure_invite_snapshot_current(42).await,
            Ok(false)
        ));
    }

    #[test]
    fn remove_role_erkennt_unknown_member_als_member_not_found() {
        assert!(DiscordAdapter::is_unknown_member_response(
            404,
            10007,
            "Unknown Member"
        ));
        assert!(DiscordAdapter::is_unknown_member_response(
            404,
            -1,
            "Unknown Member"
        ));
        assert!(DiscordAdapter::is_unknown_member_response(
            404,
            10013,
            "Unknown User"
        ));
    }

    #[test]
    fn remove_role_mappt_andere_discord_404_nicht_als_member_not_found() {
        assert!(!DiscordAdapter::is_unknown_member_response(
            404,
            10011,
            "Unknown Role"
        ));
        assert!(!DiscordAdapter::is_unknown_member_response(
            404,
            10004,
            "Unknown Guild"
        ));
        assert!(!DiscordAdapter::is_unknown_member_response(
            500,
            0,
            "Internal Server Error"
        ));
    }
}

#[cfg(test)]
#[path = "role_members_tests.rs"]
mod role_members_tests;

#[cfg(test)]
#[path = "guild_scope_tests.rs"]
mod guild_scope_tests;
