use super::env;
use super::Shared;
use crate::journeyglue;
use crate::onboardglue;
use anyhow::Context;
use dl_core::ranks;
use dl_core::ranks::Rank;
use dl_core::runtime_config::lookup as operating_value;
use dl_discord::DiscordAdapter;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use serenity::all::GuildId;
use serenity::all::UserId;
use std::sync::Arc;

pub(crate) fn build_analyzer(shared: &Shared) -> Arc<dl_activity::analyzer::ActivityAnalyzer> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    // Aktivitäts-Analyzer (5) — auch Co-Spieler-Quelle für den Router
    dl_activity::analyzer::ActivityAnalyzer::new(
        central_pool.clone(),
        Arc::new(dl_activity::glue::CacheVoiceGroups {
            adapter: adapter.clone(),
        }),
    )
}

pub(crate) fn start_survey_pulse(
    shared: &Shared,
    router: &mut dl_discord::InteractionRouter,
    concierge_config: &dl_community::concierge::ConciergeConfig,
) -> anyhow::Result<(
    tokio::task::JoinHandle<()>,
    Option<tokio::task::JoinHandle<()>>,
)> {
    let Shared {
        adapter,
        central_pool,
        ..
    } = shared;
    // Community-Puls: Interactions bleiben für bereits versandte DMs aktiv;
    // nur die Wellen-Planung läuft hinter dem Opt-in-Flag.
    let survey_pulse_config = dl_activity::survey_pulse::SurveyPulseConfig::from_lookup(env);
    let survey_pulse_handler =
        dl_activity::survey_pulse::SurveyPulseHandler::new(central_pool.clone());
    dl_activity::survey_pulse::register(router, survey_pulse_handler);

    // Outbox-Zustellung: eigener Lebenszyklus, läuft immer und an keinem Flag.
    // Zugestellt wird ausschließlich, wofür hier ein Handler registriert ist —
    // alles andere bleibt pending und wird pro Zyklus gezählt gemeldet.
    let _outbox_dispatcher = dl_activity::outbox::spawn(
        dl_activity::outbox::OutboxDispatcher::new(central_pool.clone()).register(
            dl_activity::survey_pulse::SURVEY_PULSE_ACTION_TYPE,
            dl_activity::survey_pulse::SurveyPulseOutboxHandler::new(adapter.clone()),
        ),
    );

    let _survey_pulse = if survey_pulse_config.enabled {
        let guild_id = i64::try_from(concierge_config.main_guild_id)
            .context("SURVEY_PULSE: Guild-ID außerhalb des BIGINT-Bereichs")?;
        tracing::info!(
            interval_days = survey_pulse_config.interval_days,
            "Umfragen-Puls-Wellen aktiviert"
        );
        Some(dl_activity::survey_pulse::spawn_scheduler(
            central_pool.clone(),
            guild_id,
            survey_pulse_config,
        ))
    } else {
        tracing::info!("Umfragen-Puls-Wellen deaktiviert, Outbox-Zustellung läuft weiter");
        None
    };
    Ok((_outbox_dispatcher, _survey_pulse))
}

