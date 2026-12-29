use dl_server_as_code::GuildModel;
use serde_json::Value;

use super::onboarding_build::new_member_can_view;
use super::{
    everyone_can_view_and_send, faq_publish, welcome_publish, ServerGuideAction,
    ServerGuideBuildOutput, ServerGuideConfig, ServerGuideResourceChannel,
    ServerGuideWelcomeMessage, DEADLOCK_RANG_CHANNEL_ID, MITSPIELER_SUCHE_CHANNEL_ID,
    RULES_CHANNEL_ID, SERVER_GUIDE_ACTION_TYPE_CHAT, SERVER_GUIDE_ACTION_TYPE_VIEW,
};

const STEPS: [(&str, u64); 3] = [
    ("Account verknüpfen (freiwillig)", DEADLOCK_RANG_CHANNEL_ID),
    ("Mitspieler finden", MITSPIELER_SUCHE_CHANNEL_ID),
    ("Losspielen", dl_voice::router::ROUTER_VC_ID),
];

const PAGES: [(&str, u64); 3] = [
    ("willkommen", welcome_publish::WELCOME_CHANNEL_ID),
    ("regelwerk", RULES_CHANNEL_ID),
    ("server-faq", faq_publish::FAQ_CHANNEL_ID),
];

pub(super) fn build_server_guide_config(
    live_config: &Value,
    model: &GuildModel,
) -> ServerGuideBuildOutput {
    let config = live_welcome_message(live_config).and_then(|welcome_message| {
        let config = approved_config(welcome_message);
        validate_server_guide_config(model, &config).map(|()| config)
    });
    let (config, blockers) = match config {
        Ok(config) => (Some(config), Vec::new()),
        Err(blocker) => (None, vec![blocker]),
    };
    ServerGuideBuildOutput {
        config,
        blockers,
        warnings: Vec::new(),
    }
}

fn live_welcome_message(live_config: &Value) -> Result<ServerGuideWelcomeMessage, String> {
    let live = &live_config["welcome_message"];
    serde_json::from_value::<ServerGuideWelcomeMessage>(live.clone())
        .ok()
        .filter(|welcome| !welcome.message.is_empty() && !welcome.author_ids.is_empty())
        .filter(|welcome| serde_json::to_value(welcome).is_ok_and(|kept| &kept == live))
        .ok_or_else(|| {
            "Die Begrüßung konnte nicht unverändert aus der Live-Konfiguration übernommen werden"
                .to_string()
        })
}

fn approved_config(welcome_message: ServerGuideWelcomeMessage) -> ServerGuideConfig {
    ServerGuideConfig {
        enabled: true,
        welcome_message,
        new_member_actions: STEPS
            .iter()
            .map(|(title, channel_id)| ServerGuideAction {
                channel_id: channel_id.to_string(),
                action_type: SERVER_GUIDE_ACTION_TYPE_VIEW,
                title: (*title).to_string(),
                description: Some(String::new()),
            })
            .collect(),
        resource_channels: PAGES
            .iter()
            .map(|(title, channel_id)| ServerGuideResourceChannel {
                channel_id: channel_id.to_string(),
                title: (*title).to_string(),
                description: Some(String::new()),
            })
            .collect(),
    }
}

pub(super) fn validate_server_guide_config(
    model: &GuildModel,
    config: &ServerGuideConfig,
) -> Result<(), String> {
    if config.new_member_actions.len() < 3 {
        return Err(format!(
            "Server Guide braucht mindestens 3 new_member_actions, gefunden {}",
            config.new_member_actions.len()
        ));
    }

    let mut problems = Vec::new();
    for action in &config.new_member_actions {
        let label = format!("Action `{}`", action.title);
        problems.extend(channel_problem(model, &label, &action.channel_id));
        let unsendable_chat = action.action_type == SERVER_GUIDE_ACTION_TYPE_CHAT
            && !action
                .channel_id
                .parse()
                .is_ok_and(|id| everyone_can_view_and_send(model, id));
        if unsendable_chat {
            problems.push(format!(
                "{label}: Kanal `{}` ist nicht @everyone-sendbar",
                action.channel_id
            ));
        }
    }
    for resource in &config.resource_channels {
        let label = format!("Resource `{}`", resource.title);
        problems.extend(channel_problem(model, &label, &resource.channel_id));
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Server Guide Preview blockiert:\n- {}",
            problems.join("\n- ")
        ))
    }
}

fn channel_problem(model: &GuildModel, label: &str, raw: &str) -> Option<String> {
    let Ok(id) = raw.parse::<u64>() else {
        return Some(format!("{label}: Kanal `{raw}` ist keine Discord-ID"));
    };
    if !model.channels.contains_key(&id) {
        Some(format!("{label}: Kanal `{id}` fehlt"))
    } else if !new_member_can_view(model, id) {
        Some(format!(
            "{label}: Kanal `{id}` ist für neue Mitglieder nicht sichtbar"
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::tests::{live_serverguide_config, serverguide_model};
    use super::*;

    #[test]
    fn keeps_the_live_greeting_byte_for_byte() {
        let live = live_serverguide_config();

        let built = build_server_guide_config(&live, &serverguide_model());
        let config = built.config.expect("config");

        assert_eq!(
            serde_json::to_value(&config.welcome_message).expect("welcome"),
            live["welcome_message"]
        );
        let channels = |ids: Vec<&str>| ids.join(",");
        assert_eq!(
            channels(
                config
                    .new_member_actions
                    .iter()
                    .map(|a| a.channel_id.as_str())
                    .collect()
            ),
            "1398021105339334666,1376335502919335936,1513468587195633674"
        );
        assert_eq!(
            channels(
                config
                    .resource_channels
                    .iter()
                    .map(|r| r.channel_id.as_str())
                    .collect()
            ),
            "1522460852114948166,1315684135175716975,1491953161747955853"
        );
    }

    #[test]
    fn steps_match_the_compass() {
        let compass: toml::Value =
            toml::from_str(include_str!("../../../../../assets/welcome_texts.toml"))
                .expect("compass");
        let steps = compass["step"].as_array().expect("steps");

        assert_eq!(steps.len(), STEPS.len());
        for (index, (step, (title, channel_id))) in steps.iter().zip(STEPS).enumerate() {
            assert_eq!(
                step["title"].as_str(),
                Some(format!("{}. {title}", index + 1).as_str())
            );
            let text = step["text"].as_str().expect("text");
            let key = text
                .split_once("{#")
                .and_then(|(_, rest)| rest.split_once('}'))
                .expect("channel token")
                .0;
            assert_eq!(
                compass["channels"][key].as_str(),
                Some(channel_id.to_string().as_str())
            );
        }
    }

    #[test]
    fn missing_greeting_or_channel_blocks() {
        let without_greeting = build_server_guide_config(&json!({}), &serverguide_model());
        assert!(without_greeting.config.is_none());

        let mut model = serverguide_model();
        model.channels.remove(&dl_voice::router::ROUTER_VC_ID);
        let built = build_server_guide_config(&live_serverguide_config(), &model);
        assert!(built.config.is_none());
        assert!(built.blockers[0].contains(&dl_voice::router::ROUTER_VC_ID.to_string()));
    }
}
