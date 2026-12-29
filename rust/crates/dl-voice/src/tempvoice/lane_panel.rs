use dl_discord::components_v2 as kit;
use serde_json::{json, Map, Value};

use crate::router;
use crate::tempvoice::logic;

pub mod my_lane;
pub mod service;

pub const LANE_ACTION_PREFIX: &str = "tv_lane:";
pub const SUPPRESS_NOTIFICATIONS_FLAG: u64 = 1 << 12;

pub const ACTION_RENAME: &str = "tv_rename_btn";
pub const ACTION_LIMIT: &str = "tv_limit_btn";
pub const ACTION_MODE: &str = "tv_mode_switch_btn";
pub const ACTION_CLAIM: &str = "tv_owner_claim";
pub const ACTION_KICK: &str = "tv_kick";
pub const ACTION_BAN: &str = "tv_ban";
pub const ACTION_UNBAN: &str = "tv_unban";

const LFG_EMOJI: (&str, &str) = ("dl_lfg_sucht", "1522801046509064263");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneMode {
    pub label: &'static str,
    pub emoji: Option<(&'static str, &'static str)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedLane {
    pub owner_name: String,
    pub member_count: usize,
    pub limit: i64,
    pub mode: Option<LaneMode>,
    pub can_kick: bool,
    pub can_unban: bool,
    pub can_publish: bool,
    pub lfg_channel_id: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanePanelView {
    Owned(OwnedLane),
    Free { claim_ready: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanePanelState {
    pub lane_id: u64,
    pub name: String,
    pub view: LanePanelView,
}

pub fn lane_action_id(lane_id: u64, action: &str) -> String {
    format!("{LANE_ACTION_PREFIX}{lane_id}:{action}")
}

pub fn parse_lane_action(custom_id: &str) -> Option<(u64, &str)> {
    let rest = custom_id.strip_prefix(LANE_ACTION_PREFIX)?;
    let (lane, action) = rest.split_once(':')?;
    let lane_id = lane.parse::<u64>().ok().filter(|id| *id != 0)?;
    (!action.is_empty()).then_some((lane_id, action))
}

pub fn escape_markdown(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(
            character,
            '\\' | '*' | '_' | '~' | '`' | '|' | '>' | '<' | '[' | ']' | '#'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn emoji_text((name, id): (&str, &str)) -> String {
    format!("<:{name}:{id}>")
}

struct LaneButtons {
    lane_id: u64,
}

impl LaneButtons {
    fn button(&self, label: &str, action: &str, emoji: (&str, &str), enabled: bool) -> Value {
        let mut button = kit::button(
            kit::ButtonStyle::Secondary,
            label,
            &lane_action_id(self.lane_id, action),
        );
        button["emoji"] = json!({ "name": emoji.0, "id": emoji.1 });
        if !enabled {
            button["disabled"] = Value::Bool(true);
        }
        button
    }
}

fn status_line(lane: &OwnedLane) -> String {
    let places = if lane.limit > 0 {
        format!("{} von {}", lane.member_count, lane.limit)
    } else {
        format!("{} Spieler", lane.member_count)
    };
    let mut parts = vec![
        format!(
            "{} {}",
            emoji_text(router::ROUTER_EMOJI_CROWN),
            escape_markdown(&lane.owner_name)
        ),
        format!("{} {places}", emoji_text(router::ROUTER_EMOJI_LIMIT)),
    ];
    if let Some(mode) = &lane.mode {
        parts.push(match mode.emoji {
            Some(emoji) => format!("{} {}", emoji_text(emoji), mode.label),
            None => mode.label.to_string(),
        });
    }
    parts.join("  ·  ")
}

fn manage_container(buttons: &LaneButtons, lane: &OwnedLane) -> Value {
    let search_target = match lane.lfg_channel_id {
        Some(channel_id) => format!("<#{channel_id}>"),
        None => "🔎mitspieler-suche".to_string(),
    };
    kit::container(vec![
        kit::text(
            "### Kanal verwalten\n-# Für den Owner. Ausgegraute Buttons passen gerade nicht.",
        ),
        kit::separator(),
        kit::text("#### Kanal\nName, Plätze und Modus ändern."),
        kit::action_row(vec![
            buttons.button(
                "Umbenennen",
                ACTION_RENAME,
                router::ROUTER_EMOJI_RENAME,
                true,
            ),
            buttons.button("Limit", ACTION_LIMIT, router::ROUTER_EMOJI_LIMIT, true),
            buttons.button("Modus", ACTION_MODE, router::ROUTER_EMOJI_MODE, true),
        ]),
        kit::text("#### Owner\nGeht der Owner, übernimmt automatisch, wer am längsten im Kanal ist."),
        kit::action_row(vec![buttons.button(
            "Übernehmen",
            ACTION_CLAIM,
            router::ROUTER_EMOJI_CROWN,
            false,
        )]),
        kit::text("#### Moderation\nSpieler rauswerfen oder sperren. Eine Sperre gilt für alle Kanäle des Owners, bis sie aufgehoben wird."),
        kit::action_row(vec![
            buttons.button(
                "Kick",
                ACTION_KICK,
                router::ROUTER_EMOJI_KICK,
                lane.can_kick,
            ),
            buttons.button("Ban", ACTION_BAN, router::ROUTER_EMOJI_BAN, true),
            buttons.button(
                "Entbannen",
                ACTION_UNBAN,
                router::ROUTER_EMOJI_UNBAN,
                lane.can_unban,
            ),
        ]),
        kit::separator(),
        kit::text(format!(
            "#### Mitspieler gesucht?\nDein Gesuch landet in {search_target}."
        )),
        kit::action_row(vec![buttons.button(
            "Gesuch posten",
            crate::lfg_panel::LFG_PUBLISH_LANE_CUSTOM_ID,
            LFG_EMOJI,
            lane.can_publish,
        )]),
    ])
}

pub fn lane_panel_components(state: &LanePanelState) -> Vec<Value> {
    let buttons = LaneButtons {
        lane_id: state.lane_id,
    };
    let heading = format!("### {}", escape_markdown(&state.name));
    match &state.view {
        LanePanelView::Owned(lane) => vec![
            kit::container(vec![kit::text(&heading), kit::text(status_line(lane))]),
            manage_container(&buttons, lane),
        ],
        LanePanelView::Free { claim_ready } => {
            vec![free_container(&buttons, &heading, *claim_ready)]
        }
    }
}

fn free_container(buttons: &LaneButtons, heading: &str, claim_ready: bool) -> Value {
    let mut parts = vec![
        kit::text(heading),
        kit::text(
            "#### Dieser Kanal ist frei\nDer Owner ist weg und niemand ist automatisch nachgerückt. Wer übernimmt, kann den Kanal verwalten.",
        ),
        kit::action_row(vec![buttons.button(
            "Übernehmen",
            ACTION_CLAIM,
            router::ROUTER_EMOJI_CROWN,
            claim_ready,
        )]),
    ];
    if !claim_ready {
        parts.push(kit::text(format!(
            "-# Übernehmen wird frei, sobald eine der {} Personen, die am längsten hier sind, {} Minuten im Kanal ist.",
            logic::OWNER_CLAIM_TOP_N,
            logic::OWNER_CLAIM_MIN_SECONDS / 60
        )));
    }
    kit::container(parts)
}

fn panel_body(components: Vec<Value>, flags: u64) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("flags".to_string(), json!(flags));
    body.insert("components".to_string(), Value::Array(components));
    body.insert("allowed_mentions".to_string(), json!({ "parse": [] }));
    body
}

pub fn post_body(components: Vec<Value>) -> Map<String, Value> {
    panel_body(
        components,
        kit::COMPONENTS_V2_FLAG | SUPPRESS_NOTIFICATIONS_FLAG,
    )
}

pub fn edit_body(components: Vec<Value>) -> Map<String, Value> {
    panel_body(components, kit::COMPONENTS_V2_FLAG)
}

#[cfg(test)]
mod tests;
