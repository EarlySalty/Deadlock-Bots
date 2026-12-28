use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dl_discord::components_v2::{
    action_row, attachment_url, button, container, gallery, link_button, separator, text,
    ButtonStyle, COMPONENTS_V2_FLAG,
};
use dl_server_as_code::{ChannelSpec, GuildModel};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::publish_check::{check_publishable, publish_result};

pub const WELCOME_CHANNEL_ID: u64 = 1_522_460_852_114_948_166;
pub const WELCOME_BANNER_DIR: &str = "assets/welcome-banners";
pub const WELCOME_BANNER_FILE: &str = "hero.png";
pub const WELCOME_TEXTS_FILE: &str = "assets/welcome_texts.toml";
pub const WELCOME_MARKER_PREFIX: &str = "serversync:welcome:";
pub const WELCOME_PAYLOAD_FORMAT: &str = "3";
pub const WELCOME_PAYLOAD_FORMAT_KEY: &str = "welcome_payload_format";
pub const WELCOME_TEAM_CUSTOM_ID: &str = "welcome:team";
pub const WELCOME_MESSAGE_SECTION: &str = "hero";

const WELCOME_DEFAULT_TEXTS: &str = include_str!("../../../../../assets/welcome_texts.toml");
const CHANNEL_TOKEN_START: &str = "{#";

