use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::api::{CaptainPick, Player, PugRequest, Team, Tournament};

pub const MIRROR_CHANNEL_ID: u64 = 1_565_498_999_241_445_446;
pub const COMPONENTS_V2: u64 = 32_768;
const GOLD: u64 = 0xC8A86B;
const PUBLIC_HOST: &str = "deutsche-deadlock-community.de";
const MAX_SELECT_OPTIONS: usize = 25;
const MAX_PICK_SELECTS: usize = 4;
const MAX_LISTED_PLAYERS: usize = 30;
const MAX_TEXT: usize = 1_500;
const MAX_PING_USERS: usize = 100;
const MAX_OPTION_LABEL: usize = 40;
const MAX_OPTION_DESCRIPTION: usize = 30;
const MAX_PICK_LISTED: usize = 10;
const MAX_MESSAGE_TEXT: usize = 4_000;
const PLACEHOLDER_RESERVE: usize = 30;
const TAIL_RESERVE: usize = 200;
const BROWSE_LABEL: &str = "Alle Spieler anzeigen";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slot {
    Request,
    Signup,
    CaptainPick,
    Teams,
}

impl Slot {
    pub fn as_str(self) -> &'static str {
        match self {
            Slot::Request => "request",
            Slot::Signup => "signup",
            Slot::CaptainPick => "captain_pick",
            Slot::Teams => "teams",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "request" => Some(Slot::Request),
            "signup" => Some(Slot::Signup),
            "captain_pick" => Some(Slot::CaptainPick),
            "teams" => Some(Slot::Teams),
            _ => None,
        }
    }

    pub fn entity_kind(self) -> &'static str {
        match self {
            Slot::Request => "request",
            _ => "tournament",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub body: Map<String, Value>,
    pub hash: String,
    pub ping_users: Vec<String>,
    pub may_create: bool,
}

impl Rendered {
    fn new(components: Vec<Value>, may_create: bool) -> Self {
        let mut body = Map::new();
        body.insert("flags".into(), json!(COMPONENTS_V2));
        body.insert(
            "components".into(),
            json!([{ "type": 17, "accent_color": GOLD, "components": components }]),
        );
        let hash = hex::encode(Sha256::digest(Value::Object(body.clone()).to_string()));
        body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        Self {
            body,
            hash,
            ping_users: Vec::new(),
            may_create,
        }
    }

    pub fn create_body(&self, nonce: &str, ping: bool) -> Map<String, Value> {
        let mut body = self.body.clone();
        if ping && !self.ping_users.is_empty() {
            body.insert(
                "allowed_mentions".into(),
                json!({ "parse": [], "users": self.ping_users }),
            );
        }
        body.insert("nonce".into(), json!(nonce));
        body.insert("enforce_nonce".into(), json!(true));
        body
    }
}

pub fn marker(slot: Slot, entity_id: i64) -> String {
    match slot {
        Slot::Request => format!("-# PUG-Anfrage Nr. {entity_id}"),
        Slot::Signup => format!("-# Turnier Nr. {entity_id} · Anmeldung"),
        Slot::CaptainPick => format!("-# Turnier Nr. {entity_id} · Captain-Pick"),
        Slot::Teams => format!("-# Turnier Nr. {entity_id} · Teams"),
    }
}

pub fn nonce(slot: Slot, entity_id: i64, previous_message: Option<u64>) -> String {
    let seed = format!(
        "{}:{entity_id}:{}:{}",
        slot.entity_kind(),
        slot.as_str(),
        previous_message.unwrap_or(0)
    );
    let digest = hex::encode(Sha256::digest(seed));
    format!("pug{}", &digest[..22])
}

pub fn public_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    (url.scheme() == "https"
        && url.host_str() == Some(PUBLIC_HOST)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then(|| url.to_string())
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_control() {
            out.push(' ');
            continue;
        }
        if matches!(
            ch,
            '\\' | '*'
                | '_'
                | '~'
                | '`'
                | '|'
                | '>'
                | '#'
                | '['
                | ']'
                | '('
                | ')'
                | '<'
                | '@'
                | ':'
                | '-'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

pub fn mention(discord_id: &str) -> Option<String> {
    mention_id(discord_id).map(|id| format!("<@{id}>"))
}

fn person(discord_id: &str, fallback: Option<&str>) -> String {
    mention(discord_id).unwrap_or_else(|| {
        fallback
            .map(|name| escape(&truncate(name, 40)))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Unbekannt".to_string())
    })
}

fn timestamp(raw: Option<&str>) -> Option<i64> {
    raw.and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc).timestamp())
}

