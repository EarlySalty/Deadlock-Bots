use super::chat_text_generator_with;
use super::community::FaqGlue;
use super::community::FeedbackGlue;
use super::community::InviteGlue;
use super::community::TeamApplicationGlue;
use super::modules::CoachingReqGlue;
use super::private_channel_overwrites_are_owner_only;
use super::validate_voice_worker_token;
use super::warn_if_lagebild_token_empty;
use super::BRAIN_V2_FLAG;
use dl_discord::DiscordAdapter;
use serde_json::json;
use serde_json::Map;
use serde_json::Value;
use serenity::all::ChannelId;
use serenity::all::GuildId;
use serenity::all::PermissionOverwriteType;
use serenity::all::Permissions;
use serenity::all::RoleId;
use serenity::all::UserId;
use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

#[test]
fn typed_operating_snapshot_reaches_community_moderation_and_ai_constructors() {
    let config = dl_core::bot_config::BotConfig::parse(
        r#"
schema_version=1
[discord]
guild_id="1234"
[runtime.community]
concierge_enabled=true
concierge_proactive=true
concierge_test_users=[55,66]
survey_pulse=true
survey_interval_days=30
lfg_freetext=true
lfg_freetext_channel_id=777
[runtime.moderation]
channel_id=888
scan_channel_ids=[111,222]
[runtime.ai]
transparency_enabled=false
"#,
    )
    .expect("synthetische Betriebskonfiguration");
    let lookup = |key: &str| config.runtime_value(key);
    let concierge = dl_community::concierge::ConciergeConfig::from_env(lookup);
    assert!(concierge.enabled);
    assert!(concierge.proactive);
    assert_eq!(concierge.main_guild_id, 1234);
    assert_eq!(concierge.test_user_allowlist.len(), 2);
    let survey = dl_activity::survey_pulse::SurveyPulseConfig::from_lookup(lookup);
    assert!(survey.enabled);
    assert_eq!(survey.interval_days, 30);
    assert!(dl_activity::lfg_freetext::config_from_lookup(lookup)
        .expect("LFG-Konfiguration")
        .is_some());
    assert_eq!(
        dl_moderation::moderation_channel::moderation_channel_id_from_lookup(lookup),
        888
    );
    assert_eq!(
        dl_moderation::moderation_channel::scan_channel_ids_from_lookup(lookup),
        vec![111, 222]
    );
    assert!(!dl_ai::TransparencyConfig::from_env(lookup).enabled);
}

struct LogWriter(Arc<Mutex<Vec<u8>>>);

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log buffer").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn lookup<'a>(
    vars: &'a HashMap<&'a str, &'a str>,
) -> impl Fn(&str) -> Option<String> + 'a {
    |key| vars.get(key).map(|value| (*value).to_string())
}

#[test]
fn empty_lagebild_token_logs_that_endpoint_rejects_all_requests() {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || LogWriter(writer.clone()))
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();

    tracing::subscriber::with_default(subscriber, || warn_if_lagebild_token_empty(""));

    let logs = logs.lock().expect("log buffer");
    let logs = String::from_utf8_lossy(&logs);
    assert!(logs.contains("TURNIER_INTERNAL_API_TOKEN"));
    assert!(logs.contains("endpoint will reject every request with 401"));
}

