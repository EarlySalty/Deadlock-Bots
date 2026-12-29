//! Lane-Router — Port von `cogs/tempvoice/router.py` +
//! `router_interface.py`.
//!
//! Wer den Router-VC betritt, wird nach seiner gespeicherten Präferenz
//! (ranked/casual/street_brawl + Auto-Join) in eine passende Lane gelotst:
//! bevorzugt eine Lane mit bekannten Mitspielern (Co-Spieler-Graph), sonst
//! die erste mit Platz (1–5 Mitglieder), sonst wird über die
//! TempVoice-Engine eine neue Lane im Modus erstellt.
//!
//! Panel-Buttons mit Original-custom_ids: `router_mode_{mode}` +
//! `router_autojoin_toggle`. Bewusste Lücke (dokumentiert): der
//! New-Player-Routing-Hook (eigene Anfänger-Kategorie) — das Original
//! behandelt einen fehlenden Hook identisch (kein Reroute).

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::Utc;
use dl_central_db::kv;
use dl_discord::{
    BridgeAttachment, BridgeInteraction, BridgeReply, Dispatcher, GatewayEvent, InteractionHandler,
    InteractionRouter, VoiceEvent,
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::broadcast::error::RecvError;

use crate::db::u64_to_i64;
use crate::router_feedback::{
    handle_feedback_modal_submit, handle_feedback_optout_button, handle_feedback_start_button,
    send_post_automove_feedback_dm, PendingAutoMoveFeedback, PendingFeedbackTracker,
    ROUTER_FEEDBACK_MODAL_CUSTOM_ID, ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID,
    ROUTER_FEEDBACK_START_CUSTOM_ID,
};
use crate::router_lobby_fill::{
    load_lobby_db_signals, select_lobby_fill_target, BreakoutTracker, LobbyCandidate,
    LobbyFillChoice, RouterLaneSnapshot,
};
use crate::tempvoice::store::DefaultPresetRecord;
use crate::tempvoice::TempVoiceEngine;

mod open_panel;
use crate::voice_surfaces::{describes_lane_panels, SurfaceMaintainer, VoiceSurface};
pub use open_panel::{open_panel_body, open_panel_components};

pub const ROUTER_VC_ID: u64 = 1513468587195633674;
pub const ROUTER_GUILD_ID: u64 = 1289721245281292288;
pub const ROUTER_TEXT_CHANNEL_ID: u64 = 1513468476365209670;
pub const RANKED_INFO_CHANNEL_ID: u64 = 1474827277610254570;
pub const ROUTER_CATEGORY_CHILL: u64 = 1289721245281292290;
pub const ROUTER_CATEGORY_RANKED_LEGACY: u64 = 1412804540994162789;
pub const ROUTER_CATEGORY_STREET_BRAWL_LEGACY: u64 = 1357422957017698478;
pub const MAX_LANE_MEMBERS: usize = 6;
/// Voice-Kanäle in den Lane-Kategorien, die KEINE Lane sind: der Router-Einstieg
/// selbst und die permanenten Kanäle. Sie dürfen nie Ziel eines Routings werden,
/// sonst „verschiebt" der Bot jemanden in den Kanal, in dem er schon sitzt.
/// Einzige Quelle für die Fixkanäle der TempVoice-Engine.
pub const NON_LANE_CHANNEL_IDS: [u64; 6] = [
    ROUTER_VC_ID,
    1493690350580138114, // permanenter Chill-Voice
    1411391356278018245, // Off-Topic-Anker
    1470126503252721845, // Neue-Spieler-Anker
    1505618194017161267,
    1570132490784604164,
];
pub const ROUTER_PANEL_KV_NS: &str = "tempvoice_router";
pub const ROUTER_PANEL_MESSAGE_KEY: &str = "components_v2_message_id";
pub const ROUTER_LEGACY_GUIDE_MESSAGE_KEY: &str = "guide_message_id";
pub const ROUTER_LEGACY_INTERFACE_MESSAGE_KEY: &str = "interface_message_id";
const ROUTER_LEGACY_MESSAGE_KEYS: [&str; 2] = [
    ROUTER_LEGACY_GUIDE_MESSAGE_KEY,
    ROUTER_LEGACY_INTERFACE_MESSAGE_KEY,
];
pub const ROUTER_PAYLOAD_FORMAT_KEY: &str = "payload_format";
pub const ROUTER_PAYLOAD_FORMAT: &str = "components_v2";
pub const ROUTER_COMPONENTS_V2_FLAG: u64 = 1 << 15;
pub const ROUTER_ACCENT_GOLD: u64 = 0xC8A86B;
pub const ROUTER_BANNER_DIR: &str = "assets/welcome-banners";
pub const ROUTER_CREATE_BANNER_FILENAME: &str = "divider-lane-erstellen.png";
pub const ROUTER_MANAGE_BANNER_FILENAME: &str = "divider-lane-verwalten.png";
pub const ROUTER_GUIDE_BANNER_FILENAME: &str = "divider-anleitung.png";
/// Modus für die Lane, die ein Router-Join ohne gespeicherten Standard bekommt.
pub const ROUTER_FALLBACK_MODE: &str = "casual";
pub const ROUTER_FLOOD_WINDOW_SECS: u64 = 60;
pub const ROUTER_FLOOD_MAX_CREATES: usize = 4;
const ROUTER_INTRO_DM_TIMEOUT: Duration = Duration::from_secs(3);
const ROUTER_INTRO_DM_CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);
pub const ROUTER_SELECT_MODE_BEFORE_AUTOJOIN: &str = "Wähle zuerst einen Spielmodus.";
pub const ROUTER_PANEL_INTRO: &str =
    "Wähle deinen Modus — der Bot erstellt dir eine eigene Voice-Lane in der passenden Kategorie und zieht dich direkt rüber. Dafür musst du in einem Sprachkanal sitzen, zum Beispiel im Deadlock Router.";
pub const ROUTER_PANEL_MANAGE_INTRO: &str =
    "Die Buttons wirken auf die Lane, in der du gerade sitzt. Verwalten kann sie nur ihr Owner. Geht der, wird automatisch Owner, wer am längsten drin ist. <:dl_crown:1522518265421631538> Owner übernehmen brauchst du nur, wenn dabei niemand nachgerückt ist.";
pub const ROUTER_BUTTON_CASUAL: &str = "Casual";
pub const ROUTER_BUTTON_RANKED: &str = "Ranked";
pub const ROUTER_BUTTON_STREET_BRAWL: &str = "Street Brawl";
pub const ROUTER_BUTTON_CLAIM: &str = "Owner übernehmen";
pub const ROUTER_BUTTON_LIMIT: &str = "Limit setzen";
pub const ROUTER_BUTTON_RENAME: &str = "Umbenennen";
pub const ROUTER_BUTTON_RANK_GATE: &str = "Rang-Gate";
pub const ROUTER_BUTTON_KICK: &str = "Kick";
pub const ROUTER_BUTTON_BAN: &str = "Ban";
pub const ROUTER_BUTTON_UNBAN: &str = "Unban";
pub const ROUTER_BUTTON_MODE: &str = "Modus wechseln";
pub const VOICE_GUIDE_TITLE: &str = "**🎙️ So funktionieren unsere Voice-Lanes**";
pub const VOICE_GUIDE_BODY: &str = "So kommst du zu deiner Runde:\n1. Join ➕Deadlock Router oder klick unten einen Modus-Button. Beim **ersten Mal** wählst du, was du spielen willst (Casual, Ranked, Street Brawl), der Bot merkt sich das als deinen Standard.\n2. **Ab dann** geht's beim Router-Join ohne Extra-Klick direkt in deine eigene Lane im gespeicherten Modus. Standard ändern? ⚙️ Voreinstellungen, jederzeit, auch ohne in einer Voice zu sein.\n3. Eine eigene Lane gehört dir: Name, Limit, Kick, alles über „Lane verwalten\" steuerbar.\n4. Mitspieler findest du über „Mitspieler finden\" oder lass dich mit 🔔 benachrichtigen, sobald ein passendes Gesuch reinkommt.";
pub const VOICE_GUIDE_DETAIL_BUTTON: &str = "📖 Ausführliche Anleitung";
pub const VOICE_PREFS_BUTTON: &str = "⚙️ Voreinstellungen";

// Server-Emojis im Brand-Look: gold getönte Lucide-Icons (gen_router_emojis.py),
// einmalig als Guild-Emojis hochgeladen — (Name, ID) sind stabil.
pub const ROUTER_EMOJI_CASUAL: (&str, &str) = ("dl_casual", "1522518264088100995");
pub const ROUTER_EMOJI_RANKED: (&str, &str) = ("dl_ranked", "1522518271306366996");
pub const ROUTER_EMOJI_BRAWL: (&str, &str) = ("dl_brawl", "1522518262708174928");
pub const ROUTER_EMOJI_CROWN: (&str, &str) = ("dl_crown", "1522518265421631538");
pub const ROUTER_EMOJI_LIMIT: (&str, &str) = ("dl_limit", "1522518268345192588");
pub const ROUTER_EMOJI_RENAME: (&str, &str) = ("dl_rename", "1522518272497418250");
pub const ROUTER_EMOJI_KICK: (&str, &str) = ("dl_kick", "1522518266298368073");
pub const ROUTER_EMOJI_BAN: (&str, &str) = ("dl_ban", "1522518261290369034");
pub const ROUTER_EMOJI_UNBAN: (&str, &str) = ("dl_unban", "1522518273827143751");
pub const ROUTER_EMOJI_MODE: (&str, &str) = ("dl_mode", "1522518269456547962");

/// Alle Bot-DMs sollen gleich breit sein. Discord skaliert einen
/// Components-V2-Container nach seinem breitesten Element und kennt keine
/// Breitenangabe. Zeichen taugen nicht als Anker, weil ihre Breite von Schrift
/// und Zeilenart abhaengt; ein Bild dagegen hat feste Pixel. Der Trenner ist
/// deshalb ein 1100 Pixel breiter Streifen in Markengold, der die Breite
/// festnagelt und obendrein als Kopfleiste taugt.
pub const DM_WIDTH_IMAGE: &str = "dm-breite.png";
/// Der Streifen wandert ins Binary: 211 Byte, dafür kein Pfad, der beim
/// Aufräumen eines Deploy-Baums verschwinden und die DMs mitnehmen könnte.
pub const DM_WIDTH_IMAGE_BYTES: &[u8] =
    include_bytes!("../../../../assets/welcome-banners/dm-breite.png");

/// Media-Element für den Container-Anfang.
pub fn dm_width_divider() -> Value {
    json!({
        "type": 12,
        "items": [{ "media": { "url": format!("attachment://{DM_WIDTH_IMAGE}") } }],
    })
}

/// Attachment-Deklaration für den Nachrichten-Rumpf.
pub fn dm_width_attachments() -> Value {
    json!([{ "id": 0, "filename": DM_WIDTH_IMAGE }])
}

/// Kopfzeile einer Bot-DM: Server-Emoji plus Titel.
pub fn dm_headline((emoji_name, emoji_id): (&str, &str), title: &str) -> String {
    format!("## <:{emoji_name}:{emoji_id}> {title}")
}

const ROUTER_PANEL_MODE_HINT: &str = "-# Ranked ist offen für alle.";
const ROUTER_PANEL_MODE_HINT_RANK_GATE: &str =
    "-# Ranked ist offen; Rang-Gates setzt der Lane-Owner.";
pub const ROUTER_PANEL_LANE_CAPTION: &str = "-# Deine Lane";
pub const ROUTER_PANEL_MOD_CAPTION: &str = "-# Moderation";
pub const ROUTER_PANEL_GUIDE_CREATE: &str = "**Lane erstellen**\nKlick auf einen der drei Modus-Buttons — der Bot erstellt dir eine eigene Lane und zieht dich automatisch rüber. Du musst dafür in einem Sprachkanal sitzen; der Deadlock-Router-VC ist genau dafür da.";
pub const ROUTER_PANEL_GUIDE_OWNER: &str = "**Deine Lane gehört dir**\nWer die Lane erstellt, ist ihr Owner: Nur der Owner kann umbenennen, das Limit setzen oder Leute rauswerfen. Verlässt der Owner die Lane, wird automatisch Owner, wer am längsten drin ist. Leere Lanes räumt der Bot automatisch weg.";
pub const ROUTER_PANEL_GUIDE_BUTTONS: &str = "**Die Buttons im Detail**\n<:dl_crown:1522518265421631538> **Owner übernehmen**: Die Nachfolge läuft automatisch. Der Button hilft nur, wenn der Owner weg ist und niemand nachgerückt ist\n<:dl_rename:1522518272497418250> **Umbenennen**: gibt deiner Lane einen eigenen Namen\n<:dl_limit:1522518268345192588> **Limit setzen**: legt fest, wie viele Leute in die Lane passen\n<:dl_mode:1522518269456547962> **Modus wechseln**: ändert den Modus deiner Lane (Casual / Ranked / Street Brawl / Off Topic)\n<:dl_kick:1522518266298368073> **Kick** / <:dl_ban:1522518261290369034> **Ban** / <:dl_unban:1522518273827143751> **Unban**: wirft Störer raus bzw. sperrt und entsperrt sie. Eine Sperre gilt für alle Lanes des Owners, bis sie aufgehoben wird";
const ROUTER_OPEN_GUIDE_CONTROLS: &str = "**Wo du deine Lane steuerst**\nDie Buttons deiner Lane stehen im Textchat deines Sprachkanals. „Mein Kanal“ im zentralen Panel bringt dich hin.";
const ROUTER_OPEN_GUIDE_BUTTONS: &str = "**Die Buttons im Detail**\n<:dl_crown:1522518265421631538> **Übernehmen**: Die Nachfolge läuft automatisch. Der Button hilft nur, wenn der Owner weg ist und niemand nachgerückt ist\n<:dl_rename:1522518272497418250> **Umbenennen**: gibt deiner Lane einen eigenen Namen\n<:dl_limit:1522518268345192588> **Limit**: legt fest, wie viele Leute in die Lane passen\n<:dl_mode:1522518269456547962> **Modus**: ändert den Modus deiner Lane (Casual / Ranked / Street Brawl / Off Topic)\n<:dl_kick:1522518266298368073> **Kick** / <:dl_ban:1522518261290369034> **Ban** / <:dl_unban:1522518273827143751> **Entbannen**: wirft Störer raus bzw. sperrt und entsperrt sie. Eine Sperre gilt für alle Lanes des Owners, bis sie aufgehoben wird";
const ROUTER_GUIDE_RANK_GATE_HINT: &str = " Der Lane-Owner kann per 🔓 Rang-Gate optional nur verifizierte Ränge reinlassen (Steam verknüpfen in <#1398021105339334666>).";
const ROUTER_PANEL_GUIDE_RANK_GATE: &str = "\n🔓 **Rang-Gate** *(nur Ranked, nur Owner)* — macht deine Lane exklusiv für verifizierte Ränge in einem Fenster (Standard: dein Rang ±1,5). Niemand fliegt raus, wirkt nur auf neue Joins; nochmal drücken schaltet es aus";
pub const ROUTER_REPLY_NOT_IN_VOICE: &str =
    "Du bist gerade in keinem Sprachkanal — geh zuerst in Voice, dann klappt's. Einstieg:";
pub const ROUTER_REPLY_UNKNOWN_MODE: &str =
    "Diesen Modus kennt der Bot nicht — nimm einen der Buttons im Panel.";
pub const ROUTER_REPLY_CREATED_PREFIX: &str = "Deine Lane steht:";
pub const ROUTER_REPLY_NOT_CREATED: &str =
    "Das hat gerade nicht geklappt — versuch es in ein paar Sekunden nochmal.";
pub const ROUTER_REPLY_ALREADY_OWN_LANE: &str =
    "Du hast schon eine eigene Lane. Modus oder Name änderst du über <:dl_mode:1522518269456547962> Modus wechseln und <:dl_rename:1522518272497418250> Umbenennen:";
pub const ROUTER_REPLY_ALREADY_OWN_LANE_PANEL: &str =
    "Du hast schon eine eigene Lane. Modus oder Name änderst du über <:dl_mode:1522518269456547962> Modus und <:dl_rename:1522518272497418250> Umbenennen:";
pub const ROUTER_REPLY_FLOOD_GUARD: &str =
    "Ganz schön viele Lanes auf einmal 😄 — warte kurz, dann geht's weiter.";
pub const ROUTER_REPLY_DEFAULT_SAVED: &str = "Als dein Standard gespeichert — ändern über ⚙️";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouterMode {
    pub id: &'static str,
    pub label: &'static str,
    pub category_id: u64,
    pub staging_id: u64,
    pub style: u8,
    pub emoji: (&'static str, &'static str),
}

pub const ROUTER_MODES: [RouterMode; 3] = [
    RouterMode {
        id: "casual",
        label: ROUTER_BUTTON_CASUAL,
        category_id: ROUTER_CATEGORY_CHILL,
        staging_id: 1501089974093873232,
        style: 2,
        emoji: ROUTER_EMOJI_CASUAL,
    },
    RouterMode {
        id: "ranked",
        label: ROUTER_BUTTON_RANKED,
        category_id: ROUTER_CATEGORY_CHILL,
        staging_id: 1412804671432818890,
        style: 2,
        emoji: ROUTER_EMOJI_RANKED,
    },
    RouterMode {
        id: "street_brawl",
        label: ROUTER_BUTTON_STREET_BRAWL,
        category_id: ROUTER_CATEGORY_CHILL,
        staging_id: 1357422958544420944,
        style: 2,
        emoji: ROUTER_EMOJI_BRAWL,
    },
];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RouterApplyOutput {
    pub guild_id: u64,
    pub channel_id: u64,
    pub dry_run: bool,
    pub payload_format: String,
    pub stored_payload_format: Option<String>,
    pub stored_message_id: Option<u64>,
    pub action: String,
    pub message_id: Option<u64>,
    pub warnings: Vec<String>,
    pub payload: Value,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RouterPanelAttachment {
    pub id: u8,
    pub filename: String,
    #[serde(skip)]
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterPanelMessage {
    pub message_id: u64,
    pub has_embeds: bool,
    pub has_components: bool,
    pub custom_ids: Vec<String>,
}

/// Rollen, die verifizierten Ranked-Zugang belegen (Router- **und** LFG-Gate).
///
/// Der Server hat sein Rang-System auf granulare Subrang-Rollen umgebaut; die
/// frühere Liste der 11 „Haupt-Rang-Rollen" existiert im Server nicht mehr
/// (tote IDs) und blockte damit jede Ranked-Aktion. Verifiziert wird stattdessen
/// über den Steam-Verify-Marker, den der Steam-Bot bei jeder Verknüpfung vergibt
/// (`STEAM_VERIFIED_ROLE_ID`); die neue Discord-Linked-Role zählt vorwärts mit.
pub const VERIFIED_RANK_ROLE_IDS: [u64; 2] = [
    1419608095533043774, // Steam Verifiziert✅ OLD — bot-vergebener Marker (aktueller Bestand)
    1522540241951658024, // Steam Verifiziert✅ — Discord Linked Role (nach W3.3-Aktivierung)
];

pub fn router_modes() -> &'static [RouterMode] {
    &ROUTER_MODES
}

pub fn router_repo_root() -> PathBuf {
    asset_root()
}

#[cfg(not(test))]
fn asset_root() -> PathBuf {
    std::env::current_exe()
        .map(|exe| release_root_of(&exe))
        .unwrap_or_default()
}

#[cfg(test)]
fn asset_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn release_root_of(executable: &std::path::Path) -> PathBuf {
    executable
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_default()
}

pub fn router_panel_attachments() -> Vec<RouterPanelAttachment> {
    [ROUTER_CREATE_BANNER_FILENAME, ROUTER_MANAGE_BANNER_FILENAME]
        .into_iter()
        .enumerate()
        .map(|(id, filename)| RouterPanelAttachment {
            id: u8::try_from(id).unwrap_or(u8::MAX),
            filename: filename.to_string(),
            relative_path: format!("{ROUTER_BANNER_DIR}/{filename}"),
        })
        .collect()
}

pub fn router_mode(mode: &str) -> Option<RouterMode> {
    ROUTER_MODES
        .iter()
        .copied()
        .find(|candidate| candidate.id == mode)
}

pub fn mode_to_category(mode: &str) -> u64 {
    router_mode(mode)
        .map(|mode| mode.category_id)
        .unwrap_or(ROUTER_MODES[0].category_id)
}

pub fn mode_to_staging(mode: &str) -> u64 {
    router_mode(mode)
        .map(|mode| mode.staging_id)
        .unwrap_or(ROUTER_MODES[0].staging_id)
}

pub fn default_preset_for_mode(user_id: u64, mode: &str) -> DefaultPresetRecord {
    let mode = router_mode(mode).map(|mode| mode.id).unwrap_or("casual");
    let (base_name, limit) = match mode {
        "ranked" => ("Ranked".to_string(), 6),
        "street_brawl" => ("Street Brawl".to_string(), 4),
        _ => ("Chill Lane".to_string(), 6),
    };
    DefaultPresetRecord {
        user_id,
        mode: mode.to_string(),
        base_name,
        limit,
        min_rank: "unknown".to_string(),
    }
}

pub(crate) const STAGING_IDS: [u64; 3] = [
    1501089974093873232,
    1412804671432818890,
    1357422958544420944,
];

pub fn has_voice_capacity(member_count: usize, user_limit: Option<u64>) -> bool {
    user_limit.is_none_or(|limit| limit == 0 || member_count < limit as usize)
}

/// Lane-Wahl wie `_find_suitable_lane`: 1–5 Mitglieder, keine Stagings;
/// Co-Spieler-Lane gewinnt, sonst die erste.
pub fn pick_lane(
    lanes: &[(u64, Vec<u64>)],
    co_player_ids: &std::collections::HashSet<u64>,
) -> Option<u64> {
    let suitable: Vec<&(u64, Vec<u64>)> = lanes
        .iter()
        .filter(|(channel_id, members)| {
            !STAGING_IDS.contains(channel_id)
                && !NON_LANE_CHANNEL_IDS.contains(channel_id)
                && !members.is_empty()
                && members.len() < MAX_LANE_MEMBERS
        })
        .collect();
    if !co_player_ids.is_empty() {
        if let Some((channel_id, _)) = suitable
            .iter()
            .find(|(_, members)| members.iter().any(|m| co_player_ids.contains(m)))
        {
            return Some(*channel_id);
        }
    }
    suitable.first().map(|(channel_id, _)| *channel_id)
}

pub fn auto_move_skip_reason(
    enabled: bool,
    user_id: u64,
    current_channel_id: Option<u64>,
    router_members: &[u64],
) -> Option<&'static str> {
    if !enabled {
        return Some("disabled");
    }
    if current_channel_id != Some(ROUTER_VC_ID) {
        return Some("left_router");
    }
    (router_members != [user_id]).then_some("not_alone")
}

