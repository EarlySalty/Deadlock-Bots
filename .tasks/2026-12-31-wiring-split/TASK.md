# Wiring split of dl-bot

`main.rs` (3059 lines) and `modglue.rs` (14034 lines) are now one wiring file per area under `rust/bin/dl-bot/src/wiring/`. Nothing else changed on purpose: no SQL, text, default, order or error path.

## Layout

| File | Content |
|---|---|
| `main.rs` | process start, call order, servers, `select!`, shutdown |
| `wiring/mod.rs` | shared parts: `Shared`, env helpers, database, broker, clip studio start, MCP, command sync, gateway clients |
| `wiring/voice.rs` | voice, TempVoice, LFG panel, ranks, scrim recording |
| `wiring/activity.rs` | statistics, LFG, journey, message archive |
| `wiring/community.rs` | reaction roles, tags, FAQ, feedback, invite lounge, retention |
| `wiring/moderation.rs` | moderation, scam revoke, review handler |
| `wiring/modules.rs` | tournaments, scrims, concierge, coaching, build publisher |
| `wiring/steam.rs` | Steam, Twitch, streamer matcher |
| `wiring/brain/` | Brain answers: `mod`, `conversation`, `direct`, `handler`, `reply`, `tests` |

`brain_followup.rs` keeps its path; `wiring/brain/mod.rs` includes it as `modglue.rs` did.

## Tools in this folder

Run them in this folder with the toolchain's `rustfmt` on `PATH`. `REV` is any commit that still has the two old files.

| File | Use |
|---|---|
| `assign.py` | item to file table (the source of the tables below) |
| `blocks.tsv` | blocks of `main()` in order, named by their first line |
| `templates/` | headers and signatures of the new functions |
| `adjust.py` | exceptions made by hand: imports, visibility, source reading tests |
| `generate.py REV` | writes the whole new layout from the two old files |
| `port.py OLD NEW` | prints the change between two old states as a patch for the new layout |
| `verify.py REV` | proof, writes `side-effects-before.txt` and `side-effects-after.txt`; last output in `proof.txt` |
| `table.py REV` | prints the tables below |
| `SWEEP.md` | review findings, searched as a class |
| `tests.py BEFORE AFTER` | compares two test lists by name; `tests-before.txt` and `tests-after.txt` hold the 713 names |

### A branch that still edits main.rs or modglue.rs

1. `M` is the last commit of main before this split. Bring the branch up to `M` first and solve conflicts in the old files.
2. `python3 port.py M BRANCH > /tmp/port.diff`.
3. A new item without a home stops the script. Add a line `<item key><TAB><target>` to `new-items.tsv`, for example `fn send_once_by_marker<TAB>mod`. A block of `main()` whose first line changed needs its new first line in `blocks.tsv`.
4. Take main after the split into the branch, keep its state of both old files, then `git apply /tmp/port.diff`.

Tried on 2026-12-31 against main: `fix/unclear-posts-3`, `earlysalty/brain-followup-rules`, `earlysalty/brain-followup-outage` and `discord-neukonzept/account-link-main`. Every patch applies. `discord-neukonzept/lane-panel` has no change left in the two files.

## What is not byte for byte the same

- Visibility, imports and the path prefixes `modglue::`, `crate::`, `super::`.
- A value that a function borrows is written without `&` or `&mut`. Three `clone()` of a `String` are `to_owned()` of a `&str`. Counts and names in `proof.txt`.
- rustfmt changed braces and commas around a lone match arm or closure in one place of `main()` and in three tests, because of the new indent.
- Four tests read the source files. They now read `main.rs` and all production files of `wiring/`, one of them all of `src/` with subfolders. They check more than before.
- Log target: `tracing` names the module, so lines that said `dl_bot` or `dl_bot::modglue` now say `dl_bot::wiring::<area>`. A filter `dl_bot=...` still matches, one on `dl_bot::modglue` would not.

## Own decisions

- `wiring/brain` is a folder because one file would have had 8000 lines.
- `Shared` and the other structs only group values that `main()` already had. Their field names are the old variable names, so the proof can compare names.
- `guild_scope_queries.rs` names the wave 2 owner for each area file. Before, both files belonged to P21.
- The start of the clip studio sits in `wiring/mod.rs` (P21), not in `wiring/modules.rs` (P10), because the clip studio belongs to P22. P22 orders a change of the call from P21, as it did with `main.rs`.
- `cargo fmt` is blocked by a hook on this host. The files are formatted with `rustfmt` and checked with `cargo fmt --check`.

## Lifetimes

`main()` still holds to the end: `_pid_lock`, `_audit_log_poller`, `_transparency_log`, `_outbox_dispatcher`, `_survey_pulse`, `_member_listener`, `_admin_listener`, `master_action_tx`, the gateway and scrim driver tasks, and the services inside the part structs (`Shared`, `TempVoiceServices`, `BrainAnswers` and so on). `lfg_panel_interface` and `brain_handler` are known elsewhere through `Weak`; both stay in `main()`.

These locals now end with their function instead of `main()` or the gateway branch. None has a `Drop` of its own or is the only owner behind a `Weak`:

- Plain values: `central_dsn`, `broker_host`, `changelog_addr`, `serversync_addr`, `mcp_token`, `mcp_addr`, `recording_state_dir`, `recording_base_dir`, `bot_maintains_lane_chats`, `panel_cache_ready`, `tempvoice_interface_ready`.
- `Arc` whose clone lives in a router or task, or a value used only there: `broker`, `team_applications`, `router_interface`, `website_invites`, `reaction_backfill`, `status_worker`.
- Task handles, where a drop leaves the task running: `_qualified_invites`, `_twitch_invite_sync`, `_vanity_snapshots`, `_member_directory_sweep`, `_journey_*`, `_*_retention`, `_streamer_suggest_retry`, `_invite_lounge_watcher`, `_concierge_tasks`, `_build_publisher_tasks`, `_coaching_request_tasks`, `_scrim_record_tasks`, `_router_outage_recovery`, `_voice_change_hint_responder`.

`ReadinessReset` still lives in the gateway task.

## Table

Taken from main at 5a0c766d4.

### Blocks of main()

