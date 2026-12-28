use std::collections::BTreeMap;

use dl_server_as_code::{effective_channel_permissions, GuildModel, TargetKind};
use serde_json::{json, Value};
use serenity::all::Permissions;

use super::{
    find_rank_prompt, is_default_channel_target, parse_live_onboarding_config,
    resolve_default_channel_ids, validate_default_channels_7_5, validate_onboarding_prompt_count,
    validate_role_ids_present, NativeOnboardingConfig, NativeOnboardingOption,
    NativeOnboardingPrompt, OnboardingBuildOutput, ServerSyncResult, MITSPIELER_SUCHE_CHANNEL_ID,
};

pub(super) const ACCOUNT_LINK_PROMPT_ID: &str = "1537294348041986090";
pub(super) const INTENT_TITLE: &str = "Was brauchst du gerade?";
pub(super) const INTEREST_TITLE: &str = "Was interessiert dich noch?";

type ServerEmoji = (&'static str, &'static str);

const LFG_EMOJI: ServerEmoji = ("dl_lfg_sucht", "1522801046509064263");
const INVITE_EMOJI: ServerEmoji = ("dl_logo", "1522860295960137778");
const HELP_EMOJI: ServerEmoji = ("dl_rang_einsteiger", "1522801035922636900");

struct Answer {
    title: &'static str,
    description: &'static str,
    emoji: Option<ServerEmoji>,
    role_id: Option<u64>,
    channel_id: Option<u64>,
    ping_without_sender: bool,
}

const INTENT_ANSWERS: [Answer; 3] = [
    Answer {
        title: "Mitspieler",
        description: "Führt zu mitspieler-suche",
        emoji: Some(LFG_EMOJI),
        role_id: None,
        channel_id: Some(MITSPIELER_SUCHE_CHANNEL_ID),
        ping_without_sender: false,
    },
    Answer {
        title: "Einen Deadlock-Invite",
        description: "Führt zu deadlock-invite",
        emoji: Some(INVITE_EMOJI),
        role_id: Some(dl_community::onboarding::ROLE_INVITE_GAST_ID),
        channel_id: Some(dl_community::invite_lounge::CHECK_IN_CHANNEL_ID),
        ping_without_sender: false,
    },
    Answer {
        title: "Hilfe beim Einstieg",
        description: "Führt zur Neue Spieler Lane, ein Pate hilft dir",
        emoji: Some(HELP_EMOJI),
        role_id: Some(dl_community::concierge::FRESHLING_ROLE_ID),
        channel_id: Some(dl_activity::lfg::NEW_PLAYER_LANE_ID),
        ping_without_sender: false,
    },
];

const INTEREST_ANSWERS: [Answer; 6] = [
    Answer {
        title: "Spielersuche",
        description: "Ping, wenn jemand Mitspieler sucht",
        emoji: None,
        role_id: Some(dl_community::onboarding::ROLE_SPIELER_SUCHE_PING_ID),
        channel_id: None,
        ping_without_sender: true,
    },
    Answer {
        title: "Patchnotes",
        description: "Ping bei neuen Patchnotes",
        emoji: None,
        role_id: Some(dl_community::onboarding::ROLE_PATCHNOTES_PING_ID),
        channel_id: None,
        ping_without_sender: false,
    },
    Answer {
        title: "Streams",
        description: "Ping, wenn jemand live geht",
        emoji: None,
        role_id: Some(dl_community::onboarding::ROLE_STREAMS_PING_ID),
        channel_id: None,
        ping_without_sender: true,
    },
    Answer {
        title: "Scrims",
        description: "Schaltet den Scrim-Bereich frei",
        emoji: Some(dl_voice::router::ROUTER_EMOJI_RANKED),
        role_id: Some(dl_community::reaction_roles::SCRIM_SIGNUP_ROLE_ID),
        channel_id: None,
        ping_without_sender: false,
    },
    Answer {
        title: "Custom Games",
        description: "Ping, wenn eine Runde startet",
        emoji: Some(dl_voice::router::ROUTER_EMOJI_BRAWL),
        role_id: Some(dl_community::onboarding::ROLE_CUSTOM_GAMES_ID),
        channel_id: None,
        ping_without_sender: true,
    },
    Answer {
        title: "Turniere",
        description: "Gibt dir die Rolle „Turnier Teilnehmer“",
        emoji: Some(dl_voice::router::ROUTER_EMOJI_CROWN),
        role_id: Some(dl_community::onboarding::ROLE_TURNIER_TEILNEHMER_ID),
        channel_id: None,
        ping_without_sender: false,
    },
];