fn when(raw: Option<&str>) -> String {
    match timestamp(raw) {
        Some(unix) => format!("<t:{unix}:F> (<t:{unix}:R>)"),
        None => "noch offen".to_string(),
    }
}

fn clip_lines(content: &str, max: usize) -> String {
    if content.chars().count() <= max {
        return content.to_string();
    }
    let mut out = String::new();
    for line in content.lines() {
        if out.chars().count() + line.chars().count() + 2 > max {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    if out.is_empty() {
        return truncate(content, max);
    }
    out.push('…');
    out
}

fn text(content: String) -> Value {
    json!({ "type": 10, "content": clip_lines(&content, MAX_TEXT) })
}

fn packed_lines(
    entries: &[String],
    limit: usize,
    budget: usize,
    joiner: &str,
    omitted: impl Fn(usize) -> String,
) -> (Vec<Value>, usize) {
    let overflow_reserve = omitted(entries.len()).chars().count();
    let fits = entries.len() <= limit
        && entries
            .iter()
            .all(|entry| entry.chars().count() <= MAX_TEXT)
        && entries
            .iter()
            .map(|entry| entry.chars().count() + joiner.len())
            .sum::<usize>()
            <= budget;
    let limit_text = if fits {
        budget
    } else {
        budget.saturating_sub(overflow_reserve)
    };
    let mut components = Vec::new();
    let mut current = String::new();
    let mut current_len = 0;
    let mut used = 0;
    let mut shown = 0;
    for entry in entries.iter().take(limit) {
        let len = entry.chars().count();
        if len > MAX_TEXT {
            break;
        }
        let split = !current.is_empty() && current_len + joiner.len() + len > MAX_TEXT;
        let spacing = if current.is_empty() || split {
            0
        } else {
            joiner.len()
        };
        if used + spacing + len > limit_text {
            break;
        }
        if split {
            components.push(text(std::mem::take(&mut current)));
            current_len = 0;
        }
        if spacing > 0 {
            current.push_str(joiner);
        }
        current.push_str(entry);
        current_len += spacing + len;
        used += spacing + len;
        shown += 1;
    }
    if !current.is_empty() {
        components.push(text(current));
    }
    if shown < entries.len() && overflow_reserve <= budget {
        components.push(text(omitted(entries.len() - shown)));
    }
    (components, shown)
}

fn remaining_text(components: &[Value]) -> usize {
    MAX_MESSAGE_TEXT.saturating_sub(components.iter().map(text_len).sum())
}

fn roster_overflow(remaining: usize, has_link: bool, pings: bool) -> String {
    let mut note = format!("Weitere Teams in dieser Aufstellung: {remaining}.");
    if pings {
        note.push_str(" Erwähnt werden die Spieler der angezeigten Teams.");
    }
    if has_link {
        note.push_str(" Die vollständige Aufstellung steht auf der Turnierseite.");
    }
    note
}

fn separator() -> Value {
    json!({ "type": 14, "divider": true, "spacing": 1 })
}

fn button(custom_id: String, label: &str, style: u8) -> Value {
    json!({ "type": 2, "style": style, "label": label, "custom_id": custom_id })
}

fn link_button(url: String, label: &str) -> Value {
    json!({ "type": 2, "style": 5, "label": label, "url": url })
}

fn row(components: Vec<Value>) -> Value {
    json!({ "type": 1, "components": components })
}

fn formation_label(value: Option<&str>) -> &'static str {
    match value {
        Some("auto") => "Teams werden nach Rang ausbalanciert",
        Some("captain_pick") => "Captains wählen ihre Teams",
        Some("players") => "Feste Teams",
        Some("orga") => "Die Orga stellt die Teams zusammen",
        _ => "Teambildung durch die Orga",
    }
}

fn format_label(value: Option<&str>) -> &'static str {
    match value {
        Some("single_match") => "Ein Match",
        Some("tournament") => "Turnier",
        _ => "Turnier",
    }
}