| No | Block | First line | Target | Function |
|---|---|---|---|---|
| 1 | main_top | `#[cfg(feature = "ccs-preview")]` | main.rs | main() |
| 2 | connect_pool | `let central_dsn = dl_core::token_snapshot::value("DEADLOCK_CENTRAL_DSN")` | wiring/mod.rs | connect_central_pool() |
| 3 | main_adapter | `// Discord-Adapter (REST sofort, Cache erst mit Gateway)` | main.rs | main() |
| 4 | dm_suppression | `match dl_core::token_snapshot::value("CCS_DM_SUPPRESSION_KEYS") {` | wiring/mod.rs | start_dm_suppression() |
| 5 | audit_log | `let _audit_log_poller = dl_discord::audit_log::spawn(` | wiring/mod.rs | start_audit_log_poller() |
| 6 | transparency | `// KI-Transparenz-Log: jede Modellantwort wird im Transparenz-Kanal mitlesbar.` | wiring/brain/mod.rs | start_transparency() |
| 7 | main_changelog | `let changelog = dl_changelog::ChangelogState::new(adapter.clone(), env("CHANGELOG_API_TOKEN"));` | main.rs | main() |
| 8 | supporter | `let supporter_config = supporter::SupporterConfig::new(` | wiring/mod.rs | build_supporter() |
| 9 | main_lane_panel | `let voice_lane_panel_enabled = operating` | main.rs | main() |
| 10 | serversync | `let serversync_concrete = serversync::ServerSyncService::new(` | wiring/mod.rs | build_serversync() |
| 11 | main_dispatcher | `let dispatcher = Arc::new(dl_discord::Dispatcher::new(adapter.guild_scope().clone()));` | main.rs | main() |
| 12 | reaction_roles | `let reaction_role_port: Arc<dyn dl_community::reaction_roles::ReactionRolePort> =` | wiring/community.rs | build_reaction_roles() |
| 13 | scrim_signup | `let scrim_signup =` | wiring/modules.rs | build_scrim_signup() |
| 14 | main_router | `// Interaction-Routing: Steam-Bridge + Twitch-Live-Bridge` | main.rs | main() |
| 15 | tournaments | `// Modellwahl bleibt bei TURNIER_AI_MODEL; der Weg zum Modell laeuft jetzt` | wiring/modules.rs | register_tournaments() |
| 16 | steam | `let steam_client = dl_bridges::steam::SteamBotClient::from_env(operating_value);` | wiring/steam.rs | register_steam() |
| 17 | home_commands | `router.on_command_with_defer(` | wiring/mod.rs | register_home_commands() |
| 18 | scrims | `dl_community::scrim_signup::register(&mut router, scrim_signup);` | wiring/modules.rs | register_scrims() |
| 19 | twitch_clients | `let twitch_registry = dl_bridges::twitch::TrackingRegistry::new();` | wiring/steam.rs | build_twitch_clients() |
| 20 | scam_revoke | `dl_bridges::scam_revoke::register(` | wiring/moderation.rs | register_scam_revoke() |
| 21 | twitch | `dl_bridges::twitch::register_spam_learning(&mut router, twitch_client.clone(), adapter.clone());` | wiring/steam.rs | register_twitch() |
| 22 | main_lobby_fill | `let router_lobby_fill_enabled = env_bool_default("DL_ROUTER_LOBBY_FILL_ENABLED", false);` | main.rs | main() |
| 23 | concierge_config | `let mut concierge_config = dl_community::concierge::ConciergeConfig::from_env(operating_value);` | wiring/modules.rs | build_concierge_config() |
| 24 | ai_inventory | `// Startinventar: nach dem Hochfahren steht im Journal, welcher Anbieter` | wiring/brain/mod.rs | log_ai_inventory() |
| 25 | nudge | `// Steam-Link-Nudge (4c) — standardmäßig deaktiviert. Der Close-Button bleibt` | wiring/voice.rs | register_nudge() |
| 26 | voice_state | `// TempVoice-Engine (4b/4c) — Panel-Buttons brauchen den Router,` | wiring/voice.rs | build_voice_state() |
| 27 | recording | `let recording_main_manager = dl_voice::scrim_record::recording_songbird_manager();` | wiring/voice.rs | register_scrim_recording() |
| 28 | tempvoice | `let voice_pair_guard = dl_voice::voice_pair_guard::VoicePairGuard::new(` | wiring/voice.rs | register_tempvoice() |
| 29 | activity | `// Aktivitäts-Analyzer (5) — auch Co-Spieler-Quelle für den Router` | wiring/activity.rs | build_analyzer() |
| 30 | lane_router | `// Lane-Router (4c-Rest) — Panel-Buttons brauchen den Interaction-Router` | wiring/voice.rs | register_lane_router() |
| 31 | main_retired | `retired_buttons::register(&mut router, central_pool.clone());` | main.rs | main() |
| 32 | lfg_panel | `let router_interface = dl_voice::router::RouterInterface::with_open_panel(` | wiring/voice.rs | register_lfg_panel() |
| 33 | voice_feedback | `// Voice-Feedback-DMs (4a-Rest) — Button/Modal brauchen den Router` | wiring/voice.rs | register_voice_feedback() |
| 34 | survey_pulse | `// Community-Puls: Interactions bleiben für bereits versandte DMs aktiv;` | wiring/activity.rs | start_survey_pulse() |
| 35 | tags | `// Tag-System (6/7): Single Source of Truth, von TempVoice-Filtern genutzt` | wiring/community.rs | register_tags() |
| 36 | moderation_prepare | `let moderation_channel_id =` | wiring/moderation.rs | prepare() |
| 37 | brain_answers | `let brain_privacy_gate: Arc<dyn dl_community::brain_privacy::BrainPrivacyGate> = Arc::new(` | wiring/brain/mod.rs | build_answers() |
| 38 | dev_access | `let dev_access = build_dev_access(` | wiring/mod.rs | register_dev_access() |
| 39 | brain_command | `let brain_handler = {` | wiring/brain/mod.rs | register_command() |
| 40 | coaching | `// Coaching (7): Panel postet nur noch einen Link zur Website. Die frühere` | wiring/modules.rs | register_coaching() |
| 41 | team_applications | `// Team-Bewerbungen: öffentliches Components-V2-Panel, Modal-Aufnahme und` | wiring/community.rs | register_team_applications() |
| 42 | faq | `let faq_port = Arc::new(modglue::FaqGlue {` | wiring/community.rs | register_faq() |
| 43 | concierge | `let concierge_port = Arc::new(modglue::ConciergeGlue {` | wiring/modules.rs | register_concierge() |
| 44 | reply_owners | `let passive_help_responder = operating_value("DL_BRAIN_HELP_CHANNEL_ID")` | wiring/brain/mod.rs | install_reply_owners() |
| 45 | concierge_panels | `if concierge.enabled() {` | wiring/modules.rs | prepare_concierge() |
| 46 | privacy | `// Privacy-Oberflaeche: /datenschutz + /datenschutz-optin (Loeschung/Opt-in).` | wiring/community.rs | register_privacy() |
| 47 | feedback | `// Anonymes Feedback (6) — Button + Modal; DM an den Empfänger.` | wiring/community.rs | register_feedback() |
| 48 | moderator | `let moderator = match (` | wiring/moderation.rs | register_moderator() |
| 49 | main_router_arc | `let router = Arc::new(router);` | main.rs | main() |
| 50 | command_sync | `let command_sync_config = master::CommandSyncStartupConfig::from_lookup(operating_value);` | wiring/mod.rs | build_command_sync() |
| 51 | main_actions | `let (master_action_tx, mut master_action_rx) =` | main.rs | main() |
| 52 | steam_listeners | `// Listener: member_remove → Steam-Bot, !steam_*-Admin-Kommandos` | wiring/steam.rs | start_listeners() |
| 53 | lagebild | `let scrim_lagebild_enabled = dl_squads::lagebild::enabled(env);` | wiring/modules.rs | build_scrim_lagebild() |
| 54 | broker | `let broker_token = broker_token_chain()` | wiring/mod.rs | bind_broker() |
| 55 | lagebild_routes | `if scrim_lagebild_enabled {` | wiring/modules.rs | mount_lagebild_routes() |
| 56 | clip_studio | `match clip_studio::start(` | wiring/mod.rs | start_clip_studio() |
| 57 | main_broker_server | `let broker_server = axum::serve(` | main.rs | main() |
| 58 | changelog_bind | `// Changelog-Empfänger :8899` | wiring/mod.rs | bind_changelog() |
| 59 | main_changelog_server | `let changelog_server = axum::serve(` | main.rs | main() |
| 60 | serversync_bind | `// Server-Sync-Orchestrator :8901 — loopback-only plus X-Internal-Token.` | wiring/mod.rs | bind_serversync() |
| 61 | main_serversync_server | `let serversync_server = axum::serve(` | main.rs | main() |
| 62 | mcp_bind | `// MCP-Connector :8890 — TOML-Betriebswerte, bestehender Infisical-Token,` | wiring/mod.rs | bind_mcp() |
| 63 | main_mcp_server | `let mcp_server = axum::serve(mcp_listener, mcp::router(mcp_state));` | main.rs | main() |
| 64 | scrim_matches | `let scrim_voice_config = scrimglue::ScrimVoiceConfig {` | wiring/modules.rs | start_scrim_matches() |
| 65 | main_gateway_if | `// Gateway: user-gated — Python hält die Session bis zum Cutover` | main.rs | main() |
| 66 | gateway_prepare | `let main_gateway_link = gateway_watchdog::GatewayLink::new("main");` | wiring/mod.rs | prepare_gateway() |
| 67 | twitch_start | `// Aktive Twitch-Live-Ankündigungen rehydrieren (Klick-Routing)` | wiring/steam.rs | start_twitch() |
| 68 | home_control | `supporter::SupporterSync::new(` | wiring/mod.rs | start_home_control() |
| 69 | brain_start | `if let Some(brain_handler) = &brain_handler {` | wiring/brain/mod.rs | start_command() |
| 70 | voice_start | `// Rename-Queue (Port rename_manager): zentrale, rate-limit-bewusste` | wiring/voice.rs | start_voice() |
| 71 | tags_start | `// Tag-Filter: Dienst anbinden + Ragebaiter-Sofort-Durchsetzung` | wiring/community.rs | start_tags() |
| 72 | ranks | `// Rank-Voice-Manager (4c): Anker + Rang-Rechte auf Comp-Lanes` | wiring/voice.rs | start_ranks_and_dms() |
| 73 | finder | `// Player-Finder (5): portiert, aber per Flag deaktiviert (Redesign geplant)` | wiring/activity.rs | start_player_search() |
| 74 | website_invites | `// Website-Invites (5): permanente Codes je Unterseite sicherstellen` | wiring/community.rs | start_website_invites() |
| 75 | coaching_sync | `// Coaching-Plattform-Brücke (7): Rollen-Sync 10min + Notifications 60s` | wiring/modules.rs | start_coaching_sync() |
| 76 | moderation_start | `// Moderation (6): Scan-Kanal-Subscriber` | wiring/moderation.rs | start() |
| 77 | activity_start | `// Aktivitäts-Analyzer (5): Loops starten (Instanz oben gebaut)` | wiring/activity.rs | start_analyzer() |
| 78 | twitch_invites | `let _qualified_invites = twitch_invites.clone().spawn();` | wiring/mod.rs | start_twitch_invites() |
| 79 | members | `dl_activity::analyzer::spawn_member_events(central_pool.clone(), &dispatcher);` | wiring/activity.rs | start_member_tracking() |
| 80 | retentions | `let _rollback_artifact_retention =` | wiring/community.rs | start_retentions() |
| 81 | journey_events | `let _journey_role_events =` | wiring/activity.rs | start_journey_events() |
| 82 | concierge_start | `let _concierge_tasks = dl_community::concierge::spawn(` | wiring/modules.rs | start_concierge() |
| 83 | statistics | `let _journey_tag_events = journeyglue::spawn_tag_events(` | wiring/activity.rs | start_statistics() |
| 84 | build_publisher | `// Build-Publisher (#23): DB-only Queue-Steuerlogik fuer BUILD_PUBLISH.` | wiring/modules.rs | start_build_publisher() |
| 85 | community_start | `// Retention-Tracking (Daten-Layer): Voice-Join → user_retention_tracking` | wiring/community.rs | start_community() |
| 86 | passive_help | `if let Some(responder) = passive_help_responder.clone() {` | wiring/brain/mod.rs | start_passive_help() |
| 87 | invite_lounge | `let _invite_lounge_watcher = dl_community::invite_lounge::spawn(` | wiring/community.rs | start_invite_lounge() |
| 88 | voice_hint | `let _voice_change_hint_responder =` | wiring/brain/mod.rs | start_voice_change_hint() |
| 89 | coaching_requests | `// Coaching-Survey: Poll + Voice-Ende-Listener. Der Discord-Intake bleibt` | wiring/modules.rs | start_coaching_requests() |
| 90 | feedback_hub | `// !fhub-Panel-Listener (Admin postet/editiert das Feedback-Panel)` | wiring/community.rs | start_feedback_hub() |
| 91 | lfg_responder | `// LFG-Lobby-Finder (5): Antworten im alten Suche-Kanal bis zum Forum-Cutover.` | wiring/activity.rs | start_lfg_responder() |
| 92 | lanes | `// Lane-Router (4c-Rest): Join auf den Router-VC einsortieren` | wiring/voice.rs | start_lanes() |
| 93 | commands | `// Slash-Commands syncen: Python-Default ist on + guild-scope.` | wiring/mod.rs | sync_commands() |
| 94 | gateway_clients | `let mut client = dl_discord::gateway::build_client(` | wiring/mod.rs | build_gateway_clients() |
| 95 | vanity | `let _vanity_snapshots = vanity::spawn_vanity_snapshots(` | wiring/mod.rs | start_vanity() |
| 96 | panel_refresh | `let mut panel_cache_ready = dispatcher.subscribe_gateway();` | wiring/voice.rs | start_panel_refresh() |
| 97 | steam_panel | `dl_bridges::steam::spawn_panel_restore(` | wiring/steam.rs | start_panel_restore() |
| 98 | reaction_backfill | `let reaction_backfill = reaction_roles.clone();` | wiring/community.rs | start_reaction_backfill() |
| 99 | gateway_run | `tracing::warn!(` | wiring/mod.rs | run_gateway_clients() |
| 100 | main_end | `} else {` | main.rs | main() |

