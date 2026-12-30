use std::sync::Arc;

use chrono::{DateTime, Datelike, LocalResult, NaiveDate, NaiveTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Europe::Berlin;
use dl_discord::{BridgeInteraction, BridgeReply, InteractionHandler, ModalField, ModalSpec};
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::api::{ApiError, DecisionResult, Preset, PugClient, PugRequest};
use super::render::{escape, mention, pick_page, player_ref, truncate};

pub const PREFIX: &str = "pug:";
pub const COMMAND: &str = "pug anfragen";
const FIELD_DATE: &str = "datum";
const FIELD_TIME: &str = "uhrzeit";
const FIELD_REASON: &str = "grund";
const WRITE_UNKNOWN_MESSAGE: &str = "Die Turnierverwaltung hat nicht eindeutig geantwortet. Es ist unklar, ob das gespeichert wurde. Bitte schau erst im PUG-Kanal nach, bevor du es noch einmal versuchst.";
const NOT_WRITTEN_MESSAGE: &str =
    "Das hat gerade nicht geklappt. Es wurde nichts gespeichert. Bitte versuch es später noch einmal.";

pub struct PugHandler {
    pub client: PugClient,
    pub wake: Arc<Notify>,
}

#[async_trait::async_trait]
impl InteractionHandler for PugHandler {
    async fn handle(&self, interaction: BridgeInteraction) -> BridgeReply {
        if interaction.custom_id.is_empty() {
            return self.preset_menu().await;
        }
        let parts: Vec<&str> = interaction.custom_id.split(':').collect();
        match parts.as_slice() {
            ["pug", "preset"] => time_modal(&interaction),
            ["pug", "time", preset] => self.request(&interaction, preset).await,
            ["pug", "req", "approve", id] => self.decide(&interaction, id, true, None).await,
            ["pug", "req", "decline", id] => decline_modal(id),
            ["pug", "req", "reason", id] => {
                let reason = option_text(&interaction, FIELD_REASON);
                let reason = (!reason.is_empty()).then_some(reason);
                self.decide(&interaction, id, false, reason).await
            }
            ["pug", "t", action, id] => self.act(&interaction, action, id).await,
            ["pug", "pick", id, turn, _chunk] => self.pick(&interaction, id, turn).await,
            ["pug", "pickmenu", id, turn] => {
                self.pick_menu(&interaction, id, turn, "0", false).await
            }
            ["pug", "pickpage", id, turn, page] => {
                self.pick_menu(&interaction, id, turn, page, true).await
            }
            _ => BridgeReply::ephemeral_text("Diese Schaltfläche ist veraltet."),
        }
    }
}

impl PugHandler {
    async fn preset_menu(&self) -> BridgeReply {
        match self.client.presets().await {
            Ok(presets) => preset_menu_reply(&presets),
            Err(error) => failure("presets", &error),
        }
    }

    async fn request(&self, interaction: &BridgeInteraction, preset: &str) -> BridgeReply {
        let Ok(preset_id) = preset.parse::<i64>() else {
            return BridgeReply::ephemeral_text("Diese Vorlage gibt es nicht mehr.");
        };
        let start = match parse_start(
            &option_text(interaction, FIELD_DATE),
            &option_text(interaction, FIELD_TIME),
            Utc::now(),
        ) {
            Ok(start) => start,
            Err(message) => return BridgeReply::ephemeral_text(message),
        };
        let start_at = start.to_rfc3339_opts(SecondsFormat::Secs, true);
        match self
            .client
            .create_request(
                interaction.user_id,
                &actor_name(interaction),
                preset_id,
                &start_at,
            )
            .await
        {
            Ok(created) => {
                self.wake.notify_one();
                let unix = start.timestamp();
                if created.created {
                    BridgeReply::ephemeral_text(format!(
                        "Deine Anfrage für <t:{unix}:F> ist bei der Orga. Du siehst die Entscheidung in <#{}>.",
                        super::render::MIRROR_CHANNEL_ID
                    ))
                } else {
                    BridgeReply::ephemeral_text(format!(
                        "Für <t:{unix}:F> liegt schon eine Anfrage von dir vor."
                    ))
                }
            }
            Err(error) => self.write_failure("request", &error),
        }
    }

    async fn decide(
        &self,
        interaction: &BridgeInteraction,
        id: &str,
        approve: bool,
        reason: Option<String>,
    ) -> BridgeReply {
        let Ok(request_id) = id.parse::<i64>() else {
            return BridgeReply::ephemeral_text("Diese Anfrage gibt es nicht mehr.");
        };
        let result = self
            .client
            .decide(
                request_id,
                interaction.user_id,
                &interaction.role_ids,
                approve,
                reason.clone(),
            )
            .await;
        match result {
            Ok(DecisionResult { request }) => {
                self.wake.notify_one();
                let text = decided_text(&request, interaction.user_id, approve, reason.as_deref());
                BridgeReply::ephemeral_text(text)
            }
            Err(error) => {
                if error.code == "already_decided" || error.code == "closed" {
                    self.wake.notify_one();
                }
                self.write_failure("decision", &error)
            }
        }
    }

    fn write_failure(&self, operation: &str, error: &ApiError) -> BridgeReply {
        let mut reply = failure(operation, error);
        if error.write_outcome_unknown() {
            self.wake.notify_one();
            reply.content = Some(WRITE_UNKNOWN_MESSAGE.to_string());
        } else if error.category() != "business_rejection" {
            reply.content = Some(NOT_WRITTEN_MESSAGE.to_string());
        }
        reply
    }

    async fn act(&self, interaction: &BridgeInteraction, action: &str, id: &str) -> BridgeReply {
        let (Some(done), Ok(tournament_id)) = (action_done_text(action), id.parse::<i64>()) else {
            return BridgeReply::ephemeral_text("Diese Schaltfläche ist veraltet.");
        };
        let mut body = json!({
            "actor_id": interaction.user_id.to_string(),
            "action": action,
        });
        if action == "signup" {
            body["actor_name"] = json!(actor_name(interaction));
        }
        let result = self.client.act(tournament_id, &body).await;
        self.wake.notify_one();
        match result {
            Ok(_) => BridgeReply::ephemeral_text(done),
            Err(error) => self.write_failure("player_action", &error),
        }
    }

    async fn pick_menu(
        &self,
        interaction: &BridgeInteraction,
        id: &str,
        turn: &str,
        page: &str,
        in_place: bool,
    ) -> BridgeReply {
        let (Ok(tournament_id), Ok(turn_index), Ok(page)) = (
            id.parse::<i64>(),
            turn.parse::<i64>(),
            page.parse::<usize>(),
        ) else {
            return BridgeReply::ephemeral_text("Diese Auswahl ist veraltet.");
        };
        let tournament = match self.client.tournament(tournament_id).await {
            Ok(Some(tournament)) => tournament,
            Ok(None) => {
                return browse_reply(
                    "Dieses Turnier ist nicht mehr im Captain-Pick.".to_string(),
                    json!([]),
                    in_place,
                )
            }
            Err(error) => return failure("pick_page", &error),
        };
        match pick_page(&tournament, interaction.user_id, turn_index, page) {
            Ok(page) => browse_reply(page.content, page.components, in_place),
            Err(message) => browse_reply(message, json!([]), in_place),
        }
    }

    async fn pick(&self, interaction: &BridgeInteraction, id: &str, turn: &str) -> BridgeReply {
        let (Ok(tournament_id), Ok(turn_index)) = (id.parse::<i64>(), turn.parse::<i64>()) else {
            return BridgeReply::ephemeral_text("Diese Auswahl ist veraltet.");
        };
        let Some(player) = interaction
            .values
            .first()
            .filter(|value| player_ref(value).is_some())
            .cloned()
        else {
            return BridgeReply::ephemeral_text("Bitte wähle einen Spieler aus.");
        };
        let body = json!({
            "actor_id": interaction.user_id.to_string(),
            "action": "pick",
            "player_id": player,
            "turn_index": turn_index,
        });
        let result = self.client.act(tournament_id, &body).await;
        self.wake.notify_one();
        match result {
            Ok(_) => BridgeReply::ephemeral_text(
                mention(&player)
                    .map(|member| format!("Gewählt: {member}"))
                    .unwrap_or_else(|| "Gewählt.".to_string()),
            ),
            Err(error) if error.is_turn_conflict() => BridgeReply::ephemeral_text(format!(
                "{} Die Auswahl im Kanal wird gerade aktualisiert.",
                error.user_message()
            )),
            Err(error) => self.write_failure("pick", &error),
        }
    }
}

fn decided_text(request: &PugRequest, user_id: u64, approve: bool, reason: Option<&str>) -> String {
    let own = request.decided_by.as_deref() == Some(user_id.to_string().as_str());
    let reason_lost = reason.is_some() && request.decline_reason.as_deref() != reason;
    let done = match (own && !reason_lost, approve) {
        (true, true) => return "Freigegeben. Die Anmeldung erscheint gleich im Kanal.".to_string(),
        (true, false) => return "Abgelehnt. Die Anfrage ist aktualisiert.".to_string(),
        (false, true) => "freigegeben.",
        (false, false) if reason_lost => "abgelehnt. Deine Begründung wurde nicht gespeichert.",
        (false, false) => "abgelehnt.",
    };
    let actor = request.decided_by.as_deref().and_then(mention);
    let actor = actor.unwrap_or_else(|| "jemand anderem".to_string());
    format!("Diese Anfrage wurde schon von {actor} {done}")
}

fn browse_reply(content: String, components: Value, in_place: bool) -> BridgeReply {
    BridgeReply {
        content: Some(content),
        components: Some(components),
        ephemeral: !in_place,
        update_message: in_place,
        allowed_mentions: Some(json!({ "parse": [] })),
        ..BridgeReply::default()
    }
}

fn actor_name(interaction: &BridgeInteraction) -> String {
    [&interaction.author_display_name, &interaction.author_name]
        .into_iter()
        .map(|name| name.trim())
        .find(|name| !name.is_empty())
        .map(|name| truncate(name, 80))
        .unwrap_or_else(|| interaction.user_id.to_string())
}

fn action_done_text(action: &str) -> Option<&'static str> {
    match action {
        "signup" => Some("Du bist angemeldet."),
        "withdraw" => Some("Du bist abgemeldet."),
        "checkin" => Some("Du bist eingecheckt."),
        _ => None,
    }
}