pub(crate) fn start_player_search(shared: &Shared) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    // Player-Finder (5): portiert, aber per Flag deaktiviert (Redesign geplant)
    if dl_activity::player_finder::enabled(operating_value) {
        let _finder = dl_activity::player_finder::PlayerFinder::new(central_pool.clone());
        tracing::warn!(
            "PLAYER_FINDER_ENABLED=1 gesetzt — Kern portiert, Message-Flow folgt mit dem Redesign"
        );
    } else {
        tracing::info!("Player-Finder deaktiviert (PLAYER_FINDER_ENABLED nicht gesetzt)");
    }

    match dl_activity::lfg_freetext::config_from_lookup(env) {
        Ok(None) => {
            tracing::info!("LFG-Freitext deaktiviert (DL_LFG_FREITEXT_ENABLED nicht gesetzt)")
        }
        Err(error) => {
            tracing::warn!(%error, "LFG-Freitext deaktiviert: ungueltige Konfiguration")
        }
        Ok(Some(config)) => match dl_ai::LlmProviderConfig::from_env(env) {
            Err(error) => {
                tracing::warn!(%error, "LFG-Freitext deaktiviert: LLM-Konfiguration ungueltig")
            }
            Ok(provider_config) => {
                match provider_config.build_provider_for_env(dl_ai::LlmUseCase::LfgFreitext, env) {
                    Err(error) => {
                        tracing::warn!(%error, "LFG-Freitext deaktiviert: LLM-Provider nicht verfuegbar")
                    }
                    Ok(provider) => {
                        let channel_id = config.channel_id;
                        let handler = dl_activity::lfg_freetext::FreetextLfg::new(
                            config,
                            central_pool.clone(),
                            provider,
                            Arc::new(LfgFreetextGlue {
                                adapter: adapter.clone(),
                            }),
                        );
                        let _lfg_freetext = dl_activity::lfg_freetext::spawn(handler, dispatcher);
                        tracing::info!(channel_id, "LFG-Freitext aktiviert");
                    }
                }
            }
        },
    }
}

pub(crate) fn start_analyzer(activity: &Arc<dl_activity::analyzer::ActivityAnalyzer>) {
    // Aktivitäts-Analyzer (5): Loops starten (Instanz oben gebaut)
    dl_activity::analyzer::spawn(activity.clone());
}

pub(crate) fn start_member_tracking(shared: &Shared) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    dl_activity::analyzer::spawn_member_events(central_pool.clone(), dispatcher);
    // Der Task wartet intern auf READY + Cache-Guilds und retryt leere
    // Member-Snapshots, statt nach einem fixen Startup-Fenster aufzugeben.
    dl_activity::analyzer::spawn_member_backfill(
        central_pool.clone(),
        Arc::new(ActivityBackfillGlue {
            adapter: adapter.clone(),
        }),
    );
    dl_activity::analyzer::spawn_message_activity(central_pool.clone(), dispatcher);
    let _journey_ingestion =
        dl_activity::journey::spawn_ingestion(central_pool.clone(), dispatcher);
    let _journey_retention = dl_activity::journey::spawn_retention(central_pool.clone());
    spawn_message_archive(central_pool.clone(), adapter.http.clone(), dispatcher);
}

pub(crate) fn start_journey_events(shared: &Shared) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let _journey_role_events = journeyglue::spawn_role_events(central_pool.clone(), dispatcher);
    let _journey_native_onboarding_completed = journeyglue::spawn_native_onboarding_completed(
        central_pool.clone(),
        adapter.clone(),
        dispatcher,
        onboardglue::MAIN_GUILD_ID,
    );
}

pub(crate) async fn start_statistics(
    shared: &Shared,
    tag_service: &Arc<dl_community::tags::TagService>,
) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    let _journey_tag_events = journeyglue::spawn_tag_events(
        central_pool.clone(),
        tag_service.clone(),
        onboardglue::MAIN_GUILD_ID,
    );
    // Text-Gamification (5): Konversations-Punkte → text_stats (speist das
    // öffentliche Text-Leaderboard) + 60-s-Flush-Loop.
    let text_sessions = Arc::new(dl_activity::text_stats::TextSessions::new(
        central_pool.clone(),
    ));
    if let Err(err) = text_sessions.ensure_schema().await {
        tracing::warn!(%err, "text_stats-Schema konnte nicht angelegt werden");
    }
    dl_activity::text_stats::spawn_text_stats(text_sessions, dispatcher);
    // Aktivitäts-/Text-Statistik-Befehle als Prefix-Listener:
    // !useranalysis/!ua/!analyze, !myactivity, !tleaderboard/!tlb/!texttop,
    // !messagestats/!msgstats, !serverstats (nur Letzteres admin-gegated).
    let activity_stats = dl_activity::stats_cmd::ActivityStatsCommands::new(
        central_pool.clone(),
        Arc::new(dl_activity::glue::StatsNames {
            adapter: adapter.clone(),
        }),
    );
    dl_activity::stats_cmd::spawn_command(activity_stats, dispatcher, adapter.clone());
}