#[test]
fn direkte_discord_antworten_nutzen_den_eigenen_brain_consumer() {
    let sources = production_sources();
    let source = sources
        .as_str()
        .split("#[cfg(test)]\nmod tests")
        .next()
        .expect("Quelldatei enthält Produktionsbereich");
    assert!(!source.contains("LlmUseCase::BotPate"));
    assert!(source.contains("FaqChat::brain_only("));
    assert!(source.contains("Concierge::brain_only("));
    for legacy in [
        "FaqChat::with_brain(",
        "Concierge::with_brain(",
        "FaqChat::with_answers(",
        "Concierge::with_answers(",
        "match community_brain.clone()",
        "shared_answers",
        "CommunityRetriever",
        "DL_BRAIN_RETRIEVAL_URL",
        "/v1/retrieve",
        "dl-knowledge",
    ] {
        assert!(!source.contains(legacy), "Aktiver Altpfad: {legacy}");
    }
    assert!(source.contains("discord_brain_answerer("));
    assert_eq!(source.matches("discord_brain_answerer(").count(), 3);
    assert_eq!(source.matches("community_brain_for_answers(").count(), 2);
    for gated in [
        "PrivacyGatedAnswerer::wrap(\n        community_brain_for_answers(",
        "PrivacyGatedAnswerer::wrap(\n                discord_brain_answerer(",
    ] {
        assert!(
            source.contains(gated),
            "Brain ohne Datenschutz-Sperre: {gated}"
        );
    }
    assert!(source.contains("secret_value(\"DISCORD_BRAIN_CLIENT_TOKEN\")"));
    assert!(!source.contains("SharedBrainAnswerer"));
    assert!(source.contains("passive_help::PassiveHelpResponder::new("));
    assert!(!source.contains("passive_help::GroundedHelpBackend"));
    assert!(!source.contains("BrainAiGlue"));
    assert!(!source.contains("chat_text_generator(dl_ai::LlmUseCase::Faq"));
}

/// Der zweite KI-Weg ist zu, solange keine Quelle einen LLM-Client selbst
/// aus der Umgebung baut. Gelesen wird das Verzeichnis, nicht eine Liste —
/// eine neue Datei kann den Waechter sonst umgehen.
#[test]
fn dl_bot_baut_keine_llm_clients_mehr_selbst() {
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = [
        ["MiniMaxClient::", "from_env("].concat(),
        ["FireworksClient::", "from_env("].concat(),
        ["GeminiClient::", "from_env("].concat(),
        ["OpenAiClient::text_", "from_env("].concat(),
    ];
    let entries = rust_sources(&src_dir);
    let mut checked = 0_usize;
    for path in entries {
        let source = std::fs::read_to_string(&path).expect("Quelldatei lesbar");
        for needle in &forbidden {
            assert!(
                    !source.contains(needle.as_str()),
                    "{} baut noch einen LLM-Client direkt ({needle}) — der Weg muss über das Compliance-Gate laufen",
                    path.display()
                );
        }
        checked += 1;
    }
    assert!(checked > 1, "es müssen mehrere Quelldateien geprüft werden");

    let main_source = production_sources();
    let vision_client = ["OpenAiClient::", "new("].concat();
    assert!(
        !main_source.contains(vision_client.as_str()),
        "auch Vision muss über den zentralen Connector laufen"
    );
    let direct_vision = ["dl_ai::fireworks_vision_", "from_lookup("].concat();
    assert!(!main_source.contains(direct_vision.as_str()));
    let gateway_vision = ["dl_ai::gateway_vision_", "from_lookup("].concat();
    assert_eq!(main_source.matches(gateway_vision.as_str()).count(), 1);
}

/// Der Kern des Transparenz-Logs lag einmal vollstaendig im Baum, ohne dass
/// `aiglue` in einem `mod` hing: alle Modultests waren gruen, und im
/// laufenden Bot wurde trotzdem nie eine Zeile in den Kanal geschrieben.
/// Dieser Test prueft deshalb nicht das Verhalten der Bausteine, sondern
/// dass der Start sie ueberhaupt anfasst.
#[test]
fn start_registriert_die_transparenz_senke_und_das_inventar() {
    // Die Nadeln werden zusammengesetzt: stuenden sie hier am Stueck, faende
    // der Test sich selbst im eingebetteten Quelltext und bliebe auch dann
    // gruen, wenn der Start die Verdrahtung verloren hat.
    let main_source = production_sources();
    for (needle, warum) in [
        (
            ["mod ", "aiglue;"].concat(),
            "ohne Modul-Einbindung wird der Discord-Weg nie kompiliert",
        ),
        (
            ["set_transparency", "_sink("].concat(),
            "ohne registrierte Senke verwirft der Decorator jede Interaktion",
        ),
        (
            ["TransparencyLog::", "spawn("].concat(),
            "ohne laufenden Sender bleibt die Warteschlange stehen",
        ),
        (
            ["log_ai_startup", "_inventory("].concat(),
            "ohne Inventar faellt ein KI-Pfad ohne Anbieter still aus",
        ),
    ] {
        assert!(
            main_source.contains(needle.as_str()),
            "dl-bot verdrahtet das KI-Transparenz-Log nicht mehr: `{needle}` fehlt — {warum}"
        );
    }
}

