use std::collections::BTreeSet;

use dl_community::onboarding::ONBOARD_COMPLETE_ROLE_ID;
use dl_discord::components_v2;
use dl_server_as_code::{effective_channel_permissions, GuildModel, TargetKind};
use serde_json::Value;
use serenity::all::Permissions;

const PLACEHOLDERS: &[&str] = &[
    "beschreibung folgt",
    "text folgt",
    "platzhalter",
    "lorem ipsum",
];

pub(crate) fn check_publishable(model: &GuildModel, components: &[Value]) -> Result<(), String> {
    let mut problems = content_problems(components);
    let channel_ids = linked_channels(model.guild_id, components);

    if !model.roles.contains_key(&ONBOARD_COMPLETE_ROLE_ID) {
        problems.push(format!(
            "Die Mitgliederrolle Deadlocker ({ONBOARD_COMPLETE_ROLE_ID}) fehlt auf dem Server"
        ));
    } else {
        problems.extend(
            channel_ids
                .into_iter()
                .filter_map(|channel_id| channel_problem(model, channel_id)),
        );
    }

    publish_result(problems)
}

pub(crate) fn content_problems(components: &[Value]) -> Vec<String> {
    let mut problems = Vec::new();
    if let Err(problem) = components_v2::validate_limits(components) {
        problems.push(problem);
    }
    components_v2::walk(components, &mut |component| {
        for field in ["content", "label"] {
            if let Some(text) = component.get(field).and_then(Value::as_str) {
                problems.extend(text_problem(text));
            }
        }
    });
    problems
}

pub(crate) fn linked_channels(guild_id: u64, components: &[Value]) -> BTreeSet<u64> {
    let mut channel_ids = BTreeSet::new();
    components_v2::walk(components, &mut |component| {
        for field in ["content", "label"] {
            if let Some(text) = component.get(field).and_then(Value::as_str) {
                channel_ids.extend(mentioned_channel_ids(text));
            }
        }
        channel_ids.extend(
            component
                .get("url")
                .and_then(Value::as_str)
                .and_then(|url| linked_channel_id(guild_id, url)),
        );
    });
    channel_ids
}

pub(crate) fn publish_result(problems: Vec<String>) -> Result<(), String> {
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Veröffentlichung gestoppt: {}",
            problems.join("; ")
        ))
    }
}

fn text_problem(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    if let Some(placeholder) = PLACEHOLDERS.iter().find(|entry| lower.contains(**entry)) {
        return Some(format!(
            "Text enthält den Platzhalter `{placeholder}`: {text}"
        ));
    }
    (text.contains('{') && text.contains('}'))
        .then(|| format!("Text enthält einen nicht ersetzten Baustein: {text}"))
}

fn channel_problem(model: &GuildModel, channel_id: u64) -> Option<String> {
    let Some(channel) = model.channels.get(&channel_id) else {
        return Some(format!("Kanal {channel_id} gibt es auf dem Server nicht"));
    };
    let permissions = Permissions::from_bits_truncate(effective_channel_permissions(
        model,
        channel_id,
        TargetKind::Role,
        ONBOARD_COMPLETE_ROLE_ID,
    ));
    (!permissions.contains(Permissions::VIEW_CHANNEL)).then(|| {
        format!(
            "Kanal `{}` ({channel_id}) ist für normale Mitglieder nicht sichtbar",
            channel.name
        )
    })
}

fn mentioned_channel_ids(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.split("<#")
        .skip(1)
        .filter_map(|rest| rest.split_once('>'))
        .filter_map(|(id, _)| id.parse().ok())
}

fn linked_channel_id(guild_id: u64, url: &str) -> Option<u64> {
    url.strip_prefix(&format!("https://discord.com/channels/{guild_id}/"))?
        .split('/')
        .next()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use dl_discord::components_v2::{action_row, container, link_button, text};
    use dl_server_as_code::{
        ChannelKind, ChannelSpec, OverwriteKey, PermissionOverwriteSpec, RoleSpec,
    };

    use super::*;

    fn role(role_id: u64, name: &str, permissions: Permissions) -> RoleSpec {
        RoleSpec {
            guild_id: 1,
            role_id,
            name: name.to_string(),
            color: 0,
            hoist: false,
            mentionable: false,
            managed: false,
            permissions_bitmask: permissions.bits(),
            position: 0,
        }
    }

    fn overwrite(
        model: &mut GuildModel,
        channel_id: u64,
        role_id: u64,
        allow: Permissions,
        deny: Permissions,
    ) {
        let key = OverwriteKey {
            channel_id,
            target_kind: TargetKind::Role,
            target_id: role_id,
        };
        model.overwrites.insert(
            key.clone(),
            PermissionOverwriteSpec {
                guild_id: 1,
                key,
                allow_bits: allow.bits(),
                deny_bits: deny.bits(),
            },
        );
    }

    fn model() -> GuildModel {
        let view = Permissions::VIEW_CHANNEL;
        let none = Permissions::empty();
        let mut model = GuildModel::new(1);
        model.roles.insert(1, role(1, "@everyone", none));
        model.roles.insert(
            ONBOARD_COMPLETE_ROLE_ID,
            role(ONBOARD_COMPLETE_ROLE_ID, "Deadlocker", view),
        );
        for (channel_id, name) in [(20, "allgemein"), (21, "dev-updates"), (22, "patchnotes")] {
            model.channels.insert(
                channel_id,
                ChannelSpec {
                    guild_id: 1,
                    channel_id,
                    name: name.to_string(),
                    kind: ChannelKind::Text,
                    topic: None,
                    position: 0,
                    parent_category_id: None,
                    nsfw: false,
                    bitrate: None,
                    user_limit: None,
                    rate_limit_per_user: None,
                    default_auto_archive_duration: None,
                    status: None,
                },
            );
        }
        overwrite(&mut model, 21, 1, none, view);
        overwrite(&mut model, 22, 1, none, view);
        overwrite(&mut model, 22, ONBOARD_COMPLETE_ROLE_ID, view, none);
        model
    }

    fn check(content: &str) -> Result<(), String> {
        check_publishable(&model(), &[container(vec![text(content)])])
    }

    #[test]
    fn placeholders_and_open_tokens_are_refused() {
        assert!(check("Allgemein\nBeschreibung folgt.").is_err());
        assert!(check("Geh in {#allgemein}").is_err());
        assert!(check("Alles fertig.").is_ok());
    }

    #[test]
    fn missing_and_hidden_channels_are_refused_by_name() {
        assert!(check("<#20> <#22>").is_ok());
        let error = check("<#21> <#99>").expect_err("hidden and missing");
        assert!(
            error.contains("dev-updates") && error.contains("99"),
            "{error}"
        );

        let link = link_button("Neues", "https://discord.com/channels/1/21");
        let error = check_publishable(&model(), &[action_row(vec![link])]).expect_err("link");
        assert!(error.contains("dev-updates"), "{error}");
    }

    #[test]
    fn missing_member_role_is_refused() {
        let mut model = model();
        model.roles.remove(&ONBOARD_COMPLETE_ROLE_ID);
        assert!(check_publishable(&model, &[text("<#20>")]).is_err());
    }
}