fn recovery_groups(members: &[u64], conflicts: &HashSet<(u64, u64)>) -> Vec<Vec<u64>> {
    let planned = members.len().div_ceil(MAX_LANE_MEMBERS);
    let mut rest = members.len();
    let capacities: Vec<usize> = (0..planned)
        .map(|index| {
            let capacity = rest.div_ceil(planned - index);
            rest -= capacity;
            capacity
        })
        .collect();
    let mut groups: Vec<Vec<u64>> = Vec::with_capacity(planned);
    for &member in members {
        let admits = |group: &Vec<u64>| {
            group
                .iter()
                .all(|other| !conflicts.contains(&(member, *other)))
        };
        let slot = groups
            .iter()
            .zip(&capacities)
            .position(|(group, capacity)| group.len() < *capacity && admits(group))
            .or_else(|| {
                (groups.len() >= planned)
                    .then(|| {
                        groups
                            .iter()
                            .position(|group| group.len() < MAX_LANE_MEMBERS && admits(group))
                    })
                    .flatten()
            });
        match slot {
            Some(index) => groups[index].push(member),
            None => groups.push(vec![member]),
        }
    }
    groups
}

pub(crate) async fn load_exclusions(
    pool: &PgPool,
    user_id: u64,
    owner_ids: &[u64],
    member_ids: &[u64],
) -> Result<HashSet<u64>, String> {
    let mut blocked = load_lobby_db_signals(pool, user_id, owner_ids, member_ids)
        .await?
        .blocked_users;
    blocked.extend(crate::voice_pair_guard::counterpart(user_id));
    Ok(blocked)
}

fn log_auto_move_decision(
    guild_id: u64,
    user_id: u64,
    lane_id: Option<u64>,
    decision: &'static str,
    reason: &'static str,
) {
    tracing::info!(
        guild_id,
        user_id,
        ?lane_id,
        decision,
        reason,
        "Router-Auto-Move: Entscheidung"
    );
}

fn log_auto_move_error(
    guild_id: u64,
    user_id: u64,
    lane_id: Option<u64>,
    reason: &'static str,
    err: &str,
) {
    tracing::warn!(
        guild_id,
        user_id,
        ?lane_id,
        decision = "error",
        reason,
        error = err,
        "Router-Auto-Move: Entscheidung"
    );
}

pub fn router_panel_body(rank_gate_enabled: bool) -> Map<String, Value> {
    let attachments = router_panel_attachments();
    router_panel_body_for_attachments(&attachments, rank_gate_enabled)
}

fn router_lane_buttons(rank_gate_enabled: bool) -> Vec<Value> {
    let mut buttons = vec![
        router_emoji_button(ROUTER_BUTTON_CLAIM, 3, "tv_owner_claim", ROUTER_EMOJI_CROWN),
        router_emoji_button(
            ROUTER_BUTTON_RENAME,
            2,
            "tv_rename_btn",
            ROUTER_EMOJI_RENAME,
        ),
        router_emoji_button(ROUTER_BUTTON_LIMIT, 2, "tv_limit_btn", ROUTER_EMOJI_LIMIT),
        router_emoji_button(
            ROUTER_BUTTON_MODE,
            2,
            "tv_mode_switch_btn",
            ROUTER_EMOJI_MODE,
        ),
    ];
    if rank_gate_enabled {
        buttons.push(json!({
            "type": 2,
            "style": 2,
            "label": ROUTER_BUTTON_RANK_GATE,
            "custom_id": "tv_rank_gate",
            "emoji": { "name": "🔓" },
        }));
    }
    buttons
}

fn router_panel_body_for_attachments(
    attachments: &[RouterPanelAttachment],
    rank_gate_enabled: bool,
) -> Map<String, Value> {
    let mode_hint = if rank_gate_enabled {
        ROUTER_PANEL_MODE_HINT_RANK_GATE
    } else {
        ROUTER_PANEL_MODE_HINT
    };
    let mut body = Map::new();
    body.insert("flags".to_string(), json!(ROUTER_COMPONENTS_V2_FLAG));
    body.insert(
        "allowed_mentions".to_string(),
        json!({ "parse": Vec::<String>::new() }),
    );
    body.insert(
        "components".to_string(),
        json!([router_container(vec![
            router_media_gallery(ROUTER_CREATE_BANNER_FILENAME),
            router_text_display(ROUTER_PANEL_INTRO.to_string()),
            router_action_row(
                ROUTER_MODES
                    .iter()
                    .map(|mode| {
                        router_emoji_button(
                            mode.label,
                            mode.style,
                            &format!("router_spawn_{}", mode.id),
                            mode.emoji,
                        )
                    })
                    .collect(),
            ),
            router_text_display(mode_hint.to_string()),
            router_separator(false, 2),
            router_media_gallery(ROUTER_MANAGE_BANNER_FILENAME),
            router_text_display(ROUTER_PANEL_MANAGE_INTRO.to_string()),
            router_text_display(ROUTER_PANEL_LANE_CAPTION.to_string()),
            router_action_row(router_lane_buttons(rank_gate_enabled)),
            router_text_display(ROUTER_PANEL_MOD_CAPTION.to_string()),
            router_action_row(vec![
                router_emoji_button(ROUTER_BUTTON_KICK, 4, "tv_kick", ROUTER_EMOJI_KICK),
                router_emoji_button(ROUTER_BUTTON_BAN, 4, "tv_ban", ROUTER_EMOJI_BAN),
                router_emoji_button(ROUTER_BUTTON_UNBAN, 2, "tv_unban", ROUTER_EMOJI_UNBAN),
            ]),
        ])]),
    );
    body.insert("attachments".to_string(), json!(attachments));
    body
}

fn router_separator(divider: bool, spacing: u8) -> Value {
    json!({
        "type": 14,
        "divider": divider,
        "spacing": spacing,
    })
}

fn router_container(components: Vec<Value>) -> Value {
    json!({
        "type": 17,
        "accent_color": ROUTER_ACCENT_GOLD,
        "components": components,
    })
}

fn router_text_display(content: String) -> Value {
    json!({
        "type": 10,
        "content": content,
    })
}

fn router_media_gallery(filename: &str) -> Value {
    json!({
        "type": 12,
        "items": [{
            "media": {
                "url": format!("attachment://{filename}"),
            },
        }],
    })
}

fn router_action_row(components: Vec<Value>) -> Value {
    json!({
        "type": 1,
        "components": components,
    })
}

fn router_emoji_button(label: &str, style: u8, custom_id: &str, emoji: (&str, &str)) -> Value {
    json!({
        "type": 2,
        "style": style,
        "label": label,
        "custom_id": custom_id,
        "emoji": { "name": emoji.0, "id": emoji.1 },
    })
}

pub fn voice_guide_detail_text_for(
    lobby_fill_enabled: bool,
    rank_gate_enabled: bool,
    open_panel: bool,
) -> String {
    let (gate_hint, gate_button) = if rank_gate_enabled && !open_panel {
        (ROUTER_GUIDE_RANK_GATE_HINT, ROUTER_PANEL_GUIDE_RANK_GATE)
    } else {
        ("", "")
    };
    let (preset_limits, preset_saved) = if rank_gate_enabled {
        ("Name, Limit (und Rang-Bereich)", "Name, Plätze und Rang")
    } else {
        ("Name und Limit", "Name und Plätze")
    };
    let router_join_line = if lobby_fill_enabled {
        "Router-VC-Join: Meistens landest du in einer offenen Lane, die zu deinem Modus passt, sonst bekommst du eine eigene. Lieber gleich eine eigene? Dann wechsle direkt aus einem anderen Sprachkanal in den Router. Hat dich der Bot in eine offene Lane gesetzt, reicht es auch, wenn du innerhalb von fünf Minuten danach nochmal in den Router gehst."
    } else {
        "Router-VC-Join: Der Bot erstellt dir direkt eine eigene Lane in deinem gespeicherten Modus (Standard: Casual)."
    };
    let (controls, buttons, preset_memory, search) = if open_panel {
        (
            format!("\n{ROUTER_OPEN_GUIDE_CONTROLS}"),
            ROUTER_OPEN_GUIDE_BUTTONS,
            String::new(),
            "„Gesuch posten“ im Textchat deiner Lane (Modus, Rang, Wann), erscheint in <#1522769149208821881>; 🔔 im Info-Post dort benachrichtigt dich bei passenden Gesuchen.",
        )
    } else {
        (
            String::new(),
            ROUTER_PANEL_GUIDE_BUTTONS,
            format!(" 💾 Speichern merkt sich {preset_saved} der Lane, in der du sitzt. Laden legt genau das wieder drauf."),
            "Gesuch per Klick (Modus, Rang, Wann), erscheint in <#1522769149208821881>; 🔔 benachrichtigt dich bei passenden Gesuchen.",
        )
    };
    format!(
        "**📖 Voice-Lanes im Detail**\n{}\n{}\nRanked ist offen für alle.{gate_hint}\n{}{controls}\n{buttons}{gate_button}\n**⚙️ Voreinstellungen:** {preset_limits} jederzeit festlegen, auch ohne in einer Lane zu sein. Gilt danach für jede neue Lane.{preset_memory}\n**Mitspieler finden:** {search}",
        ROUTER_PANEL_GUIDE_CREATE, router_join_line, ROUTER_PANEL_GUIDE_OWNER,
    )
}

pub fn voice_guide_detail_reply_for(
    lobby_fill_enabled: bool,
    rank_gate_enabled: bool,
    open_panel: bool,
) -> BridgeReply {
    let text = voice_guide_detail_text_for(lobby_fill_enabled, rank_gate_enabled, open_panel);
    let banner_path = router_repo_root()
        .join(ROUTER_BANNER_DIR)
        .join(ROUTER_GUIDE_BANNER_FILENAME);
    let banner = std::fs::read(banner_path)
        .ok()
        .map(|data| BridgeAttachment {
            filename: ROUTER_GUIDE_BANNER_FILENAME.to_string(),
            data,
        });
    let mut components = Vec::new();
    if banner.is_some() {
        components.push(router_media_gallery(ROUTER_GUIDE_BANNER_FILENAME));
    }
    components.push(router_text_display(text.clone()));
    let fallback = BridgeReply {
        content: Some(text.clone()),
        ephemeral: true,
        allowed_mentions: Some(json!({ "parse": Vec::<String>::new() })),
        ..BridgeReply::default()
    };
    BridgeReply {
        components: Some(json!([router_container(components)])),
        message_flags: Some(64 | ROUTER_COMPONENTS_V2_FLAG),
        allowed_mentions: Some(json!({ "parse": Vec::<String>::new() })),
        fallback: Some(Box::new(fallback)),
        attachments: banner.into_iter().collect(),
        ..BridgeReply::default()
    }
}

// ── Discord-Seite ──────────────────────────────────────────────────────────

#[async_trait::async_trait]
pub trait RouterPort: Send + Sync {
    async fn category_lanes(&self, guild_id: u64, category_id: u64) -> Vec<(u64, Vec<u64>)>;
    async fn category_lane_snapshots(
        &self,
        guild_id: u64,
        category_id: u64,
        _user_id: u64,
    ) -> Vec<RouterLaneSnapshot> {
        self.category_lanes(guild_id, category_id)
            .await
            .into_iter()
            .map(|(channel_id, members)| RouterLaneSnapshot {
                channel_id,
                occupants: members.len(),
                members,
                user_limit: None,
                user_can_connect: true,
            })
            .collect()
    }
    async fn channel_members(&self, guild_id: u64, channel_id: u64) -> Vec<u64>;
    async fn member_role_ids(&self, guild_id: u64, user_id: u64) -> Vec<u64>;
    async fn member_voice_channel(&self, guild_id: u64, user_id: u64) -> Option<u64>;
    async fn move_member(&self, guild_id: u64, user_id: u64, channel_id: u64)
        -> Result<(), String>;
    async fn send_dm(&self, user_id: u64, text: String);
    async fn send_dm_components(
        &self,
        user_id: u64,
        body: serde_json::Value,
    ) -> Result<(u64, u64), String>;
    async fn send_feedback_dm(
        &self,
        user_id: u64,
        body: serde_json::Value,
    ) -> Result<(u64, u64), String> {
        self.send_dm_components(user_id, body).await
    }
    async fn forward_feedback_to_owner(&self, owner_id: u64, text: String) -> Result<(), String>;
    async fn delete_dm_message(&self, channel_id: u64, message_id: u64) -> Result<(), String>;
}

#[async_trait::async_trait]
pub trait RouterInterfacePort: Send + Sync {
    async fn post_rich(
        &self,
        channel_id: u64,
        body: Map<String, Value>,
        attachments: &[RouterPanelAttachment],
    ) -> Result<u64, String>;
    async fn edit_rich(
        &self,
        channel_id: u64,
        message_id: u64,
        body: Map<String, Value>,
        attachments: &[RouterPanelAttachment],
    ) -> Result<(), String>;
    async fn delete_message(
        &self,
        channel_id: u64,
        message_id: u64,
        reason: &str,
    ) -> Result<(), String>;
    async fn recent_bot_messages(
        &self,
        channel_id: u64,
        limit: u8,
    ) -> Result<Vec<RouterPanelMessage>, String>;
}

pub struct RouterInterface {
    pool: PgPool,
    port: Arc<dyn RouterInterfacePort>,
    open_panel: bool,
}

impl RouterInterface {
    pub fn new(pool: PgPool, port: Arc<dyn RouterInterfacePort>) -> Arc<Self> {
        Self::with_open_panel(pool, port, false)
    }

    pub fn with_open_panel(
        pool: PgPool,
        port: Arc<dyn RouterInterfacePort>,
        open_panel: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            port,
            open_panel,
        })
    }

    pub async fn ensure_panel(&self) {
        if let Err(err) = self.apply_panel(true).await {
            tracing::warn!(%err, "RouterInterface: Panel konnte nicht angewendet werden");
        }
    }

    pub async fn apply_panel(&self, confirm: bool) -> Result<RouterApplyOutput, String> {
        if VoiceSurface::ManageChannel.maintainer(self.open_panel)
            == SurfaceMaintainer::BotOpenPanel
        {
            return self.apply_open_panel(confirm).await;
        }
        let attachments = router_panel_attachments();
        let body =
            router_panel_body_for_attachments(&attachments, crate::tempvoice::RANK_GATE_ENABLED);
        let recent = match self
            .port
            .recent_bot_messages(ROUTER_TEXT_CHANNEL_ID, 15)
            .await
        {
            Ok(messages) => Some(messages),
            Err(err) => {
                tracing::warn!(%err, "RouterInterface: History-Scan fehlgeschlagen");
                None
            }
        };
        let history_checked = recent.is_some();
        let history_message_id = recent.as_deref().and_then(find_existing_router_v2_panel);
        let kv_message_id = self.panel_message_id(ROUTER_PANEL_MESSAGE_KEY).await;
        let stored_payload_format = self.panel_payload_format().await;
        let planned_message_id = kv_message_id.or(history_message_id);
        let planned_action = if planned_message_id.is_some() {
            "planned_edit"
        } else {
            "planned_post"
        };
        let mut output = RouterApplyOutput {
            guild_id: self.guild_id(),
            channel_id: ROUTER_TEXT_CHANNEL_ID,
            dry_run: !confirm,
            payload_format: ROUTER_PAYLOAD_FORMAT.to_string(),
            stored_payload_format,
            stored_message_id: kv_message_id,
            action: planned_action.to_string(),
            message_id: planned_message_id,
            warnings: Vec::new(),
            payload: Value::Object(body.clone()),
        };
        if !confirm {
            if !history_checked {
                output.warnings.push(
                    "Router-Panel: History-Scan fehlgeschlagen; Dry-Run ohne Adoption.".to_string(),
                );
            }
            self.add_legacy_cleanup_dry_run_warnings(planned_message_id, &mut output)
                .await;
            return Ok(output);
        }

        validate_router_panel_attachments(&attachments)?;

        if let Some(message_id) = kv_message_id {
            if self
                .port
                .edit_rich(
                    ROUTER_TEXT_CHANNEL_ID,
                    message_id,
                    body.clone(),
                    &attachments,
                )
                .await
                .is_ok()
            {
                self.store_panel_metadata(message_id).await;
                output.dry_run = false;
                output.action = "edited".to_string();
                output.message_id = Some(message_id);
                self.cleanup_legacy_panels(message_id, &mut output).await;
                return Ok(output);
            }
            if history_message_id == Some(message_id) {
                return Err(format!(
                    "RouterInterface: vorhandenes Panel {message_id} konnte nicht editiert werden"
                ));
            }
        }

        if !history_checked {
            return Err(
                "RouterInterface: ohne erfolgreichen History-Scan wird kein neues Panel gepostet"
                    .to_string(),
            );
        }

        if let Some(message_id) = history_message_id {
            match self
                .port
                .edit_rich(
                    ROUTER_TEXT_CHANNEL_ID,
                    message_id,
                    body.clone(),
                    &attachments,
                )
                .await
            {
                Ok(()) => {
                    self.store_panel_metadata(message_id).await;
                    output.dry_run = false;
                    output.action = "adopted_edit".to_string();
                    output.message_id = Some(message_id);
                    self.cleanup_legacy_panels(message_id, &mut output).await;
                    return Ok(output);
                }
                Err(err) => {
                    return Err(format!(
                        "RouterInterface: adoptiertes Panel {message_id} konnte nicht editiert werden: {err}"
                    ));
                }
            }
        }

        match self
            .port
            .post_rich(ROUTER_TEXT_CHANNEL_ID, body, &attachments)
            .await
        {
            Ok(message_id) => {
                self.store_panel_metadata(message_id).await;
                output.dry_run = false;
                output.action = "posted".to_string();
                output.message_id = Some(message_id);
                self.cleanup_legacy_panels(message_id, &mut output).await;
                Ok(output)
            }
            Err(err) => Err(format!(
                "RouterInterface: Panel konnte nicht gepostet werden: {err}"
            )),
        }
    }

    async fn panel_message_id(&self, key: &str) -> Option<u64> {
        kv::get(&self.pool, ROUTER_PANEL_KV_NS, key)
            .await
            .ok()
            .flatten()
            .and_then(|value| value.parse::<u64>().ok())
    }

    async fn panel_payload_format(&self) -> Option<String> {
        kv::get(&self.pool, ROUTER_PANEL_KV_NS, ROUTER_PAYLOAD_FORMAT_KEY)
            .await
            .ok()
            .flatten()
    }

    async fn store_panel_metadata(&self, message_id: u64) {
        self.store_panel_message_id(ROUTER_PANEL_MESSAGE_KEY, message_id)
            .await;
        if let Err(err) = kv::set(
            &self.pool,
            ROUTER_PANEL_KV_NS,
            ROUTER_PAYLOAD_FORMAT_KEY,
            ROUTER_PAYLOAD_FORMAT,
        )
        .await
        {
            tracing::warn!(%err, "RouterInterface: Payload-Format konnte nicht gespeichert werden");
        }
    }

    async fn store_panel_message_id(&self, key: &str, message_id: u64) {
        if let Err(err) =
            kv::set(&self.pool, ROUTER_PANEL_KV_NS, key, &message_id.to_string()).await
        {
            tracing::warn!(%err, key, "RouterInterface: Message-ID konnte nicht gespeichert werden");
        }
    }

    async fn legacy_panel_message_ids(&self) -> Vec<(&'static str, u64)> {
        let mut ids = Vec::new();
        for key in ROUTER_LEGACY_MESSAGE_KEYS {
            if let Some(message_id) = self.panel_message_id(key).await {
                ids.push((key, message_id));
            }
        }
        ids
    }

    async fn add_legacy_cleanup_dry_run_warnings(
        &self,
        current_message_id: Option<u64>,
        output: &mut RouterApplyOutput,
    ) {
        for (key, message_id) in self.legacy_panel_message_ids().await {
            if Some(message_id) == current_message_id {
                output.warnings.push(format!(
                    "Router-Panel: Legacy-KV-Key {key} zeigt auf aktuelles Panel {message_id}; Dry-Run würde nur den Key entfernen."
                ));
            } else {
                output.warnings.push(format!(
                    "Router-Panel: Legacy-Message {message_id} aus {key} würde gelöscht."
                ));
            }
        }
    }

    async fn cleanup_legacy_panels(&self, current_message_id: u64, output: &mut RouterApplyOutput) {
        for (key, message_id) in self.legacy_panel_message_ids().await {
            if message_id != current_message_id {
                if let Err(err) = self
                    .port
                    .delete_message(
                        ROUTER_TEXT_CHANNEL_ID,
                        message_id,
                        "Router: Legacy-Panel nach Components-V2-Cutover bereinigen",
                    )
                    .await
                {
                    output.warnings.push(format!(
                        "Router-Panel: Legacy-Message {message_id} aus {key} konnte nicht gelöscht werden: {err}"
                    ));
                }
            }
            if let Err(err) = kv::delete(&self.pool, ROUTER_PANEL_KV_NS, key).await {
                output.warnings.push(format!(
                    "Router-Panel: Legacy-KV-Key {key} konnte nicht entfernt werden: {err}"
                ));
            }
        }
    }

    fn guild_id(&self) -> u64 {
        ROUTER_GUILD_ID
    }
}

fn validate_router_panel_attachments(attachments: &[RouterPanelAttachment]) -> Result<(), String> {
    let repo_root = router_repo_root();
    for attachment in attachments {
        let path = repo_root.join(&attachment.relative_path);
        if !path.is_file() {
            return Err(format!(
                "Router-Banner `{}` fehlt; Router-Panel wird nicht gepostet/editiert",
                path.display()
            ));
        }
    }
    Ok(())
}

fn find_existing_router_v2_panel(messages: &[RouterPanelMessage]) -> Option<u64> {
    messages
        .iter()
        .rev()
        .find(|message| {
            !message.has_embeds
                && message.has_components
                && message
                    .custom_ids
                    .iter()
                    .any(|custom_id| custom_id.starts_with("router_spawn_"))
        })
        .map(|message| message.message_id)
}

#[derive(Debug, Clone, Copy)]
pub struct RouterAutoMoveConfig {
    pub enabled: bool,
    pub delay: Duration,
    pub lobby_fill_enabled: bool,
}

impl RouterAutoMoveConfig {
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            delay: Duration::from_secs(60),
            lobby_fill_enabled: false,
        }
    }
}