fn phase_label(phase: &str) -> &'static str {
    match phase {
        "signup" => "Anmeldung offen",
        "checkin" => "Check-in läuft",
        "captain_pick" => "Captain-Pick läuft",
        "teams_ready" => "Teams stehen",
        "playing" => "Wird gespielt",
        "finished" => "Beendet",
        "cancelled" => "Abgesagt",
        _ => "Status unbekannt",
    }
}

pub fn request(request: &PugRequest) -> Rendered {
    let preset = request
        .preset_name
        .as_deref()
        .map(|name| escape(&truncate(name, 80)))
        .unwrap_or_else(|| "PUG".to_string());
    let requester = person(&request.requested_by, request.requested_name.as_deref());
    let mut lines = vec![
        format!("## PUG-Anfrage: {preset}"),
        format!("Angefragt von {requester}"),
        format!("Start: {}", when(Some(&request.start_at))),
    ];
    let pending = request.state == "pending";
    match request.state.as_str() {
        "pending" => lines.push("Wartet auf die Freigabe der Orga.".to_string()),
        "approved" => {
            let by = request
                .decided_by
                .as_deref()
                .and_then(mention)
                .map(|who| format!(" von {who}"))
                .unwrap_or_default();
            lines.push(format!(
                "✅ Freigegeben{by}. Die Anmeldung folgt hier im Kanal."
            ));
        }
        "declined" => {
            let by = request
                .decided_by
                .as_deref()
                .and_then(mention)
                .map(|who| format!(" von {who}"))
                .unwrap_or_default();
            lines.push(format!("❌ Abgelehnt{by}."));
            if let Some(reason) = request
                .decline_reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
            {
                lines.push(format!("Grund: {}", escape(&truncate(reason, 500))));
            }
        }
        _ => lines.push("Status unbekannt.".to_string()),
    }
    let mut components = vec![text(lines.join("\n"))];
    if pending {
        components.push(row(vec![
            button(format!("pug:req:approve:{}", request.id), "Freigeben", 3),
            button(format!("pug:req:decline:{}", request.id), "Ablehnen", 4),
        ]));
    }
    components.push(text(marker(Slot::Request, request.id)));
    Rendered::new(components, pending)
}

fn count_line(tournament: &Tournament) -> String {
    let counts = &tournament.signups;
    let signed = counts.count.unwrap_or(0).max(0);
    let mut parts = vec![match counts.capacity.filter(|cap| *cap > 0) {
        Some(capacity) => format!("**{signed} von {capacity}** angemeldet"),
        None => format!("**{signed}** angemeldet"),
    }];
    if let Some(teams) = counts.teams.filter(|teams| *teams > 0) {
        parts.push(format!("{teams} Teams"));
    }
    if tournament.phase == "checkin" || counts.checked_in.unwrap_or(0) > 0 {
        parts.push(format!(
            "{} eingecheckt",
            counts.checked_in.unwrap_or(0).max(0)
        ));
    }
    if let Some(waitlist) = counts.waitlist.filter(|waitlist| *waitlist > 0) {
        parts.push(format!("{waitlist} auf der Warteliste"));
    }
    parts.join(" · ")
}

fn player_lines(players: &[Player]) -> Vec<String> {
    players
        .iter()
        .map(|player| {
            let check = if player.checked_in { "✅ " } else { "" };
            let rank = player
                .rank_label
                .as_deref()
                .filter(|rank| !rank.trim().is_empty())
                .map(|rank| format!(" · {}", escape(&truncate(rank, 30))))
                .unwrap_or_default();
            format!(
                "{check}{}{rank}",
                person(&player.discord_id, player.display_name.as_deref())
            )
        })
        .collect()
}