pub(crate) fn start_lfg_responder(shared: &Shared, lfg_cutover_active: bool) {
    let Shared {
        adapter,
        central_pool,
        dispatcher,
        ..
    } = shared;
    // LFG-Lobby-Finder (5): Antworten im alten Suche-Kanal bis zum Forum-Cutover.
    if legacy_lfg_responder_enabled(lfg_cutover_active) {
        let lfg_responder = dl_activity::lfg::LfgResponder::new(
            central_pool.clone(),
            Arc::new(LfgGlue {
                adapter: adapter.clone(),
            }),
        );
        dl_activity::lfg::spawn_responder(lfg_responder, dispatcher);
    } else {
        tracing::info!("Alter LFG-Text-Responder wegen DL_LFG_FORUM_CUTOVER deaktiviert");
    }
}

fn spawn_message_archive(
    pool: sqlx::PgPool,
    http: Arc<serenity::http::Http>,
    dispatcher: &dl_discord::Dispatcher,
) {
    let keyring = dl_activity::message_archive::ArchiveKeyring::from_lookup(|name| {
        dl_core::token_snapshot::value(name).map(str::to_owned)
    });
    match keyring {
        Ok(Some(keyring)) => {
            let keyring = Arc::new(keyring);
            tracing::info!(key_id = keyring.current_key_id(), "Nachrichtenarchiv aktiv");
            dl_activity::message_archive::install_keyring(keyring.clone());
            dl_activity::message_archive::spawn_live(
                pool.clone(),
                keyring.clone(),
                dispatcher,
                onboardglue::MAIN_GUILD_ID,
            );
            dl_activity::message_archive::spawn_backfill(
                pool,
                http,
                keyring,
                onboardglue::MAIN_GUILD_ID,
            );
        }
        Ok(None) => {
            tracing::warn!("Nachrichtenarchiv inaktiv: kein MESSAGE_ARCHIVE_KEY_V<n> gesetzt")
        }
        Err(err) => tracing::error!(%err, "Nachrichtenarchiv inaktiv: Schlüssel ungültig"),
    }
}

pub(super) fn legacy_lfg_responder_enabled(lfg_cutover_active: bool) -> bool {
    !lfg_cutover_active
}

pub struct LfgFreetextGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn lfg_freetext_question_body(message_id: u64, text: &str) -> Map<String, Value> {
    let mut body = Map::new();
    body.insert("content".into(), json!(text));
    body.insert(
        "message_reference".into(),
        json!({ "message_id": message_id.to_string() }),
    );
    body.insert(
        "allowed_mentions".into(),
        json!({ "parse": [], "replied_user": false }),
    );
    body
}

