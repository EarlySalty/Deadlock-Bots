use dl_discord::Scope;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dl_discord::components_v2::{
    container, separator, text, ACCENT_GOLD, COMPONENTS_V2_FLAG, MAX_TEXT_CHARS,
};
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, InteractionRouter};
use dl_server_as_code::{GuildModel, RoleSpec};
use serde_json::json;

use super::welcome_publish::{
    load_welcome_config, welcome_repo_root, WelcomeTeamTexts, WELCOME_TEAM_CUSTOM_ID,
};
use super::{normalized_name, ServerSyncError, ServerSyncResult, ServerSyncService};

const TEAM_CACHE_TTL: Duration = Duration::from_secs(600);
const EPHEMERAL_FLAG: u64 = 1 << 6;
const TEAM_LOAD_ERROR: &str = "Die Teamliste lädt gerade nicht. Versuch es gleich noch mal.";
const TEAM_ROLE_ALIASES: &[&[&str]] = &[
    &["Owner", "Server Owner", "Inhaber"],
    &["Moderator", "Mod"],
    &["Community Moderator", "Community Mod"],
    &["Coach"],
];
const TEAM_EXCLUDED_MEMBER_IDS: &[u64] = &[793_214_097_013_080_095];

#[derive(Debug, Clone)]
pub(super) struct WelcomeTeamMember {
    pub(super) user_id: u64,
    pub(super) role_ids: Vec<u64>,
    pub(super) bot: bool,
}

struct CachedTeam {
    loaded_at: Instant,
    blocks: Vec<String>,
}

struct WelcomeTeamHandler {
    service: Arc<ServerSyncService>,
    cache: tokio::sync::Mutex<Option<CachedTeam>>,
}

pub(super) fn register_components(router: &mut InteractionRouter, service: Arc<ServerSyncService>) {
    router.on_custom_id(
        WELCOME_TEAM_CUSTOM_ID,
        Scope::HomeOnly,
        Arc::new(WelcomeTeamHandler {
            service,
            cache: tokio::sync::Mutex::new(None),
        }),
    );
}

#[async_trait::async_trait]
impl InteractionHandler for WelcomeTeamHandler {
    async fn handle(&self, _interaction: BridgeInteraction) -> BridgeReply {
        match self.team_blocks().await {
            Ok(blocks) => team_reply(&blocks),
            Err(error) => {
                tracing::warn!(%error, "Teamliste konnte nicht geladen werden");
                BridgeReply::ephemeral_text(TEAM_LOAD_ERROR)
            }
        }
    }
}

impl WelcomeTeamHandler {
    async fn team_blocks(&self) -> ServerSyncResult<Vec<String>> {
        let mut cache = self.cache.lock().await;
        if let Some(cached) = cache
            .as_ref()
            .filter(|cached| cached.loaded_at.elapsed() < TEAM_CACHE_TTL)
        {
            return Ok(cached.blocks.clone());
        }
        let blocks = load_team_blocks(&self.service).await?;
        *cache = Some(CachedTeam {
            loaded_at: Instant::now(),
            blocks: blocks.clone(),
        });
        Ok(blocks)
    }
}

async fn load_team_blocks(service: &ServerSyncService) -> ServerSyncResult<Vec<String>> {
    let mut warnings = Vec::new();
    let config = load_welcome_config(&welcome_repo_root(), &mut warnings)
        .map_err(ServerSyncError::internal)?;
    for warning in warnings {
        tracing::warn!("{warning}");
    }
    let model = service.fetch_live_guild_model_bounded().await?;
    let members = service.fetch_welcome_team_members().await?;
    let bot_user_id = service.fetch_current_bot_user_id().await?;
    Ok(team_blocks(&model, &members, bot_user_id, &config.team))
}

fn team_reply(blocks: &[String]) -> BridgeReply {
    let mut parts = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            parts.push(separator());
        }
        parts.push(text(block.as_str()));
    }
    BridgeReply {
        components: Some(json!([container(parts)])),
        ephemeral: true,
        message_flags: Some(EPHEMERAL_FLAG | COMPONENTS_V2_FLAG),
        allowed_mentions: Some(json!({ "parse": [] })),
        fallback: Some(Box::new(BridgeReply {
            embeds: vec![json!({
                "description": blocks.join("\n\n"),
                "color": ACCENT_GOLD,
            })],
            ephemeral: true,
            allowed_mentions: Some(json!({ "parse": [] })),
            ..BridgeReply::default()
        })),
        ..BridgeReply::default()
    }
}