### main.rs, production items

| Item | Target |
|---|---|
| `fn env` | wiring/mod.rs |
| `fn spawn_message_archive` | wiring/activity.rs |
| `fn broker_token_chain` | wiring/mod.rs |
| `fn warn_if_lagebild_token_empty` | wiring/mod.rs |
| `fn env_bool_default` | wiring/mod.rs |
| `fn validate_voice_worker_token` | wiring/mod.rs |
| `struct ReadinessReset` | wiring/mod.rs |
| `impl Drop for ReadinessReset` | wiring/mod.rs |
| `fn moderation_enforce_from_lookup` | wiring/moderation.rs |
| `fn env_u64_default` | wiring/mod.rs |
| `fn lfg_panel_channel_id_from_env` | wiring/voice.rs |
| `fn lfg_forum_channel_id_from_env` | wiring/voice.rs |
| `fn lfg_panel_channel_id_from_value` | wiring/voice.rs |
| `fn lfg_forum_channel_id_from_value` | wiring/voice.rs |
| `fn lfg_channel_id_from_value` | wiring/voice.rs |
| `fn lfg_cutover_active` | wiring/voice.rs |
| `fn legacy_lfg_responder_enabled` | wiring/activity.rs |
| `fn env_i64_default` | wiring/mod.rs |
| `fn env_f64_default` | wiring/mod.rs |
| `fn build_dev_access` | wiring/mod.rs |
| `fn chat_text_generator` | wiring/mod.rs |
| `fn followup_classifier` | wiring/brain/mod.rs |
| `fn chat_text_generator_with` | wiring/mod.rs |
| `fn model_from_lookup` | wiring/modules.rs |
| `enum MatcherProviderChoice` | wiring/steam.rs |
| `fn moderation_vision_client` | wiring/moderation.rs |
| `fn matcher_provider_choice` | wiring/steam.rs |
| `fn brain_channel_allowlist_from_value` | wiring/brain/mod.rs |
| `fn brain_answer_timeout` | wiring/mod.rs |
| `fn followup_budget` | wiring/brain/mod.rs |
| `fn discord_brain_answerer` | wiring/brain/mod.rs |
| `fn brain_voice_switch` | wiring/brain/mod.rs |
| `const _` | wiring/brain/mod.rs |
| `fn brain_image_limits` | wiring/brain/mod.rs |
| `struct UnavailableCommunityBrain` | wiring/brain/mod.rs |
| `impl dl_brain::AiAnswerer for UnavailableCommunityBrain` | wiring/brain/mod.rs |
| `fn community_brain_answerer` | wiring/brain/mod.rs |
| `fn community_brain_for_answers` | wiring/brain/mod.rs |
| `fn wait_for_gateway_cache_ready` | wiring/voice.rs |
| `struct CentralTwitchLinks` | wiring/mod.rs |
| `impl dl_broker::TwitchLinkSource for CentralTwitchLinks` | wiring/mod.rs |
| `struct BrokerChannelInfoGlue` | wiring/mod.rs |
| `fn cached_channel_info` | wiring/mod.rs |
| `impl dl_broker::ChannelInfoPort for BrokerChannelInfoGlue` | wiring/mod.rs |
| `const BRD10_CHANGELOG_COMMAND_DESC` | wiring/mod.rs |
| `const BRD10_CHANGELOG_POST_DESC` | wiring/mod.rs |
| `const BRD10_CHANGELOG_TITLE_OPTION_DESC` | wiring/mod.rs |
| `const BRD10_CHANGELOG_CONTENT_OPTION_DESC` | wiring/mod.rs |
| `const BRD10_CHANGELOG_TARGET_OPTION_DESC` | wiring/mod.rs |
| `const BRD10_CHANGELOG_TARGET_ALL_CHOICE` | wiring/mod.rs |
| `const BRD10_CHANGELOG_TARGET_TWITCH_CHOICE` | wiring/mod.rs |
| `const BRD10_CHANGELOG_NO_PERMISSION_MSG` | wiring/mod.rs |
| `const BRD10_CHANGELOG_POSTED_MSG` | wiring/mod.rs |
| `const BRD10_CHANGELOG_FAILED_MSG` | wiring/mod.rs |
| `fn changelog_command_spec` | wiring/mod.rs |
| `struct ChangelogPostCommand` | wiring/mod.rs |
| `impl dl_discord::InteractionHandler for ChangelogPostCommand` | wiring/mod.rs |