#[async_trait::async_trait]
impl dl_activity::lfg_freetext::FreetextLfgPort for LfgFreetextGlue {
    async fn ask_start_window(
        &self,
        channel_id: u64,
        message_id: u64,
        text: &'static str,
    ) -> Result<(), String> {
        self.adapter
            .send_raw_bounded(channel_id, &lfg_freetext_question_body(message_id, text))
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

// ── LFG-Lobby-Finder-Anbindung ─────────────────────────────────────────────

pub struct LfgGlue {
    pub adapter: Arc<DiscordAdapter>,
}

const LFG_CATEGORIES: [(u64, &str); 4] = [
    (1289721245281292290, "Casual"),
    (1412804540994162789, "Ranked"),
    (1357422957017698478, "Street Brawl"),
    (1465839366634209361, "New Player"),
];

const LFG_STAGINGS: [u64; 3] = [
    1501089974093873232,
    1412804671432818890,
    1357422958544420944,
];

const JUICE_KAMMER_ID: u64 = 1493690350580138114;

const OFFTOPIC_NAME_SUBSTRING: &str = "off topic voice";

fn parse_subrank_role_name(role_name: &str) -> Option<(&'static Rank, i64)> {
    let mut parts = role_name.split_whitespace();
    let word = parts.next()?;
    let sub = parts
        .next()
        .and_then(|raw| raw.trim_end_matches('+').parse::<i64>().ok())
        .filter(|value| (1..=6).contains(value))?;
    if parts.next().is_some() {
        return None;
    }
    ranks::by_role_word(word).map(|rank| (rank, sub))
}

fn unverified_rank(role_id: u64, role_name: &str) -> Option<&'static Rank> {
    ranks::by_unverified_role(role_id).or_else(|| {
        let (prefix, rest) = role_name.trim().split_once(char::is_whitespace)?;
        prefix
            .eq_ignore_ascii_case("unverifiziert")
            .then(|| ranks::by_name(rest))
            .flatten()
    })
}

fn is_lfg_offtopic_channel(name: &str) -> bool {
    name.to_lowercase().contains(OFFTOPIC_NAME_SUBSTRING)
}

fn resolve_lane_label(
    channel_id: u64,
    name: &str,
    category_label: &str,
) -> dl_activity::lfg::LaneLabel {
    use dl_activity::lfg::LaneLabel;
    if channel_id == dl_voice::adaptive::NP_ANCHOR_CHANNEL_ID
        || name.starts_with(dl_voice::adaptive::NP_LANE_BASE_NAME)
    {
        return LaneLabel::NewPlayer;
    }
    match category_label {
        "Ranked" => LaneLabel::Ranked,
        "Street Brawl" => LaneLabel::StreetBrawl,
        "New Player" => LaneLabel::NewPlayer,
        _ => LaneLabel::Casual,
    }
}

fn visible_lfg_member_ids(members: &[(u64, bool)]) -> Vec<u64> {
    members
        .iter()
        .filter_map(|(user_id, is_bot)| (!*is_bot).then_some(*user_id))
        .collect()
}

fn rank_from_roles(roles: &[(u64, String)]) -> (String, i64, Option<i64>) {
    let best = roles
        .iter()
        .filter_map(|(role_id, name)| {
            parse_subrank_role_name(name)
                .or_else(|| unverified_rank(*role_id, name).map(|rank| (rank, 3)))
        })
        .max_by_key(|(rank, sub)| rank.tier * 10 + sub);
    match best {
        Some((rank, sub)) => (rank.name.to_string(), rank.tier, Some(sub)),
        None => ("Unbekannt".to_string(), 0, None),
    }
}

#[async_trait::async_trait]
impl dl_activity::lfg::LfgPort for LfgGlue {
    async fn scan_lanes(
        &self,
        guild_id: u64,
        co_player_ids: &[u64],
    ) -> Vec<dl_activity::lfg::LaneInfo> {
        use dl_activity::lfg::{LaneInfo, LaneLabel};
        let Some(guild) = self.adapter.cache().guild(GuildId::new(guild_id)) else {
            return Vec::new();
        };
        let co_set: std::collections::HashSet<u64> = co_player_ids.iter().copied().collect();
        let mut lanes = Vec::new();
        for channel in guild.channels.values() {
            if channel.kind != serenity::all::ChannelType::Voice {
                continue;
            }
            if is_lfg_offtopic_channel(&channel.name) {
                continue;
            }
            let Some((category_id, label)) = channel.parent_id.and_then(|parent| {
                LFG_CATEGORIES
                    .iter()
                    .find(|(id, _)| *id == parent.get())
                    .copied()
            }) else {
                continue;
            };
            let label = resolve_lane_label(channel.id.get(), &channel.name, label);
            let voice_members: Vec<(u64, bool)> = guild
                .voice_states
                .iter()
                .filter(|(_, vs)| vs.channel_id == Some(channel.id))
                .filter_map(|(user_id, _)| {
                    guild
                        .members
                        .get(user_id)
                        .map(|member| (user_id.get(), member.user.bot))
                })
                .collect();
            let member_ids = visible_lfg_member_ids(&voice_members);
            let mut ranks: Vec<i64> = Vec::new();
            let mut co_names: Vec<String> = Vec::new();
            for user_id in &member_ids {
                if let Some(member) = guild.members.get(&UserId::new(*user_id)) {
                    let roles: Vec<(u64, String)> = member
                        .roles
                        .iter()
                        .filter_map(|rid| {
                            guild
                                .roles
                                .get(rid)
                                .map(|r| (rid.get(), r.name.to_string()))
                        })
                        .collect();
                    let (_, value, _) = rank_from_roles(&roles);
                    if value > 0 {
                        ranks.push(value);
                    }
                    if co_set.contains(user_id) {
                        co_names.push(member.display_name().to_string());
                    }
                }
            }
            let member_count = member_ids.len();
            let mut avg = if ranks.is_empty() {
                0.0
            } else {
                ranks.iter().sum::<i64>() as f64 / ranks.len() as f64
            };
            let avg_label = if channel.id.get() == JUICE_KAMMER_ID {
                avg = 11.0;
                "Eternus".to_string()
            } else if avg == 0.0 {
                "Leer".to_string()
            } else {
                let tier = (avg.round() as i64).clamp(1, 11);
                ranks::by_tier(tier)
                    .map_or("Unbekannt", |rank| rank.name)
                    .to_string()
            };
            let mut limit = match channel.user_limit {
                Some(0) | None => 99,
                Some(value) => value as usize,
            };
            if label == LaneLabel::NewPlayer {
                limit = limit.min(6);
            }
            lanes.push(LaneInfo {
                channel_id: channel.id.get(),
                label,
                member_count,
                user_limit: limit,
                avg_rank_value: avg,
                co_players_present: co_names.len(),
                name: channel.name.to_string(),
                avg_rank_label: avg_label,
                category_id,
                position: channel.position as i64,
                is_staging: LFG_STAGINGS.contains(&channel.id.get()),
                co_player_names: co_names,
            });
        }
        lanes.sort_by_key(|lane| (lane.category_id, lane.position, lane.channel_id));
        lanes
    }

