//! Steam-Link-Voice-Nudge — Port von `cogs/steam_link_voice_nudge.py`.
//!
//! Erinnert User ohne Steam-Verknüpfung per DM, nachdem sie an ihrem
//! ZWEITEN Voice-Tag 30 Minuten am Stück im Voice waren. Einmalig pro User
//! (kv `voice_nudge_done`), Erst-Sichtung in kv `voice_nudge_first_seen`,
//! DM-Referenz in `steam_nudge_state` (Restore des Close-Buttons über die
//! persistente custom_id `nudge_close`).

use dl_discord::{FeatureKey, Scope};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use dl_central_db::kv;
use dl_discord::{
    BridgeInteraction, BridgeReply, ChannelSender, Dispatcher, InteractionHandler,
    InteractionRouter, VoiceEvent,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::{i64_to_u64, opt_i64_to_u64, u64_to_i64};

pub const MIN_VOICE_MINUTES: u64 = 30;
pub const POLL_INTERVAL: Duration = Duration::from_secs(15);
pub const LOG_CHANNEL_ID: u64 = 1374364800817303632;
pub const NUDGE_VIEW_VERSION: i32 = 2;
pub const FIRST_SEEN_NS: &str = "voice_nudge_first_seen";
pub const DONE_NS: &str = "voice_nudge_done";
pub const CLOSE_CUSTOM_ID: &str = "nudge_close";
pub const NUDGE_TEST_TARGET_REQUIRED_TEXT: &str = "Bitte Ziel angeben: `!nudgesend @user`";
/// English-Only-Rolle ist ausgenommen (wie _EXEMPT_DEFAULT).
pub const EXEMPT_ROLE_IDS: [u64; 1] = [1309741866098491479];

const DM_DESCRIPTION: &str = "Schön, dass du so oft in unseren Voice-Lanes bist. Ein Tipp von mir: Verknüpf einmal kurz deinen Steam-Account, dann bekommst du deinen Deadlock-Rang als Rolle, wirst in der Spielersuche richtig einsortiert und dein Live-Status in den Lanes stimmt. Dauert keine Minute, der Knopf unten bringt dich direkt hin. Und wenn du dabei Fragen hast, schreib mir einfach, ich bin per DM da.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NudgeDmOutcome {
    Sent { channel_id: u64, message_id: u64 },
    Uncertain(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NudgeSendResult {
    Sent,
    Uncertain,
    NotSent,
}

/// Discord-Seite des Nudges (Tests mocken sie).
#[async_trait::async_trait]
pub trait NudgePort: Send + Sync {
    /// Ist der User aktuell in irgendeinem Voice-Kanal?
    async fn is_in_voice(&self, guild_id: u64, user_id: u64) -> bool;
    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Result<Vec<u64>, String>;
    async fn send_dm(
        &self,
        user_id: u64,
        embeds: &[Value],
        components: &Value,
    ) -> Result<NudgeDmOutcome, String>;
    async fn send_log(&self, text: String);
    /// Frische Steam-Login-URL (Einmal-Link) vom Rust-Steam-Bot.
    async fn fetch_steam_link_url(&self, user_id: u64) -> Option<String>;
    async fn send_voice_return(&self, _user_id: u64) {}
    async fn delete_message(&self, channel_id: u64, message_id: u64);
    async fn refresh_dm(
        &self,
        channel_id: u64,
        message_id: u64,
        embeds: &[Value],
        components: &Value,
    ) -> Result<bool, String>;
}

#[derive(Debug, Clone)]
struct NudgeState {
    user_id: u64,
    notified: bool,
    message_id: Option<u64>,
    channel_id: Option<u64>,
    view_version: i32,
}

pub struct VoiceNudge {
    pool: PgPool,
    port: Arc<dyn NudgePort>,
    running: tokio::sync::Mutex<HashSet<u64>>,
}

impl VoiceNudge {
    pub fn new(pool: PgPool, port: Arc<dyn NudgePort>) -> Arc<Self> {
        Arc::new(Self {
            pool,
            port,
            running: tokio::sync::Mutex::new(HashSet::new()),
        })
    }

    fn today() -> String {
        chrono::Utc::now().date_naive().to_string()
    }

    async fn kv(&self, ns: &'static str, user_id: u64) -> Option<String> {
        kv::get(&self.pool, ns, &user_id.to_string())
            .await
            .ok()
            .flatten()
    }

    async fn reserve_nudge_done(&self, user_id: u64, force: bool) -> Result<Option<bool>, String> {
        let id = u64_to_i64("bot.kv_store.k", user_id).map_err(|err| err.to_string())?;
        let mut tx = self.pool.begin().await.map_err(|err| err.to_string())?;
        if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, id)
            .await
            .map_err(|err| err.to_string())?
        {
            tx.commit().await.map_err(|err| err.to_string())?;
            return Ok(None);
        }
        let inserted = sqlx::query(
            "INSERT INTO bot.kv_store (ns, k, v) VALUES ($1, $2, 'uncertain') \
             ON CONFLICT (ns, k) DO NOTHING",
        )
        .bind(DONE_NS)
        .bind(user_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?
        .rows_affected()
            == 1;
        tx.commit().await.map_err(|err| err.to_string())?;
        if !inserted && !force {
            return Ok(None);
        }
        Ok(Some(inserted))
    }

    async fn release_nudge_done(&self, user_id: u64) {
        if let Err(err) =
            sqlx::query("DELETE FROM bot.kv_store WHERE ns = $1 AND k = $2 AND v = 'uncertain'")
                .bind(DONE_NS)
                .bind(user_id.to_string())
                .execute(&self.pool)
                .await
        {
            tracing::warn!(%err, user_id, "Nudge: Reservierungs-Merker konnte nicht freigegeben werden");
        }
    }

    async fn remember(&self, ns: &'static str, user_id: u64, value: &str) {
        let result = async {
            let id = u64_to_i64("bot.kv_store.k", user_id)
                .map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
            let mut tx = self.pool.begin().await?;
            if !dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, id).await? {
                sqlx::query(
                    "INSERT INTO bot.kv_store (ns, k, v) VALUES ($1, $2, $3) \
                     ON CONFLICT (ns, k) DO UPDATE SET v = EXCLUDED.v",
                )
                .bind(ns)
                .bind(user_id.to_string())
                .bind(value)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(%err, user_id, ns, "Nudge: Merker speichern fehlgeschlagen");
        }
    }

    async fn is_opted_out(&self, user_id: u64) -> bool {
        let Ok(user_id) = u64_to_i64("core.user_privacy.user_id", user_id) else {
            return true;
        };
        dl_community::privacy::is_opted_out(&self.pool, user_id).await
    }

    async fn has_steam_link(&self, user_id: u64) -> bool {
        let Ok(user_id) = u64_to_i64("core.steam_links.discord_id", user_id) else {
            return false;
        };
        sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1
                  FROM core.steam_links
                 WHERE discord_id = $1
                 LIMIT 1
            ) AS "exists!"
            "#,
            user_id,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    async fn is_refriend_returner(&self, user_id: u64) -> bool {
        let Ok(user_id) = u64_to_i64("core.steam_links.discord_id", user_id) else {
            return false;
        };
        sqlx::query_scalar!(
            r#"
            SELECT EXISTS(
                SELECT 1
                  FROM core.steam_links
                 WHERE discord_id = $1
                   AND is_steam_friend = FALSE
                   -- MUSS mit find_refriend_candidates_for_user in Deadlock-Steam-Bot
                   -- (crates/steam-persistence/src/friends.rs) synchron gehalten werden.
                   AND unlink_reason IN ('inactive_purge', 'friend_missing', 'legacy_unlink')
                   -- Mit REFRIEND_COOLDOWN_DAYS=30 auf der Steam-Seite gekoppelt.
                   AND (
                       refriend_attempted_at IS NULL
                       OR refriend_attempted_at < NOW() - INTERVAL '30 days'
                   )
                 LIMIT 1
            ) AS "exists!"
            "#,
            user_id,
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(false)
    }

    async fn trigger_voice_return(&self, user_id: u64) {
        if self.is_refriend_returner(user_id).await {
            // Schnelle Mehrfach-Joins dürfen bis zum Steam-seitigen Zeitstempel mehrfach feuern;
            // upsert_friend_request ist dort idempotent, daher braucht es hier kein Dedup.
            self.port.send_voice_return(user_id).await;
            tracing::info!(user_id, "Rückkehrer erkannt, voice_return gefeuert");
        } else {
            tracing::debug!(user_id, "kein Rückkehr-Kandidat");
        }
    }

    #[cfg(test)]
    async fn has_active_nudge(&self, user_id: u64) -> bool {
        self.load_nudge_state(user_id)
            .await
            .map(|state| state.notified || state.message_id.is_some())
            .unwrap_or(false)
    }

    async fn active_nudge_blocks_normal_path(&self, user_id: u64) -> bool {
        let Some(state) = self.load_nudge_state(user_id).await else {
            return false;
        };
        if self.refresh_existing_state(&state, false).await {
            return true;
        }
        self.clear_nudge_message_ref(user_id).await;
        state.notified
    }

    pub async fn handle_event(self: &Arc<Self>, event: VoiceEvent) {
        // Nur ECHTE Joins (None → Channel), wie das Original
        let VoiceEvent::Join {
            guild_id, user_id, ..
        } = event
        else {
            return;
        };
        if self.is_opted_out(user_id).await {
            return;
        }
        // Nach dem Opt-out-Gate (Datenschutz gilt auch für Steam-Re-Friend),
        // aber vor den Nudge-Frühausstiegen: Rückkehrer HABEN einen Steam-Link.
        self.trigger_voice_return(user_id).await;

        let roles = match self.port.member_role_ids(guild_id, user_id).await {
            Ok(roles) => roles,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Voice-Nudge übersprungen: Rollen nicht abrufbar");
                return;
            }
        };
        if roles.iter().any(|r| EXEMPT_ROLE_IDS.contains(r)) {
            return;
        }
        if self.has_steam_link(user_id).await
            || self.kv(DONE_NS, user_id).await.is_some()
            || self.active_nudge_blocks_normal_path(user_id).await
        {
            return;
        }

        // Tag 1: nur Erst-Sichtung merken, Nudge frühestens am nächsten Tag
        let today = Self::today();
        match self.kv(FIRST_SEEN_NS, user_id).await {
            None => {
                self.remember(FIRST_SEEN_NS, user_id, &today).await;
                return;
            }
            Some(first_seen) if first_seen == today => return,
            Some(_) => {}
        }

        // 30-Minuten-Voice-Watch (ein Task pro User)
        {
            let mut running = self.running.lock().await;
            if !running.insert(user_id) {
                return;
            }
        }
        let nudge = self.clone();
        tokio::spawn(async move {
            nudge.wait_and_notify(guild_id, user_id).await;
            nudge.running.lock().await.remove(&user_id);
        });
    }

    async fn wait_and_notify(self: &Arc<Self>, guild_id: u64, user_id: u64) {
        let mut seen = Duration::ZERO;
        let target = Duration::from_secs(MIN_VOICE_MINUTES * 60);
        while seen < target {
            tokio::time::sleep(POLL_INTERVAL).await;
            if !self.port.is_in_voice(guild_id, user_id).await {
                return; // früher gegangen
            }
            seen += POLL_INTERVAL;
        }
        if self.has_steam_link(user_id).await {
            return;
        }
        self.send_nudge(user_id).await;
    }

    /// DM bauen + senden + persistieren (Normalpfad; dupliziert aktive States nicht).
    pub async fn send_nudge(&self, user_id: u64) -> bool {
        self.send_nudge_inner(user_id, false).await == NudgeSendResult::Sent
    }

    async fn send_nudge_inner(&self, user_id: u64, force: bool) -> NudgeSendResult {
        if self.is_opted_out(user_id).await {
            return NudgeSendResult::NotSent;
        }
        if !force {
            if self.has_steam_link(user_id).await {
                return NudgeSendResult::NotSent;
            }
            if let Some(state) = self.load_nudge_state(user_id).await {
                if self.refresh_existing_state(&state, false).await {
                    return NudgeSendResult::NotSent;
                }
                self.clear_nudge_message_ref(user_id).await;
                if state.notified {
                    return NudgeSendResult::NotSent;
                }
            }
        }
        let (embed, components) = self.build_dm_payload(user_id).await;
        let reserved_fresh = match self.reserve_nudge_done(user_id, force).await {
            Ok(Some(fresh)) => fresh,
            Ok(None) => return NudgeSendResult::NotSent,
            Err(err) => {
                tracing::warn!(%err, user_id, "Nudge: Reservierung vor DM-Versand fehlgeschlagen");
                return NudgeSendResult::NotSent;
            }
        };

        match self.port.send_dm(user_id, &[embed], &components).await {
            Ok(NudgeDmOutcome::Sent {
                channel_id,
                message_id,
            }) => {
                self.mark_notified(user_id, channel_id, message_id).await;
                self.remember(DONE_NS, user_id, "sent").await;
                self.port
                    .send_log(format!("📨 Steam-Nudge gesendet an <@{user_id}>"))
                    .await;
                NudgeSendResult::Sent
            }
            Ok(NudgeDmOutcome::Uncertain(err)) => {
                tracing::warn!(%err, user_id, "Nudge: DM-Zustellung unklar, wird nicht wiederholt");
                NudgeSendResult::Uncertain
            }
            Err(err) => {
                if reserved_fresh {
                    self.release_nudge_done(user_id).await;
                }
                tracing::info!(%err, user_id, "Nudge: DM fehlgeschlagen (DMs zu?)");
                NudgeSendResult::NotSent
            }
        }
    }

    async fn build_dm_payload(&self, user_id: u64) -> (Value, Value) {
        let steam_url = self.port.fetch_steam_link_url(user_id).await;
        let mut description = DM_DESCRIPTION.to_string();
        if steam_url.is_none() {
            description.push_str(
                "\n\n_Heads-up:_ Der Link-Dienst ist gerade nicht verfügbar. Nutze vorerst **/account_verknüpfen**.",
            );
        }
        let embed = json!({
            "title": "Dein Rang gehört auf den Server",
            "description": description,
            "color": 0x5865F2,
            "footer": { "text": "Kurzbefehle: /account_verknüpfen · /steam unlink · /steam setprimary" },
        });
        let steam_button = match &steam_url {
            Some(url) => {
                json!({ "type": 2, "style": 5, "label": "Mit Steam anmelden", "emoji": {"name": "bebot", "id": "1371194884547023080"}, "url": url })
            }
            None => {
                json!({ "type": 2, "style": 2, "label": "Mit Steam anmelden", "emoji": {"name": "bebot", "id": "1371194884547023080"}, "disabled": true, "custom_id": "nudge_steam_disabled" })
            }
        };
        let components = json!([
            { "type": 1, "components": [steam_button] },
            { "type": 1, "components": [{
                "type": 2, "style": 2, "label": "Schließen", "emoji": {"name": "❌"},
                "custom_id": CLOSE_CUSTOM_ID,
            }]},
        ]);
        (embed, components)
    }

    async fn load_nudge_state(&self, user_id: u64) -> Option<NudgeState> {
        let Ok(user_id) = u64_to_i64("steam_nudge_state.user_id", user_id) else {
            return None;
        };
        let row = sqlx::query!(
            r#"
            SELECT user_id, notified_at, message_id, channel_id, view_version
              FROM steam.steam_nudge_state
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()?;
        Some(NudgeState {
            user_id: i64_to_u64("steam_nudge_state.user_id", row.user_id).ok()?,
            notified: row.notified_at.is_some(),
            message_id: opt_i64_to_u64("steam_nudge_state.message_id", row.message_id)
                .ok()
                .flatten(),
            channel_id: opt_i64_to_u64("steam_nudge_state.channel_id", row.channel_id)
                .ok()
                .flatten(),
            view_version: row.view_version.unwrap_or(0),
        })
    }

    async fn load_all_nudge_states(&self) -> Vec<NudgeState> {
        let rows = sqlx::query!(
            r#"
            SELECT user_id, notified_at, message_id, channel_id, view_version
              FROM steam.steam_nudge_state
             WHERE message_id IS NOT NULL
            "#
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        rows.into_iter()
            .filter_map(|row| {
                let user_id = i64_to_u64("steam_nudge_state.user_id", row.user_id).ok()?;
                Some(NudgeState {
                    user_id,
                    notified: row.notified_at.is_some(),
                    message_id: opt_i64_to_u64("steam_nudge_state.message_id", row.message_id)
                        .ok()
                        .flatten(),
                    channel_id: opt_i64_to_u64("steam_nudge_state.channel_id", row.channel_id)
                        .ok()
                        .flatten(),
                    view_version: row.view_version.unwrap_or(0),
                })
            })
            .collect()
    }

    async fn clear_nudge_message_ref(&self, user_id: u64) {
        let result = match u64_to_i64("steam_nudge_state.user_id", user_id) {
            Ok(user_id) => sqlx::query!(
                r#"
                    UPDATE steam.steam_nudge_state
                       SET message_id = NULL,
                           channel_id = NULL,
                           view_version = 0
                     WHERE user_id = $1
                    "#,
                user_id,
            )
            .execute(&self.pool)
            .await
            .map(|_| ()),
            Err(err) => Err(sqlx::Error::Protocol(err.to_string())),
        };
        if let Err(err) = result {
            tracing::debug!(%err, user_id, "Nudge: Message-Ref-Clear fehlgeschlagen");
        }
    }

    async fn mark_notified(&self, user_id: u64, channel_id: u64, message_id: u64) {
        let result = async {
            let user_id = u64_to_i64("steam_nudge_state.user_id", user_id)
                .map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
            let channel_id = u64_to_i64("steam_nudge_state.channel_id", channel_id)
                .map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
            let message_id = u64_to_i64("steam_nudge_state.message_id", message_id)
                .map_err(|err| sqlx::Error::Protocol(err.to_string()))?;
            let mut tx = self.pool.begin().await?;
            if dl_central_db::lock_user_privacy_and_is_opted_out(&mut tx, user_id).await? {
                return tx.commit().await;
            }
            sqlx::query!(
                r#"
                INSERT INTO steam.steam_nudge_state (
                    user_id, notified_at, message_id, channel_id, view_version
                )
                VALUES ($1, NOW(), $2, $3, $4)
                ON CONFLICT (user_id) DO UPDATE SET
                    notified_at = EXCLUDED.notified_at,
                    message_id = EXCLUDED.message_id,
                    channel_id = EXCLUDED.channel_id,
                    view_version = EXCLUDED.view_version
                "#,
                user_id,
                message_id,
                channel_id,
                NUDGE_VIEW_VERSION,
            )
            .execute(&mut *tx)
            .await?;
            tx.commit().await
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(%err, user_id, "Nudge: State-Persist fehlgeschlagen");
        }
    }

    async fn refresh_existing_state(&self, state: &NudgeState, force: bool) -> bool {
        let Some(message_id) = state.message_id else {
            return state.notified;
        };
        let Some(channel_id) = state.channel_id else {
            return state.notified;
        };
        if !force && state.view_version >= NUDGE_VIEW_VERSION {
            return true;
        }
        if self.is_opted_out(state.user_id).await {
            return true;
        }
        let (embed, components) = self.build_dm_payload(state.user_id).await;
        match self
            .port
            .refresh_dm(channel_id, message_id, &[embed], &components)
            .await
        {
            Ok(true) => {
                self.mark_notified(state.user_id, channel_id, message_id)
                    .await;
                true
            }
            Ok(false) => false,
            Err(err) => {
                tracing::debug!(%err, user_id = state.user_id, "Nudge: bestehende DM konnte nicht aktualisiert werden");
                true
            }
        }
    }

    pub async fn refresh_persistent_messages(&self) {
        for state in self.load_all_nudge_states().await {
            if !self.refresh_existing_state(&state, true).await {
                self.clear_nudge_message_ref(state.user_id).await;
            }
        }
    }
}

/// Close-Button der Nudge-DM (persistent: custom_id `nudge_close`).
struct CloseHandler {
    nudge: Arc<VoiceNudge>,
}

#[async_trait::async_trait]
impl InteractionHandler for CloseHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if let Some(message_id) = interaction.message_id {
            self.nudge
                .port
                .delete_message(interaction.channel_id, message_id)
                .await;
            let user_id = interaction.user_id;
            if let Ok(user_id) = u64_to_i64("steam_nudge_state.user_id", user_id) {
                let _ = sqlx::query!(
                    r#"
                    UPDATE steam.steam_nudge_state
                       SET message_id = NULL,
                           channel_id = NULL,
                           view_version = 0
                     WHERE user_id = $1
                    "#,
                    user_id,
                )
                .execute(&self.nudge.pool)
                .await;
            }
        }
        BridgeReply {
            content: Some("Geschlossen.".to_string()),
            ephemeral: true,
            ..BridgeReply::default()
        }
    }
}

pub fn register(router: &mut InteractionRouter, nudge: Arc<VoiceNudge>) {
    router.on_custom_id(
        CLOSE_CUSTOM_ID,
        Scope::Feature(FeatureKey::DmSteamNudge),
        Arc::new(CloseHandler { nudge }),
    );
}

impl VoiceNudge {
    /// `!nudgesend [@user]` / `!t30` — Admin-Test der Steam-Nudge-DM (Port von
    /// `nudgesend`/`_resolve_test_target`). Ziel = erwähnter User, sonst der
    /// Aufrufer. Opt-out und ausgenommene Rolle werden — wie im Original —
    /// vor dem Versand respektiert. Antwort als Text in denselben Kanal.
    ///
    /// `None`, wenn es kein `!nudgesend`/`!t30`-Befehl ist. Der Aufrufer muss
    /// (am Listener) Admin sein.
    pub async fn nudgesend_reply(
        self: &Arc<Self>,
        content: &str,
        guild_id: u64,
        author_id: u64,
    ) -> Option<String> {
        let default_id = std::env::var("NUDGE_TEST_DEFAULT_ID")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        self.nudgesend_reply_with_default(content, guild_id, author_id, default_id)
            .await
    }

    pub async fn nudgesend_reply_with_default(
        self: &Arc<Self>,
        content: &str,
        guild_id: u64,
        _author_id: u64,
        default_id: Option<u64>,
    ) -> Option<String> {
        let mut parts = content.split_whitespace();
        let root = parts.next()?.to_lowercase();
        if !matches!(root.as_str(), "!nudgesend" | "!t30") {
            return None;
        }
        let Some(target) = parts.find_map(parse_mention).or(default_id) else {
            return Some(NUDGE_TEST_TARGET_REQUIRED_TEXT.to_string());
        };

        let Ok(target_id) = u64_to_i64("core.user_privacy.user_id", target) else {
            return Some("⚠️ Test abgebrochen: Diese Nutzer-ID ist ungültig.".to_string());
        };
        match dl_community::privacy::read_opted_out(&self.pool, target_id).await {
            Ok(false) => {}
            Ok(true) => {
                return Some(
                    "⚠️ Nutzer hat ein Opt-out aktiviert; keine Nudge-DM gesendet.".to_string(),
                );
            }
            Err(err) => {
                tracing::warn!(%err, guild_id, target, "Voice-Nudge-Test abgebrochen: Opt-out nicht lesbar");
                return Some(
                    "⚠️ Test abgebrochen: Opt-out konnte nicht geprüft werden, keine Nudge-DM gesendet."
                        .to_string(),
                );
            }
        }
        let roles = match self.port.member_role_ids(guild_id, target).await {
            Ok(roles) => roles,
            Err(err) => {
                tracing::warn!(%err, guild_id, target, "Voice-Nudge-Test abgebrochen: Rollen nicht abrufbar");
                return Some(
                    "⚠️ Test abgebrochen: Rollen konnten nicht geprüft werden.".to_string(),
                );
            }
        };
        if roles.iter().any(|r| EXEMPT_ROLE_IDS.contains(r)) {
            return Some("ℹ️ Test abgebrochen: Ziel hat eine ausgenommene Rolle.".to_string());
        }

        // force=True im Original: Steam-Link- und State-Check werden übersprungen,
        // die DM geht direkt raus.
        match self.send_nudge_inner(target, true).await {
            NudgeSendResult::Sent => Some(format!("📨 Test-DM an <@{target}> gesendet.")),
            NudgeSendResult::Uncertain => Some(format!(
                "⚠️ Test-DM-Zustellung an <@{target}> ist unklar; bitte prüf direkt bei der Person, ob die Nachricht ankam."
            )),
            NudgeSendResult::NotSent => Some(
                "⚠️ Test-DM konnte nicht gesendet werden (DMs aus? oder bereits benachrichtigt)."
                    .to_string(),
            ),
        }
    }
}

pub fn spawn_restore(nudge: Arc<VoiceNudge>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        nudge.refresh_persistent_messages().await;
    })
}