#[test]
fn gate_verweigert_minimax_fuer_nutzertexte_und_laesst_erlaubten_anbieter_durch() {
    let gesperrt = HashMap::from([
        ("DL_LLM_PROVIDER_FAQ".to_string(), "minimax".to_string()),
        ("MINIMAX_API_KEY".to_string(), "geheim".to_string()),
        ("MISTRAL_API_KEY".to_string(), "geheim".to_string()),
    ]);
    assert!(
        chat_text_generator_with(dl_ai::LlmUseCase::Faq, false, |key| gesperrt
            .get(key)
            .cloned())
        .is_none(),
        "MiniMax muss für Nutzertexte am Gate scheitern"
    );

    let erlaubt = HashMap::from([
        ("DL_LLM_PROVIDER_FAQ".to_string(), "fireworks".to_string()),
        ("FIREWORK_API_KEY".to_string(), "geheim".to_string()),
    ]);
    assert!(
        chat_text_generator_with(dl_ai::LlmUseCase::Faq, false, |key| erlaubt
            .get(key)
            .cloned())
        .is_some(),
        "derselbe Anwendungsfall muss mit einem erlaubten Anbieter funktionieren"
    );
}

#[test]
fn gate_ignoriert_minimax_dev_schluessel_ohne_zentralen_zugang() {
    let mut vars = HashMap::from([
        ("DL_LLM_PROVIDER_FAQ".to_string(), "minimax".to_string()),
        ("MINIMAX_API_KEY".to_string(), "geheim".to_string()),
    ]);
    assert!(
        chat_text_generator_with(dl_ai::LlmUseCase::Faq, false, |key| vars.get(key).cloned())
            .is_none()
    );

    vars.insert(
        "DL_LLM_ALLOW_MINIMAX_USER_CONTENT_DEV_ONLY".to_string(),
        "ich-weiss-was-ich-tue".to_string(),
    );
    assert!(
        chat_text_generator_with(dl_ai::LlmUseCase::Faq, false, |key| vars.get(key).cloned())
            .is_none(),
        "die alte Dev-Ausnahme darf keinen anderen Textanbieter aktivieren"
    );
    vars.insert("FIREWORK_API_KEY".to_string(), "geheim".to_string());
    assert!(
        chat_text_generator_with(dl_ai::LlmUseCase::Faq, false, |key| vars.get(key).cloned())
            .is_some(),
        "der zentrale Textanbieter muss mit seinem Zugang funktionieren"
    );
}

#[test]
fn voice_worker_token_must_exist_and_differ_from_main_token() {
    assert_eq!(
        validate_voice_worker_token("main", Some("worker")),
        Ok("worker")
    );
    assert!(validate_voice_worker_token("main", None).is_err());
    assert!(validate_voice_worker_token("main", Some("")).is_err());
    assert!(validate_voice_worker_token("main", Some("main")).is_err());
}

pub(super) fn brain_v2_text(body: &Map<String, Value>) -> String {
    body.get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|container| container.get("components").and_then(Value::as_array))
        .flatten()
        .filter(|component| component.get("type") == Some(&json!(10)))
        .filter_map(|component| component.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) fn assert_brain_v2(body: &Map<String, Value>) {
    assert_eq!(body.get("flags"), Some(&json!(BRAIN_V2_FLAG)));
    let containers = body["components"].as_array().expect("components");
    assert_eq!(containers.len(), 1);
    assert_eq!(containers[0]["type"], 17);
    assert_eq!(
        containers[0]["accent_color"],
        json!(dl_community::concierge::CONCIERGE_ACCENT_GOLD)
    );
    assert_eq!(
        body.get("allowed_mentions"),
        Some(&json!({ "parse": [], "replied_user": false }))
    );
}

fn private_overwrite_fixture() -> Vec<serenity::all::PermissionOverwrite> {
    private_overwrites_for(1, 42, 99)
}

