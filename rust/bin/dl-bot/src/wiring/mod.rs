pub(crate) mod activity;
pub(crate) mod brain;
pub(crate) mod community;
pub(crate) mod moderation;
pub(crate) mod modules;
pub(crate) mod steam;
pub(crate) mod voice;

use crate::dev_access;
use dl_core::runtime_config::lookup as operating_value;
use dl_core::runtime_config::token_by_names;
use dl_core::runtime_config::BROKER_TOKEN_NAMES;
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

pub(crate) fn env(name: &str) -> Option<String> {
    token_by_names(operating_value, &[name])
}

pub(crate) fn broker_token_chain() -> Option<String> {
    token_by_names(operating_value, &BROKER_TOKEN_NAMES)
}

pub(crate) fn warn_if_lagebild_token_empty(token: &str) {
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

pub(crate) fn validate_voice_worker_token<'a>(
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

pub(crate) struct ReadinessReset(pub(crate) Arc<AtomicBool>);

impl Drop for ReadinessReset {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

pub(crate) fn env_u64_default(name: &str, default: u64) -> u64 {
    env(name)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
}

pub(crate) fn env_i64_default(name: &str, default: i64) -> i64 {
    env(name)
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(default)
}

pub(crate) fn env_f64_default(name: &str, default: f64) -> f64 {
    env(name)
        .and_then(|value| value.parse::<f64>().ok())
        .map(|value| value.clamp(0.0, 1.0))
        .unwrap_or(default)
}

pub(crate) fn build_dev_access(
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
pub(crate) fn chat_text_generator(
    use_case: dl_ai::LlmUseCase,
    json_mode: bool,
) -> Option<Arc<dyn dl_ai::TextGenerator>> {
    chat_text_generator_with(use_case, json_mode, operating_value)
}

pub(crate) fn chat_text_generator_with(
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

pub(crate) fn brain_answer_timeout(
    options: &dl_core::runtime_config::AiOptions,
) -> std::time::Duration {
    std::time::Duration::from_millis(
        options
            .brain_api_timeout_ms
            .unwrap_or(dl_core::runtime_config::BRAIN_API_DEFAULT_TIMEOUT_MS),
    )
}

/// Liest `core.discord_platform_connections` fuer den Broker-Endpunkt
/// `twitch-links`.
pub(crate) struct CentralTwitchLinks {
    pub(crate) pool: sqlx::PgPool,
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

pub(crate) struct BrokerChannelInfoGlue {
    pub(crate) adapter: Arc<dl_discord::DiscordAdapter>,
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

pub(crate) fn changelog_command_spec() -> dl_discord::CommandSpec {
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

pub(crate) struct ChangelogPostCommand {
    pub(crate) state: dl_changelog::SharedChangelog,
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