pub struct LaneRouter {
    pub pool: PgPool,
    pub port: Arc<dyn RouterPort>,
    pub engine: Arc<TempVoiceEngine>,
    pub analyzer: Option<Arc<dl_activity::analyzer::ActivityAnalyzer>>,
    recovery_runs: tokio::sync::Mutex<HashMap<u64, u64>>,
    spawn_history: tokio::sync::Mutex<HashMap<u64, Vec<Instant>>>,
    auto_move: RouterAutoMoveConfig,
    auto_move_entries: tokio::sync::Mutex<HashMap<(u64, u64), Instant>>,
    auto_move_origins: tokio::sync::Mutex<HashMap<(u64, u64), Option<u64>>>,
    breakout_tracker: tokio::sync::Mutex<BreakoutTracker>,
    pending_feedback: tokio::sync::Mutex<PendingFeedbackTracker>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouterSpawnOutcome {
    Created { lane_id: u64 },
    AlreadyOwnLane { lane_id: u64 },
    FloodLimited,
    NotInVoice,
    NotCreated,
    UnknownMode,
}

impl LaneRouter {
    pub fn new(
        pool: PgPool,
        port: Arc<dyn RouterPort>,
        engine: Arc<TempVoiceEngine>,
        analyzer: Option<Arc<dl_activity::analyzer::ActivityAnalyzer>>,
    ) -> Arc<Self> {
        Self::new_with_auto_move(
            pool,
            port,
            engine,
            analyzer,
            RouterAutoMoveConfig::disabled(),
        )
    }

    pub fn new_with_auto_move(
        pool: PgPool,
        port: Arc<dyn RouterPort>,
        engine: Arc<TempVoiceEngine>,
        analyzer: Option<Arc<dl_activity::analyzer::ActivityAnalyzer>>,
        auto_move: RouterAutoMoveConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            pool,
            port,
            engine,
            analyzer,
            recovery_runs: tokio::sync::Mutex::new(HashMap::new()),
            spawn_history: tokio::sync::Mutex::new(HashMap::new()),
            auto_move,
            auto_move_entries: tokio::sync::Mutex::new(HashMap::new()),
            auto_move_origins: tokio::sync::Mutex::new(HashMap::new()),
            breakout_tracker: tokio::sync::Mutex::new(BreakoutTracker::default()),
            pending_feedback: tokio::sync::Mutex::new(PendingFeedbackTracker::default()),
        })
    }

    pub async fn ensure_schema(&self) -> Result<(), crate::db::VoiceDbError> {
        // Zentraler Cutover: voice.router_user_prefs wird vom zentralen Migrator
        // bereitgestellt; lokales DDL ist hier absichtlich entfernt.
        Ok(())
    }

    pub async fn user_pref(&self, user_id: u64) -> Option<(String, bool)> {
        let user_id = u64_to_i64("router_user_prefs.user_id", user_id).ok()?;
        sqlx::query!(
            r#"
            SELECT mode, auto_join
              FROM voice.router_user_prefs
             WHERE user_id = $1
            "#,
            user_id,
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .map(|row| (row.mode, row.auto_join))
    }

    pub async fn set_user_pref(&self, user_id: u64, mode: &str, auto_join: bool) {
        let mode = mode.to_string();
        let result = async {
            let user_id = u64_to_i64("router_user_prefs.user_id", user_id)?;
            sqlx::query!(
                r#"
                INSERT INTO voice.router_user_prefs (user_id, mode, auto_join, updated_at)
                VALUES ($1, $2, $3, NOW())
                ON CONFLICT (user_id) DO UPDATE SET
                    mode = EXCLUDED.mode,
                    auto_join = EXCLUDED.auto_join,
                    updated_at = NOW()
                "#,
                user_id,
                mode,
                auto_join,
            )
            .execute(&self.pool)
            .await?;
            Ok::<(), crate::db::VoiceDbError>(())
        }
        .await;
        if let Err(err) = result {
            tracing::warn!(%err, user_id, "Router: User-Pref konnte nicht gespeichert werden");
        }
    }

    pub async fn handle_event(self: &Arc<Self>, event: VoiceEvent) {
        self.update_auto_move_timer(&event).await;
        match event {
            VoiceEvent::Leave { user_id, .. } => {
                let pending = self
                    .pending_feedback
                    .lock()
                    .await
                    .take_if_fresh(user_id, Instant::now());
                if let Some(pending) = pending {
                    let router = self.clone();
                    tokio::spawn(async move {
                        send_post_automove_feedback_dm(
                            &router.pool,
                            router.port.as_ref(),
                            user_id,
                            pending,
                            ROUTER_INTRO_DM_TIMEOUT,
                        )
                        .await;
                    });
                }
            }
            VoiceEvent::Join {
                guild_id,
                user_id,
                channel_id,
            } => {
                if channel_id != ROUTER_VC_ID {
                    return;
                }
                self.route_router_entry(guild_id, user_id, None).await;
            }
            VoiceEvent::Move {
                guild_id,
                user_id,
                from_channel_id,
                to_channel_id,
            } => {
                if to_channel_id != ROUTER_VC_ID {
                    return;
                }
                let origin = (from_channel_id != ROUTER_VC_ID).then_some(from_channel_id);
                self.route_router_entry(guild_id, user_id, origin).await;
            }
            VoiceEvent::Update { .. } => {}
        }
    }

    async fn route_router_entry(
        self: &Arc<Self>,
        guild_id: u64,
        user_id: u64,
        origin_channel_id: Option<u64>,
    ) {
        let default = self.default_preset(user_id).await;
        let target_mode = default
            .as_ref()
            .map(|preset| preset.mode.as_str())
            .unwrap_or(ROUTER_FALLBACK_MODE);

        if !self.auto_move.lobby_fill_enabled {
            tracing::info!(
                guild_id,
                user_id,
                mode = target_mode,
                decision = "created_lobby_fill_disabled",
                "Router-Lobby-Fill: Entscheidung"
            );
            self.create_lane_on_router_entry(guild_id, user_id, default.as_ref())
                .await;
            return;
        }

        if origin_channel_id.is_some() {
            tracing::info!(
                guild_id,
                user_id,
                origin_channel_id,
                mode = target_mode,
                decision = "created_breakout_origin",
                "Router-Lobby-Fill: Entscheidung"
            );
            self.create_lane_on_router_entry(guild_id, user_id, default.as_ref())
                .await;
            return;
        }

        let breakout_lane = self
            .breakout_tracker
            .lock()
            .await
            .active_lane(user_id, Instant::now());
        if let Some(previous_lane_id) = breakout_lane {
            tracing::info!(
                guild_id,
                user_id,
                previous_lane_id,
                mode = target_mode,
                decision = "created_breakout_window",
                "Router-Lobby-Fill: Entscheidung"
            );
            self.create_lane_on_router_entry(guild_id, user_id, default.as_ref())
                .await;
            return;
        }

        let choice = self
            .select_lobby_fill_candidate(guild_id, user_id, target_mode, origin_channel_id)
            .await;
        if let Some(lane_id) = choice.lane_id() {
            let still_in_router = match self.port.member_voice_channel(guild_id, user_id).await {
                Some(current) => current == ROUTER_VC_ID,
                None => true,
            };
            if !still_in_router {
                tracing::info!(
                    guild_id,
                    user_id,
                    lane_id,
                    mode = target_mode,
                    decision = "skipped_left_router",
                    "Router-Lobby-Fill: Entscheidung"
                );
                return;
            }
            match self.port.move_member(guild_id, user_id, lane_id).await {
                Ok(()) => {
                    let move_reason = choice.move_reason().unwrap_or("fill");
                    let decision = match choice {
                        LobbyFillChoice::Affinity { .. } => "moved_affinity",
                        LobbyFillChoice::Fill { .. } => "moved_fill",
                        LobbyFillChoice::CreateNew => "moved_fill",
                    };
                    self.record_lobby_fill(guild_id, user_id, lane_id, target_mode, move_reason)
                        .await;
                    tracing::info!(
                        guild_id,
                        user_id,
                        lane_id,
                        mode = target_mode,
                        decision,
                        "Router-Lobby-Fill: Entscheidung"
                    );
                    if default.is_none() {
                        self.maybe_send_intro_dm_with_placement(
                            user_id,
                            IntroDmPlacement::JoinedExisting(lane_id),
                        )
                        .await;
                    }
                    return;
                }
                Err(err) => {
                    tracing::warn!(
                        %err,
                        guild_id,
                        user_id,
                        lane_id,
                        mode = target_mode,
                        decision = "move_failed_fallback_create",
                        "Router-Lobby-Fill: Entscheidung"
                    );
                }
            }
        } else {
            tracing::info!(
                guild_id,
                user_id,
                mode = target_mode,
                decision = "created_no_candidate",
                "Router-Lobby-Fill: Entscheidung"
            );
        }

        self.create_lane_on_router_entry(guild_id, user_id, default.as_ref())
            .await;
    }

    async fn create_lane_on_router_entry(
        self: &Arc<Self>,
        guild_id: u64,
        user_id: u64,
        default: Option<&DefaultPresetRecord>,
    ) {
        let Some(default) = default else {
            self.spawn_fallback_lane_and_onboard(guild_id, user_id)
                .await;
            return;
        };
        if !self.flood_guard_allows(user_id).await {
            return;
        }
        if self
            .engine
            .create_router_lane(guild_id, user_id, &default.mode, ROUTER_VC_ID)
            .await
            .is_some()
        {
            self.mark_spawn_created(user_id).await;
        }
    }

    async fn select_lobby_fill_candidate(
        &self,
        guild_id: u64,
        user_id: u64,
        target_mode: &str,
        origin_channel_id: Option<u64>,
    ) -> LobbyFillChoice {
        let snapshots = self
            .port
            .category_lane_snapshots(guild_id, ROUTER_CATEGORY_CHILL, user_id)
            .await;
        if snapshots.is_empty() {
            return LobbyFillChoice::CreateNew;
        }

        let mut candidates = Vec::with_capacity(snapshots.len());
        let mut owner_ids = Vec::new();
        let mut member_ids = Vec::new();

        for snapshot in snapshots {
            if STAGING_IDS.contains(&snapshot.channel_id)
                || NON_LANE_CHANNEL_IDS.contains(&snapshot.channel_id)
                || snapshot.members.is_empty()
            {
                continue;
            }
            let Some(lane_mode) = self.engine.lane_mode(snapshot.channel_id).await else {
                continue;
            };
            if lane_mode != target_mode {
                continue;
            }
            match self
                .engine
                .tag_filter_rejects(snapshot.channel_id, user_id)
                .await
            {
                Ok(false) => {}
                Ok(true) => continue,
                Err(err) => {
                    tracing::warn!(%err, guild_id, user_id, lane_id = snapshot.channel_id, "Router-Lobby-Fill: Tag-Filter nicht lesbar, Lane wird übersprungen");
                    continue;
                }
            }
            let owner_id = self.engine.lane_owner(snapshot.channel_id).await;
            if let Some(owner) = owner_id {
                owner_ids.push(owner);
            }
            member_ids.extend(snapshot.members.iter().copied());
            candidates.push(LobbyCandidate {
                channel_id: snapshot.channel_id,
                members: snapshot.members,
                occupants: snapshot.occupants,
                mode: lane_mode.to_string(),
                owner_id,
                user_limit: snapshot.user_limit,
                user_can_connect: snapshot.user_can_connect,
            });
        }

        if candidates.is_empty() {
            return LobbyFillChoice::CreateNew;
        }

        owner_ids.sort_unstable();
        owner_ids.dedup();
        member_ids.sort_unstable();
        member_ids.dedup();

        let signals = match load_lobby_db_signals(&self.pool, user_id, &owner_ids, &member_ids)
            .await
        {
            Ok(signals) => signals,
            Err(err) => {
                tracing::warn!(%err, guild_id, user_id, "Router-Lobby-Fill: Sicherheitsabfrage fehlgeschlagen, erstelle eigene Lane");
                return LobbyFillChoice::CreateNew;
            }
        };

        select_lobby_fill_target(
            user_id,
            target_mode,
            origin_channel_id,
            &candidates,
            &signals.blocked_users,
            &signals.affinities,
        )
    }

    /// Router-Join ohne gespeicherten Standard: erst die Fallback-Lane bauen
    /// (Casual, damit der User nicht im Router sitzen bleibt), dann einmalig
    /// die Onboarding-DM mit dem Link auf genau diese Lane. Der Standard wird
    /// bewusst nicht gespeichert — den setzt der User selbst in der DM.
    async fn spawn_fallback_lane_and_onboard(self: &Arc<Self>, guild_id: u64, user_id: u64) {
        let lane_id = if self.flood_guard_allows(user_id).await {
            let lane_id = self
                .engine
                .create_router_lane(guild_id, user_id, ROUTER_FALLBACK_MODE, ROUTER_VC_ID)
                .await;
            if lane_id.is_some() {
                self.mark_spawn_created(user_id).await;
            } else {
                tracing::warn!(
                    user_id,
                    "Router: Fallback-Lane konnte nicht erstellt werden — DM bleibt der einzige Weg"
                );
            }
            lane_id
        } else {
            None
        };
        self.maybe_send_intro_dm(user_id, lane_id).await;
    }

    /// Auto-Move-Uhr für jemanden starten, der im Router-VC sitzt.
    async fn arm_auto_move(self: &Arc<Self>, guild_id: u64, user_id: u64) {
        if !self.auto_move.enabled {
            log_auto_move_decision(guild_id, user_id, None, "skipped", "disabled");
            return;
        }
        let entered_at = Instant::now();
        self.auto_move_entries
            .lock()
            .await
            .insert((guild_id, user_id), entered_at);
        let router = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(router.auto_move.delay).await;
            let is_current = router
                .auto_move_entries
                .lock()
                .await
                .get(&(guild_id, user_id))
                .is_some_and(|current| *current == entered_at);
            if !is_current {
                log_auto_move_decision(guild_id, user_id, None, "skipped", "left_or_rejoined");
                return;
            }
            router.run_auto_move(guild_id, user_id).await;
            let mut entries = router.auto_move_entries.lock().await;
            if entries
                .get(&(guild_id, user_id))
                .is_some_and(|current| *current == entered_at)
            {
                entries.remove(&(guild_id, user_id));
            }
        });
    }

    pub fn spawn_outage_recovery(
        self: &Arc<Self>,
        dispatcher: &Dispatcher,
        guild_id: u64,
    ) -> tokio::task::JoinHandle<()> {
        let mut events = dispatcher.subscribe_gateway();
        let router = self.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(GatewayEvent::GuildReloaded { guild_id: reloaded })
                        if reloaded == guild_id =>
                    {
                        router.prime_auto_move(guild_id).await;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        tracing::warn!(missed, guild_id, "Router: Gateway-Events verpasst");
                        router.prime_auto_move(guild_id).await;
                    }
                    Err(RecvError::Closed) => break,
                }
            }
        })
    }

    pub async fn prime_auto_move(self: &Arc<Self>, guild_id: u64) {
        let waiting = self.port.channel_members(guild_id, ROUTER_VC_ID).await;
        let run = self.start_recovery_run(guild_id).await;
        if waiting.is_empty() {
            return;
        }
        if !self.auto_move.enabled {
            for user_id in waiting {
                log_auto_move_decision(guild_id, user_id, None, "skipped", "disabled");
            }
            return;
        }
        self.cancel_auto_move_timers(guild_id, &waiting).await;
        tracing::info!(
            guild_id,
            wartende = waiting.len(),
            "Router: Auto-Move nach Neustart nachgezogen"
        );
        let router = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(router.auto_move.delay).await;
            if router.is_current_recovery_run(guild_id, run).await {
                router.recover_waiting_members(guild_id, &waiting).await;
            }
        });
    }

    async fn start_recovery_run(&self, guild_id: u64) -> u64 {
        let mut runs = self.recovery_runs.lock().await;
        let run = runs.entry(guild_id).or_default();
        *run += 1;
        *run
    }

    async fn is_current_recovery_run(&self, guild_id: u64, run: u64) -> bool {
        self.recovery_runs.lock().await.get(&guild_id) == Some(&run)
    }

    async fn cancel_auto_move_timers(&self, guild_id: u64, user_ids: &[u64]) {
        let mut entries = self.auto_move_entries.lock().await;
        for user_id in user_ids {
            entries.remove(&(guild_id, *user_id));
        }
    }

    async fn recover_waiting_members(&self, guild_id: u64, waiting: &[u64]) {
        let present = self.port.channel_members(guild_id, ROUTER_VC_ID).await;
        let (mut remaining, left): (Vec<u64>, Vec<u64>) = waiting
            .iter()
            .copied()
            .partition(|user_id| present.contains(user_id));
        for user_id in left {
            log_auto_move_decision(guild_id, user_id, None, "skipped", "left_router");
        }
        self.cancel_auto_move_timers(guild_id, &remaining).await;
        if let [user_id] = remaining[..] {
            self.run_auto_move(guild_id, user_id).await;
            return;
        }
        remaining.sort_unstable();
        let conflicts = self.recovery_conflicts(&remaining).await;
        for group in recovery_groups(&remaining, &conflicts) {
            self.move_recovery_group(guild_id, &group).await;
        }
    }

    async fn recovery_conflicts(&self, members: &[u64]) -> HashSet<(u64, u64)> {
        let mut conflicts = HashSet::new();
        for &member in members {
            let blocked = match load_exclusions(&self.pool, member, &[], members).await {
                Ok(blocked) => blocked,
                Err(err) => {
                    tracing::warn!(%err, user_id = member, "Router: Ausschlüsse für Gruppen-Lane nicht lesbar");
                    members.iter().copied().collect()
                }
            };
            for other in blocked.into_iter().filter(|other| *other != member) {
                conflicts.insert((member, other));
                conflicts.insert((other, member));
            }
        }
        conflicts
    }

    async fn move_recovery_group(&self, guild_id: u64, group: &[u64]) {
        let Some((owner_id, lane_id)) = self.create_recovery_lane(guild_id, group).await else {
            return;
        };
        for user_id in group.iter().copied().filter(|id| *id != owner_id) {
            self.move_recovered_member(guild_id, user_id, lane_id).await;
        }
    }

    async fn create_recovery_lane(&self, guild_id: u64, group: &[u64]) -> Option<(u64, u64)> {
        for owner_id in group.iter().copied() {
            match self
                .engine
                .create_router_lane_for_group(
                    guild_id,
                    owner_id,
                    ROUTER_FALLBACK_MODE,
                    ROUTER_VC_ID,
                )
                .await
            {
                Ok(Some(lane_id)) => {
                    log_auto_move_decision(
                        guild_id,
                        owner_id,
                        Some(lane_id),
                        "moved",
                        "group_new_lane",
                    );
                    return Some((owner_id, lane_id));
                }
                Ok(None) => log_auto_move_decision(
                    guild_id,
                    owner_id,
                    None,
                    "skipped",
                    "state_changed_or_create_busy",
                ),
                Err(err) => {
                    log_auto_move_error(guild_id, owner_id, None, "group_create_lane_failed", &err)
                }
            }
        }
        None
    }

    async fn move_recovered_member(&self, guild_id: u64, user_id: u64, lane_id: u64) {
        if self.port.member_voice_channel(guild_id, user_id).await != Some(ROUTER_VC_ID) {
            log_auto_move_decision(guild_id, user_id, Some(lane_id), "skipped", "left_router");
            return;
        }
        match self.port.move_member(guild_id, user_id, lane_id).await {
            Ok(()) => {
                log_auto_move_decision(guild_id, user_id, Some(lane_id), "moved", "group_new_lane")
            }
            Err(err) => {
                log_auto_move_error(guild_id, user_id, Some(lane_id), "group_move_failed", &err)
            }
        }
    }

    async fn update_auto_move_timer(self: &Arc<Self>, event: &VoiceEvent) {
        let entered = match event {
            VoiceEvent::Join {
                guild_id,
                user_id,
                channel_id: ROUTER_VC_ID,
            } => Some((*guild_id, *user_id, None)),
            VoiceEvent::Move {
                guild_id,
                user_id,
                from_channel_id,
                to_channel_id: ROUTER_VC_ID,
            } => Some((
                *guild_id,
                *user_id,
                (*from_channel_id != ROUTER_VC_ID).then_some(*from_channel_id),
            )),
            _ => None,
        };
        if let Some((guild_id, user_id, origin)) = entered {
            self.auto_move_origins
                .lock()
                .await
                .insert((guild_id, user_id), origin);
            self.arm_auto_move(guild_id, user_id).await;
            return;
        }

        let left = match event {
            VoiceEvent::Leave {
                guild_id,
                user_id,
                channel_id: ROUTER_VC_ID,
            }
            | VoiceEvent::Move {
                guild_id,
                user_id,
                from_channel_id: ROUTER_VC_ID,
                ..
            } => Some((*guild_id, *user_id)),
            _ => None,
        };
        if let Some(key) = left {
            self.auto_move_entries.lock().await.remove(&key);
            self.auto_move_origins.lock().await.remove(&key);
        }
    }

    async fn run_auto_move(&self, guild_id: u64, user_id: u64) {
        let current_channel = self.port.member_voice_channel(guild_id, user_id).await;
        let router_members = if current_channel == Some(ROUTER_VC_ID) {
            self.port.channel_members(guild_id, ROUTER_VC_ID).await
        } else {
            Vec::new()
        };
        let origin_channel = self
            .auto_move_origins
            .lock()
            .await
            .remove(&(guild_id, user_id))
            .flatten();

        if let Some(reason) = auto_move_skip_reason(
            self.auto_move.enabled,
            user_id,
            current_channel,
            &router_members,
        ) {
            log_auto_move_decision(guild_id, user_id, None, "skipped", reason);
            return;
        }

        let breakout_active = origin_channel.is_some()
            || self
                .breakout_tracker
                .lock()
                .await
                .active_lane(user_id, Instant::now())
                .is_some();
        let target_mode = self
            .default_preset(user_id)
            .await
            .map(|preset| preset.mode)
            .unwrap_or_else(|| ROUTER_FALLBACK_MODE.to_string());

        let choice = if !self.auto_move.lobby_fill_enabled || breakout_active {
            LobbyFillChoice::CreateNew
        } else {
            self.select_lobby_fill_candidate(guild_id, user_id, &target_mode, origin_channel)
                .await
        };

        if let (Some(lane_id), Some(move_reason)) = (choice.lane_id(), choice.move_reason()) {
            if self.port.member_voice_channel(guild_id, user_id).await != Some(ROUTER_VC_ID)
                || self.port.channel_members(guild_id, ROUTER_VC_ID).await != [user_id]
            {
                log_auto_move_decision(
                    guild_id,
                    user_id,
                    None,
                    "skipped",
                    "state_changed_before_move",
                );
                return;
            }
            match self.port.move_member(guild_id, user_id, lane_id).await {
                Ok(()) => {
                    self.record_lobby_fill(guild_id, user_id, lane_id, &target_mode, move_reason)
                        .await;
                    log_auto_move_decision(
                        guild_id,
                        user_id,
                        Some(lane_id),
                        "moved",
                        "existing_lane",
                    );
                    return;
                }
                Err(err) => log_auto_move_error(
                    guild_id,
                    user_id,
                    Some(lane_id),
                    "move_failed_fallback_create",
                    &err,
                ),
            }
        }

        match self
            .engine
            .create_router_lane_if_alone(guild_id, user_id, &target_mode, ROUTER_VC_ID)
            .await
        {
            Ok(Some(lane_id)) => {
                log_auto_move_decision(guild_id, user_id, Some(lane_id), "moved", "new_lane")
            }
            Ok(None) => log_auto_move_decision(
                guild_id,
                user_id,
                None,
                "skipped",
                "state_changed_or_create_busy",
            ),
            Err(err) => log_auto_move_error(guild_id, user_id, None, "create_lane_failed", &err),
        }
    }

    async fn record_lobby_fill(
        &self,
        guild_id: u64,
        user_id: u64,
        lane_id: u64,
        mode: &str,
        move_reason: &str,
    ) {
        let now_mono = Instant::now();
        self.breakout_tracker
            .lock()
            .await
            .record(user_id, lane_id, now_mono);
        self.pending_feedback.lock().await.record(
            user_id,
            PendingAutoMoveFeedback {
                guild_id,
                lane_id,
                mode: mode.to_string(),
                move_reason: move_reason.to_string(),
                moved_at_utc: Utc::now(),
                moved_at_mono: now_mono,
            },
        );
    }

    /// Einmalige Router-Onboarding-DM beim Erst-Join ohne gespeicherten Standard.
    /// `lane_id` ist die eben gebaute Fallback-Lane (None, wenn das nicht klappte).
    /// Jede Entscheidung wird geloggt (Privacy / gesendet / schon gesendet / Marker-Fehler).
    async fn maybe_send_intro_dm(&self, user_id: u64, lane_id: Option<u64>) {
        let placement = match lane_id {
            Some(id) => IntroDmPlacement::Created(id),
            None => IntroDmPlacement::Failed,
        };
        self.maybe_send_intro_dm_with_placement(user_id, placement)
            .await;
    }

    async fn maybe_send_intro_dm_with_placement(&self, user_id: u64, placement: IntroDmPlacement) {
        let db_user_id = match u64_to_i64("core.user_privacy.user_id", user_id) {
            Ok(user_id) => user_id,
            Err(err) => {
                tracing::warn!(%err, user_id, "Router: User-ID nicht speicherbar — überspringe Intro-DM");
                return;
            }
        };
        let mut tx = match self.pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                tracing::warn!(%err, user_id, "Router: Privacy-Transaktion nicht startbar — überspringe Intro-DM");
                return;
            }
        };
        if let Err(err) = dl_community::privacy::lock_user_privacy(&mut tx, db_user_id).await {
            tracing::warn!(%err, user_id, "Router: Privacy-Lock nicht setzbar — überspringe Intro-DM");
            return;
        }
        let opted_out = match sqlx::query_scalar::<_, bool>(
            "SELECT opted_out FROM core.user_privacy WHERE user_id = $1",
        )
        .bind(db_user_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(opted_out) => opted_out.unwrap_or(false),
            Err(err) => {
                tracing::warn!(%err, user_id, "Router: Privacy-Status nicht lesbar — überspringe Intro-DM");
                return;
            }
        };
        if opted_out {
            tracing::debug!(user_id, "Router: Intro-DM übersprungen (Privacy-Opt-out)");
            return;
        }
        let already_sent = match sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM voice.router_intro_dm WHERE user_id = $1)",
        )
        .bind(db_user_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(sent) => sent,
            Err(err) => {
                tracing::warn!(%err, user_id, "Router: Intro-DM-Marker nicht lesbar — überspringe");
                return;
            }
        };
        match intro_dm_decision(already_sent) {
            IntroDmDecision::SkipAlreadySent => {
                tracing::debug!(user_id, "Router: Intro-DM übersprungen (schon gesendet)");
            }
            IntroDmDecision::Send => {
                let delivery = match tokio::time::timeout(
                    ROUTER_INTRO_DM_TIMEOUT,
                    self.port
                        .send_dm_components(user_id, router_intro_dm_body_for_placement(placement)),
                )
                .await
                {
                    Ok(Ok(delivery)) => Some(delivery),
                    Ok(Err(err)) => {
                        tracing::warn!(%err, user_id, "Router: Intro-DM-Transportfehler — Zustellung unsicher, Wiederholung wird gesperrt");
                        None
                    }
                    Err(_) => {
                        tracing::warn!(
                            user_id,
                            timeout_secs = ROUTER_INTRO_DM_TIMEOUT.as_secs(),
                            "Router: Intro-DM-Timeout — Zustellung unsicher, Wiederholung wird gesperrt"
                        );
                        None
                    }
                };
                // Bei bestätigtem Versand markiert die Zeile den Erfolg. Nach einem Timeout ist
                // sie der dauerhafte Unsicherheitsmarker und verhindert automatische Doppel-DMs.
                if let Err(err) = sqlx::query(
                    "INSERT INTO voice.router_intro_dm (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
                )
                .bind(db_user_id)
                .execute(&mut *tx)
                .await
                {
                    tracing::warn!(%err, user_id, "Router: Intro-DM-Marker nicht setzbar");
                    drop(tx);
                    let cleaned = match delivery {
                        Some(delivery) => self.discard_intro_dm(user_id, delivery).await,
                        None => false,
                    };
                    if !cleaned {
                        self.persist_intro_uncertain(user_id, db_user_id).await;
                    }
                    return;
                }
                if let Err(err) = tx.commit().await {
                    tracing::warn!(%err, user_id, "Router: Intro-DM-Marker nicht commitbar");
                    let marker_committed = self.reconcile_intro_marker(user_id, db_user_id).await;
                    if marker_committed == Some(true) {
                        tracing::warn!(user_id, "Router: Intro-DM-Marker trotz verlorener Commit-Bestaetigung verifiziert");
                        return;
                    }
                    if marker_committed.is_none() {
                        tracing::error!(user_id, "Router: Intro-DM-Commit nicht sicher verifizierbar; bestaetigte DM wird nicht destruktiv entfernt");
                        self.persist_intro_uncertain(user_id, db_user_id).await;
                        return;
                    }
                    let cleaned = match delivery {
                        Some(delivery) => self.discard_intro_dm(user_id, delivery).await,
                        None => false,
                    };
                    if !cleaned {
                        self.persist_intro_uncertain(user_id, db_user_id).await;
                    }
                    return;
                }
                if delivery.is_some() {
                    tracing::info!(
                        user_id,
                        "Router: Intro-DM gesendet (Erst-Join ohne Standard)"
                    );
                } else {
                    tracing::warn!(
                        user_id,
                        "Router: Intro-DM-Zustellung dauerhaft als unsicher markiert"
                    );
                }
            }
        }
    }

    async fn reconcile_intro_marker(&self, user_id: u64, db_user_id: i64) -> Option<bool> {
        let mut tx = match self.pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                tracing::error!(%err, user_id, "Router: Intro-DM-Commit-Reconcile nicht startbar");
                return None;
            }
        };
        if let Err(err) = dl_community::privacy::lock_user_privacy(&mut tx, db_user_id).await {
            tracing::error!(%err, user_id, "Router: Privacy-Lock fuer Intro-DM-Reconcile fehlgeschlagen");
            return None;
        }
        let marker = match sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM voice.router_intro_dm WHERE user_id = $1)",
        )
        .bind(db_user_id)
        .fetch_one(&mut *tx)
        .await
        {
            Ok(marker) => marker,
            Err(err) => {
                tracing::error!(%err, user_id, "Router: Intro-DM-Marker nach Commit-Fehler nicht lesbar");
                return None;
            }
        };
        if let Err(err) = tx.commit().await {
            tracing::error!(%err, user_id, "Router: Intro-DM-Reconcile nicht commitbar");
            return None;
        }
        Some(marker)
    }

    async fn discard_intro_dm(&self, user_id: u64, (channel_id, message_id): (u64, u64)) -> bool {
        match tokio::time::timeout(
            ROUTER_INTRO_DM_CLEANUP_TIMEOUT,
            self.port.delete_dm_message(channel_id, message_id),
        )
        .await
        {
            Ok(Ok(())) => true,
            Ok(Err(err)) => {
                tracing::error!(%err, user_id, channel_id, message_id, "Router: Intro-DM konnte nach Markerfehler nicht entfernt werden");
                false
            }
            Err(_) => {
                tracing::error!(
                    user_id,
                    channel_id,
                    message_id,
                    timeout_secs = ROUTER_INTRO_DM_CLEANUP_TIMEOUT.as_secs(),
                    "Router: Intro-DM-Cleanup hat Zeitlimit ueberschritten"
                );
                false
            }
        }
    }

    async fn persist_intro_uncertain(&self, user_id: u64, db_user_id: i64) {
        let mut tx = match self.pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                tracing::error!(%err, user_id, "Router: Unsichere Intro-DM konnte nicht dauerhaft gesperrt werden");
                return;
            }
        };
        if let Err(err) = dl_community::privacy::lock_user_privacy(&mut tx, db_user_id).await {
            tracing::error!(%err, user_id, "Router: Privacy-Lock fuer unsichere Intro-DM fehlgeschlagen");
            return;
        }
        let opted_out = match sqlx::query_scalar::<_, bool>(
            "SELECT opted_out FROM core.user_privacy WHERE user_id = $1",
        )
        .bind(db_user_id)
        .fetch_optional(&mut *tx)
        .await
        {
            Ok(value) => value.unwrap_or(false),
            Err(err) => {
                tracing::error!(%err, user_id, "Router: Privacy-Status fuer unsichere Intro-DM nicht lesbar");
                return;
            }
        };
        if opted_out {
            return;
        }
        if let Err(err) = sqlx::query(
            "INSERT INTO voice.router_intro_dm (user_id) VALUES ($1) ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(db_user_id)
        .execute(&mut *tx)
        .await
        {
            tracing::error!(%err, user_id, "Router: Unsicherheitsmarker nicht schreibbar");
            return;
        }
        if let Err(err) = tx.commit().await {
            tracing::error!(%err, user_id, "Router: Unsicherheitsmarker nicht commitbar");
            return;
        }
        tracing::warn!(
            user_id,
            "Router: Intro-DM nach Cleanupfehler dauerhaft als unsicher markiert"
        );
    }

    pub async fn spawn_lane_from_current_voice(
        self: &Arc<Self>,
        guild_id: u64,
        user_id: u64,
        mode: &str,
    ) -> RouterSpawnOutcome {
        self.spawn_lane_from_current_voice_with_role_ids(guild_id, user_id, mode, &[])
            .await
    }

    pub async fn spawn_lane_from_current_voice_with_role_ids(
        self: &Arc<Self>,
        guild_id: u64,
        user_id: u64,
        mode: &str,
        interaction_role_ids: &[u64],
    ) -> RouterSpawnOutcome {
        if router_mode(mode).is_none() {
            return RouterSpawnOutcome::UnknownMode;
        }
        if !self.flood_guard_allows(user_id).await {
            return RouterSpawnOutcome::FloodLimited;
        }
        let Some(current_channel_id) = self.port.member_voice_channel(guild_id, user_id).await
        else {
            return RouterSpawnOutcome::NotInVoice;
        };
        if self
            .user_owns_tempvoice_lane(guild_id, current_channel_id, user_id)
            .await
        {
            return RouterSpawnOutcome::AlreadyOwnLane {
                lane_id: current_channel_id,
            };
        }
        let _ = interaction_role_ids;
        match self
            .engine
            .create_router_lane(guild_id, user_id, mode, current_channel_id)
            .await
        {
            Some(lane_id) => {
                self.mark_spawn_created(user_id).await;
                RouterSpawnOutcome::Created { lane_id }
            }
            None => RouterSpawnOutcome::NotCreated,
        }
    }

    pub async fn cleanup_lfg_created_lane(
        self: &Arc<Self>,
        _guild_id: u64,
        lane_id: u64,
        reason: &str,
    ) -> Result<(), String> {
        self.engine.cleanup_lane(lane_id, reason).await;
        Ok(())
    }

    async fn flood_guard_allows(&self, user_id: u64) -> bool {
        let now = Instant::now();
        let window = Duration::from_secs(ROUTER_FLOOD_WINDOW_SECS);
        let mut history = self.spawn_history.lock().await;
        let entries = history.entry(user_id).or_default();
        entries.retain(|created_at| now.saturating_duration_since(*created_at) < window);
        entries.len() < ROUTER_FLOOD_MAX_CREATES
    }

    async fn mark_spawn_created(&self, user_id: u64) {
        let now = Instant::now();
        let window = Duration::from_secs(ROUTER_FLOOD_WINDOW_SECS);
        let mut history = self.spawn_history.lock().await;
        let entries = history.entry(user_id).or_default();
        entries.retain(|created_at| now.saturating_duration_since(*created_at) < window);
        entries.push(now);
    }

    pub async fn default_preset(&self, user_id: u64) -> Option<DefaultPresetRecord> {
        self.engine
            .store
            .get_default_preset(user_id)
            .await
            .ok()
            .flatten()
    }

    pub async fn ensure_default_mode_if_missing(&self, user_id: u64, mode: &str) -> bool {
        if self.default_preset(user_id).await.is_some() {
            return false;
        }
        let Some(mode) = router_mode(mode) else {
            return false;
        };
        let record = default_preset_for_mode(user_id, mode.id);
        match self.engine.store.save_default_preset(record).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(%err, user_id, mode = mode.id, "Router: Default-Preset konnte nicht gespeichert werden");
                false
            }
        }
    }

    async fn current_foreign_lane(&self, guild_id: u64, user_id: u64) -> Option<u64> {
        let lane_id = self.port.member_voice_channel(guild_id, user_id).await?;
        (self.engine.is_managed_lane(guild_id, lane_id).await
            && !self
                .user_owns_tempvoice_lane(guild_id, lane_id, user_id)
                .await)
            .then_some(lane_id)
    }

    async fn user_owns_tempvoice_lane(&self, guild_id: u64, channel_id: u64, user_id: u64) -> bool {
        if let Some(owner_id) = self.engine.lane_owner(channel_id).await {
            return owner_id == user_id;
        }
        match self.engine.store.all_lanes().await {
            Ok(lanes) => lanes.iter().any(|lane| {
                lane.guild_id == guild_id
                    && lane.channel_id == channel_id
                    && lane.owner_id == user_id
            }),
            Err(err) => {
                tracing::warn!(%err, channel_id, user_id, "Router: TempVoice-Lane konnte nicht geprüft werden");
                false
            }
        }
    }

    /// Wie `_smart_route`: Ranked-Gate → Co-Spieler-Lane → erste passende
    /// → neue Lane über die TempVoice-Engine.
    pub async fn smart_route(self: &Arc<Self>, guild_id: u64, user_id: u64, mode: &str) {
        if self.auto_move.lobby_fill_enabled {
            let category_id = mode_to_category(mode);
            let co_player_ids: std::collections::HashSet<u64> = match &self.analyzer {
                Some(analyzer) => analyzer
                    .top_co_players(user_id, 20)
                    .await
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect(),
                None => std::collections::HashSet::new(),
            };
            let lanes = self.port.category_lanes(guild_id, category_id).await;
            if let Some(lane_id) = pick_lane(&lanes, &co_player_ids) {
                if let Err(err) = self.port.move_member(guild_id, user_id, lane_id).await {
                    tracing::warn!(%err, user_id, lane_id, "Router: Move fehlgeschlagen");
                }
                return;
            }
        }
        self.engine
            .create_router_lane(guild_id, user_id, mode, ROUTER_VC_ID)
            .await;
    }
}