fn private_overwrites_for(
    guild_id: u64,
    owner_id: u64,
    bot_id: u64,
) -> Vec<serenity::all::PermissionOverwrite> {
    vec![
        serenity::all::PermissionOverwrite {
            allow: Permissions::empty(),
            deny: Permissions::VIEW_CHANNEL,
            kind: PermissionOverwriteType::Role(RoleId::new(guild_id)),
        },
        serenity::all::PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            deny: Permissions::empty(),
            kind: PermissionOverwriteType::Member(UserId::new(owner_id)),
        },
        serenity::all::PermissionOverwrite {
            allow: Permissions::VIEW_CHANNEL | Permissions::SEND_MESSAGES,
            deny: Permissions::empty(),
            kind: PermissionOverwriteType::Member(UserId::new(bot_id)),
        },
    ]
}

pub(super) fn test_adapter_with_channels(
    guild_id: u64,
    channels: Vec<serenity::all::GuildChannel>,
) -> Arc<DiscordAdapter> {
    let adapter = DiscordAdapter::new("test-token");
    let cache = Arc::new(serenity::all::Cache::new());
    let mut guild = serenity::all::Guild::default();
    guild.id = GuildId::new(guild_id);
    guild.channels = channels
        .into_iter()
        .map(|channel| (channel.id, channel))
        .collect();
    let mut event: serenity::all::GuildCreateEvent = serde_json::from_value(
        serde_json::to_value(guild).unwrap_or_else(|err| panic!("Guild JSON: {err}")),
    )
    .unwrap_or_else(|err| panic!("GuildCreateEvent JSON: {err}"));
    cache.update(&mut event);
    adapter.link_cache(cache);
    adapter
}

pub(super) fn private_text_channel(
    guild_id: u64,
    channel_id: u64,
    owner_id: u64,
    topic: Option<&str>,
) -> serenity::all::GuildChannel {
    let mut channel = serenity::all::GuildChannel::default();
    channel.id = ChannelId::new(channel_id);
    channel.guild_id = GuildId::new(guild_id);
    channel.parent_id = Some(ChannelId::new(dl_community::faq::FAQ_CATEGORY_ID));
    channel.topic = topic.map(str::to_string);
    channel.permission_overwrites = private_overwrites_for(guild_id, owner_id, 1);
    channel
}

#[test]
fn private_overwrites_erlauben_nur_owner_und_bot() {
    assert!(private_channel_overwrites_are_owner_only(
        1,
        42,
        99,
        &private_overwrite_fixture(),
    ));
}

#[test]
fn private_overwrites_brauchen_everyone_view_deny() {
    let mut overwrites = private_overwrite_fixture();
    overwrites.remove(0);

    assert!(!private_channel_overwrites_are_owner_only(
        1,
        42,
        99,
        &overwrites,
    ));
}

#[test]
fn private_overwrites_verbieten_breite_rollensicht() {
    let mut overwrites = private_overwrite_fixture();
    overwrites.push(serenity::all::PermissionOverwrite {
        allow: Permissions::VIEW_CHANNEL,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Role(RoleId::new(7)),
    });

    assert!(!private_channel_overwrites_are_owner_only(
        1,
        42,
        99,
        &overwrites,
    ));
}

#[test]
fn private_overwrites_verbieten_fremde_membersicht() {
    let mut overwrites = private_overwrite_fixture();
    overwrites.push(serenity::all::PermissionOverwrite {
        allow: Permissions::VIEW_CHANNEL,
        deny: Permissions::empty(),
        kind: PermissionOverwriteType::Member(UserId::new(7)),
    });

    assert!(!private_channel_overwrites_are_owner_only(
        1,
        42,
        99,
        &overwrites,
    ));
}