pub fn signup(tournament: &Tournament) -> Rendered {
    let mut header = vec![
        format!("## {}", escape(&truncate(&tournament.name, 80))),
        format!(
            "{} · {}",
            format_label(tournament.match_format.as_deref()),
            formation_label(tournament.team_formation.as_deref())
        ),
        format!("Start: {}", when(tournament.start_at.as_deref())),
    ];
    if let Some(unix) = timestamp(tournament.checkin_opens_at.as_deref()) {
        header.push(format!("Check-in ab <t:{unix}:t>"));
    }
    header.push(format!(
        "**{}** · {}",
        phase_label(&tournament.phase),
        count_line(tournament)
    ));
    if tournament.signup_mode.as_deref() == Some("team_web") {
        header.push("Teams melden sich auf der Website an.".to_string());
    }
    let mut components = vec![text(header.join("\n"))];
    let actions = if tournament.terminal {
        Default::default()
    } else {
        tournament.actions
    };
    let mut buttons = Vec::new();
    if actions.signup {
        buttons.push(button(
            format!("pug:t:signup:{}", tournament.id),
            "Anmelden",
            3,
        ));
    }
    if actions.withdraw {
        buttons.push(button(
            format!("pug:t:withdraw:{}", tournament.id),
            "Abmelden",
            2,
        ));
    }
    if actions.checkin {
        buttons.push(button(
            format!("pug:t:checkin:{}", tournament.id),
            "Einchecken",
            1,
        ));
    }
    let team_url = (tournament.signup_mode.as_deref() == Some("team_web") && !tournament.terminal)
        .then(|| tournament.team_signup_url.as_deref().and_then(public_url))
        .flatten();
    match team_url {
        Some(url) => buttons.push(link_button(url, "Team anmelden")),
        None => {
            if let Some(url) = tournament.web_url.as_deref().and_then(public_url) {
                buttons.push(link_button(url, "Zur Turnierseite"));
            }
        }
    }
    if !buttons.is_empty() {
        components.push(row(buttons));
    }
    components.push(text(marker(Slot::Signup, tournament.id)));
    if !tournament.players.is_empty() {
        let players = player_lines(&tournament.players);
        let (mut list, _) = packed_lines(
            &players,
            MAX_LISTED_PLAYERS,
            remaining_text(&components),
            "\n",
            |remaining| format!("… und {remaining} weitere"),
        );
        list.insert(0, separator());
        components.splice(1..1, list);
    }
    Rendered::new(components, !tournament.terminal)
}

fn display_name<'a>(pool: &'a [Player], discord_id: &str) -> Option<&'a str> {
    pool.iter()
        .find(|player| player.discord_id == discord_id)
        .and_then(|player| player.display_name.as_deref())
}

fn member_label(member: &str, players: &[Player], pick: Option<&CaptainPick>) -> String {
    let fallback = display_name(players, member)
        .or_else(|| pick.and_then(|pick| display_name(&pick.pool, member)));
    person(member, fallback)
}

fn pick_team_blocks(pick: &CaptainPick, players: &[Player]) -> Vec<String> {
    pick.teams
        .iter()
        .map(|team| {
            let name = team
                .name
                .as_deref()
                .map(|name| escape(&truncate(name, 60)))
                .unwrap_or_else(|| format!("Team {}", team.team_id));
            let turn = if pick.team_on_turn == Some(team.team_id) {
                " ⏳"
            } else {
                ""
            };
            let members: Vec<String> = team
                .members
                .iter()
                .map(|member| {
                    let captain = team.captain_id.as_deref() == Some(member.as_str());
                    let who = member_label(member, players, Some(pick));
                    if captain {
                        format!("{who} (Captain)")
                    } else {
                        who
                    }
                })
                .collect();
            let members = if members.is_empty() {
                "noch niemand".to_string()
            } else {
                members.join(", ")
            };
            format!("**{name}**{turn}\n{members}")
        })
        .collect()
}

pub fn player_ref(value: &str) -> Option<i64> {
    value.trim().parse::<i64>().ok().filter(|id| *id != 0)
}

fn pick_option(player: &Player) -> Option<Value> {
    player_ref(&player.discord_id)?;
    let label = player
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| truncate(name, MAX_OPTION_LABEL))
        .unwrap_or_else(|| "Unbekannt".to_string());
    let mut option = json!({ "label": label, "value": player.discord_id.trim() });
    if let Some(rank) = player
        .rank_label
        .as_deref()
        .map(str::trim)
        .filter(|rank| !rank.is_empty())
    {
        option["description"] = json!(truncate(rank, MAX_OPTION_DESCRIPTION));
    }
    Some(option)
}

fn pick_options(pick: &CaptainPick) -> Vec<Value> {
    pick.pool.iter().filter_map(pick_option).collect()
}