impl Answer {
    fn covers(&self, option: &NativeOnboardingOption) -> bool {
        match (self.role_id, self.channel_id) {
            (Some(role_id), _) => option.role_ids.contains(&role_id.to_string()),
            (None, Some(channel_id)) => {
                option.role_ids.is_empty() && option.channel_ids == [channel_id.to_string()]
            }
            (None, None) => false,
        }
    }

    fn option(&self, live: &NativeOnboardingConfig) -> NativeOnboardingOption {
        let id = live
            .prompts
            .iter()
            .flat_map(|prompt| prompt.options.iter())
            .find(|option| self.covers(option))
            .and_then(|option| option.id.clone());
        NativeOnboardingOption {
            id,
            title: self.title.to_string(),
            description: Some(self.description.to_string()),
            emoji: self
                .emoji
                .map(|(name, id)| json!({ "id": id, "name": name, "animated": false })),
            role_ids: self.role_id.iter().map(u64::to_string).collect(),
            channel_ids: self.channel_id.iter().map(u64::to_string).collect(),
            extra: BTreeMap::new(),
        }
    }
}

fn approved_answers() -> impl Iterator<Item = &'static Answer> {
    INTENT_ANSWERS.iter().chain(&INTEREST_ANSWERS)
}

pub(super) fn unsent_ping_problems(config: &NativeOnboardingConfig) -> Vec<String> {
    approved_answers()
        .filter(|answer| answer.ping_without_sender)
        .filter(|answer| {
            config
                .prompts
                .iter()
                .flat_map(|prompt| &prompt.options)
                .any(|option| answer.covers(option))
        })
        .map(|answer| {
            format!(
                "Antwort `{}` verspricht einen Ping, den derzeit nichts verschickt",
                answer.title
            )
        })
        .collect()
}

fn dropped_targets_warning(option: &NativeOnboardingOption) -> Option<String> {
    let answers: Vec<&Answer> = approved_answers()
        .filter(|answer| answer.covers(option))
        .collect();
    if answers.is_empty() {
        return None;
    }
    let roles = option.role_ids.iter().filter(|raw| {
        !answers
            .iter()
            .any(|answer| answer.role_id.map(|id| id.to_string()).as_ref() == Some(*raw))
    });
    let channels = option.channel_ids.iter().filter(|raw| {
        !answers
            .iter()
            .any(|answer| answer.channel_id.map(|id| id.to_string()).as_ref() == Some(*raw))
    });
    let dropped: Vec<String> = roles
        .map(|id| format!("Rolle {id}"))
        .chain(channels.map(|id| format!("Kanal {id}")))
        .collect();
    (!dropped.is_empty()).then(|| {
        format!(
            "Antwort `{}` verliert beim Übernehmen: {}",
            option.title,
            dropped.join(", ")
        )
    })
}

fn approved_prompt(
    live: &NativeOnboardingConfig,
    title: &str,
    answers: &[Answer],
    single_select: bool,
    required: bool,
) -> NativeOnboardingPrompt {
    let id = live
        .prompts
        .iter()
        .find(|prompt| {
            prompt
                .options
                .iter()
                .any(|option| answers.iter().any(|answer| answer.covers(option)))
        })
        .and_then(|prompt| prompt.id.clone());
    NativeOnboardingPrompt {
        id,
        prompt_type: 0,
        title: title.to_string(),
        options: answers.iter().map(|answer| answer.option(live)).collect(),
        single_select,
        required,
        in_onboarding: true,
        extra: BTreeMap::new(),
    }
}