/// Parst eine einzelne Discord-User-Mention (`<@123>` / `<@!123>`).
fn parse_mention(token: &str) -> Option<u64> {
    let inner = token.strip_prefix("<@")?.strip_suffix('>')?;
    inner.strip_prefix('!').unwrap_or(inner).parse::<u64>().ok()
}

/// Message-Listener für `!nudgesend`/`!t30` (Python: `@commands.hybrid_command`,
/// `administrator`). Folgt dem Muster eines eigenständigen Spawn-/Listener-Tasks:
/// eigener `MessageEvent`-Subscriber, admin-gated, Antwort über den `ChannelSender`.
/// Nicht-Admins werden still ignoriert (kein „fehlende Berechtigung“-Reply).
pub fn spawn_command(
    nudge: Arc<VoiceNudge>,
    dispatcher: &Dispatcher,
    sender: Arc<dyn ChannelSender>,
) -> tokio::task::JoinHandle<()> {
    let mut messages = dispatcher.subscribe_messages(Scope::HomeOnly);
    tokio::spawn(async move {
        loop {
            match messages.recv().await {
                Ok(event) => {
                    let Some(guild_id) = event.guild_id else {
                        continue;
                    };
                    if !event.author_is_admin {
                        continue;
                    }
                    let content = event.content.trim();
                    let Some(reply) = nudge
                        .nudgesend_reply(content, guild_id, event.author_id)
                        .await
                    else {
                        continue;
                    };
                    let _ = sender
                        .send_to_channel(event.channel_id, Some(&reply), &[])
                        .await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

pub fn spawn(nudge: Arc<VoiceNudge>, dispatcher: &Dispatcher) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_voice(Scope::Feature(FeatureKey::DmSteamNudge));
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => nudge.handle_event(event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;
    use std::sync::Mutex as StdMutex;

    struct MockPort {
        in_voice: StdMutex<bool>,
        dms: StdMutex<Vec<u64>>,
        refreshes: StdMutex<Vec<(u64, u64)>>,
        missing_messages: StdMutex<HashSet<(u64, u64)>>,
        logs: StdMutex<Vec<String>>,
        url: Option<String>,
        roles: StdMutex<Vec<u64>>,
        fail_roles: StdMutex<bool>,
        fail_dm: StdMutex<bool>,
        uncertain_dm: StdMutex<bool>,
        voice_returns: StdMutex<Vec<u64>>,
    }

    #[async_trait::async_trait]
    impl NudgePort for MockPort {
        async fn is_in_voice(&self, _g: u64, _u: u64) -> bool {
            *self.in_voice.lock().expect("lock")
        }
        async fn member_role_ids(&self, _g: u64, _u: u64) -> Result<Vec<u64>, String> {
            if *self.fail_roles.lock().expect("lock") {
                return Err("role lookup timed out".to_string());
            }
            Ok(self.roles.lock().expect("lock").clone())
        }
        async fn send_dm(
            &self,
            user_id: u64,
            _embeds: &[Value],
            _components: &Value,
        ) -> Result<NudgeDmOutcome, String> {
            if *self.fail_dm.lock().expect("lock") {
                return Err("forbidden".to_string());
            }
            self.dms.lock().expect("lock").push(user_id);
            if *self.uncertain_dm.lock().expect("lock") {
                return Ok(NudgeDmOutcome::Uncertain("503".to_string()));
            }
            Ok(NudgeDmOutcome::Sent {
                channel_id: 900,
                message_id: 901,
            })
        }
        async fn send_log(&self, text: String) {
            self.logs.lock().expect("lock").push(text);
        }
        async fn fetch_steam_link_url(&self, _u: u64) -> Option<String> {
            self.url.clone()
        }
        async fn send_voice_return(&self, user_id: u64) {
            self.voice_returns.lock().expect("lock").push(user_id);
        }
        async fn delete_message(&self, _c: u64, _m: u64) {}
        async fn refresh_dm(
            &self,
            channel_id: u64,
            message_id: u64,
            _embeds: &[Value],
            _components: &Value,
        ) -> Result<bool, String> {
            if self
                .missing_messages
                .lock()
                .expect("lock")
                .contains(&(channel_id, message_id))
            {
                return Ok(false);
            }
            self.refreshes
                .lock()
                .expect("lock")
                .push((channel_id, message_id));
            Ok(true)
        }
    }

    async fn setup(url: Option<&str>) -> (dl_central_db::TestDb, Arc<VoiceNudge>, Arc<MockPort>) {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(MockPort {
            in_voice: StdMutex::new(true),
            dms: StdMutex::new(Vec::new()),
            refreshes: StdMutex::new(Vec::new()),
            missing_messages: StdMutex::new(HashSet::new()),
            logs: StdMutex::new(Vec::new()),
            url: url.map(str::to_string),
            roles: StdMutex::new(Vec::new()),
            fail_roles: StdMutex::new(false),
            fail_dm: StdMutex::new(false),
            uncertain_dm: StdMutex::new(false),
            voice_returns: StdMutex::new(Vec::new()),
        });
        (db, VoiceNudge::new(pool, port.clone()), port)
    }

    fn lazy_pool() -> PgPool {
        let options =
            sqlx::postgres::PgConnectOptions::from_str("postgres://postgres@127.0.0.1:1/test")
                .expect("connect options");
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(options)
    }

    fn mock_port(url: Option<&str>) -> Arc<MockPort> {
        Arc::new(MockPort {
            in_voice: StdMutex::new(true),
            dms: StdMutex::new(Vec::new()),
            refreshes: StdMutex::new(Vec::new()),
            missing_messages: StdMutex::new(HashSet::new()),
            logs: StdMutex::new(Vec::new()),
            url: url.map(str::to_string),
            roles: StdMutex::new(Vec::new()),
            fail_roles: StdMutex::new(false),
            fail_dm: StdMutex::new(false),
            uncertain_dm: StdMutex::new(false),
            voice_returns: StdMutex::new(Vec::new()),
        })
    }

    #[tokio::test]
    async fn refriend_returner_gate_filtert_exakt() {
        let (_db, nudge, _port) = setup(None).await;
        sqlx::query!(
            r#"
            INSERT INTO core.users (discord_id)
            VALUES (101), (102), (103), (104), (105), (106), (107)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("users");
        sqlx::query!(
            r#"
            INSERT INTO core.steam_links (
                discord_id, steam_id, is_steam_friend, unlink_reason, refriend_attempted_at
            )
            VALUES
                (101, 'inactive-purge', FALSE, 'inactive_purge', NULL),
                (102, 'friend-missing', FALSE, 'friend_missing', NULL),
                (103, 'legacy-unlink', FALSE, 'legacy_unlink', NULL),
                (104, 'no-reason', FALSE, NULL, NULL),
                (105, 'unknown-reason', FALSE, 'user_removed_bot', NULL),
                (106, 'cooldown', FALSE, 'inactive_purge', NOW()),
                (107, 'friend', TRUE, 'inactive_purge', NULL)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("links");

        assert!(nudge.is_refriend_returner(101).await);
        assert!(nudge.is_refriend_returner(102).await);
        assert!(nudge.is_refriend_returner(103).await);
        assert!(!nudge.is_refriend_returner(104).await);
        assert!(!nudge.is_refriend_returner(105).await);
        assert!(!nudge.is_refriend_returner(106).await);
        assert!(!nudge.is_refriend_returner(107).await);
    }

    #[tokio::test]
    async fn handle_event_feuert_voice_return_nur_fuer_berechtigte_rueckkehrer() {
        let (_db, nudge, port) = setup(None).await;
        sqlx::query!(
            r#"
            INSERT INTO core.users (discord_id)
            VALUES (200), (201)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("users");
        sqlx::query!(
            r#"
            INSERT INTO core.steam_links (
                discord_id, steam_id, is_steam_friend, unlink_reason, refriend_attempted_at
            )
            VALUES
                (200, 'returner', FALSE, 'inactive_purge', NULL),
                (201, 'friend', TRUE, NULL, NULL)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("links");

        for user_id in [200, 201] {
            nudge
                .handle_event(VoiceEvent::Join {
                    guild_id: 1,
                    user_id,
                    channel_id: 5,
                })
                .await;
        }

        assert_eq!(port.voice_returns.lock().expect("lock").as_slice(), &[200]);
    }

    #[tokio::test]
    async fn geloeschtes_mitglied_bekommt_keine_neuen_zeilen() {
        let (_dir, nudge, _port) = setup(None).await;
        sqlx::query(
            "INSERT INTO core.user_privacy (user_id, opted_out, deleted_at) \
             VALUES (100, TRUE, clock_timestamp())",
        )
        .execute(&nudge.pool)
        .await
        .expect("erased");
        nudge.mark_notified(100, 900, 901).await;
        nudge.remember(DONE_NS, 100, "sent").await;
        let rows: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM steam.steam_nudge_state WHERE user_id = 100) \
             + (SELECT COUNT(*) FROM bot.kv_store WHERE k = '100')",
        )
        .fetch_one(&nudge.pool)
        .await
        .expect("count");
        assert_eq!(rows, 0);
    }

    #[tokio::test]
    async fn opt_out_verhindert_voice_return_trigger() {
        let (_db, nudge, port) = setup(None).await;
        sqlx::query!(
            r#"
            INSERT INTO core.users (discord_id)
            VALUES (300)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("users");
        sqlx::query!(
            r#"
            INSERT INTO core.steam_links (
                discord_id, steam_id, is_steam_friend, unlink_reason, refriend_attempted_at
            )
            VALUES (300, 'returner-opt-out', FALSE, 'inactive_purge', NULL)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("links");
        sqlx::query!(
            r#"
            INSERT INTO core.user_privacy (user_id, opted_out, updated_at)
            VALUES (300, TRUE, NOW())
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("opt-out");

        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 300,
                channel_id: 5,
            })
            .await;

        assert!(port.voice_returns.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn erster_tag_merkt_nur_vor() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 5,
            })
            .await;
        // Erst-Sichtung gespeichert, kein Task, keine DM
        assert_eq!(
            nudge.kv(FIRST_SEEN_NS, 100).await,
            Some(VoiceNudge::today())
        );
        assert!(port.dms.lock().expect("lock").is_empty());
        assert!(nudge.running.lock().await.is_empty());
    }

    #[tokio::test]
    async fn zweiter_tag_started_watch() {
        let (_dir, nudge, _port) = setup(Some("https://s.test/login")).await;
        // Erst-Sichtung war gestern
        kv::set(&nudge.pool, FIRST_SEEN_NS, "100", "2020-01-01")
            .await
            .expect("kv");
        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 5,
            })
            .await;
        assert!(nudge.running.lock().await.contains(&100));
    }

    #[tokio::test]
    async fn send_nudge_persistiert_und_markiert_done() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        assert!(nudge.send_nudge(100).await);
        assert_eq!(port.dms.lock().expect("lock").clone(), vec![100]);
        assert_eq!(nudge.kv(DONE_NS, 100).await.as_deref(), Some("sent"));
        assert!(nudge.has_active_nudge(100).await);
        assert!(!port.logs.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn nudge_text_ist_concierge_stimme() {
        let nudge = VoiceNudge::new(lazy_pool(), mock_port(Some("https://s.test/login")));
        let (embed, _components) = nudge.build_dm_payload(100).await;
        assert_eq!(embed["title"], "Dein Rang gehört auf den Server");
        assert_eq!(
            embed["description"],
            "Schön, dass du so oft in unseren Voice-Lanes bist. Ein Tipp von mir: Verknüpf einmal kurz deinen Steam-Account, dann bekommst du deinen Deadlock-Rang als Rolle, wirst in der Spielersuche richtig einsortiert und dein Live-Status in den Lanes stimmt. Dauert keine Minute, der Knopf unten bringt dich direkt hin. Und wenn du dabei Fragen hast, schreib mir einfach, ich bin per DM da."
        );
    }

    #[tokio::test]
    async fn restore_persistent_messages_refreshes_gespeicherte_dm() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        sqlx::query!(
            r#"
            INSERT INTO steam.steam_nudge_state (
                user_id, notified_at, message_id, channel_id, view_version
            )
            VALUES (100, NOW(), 901, 900, 1)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("state");

        nudge.refresh_persistent_messages().await;

        assert_eq!(
            port.refreshes.lock().expect("lock").clone(),
            vec![(900, 901)]
        );
        let version = sqlx::query_scalar!(
            r#"
            SELECT view_version AS "view_version!"
              FROM steam.steam_nudge_state
             WHERE user_id = 100
            "#
        )
        .fetch_one(&nudge.pool)
        .await
        .expect("version");
        assert_eq!(version, NUDGE_VIEW_VERSION);
    }

    #[tokio::test]
    async fn normaler_send_refreshes_aktiven_state_und_sendet_nicht_neu() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        sqlx::query!(
            r#"
            INSERT INTO steam.steam_nudge_state (
                user_id, notified_at, message_id, channel_id, view_version
            )
            VALUES (100, NOW(), 901, 900, 1)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("state");

        assert!(!nudge.send_nudge(100).await);
        assert!(port.dms.lock().expect("lock").is_empty());
        assert_eq!(
            port.refreshes.lock().expect("lock").clone(),
            vec![(900, 901)]
        );

        let reply = nudge
            .nudgesend_reply("!nudgesend <@100>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("Test-DM"), "reply: {reply}");
        assert_eq!(port.dms.lock().expect("lock").clone(), vec![100]);
    }

    #[tokio::test]
    async fn handle_event_refreshes_aktiven_state_mit_alter_view_und_sendet_nicht_neu() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        sqlx::query!(
            r#"
            INSERT INTO steam.steam_nudge_state (
                user_id, notified_at, message_id, channel_id, view_version
            )
            VALUES (100, NOW(), 901, 900, 1)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("state");

        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 5,
            })
            .await;

        assert_eq!(
            port.refreshes.lock().expect("lock").clone(),
            vec![(900, 901)]
        );
        assert!(port.dms.lock().expect("lock").is_empty());
        assert!(nudge.running.lock().await.is_empty());
    }

    #[tokio::test]
    async fn handle_event_missing_aktive_message_cleart_nur_messagefelder() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        sqlx::query!(
            r#"
            INSERT INTO steam.steam_nudge_state (
                user_id, notified_at, message_id, channel_id, view_version
            )
            VALUES (100, NOW(), 901, 900, 1)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("state");
        port.missing_messages
            .lock()
            .expect("lock")
            .insert((900, 901));

        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 5,
            })
            .await;

        assert!(port.refreshes.lock().expect("lock").is_empty());
        assert!(port.dms.lock().expect("lock").is_empty());
        assert!(nudge.running.lock().await.is_empty());
        let row = sqlx::query!(
            r#"
            SELECT notified_at, message_id, channel_id, view_version
              FROM steam.steam_nudge_state
             WHERE user_id = 100
            "#
        )
        .fetch_one(&nudge.pool)
        .await
        .expect("state row");
        let notified = row.notified_at;
        let message_id = row.message_id;
        let channel_id = row.channel_id;
        let view_version = row.view_version.unwrap_or(0);
        assert!(notified.is_some());
        assert_eq!(message_id, None);
        assert_eq!(channel_id, None);
        assert_eq!(view_version, 0);
    }

    #[tokio::test]
    async fn dm_fehlschlag_markiert_nicht_done() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        *port.fail_dm.lock().expect("lock") = true;
        assert!(!nudge.send_nudge(100).await);
        assert_eq!(nudge.kv(DONE_NS, 100).await, None);
        assert!(!nudge.has_active_nudge(100).await);
    }

    #[tokio::test]
    async fn bereits_verlinkt_oder_done_wird_uebersprungen() {
        let (_dir, nudge, port) = setup(None).await;
        sqlx::query!(
            r#"
            INSERT INTO core.users (discord_id)
            VALUES (100)
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("user");
        sqlx::query!(
            r#"
            INSERT INTO core.steam_links (
                discord_id, steam_id, verified, primary_account, updated_at
            )
            VALUES (100, 'x', TRUE, TRUE, NOW())
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("link");
        kv::set(&nudge.pool, FIRST_SEEN_NS, "100", "2020-01-01")
            .await
            .expect("kv");
        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 100,
                channel_id: 5,
            })
            .await;
        assert!(nudge.running.lock().await.is_empty());
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[test]
    fn mention_parsen() {
        assert_eq!(parse_mention("<@123>"), Some(123));
        assert_eq!(parse_mention("<@!456>"), Some(456));
        assert_eq!(parse_mention("abc"), None);
    }

    #[tokio::test]
    async fn nudgesend_an_mention_sendet() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        let reply = nudge
            .nudgesend_reply("!nudgesend <@200>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("Test-DM"), "reply: {reply}");
        // DM ging an die Mention (200), nicht an den Aufrufer (9).
        assert_eq!(port.dms.lock().expect("lock").clone(), vec![200]);
    }

    #[tokio::test]
    async fn nudgesend_ohne_mention_ohne_default_fordert_ziel() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        let reply = nudge.nudgesend_reply("!t30", 1, 9).await.expect("reply");
        assert_eq!(reply, NUDGE_TEST_TARGET_REQUIRED_TEXT);
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn nudgesend_ohne_mention_nutzt_default_id() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        let reply = nudge
            .nudgesend_reply_with_default("!t30", 1, 9, Some(777))
            .await
            .expect("reply");
        assert!(reply.contains("Test-DM"), "reply: {reply}");
        assert_eq!(port.dms.lock().expect("lock").clone(), vec![777]);
    }

    #[tokio::test]
    async fn nudgesend_exempt_rolle_bricht_ab() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        *port.roles.lock().expect("lock") = vec![EXEMPT_ROLE_IDS[0]];
        let reply = nudge
            .nudgesend_reply("!nudgesend <@200>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("ausgenommene Rolle"), "reply: {reply}");
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn nudgesend_opt_out_bricht_ab() {
        let (_dir, nudge, port) = setup(Some("https://s.test/login")).await;
        sqlx::query!(
            r#"
            INSERT INTO core.user_privacy (user_id, opted_out, updated_at)
            VALUES (200, TRUE, NOW())
            "#
        )
        .execute(&nudge.pool)
        .await
        .expect("opt-out");
        let reply = nudge
            .nudgesend_reply("!nudgesend <@200>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("Opt-out"), "reply: {reply}");
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn unlesbarer_privacy_status_loest_nichts_aus() {
        let (_db, nudge, port) = setup(Some("https://s.test/login")).await;
        for statement in [
            "INSERT INTO core.users (discord_id) VALUES (300)",
            "INSERT INTO core.steam_links (discord_id, steam_id, is_steam_friend, unlink_reason) \
             VALUES (300, 'returner-unreadable', FALSE, 'inactive_purge')",
            "ALTER TABLE core.user_privacy RENAME TO user_privacy_hidden",
        ] {
            sqlx::query(statement)
                .execute(&nudge.pool)
                .await
                .expect("setup");
        }

        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 300,
                channel_id: 5,
            })
            .await;
        assert!(port.voice_returns.lock().expect("lock").is_empty());

        assert!(!nudge.send_nudge(100).await);
        let reply = nudge
            .nudgesend_reply("!nudgesend <@200>", 1, 9)
            .await
            .expect("reply");

        assert!(reply.contains("Opt-out"), "reply: {reply}");
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn opt_out_laesst_alte_dm_unveraendert() {
        let (_db, nudge, port) = setup(Some("https://s.test/login")).await;
        for statement in [
            "INSERT INTO steam.steam_nudge_state (user_id, notified_at, message_id, channel_id, view_version) \
             VALUES (100, NOW(), 901, 900, 1)",
            "INSERT INTO core.user_privacy (user_id, opted_out) VALUES (100, TRUE)",
        ] {
            sqlx::query(statement)
                .execute(&nudge.pool)
                .await
                .expect("setup");
        }

        nudge.refresh_persistent_messages().await;

        assert!(port.refreshes.lock().expect("lock").is_empty());
        assert!(nudge.has_active_nudge(100).await);
    }

    #[tokio::test]
    async fn kein_nudgesend_befehl_ist_none() {
        let (_dir, nudge, _port) = setup(None).await;
        assert!(nudge.nudgesend_reply("hallo welt", 1, 9).await.is_none());
    }

    #[tokio::test]
    async fn role_lookup_error_skips_nudge_and_aborts_test() {
        let (_db, nudge, port) = setup(Some("https://s.test/login")).await;
        *port.fail_roles.lock().expect("lock") = true;

        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 400,
                channel_id: 5,
            })
            .await;
        assert!(nudge.kv(FIRST_SEEN_NS, 400).await.is_none());
        assert!(port.dms.lock().expect("lock").is_empty());

        let reply = nudge
            .nudgesend_reply("!nudgesend <@400>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("Rollen"), "reply: {reply}");
        assert!(port.dms.lock().expect("lock").is_empty());
    }

    #[tokio::test]
    async fn unclear_nudge_dm_marks_done_and_does_not_repeat_on_next_join() {
        let (_db, nudge, port) = setup(Some("https://s.test/login")).await;
        *port.uncertain_dm.lock().expect("lock") = true;

        assert!(!nudge.send_nudge(500).await);
        assert_eq!(nudge.kv(DONE_NS, 500).await.as_deref(), Some("uncertain"));
        assert_eq!(port.dms.lock().expect("lock").clone(), vec![500]);

        kv::set(&nudge.pool, FIRST_SEEN_NS, "500", "2020-01-01")
            .await
            .expect("kv");
        nudge
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 500,
                channel_id: 5,
            })
            .await;
        assert!(!nudge.running.lock().await.contains(&500));

        let reply = nudge
            .nudgesend_reply("!nudgesend <@501>", 1, 9)
            .await
            .expect("reply");
        assert!(reply.contains("unklar"), "reply: {reply}");
        assert!(
            !reply.contains("konnte nicht gesendet werden"),
            "reply: {reply}"
        );
    }

    #[tokio::test]
    async fn nudge_done_marker_is_reserved_before_send_dm() {
        struct InspectingPort {
            pool: PgPool,
            seen_before_return: StdMutex<Option<Option<String>>>,
        }

        #[async_trait::async_trait]
        impl NudgePort for InspectingPort {
            async fn is_in_voice(&self, _guild_id: u64, _user_id: u64) -> bool {
                false
            }
            async fn member_role_ids(
                &self,
                _guild_id: u64,
                _user_id: u64,
            ) -> Result<Vec<u64>, String> {
                Ok(Vec::new())
            }
            async fn send_dm(
                &self,
                user_id: u64,
                _embeds: &[Value],
                _components: &Value,
            ) -> Result<NudgeDmOutcome, String> {
                let marker = kv::get(&self.pool, DONE_NS, &user_id.to_string())
                    .await
                    .expect("kv get");
                *self.seen_before_return.lock().expect("lock") = Some(marker);
                Ok(NudgeDmOutcome::Uncertain("503".to_string()))
            }
            async fn send_log(&self, _text: String) {}
            async fn fetch_steam_link_url(&self, _user_id: u64) -> Option<String> {
                Some("https://s.test/login".to_string())
            }
            async fn delete_message(&self, _channel_id: u64, _message_id: u64) {}
            async fn refresh_dm(
                &self,
                _channel_id: u64,
                _message_id: u64,
                _embeds: &[Value],
                _components: &Value,
            ) -> Result<bool, String> {
                Ok(true)
            }
        }

        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = Arc::new(InspectingPort {
            pool: db.pool().clone(),
            seen_before_return: StdMutex::new(None),
        });
        let nudge = VoiceNudge::new(db.pool().clone(), port.clone());

        assert!(!nudge.send_nudge(505).await);
        assert_eq!(
            *port.seen_before_return.lock().expect("lock"),
            Some(Some("uncertain".to_string()))
        );
        assert_eq!(nudge.kv(DONE_NS, 505).await.as_deref(), Some("uncertain"));
    }
}