const STORED_SECTION_IDS: &[&str] = &[
    WELCOME_MESSAGE_SECTION,
    "navigation",
    "team",
    "paten",
    "socials",
    "quickstart",
];
const LEGACY_SECTION_TITLES: &[(&str, &str)] = &[
    ("hero", "Willkommen"),
    ("navigation", "Kanal-Navigation"),
    ("team", "Community-Team"),
    ("socials", "Links & Socials"),
    ("quickstart", "Schnellstart"),
];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WelcomeConfig {
    texts: WelcomeTexts,
    step: Vec<WelcomeStep>,
    group: Vec<WelcomeGroup>,
    channels: BTreeMap<String, String>,
    urls: WelcomeUrls,
    buttons: WelcomeButtons,
    pub(super) team: WelcomeTeamTexts,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeTexts {
    steps_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeStep {
    title: String,
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeGroup {
    title: String,
    channels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeUrls {
    website: String,
    twitch_earlysalty: String,
    twitch_dach_lock: String,
    youtube: String,
    streamer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeButtons {
    website: String,
    twitch_earlysalty: String,
    twitch_dach_lock: String,
    youtube: String,
    streamer: String,
    team: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WelcomeTeamTexts {
    pub(super) title: String,
    pub(super) empty_role_members: String,
    pub(super) bot_group_title: String,
    pub(super) bot_description: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WelcomePublishOutput {
    pub guild_id: u64,
    pub channel_id: u64,
    pub channel_name: String,
    pub dry_run: bool,
    pub payload_format: String,
    pub stored_payload_format: Option<String>,
    pub warnings: Vec<String>,
    pub action: String,
    pub message_id: Option<u64>,
    pub banner: WelcomeBannerOutput,
    pub payload: WelcomeMessagePayload,
    pub stored_message_ids: BTreeMap<String, Vec<u64>>,
    pub surplus_message_ids: Vec<u64>,
    pub deleted_message_ids: Vec<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WelcomeBannerOutput {
    pub filename: String,
    pub relative_path: String,
    pub present: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WelcomeMessagePayload {
    pub flags: u64,
    pub allowed_mentions: WelcomeAllowedMentions,
    pub components: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<WelcomePayloadAttachment>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WelcomeAllowedMentions {
    pub parse: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WelcomePayloadAttachment {
    pub id: u8,
    pub filename: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[cfg(test)]
#[test]
#[ignore = "isolierte Releaseprobe mit kopiertem Testbinary"]
fn release_root_probe_child() {
    if std::env::var("DL_BOT_RELEASE_ROOT_PROBE_CHILD").as_deref() != Ok("1") {
        let release = tempfile::tempdir().expect("Isolierte Releaseprobe");
        let binary = release.path().join("dl-bot-test");
        std::fs::copy(std::env::current_exe().expect("Testbinary"), &binary)
            .expect("Testbinary kopieren");
        let assets = release.path().join("assets");
        std::fs::create_dir(&assets).expect("Releaseassets");
        for (name, content) in [
            (
                "team_application_texts.toml",
                include_str!("../../../../../assets/team_application_texts.toml"),
            ),
            (
                "paten_leitfaden.toml",
                include_str!("../../../../../assets/paten_leitfaden.toml"),
            ),
            (
                "welcome_texts.toml",
                include_str!("../../../../../assets/welcome_texts.toml"),
            ),
            (
                "rang_guide_texts.toml",
                include_str!("../../../../../assets/rang_guide_texts.toml"),
            ),
        ] {
            std::fs::write(assets.join(name), content).expect("Revisionsgebundene Releaseasset");
        }
        let status = std::process::Command::new(&binary)
            .args([
                "--exact",
                "serversync::welcome_publish::release_root_probe_child",
                "--include-ignored",
            ])
            .env("DL_BOT_RELEASE_ROOT_PROBE_CHILD", "1")
            .current_dir(release.path())
            .status()
            .expect("Releaseprobe starten");
        assert!(status.success(), "Releaseprobe fehlgeschlagen: {status}");
        return;
    }
    let root =
        crate::runtime_assets::validated_release_root().expect("Assets neben dem kopierten Binary");
    assert_eq!(
        root,
        std::env::current_exe()
            .expect("Testbinary")
            .parent()
            .expect("Releasewurzel")
    );
    assert_eq!(welcome_repo_root(), root);
    assert_eq!(super::rang_guide_publish::rang_guide_repo_root(), root);
    assert!(root.join(WELCOME_TEXTS_FILE).is_file());
    assert!(root
        .join(super::rang_guide_publish::RANG_GUIDE_TEXTS_FILE)
        .is_file());
}

pub fn welcome_repo_root() -> PathBuf {
    crate::runtime_assets::release_root().expect("Releasewurzel des laufenden Bot-Binarys fehlt")
}

pub fn welcome_legacy_message_id_key(section_id: &str) -> String {
    format!("welcome_message_id_{section_id}")
}

pub fn welcome_message_id_key(section_id: &str, message_index: usize) -> String {
    crate::serversync::static_v2_message_id_key(
        &welcome_message_id_key_prefix(section_id),
        message_index,
    )
}

pub fn welcome_message_id_key_prefix(section_id: &str) -> String {
    format!("welcome_message_id_{section_id}_")
}

pub fn welcome_stored_section_ids() -> &'static [&'static str] {
    STORED_SECTION_IDS
}

pub fn welcome_section_id_from_marker(marker: &str) -> Option<&'static str> {
    let section_id = marker.strip_prefix(WELCOME_MARKER_PREFIX)?;
    STORED_SECTION_IDS
        .iter()
        .find(|known| **known == section_id)
        .copied()
}

pub fn welcome_section_id_from_title(title: &str) -> Option<&'static str> {
    LEGACY_SECTION_TITLES
        .iter()
        .find(|(_, section_title)| *section_title == title)
        .map(|(section_id, _)| *section_id)
}

pub fn welcome_known_message_ids(
    stored: &BTreeMap<String, Vec<u64>>,
    discovered: &BTreeMap<String, Vec<u64>>,
) -> Vec<u64> {
    let mut known = Vec::new();
    for ids in [stored, discovered] {
        for id in STORED_SECTION_IDS
            .iter()
            .filter_map(|section_id| ids.get(*section_id))
            .flatten()
        {
            if !known.contains(id) {
                known.push(*id);
            }
        }
    }
    known
}

pub(super) fn load_welcome_config(
    repo_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<WelcomeConfig, String> {
    let mut table = parse_welcome_table(WELCOME_DEFAULT_TEXTS)?;
    match dl_core::optional_file::read_to_string(&repo_root.join(WELCOME_TEXTS_FILE))
        .map_err(|reason| format!("Welcome-Textdatei `{WELCOME_TEXTS_FILE}` {reason}"))?
    {
        Some(raw) => merge_tables(&mut table, parse_welcome_table(&raw)?),
        None => warnings.push(format!(
            "Welcome-Textdatei `{WELCOME_TEXTS_FILE}` fehlt; der eingebaute Stand wird verwendet"
        )),
    }
    toml::Value::Table(table)
        .try_into()
        .map_err(welcome_parse_error)
}

fn parse_welcome_table(raw: &str) -> Result<toml::Table, String> {
    raw.parse().map_err(welcome_parse_error)
}

fn welcome_parse_error(error: toml::de::Error) -> String {
    format!("Welcome-Textdatei `{WELCOME_TEXTS_FILE}` konnte nicht geparst werden: {error}")
}

fn merge_tables(target: &mut toml::Table, source: toml::Table) {
    for (key, value) in source {
        match (target.get_mut(&key), value) {
            (Some(toml::Value::Table(existing)), toml::Value::Table(incoming)) => {
                merge_tables(existing, incoming);
            }
            (_, value) => {
                target.insert(key, value);
            }
        }
    }
}

pub fn build_welcome_publish_output(
    model: &GuildModel,
    repo_root: &Path,
    stored_message_ids: &BTreeMap<String, Vec<u64>>,
    stored_payload_format: Option<&str>,
    dry_run: bool,
) -> Result<WelcomePublishOutput, String> {
    let welcome_channel = model.channels.get(&WELCOME_CHANNEL_ID).ok_or_else(|| {
        format!("Der Willkommenskanal mit der ID {WELCOME_CHANNEL_ID} fehlt auf dem Server")
    })?;
    let mut warnings = Vec::new();
    let config = load_welcome_config(repo_root, &mut warnings)?;
    let (banner, attachments) = welcome_banner(repo_root, &mut warnings)?;
    let components = compass_components(model, &config, &attachments)?;
    check_publishable(model, &components)?;

    Ok(WelcomePublishOutput {
        guild_id: model.guild_id,
        channel_id: welcome_channel.channel_id,
        channel_name: welcome_channel.name.clone(),
        dry_run,
        payload_format: WELCOME_PAYLOAD_FORMAT.to_string(),
        stored_payload_format: stored_payload_format.map(str::to_string),
        warnings,
        action: "planned_post".to_string(),
        message_id: None,
        banner,
        payload: WelcomeMessagePayload {
            flags: COMPONENTS_V2_FLAG,
            allowed_mentions: WelcomeAllowedMentions { parse: Vec::new() },
            components,
            attachments,
        },
        stored_message_ids: stored_message_ids.clone(),
        surplus_message_ids: Vec::new(),
        deleted_message_ids: Vec::new(),
    })
}

impl WelcomePublishOutput {
    pub fn settle(&mut self, action: &str, message_id: Option<u64>, known_message_ids: &[u64]) {
        self.action = action.to_string();
        self.message_id = message_id;
        self.surplus_message_ids = known_message_ids
            .iter()
            .copied()
            .filter(|known| Some(*known) != message_id)
            .collect();
    }
}

fn compass_components(
    model: &GuildModel,
    config: &WelcomeConfig,
    attachments: &[WelcomePayloadAttachment],
) -> Result<Vec<Value>, String> {
    let mut problems = Vec::new();
    let mut parts = Vec::new();
    if !attachments.is_empty() {
        let urls = attachments
            .iter()
            .map(|attachment| attachment_url(&attachment.filename))
            .collect::<Vec<_>>();
        parts.push(gallery(&urls));
    }
    parts.push(text(format!("### {}", config.texts.steps_title)));
    for step in &config.step {
        let body = mention_channels(model, &config.channels, &step.text, &mut problems);
        parts.push(text(format!("**{}**\n{body}", step.title)));
    }
    parts.push(separator());
    for group in &config.group {
        let mentions = group
            .channels
            .iter()
            .filter_map(|key| channel_mention(model, &config.channels, key, &mut problems))
            .collect::<Vec<_>>()
            .join(" · ");
        parts.push(text(format!("**{}**\n{mentions}", group.title)));
    }
    parts.extend(link_rows(&config.urls, &config.buttons));
    publish_result(problems)?;
    Ok(vec![container(parts)])
}

fn link_rows(urls: &WelcomeUrls, labels: &WelcomeButtons) -> Vec<Value> {
    let channels = [
        (&labels.website, &urls.website),
        (&labels.twitch_earlysalty, &urls.twitch_earlysalty),
        (&labels.twitch_dach_lock, &urls.twitch_dach_lock),
        (&labels.youtube, &urls.youtube),
    ]
    .into_iter()
    .filter_map(|(label, url)| optional_link(label, url))
    .collect::<Vec<_>>();
    let mut community = Vec::from_iter(optional_link(&labels.streamer, &urls.streamer));
    community.push(button(
        ButtonStyle::Secondary,
        &labels.team,
        WELCOME_TEAM_CUSTOM_ID,
    ));
    [channels, community]
        .into_iter()
        .filter(|buttons| !buttons.is_empty())
        .map(action_row)
        .collect()
}

fn optional_link(label: &str, url: &str) -> Option<Value> {
    let url = url.trim();
    (!url.is_empty()).then(|| link_button(label, url))
}

fn mention_channels(
    model: &GuildModel,
    channels: &BTreeMap<String, String>,
    raw: &str,
    problems: &mut Vec<String>,
) -> String {
    let mut output = String::new();
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once(CHANNEL_TOKEN_START) {
        output.push_str(before);
        let Some((key, tail)) = after.split_once('}') else {
            problems.push(format!("Kanal-Baustein ohne schließende Klammer: {raw}"));
            return output;
        };
        output.extend(channel_mention(model, channels, key, problems));
        rest = tail;
    }
    output.push_str(rest);
    output
}

fn channel_mention(
    model: &GuildModel,
    channels: &BTreeMap<String, String>,
    key: &str,
    problems: &mut Vec<String>,
) -> Option<String> {
    match configured_channel(model, channels, key) {
        Ok(channel) => Some(format!("<#{}>", channel.channel_id)),
        Err(problem) => {
            problems.push(problem);
            None
        }
    }
}

fn welcome_banner(
    repo_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<(WelcomeBannerOutput, Vec<WelcomePayloadAttachment>), String> {
    let relative_path = format!("{WELCOME_BANNER_DIR}/{WELCOME_BANNER_FILE}");
    let bytes = super::read_optional_banner(
        repo_root,
        "Welcome",
        &relative_path,
        "Nachricht wird ohne Bild gebaut",
        warnings,
    )?;
    let banner = WelcomeBannerOutput {
        filename: WELCOME_BANNER_FILE.to_string(),
        relative_path,
        present: bytes.is_some(),
    };
    let attachments = bytes
        .map(|bytes| WelcomePayloadAttachment {
            id: 0,
            filename: WELCOME_BANNER_FILE.to_string(),
            bytes,
        })
        .into_iter()
        .collect();
    Ok((banner, attachments))
}

fn configured_channel<'a>(
    model: &'a GuildModel,
    channels: &BTreeMap<String, String>,
    key: &str,
) -> Result<&'a ChannelSpec, String> {
    let raw = channels
        .get(key)
        .ok_or_else(|| format!("Kanal `{key}` hat unter [channels] keinen Eintrag"))?;
    let channel_id = raw
        .parse::<u64>()
        .map_err(|_| format!("Kanal `{key}`: `{raw}` ist keine gültige Kanal-ID"))?;
    model.channels.get(&channel_id).ok_or_else(|| {
        format!("Kanal `{key}`: auf dem Server gibt es keinen Kanal mit der ID {channel_id}")
    })
}

#[cfg(test)]
pub(super) mod tests {
    use dl_community::onboarding::ONBOARD_COMPLETE_ROLE_ID;
    use dl_discord::components_v2::{component_count, walk};
    use dl_server_as_code::{ChannelKind, RoleSpec};
    use serenity::all::Permissions;

    use super::*;

    const COMPASS_CHANNELS: &[(u64, &str)] = &[
        (1_522_460_852_114_948_166, "🧭willkommen"),
        (1_398_021_105_339_334_666, "🔗deadlock-rang"),
        (1_376_335_502_919_335_936, "🔎mitspieler-suche"),
        (1_513_468_587_195_633_674, "➕Sprachkanal erstellen"),
        (1_464_736_918_951_432_222, "💌deadlock-invite"),
        (1_470_126_503_252_721_845, "🆕Neue Spieler Lane"),
        (1_426_220_702_054_355_077, "💬frag-die-community"),
        (1_412_411_665_713_987_635, "🧩custom-games-chat"),
        (1_565_496_544_818_372_628, "turnier-ankündigungen"),
        (1_494_373_349_944_459_355, "🛠️ich-brauch-einen-coach"),
        (1_545_517_234_837_917_888, "🐍deadlock-tipps-und-tricks"),
        (1_289_721_245_281_292_291, "🌐allgemein"),
        (1_327_664_119_649_800_284, "🎲off-topic"),
        (1_342_057_180_421_165_131, "📼gameplay-clips"),
        (1_371_952_264_620_806_214, "📢ankündigungen"),
        (1_326_973_956_825_284_628, "📝patchnotes"),
        (1_304_169_815_505_637_458, "🎥deadlock-streamer"),
        (1_491_953_161_747_955_853, "❓server-faq"),
        (1_459_628_609_705_738_539, "🎟️support-ticket-eröffnen"),
        (1_315_684_135_175_716_975, "📜regelwerk"),
    ];

    const SAME_NAMED_CHANNELS: &[(u64, &str)] = &[
        (1_522_769_149_208_821_881, "🎯mitspieler-suche"),
        (1_563_950_781_441_384_458, "🔎mitspieler-suche"),
        (1_420_458_375_426_080_979, "server-faq"),
    ];

    pub(in crate::serversync) fn role(
        role_id: u64,
        name: &str,
        permissions: Permissions,
        position: i32,
    ) -> RoleSpec {
        RoleSpec {
            guild_id: 1,
            role_id,
            name: name.to_string(),
            color: 0,
            hoist: false,
            mentionable: false,
            managed: false,
            permissions_bitmask: permissions.bits(),
            position,
        }
    }

    pub(in crate::serversync) fn base_model() -> GuildModel {
        let mut model = GuildModel::new(1);
        model
            .roles
            .insert(1, role(1, "@everyone", Permissions::VIEW_CHANNEL, 0));
        model.roles.insert(
            ONBOARD_COMPLETE_ROLE_ID,
            role(
                ONBOARD_COMPLETE_ROLE_ID,
                "Deadlocker",
                Permissions::empty(),
                1,
            ),
        );
        for &(channel_id, name) in COMPASS_CHANNELS.iter().chain(SAME_NAMED_CHANNELS) {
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
        model
    }

    fn shipped_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    pub(in crate::serversync) fn shipped_output(dry_run: bool) -> WelcomePublishOutput {
        build_welcome_publish_output(
            &base_model(),
            &shipped_root(),
            &BTreeMap::new(),
            None,
            dry_run,
        )
        .expect("welcome output")
    }

    fn write_welcome_texts_file(repo_root: &Path, body: &str) {
        let path = repo_root.join(WELCOME_TEXTS_FILE);
        std::fs::create_dir_all(path.parent().expect("texts parent")).expect("assets dir");
        std::fs::write(path, body).expect("welcome texts file");
    }

    fn output_with_texts(body: &str) -> Result<WelcomePublishOutput, String> {
        let temp = tempfile::tempdir().expect("tempdir");
        write_welcome_texts_file(temp.path(), body);
        build_welcome_publish_output(&base_model(), temp.path(), &BTreeMap::new(), None, true)
    }

    fn button_labels(output: &WelcomePublishOutput) -> Vec<String> {
        let mut labels = Vec::new();
        walk(&output.payload.components, &mut |component| {
            labels.extend(
                component
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            );
        });
        labels
    }

    #[test]
    fn ausgelieferte_textassets_ohne_gedankenstrich() {
        for (name, content) in [
            (
                "faq_texts.toml",
                include_str!("../../../../../assets/faq_texts.toml"),
            ),
            (
                "paten_leitfaden.toml",
                include_str!("../../../../../assets/paten_leitfaden.toml"),
            ),
            (
                "paten_panel.toml",
                include_str!("../../../../../assets/paten_panel.toml"),
            ),
            (
                "rang_guide_texts.toml",
                include_str!("../../../../../assets/rang_guide_texts.toml"),
            ),
            (
                "regelwerk_texts.toml",
                include_str!("../../../../../assets/regelwerk_texts.toml"),
            ),
            (
                "support_texts.toml",
                include_str!("../../../../../assets/support_texts.toml"),
            ),
            (
                "team_application_texts.toml",
                include_str!("../../../../../assets/team_application_texts.toml"),
            ),
            (
                "welcome_texts.toml",
                include_str!("../../../../../assets/welcome_texts.toml"),
            ),
        ] {
            assert!(
                !content.contains('\u{2014}') && !content.contains('\u{2013}'),
                "{name} enthält einen Gedankenstrich"
            );
        }
    }

    #[test]
    fn shipped_assets_build_one_v2_message_with_every_target() {
        let output = shipped_output(true);

        assert!(output.warnings.is_empty(), "{:?}", output.warnings);
        assert_eq!(output.payload.flags, COMPONENTS_V2_FLAG);
        assert!(output.payload.allowed_mentions.parse.is_empty());
        assert_eq!(output.payload.attachments.len(), 1);
        assert_eq!(output.payload.components.len(), 1);
        assert_eq!(output.payload.components[0]["components"][0]["type"], 12);
        assert_eq!(component_count(&output.payload.components), 21);
        let json = serde_json::to_string(&output.payload).expect("payload json");
        assert_eq!(output.channel_id, WELCOME_CHANNEL_ID);
        for (channel_id, name) in &COMPASS_CHANNELS[1..] {
            assert!(json.contains(&format!("<#{channel_id}>")), "{name}");
        }
        for (channel_id, name) in SAME_NAMED_CHANNELS {
            assert!(!json.contains(&format!("<#{channel_id}>")), "{name}");
        }
        assert!(json.contains(WELCOME_TEAM_CUSTOM_ID));
    }

    #[test]
    fn empty_url_leaves_the_button_out() {
        let shipped = button_labels(&shipped_output(true));
        assert_eq!(
            shipped,
            [
                "Website",
                "Twitch: EarlySalty",
                "Twitch: dach_lock",
                "YouTube: Dach Lock",
                "Streamer-Programm",
                "Team"
            ]
        );
        let without_youtube =
            output_with_texts("[urls]\nyoutube = \"\"\n").expect("without youtube");
        assert!(!button_labels(&without_youtube)
            .iter()
            .any(|label| label.contains("YouTube")));
    }

    #[test]
    fn unknown_channel_and_placeholder_stop_the_publish() {
        let channels = output_with_texts(
            "[[group]]\ntitle = \"Reden\"\nchannels = [\"gibt-es-nicht\", \"allgemein\", \"off-topic\"]\n\
             [channels]\nallgemein = \"keine-id\"\noff-topic = \"42\"\n",
        )
        .expect_err("broken channels");
        for problem in [
            "Kanal `gibt-es-nicht` hat unter [channels] keinen Eintrag",
            "Kanal `allgemein`: `keine-id` ist keine gültige Kanal-ID",
            "Kanal `off-topic`: auf dem Server gibt es keinen Kanal mit der ID 42",
        ] {
            assert!(channels.contains(problem), "{channels}");
        }

        let placeholder =
            output_with_texts("[[step]]\ntitle = \"Losspielen\"\ntext = \"Beschreibung folgt.\"\n")
                .expect_err("placeholder");
        assert!(placeholder.contains("Platzhalter"), "{placeholder}");
    }

    #[test]
    fn renamed_channel_still_resolves_by_id() {
        let mut model = base_model();
        for channel in model.channels.values_mut() {
            channel.name = "umbenannt".to_string();
        }
        let output =
            build_welcome_publish_output(&model, &shipped_root(), &BTreeMap::new(), None, true)
                .expect("renamed channels");
        assert_eq!(output.payload, shipped_output(true).payload);
    }

    #[test]
    fn welcome_texts_parse_fehler_schlaegt_hart_fehl() {
        for body in ["[texts]\nsteps_title = [\n", "[titles]\nhero = \"Alt\"\n"] {
            let error = output_with_texts(body).expect_err("parse error");
            assert!(error.contains("konnte nicht geparst werden"), "{error}");
        }
    }

    #[test]
    fn welcome_texts_merge_keeps_unset_fields() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut warnings = Vec::new();
        let defaults = load_welcome_config(temp.path(), &mut warnings).expect("defaults");
        assert!(warnings[0].contains(WELCOME_TEXTS_FILE));

        write_welcome_texts_file(temp.path(), "[buttons]\nteam = \"Wer ist das Team?\"\n");
        let merged = load_welcome_config(temp.path(), &mut Vec::new()).expect("merged");
        assert_eq!(merged.buttons.team, "Wer ist das Team?");
        assert_eq!(merged.buttons.website, defaults.buttons.website);
        assert_eq!(merged.step, defaults.step);
    }

    #[test]
    fn welcome_banner_fehlt_warnt_und_kaputter_link_bricht_ab() {
        let temp = tempfile::tempdir().expect("tempdir");
        let build = || {
            build_welcome_publish_output(&base_model(), temp.path(), &BTreeMap::new(), None, true)
        };
        let output = build().expect("without banner");
        assert!(!output.banner.present);
        assert!(output.payload.attachments.is_empty());
        assert!(output
            .warnings
            .iter()
            .any(|warning| warning.contains(WELCOME_BANNER_FILE)));

        let banner_dir = temp.path().join(WELCOME_BANNER_DIR);
        std::fs::create_dir_all(&banner_dir).expect("banner dir");
        std::os::unix::fs::symlink(
            banner_dir.join("ziel-fehlt.png"),
            banner_dir.join(WELCOME_BANNER_FILE),
        )
        .expect("symlink");
        assert!(build()
            .expect_err("broken link")
            .contains("ist ein Link ohne Ziel"));
    }

    #[test]
    fn known_messages_start_with_the_hero_and_rest_is_surplus() {
        let stored = BTreeMap::from([
            ("navigation".to_string(), vec![12, 13]),
            ("hero".to_string(), vec![15]),
            ("quickstart".to_string(), vec![14]),
        ]);
        let discovered = BTreeMap::from([("team".to_string(), vec![9, 14])]);
        let known = welcome_known_message_ids(&stored, &discovered);
        assert_eq!(known, [15, 12, 13, 14, 9]);

        let mut output = shipped_output(true);
        output.settle("planned_edit", known.first().copied(), &known);
        assert_eq!(output.message_id, Some(15));
        assert_eq!(output.surplus_message_ids, [12, 13, 14, 9]);
    }
}