pub(super) fn build_welle2b_onboarding_config(
    live_config: &Value,
    model: &GuildModel,
) -> ServerSyncResult<OnboardingBuildOutput> {
    let live = parse_live_onboarding_config(live_config)?;
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let default_channel_ids = default_channels(&live, model, &mut blockers, &mut warnings);
    let rank = rank_prompt(&live, &mut blockers);
    let rank_id = rank.as_ref().and_then(|prompt| prompt.id.clone());
    review_replaced_prompts(&live, rank_id.as_deref(), &mut blockers, &mut warnings);

    let mut prompts = vec![approved_prompt(
        &live,
        INTENT_TITLE,
        &INTENT_ANSWERS,
        true,
        true,
    )];
    prompts.extend(rank);
    prompts.push(approved_prompt(
        &live,
        INTEREST_TITLE,
        &INTEREST_ANSWERS,
        false,
        false,
    ));

    let config = NativeOnboardingConfig {
        prompts,
        default_channel_ids,
        enabled: true,
        mode: live_config.get("mode").cloned().unwrap_or(live.mode),
    };
    if let Err(err) = validate_onboarding_references(model, &config) {
        blockers.push(err);
    }
    blockers.extend(unsent_ping_problems(&config));
    Ok(OnboardingBuildOutput {
        config,
        blockers,
        warnings,
    })
}

fn rank_prompt(
    live: &NativeOnboardingConfig,
    blockers: &mut Vec<String>,
) -> Option<NativeOnboardingPrompt> {
    let Some(prompt) = find_rank_prompt(live) else {
        blockers.push(
            "Rang-Prompt mit 12 Optionen auf die unverifizierten Rang-Rollen wurde in der Live-Onboarding-Config nicht gefunden"
                .to_string(),
        );
        return None;
    };
    if !prompt.required || !prompt.in_onboarding {
        blockers.push(format!(
            "Rang-Frage `{}` ist live keine Pflichtfrage im Onboarding, sie vergibt aber die Mitgliederrolle",
            prompt.title
        ));
    }
    Some(prompt)
}

fn review_replaced_prompts(
    live: &NativeOnboardingConfig,
    rank_id: Option<&str>,
    blockers: &mut Vec<String>,
    warnings: &mut Vec<String>,
) {
    let retired_role_ids =
        dl_community::onboarding::RETIRED_STARTHILFE_ROLE_IDS.map(|id| id.to_string());
    for prompt in &live.prompts {
        if rank_id.is_some() && prompt.id.as_deref() == rank_id {
            continue;
        }
        warnings.extend(prompt.options.iter().filter_map(dropped_targets_warning));
        let covered = prompt
            .options
            .iter()
            .all(|option| approved_answers().any(|answer| answer.covers(option)));
        let retired = prompt.options.iter().any(|option| {
            option
                .role_ids
                .iter()
                .any(|id| retired_role_ids.contains(id))
        });
        if prompt.id.as_deref() == Some(ACCOUNT_LINK_PROMPT_ID) {
            warnings.push(format!(
                "Frage `{}` entfällt: das ist Schritt 1 im Kompass",
                prompt.title
            ));
        } else if retired {
            warnings.push(format!(
                "Frage `{}` entfällt: sie vergibt Rollen der eingestellten Starthilfe",
                prompt.title
            ));
        } else if covered {
            warnings.push(format!(
                "Frage `{}` wird durch die freigegebene Fassung ersetzt",
                prompt.title
            ));
        } else {
            blockers.push(format!(
                "Frage `{}` hat Antworten, die nicht zur freigegebenen Fassung gehören",
                prompt.title
            ));
        }
    }
}

fn default_channels(
    live: &NativeOnboardingConfig,
    model: &GuildModel,
    blockers: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let ids = if live.default_channel_ids.is_empty() {
        resolve_default_channel_ids(model, blockers)
    } else {
        let (kept, dropped): (Vec<String>, Vec<String>) =
            live.default_channel_ids.iter().cloned().partition(|raw| {
                is_default_channel_target(model, raw)
                    && raw.parse().is_ok_and(|id| new_member_can_view(model, id))
            });
        if !dropped.is_empty() {
            warnings.push(format!(
                "Default-Kanäle entfernt, weil sie fehlen oder für neue Mitglieder verborgen sind: {}",
                dropped.join(", ")
            ));
        }
        kept
    };
    if let Err(err) = validate_default_channels_7_5(model, &ids) {
        blockers.push(err);
    }
    ids
}

pub(super) fn new_member_can_view(model: &GuildModel, channel_id: u64) -> bool {
    [
        model.guild_id,
        dl_community::onboarding::ONBOARD_COMPLETE_ROLE_ID,
    ]
    .into_iter()
    .all(|role_id| {
        Permissions::from_bits_truncate(effective_channel_permissions(
            model,
            channel_id,
            TargetKind::Role,
            role_id,
        ))
        .contains(Permissions::VIEW_CHANNEL)
    })
}