fn budgeted_options(pick: &CaptainPick, budget: usize) -> Vec<Value> {
    let mut used = 0;
    let mut options = Vec::new();
    for option in pick_options(pick) {
        if options.len() == MAX_SELECT_OPTIONS * MAX_PICK_SELECTS {
            break;
        }
        let placeholder = if options.len() % MAX_SELECT_OPTIONS == 0 {
            PLACEHOLDER_RESERVE
        } else {
            0
        };
        let cost = text_len(&option) + placeholder;
        if used + cost > budget {
            break;
        }
        used += cost;
        options.push(option);
    }
    options
}

fn pick_selects(tournament: &Tournament, pick: &CaptainPick, options: &[Value]) -> Vec<Value> {
    let multiple = options.len() > MAX_SELECT_OPTIONS;
    options
        .chunks(MAX_SELECT_OPTIONS)
        .enumerate()
        .map(|(chunk, options)| {
            let first = chunk * MAX_SELECT_OPTIONS + 1;
            let last = first + options.len() - 1;
            let placeholder = if multiple {
                format!("Spieler wählen ({first} bis {last})")
            } else {
                "Spieler wählen".to_string()
            };
            row(vec![json!({
                "type": 3,
                "custom_id": format!("pug:pick:{}:{}:{}", tournament.id, pick.turn_index, chunk),
                "placeholder": placeholder,
                "min_values": 1,
                "max_values": 1,
                "options": options,
            })])
        })
        .collect()
}

pub fn text_len(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(text_len).sum(),
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| match (key.as_str(), item) {
                ("content" | "label" | "description" | "placeholder", Value::String(text)) => {
                    text.chars().count()
                }
                _ => text_len(item),
            })
            .sum(),
        _ => 0,
    }
}

pub fn captain_pick(tournament: &Tournament) -> Option<Rendered> {
    let pick = tournament.captain_pick.as_ref()?;
    let active = tournament.actions.pick && !tournament.terminal;
    let mut lines = vec![format!(
        "## Captain-Pick: {}",
        escape(&truncate(&tournament.name, 80))
    )];
    if active {
        let shown_turn = (pick.turn_index + 1).min(pick.total_turns.max(1));
        let on_turn = pick
            .teams
            .iter()
            .find(|team| Some(team.team_id) == pick.team_on_turn);
        let who = on_turn
            .and_then(|team| team.captain_id.as_deref())
            .map(|captain| member_label(captain, &tournament.players, Some(pick)))
            .unwrap_or_else(|| "Der nächste Captain".to_string());
        lines.push(format!(
            "Pick {shown_turn} von {}: {who} ist dran.",
            pick.total_turns.max(0)
        ));
        if let Some(unix) = timestamp(pick.deadline.as_deref()) {
            lines.push(format!(
                "Zeit bis <t:{unix}:T> (<t:{unix}:R>). Danach wählt das System automatisch."
            ));
        }
    } else {
        lines.push("Der Captain-Pick ist abgeschlossen.".to_string());
    }
    let mut components = vec![text(lines.join("\n")), separator()];
    let mut buttons = Vec::new();
    let team_blocks = pick_team_blocks(pick, &tournament.players);
    let team_budget = team_blocks
        .iter()
        .map(|entry| entry.chars().count() + 2)
        .sum::<usize>()
        .min(MAX_TEXT);
    if active && !pick.pool.is_empty() {
        let pool: Vec<String> = pick
            .pool
            .iter()
            .take(MAX_PICK_LISTED)
            .map(|player| {
                let rank = player
                    .rank_label
                    .as_deref()
                    .filter(|rank| !rank.trim().is_empty())
                    .map(|rank| format!(" · {}", escape(&truncate(rank, 30))))
                    .unwrap_or_default();
                format!(
                    "{}{rank}",
                    person(&player.discord_id, player.display_name.as_deref())
                )
            })
            .collect();
        let mut pool_text = format!("**Noch frei ({})**\n{}", pick.pool.len(), pool.join("\n"));
        if pick.pool.len() > MAX_PICK_LISTED {
            pool_text.push_str(&format!(
                "\n… und {} weitere",
                pick.pool.len() - MAX_PICK_LISTED
            ));
        }
        components.push(separator());
        components.push(text(pool_text));
        let options = budgeted_options(
            pick,
            remaining_text(&components).saturating_sub(TAIL_RESERVE + team_budget),
        );
        let hidden = pick_options(pick).len().saturating_sub(options.len());
        components.extend(pick_selects(tournament, pick, &options));
        if hidden > 0 {
            components.push(text(format!(
                "{hidden} weitere Spieler findest du über „{BROWSE_LABEL}“."
            )));
            buttons.push(button(
                format!("pug:pickmenu:{}:{}", tournament.id, pick.turn_index),
                BROWSE_LABEL,
                2,
            ));
        }
    }
    let web_url = tournament.web_url.as_deref().and_then(public_url);
    let has_link = web_url.is_some();
    if let Some(url) = web_url {
        buttons.push(link_button(url, "Zur Turnierseite"));
    }
    if !buttons.is_empty() {
        components.push(row(buttons));
    }
    components.push(text(marker(Slot::CaptainPick, tournament.id)));
    let (roster, _) = packed_lines(
        &team_blocks,
        team_blocks.len(),
        remaining_text(&components),
        "\n\n",
        |remaining| roster_overflow(remaining, has_link, false),
    );
    components.splice(2..2, roster);
    Some(Rendered::new(components, active))
}