fn router_reply_with_default_hint(base: String, default_saved: bool) -> String {
    if default_saved {
        format!("{base}\n{ROUTER_REPLY_DEFAULT_SAVED}")
    } else {
        base
    }
}

/// Entscheidung über die Router-Erst-DM. Rein testbar; Seiteneffekte (DB,
/// Senden) liegen im Aufrufer (siehe [`LaneRouter::maybe_send_intro_dm`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntroDmDecision {
    Send,
    SkipAlreadySent,
}

pub fn intro_dm_decision(already_sent: bool) -> IntroDmDecision {
    if already_sent {
        IntroDmDecision::SkipAlreadySent
    } else {
        IntroDmDecision::Send
    }
}

/// Components-V2-Onboarding-DM für den Erst-Join ohne Standard. Bettet das
/// echte Voreinstellungen-Panel (`tv_prefs_*`) ein: ein Klick auf einen Modus
/// speichert ihn und stellt zugleich die Lane um, in der der User sitzt.
/// `router_dm_done` bleibt als Abschluss stehen, weil ein sichtbares Ende dem
/// Ganzen die Form gibt; gespeichert ist zu dem Zeitpunkt längst alles.
///
/// `lane_id` ist die beim Join automatisch gebaute Casual-Lane. Ohne sie (die
/// Erstellung ist fehlgeschlagen) erklärt die DM stattdessen den Weg über den
/// Fertig-Button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntroDmPlacement {
    Created(u64),
    JoinedExisting(u64),
    Failed,
}

pub fn router_intro_dm_body(lane_id: Option<u64>) -> Value {
    let placement = match lane_id {
        Some(id) => IntroDmPlacement::Created(id),
        None => IntroDmPlacement::Failed,
    };
    router_intro_dm_body_for_placement(placement)
}

pub fn router_intro_dm_body_for_placement(placement: IntroDmPlacement) -> Value {
    router_intro_dm_body_with(placement, crate::tempvoice::RANK_GATE_ENABLED)
}

fn router_intro_dm_body_with(placement: IntroDmPlacement, rank_gate_enabled: bool) -> Value {
    let (headline, situation) = match placement {
        IntroDmPlacement::Created(_) => (
            dm_headline(ROUTER_EMOJI_CASUAL, "Deine Lane steht"),
            "Schön, dass du da bist. Deinen Lieblingsmodus kenne ich noch nicht, also hab ich dir kurzerhand eine **Casual**-Lane gebaut. 🥰".to_string(),
        ),
        IntroDmPlacement::JoinedExisting(lane_id) => (
            dm_headline(ROUTER_EMOJI_CASUAL, "Du sitzt in einer offenen Lane"),
            format!(
                "Schön, dass du da bist. Deinen Lieblingsmodus kenne ich noch nicht, also hab ich dich direkt in eine offene **Casual**-Lane (<#{lane_id}>) gesetzt. Wenn du lieber eine eigene Lane möchtest, wechsle einfach von dort nochmal in den <#{ROUTER_VC_ID}>."
            ),
        ),
        IntroDmPlacement::Failed => (
            dm_headline(ROUTER_EMOJI_MODE, "Willkommen im Deadlock Router"),
            format!(
                "Schön, dass du da bist. Mit der Lane hat es gerade leider nicht geklappt. Sag mir unten, was du spielen willst, dann baue ich sie dir sofort, solange du im <#{ROUTER_VC_ID}> sitzt."
            ),
        ),
    };
    let closing = format!("Dein Preset kannst du jederzeit in <#{ROUTER_TEXT_CHANNEL_ID}> ändern.");
    let step_two = "### 2. Feinschliff, wenn du magst";
    let mut preset_buttons = vec![
        json!({ "type": 2, "style": 2, "label": "Name+Limit ändern", "custom_id": "tv_prefs_name_limit" }),
    ];
    if rank_gate_enabled {
        preset_buttons.push(
            json!({ "type": 2, "style": 2, "label": "Rang ändern", "custom_id": "tv_prefs_rank" }),
        );
    }
    preset_buttons.push(json!({ "type": 2, "style": 3, "label": "Fertig", "custom_id": "router_dm_done", "emoji": { "name": "dl_crown", "id": "1522518265421631538" } }));

    json!({
        "flags": ROUTER_COMPONENTS_V2_FLAG,
        "allowed_mentions": { "parse": [] },
        "attachments": dm_width_attachments(),
        "components": [{
            "type": 17,
            "accent_color": ROUTER_ACCENT_GOLD,
            "components": [
                dm_width_divider(),
                { "type": 10, "content": headline },
                { "type": 14, "divider": true, "spacing": 2 },
                { "type": 10, "content": situation },
                { "type": 14, "divider": true, "spacing": 2 },
                { "type": 10, "content": "### 1. Was spielst du am liebsten?" },
                { "type": 1, "components": [
                    { "type": 2, "style": 2, "label": "Casual", "custom_id": "tv_prefs_mode_casual", "emoji": { "name": "dl_casual", "id": "1522518264088100995" } },
                    { "type": 2, "style": 2, "label": "Ranked", "custom_id": "tv_prefs_mode_ranked", "emoji": { "name": "dl_ranked", "id": "1522518271306366996" } },
                    { "type": 2, "style": 2, "label": "Street Brawl", "custom_id": "tv_prefs_mode_street_brawl", "emoji": { "name": "dl_brawl", "id": "1522518262708174928" } }
                ]},
                { "type": 14, "divider": false, "spacing": 2 },
                { "type": 10, "content": step_two },
                { "type": 1, "components": preset_buttons },
                { "type": 14, "divider": true, "spacing": 2 },
                { "type": 10, "content": closing }
            ]
        }]
    })
}

/// In-place-Update der Router-DM (bleibt Components-V2, kein `content`-Feld).
fn router_dm_reply(text: impl Into<String>) -> BridgeReply {
    BridgeReply {
        components: Some(json!([{
            "type": 17,
            "accent_color": ROUTER_ACCENT_GOLD,
            "components": [{ "type": 10, "content": text.into() }],
        }])),
        update_message: true,
        message_flags: Some(ROUTER_COMPONENTS_V2_FLAG),
        allowed_mentions: Some(json!({ "parse": Vec::<String>::new() })),
        ..BridgeReply::default()
    }
}

/// Hinweis als NEUE DM-Nachricht, ohne das Panel zu ersetzen — die Buttons
/// (inkl. Fertig) bleiben stehen, damit der User es gleich nochmal versuchen kann.
fn router_dm_hint(text: impl Into<String>) -> BridgeReply {
    BridgeReply {
        content: Some(text.into()),
        allowed_mentions: Some(json!({ "parse": Vec::<String>::new() })),
        ..BridgeReply::default()
    }
}

fn router_dm_stay_reply(mode: &str, lane_id: u64) -> BridgeReply {
    let label = router_mode(mode)
        .map(|mode| mode.label)
        .unwrap_or(ROUTER_BUTTON_CASUAL);
    router_dm_reply(format!(
        "Passt, **{label}** ist jetzt dein Standard. Du bleibst in <#{lane_id}>. Wenn du lieber eine eigene Lane möchtest, wechsle einfach von dort in den <#{ROUTER_VC_ID}>."
    ))
}

