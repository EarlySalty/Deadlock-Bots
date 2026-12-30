use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const RANG_GUIDE_CHANNEL_ID: u64 = 1_398_021_105_339_334_666;
pub const RANG_GUIDE_CHANNEL_NAME: &str = "deadlock-rang";
pub const RANG_GUIDE_TEXTS_FILE: &str = "assets/rang_guide_texts.toml";
pub const RANG_GUIDE_BANNER_DIR: &str = "assets/welcome-banners";
pub const RANG_GUIDE_HERO_FILENAME: &str = "rang-guide-hero.png";
pub const RANG_GUIDE_PAYLOAD_FORMAT: &str = "3";
pub const RANG_GUIDE_PAYLOAD_FORMAT_KEY: &str = "rang_guide_payload_format";
pub const RANG_GUIDE_PAYLOAD_HASH_KEY: &str = "rang_guide_payload_hash";
pub const RANG_GUIDE_MESSAGE_ID_PREFIX: &str = "rang_guide_message_id_";
pub const RANG_GUIDE_COMPONENTS_V2_FLAG: u64 = 1 << 15;
pub const RANG_GUIDE_ACCENT_GOLD: u64 = 0xC8A86B;
pub const RANG_GUIDE_COMPONENT_ID_HERO_CONTAINER: u64 = 31_001;
pub const RANG_GUIDE_COMPONENT_ID_HERO_MEDIA: u64 = 31_002;
pub const RANG_GUIDE_COMPONENT_ID_HERO_TEXT: u64 = 31_003;
pub const RANG_GUIDE_COMPONENT_ID_ACTION_ROW: u64 = 31_006;
pub const RANG_GUIDE_COMPONENT_ID_ACCOUNT_BUTTON: u64 = 31_007;
pub const RANG_GUIDE_COMPONENT_ID_UNLINK_BUTTON: u64 = 31_026;
pub const RANG_GUIDE_COMPONENT_ID_TWITCH_TEXT: u64 = 31_027;
pub const RANG_GUIDE_COMPONENT_ID_TWITCH_LINK_BUTTON: u64 = 31_029;

pub const RANG_GUIDE_MARKER_COMPONENT_IDS: &[u64] = &[
    RANG_GUIDE_COMPONENT_ID_HERO_CONTAINER,
    RANG_GUIDE_COMPONENT_ID_HERO_TEXT,
    31_004,
    31_005,
    31_008,
    31_009,
    31_010,
    31_011,
    31_014,
    31_015,
];

pub const RANG_GUIDE_TEXT_CHAR_BUDGET: usize = 3500;
pub const RANG_GUIDE_COMPONENT_BUDGET: usize = 35;
pub const RANG_GUIDE_ATTACHMENT_BUDGET: usize = 9;
const MESSAGE_TEXT_DISPLAY_CHAR_LIMIT: usize = 4000;

pub const STEAM_LINK_OPEN_CUSTOM_ID: &str = "steam_link_panel:open";
pub const STEAM_LINK_UNLINK_CUSTOM_ID: &str = "steam_link_panel:unlink";
pub const TWITCH_LINK_OPEN_CUSTOM_ID: &str = "twitch_link_panel:open";