fn failure(operation: &str, error: &ApiError) -> BridgeReply {
    if error.category() != "business_rejection" {
        tracing::warn!(operation, %error, "PUG-Aktion an der Turnier-API gescheitert");
    }
    let mut reply = BridgeReply::ephemeral_text(error.user_message());
    reply.allowed_mentions = Some(json!({ "parse": [] }));
    reply
}

pub fn preset_menu_reply(presets: &[Preset]) -> BridgeReply {
    if presets.is_empty() {
        return BridgeReply::ephemeral_text(
            "Gerade kann kein PUG angefragt werden. Schau später noch einmal vorbei.",
        );
    }
    let options: Vec<Value> = presets
        .iter()
        .take(25)
        .map(|preset| {
            let name = preset.name.trim();
            let label = if name.is_empty() {
                format!("Vorlage {}", preset.id)
            } else {
                truncate(name, 100)
            };
            let mut option = json!({
                "label": label,
                "value": preset.id.to_string(),
            });
            let mut details = Vec::new();
            if let Some(size) = preset.team_size.filter(|size| *size > 0) {
                details.push(format!("{size}v{size}"));
            }
            if preset.require_steam_link {
                details.push("Steam-Verknüpfung nötig".to_string());
            }
            if let Some(rank) = preset
                .min_rank_label
                .as_deref()
                .filter(|rank| !rank.trim().is_empty())
            {
                details.push(format!("ab {}", rank.trim()));
            }
            if let Some(description) = preset
                .description
                .as_deref()
                .filter(|text| !text.trim().is_empty())
            {
                details.push(description.trim().to_string());
            }
            if !details.is_empty() {
                option["description"] = json!(truncate(&details.join(" · "), 100));
            }
            option
        })
        .collect();
    BridgeReply {
        content: Some("Welches PUG möchtest du anfragen?".to_string()),
        components: Some(json!([{
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "pug:preset",
                "placeholder": "Vorlage wählen",
                "min_values": 1,
                "max_values": 1,
                "options": options,
            }]
        }])),
        ephemeral: true,
        allowed_mentions: Some(json!({ "parse": [] })),
        ..BridgeReply::default()
    }
}