fn router_dm_done_reply(outcome: &RouterSpawnOutcome, lobby_fill_enabled: bool) -> BridgeReply {
    match outcome {
        RouterSpawnOutcome::Created { lane_id } => router_dm_reply(format!(
            "Fertig, du bist in deiner Lane <#{lane_id}>. Viel Spaß."
        )),
        RouterSpawnOutcome::AlreadyOwnLane { lane_id } => {
            router_dm_reply(format!("Du bist schon in deiner Lane <#{lane_id}>."))
        }
        RouterSpawnOutcome::NotInVoice => {
            if lobby_fill_enabled {
                router_dm_hint(format!(
                    "Dein Standard ist gespeichert. Geh in den <#{ROUTER_VC_ID}>, dann bringe ich dich in eine passende Lane."
                ))
            } else {
                router_dm_hint(format!(
                    "Dein Standard ist gespeichert. Geh in den <#{ROUTER_VC_ID}>, dann erstelle ich dir direkt eine eigene Lane."
                ))
            }
        }
        RouterSpawnOutcome::FloodLimited => router_dm_hint(ROUTER_REPLY_FLOOD_GUARD),
        RouterSpawnOutcome::UnknownMode => router_dm_hint(ROUTER_REPLY_UNKNOWN_MODE),
        RouterSpawnOutcome::NotCreated => router_dm_hint(ROUTER_REPLY_NOT_CREATED),
    }
}

fn already_own_lane_text(lane_panel_enabled: bool) -> &'static str {
    if VoiceSurface::LaneChats.maintainer(lane_panel_enabled) == SurfaceMaintainer::BotLanePanels {
        ROUTER_REPLY_ALREADY_OWN_LANE_PANEL
    } else {
        ROUTER_REPLY_ALREADY_OWN_LANE
    }
}

/// Panel-Buttons: router_mode_{mode} + router_autojoin_toggle.
struct RouterPanelHandler {
    router: Arc<LaneRouter>,
    open_panel: bool,
}

#[async_trait::async_trait]
impl InteractionHandler for RouterPanelHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if interaction.custom_id == "voice:guide:detail" {
            return voice_guide_detail_reply_for(
                self.router.auto_move.lobby_fill_enabled,
                crate::tempvoice::RANK_GATE_ENABLED,
                describes_lane_panels(interaction.channel_id, self.open_panel),
            );
        }
        if interaction.custom_id == ROUTER_FEEDBACK_START_CUSTOM_ID {
            return handle_feedback_start_button(&self.router.pool, &interaction).await;
        }
        if interaction.custom_id == ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID {
            return handle_feedback_optout_button(&self.router.pool, &interaction).await;
        }
        if interaction.custom_id == ROUTER_FEEDBACK_MODAL_CUSTOM_ID {
            return handle_feedback_modal_submit(
                &self.router.pool,
                self.router.port.as_ref(),
                &interaction,
            )
            .await;
        }
        if interaction.custom_id == "router_dm_done" {
            // Fertig aus der Onboarding-DM: DM hat guild_id 0 → auf die Guild
            // auflösen und mit dem gespeicherten Standard eine Lane spawnen.
            let guild_id = if interaction.guild_id == 0 {
                ROUTER_GUILD_ID
            } else {
                interaction.guild_id
            };
            let Some(default) = self.router.default_preset(interaction.user_id).await else {
                return router_dm_hint("Wähl oben zuerst einen Modus, dann klappt Fertig.");
            };
            if let Some(lane_id) = self
                .router
                .current_foreign_lane(guild_id, interaction.user_id)
                .await
            {
                return router_dm_stay_reply(&default.mode, lane_id);
            }
            let outcome = self
                .router
                .spawn_lane_from_current_voice_with_role_ids(
                    guild_id,
                    interaction.user_id,
                    &default.mode,
                    &interaction.role_ids,
                )
                .await;
            // Der User sitzt nach dem Router-Join schon in seiner Fallback-Lane.
            // Fertig baut dann keine zweite, sondern stellt diese auf den
            // gewählten Modus um.
            if let RouterSpawnOutcome::AlreadyOwnLane { lane_id } = outcome {
                let switch_error = self
                    .router
                    .engine
                    .switch_lane_mode(guild_id, lane_id, interaction.user_id, &default.mode)
                    .await;
                if switch_error.is_none() {
                    let label = router_mode(&default.mode)
                        .map(|mode| mode.label)
                        .unwrap_or(ROUTER_BUTTON_CASUAL);
                    return router_dm_reply(format!(
                        "Passt: <#{lane_id}> läuft jetzt als **{label}**, und das bleibt dein Standard. Viel Spaß."
                    ));
                }
                tracing::warn!(
                    user_id = interaction.user_id,
                    lane_id,
                    mode = %default.mode,
                    "Router: Modus-Umstellung der Fallback-Lane fehlgeschlagen"
                );
            }
            return router_dm_done_reply(&outcome, self.router.auto_move.lobby_fill_enabled);
        }
        if let Some(mode) = interaction.custom_id.strip_prefix("router_spawn_") {
            let default_saved = self
                .router
                .ensure_default_mode_if_missing(interaction.user_id, mode)
                .await;
            return match self
                .router
                .spawn_lane_from_current_voice_with_role_ids(
                    interaction.guild_id,
                    interaction.user_id,
                    mode,
                    &interaction.role_ids,
                )
                .await
            {
                RouterSpawnOutcome::Created { lane_id } => {
                    BridgeReply::ephemeral_text(router_reply_with_default_hint(
                        format!("{ROUTER_REPLY_CREATED_PREFIX} <#{lane_id}>"),
                        default_saved,
                    ))
                }
                RouterSpawnOutcome::AlreadyOwnLane { lane_id } => {
                    BridgeReply::ephemeral_text(router_reply_with_default_hint(
                        format!("{} <#{lane_id}>", already_own_lane_text(self.open_panel)),
                        default_saved,
                    ))
                }
                RouterSpawnOutcome::FloodLimited => {
                    BridgeReply::ephemeral_text(ROUTER_REPLY_FLOOD_GUARD)
                }
                RouterSpawnOutcome::NotInVoice => {
                    BridgeReply::ephemeral_text(router_reply_with_default_hint(
                        format!("{ROUTER_REPLY_NOT_IN_VOICE} <#{ROUTER_VC_ID}>"),
                        default_saved,
                    ))
                }
                RouterSpawnOutcome::UnknownMode => {
                    BridgeReply::ephemeral_text(ROUTER_REPLY_UNKNOWN_MODE)
                }
                RouterSpawnOutcome::NotCreated => {
                    BridgeReply::ephemeral_text(ROUTER_REPLY_NOT_CREATED)
                }
            };
        }
        if interaction.custom_id == "router_autojoin_toggle" {
            let Some((mode, auto_join)) = self.router.user_pref(interaction.user_id).await else {
                return BridgeReply::ephemeral_text(ROUTER_SELECT_MODE_BEFORE_AUTOJOIN);
            };
            let new_auto = !auto_join;
            self.router
                .set_user_pref(interaction.user_id, &mode, new_auto)
                .await;
            return BridgeReply::ephemeral_text(if new_auto {
                "Auto-Join **an** — du wirst beim Betreten des Routers automatisch einsortiert."
            } else {
                "Auto-Join **aus** — wähle im Router künftig selbst per Knopf."
            });
        }
        let Some(mode) = interaction.custom_id.strip_prefix("router_mode_") else {
            return BridgeReply::ephemeral_text("Unbekannte Aktion.");
        };
        let mode = match router_mode(mode) {
            Some(mode) => mode.id.to_string(),
            None => return BridgeReply::ephemeral_text("Unbekannter Modus."),
        };
        let auto_join = self
            .router
            .user_pref(interaction.user_id)
            .await
            .map(|(_, auto)| auto)
            .unwrap_or(false);
        self.router
            .set_user_pref(interaction.user_id, &mode, auto_join)
            .await;
        // Steht der User gerade im Router-VC → sofort routen
        if self
            .router
            .port
            .member_voice_channel(interaction.guild_id, interaction.user_id)
            .await
            == Some(ROUTER_VC_ID)
        {
            self.router
                .smart_route(interaction.guild_id, interaction.user_id, &mode)
                .await;
            if self.router.auto_move.lobby_fill_enabled {
                return BridgeReply::ephemeral_text(format!(
                    "Modus **{mode}** gespeichert, ich sortiere dich ein."
                ));
            }
            return BridgeReply::ephemeral_text(format!(
                "Modus **{mode}** gespeichert, ich erstelle deine Lane."
            ));
        }
        BridgeReply::ephemeral_text(format!(
            "Modus **{mode}** gespeichert — gilt beim nächsten Router-Besuch."
        ))
    }
}

pub fn register(router_panel: &mut InteractionRouter, router: Arc<LaneRouter>, open_panel: bool) {
    let handler = Arc::new(RouterPanelHandler { router, open_panel });
    router_panel.on_prefix("router_spawn_", handler.clone());
    router_panel.on_prefix("router_mode_", handler.clone());
    router_panel.on_custom_id("router_autojoin_toggle", handler.clone());
    router_panel.on_custom_id("router_dm_done", handler.clone());
    router_panel.on_custom_id(ROUTER_FEEDBACK_START_CUSTOM_ID, handler.clone());
    router_panel.on_custom_id(ROUTER_FEEDBACK_OPTOUT_CUSTOM_ID, handler.clone());
    router_panel.on_custom_id(ROUTER_FEEDBACK_MODAL_CUSTOM_ID, handler.clone());
    router_panel.on_custom_id("voice:guide:detail", handler);
}