#[tokio::test]
async fn invite_and_panel_edits_return_err_not_missing_on_stall() {
    use dl_community::coaching_requests::CoachingPort;
    use dl_community::faq::FaqPort;
    use dl_community::feedback_hub::FeedbackPort;
    use dl_community::invites::InvitePort;
    use dl_community::team_applications::{ModeratorEditError, TeamApplicationPort};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stalling listener");
    let addr = listener.local_addr().expect("listener addr");
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });

    let call_limit = Duration::from_millis(120);
    let guard = Duration::from_secs(5);
    let adapter = DiscordAdapter::local_simulator_with_timeout(addr, call_limit);
    let mut body = Map::new();
    body.insert("content".into(), json!("panel"));

    let invite_glue = InviteGlue {
        adapter: adapter.clone(),
    };
    let faq_glue = FaqGlue {
        adapter: adapter.clone(),
        asker_scope: crate::asker_scope::AskerScopeLimits::default(),
    };
    let feedback_glue = FeedbackGlue {
        adapter: adapter.clone(),
    };
    let team_glue = TeamApplicationGlue {
        adapter: adapter.clone(),
    };
    let coaching_glue = CoachingReqGlue {
        adapter: adapter.clone(),
        uploader: crate::coaching_seam::CardUploader {
            client: reqwest::Client::new(),
            token: "test".to_string(),
        },
        recipients: crate::coaching_seam::RecipientPolicy::new(Some(vec![1])),
        website: None,
        precheck_timeout: call_limit,
        takeaway_reminder_enabled: false,
        future_only_delivery_required: false,
    };

    let invites = tokio::time::timeout(guard, invite_glue.guild_invite_codes(1))
        .await
        .expect("invites finished");
    let faq_edit = tokio::time::timeout(guard, faq_glue.edit_rich(42, 55, body.clone()))
        .await
        .expect("faq edit finished");
    let feedback_edit = tokio::time::timeout(guard, feedback_glue.edit_rich(42, 55, body.clone()))
        .await
        .expect("feedback edit finished");
    let team_edit = tokio::time::timeout(guard, team_glue.edit_panel(42, 55, body.clone()))
        .await
        .expect("team edit finished");
    let coaching_edit = tokio::time::timeout(guard, coaching_glue.edit_panel(42, 55, body))
        .await
        .expect("coaching edit finished");
    server.abort();

    assert!(invites
        .err()
        .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
    assert!(faq_edit
        .err()
        .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
    assert!(feedback_edit
        .err()
        .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
    assert!(matches!(
        team_edit,
        Err(ModeratorEditError::Other(ref err))
            if err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)
    ));
    assert!(coaching_edit
        .err()
        .is_some_and(|err| err.contains(dl_discord::DISCORD_CALL_TIMEOUT_MESSAGE)));
}

pub(super) struct StagedDmSimulator {
    pub(super) addr: std::net::SocketAddr,
    open_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>>,
    send_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>>,
    pub(super) server: tokio::task::JoinHandle<()>,
}

impl StagedDmSimulator {
    pub(super) async fn start(open_fail_first_for: &[u64], send_fail_first_for: &[u64]) -> Self {
        use axum::{http::StatusCode, routing::any, Json, Router};

        let open_fail: Arc<HashSet<u64>> = Arc::new(open_fail_first_for.iter().copied().collect());
        let send_fail: Arc<HashSet<u64>> = Arc::new(send_fail_first_for.iter().copied().collect());
        let open_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let send_calls: Arc<std::sync::Mutex<HashMap<u64, usize>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));

        let open_calls_srv = open_calls.clone();
        let send_calls_srv = send_calls.clone();
        let open_fail_srv = open_fail.clone();
        let send_fail_srv = send_fail.clone();

        let app = Router::new().fallback(any(
            move |method: axum::http::Method, uri: axum::http::Uri, body: axum::body::Bytes| {
                let open_calls = open_calls_srv.clone();
                let send_calls = send_calls_srv.clone();
                let open_fail = open_fail_srv.clone();
                let send_fail = send_fail_srv.clone();
                async move {
                    let path = uri.path().trim_start_matches("/api/v10").to_string();
                    if method == axum::http::Method::POST && path == "/users/@me/channels" {
                        let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let user_id = parsed
                            .as_object()
                            .and_then(|map| map.values().next())
                            .and_then(Value::as_str)
                            .and_then(|raw| raw.parse::<u64>().ok())
                            .unwrap_or(0);
                        let attempt = {
                            let mut counts = open_calls.lock().expect("open_calls");
                            let entry = counts.entry(user_id).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        if open_fail.contains(&user_id) && attempt == 1 {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "code": 0, "message": "Service Unavailable" })),
                            );
                        }
                        let channel_id = user_id * 10;
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": channel_id.to_string(),
                                "type": 1,
                                "recipients": [{
                                    "id": user_id.to_string(),
                                    "username": format!("user{user_id}"),
                                    "discriminator": "0000"
                                }]
                            })),
                        );
                    }
                    if method == axum::http::Method::POST && path.ends_with("/messages") {
                        let channel_id = path
                            .strip_prefix("/channels/")
                            .and_then(|rest| rest.strip_suffix("/messages"))
                            .and_then(|raw| raw.parse::<u64>().ok())
                            .unwrap_or(0);
                        let user_id = channel_id / 10;
                        let attempt = {
                            let mut counts = send_calls.lock().expect("send_calls");
                            let entry = counts.entry(user_id).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        if send_fail.contains(&user_id) && attempt == 1 {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "code": 0, "message": "Service Unavailable" })),
                            );
                        }
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "id": format!("{}", channel_id + attempt as u64),
                                "channel_id": channel_id.to_string(),
                                "content": "",
                                "author": {
                                    "id": "1",
                                    "username": "bot",
                                    "discriminator": "0000"
                                },
                                "timestamp": "2026-12-29T12:00:00Z",
                                "edited_timestamp": null,
                                "tts": false,
                                "mention_everyone": false,
                                "mentions": [],
                                "mention_roles": [],
                                "attachments": [],
                                "embeds": [],
                                "pinned": false,
                                "type": 0
                            })),
                        );
                    }
                    if method == axum::http::Method::PUT && path.contains("/roles/") {
                        return (StatusCode::NO_CONTENT, Json(json!({})));
                    }
                    if method == axum::http::Method::DELETE && path.ends_with("/roles/8001") {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "code": 10007, "message": "Unknown Member" })),
                        );
                    }
                    if method == axum::http::Method::DELETE && path.ends_with("/roles/8002") {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(json!({ "code": 50013, "message": "Missing Permissions" })),
                        );
                    }
                    if method == axum::http::Method::GET && path.contains("/members/") {
                        let id = path.rsplit('/').next().unwrap_or("0");
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "user": {
                                    "id": id,
                                    "username": format!("user{id}"),
                                    "discriminator": "0000"
                                },
                                "nick": format!("Coach{id}"),
                                "roles": [],
                                "joined_at": "2026-12-01T12:00:00Z",
                                "deaf": false,
                                "mute": false,
                                "flags": 0
                            })),
                        );
                    }
                    (
                        StatusCode::BAD_REQUEST,
                        Json(
                            json!({ "code": 0, "message": format!("unexpected {method} {path}") }),
                        ),
                    )
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            addr,
            open_calls,
            send_calls,
            server,
        }
    }

    pub(super) fn open_count(&self, user_id: u64) -> usize {
        self.open_calls
            .lock()
            .expect("open_calls")
            .get(&user_id)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn send_count(&self, user_id: u64) -> usize {
        self.send_calls
            .lock()
            .expect("send_calls")
            .get(&user_id)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn abort(self) {
        self.server.abort();
    }
}

pub(super) async fn setup_dm_gate_db() -> dl_central_db::testing::TestDb {
    let db = dl_central_db::testing::test_pool()
        .await
        .expect("test_pool");
    let _ =
        dl_central_db::dm_optout::initialize_suppression_keys(&format!("1;1:{}", "11".repeat(32)));
    dl_central_db::dm_optout::register_suppression_policy(db.pool())
        .await
        .expect("register dm suppression policy");
    db
}

fn rust_sources(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).expect("dl-bot-Quellverzeichnis") {
        let path = entry.expect("Verzeichniseintrag").path();
        if path.is_dir() {
            files.extend(rust_sources(&path));
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            files.push(path);
        }
    }
    files
}

pub(in crate::wiring) fn production_sources() -> String {
    let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src_dir.join("main.rs")];
    files.extend(rust_sources(&src_dir.join("wiring")));
    files
        .iter()
        .filter(|path| !path.ends_with("tests.rs"))
        .map(|path| {
            let source = std::fs::read_to_string(path).expect("Quelldatei lesbar");
            source
                .split("#[cfg(test)]\nmod tests")
                .next()
                .expect("Quelldatei enthält Produktionsbereich")
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