### main.rs, test module

| Item | Target |
|---|---|
| `fn community_answers_use_brain_for_every_switch_value` | wiring/brain/tests.rs |
| `fn community_brain_ohne_zugang_bleibt_geschlossen_ohne_startfehler` | wiring/brain/tests.rs |
| `fn typed_operating_snapshot_reaches_community_moderation_and_ai_constructors` | wiring/tests.rs |
| `struct LogWriter` | wiring/tests.rs |
| `impl Write for LogWriter` | wiring/tests.rs |
| `fn lookup` | wiring/tests.rs |
| `fn empty_lagebild_token_logs_that_endpoint_rejects_all_requests` | wiring/tests.rs |
| `fn direkte_discord_antworten_nutzen_den_eigenen_brain_consumer` | wiring/tests.rs |
| `fn dl_bot_baut_keine_llm_clients_mehr_selbst` | wiring/tests.rs |
| `fn start_registriert_die_transparenz_senke_und_das_inventar` | wiring/tests.rs |
| `fn gate_verweigert_minimax_fuer_nutzertexte_und_laesst_erlaubten_anbieter_durch` | wiring/tests.rs |
| `fn gate_ignoriert_minimax_dev_schluessel_ohne_zentralen_zugang` | wiring/tests.rs |
| `fn modellwahl_bleibt_an_der_bisherigen_env` | wiring/modules.rs (mod tests) |
| `fn matcher_anbieterwahl_bleibt_an_streamer_link_ai_provider` | wiring/steam.rs (mod tests) |
| `fn moderation_enforce_defaults_to_shadow_when_all_vars_are_unset` | wiring/moderation.rs (mod tests) |
| `fn voice_worker_token_must_exist_and_differ_from_main_token` | wiring/tests.rs |
| `fn moderation_enforce_uses_ordered_strict_true_vars` | wiring/moderation.rs (mod tests) |
| `fn brain_startup_aktiviert_nur_nichtleere_gueltige_allowlist` | wiring/brain/tests.rs |
| `fn lfg_panel_channel_id_parst_nur_positive_nonzero_ids` | wiring/voice.rs (mod tests) |
| `fn lfg_forum_channel_id_parst_nur_positive_nonzero_ids` | wiring/voice.rs (mod tests) |
| `fn forum_cutover_haengt_an_forum_id_nicht_an_panel_id` | wiring/voice.rs (mod tests) |

### modglue.rs, production items