pub fn spawn(router: Arc<LaneRouter>, dispatcher: &Dispatcher) -> tokio::task::JoinHandle<()> {
    let mut events = dispatcher.subscribe_voice();
    tokio::spawn(async move {
        if let Err(err) = router.ensure_schema().await {
            tracing::warn!(%err, "Router: Schema-Anlage fehlgeschlagen");
        }
        loop {
            match events.recv().await {
                Ok(event) => router.handle_event(event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::await_holding_lock, clippy::type_complexity)]

    use super::*;
    use serde_json::Map;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex as StdMutex;

    #[test]
    #[ignore = "Hilfsausgabe: druckt die echte Onboarding-DM zum Gegenlesen"]
    fn dump_intro_dm() {
        println!(
            "{}",
            serde_json::to_string(&router_intro_dm_body(Some(1523272810825252944))).expect("json")
        );
    }

    #[test]
    fn dm_breite_haengt_am_bild_anker() {
        // Zeichen taugen nicht als Breitenanker, ein Bild schon: es steht als
        // erstes im Container und ist im Rumpf deklariert.
        let body = router_intro_dm_body(Some(4242));
        assert_eq!(body["attachments"][0]["filename"], json!(DM_WIDTH_IMAGE));
        let first = &body["components"][0]["components"][0];
        assert_eq!(first["type"], json!(12));
        assert_eq!(
            first["items"][0]["media"]["url"],
            json!(format!("attachment://{DM_WIDTH_IMAGE}"))
        );
        // Die Kopfzeile bleibt sauber, ohne Fuellzeichen.
        assert!(!serde_json::to_string(&body)
            .expect("json")
            .contains('\u{2800}'));
    }

    #[test]
    fn intro_dm_decision_sendet_nur_beim_ersten_mal() {
        assert_eq!(intro_dm_decision(false), IntroDmDecision::Send);
        assert_eq!(intro_dm_decision(true), IntroDmDecision::SkipAlreadySent);
    }

    #[test]
    fn intro_dm_body_ist_components_v2_mit_prefs_panel() {
        let body = router_intro_dm_body(Some(4242));
        assert_eq!(body["flags"], json!(32768));
        let text = serde_json::to_string(&body).expect("json");
        assert!(text.contains("tv_prefs_mode_casual"));
        assert!(text.contains("tv_prefs_mode_ranked"));
        assert!(text.contains("tv_prefs_mode_street_brawl"));
        assert!(text.contains("tv_prefs_name_limit"));
        assert!(
            text.contains("router_dm_done"),
            "Fertig bleibt der Abschluss"
        );
        assert!(text.contains("Deine Lane steht"));
        assert!(text.contains("Was spielst du am liebsten"));
        assert!(text.contains("Preset kannst du jederzeit in"));
        assert!(text.contains(&format!("<#{ROUTER_TEXT_CHANNEL_ID}>")));
    }

    #[test]
    fn intro_dm_bietet_den_rang_nur_mit_rang_gate_an() {
        for rank_gate_enabled in [false, true] {
            let body =
                router_intro_dm_body_with(IntroDmPlacement::Created(4242), rank_gate_enabled);
            let text = serde_json::to_string(&body).expect("json");
            assert_eq!(text.contains("tv_prefs_rank"), rank_gate_enabled);
            assert_eq!(text.contains("Rang ändern"), rank_gate_enabled);
            assert!(text.contains("tv_prefs_name_limit"));
            assert!(text.contains("router_dm_done"));
        }
    }

    #[test]
    fn intro_dm_body_ohne_lane_erklaert_den_fertig_weg() {
        let text = serde_json::to_string(&router_intro_dm_body(None)).expect("json");
        assert!(text.contains("Willkommen im Deadlock Router"));
        assert!(text.contains("nicht geklappt"));
        assert!(text.contains("tv_prefs_mode_casual"));
        assert!(text.contains("router_dm_done"));
    }

    #[test]
    fn router_dm_done_reply_updatet_die_dm_in_place() {
        let created = router_dm_done_reply(&RouterSpawnOutcome::Created { lane_id: 42 }, false);
        assert!(
            created.update_message,
            "Fertig muss die DM in-place updaten"
        );
        assert!(!created.ephemeral, "DM-Antwort darf nicht ephemeral sein");
        assert_eq!(created.message_flags, Some(ROUTER_COMPONENTS_V2_FLAG));
        let text = serde_json::to_string(&created.components).expect("json");
        assert!(text.contains("Fertig"));
        assert!(text.contains("42"));

        let not_in_voice_off = router_dm_done_reply(&RouterSpawnOutcome::NotInVoice, false);
        assert!(
            !not_in_voice_off.update_message,
            "Hinweis darf das Panel nicht ersetzen"
        );
        let text_off = not_in_voice_off.content.clone().expect("content");
        assert!(text_off.contains(&ROUTER_VC_ID.to_string()));
        assert!(text_off.contains("Standard ist gespeichert"));
        assert!(text_off.contains("eigene Lane"));
        assert!(!text_off.contains("passende Lane"));
        assert!(!text_off.contains('—'));

        let not_in_voice_on = router_dm_done_reply(&RouterSpawnOutcome::NotInVoice, true);
        assert!(!not_in_voice_on.update_message);
        let text_on = not_in_voice_on.content.clone().expect("content");
        assert!(text_on.contains(&ROUTER_VC_ID.to_string()));
        assert!(text_on.contains("passende Lane"));
        assert!(!text_on.contains('—'));
    }

    #[test]
    fn lane_wahl_ignoriert_den_router_vc_und_fixkanaele() {
        // Der Router-VC liegt selbst in der Chill-Kategorie und kam damit als
        // „passende Lane" zurück: der Bot verschob Leute in den Kanal, in dem
        // sie schon saßen, und der Auto-Move lief ins Leere.
        let lanes = vec![(ROUTER_VC_ID, vec![7]), (NON_LANE_CHANNEL_IDS[1], vec![8])];
        assert_eq!(pick_lane(&lanes, &Default::default()), None);

        let co: std::collections::HashSet<u64> = [7].into_iter().collect();
        assert_eq!(
            pick_lane(&lanes, &co),
            None,
            "auch ein Co-Spieler im Router-VC macht ihn nicht zur Lane"
        );

        let mit_echter_lane = vec![(ROUTER_VC_ID, vec![7]), (42, vec![8])];
        assert_eq!(pick_lane(&mit_echter_lane, &Default::default()), Some(42));
    }

    #[test]
    fn lane_wahl_wie_python() {
        let lanes = vec![
            (1501089974093873232u64, vec![1, 2]), // Staging → nie
            (10, vec![]),                         // leer → nie
            (11, vec![1, 2, 3, 4, 5, 6]),         // voll → nie
            (12, vec![7, 8]),
            (13, vec![9]),
        ];
        // ohne Co-Spieler: erste passende (12)
        assert_eq!(pick_lane(&lanes, &Default::default()), Some(12));
        // Co-Spieler 9 sitzt in 13 → 13 gewinnt
        let co: std::collections::HashSet<u64> = [9].into();
        assert_eq!(pick_lane(&lanes, &co), Some(13));
        // nichts passendes
        assert_eq!(pick_lane(&[(10, vec![])], &Default::default()), None);
    }

    #[test]
    fn voice_capacity_respektiert_individuelles_discord_limit() {
        assert!(has_voice_capacity(2, None));
        assert!(has_voice_capacity(2, Some(0)));
        assert!(has_voice_capacity(1, Some(2)));
        assert!(!has_voice_capacity(2, Some(2)));
    }

    #[test]
    fn auto_move_skip_reasons_cover_flag_left_and_company() {
        let router = Some(ROUTER_VC_ID);
        assert_eq!(
            auto_move_skip_reason(false, 7, router, &[7]),
            Some("disabled")
        );
        assert_eq!(
            auto_move_skip_reason(true, 7, None, &[]),
            Some("left_router")
        );
        assert_eq!(
            auto_move_skip_reason(true, 7, Some(99), &[7]),
            Some("left_router")
        );
        assert_eq!(
            auto_move_skip_reason(true, 7, router, &[7, 8]),
            Some("not_alone")
        );
        assert_eq!(
            auto_move_skip_reason(true, 7, router, &[8]),
            Some("not_alone")
        );
        assert_eq!(auto_move_skip_reason(true, 7, router, &[7]), None);
    }

    #[test]
    fn modus_zuordnung() {
        assert_eq!(mode_to_category("ranked"), ROUTER_CATEGORY_CHILL);
        assert_eq!(mode_to_category("street_brawl"), ROUTER_CATEGORY_CHILL);
        assert_eq!(mode_to_category("casual"), ROUTER_CATEGORY_CHILL);
        assert_eq!(mode_to_category("quatsch"), ROUTER_CATEGORY_CHILL);
        assert_eq!(mode_to_staging("ranked"), 1412804671432818890);
    }

    #[test]
    fn router_panel_body_ist_components_v2_mit_router_und_tv_buttons() {
        for rank_gate_enabled in [false, true] {
            let body = router_panel_body(rank_gate_enabled);
            assert_eq!(body.get("flags"), Some(&json!(ROUTER_COMPONENTS_V2_FLAG)));
            assert!(body
                .get("allowed_mentions")
                .and_then(|value| value["parse"].as_array())
                .expect("allowed mentions")
                .is_empty());
            assert!(body.get("embeds").is_none());
            let container = &body
                .get("components")
                .and_then(serde_json::Value::as_array)
                .expect("components")[0];
            assert_eq!(container["type"], 17);
            assert_eq!(container["accent_color"], ROUTER_ACCENT_GOLD);
            let container_components = container["components"]
                .as_array()
                .expect("container components");
            let media_urls: Vec<&str> = container_components
                .iter()
                .filter(|component| component["type"] == 12)
                .filter_map(|component| component["items"][0]["media"]["url"].as_str())
                .collect();
            assert_eq!(
                media_urls,
                vec![
                    "attachment://divider-lane-erstellen.png",
                    "attachment://divider-lane-verwalten.png",
                ]
            );
            let text_displays: Vec<&str> = container_components
                .iter()
                .filter(|component| component["type"] == 10)
                .filter_map(|component| component["content"].as_str())
                .collect();
            assert_eq!(
                text_displays,
                vec![
                    ROUTER_PANEL_INTRO,
                    if rank_gate_enabled {
                        ROUTER_PANEL_MODE_HINT_RANK_GATE
                    } else {
                        ROUTER_PANEL_MODE_HINT
                    },
                    ROUTER_PANEL_MANAGE_INTRO,
                    ROUTER_PANEL_LANE_CAPTION,
                    ROUTER_PANEL_MOD_CAPTION,
                ]
            );
            assert_eq!(
                container_components
                    .iter()
                    .filter(|component| component["type"] == 14)
                    .count(),
                1
            );
            assert_eq!(
                body.get("attachments").expect("attachments"),
                &json!([
                    {"id": 0, "filename": "divider-lane-erstellen.png"},
                    {"id": 1, "filename": "divider-lane-verwalten.png"},
                ])
            );
            let custom_ids: Vec<&str> = container_components
                .iter()
                .flat_map(|row| row["components"].as_array().into_iter().flatten())
                .filter_map(|component| component["custom_id"].as_str())
                .collect();
            assert!(!custom_ids.contains(&"tv_tag_filter"));
            let mut expected_ids = vec![
                "router_spawn_casual",
                "router_spawn_ranked",
                "router_spawn_street_brawl",
                "tv_owner_claim",
                "tv_rename_btn",
                "tv_limit_btn",
                "tv_mode_switch_btn",
            ];
            if rank_gate_enabled {
                expected_ids.push("tv_rank_gate");
            }
            expected_ids.extend(["tv_kick", "tv_ban", "tv_unban"]);
            assert_eq!(custom_ids, expected_ids);
            let mode_styles: Vec<u64> = container_components
                .iter()
                .flat_map(|row| row["components"].as_array().into_iter().flatten())
                .filter(|component| {
                    component["custom_id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("router_spawn_"))
                })
                .filter_map(|component| component["style"].as_u64())
                .collect();
            assert_eq!(mode_styles, vec![2, 2, 2]);
        }
    }

    #[test]
    fn voice_guide_detail_reply_ist_v2_mit_banner() {
        for (lobby_fill_enabled, rank_gate_enabled) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let reply = voice_guide_detail_reply_for(lobby_fill_enabled, rank_gate_enabled, false);
            let guide = voice_guide_detail_text_for(lobby_fill_enabled, rank_gate_enabled, false);
            for rank_promise in ["Rang-Gate", "Rang-Bereich", "Plätze und Rang"] {
                assert_eq!(guide.contains(rank_promise), rank_gate_enabled, "{guide}");
            }
            assert_eq!(reply.message_flags, Some(64 | ROUTER_COMPONENTS_V2_FLAG));
            assert_eq!(reply.attachments.len(), 1);
            assert_eq!(reply.attachments[0].filename, ROUTER_GUIDE_BANNER_FILENAME);
            let container = &reply
                .components
                .as_ref()
                .and_then(serde_json::Value::as_array)
                .expect("components")[0];
            let children = container["components"]
                .as_array()
                .expect("container children");
            assert_eq!(
                children[0]["items"][0]["media"]["url"],
                format!("attachment://{ROUTER_GUIDE_BANNER_FILENAME}")
            );
            assert!(children
                .iter()
                .filter_map(|component| component["content"].as_str())
                .any(|content| content.contains(ROUTER_PANEL_GUIDE_BUTTONS)));
            assert!(children
                .iter()
                .filter_map(|component| component["content"].as_str())
                .any(|content| content.contains(if lobby_fill_enabled {
                    "offenen Lane"
                } else {
                    "eigene Lane in deinem gespeicherten Modus"
                })));
            assert!(reply.fallback.is_some());
        }
    }

    #[derive(Default)]
    struct MockRouterInterfacePort {
        posts: StdMutex<
            Vec<(
                u64,
                Map<String, serde_json::Value>,
                Vec<RouterPanelAttachment>,
            )>,
        >,
        edits: StdMutex<
            Vec<(
                u64,
                u64,
                Map<String, serde_json::Value>,
                Vec<RouterPanelAttachment>,
            )>,
        >,
        deletes: StdMutex<Vec<(u64, u64, String)>>,
        fail_edits: StdMutex<bool>,
        fail_recent: StdMutex<bool>,
        recent: StdMutex<Vec<RouterPanelMessage>>,
    }

    #[async_trait::async_trait]
    impl RouterInterfacePort for MockRouterInterfacePort {
        async fn post_rich(
            &self,
            channel_id: u64,
            body: Map<String, serde_json::Value>,
            attachments: &[RouterPanelAttachment],
        ) -> Result<u64, String> {
            self.posts
                .lock()
                .expect("posts")
                .push((channel_id, body, attachments.to_vec()));
            Ok(9000 + self.posts.lock().expect("posts").len() as u64)
        }

        async fn edit_rich(
            &self,
            channel_id: u64,
            message_id: u64,
            body: Map<String, serde_json::Value>,
            attachments: &[RouterPanelAttachment],
        ) -> Result<(), String> {
            if *self.fail_edits.lock().expect("fail") {
                return Err("missing".to_string());
            }
            self.edits.lock().expect("edits").push((
                channel_id,
                message_id,
                body,
                attachments.to_vec(),
            ));
            Ok(())
        }

        async fn delete_message(
            &self,
            channel_id: u64,
            message_id: u64,
            reason: &str,
        ) -> Result<(), String> {
            self.deletes.lock().expect("deletes").push((
                channel_id,
                message_id,
                reason.to_string(),
            ));
            Ok(())
        }

        async fn recent_bot_messages(
            &self,
            _channel_id: u64,
            _limit: u8,
        ) -> Result<Vec<RouterPanelMessage>, String> {
            if *self.fail_recent.lock().expect("fail recent") {
                return Err("history failed".to_string());
            }
            Ok(self.recent.lock().expect("recent").clone())
        }
    }

    #[tokio::test]
    async fn open_panel_prefers_the_stored_message_over_an_older_candidate() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        dl_central_db::kv::set(
            db.pool(),
            ROUTER_PANEL_KV_NS,
            ROUTER_PANEL_MESSAGE_KEY,
            "12",
        )
        .await
        .expect("stored id");
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = [12_u64, 11]
            .map(|message_id| RouterPanelMessage {
                message_id,
                has_embeds: false,
                has_components: true,
                custom_ids: vec!["tv_guide".to_string()],
            })
            .to_vec();
        let interface = RouterInterface::with_open_panel(db.pool().clone(), port.clone(), true);

        let output = interface.apply_panel(true).await.expect("apply");

        assert_eq!(output.message_id, Some(12));
        assert_eq!(output.warnings.len(), 1);
        assert!(output.warnings[0].contains("11"));
        assert_eq!(port.edits.lock().expect("edits")[0].1, 12);
    }

    #[tokio::test]
    async fn open_panel_edits_the_stored_message_even_outside_the_history() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        dl_central_db::kv::set(
            db.pool(),
            ROUTER_PANEL_KV_NS,
            ROUTER_PANEL_MESSAGE_KEY,
            "12",
        )
        .await
        .expect("stored id");
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = vec![RouterPanelMessage {
            message_id: 11,
            has_embeds: false,
            has_components: true,
            custom_ids: vec!["router_spawn_casual".to_string()],
        }];
        let interface = RouterInterface::with_open_panel(db.pool().clone(), port.clone(), true);

        let output = interface.apply_panel(true).await.expect("apply");

        assert_eq!(output.message_id, Some(12));
        assert_eq!(port.edits.lock().expect("edits")[0].1, 12);
        assert!(port.posts.lock().expect("posts").is_empty());
        assert!(output.warnings[0].contains("11"));
    }

    #[tokio::test]
    async fn open_panel_never_adopts_an_announcement_with_only_a_guide_button() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = vec![RouterPanelMessage {
            message_id: 11,
            has_embeds: false,
            has_components: true,
            custom_ids: vec!["tv_guide".to_string()],
        }];
        let interface = RouterInterface::with_open_panel(db.pool().clone(), port.clone(), true);

        let output = interface.apply_panel(true).await.expect("apply");

        assert_eq!(output.action, "posted");
        assert!(port.edits.lock().expect("edits").is_empty());
        assert_eq!(port.posts.lock().expect("posts").len(), 1);
        assert!(output.warnings[0].contains("11"));
    }

    #[test]
    fn voice_guide_follows_the_panel_switch() {
        let live = voice_guide_detail_text_for(false, false, false);
        assert!(live.contains("Speichern") && live.contains("Laden"));
        assert!(live.contains("**Limit setzen**"));
        assert!(!live.contains("Textchat"));

        let open = voice_guide_detail_text_for(true, true, true);
        for gone in [
            "Speichern",
            "Laden",
            "Rang-Gate",
            "**Limit setzen**",
            "**Unban**",
        ] {
            assert!(!open.contains(gone), "{gone}");
        }
        for present in ["Textchat", "Mein Kanal", "Gesuch posten", "**Entbannen**"] {
            assert!(open.contains(present), "{present}");
        }
        for text in [
            voice_guide_detail_text_for(true, true, false),
            open,
            ROUTER_PANEL_MANAGE_INTRO.to_string(),
        ] {
            assert!(text.chars().count() < 4000, "{}", text.chars().count());
        }
    }

    #[tokio::test]
    async fn open_panel_edits_the_existing_message_and_only_reports_the_surplus() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = [12_u64, 11]
            .map(|message_id| RouterPanelMessage {
                message_id,
                has_embeds: false,
                has_components: true,
                custom_ids: vec!["router_spawn_casual".to_string()],
            })
            .to_vec();
        let interface = RouterInterface::with_open_panel(db.pool().clone(), port.clone(), true);

        let output = interface.apply_panel(true).await.expect("apply");

        assert_eq!(output.message_id, Some(11));
        assert_eq!(output.warnings.len(), 1);
        assert_eq!(port.edits.lock().expect("edits")[0].1, 11);
        assert!(port.posts.lock().expect("posts").is_empty());
        assert!(port.deletes.lock().expect("deletes").is_empty());
    }

    #[tokio::test]
    async fn switch_off_keeps_the_previous_central_panel_payload() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = Arc::new(MockRouterInterfacePort::default());
        let interface = RouterInterface::new(db.pool().clone(), port);

        let output = interface.apply_panel(false).await.expect("dry run");

        let expected = router_panel_body_for_attachments(
            &router_panel_attachments(),
            crate::tempvoice::RANK_GATE_ENABLED,
        );
        assert_eq!(output.payload, Value::Object(expected));
        assert!(!output.payload.to_string().contains("tv_panel_post"));
    }

    #[test]
    fn open_panel_is_grey_complete_and_within_limits() {
        let components = open_panel_components();
        dl_discord::components_v2::validate_limits(&components).expect("limits");
        let text = serde_json::to_string(&components).expect("json");
        for custom_id in [
            "router_spawn_casual",
            "router_spawn_ranked",
            "router_spawn_street_brawl",
            "tv_prefs_open",
            "voice:guide:detail",
            "tv_panel_post",
        ] {
            assert!(text.contains(custom_id), "{custom_id}");
        }
        assert_eq!(text.matches("\"style\":").count(), 6);
        assert_eq!(text.matches("\"style\":2").count(), 6);
    }

    struct NoopRouterPort;

    #[async_trait::async_trait]
    impl RouterPort for NoopRouterPort {
        async fn forward_feedback_to_owner(
            &self,
            _owner_id: u64,
            _text: String,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn category_lanes(&self, _guild_id: u64, _category_id: u64) -> Vec<(u64, Vec<u64>)> {
            Vec::new()
        }
        async fn channel_members(&self, _guild_id: u64, _channel_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn member_role_ids(&self, _guild_id: u64, _user_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn member_voice_channel(&self, _guild_id: u64, _user_id: u64) -> Option<u64> {
            None
        }
        async fn move_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _channel_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn send_dm(&self, _user_id: u64, _text: String) {}
        async fn send_dm_components(
            &self,
            _user_id: u64,
            _body: serde_json::Value,
        ) -> Result<(u64, u64), String> {
            Ok((700, 800))
        }
        async fn delete_dm_message(
            &self,
            _channel_id: u64,
            _message_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct StaticRouterPort {
        voice_channel: StdMutex<Option<u64>>,
        role_ids: StdMutex<Vec<u64>>,
        dm_components: StdMutex<Vec<serde_json::Value>>,
        dm_deletes: StdMutex<Vec<(u64, u64)>>,
        dm_started: StdMutex<Option<Arc<tokio::sync::Notify>>>,
        dm_release: StdMutex<Option<Arc<tokio::sync::Notify>>>,
        dm_record_before_release: StdMutex<bool>,
        dm_error: StdMutex<bool>,
        dm_delete_error: StdMutex<bool>,
        dm_delete_started: StdMutex<Option<Arc<tokio::sync::Notify>>>,
        dm_delete_release: StdMutex<Option<Arc<tokio::sync::Notify>>>,
    }

    #[async_trait::async_trait]
    impl RouterPort for StaticRouterPort {
        async fn forward_feedback_to_owner(
            &self,
            _owner_id: u64,
            _text: String,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn category_lanes(&self, _guild_id: u64, _category_id: u64) -> Vec<(u64, Vec<u64>)> {
            Vec::new()
        }

        async fn channel_members(&self, _guild_id: u64, _channel_id: u64) -> Vec<u64> {
            Vec::new()
        }

        async fn member_role_ids(&self, _guild_id: u64, _user_id: u64) -> Vec<u64> {
            self.role_ids.lock().expect("roles").clone()
        }

        async fn member_voice_channel(&self, _guild_id: u64, _user_id: u64) -> Option<u64> {
            *self.voice_channel.lock().expect("voice")
        }

        async fn move_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _channel_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }

        async fn send_dm(&self, _user_id: u64, _text: String) {}
        async fn send_dm_components(
            &self,
            _user_id: u64,
            body: serde_json::Value,
        ) -> Result<(u64, u64), String> {
            let started = self.dm_started.lock().expect("started").clone();
            let release = self.dm_release.lock().expect("release").clone();
            let record_before_release = *self
                .dm_record_before_release
                .lock()
                .expect("record before release");
            if let Some(started) = started {
                started.notify_one();
            }
            if record_before_release {
                self.dm_components.lock().expect("dm").push(body.clone());
            }
            if let Some(release) = release {
                release.notified().await;
            }
            if *self.dm_error.lock().expect("dm error") {
                return Err("dm failed".to_string());
            }
            if !record_before_release {
                self.dm_components.lock().expect("dm").push(body);
            }
            Ok((700, 800))
        }

        async fn delete_dm_message(&self, channel_id: u64, message_id: u64) -> Result<(), String> {
            self.dm_deletes
                .lock()
                .expect("dm deletes")
                .push((channel_id, message_id));
            let started = self
                .dm_delete_started
                .lock()
                .expect("delete started")
                .clone();
            let release = self
                .dm_delete_release
                .lock()
                .expect("delete release")
                .clone();
            if let Some(started) = started {
                started.notify_one();
            }
            if let Some(release) = release {
                release.notified().await;
            }
            if *self.dm_delete_error.lock().expect("dm delete error") {
                return Err("dm delete failed".to_string());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct NoopLanePort {
        voice: Option<Arc<LobbyFillMockPort>>,
    }

    #[async_trait::async_trait]
    impl crate::tempvoice::LanePort for NoopLanePort {
        async fn guild_voice_snapshot(
            &self,
            guild_id: u64,
        ) -> Option<dl_discord::voice_cache::GuildVoiceSnapshot> {
            let voice = self.voice.as_ref()?;
            Some(dl_discord::voice_cache::GuildVoiceSnapshot {
                guild_id,
                generation: 1,
                observed_at: Utc::now(),
                channels: HashMap::new(),
                members: voice.voice_channels.lock().expect("vc").clone(),
                observations: HashMap::new(),
            })
        }
        async fn create_voice_channel(
            &self,
            _guild_id: u64,
            _category_id: Option<u64>,
            _name: &str,
            _user_limit: i64,
        ) -> Result<u64, String> {
            match &self.voice {
                Some(voice) => Ok(voice.record_created_lane()),
                None => Ok(1),
            }
        }
        async fn create_restricted_voice_channel(
            &self,
            _guild_id: u64,
            _category_id: u64,
            _name: &str,
            _connect_user_ids: &[u64],
        ) -> Result<u64, String> {
            Ok(1)
        }
        async fn delete_channel(&self, _channel_id: u64, _reason: &str) -> Result<(), String> {
            Ok(())
        }
        async fn move_member(
            &self,
            guild_id: u64,
            user_id: u64,
            channel_id: u64,
            _reason: &str,
        ) -> Result<(), String> {
            match &self.voice {
                Some(voice) => voice.move_member(guild_id, user_id, channel_id).await,
                None => Ok(()),
            }
        }
        async fn rename_channel(
            &self,
            _channel_id: u64,
            _name: &str,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn set_member_connect(
            &self,
            _channel_id: u64,
            _user_id: u64,
            _connect: Option<bool>,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn apply_member_connect_batch(
            &self,
            _channel_id: u64,
            _denied_user_ids: &HashSet<u64>,
            _clear_user_ids: &HashSet<u64>,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn set_role_connect(
            &self,
            _channel_id: u64,
            _role_id: u64,
            _connect: Option<bool>,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn apply_role_connect_batch(
            &self,
            _guild_id: u64,
            _channel_id: u64,
            _allowed_role_ids: &HashSet<u64>,
            _clear_role_ids: &HashSet<u64>,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn apply_role_connect_overwrites(
            &self,
            _guild_id: u64,
            _channel_id: u64,
            _allowed_role_ids: &HashSet<u64>,
            _denied_role_ids: &HashSet<u64>,
            _clear_role_ids: &HashSet<u64>,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn set_user_limit(
            &self,
            _channel_id: u64,
            _limit: i64,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn disconnect_member(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn member_display_name(&self, _guild_id: u64, _user_id: u64) -> Option<String> {
            None
        }
        async fn add_role(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _role_id: u64,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn remove_role(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _role_id: u64,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn set_nick(
            &self,
            _guild_id: u64,
            _user_id: u64,
            _nick: Option<&str>,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn member_nick(&self, _guild_id: u64, _user_id: u64) -> Option<String> {
            None
        }
        async fn channel_user_limit(&self, _guild_id: u64, _channel_id: u64) -> Option<i64> {
            None
        }
        async fn guild_role_names(&self, _guild_id: u64) -> Vec<(u64, String)> {
            Vec::new()
        }
        async fn set_channel_category(
            &self,
            _channel_id: u64,
            _category_id: u64,
            _reason: &str,
        ) -> Result<(), String> {
            Ok(())
        }
        async fn member_voice_channel(&self, guild_id: u64, user_id: u64) -> Option<u64> {
            match &self.voice {
                Some(voice) => voice.member_voice_channel(guild_id, user_id).await,
                None => None,
            }
        }
        async fn member_role_names(&self, _guild_id: u64, _user_id: u64) -> Vec<String> {
            Vec::new()
        }
        async fn member_role_ids(&self, _guild_id: u64, _user_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn channel_members(&self, guild_id: u64, channel_id: u64) -> Vec<u64> {
            match &self.voice {
                Some(voice) => voice.channel_members(guild_id, channel_id).await,
                None => Vec::new(),
            }
        }
        async fn channel_name(&self, _guild_id: u64, _channel_id: u64) -> Option<String> {
            None
        }
        async fn channel_category(&self, _guild_id: u64, _channel_id: u64) -> Option<u64> {
            None
        }
        async fn category_voice_channel_names(
            &self,
            _guild_id: u64,
            _category_id: u64,
        ) -> Vec<String> {
            Vec::new()
        }
        async fn category_voice_channels(
            &self,
            _guild_id: u64,
            _category_id: u64,
        ) -> Vec<(u64, String)> {
            Vec::new()
        }
        async fn channel_created_at(&self, _channel_id: u64) -> Option<i64> {
            None
        }
    }

    fn test_engine(pool: sqlx::PgPool) -> Arc<TempVoiceEngine> {
        test_engine_with_port(pool, NoopLanePort::default())
    }

    fn test_engine_with_port(pool: sqlx::PgPool, port: NoopLanePort) -> Arc<TempVoiceEngine> {
        TempVoiceEngine::new(
            crate::tempvoice::TempVoiceConfig {
                empty_lane_grace_seconds: 300,
                guild_id_hint: 1,
                staging_channels: HashSet::new(),
                fixed_lane_ids: HashSet::new(),
                tempvoice_categories: HashSet::new(),
                minrank_categories: HashSet::new(),
                ranked_category_id: 0,
                staging_rules: HashMap::new(),
            },
            crate::tempvoice::TempVoiceStore::new(pool),
            Arc::new(port),
        )
    }

    async fn wait_for_db_lock(pool: &PgPool, query_fragment: &str, wait_event: Option<&str>) {
        let query_pattern = format!("%{query_fragment}%");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let waiting = sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(
                        SELECT 1
                          FROM pg_stat_activity
                         WHERE datname = current_database()
                           AND pid <> pg_backend_pid()
                           AND state = 'active'
                           AND wait_event_type = 'Lock'
                           AND query LIKE $1
                           AND ($2::TEXT IS NULL OR wait_event = $2)
                    )",
                )
                .bind(&query_pattern)
                .bind(wait_event)
                .fetch_one(pool)
                .await
                .expect("pg_stat_activity");
                if waiting {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("DB-Lock-Wait fuer {query_fragment} nicht sichtbar"));
    }

    #[tokio::test]
    async fn router_interface_panel_wird_idempotent_ueber_kv_gepflegt() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(MockRouterInterfacePort::default());
        let interface = RouterInterface::new(pool.clone(), port.clone());

        interface.ensure_panel().await;
        {
            let posts = port.posts.lock().expect("posts");
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0].2, router_panel_attachments());
        }
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_PANEL_MESSAGE_KEY)
                .await
                .expect("kv")
                .as_deref(),
            Some("9001")
        );
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_PAYLOAD_FORMAT_KEY)
                .await
                .expect("kv")
                .as_deref(),
            Some(ROUTER_PAYLOAD_FORMAT)
        );

        interface.ensure_panel().await;
        assert_eq!(port.posts.lock().expect("posts").len(), 1);
        {
            let edits = port.edits.lock().expect("edits");
            assert_eq!(edits.len(), 1);
            assert_eq!(edits[0].3, router_panel_attachments());
        }

        *port.fail_edits.lock().expect("fail") = true;
        interface.ensure_panel().await;
        assert_eq!(port.posts.lock().expect("posts").len(), 2);
    }

    #[tokio::test]
    async fn router_interface_adoptiert_v2_panel_aus_history_bei_leerer_kv() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = vec![
            RouterPanelMessage {
                message_id: 7002,
                has_embeds: false,
                has_components: true,
                custom_ids: vec!["router_spawn_casual".to_string()],
            },
            RouterPanelMessage {
                message_id: 7004,
                has_embeds: false,
                has_components: true,
                custom_ids: vec!["router_spawn_ranked".to_string()],
            },
        ];
        let interface = RouterInterface::new(pool.clone(), port.clone());

        interface.ensure_panel().await;

        assert_eq!(port.posts.lock().expect("posts").len(), 0);
        let edits = port.edits.lock().expect("edits");
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].1, 7004);
        assert_eq!(edits[0].3, router_panel_attachments());
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_PANEL_MESSAGE_KEY)
                .await
                .expect("kv")
                .as_deref(),
            Some("7004")
        );
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_PAYLOAD_FORMAT_KEY)
                .await
                .expect("kv")
                .as_deref(),
            Some(ROUTER_PAYLOAD_FORMAT)
        );
    }

    #[tokio::test]
    async fn router_interface_adoptiert_nur_panel_mit_router_spawn_custom_id() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.recent.lock().expect("recent") = vec![
            RouterPanelMessage {
                message_id: 7002,
                has_embeds: false,
                has_components: true,
                custom_ids: vec!["tv_owner_claim".to_string()],
            },
            RouterPanelMessage {
                message_id: 7003,
                has_embeds: true,
                has_components: true,
                custom_ids: vec!["router_mode_casual".to_string()],
            },
        ];
        let interface = RouterInterface::new(pool.clone(), port.clone());

        interface.ensure_panel().await;

        assert_eq!(port.edits.lock().expect("edits").len(), 0);
        {
            let posts = port.posts.lock().expect("posts");
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0].2, router_panel_attachments());
        }
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_PANEL_MESSAGE_KEY)
                .await
                .expect("kv")
                .as_deref(),
            Some("9001")
        );
    }

    #[tokio::test]
    async fn router_interface_cleanup_loescht_legacy_panels_und_kv_nach_apply() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        dl_central_db::kv::set(
            &pool,
            ROUTER_PANEL_KV_NS,
            ROUTER_LEGACY_GUIDE_MESSAGE_KEY,
            "7101",
        )
        .await
        .expect("guide kv");
        dl_central_db::kv::set(
            &pool,
            ROUTER_PANEL_KV_NS,
            ROUTER_LEGACY_INTERFACE_MESSAGE_KEY,
            "7102",
        )
        .await
        .expect("interface kv");
        let port = Arc::new(MockRouterInterfacePort::default());
        let interface = RouterInterface::new(pool.clone(), port.clone());

        let output = interface.apply_panel(true).await.expect("apply");

        assert_eq!(output.action, "posted");
        assert!(output.warnings.is_empty());
        assert_eq!(
            port.deletes.lock().expect("deletes").clone(),
            vec![
                (
                    ROUTER_TEXT_CHANNEL_ID,
                    7101,
                    "Router: Legacy-Panel nach Components-V2-Cutover bereinigen".to_string(),
                ),
                (
                    ROUTER_TEXT_CHANNEL_ID,
                    7102,
                    "Router: Legacy-Panel nach Components-V2-Cutover bereinigen".to_string(),
                ),
            ]
        );
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_LEGACY_GUIDE_MESSAGE_KEY)
                .await
                .expect("guide kv"),
            None
        );
        assert_eq!(
            dl_central_db::kv::get(
                &pool,
                ROUTER_PANEL_KV_NS,
                ROUTER_LEGACY_INTERFACE_MESSAGE_KEY,
            )
            .await
            .expect("interface kv"),
            None
        );
    }

    #[tokio::test]
    async fn router_interface_dry_run_kuendigt_legacy_cleanup_an_ohne_zu_loeschen() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        dl_central_db::kv::set(
            &pool,
            ROUTER_PANEL_KV_NS,
            ROUTER_LEGACY_GUIDE_MESSAGE_KEY,
            "7201",
        )
        .await
        .expect("guide kv");
        dl_central_db::kv::set(
            &pool,
            ROUTER_PANEL_KV_NS,
            ROUTER_LEGACY_INTERFACE_MESSAGE_KEY,
            "7202",
        )
        .await
        .expect("interface kv");
        let port = Arc::new(MockRouterInterfacePort::default());
        let interface = RouterInterface::new(pool.clone(), port.clone());

        let output = interface.apply_panel(false).await.expect("dry run");

        assert!(output.dry_run);
        assert_eq!(port.posts.lock().expect("posts").len(), 0);
        assert_eq!(port.edits.lock().expect("edits").len(), 0);
        assert_eq!(port.deletes.lock().expect("deletes").len(), 0);
        assert!(output
            .warnings
            .iter()
            .any(|warning| warning.contains("Legacy-Message 7201")));
        assert!(output
            .warnings
            .iter()
            .any(|warning| warning.contains("Legacy-Message 7202")));
        assert_eq!(
            dl_central_db::kv::get(&pool, ROUTER_PANEL_KV_NS, ROUTER_LEGACY_GUIDE_MESSAGE_KEY)
                .await
                .expect("guide kv")
                .as_deref(),
            Some("7201")
        );
        assert_eq!(
            dl_central_db::kv::get(
                &pool,
                ROUTER_PANEL_KV_NS,
                ROUTER_LEGACY_INTERFACE_MESSAGE_KEY,
            )
            .await
            .expect("interface kv")
            .as_deref(),
            Some("7202")
        );
    }

    #[tokio::test]
    async fn router_interface_postet_nicht_blind_wenn_history_scan_fehlgeschlagen_ist() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let port = Arc::new(MockRouterInterfacePort::default());
        *port.fail_recent.lock().expect("fail recent") = true;
        let interface = RouterInterface::new(db.pool().clone(), port.clone());

        interface.ensure_panel().await;

        assert_eq!(port.posts.lock().expect("posts").len(), 0);
        assert_eq!(port.edits.lock().expect("edits").len(), 0);
    }

    #[test]
    fn release_root_ist_verzeichnis_des_laufenden_binarys() {
        let root = release_root_of(std::path::Path::new(
            "/opt/deadlock/bots/releases/abc/dl-bot",
        ));
        assert_eq!(root, PathBuf::from("/opt/deadlock/bots/releases/abc"));
        assert_eq!(release_root_of(std::path::Path::new("/")), PathBuf::new());
    }

    #[test]
    fn router_panel_attachment_validation_meldet_fehlende_banner_datei() {
        let err = validate_router_panel_attachments(&[RouterPanelAttachment {
            id: 0,
            filename: "fehlt.png".to_string(),
            relative_path: format!("{ROUTER_BANNER_DIR}/fehlt.png"),
        }])
        .expect_err("missing banner");

        assert!(err.contains("Router-Banner"));
        assert!(err.contains("fehlt.png"));
        assert!(err.contains("nicht gepostet/editiert"));
    }

    #[tokio::test]
    async fn router_user_pref_roundtrip() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let router = LaneRouter::new(
            pool.clone(),
            Arc::new(NoopRouterPort),
            test_engine(pool),
            None,
        );

        assert_eq!(router.user_pref(42).await, None);
        router.set_user_pref(42, "ranked", true).await;
        assert_eq!(
            router.user_pref(42).await,
            Some(("ranked".to_string(), true))
        );
        router.set_user_pref(42, "casual", false).await;
        assert_eq!(
            router.user_pref(42).await,
            Some(("casual".to_string(), false))
        );
    }

    #[tokio::test]
    async fn router_spawn_blockt_wenn_user_bereits_owner_der_aktuellen_lane_ist() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(StaticRouterPort::default());
        *port.voice_channel.lock().expect("voice") = Some(777);
        let engine = test_engine(pool.clone());
        engine
            .store
            .upsert_lane(crate::tempvoice::store::LaneRecord {
                channel_id: 777,
                guild_id: 1,
                owner_id: 42,
                initial_owner_id: Some(42),
                base_name: "Chill Lane".to_string(),
                category_id: mode_to_category("casual"),
                source_staging_id: Some(ROUTER_VC_ID),
            })
            .await
            .expect("lane");
        let router = LaneRouter::new(pool, port, engine.clone(), None);

        let outcome = router.spawn_lane_from_current_voice(1, 42, "casual").await;

        assert_eq!(outcome, RouterSpawnOutcome::AlreadyOwnLane { lane_id: 777 });
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
    }

    #[tokio::test]
    async fn router_spawn_bremst_erst_ab_fuenfter_erstellung_in_60s() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(StaticRouterPort::default());
        *port.voice_channel.lock().expect("voice") = Some(555);
        let engine = test_engine(pool.clone());
        let router = LaneRouter::new(pool, port, engine.clone(), None);

        for _ in 0..ROUTER_FLOOD_MAX_CREATES {
            assert_eq!(
                router.spawn_lane_from_current_voice(1, 42, "casual").await,
                RouterSpawnOutcome::Created { lane_id: 1 }
            );
        }
        let blocked = router.spawn_lane_from_current_voice(1, 42, "casual").await;

        assert_eq!(blocked, RouterSpawnOutcome::FloodLimited);
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
    }

    #[tokio::test]
    async fn router_spawn_handler_user_ohne_voice_liefert_ephemeren_link() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let router = LaneRouter::new(
            pool.clone(),
            Arc::new(StaticRouterPort::default()),
            test_engine(pool),
            None,
        );
        let handler = RouterPanelHandler {
            router,
            open_panel: false,
        };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "router_spawn_casual".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.ephemeral);
        let content = reply.content.expect("content");
        assert!(content.contains(ROUTER_REPLY_NOT_IN_VOICE));
        assert!(content.contains(&format!("<#{ROUTER_VC_ID}>")));
        assert!(content.contains(ROUTER_REPLY_DEFAULT_SAVED));
        assert_eq!(
            handler
                .router
                .default_preset(42)
                .await
                .expect("default")
                .mode,
            "casual"
        );
    }

    #[tokio::test]
    async fn router_spawn_handler_happy_path_erstellt_lane_ueber_tempvoice() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(StaticRouterPort::default());
        *port.voice_channel.lock().expect("voice") = Some(555);
        let engine = test_engine(pool.clone());
        let router = LaneRouter::new(pool, port, engine.clone(), None);
        let handler = RouterPanelHandler {
            router,
            open_panel: false,
        };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "router_spawn_casual".to_string(),
                guild_id: 1,
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.ephemeral);
        let content = reply.content.expect("content");
        assert!(content.contains(&format!("{ROUTER_REPLY_CREATED_PREFIX} <#1>")));
        assert!(content.contains(ROUTER_REPLY_DEFAULT_SAVED));
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].channel_id, 1);
        assert_eq!(lanes[0].owner_id, 42);
        assert_eq!(
            engine
                .store
                .get_default_preset(42)
                .await
                .expect("default query")
                .expect("default")
                .mode,
            "casual"
        );
    }

    #[tokio::test]
    async fn router_spawn_handler_ranked_nutzt_interaction_roles_bei_leerem_cache() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(StaticRouterPort::default());
        *port.voice_channel.lock().expect("voice") = Some(555);
        let engine = test_engine(pool.clone());
        let router = LaneRouter::new(pool, port, engine.clone(), None);
        let handler = RouterPanelHandler {
            router,
            open_panel: false,
        };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "router_spawn_ranked".to_string(),
                guild_id: 1,
                user_id: 42,
                role_ids: vec![VERIFIED_RANK_ROLE_IDS[0]],
                ..BridgeInteraction::default()
            })
            .await;

        assert!(reply.ephemeral);
        let content = reply.content.expect("content");
        assert!(content.contains(&format!("{ROUTER_REPLY_CREATED_PREFIX} <#1>")));
        assert!(content.contains(ROUTER_REPLY_DEFAULT_SAVED));
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].category_id, mode_to_category("ranked"));
    }

    #[tokio::test]
    async fn router_join_ohne_default_baut_casual_lane_und_dm_genau_einmal() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        for _ in 0..2 {
            router
                .handle_event(VoiceEvent::Join {
                    guild_id: 1,
                    user_id: 42,
                    channel_id: ROUTER_VC_ID,
                })
                .await;
        }

        // Niemand bleibt im Router hängen: der Join baut sofort eine Casual-Lane.
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert!(!lanes.is_empty(), "Fallback-Lane muss entstehen");
        assert_eq!(lanes[0].category_id, mode_to_category(ROUTER_FALLBACK_MODE));
        // Die Erklär-DM kommt trotzdem nur einmal.
        assert_eq!(port.dm_components.lock().expect("dm").len(), 1);
        assert!(engine.store.router_intro_dm_sent(42).await.expect("marker"));
        // Der Standard bleibt leer, den setzt der User selbst in der DM.
        assert!(router.default_preset(42).await.is_none());
    }

    #[tokio::test]
    async fn router_intro_dm_transportfehler_setzt_unsicheren_marker() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        *port.dm_error.lock().expect("dm error") = true;
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert!(port.dm_components.lock().expect("dm").is_empty());
        assert!(engine.store.router_intro_dm_sent(42).await.expect("marker"));
    }

    #[tokio::test]
    async fn router_intro_dm_markerfehler_gibt_privacy_lock_vor_cleanup_frei() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        sqlx::raw_sql(
            r#"
            CREATE FUNCTION fail_router_intro_insert() RETURNS trigger
            LANGUAGE plpgsql AS $$
            BEGIN
                RAISE EXCEPTION 'forced router intro insert failure';
            END;
            $$;
            CREATE TRIGGER fail_router_intro_insert_trigger
            BEFORE INSERT ON voice.router_intro_dm
            FOR EACH ROW EXECUTE FUNCTION fail_router_intro_insert();
            "#,
        )
        .execute(&pool)
        .await
        .expect("immediate marker failure trigger");
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        let delete_started = Arc::new(tokio::sync::Notify::new());
        let delete_release = Arc::new(tokio::sync::Notify::new());
        *port.dm_delete_started.lock().expect("delete started") = Some(delete_started.clone());
        *port.dm_delete_release.lock().expect("delete release") = Some(delete_release.clone());
        let router = LaneRouter::new(pool.clone(), port, engine, None);
        let blocker_one = pool.acquire().await.expect("pool blocker one");
        let blocker_two = pool.acquire().await.expect("pool blocker two");
        let blocker_three = pool.acquire().await.expect("pool blocker three");

        let router_task = tokio::spawn(async move {
            router
                .handle_event(VoiceEvent::Join {
                    guild_id: 1,
                    user_id: 42,
                    channel_id: ROUTER_VC_ID,
                })
                .await;
        });
        tokio::time::timeout(Duration::from_secs(5), delete_started.notified())
            .await
            .expect("DM-Cleanup wurde nicht gestartet");

        let connection_released =
            tokio::time::timeout(Duration::from_millis(500), pool.acquire()).await;
        assert!(
            connection_released.is_ok(),
            "Discord-Cleanup darf die Pool-Verbindung nicht halten"
        );
        drop(connection_released);
        drop((blocker_one, blocker_two, blocker_three));
        delete_release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), router_task)
            .await
            .expect("router task deadline")
            .expect("router task");
    }

    #[tokio::test]
    async fn router_intro_dm_cleanup_ist_zeitlich_begrenzt() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        sqlx::raw_sql(
            r#"
            CREATE FUNCTION fail_router_intro_insert() RETURNS trigger
            LANGUAGE plpgsql AS $$
            BEGIN
                RAISE EXCEPTION 'forced router intro insert failure';
            END;
            $$;
            CREATE TRIGGER fail_router_intro_insert_trigger
            BEFORE INSERT ON voice.router_intro_dm
            FOR EACH ROW EXECUTE FUNCTION fail_router_intro_insert();
            "#,
        )
        .execute(&pool)
        .await
        .expect("immediate marker failure trigger");
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        *port.dm_delete_release.lock().expect("delete release") =
            Some(Arc::new(tokio::sync::Notify::new()));
        let router = LaneRouter::new(pool, port, engine, None);

        let completed = tokio::time::timeout(
            ROUTER_INTRO_DM_TIMEOUT + Duration::from_secs(2),
            router.handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            }),
        )
        .await;

        assert!(
            completed.is_ok(),
            "Discord-Cleanup darf nicht dauerhaft haengen"
        );
    }

    #[tokio::test]
    async fn router_intro_dm_timeout_setzt_unsicheren_marker_und_verhindert_duplikat() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        *port.dm_release.lock().expect("release") = Some(Arc::new(tokio::sync::Notify::new()));
        *port
            .dm_record_before_release
            .lock()
            .expect("record before release") = true;
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        let completed = tokio::time::timeout(
            ROUTER_INTRO_DM_TIMEOUT + Duration::from_secs(5),
            router.handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            }),
        )
        .await;

        assert!(completed.is_ok(), "Router muss die blockierte DM begrenzen");
        assert!(engine.store.router_intro_dm_sent(42).await.expect("marker"));
        *port.dm_release.lock().expect("release") = None;
        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;
        assert_eq!(port.dm_components.lock().expect("dm").len(), 1);
    }

    #[tokio::test]
    async fn router_intro_dm_commitfehler_entfernt_bestaetigte_dm() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        sqlx::raw_sql(
            r#"
            CREATE FUNCTION fail_router_intro_commit() RETURNS trigger
            LANGUAGE plpgsql AS $$
            BEGIN
                RAISE EXCEPTION 'forced router intro commit failure';
            END;
            $$;
            CREATE CONSTRAINT TRIGGER fail_router_intro_commit_trigger
            AFTER INSERT ON voice.router_intro_dm
            DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW EXECUTE FUNCTION fail_router_intro_commit();
            "#,
        )
        .execute(&pool)
        .await
        .expect("deferred failure trigger");
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert!(!engine.store.router_intro_dm_sent(42).await.expect("marker"));
        assert_eq!(
            *port.dm_deletes.lock().expect("dm deletes"),
            vec![(700, 800)]
        );
    }

    #[tokio::test]
    async fn router_intro_dm_cleanupfehler_setzt_dauerhaften_unsicherheitsmarker() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        sqlx::raw_sql(
            r#"
            CREATE SEQUENCE fail_router_intro_commit_once_seq;
            CREATE FUNCTION fail_router_intro_commit_once() RETURNS trigger
            LANGUAGE plpgsql AS $$
            BEGIN
                IF nextval('fail_router_intro_commit_once_seq') = 1 THEN
                    RAISE EXCEPTION 'forced one-shot router intro commit failure';
                END IF;
                RETURN NEW;
            END;
            $$;
            CREATE CONSTRAINT TRIGGER fail_router_intro_commit_once_trigger
            AFTER INSERT ON voice.router_intro_dm
            DEFERRABLE INITIALLY DEFERRED
            FOR EACH ROW EXECUTE FUNCTION fail_router_intro_commit_once();
            "#,
        )
        .execute(&pool)
        .await
        .expect("one-shot deferred failure trigger");
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        *port.dm_delete_error.lock().expect("dm delete error") = true;
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;
        assert!(engine.store.router_intro_dm_sent(42).await.expect("marker"));

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;
        assert_eq!(port.dm_components.lock().expect("dm").len(), 1);
    }

    #[tokio::test]
    async fn router_intro_dm_bleibt_nach_privacy_erase_geloescht() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .mark_router_intro_dm_sent(42)
            .await
            .expect("intro marker");
        dl_community::privacy::delete_user_data(&pool, 42, "test".to_string(), 1_000)
            .await
            .expect("privacy erase");
        assert!(!engine
            .store
            .router_intro_dm_sent(42)
            .await
            .expect("marker deleted"));
        let port = Arc::new(StaticRouterPort::default());
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert!(port.dm_components.lock().expect("dm").is_empty());
        assert!(!engine
            .store
            .router_intro_dm_sent(42)
            .await
            .expect("marker stays deleted"));
    }

    #[tokio::test]
    async fn router_intro_dm_blockiert_bei_privacy_db_fehler() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        sqlx::query("ALTER TABLE core.user_privacy RENAME TO user_privacy_unavailable")
            .execute(&pool)
            .await
            .expect("privacy table unavailable");
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert!(port.dm_components.lock().expect("dm").is_empty());
        assert!(!engine
            .store
            .router_intro_dm_sent(42)
            .await
            .expect("marker stays absent"));
    }

    #[tokio::test]
    async fn privacy_erase_wartet_db_seitig_auf_laufende_router_intro_dm() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        let port = Arc::new(StaticRouterPort::default());
        let dm_started = Arc::new(tokio::sync::Notify::new());
        let dm_release = Arc::new(tokio::sync::Notify::new());
        *port.dm_started.lock().expect("started") = Some(dm_started.clone());
        *port.dm_release.lock().expect("release") = Some(dm_release.clone());
        let router = LaneRouter::new(pool.clone(), port.clone(), engine.clone(), None);
        let router_task = tokio::spawn(async move {
            router
                .handle_event(VoiceEvent::Join {
                    guild_id: 1,
                    user_id: 42,
                    channel_id: ROUTER_VC_ID,
                })
                .await;
        });
        tokio::time::timeout(Duration::from_secs(5), dm_started.notified())
            .await
            .expect("Intro-DM wurde nicht gestartet");

        let erase_pool = pool.clone();
        let erase_task = tokio::spawn(async move {
            dl_community::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000)
                .await
        });
        wait_for_db_lock(&pool, "pg_advisory_xact_lock", Some("advisory")).await;
        dm_release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), router_task)
            .await
            .expect("router task deadline")
            .expect("router task");
        tokio::time::timeout(Duration::from_secs(10), erase_task)
            .await
            .expect("erase task deadline")
            .expect("erase task")
            .expect("privacy erase");

        assert_eq!(port.dm_components.lock().expect("dm").len(), 1);
        assert!(!engine
            .store
            .router_intro_dm_sent(42)
            .await
            .expect("marker stays deleted"));
    }

    #[tokio::test]
    async fn router_intro_dm_wartet_hinter_bereits_laufendem_privacy_erase() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .mark_router_intro_dm_sent(42)
            .await
            .expect("intro marker");
        let mut marker_blocker = pool.begin().await.expect("blocker tx");
        sqlx::query_scalar::<_, i64>(
            "SELECT user_id FROM voice.router_intro_dm WHERE user_id = $1 FOR UPDATE",
        )
        .bind(42_i64)
        .fetch_one(&mut *marker_blocker)
        .await
        .expect("lock marker row");

        let erase_pool = pool.clone();
        let erase_task = tokio::spawn(async move {
            dl_community::privacy::delete_user_data(&erase_pool, 42, "test".to_string(), 1_000)
                .await
        });
        wait_for_db_lock(
            &pool,
            "DELETE FROM voice.router_intro_dm",
            Some("transactionid"),
        )
        .await;

        let port = Arc::new(StaticRouterPort::default());
        let router = LaneRouter::new(pool.clone(), port.clone(), engine.clone(), None);
        let router_task = tokio::spawn(async move {
            router
                .handle_event(VoiceEvent::Join {
                    guild_id: 1,
                    user_id: 42,
                    channel_id: ROUTER_VC_ID,
                })
                .await;
        });
        wait_for_db_lock(&pool, "pg_advisory_xact_lock", Some("advisory")).await;
        marker_blocker.commit().await.expect("release marker row");

        tokio::time::timeout(Duration::from_secs(10), erase_task)
            .await
            .expect("erase task deadline")
            .expect("erase task")
            .expect("privacy erase");
        tokio::time::timeout(Duration::from_secs(5), router_task)
            .await
            .expect("router task deadline")
            .expect("router task");

        assert!(port.dm_components.lock().expect("dm").is_empty());
        assert!(!engine
            .store
            .router_intro_dm_sent(42)
            .await
            .expect("marker stays deleted"));
    }

    #[tokio::test]
    async fn router_join_mit_default_erstellt_lane_im_default_modus() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "street_brawl"))
            .await
            .expect("default");
        let router = LaneRouter::new(
            pool,
            Arc::new(StaticRouterPort::default()),
            engine.clone(),
            None,
        );

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].category_id, mode_to_category("street_brawl"));
    }

    #[tokio::test]
    async fn router_join_ranked_ohne_verify_erstellt_lane() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "ranked"))
            .await
            .expect("default");
        let router = LaneRouter::new(
            pool,
            Arc::new(StaticRouterPort::default()),
            engine.clone(),
            None,
        );

        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].category_id, ROUTER_CATEGORY_CHILL);
        assert_eq!(
            engine
                .store
                .get_default_preset(42)
                .await
                .expect("default query")
                .expect("default")
                .mode,
            "ranked"
        );
    }

    #[derive(Default)]
    struct LobbyFillMockPort {
        snapshots: StdMutex<Vec<RouterLaneSnapshot>>,
        voice_channels: StdMutex<HashMap<u64, u64>>,
        moves: StdMutex<Vec<(u64, u64)>>,
        failing_moves: StdMutex<HashSet<u64>>,
        created_lanes: StdMutex<Vec<u64>>,
        feedback_dms: StdMutex<Vec<(u64, Value)>>,
        intro_dms: StdMutex<Vec<(u64, Value)>>,
        forwards: StdMutex<Vec<(u64, String)>>,
    }

    impl LobbyFillMockPort {
        fn record_created_lane(&self) -> u64 {
            let mut lanes = self.created_lanes.lock().expect("lanes");
            let lane_id = 9000 + lanes.len() as u64;
            lanes.push(lane_id);
            lane_id
        }

        fn created_lanes(&self) -> Vec<u64> {
            self.created_lanes.lock().expect("lanes").clone()
        }

        fn seat_in_router(&self, user_ids: &[u64]) {
            let mut voice = self.voice_channels.lock().expect("vc");
            for user_id in user_ids {
                voice.insert(*user_id, ROUTER_VC_ID);
            }
        }
    }

    #[async_trait::async_trait]
    impl RouterPort for LobbyFillMockPort {
        async fn category_lanes(&self, _guild_id: u64, _category_id: u64) -> Vec<(u64, Vec<u64>)> {
            self.snapshots
                .lock()
                .expect("snapshots")
                .iter()
                .map(|s| (s.channel_id, s.members.clone()))
                .collect()
        }
        async fn category_lane_snapshots(
            &self,
            _guild_id: u64,
            _category_id: u64,
            _user_id: u64,
        ) -> Vec<RouterLaneSnapshot> {
            self.snapshots.lock().expect("snapshots").clone()
        }
        async fn channel_members(&self, _guild_id: u64, channel_id: u64) -> Vec<u64> {
            self.voice_channels
                .lock()
                .expect("vc")
                .iter()
                .filter_map(|(uid, cid)| (*cid == channel_id).then_some(*uid))
                .collect()
        }
        async fn member_role_ids(&self, _guild_id: u64, _user_id: u64) -> Vec<u64> {
            Vec::new()
        }
        async fn member_voice_channel(&self, _guild_id: u64, user_id: u64) -> Option<u64> {
            self.voice_channels
                .lock()
                .expect("vc")
                .get(&user_id)
                .copied()
        }
        async fn move_member(
            &self,
            _guild_id: u64,
            user_id: u64,
            channel_id: u64,
        ) -> Result<(), String> {
            if self
                .failing_moves
                .lock()
                .expect("failing")
                .contains(&user_id)
            {
                return Err("move rejected".to_string());
            }
            self.moves
                .lock()
                .expect("moves")
                .push((user_id, channel_id));
            self.voice_channels
                .lock()
                .expect("vc")
                .insert(user_id, channel_id);
            Ok(())
        }
        async fn send_dm(&self, _user_id: u64, _text: String) {}
        async fn send_dm_components(
            &self,
            user_id: u64,
            body: Value,
        ) -> Result<(u64, u64), String> {
            self.intro_dms.lock().expect("intro").push((user_id, body));
            Ok((701, 702))
        }
        async fn send_feedback_dm(&self, user_id: u64, body: Value) -> Result<(u64, u64), String> {
            self.feedback_dms
                .lock()
                .expect("feedback")
                .push((user_id, body));
            Ok((801, 802))
        }
        async fn forward_feedback_to_owner(
            &self,
            owner_id: u64,
            text: String,
        ) -> Result<(), String> {
            self.forwards
                .lock()
                .expect("forwards")
                .push((owner_id, text));
            Ok(())
        }
        async fn delete_dm_message(
            &self,
            _channel_id: u64,
            _message_id: u64,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    async fn register_existing_lane(
        engine: &Arc<TempVoiceEngine>,
        channel_id: u64,
        owner_id: u64,
        mode: &str,
    ) {
        engine
            .store
            .upsert_lane(crate::tempvoice::store::LaneRecord {
                channel_id,
                guild_id: 1,
                owner_id,
                initial_owner_id: Some(owner_id),
                base_name: "Chill Lane".to_string(),
                category_id: ROUTER_CATEGORY_CHILL,
                source_staging_id: Some(mode_to_staging(mode)),
            })
            .await
            .expect("upsert lane");
        engine.rehydrate().await;
    }

    #[tokio::test]
    async fn lobby_fill_prefers_co_player_waits_for_voice_leave_and_allows_five_min_breakout() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let _ = dl_central_db::dm_optout::initialize_suppression_keys(&format!(
            "1;1:{}",
            "44".repeat(32)
        ));
        dl_central_db::dm_optout::register_suppression_policy(&pool)
            .await
            .expect("suppression policy");

        let engine = test_engine(pool.clone());
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "casual"))
            .await
            .expect("default");
        register_existing_lane(&engine, 8100, 10, "casual").await;
        register_existing_lane(&engine, 8200, 20, "casual").await;

        sqlx::query(
            "INSERT INTO activity.user_co_players (user_id, co_player_id, sessions_together, total_minutes_together, last_played_together, user_display_name, co_player_display_name)
             VALUES (42, 20, 5, 240, NOW() - INTERVAL '1 day', 'U42', 'U20')",
        )
        .execute(&pool)
        .await
        .expect("co_player");

        let port = Arc::new(LobbyFillMockPort::default());
        *port.snapshots.lock().expect("snap") = vec![
            RouterLaneSnapshot {
                channel_id: 8100,
                members: vec![10, 11, 12],
                occupants: 3,
                user_limit: Some(6),
                user_can_connect: true,
            },
            RouterLaneSnapshot {
                channel_id: 8200,
                members: vec![20],
                occupants: 1,
                user_limit: Some(6),
                user_can_connect: true,
            },
        ];
        port.voice_channels
            .lock()
            .expect("vc")
            .insert(42, ROUTER_VC_ID);

        let router = LaneRouter::new_with_auto_move(
            pool.clone(),
            port.clone(),
            engine.clone(),
            None,
            RouterAutoMoveConfig {
                enabled: false,
                delay: Duration::from_secs(60),
                lobby_fill_enabled: true,
            },
        );
        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert_eq!(*port.moves.lock().expect("moves"), vec![(42, 8200)]);
        assert!(port.feedback_dms.lock().expect("fb").is_empty());

        router
            .handle_event(VoiceEvent::Move {
                guild_id: 1,
                user_id: 42,
                from_channel_id: 8200,
                to_channel_id: 8100,
            })
            .await;
        assert!(port.feedback_dms.lock().expect("fb").is_empty());

        router
            .handle_event(VoiceEvent::Leave {
                guild_id: 1,
                user_id: 42,
                channel_id: 8100,
            })
            .await;
        for _ in 0..300 {
            if !port.feedback_dms.lock().expect("fb").is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(port.feedback_dms.lock().expect("fb").len(), 1);

        port.voice_channels
            .lock()
            .expect("vc")
            .insert(42, ROUTER_VC_ID);
        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 3);
        assert!(lanes.iter().any(|l| l.owner_id == 42));
        assert!(router
            .breakout_tracker
            .lock()
            .await
            .active_lane(42, Instant::now())
            .is_some());
    }

    fn open_lane(channel_id: u64, members: Vec<u64>) -> RouterLaneSnapshot {
        RouterLaneSnapshot {
            channel_id,
            occupants: members.len(),
            members,
            user_limit: Some(6),
            user_can_connect: true,
        }
    }

    #[tokio::test]
    async fn lobby_fill_skips_lanes_whose_tag_filter_would_remove_the_user() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        register_existing_lane(&engine, 8500, 10, "casual").await;
        register_existing_lane(&engine, 8600, 20, "casual").await;
        engine
            .store
            .set_lane_tag_filter(
                8500,
                crate::tempvoice::store::LaneTagFilter {
                    min_age_tag: Some("25+".to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("filter");
        let port = Arc::new(LobbyFillMockPort::default());
        *port.snapshots.lock().expect("snap") =
            vec![open_lane(8500, vec![10, 11]), open_lane(8600, vec![20])];
        let router = LaneRouter::new(pool.clone(), port, engine.clone(), None);

        assert_eq!(
            router
                .select_lobby_fill_candidate(1, 42, "casual", None)
                .await,
            LobbyFillChoice::Fill { lane_id: 8500 }
        );

        engine
            .set_tag_service(dl_community::tags::TagService::new(pool.clone()))
            .await;
        assert_eq!(
            router
                .select_lobby_fill_candidate(1, 42, "casual", None)
                .await,
            LobbyFillChoice::Fill { lane_id: 8600 }
        );

        sqlx::query("ALTER TABLE voice.tempvoice_lane_tag_filter RENAME TO tag_filter_unreadable")
            .execute(&pool)
            .await
            .expect("rename");
        assert_eq!(
            router
                .select_lobby_fill_candidate(1, 42, "casual", None)
                .await,
            LobbyFillChoice::CreateNew
        );
    }

    #[tokio::test]
    async fn router_dm_done_keeps_user_in_foreign_lane() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "ranked"))
            .await
            .expect("default");
        register_existing_lane(&engine, 8700, 10, "casual").await;
        let port = Arc::new(LobbyFillMockPort::default());
        port.voice_channels.lock().expect("vc").insert(42, 8700);
        let router = LaneRouter::new(pool, port.clone(), engine.clone(), None);
        let handler = RouterPanelHandler {
            router,
            open_panel: false,
        };

        let reply = handler
            .handle(BridgeInteraction {
                custom_id: "router_dm_done".to_string(),
                user_id: 42,
                ..BridgeInteraction::default()
            })
            .await;

        let text = reply.components.expect("components").to_string();
        assert!(text.contains("**Ranked** ist jetzt dein Standard"));
        assert!(text.contains("Du bleibst in <#8700>"));
        assert!(text.contains(&format!("<#{ROUTER_VC_ID}>")));
        assert!(port.moves.lock().expect("moves").is_empty());
        assert_eq!(engine.store.all_lanes().await.expect("lanes").len(), 1);
        assert_eq!(engine.lane_mode(8700).await, Some("casual"));
    }

    async fn run_fallback_with_origin(
        origin: Option<u64>,
        breakout: bool,
        lobby_fill_enabled: bool,
    ) -> (Vec<(u64, u64)>, bool) {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(LobbyFillMockPort::default());
        let engine = test_engine_with_port(
            pool.clone(),
            NoopLanePort {
                voice: Some(port.clone()),
            },
        );
        register_existing_lane(&engine, 8400, 10, "casual").await;
        *port.snapshots.lock().expect("snap") = vec![RouterLaneSnapshot {
            channel_id: 8400,
            members: vec![10],
            occupants: 1,
            user_limit: Some(6),
            user_can_connect: true,
        }];
        port.voice_channels
            .lock()
            .expect("vc")
            .insert(42, ROUTER_VC_ID);
        let router = LaneRouter::new_with_auto_move(
            pool,
            port.clone(),
            engine.clone(),
            None,
            RouterAutoMoveConfig {
                enabled: true,
                delay: Duration::from_secs(60),
                lobby_fill_enabled,
            },
        );
        router
            .auto_move_origins
            .lock()
            .await
            .insert((1, 42), origin);
        if breakout {
            router
                .breakout_tracker
                .lock()
                .await
                .record(42, 8400, Instant::now());
        }
        router.run_auto_move(1, 42).await;
        let moves = port.moves.lock().expect("moves").clone();
        let created_own_lane = engine
            .store
            .all_lanes()
            .await
            .expect("lanes")
            .iter()
            .any(|lane| lane.owner_id == 42);
        (moves, created_own_lane)
    }

    #[tokio::test]
    async fn fallback_timer_fills_lane_but_respects_origin_and_breakout_window() {
        assert_eq!(
            run_fallback_with_origin(None, false, true).await,
            (vec![(42, 8400)], false)
        );
        assert_eq!(
            run_fallback_with_origin(None, false, false).await,
            (vec![(42, 9000)], true)
        );
        assert_eq!(
            run_fallback_with_origin(Some(8400), false, true).await,
            (vec![(42, 9000)], true)
        );
        assert_eq!(
            run_fallback_with_origin(Some(9999), false, true).await,
            (vec![(42, 9000)], true)
        );
        assert_eq!(
            run_fallback_with_origin(None, true, true).await,
            (vec![(42, 9000)], true)
        );
    }

    #[tokio::test]
    async fn lobby_fill_disabled_creates_own_lane_on_join_fallback_and_smart_route() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(LobbyFillMockPort::default());
        let engine = test_engine_with_port(
            pool.clone(),
            NoopLanePort {
                voice: Some(port.clone()),
            },
        );
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "casual"))
            .await
            .expect("default");
        register_existing_lane(&engine, 8350, 10, "casual").await;

        *port.snapshots.lock().expect("snap") = vec![RouterLaneSnapshot {
            channel_id: 8350,
            members: vec![10, 11],
            occupants: 2,
            user_limit: Some(6),
            user_can_connect: true,
        }];
        port.voice_channels
            .lock()
            .expect("vc")
            .insert(42, ROUTER_VC_ID);

        let router = LaneRouter::new(pool.clone(), port.clone(), engine.clone(), None);
        router
            .handle_event(VoiceEvent::Join {
                guild_id: 1,
                user_id: 42,
                channel_id: ROUTER_VC_ID,
            })
            .await;

        assert_eq!(*port.moves.lock().expect("moves"), vec![(42, 9000)]);
        assert!(port.feedback_dms.lock().expect("fb").is_empty());
        let lanes_after_join = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes_after_join.len(), 2);
        assert!(lanes_after_join
            .iter()
            .any(|l| l.channel_id == 9000 && l.owner_id == 42));

        port.voice_channels
            .lock()
            .expect("vc")
            .insert(43, ROUTER_VC_ID);
        router.smart_route(1, 43, "casual").await;

        assert_eq!(
            *port.moves.lock().expect("moves"),
            vec![(42, 9000), (43, 9001)]
        );
        let lanes_after_smart = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes_after_smart.len(), 3);
        assert!(lanes_after_smart
            .iter()
            .any(|l| l.channel_id == 9001 && l.owner_id == 43));

        assert!(!voice_guide_detail_text_for(false, false, false).contains("offenen Lane"));
        assert!(voice_guide_detail_text_for(true, false, false).contains("offenen Lane"));
    }

    #[tokio::test]
    async fn direct_move_from_existing_lane_to_router_creates_own_lane() {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let engine = test_engine(pool.clone());
        engine
            .store
            .save_default_preset(default_preset_for_mode(42, "casual"))
            .await
            .expect("default");
        register_existing_lane(&engine, 8300, 10, "casual").await;

        let port = Arc::new(LobbyFillMockPort::default());
        *port.snapshots.lock().expect("snap") = vec![RouterLaneSnapshot {
            channel_id: 8300,
            members: vec![10, 11],
            occupants: 2,
            user_limit: Some(6),
            user_can_connect: true,
        }];
        port.voice_channels
            .lock()
            .expect("vc")
            .insert(42, ROUTER_VC_ID);

        let router = LaneRouter::new_with_auto_move(
            pool.clone(),
            port.clone(),
            engine.clone(),
            None,
            RouterAutoMoveConfig {
                enabled: false,
                delay: Duration::from_secs(60),
                lobby_fill_enabled: true,
            },
        );
        router
            .handle_event(VoiceEvent::Move {
                guild_id: 1,
                user_id: 42,
                from_channel_id: 8300,
                to_channel_id: ROUTER_VC_ID,
            })
            .await;

        assert!(port.moves.lock().expect("moves").is_empty());
        let lanes = engine.store.all_lanes().await.expect("lanes");
        assert_eq!(lanes.len(), 2);
        assert!(lanes.iter().any(|l| l.owner_id == 42));
    }

    struct RecoverySetup {
        _db: dl_central_db::testing::TestDb,
        port: Arc<LobbyFillMockPort>,
        engine: Arc<TempVoiceEngine>,
        router: Arc<LaneRouter>,
    }

    async fn recovery_setup(waiting: &[u64], delay: Duration) -> RecoverySetup {
        let db = dl_central_db::testing::test_pool()
            .await
            .expect("test_pool");
        let pool = db.pool().clone();
        let port = Arc::new(LobbyFillMockPort::default());
        port.seat_in_router(waiting);
        let engine = test_engine_with_port(
            pool.clone(),
            NoopLanePort {
                voice: Some(port.clone()),
            },
        );
        let router = LaneRouter::new_with_auto_move(
            pool,
            port.clone(),
            engine.clone(),
            None,
            RouterAutoMoveConfig {
                enabled: true,
                delay,
                lobby_fill_enabled: false,
            },
        );
        RecoverySetup {
            _db: db,
            port,
            engine,
            router,
        }
    }

    async fn wait_until_router_holds(port: &LobbyFillMockPort, expected: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while port.channel_members(1, ROUTER_VC_ID).await.len() != expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("router channel did not reach the expected size");
    }

    #[test]
    fn recovery_groups_are_balanced_and_bounded() {
        let sizes = |count: u64| {
            let members: Vec<u64> = (0..count).collect();
            recovery_groups(&members, &HashSet::new())
                .iter()
                .map(|group| group.len())
                .collect::<Vec<_>>()
        };
        assert!(sizes(0).is_empty());
        assert_eq!(sizes(6), vec![6]);
        assert_eq!(sizes(7), vec![4, 3]);
        assert_eq!(sizes(13), vec![5, 4, 4]);
    }

    #[tokio::test]
    async fn four_stranded_members_move_together_into_one_new_lane() {
        let setup = recovery_setup(&[11, 12, 13, 14], Duration::from_millis(20)).await;
        register_existing_lane(&setup.engine, 8400, 10, "casual").await;
        let mut preset = default_preset_for_mode(11, "casual");
        preset.limit = 2;
        setup
            .engine
            .store
            .save_default_preset(preset)
            .await
            .expect("preset");

        setup.router.prime_auto_move(1).await;
        wait_until_router_holds(&setup.port, 0).await;

        assert_eq!(setup.port.created_lanes(), vec![9000]);
        assert_eq!(setup.port.channel_members(1, 9000).await.len(), 4);
        let lanes = setup.engine.store.all_lanes().await.expect("lanes");
        assert!(lanes
            .iter()
            .any(|lane| lane.channel_id == 9000 && lane.owner_id == 11));
        assert_eq!(setup.engine.lane_mode(9000).await, Some("casual"));
    }

    #[tokio::test]
    async fn seven_stranded_members_split_into_two_lanes() {
        let setup = recovery_setup(&[11, 12, 13, 14, 15, 16, 17], Duration::from_millis(20)).await;

        setup.router.prime_auto_move(1).await;
        wait_until_router_holds(&setup.port, 0).await;

        assert_eq!(setup.port.created_lanes(), vec![9000, 9001]);
        assert_eq!(setup.port.channel_members(1, 9000).await.len(), 4);
        assert_eq!(setup.port.channel_members(1, 9001).await.len(), 3);
    }

    #[tokio::test]
    async fn failed_moves_do_not_abort_the_group() {
        let setup = recovery_setup(&[11, 12, 13, 14], Duration::ZERO).await;
        *setup.port.failing_moves.lock().expect("failing") = HashSet::from([11, 13]);

        setup
            .router
            .recover_waiting_members(1, &[11, 12, 13, 14])
            .await;

        let mut moved = setup.port.channel_members(1, 9001).await;
        moved.sort_unstable();
        assert_eq!(moved, vec![12, 14]);
        let lanes = setup.engine.store.all_lanes().await.expect("lanes");
        assert_eq!(
            lanes.iter().map(|lane| lane.channel_id).collect::<Vec<_>>(),
            vec![9001]
        );
    }

    async fn recovered_lanes(setup: &RecoverySetup) -> Vec<Vec<u64>> {
        let mut lanes = Vec::new();
        for lane_id in setup.port.created_lanes() {
            let mut members = setup.port.channel_members(1, lane_id).await;
            members.sort_unstable();
            lanes.push(members);
        }
        lanes.sort();
        lanes
    }

    async fn rate_rather_not(setup: &RecoverySetup, rater: i64, mate: i64) {
        sqlx::query(
            "INSERT INTO activity.voice_mate_ratings (rater_user_id, mate_user_id, rating, channel_id, session_seconds)
             VALUES ($1, $2, 'rather_not', 900, 1200)",
        )
        .bind(rater)
        .bind(mate)
        .execute(setup._db.pool())
        .await
        .expect("insert rating");
    }

    #[tokio::test]
    async fn recovery_separates_bans_in_both_directions() {
        for (owner, banned) in [(11, 12), (12, 11)] {
            let setup = recovery_setup(&[11, 12, 13], Duration::ZERO).await;
            setup
                .engine
                .store
                .add_ban(owner, banned)
                .await
                .expect("ban");

            setup.router.recover_waiting_members(1, &[11, 12, 13]).await;

            assert_eq!(recovered_lanes(&setup).await, vec![vec![11, 13], vec![12]]);
        }
    }

    #[tokio::test]
    async fn recovery_separates_rather_not_in_both_directions() {
        for (rater, mate) in [(11, 12), (12, 11)] {
            let setup = recovery_setup(&[11, 12], Duration::ZERO).await;
            rate_rather_not(&setup, rater, mate).await;

            setup.router.recover_waiting_members(1, &[11, 12]).await;

            assert_eq!(recovered_lanes(&setup).await, vec![vec![11], vec![12]]);
        }
    }

    #[tokio::test]
    async fn recovery_separates_the_voice_pair() {
        let first = crate::voice_pair_guard::USER_A;
        let second = crate::voice_pair_guard::USER_B;
        let waiting = [first, second];
        let setup = recovery_setup(&waiting, Duration::ZERO).await;

        setup.router.recover_waiting_members(1, &waiting).await;

        let mut expected = vec![vec![first], vec![second]];
        expected.sort();
        assert_eq!(recovered_lanes(&setup).await, expected);
    }

    #[test]
    fn recovery_groups_move_conflicting_members_into_further_lanes() {
        let conflicts = |pairs: &[(u64, u64)]| {
            pairs
                .iter()
                .flat_map(|&(a, b)| [(a, b), (b, a)])
                .collect::<HashSet<_>>()
        };
        let members: Vec<u64> = (1..=7).collect();
        assert_eq!(
            recovery_groups(&members, &conflicts(&[(1, 2)])),
            vec![vec![1, 3, 4, 5], vec![2, 6, 7]]
        );
        assert_eq!(
            recovery_groups(&[1, 2, 3], &conflicts(&[(1, 2), (1, 3), (2, 3)])),
            vec![vec![1], vec![2], vec![3]]
        );
    }

    #[tokio::test]
    async fn no_lane_is_created_when_everyone_left_before_recovery() {
        let setup = recovery_setup(&[], Duration::ZERO).await;

        setup.router.recover_waiting_members(1, &[11, 12]).await;
        setup.router.move_recovery_group(1, &[11, 12]).await;

        assert!(setup.port.created_lanes().is_empty());
        assert!(setup.port.moves.lock().expect("moves").is_empty());
    }

    #[tokio::test]
    async fn every_guild_reload_recovers_but_cache_ready_alone_does_not() {
        let setup = recovery_setup(&[11, 12], Duration::from_millis(20)).await;
        let dispatcher = dl_discord::Dispatcher::new();
        let listener = setup.router.spawn_outage_recovery(&dispatcher, 1);

        dispatcher.publish_gateway(GatewayEvent::CacheReady { guild_ids: vec![1] });
        dispatcher.publish_gateway(GatewayEvent::GuildReloaded { guild_id: 2 });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(setup.port.created_lanes().is_empty());

        dispatcher.publish_gateway(GatewayEvent::GuildReloaded { guild_id: 1 });
        wait_until_router_holds(&setup.port, 0).await;
        setup.port.seat_in_router(&[21, 22, 23]);
        dispatcher.publish_gateway(GatewayEvent::GuildReloaded { guild_id: 1 });
        wait_until_router_holds(&setup.port, 0).await;

        assert_eq!(setup.port.created_lanes(), vec![9000, 9001]);
        listener.abort();
    }
}