    async fn member_rank(&self, guild_id: u64, user_id: u64) -> (String, i64, Option<i64>) {
        let roles: Vec<(u64, String)> = self
            .adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.members.get(&UserId::new(user_id)).map(|m| {
                    m.roles
                        .iter()
                        .filter_map(|rid| g.roles.get(rid).map(|r| (rid.get(), r.name.to_string())))
                        .collect()
                })
            })
            .unwrap_or_default();
        rank_from_roles(&roles)
    }

    async fn member_in_voice(&self, guild_id: u64, user_id: u64) -> bool {
        self.adapter
            .cache()
            .guild(GuildId::new(guild_id))
            .and_then(|g| {
                g.voice_states
                    .get(&UserId::new(user_id))
                    .map(|vs| vs.channel_id.is_some())
            })
            .unwrap_or(false)
    }

    async fn post_embed(&self, channel_id: u64, embed: serde_json::Value) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("embeds".into(), json!([embed]));
        body.insert("allowed_mentions".into(), json!({ "parse": ["users"] }));
        self.adapter
            .send_raw_bounded(channel_id, &body)
            .await
            .map(|_| ())
    }

    async fn post_text(&self, channel_id: u64, content: &str) -> Result<(), String> {
        let mut body = serde_json::Map::new();
        body.insert("content".into(), json!(content));
        body.insert("allowed_mentions".into(), json!({ "parse": [] }));
        self.adapter
            .send_raw_bounded(channel_id, &body)
            .await
            .map(|_| ())
    }
}

pub struct ActivityBackfillGlue {
    pub adapter: Arc<DiscordAdapter>,
}