| Item | Target |
|---|---|
| `const INVITE_CACHE_TTL_SECONDS` | wiring/moderation.rs |
| `const INVITE_CACHE_MAX_ENTRIES` | wiring/moderation.rs |
| `const DISCORD_FIELD_LIMIT` | wiring/moderation.rs |
| `const CASE_IMAGE_ATTACHMENT_EXTENSIONS` | wiring/moderation.rs |
| `const MODERATION_EVIDENCE_IMAGE_LIMIT` | wiring/moderation.rs |
| `const MODERATION_EVIDENCE_IMAGE_MAX_BYTES` | wiring/moderation.rs |
| `const MODERATION_EVIDENCE_DOWNLOAD_DEFAULT_SECS` | wiring/moderation.rs |
| `const MODERATION_EVIDENCE_TOTAL_DEFAULT_SECS` | wiring/moderation.rs |
| `const MODERATION_EVIDENCE_CONCURRENCY` | wiring/moderation.rs |
| `fn env_duration_secs` | wiring/moderation.rs |
| `const DISCORD_MESSAGE_SAFE_LIMIT` | wiring/moderation.rs |
| `const AUTO_RAGEBAITER_TAG_SET_BY` | wiring/moderation.rs |
| `const BRAIN_USAGE` | wiring/brain/handler.rs |
| `const BRAIN_DAILY_LIMIT` | wiring/brain/handler.rs |
| `const BRAIN_OPTED_OUT` | wiring/brain/handler.rs |
| `const BRAIN_TOO_LONG` | wiring/brain/handler.rs |
| `const BRAIN_CONVERSATION_TTL` | wiring/brain/conversation.rs |
| `const BRAIN_PRIVATE_HELP` | wiring/brain/handler.rs |
| `const BRAIN_EMBED_FOOTER` | wiring/brain/reply.rs |
| `const BRAIN_EMBED_TITLE_QUESTION_LIMIT` | wiring/brain/reply.rs |
| `const BRAIN_V2_FLAG` | wiring/mod.rs |
| `const BRAIN_EPHEMERAL_FLAG` | wiring/brain/reply.rs |
| `const BRAIN_V2_TEXT_LIMIT` | wiring/mod.rs |
| `struct LfgFreetextGlue` | wiring/activity.rs |
| `fn lfg_freetext_question_body` | wiring/activity.rs |
| `impl dl_activity::lfg_freetext::FreetextLfgPort for LfgFreetextGlue` | wiring/activity.rs |
| `fn private_channel_overwrites_are_owner_only` | wiring/mod.rs |
| `struct ModGlue` | wiring/moderation.rs |
| `const MAX_FOLLOWUP_DECISIONS` | wiring/brain/handler.rs |
| `struct BrainHandler` | wiring/brain/handler.rs |
| `struct MentionOwner` | wiring/brain/handler.rs |
| `impl MentionOwner` | wiring/brain/handler.rs |
| `impl BrainMessageOwner for MentionOwner` | wiring/brain/handler.rs |
| `struct BrainConversations` | wiring/brain/conversation.rs |
| `struct BrainTurn` | wiring/brain/conversation.rs |
| `struct BrainQuestion` | wiring/brain/conversation.rs |
| `impl BrainQuestion` | wiring/brain/conversation.rs |
| `fn turns_origin` | wiring/brain/conversation.rs |
| `struct BrainConversation` | wiring/brain/conversation.rs |
| `enum ConversationQuestion` | wiring/brain/conversation.rs |
| `impl BrainConversations` | wiring/brain/conversation.rs |
| `fn brain_followup_acknowledgment` | wiring/brain/conversation.rs |
| `enum BrainAsk` | wiring/brain/conversation.rs |
| `impl BrainAsk` | wiring/brain/conversation.rs |
| `struct ChannelPlace` | wiring/mod.rs |
| `fn cached_member_is_admin` | wiring/mod.rs |
| `fn author_is_admin` | wiring/mod.rs |
| `fn is_thread_kind` | wiring/mod.rs |
| `fn cached_channel_place` | wiring/mod.rs |
| `trait BrainDirectReplyPort` | wiring/brain/direct.rs |
| `impl BrainDirectReplyPort for DiscordAdapter` | wiring/brain/direct.rs |
| `fn brain_answer_context` | wiring/brain/direct.rs |
| `fn brain_channel_is_public` | wiring/brain/direct.rs |
| `fn brain_channel_is_public_for_everyone` | wiring/brain/direct.rs |
| `fn direct_brain_question` | wiring/brain/direct.rs |
| `fn event_images` | wiring/brain/direct.rs |
| `const REFERENCED_FOLLOW_UP_SCAN` | wiring/brain/direct.rs |
| `const REFERENCED_FOLLOW_UP_WINDOW_SECS` | wiring/brain/direct.rs |
| `const REPLY_FILLER_MAX_CHARS` | wiring/brain/direct.rs |
| `struct ReferencedMessage` | wiring/brain/direct.rs |
| `struct ChannelLine` | wiring/brain/direct.rs |
| `fn channel_line` | wiring/brain/direct.rs |
| `fn same_author_run` | wiring/brain/direct.rs |
| `fn referenced_run` | wiring/brain/direct.rs |
| `fn is_reply_filler` | wiring/brain/direct.rs |
| `fn reply_question` | wiring/brain/direct.rs |
| `fn is_user_not_found` | wiring/community.rs |
| `fn fetch_message` | wiring/brain/direct.rs |
| `fn fetch_messages` | wiring/brain/direct.rs |
| `fn guide_channel` | wiring/brain/direct.rs |
| `fn guide_question` | wiring/brain/direct.rs |
| `fn unprompted_candidate` | wiring/brain/direct.rs |
| `fn brain_failure_notice` | wiring/brain/reply.rs |
| `fn direct_brain_message_reference` | wiring/brain/reply.rs |
| `fn direct_brain_reply_body` | wiring/brain/reply.rs |
| `fn direct_brain_text` | wiring/brain/reply.rs |
| `impl BrainHandler` | wiring/brain/handler.rs |
| `impl InteractionHandler for BrainHandler` | wiring/brain/handler.rs |
| `fn brain_bridge_reply_from_body` | wiring/brain/reply.rs |
| `fn brain_ephemeral_reply` | wiring/brain/reply.rs |
| `fn brain_v2_body` | wiring/mod.rs |
| `fn brain_public_message_body` | wiring/brain/reply.rs |
| `fn brain_answer_embed_body` | wiring/brain/reply.rs |
| `fn brain_action_embed_body` | wiring/brain/reply.rs |
| `fn truncate_above_graphics` | wiring/brain/reply.rs |
| `fn brain_answer_heading` | wiring/brain/reply.rs |
| `fn truncate_brain_chars` | wiring/mod.rs |
| `fn clean_brain_markdown` | wiring/brain/reply.rs |
| `fn brain_heading_as_bold` | wiring/brain/reply.rs |
| `fn parse_brain_question` | wiring/brain/handler.rs |
| `fn brain_command_spec` | wiring/brain/handler.rs |
| `fn parse_brain_channel_allowlist` | wiring/brain/handler.rs |
| `fn spawn_brain_command` | wiring/brain/handler.rs |
| `fn spawn_brain_command_with_replies` | wiring/brain/handler.rs |
| `fn short_error_text` | wiring/moderation.rs |
| `fn classify_discord_error` | wiring/moderation.rs |
| `fn classify_dm_error` | wiring/moderation.rs |
| `fn log_discord_error` | wiring/moderation.rs |
| `impl dl_moderation::ModPort for ModGlue` | wiring/moderation.rs |
| `impl dl_moderation::moderation_system::ModerationPort for ModGlue` | wiring/moderation.rs |
| `fn moderation_evidence_filename` | wiring/moderation.rs |
| `impl ModGlue` | wiring/moderation.rs |
| `trait AimodReviewActions` | wiring/moderation.rs |
| `impl AimodReviewActions for dl_moderation::ModerationSystem` | wiring/moderation.rs |
| `const MSG_AIMOD_NOT_CONFIGURED` | wiring/moderation.rs |
| `struct ReviewHandler` | wiring/moderation.rs |
| `impl ReviewHandler` | wiring/moderation.rs |
| `fn register_aimod` | wiring/moderation.rs |
| `impl InteractionHandler for ReviewHandler` | wiring/moderation.rs |
| `fn normalize_text` | wiring/mod.rs |
| `fn is_discord_mention` | wiring/mod.rs |
| `fn strip_mentions` | wiring/mod.rs |
| `fn category_label` | wiring/mod.rs |
| `fn case_jump_url` | wiring/moderation.rs |
| `fn safe_message_text` | wiring/moderation.rs |
| `fn embed_fields_mut` | wiring/moderation.rs |
| `fn push_embed_field` | wiring/moderation.rs |
| `fn case_attachment_is_image` | wiring/moderation.rs |
| `fn apply_case_attachment_rendering` | wiring/moderation.rs |
| `fn build_case_log_embed` | wiring/moderation.rs |
| `fn truncate_chars` | wiring/mod.rs |
| `struct InviteCacheEntry` | wiring/moderation.rs |
| `struct BehaviorInviteResolver` | wiring/moderation.rs |
| `impl BehaviorInviteResolver` | wiring/moderation.rs |
| `fn prune_invite_cache` | wiring/moderation.rs |
| `fn looks_like_invite_code` | wiring/moderation.rs |
| `fn parse_invite_allowlist_fallback` | wiring/moderation.rs |
| `struct BehaviorDetectorGlue` | wiring/moderation.rs |
| `impl BehaviorDetectorGlue` | wiring/moderation.rs |
| `impl dl_moderation::behavior_detector::BehaviorDetectorPort for BehaviorDetectorGlue` | wiring/moderation.rs |
| `struct CoachingGlue` | wiring/modules.rs |
| `fn coach_member_tuple` | wiring/modules.rs |
| `impl dl_community::coaching::CoachingPort for CoachingGlue` | wiring/modules.rs |
| `fn is_message_not_found` | wiring/mod.rs |
| `fn is_channel_not_found` | wiring/mod.rs |
| `fn is_member_or_role_not_found` | wiring/community.rs |
| `struct InviteGlue` | wiring/community.rs |
| `impl dl_community::invites::InvitePort for InviteGlue` | wiring/community.rs |
| `struct SurveyGlue` | wiring/community.rs |
| `fn is_discord_cannot_send_messages` | wiring/mod.rs |
| `fn classify_survey_dm_error` | wiring/community.rs |
| `impl dl_community::leave_survey::SurveyPort for SurveyGlue` | wiring/community.rs |
| `fn faq_message_body` | wiring/community.rs |
| `struct FaqGlue` | wiring/community.rs |
| `impl dl_community::faq::FaqPort for FaqGlue` | wiring/community.rs |
| `fn record_concierge_system_dm` | wiring/voice.rs |
| `struct VoiceNudgeGlue` | wiring/voice.rs |
| `impl dl_voice::nudge::NudgePort for VoiceNudgeGlue` | wiring/voice.rs |
| `struct VoiceFeedbackGlue` | wiring/voice.rs |
| `impl dl_voice::feedback::FeedbackPort for VoiceFeedbackGlue` | wiring/voice.rs |
| `struct ConciergeGlue` | wiring/modules.rs |
| `struct MemberReadableChannels` | wiring/brain/direct.rs |
| `impl dl_community::passive_help::ReadableChannels for MemberReadableChannels` | wiring/brain/direct.rs |
| `impl dl_community::concierge::ConciergePort for ConciergeGlue` | wiring/modules.rs |
| `struct FeedbackGlue` | wiring/community.rs |
| `impl dl_community::feedback_hub::FeedbackPort for FeedbackGlue` | wiring/community.rs |
| `struct ReactionRoleGlue` | wiring/community.rs |
| `fn reaction_role_port_err` | wiring/community.rs |
| `fn reaction_role_dm_err` | wiring/community.rs |
| `impl dl_community::reaction_roles::ReactionRolePort for ReactionRoleGlue` | wiring/community.rs |
| `struct ReactionRoleGatewayGlue` | wiring/community.rs |
| `impl dl_discord::gateway::ReactionRoleGatewayPort for ReactionRoleGatewayGlue` | wiring/community.rs |
| `struct LfgGlue` | wiring/activity.rs |
| `const LFG_CATEGORIES` | wiring/activity.rs |
| `const LFG_STAGINGS` | wiring/activity.rs |
| `const JUICE_KAMMER_ID` | wiring/activity.rs |
| `const OFFTOPIC_NAME_SUBSTRING` | wiring/activity.rs |
| `fn parse_subrank_role_name` | wiring/activity.rs |
| `fn unverified_rank` | wiring/activity.rs |
| `fn is_lfg_offtopic_channel` | wiring/activity.rs |
| `fn resolve_lane_label` | wiring/activity.rs |
| `fn visible_lfg_member_ids` | wiring/activity.rs |
| `fn rank_from_roles` | wiring/activity.rs |
| `impl dl_activity::lfg::LfgPort for LfgGlue` | wiring/activity.rs |
| `struct TeamApplicationGlue` | wiring/community.rs |
| `impl dl_community::team_applications::TeamApplicationPort for TeamApplicationGlue` | wiring/community.rs |
| `fn coach_ids_of` | wiring/modules.rs |
| `fn member_cache_complete` | wiring/modules.rs |
| `fn unknown_member_as_done` | wiring/modules.rs |
| `struct CoachingReqGlue` | wiring/modules.rs |
| `const OWN_MESSAGE_PAGE_SIZE` | wiring/mod.rs |
| `fn channel_page` | wiring/mod.rs |
| `fn find_own_marked_message` | wiring/mod.rs |
| `impl dl_community::coaching_requests::CoachingPort for CoachingReqGlue` | wiring/modules.rs |
| `struct ActivityBackfillGlue` | wiring/activity.rs |
| `fn unix_to_db_ts` | wiring/activity.rs |
| `impl dl_activity::analyzer::MemberBackfillPort for ActivityBackfillGlue` | wiring/activity.rs |
| `fn classify_miss_you_dm_error` | wiring/community.rs |
| `struct RetentionGlue` | wiring/community.rs |
| `impl dl_community::retention::RetentionPort for RetentionGlue` | wiring/community.rs |