fn team_blocks(
    model: &GuildModel,
    members: &[WelcomeTeamMember],
    bot_user_id: u64,
    texts: &WelcomeTeamTexts,
) -> Vec<String> {
    let mut seen_member_ids = BTreeSet::new();
    let roles = TEAM_ROLE_ALIASES
        .iter()
        .filter_map(|aliases| {
            let roles = resolve_roles(model, aliases);
            let Some(shown) = roles.first() else {
                tracing::warn!(role = aliases[0], "Team-Rolle gibt es auf dem Server nicht");
                return None;
            };
            let role_ids = roles.iter().map(|role| role.role_id).collect::<Vec<_>>();
            let mentions = members_for_roles(members, &role_ids)
                .into_iter()
                .filter(|member_id| seen_member_ids.insert(*member_id))
                .map(|member_id| format!("<@{member_id}>"))
                .collect::<Vec<_>>();
            let listed = if mentions.is_empty() {
                texts.empty_role_members.clone()
            } else {
                mentions.join(" ")
            };
            Some(format!("### {}\n{listed}", shown.name))
        })
        .collect::<Vec<_>>();
    let bot = format!(
        "### {}\n<@{bot_user_id}>, {}",
        texts.bot_group_title, texts.bot_description
    );

    let mut remaining = MAX_TEXT_CHARS;
    std::iter::once(format!("## {}", texts.title))
        .chain(roles)
        .chain([bot])
        .map_while(|block| {
            (remaining > 0).then(|| {
                let block = truncate_to_char_budget(&block, remaining);
                remaining -= block.chars().count();
                block
            })
        })
        .collect()
}

fn truncate_to_char_budget(value: &str, max_chars: usize) -> String {
    let char_count = value.chars().count();
    if char_count <= max_chars {
        return value.to_string();
    }
    if max_chars <= 4 {
        return value.chars().take(max_chars).collect();
    }
    value
        .chars()
        .take(max_chars.saturating_sub(4))
        .chain(" ...".chars())
        .collect()
}

fn resolve_roles<'a>(model: &'a GuildModel, aliases: &[&str]) -> Vec<&'a RoleSpec> {
    let normalized_aliases = aliases
        .iter()
        .map(|alias| normalized_name(alias))
        .collect::<BTreeSet<_>>();
    let mut candidates = model
        .roles
        .values()
        .filter(|role| normalized_aliases.contains(&normalized_name(&role.name)))
        .collect::<Vec<_>>();
    candidates.sort_by_key(|role| (role.managed, -role.position, role.role_id));
    candidates
}

fn members_for_roles(team_members: &[WelcomeTeamMember], role_ids: &[u64]) -> Vec<u64> {
    let mut member_ids = team_members
        .iter()
        .filter(|member| {
            !member.bot
                && !TEAM_EXCLUDED_MEMBER_IDS.contains(&member.user_id)
                && member
                    .role_ids
                    .iter()
                    .any(|role_id| role_ids.contains(role_id))
        })
        .map(|member| member.user_id)
        .collect::<Vec<_>>();
    member_ids.sort_unstable();
    member_ids.dedup();
    member_ids
}

#[cfg(test)]
mod tests {
    use serenity::all::Permissions;

    use super::super::welcome_publish::tests::{base_model, role};
    use super::*;

    fn member(user_id: u64, role_ids: &[u64], bot: bool) -> WelcomeTeamMember {
        WelcomeTeamMember {
            user_id,
            role_ids: role_ids.to_vec(),
            bot,
        }
    }

    #[test]
    fn team_blocks_merge_aliases_dedupe_and_exclude() {
        let mut model = base_model();
        for (role_id, name, position) in [
            (30, "Community Moderator", 30),
            (31, "Coach", 10),
            (32, "Community Mod", 20),
            (33, "Moderator", 40),
        ] {
            model
                .roles
                .insert(role_id, role(role_id, name, Permissions::empty(), position));
        }
        let members = [
            member(100, &[30], false),
            member(102, &[30], true),
            member(103, &[31, 33], false),
            member(104, &[32], false),
            member(TEAM_EXCLUDED_MEMBER_IDS[0], &[30, 31, 33], false),
        ];
        let texts = WelcomeTeamTexts {
            title: "Community-Team".to_string(),
            empty_role_members: "aktuell unbesetzt".to_string(),
            bot_group_title: "Bot".to_string(),
            bot_description: "unser Bot.".to_string(),
        };

        assert_eq!(
            team_blocks(&model, &members, 999, &texts),
            [
                "## Community-Team",
                "### Moderator\n<@103>",
                "### Community Moderator\n<@100> <@104>",
                "### Coach\naktuell unbesetzt",
                "### Bot\n<@999>, unser Bot.",
            ]
        );
    }
}