pub const RANG_GUIDE_CARD_TEXT: &str = "### Account verknüpfen\nFreiwillig und in einem Schritt: Drück unten auf **Account verknüpfen** und melde dich bei Steam an. Mehr ist nicht nötig, du bekommst dabei keine Freundschaftsanfrage.\n\nDamit können wir deine MMR einschätzen und sehen, wo du gut hinpasst.\n\n**Was gespeichert wird**\nDeine Discord-ID, deine SteamID, dein Steam-Anzeigename und deine Rang-Daten. Dein Passwort sehen wir nie. Deinen Rang fragen wir bei der Deadlock-API ab, dafür geht nur deine Steam-Kontonummer dorthin.\n\n**Wieder lösen**\nMit **Verknüpfung entfernen** löschst du die Verknüpfung jederzeit. Du kannst dich danach neu verknüpfen.";
pub const RANG_GUIDE_TWITCH_HINT: &str = "-# Optional: Wenn du auf Twitch zuschaust, verknüpf dein Twitch-Konto, dann erkennt dich der Bot in Partner-Streams.";
pub const RANG_GUIDE_ACCOUNT_BUTTON_LABEL: &str = "Account verknüpfen";
pub const RANG_GUIDE_UNLINK_BUTTON_LABEL: &str = "Verknüpfung entfernen";
pub const RANG_GUIDE_TWITCH_LINK_BUTTON_LABEL: &str = "Twitch verknüpfen";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RangGuidePublishOutput {
    pub guild_id: u64,
    pub channel_id: u64,
    pub channel_name: String,
    pub dry_run: bool,
    pub payload_format: String,
    pub stored_payload_format: Option<String>,
    pub payload_hash: String,
    pub stored_payload_hash: Option<String>,
    pub warnings: Vec<String>,
    pub messages: Vec<RangGuideMessageOutput>,
    pub stored_message_ids: Vec<u64>,
    pub posted_message_ids: Vec<u64>,
    pub edited_message_ids: Vec<u64>,
    pub surplus_message_ids: Vec<u64>,
    pub legacy_cleanup_candidates: Vec<RangGuideLegacyCleanupCandidate>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RangGuideMessageOutput {
    pub message_index: usize,
    pub message_key: String,
    pub action: String,
    pub stored_message_id: Option<u64>,
    pub message_id: Option<u64>,
    pub banner: Option<RangGuideBannerOutput>,
    pub payload: RangGuideMessagePayload,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangGuideBannerOutput {
    pub filename: String,
    pub relative_path: String,
    pub present: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RangGuideMessagePayload {
    pub flags: u64,
    pub allowed_mentions: RangGuideAllowedMentions,
    pub components: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<RangGuidePayloadAttachment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangGuideAllowedMentions {
    pub parse: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RangGuidePayloadAttachment {
    pub id: u8,
    pub filename: String,
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RangGuideLegacyCleanupCandidate {
    pub message_id: u64,
    pub custom_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangGuideLegacyMessage {
    pub message_id: u64,
    pub author_id: u64,
    pub flags: u64,
    pub has_embeds: bool,
    pub has_v2_marker: bool,
    pub custom_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangGuideV2Message {
    pub message_id: u64,
    pub author_id: u64,
    pub flags: u64,
    pub components: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRangGuideConfig {
    texts: ResolvedRangGuideTexts,
    buttons: ResolvedRangGuideButtons,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRangGuideTexts {
    card: String,
    twitch_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRangGuideButtons {
    account_link: String,
    unlink: String,
    twitch_link: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangGuideTextsToml {
    #[serde(default)]
    texts: RangGuideBodyTextsToml,
    #[serde(default)]
    buttons: RangGuideButtonsToml,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangGuideBodyTextsToml {
    card: Option<String>,
    twitch_hint: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RangGuideButtonsToml {
    account_link: Option<String>,
    unlink: Option<String>,
    twitch_link: Option<String>,
}

#[derive(Debug, Clone)]
struct RangGuideBuiltMessage {
    banner: Option<RangGuideBannerOutput>,
    payload: RangGuideMessagePayload,
}

pub fn rang_guide_repo_root() -> PathBuf {
    crate::runtime_assets::release_root().expect("Releasewurzel des laufenden Bot-Binarys fehlt")
}

#[cfg(test)]
pub fn rang_guide_message_id_key(message_index: usize) -> String {
    crate::serversync::static_v2_message_id_key(RANG_GUIDE_MESSAGE_ID_PREFIX, message_index)
}

pub fn build_rang_guide_publish_output(
    repo_root: &Path,
    stored_message_ids: &[u64],
    stored_payload_format: Option<&str>,
    stored_payload_hash: Option<&str>,
    dry_run: bool,
) -> Result<RangGuidePublishOutput, String> {
    let mut warnings = Vec::new();
    let config = load_rang_guide_runtime_config(repo_root, &mut warnings)?;
    let built_messages = rang_guide_messages(repo_root, &config, &mut warnings)?;

    let mut messages = Vec::new();
    for (message_index, built) in built_messages.into_iter().enumerate() {
        let stored_message_id = stored_message_ids.get(message_index).copied();
        messages.push(RangGuideMessageOutput {
            message_index,
            message_key: rang_guide_message_key(message_index),
            action: if dry_run {
                planned_rang_guide_action(stored_message_id, false)
            } else {
                "pending".to_string()
            },
            stored_message_id,
            message_id: stored_message_id,
            banner: built.banner,
            payload: built.payload,
        });
    }

    for message in &messages {
        validate_rang_guide_message_budget(&message.payload)?;
    }

    let payload_hash = rang_guide_payload_hash(&messages)?;
    let hash_matches = stored_payload_hash == Some(payload_hash.as_str());
    if dry_run {
        for message in &mut messages {
            message.action = planned_rang_guide_action(message.stored_message_id, hash_matches);
        }
    }

    Ok(RangGuidePublishOutput {
        guild_id: dl_server_as_code::DEFAULT_GUILD_ID,
        channel_id: RANG_GUIDE_CHANNEL_ID,
        channel_name: RANG_GUIDE_CHANNEL_NAME.to_string(),
        dry_run,
        payload_format: RANG_GUIDE_PAYLOAD_FORMAT.to_string(),
        stored_payload_format: stored_payload_format.map(str::to_string),
        payload_hash,
        stored_payload_hash: stored_payload_hash.map(str::to_string),
        warnings,
        messages,
        stored_message_ids: stored_message_ids.to_vec(),
        posted_message_ids: Vec::new(),
        edited_message_ids: Vec::new(),
        surplus_message_ids: Vec::new(),
        legacy_cleanup_candidates: Vec::new(),
    })
}

pub fn rang_guide_payload_is_unchanged(output: &RangGuidePublishOutput) -> bool {
    output.stored_payload_hash.as_deref() == Some(output.payload_hash.as_str())
}

pub fn rang_guide_payload_hash(messages: &[RangGuideMessageOutput]) -> Result<String, String> {
    let payloads = messages
        .iter()
        .map(|message| {
            let attachment_hashes = message
                .payload
                .attachments
                .iter()
                .map(|attachment| RangGuidePayloadHashAttachment {
                    id: attachment.id,
                    filename: attachment.filename.as_str(),
                    sha256: format!("{:x}", Sha256::digest(&attachment.bytes)),
                })
                .collect::<Vec<_>>();
            RangGuidePayloadHashMessage {
                payload: &message.payload,
                attachment_hashes,
            }
        })
        .collect::<Vec<_>>();
    let raw = serde_json::to_vec(&payloads)
        .map_err(|err| format!("Rang-Guide-Payload konnte nicht serialisiert werden: {err}"))?;
    Ok(format!("{:x}", Sha256::digest(raw)))
}

#[derive(Serialize)]
struct RangGuidePayloadHashMessage<'a> {
    payload: &'a RangGuideMessagePayload,
    attachment_hashes: Vec<RangGuidePayloadHashAttachment<'a>>,
}

#[derive(Serialize)]
struct RangGuidePayloadHashAttachment<'a> {
    id: u8,
    filename: &'a str,
    sha256: String,
}

pub fn is_legacy_rank_guide_cleanup_candidate(
    message: &RangGuideLegacyMessage,
    bot_user_id: u64,
) -> bool {
    if message.author_id != bot_user_id {
        return false;
    }
    if !message
        .custom_ids
        .iter()
        .any(|custom_id| custom_id.starts_with("steam_link_panel:"))
    {
        return false;
    }
    let is_v2 = message.flags & RANG_GUIDE_COMPONENTS_V2_FLAG != 0;
    if is_v2 {
        !message.has_v2_marker
    } else {
        message.has_embeds
    }
}

pub fn is_rang_guide_v2_message(message: &RangGuideV2Message, bot_user_id: u64) -> bool {
    message.author_id == bot_user_id
        && message.flags & RANG_GUIDE_COMPONENTS_V2_FLAG != 0
        && has_rang_guide_v2_marker(&message.components)
}

pub fn has_rang_guide_v2_marker(components: &[Value]) -> bool {
    collect_component_ids(components)
        .iter()
        .any(|component_id| RANG_GUIDE_MARKER_COMPONENT_IDS.contains(component_id))
}

pub fn collect_component_ids(components: &[Value]) -> Vec<u64> {
    let mut ids = Vec::new();
    for component in components {
        collect_component_ids_from_value(component, &mut ids);
    }
    ids
}

fn collect_component_ids_from_value(value: &Value, ids: &mut Vec<u64>) {
    if let Some(id) = value.get("id").and_then(Value::as_u64) {
        ids.push(id);
    }
    if let Some(children) = value.get("components").and_then(Value::as_array) {
        for child in children {
            collect_component_ids_from_value(child, ids);
        }
    }
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        for item in items {
            collect_component_ids_from_value(item, ids);
        }
    }
}

pub fn collect_component_custom_ids(components: &[Value]) -> Vec<String> {
    let mut custom_ids = Vec::new();
    for component in components {
        collect_component_custom_ids_from_value(component, &mut custom_ids);
    }
    custom_ids
}

fn collect_component_custom_ids_from_value(value: &Value, custom_ids: &mut Vec<String>) {
    if let Some(custom_id) = value.get("custom_id").and_then(Value::as_str) {
        custom_ids.push(custom_id.to_string());
    }
    if let Some(children) = value.get("components").and_then(Value::as_array) {
        for child in children {
            collect_component_custom_ids_from_value(child, custom_ids);
        }
    }
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        for item in items {
            collect_component_custom_ids_from_value(item, custom_ids);
        }
    }
}

fn load_rang_guide_runtime_config(
    repo_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<ResolvedRangGuideConfig, String> {
    let path = repo_root.join(RANG_GUIDE_TEXTS_FILE);
    let Some(raw) = dl_core::optional_file::read_to_string(&path)
        .map_err(|reason| format!("Rang-Guide-Textdatei `{RANG_GUIDE_TEXTS_FILE}` {reason}"))?
    else {
        warnings.push(format!(
            "Rang-Guide-Textdatei `{RANG_GUIDE_TEXTS_FILE}` fehlt; Compile-Defaults werden verwendet"
        ));
        return Ok(ResolvedRangGuideConfig::from_defaults());
    };

    let file = toml::from_str::<RangGuideTextsToml>(&raw).map_err(|err| {
        format!("Rang-Guide-Textdatei `{RANG_GUIDE_TEXTS_FILE}` konnte nicht geparst werden: {err}")
    })?;
    Ok(ResolvedRangGuideConfig::from_defaults().merge(file))
}

impl ResolvedRangGuideConfig {
    fn from_defaults() -> Self {
        Self {
            texts: ResolvedRangGuideTexts {
                card: RANG_GUIDE_CARD_TEXT.to_string(),
                twitch_hint: RANG_GUIDE_TWITCH_HINT.to_string(),
            },
            buttons: ResolvedRangGuideButtons {
                account_link: RANG_GUIDE_ACCOUNT_BUTTON_LABEL.to_string(),
                unlink: RANG_GUIDE_UNLINK_BUTTON_LABEL.to_string(),
                twitch_link: RANG_GUIDE_TWITCH_LINK_BUTTON_LABEL.to_string(),
            },
        }
    }

    fn merge(mut self, file: RangGuideTextsToml) -> Self {
        apply_optional(&mut self.texts.card, file.texts.card);
        apply_optional(&mut self.texts.twitch_hint, file.texts.twitch_hint);
        apply_optional(&mut self.buttons.account_link, file.buttons.account_link);
        apply_optional(&mut self.buttons.unlink, file.buttons.unlink);
        apply_optional(&mut self.buttons.twitch_link, file.buttons.twitch_link);
        self
    }
}

fn apply_optional(target: &mut String, value: Option<String>) {
    if let Some(value) = value {
        *target = value;
    }
}

fn rang_guide_messages(
    repo_root: &Path,
    config: &ResolvedRangGuideConfig,
    warnings: &mut Vec<String>,
) -> Result<Vec<RangGuideBuiltMessage>, String> {
    let hero = optional_rang_guide_banner(repo_root, RANG_GUIDE_HERO_FILENAME, warnings)?;

    let mut children = Vec::new();
    if let Some(banner) = &hero {
        children.push(media_gallery(
            RANG_GUIDE_COMPONENT_ID_HERO_MEDIA,
            &banner.output.filename,
        ));
    }
    children.push(text_display(
        RANG_GUIDE_COMPONENT_ID_HERO_TEXT,
        config.texts.card.clone(),
    ));
    if !config.texts.twitch_hint.trim().is_empty() {
        children.push(text_display(
            RANG_GUIDE_COMPONENT_ID_TWITCH_TEXT,
            config.texts.twitch_hint.clone(),
        ));
    }
    children.push(rang_guide_buttons(&config.buttons));

    let banner = hero.as_ref().map(|loaded| loaded.output.clone());
    let attachments = hero
        .into_iter()
        .map(|loaded| RangGuidePayloadAttachment {
            id: 0,
            filename: loaded.output.filename,
            bytes: loaded.bytes,
        })
        .collect();
    Ok(vec![RangGuideBuiltMessage {
        banner,
        payload: RangGuideMessagePayload {
            flags: RANG_GUIDE_COMPONENTS_V2_FLAG,
            allowed_mentions: RangGuideAllowedMentions { parse: Vec::new() },
            components: vec![container(RANG_GUIDE_COMPONENT_ID_HERO_CONTAINER, children)],
            attachments,
        },
    }])
}

fn rang_guide_buttons(buttons: &ResolvedRangGuideButtons) -> Value {
    action_row(
        RANG_GUIDE_COMPONENT_ID_ACTION_ROW,
        vec![
            button(
                RANG_GUIDE_COMPONENT_ID_ACCOUNT_BUTTON,
                &buttons.account_link,
                STEAM_LINK_OPEN_CUSTOM_ID,
            ),
            button(
                RANG_GUIDE_COMPONENT_ID_UNLINK_BUTTON,
                &buttons.unlink,
                STEAM_LINK_UNLINK_CUSTOM_ID,
            ),
            button(
                RANG_GUIDE_COMPONENT_ID_TWITCH_LINK_BUTTON,
                &buttons.twitch_link,
                TWITCH_LINK_OPEN_CUSTOM_ID,
            ),
        ],
    )
}

fn optional_rang_guide_banner(
    repo_root: &Path,
    filename: &str,
    warnings: &mut Vec<String>,
) -> Result<Option<crate::serversync::LoadedBanner<RangGuideBannerOutput>>, String> {
    let relative_path = format!("{RANG_GUIDE_BANNER_DIR}/{filename}");
    let Some(bytes) = crate::serversync::read_optional_banner(
        repo_root,
        "Rang-Guide",
        &relative_path,
        "Publish laeuft ohne Banner",
        warnings,
    )?
    else {
        return Ok(None);
    };
    Ok(Some(crate::serversync::LoadedBanner {
        output: RangGuideBannerOutput {
            filename: filename.to_string(),
            relative_path,
            present: true,
        },
        bytes,
    }))
}

fn planned_rang_guide_action(stored_message_id: Option<u64>, hash_matches: bool) -> String {
    match stored_message_id {
        Some(_) if hash_matches => "planned_no_op",
        Some(_) => "planned_edit",
        None => "planned_post",
    }
    .to_string()
}

fn rang_guide_message_key(message_index: usize) -> String {
    if message_index == 0 {
        "rang-guide".to_string()
    } else {
        format!("rang-guide:{message_index}")
    }
}

fn validate_rang_guide_message_budget(payload: &RangGuideMessagePayload) -> Result<(), String> {
    let text_chars = text_display_chars(&payload.components);
    if text_chars > RANG_GUIDE_TEXT_CHAR_BUDGET {
        return Err(format!(
            "Rang-Guide-Payload ueberschreitet Textbudget: {text_chars}/{RANG_GUIDE_TEXT_CHAR_BUDGET}"
        ));
    }
    if max_text_display_chars(&payload.components) > MESSAGE_TEXT_DISPLAY_CHAR_LIMIT {
        return Err(format!(
            "Rang-Guide-Payload ueberschreitet TextDisplay-Limit {MESSAGE_TEXT_DISPLAY_CHAR_LIMIT}"
        ));
    }
    let component_count = component_count(&payload.components);
    if component_count > RANG_GUIDE_COMPONENT_BUDGET {
        return Err(format!(
            "Rang-Guide-Payload ueberschreitet Komponentenbudget: {component_count}/{RANG_GUIDE_COMPONENT_BUDGET}"
        ));
    }
    if payload.attachments.len() > RANG_GUIDE_ATTACHMENT_BUDGET {
        return Err(format!(
            "Rang-Guide-Payload ueberschreitet Attachmentbudget: {}/{RANG_GUIDE_ATTACHMENT_BUDGET}",
            payload.attachments.len()
        ));
    }
    Ok(())
}

fn text_display_chars(values: &[Value]) -> usize {
    values.iter().map(text_display_chars_in_value).sum()
}

fn text_display_chars_in_value(value: &Value) -> usize {
    let own = if value.get("type").and_then(Value::as_u64) == Some(10) {
        value
            .get("content")
            .and_then(Value::as_str)
            .map_or(0, |content| content.chars().count())
    } else {
        0
    };
    own + value
        .get("components")
        .and_then(Value::as_array)
        .map(|children| children.iter().map(text_display_chars_in_value).sum())
        .unwrap_or(0)
}

fn max_text_display_chars(values: &[Value]) -> usize {
    values
        .iter()
        .map(max_text_display_chars_in_value)
        .max()
        .unwrap_or(0)
}

fn max_text_display_chars_in_value(value: &Value) -> usize {
    let own = if value.get("type").and_then(Value::as_u64) == Some(10) {
        value
            .get("content")
            .and_then(Value::as_str)
            .map_or(0, |content| content.chars().count())
    } else {
        0
    };
    let child_max = value
        .get("components")
        .and_then(Value::as_array)
        .and_then(|children| children.iter().map(max_text_display_chars_in_value).max())
        .unwrap_or(0);
    own.max(child_max)
}

fn component_count(values: &[Value]) -> usize {
    values.iter().map(component_count_in_value).sum()
}

fn component_count_in_value(value: &Value) -> usize {
    let child_count = value
        .get("components")
        .and_then(Value::as_array)
        .map(|children| component_count(children))
        .unwrap_or(0);
    let item_count = value
        .get("items")
        .and_then(Value::as_array)
        .map(|items| component_count(items))
        .unwrap_or(0);
    1 + child_count + item_count
}

fn container(id: u64, components: Vec<Value>) -> Value {
    json!({
        "type": 17,
        "id": id,
        "accent_color": RANG_GUIDE_ACCENT_GOLD,
        "components": components,
    })
}

fn text_display(id: u64, content: String) -> Value {
    json!({
        "type": 10,
        "id": id,
        "content": content,
    })
}

fn media_gallery(id: u64, filename: &str) -> Value {
    json!({
        "type": 12,
        "id": id,
        "items": [{
            "media": {
                "url": format!("attachment://{filename}"),
            },
        }],
    })
}

fn action_row(id: u64, components: Vec<Value>) -> Value {
    json!({
        "type": 1,
        "id": id,
        "components": components,
    })
}

fn button(id: u64, label: &str, custom_id: &str) -> Value {
    json!({
        "type": 2,
        "id": id,
        "style": 2,
        "label": label,
        "custom_id": custom_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn write_rang_guide_texts_file(repo_root: &Path, body: &str) {
        let path = repo_root.join(RANG_GUIDE_TEXTS_FILE);
        fs::create_dir_all(path.parent().expect("texts parent")).expect("mkdir texts parent");
        fs::write(path, body).expect("write texts");
    }

    fn write_banner(repo_root: &Path) {
        write_banner_bytes(repo_root, b"png");
    }

    fn write_banner_bytes(repo_root: &Path, bytes: &[u8]) {
        let path = repo_root.join(format!(
            "{RANG_GUIDE_BANNER_DIR}/{RANG_GUIDE_HERO_FILENAME}"
        ));
        fs::create_dir_all(path.parent().expect("banner parent")).expect("mkdir banner parent");
        fs::write(path, bytes).expect("write banner");
    }

    #[test]
    fn rang_guide_texts_parse_fehler_schlaegt_hart_fehl() {
        let temp = tempfile::tempdir().expect("tempdir");
        write_rang_guide_texts_file(temp.path(), "[texts]\ncard = [\n");
        let mut warnings = Vec::new();
        let err =
            load_rang_guide_runtime_config(temp.path(), &mut warnings).expect_err("parse error");
        assert!(err.contains("konnte nicht geparst werden"));
    }

    #[test]
    fn rang_guide_texts_fehlende_datei_nutzt_defaults_mit_warnung() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut warnings = Vec::new();
        let config = load_rang_guide_runtime_config(temp.path(), &mut warnings).expect("defaults");
        assert_eq!(config, ResolvedRangGuideConfig::from_defaults());
        assert!(warnings
            .iter()
            .any(|warning| warning.contains("Compile-Defaults")));
    }

    #[test]
    fn rang_guide_texts_toml_mergt_teilangaben() {
        let temp = tempfile::tempdir().expect("tempdir");
        write_rang_guide_texts_file(temp.path(), "[buttons]\nunlink = \"Runtime Lösen\"\n");
        let mut warnings = Vec::new();
        let config = load_rang_guide_runtime_config(temp.path(), &mut warnings).expect("config");
        assert_eq!(config.texts.card, RANG_GUIDE_CARD_TEXT);
        assert_eq!(config.buttons.unlink, "Runtime Lösen");
        assert_eq!(config.buttons.account_link, RANG_GUIDE_ACCOUNT_BUTTON_LABEL);
    }

    #[test]
    fn rang_guide_texts_datei_im_repo_passt_zu_den_compile_defaults() {
        let file = toml::from_str::<RangGuideTextsToml>(include_str!(
            "../../../../../assets/rang_guide_texts.toml"
        ))
        .expect("repo toml");
        assert_eq!(
            ResolvedRangGuideConfig::from_defaults().merge(file),
            ResolvedRangGuideConfig::from_defaults()
        );
    }

    #[test]
    fn rang_guide_ist_eine_karte_mit_drei_grauen_knoepfen() {
        let temp = tempfile::tempdir().expect("tempdir");
        write_banner(temp.path());
        let output =
            build_rang_guide_publish_output(temp.path(), &[], None, None, true).expect("output");
        assert_eq!(output.messages.len(), 1);
        let payload = &output.messages[0].payload;
        assert_eq!(payload.flags, RANG_GUIDE_COMPONENTS_V2_FLAG);
        assert!(payload.allowed_mentions.parse.is_empty());
        assert_eq!(payload.attachments.len(), 1);
        assert_eq!(payload.attachments[0].filename, RANG_GUIDE_HERO_FILENAME);
        assert_eq!(payload.components.len(), 1);
        assert_eq!(
            collect_component_custom_ids(&payload.components),
            vec![
                STEAM_LINK_OPEN_CUSTOM_ID.to_string(),
                STEAM_LINK_UNLINK_CUSTOM_ID.to_string(),
                TWITCH_LINK_OPEN_CUSTOM_ID.to_string(),
            ]
        );
        let row = payload.components[0]["components"]
            .as_array()
            .and_then(|children| children.last())
            .expect("row");
        for button in row["components"].as_array().expect("buttons") {
            assert_eq!(button["style"], json!(2));
        }
        validate_rang_guide_message_budget(payload).expect("budget");
        assert!(has_rang_guide_v2_marker(&payload.components));
        assert!(!RANG_GUIDE_CARD_TEXT.contains('—') && !RANG_GUIDE_CARD_TEXT.contains('–'));
    }

    #[test]
    fn rang_guide_marker_erkennt_die_alten_schritt_nachrichten() {
        for id in [31_004, 31_009, 31_014] {
            assert!(has_rang_guide_v2_marker(&[json!({"type": 17, "id": id})]));
        }
    }

    #[test]
    fn rang_guide_storage_erkennt_post_edit_und_noop() {
        let temp = tempfile::tempdir().expect("tempdir");
        let post =
            build_rang_guide_publish_output(temp.path(), &[], None, None, true).expect("post");
        assert_eq!(post.messages[0].action, "planned_post");
        let edit = build_rang_guide_publish_output(temp.path(), &[7001], Some("2"), None, true)
            .expect("edit");
        assert_eq!(edit.messages[0].action, "planned_edit");
        let unchanged = build_rang_guide_publish_output(
            temp.path(),
            &[7001],
            Some(RANG_GUIDE_PAYLOAD_FORMAT),
            Some(&edit.payload_hash),
            true,
        )
        .expect("unchanged");
        assert_eq!(unchanged.messages[0].action, "planned_no_op");
        assert!(rang_guide_payload_is_unchanged(&unchanged));
    }

    #[test]
    fn rang_guide_payload_hash_aendert_sich_bei_banner_bytes() {
        let temp = tempfile::tempdir().expect("tempdir");
        write_banner_bytes(temp.path(), b"banner-one");
        let first = build_rang_guide_publish_output(
            temp.path(),
            &[7001],
            Some(RANG_GUIDE_PAYLOAD_FORMAT),
            None,
            true,
        )
        .expect("first output");

        write_banner_bytes(temp.path(), b"banner-two");
        let changed = build_rang_guide_publish_output(
            temp.path(),
            &[7001],
            Some(RANG_GUIDE_PAYLOAD_FORMAT),
            Some(&first.payload_hash),
            true,
        )
        .expect("changed output");

        assert_eq!(changed.messages[0].action, "planned_edit");
        assert_ne!(changed.payload_hash, first.payload_hash);
        assert!(!rang_guide_payload_is_unchanged(&changed));
    }

    #[test]
    fn rang_guide_budget_grenzen_sind_exakt_inklusiv() {
        let payload = |components: Vec<Value>, attachment_count: usize| RangGuideMessagePayload {
            flags: RANG_GUIDE_COMPONENTS_V2_FLAG,
            allowed_mentions: RangGuideAllowedMentions { parse: Vec::new() },
            components,
            attachments: (0..attachment_count)
                .map(|index| RangGuidePayloadAttachment {
                    id: index as u8,
                    filename: format!("banner-{index}.png"),
                    bytes: Vec::new(),
                })
                .collect(),
        };

        validate_rang_guide_message_budget(&payload(
            vec![text_display(1, "x".repeat(RANG_GUIDE_TEXT_CHAR_BUDGET))],
            RANG_GUIDE_ATTACHMENT_BUDGET,
        ))
        .expect("3500 chars and 9 attachments are valid");
        validate_rang_guide_message_budget(&payload(
            (0..RANG_GUIDE_COMPONENT_BUDGET)
                .map(|index| text_display(index as u64 + 1, String::new()))
                .collect(),
            0,
        ))
        .expect("35 components are valid");

        assert!(validate_rang_guide_message_budget(&payload(
            vec![text_display(1, "x".repeat(RANG_GUIDE_TEXT_CHAR_BUDGET + 1))],
            0,
        ))
        .is_err());
        assert!(validate_rang_guide_message_budget(&payload(
            (0..=RANG_GUIDE_COMPONENT_BUDGET)
                .map(|index| text_display(index as u64 + 1, String::new()))
                .collect(),
            0,
        ))
        .is_err());
        assert!(validate_rang_guide_message_budget(&payload(
            vec![text_display(1, String::new())],
            RANG_GUIDE_ATTACHMENT_BUDGET + 1,
        ))
        .is_err());
    }

    #[test]
    fn rang_guide_payload_fehlendes_banner_warnt_und_publisht_ohne_attachment() {
        let temp = tempfile::tempdir().expect("tempdir");
        let output =
            build_rang_guide_publish_output(temp.path(), &[], None, None, true).expect("output");
        assert!(output.messages[0].payload.attachments.is_empty());
        assert!(output.messages[0].banner.is_none());
        assert!(output
            .warnings
            .iter()
            .any(|warning| warning.contains("ohne Banner")));
    }

    #[test]
    fn rang_guide_legacy_cleanup_loescht_nie_fremde_autoren() {
        let bot_user_id = 42;
        let base = RangGuideLegacyMessage {
            message_id: 7001,
            author_id: bot_user_id,
            flags: 0,
            has_embeds: true,
            has_v2_marker: false,
            custom_ids: vec![STEAM_LINK_OPEN_CUSTOM_ID.to_string()],
        };
        assert!(is_legacy_rank_guide_cleanup_candidate(&base, bot_user_id));

        let foreign = RangGuideLegacyMessage {
            author_id: 99,
            ..base.clone()
        };
        assert!(!is_legacy_rank_guide_cleanup_candidate(
            &foreign,
            bot_user_id
        ));

        let v2_marked = RangGuideLegacyMessage {
            flags: RANG_GUIDE_COMPONENTS_V2_FLAG,
            has_embeds: false,
            has_v2_marker: true,
            ..base.clone()
        };
        assert!(!is_legacy_rank_guide_cleanup_candidate(
            &v2_marked,
            bot_user_id
        ));

        let clobbered_v2 = RangGuideLegacyMessage {
            flags: RANG_GUIDE_COMPONENTS_V2_FLAG,
            has_embeds: false,
            has_v2_marker: false,
            ..base.clone()
        };
        assert!(is_legacy_rank_guide_cleanup_candidate(
            &clobbered_v2,
            bot_user_id
        ));

        let no_embed = RangGuideLegacyMessage {
            has_embeds: false,
            ..base.clone()
        };
        assert!(!is_legacy_rank_guide_cleanup_candidate(
            &no_embed,
            bot_user_id
        ));

        let unrelated_button = RangGuideLegacyMessage {
            custom_ids: vec!["router_spawn_casual".to_string()],
            ..base
        };
        assert!(!is_legacy_rank_guide_cleanup_candidate(
            &unrelated_button,
            bot_user_id
        ));
    }
}