### modglue.rs, test module

| Item | Target |
|---|---|
| `fn coach_member_cache_counts_only_when_complete` | wiring/modules.rs (mod tests) |
| `fn np_lane_in_chill_wird_als_new_player_gelabelt` | wiring/activity.rs (mod tests) |
| `fn lfg_freitext_rueckfrage_antwortet_ohne_mentions_auf_die_quellnachricht` | wiring/activity.rs (mod tests) |
| `struct FakeReviewActions` | wiring/moderation.rs (mod tests) |
| `impl AimodReviewActions for FakeReviewActions` | wiring/moderation.rs (mod tests) |
| `struct CountingBrainAnswerer` | wiring/brain/tests.rs |
| `impl dl_brain::AiAnswerer for CountingBrainAnswerer` | wiring/brain/tests.rs |
| `fn public_test_adapter` | wiring/brain/tests.rs |
| `fn ortskontext_beachtet_sichtrechte_und_vererbt_nichts_in_dms` | wiring/brain/tests.rs |
| `struct MemoryDailyUse` | wiring/brain/tests.rs |
| `impl dl_community::brain_daily_limit::DailyUseCounter for MemoryDailyUse` | wiring/brain/tests.rs |
| `struct NoMemberRoles` | wiring/brain/tests.rs |
| `impl dl_community::brain_daily_limit::MemberRoleSource for NoMemberRoles` | wiring/brain/tests.rs |
| `fn memory_daily_limit` | wiring/brain/tests.rs |
| `struct OpenPrivacyGate` | wiring/brain/tests.rs |
| `impl dl_community::brain_privacy::BrainPrivacyGate for OpenPrivacyGate` | wiring/brain/tests.rs |
| `fn test_brain_handler` | wiring/brain/tests.rs |
| `fn brain_v2_text` | wiring/tests.rs |
| `fn assert_brain_v2` | wiring/tests.rs |
| `fn v2_blocks` | wiring/brain/tests.rs |
| `fn reply_v2_blocks` | wiring/brain/tests.rs |
| `const OWN` | wiring/brain/tests.rs |
| `fn test_message_event` | wiring/brain/tests.rs |
| `struct RecordingDiscordAnswerer` | wiring/brain/tests.rs |
| `impl dl_brain::AiAnswerer for RecordingDiscordAnswerer` | wiring/brain/tests.rs |
| `type RecordedBrainReply` | wiring/brain/tests.rs |
| `struct RecordingBrainReplies` | wiring/brain/tests.rs |
| `impl BrainDirectReplyPort for RecordingBrainReplies` | wiring/brain/tests.rs |
| `struct TestFollowupClassifier` | wiring/brain/tests.rs |
| `impl dl_ai::TextGenerator for TestFollowupClassifier` | wiring/brain/tests.rs |
| `fn direct_test_handler` | wiring/brain/tests.rs |
| `struct ClaimingOwner` | wiring/brain/tests.rs |
| `impl BrainMessageOwner for ClaimingOwner` | wiring/brain/tests.rs |
| `fn beanspruchte_nachricht_bekommt_keine_zweite_brain_antwort` | wiring/brain/tests.rs |
| `fn invite_lounge_beansprucht_nur_ihren_kanal` | wiring/brain/tests.rs |
| `struct VoiceHintBrain` | wiring/brain/tests.rs |
| `impl dl_brain::AiAnswerer for VoiceHintBrain` | wiring/brain/tests.rs |
| `struct VoiceHintReplies` | wiring/brain/tests.rs |
| `impl dl_community::voice_change_hint::VoiceHintReplyPort for VoiceHintReplies` | wiring/brain/tests.rs |
| `fn erwaehnung_im_kanal_eines_anderen_brain_wegs_bekommt_genau_eine_antwort` | wiring/brain/tests.rs |
| `fn frueherer_veroeffentlichungsbefehl_geht_als_normale_frage_mit_nachricht_ans_brain` | wiring/brain/tests.rs |
| `const HOLD_BUDGET` | wiring/brain/tests.rs |
| `const SHORT_BUDGET` | wiring/brain/tests.rs |
| `enum SilentBrain` | wiring/brain/tests.rs |
| `fn silent_brain_server` | wiring/brain/tests.rs |
| `fn real_brain` | wiring/brain/tests.rs |
| `fn direkte_antworten_und_hinweise_folgen_dem_kanal` | wiring/brain/tests.rs |
| `fn abrams_spirit_dreischritt_ueber_denselben_brain_eingang` | wiring/brain/tests.rs |
| `fn brain_public_answer_waits_without_reactions` | wiring/brain/tests.rs |
| `fn reply_mention_reads_the_same_authors_follow_ups` | wiring/brain/tests.rs |
| `fn bare_reply_mention_answers_the_referenced_question` | wiring/brain/tests.rs |
| `fn bare_reply_mention_without_referenced_text_keeps_the_usage_reply` | wiring/brain/tests.rs |
| `fn brain_guild_mention_antwortet_immer_sichtbar` | wiring/brain/tests.rs |
| `const ADMIN_TEST_OWNER` | wiring/brain/tests.rs |
| `const ADMIN_TEST_ADMIN` | wiring/brain/tests.rs |
| `const ADMIN_TEST_MODERATOR` | wiring/brain/tests.rs |
| `const ADMIN_TEST_MEMBER` | wiring/brain/tests.rs |
| `const ADMIN_TEST_CHANNEL` | wiring/brain/tests.rs |
| `fn admin_test_adapter` | wiring/brain/tests.rs |
| `fn only_main_guild_administrators_count_as_admin` | wiring/brain/tests.rs |
| `fn sent_identity` | wiring/brain/tests.rs |
| `fn member_messages_carry_their_own_identity_on_every_direct_route` | wiring/brain/tests.rs |
| `fn admin_reply_event` | wiring/brain/tests.rs |
| `fn admin_flags` | wiring/brain/tests.rs |
| `fn quoted_text_of_others_takes_the_admin_mark_away` | wiring/brain/tests.rs |
| `fn quoted_text_in_the_dialog_keeps_the_admin_mark_away` | wiring/brain/tests.rs |
| `fn quoted_text_stays_marked_after_its_turn_drops_out` | wiring/brain/tests.rs |
| `fn quoted_message` | wiring/brain/tests.rs |
| `fn forwarded_and_embedded_text_never_reaches_the_question` | wiring/brain/tests.rs |
| `fn follow_ups_carry_identity_and_proactive_answers_do_not` | wiring/brain/tests.rs |
| `fn slash_question_uses_the_interaction_as_identity` | wiring/brain/tests.rs |
| `fn answering_brain_server` | wiring/brain/tests.rs |
| `fn receipts_reach_every_direct_route_unchanged` | wiring/brain/tests.rs |
| `fn answers_without_an_action_keep_their_message_body` | wiring/brain/tests.rs |
| `fn brain_guide_ohne_erwaehnung_bleibt_bei_fehler_still` | wiring/brain/tests.rs |
| `fn brain_followup_feedback_is_private_and_guide_stays_reaction_free` | wiring/brain/tests.rs |
| `fn gespraech_nackte_erwaehnung_fragt_einmal_und_nimmt_folgefrage_an` | wiring/brain/tests.rs |
| `fn empty_mentions_do_not_interrupt_a_lane_wave_conversation` | wiring/brain/tests.rs |
| `fn gespraech_fortsetzung_und_reply_nutzen_denselben_antwortweg` | wiring/brain/tests.rs |
| `fn followup_addressee_is_decided_per_message_and_chatter_uses_no_quota` | wiring/brain/tests.rs |
| `fn queued_followup_arriving_while_first_answer_is_in_flight_still_gets_answered` | wiring/brain/tests.rs |
| `fn bare_mention_asks_again_in_private_channels_and_after_public_chatter` | wiring/brain/tests.rs |
| `fn direct_reply_to_brain_with_member_mention_keeps_working_and_quoted_optout_is_redacted` | wiring/brain/tests.rs |
| `fn stalled_followup_history_classifier_and_referenced_fetch_finish_within_budget` | wiring/brain/tests.rs |
| `fn mehrere_erwaehnungen_bleiben_eine_anfrage_und_folgefragen_ueber_dem_tageslimit_bleiben_still` | wiring/brain/tests.rs |
| `struct PrivacyToggle` | wiring/brain/tests.rs |
| `impl dl_community::brain_daily_limit::DailyUseCounter for PrivacyToggle` | wiring/brain/tests.rs |
| `impl dl_community::brain_privacy::BrainPrivacyGate for PrivacyToggle` | wiring/brain/tests.rs |
| `fn privacy_toggled_handler` | wiring/brain/tests.rs |
| `fn abgemeldete_mitglieder_bekommen_den_hinweis_nur_privat_und_folgefragen_bleiben_still` | wiring/brain/tests.rs |
| `fn production_fn_body` | wiring/brain/tests.rs |
| `fn optout_hinweise_laufen_ueber_den_antwort_dm_und_nicht_proaktiv` | wiring/brain/tests.rs |
| `fn gesperrte_hinweis_dm_bleibt_im_kanal_still_und_kommt_einmal_am_tag` | wiring/brain/tests.rs |
| `fn gesperrte_hinweis_dm_bleibt_still_und_raeumt_die_augen_ab` | wiring/brain/tests.rs |
| `fn ohne_lesbaren_datenschutzstatus_fragt_niemand_das_brain` | wiring/brain/tests.rs |
| `fn gespraech_fremde_nutzer_kanaele_und_replies_brauchen_erwaehnung` | wiring/brain/tests.rs |
| `fn eigener_kanalverlauf_bleibt_begrenzt_und_reply_waehlt_nur_seinen_zweig` | wiring/brain/tests.rs |
| `fn gespraech_zehn_minuten_grenze_und_letzte_botantwort` | wiring/brain/tests.rs |
| `fn gespraech_nach_ablauf_braucht_auch_reply_wieder_erwaehnung` | wiring/brain/tests.rs |
| `fn gespraech_zustellfehler_rechte_und_nutzerlimit_verlaengern_nicht` | wiring/brain/tests.rs |
| `fn gespraech_dm_guide_und_brain_befehl_bleiben_getrennt` | wiring/brain/tests.rs |
| `fn brain_followup_failures_answer_replies_and_keep_implicit_followups_silent` | wiring/brain/tests.rs |
| `fn gespraech_lounge_ping_oeffnet_keine_zusaetzliche_fortsetzung` | wiring/brain/tests.rs |
| `fn gespraech_eventschleife_laesst_fortsetzung_ohne_erwaehnung_durch` | wiring/brain/tests.rs |
| `fn guide_test_event` | wiring/brain/tests.rs |
| `fn guide_benutzt_w6_identitaet_reply_und_gemeinsames_nutzerlimit` | wiring/brain/tests.rs |
| `fn guide_schweigt_ausserhalb_freigabe_bei_fremden_replies_bots_und_abschluss` | wiring/brain/tests.rs |
| `fn guide_prueft_personenrechte_erneut_vor_zustellung` | wiring/brain/tests.rs |
| `struct PendingGuideAnswerer` | wiring/brain/tests.rs |
| `struct GuideCallEnd` | wiring/brain/tests.rs |
| `impl Drop for GuideCallEnd<'_>` | wiring/brain/tests.rs |
| `impl dl_brain::AiAnswerer for PendingGuideAnswerer` | wiring/brain/tests.rs |
| `fn guide_eventschleife_empfaengt_hilfe_und_bricht_laufenden_consumer_ab` | wiring/brain/tests.rs |
| `fn guide_zustellung_blockiert_die_eventschleife_nicht_und_wird_nicht_abgebrochen` | wiring/brain/tests.rs |
| `fn guide_verwirft_laufende_antwort_nach_menschlicher_hilfe_oder_gespraechsende` | wiring/brain/tests.rs |
| `fn privatfix_consumer_staff_thread_dm_binden_lesesperre_im_echten_wire` | wiring/brain/tests.rs |
| `fn produktiver_discord_consumer_erhaelt_lange_antwort_und_quellbindung` | wiring/brain/tests.rs |
| `fn direkter_zustellpfad_prueft_personenrechte_und_aktiven_timeout` | wiring/brain/tests.rs |
| `fn dm_lesezugriff_nur_fuer_aufgeloeste_servermitglieder` | wiring/brain/tests.rs |
| `fn direkte_dm_und_erwaehnung_binden_identitaet_und_reply_an_das_ereignis` | wiring/brain/tests.rs |
| `fn private_serverfragen_starten_lesegesperrten_consumer_und_slashgrenze_bleibt` | wiring/brain/tests.rs |
| `fn privatfix_folgefragen_reservieren_genau_einmal_und_teilen_oeffentliche_quote` | wiring/brain/tests.rs |
| `fn normale_nachrichten_und_eigene_botnachrichten_loesen_keinen_aufruf_aus` | wiring/brain/tests.rs |
| `fn direkte_antwort_prueft_schreibrecht_vor_aufruf_und_zustellung` | wiring/brain/tests.rs |
| `fn direkte_antwort_beachtet_nutzerlimit_auch_zwischen_dm_und_server` | wiring/brain/tests.rs |
| `fn dm_inhalt_wird_nicht_in_oeffentliche_folgeantworten_uebernommen` | wiring/brain/tests.rs |
| `fn test_review_handler` | wiring/moderation.rs (mod tests) |
| `fn clean_brain_markdown_wandelt_headings_und_kollabiert_leerzeilen` | wiring/brain/tests.rs |
| `fn brain_slash_command_hat_frage_option_und_limit` | wiring/brain/tests.rs |
| `fn brain_slash_command_antwortet_ohne_separates_discord_io` | wiring/brain/tests.rs |
| `struct SilentBrainAnswerer` | wiring/brain/tests.rs |
| `impl dl_brain::AiAnswerer for SilentBrainAnswerer` | wiring/brain/tests.rs |
| `fn brain_slash_command_ohne_antwort_meldet_sich_nur_beim_fragenden` | wiring/brain/tests.rs |
| `fn offener_brain_testmodus_erlaubt_alle_serverkanaele_aber_keine_dms` | wiring/brain/tests.rs |
| `fn brain_handler_ohne_botidentitaet_startet_keinen_dm_aufruf` | wiring/brain/tests.rs |
| `fn brain_deny_vermeidet_message_und_interaction_io` | wiring/brain/tests.rs |
| `fn attachment_rendering_erkennt_bilder_mit_ungenauem_content_type` | wiring/moderation.rs (mod tests) |
| `fn brain_answer_body_ist_goldener_v2_container_ohne_mentions` | wiring/brain/tests.rs |
| `fn brain_answer_body_kuerzt_lange_antworten_in_einer_nachricht` | wiring/brain/tests.rs |
| `fn brain_answer_body_schneidet_und_veraendert_keinen_forenlink` | wiring/brain/tests.rs |
| `fn brain_answer_body_erhaelt_stichpunkt_newlines` | wiring/brain/tests.rs |
| `fn public_paths_deliberately_use_the_askers_set` | wiring/brain/tests.rs |
| `fn brain_question_dispatch_waits_for_answer_before_sending` | wiring/brain/tests.rs |
| `fn brain_question_dispatch_answers_failures_and_repeats_the_daily_limit` | wiring/brain/tests.rs |
| `const DIRECT_ROUTES` | wiring/brain/tests.rs |
| `fn texts_on_route` | wiring/brain/tests.rs |
| `fn brain_losing_the_first_answer` | wiring/brain/tests.rs |
| `fn every_route_gives_the_general_notice_when_no_answer_arrives` | wiring/brain/tests.rs |
| `fn every_route_posts_exactly_one_reply_when_the_repeat_is_answered` | wiring/brain/tests.rs |
| `fn a_repeated_request_counts_as_one_daily_question` | wiring/brain/tests.rs |
| `fn a_turn_keeps_the_origin_that_was_sent_when_its_history_expires` | wiring/brain/tests.rs |
| `fn a_long_question_heading_never_cuts_the_graphic_link` | wiring/brain/tests.rs |
| `fn magazine_index` | wiring/brain/tests.rs |
| `fn a_build_receipt_shows_english_names_with_icons` | wiring/brain/tests.rs |
| `fn a_direct_reply_keeps_its_receipt_within_the_limit` | wiring/brain/tests.rs |
| `fn a_name_inside_a_quote_stays_and_outside_it_is_annotated_on_both_routes` | wiring/brain/tests.rs |
| `fn a_brain_timeout_is_answered_and_the_next_question_still_runs` | wiring/brain/tests.rs |
| `fn brain_heading_truncation_bleibt_char_boundary_sicher` | wiring/brain/tests.rs |
| `fn invite_resolver_cacht_nur_definitive_guild_ids` | wiring/moderation.rs (mod tests) |
| `fn invite_resolver_cache_bleibt_global_begrenzt` | wiring/moderation.rs (mod tests) |
| `fn brain_allowlist_invalid_config_wird_deny_all` | wiring/brain/tests.rs |
| `fn aimod_accept_braucht_moderate_members_nicht_manage_roles` | wiring/moderation.rs (mod tests) |
| `fn aimod_ban_braucht_ban_members_nicht_manage_roles` | wiring/moderation.rs (mod tests) |
| `fn aimod_unban_braucht_ban_members_nicht_manage_roles` | wiring/moderation.rs (mod tests) |
| `fn brain_public_message_body_deaktiviert_mentions` | wiring/brain/tests.rs |
| `fn faq_message_body_deaktiviert_mentions` | wiring/community.rs (mod tests) |
| `fn private_overwrite_fixture` | wiring/tests.rs |
| `fn private_overwrites_for` | wiring/tests.rs |
| `fn test_adapter_with_channels` | wiring/tests.rs |
| `fn private_text_channel` | wiring/tests.rs |
| `fn faq_channel_category_lehnt_guild_null_ohne_panic_ab` | wiring/community.rs (mod tests) |
| `fn faq_private_channel_lehnt_guild_null_ohne_panic_ab` | wiring/community.rs (mod tests) |
| `fn support_ownership_predicate_cache_matrix_hat_exakt_einen_owner` | wiring/brain/tests.rs |
| `fn private_overwrites_erlauben_nur_owner_und_bot` | wiring/tests.rs |
| `fn private_overwrites_brauchen_everyone_view_deny` | wiring/tests.rs |
| `fn private_overwrites_verbieten_breite_rollensicht` | wiring/tests.rs |
| `fn private_overwrites_verbieten_fremde_membersicht` | wiring/tests.rs |
| `fn lfg_rankrollen_erkennen_ids_subranks_und_unverifiziert` | wiring/activity.rs (mod tests) |
| `fn lfg_offtopic_channels_werden_erkannt` | wiring/activity.rs (mod tests) |
| `fn lfg_member_count_filtert_bots` | wiring/activity.rs (mod tests) |
| `fn concierge_send_without_connection_is_not_sent_and_stays_retryable` | wiring/modules.rs (mod tests) |
| `fn concierge_startup_discord_calls_end_at_call_limit` | wiring/modules.rs (mod tests) |
| `fn coach_members_fetch_fallback_returns_empty_on_later_page_timeout` | wiring/modules.rs (mod tests) |
| `fn invite_and_panel_edits_return_err_not_missing_on_stall` | wiring/tests.rs |
| `fn coaching_writes_end_at_the_call_limit` | wiring/modules.rs (mod tests) |
| `fn coaching_card_upload_names_the_file_like_its_reference` | wiring/modules.rs (mod tests) |
| `fn unconfigured_aimod_replies_clearly_through_dispatcher` | wiring/moderation.rs (mod tests) |
| `fn modglue_classifies_discord_http_errors_and_404_delete` | wiring/moderation.rs (mod tests) |
| `fn foundation_glues_classify_discord_dm_and_user_errors` | wiring/community.rs (mod tests) |
| `fn deliver_dm_distinguishes_open_channel_503_from_send_message_503` | wiring/community.rs (mod tests) |
| `struct StagedDmSimulator` | wiring/tests.rs |
| `impl StagedDmSimulator` | wiring/tests.rs |
| `fn setup_dm_gate_db` | wiring/tests.rs |
| `fn reaction_role_unclear_send_keeps_reservation_and_unopened_retries` | wiring/community.rs (mod tests) |
| `fn coaching_notification_unclear_send_acks_and_unopened_retries` | wiring/modules.rs (mod tests) |
| `fn coaching_survey_embed_unclear_send_stops_and_unopened_retries` | wiring/modules.rs (mod tests) |
| `fn coaching_welcome_dm_unclear_send_keeps_marker_and_unopened_retries` | wiring/modules.rs (mod tests) |
| `fn faq_glue_treats_not_found_deletes_as_ok_and_propagates_forbidden` | wiring/community.rs (mod tests) |
| `fn survey_glue_classifies_open_503_as_failed_and_send_503_as_uncertain` | wiring/community.rs (mod tests) |