fn team_block(team: &Team, players: &[Player], pick: Option<&CaptainPick>) -> String {
    let name = team
        .name
        .as_deref()
        .map(|name| escape(&truncate(name, 60)))
        .unwrap_or_else(|| format!("Team {}", team.team_id));
    let members: Vec<String> = team
        .members
        .iter()
        .map(|member| member_label(member, players, pick))
        .collect();
    let members = if members.is_empty() {
        "noch niemand".to_string()
    } else {
        members.join(", ")
    };
    format!("**{name}**\n{members}")
}

fn mention_id(member: &str) -> Option<u64> {
    member.trim().parse::<u64>().ok().filter(|id| *id > 0)
}

pub fn inactive_teams(tournament: &Tournament) -> Rendered {
    let name = escape(&truncate(&tournament.name, 80));
    let reason = if tournament.phase == "cancelled" {
        "Das Turnier wurde abgesagt."
    } else {
        "Die bisherige Teamaufstellung gilt nicht mehr."
    };
    Rendered::new(
        vec![
            text(format!("## Teams für {name}\n{reason}")),
            text(marker(Slot::Teams, tournament.id)),
        ],
        false,
    )
}

pub fn retired_teams(tournament_id: i64) -> Rendered {
    Rendered::new(
        vec![
            text("## Teams\nDieses Turnier ist nicht mehr verfügbar. Die Teamaufstellung gilt nicht mehr.".to_string()),
            text(marker(Slot::Teams, tournament_id)),
        ],
        false,
    )
}

pub fn teams(tournament: &Tournament) -> Option<Rendered> {
    if tournament.teams.is_empty()
        || !matches!(
            tournament.phase.as_str(),
            "teams_ready" | "playing" | "finished"
        )
    {
        return None;
    }
    let mut lines = vec![format!(
        "## Teams für {}",
        escape(&truncate(&tournament.name, 80))
    )];
    lines.push(format!("Start: {}", when(tournament.start_at.as_deref())));
    let status = match tournament.match_state.as_ref() {
        Some(state) if tournament.phase == "finished" => {
            let winner = state.winner_team_id.and_then(|winner| {
                tournament
                    .teams
                    .iter()
                    .find(|team| team.team_id == winner)
                    .map(|team| {
                        team.name
                            .as_deref()
                            .map(|name| escape(&truncate(name, 60)))
                            .unwrap_or_else(|| format!("Team {}", team.team_id))
                    })
            });
            match winner {
                Some(name) => format!("Beendet. Sieger: **{name}**"),
                None => "Beendet.".to_string(),
            }
        }
        _ => phase_label(&tournament.phase).to_string(),
    };
    lines.push(status);
    let blocks: Vec<String> = tournament
        .teams
        .iter()
        .map(|team| team_block(team, &tournament.players, tournament.captain_pick.as_ref()))
        .collect();
    let mut components = vec![text(lines.join("\n")), separator()];
    let web_url = tournament.web_url.as_deref().and_then(public_url);
    let has_link = web_url.is_some();
    if let Some(url) = web_url {
        components.push(row(vec![link_button(url, "Zur Turnierseite")]));
    }
    components.push(text(marker(Slot::Teams, tournament.id)));
    let mut mentioned = HashSet::new();
    let max_teams = tournament
        .teams
        .iter()
        .take_while(|team| {
            mentioned.extend(team.members.iter().filter_map(|member| mention_id(member)));
            mentioned.len() <= MAX_PING_USERS
        })
        .count();
    let (roster, shown) = packed_lines(
        &blocks,
        max_teams,
        remaining_text(&components),
        "\n\n",
        |remaining| roster_overflow(remaining, has_link, true),
    );
    components.splice(2..2, roster);
    let mut rendered = Rendered::new(
        components,
        matches!(tournament.phase.as_str(), "teams_ready" | "playing"),
    );
    let mut shown_members = HashSet::new();
    rendered.ping_users = tournament
        .teams
        .iter()
        .take(shown)
        .flat_map(|team| team.members.iter())
        .filter_map(|member| mention_id(member))
        .filter(|id| shown_members.insert(*id))
        .map(|id| id.to_string())
        .collect();
    Some(rendered)
}