fn time_modal(interaction: &BridgeInteraction) -> BridgeReply {
    let Some(preset_id) = interaction
        .values
        .first()
        .and_then(|value| value.parse::<i64>().ok())
    else {
        return BridgeReply::ephemeral_text("Bitte wähle eine Vorlage aus.");
    };
    BridgeReply {
        modal: Some(ModalSpec {
            custom_id: format!("pug:time:{preset_id}"),
            title: "PUG anfragen".to_string(),
            fields: vec![
                ModalField {
                    custom_id: FIELD_DATE.to_string(),
                    label: "Datum (TT.MM. oder TT.MM.JJJJ)".to_string(),
                    placeholder: "05.12.".to_string(),
                    value: None,
                    required: true,
                    min_length: 3,
                    max_length: 10,
                    paragraph: false,
                },
                ModalField {
                    custom_id: FIELD_TIME.to_string(),
                    label: "Uhrzeit (deutsche Zeit)".to_string(),
                    placeholder: "20:00".to_string(),
                    value: None,
                    required: true,
                    min_length: 1,
                    max_length: 5,
                    paragraph: false,
                },
            ],
        }),
        ..BridgeReply::default()
    }
}

fn decline_modal(id: &str) -> BridgeReply {
    let Ok(request_id) = id.parse::<i64>() else {
        return BridgeReply::ephemeral_text("Diese Anfrage gibt es nicht mehr.");
    };
    BridgeReply {
        modal: Some(ModalSpec {
            custom_id: format!("pug:req:reason:{request_id}"),
            title: "PUG-Anfrage ablehnen".to_string(),
            fields: vec![ModalField {
                custom_id: FIELD_REASON.to_string(),
                label: "Grund (optional, sieht der ganze Kanal)".to_string(),
                placeholder: "Zum Beispiel: An dem Abend läuft schon ein Turnier.".to_string(),
                value: None,
                required: false,
                min_length: 0,
                max_length: 500,
                paragraph: true,
            }],
        }),
        ..BridgeReply::default()
    }
}