fn unix_to_db_ts(ts: i64) -> Option<String> {
    chrono::DateTime::from_timestamp(ts, 0).map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

#[async_trait::async_trait]
impl dl_activity::analyzer::MemberBackfillPort for ActivityBackfillGlue {
    async fn cache_ready(&self) -> bool {
        self.adapter
            .gateway_ready
            .load(std::sync::atomic::Ordering::Relaxed)
            && !self.adapter.scoped_guild_ids().is_empty()
    }

    async fn current_members(&self) -> Vec<dl_activity::analyzer::BackfillMember> {
        let mut out = Vec::new();
        for guild_id in self.adapter.scoped_guild_ids() {
            let Some(guild) = self.adapter.cache().guild(guild_id) else {
                continue;
            };
            for member in guild.members.values() {
                out.push(dl_activity::analyzer::BackfillMember {
                    guild_id: guild_id.get(),
                    user_id: member.user.id.get(),
                    display_name: member.display_name().to_string(),
                    joined_at: member
                        .joined_at
                        .and_then(|ts| unix_to_db_ts(ts.unix_timestamp())),
                    account_created_at: unix_to_db_ts(member.user.id.created_at().unix_timestamp()),
                    is_bot: member.user.bot,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::is_lfg_offtopic_channel;
    use super::lfg_freetext_question_body;
    use super::rank_from_roles;
    use super::resolve_lane_label;
    use super::visible_lfg_member_ids;
    use serde_json::json;

    #[test]
    fn np_lane_in_chill_wird_als_new_player_gelabelt() {
        use dl_activity::lfg::LaneLabel;

        assert_eq!(
            resolve_lane_label(999, "🆕Neue Spieler Lane 2", "Casual"),
            LaneLabel::NewPlayer
        );
        assert_eq!(
            resolve_lane_label(
                dl_voice::adaptive::NP_ANCHOR_CHANNEL_ID,
                "🆕Neue Spieler Lane",
                "Casual"
            ),
            LaneLabel::NewPlayer
        );
        assert_eq!(
            resolve_lane_label(999, "Chill Lane 1", "Casual"),
            LaneLabel::Casual
        );
        assert_eq!(
            resolve_lane_label(999, "Ranked Seeker 1", "Ranked"),
            LaneLabel::Ranked
        );
    }

    #[test]
    fn lfg_freitext_rueckfrage_antwortet_ohne_mentions_auf_die_quellnachricht() {
        let body = lfg_freetext_question_body(555, "PLATZHALTER");

        assert_eq!(body["content"], "PLATZHALTER");
        assert_eq!(body["message_reference"]["message_id"], "555");
        assert_eq!(body["allowed_mentions"]["parse"], json!([]));
        assert_eq!(body["allowed_mentions"]["replied_user"], false);
    }

    #[test]
    fn lfg_rankrollen_erkennen_ids_subranks_und_unverifiziert() {
        assert_eq!(
            rank_from_roles(&[(0, "Acolyte 2".to_string()), (0, "Emissary 1".to_string())]),
            ("Emissary".to_string(), 7, Some(1))
        );
        assert_eq!(
            rank_from_roles(&[(0, "Asc 3".to_string())]),
            ("Ascendant".to_string(), 10, Some(3))
        );
        assert_eq!(
            rank_from_roles(&[(1492959889767534602, "x".to_string())]),
            ("Oracle".to_string(), 8, Some(3))
        );
        assert_eq!(
            rank_from_roles(&[(0, "Unverifiziert Emissary".to_string())]),
            ("Emissary".to_string(), 7, Some(3))
        );
    }

    #[test]
    fn lfg_offtopic_channels_werden_erkannt() {
        assert!(is_lfg_offtopic_channel("Off Topic Voice 1"));
        assert!(!is_lfg_offtopic_channel("Casual Lane 1"));
    }

    #[test]
    fn lfg_member_count_filtert_bots() {
        let members = visible_lfg_member_ids(&[(1, false), (2, true), (3, false)]);
        assert_eq!(members, vec![1, 3]);
    }
}