pub fn contains_marker(message: &Value, marker: &str) -> bool {
    match message {
        Value::String(text) => text.lines().any(|line| line.trim() == marker),
        Value::Array(items) => items.iter().any(|item| contains_marker(item, marker)),
        Value::Object(map) => map
            .iter()
            .filter(|(key, _)| matches!(key.as_str(), "content" | "components"))
            .any(|(_, value)| contains_marker(value, marker)),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PickPage {
    pub content: String,
    pub components: Value,
}

pub fn pick_page(
    tournament: &Tournament,
    actor_id: u64,
    turn_index: i64,
    page: usize,
) -> Result<PickPage, String> {
    let pick = tournament
        .captain_pick
        .as_ref()
        .filter(|_| tournament.actions.pick && !tournament.terminal)
        .ok_or_else(|| "Der Captain-Pick ist schon abgeschlossen.".to_string())?;
    if pick.turn_index != turn_index {
        return Err(
            "Diese Auswahl ist veraltet. Die Auswahl im Kanal wird gerade aktualisiert."
                .to_string(),
        );
    }
    let captain = pick
        .teams
        .iter()
        .find(|team| Some(team.team_id) == pick.team_on_turn)
        .and_then(|team| team.captain_id.as_deref())
        .map(str::trim);
    if captain != Some(actor_id.to_string().as_str()) {
        return Err("Gerade ist ein anderer Captain am Zug.".to_string());
    }
    let options = pick_options(pick);
    let pages = options.len().div_ceil(MAX_SELECT_OPTIONS);
    if pages == 0 {
        return Err("Es ist kein Spieler mehr frei.".to_string());
    }
    let page = page.min(pages - 1);
    let first = page * MAX_SELECT_OPTIONS;
    let shown = &options[first..options.len().min(first + MAX_SELECT_OPTIONS)];
    let mut rows = vec![row(vec![json!({
        "type": 3,
        "custom_id": format!("pug:pick:{}:{}:p{page}", tournament.id, pick.turn_index),
        "placeholder": format!(
            "Spieler wählen ({} bis {} von {})",
            first + 1,
            first + shown.len(),
            options.len()
        ),
        "min_values": 1,
        "max_values": 1,
        "options": shown,
    })])];
    if pages > 1 {
        let nav = |target: usize, label: &str, disabled: bool| {
            let mut nav = button(
                format!(
                    "pug:pickpage:{}:{}:{target}",
                    tournament.id, pick.turn_index
                ),
                label,
                2,
            );
            nav["disabled"] = json!(disabled);
            nav
        };
        rows.push(row(vec![
            nav(page.saturating_sub(1), "Zurück", page == 0),
            nav((page + 1).min(pages - 1), "Weiter", page + 1 == pages),
        ]));
    }
    Ok(PickPage {
        content: format!(
            "Seite {} von {pages}: Wähle einen Spieler für dein Team.",
            page + 1
        ),
        components: Value::Array(rows),
    })
}