fn option_text(interaction: &BridgeInteraction, key: &str) -> String {
    interaction
        .options
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn parse_date(raw: &str, now: DateTime<Utc>) -> Option<NaiveDate> {
    let parts: Vec<&str> = raw
        .trim()
        .trim_end_matches('.')
        .split('.')
        .map(str::trim)
        .collect();
    let day = parts.first()?.parse::<u32>().ok()?;
    let month = parts.get(1)?.parse::<u32>().ok()?;
    let today = now.with_timezone(&Berlin).date_naive();
    match parts.get(2) {
        Some(year) if parts.len() == 3 => {
            let year = year.parse::<i32>().ok()?;
            let year = if year < 100 { 2000 + year } else { year };
            NaiveDate::from_ymd_opt(year, month, day)
        }
        None => {
            let this_year = NaiveDate::from_ymd_opt(today.year(), month, day)?;
            if this_year < today {
                NaiveDate::from_ymd_opt(today.year() + 1, month, day)
            } else {
                Some(this_year)
            }
        }
        _ => None,
    }
}

fn parse_time(raw: &str) -> Option<NaiveTime> {
    let cleaned = raw.trim().trim_end_matches("Uhr").trim().replace('.', ":");
    let mut parts = cleaned.split(':');
    let hour = parts.next()?.trim().parse::<u32>().ok()?;
    let minute = match parts.next() {
        Some(minute) => minute.trim().parse::<u32>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    NaiveTime::from_hms_opt(hour, minute, 0)
}

pub fn parse_start(date: &str, time: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let Some(day) = parse_date(date, now) else {
        return Err(format!(
            "Das Datum „{}“ verstehe ich nicht. Bitte so eingeben: 05.12. oder 05.12.2026",
            escape(&truncate(date, 20))
        ));
    };
    let Some(clock) = parse_time(time) else {
        return Err(format!(
            "Die Uhrzeit „{}“ verstehe ich nicht. Bitte so eingeben: 20:00",
            escape(&truncate(time, 20))
        ));
    };
    let local =
        match Berlin.from_local_datetime(&day.and_time(clock)) {
            LocalResult::Single(value) => value,
            LocalResult::Ambiguous(earliest, _) => earliest,
            LocalResult::None => return Err(
                "Diese Uhrzeit gibt es wegen der Zeitumstellung nicht. Bitte wähle eine andere."
                    .to_string(),
            ),
        };
    let start = local.with_timezone(&Utc);
    if start <= now {
        return Err("Dieser Zeitpunkt liegt in der Vergangenheit.".to_string());
    }
    Ok(start)
}