pub(super) fn validate_onboarding_references(
    model: &GuildModel,
    config: &NativeOnboardingConfig,
) -> Result<(), String> {
    let mut problems = Vec::new();
    for raw in &config.default_channel_ids {
        if !is_default_channel_target(model, raw) {
            problems.push(format!(
                "default_channel_ids: Kanal oder Kategorie `{raw}` fehlt"
            ));
        }
    }
    for prompt in &config.prompts {
        for option in &prompt.options {
            let context = format!("Prompt `{}` Option `{}`", prompt.title, option.title);
            validate_role_ids_present(model, &context, &option.role_ids, &mut problems);
            for raw in &option.channel_ids {
                problems.extend(option_channel_problem(model, &context, raw));
            }
        }
    }

    if !problems.is_empty() {
        return Err(format!(
            "Native-Onboarding-Apply blockiert:\n- {}",
            problems.join("\n- ")
        ));
    }
    validate_onboarding_prompt_count(config)
}

fn option_channel_problem(model: &GuildModel, context: &str, raw: &str) -> Option<String> {
    let Ok(id) = raw.parse::<u64>() else {
        return Some(format!("{context}: Kanal `{raw}` ist keine Discord-ID"));
    };
    if !model.channels.contains_key(&id) {
        Some(format!("{context}: Kanal `{id}` fehlt"))
    } else if !new_member_can_view(model, id) {
        Some(format!(
            "{context}: Kanal `{id}` ist für neue Mitglieder nicht sichtbar"
        ))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use dl_server_as_code::{OverwriteKey, PermissionOverwriteSpec};

    use super::super::tests::{onboarding_model, rank_live_onboarding_config};
    use super::*;
    use crate::serversync::{ensure_live_onboarding_unchanged, DEFAULT_ONBOARDING_CHANNELS};

    fn unsent_pings() -> Vec<String> {
        ["Spielersuche", "Streams", "Custom Games"]
            .map(|title| {
                format!("Antwort `{title}` verspricht einen Ping, den derzeit nichts verschickt")
            })
            .to_vec()
    }

    fn build(live: &Value, model: &GuildModel) -> OnboardingBuildOutput {
        build_welle2b_onboarding_config(live, model).expect("build")
    }

    fn hide(model: &mut GuildModel, channel_id: u64) {
        let key = OverwriteKey {
            channel_id,
            target_kind: TargetKind::Role,
            target_id: model.guild_id,
        };
        model.overwrites.insert(
            key.clone(),
            PermissionOverwriteSpec {
                guild_id: model.guild_id,
                key,
                allow_bits: 0,
                deny_bits: Permissions::VIEW_CHANNEL.bits(),
            },
        );
    }

    #[test]
    fn builds_three_approved_prompts_in_order_and_keeps_ids() {
        let live = rank_live_onboarding_config();
        let built = build(&live, &onboarding_model());

        assert_eq!(built.blockers, unsent_pings());
        let prompts = &built.config.prompts;
        assert_eq!(
            prompts.iter().map(|p| p.title.as_str()).collect::<Vec<_>>(),
            [INTENT_TITLE, "Dein Rang", INTEREST_TITLE]
        );
        assert_eq!(prompts[0].id.as_deref(), Some("intent-prompt"));
        assert_eq!(prompts[2].id.as_deref(), Some("interest-prompt"));
        assert_eq!(
            serde_json::to_value(&prompts[1]).expect("rank"),
            live["prompts"][3]
        );
        let ids = |index: usize| {
            prompts[index]
                .options
                .iter()
                .map(|o| (o.title.as_str(), o.id.as_deref()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(0),
            [
                ("Mitspieler", Some("intent-lfg")),
                ("Einen Deadlock-Invite", Some("intent-invite")),
                ("Hilfe beim Einstieg", Some("intent-help")),
            ]
        );
        assert_eq!(
            ids(2),
            [
                ("Spielersuche", Some("ping-lfg")),
                ("Patchnotes", Some("ping-patchnotes")),
                ("Streams", Some("ping-streams")),
                ("Scrims", Some("interest-scrims")),
                ("Custom Games", Some("interest-customs")),
                ("Turniere", Some("interest-turniere")),
            ]
        );
        assert_eq!(
            built.config.default_channel_ids,
            DEFAULT_ONBOARDING_CHANNELS
                .iter()
                .map(|(_, id)| id.to_string())
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn second_build_on_the_applied_config_changes_nothing() {
        let model = onboarding_model();
        let first = build(&rank_live_onboarding_config(), &model).config;
        let applied = serde_json::to_value(&first).expect("config");

        let second = build(&applied, &model);

        assert_eq!(second.blockers, unsent_pings());
        assert_eq!(second.config, first);
    }

    #[test]
    fn ping_without_a_sender_blocks_the_apply_and_stays_in_the_preview() {
        let built = build(&rank_live_onboarding_config(), &onboarding_model());

        assert_eq!(unsent_ping_problems(&built.config), unsent_pings());
        assert_eq!(
            built.config.prompts[2].options.len(),
            INTEREST_ANSWERS.len()
        );
    }

    #[test]
    fn extra_role_and_channel_of_a_covered_answer_are_named() {
        let mut live = rank_live_onboarding_config();
        live["prompts"][0]["options"][0]["channel_ids"] =
            json!([MITSPIELER_SUCHE_CHANNEL_ID.to_string()]);
        live["prompts"][0]["options"][1]["role_ids"] = json!([
            dl_community::onboarding::ROLE_INVITE_GAST_ID.to_string(),
            "424242"
        ]);
        live["prompts"][0]["options"][1]["channel_ids"] = json!(["434343"]);

        let built = build(&live, &onboarding_model());

        assert!(built
            .warnings
            .iter()
            .any(|w| w.ends_with("verliert beim Übernehmen: Rolle 424242, Kanal 434343")));
    }

    #[test]
    fn hidden_answer_channel_blocks() {
        let mut model = onboarding_model();
        hide(&mut model, dl_community::invite_lounge::CHECK_IN_CHANNEL_ID);

        let built = build(&rank_live_onboarding_config(), &model);

        assert!(built
            .blockers
            .iter()
            .any(|b| b.contains("für neue Mitglieder nicht sichtbar")));
    }

    #[test]
    fn missing_answer_channel_and_role_block() {
        let mut model = onboarding_model();
        model.channels.remove(&dl_activity::lfg::NEW_PLAYER_LANE_ID);
        model
            .roles
            .remove(&dl_community::onboarding::ROLE_STREAMS_PING_ID);

        let blockers = build(&rank_live_onboarding_config(), &model).blockers;

        let all = blockers.join("\n");
        assert!(all.contains(&dl_activity::lfg::NEW_PLAYER_LANE_ID.to_string()));
        assert!(all.contains(&dl_community::onboarding::ROLE_STREAMS_PING_ID.to_string()));
    }

    #[test]
    fn unknown_live_answer_blocks_instead_of_being_deleted() {
        let mut live = rank_live_onboarding_config();
        live["prompts"][1]["options"][0]["role_ids"] = json!(["424242"]);

        let built = build(&live, &onboarding_model());

        assert!(built
            .blockers
            .iter()
            .any(|b| b.contains("nicht zur freigegebenen Fassung")));
    }

    #[test]
    fn hidden_default_channel_is_dropped_and_reported() {
        let mut model = onboarding_model();
        let hidden = DEFAULT_ONBOARDING_CHANNELS[4].1;
        hide(&mut model, hidden);

        let built = build(&rank_live_onboarding_config(), &model);

        assert!(!built
            .config
            .default_channel_ids
            .contains(&hidden.to_string()));
        assert!(built
            .warnings
            .iter()
            .any(|w| w.contains(&hidden.to_string())));
    }

    #[test]
    fn apply_guard_still_sees_owner_edits() {
        let live = rank_live_onboarding_config();
        let live_at_preview = parse_live_onboarding_config(&live).expect("live");
        assert!(ensure_live_onboarding_unchanged(&live_at_preview, &live).is_ok());

        let mut changed = live.clone();
        changed["prompts"][2]["title"] = json!("Neu vom Owner");
        assert!(ensure_live_onboarding_unchanged(&live_at_preview, &changed).is_err());
    }
}
